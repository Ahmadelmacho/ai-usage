//! Provider probes (Claude Code, Codex, Antigravity), free resets, and multi-account CLIProxyAPI hub.
//! Ports `usage_tray/limits.py` with identical security guarantees (Windows native TLS, no redirects,
//! tokens never logged/saved/leaked).

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::os::windows::process::CommandExt;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::DateTime;
use reqwest::blocking::Client;
use reqwest::redirect::Policy;
use serde_json::{Value, json};
use url::Url;

use crate::models::{
    Account, DAY_MINS, NOT_INSTALLED, NOT_SIGNED_IN, Reset, Row, SESSION_MINS, WEEK_MINS, Who,
    clamp_pct, used_now, without_one,
};
use crate::session::{MatchResult, PROBE_TIMEOUT_SECS, ProbeErr, Session};
use crate::win::{self, CREATE_NO_WINDOW};

const ANTHROPIC: &str = "https://api.anthropic.com";
const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage?cedar_ember=1&skip_spend=1";
const CLAUDE_READ_SECS: f64 = 300.0;
const CODEX_WHAM: &str = "https://chatgpt.com/backend-api/wham";

const HUB_READ_SECS: f64 = 300.0;
const HUB_AGAIN_SECS: f64 = 10.0;
const HUB_MAX_BYTES: usize = 1 << 20;
const ANTIGRAVITY_QUOTA_URLS: [&str; 3] = [
    "https://daily-cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary",
    "https://daily-cloudcode-pa.sandbox.googleapis.com/v1internal:retrieveUserQuotaSummary",
    "https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary",
];
const ANTIGRAVITY_PLAN_URL: &str =
    "https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist";
const ANTIGRAVITY_UA: &str = "antigravity/hub/2.23.0 darwin/arm64";

pub const HUB_HTTP_ERROR: &str = "Use https:// for this hub. Plain http is only allowed for localhost or Tailscale (*.ts.net or 100.64.0.0/10).";

pub fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn http_client(timeout_secs: u64) -> Result<Client, ProbeErr> {
    Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(Policy::none())
        .build()
        .map_err(|_| ProbeErr::Failed("network error".into()))
}

fn read_bounded(resp: reqwest::blocking::Response, max_bytes: usize) -> Result<(u16, Vec<u8>), ProbeErr> {
    use std::io::Read;
    let status = resp.status().as_u16();
    let mut buf = Vec::new();
    resp.take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|_| ProbeErr::Failed("network error".into()))?;
    if buf.len() > max_bytes {
        return Err(ProbeErr::Failed("answer was too large".into()));
    }
    Ok((status, buf))
}

fn text_opt(v: Option<&Value>) -> Option<String> {
    v?.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn num_opt(v: Option<&Value>) -> Option<f64> {
    v?.as_f64().filter(|n| n.is_finite())
}

fn iso_to_epoch(v: Option<&Value>) -> Option<f64> {
    let s = v?.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.timestamp() as f64 + (dt.timestamp_subsec_nanos() as f64 / 1e9))
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn read_json_file(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn which_exe(name: &str) -> Result<String, ProbeErr> {
    // Prevent searching current working directory on Windows
    unsafe {
        std::env::set_var("NoDefaultCurrentDirectoryInExePath", "1");
    }
    which::which(name)
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|_| ProbeErr::Unavailable(NOT_INSTALLED.to_string()))
}

// ---------- Persistent Claude & Codex sessions ----------

pub static CLAUDE_SESSION: LazyLock<Session> = LazyLock::new(|| {
    Session::new(
        || {
            let exe = which_exe("claude")?;
            Ok(vec![
                exe,
                "-p".into(),
                "--input-format".into(),
                "stream-json".into(),
                "--output-format".into(),
                "stream-json".into(),
                "--verbose".into(),
                "--setting-sources".into(),
                "project".into(),
                "--settings".into(),
                r#"{"disableAllHooks":true}"#.into(),
                "--strict-mcp-config".into(),
                "--mcp-config".into(),
                r#"{"mcpServers":{}}"#.into(),
                "--no-session-persistence".into(),
            ])
        },
        vec![json!({
            "type": "control_request",
            "request_id": "init",
            "request": { "subtype": "initialize" }
        })],
        vec![
            ("ENABLE_CLAUDEAI_MCP_SERVERS".into(), "false".into()),
            ("CLAUDE_CODE_AUTO_CONNECT_IDE".into(), "0".into()),
            ("CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL".into(), "1".into()),
            ("DISABLE_AUTOUPDATER".into(), "1".into()),
        ],
        Some(|| claude_account_id()),
        Some(|m: &Value| {
            if m.get("type").and_then(Value::as_str) != Some("control_response") {
                return None;
            }
            let r = m.get("response")?;
            if r.get("request_id").and_then(Value::as_str) != Some("init") {
                return None;
            }
            Some(
                r.get("response")
                    .and_then(|b| b.get("account"))
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            )
        }),
    )
});

pub static CODEX_SESSION: LazyLock<Session> = LazyLock::new(|| {
    Session::new(
        || {
            let exe = which_exe("codex")?;
            let mut argv = vec![exe, "app-server".into()];
            for feat in [
                "plugins",
                "plugin_discovery_prefetch",
                "remote_plugin",
                "apps",
                "in_app_updates",
                "skill_mcp_dependency_install",
            ] {
                argv.push("--disable".into());
                argv.push(feat.into());
            }
            Ok(argv)
        },
        vec![
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "clientInfo": { "name": "ai-usage", "version": "2.0" } }
            }),
            json!({ "jsonrpc": "2.0", "method": "initialized" }),
            json!({ "jsonrpc": "2.0", "id": "account", "method": "account/read", "params": {} }),
        ],
        vec![],
        Some(|| codex_login_stamp()),
        Some(|m: &Value| {
            if m.get("id").and_then(Value::as_str) == Some("account")
                && m.get("result").is_some_and(Value::is_object)
            {
                m.get("result").cloned()
            } else {
                None
            }
        }),
    )
});

pub fn close_all_sessions() {
    CLAUDE_SESSION.close();
    CODEX_SESSION.close();
}

// ---------- Claude Code ----------

fn claude_config_path() -> PathBuf {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(home_dir);
    dir.join(".claude.json")
}

fn claude_creds_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".claude"))
}

fn claude_account_id() -> Result<Option<String>, ()> {
    let path = claude_config_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let val: Value = serde_json::from_str(&text).map_err(|_| ())?;
    Ok(val
        .get("oauthAccount")
        .and_then(|a| a.get("accountUuid"))
        .and_then(Value::as_str)
        .map(str::to_string))
}

fn claude_signed_out(account: Option<&Value>) -> bool {
    let Some(acc) = account.and_then(Value::as_object) else {
        return false;
    };
    let token_src = acc.get("tokenSource").and_then(Value::as_str);
    let api_key = acc.get("apiKeySource").and_then(Value::as_str).filter(|s| !s.is_empty());
    let provider = acc
        .get("apiProvider")
        .and_then(Value::as_str)
        .unwrap_or("firstParty");
    token_src == Some("none") && api_key.is_none() && provider == "firstParty"
}

pub fn claude_plan(subscription_type: Option<&str>) -> Option<String> {
    let sub = subscription_type?.trim();
    if sub.is_empty() {
        return None;
    }
    let flat: String = sub
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '_' | '-'))
        .collect();
    let mapped = match flat.as_str() {
        "claudemaxsubscription" | "claudemax5xsubscription" | "max" | "maxplan" | "max5" => {
            Some("Max")
        }
        "claudemax20xsubscription" | "max20" => Some("Ultra"),
        "claudeenterprisesubscription" | "enterprise" => Some("Enterprise"),
        "claudeteamsubscription" | "team" => Some("Team"),
        "claudeprosubscription" | "pro" => Some("Pro"),
        "claudefreesubscription" | "free" => Some("Free"),
        _ => None,
    };
    let label = match mapped {
        Some(l) => l.to_string(),
        None => sub
            .split(|c: char| c.is_whitespace() || c == '_' || c == '-')
            .filter(|w| !w.is_empty())
            .map(|w| {
                let mut ch = w.chars();
                match ch.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), ch.as_str().to_lowercase()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    };
    let n: String = label
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '_' | '-'))
        .collect();
    if n.starts_with("claude") {
        if n.ends_with("subscription") {
            Some(label)
        } else {
            Some(format!("{label} Subscription"))
        }
    } else if n.ends_with("subscription") {
        Some(format!("Claude {label}"))
    } else {
        Some(format!("Claude {label} Subscription"))
    }
}

pub fn claude_who(account: Option<&Value>) -> Option<Who> {
    let acc = account?.as_object()?;
    let email = text_opt(acc.get("email"));
    let plan = claude_plan(acc.get("subscriptionType").and_then(Value::as_str));
    if email.is_none() && plan.is_none() {
        None
    } else {
        Some(Who { email, plan })
    }
}

fn spend_percent(rl: &Value) -> Option<f64> {
    if let Some(spend) = rl.get("spend").and_then(Value::as_object)
        && spend.get("enabled").and_then(Value::as_bool) == Some(true)
    {
        let used = spend.get("used").and_then(Value::as_object);
        let limit = spend.get("limit").and_then(Value::as_object);
        if let (Some(u_obj), Some(l_obj)) = (used, limit)
            && let (Some(u), Some(lim)) = (
                num_opt(u_obj.get("amount_minor")),
                num_opt(l_obj.get("amount_minor")),
            )
            && lim > 0.0
            && u >= 0.0
            && u_obj.get("currency") == l_obj.get("currency")
            && u_obj.get("exponent") == l_obj.get("exponent")
        {
            return Some(clamp_pct(u / lim * 100.0));
        }
    }
    if let Some(extra) = rl.get("extra_usage").and_then(Value::as_object)
        && extra.get("is_enabled").and_then(Value::as_bool) == Some(true)
    {
        if let (Some(u), Some(lim)) = (
            num_opt(extra.get("used_credits")),
            num_opt(extra.get("monthly_limit")),
        ) && lim > 0.0
            && u >= 0.0
        {
            return Some(clamp_pct(u / lim * 100.0));
        }
        if let Some(p) = num_opt(extra.get("utilization"))
            && p >= 0.0
        {
            return Some(clamp_pct(p));
        }
    }
    None
}

