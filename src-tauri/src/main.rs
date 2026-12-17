#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod models;
mod providers;
mod session;
mod settings;
mod tray_render;
mod updater;
mod win;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, State, Theme, WebviewUrl, WindowEvent,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    webview::WebviewWindowBuilder,
    window::Color as WindowColor,
};

use crate::models::{
    Account, PROVIDERS, ProviderState, Reset, Row, Who, badges, clock, countdown, display_name,
    full_name,
    left_pct, level, load_cache, numbers_time, pace, pool, save_cache, scramble, span,
    time_left_frac, tooltip, tray_row, used_now, vendor_name, when, without_one,
};
use crate::providers::{
    CLAUDE_SESSION, CODEX_SESSION, HUB_HTTP_ERROR, claude_resets, close_all_sessions,
    fetch_antigravity, fetch_claude_dated, fetch_codex, hub_accounts, hub_base, hub_host_display,
    hub_unprotected, hub_use_reset, is_settled, is_spent, now_epoch, outcome_message, same_hub_host,
    use_reset,
};
use crate::session::ProbeErr;
use crate::settings::{Settings, default_tray_color};
use crate::tray_render::render_tray_icon;
use crate::updater::{
    CheckError, UpdateProgress, VERSION, check_latest, notify_update, run_in_app_update,
};

const REFRESH_SECS: f64 = 5.0;
const MAX_BACKOFF_SECS: f64 = 300.0;
const UPDATE_FIRST_SECS: u64 = 60;
const UPDATE_EVERY_SECS: u64 = 12 * 3600;
const IDLE_DESTROY_SECS: u64 = 60;

type SpendTarget = (String, Option<String>, String);

#[derive(Default)]
struct Sched {
    busy: bool,
    last: f64,
    fails: u32,
}

struct CoreState {
    cache_path: PathBuf,
    settings_path: PathBuf,
    host: String,
    states: HashMap<String, ProviderState>,
    sched: HashMap<String, Sched>,
    prefs: Settings,
    hub: Option<(String, String)>,
    hub_note: Option<String>,
    update_tag: Option<String>,
    checking_update: bool,
    updating: bool,
    update_progress: Option<UpdateProgress>,
    check_note: Option<String>,
    spending: Option<String>,
    reset_notes: HashMap<String, String>,
    spend_keys: HashMap<SpendTarget, (String, Option<String>)>,
    recheck: HashSet<String>,
    tray_sig: HashMap<String, (bool, String, String, String, String)>,
    last_cache_sig: String,
    last_cache_at: f64,
    hide_gen: u64,
    open_settings_on_load: bool,
}

impl CoreState {
    fn new(data_dir: PathBuf) -> Self {
        let cache_path = data_dir.join("last.json");
        let settings_path = data_dir.join("settings.json");
        let states = load_cache(&cache_path);
        let prefs = settings::load(&settings_path);
        let hub = prefs
            .unlocked_hub()
            .filter(|(u, _)| hub_base(u).is_some());
        let sched = PROVIDERS
            .iter()
            .map(|p| ((*p).to_string(), Sched::default()))
            .collect();
        Self {
            cache_path,
            settings_path,
            host: win::hostname(),
            states,
            sched,
            prefs,
            hub,
            hub_note: None,
            update_tag: None,
            checking_update: false,
            updating: false,
            update_progress: None,
            check_note: None,
            spending: None,
            reset_notes: HashMap::new(),
            spend_keys: HashMap::new(),
            recheck: HashSet::new(),
            tray_sig: HashMap::new(),
            last_cache_sig: String::new(),
            last_cache_at: 0.0,
            hide_gen: 0,
            open_settings_on_load: false,
        }
    }

    fn interval(&self, p: &str) -> f64 {
        if self.states.get(p).is_some_and(|s| s.missing.is_some()) {
            return MAX_BACKOFF_SECS;
        }
        let fails = self.sched.get(p).map_or(0, |s| s.fails).min(10);
        (REFRESH_SECS * (1u64 << fails) as f64).min(MAX_BACKOFF_SECS)
    }

    fn any_busy(&self) -> bool {
        self.sched.values().any(|s| s.busy)
    }

    fn check_label(&self) -> String {
        if self.checking_update {
            "Checking…".to_string()
        } else if let Some(ref note) = self.check_note {
            note.clone()
        } else {
            "Check for updates".to_string()
        }
    }
}

type Shared = Arc<Mutex<CoreState>>;

// ---------- Serialized UI payload ----------

#[derive(Serialize)]
struct UiCredit {
    summary: String,
    action: String,
    kind: String,
    label: String,
    description: String,
    count: u32,
    account: Option<String>,
}

#[derive(Serialize)]
struct UiCard {
    prov: String,
    name: String,
    email: Option<String>,
    scrambled_email: Option<String>,
    plan: Option<String>,
    host: String,
    rows: Vec<(String, String)>,
    credits: Vec<UiCredit>,
    busy: bool,
}

#[derive(Serialize)]
struct UiBar {
    left_pct: i32,
    left_exact: f64,
    has_reset: bool,
    pace_frac: Option<f64>,
    countdown: Option<String>,
    banked: u32,
    initials: Option<String>,
    card: UiCard,
}

#[derive(Serialize)]
struct UiRow {
    key: String,
    label: String,
    left_pct: i32,
    pace: Option<String>,
    bars: Vec<UiBar>,
}

#[derive(Serialize)]
struct UiProvider {
    id: String,
    name: String,
    full_name: String,
    missing: Option<String>,
    warning: Option<String>,
    stale_note: Option<String>,
    reset_note: Option<String>,
    rows: Vec<UiRow>,
    tray_color: String,
    default_color: String,
}

#[derive(Serialize)]
struct UiSettings {
    theme: String,
    is_light: bool,
    hub_url: String,
    hub_saved: bool,
    hub_note: Option<String>,
    zoom: f64,
}

#[derive(Serialize)]
struct UiPayload {
    version: String,
    busy: bool,
    checked_text: String,
    update_tag: Option<String>,
    check_label: String,
    checking_update: bool,
    update_progress: Option<UpdateProgress>,
    providers: Vec<UiProvider>,
    settings: UiSettings,
    open_settings: bool,
}

