"""Ask Claude Code and Codex for their plan limits, the same way T3 Code does, and format the answers.

Claude: `claude -p` in stream-json mode with no prompt, control request `get_usage` (no model call, no tokens).
Codex:  `codex app-server`, JSON-RPC `account/rateLimits/read`.
Both CLIs refresh their own logins. The one exception is Claude's free resets (Anthropic's own usage call, like
T3): the Claude login token is read only for those two calls, never saved, logged or refreshed.
"""
import ctypes
import ipaddress
import json
import logging
import math
import os
import queue
import re
import shutil
import subprocess
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from concurrent.futures import ThreadPoolExecutor
from ctypes import wintypes
from dataclasses import asdict, dataclass, field
from datetime import datetime

CREATE_NO_WINDOW = 0x08000000
SESSION_MINS, DAY_MINS, WEEK_MINS = 300, 1440, 10080
PROBE_TIMEOUT = 25  # seconds, same as T3
OPTIONAL = frozenset({'antigravity'})  # hidden everywhere (window, tray, Settings) when not present
log = logging.getLogger('ai-usage.limits')


def shown(provider, state):
    """Whether `provider` should appear in the window, tray, and Settings. Claude and Codex always show in the
    window (with a small card if missing); optional providers show nothing unless available or reporting an error."""
    return provider not in OPTIONAL or (not state.missing and bool(state.rows or state.error))


class ProbeError(Exception):
    """A check failed; the message is shown to the user, so keep it short and plain."""


class Unavailable(ProbeError):
    """The CLI is not installed ('Not installed') or answers that no one is signed in ('Not signed in'): that
    provider gets no tray number, only a small card in the window. Any other failure keeps the last numbers."""


NOT_INSTALLED, NOT_SIGNED_IN = 'Not installed', 'Not signed in'

@dataclass
class Row:
    key: str
    label: str
    used: float  # percent used, 0-100
    resets_at: float | None = None  # epoch seconds
    window_mins: int | None = None


@dataclass
class Account:
    rows: list[Row] = field(default_factory=list)
    who: dict | None = field(default=None, repr=False, compare=False)
    id: str | None = field(default=None, repr=False, compare=False)


@dataclass
class ProviderState:
    rows: list[Row] = field(default_factory=list)
    checked_at: float | None = None  # last successful check
    error: str | None = None  # last attempt's failure, None when it worked
    resets: list['Reset'] = field(default_factory=list)
    missing: str | None = None  # 'Not installed' / 'Not signed in' (see Unavailable) until a check works again
    # {'email', 'plan'} for the hover card (claude_who / codex_who): in memory only, never saved, logged or shown in repr
    account: dict | None = field(default=None, repr=False, compare=False)
    accounts: list[Account] = field(default_factory=list)

    def to_json(self):
        return {'rows': [asdict(r) for r in self.rows], 'checked_at': self.checked_at,
                'resets': [asdict(r) for r in self.resets], 'missing': self.missing}

    @classmethod
    def from_json(cls, d):
        """Rebuild from the cache file; raises TypeError on anything malformed so the caller can drop it."""
        rows = []
        for r in d['rows']:
            used, resets, mins = _num(r['used']), r.get('resets_at'), r.get('window_mins')
            if (not isinstance(r['key'], str) or not isinstance(r['label'], str) or used is None
                    or (resets is not None and _num(resets) is None)
                    or (mins is not None and (not isinstance(mins, int) or isinstance(mins, bool) or mins <= 0))):
                raise TypeError('bad cached row')
            rows.append(Row(r['key'], r['label'], _clamp(used), None if resets is None else float(resets), mins))
        checked = d.get('checked_at')
        if checked is not None and _num(checked) is None:
            raise TypeError('bad cached time')
        resets = []
        for r in d.get('resets') or []:  # files from before free resets have none
            count, exp = r['count'], r.get('expires_at')
            if (not all(isinstance(r.get(k), str) for k in ('provider', 'kind', 'label', 'description'))
                    or not isinstance(count, int) or isinstance(count, bool) or count < 1
                    or (exp is not None and _num(exp) is None)
                    or not (r.get('credit_id') is None or isinstance(r['credit_id'], str))):
                raise TypeError('bad cached reset')
            resets.append(Reset(r['provider'], r['kind'], r['label'], r['description'], count,
                                None if exp is None else float(exp), r.get('credit_id')))
        missing = d.get('missing')  # files from before this have none
        if missing not in (None, NOT_INSTALLED, NOT_SIGNED_IN):
            raise TypeError('bad cached missing')
        return cls(rows=rows, checked_at=checked, resets=resets, missing=missing)


@dataclass
class Reset:
    """One kind of free reset the person can spend, with how many of it are left."""
    provider: str  # 'claude' or 'codex'
    kind: str  # Claude: session/weekly/fable/full; Codex: codex
    label: str
    description: str
    count: int
    expires_at: float | None = None  # epoch seconds of the first one to expire
    credit_id: str | None = None  # Claude: the grant to spend; Codex: None (Codex picks one, like T3)


# ---------- parsing ----------

def _num(v):
    """A finite real number as float, else None (rejects bools, NaN and infinity)."""
    if isinstance(v, (int, float)) and not isinstance(v, bool) and math.isfinite(v):
        return float(v)
    return None


def _clamp(p):
    return max(0.0, min(100.0, p))


def _iso_to_epoch(s):
    if not isinstance(s, str) or not s:
        return None
    try:
        return datetime.fromisoformat(s.replace('Z', '+00:00')).timestamp()
    except ValueError:
        return None


def _spend_percent(rl):
    """Monthly spend row, same rules as T3's readSpendPercent."""
    spend = rl.get('spend')
    if isinstance(spend, dict) and spend.get('enabled') is True:
        used, limit = spend.get('used') or {}, spend.get('limit') or {}
        u, lim = _num(used.get('amount_minor')), _num(limit.get('amount_minor'))
        if (u is not None and lim and lim > 0 and u >= 0 and used.get('currency') == limit.get('currency')
                and used.get('exponent') == limit.get('exponent')):
            return _clamp(u / lim * 100)
    extra = rl.get('extra_usage')
    if isinstance(extra, dict) and extra.get('is_enabled') is True:
        u, lim = _num(extra.get('used_credits')), _num(extra.get('monthly_limit'))
        if u is not None and lim and lim > 0 and u >= 0:
            return _clamp(u / lim * 100)
        p = _num(extra.get('utilization'))
        if p is not None and p >= 0:
            return _clamp(p)
    return None


def parse_claude(resp):
    """`resp` is the get_usage control response payload. Percentages are already 0-100."""
    if not isinstance(resp, dict) or not resp.get('rate_limits_available') or not isinstance(resp.get('rate_limits'), dict):
        raise ProbeError('no limits for this login')
    rl = resp['rate_limits']
    rows = []
    for key, label, mins in (('five_hour', 'Session', SESSION_MINS), ('seven_day', 'Weekly', WEEK_MINS)):
        w = rl.get(key)
        if isinstance(w, dict) and _num(w.get('utilization')) is not None:
            rows.append(Row(key, label, _clamp(w['utilization']), _iso_to_epoch(w.get('resets_at')), mins))
    for e in rl.get('model_scoped') or []:
        if isinstance(e, dict) and isinstance(e.get('display_name'), str) and _num(e.get('utilization')) is not None:
            name = e['display_name'].strip()
            rows.append(Row('seven_day_' + ''.join(c if c.isalnum() else '_' for c in name.lower()),
                            f'Weekly · {name}', _clamp(e['utilization']), _iso_to_epoch(e.get('resets_at')), WEEK_MINS))
    spend = _spend_percent(rl)
    if spend is not None:
        rows.append(Row('monthly_spend', 'Monthly spend', spend))
    if not rows:
        raise ProbeError('no limits for this login')
    return rows


def _window_label(mins):
    if mins == SESSION_MINS:
        return 'Session'
    if mins == WEEK_MINS:
        return 'Weekly'
    if isinstance(mins, int) and mins > 0:
        return f'{mins // 1440}d' if mins % 1440 == 0 else f'{mins // 60}h' if mins % 60 == 0 else f'{mins}m'
    return 'Limit'