pub fn parse_claude(resp: &Value) -> Result<Vec<Row>, ProbeErr> {
    if resp.get("rate_limits_available").and_then(Value::as_bool) != Some(true) {
        return Err(ProbeErr::Failed("no limits for this login".into()));
    }
    let Some(rl) = resp.get("rate_limits").filter(|v| v.is_object()) else {
        return Err(ProbeErr::Failed("no limits for this login".into()));
    };
    let mut rows = Vec::new();
    for (key, label, mins) in [
        ("five_hour", "Session", SESSION_MINS),
        ("seven_day", "Weekly", WEEK_MINS),
    ] {
        if let Some(w) = rl.get(key)
            && let Some(u) = num_opt(w.get("utilization"))
        {
            rows.push(Row {
                key: key.to_string(),
                label: label.to_string(),
                used: clamp_pct(u),
                resets_at: iso_to_epoch(w.get("resets_at")),
                window_mins: Some(mins),
            });
        }
    }
    if let Some(list) = rl.get("model_scoped").and_then(Value::as_array) {
        for e in list {
            if let (Some(name), Some(u)) = (
                text_opt(e.get("display_name")),
                num_opt(e.get("utilization")),
            ) {
                let slug: String = name
                    .to_lowercase()
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                    .collect();
                rows.push(Row {
                    key: format!("seven_day_{slug}"),
                    label: format!("Weekly · {name}"),
                    used: clamp_pct(u),
                    resets_at: iso_to_epoch(e.get("resets_at")),
                    window_mins: Some(WEEK_MINS),
                });
            }
        }
    }
    if let Some(sp) = spend_percent(rl) {
        rows.push(Row {
            key: "monthly_spend".to_string(),
            label: "Monthly spend".to_string(),
            used: sp,
            resets_at: None,
            window_mins: None,
        });
    }
    if rows.is_empty() {
        return Err(ProbeErr::Failed("no limits for this login".into()));
    }
    Ok(rows)
}

fn pick_win(w: Option<&Value>) -> Option<(Option<f64>, Option<String>)> {
    let obj = w?.as_object()?;
    Some((
        num_opt(obj.get("utilization")),
        obj.get("resets_at").and_then(Value::as_str).map(str::to_string),
    ))
}

fn claude_numbers_time(rate_limits: &Value) -> Option<f64> {
    let cfg = read_json_file(&claude_config_path())?;
    let snap = cfg.get("cachedUsageUtilization")?;
    let t_ms = num_opt(snap.get("fetchedAtMs"))?;
    let saved = snap.get("utilization")?;
    let same_5h = pick_win(saved.get("five_hour")) == pick_win(rate_limits.get("five_hour"));
    let same_7d = pick_win(saved.get("seven_day")) == pick_win(rate_limits.get("seven_day"));
    if t_ms > 0.0 && same_5h && same_7d && pick_win(rate_limits.get("seven_day")).is_some() {
        Some(t_ms / 1000.0)
    } else {
        None
    }
}

pub fn fetch_claude_dated() -> Result<(Vec<Row>, Option<f64>, Option<Who>), ProbeErr> {
    let raw = CLAUDE_SESSION.ask(
        |n| {
            let rid = format!("usage-{n}");
            let msg = json!({
                "type": "control_request",
                "request_id": rid,
                "request": { "subtype": "get_usage", "skip_behaviors": true }
            });
            let rid_match = rid.clone();
            let matcher = Box::new(move |m: &Value| {
                if m.get("type").and_then(Value::as_str) != Some("control_response") {
                    return None;
                }
                let r = m.get("response")?;
                if r.get("request_id").and_then(Value::as_str) != Some(rid_match.as_str()) {
                    return None;
                }
                if r.get("subtype").and_then(Value::as_str) == Some("error") {
                    let err = r
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("refused");
                    return Some(MatchResult::Err(err.chars().take(60).collect()));
                }
                Some(MatchResult::Ok(
                    r.get("response").cloned().unwrap_or(Value::Null),
                ))
            });
            (msg, matcher)
        },
        PROBE_TIMEOUT_SECS,
    )?;

    let greet = CLAUDE_SESSION.greeting();
    if raw.get("rate_limits_available").and_then(Value::as_bool) != Some(true)
        && claude_signed_out(greet.as_ref())
    {
        return Err(ProbeErr::Unavailable(NOT_SIGNED_IN.to_string()));
    }
    let rows = parse_claude(&raw)?;
    let sent_at = raw.get("rate_limits").and_then(claude_numbers_time);
    let who = claude_who(greet.as_ref());
    Ok((rows, sent_at, who))
}

// ---------- Codex ----------

fn codex_login_stamp() -> Result<Option<String>, ()> {
    let base = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".codex"));
    let path = base.join("auth.json");
    match std::fs::metadata(path) {
        Ok(m) => {
            let ns = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos().to_string());
            Ok(ns)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
    }
}

pub fn codex_plan(plan_type: Option<&str>) -> Option<String> {
    let s = match plan_type? {
        "free" => "ChatGPT Free Subscription",
        "go" => "ChatGPT Go Subscription",
        "plus" => "ChatGPT Plus Subscription",
        "pro" => "ChatGPT Pro 200 Subscription",
        "prolite" => "ChatGPT Pro 100 Subscription",
        "promax" => "ChatGPT Pro 500 Subscription",
        "self_serve_business_prolite" => "ChatGPT Business Premium Subscription",
        "team" | "self_serve_business_usage_based" | "business" => "ChatGPT Business Subscription",
        "ent26" | "enterprise_cbp_automation" | "enterprise_cbp_usage_based" | "enterprise" => {
            "ChatGPT Enterprise Subscription"
        }
        "edu" | "edu_plus" | "edu_pro" => "ChatGPT Edu Subscription",
        "unknown" => "ChatGPT Subscription",
        _ => return None,
    };
    Some(s.to_string())
}

pub fn codex_who(account_read: Option<&Value>, result: &Value) -> Option<Who> {
    let acct = account_read?.get("account")?.as_object()?;
    if acct.get("type").and_then(Value::as_str) != Some("chatgpt") {
        return None;
    }
    let usage_plan = result
        .get("rateLimits")
        .and_then(|rl| rl.get("planType"))
        .and_then(Value::as_str);
    let plan = (if usage_plan == Some("unknown") {
        None
    } else {
        codex_plan(usage_plan)
    })
    .or_else(|| codex_plan(acct.get("planType").and_then(Value::as_str)));
    Some(Who {
        email: text_opt(acct.get("email")),
        plan,
    })
}

fn window_label(mins: Option<u32>) -> String {
    match mins {
        Some(SESSION_MINS) => "Session".to_string(),
        Some(WEEK_MINS) => "Weekly".to_string(),
        Some(m) if m > 0 => {
            if m % 1440 == 0 {
                format!("{}d", m / 1440)
            } else if m % 60 == 0 {
                format!("{}h", m / 60)
            } else {
                format!("{m}m")
            }
        }
        _ => "Limit".to_string(),
    }
}

pub fn parse_codex(result: &Value) -> Result<Vec<Row>, ProbeErr> {
    if !result.is_object() {
        return Err(ProbeErr::Failed("no limits for this login".into()));
    }
    let main = result.get("rateLimits").filter(|v| v.is_object());
    let main_id = main
        .and_then(|m| m.get("limitId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("codex")
        .to_string();

    let mut snaps: Vec<(String, &Value)> = Vec::new();
    let mut seen = HashSet::new();
    if let Some(m) = main {
        snaps.push((main_id.clone(), m));
        seen.insert(main_id.clone());
    }
    if let Some(by_id) = result.get("rateLimitsByLimitId").and_then(Value::as_object) {
        let mut keys: Vec<&String> = by_id.keys().collect();
        keys.sort();
        // Put main_id first if it wasn't already added via `rateLimits`
        keys.sort_by_key(|k| *k != &main_id);
        for k in keys {
            if seen.insert(k.clone())
                && let Some(v) = by_id.get(k)
                && v.is_object()
            {
                snaps.push((k.clone(), v));
            }
        }
    }

    let mut rows = Vec::new();
    for (lid, snap) in snaps {
        let suffix = if lid == main_id {
            String::new()
        } else {
            let name = snap
                .get("limitName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&lid);
            format!(" · {name}")
        };
        for slot in ["primary", "secondary"] {
            if let Some(w) = snap.get(slot)
                && let Some(u) = num_opt(w.get("usedPercent"))
            {
                let mins = w
                    .get("windowDurationMins")
                    .and_then(Value::as_u64)
                    .and_then(|m| u32::try_from(m).ok())
                    .filter(|&m| m > 0);
                rows.push(Row {
                    key: format!("{lid}:{slot}"),
                    label: format!("{}{suffix}", window_label(mins)),
                    used: clamp_pct(u),
                    resets_at: num_opt(w.get("resetsAt")),
                    window_mins: mins,
                });
            }
        }
    }
    if rows.is_empty() {
        return Err(ProbeErr::Failed("no limits for this login".into()));
    }
    Ok(rows)
}

pub fn parse_codex_resets(result: &Value) -> Vec<Reset> {
    let Some(summary) = result.get("rateLimitResetCredits").and_then(Value::as_object) else {
        return vec![];
    };
    let Some(count) = summary
        .get("availableCount")
        .and_then(Value::as_u64)
        .and_then(|c| u32::try_from(c).ok())
        .filter(|&c| c >= 1)
    else {
        return vec![];
    };
    vec![codex_reset(count, summary.get("credits"), |c| num_opt(c.get("expiresAt")))]
}

fn codex_reset(count: u32, credits: Option<&Value>, expiry: impl Fn(&Value) -> Option<f64>) -> Reset {
    let available: Vec<&Value> = credits
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|c| c.get("status").and_then(Value::as_str) == Some("available"))
                .collect()
        })
        .unwrap_or_default();
    let expires_at = available
        .iter()
        .filter_map(|c| expiry(c))
        .fold(None, |acc: Option<f64>, t| {
            Some(acc.map_or(t, |cur| cur.min(t)))
        });
    let first = available.first().copied();
    let label = first
        .and_then(|c| text_opt(c.get("title")))
        .unwrap_or_else(|| "Codex reset".to_string());
    let description = first
        .and_then(|c| text_opt(c.get("description")))
        .unwrap_or_else(|| "Refills your Codex limits.".to_string());
    Reset {
        provider: "codex".into(),
        kind: "codex".into(),
        label,
        description,
        count,
        expires_at,
        credit_id: None,
    }
}