#[allow(clippy::too_many_arguments)]
fn build_card(
    prov: &str,
    row: &Row,
    who: Option<&Who>,
    resets: &[Reset],
    account: Option<&str>,
    now: f64,
    host: &str,
    busy: bool,
) -> UiCard {
    let mut rows = vec![("Left".to_string(), format!("{}%", left_pct(row, now)))];
    if let Some(cd) = countdown(row, now) {
        let suffix = if cd == "now" {
            "resets now".to_string()
        } else {
            format!("in {cd}")
        };
        if let Some(ra) = row.resets_at {
            rows.push(("Resets".to_string(), format!("{} · {suffix}", when(ra, now))));
        }
    }
    if let Some(tf) = time_left_frac(row, now) {
        rows.push((
            "Even pace".to_string(),
            format!("{}% left by now", (tf * 100.0).round() as i32),
        ));
    }
    let back = used_now(row, now).round() as i32;
    if row.resets_at.is_some() && back > 0 {
        rows.push(("Restores".to_string(), format!("+{back}% of pool")));
    }

    let credits = resets
        .iter()
        .map(|r| {
            let exp = r
                .expires_at
                .map(|t| format!(" · expires in {}", span(t - now)))
                .unwrap_or_default();
            let (summary, action) = if prov == "claude" {
                (format!("{} · {} left{exp}", r.label, r.count), "Use")
            } else {
                (format!("{} banked{exp}", r.count), "Use reset")
            };
            UiCredit {
                summary,
                action: if busy { "Using…" } else { action }.to_string(),
                kind: r.kind.clone(),
                label: r.label.clone(),
                description: r.description.clone(),
                count: r.count,
                account: account.map(str::to_string),
            }
        })
        .collect();

    let email = who.and_then(|w| w.email.clone());
    let scrambled_email = email.as_deref().map(scramble);
    let plan = who.and_then(|w| w.plan.clone());

    UiCard {
        prov: prov.to_string(),
        name: display_name(prov).to_string(),
        email,
        scrambled_email,
        plan,
        host: host.to_string(),
        rows,
        credits,
        busy,
    }
}

fn build_payload(core: &CoreState) -> UiPayload {
    let now = now_epoch();
    let busy = core.any_busy();
    let mut latest_checked: Option<f64> = None;
    let mut providers = Vec::new();
    let hub_host = core.hub.as_ref().map(|(u, _)| hub_host_display(u));

    for p in PROVIDERS {
        let Some(st) = core.states.get(p) else {
            continue;
        };
        if !st.shown(p) {
            continue;
        }
        if let Some(ts) = st.checked_at {
            latest_checked = Some(latest_checked.map_or(ts, |cur| cur.max(ts)));
        }

        let warning = st.error.as_ref().map(|err| {
            let shown_at = if let (Some(ts), false) = (st.checked_at, st.rows.is_empty()) {
                format!(" Showing {}.", clock(ts))
            } else {
                String::new()
            };
            format!("Couldn't check: {err}.{shown_at}")
        });

        let stale_note = if warning.is_none() && st.is_stale(now) {
            st.checked_at.map(|ts| {
                format!(
                    "Numbers from {}. {} hasn't sent newer ones yet.",
                    clock(ts),
                    vendor_name(p)
                )
            })
        } else {
            None
        };

        let reset_note = if core.spending.as_deref() == Some(p) {
            Some("Using a reset…".to_string())
        } else {
            core.reset_notes.get(p).cloned()
        };

        let banked: u32 = st.resets.iter().map(|r| r.count).sum();
        let spending_this = core.spending.as_deref() == Some(p);
        let who = if st.accounts.len() > 1 {
            badges(&st.accounts)
        } else {
            Vec::new()
        };

        let rows = st
            .rows
            .iter()
            .map(|row| {
                let bars = if !st.accounts.is_empty() {
                    let h = hub_host.as_deref().unwrap_or(&core.host);
                    st.accounts
                        .iter()
                        .enumerate()
                        .filter_map(|(i, acc)| {
                            let own = acc.rows.iter().find(|r| r.key == row.key)?;
                            let left_exact = (100.0 - used_now(own, now)).clamp(0.0, 100.0);
                            Some(UiBar {
                                left_pct: left_pct(own, now),
                                left_exact,
                                has_reset: own.resets_at.is_some(),
                                pace_frac: time_left_frac(own, now),
                                countdown: countdown(own, now),
                                banked: acc.resets.iter().map(|r| r.count).sum(),
                                initials: who.get(i).cloned(),
                                card: build_card(
                                    p,
                                    own,
                                    acc.who.as_ref(),
                                    &acc.resets,
                                    acc.id.as_deref(),
                                    now,
                                    h,
                                    spending_this,
                                ),
                            })
                        })
                        .collect()
                } else {
                    let left_exact = (100.0 - used_now(row, now)).clamp(0.0, 100.0);
                    vec![UiBar {
                        left_pct: left_pct(row, now),
                        left_exact,
                        has_reset: row.resets_at.is_some(),
                        pace_frac: time_left_frac(row, now),
                        countdown: countdown(row, now),
                        banked,
                        initials: None,
                        card: build_card(
                            p,
                            row,
                            st.account.as_ref(),
                            &st.resets,
                            None,
                            now,
                            &core.host,
                            spending_this,
                        ),
                    }]
                };

                UiRow {
                    key: row.key.clone(),
                    label: row.label.clone(),
                    left_pct: left_pct(row, now),
                    pace: if st.accounts.len() <= 1 {
                        pace(row, now).map(str::to_string)
                    } else {
                        None
                    },
                    bars,
                }
            })
            .collect();

        providers.push(UiProvider {
            id: p.to_string(),
            name: display_name(p).to_string(),
            full_name: full_name(p).to_string(),
            missing: st.missing.clone(),
            warning,
            stale_note,
            reset_note,
            rows,
            tray_color: core.prefs.tray_color(p).to_string(),
            default_color: default_tray_color(p).to_string(),
        });
    }

    let checked_text = if busy {
        "Checking…".to_string()
    } else if let Some(ts) = latest_checked {
        format!("Checked {}", clock(ts))
    } else {
        String::new()
    };

    UiPayload {
        version: VERSION.to_string(),
        busy,
        checked_text,
        update_tag: core.update_tag.clone(),
        check_label: core.check_label(),
        checking_update: core.checking_update,
        update_progress: core.update_progress.clone(),
        providers,
        settings: UiSettings {
            theme: core.prefs.theme.clone(),
            is_light: core.prefs.is_light(),
            hub_url: core.prefs.hub_url.clone(),
            hub_saved: core.hub.is_some(),
            hub_note: core.hub_note.clone(),
            zoom: core.prefs.zoom,
        },
        open_settings: core.open_settings_on_load,
    }
}

