//! Persistent CLI session runner kept inside a Windows Kill-On-Close Job Object.
//! Matches `limits.py:Session` — each check is a single JSON message (~0.06 s) instead of
//! cold-starting the CLI every 5 seconds, with automatic restart on failure, login switch, or 30 min age.

use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::win::{self, CREATE_NO_WINDOW, CREATE_SUSPENDED, KillOnCloseJob};

pub const PROBE_TIMEOUT_SECS: u64 = 25;
const MAX_AGE_SECS: u64 = 1800;

#[derive(Debug, Clone)]
pub enum ProbeErr {
    Unavailable(String),
    Failed(String),
}

impl ProbeErr {
    pub fn message(&self) -> &str {
        match self {
            ProbeErr::Unavailable(s) | ProbeErr::Failed(s) => s,
        }
    }
}

pub enum MatchResult {
    Ok(Value),
    Err(String),
}

type MatcherFn = Box<dyn Fn(&Value) -> Option<MatchResult> + Send>;

struct Waiter {
    gen_id: u64,
    matcher: MatcherFn,
    tx: mpsc::Sender<Result<Value, String>>,
}

struct Running {
    gen_id: u64,
    child: Child,
    stdin: ChildStdin,
    job: KillOnCloseJob,
    started: Instant,
    output_ended: Arc<Mutex<bool>>,
    greeting: Arc<Mutex<Option<Value>>>,
}

type ArgvFn = Box<dyn Fn() -> Result<Vec<String>, ProbeErr> + Send + Sync>;
type LoginFn = Box<dyn Fn() -> Result<Option<String>, ()> + Send + Sync>;
type GreetFn = Box<dyn Fn(&Value) -> Option<Value> + Send + Sync>;

pub struct Session {
    argv: ArgvFn,
    hello: Vec<Value>,
    extra_env: Vec<(String, String)>,
    login: Option<LoginFn>,
    greet: Option<Arc<GreetFn>>,
    lock: Mutex<()>,
    state: Mutex<SessionInner>,
    waiter: Arc<Mutex<Option<Waiter>>>,
}

struct SessionInner {
    running: Option<Running>,
    login_seen: Option<String>,
    next_id: u64,
    next_gen: u64,
}

impl Session {
    pub fn new(
        argv: impl Fn() -> Result<Vec<String>, ProbeErr> + Send + Sync + 'static,
        hello: Vec<Value>,
        extra_env: Vec<(String, String)>,
        login: Option<impl Fn() -> Result<Option<String>, ()> + Send + Sync + 'static>,
        greet: Option<impl Fn(&Value) -> Option<Value> + Send + Sync + 'static>,
    ) -> Self {
        Self {
            argv: Box::new(argv),
            hello,
            extra_env,
            login: login.map(|f| Box::new(f) as LoginFn),
            greet: greet.map(|f| Arc::new(Box::new(f) as GreetFn)),
            lock: Mutex::new(()),
            state: Mutex::new(SessionInner {
                running: None,
                login_seen: None,
                next_id: 1,
                next_gen: 1,
            }),
            waiter: Arc::new(Mutex::new(None)),
        }
    }

    pub fn greeting(&self) -> Option<Value> {
        let st = self.state.lock().ok()?;
        let r = st.running.as_ref()?;
        let g = r.greeting.lock().ok()?;
        g.clone()
    }

    pub fn close(&self) {
        let _guard = self.lock.lock();
        self.close_unlocked();
    }