pub fn fetch_codex() -> Result<(Vec<Row>, Vec<Reset>, Option<Who>), ProbeErr> {
    let raw = CODEX_SESSION
        .ask(
            |n| {
                let msg = json!({
                    "jsonrpc": "2.0",
                    "id": n,
                    "method": "account/rateLimits/read",
                    "params": Value::Null
                });
                let matcher = Box::new(move |m: &Value| {
                    if m.get("id").and_then(Value::as_u64) != Some(n) {
                        return None;
                    }
                    if let Some(err) = m.get("error") {
                        let text = err
                            .get("message")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| err.to_string());
                        return Some(MatchResult::Err(text.chars().take(60).collect()));
                    }
                    Some(MatchResult::Ok(
                        m.get("result").cloned().unwrap_or(Value::Null),
                    ))
                });
                (msg, matcher)
            },
            PROBE_TIMEOUT_SECS,
        )
        .map_err(|e| {
            if e.message().starts_with("codex account authentication required") {
                ProbeErr::Unavailable(NOT_SIGNED_IN.to_string())
            } else {
                e
            }
        })?;

    let rows = parse_codex(&raw)?;
    let resets = parse_codex_resets(&raw);
    let greet = CODEX_SESSION.greeting();
    let who = codex_who(greet.as_ref(), &raw);
    Ok((rows, resets, who))
}

// ---------- Antigravity (local daemon) ----------

pub fn antigravity_plan(tier_id: Option<&str>, tier_name: Option<&str>) -> Option<String> {
    let tid = tier_id.map(str::trim).filter(|s| !s.is_empty());
    if let Some(id) = tid {
        let mapped = match id.to_lowercase().as_str() {
            "free-tier" => Some("Antigravity Free"),
            "g1-pro-tier" => Some("Google AI Pro"),
            "g1-ultra-tier" => Some("Google AI Ultra"),
            "g1-ultra-lite-tier" => Some("Google AI Ultra Lite"),
            _ => None,
        };
        if let Some(m) = mapped {
            return Some(m.to_string());
        }
    }
    tier_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(tid)
        .map(str::to_string)
}

fn antigravity_group_name(name: Option<&str>) -> Option<String> {
    let s = name?.trim();
    if s.is_empty() {
        return None;
    }
    let low = s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    if low == "gemini models" {
        return Some("Gemini".into());
    }
    if low == "claude and gpt models" || low == "claude & gpt models" {
        return Some("Claude & GPT".into());
    }
    let trimmed = if s.to_lowercase().ends_with(" models") {
        s[..s.len() - 7].trim()
    } else {
        s
    };
    Some(if trimmed.is_empty() { s } else { trimmed }.to_string())
}

fn antigravity_window(window: Option<&str>, display: Option<&str>) -> (Option<u32>, String) {
    for raw in [window, display] {
        let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let mut norm = s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        if let Some(stripped) = norm.strip_suffix("remaining") {
            norm = stripped
                .trim()
                .trim_end_matches(['-', ':'])
                .trim()
                .to_string();
        }
        let hit = match norm.as_str() {
            "5h" | "five-hour" | "five_hour" | "five hour limit" | "5 hour limit"
            | "5-hour limit" => Some((Some(SESSION_MINS), "Session")),
            "daily" | "day" | "daily limit" => Some((Some(DAY_MINS), "Daily")),
            "weekly" | "week" | "weekly limit" => Some((Some(WEEK_MINS), "Weekly")),
            "monthly" | "month" | "monthly limit" => Some((None, "Monthly")),
            _ => None,
        };
        if let Some((m, l)) = hit {
            return (m, l.to_string());
        }
    }
    let fallback = display
        .or(window)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Limit");
    (None, fallback.to_string())
}

