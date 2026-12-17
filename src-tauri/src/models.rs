//! Core domain types, formatting, pace math, pooling, tooltips, FNV email scrambling, and `last.json` cache.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{DateTime, Local, TimeZone, Timelike};
use serde::{Deserialize, Serialize};

pub const SESSION_MINS: u32 = 300;
pub const DAY_MINS: u32 = 1440;
pub const WEEK_MINS: u32 = 10080;
pub const STALE_SECS: f64 = 120.0;
pub const TIP_MAX_UTF16: usize = 127;

pub const NOT_INSTALLED: &str = "Not installed";
pub const NOT_SIGNED_IN: &str = "Not signed in";

pub const PROVIDERS: [&str; 3] = ["claude", "codex", "antigravity"];

pub fn is_optional(provider: &str) -> bool {
    provider == "antigravity"
}

pub fn display_name(provider: &str) -> &'static str {
    match provider {
        "claude" => "Claude",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        _ => "Unknown",
    }
}

pub fn full_name(provider: &str) -> &'static str {
    match provider {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        _ => "Unknown",
    }
}

pub fn vendor_name(provider: &str) -> &'static str {
    match provider {
        "claude" => "Anthropic",
        "codex" => "OpenAI",
        "antigravity" => "Google",
        _ => "The provider",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub key: String,
    pub label: String,
    pub used: f64,
    pub resets_at: Option<f64>,
    pub window_mins: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Who {
    pub email: Option<String>,
    pub plan: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Account {
    pub rows: Vec<Row>,
    pub who: Option<Who>,
    pub id: Option<String>,
    pub resets: Vec<Reset>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reset {
    pub provider: String,
    pub kind: String,
    pub label: String,
    pub description: String,
    pub count: u32,
    pub expires_at: Option<f64>,
    pub credit_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ProviderState {
    pub rows: Vec<Row>,
    pub checked_at: Option<f64>,
    pub error: Option<String>,
    pub resets: Vec<Reset>,
    pub missing: Option<String>,
    /// In-memory only: never serialized to `last.json` or logged.
    pub account: Option<Who>,
    pub accounts: Vec<Account>,
}

#[derive(Serialize, Deserialize)]
struct CachedProvider {
    rows: Vec<Row>,
    checked_at: Option<f64>,
    #[serde(default)]
    resets: Vec<Reset>,
    #[serde(default)]
    missing: Option<String>,
}

impl ProviderState {
    pub fn shown(&self, provider: &str) -> bool {
        !is_optional(provider) || (self.missing.is_none() && (!self.rows.is_empty() || self.error.is_some()))
    }

    pub fn is_stale(&self, now: f64) -> bool {
        !self.rows.is_empty()
            && self.checked_at.is_some_and(|t| now - t > STALE_SECS)
            && self.error.is_none()
            && self.accounts.is_empty()
    }

    pub fn resets_mut(&mut self, account: Option<&str>) -> Option<&mut Vec<Reset>> {
        match account {
            None => Some(&mut self.resets),
            Some(id) => self
                .accounts
                .iter_mut()
                .find(|a| a.id.as_deref() == Some(id))
                .map(|a| &mut a.resets),
        }
    }
}

pub fn load_cache(path: &Path) -> HashMap<String, ProviderState> {
    let mut out: HashMap<String, ProviderState> = PROVIDERS
        .iter()
        .map(|p| ((*p).to_string(), ProviderState::default()))
        .collect();
    let Ok(raw) = std::fs::read_to_string(path) else {
        return out;
    };
    let Ok(map) = serde_json::from_str::<HashMap<String, serde_json::Value>>(&raw) else {
        return out;
    };
    for p in PROVIDERS {
        let Some(val) = map.get(p) else { continue };
        let Ok(cached) = serde_json::from_value::<CachedProvider>(val.clone()) else {
            continue;
        };
        let valid_missing = matches!(
            cached.missing.as_deref(),
            None | Some(NOT_INSTALLED) | Some(NOT_SIGNED_IN)
        );
        if !valid_missing {
            continue;
        }
        let rows: Vec<Row> = cached
            .rows
            .into_iter()
            .filter(|r| r.used.is_finite() && r.window_mins.is_none_or(|m| m > 0))
            .map(|mut r| {
                r.used = clamp_pct(r.used);
                r
            })
            .collect();
        let resets: Vec<Reset> = cached.resets.into_iter().filter(|r| r.count >= 1).collect();
        out.insert(
            p.to_string(),
            ProviderState {
                rows,
                checked_at: cached.checked_at.filter(|t| t.is_finite()),
                resets,
                missing: cached.missing,
                ..ProviderState::default()
            },
        );
    }
    out
}

pub fn save_cache(path: &Path, states: &HashMap<String, ProviderState>) -> std::io::Result<()> {
    let mut payload = serde_json::Map::new();
    for p in PROVIDERS {
        if let Some(st) = states.get(p)
            && st.shown(p)
        {
            let c = CachedProvider {
                rows: st.rows.clone(),
                checked_at: st.checked_at,
                resets: st.resets.clone(),
                missing: st.missing.clone(),
            };
            if let Ok(v) = serde_json::to_value(c) {
                payload.insert(p.to_string(), v);
            }
        }
    }
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn clamp_pct(p: f64) -> f64 {
    if !p.is_finite() {
        return 0.0;
    }
    p.clamp(0.0, 100.0)
}

pub fn used_now(row: &Row, now: f64) -> f64 {
    if row.resets_at.is_some_and(|t| t <= now) {
        0.0
    } else {
        row.used
    }
}

pub fn left_pct(row: &Row, now: f64) -> i32 {
    (100.0 - used_now(row, now)).round() as i32
}

pub fn time_left_frac(row: &Row, now: f64) -> Option<f64> {
    let resets = row.resets_at?;
    let mins = row.window_mins?;
    if mins == 0 || resets <= now {
        return None;
    }
    Some(((resets - now) / (mins as f64 * 60.0)).clamp(0.0, 1.0))
}

pub fn pace(row: &Row, now: f64) -> Option<&'static str> {
    let t = time_left_frac(row, now)?;
    let diff = (100.0 - used_now(row, now)) - t * 100.0;
    if diff > 5.0 {
        Some("under")
    } else if diff < -5.0 {
        Some("over")
    } else {
        Some("on")
    }
}

pub fn span(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    let d = s / 86400;
    let h = (s % 86400) / 3600;
    let m = (s % 3600) / 60;
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

pub fn countdown(row: &Row, now: f64) -> Option<String> {
    let resets = row.resets_at?;
    let s = (resets - now) as i64;
    if s <= 0 {
        Some("now".to_string())
    } else {
        Some(span(s.max(60) as f64))
    }
}

fn local_dt(ts: f64) -> Option<DateTime<Local>> {
    if !ts.is_finite() {
        return None;
    }
    Local.timestamp_opt(ts as i64, 0).single()
}

pub fn clock(ts: f64) -> String {
    let Some(dt) = local_dt(ts) else {
        return String::new();
    };
    let (is_pm, hour12) = dt.hour12();
    let suffix = if is_pm { "PM" } else { "AM" };
    format!("{hour12}:{:02} {suffix}", dt.minute())
}

pub fn when(ts: f64, now: f64) -> String {
    let (Some(d), Some(today)) = (local_dt(ts), local_dt(now)) else {
        return String::new();
    };
    let days = (d.date_naive() - today.date_naive()).num_days();
    if days == 0 {
        clock(ts)
    } else if days == 1 {
        format!("tomorrow at {}", clock(ts))
    } else if days == -1 {
        format!("yesterday at {}", clock(ts))
    } else if d.format("%Y").to_string() == today.format("%Y").to_string() {
        format!("{}/{} {}", d.format("%-m"), d.format("%-d"), clock(ts))
    } else {
        format!(
            "{}/{}/{} {}",
            d.format("%-m"),
            d.format("%-d"),
            d.format("%Y"),
            clock(ts)
        )
    }
}

pub fn numbers_time(state: &ProviderState, rows: &[Row], sent_at: Option<f64>, now: f64) -> f64 {
    if let Some(t) = sent_at {
        return now.min(t);
    }
    if let Some(prev) = state.checked_at
        && rows == state.rows.as_slice()
    {
        return prev;
    }
    now
}

pub fn tray_row<'a>(provider: &str, rows: &'a [Row], accounts: &[Account]) -> Option<&'a Row> {
    let candidates: Vec<&Row> = if !accounts.is_empty() {
        let common: Vec<&Row> = rows
            .iter()
            .filter(|r| accounts.iter().all(|a| a.rows.iter().any(|x| x.key == r.key)))
            .collect();
        if common.is_empty() {
            rows.iter().collect()
        } else {
            common
        }
    } else {
        rows.iter().collect()
    };

    if provider == "claude" {
        return candidates
            .iter()
            .find(|r| r.key == "five_hour")
            .or_else(|| candidates.iter().find(|r| r.key == "seven_day"))
            .copied();
    }
    if candidates.is_empty() {
        return None;
    }
    if provider == "antigravity" {
        let gemini: Vec<&Row> = candidates
            .iter()
            .copied()
            .filter(|r| r.key.to_lowercase().starts_with("gemini"))
            .collect();
        let pool = if gemini.is_empty() { &candidates } else { &gemini };
        return pool
            .iter()
            .find(|r| r.window_mins == Some(SESSION_MINS))
            .or_else(|| candidates.iter().find(|r| r.window_mins == Some(SESSION_MINS)))
            .or_else(|| pool.first())
            .copied();
    }
    let main_prefix = candidates[0].key.split(':').next().unwrap_or("");
    let main: Vec<&Row> = candidates
        .iter()
        .copied()
        .filter(|r| r.key.split(':').next().unwrap_or("") == main_prefix)
        .collect();
    main.iter()
        .find(|r| r.window_mins == Some(SESSION_MINS))
        .or_else(|| main.first())
        .copied()
}

pub fn level(left: i32) -> &'static str {
    if left <= 10 {
        "red"
    } else if left <= 25 {
        "amber"
    } else {
        "ok"
    }
}

pub fn tooltip(name: &str, state: &ProviderState, now: f64, update_tag: Option<&str>) -> String {
    let head = if let Some(m) = &state.missing {
        format!("{name} · {}", m.to_lowercase())
    } else if let Some(err) = &state.error {
        format!("{name} · check failed: {err}")
    } else if let Some(ts) = state.checked_at {
        let kind = if state.is_stale(now) {
            "numbers from"
        } else {
            "checked"
        };
        format!("{name} · {kind} {}", clock(ts))
    } else {
        format!("{name} · checking…")
    };

    let mut lines = vec![head];
    if let Some(tag) = update_tag {
        lines.push(format!("Update available: {tag}"));
    }
    let n: u32 = state
        .resets
        .iter()
        .chain(state.accounts.iter().flat_map(|a| &a.resets))
        .map(|r| r.count)
        .sum();
    if n > 0 {
        lines.push(format!("{n} free reset{}", if n > 1 { "s" } else { "" }));
    }
    for r in &state.rows {
        let cd = countdown(r, now);
        let mut line = format!("{}  {}% left", r.label, left_pct(r, now));
        if let Some(c) = cd {
            line.push_str(&format!(" · {c}"));
        }
        lines.push(line);
    }
    let mut text = lines.join("\n");
    if text.encode_utf16().count() <= TIP_MAX_UTF16 {
        return text;
    }
    while text.encode_utf16().count() > TIP_MAX_UTF16 - 1 {
        text.pop();
    }
    text.push('…');
    text
}

/// Deterministic FNV-seeded stand-in text for hidden email (exact match of `draw.py:scramble`).
pub fn scramble(s: &str) -> String {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut t: u32 = 2_166_136_261;
    for ch in s.chars() {
        t = (t ^ (ch as u32)).wrapping_mul(16_777_619);
    }
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '@' | '.' | '-' | '_') {
            out.push(ch);
            continue;
        }
        t = (t ^ (t >> 13)).wrapping_mul(2_246_822_507);
        t = (t ^ (t >> 16)).wrapping_mul(3_266_489_909);
        let signed = t as i32;
        let idx = (signed.unsigned_abs() as usize) % ALPHABET.len();
        out.push(ALPHABET[idx] as char);
    }
    out
}