def parse_codex(result):
    """`result` is the account/rateLimits/read result. usedPercent is 0-100, resetsAt is epoch seconds."""
    if not isinstance(result, dict):
        raise ProbeError('no limits for this login')
    main = result.get('rateLimits') if isinstance(result.get('rateLimits'), dict) else None
    main_id = (main or {}).get('limitId') or 'codex'
    snaps = result.get('rateLimitsByLimitId')
    snaps = dict(snaps) if isinstance(snaps, dict) and snaps else {}
    if main and main_id not in snaps:
        snaps[main_id] = main
    rows = []
    for lid in sorted(snaps, key=lambda k: k != main_id):  # the main limit first
        snap = snaps[lid]
        if not isinstance(snap, dict):
            continue
        suffix = '' if lid == main_id else f" · {snap.get('limitName') or lid}"
        for slot in ('primary', 'secondary'):
            w = snap.get(slot)
            if isinstance(w, dict) and _num(w.get('usedPercent')) is not None:
                mins = w.get('windowDurationMins') if isinstance(w.get('windowDurationMins'), int) else None
                rows.append(Row(f'{lid}:{slot}', _window_label(mins) + suffix, _clamp(w['usedPercent']),
                                _num(w.get('resetsAt')), mins))
    if not rows:
        raise ProbeError('no limits for this login')
    return rows


_AGY_WINDOWS = {
    '5h': (SESSION_MINS, 'Session'), 'five-hour': (SESSION_MINS, 'Session'), 'five_hour': (SESSION_MINS, 'Session'),
    'five hour limit': (SESSION_MINS, 'Session'), '5 hour limit': (SESSION_MINS, 'Session'),
    '5-hour limit': (SESSION_MINS, 'Session'),
    'daily': (DAY_MINS, 'Daily'), 'day': (DAY_MINS, 'Daily'), 'daily limit': (DAY_MINS, 'Daily'),
    'weekly': (WEEK_MINS, 'Weekly'), 'week': (WEEK_MINS, 'Weekly'), 'weekly limit': (WEEK_MINS, 'Weekly'),
    'monthly': (None, 'Monthly'), 'month': (None, 'Monthly'), 'monthly limit': (None, 'Monthly'),
}
ANTIGRAVITY_PLANS = {
    'free-tier': 'Antigravity Free',
    'g1-pro-tier': 'Google AI Pro',
    'g1-ultra-tier': 'Google AI Ultra',
    'g1-ultra-lite-tier': 'Google AI Ultra Lite',
}


def _antigravity_group_name(name):
    s = _text(name)
    if not s:
        return None
    low = re.sub(r'\s+', ' ', s).lower()
    if low == 'gemini models':
        return 'Gemini'
    if low in ('claude and gpt models', 'claude & gpt models'):
        return 'Claude & GPT'
    return re.sub(r'\s+models$', '', s, flags=re.I).strip() or s


def _antigravity_window(window, display_name):
    for raw in (window, display_name):
        s = _text(raw)
        if not s:
            continue
        norm = re.sub(r'\s*(?:-|:)?\s*remaining$', '', re.sub(r'\s+', ' ', s).lower()).strip()
        if norm in _AGY_WINDOWS:
            return _AGY_WINDOWS[norm]
    return None, _text(display_name) or _text(window) or 'Limit'


def antigravity_plan(tier_id, tier_name=None):
    tid = _text(tier_id)
    if tid and tid.lower() in ANTIGRAVITY_PLANS:
        return ANTIGRAVITY_PLANS[tid.lower()]
    return _text(tier_name) or tid


def parse_antigravity(body):
    """`body` is RetrieveUserQuotaSummary's JSON payload (either hub's `{groups}` or local daemon's `{response: {groups}}`)."""
    if isinstance(body, dict) and 'groups' not in body and isinstance(body.get('response'), dict):
        body = body['response']
    groups = body.get('groups') if isinstance(body, dict) else None
    if not isinstance(groups, list):
        raise ProbeError('no limits for this login')
    rows, seen = [], set()
    ordered = sorted(
        (g for g in groups if isinstance(g, dict)),
        key=lambda g: 0 if 'gemini' in str(g.get('displayName') or g.get('display_name') or '').lower() else 1,
    )
    for g in ordered:
        gname = _antigravity_group_name(g.get('displayName') or g.get('display_name'))
        slug = re.sub(r'[^a-z0-9]+', '_', (gname or 'group').lower()).strip('_') or 'group'
        for b in g.get('buckets') or []:
            if not isinstance(b, dict):
                continue
            frac = _num(b['remainingFraction'] if 'remainingFraction' in b else b.get('remaining_fraction'))
            if frac is None:
                continue
            mins, wlabel = _antigravity_window(b.get('window'), b.get('displayName') or b.get('display_name'))
            key = _text(b.get('bucketId') or b.get('bucket_id')) or f'{slug}:{mins or wlabel.lower()}'
            if key in seen:
                continue
            seen.add(key)
            label = f'{wlabel} · {gname}' if gname else wlabel
            resets = _iso_to_epoch(b.get('resetTime') or b.get('reset_time'))
            rows.append(Row(key, label, _clamp((1.0 - frac) * 100), resets, mins))
    if not rows:
        raise ProbeError('no limits for this login')
    return sorted(rows, key=lambda r: (r.window_mins or math.inf, 0 if r.key.lower().startswith('gemini') else 1))


# ---------- talking to the CLIs ----------

_k32 = ctypes.WinDLL('kernel32', use_last_error=True)
_k32.CreateJobObjectW.restype = wintypes.HANDLE
_k32.CreateJobObjectW.argtypes = [wintypes.LPVOID, wintypes.LPCWSTR]
_k32.SetInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, wintypes.LPVOID, wintypes.DWORD]
_k32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
_k32.TerminateJobObject.argtypes = [wintypes.HANDLE, wintypes.UINT]
_k32.CloseHandle.argtypes = [wintypes.HANDLE]
_ntdll = ctypes.WinDLL('ntdll')
_ntdll.NtResumeProcess.restype, _ntdll.NtResumeProcess.argtypes = ctypes.c_long, [wintypes.HANDLE]
CREATE_SUSPENDED = 0x4


class _JobLimits(ctypes.Structure):  # JOBOBJECT_EXTENDED_LIMIT_INFORMATION
    _fields_ = [('PerProcessUserTimeLimit', ctypes.c_int64), ('PerJobUserTimeLimit', ctypes.c_int64),
                ('LimitFlags', wintypes.DWORD), ('MinimumWorkingSetSize', ctypes.c_size_t),
                ('MaximumWorkingSetSize', ctypes.c_size_t), ('ActiveProcessLimit', wintypes.DWORD),
                ('Affinity', ctypes.c_size_t), ('PriorityClass', wintypes.DWORD), ('SchedulingClass', wintypes.DWORD),
                ('IoCounters', ctypes.c_uint64 * 6), ('ProcessMemoryLimit', ctypes.c_size_t),
                ('JobMemoryLimit', ctypes.c_size_t), ('PeakProcessMemoryUsed', ctypes.c_size_t),
                ('PeakJobMemoryUsed', ctypes.c_size_t)]


def _kill_on_close_job():
    """A Windows job that kills every process in it when it is terminated or its last handle closes
    (including when this app exits or crashes). Children of a process in the job join it automatically."""
    job = _k32.CreateJobObjectW(None, None)
    if not job:
        raise ProbeError('could not set up a check')
    info = _JobLimits(LimitFlags=0x2000)  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    if not _k32.SetInformationJobObject(job, 9, ctypes.byref(info), ctypes.sizeof(info)):  # ExtendedLimitInformation
        _k32.CloseHandle(job)
        raise ProbeError('could not set up a check')
    return job


class _JobAccounting(ctypes.Structure):  # JOBOBJECT_BASIC_ACCOUNTING_INFORMATION
    _fields_ = [('TotalUserTime', ctypes.c_int64), ('TotalKernelTime', ctypes.c_int64),
                ('ThisPeriodTotalUserTime', ctypes.c_int64), ('ThisPeriodTotalKernelTime', ctypes.c_int64),
                ('TotalPageFaultCount', wintypes.DWORD), ('TotalProcesses', wintypes.DWORD),
                ('ActiveProcesses', wintypes.DWORD), ('TotalTerminatedProcesses', wintypes.DWORD)]


class _JobPids(ctypes.Structure):  # JOBOBJECT_BASIC_PROCESS_ID_LIST
    _fields_ = [('Assigned', wintypes.DWORD), ('InList', wintypes.DWORD), ('Ids', ctypes.c_size_t * 512)]


class _MemCounters(ctypes.Structure):  # PROCESS_MEMORY_COUNTERS
    _fields_ = [('cb', wintypes.DWORD), ('PageFaultCount', wintypes.DWORD)] + [
        (n, ctypes.c_size_t) for n in ('PeakWorkingSetSize', 'WorkingSetSize', 'QuotaPeakPagedPoolUsage',
                                       'QuotaPagedPoolUsage', 'QuotaPeakNonPagedPoolUsage', 'QuotaNonPagedPoolUsage',
                                       'PagefileUsage', 'PeakPagefileUsage')]