// ---------- Tray icon & menu sync ----------

fn build_tray_menu(app: &AppHandle, core: &CoreState) -> tauri::Result<Menu<tauri::Wry>> {
    let mut items: Vec<Box<dyn tauri::menu::IsMenuItem<tauri::Wry>>> = Vec::new();
    if let Some(ref tag) = core.update_tag {
        let upd = MenuItem::with_id(app, "update", format!("Update to {tag}"), true, None::<&str>)?;
        items.push(Box::new(upd));
    }
    let chk = MenuItem::with_id(app, "check", core.check_label(), !core.checking_update, None::<&str>)?;
    let set = MenuItem::with_id(app, "settings", "Settings…", true, None::<&str>)?;
    let rfr = MenuItem::with_id(app, "refresh", "Refresh", true, None::<&str>)?;
    let opn = MenuItem::with_id(app, "open", "Open", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let cls = MenuItem::with_id(app, "quit", "Close", true, None::<&str>)?;
    items.push(Box::new(chk));
    items.push(Box::new(set));
    items.push(Box::new(rfr));
    items.push(Box::new(opn));
    items.push(Box::new(sep));
    items.push(Box::new(cls));
    let refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> =
        items.iter().map(|b| b.as_ref()).collect();
    Menu::with_items(app, &refs)
}

fn sync_trays(app: &AppHandle, core: &mut CoreState, rebuild_menus: bool) {
    let now = now_epoch();
    let icon_px = win::tray_icon_size();

    for p in PROVIDERS {
        let Some(tray) = app.tray_by_id(p) else {
            continue;
        };
        let Some(st) = core.states.get(p) else {
            continue;
        };
        let visible = st.shown(p) && st.missing.is_none();
        let (text, lvl) = if let Some(row) = tray_row(p, &st.rows, &st.accounts) {
            let pct = left_pct(row, now);
            (pct.to_string(), level(pct).to_string())
        } else {
            ("–".to_string(), "none".to_string())
        };
        let color = core.prefs.tray_color(p).to_string();
        let tip = tooltip(full_name(p), st, now, core.update_tag.as_deref());
        let sig = (visible, text.clone(), lvl.clone(), color.clone(), tip.clone());

        if core.tray_sig.get(p) != Some(&sig) {
            let _ = tray.set_visible(visible);
            if visible {
                let img = render_tray_icon(&text, &lvl, &color, icon_px);
                let _ = tray.set_icon(Some(img));
                let _ = tray.set_tooltip(Some(&tip));
            }
            core.tray_sig.insert(p.to_string(), sig);
        }
        if rebuild_menus
            && let Ok(menu) = build_tray_menu(app, core)
        {
            let _ = tray.set_menu(Some(menu));
        }
    }
}

fn emit_and_sync(app: &AppHandle, shared: &Shared, rebuild_menus: bool) {
    // Tauri's tray setters wait for the UI thread. A refresh worker holding
    // CoreState here would deadlock with a tray click waiting for that lock.
    let handle = app.clone();
    let shared = shared.clone();
    let _ = app.run_on_main_thread(move || sync_on_main_thread(&handle, &shared, rebuild_menus));
}

fn sync_on_main_thread(app: &AppHandle, shared: &Shared, rebuild_menus: bool) {
    let payload = {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        sync_trays(app, &mut core, rebuild_menus);
        let p = build_payload(&core);
        core.open_settings_on_load = false;
        p
    };
    if let Some(win) = app.get_webview_window("main") {
        let theme = if payload.settings.is_light {
            Theme::Light
        } else {
            Theme::Dark
        };
        let bg = if payload.settings.is_light {
            WindowColor(252, 252, 252, 255)
        } else {
            WindowColor(0, 0, 0, 255)
        };
        let _ = win.set_theme(Some(theme));
        let _ = win.set_background_color(Some(bg));
    }
    let _ = app.emit("usage-state", &payload);
}

fn maybe_save_cache(core: &mut CoreState) {
    let now = now_epoch();
    let sig: String = PROVIDERS
        .iter()
        .filter_map(|p| {
            let st = core.states.get(*p)?;
            if !st.shown(p) {
                return None;
            }
            Some(format!("{p}:{:?}:{:?}:{:?}", st.rows, st.resets, st.missing))
        })
        .collect::<Vec<_>>()
        .join("|");
    if sig == core.last_cache_sig && now - core.last_cache_at < 300.0 {
        return;
    }
    if save_cache(&core.cache_path, &core.states).is_ok() {
        core.last_cache_sig = sig;
        core.last_cache_at = now;
    }
}

// ---------- Hybrid WebView2 window lifecycle ----------

fn estimate_window_height(core: &CoreState) -> f64 {
    let mut h = 88.0; // header + top/bottom padding
    let mut visible_count = 0;
    for p in PROVIDERS {
        let Some(st) = core.states.get(p) else {
            continue;
        };
        if !st.shown(p) {
            continue;
        }
        if visible_count > 0 {
            h += 28.0; // section gap
        }
        visible_count += 1;
        h += 31.0; // provider logo + title
        if st.missing.is_some() || st.rows.is_empty() {
            h += 54.0;
        } else {
            h += st.rows.len() as f64 * 103.0 - 11.0;
        }
        if st.error.is_some() {
            h += 22.0;
        }
    }
    (h * core.prefs.zoom).clamp(360.0, 1200.0)
}

fn clamp_height_to_work_area(desired_logical_h: f64, scale: f64) -> f64 {
    let (_, work_h_phys) = win::work_area_size();
    let max_logical = ((work_h_phys as f64) / scale - 52.0).max(400.0);
    desired_logical_h.clamp(340.0, max_logical)
}

fn open_window(app: &AppHandle, shared: &Shared, open_settings: bool) {
    let (is_light, zoom, est_h) = {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        core.hide_gen += 1; // cancels any pending idle WebView2 destroy
        if open_settings {
            core.open_settings_on_load = true;
        }
        (core.prefs.is_light(), core.prefs.zoom, estimate_window_height(&core))
    };

    let bg_color = if is_light {
        WindowColor(252, 252, 252, 255)
    } else {
        WindowColor(0, 0, 0, 255)
    };
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.set_theme(Some(if is_light { Theme::Light } else { Theme::Dark }));
        let _ = win.set_background_color(Some(bg_color));
        let _ = win.set_zoom(zoom);
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
        if open_settings {
            let _ = app.emit("open-settings", ());
        }
        emit_and_sync(app, shared, false);
        return;
    }

    let initial_h = clamp_height_to_work_area(est_h, 1.0);
    let builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("AI Usage")
        .inner_size(640.0, initial_h)
        .min_inner_size(520.0, 320.0)
        .resizable(true)
        .center()
        .theme(Some(if is_light { Theme::Light } else { Theme::Dark }))
        .background_color(bg_color)
        .visible(true);

    if let Ok(win) = builder.build() {
        let scale = win.scale_factor().unwrap_or(1.0);
        let fitted_h = clamp_height_to_work_area(est_h, scale);
        let _ = win.set_size(LogicalSize::new(640.0, fitted_h));
        let _ = win.center();
        let _ = win.set_zoom(zoom);
        let app_clone = app.clone();
        let shared_clone = shared.clone();
        win.on_window_event(move |ev| {
            if let WindowEvent::CloseRequested { api, .. } = ev {
                api.prevent_close();
                hide_window_with_idle_destroy(&app_clone, &shared_clone);
            }
        });
        let _ = win.set_focus();
    }
}