pub fn initials(label: &str) -> Option<String> {
    let (name, domain) = label.rsplit_once('@').unwrap_or((label, ""));
    let mut letters = name.chars().filter(|c| c.is_alphanumeric());
    let first = letters.next()?;
    let second = domain.chars().find(|c| c.is_alphanumeric()).or_else(|| letters.next());
    Some(
        std::iter::once(first)
            .chain(second)
            .filter_map(|c| c.to_uppercase().next())
            .collect(),
    )
}

pub fn badges(accounts: &[Account]) -> Vec<String> {
    let raw: Vec<Option<String>> = accounts
        .iter()
        .map(|a| a.who.as_ref()?.email.as_deref().and_then(initials))
        .collect();
    let mut count: HashMap<&str, u32> = HashMap::new();
    for r in raw.iter().flatten() {
        *count.entry(r).or_default() += 1;
    }
    let mut out: Vec<String> = raw
        .iter()
        .map(|r| r.clone().filter(|s| count[s.as_str()] == 1).unwrap_or_default())
        .collect();
    let mut used: HashSet<String> = out.iter().filter(|s| !s.is_empty()).cloned().collect();
    let mut shared: Vec<usize> = (0..out.len()).filter(|&i| out[i].is_empty()).collect();
    shared.sort_by(|&a, &b| accounts[a].id.cmp(&accounts[b].id));
    let mut next: HashMap<String, u32> = HashMap::new();
    for i in shared {
        let letter: String = raw[i].iter().flat_map(|s| s.chars().next()).collect();
        let n = next.entry(letter.clone()).or_insert(0);
        out[i] = loop {
            *n += 1;
            let badge = format!("{letter}{n}");
            if used.insert(badge.clone()) {
                break badge;
            }
        };
    }
    out
}