_k32.QueryInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, wintypes.LPVOID, wintypes.DWORD, wintypes.LPVOID]
_k32.OpenProcess.restype, _k32.OpenProcess.argtypes = wintypes.HANDLE, [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
_k32.K32GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, wintypes.LPVOID, wintypes.DWORD]
_k32.GetExitCodeProcess.restype, _k32.GetExitCodeProcess.argtypes = wintypes.BOOL, [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]


def _pid_alive(pid):
    if not isinstance(pid, int) or isinstance(pid, bool) or pid <= 0:
        return False
    h = _k32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
    if not h:
        return False
    try:
        code = wintypes.DWORD()
        return bool(_k32.GetExitCodeProcess(h, ctypes.byref(code)) and code.value == 259)  # STILL_ACTIVE
    finally:
        _k32.CloseHandle(h)


def working_set_mb(handle):
    m = _MemCounters(cb=ctypes.sizeof(_MemCounters))
    return m.WorkingSetSize / 2 ** 20 if _k32.K32GetProcessMemoryInfo(handle, ctypes.byref(m), m.cb) else 0.0


def _job_usage(job):
    """(CPU seconds, processes ever started, processes running, MB in use now) for everything in a job."""
    a = _JobAccounting()
    if not _k32.QueryInformationJobObject(job, 1, ctypes.byref(a), ctypes.sizeof(a), None):
        return 0.0, 0, 0, 0.0
    mb, ids = 0.0, _JobPids()
    if _k32.QueryInformationJobObject(job, 3, ctypes.byref(ids), ctypes.sizeof(ids), None):
        for pid in ids.Ids[:ids.InList]:
            h = _k32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
            if h:
                mb += working_set_mb(h)
                _k32.CloseHandle(h)
    return (a.TotalUserTime + a.TotalKernelTime) / 1e7, a.TotalProcesses, a.ActiveProcesses, mb


class Session:
    """One CLI kept running between checks, so a check is a single message (about 0.06 s of CPU) instead of a
    fresh start (about 1.4 s of CPU and a rewrite of ~/.claude.json). Restarted after any failure and every
    30 minutes. Everything it starts lives in a kill-on-close job, so nothing outlives this app."""

    MAX_AGE = 1800

    def __init__(self, argv, hello, extra_env=None, name='cli', login=None, greet=None):
        self.argv = argv  # list, or a function returning one (raises ProbeError when the CLI is missing)
        self.hello = hello  # messages sent once after starting
        self.greet = greet  # picks the CLI's answer to `hello` out of a message (None: not it); see greeting()
        self.extra_env = extra_env
        self.name = name
        self.login = login  # function naming who is signed in (None = signed out); raises OSError/ValueError if it can't tell
        self.login_seen = None
        self.lock = threading.Lock()  # one check at a time; held for the whole check
        self.job_lock = threading.Lock()  # guards the job handle and totals; held only for moments
        self.p = self.job = self.waiter = None
        self.started = 0.0
        self.n = 1
        self.starts, self.done_cpu, self.done_procs = 0, 0.0, 0  # totals over copies already closed

    def usage(self):
        """Totals over every copy so far (CPU seconds, copies, processes started) plus what runs now. Never waits
        for a check, so the window can call it."""
        with self.job_lock:
            cpu, procs, running, mb = _job_usage(self.job) if self.job else (0.0, 0, 0, 0.0)
            return {'cpu': self.done_cpu + cpu, 'starts': self.starts, 'procs': self.done_procs + procs,
                    'running': running, 'mb': mb}

    def _start(self, why=''):
        argv = self.argv() if callable(self.argv) else self.argv
        env = dict(os.environ, **self.extra_env) if self.extra_env else None
        job = _kill_on_close_job()
        try:  # started suspended so it can't start anything before it is in the job
            p = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                 env=env, cwd=_work_dir(), creationflags=CREATE_NO_WINDOW | CREATE_SUSPENDED,
                                 text=True, encoding='utf-8', errors='replace')
        except OSError as e:
            _k32.CloseHandle(job)
            raise ProbeError(f'could not start ({e.strerror or e})') from e
        if not _k32.AssignProcessToJobObject(job, int(p._handle)) or _ntdll.NtResumeProcess(int(p._handle)) != 0:
            p.kill()
            p.wait()
            for f in (p.stdin, p.stdout):
                f.close()
            _k32.CloseHandle(job)
            raise ProbeError('could not set up a check')
        with self.job_lock:
            self.p, self.job, self.started = p, job, time.time()
            self.starts += 1
        log.info('%s: started a copy (%s), pid %s', self.name, why or 'first check', p.pid)
        threading.Thread(target=self._read, args=(p,), daemon=True).start()
        self._send(self.hello)

    def _read(self, p):
        for line in p.stdout:
            try:
                msg = json.loads(line)
            except ValueError:
                continue
            g = self.greet(msg) if self.greet and isinstance(msg, dict) else None
            if g is not None:
                p.greeting = g
            w = self.waiter
            if w and w[0] is p and isinstance(msg, dict):
                hit = w[1](msg)
                if hit is not None:
                    w[2].put(hit)
        p.output_ended = True  # per process; set before looking for a waiter, ask() checks it after setting one
        w = self.waiter
        if w and w[0] is p:
            w[2].put(('error', 'closed without answering'))

    def _send(self, msgs):
        try:
            for m in msgs:
                self.p.stdin.write(json.dumps(m) + '\n')
            self.p.stdin.flush()
        except OSError:
            pass  # it exited; the reader reports that

    def ask(self, build, timeout=PROBE_TIMEOUT):
        """build(n) -> (message, match). match(msg) returns ('ok', value), ('error', text) or None."""
        with self.lock:
            login = self._login_now()  # a running copy keeps the account it started with, so a new login restarts it
            if self.p is None or self.p.poll() is not None or login != self.login_seen or \
                    time.time() - self.started > self.MAX_AGE:
                why = ('after a failed check' if self.starts else '') if self.p is None else \
                    f'the last one exited, code {self.p.returncode}' if self.p.poll() is not None else \
                    'the login changed' if login != self.login_seen else 'every 30 min'
                self._close()
                self._start(why)
                self.login_seen = login
            self.n += 1
            msg, match = build(self.n)
            answers = queue.Queue()
            self.waiter = (self.p, match, answers)
            if getattr(self.p, 'output_ended', False):
                answers.put(('error', 'closed without answering'))
            self._send([msg])
            try:
                kind, value = answers.get(timeout=timeout)
            except queue.Empty:
                self._close()
                raise ProbeError(f'no answer in {timeout} s') from None
            finally:
                self.waiter = None
            if kind == 'error':
                self._close()
                raise ProbeError(value)
            return value

    def _login_now(self):
        try:
            return self.login() if self.login else None
        except (OSError, ValueError):
            return self.login_seen  # couldn't tell (say, a file mid-write): keep the running copy

    def close(self):
        with self.lock:
            self._close()

    def greeting(self):
        """The running copy's answer to `hello` (picked by greet), or None. The CLI answers in order, so after a
        check it has arrived."""
        return getattr(self.p, 'greeting', None)

    def _close(self):
        p = self.p
        if p is None:
            return
        try:
            p.stdin.close()
        except OSError:
            pass
        with self.job_lock:
            job, self.p, self.job = self.job, None, None
            _k32.TerminateJobObject(job, 1)  # ends it and everything it started
            cpu, procs, _, _ = _job_usage(job)
            self.done_cpu += cpu
            self.done_procs += procs
            _k32.CloseHandle(job)
        try:
            p.wait(3)
        except subprocess.TimeoutExpired:
            pass


def _work_dir():
    d = os.path.join(os.environ.get('LOCALAPPDATA') or os.path.expanduser('~'), 'AIUsage')
    os.makedirs(d, exist_ok=True)
    return d


def _which(name):
    def argv():
        # On Windows shutil.which looks in the current folder before PATH (even with path=) unless this is set.
        os.environ['NoDefaultCurrentDirectoryInExePath'] = '1'
        exe = shutil.which(name)
        if not exe:
            raise Unavailable(NOT_INSTALLED)
        return [exe]
    return argv


_claude_exe, _codex_exe = _which('claude'), _which('codex')
# Both CLIs update plugins and marketplaces in the background (dozens of `git clone`s, and a restart cuts a
# big clone off so the next start begins it again). Claude: DISABLE_AUTOUPDATER turns its plugin auto-update
# off (it starts after a random delay), and skipping the user settings file skips loading the plugins (the
# login lives elsewhere). Codex: plugins and apps off.
CLAUDE = Session(lambda: _claude_exe() + [
    '-p', '--input-format', 'stream-json', '--output-format', 'stream-json', '--verbose',
    '--setting-sources', 'project', '--settings', '{"disableAllHooks":true}',
    '--strict-mcp-config', '--mcp-config', '{"mcpServers":{}}', '--no-session-persistence'],
    [{'type': 'control_request', 'request_id': 'init', 'request': {'subtype': 'initialize'}}],
    {'ENABLE_CLAUDEAI_MCP_SERVERS': 'false', 'CLAUDE_CODE_AUTO_CONNECT_IDE': '0', 'CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL': '1',
     'DISABLE_AUTOUPDATER': '1'}, name='claude', login=lambda: claude_account(), greet=lambda m: _claude_who(m))