pub fn parse_antigravity(mut body: &Value) -> Result<Vec<Row>, ProbeErr> {
    if body.get("groups").is_none()
        && let Some(inner) = body.get("response").filter(|v| v.is_object())
    {
        body = inner;
    }
    let Some(groups) = body.get("groups").and_then(Value::as_array) else {
        return Err(ProbeErr::Failed("no limits for this login".into()));
    };
    let mut ordered: Vec<&Value> = groups.iter().filter(|g| g.is_object()).collect();
    ordered.sort_by_key(|g| {
        let dn = g
            .get("displayName")
            .or_else(|| g.get("display_name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if dn.to_lowercase().contains("gemini") { 0 } else { 1 }
    });

    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for g in ordered {
        let raw_name = g
            .get("displayName")
            .or_else(|| g.get("display_name"))
            .and_then(Value::as_str);
        let gname = antigravity_group_name(raw_name);
        let slug_src = gname.as_deref().unwrap_or("group").to_lowercase();
        let slug: String = slug_src
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect::<String>()
            .trim_matches('_')
            .to_string();
        let slug = if slug.is_empty() { "group".into() } else { slug };

        let Some(buckets) = g.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for b in buckets {
            if !b.is_object() {
                continue;
            }
            let frac = num_opt(b.get("remainingFraction").or_else(|| b.get("remaining_fraction")));
            let Some(frac) = frac else { continue };
            let (mins, wlabel) = antigravity_window(
                b.get("window").and_then(Value::as_str),
                b.get("displayName")
                    .or_else(|| b.get("display_name"))
                    .and_then(Value::as_str),
            );
            let key = text_opt(b.get("bucketId").or_else(|| b.get("bucket_id"))).unwrap_or_else(
                || {
                    if let Some(m) = mins {
                        format!("{slug}:{m}")
                    } else {
                        format!("{slug}:{}", wlabel.to_lowercase())
                    }
                },
            );
            if !seen.insert(key.clone()) {
                continue;
            }
            let label = match &gname {
                Some(gn) => format!("{wlabel} · {gn}"),
                None => wlabel,
            };
            let resets = iso_to_epoch(b.get("resetTime").or_else(|| b.get("reset_time")));
            rows.push(Row {
                key,
                label,
                used: clamp_pct((1.0 - frac) * 100.0),
                resets_at: resets,
                window_mins: mins,
            });
        }
    }
    if rows.is_empty() {
        return Err(ProbeErr::Failed("no limits for this login".into()));
    }
    rows.sort_by_key(|r| {
        (
            r.window_mins.unwrap_or(u32::MAX),
            if r.key.to_lowercase().starts_with("gemini") {
                0
            } else {
                1
            },
        )
    });
    Ok(rows)
}

fn antigravity_who(status_body: &Value) -> Option<Who> {
    let us = status_body.get("userStatus")?.as_object()?;
    let email = text_opt(us.get("email"));
    let tier = us.get("userTier").and_then(Value::as_object);
    let mut plan = tier.and_then(|t| {
        antigravity_plan(
            t.get("id").and_then(Value::as_str),
            t.get("name").and_then(Value::as_str),
        )
    });
    if plan.is_none() {
        plan = us
            .get("planStatus")
            .and_then(|ps| ps.get("planInfo"))
            .and_then(|pi| text_opt(pi.get("planName")));
    }
    if email.is_none() && plan.is_none() {
        None
    } else {
        Some(Who { email, plan })
    }
}

fn antigravity_daemons() -> Vec<(u16, String)> {
    let dirs: Vec<PathBuf> = if let Some(ov) = std::env::var_os("ANTIGRAVITY_DAEMON_DIR") {
        vec![PathBuf::from(ov)]
    } else {
        let base = home_dir().join(".gemini");
        ["antigravity", "antigravity-ide", "antigravity-cli"]
            .iter()
            .map(|n| base.join(n).join("daemon"))
            .collect()
    };
    let mut files: Vec<(u128, PathBuf)> = Vec::new();
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("json")
                && let Ok(meta) = entry.metadata()
                && meta.is_file()
            {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                files.push((mtime, p));
            }
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out = Vec::new();
    for (_, path) in files {
        let Some(d) = read_json_file(&path) else {
            continue;
        };
        let pid = d.get("pid").and_then(Value::as_u64).and_then(|p| u32::try_from(p).ok());
        let port = d
            .get("httpPort")
            .and_then(Value::as_u64)
            .and_then(|p| u16::try_from(p).ok())
            .filter(|&p| p >= 1);
        let csrf = text_opt(d.get("csrfToken"));
        if let (Some(pid), Some(port), Some(csrf)) = (pid, port, csrf)
            && win::pid_alive(pid)
        {
            out.push((port, csrf));
        }
    }
    out
}

fn antigravity_local_call(port: u16, csrf: &str, method: &str) -> Result<(u16, Option<Value>), ProbeErr> {
    let client = http_client(5)?;
    let url = format!("http://127.0.0.1:{port}/exa.language_server_pb.LanguageServerService/{method}");
    let resp = client
        .post(&url)
        .header("Content-Type", "application/json")
        .header("Connect-Protocol-Version", "1")
        .header("X-Codeium-Csrf-Token", csrf)
        .body("{}")
        .send()
        .map_err(|e| {
            if e.is_timeout() {
                ProbeErr::Failed("no answer".into())
            } else {
                ProbeErr::Failed("unreachable".into())
            }
        })?;
    let (status, raw) = read_bounded(resp, HUB_MAX_BYTES)?;
    let body = serde_json::from_slice(&raw).ok();
    Ok((status, body))
}

pub fn fetch_antigravity() -> Result<(Vec<Row>, Option<Who>), ProbeErr> {
    let daemons = antigravity_daemons();
    if daemons.is_empty() {
        return Err(ProbeErr::Unavailable(NOT_INSTALLED.to_string()));
    }
    let mut signed_out = false;
    let mut last_err: Option<String> = None;
    for (port, csrf) in daemons {
        let (status, body) = match antigravity_local_call(port, &csrf, "RetrieveUserQuotaSummary") {
            Ok(v) => v,
            Err(e) => {
                if e.message() != "unreachable" {
                    last_err = Some(e.message().to_string());
                }
                continue;
            }
        };
        if matches!(status, 401 | 403) {
            signed_out = true;
            continue;
        }
        if status != 200 {
            last_err = Some(format!("Antigravity answered {status}"));
            continue;
        }
        let who = antigravity_local_call(port, &csrf, "GetUserStatus")
            .ok()
            .and_then(|(st, ub)| if st == 200 { ub.as_ref().and_then(antigravity_who) } else { None });
        let Some(body) = body else {
            last_err = Some("no limits for this login".into());
            continue;
        };
        match parse_antigravity(&body) {
            Ok(rows) => return Ok((rows, who)),
            Err(e) => {
                if who.is_none() {
                    signed_out = true;
                } else {
                    last_err = Some(e.message().to_string());
                }
            }
        }
    }
    if signed_out && last_err.is_none() {
        return Err(ProbeErr::Unavailable(NOT_SIGNED_IN.to_string()));
    }
    if let Some(err) = last_err {
        return Err(ProbeErr::Failed(err));
    }
    Err(ProbeErr::Unavailable(NOT_INSTALLED.to_string()))
}

// ---------- Free Resets (Claude + Codex) ----------

pub fn outcome_message(outcome: &str) -> &'static str {
    match outcome {
        "reset" => "Reset used",
        "nothing" => "Nothing to reset right now",
        "no_credit" => "No resets left",
        "already" => "That reset was already used",
        "cooldown" | "rate_limited" => "Claude is cooling down, try later",
        "signed_out" => "Signed out",
        "unconfirmed" => "Couldn't confirm the reset. Refresh to check",
        "refused" => "That reset can't be used now. Refresh to check",
        _ => "Couldn't use the reset. Try again later",
    }
}

pub fn is_spent(outcome: &str) -> bool {
    matches!(outcome, "reset" | "already")
}

pub fn is_settled(outcome: &str) -> bool {
    matches!(outcome, "reset" | "already" | "nothing" | "no_credit")
}

static CLAUDE_VERSION: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

fn claude_version() -> Option<String> {
    let mut guard = CLAUDE_VERSION.lock().ok()?;
    if let Some(ref v) = *guard {
        return if v.is_empty() { None } else { Some(v.clone()) };
    }
    let exe = which_exe("claude").ok()?;
    let out = Command::new(exe)
        .arg("--version")
        .current_dir(win::work_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let token = stdout.split_whitespace().next().unwrap_or("");
    let valid = !token.is_empty()
        && token.as_bytes()[0].is_ascii_digit()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'));
    let val = if valid { token.to_string() } else { String::new() };
    *guard = Some(val.clone());
    if val.is_empty() { None } else { Some(val) }
}

fn valid_grant_id(s: &str) -> bool {
    (1..=40).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn valid_request_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn claude_grant_kind(g: &Value) -> &'static str {
    if g.get("gives_back_weekly").and_then(Value::as_bool) == Some(true) {
        return "fable";
    }
    match g.get("type").and_then(Value::as_str) {
        Some("session") => return "session",
        Some("weekly") => return "weekly",
        Some("full") => return "full",
        _ => {}
    }
    let clears: Vec<&str> = g
        .get("clears")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let session = clears.contains(&"five_hour");
    let other = clears.iter().any(|&c| c != "five_hour");
    if session && !other {
        "session"
    } else if other && !session {
        "weekly"
    } else {
        "full"
    }
}

pub fn parse_claude_resets(block: &Value, now: f64) -> Vec<Reset> {
    if block.get("eligible").and_then(Value::as_bool) != Some(true) {
        return vec![];
    }
    let Some(grants) = block.get("grants").and_then(Value::as_array) else {
        return vec![];
    };
    let live: Vec<&Value> = grants
        .iter()
        .filter(|g| {
            let id_ok = g.get("id").and_then(Value::as_str).is_some_and(valid_grant_id);
            let left_ok = g.get("resets_left").and_then(Value::as_u64).is_some();
            let not_paused = g.get("paused").and_then(Value::as_bool) != Some(true);
            let usable = g.get("usable_now").and_then(Value::as_bool) == Some(true);
            let ends_ok = match g.get("ends_at") {
                None | Some(Value::Null) => true,
                Some(v) => iso_to_epoch(Some(v)).is_some_and(|t| t > now),
            };
            id_ok && left_ok && not_paused && usable && ends_ok
        })
        .collect();
    let next_id = block.get("next_grant_id").and_then(Value::as_str);
    if !live.iter().any(|g| g.get("id").and_then(Value::as_str) == next_id) {
        return vec![];
    }
    let kinds = [
        ("session", "5-hour reset", "Refills your 5-hour limit."),
        ("weekly", "Weekly reset", "Refills your weekly limit."),
        (
            "fable",
            "Fable reset",
            "Refills your Fable allowance and gives back what Fable used on your weekly limit. It doesn't reset your whole week.",
        ),
        ("full", "Full reset", "Refills your 5-hour and weekly limits."),
    ];
    let mut out = Vec::new();
    for (kind, label, desc) in kinds {
        let matched: Vec<&&Value> = live
            .iter()
            .filter(|g| {
                g.get("resets_left").and_then(Value::as_u64).unwrap_or(0) > 0
                    && claude_grant_kind(g) == kind
            })
            .collect();
        if !matched.is_empty() {
            let count: u32 = matched
                .iter()
                .filter_map(|g| g.get("resets_left").and_then(Value::as_u64))
                .sum::<u64>() as u32;
            let expires_at = matched
                .iter()
                .filter_map(|g| iso_to_epoch(g.get("ends_at")).filter(|&t| t > now))
                .fold(None, |acc: Option<f64>, t| {
                    Some(acc.map_or(t, |cur| cur.min(t)))
                });
            let credit_id = matched[0].get("id").and_then(Value::as_str).map(str::to_string);
            out.push(Reset {
                provider: "claude".into(),
                kind: kind.into(),
                label: label.into(),
                description: desc.into(),
                count,
                expires_at,
                credit_id,
            });
        }
    }
    out
}

fn claude_oauth_call(
    method: &str,
    url: &str,
    body: Option<&Value>,
    timeout_secs: u64,
) -> Result<Option<(u16, Option<Value>)>, ProbeErr> {
    if !url.starts_with(&format!("{ANTHROPIC}/")) {
        return Err(ProbeErr::Failed("not an Anthropic address".into()));
    }
    let Some(version) = claude_version() else {
        return Ok(None);
    };
    let creds = read_json_file(&claude_creds_dir().join(".credentials.json"));
    let token = creds
        .as_ref()
        .and_then(|c| c.get("claudeAiOauth"))
        .and_then(|o| o.get("accessToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    drop(creds);
    if token.is_empty() {
        return Ok(None);
    }

    let client = http_client(timeout_secs)?;
    let mut req = match method {
        "POST" => client.post(url),
        _ => client.get(url),
    };
    req = req
        .header("authorization", format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("user-agent", format!("claude-cli/{version} (external, cli)"))
        .header("content-type", "application/json");
    drop(token);
    if let Some(b) = body {
        req = req.json(b);
    }
    let resp = req.send().map_err(|e| {
        if e.is_timeout() {
            ProbeErr::Failed("no answer".into())
        } else {
            ProbeErr::Failed("network error".into())
        }
    })?;
    let (status, raw) = read_bounded(resp, HUB_MAX_BYTES)?;
    let parsed = serde_json::from_slice(&raw).ok();
    Ok(Some((status, parsed)))
}

struct ClaudeResetsCache {
    at: Option<f64>,
    value: Vec<Reset>,
    account: Option<String>,
}

static CLAUDE_RESETS: LazyLock<Mutex<ClaudeResetsCache>> = LazyLock::new(|| {
    Mutex::new(ClaudeResetsCache {
        at: None,
        value: vec![],
        account: None,
    })
});

pub fn claude_resets(force: bool) -> Vec<Reset> {
    let now = now_epoch();
    let mut c = CLAUDE_RESETS.lock().unwrap_or_else(|e| e.into_inner());
    let account = claude_account_id().unwrap_or_else(|_| c.account.clone());
    let mut force = force;
    if account != c.account {
        c.account = account;
        c.value.clear();
        force = true;
    }
    if !force && c.at.is_some_and(|t| now - t < CLAUDE_READ_SECS) {
        return c.value.clone();
    }
    c.at = Some(now);
    let Ok(got) = claude_oauth_call("GET", CLAUDE_USAGE_URL, None, 10) else {
        return c.value.clone();
    };
    match got {
        None => c.value.clear(),
        Some((401 | 403, _)) => c.value.clear(),
        Some((200, Some(body))) => {
            c.value = body
                .get("cedar_ember")
                .map(|b| parse_claude_resets(b, now))
                .unwrap_or_default();
        }
        _ => {}
    }
    c.value.clone()
}

fn use_claude_reset(grant_id: &str, request_id: &str) -> &'static str {
    if !valid_grant_id(grant_id) || !valid_request_id(request_id) {
        return "failed";
    }
    let org = read_json_file(&claude_config_path())
        .and_then(|d| {
            d.get("oauthAccount")
                .and_then(|a| a.get("organizationUuid"))
                .and_then(Value::as_str)
                .map(str::trim)
                .map(str::to_string)
        })
        .unwrap_or_default();
    if org.is_empty() {
        return "signed_out";
    }
    // Percent-encode org segment safely
    let safe_org: String = url::form_urlencoded::byte_serialize(org.as_bytes()).collect();
    let url = format!("{ANTHROPIC}/api/organizations/{safe_org}/reset_rate_limits");
    let body = json!({
        "program": "cedar_ember",
        "grant_id": grant_id,
        "request_id": request_id
    });
    let Ok(got) = claude_oauth_call("POST", &url, Some(&body), 25) else {
        return "failed";
    };
    match got {
        None => "signed_out",
        Some((status, answer)) => claude_reset_outcome(status, answer.as_ref()),
    }
}

fn claude_reset_outcome(status: u16, answer: Option<&Value>) -> &'static str {
    match (status, answer) {
        (401 | 403, _) => "signed_out",
        (429, _) => "rate_limited",
        (400 | 404 | 410 | 422, _) => "refused",
        (200, Some(b)) => match b.get("result").and_then(Value::as_str) {
            Some("reset") => "reset",
            Some("not_limited") => "nothing",
            Some("already_used") => "already",
            Some("ineligible") => "no_credit",
            Some("cooldown") => "cooldown",
            Some("unavailable") => "unconfirmed",
            _ => "failed",
        },
        _ => "failed",
    }
}

fn use_codex_reset(idempotency_key: &str, credit_id: Option<&str>) -> &'static str {
    let mut params = serde_json::Map::new();
    params.insert("idempotencyKey".into(), json!(idempotency_key));
    if let Some(cid) = credit_id {
        params.insert("creditId".into(), json!(cid));
    }
    let params_val = Value::Object(params);
    let res = CODEX_SESSION.ask(
        |n| {
            let msg = json!({
                "jsonrpc": "2.0",
                "id": n,
                "method": "account/rateLimitResetCredit/consume",
                "params": params_val
            });
            let matcher = Box::new(move |m: &Value| {
                if m.get("id").and_then(Value::as_u64) != Some(n) {
                    return None;
                }
                if m.get("error").is_some() {
                    return Some(MatchResult::Err("refused".into()));
                }
                Some(MatchResult::Ok(
                    m.get("result").cloned().unwrap_or(Value::Null),
                ))
            });
            (msg, matcher)
        },
        PROBE_TIMEOUT_SECS,
    );
    let Ok(val) = res else { return "failed" };
    match val.get("outcome").and_then(Value::as_str) {
        Some("reset") => "reset",
        Some("nothingToReset") => "nothing",
        Some("noCredit") => "no_credit",
        Some("alreadyRedeemed") => "already",
        _ => "failed",
    }
}

pub fn use_reset(reset: &Reset, key: &str) -> &'static str {
    if reset.provider == "claude" {
        let out = match reset.credit_id.as_deref() {
            Some(gid) => use_claude_reset(gid, key),
            None => "failed",
        };
        if is_spent(out) {
            let mut c = CLAUDE_RESETS.lock().unwrap_or_else(|e| e.into_inner());
            c.value = without_one(&c.value, &reset.kind);
        }
        let _ = claude_resets(true);
        out
    } else {
        use_codex_reset(key, reset.credit_id.as_deref())
    }
}

// ---------- Multi-account CLIProxyAPI Hub ----------

fn hub_http_allowed(host: &str) -> bool {
    let h = host.trim_matches(|c| c == '[' || c == ']');
    if matches!(h, "localhost" | "127.0.0.1" | "::1") {
        return true;
    }
    let name = h.strip_suffix('.').unwrap_or(h);
    if name == "localhost"
        || (name.ends_with(".ts.net") && name.split('.').all(|part| !part.is_empty()))
    {
        return true;
    }
    if let Ok(ip) = h.parse::<IpAddr>() {
        return match ip {
            IpAddr::V6(v6) => v6.is_loopback(),
            IpAddr::V4(v4) => {
                // Tailscale CGNAT range: 100.64.0.0/10
                let oct = v4.octets();
                oct[0] == 100 && (oct[1] & 0b1100_0000) == 64
            }
        };
    }
    false
}

fn hub_parse_url(raw: &str) -> Option<Url> {
    let u = Url::parse(raw.trim()).ok()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    if u.host_str().is_none() || !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    Some(u)
}

pub fn hub_unprotected(raw: &str) -> bool {
    hub_parse_url(raw).is_some_and(|u| {
        u.scheme() == "http" && !u.host_str().is_some_and(hub_http_allowed)
    })
}

pub fn hub_base(raw: &str) -> Option<String> {
    let u = hub_parse_url(raw)?;
    if u.scheme() == "http" && !u.host_str().is_some_and(hub_http_allowed) {
        return None;
    }
    let host = u.host_str()?;
    let netloc = match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    };
    let mut path = u.path().trim_end_matches('/').to_string();
    if path.to_lowercase().ends_with("/management.html") {
        let keep = path.len() - "/management.html".len();
        path.truncate(keep);
    }
    Some(format!("{}://{}{}", u.scheme(), netloc, path))
}