/// Pool multiple hub accounts into averaged rows (exact match of `limits.py:pool`).
pub fn pool(accounts: &[Account], now: f64) -> Vec<Row> {
    let mut order: Vec<String> = Vec::new();
    let mut grouped: HashMap<String, Vec<&Row>> = HashMap::new();
    for a in accounts {
        for r in &a.rows {
            if !grouped.contains_key(&r.key) {
                order.push(r.key.clone());
            }
            grouped.entry(r.key.clone()).or_default().push(r);
        }
    }
    let mut rows: Vec<Row> = order
        .into_iter()
        .filter_map(|key| {
            let group = grouped.get(&key)?;
            let first = group[0];
            let avg_used =
                group.iter().map(|r| used_now(r, now)).sum::<f64>() / (group.len() as f64);
            let next_reset = group
                .iter()
                .filter_map(|r| r.resets_at)
                .filter(|&t| t > now)
                .fold(None, |acc: Option<f64>, t| {
                    Some(match acc {
                        Some(cur) => cur.min(t),
                        None => t,
                    })
                });
            Some(Row {
                key,
                label: first.label.clone(),
                used: avg_used,
                resets_at: next_reset,
                window_mins: first.window_mins,
            })
        })
        .collect();
    rows.sort_by_key(|r| r.window_mins.unwrap_or(u32::MAX));
    rows
}