CODEX = Session(lambda: _codex_exe() + ['app-server'] + [
    a for f in ('plugins', 'plugin_discovery_prefetch', 'remote_plugin', 'apps', 'in_app_updates',
                'skill_mcp_dependency_install') for a in ('--disable', f)], [
    {'jsonrpc': '2.0', 'id': 1, 'method': 'initialize', 'params': {'clientInfo': {'name': 'ai-usage', 'version': '1.0'}}},
    {'jsonrpc': '2.0', 'method': 'initialized'},
    {'jsonrpc': '2.0', 'id': 'account', 'method': 'account/read', 'params': {}}],  # who is signed in, as T3 asks
    name='codex', login=lambda: codex_login(),
    greet=lambda m: m['result'] if m.get('id') == 'account' and isinstance(m.get('result'), dict) else None)


def ask_claude():
    """Raw get_usage payload from Claude Code."""
    def build(n):
        rid = f'usage-{n}'

        def match(m):
            r = m.get('response') if m.get('type') == 'control_response' else None
            if not isinstance(r, dict) or r.get('request_id') != rid:
                return None
            if r.get('subtype') == 'error':
                return 'error', str(r.get('error') or 'refused')[:60]
            return 'ok', r.get('response')
        return {'type': 'control_request', 'request_id': rid, 'request': {'subtype': 'get_usage', 'skip_behaviors': True}}, match
    raw = CLAUDE.ask(build)
    if not (isinstance(raw, dict) and raw.get('rate_limits_available')) and claude_signed_out(CLAUDE.greeting()):
        raise Unavailable(NOT_SIGNED_IN)
    return raw


def _claude_who(m):
    """The `account` part of Claude's answer to initialize (who is signed in), or None for any other message."""
    r = m.get('response') if m.get('type') == 'control_response' else None
    if not isinstance(r, dict) or r.get('request_id') != 'init':
        return None
    body = r.get('response')
    return (body.get('account') if isinstance(body, dict) else None) or {}


def claude_signed_out(account):
    """Claude's answer to initialize, signed out: {"tokenSource": "none", "apiProvider": "firstParty"}. An API key
    or another provider (Bedrock, Vertex) is someone signed in, with no plan limits."""
    return (isinstance(account, dict) and account.get('tokenSource') == 'none' and not account.get('apiKeySource')
            and account.get('apiProvider', 'firstParty') == 'firstParty')


# ---------- who is signed in: the hover card's email and plan, read the way T3 reads them ----------
# Both come from answers the CLIs already give (Claude: initialize; Codex: account/read and rateLimits/read).
# They live only in ProviderState.account: never saved, logged or sent anywhere.

def _text(v):
    return v.strip() if isinstance(v, str) and v.strip() else None


CLAUDE_PLANS = {'claudemaxsubscription': 'Max', 'claudemax5xsubscription': 'Max', 'claudemax20xsubscription': 'Ultra',
                'claudeenterprisesubscription': 'Enterprise', 'claudeteamsubscription': 'Team',
                'claudeprosubscription': 'Pro', 'claudefreesubscription': 'Free', 'max': 'Max', 'maxplan': 'Max',
                'max5': 'Max', 'max20': 'Ultra', 'enterprise': 'Enterprise', 'team': 'Team', 'pro': 'Pro',
                'free': 'Free'}
CODEX_PLANS = {'free': 'ChatGPT Free Subscription', 'go': 'ChatGPT Go Subscription', 'plus': 'ChatGPT Plus Subscription',
               'pro': 'ChatGPT Pro 200 Subscription', 'prolite': 'ChatGPT Pro 100 Subscription',
               'promax': 'ChatGPT Pro 500 Subscription',
               'self_serve_business_prolite': 'ChatGPT Business Premium Subscription',
               'team': 'ChatGPT Business Subscription', 'self_serve_business_usage_based': 'ChatGPT Business Subscription',
               'business': 'ChatGPT Business Subscription', 'ent26': 'ChatGPT Enterprise Subscription',
               'enterprise_cbp_automation': 'ChatGPT Enterprise Subscription',
               'enterprise_cbp_usage_based': 'ChatGPT Enterprise Subscription',
               'enterprise': 'ChatGPT Enterprise Subscription', 'edu': 'ChatGPT Edu Subscription',
               'edu_plus': 'ChatGPT Edu Subscription', 'edu_pro': 'ChatGPT Edu Subscription',
               'unknown': 'ChatGPT Subscription'}


def claude_plan(subscription_type):
    """T3's plan name for Claude's subscriptionType ('max' -> 'Claude Max Subscription'), or None."""
    sub = _text(subscription_type)
    if not sub:
        return None
    flat = lambda s: re.sub(r'[\s_-]+', '', s.lower())
    label = CLAUDE_PLANS.get(flat(sub)) or ' '.join(w[0].upper() + w[1:].lower() for w in re.split(r'[\s_-]+', sub) if w)
    n = flat(label)
    if n.startswith('claude'):
        return label if n.endswith('subscription') else f'{label} Subscription'
    return f'Claude {label}' if n.endswith('subscription') else f'Claude {label} Subscription'


def codex_plan(plan_type):
    """T3's plan name for a Codex planType ('plus' -> 'ChatGPT Plus Subscription'), or None for one it doesn't know."""
    return CODEX_PLANS.get(plan_type) if isinstance(plan_type, str) else None


def claude_who(account):
    """{'email', 'plan'} from the `account` part of Claude's answer to initialize, or None."""
    if not isinstance(account, dict):
        return None
    return {'email': _text(account.get('email')), 'plan': claude_plan(account.get('subscriptionType'))}


def codex_who(account_read, result):
    """{'email', 'plan'} for a ChatGPT login: the email from account/read, the plan from the rateLimits/read answer
    (else the account's own planType). None for any other login or an unknown answer."""
    acct = account_read.get('account') if isinstance(account_read, dict) else None
    if not isinstance(acct, dict) or acct.get('type') != 'chatgpt':
        return None
    rl = result.get('rateLimits') if isinstance(result, dict) else None
    usage = rl.get('planType') if isinstance(rl, dict) else None
    return {'email': _text(acct.get('email')),
            'plan': (None if usage == 'unknown' else codex_plan(usage)) or codex_plan(acct.get('planType'))}


CODEX_SIGNED_OUT = 'codex account authentication required'  # an API-key login says 'chatgpt authentication ...'


def ask_codex():
    """Raw account/rateLimits/read result from Codex."""
    def build(n):
        def match(m):
            if m.get('id') != n:
                return None
            if 'error' in m:
                err = m['error']
                return 'error', str(err.get('message') if isinstance(err, dict) else err)[:60]
            return 'ok', m.get('result')
        return {'jsonrpc': '2.0', 'id': n, 'method': 'account/rateLimits/read', 'params': None}, match
    try:
        return CODEX.ask(build)
    except ProbeError as e:
        if str(e).startswith(CODEX_SIGNED_OUT):
            raise Unavailable(NOT_SIGNED_IN) from None
        raise


def fetch_claude():
    return parse_claude(ask_claude())


def _claude_config():
    d = os.environ.get('CLAUDE_CONFIG_DIR')
    return os.path.join(d or os.path.expanduser('~'), '.claude.json')


def claude_account():
    """Id of the signed-in Claude account, from ~/.claude.json (no tokens there). The token file
    (.credentials.json) gets rewritten whenever any Claude session refreshes a sign-in, so it can't tell a switch."""
    try:
        with open(_claude_config(), encoding='utf-8') as f:
            d = json.load(f)
        acc = d.get('oauthAccount') if isinstance(d, dict) else None
    except FileNotFoundError:
        return None
    return acc.get('accountUuid') if isinstance(acc, dict) else None


def codex_login():
    """Change time of Codex's login file; its contents (tokens) are never read.
    shortcut: a token refresh (every few days) also restarts the copy; cheap (4 processes), so not worth reading the token file."""
    try:
        return os.stat(os.path.join(os.environ.get('CODEX_HOME') or os.path.expanduser('~/.codex'), 'auth.json')).st_mtime_ns
    except FileNotFoundError:
        return None  # signed out