fn hide_window_with_idle_destroy(app: &AppHandle, shared: &Shared) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
    let gen_id = {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        core.hide_gen += 1;
        core.hide_gen
    };
    let app_clone = app.clone();
    let shared_clone = shared.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(IDLE_DESTROY_SECS));
        let still_hidden = {
            let core = shared_clone.lock().unwrap_or_else(|e| e.into_inner());
            core.hide_gen == gen_id
        };
        if still_hidden
            && let Some(win) = app_clone.get_webview_window("main")
            && !win.is_visible().unwrap_or(true)
        {
            // Tear down WebView2 completely so idle tray RAM drops back to ~8 MB
            let _ = win.destroy();
        }
    });
}

// ---------- Provider checking ----------

fn trigger_refresh(app: &AppHandle, shared: &Shared, manual: bool, only: Option<Vec<&str>>, force_resets: Option<bool>) {
    let targets: Vec<String> = {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        let list: Vec<&str> = only.unwrap_or_else(|| PROVIDERS.to_vec());
        let now = now_epoch();
        let mut started = Vec::new();
        for p in list {
            let s = core.sched.entry(p.to_string()).or_default();
            if s.busy {
                continue;
            }
            s.busy = true;
            s.last = now;
            started.push(p.to_string());
        }
        started
    };

    if manual {
        emit_and_sync(app, shared, false);
    }

    let force = force_resets.unwrap_or(manual);
    for p in targets {
        let app_c = app.clone();
        let shared_c = shared.clone();
        std::thread::spawn(move || run_provider_check(&app_c, &shared_c, &p, force));
    }
}

fn run_provider_check(app: &AppHandle, shared: &Shared, p: &str, force: bool) {
    let hub_src = {
        let core = shared.lock().unwrap_or_else(|e| e.into_inner());
        core.hub.clone()
    };

    enum Outcome {
        Ok {
            rows: Vec<Row>,
            err: Option<String>,
            sent_at: Option<f64>,
            resets: Option<Vec<Reset>>,
            who: Option<Who>,
            accounts: Vec<Account>,
        },
        Unavailable(String),
        Err(String),
    }

    let outcome = (|| -> Outcome {
        if let Some((ref url, ref key)) = hub_src {
            match hub_accounts(url, key, p, force) {
                Ok((accounts, sent_at, err)) if !accounts.is_empty() => {
                    if p == "claude" {
                        CLAUDE_SESSION.close();
                    } else if p == "codex" {
                        CODEX_SESSION.close();
                    }
                    let rows = pool(&accounts, now_epoch());
                    return Outcome::Ok {
                        rows,
                        err,
                        sent_at,
                        resets: Some(vec![]),
                        who: None,
                        accounts,
                    };
                }
                Ok((_, _, _)) => {
                    // No hub accounts for this provider -> fall back to local PC login
                }
                Err(e) => return Outcome::Err(e.message().to_string()),
            }
        }

        match p {
            "claude" => match fetch_claude_dated() {
                Ok((rows, sent_at, who)) => {
                    let resets = claude_resets(force);
                    Outcome::Ok {
                        rows,
                        err: None,
                        sent_at,
                        resets: Some(resets),
                        who,
                        accounts: vec![],
                    }
                }
                Err(ProbeErr::Unavailable(m)) => Outcome::Unavailable(m),
                Err(ProbeErr::Failed(e)) => Outcome::Err(e),
            },
            "codex" => match fetch_codex() {
                Ok((rows, resets, who)) => Outcome::Ok {
                    rows,
                    err: None,
                    sent_at: Some(now_epoch()),
                    resets: Some(resets),
                    who,
                    accounts: vec![],
                },
                Err(ProbeErr::Unavailable(m)) => Outcome::Unavailable(m),
                Err(ProbeErr::Failed(e)) => Outcome::Err(e),
            },
            "antigravity" => match fetch_antigravity() {
                Ok((rows, who)) => Outcome::Ok {
                    rows,
                    err: None,
                    sent_at: Some(now_epoch()),
                    resets: Some(vec![]),
                    who,
                    accounts: vec![],
                },
                Err(ProbeErr::Unavailable(m)) => Outcome::Unavailable(m),
                Err(ProbeErr::Failed(e)) => Outcome::Err(e),
            },
            _ => Outcome::Err("unknown provider".into()),
        }
    })();

    let mut recheck_needed = false;
    let mut hub_changed = false;
    {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        if core.hub != hub_src {
            if let Some(s) = core.sched.get_mut(p) {
                s.busy = false;
            }
            hub_changed = true;
        } else {
            let now = now_epoch();
            let skip_resets = core.recheck.remove(p);
            let st = core.states.entry(p.to_string()).or_default();
            match outcome {
                Outcome::Unavailable(m) => {
                    st.rows.clear();
                    st.resets.clear();
                    st.checked_at = None;
                    st.error = None;
                    st.missing = Some(m);
                    st.account = None;
                    st.accounts.clear();
                    if let Some(s) = core.sched.get_mut(p) {
                        s.fails = 0;
                    }
                }
                Outcome::Ok {
                    rows,
                    err,
                    sent_at,
                    resets,
                    who,
                    mut accounts,
                } => {
                    if skip_resets {
                        for a in &mut accounts {
                            if let Some(old) = st.accounts.iter().find(|o| o.id.is_some() && o.id == a.id) {
                                a.resets = old.resets.clone();
                            }
                        }
                    }
                    let ts = numbers_time(st, &rows, sent_at, now);
                    st.rows = rows;
                    st.checked_at = Some(ts);
                    st.error = err;
                    st.missing = None;
                    st.account = who;
                    st.accounts = accounts;
                    if !skip_resets
                        && let Some(r) = resets
                    {
                        st.resets = r;
                    }
                    if let Some(s) = core.sched.get_mut(p) {
                        s.fails = 0;
                    }
                }
                Outcome::Err(e) => {
                    st.error = Some(e);
                    if let Some(s) = core.sched.get_mut(p) {
                        s.fails = s.fails.saturating_add(1);
                    }
                }
            }
            if let Some(s) = core.sched.get_mut(p) {
                s.busy = false;
                s.last = now;
            }
            if skip_resets {
                recheck_needed = true;
            }
            maybe_save_cache(&mut core);
        }
    }

    emit_and_sync(app, shared, false);
    if hub_changed || recheck_needed {
        let p_static = match p {
            "claude" => "claude",
            "codex" => "codex",
            _ => "antigravity",
        };
        trigger_refresh(app, shared, false, Some(vec![p_static]), Some(false));
    }
}

