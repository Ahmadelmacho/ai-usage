//! User preferences stored in `%LOCALAPPDATA%\AIUsage\settings.json`.
//! Fully compatible with the Python app's DPAPI-locked `hub_key` and tray color settings.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::models::is_optional;
use crate::win;

pub const DEFAULT_CLAUDE_COLOR: &str = "#d97757";
pub const DEFAULT_CODEX_COLOR: &str = "#e6e9ee";
pub const DEFAULT_ANTIGRAVITY_COLOR: &str = "#8c7bd1";

pub fn default_tray_color(provider: &str) -> &'static str {
    match provider {
        "claude" => DEFAULT_CLAUDE_COLOR,
        "codex" => DEFAULT_CODEX_COLOR,
        "antigravity" => DEFAULT_ANTIGRAVITY_COLOR,
        _ => "#e6e9ee",
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    pub theme: String,
    pub claude: String,
    pub codex: String,
    pub antigravity: String,
    pub hub_url: String,
    /// DPAPI-encrypted base64 string (same format as Python `settings.json`).
    pub hub_key: String,
    pub zoom: f64,
    /// Last release tag already toasted to Windows notifications (prevents re-nagging).
    pub notified_tag: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "dark".to_string(),
            claude: DEFAULT_CLAUDE_COLOR.to_string(),
            codex: DEFAULT_CODEX_COLOR.to_string(),
            antigravity: DEFAULT_ANTIGRAVITY_COLOR.to_string(),
            hub_url: String::new(),
            hub_key: String::new(),
            zoom: 1.0,
            notified_tag: String::new(),
        }
    }
}

impl Settings {
    pub fn tray_color(&self, provider: &str) -> &str {
        match provider {
            "claude" => &self.claude,
            "codex" => &self.codex,
            "antigravity" => &self.antigravity,
            _ => DEFAULT_CODEX_COLOR,
        }
    }

    pub fn set_tray_color(&mut self, provider: &str, hex: &str) -> bool {
        let Some(clean) = normalize_hex(hex) else {
            return false;
        };
        match provider {
            "claude" => self.claude = clean,
            "codex" => self.codex = clean,
            "antigravity" => self.antigravity = clean,
            _ => return false,
        }
        true
    }

    pub fn is_light(&self) -> bool {
        self.theme == "light" || (self.theme == "system" && win::windows_light())
    }

    pub fn unlocked_hub(&self) -> Option<(String, String)> {
        if self.hub_url.is_empty() || self.hub_key.is_empty() {
            return None;
        }
        let key = win::dpapi_unlock(&self.hub_key);
        if key.is_empty() {
            None
        } else {
            Some((self.hub_url.clone(), key))
        }
    }
}

pub fn normalize_hex(s: &str) -> Option<String> {
    let t = s.trim();
    if t.len() == 7
        && t.starts_with('#')
        && t.as_bytes()[1..].iter().all(|b| b.is_ascii_hexdigit())
    {
        Some(t.to_ascii_lowercase())
    } else {
        None
    }
}

pub fn load(path: &Path) -> Settings {
    let mut out = Settings::default();
    let Ok(raw) = std::fs::read_to_string(path) else {
        return out;
    };
    let Ok(map) =
        serde_json::from_str::<HashMap<String, serde_json::Value>>(raw.trim_start_matches('\u{feff}'))
    else {
        return out;
    };
    if let Some(t) = map.get("theme").and_then(|v| v.as_str())
        && matches!(t, "dark" | "light" | "system")
    {
        out.theme = t.to_string();
    }
    for p in ["claude", "codex", "antigravity"] {
        if let Some(c) = map.get(p).and_then(|v| v.as_str()) {
            out.set_tray_color(p, c);
        }
    }
    if let (Some(url), Some(key)) = (
        map.get("hub_url").and_then(|v| v.as_str()),
        map.get("hub_key").and_then(|v| v.as_str()),
    ) && !url.is_empty()
        && !key.is_empty()
    {
        out.hub_url = url.to_string();
        out.hub_key = key.to_string();
    }
    if let Some(z) = map.get("zoom").and_then(|v| v.as_f64())
        && z.is_finite()
        && (0.6..=1.8).contains(&z)
    {
        out.zoom = (z * 100.0).round() / 100.0;
    }
    if let Some(nt) = map.get("notified_tag").and_then(|v| v.as_str())
        && !nt.trim().is_empty()
    {
        out.notified_tag = nt.trim().to_string();
    }
    out
}

pub fn save(path: &Path, s: &Settings) -> std::io::Result<()> {
    let mut map = serde_json::Map::new();
    map.insert("theme".into(), s.theme.clone().into());
    for (k, v) in [
        ("claude", &s.claude),
        ("codex", &s.codex),
        ("antigravity", &s.antigravity),
    ] {
        if !(is_optional(k) && v == default_tray_color(k)) {
            map.insert(k.into(), v.clone().into());
        }
    }
    if !s.hub_url.is_empty() {
        map.insert("hub_url".into(), s.hub_url.clone().into());
    }
    if !s.hub_key.is_empty() {
        map.insert("hub_key".into(), s.hub_key.clone().into());
    }
    if (s.zoom - 1.0).abs() > 0.005 {
        map.insert("zoom".into(), s.zoom.into());
    }
    if !s.notified_tag.is_empty() {
        map.insert("notified_tag".into(), s.notified_tag.clone().into());
    }
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(&map).unwrap_or_else(|_| "{}".to_string());
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_validation() {
        assert_eq!(normalize_hex("#D97757"), Some("#d97757".into()));
        assert_eq!(normalize_hex("d97757"), None);
        assert_eq!(normalize_hex("#fff"), None);
    }

    #[test]
    fn settings_save_load_roundtrip_with_dpapi_and_zoom() {
        let dir = std::env::temp_dir().join(format!("ai_usage_settings_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("settings.json");

        let mut s = Settings::default();
        s.theme = "light".into();
        assert!(s.set_tray_color("claude", "#22C55E"));
        assert!(s.set_tray_color("antigravity", "#EC4899"));
        s.zoom = 1.2;
        s.hub_url = "http://localhost:8317".into();
        s.hub_key = win::dpapi_lock("my-mgmt-secret").expect("dpapi lock");
        save(&path, &s).expect("save");

        let loaded = load(&path);
        assert_eq!(loaded.theme, "light");
        assert_eq!(loaded.claude, "#22c55e");
        assert_eq!(loaded.antigravity, "#ec4899");
        assert!((loaded.zoom - 1.2).abs() < 1e-6);
        assert_eq!(
            loaded.unlocked_hub(),
            Some(("http://localhost:8317".into(), "my-mgmt-secret".into()))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