def claude_numbers_time(rate_limits):
    """When Anthropic sent the numbers in a get_usage answer, or None if unknown. Claude's usage endpoint often
    answers 429 (too many requests); Claude then answers from the snapshot it saved in ~/.claude.json (up to an
    hour old, shared by every Claude session). The snapshot's time counts only if it holds these same numbers."""
    try:
        with open(_claude_config(), encoding='utf-8') as f:
            snap = json.load(f).get('cachedUsageUtilization', {})
        t, saved = _num(snap.get('fetchedAtMs')), snap.get('utilization')
        same = [_pick(saved.get(k)) == _pick(rate_limits.get(k)) for k in ('five_hour', 'seven_day')]
    except (OSError, ValueError, AttributeError):
        return None
    return t / 1000 if t and all(same) and _pick(rate_limits.get('seven_day')) else None


def _pick(window):
    return (window.get('utilization'), window.get('resets_at')) if isinstance(window, dict) else None


def fetch_claude_dated():
    """(rows, when Anthropic sent them or None if unknown)."""
    raw = ask_claude()
    rows = parse_claude(raw)
    limits = raw.get('rate_limits') if isinstance(raw, dict) else None
    return rows, claude_numbers_time(limits) if isinstance(limits, dict) else None


def numbers_time(state, rows, sent_at, now):
    """The time to show for new rows: when they were sent, else (unknown) unchanged rows keep their known time."""
    if sent_at is not None:
        return min(now, sent_at)
    return state.checked_at if state.checked_at and rows == state.rows else now


def fetch_codex():
    return parse_codex(ask_codex())


def _antigravity_daemon_dirs():
    override = os.environ.get('ANTIGRAVITY_DAEMON_DIR')
    if override:
        return [override]
    base = os.path.join(os.path.expanduser('~'), '.gemini')
    return [os.path.join(base, name, 'daemon') for name in ('antigravity', 'antigravity-ide', 'antigravity-cli')]


def _antigravity_daemons():
    """Live local Antigravity language-server descriptors (`(http_port, csrf_token)`), newest first."""
    found = []
    for folder in _antigravity_daemon_dirs():
        try:
            entries = [e for e in os.scandir(folder) if e.is_file() and e.name.endswith('.json')]
        except OSError:
            continue
        for e in entries:
            try:
                found.append((e.stat().st_mtime_ns, e.path))
            except OSError:
                continue
    found.sort(reverse=True)
    daemons = []
    for _, path in found:
        d = _read_json(path)
        if not isinstance(d, dict):
            continue
        pid, port, csrf = d.get('pid'), d.get('httpPort'), _text(d.get('csrfToken'))
        if (isinstance(port, int) and not isinstance(port, bool) and 1 <= port <= 65535
                and csrf and _pid_alive(pid)):
            daemons.append((port, csrf))
    return daemons


def _antigravity_local_call(port, csrf, method, timeout=5):
    """POST to the local Antigravity language server on loopback. Never leaks `csrf`."""
    url = f'http://127.0.0.1:{port}/exa.language_server_pb.LanguageServerService/{method}'
    req = urllib.request.Request(
        url, method='POST', data=b'{}',
        headers={'Content-Type': 'application/json', 'Connect-Protocol-Version': '1', 'X-Codeium-Csrf-Token': csrf},
    )
    csrf = None
    try:
        try:
            with _urlopen(req, timeout) as r:
                status, raw = r.status, r.read(HUB_MAX_BYTES + 1)
        except urllib.error.HTTPError as e:
            status, raw = e.code, b''
            e.close()
    except Exception as e:  # noqa: BLE001
        raise ProbeError('no answer' if isinstance(e, TimeoutError) or 'timed out' in str(e) else 'unreachable') from None
    finally:
        req = None
    if len(raw) > HUB_MAX_BYTES:
        return status, None
    try:
        return status, json.loads(raw) if raw else None
    except ValueError:
        return status, None


def antigravity_who(status_body):
    """{'email', 'plan'} from GetUserStatus's JSON body, or None."""
    us = status_body.get('userStatus') if isinstance(status_body, dict) else None
    if not isinstance(us, dict):
        return None
    email = _text(us.get('email'))
    tier = us.get('userTier') if isinstance(us.get('userTier'), dict) else None
    plan = antigravity_plan(tier.get('id'), tier.get('name')) if tier else None
    if not plan:
        ps = us.get('planStatus') if isinstance(us.get('planStatus'), dict) else None
        pi = ps.get('planInfo') if isinstance(ps, dict) and isinstance(ps.get('planInfo'), dict) else None
        plan = _text(pi.get('planName')) if pi else None
    return {'email': email, 'plan': plan} if email or plan else None


def fetch_antigravity():
    """Local Antigravity limits and account info `(rows, who)` from a running Antigravity daemon."""
    daemons = _antigravity_daemons()
    if not daemons:
        raise Unavailable(NOT_INSTALLED)
    signed_out = False
    last_err = None
    for port, csrf in daemons:
        try:
            status, body = _antigravity_local_call(port, csrf, 'RetrieveUserQuotaSummary')
        except ProbeError as e:
            if str(e) != 'unreachable':
                last_err = str(e)
            continue
        if status in (401, 403):
            signed_out = True
            continue
        if status != 200:
            last_err = f'Antigravity answered {status}'
            continue
        who = None
        try:
            ust, ubody = _antigravity_local_call(port, csrf, 'GetUserStatus')
            if ust == 200:
                who = antigravity_who(ubody)
        except ProbeError:
            pass
        try:
            rows = parse_antigravity(body)
        except ProbeError as e:
            if who is None:
                signed_out = True
            else:
                last_err = str(e)
            continue
        return rows, who
    if signed_out and not last_err:
        raise Unavailable(NOT_SIGNED_IN)
    if last_err:
        raise ProbeError(last_err)
    raise Unavailable(NOT_INSTALLED)


def close_all():
    CLAUDE.close()
    CODEX.close()


# ---------- what to show ----------

def used_now(row, now):
    """A window that already reset since the check is back to 0% used."""
    return 0.0 if row.resets_at is not None and row.resets_at <= now else row.used


def left_pct(row, now):
    return round(100 - used_now(row, now))


def time_left_frac(row, now):
    """Share of the window's time still left (T3's white marker), or None."""
    if row.resets_at is None or not row.window_mins or row.resets_at <= now:
        return None
    return max(0.0, min(1.0, (row.resets_at - now) / (row.window_mins * 60)))


def pace(row, now):
    """'under' = using slower than time passes, 'over' = faster (may run out before reset), 'on' = about even."""
    t = time_left_frac(row, now)
    if t is None:
        return None
    diff = (100 - used_now(row, now)) - t * 100
    return 'under' if diff > 5 else 'over' if diff < -5 else 'on'


def span(secs):
    """'4d 13h', '18h 3m' or '27m' (T3's duration words)."""
    s = max(0, int(secs))
    d, h, m = s // 86400, s % 86400 // 3600, s % 3600 // 60
    return f'{d}d {h}h' if d else f'{h}h {m}m' if h else f'{m}m'


def countdown(row, now):
    if row.resets_at is None:
        return None
    s = int(row.resets_at - now)
    return 'now' if s <= 0 else span(max(s, 60))


def clock(ts):
    return datetime.fromtimestamp(ts).strftime('%I:%M %p').lstrip('0')


def when(ts, now):
    """T3's date for a time: '2:23 AM' today, 'tomorrow at 2:23 AM', 'yesterday at ...', else '11/19 10:00 PM'."""
    d, today = datetime.fromtimestamp(ts), datetime.fromtimestamp(now)
    days = (d.date() - today.date()).days
    if days == 0:
        return clock(ts)
    if days in (1, -1):
        return f"{'tomorrow' if days == 1 else 'yesterday'} at {clock(ts)}"
    return f"{d.month}/{d.day}{'' if d.year == today.year else f'/{d.year}'} {clock(ts)}"


STALE_SECS = 120  # numbers older than this show their own time ("numbers from 3:00 PM") instead of "checked"


def stale(state, now):
    return bool(state.rows and state.checked_at and not state.error and not state.accounts
                and now - state.checked_at > STALE_SECS)


def tray_row(provider, rows, accounts=()):
    """Claude icon = the 5-hour (Session) limit, or the weekly one when the plan has no 5-hour limit (Ultra);
    Codex icon = 5-hour limit of the main Codex limit, else its first one.
    Hub accounts: only a limit that every account has can be the icon's."""
    if accounts:
        rows = [r for r in rows if all(any(x.key == r.key for x in a.rows) for a in accounts)] or rows
    if provider == 'claude':
        keys = {r.key: r for r in rows}
        return keys.get('five_hour') or keys.get('seven_day')
    if not rows:
        return None
    if provider == 'antigravity':
        gemini = [r for r in rows if r.key.lower().startswith('gemini')] or rows
        return next((r for r in gemini if r.window_mins == SESSION_MINS),
                    next((r for r in rows if r.window_mins == SESSION_MINS), gemini[0]))
    main = [r for r in rows if r.key.split(':')[0] == rows[0].key.split(':')[0]]  # parse_codex puts the main limit first
    return next((r for r in main if r.window_mins == SESSION_MINS), main[0])