    fn close_unlocked(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut r) = st.running.take() {
            drop(r.stdin);
            r.job.terminate();
            let _ = r.child.wait();
        }
    }

    fn login_now(&self, fallback: &Option<String>) -> Option<String> {
        let Some(ref f) = self.login else {
            return None;
        };
        match f() {
            Ok(v) => v,
            Err(()) => fallback.clone(),
        }
    }

    fn start_unlocked(&self) -> Result<(), ProbeErr> {
        let argv = (self.argv)()?;
        if argv.is_empty() {
            return Err(ProbeErr::Failed("missing CLI command".into()));
        }
        let job = KillOnCloseJob::new().map_err(ProbeErr::Failed)?;
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .current_dir(win::work_dir())
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        for (k, v) in &self.extra_env {
            cmd.env(k, v);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| ProbeErr::Failed(format!("could not start ({e})")))?;

        let raw_handle = child.as_raw_handle();
        if let Err(e) = job.assign_and_resume(raw_handle as _) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ProbeErr::Failed(e));
        }

        let Some(mut stdin) = child.stdin.take() else {
            job.terminate();
            let _ = child.wait();
            return Err(ProbeErr::Failed("could not open CLI stdin".into()));
        };
        let Some(stdout) = child.stdout.take() else {
            job.terminate();
            let _ = child.wait();
            return Err(ProbeErr::Failed("could not open CLI stdout".into()));
        };

        let gen_id = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let g = st.next_gen;
            st.next_gen += 1;
            g
        };

        let output_ended = Arc::new(Mutex::new(false));
        let greeting = Arc::new(Mutex::new(None));
        let waiter_ref = self.waiter.clone();
        let greet_fn = self.greet.clone();
        let ended_ref = output_ended.clone();
        let greet_slot = greeting.clone();

        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if !msg.is_object() {
                    continue;
                }
                if let Some(ref gf) = greet_fn
                    && let Some(g) = gf(&msg)
                {
                    *greet_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(g);
                }
                if let Ok(guard) = waiter_ref.lock()
                    && let Some(ref w) = *guard
                    && w.gen_id == gen_id
                    && let Some(hit) = (w.matcher)(&msg)
                {
                    let res = match hit {
                        MatchResult::Ok(v) => Ok(v),
                        MatchResult::Err(e) => Err(e),
                    };
                    let _ = w.tx.send(res);
                }
            }
            *ended_ref.lock().unwrap_or_else(|e| e.into_inner()) = true;
            if let Ok(guard) = waiter_ref.lock()
                && let Some(ref w) = *guard
                && w.gen_id == gen_id
            {
                let _ = w.tx.send(Err("closed without answering".to_string()));
            }
        });

        for msg in &self.hello {
            if let Ok(line) = serde_json::to_string(msg) {
                let _ = writeln!(stdin, "{line}");
            }
        }
        let _ = stdin.flush();

        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.running = Some(Running {
            gen_id,
            child,
            stdin,
            job,
            started: Instant::now(),
            output_ended,
            greeting,
        });
        Ok(())
    }

    pub fn ask<F>(&self, build: F, timeout_secs: u64) -> Result<Value, ProbeErr>
    where
        F: FnOnce(u64) -> (Value, MatcherFn),
    {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let (need_restart, login_now) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let login_now = self.login_now(&st.login_seen);
            let dead = match st.running.as_mut() {
                None => true,
                Some(r) => {
                    r.child.try_wait().ok().flatten().is_some()
                        || r.started.elapsed() > Duration::from_secs(MAX_AGE_SECS)
                }
            };
            (dead || login_now != st.login_seen, login_now)
        };

        if need_restart {
            self.close_unlocked();
            self.start_unlocked()?;
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.login_seen = login_now;
        }

        let (req_id, gen_id, ended_arc) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.next_id += 1;
            let id = st.next_id;
            let r = st
                .running
                .as_ref()
                .ok_or_else(|| ProbeErr::Failed("CLI stopped".into()))?;
            (id, r.gen_id, r.output_ended.clone())
        };

        let (msg, matcher) = build(req_id);
        let (tx, rx) = mpsc::channel();
        {
            let mut w = self.waiter.lock().unwrap_or_else(|e| e.into_inner());
            *w = Some(Waiter {
                gen_id,
                matcher,
                tx: tx.clone(),
            });
        }
        if *ended_arc.lock().unwrap_or_else(|e| e.into_inner()) {
            let _ = tx.send(Err("closed without answering".to_string()));
        }

        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(r) = st.running.as_mut()
                && let Ok(line) = serde_json::to_string(&msg)
            {
                let _ = writeln!(r.stdin, "{line}");
                let _ = r.stdin.flush();
            }
        }

        let answer = rx.recv_timeout(Duration::from_secs(timeout_secs));
        {
            let mut w = self.waiter.lock().unwrap_or_else(|e| e.into_inner());
            *w = None;
        }

        match answer {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(err)) => {
                self.close_unlocked();
                Err(ProbeErr::Failed(err))
            }
            Err(_) => {
                self.close_unlocked();
                Err(ProbeErr::Failed(format!("no answer in {timeout_secs} s")))
            }
        }
    }
}