pub fn same_hub_host(a: &str, b: &str) -> bool {
    match (hub_parse_url(a), hub_parse_url(b)) {
        (Some(a), Some(b)) => a.origin() == b.origin(),
        _ => false,
    }
}

pub fn hub_host_display(raw: &str) -> String {
    hub_base(raw)
        .and_then(|b| b.split_once("://").map(|(_, rest)| rest.to_string()))
        .unwrap_or_else(|| raw.to_string())
}

fn hub_call(base: &str, key: &str, path: &str, body: Option<&Value>) -> Result<(Value, bool), ProbeErr> {
    let client = http_client(20)?;
    let url = format!("{base}/v0/management/{path}");
    let mut req = if body.is_some() {
        client.post(&url)
    } else {
        client.get(&url)
    };
    req = req
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json");
    if let Some(b) = body {
        req = req.json(b);
    }
    let resp = req
        .send()
        .map_err(|_| ProbeErr::Failed("the hub did not answer".into()))?;
    let (status, raw) = read_bounded(resp, HUB_MAX_BYTES)?;
    if matches!(status, 401 | 403) {
        return Ok((Value::Null, true)); // refused
    }
    if !(200..300).contains(&status) {
        return Err(ProbeErr::Failed(format!("the hub answered {status}")));
    }
    let parsed: Value = serde_json::from_slice(&raw)
        .map_err(|_| ProbeErr::Failed("the hub answer was not understood".into()))?;
    Ok((parsed, false))
}

fn hub_parse_body(answer: &Value) -> Option<Value> {
    let b = answer.get("body")?;
    if let Some(s) = b.as_str() {
        serde_json::from_str::<Value>(s).ok().filter(Value::is_object)
    } else if b.is_object() {
        Some(b.clone())
    } else {
        None
    }
}

fn hub_claude_rows(body: &Value) -> Result<Vec<Row>, ProbeErr> {
    let mut scoped = Vec::new();
    if let Some(limits) = body.get("limits").and_then(Value::as_array) {
        for limit in limits {
            if limit.get("kind").and_then(Value::as_str) == Some("weekly_scoped")
                && let Some(model) = limit.get("scope").and_then(|s| s.get("model"))
                && model.is_object()
            {
                scoped.push(json!({
                    "display_name": model.get("display_name"),
                    "utilization": limit.get("percent"),
                    "resets_at": limit.get("resets_at"),
                }));
            }
        }
    }
    let synthetic = json!({
        "rate_limits_available": true,
        "rate_limits": {
            "five_hour": body.get("five_hour"),
            "seven_day": body.get("seven_day"),
            "spend": body.get("spend"),
            "extra_usage": body.get("extra_usage"),
            "model_scoped": scoped,
        }
    });
    parse_claude(&synthetic)
}

fn hub_codex_rows(body: &Value) -> Result<Vec<Row>, ProbeErr> {
    let limit = body.get("rate_limit");
    let mut rows = Vec::new();
    for slot in ["primary_window", "secondary_window"] {
        if let Some(w) = limit.and_then(|l| l.get(slot))
            && let Some(u) = num_opt(w.get("used_percent"))
        {
            let mins = num_opt(w.get("limit_window_seconds"))
                .filter(|&s| s >= 60.0)
                .map(|s| (s / 60.0).round() as u32);
            let key = match mins {
                Some(m) => format!("codex:{m}"),
                None => format!("codex:{slot}"),
            };
            rows.push(Row {
                key,
                label: window_label(mins),
                used: clamp_pct(u),
                resets_at: num_opt(w.get("reset_at")),
                window_mins: mins,
            });
        }
    }
    if rows.is_empty() {
        return Err(ProbeErr::Failed("no limits for this login".into()));
    }
    Ok(rows)
}

fn antigravity_project(f: &Value) -> Option<String> {
    for box_val in [Some(f), f.get("metadata"), f.get("attributes")] {
        let Some(obj) = box_val.and_then(Value::as_object) else {
            continue;
        };
        for k in ["project_id", "projectId", "gemini_virtual_project"] {
            if let Some(s) = text_opt(obj.get(k)) {
                return Some(s);
            }
        }
    }
    None
}

fn hub_antigravity_account(base: &str, key: &str, f: &Value) -> Result<Account, ProbeErr> {
    let header = json!({
        "Authorization": "Bearer $TOKEN$",
        "Content-Type": "application/json",
        "User-Agent": ANTIGRAVITY_UA
    });
    let mut project = antigravity_project(f);
    let mut plan = None;
    let plan_req = json!({
        "auth_index": f.get("auth_index"),
        "method": "POST",
        "url": ANTIGRAVITY_PLAN_URL,
        "header": header,
        "data": r#"{"metadata":{"ideType":"ANTIGRAVITY"}}"#
    });
    if let Ok((info, false)) = hub_call(base, key, "api-call", Some(&plan_req))
        && info.get("status_code").and_then(Value::as_u64) == Some(200)
        && let Some(ibody) = hub_parse_body(&info)
    {
        let paid = ibody.get("paidTier").or_else(|| ibody.get("paid_tier"));
        let cur = ibody.get("currentTier").or_else(|| ibody.get("current_tier"));
        let tier = if paid.is_some_and(|p| p.get("id").is_some() || p.get("name").is_some()) {
            paid
        } else {
            cur
        };
        if let Some(t) = tier {
            plan = antigravity_plan(
                t.get("id").and_then(Value::as_str),
                t.get("name").and_then(Value::as_str),
            );
        }
        if project.is_none() {
            project = text_opt(ibody.get("cloudaicompanionProject"));
        }
    }
    let Some(project) = project else {
        return Err(ProbeErr::Failed("Antigravity account is missing project_id".into()));
    };
    let payload = json!({ "project": project }).to_string();
    let mut last_err: Option<String> = None;
    for url in ANTIGRAVITY_QUOTA_URLS {
        let req = json!({
            "auth_index": f.get("auth_index"),
            "method": "POST",
            "url": url,
            "header": header,
            "data": payload
        });
        let (answer, refused) = hub_call(base, key, "api-call", Some(&req))?;
        if refused {
            return Err(ProbeErr::Failed("the hub refused the management key".into()));
        }
        let status = answer.get("status_code").and_then(Value::as_u64);
        if status != Some(200) {
            let said = status.map(|s| s.to_string()).unwrap_or_else(|| "nothing".into());
            last_err = Some(format!("Google answered {said} through the hub"));
            continue;
        }
        let Some(body) = hub_parse_body(&answer) else {
            last_err = Some("the hub answer was not understood".into());
            continue;
        };
        match parse_antigravity(&body) {
            Ok(rows) => {
                return Ok(Account {
                    rows,
                    who: Some(Who {
                        email: text_opt(f.get("email")).or_else(|| text_opt(f.get("label"))),
                        plan,
                    }),
                    id: None,
                    resets: vec![],
                });
            }
            Err(e) => last_err = Some(e.message().to_string()),
        }
    }
    Err(ProbeErr::Failed(
        last_err.unwrap_or_else(|| "no limits for this login".into()),
    ))
}