def level(left):
    return 'red' if left <= 10 else 'amber' if left <= 25 else 'ok'


TIP_MAX = 127  # Windows' tray hover text buffer holds 128 UTF-16 units including the end marker


def _utf16_len(s):
    return len(s.encode('utf-16-le')) // 2


def tooltip(name, state, now):
    """Hover text, cut to what Windows' tray hover text can hold."""
    if state.missing:
        head = f'{name} · {state.missing.lower()}'
    elif state.error:
        head = f'{name} · check failed: {state.error}'
    elif state.checked_at:
        head = f"{name} · {'numbers from' if stale(state, now) else 'checked'} {clock(state.checked_at)}"
    else:
        head = f'{name} · checking…'
    lines = [head]
    n = sum(r.count for r in state.resets)
    if n:
        lines.append(f"{n} free reset{'s' if n > 1 else ''}")
    for r in state.rows:
        cd = countdown(r, now)
        lines.append(f'{r.label}  {left_pct(r, now)}% left' + (f' · {cd}' if cd else ''))
    text = '\n'.join(lines)
    if _utf16_len(text) <= TIP_MAX:
        return text
    while _utf16_len(text) > TIP_MAX - 1:  # drop whole characters, never half of an emoji's pair
        text = text[:-1]
    return text + '…'


# ---------- free resets ----------
# Codex: the rateLimits/read answer carries them; spending one is the JSON-RPC consume call.
# Claude: Anthropic's own usage call (cedar_ember), the same one T3 makes. It needs Claude's login token, so the
# token rules are strict: read only for these two calls, held in a local, sent only to api.anthropic.com with
# Windows' certificate check and no redirects, never logged, saved, put in an error, or refreshed.

ANTHROPIC = 'https://api.anthropic.com'
CLAUDE_USAGE_URL = ANTHROPIC + '/api/oauth/usage?cedar_ember=1&skip_spend=1'
CLAUDE_READ_SECS = 300  # ask Anthropic at most every 5 minutes (plus Refresh and right after a spend)
_GRANT_ID = re.compile(r'[a-z0-9_-]{1,40}')
_REQUEST_ID = re.compile(r'[A-Za-z0-9_-]{1,64}')
_FULL_TIME = re.compile(r'\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})')
CLAUDE_KINDS = {  # T3's labels and one-line descriptions, in T3's order
    'session': ('5-hour reset', 'Refills your 5-hour limit.'),
    'weekly': ('Weekly reset', 'Refills your weekly limit.'),
    'fable': ('Fable reset', "Refills your Fable allowance and gives back what Fable used on your weekly limit. "
                             "It doesn't reset your whole week."),
    'full': ('Full reset', 'Refills your 5-hour and weekly limits.'),
}
OUTCOMES = {  # what a spend returns -> plain words for the window
    'reset': 'Reset used',
    'nothing': 'Nothing to reset right now',
    'no_credit': 'No resets left',
    'already': 'That reset was already used',
    'cooldown': 'Claude is cooling down, try later',
    'rate_limited': 'Claude is cooling down, try later',
    'signed_out': 'Signed out',
    'unconfirmed': "Couldn't confirm the reset. Refresh to check",
    'refused': "That reset can't be used now. Refresh to check",
    'failed': "Couldn't use the reset. Try again later",
}


def parse_codex_resets(result):
    """Free resets in an account/rateLimits/read result (T3's codexResetCreditsToContract)."""
    summary = result.get('rateLimitResetCredits') if isinstance(result, dict) else None
    if not isinstance(summary, dict):
        return []
    count = summary.get('availableCount')
    if not isinstance(count, int) or isinstance(count, bool) or count < 1:
        return []
    available = [c for c in summary.get('credits') or [] if isinstance(c, dict) and c.get('status') == 'available']
    expiries = [e for e in (_num(c.get('expiresAt')) for c in available) if e is not None]
    first = available[0] if available else {}
    title, desc = first.get('title'), first.get('description')
    return [Reset('codex', 'codex', title.strip() if isinstance(title, str) and title.strip() else 'Codex reset',
                  desc.strip() if isinstance(desc, str) and desc.strip() else 'Refills your Codex limits.',
                  count, min(expiries) if expiries else None)]


def _claude_grant_kind(g):
    if g.get('gives_back_weekly') is True:
        return 'fable'
    if g.get('type') in ('session', 'weekly', 'full'):
        return g['type']
    clears = g.get('clears') if isinstance(g.get('clears'), list) else []
    session, other = 'five_hour' in clears, any(c != 'five_hour' for c in clears)
    return 'session' if session and not other else 'weekly' if other and not session else 'full'


def _future_epoch(s, now):
    if not isinstance(s, str) or not _FULL_TIME.fullmatch(s):
        return None
    try:
        t = datetime.fromisoformat(s.replace('Z', '+00:00')).timestamp()
    except ValueError:
        return None
    return t if t > now else None


def parse_claude_resets(block, now):
    """Free resets in the usage answer's `cedar_ember` block (T3's claudeResetCreditsToContract)."""
    if not isinstance(block, dict) or block.get('eligible') is not True:
        return []
    live = [g for g in block.get('grants') or []
            if isinstance(g, dict) and isinstance(g.get('id'), str) and _GRANT_ID.fullmatch(g['id'])
            and isinstance(g.get('resets_left'), int) and not isinstance(g['resets_left'], bool)
            and g['resets_left'] >= 0 and g.get('paused') is not True and g.get('usable_now') is True
            and (g.get('ends_at') is None or _future_epoch(g['ends_at'], now))]
    if not any(g['id'] == block.get('next_grant_id') for g in live):
        return []  # T3 shows none unless Anthropic names a usable next grant
    out = []
    for kind, (label, desc) in CLAUDE_KINDS.items():
        grants = [g for g in live if g['resets_left'] > 0 and _claude_grant_kind(g) == kind]
        if grants:
            ends = [e for e in (_future_epoch(g.get('ends_at'), now) for g in grants) if e]
            out.append(Reset('claude', kind, label, desc, sum(g['resets_left'] for g in grants),
                             min(ends) if ends else None, grants[0]['id']))
    return out


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):  # a redirect would carry the token to another address
        return None


_opener = None


def _urlopen(req, timeout):
    """The one place a Claude reset call reaches the network. Tests replace it."""
    global _opener
    if _opener is None:
        from .update import TLS  # Windows' own certificate check
        _opener = urllib.request.build_opener(urllib.request.HTTPSHandler(context=TLS), _NoRedirect)
    return _opener.open(req, timeout=timeout)


_version = None


def _claude_version():
    """`claude --version`, asked once per app run, for the user-agent (T3 sends the same)."""
    global _version
    if _version is None:
        try:
            out = subprocess.run(_claude_exe() + ['--version'], capture_output=True, text=True, timeout=15,
                                 creationflags=CREATE_NO_WINDOW, cwd=_work_dir()).stdout.split()
        except (ProbeError, OSError, subprocess.SubprocessError):
            return None  # try again next time
        _version = out[0] if out and re.fullmatch(r'[0-9][0-9A-Za-z.+-]*', out[0]) else ''
    return _version or None


def _claude_dir():
    return os.environ.get('CLAUDE_CONFIG_DIR') or os.path.expanduser('~/.claude')


def _read_json(path):
    try:
        with open(path, encoding='utf-8') as f:
            return json.load(f)
    except (OSError, ValueError):
        return None


def _claude_call(method, url, body, timeout):
    """(HTTP status, JSON body or None) from Anthropic, or None when there is no login to ask with.
    Raises ProbeError on a network failure, with text that never holds the token."""
    if not url.startswith(ANTHROPIC + '/'):
        raise ProbeError('not an Anthropic address')
    version = _claude_version()
    if not version:
        return None
    creds = _read_json(os.path.join(_claude_dir(), '.credentials.json'))
    oauth = creds.get('claudeAiOauth') if isinstance(creds, dict) else None
    token = oauth.get('accessToken') if isinstance(oauth, dict) else None
    token = token.strip() if isinstance(token, str) else ''
    creds = oauth = None
    if not token:
        return None
    req = urllib.request.Request(url, method=method, data=None if body is None else json.dumps(body).encode(),
                                 headers={'authorization': f'Bearer {token}', 'anthropic-beta': 'oauth-2025-04-20',
                                          'user-agent': f'claude-cli/{version} (external, cli)',
                                          'content-type': 'application/json'})
    token = None
    try:
        try:
            with _urlopen(req, timeout) as r:
                status, raw = r.status, r.read()
        except urllib.error.HTTPError as e:
            status, raw = e.code, b''
            e.close()
    except Exception as e:  # noqa: BLE001 - any failure becomes plain words, with the request (and token) dropped
        raise ProbeError('no answer' if isinstance(e, TimeoutError) or 'timed out' in str(e) else 'network error') from None
    finally:
        req = None
    try:
        return status, json.loads(raw) if raw else None
    except ValueError:
        return status, None