// ---------- Update checks ----------

fn run_manual_update_check(app: &AppHandle, shared: &Shared) {
    {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        if core.checking_update {
            return;
        }
        core.checking_update = true;
        core.check_note = None;
    }
    emit_and_sync(app, shared, true);

    let app_c = app.clone();
    let shared_c = shared.clone();
    std::thread::spawn(move || {
        let res = check_latest(true);
        let note = {
            let mut core = shared_c.lock().unwrap_or_else(|e| e.into_inner());
            core.checking_update = false;
            match res {
                Ok(Some(tag)) => {
                    core.update_tag = Some(tag);
                    core.check_note = None;
                    None
                }
                Ok(None) => {
                    let msg = format!("Up to date (v{VERSION})");
                    core.check_note = Some(msg.clone());
                    Some(msg)
                }
                Err(CheckError::RateLimitedUntil(t)) => {
                    let msg = format!("GitHub busy, try at {}", clock(t));
                    core.check_note = Some(msg.clone());
                    Some(msg)
                }
                Err(CheckError::Other) => {
                    let msg = "Couldn't check".to_string();
                    core.check_note = Some(msg.clone());
                    Some(msg)
                }
            }
        };
        emit_and_sync(&app_c, &shared_c, true);
        if let Some(expected) = note {
            std::thread::sleep(Duration::from_secs(4));
            let cleared = {
                let mut core = shared_c.lock().unwrap_or_else(|e| e.into_inner());
                if core.check_note.as_deref() == Some(expected.as_str()) {
                    core.check_note = None;
                    true
                } else {
                    false
                }
            };
            if cleared {
                emit_and_sync(&app_c, &shared_c, true);
            }
        }
    });
}

// ---------- Tauri IPC Commands ----------

#[tauri::command]
fn get_payload(shared: State<Shared>) -> UiPayload {
    let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
    let p = build_payload(&core);
    core.open_settings_on_load = false;
    p
}

#[tauri::command]
fn refresh_now(app: AppHandle, shared: State<Shared>) {
    trigger_refresh(&app, shared.inner(), true, None, Some(true));
}

#[tauri::command]
fn set_theme(app: AppHandle, shared: State<Shared>, theme: String) -> UiPayload {
    if matches!(theme.as_str(), "dark" | "light" | "system") {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        core.prefs.theme = theme;
        let _ = settings::save(&core.settings_path, &core.prefs);
    }
    emit_and_sync(&app, shared.inner(), false);
    let core = shared.lock().unwrap_or_else(|e| e.into_inner());
    build_payload(&core)
}

#[tauri::command]
fn set_tray_color(app: AppHandle, shared: State<Shared>, provider: String, color: String) -> UiPayload {
    {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        if core.prefs.set_tray_color(&provider, &color) {
            let _ = settings::save(&core.settings_path, &core.prefs);
        }
    }
    emit_and_sync(&app, shared.inner(), false);
    let core = shared.lock().unwrap_or_else(|e| e.into_inner());
    build_payload(&core)
}

#[tauri::command]
fn reset_tray_color(app: AppHandle, shared: State<Shared>, provider: String) -> UiPayload {
    let def = default_tray_color(&provider).to_string();
    set_tray_color(app, shared, provider, def)
}

fn apply_hub(core: &mut CoreState, url: &str, key: &str) -> bool {
    core.hub_note = None;
    if hub_base(url).is_none() {
        core.hub_note = Some(if hub_unprotected(url) {
            HUB_HTTP_ERROR.to_string()
        } else {
            "The address must start with http:// or https://".to_string()
        });
        return false;
    }
    if key.is_empty() && !core.hub.as_ref().is_some_and(|(saved, _)| same_hub_host(saved, url)) {
        core.hub_note = Some(if core.hub.is_none() {
            "Paste the hub's management key".to_string()
        } else {
            "Paste the management key again for this address".to_string()
        });
        return false;
    }
    let locked = if key.is_empty() {
        Ok(core.prefs.hub_key.clone())
    } else {
        win::dpapi_lock(key)
    };
    let Ok(enc) = locked else {
        core.hub_note = Some("Windows couldn't save the key".to_string());
        return false;
    };
    core.prefs.hub_url = url.to_string();
    core.prefs.hub_key = enc;
    core.hub = core
        .prefs
        .unlocked_hub()
        .filter(|(u, _)| hub_base(u).is_some());
    let _ = settings::save(&core.settings_path, &core.prefs);
    core.hub_note = Some("Saved.".to_string());
    true
}