fn hub_file_id(f: &Value) -> Option<String> {
    text_opt(f.get("id")).or_else(|| text_opt(f.get("name")))
}

fn hub_headers(f: &Value) -> Value {
    let mut header = serde_json::Map::new();
    header.insert("Authorization".into(), json!("Bearer $TOKEN$"));
    header.insert("Content-Type".into(), json!("application/json"));
    if f.get("provider").and_then(Value::as_str) == Some("claude") {
        let ver = claude_version().unwrap_or_else(|| "2.1.280".into());
        header.insert("anthropic-beta".into(), json!("oauth-2025-04-20"));
        header.insert("User-Agent".into(), json!(format!("claude-cli/{ver} (external, cli)")));
    } else {
        header.insert("OpenAI-Beta".into(), json!("codex-1"));
        header.insert("Originator".into(), json!("Codex Desktop"));
        if let Some(cid) = f
            .get("id_token")
            .filter(|v| v.is_object())
            .and_then(|t| text_opt(t.get("chatgpt_account_id")))
        {
            header.insert("Chatgpt-Account-Id".into(), json!(cid));
        }
    }
    Value::Object(header)
}

fn hub_api(
    base: &str,
    key: &str,
    f: &Value,
    method: &str,
    url: &str,
    data: Option<&Value>,
) -> Result<(Option<u64>, Option<Value>), ProbeErr> {
    let mut req = json!({
        "auth_index": f.get("auth_index"),
        "method": method,
        "url": url,
        "header": hub_headers(f),
    });
    if let Some(d) = data {
        req["data"] = json!(d.to_string());
    }
    let (answer, refused) = hub_call(base, key, "api-call", Some(&req))?;
    if refused {
        return Err(ProbeErr::Failed("the hub refused the management key".into()));
    }
    Ok((answer.get("status_code").and_then(Value::as_u64), hub_parse_body(&answer)))
}

fn hub_account(base: &str, key: &str, provider: &str, f: &Value) -> Result<Account, ProbeErr> {
    if provider == "antigravity" {
        return hub_antigravity_account(base, key, f);
    }
    let token = f.get("id_token").filter(|v| v.is_object());
    let target_url = if provider == "claude" {
        CLAUDE_USAGE_URL.to_string()
    } else {
        format!("{CODEX_WHAM}/usage")
    };
    let (status, body) = hub_api(base, key, f, "GET", &target_url, None)?;
    if status != Some(200) {
        let said = status.map(|s| s.to_string()).unwrap_or_else(|| "nothing".into());
        let who = match provider {
            "claude" => "Anthropic",
            "codex" => "OpenAI",
            _ => "Google",
        };
        return Err(ProbeErr::Failed(format!("{who} answered {said} through the hub")));
    }
    let Some(body) = body else {
        return Err(ProbeErr::Failed("the hub answer was not understood".into()));
    };
    if provider == "claude" {
        Ok(Account {
            rows: hub_claude_rows(&body)?,
            who: Some(Who {
                email: text_opt(f.get("email")),
                plan: None,
            }),
            id: None,
            resets: body
                .get("cedar_ember")
                .map(|b| parse_claude_resets(b, now_epoch()))
                .unwrap_or_default(),
        })
    } else {
        let plan = [
            body.get("plan_type").and_then(Value::as_str),
            token.and_then(|t| t.get("plan_type")).and_then(Value::as_str),
            token
                .and_then(|t| t.get("chatgpt_plan_type"))
                .and_then(Value::as_str),
        ]
        .into_iter()
        .find_map(codex_plan);
        Ok(Account {
            rows: hub_codex_rows(&body)?,
            who: Some(Who {
                email: text_opt(f.get("email")),
                plan,
            }),
            id: None,
            resets: hub_codex_resets(base, key, f, &body),
        })
    }
}

fn hub_codex_resets(base: &str, key: &str, f: &Value, usage: &Value) -> Vec<Reset> {
    let count_of = |v: &Value| {
        v.get("available_count")
            .and_then(Value::as_u64)
            .and_then(|c| u32::try_from(c).ok())
    };
    let Some(listed) = usage
        .get("rate_limit_reset_credits")
        .and_then(count_of)
        .filter(|&c| c >= 1)
    else {
        return vec![];
    };
    let details = match hub_api(base, key, f, "GET", &format!("{CODEX_WHAM}/rate-limit-reset-credits"), None) {
        Ok((Some(200), Some(d))) => d,
        _ => Value::Null,
    };
    let count = count_of(&details).unwrap_or(listed);
    if count == 0 {
        return vec![];
    }
    vec![codex_reset(count, details.get("credits"), |c| iso_to_epoch(c.get("expires_at")))]
}

struct HubCache {
    source: Option<(String, String)>,
    at: Option<f64>,
    value: HashMap<String, Vec<Account>>,
    errors: HashMap<String, String>,
    failed: Option<(String, f64, f64)>,
}

static HUB_CACHE: LazyLock<Mutex<HubCache>> = LazyLock::new(|| {
    Mutex::new(HubCache {
        source: None,
        at: None,
        value: HashMap::new(),
        errors: HashMap::new(),
        failed: None,
    })
});

pub fn hub_accounts(
    url: &str,
    key: &str,
    provider: &str,
    force: bool,
) -> Result<(Vec<Account>, Option<f64>, Option<String>), ProbeErr> {
    let Some(base) = hub_base(url) else {
        let msg = if hub_unprotected(url) {
            HUB_HTTP_ERROR
        } else {
            "the hub address or key is missing"
        };
        return Err(ProbeErr::Failed(msg.into()));
    };
    if key.is_empty() {
        return Err(ProbeErr::Failed("the hub address or key is missing".into()));
    }
    let mut c = HUB_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let now = now_epoch();
    let src = (base.clone(), key.to_string());
    if c.source.as_ref() != Some(&src) {
        c.source = Some(src);
        c.at = None;
        c.value.clear();
        c.errors.clear();
        c.failed = None;
    }
    let is_fresh = |at: f64, hold: f64| now - at < HUB_AGAIN_SECS || (!force && now - at < hold);
    if let Some((ref msg, at, hold)) = c.failed
        && is_fresh(at, hold)
    {
        return Err(ProbeErr::Failed(msg.clone()));
    }
    if c.at.is_none_or(|t| !is_fresh(t, HUB_READ_SECS)) {
        match hub_call(&base, key, "auth-files", None) {
            Ok((_, true)) => {
                let msg = "the hub refused the management key".to_string();
                c.at = None;
                c.failed = Some((msg.clone(), now_epoch(), HUB_READ_SECS));
                return Err(ProbeErr::Failed(msg));
            }
            Ok((listed, false)) => {
                let Some(raw_files) = listed.get("files").and_then(Value::as_array) else {
                    let msg = "the hub answer was not understood".to_string();
                    c.at = None;
                    c.failed = Some((msg.clone(), now_epoch(), HUB_AGAIN_SECS));
                    return Err(ProbeErr::Failed(msg));
                };
                let files: Vec<Value> = raw_files
                    .iter()
                    .filter(|f| {
                        f.is_object()
                            && matches!(
                                f.get("provider").and_then(Value::as_str),
                                Some("claude" | "codex" | "antigravity")
                            )
                            && f.get("disabled").and_then(Value::as_bool) != Some(true)
                    })
                    .cloned()
                    .collect();
                if files
                    .iter()
                    .any(|f| f.get("provider").and_then(Value::as_str) == Some("claude"))
                {
                    let _ = claude_version();
                }

                // Fetch accounts in parallel (bounded by thread scope)
                let results: Vec<Result<Account, ProbeErr>> = std::thread::scope(|s| {
                    let handles: Vec<_> = files
                        .iter()
                        .map(|f| {
                            let b = base.as_str();
                            let p = f.get("provider").and_then(Value::as_str).unwrap_or("");
                            s.spawn(move || hub_account(b, key, p, f))
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| {
                            h.join()
                                .unwrap_or_else(|_| Err(ProbeErr::Failed("hub worker failed".into())))
                        })
                        .collect()
                });

                let mut next_val: HashMap<String, Vec<Account>> = HashMap::new();
                let mut next_err: HashMap<String, String> = HashMap::new();
                let ts_now = now_epoch();
                for (f, res) in files.iter().zip(results) {
                    let prov = f.get("provider").and_then(Value::as_str).unwrap_or("").to_string();
                    let fid = hub_file_id(f);
                    match res {
                        Ok(mut acct) => {
                            acct.id = fid;
                            next_val.entry(prov).or_default().push(acct);
                        }
                        Err(e) => {
                            next_err.entry(prov.clone()).or_insert_with(|| e.message().to_string());
                            if let Some(ref id) = fid
                                && let Some(prev) = c.value.get(&prov).and_then(|list| {
                                    list.iter().find(|a| {
                                        a.id.as_deref() == Some(id.as_str())
                                            && !a
                                                .rows
                                                .iter()
                                                .any(|r| r.resets_at.is_some_and(|t| t <= ts_now))
                                    })
                                })
                            {
                                // Keep still-valid cached rows for this account
                                let mut kept = prev.clone();
                                for r in &mut kept.rows {
                                    r.used = used_now(r, ts_now);
                                }
                                next_val.entry(prov).or_default().push(kept);
                            }
                        }
                    }
                }
                c.value = next_val;
                c.errors = next_err;
                c.at = Some(now_epoch());
                c.failed = None;
            }
            Err(e) => {
                let msg = e.message().to_string();
                c.at = None;
                c.failed = Some((msg.clone(), now_epoch(), HUB_AGAIN_SECS));
                return Err(ProbeErr::Failed(msg));
            }
        }
    }

    let accounts = c.value.get(provider).cloned().unwrap_or_default();
    let error = c.errors.get(provider).cloned();
    if accounts.is_empty()
        && let Some(err) = error
    {
        return Err(ProbeErr::Failed(err));
    }
    Ok((accounts, c.at, error))
}

pub fn hub_use_reset(hub_url: &str, key: &str, account: &str, reset: &Reset, request_id: &str) -> &'static str {
    let out = hub_spend(hub_url, key, account, reset, request_id).unwrap_or("failed");
    if is_settled(out) {
        let mut c = HUB_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        c.at = None;
        if is_spent(out)
            && let Some(acc) = c
                .value
                .get_mut(&reset.provider)
                .and_then(|list| list.iter_mut().find(|a| a.id.as_deref() == Some(account)))
        {
            acc.resets = without_one(&acc.resets, &reset.kind);
        }
    }
    out
}