_claude_resets = {'at': None, 'value': [], 'account': None, 'lock': threading.Lock()}


def claude_resets(now=None, force=False):
    """Claude's free resets, asking Anthropic at most every 5 minutes (force: Refresh or right after a spend).
    No login or a signed-out answer -> none, quietly. Too many requests or a network failure -> the last answer."""
    now = time.time() if now is None else now
    c = _claude_resets
    try:
        account = claude_account()
    except (OSError, ValueError):
        account = c['account']  # couldn't tell (a file mid-write): keep what we had
    with c['lock']:
        if account != c['account']:  # another account (or signed out): the last one's resets aren't its own
            c['account'], c['value'], force = account, [], True
        if not force and c['at'] is not None and now - c['at'] < CLAUDE_READ_SECS:
            return c['value']
        c['at'] = now
        try:
            got = _claude_call('GET', CLAUDE_USAGE_URL, None, 10)
        except ProbeError as e:
            log.info('claude resets: %s', e)
            return c['value']
        if got is None or got[0] in (401, 403):
            c['value'] = []
        elif got[0] == 200 and isinstance(got[1], dict):
            c['value'] = parse_claude_resets(got[1].get('cedar_ember'), now)
        else:
            log.info('claude resets: answer %s', got[0])
        return c['value']


def use_claude_reset(grant_id, request_id):
    """Spend one Claude reset. request_id is the idempotency key: reuse it to retry the same spend.
    Returns a key of OUTCOMES."""
    if not isinstance(grant_id, str) or not _GRANT_ID.fullmatch(grant_id) or \
            not isinstance(request_id, str) or not _REQUEST_ID.fullmatch(request_id):
        return 'failed'
    acc = _read_json(_claude_config())
    acc = acc.get('oauthAccount') if isinstance(acc, dict) else None
    org = acc.get('organizationUuid') if isinstance(acc, dict) else None
    org = org.strip() if isinstance(org, str) else ''
    if not org:
        return 'signed_out'
    try:
        got = _claude_call('POST', f"{ANTHROPIC}/api/organizations/{urllib.parse.quote(org, safe='')}/reset_rate_limits",
                           {'program': 'cedar_ember', 'grant_id': grant_id, 'request_id': request_id}, 25)
    except ProbeError as e:
        log.info('claude reset spend: %s', e)
        return 'failed'
    if got is None or got[0] in (401, 403):
        return 'signed_out'
    if got[0] == 429:
        return 'rate_limited'
    if got[0] in (400, 404, 410, 422):  # this request refused (say, an expired grant); a retry's first try is unknown
        return 'refused'
    result = got[1].get('result') if got[0] == 200 and isinstance(got[1], dict) else None
    return {'reset': 'reset', 'not_limited': 'nothing', 'already_used': 'already', 'ineligible': 'no_credit',
            'cooldown': 'cooldown', 'unavailable': 'unconfirmed'}.get(result, 'failed')


def use_codex_reset(idempotency_key, credit_id=None):
    """Spend one Codex reset through the running Codex. Reuse the key to retry the same spend."""
    params = {'idempotencyKey': idempotency_key}
    if credit_id:
        params['creditId'] = credit_id

    def build(n):
        def match(m):
            if m.get('id') != n:
                return None
            return ('error', 'refused') if 'error' in m else ('ok', m.get('result'))
        return {'jsonrpc': '2.0', 'id': n, 'method': 'account/rateLimitResetCredit/consume', 'params': params}, match
    try:
        result = CODEX.ask(build)
    except ProbeError as e:
        log.info('codex reset spend: %s', e)
        return 'failed'
    outcome = result.get('outcome') if isinstance(result, dict) else None
    return {'reset': 'reset', 'nothingToReset': 'nothing', 'noCredit': 'no_credit',
            'alreadyRedeemed': 'already'}.get(outcome, 'failed')


def use_reset(reset, key=None):
    """Spend one reset of this kind; pass the same `key` to retry the same spend. Returns a key of OUTCOMES.
    Afterwards Claude's resets are asked again; Codex's come with its next check."""
    key = key or uuid.uuid4().hex
    if reset.provider == 'claude':
        out = use_claude_reset(reset.credit_id, key)
        if out in SPENT:  # gone, even if asking again below fails and keeps the last answer
            with _claude_resets['lock']:
                _claude_resets['value'] = without_one(_claude_resets['value'], reset.kind)
        claude_resets(force=True)
        return out
    return use_codex_reset(key, reset.credit_id)


SPENT = ('reset', 'already')  # outcomes after which that reset is used up
SETTLED = SPENT + ('nothing', 'no_credit')  # outcomes that say for sure what happened to the spend


def without_one(resets, kind):
    """The list with one reset of this kind taken away."""
    return [r if r.kind != kind else Reset(**{**vars(r), 'count': r.count - 1})
            for r in resets if r.kind != kind or r.count > 1]


HUB_READ_SECS = 300
HUB_AGAIN_SECS = 10
HUB_MAX_BYTES = 1 << 20
HUB_USAGE = {'claude': ANTHROPIC + '/api/oauth/usage', 'codex': 'https://chatgpt.com/backend-api/wham/usage'}
HUB_ASKED = {'claude': 'Anthropic', 'codex': 'OpenAI', 'antigravity': 'Google'}
ANTIGRAVITY_QUOTA_URLS = (
    'https://daily-cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary',
    'https://daily-cloudcode-pa.sandbox.googleapis.com/v1internal:retrieveUserQuotaSummary',
    'https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary',
)
ANTIGRAVITY_PLAN_URL = 'https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist'
ANTIGRAVITY_UA = 'antigravity/hub/2.23.0 darwin/arm64'
_hub = {'source': None, 'at': None, 'value': {}, 'errors': {}, 'failed': None, 'lock': threading.Lock()}


class HubRefused(ProbeError):
    pass


HUB_HTTP_ERROR = 'Use https:// for this hub. Plain http is only allowed for localhost or Tailscale (*.ts.net or 100.64.0.0/10).'
_TAILSCALE_NET = ipaddress.IPv4Network('100.64.0.0/10')


def _hub_http_allowed(host):
    if host in ('localhost', '127.0.0.1', '::1'):
        return True
    name = host[:-1] if host.endswith('.') else host
    if name == 'localhost' or (name.endswith('.ts.net') and all(name.split('.'))):
        return True
    try:
        ip = ipaddress.ip_address(host)
    except ValueError:
        return False
    return ip == ipaddress.IPv6Address('::1') or (isinstance(ip, ipaddress.IPv4Address) and ip in _TAILSCALE_NET)


def _hub_split(url):
    try:
        u = urllib.parse.urlsplit(url.strip())
        host = u.hostname
    except (ValueError, AttributeError):
        return None
    if u.scheme not in ('http', 'https') or not host or u.username or u.password:
        return None
    return u


def hub_base(url):
    u = _hub_split(url)
    if not u or (u.scheme == 'http' and not _hub_http_allowed(u.hostname)):
        return None
    return f"{u.scheme}://{u.netloc}{re.sub(r'(/management[.]html)?/*$', '', u.path, flags=re.I)}"


def pool(accounts, now):
    same = {}
    for a in accounts:
        for r in a.rows:
            same.setdefault(r.key, []).append(r)
    rows = []
    for key, group in same.items():
        ahead = [r.resets_at for r in group if r.resets_at is not None and r.resets_at > now]
        rows.append(Row(key, group[0].label, sum(used_now(r, now) for r in group) / len(group),
                        min(ahead) if ahead else None, group[0].window_mins))
    return sorted(rows, key=lambda r: r.window_mins or math.inf)