pub fn without_one(resets: &[Reset], kind: &str) -> Vec<Reset> {
    resets
        .iter()
        .filter_map(|r| {
            if r.kind != kind {
                Some(r.clone())
            } else if r.count > 1 {
                let mut next = r.clone();
                next.count -= 1;
                Some(next)
            } else {
                None
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scramble_preserves_shape_and_punctuation() {
        let s = scramble("ahmad@example.com");
        assert_eq!(s.len(), "ahmad@example.com".len());
        assert_eq!(s.chars().nth(5), Some('@'));
        assert_eq!(s.chars().nth(13), Some('.'));
        assert_eq!(s, scramble("ahmad@example.com"));
        assert_ne!(s, "ahmad@example.com");
    }

    #[test]
    fn badges_take_name_and_domain_letters_and_number_duplicates() {
        assert_eq!(initials("hana@example.com").as_deref(), Some("HE"));
        assert_eq!(initials("omar@work.example").as_deref(), Some("OW"));
        assert_eq!(initials("  .élan@_x.io").as_deref(), Some("ÉX"));
        assert_eq!(initials("\"amy@home\"@example.com").as_deref(), Some("AE"));
        assert_eq!(initials("ß@ﬁ.com").as_deref(), Some("SF"));
        assert_eq!(initials("team-label").as_deref(), Some("TE"));
        assert_eq!(initials("q").as_deref(), Some("Q"));
        assert_eq!(initials("@example.com"), None);
        assert_eq!(initials(""), None);

        let acc = |id: &str, email: Option<&str>| Account {
            rows: vec![],
            who: Some(Who {
                email: email.map(Into::into),
                plan: Some("Claude Max Subscription".into()),
            }),
            id: Some(id.into()),
            resets: vec![],
        };
        let got = badges(&[
            acc("1", Some("amy@mail.example")),
            acc("2", Some("hana@mail.example")),
            acc("3", Some("ali@mail.example")),
            acc("4", None),
            acc("5", Some("amy@work.example")),
            acc("6", Some("")),
        ]);
        assert_eq!(got, ["A1", "HM", "A2", "1", "AW", "2"]);

        let two_groups = badges(&[
            acc("1", Some("amy@mail.example")),
            acc("2", Some("ali@mail.example")),
            acc("3", Some("ava@example.com")),
            acc("4", Some("ann@example.com")),
        ]);
        assert_eq!(two_groups, ["A1", "A2", "A3", "A4"]);

        let taken = badges(&[
            acc("1", Some("amy@mail.example")),
            acc("2", Some("ali@mail.example")),
            acc("3", Some("adam@1.example")),
            acc("4", Some("1")),
            acc("5", None),
        ]);
        assert_eq!(taken, ["A2", "A3", "A1", "1", "2"]);

        let reordered = badges(&[
            acc("3", Some("ali@mail.example")),
            acc("2", Some("hana@mail.example")),
            acc("1", Some("amy@mail.example")),
        ]);
        assert_eq!(reordered, ["A2", "HM", "A1"]);

        let no_who = Account {
            rows: vec![],
            who: None,
            id: None,
            resets: vec![],
        };
        assert_eq!(badges(&[no_who.clone(), no_who]), ["1", "2"]);
        assert!(badges(&[]).is_empty());
    }

    #[test]
    fn pace_and_level_thresholds() {
        let row = Row {
            key: "five_hour".into(),
            label: "Session".into(),
            used: 10.0,
            resets_at: Some(1000.0 + 150.0 * 60.0), // 50% time left
            window_mins: Some(SESSION_MINS),
        };
        assert_eq!(left_pct(&row, 1000.0), 90);
        assert_eq!(pace(&row, 1000.0), Some("under"));
        assert_eq!(level(10), "red");
        assert_eq!(level(25), "amber");
        assert_eq!(level(26), "ok");
    }

    #[test]
    fn pool_averages_and_takes_earliest_reset() {
        let a1 = Account {
            rows: vec![Row {
                key: "five_hour".into(),
                label: "Session".into(),
                used: 20.0,
                resets_at: Some(2000.0),
                window_mins: Some(300),
            }],
            who: None,
            id: Some("1".into()),
            resets: vec![],
        };
        let a2 = Account {
            rows: vec![Row {
                key: "five_hour".into(),
                label: "Session".into(),
                used: 60.0,
                resets_at: Some(1500.0),
                window_mins: Some(300),
            }],
            who: None,
            id: Some("2".into()),
            resets: vec![],
        };
        let pooled = pool(&[a1, a2], 1000.0);
        assert_eq!(pooled.len(), 1);
        assert!((pooled[0].used - 40.0).abs() < 1e-6);
        assert_eq!(pooled[0].resets_at, Some(1500.0));
    }

    #[test]
    fn cache_roundtrip_strips_email_and_survives_corruption() {
        let dir = std::env::temp_dir().join(format!("ai_usage_cache_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("last.json");

        let mut states = HashMap::new();
        states.insert(
            "claude".to_string(),
            ProviderState {
                rows: vec![Row {
                    key: "five_hour".into(),
                    label: "Session".into(),
                    used: 25.0,
                    resets_at: Some(2000.0),
                    window_mins: Some(300),
                }],
                checked_at: Some(1500.0),
                account: Some(Who {
                    email: Some("secret@example.com".into()),
                    plan: Some("Claude Max Subscription".into()),
                }),
                ..ProviderState::default()
            },
        );
        save_cache(&path, &states).expect("save cache");
        let raw = std::fs::read_to_string(&path).expect("read cache");
        assert!(!raw.contains("secret@example.com"), "email must never be persisted");

        let loaded = load_cache(&path);
        assert_eq!(loaded["claude"].rows.len(), 1);
        assert_eq!(loaded["claude"].rows[0].used, 25.0);
        assert!(loaded["claude"].account.is_none());

        // Partial corruption: corrupt codex only, claude should survive
        let mixed = r#"{"claude":{"rows":[{"key":"five_hour","label":"Session","used":12.0,"resets_at":null,"window_mins":300}],"checked_at":1000.0},"codex":{"rows":"bad"}}"#;
        std::fs::write(&path, mixed).unwrap();
        let recovered = load_cache(&path);
        assert_eq!(recovered["claude"].rows.len(), 1);
        assert!(recovered["codex"].rows.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tooltip_respects_win32_utf16_limit_and_tray_row_selection() {
        let mut st = ProviderState::default();
        st.checked_at = Some(1700000000.0);
        for i in 0..8 {
            st.rows.push(Row {
                key: format!("row_{i}"),
                label: format!("Very Long Model Limit Name #{i} 🚀"),
                used: 30.0,
                resets_at: Some(1700003600.0),
                window_mins: Some(300),
            });
        }
        let tip = tooltip("Claude Code", &st, 1700000010.0, None);
        assert!(tip.encode_utf16().count() <= TIP_MAX_UTF16);
        assert!(tip.ends_with('…'));

        let tip_upd = tooltip("Claude Code", &ProviderState::default(), 1700000010.0, Some("v2.1.0"));
        assert!(tip_upd.contains("Update available: v2.1.0"));

        // Claude Ultra fallback: no five_hour -> picks seven_day
        let ultra_rows = vec![Row {
            key: "seven_day".into(),
            label: "Weekly".into(),
            used: 40.0,
            resets_at: None,
            window_mins: Some(WEEK_MINS),
        }];
        assert_eq!(tray_row("claude", &ultra_rows, &[]).unwrap().key, "seven_day");

        // Antigravity prioritizes Gemini 5h
        let ag_rows = vec![
            Row {
                key: "claude:300".into(),
                label: "Session · Claude & GPT".into(),
                used: 10.0,
                resets_at: None,
                window_mins: Some(SESSION_MINS),
            },
            Row {
                key: "gemini:300".into(),
                label: "Session · Gemini".into(),
                used: 5.0,
                resets_at: None,
                window_mins: Some(SESSION_MINS),
            },
        ];
        assert_eq!(tray_row("antigravity", &ag_rows, &[]).unwrap().key, "gemini:300");
    }
}