#[tauri::command]
fn save_hub(app: AppHandle, shared: State<Shared>, url: String, key: String) -> UiPayload {
    let should_refresh = {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        apply_hub(&mut core, url.trim(), key.trim())
    };
    emit_and_sync(&app, shared.inner(), false);
    if should_refresh {
        trigger_refresh(&app, shared.inner(), true, None, Some(true));
    }
    let core = shared.lock().unwrap_or_else(|e| e.into_inner());
    build_payload(&core)
}

#[tauri::command]
fn remove_hub(app: AppHandle, shared: State<Shared>) -> UiPayload {
    {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        core.prefs.hub_url.clear();
        core.prefs.hub_key.clear();
        core.hub = None;
        core.hub_note = Some("Hub removed".to_string());
        for st in core.states.values_mut() {
            st.accounts.clear();
        }
        let _ = settings::save(&core.settings_path, &core.prefs);
    }
    emit_and_sync(&app, shared.inner(), false);
    trigger_refresh(&app, shared.inner(), true, None, Some(true));
    let core = shared.lock().unwrap_or_else(|e| e.into_inner());
    build_payload(&core)
}

#[tauri::command]
fn use_reset_cmd(
    app: AppHandle,
    shared: State<Shared>,
    provider: String,
    kind: String,
    account: Option<String>,
) {
    let job = {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        if core.spending.is_some() {
            return;
        }
        let hub = core.hub.clone().filter(|_| account.is_some());
        if account.is_some() && hub.is_none() {
            return;
        }
        let Some(r) = core
            .states
            .get_mut(&provider)
            .and_then(|st| st.resets_mut(account.as_deref()))
            .and_then(|list| list.iter().find(|r| r.kind == kind))
            .cloned()
        else {
            return;
        };
        core.spending = Some(provider.clone());
        let (key, credit) = core
            .spend_keys
            .get(&(provider.clone(), account.clone(), kind.clone()))
            .cloned()
            .unwrap_or_else(|| (uuid::Uuid::new_v4().simple().to_string(), r.credit_id.clone()));
        let mut r_use = r;
        r_use.credit_id = credit;
        (r_use, key, account, hub)
    };

    emit_and_sync(&app, shared.inner(), false);

    let app_c = app.clone();
    let shared_c = shared.inner().clone();
    std::thread::spawn(move || {
        let (reset, key, account, hub) = job;
        let outcome = match hub.as_ref().zip(account.as_ref()) {
            Some(((url, hub_key), id)) => hub_use_reset(url, hub_key, id, &reset, &key),
            None => use_reset(&reset, &key),
        };
        let p = reset.provider.clone();
        let kind = reset.kind.clone();
        let msg = outcome_message(outcome).to_string();

        {
            let mut core = shared_c.lock().unwrap_or_else(|e| e.into_inner());
            core.spending = None;
            let spend = (p.clone(), account.clone(), kind.clone());
            let retry = core.spend_keys.get(&spend).is_some_and(|(k, _)| k == &key);
            if is_settled(outcome) || (outcome == "refused" && !retry) {
                core.spend_keys.remove(&spend);
            } else {
                core.spend_keys.insert(spend, (key, reset.credit_id.clone()));
            }
            if is_spent(outcome)
                && let Some(list) = core
                    .states
                    .get_mut(&p)
                    .and_then(|st| st.resets_mut(account.as_deref()))
            {
                *list = without_one(list, &kind);
            }
            core.reset_notes.insert(p.clone(), msg.clone());
            if core.sched.get(&p).is_some_and(|s| s.busy) {
                core.recheck.insert(p.clone());
            }
        }

        emit_and_sync(&app_c, &shared_c, false);
        let p_static = match p.as_str() {
            "claude" => "claude",
            "codex" => "codex",
            _ => "antigravity",
        };
        trigger_refresh(&app_c, &shared_c, true, Some(vec![p_static]), Some(false));

        let app_note = app_c.clone();
        let shared_note = shared_c.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(6));
            let cleared = {
                let mut core = shared_note.lock().unwrap_or_else(|e| e.into_inner());
                if core.reset_notes.get(&p).map(String::as_str) == Some(msg.as_str()) {
                    core.reset_notes.remove(&p);
                    true
                } else {
                    false
                }
            };
            if cleared {
                emit_and_sync(&app_note, &shared_note, false);
            }
        });
    });
}

#[tauri::command]
fn check_updates_cmd(app: AppHandle, shared: State<Shared>) {
    run_manual_update_check(&app, shared.inner());
}

fn start_in_app_update(app: &AppHandle, shared: &Shared) {
    let tag = {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        if core.updating {
            return;
        }
        core.updating = true;
        let t = core.update_tag.clone();
        core.update_progress = Some(UpdateProgress {
            stage: "fetching".into(),
            tag: t.clone().unwrap_or_else(|| "latest".into()),
            percent: 5,
            detail: "Checking release details…".into(),
            error: None,
        });
        t
    };

    // Ensure the window is visible so the user sees the sleek in-app progress bar
    open_window(app, shared, false);
    if let Some(prog) = {
        let core = shared.lock().unwrap_or_else(|e| e.into_inner());
        core.update_progress.clone()
    } {
        let _ = app.emit("update-progress", &prog);
    }

    let app_c = app.clone();
    let shared_c = shared.clone();
    std::thread::spawn(move || {
        let res = run_in_app_update(tag.as_deref(), "https://api.github.com", |prog| {
            {
                let mut core = shared_c.lock().unwrap_or_else(|e| e.into_inner());
                core.update_progress = Some(prog.clone());
            }
            let _ = app_c.emit("update-progress", &prog);
        });
        if res.is_err() {
            let mut core = shared_c.lock().unwrap_or_else(|e| e.into_inner());
            core.updating = false;
        }
    });
}

#[tauri::command]
fn start_update_cmd(app: AppHandle, shared: State<Shared>) {
    start_in_app_update(&app, shared.inner());
}

#[tauri::command]
fn dismiss_update_cmd(shared: State<Shared>) {
    let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
    if !core.updating {
        core.update_progress = None;
    }
}