def _hub_call(base, key, path, body=None):
    req = urllib.request.Request(f'{base}/v0/management/{path}',
                                 data=None if body is None else json.dumps(body).encode(),
                                 headers={'authorization': f'Bearer {key}', 'content-type': 'application/json'})
    try:
        with _urlopen(req, 20) as r:
            raw = r.read(HUB_MAX_BYTES + 1)
    except urllib.error.HTTPError as e:
        code = e.code
        e.close()
        if code in (401, 403):
            raise HubRefused('the hub refused the management key') from None
        raise ProbeError(f'the hub answered {code}') from None
    except Exception:  # noqa: BLE001
        raise ProbeError('the hub did not answer') from None
    finally:
        req = None
    try:
        if len(raw) > HUB_MAX_BYTES:
            raise ValueError
        return json.loads(raw)
    except ValueError:
        raise ProbeError('the hub answer was not understood') from None


def hub_claude_rows(body):
    scoped = []
    for limit in body.get('limits') or []:
        scope = limit.get('scope') if isinstance(limit, dict) and limit.get('kind') == 'weekly_scoped' else None
        model = scope.get('model') if isinstance(scope, dict) else None
        if isinstance(model, dict):
            scoped.append({'display_name': model.get('display_name'), 'utilization': limit.get('percent'),
                           'resets_at': limit.get('resets_at')})
    return parse_claude({'rate_limits_available': True, 'rate_limits': {
        **{k: body.get(k) for k in ('five_hour', 'seven_day', 'spend', 'extra_usage')}, 'model_scoped': scoped}})


def hub_codex_rows(body):
    limit = body.get('rate_limit')
    rows = []
    for slot in ('primary_window', 'secondary_window'):
        w = limit.get(slot) if isinstance(limit, dict) else None
        if isinstance(w, dict) and _num(w.get('used_percent')) is not None:
            secs = _num(w.get('limit_window_seconds'))
            mins = round(secs / 60) if secs and secs >= 60 else None
            rows.append(Row(f'codex:{mins or slot}', _window_label(mins), _clamp(w['used_percent']),
                            _num(w.get('reset_at')), mins))
    if not rows:
        raise ProbeError('no limits for this login')
    return rows


def _antigravity_project(f):
    for box in (f, f.get('metadata'), f.get('attributes')):
        if not isinstance(box, dict):
            continue
        for k in ('project_id', 'projectId', 'gemini_virtual_project'):
            if _text(box.get(k)):
                return _text(box[k])
    return None


def _hub_parse_body(answer):
    body = answer.get('body') if isinstance(answer, dict) else None
    try:
        body = json.loads(body) if isinstance(body, str) else body
    except ValueError:
        body = None
    return body if isinstance(body, dict) else None


def _hub_antigravity_account(base, key, f):
    header = {'Authorization': 'Bearer $TOKEN$', 'Content-Type': 'application/json', 'User-Agent': ANTIGRAVITY_UA}
    project, plan = _antigravity_project(f), None
    try:
        info = _hub_call(base, key, 'api-call', {
            'auth_index': f.get('auth_index'), 'method': 'POST', 'url': ANTIGRAVITY_PLAN_URL, 'header': header,
            'data': json.dumps({'metadata': {'ideType': 'ANTIGRAVITY'}}),
        })
        if isinstance(info, dict) and info.get('status_code') == 200:
            ibody = _hub_parse_body(info)
            if ibody:
                paid = ibody.get('paidTier') or ibody.get('paid_tier')
                cur = ibody.get('currentTier') or ibody.get('current_tier')
                tier = paid if isinstance(paid, dict) and (paid.get('id') or paid.get('name')) else cur
                if isinstance(tier, dict):
                    plan = antigravity_plan(tier.get('id'), tier.get('name'))
                project = project or _text(ibody.get('cloudaicompanionProject'))
    except ProbeError:
        pass
    if not project:
        raise ProbeError('Antigravity account is missing project_id')
    payload = json.dumps({'project': project})
    last_err = None
    for url in ANTIGRAVITY_QUOTA_URLS:
        answer = _hub_call(base, key, 'api-call', {
            'auth_index': f.get('auth_index'), 'method': 'POST', 'url': url, 'header': header, 'data': payload,
        })
        status = answer.get('status_code') if isinstance(answer, dict) else None
        if status != 200:
            said = status if isinstance(status, int) else 'nothing'
            last_err = f'Google answered {said} through the hub'
            continue
        body = _hub_parse_body(answer)
        if not body:
            last_err = 'the hub answer was not understood'
            continue
        try:
            rows = parse_antigravity(body)
        except ProbeError as e:
            last_err = str(e)
            continue
        return Account(rows, {'email': _text(f.get('email')) or _text(f.get('label')), 'plan': plan})
    raise ProbeError(last_err or 'no limits for this login')


def _hub_account(base, key, provider, f):
    if provider == 'antigravity':
        return _hub_antigravity_account(base, key, f)
    token = f.get('id_token') if isinstance(f.get('id_token'), dict) else {}
    header = {'Authorization': 'Bearer $TOKEN$', 'Content-Type': 'application/json'}
    if provider == 'claude':
        header.update({'anthropic-beta': 'oauth-2025-04-20',
                       'User-Agent': f"claude-cli/{_claude_version() or '2.1.280'} (external, cli)"})
    else:
        header.update({'OpenAI-Beta': 'codex-1', 'Originator': 'Codex Desktop'})
        if _text(token.get('chatgpt_account_id')):
            header['Chatgpt-Account-Id'] = token['chatgpt_account_id'].strip()
    answer = _hub_call(base, key, 'api-call', {'auth_index': f.get('auth_index'), 'method': 'GET',
                                              'url': HUB_USAGE[provider], 'header': header})
    status = answer.get('status_code') if isinstance(answer, dict) else None
    if status != 200:
        said = status if isinstance(status, int) else 'nothing'
        raise ProbeError(f'{HUB_ASKED[provider]} answered {said} through the hub')
    body = _hub_parse_body(answer)
    if not body:
        raise ProbeError('the hub answer was not understood')
    if provider == 'claude':
        return Account(hub_claude_rows(body), {'email': _text(f.get('email')), 'plan': None})
    plans = (body.get('plan_type'), token.get('plan_type'), token.get('chatgpt_plan_type'))
    return Account(hub_codex_rows(body), {'email': _text(f.get('email')),
                                          'plan': next((codex_plan(v) for v in plans if codex_plan(v)), None)})


def _hub_read(base, key, old):
    listed = _hub_call(base, key, 'auth-files')
    files = listed.get('files') if isinstance(listed, dict) else None
    if not isinstance(files, list):
        raise ProbeError('the hub answer was not understood')
    files = [f for f in files if isinstance(f, dict) and f.get('provider') in HUB_ASKED and not f.get('disabled')]
    if any(f.get('provider') == 'claude' for f in files):
        _claude_version()

    def read(f):
        try:
            return _hub_account(base, key, f['provider'], f)
        except ProbeError as e:
            return e
    with ThreadPoolExecutor(4) as workers:
        answers = list(workers.map(read, files))
    value, errors, now = {}, {}, time.time()
    for f, account in zip(files, answers):
        provider, fid = f['provider'], f.get('id') or f.get('name')
        if isinstance(account, ProbeError):
            log.info('hub: a %s account: %s', provider, account)
            errors.setdefault(provider, str(account))
            account = next((a for a in old.get(provider, []) if fid is not None and a.id == fid
                            and not any(r.resets_at is not None and r.resets_at <= now for r in a.rows)), None)
            if account is None:
                continue
        account.id = fid
        value.setdefault(provider, []).append(account)
    return value, errors


def hub_unprotected(url):
    u = _hub_split(url)
    return bool(u and u.scheme == 'http' and not _hub_http_allowed(u.hostname))


def hub_accounts(url, key, provider, force=False):
    base = hub_base(url)
    if not base:
        raise ProbeError(HUB_HTTP_ERROR if hub_unprotected(url) else 'the hub address or key is missing')
    if not key:
        raise ProbeError('the hub address or key is missing')
    c = _hub
    with c['lock']:
        now = time.time()
        if c['source'] != (base, key):
            c.update(source=(base, key), at=None, value={}, errors={}, failed=None)
        fresh = lambda at, hold: now - at < HUB_AGAIN_SECS or (not force and now - at < hold)
        if c['failed'] and fresh(*c['failed'][1:]):
            raise type(c['failed'][0])(str(c['failed'][0]))
        if c['at'] is None or not fresh(c['at'], HUB_READ_SECS):
            try:
                c['value'], c['errors'] = _hub_read(base, key, c['value'])
            except ProbeError as e:
                c['at'] = None
                c['failed'] = (e, time.time(), HUB_READ_SECS if isinstance(e, HubRefused) else HUB_AGAIN_SECS)
                raise
            c['at'], c['failed'] = time.time(), None
        accounts, error = list(c['value'].get(provider, [])), c['errors'].get(provider)
        if error and not accounts:
            raise ProbeError(error)
        return accounts, c['at'], error