fn hub_spend(hub_url: &str, key: &str, account: &str, reset: &Reset, request_id: &str) -> Result<&'static str, ProbeErr> {
    let Some(base) = hub_base(hub_url) else {
        return Ok("failed");
    };
    if !valid_request_id(request_id) {
        return Ok("failed");
    }
    let (listed, refused) = hub_call(&base, key, "auth-files", None)?;
    if refused {
        return Ok("failed");
    }
    let Some(f) = listed.get("files").and_then(Value::as_array).and_then(|files| {
        files.iter().find(|f| {
            f.get("provider").and_then(Value::as_str) == Some(reset.provider.as_str())
                && f.get("disabled").and_then(Value::as_bool) != Some(true)
                && hub_file_id(f).as_deref() == Some(account)
        })
    }) else {
        return Ok("signed_out");
    };
    match reset.provider.as_str() {
        "claude" => {
            let Some(grant_id) = reset.credit_id.as_deref().filter(|g| valid_grant_id(g)) else {
                return Ok("failed");
            };
            let org = match hub_api(&base, key, f, "GET", &format!("{ANTHROPIC}/api/oauth/profile"), None)? {
                (Some(401 | 403), _) => return Ok("signed_out"),
                (Some(200), profile) => profile.and_then(|p| text_opt(p.get("organization")?.get("uuid"))),
                _ => return Ok("failed"),
            };
            let Some(org) = org else {
                return Ok("signed_out");
            };
            let safe_org: String = url::form_urlencoded::byte_serialize(org.as_bytes()).collect();
            let body = json!({
                "program": "cedar_ember",
                "grant_id": grant_id,
                "request_id": request_id
            });
            let reset_url = format!("{ANTHROPIC}/api/organizations/{safe_org}/reset_rate_limits");
            let (status, answer) = hub_api(&base, key, f, "POST", &reset_url, Some(&body))?;
            Ok(status
                .and_then(|s| u16::try_from(s).ok())
                .map_or("failed", |s| claude_reset_outcome(s, answer.as_ref())))
        }
        "codex" => {
            let mut body = json!({ "redeem_request_id": request_id });
            if let Some(cid) = reset.credit_id.as_deref() {
                body["credit_id"] = json!(cid);
            }
            let consume_url = format!("{CODEX_WHAM}/rate-limit-reset-credits/consume");
            let (status, answer) = hub_api(&base, key, f, "POST", &consume_url, Some(&body))?;
            Ok(match status {
                Some(401 | 403) => "signed_out",
                Some(400 | 404 | 409 | 410 | 422) => "refused",
                Some(200..=299) => match answer.as_ref().and_then(|b| b.get("code")).and_then(Value::as_str) {
                    Some("reset") => "reset",
                    Some("nothing_to_reset") => "nothing",
                    Some("no_credit") => "no_credit",
                    Some("already_redeemed") => "already",
                    _ => "failed",
                },
                _ => "failed",
            })
        }
        _ => Ok("failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    static HUB_TURN: Mutex<()> = Mutex::new(());

    fn fake_hub(answer: impl Fn(&str, &Value) -> Value + Send + 'static) -> (String, mpsc::Receiver<(String, Value)>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake hub");
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let (seen, requests) = mpsc::channel();
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let (head, body) = loop {
                    let n = s.read(&mut buf).unwrap_or(0);
                    raw.extend_from_slice(&buf[..n]);
                    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
                        if n == 0 {
                            break (String::new(), Value::Null);
                        }
                        continue;
                    };
                    let head = String::from_utf8_lossy(&raw[..end]).to_lowercase();
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if raw.len() >= end + 4 + len || n == 0 {
                        let body = raw.get(end + 4..end + 4 + len).unwrap_or_default();
                        break (head, serde_json::from_slice(body).unwrap_or(Value::Null));
                    }
                };
                let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let reply = answer(&path, &body).to_string();
                let _ = seen.send((path, body));
                let _ = s.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                        reply.len()
                    )
                    .as_bytes(),
                );
            }
        });
        (url, requests)
    }

    fn upstream(body: Value) -> Value {
        json!({ "status_code": 200, "body": body.to_string() })
    }

    #[test]
    fn hub_accounts_carry_their_own_banked_resets() {
        let _turn = HUB_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let (url, requests) = fake_hub(|path, req| {
            if path.ends_with("/auth-files") {
                return json!({ "files": [
                    { "id": "cl-1", "provider": "claude", "auth_index": 0, "email": "one@example.com" },
                    { "id": "cx-1", "provider": "codex", "auth_index": 1, "email": "two@example.com" },
                    { "id": "cx-2", "provider": "codex", "auth_index": 2, "email": "three@example.com" }
                ]});
            }
            let target = req["url"].as_str().unwrap_or("");
            upstream(match req["auth_index"].as_u64() {
                Some(0) => json!({
                    "five_hour": { "utilization": 10.0, "resets_at": "2035-01-01T00:00:00Z" },
                    "cedar_ember": {
                        "eligible": true,
                        "next_grant_id": "grant_a",
                        "grants": [{
                            "id": "grant_a", "type": "full", "resets_left": 2,
                            "paused": false, "usable_now": true, "ends_at": "2035-01-01T00:00:00Z"
                        }]
                    }
                }),
                Some(1) if target.ends_with("/rate-limit-reset-credits") => json!({
                    "credits": [
                        { "id": "old", "status": "redeemed", "expires_at": "2034-01-01T00:00:00Z", "title": "Used reset" },
                        {
                            "id": "c1", "reset_type": "codex_rate_limits", "status": "available",
                            "granted_at": "2034-12-01T00:00:00Z", "expires_at": "2035-01-02T00:00:00Z",
                            "title": "Full reset", "description": "Clears your Codex limits."
                        }
                    ],
                    "available_count": 1,
                    "total_earned_count": 0
                }),
                i => json!({
                    "rate_limit": {
                        "primary_window": { "used_percent": 5.0, "limit_window_seconds": 18000, "reset_at": 1900000000 }
                    },
                    "rate_limit_reset_credits": {
                        "available_count": if i == Some(1) { 1 } else { 0 },
                        "applicable_available_count": 0
                    }
                }),
            })
        });

        let (claude, _, err) = hub_accounts(&url, "test-key", "claude", true).expect("claude accounts");
        assert!(err.is_none());
        let (codex, _, err) = hub_accounts(&url, "test-key", "codex", false).expect("codex accounts");
        assert!(err.is_none());

        assert_eq!(claude.len(), 1);
        assert_eq!(claude[0].resets.len(), 1);
        assert_eq!(claude[0].resets[0].kind, "full");
        assert_eq!(claude[0].resets[0].count, 2);
        assert_eq!(claude[0].resets[0].credit_id.as_deref(), Some("grant_a"));

        assert_eq!(codex.len(), 2);
        assert_eq!(codex[0].id.as_deref(), Some("cx-1"));
        assert_eq!(
            codex[0].resets,
            [Reset {
                provider: "codex".into(),
                kind: "codex".into(),
                label: "Full reset".into(),
                description: "Clears your Codex limits.".into(),
                count: 1,
                expires_at: Some(2_051_308_800.0),
                credit_id: None,
            }]
        );
        assert!(codex[1].resets.is_empty());

        let calls: Vec<Value> = requests.try_iter().map(|(_, body)| body).collect();
        let urls_for = |index: u64| -> Vec<String> {
            calls
                .iter()
                .filter(|c| c["auth_index"].as_u64() == Some(index))
                .filter_map(|c| c["url"].as_str().map(str::to_string))
                .collect()
        };
        assert!(!urls_for(0).is_empty() && urls_for(0).iter().all(|u| u == CLAUDE_USAGE_URL));
        assert!(urls_for(1).iter().any(|u| u.ends_with("/wham/rate-limit-reset-credits")));
        assert!(!urls_for(2).is_empty() && urls_for(2).iter().all(|u| u.ends_with("/wham/usage")));
    }

    fn api_calls(requests: &mpsc::Receiver<(String, Value)>) -> Vec<Value> {
        requests
            .try_iter()
            .filter(|(path, _)| path.ends_with("/api-call"))
            .map(|(_, body)| body)
            .collect()
    }

    #[test]
    fn hub_spends_a_codex_reset_on_the_named_account() {
        let _turn = HUB_TURN.lock().unwrap_or_else(|e| e.into_inner());
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let consumed = Arc::new(AtomicBool::new(false));
        let spent = consumed.clone();
        let (url, requests) = fake_hub(move |path, req| {
            if path.ends_with("/auth-files") {
                return json!({ "files": [
                    { "id": "cx-other", "provider": "codex", "auth_index": 7 },
                    { "id": "cx-1", "provider": "codex", "auth_index": 3 }
                ]});
            }
            let target = req["url"].as_str().unwrap_or("");
            if target.ends_with("/usage") && req["auth_index"] == 3 && spent.load(Ordering::SeqCst) {
                return json!({ "status_code": 500, "body": "{}" });
            }
            upstream(if target.ends_with("/consume") {
                spent.store(true, Ordering::SeqCst);
                let nothing = req["data"].as_str().unwrap_or("").contains("key-nothing");
                json!({ "code": if nothing { "nothing_to_reset" } else { "reset" }, "windows_reset": 1 })
            } else if target.ends_with("/rate-limit-reset-credits") {
                json!({ "credits": [{ "id": "c1", "status": "available", "title": "Full reset" }], "available_count": 1 })
            } else {
                json!({
                    "rate_limit": {
                        "primary_window": { "used_percent": 5.0, "limit_window_seconds": 18000, "reset_at": 1900000000 }
                    },
                    "rate_limit_reset_credits": { "available_count": if spent.load(Ordering::SeqCst) { 0 } else { 1 } }
                })
            })
        });
        let banked = |force: bool| -> u32 {
            let (accounts, _, _) = hub_accounts(&url, "test-key", "codex", force).expect("codex accounts");
            let mine = accounts.iter().find(|a| a.id.as_deref() == Some("cx-1")).expect("cx-1 listed");
            mine.resets.iter().map(|r| r.count).sum()
        };
        let reset = Reset {
            provider: "codex".into(),
            kind: "codex".into(),
            label: "Full reset".into(),
            description: String::new(),
            count: 1,
            expires_at: None,
            credit_id: None,
        };

        assert_eq!(banked(true), 1);
        assert_eq!(hub_use_reset(&url, "test-key", "cx-1", &reset, "key-reset"), "reset");
        assert!(consumed.load(Ordering::SeqCst));
        assert_eq!(banked(false), 0, "a used reset stays gone when the next read of that account fails");
        assert_eq!(hub_use_reset(&url, "test-key", "cx-1", &reset, "key-nothing"), "nothing");

        let consumes: Vec<Value> = api_calls(&requests)
            .into_iter()
            .filter(|c| c["url"].as_str().is_some_and(|u| u.ends_with("/consume")))
            .collect();
        assert_eq!(consumes.len(), 2);
        assert_eq!(consumes[0]["auth_index"], 3);
        assert_eq!(consumes[0]["method"], "POST");
        assert_eq!(consumes[0]["url"], "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits/consume");
        let data: Value = serde_json::from_str(consumes[0]["data"].as_str().unwrap()).unwrap();
        assert_eq!(data, json!({ "redeem_request_id": "key-reset" }));
    }

    #[test]
    fn hub_spends_a_claude_reset_on_the_named_account() {
        let _turn = HUB_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let (url, requests) = fake_hub(|path, req| {
            if path.ends_with("/auth-files") {
                return json!({ "files": [
                    { "id": "cl-other", "provider": "claude", "auth_index": 9 },
                    { "id": "cl-1", "provider": "claude", "auth_index": 4 }
                ]});
            }
            if req["url"].as_str().is_some_and(|u| u.ends_with("/api/oauth/profile")) {
                return upstream(json!({ "organization": { "uuid": "org-uuid-1" } }));
            }
            upstream(json!({ "result": "reset" }))
        });
        let reset = Reset {
            provider: "claude".into(),
            kind: "full".into(),
            label: "Full reset".into(),
            description: String::new(),
            count: 1,
            expires_at: None,
            credit_id: Some("grant_a".into()),
        };

        assert_eq!(hub_use_reset(&url, "test-key", "cl-1", &reset, "key-claude"), "reset");

        let calls = api_calls(&requests);
        let seen: Vec<(&str, &str)> = calls
            .iter()
            .map(|c| (c["method"].as_str().unwrap_or(""), c["url"].as_str().unwrap_or("")))
            .collect();
        assert_eq!(
            seen,
            [
                ("GET", "https://api.anthropic.com/api/oauth/profile"),
                ("POST", "https://api.anthropic.com/api/organizations/org-uuid-1/reset_rate_limits")
            ]
        );
        assert!(calls.iter().all(|c| c["auth_index"] == 4));
        let data: Value = serde_json::from_str(calls[1]["data"].as_str().unwrap()).unwrap();
        assert_eq!(
            data,
            json!({ "program": "cedar_ember", "grant_id": "grant_a", "request_id": "key-claude" })
        );
    }

    #[test]
    fn hub_url_security_policy() {
        assert_eq!(hub_base("http://localhost:8317/"), Some("http://localhost:8317".into()));
        assert_eq!(hub_base("http://127.0.0.1:8317/management.html"), Some("http://127.0.0.1:8317".into()));
        assert_eq!(hub_base("http://mybox.tail123.ts.net:8317"), Some("http://mybox.tail123.ts.net:8317".into()));
        assert_eq!(hub_base("http://100.80.1.2:8317"), Some("http://100.80.1.2:8317".into()));
        assert_eq!(hub_base("https://hub.example.com"), Some("https://hub.example.com".into()));
        assert_eq!(hub_base("http://hub.example.com"), None);
        assert!(hub_unprotected("http://hub.example.com"));
        assert!(!hub_unprotected("https://hub.example.com"));
    }

    #[test]
    fn parse_claude_and_codex_and_antigravity() {
        let cl = json!({
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": { "utilization": 6.0, "resets_at": "2026-12-01T22:00:00Z" },
                "seven_day": { "utilization": 28.0, "resets_at": "2026-12-05T18:00:00Z" }
            }
        });
        let rows = parse_claude(&cl).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key, "five_hour");
        assert_eq!(rows[0].used, 6.0);

        let cx = json!({
            "rateLimits": {
                "limitId": "codex",
                "primary": { "usedPercent": 12.0, "resetsAt": 1900000000, "windowDurationMins": 300 },
                "secondary": { "usedPercent": 45.0, "resetsAt": 1900500000, "windowDurationMins": 10080 }
            }
        });
        let crows = parse_codex(&cx).unwrap();
        assert_eq!(crows.len(), 2);
        assert_eq!(crows[0].label, "Session");
        assert_eq!(crows[1].label, "Weekly");

        let ag = json!({
            "response": {
                "groups": [{
                    "displayName": "Gemini models",
                    "buckets": [{
                        "bucketId": "gemini:5h",
                        "window": "5h",
                        "remainingFraction": 0.98,
                        "resetTime": "2026-12-01T23:50:00Z"
                    }]
                }]
            }
        });
        let arows = parse_antigravity(&ag).unwrap();
        assert_eq!(arows.len(), 1);
        assert_eq!(arows[0].label, "Session · Gemini");
        assert!((arows[0].used - 2.0).abs() < 1e-6);
    }

    #[test]
    fn parses_real_repo_fixtures() {
        let cl_text = include_str!("../../tests/fixtures/claude_usage.json");
        let cl_val: Value = serde_json::from_str(cl_text).unwrap();
        let cl_rows = parse_claude(&cl_val).unwrap();
        assert_eq!(cl_rows.len(), 2);
        assert_eq!(cl_rows[0].key, "seven_day");
        assert_eq!(cl_rows[0].used, 37.0);
        assert_eq!(cl_rows[1].label, "Weekly · Sonnet");
        assert_eq!(cl_rows[1].used, 12.0);

        let cx_text = include_str!("../../tests/fixtures/codex_ratelimits.json");
        let cx_val: Value = serde_json::from_str(cx_text).unwrap();
        let cx_rows = parse_codex(&cx_val).unwrap();
        assert_eq!(cx_rows.len(), 2);
        assert_eq!(cx_rows[0].label, "Session");
        assert_eq!(cx_rows[0].used, 15.0);
        assert_eq!(cx_rows[1].label, "Weekly");
        assert_eq!(cx_rows[1].used, 42.0);
    }

    #[test]
    fn parses_claude_and_codex_free_resets() {
        let now = 1_700_000_000.0;
        let block = json!({
            "eligible": true,
            "next_grant_id": "grant_1",
            "grants": [
                {
                    "id": "grant_1",
                    "type": "session",
                    "resets_left": 2,
                    "paused": false,
                    "usable_now": true,
                    "ends_at": "2035-01-01T00:00:00Z"
                },
                {
                    "id": "grant_fable",
                    "gives_back_weekly": true,
                    "resets_left": 1,
                    "paused": false,
                    "usable_now": true,
                    "ends_at": null
                },
                {
                    "id": "grant_paused",
                    "type": "weekly",
                    "resets_left": 3,
                    "paused": true,
                    "usable_now": true
                }
            ]
        });
        let resets = parse_claude_resets(&block, now);
        assert_eq!(resets.len(), 2);
        assert_eq!(resets[0].kind, "session");
        assert_eq!(resets[0].count, 2);
        assert_eq!(resets[1].kind, "fable");
        assert_eq!(resets[1].count, 1);

        let dec = without_one(&resets, "session");
        assert_eq!(dec[0].count, 1);
        let removed = without_one(&dec, "fable");
        assert_eq!(removed.len(), 1);

        let codex_raw = json!({
            "rateLimitResetCredits": {
                "availableCount": 2,
                "credits": [
                    { "status": "available", "expiresAt": 1900000000, "title": "Bonus reset", "description": "Refills session." },
                    { "status": "available", "expiresAt": 1850000000 }
                ]
            }
        });
        let cx_resets = parse_codex_resets(&codex_raw);
        assert_eq!(cx_resets.len(), 1);
        assert_eq!(cx_resets[0].count, 2);
        assert_eq!(cx_resets[0].label, "Bonus reset");
        assert_eq!(cx_resets[0].expires_at, Some(1850000000.0));
    }

    #[test]
    fn loopback_mock_hub_multi_account_integration() {
        let _turn = HUB_TURN.lock().unwrap_or_else(|e| e.into_inner());
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock hub");
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            // Serve 1 auth-files request + 2 api-call requests
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.contains("GET /v0/management/auth-files") {
                    json!({
                        "files": [
                            { "id": "cx-1", "provider": "codex", "auth_index": 0, "email": "one@example.com", "disabled": false },
                            { "id": "cx-2", "provider": "codex", "auth_index": 1, "email": "two@example.com", "disabled": false }
                        ]
                    })
                    .to_string()
                } else if req.contains("\"auth_index\":0") {
                    json!({
                        "status_code": 200,
                        "body": json!({
                            "plan_type": "plus",
                            "rate_limit": {
                                "primary_window": { "used_percent": 10.0, "limit_window_seconds": 18000, "reset_at": 1900000000 }
                            }
                        }).to_string()
                    })
                    .to_string()
                } else {
                    json!({
                        "status_code": 200,
                        "body": json!({
                            "plan_type": "pro",
                            "rate_limit": {
                                "primary_window": { "used_percent": 50.0, "limit_window_seconds": 18000, "reset_at": 1900003600 }
                            }
                        }).to_string()
                    })
                    .to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let url = format!("http://127.0.0.1:{port}");
        let (accounts, checked, err) =
            hub_accounts(&url, "test-secret-key", "codex", true).expect("hub fetch");
        assert!(err.is_none());
        assert!(checked.is_some());
        assert_eq!(accounts.len(), 2);
        let pooled = crate::models::pool(&accounts, 1800000000.0);
        assert_eq!(pooled.len(), 1);
        assert!((pooled[0].used - 30.0).abs() < 1e-6);
        assert_eq!(
            accounts[0].who.as_ref().and_then(|w| w.plan.as_deref()),
            Some("ChatGPT Plus Subscription")
        );
        assert_eq!(
            accounts[1].who.as_ref().and_then(|w| w.plan.as_deref()),
            Some("ChatGPT Pro 200 Subscription")
        );
        let _ = server.join();
    }
}