#[tauri::command]
fn hide_window_cmd(app: AppHandle, shared: State<Shared>) {
    hide_window_with_idle_destroy(&app, shared.inner());
}

#[tauri::command]
fn set_zoom_cmd(app: AppHandle, shared: State<Shared>, zoom: f64) -> f64 {
    let clamped = ((zoom.clamp(0.65, 1.65)) * 100.0).round() / 100.0;
    {
        let mut core = shared.lock().unwrap_or_else(|e| e.into_inner());
        core.prefs.zoom = clamped;
        let _ = settings::save(&core.settings_path, &core.prefs);
    }
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.set_zoom(clamped);
    }
    clamped
}

#[tauri::command]
fn fit_window_height_cmd(app: AppHandle, shared: State<Shared>, content_height: f64) {
    let zoom = {
        let core = shared.lock().unwrap_or_else(|e| e.into_inner());
        core.prefs.zoom
    };
    if let Some(win) = app.get_webview_window("main") {
        let scale = win.scale_factor().unwrap_or(1.0);
        let cur_w = win
            .inner_size()
            .map(|s| s.width as f64 / scale)
            .unwrap_or(640.0)
            .max(520.0);
        let desired = clamp_height_to_work_area(content_height * zoom + 4.0, scale);
        let _ = win.set_size(LogicalSize::new(cur_w, desired));
        let _ = win.center();
    }
}

// ---------- Main entry ----------

fn main() {
    let start_hidden = std::env::args().any(|a| a == "--hidden");
    let start_update = std::env::args()
        .skip(1)
        .any(|a| a.to_ascii_lowercase().starts_with("aiusage://update"));
    let Some(instance_guard) = win::InstanceGuard::acquire(!start_hidden, start_update) else {
        return;
    };
    win::set_app_user_model_id("AIUsage.App");
    win::enable_dark_menus();

    let shared: Shared = Arc::new(Mutex::new(CoreState::new(win::work_dir())));
    let shared_setup = shared.clone();
    let shared_wake = shared.clone();
    let shared_upd_wake = shared.clone();

    let app = tauri::Builder::default()
        .manage(shared.clone())
        .invoke_handler(tauri::generate_handler![
            get_payload,
            refresh_now,
            set_theme,
            set_tray_color,
            reset_tray_color,
            save_hub,
            remove_hub,
            use_reset_cmd,
            check_updates_cmd,
            start_update_cmd,
            dismiss_update_cmd,
            hide_window_cmd,
            set_zoom_cmd,
            fit_window_height_cmd
        ])
        .setup(move |app| {
            let handle = app.handle().clone();

            // Wake-up listeners for second instance launches & notification clicks
            let wake_handle = handle.clone();
            instance_guard.spawn_wake_listener(move || {
                open_window(&wake_handle, &shared_wake, false);
            });
            let upd_wake_handle = handle.clone();
            instance_guard.spawn_update_listener(move || {
                start_in_app_update(&upd_wake_handle, &shared_upd_wake);
            });
            // Keep guard alive for process lifetime
            app.manage(instance_guard);

            // Build 3 tray icons (Claude, Codex, optional Antigravity)
            let icon_px = win::tray_icon_size();
            {
                let core = shared_setup.lock().unwrap_or_else(|e| e.into_inner());
                for p in PROVIDERS {
                    let menu = build_tray_menu(&handle, &core)?;
                    let placeholder = render_tray_icon("–", "none", core.prefs.tray_color(p), icon_px);
                    let shared_menu = shared_setup.clone();
                    let shared_click = shared_setup.clone();
                    TrayIconBuilder::with_id(p)
                        .icon(placeholder)
                        .tooltip(full_name(p))
                        .menu(&menu)
                        .show_menu_on_left_click(false)
                        .on_menu_event(move |app, ev| match ev.id.as_ref() {
                            "open" => open_window(app, &shared_menu, false),
                            "settings" => open_window(app, &shared_menu, true),
                            "refresh" => trigger_refresh(app, &shared_menu, true, None, Some(true)),
                            "check" => run_manual_update_check(app, &shared_menu),
                            "update" => start_in_app_update(app, &shared_menu),
                            "quit" => {
                                std::thread::spawn(close_all_sessions);
                                app.exit(0);
                            }
                            _ => {}
                        })
                        .on_tray_icon_event(move |tray, ev| {
                            if let TrayIconEvent::Click {
                                button: MouseButton::Left,
                                button_state: MouseButtonState::Up,
                                ..
                            } = ev
                            {
                                open_window(tray.app_handle(), &shared_click, false);
                            }
                        })
                        .build(app)?;
                }
            }

            // Initial tray paint from cached `last.json`
            emit_and_sync(&handle, &shared_setup, false);

            if start_update {
                start_in_app_update(&handle, &shared_setup);
            } else if !start_hidden {
                open_window(&handle, &shared_setup, false);
            }

            // First check right away
            trigger_refresh(&handle, &shared_setup, false, None, Some(false));

            // Background scheduler loop (checks due providers every 1s + refreshes countdowns every 10s)
            let sched_app = handle.clone();
            let sched_shared = shared_setup.clone();
            std::thread::spawn(move || {
                let mut ui_tick = Instant::now();
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    let due: Vec<&str> = {
                        let core = sched_shared.lock().unwrap_or_else(|e| e.into_inner());
                        let now = now_epoch();
                        PROVIDERS
                            .iter()
                            .copied()
                            .filter(|p| {
                                let s = core.sched.get(*p);
                                let busy = s.is_some_and(|x| x.busy);
                                let last = s.map_or(0.0, |x| x.last);
                                !busy && now - last >= core.interval(p)
                            })
                            .collect()
                    };
                    if !due.is_empty() {
                        trigger_refresh(&sched_app, &sched_shared, false, Some(due), Some(false));
                    }
                    if ui_tick.elapsed() >= Duration::from_secs(10) {
                        ui_tick = Instant::now();
                        emit_and_sync(&sched_app, &sched_shared, false);
                    }
                }
            });

            // Background GitHub Releases update watcher (1 min after launch, then every 12 hours)
            let upd_app = handle.clone();
            let upd_shared = shared_setup.clone();
            std::thread::spawn(move || {
                let mut wait = UPDATE_FIRST_SECS;
                loop {
                    std::thread::sleep(Duration::from_secs(wait));
                    if let Ok(Some(tag)) = check_latest(false) {
                        let (changed, should_toast) = {
                            let mut core = upd_shared.lock().unwrap_or_else(|e| e.into_inner());
                            let changed = core.update_tag.as_deref() != Some(tag.as_str());
                            if changed {
                                core.update_tag = Some(tag.clone());
                            }
                            let should_toast = core.prefs.notified_tag != tag;
                            if should_toast {
                                core.prefs.notified_tag = tag.clone();
                                let _ = settings::save(&core.settings_path, &core.prefs);
                            }
                            (changed, should_toast)
                        };
                        if should_toast {
                            notify_update(&tag);
                        }
                        if changed {
                            emit_and_sync(&upd_app, &upd_shared, true);
                        }
                    }
                    wait = UPDATE_EVERY_SECS;
                }
            });

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error building AI Usage");

    app.run(|_handle, event| {
        if let tauri::RunEvent::ExitRequested { api, code, .. } = event
            && code.is_none()
        {
            // Closing or destroying the popup window must keep the tray app running
            api.prevent_exit();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn hub_bars_carry_badges_only_for_two_or_more_accounts() {
        let mut core = CoreState::new(std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()));
        let acc = |email: &str, keys: &[&str]| Account {
            rows: keys
                .iter()
                .map(|k| Row {
                    key: (*k).into(),
                    label: (*k).into(),
                    used: 10.0,
                    resets_at: None,
                    window_mins: Some(300),
                })
                .collect(),
            who: Some(Who {
                email: Some(email.into()),
                plan: None,
            }),
            id: None,
            resets: vec![],
        };
        let shown = |core: &CoreState| -> Vec<Vec<Option<String>>> {
            build_payload(core).providers[0]
                .rows
                .iter()
                .map(|r| r.bars.iter().map(|b| b.initials.clone()).collect())
                .collect()
        };
        let accounts = vec![
            acc("hana@example.com", &["seven_day"]),
            acc("omar@work.example", &["five_hour", "seven_day"]),
        ];
        let st = core.states.get_mut("claude").unwrap();
        st.rows = pool(&accounts, 0.0);
        st.accounts = accounts;
        assert_eq!(
            shown(&core),
            [
                vec![Some("HE".to_string()), Some("OW".to_string())],
                vec![Some("OW".to_string())]
            ]
        );

        let st = core.states.get_mut("claude").unwrap();
        st.accounts.truncate(1);
        st.rows = pool(&st.accounts, 0.0);
        assert_eq!(shown(&core), [vec![None]]);
    }

    #[test]
    fn hub_bars_carry_each_accounts_banked_resets() {
        let mut core = CoreState::new(std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()));
        let reset = |kind: &str, count: u32| Reset {
            provider: "claude".into(),
            kind: kind.into(),
            label: format!("{kind} reset"),
            description: String::new(),
            count,
            expires_at: None,
            credit_id: Some(format!("grant_{kind}")),
        };
        let acc = |id: &str, email: &str, resets: Vec<Reset>| Account {
            rows: vec![Row {
                key: "five_hour".into(),
                label: "Session".into(),
                used: 10.0,
                resets_at: None,
                window_mins: Some(300),
            }],
            who: Some(Who {
                email: Some(email.into()),
                plan: None,
            }),
            id: Some(id.into()),
            resets,
        };
        let accounts = vec![
            acc("cl-1", "hana@example.com", vec![reset("full", 2), reset("fable", 1)]),
            acc("cl-2", "omar@work.example", vec![]),
        ];
        let st = core.states.get_mut("claude").unwrap();
        st.rows = pool(&accounts, 0.0);
        st.accounts = accounts;

        let payload = build_payload(&core);
        let shown = payload.providers[0].rows[0]
            .bars
            .iter()
            .map(|b| {
                let credits: Vec<_> = b.card.credits.iter().map(|c| (c.kind.clone(), c.account.clone())).collect();
                (b.banked, credits)
            })
            .collect::<Vec<_>>();
        let on_first = |kind: &str| (kind.to_string(), Some("cl-1".to_string()));
        assert_eq!(shown, [(3, vec![on_first("full"), on_first("fable")]), (0, vec![])]);
        assert!(tooltip(full_name("claude"), &core.states["claude"], 0.0, None).contains("3 free resets"));
    }

    #[test]
    fn a_saved_hub_key_is_only_sent_to_the_hub_it_was_saved_for() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let mut core = CoreState::new(dir.clone());
        let saved_a = Some(("https://hub-a.example/management.html".to_string(), "mgmt-key".to_string()));

        assert!(apply_hub(&mut core, "https://hub-a.example", "mgmt-key"));
        assert!(apply_hub(&mut core, "https://hub-a.example/management.html", ""));
        assert_eq!(core.hub, saved_a);

        for elsewhere in ["https://hub-b.example", "https://hub-a.example:8443", "http://localhost:8317"] {
            assert!(!apply_hub(&mut core, elsewhere, ""), "kept the key for {elsewhere}");
            assert_eq!(core.hub, saved_a);
            assert_eq!(settings::load(&core.settings_path).hub_url, "https://hub-a.example/management.html");
        }

        assert!(apply_hub(&mut core, "https://hub-b.example", "other-key"));
        assert_eq!(core.hub, Some(("https://hub-b.example".into(), "other-key".into())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refresh_can_queue_tray_work_while_the_ui_owns_state() {
        let app = tauri::Builder::default()
            .any_thread()
            .build(tauri::generate_context!())
            .unwrap();
        let empty_profile = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let shared = Arc::new(Mutex::new(CoreState::new(empty_profile)));
        let handle = app.handle().clone();
        let worker_state = shared.clone();
        let (sent, received) = mpsc::channel();

        // Model a tray click in progress. The UI can't service a native tray
        // setter or release its state until this callback returns.
        let ui_state = shared.lock().unwrap();
        let worker = std::thread::spawn(move || {
            emit_and_sync(&handle, &worker_state, false);
            sent.send(()).unwrap();
        });
        let queued = received.recv_timeout(Duration::from_secs(3));
        drop(ui_state);
        worker.join().unwrap();
        assert!(queued.is_ok(), "refresh waited on the busy UI thread");
    }
}
