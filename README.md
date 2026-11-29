<div align="center">

# AI Usage

**Live Claude Code, Codex & Antigravity plan limits right next to your Windows clock.**

[![Windows 10/11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D6?style=flat-square&logo=windows&logoColor=white)](#install)
[![Latest Release](https://img.shields.io/github/v/release/Ahmadelmacho/ai-usage?style=flat-square&color=d97757)](https://github.com/Ahmadelmacho/ai-usage/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-555?style=flat-square)](LICENSE)

<br>

<img src="docs/screenshots/tray.png" width="560" alt="Windows taskbar preview with Claude (94 orange), Codex (100 white), and optional Antigravity (96 purple) next to the clock">

<br><br>

<img src="docs/screenshots/dark.png" width="840" alt="Usage limits window in dark mode with annotated callouts for pace tracking, frosted hover cards, free resets, and optional Antigravity">

</div>

## Install

Paste into PowerShell — no admin rights or Python required:

```powershell
irm https://raw.githubusercontent.com/Ahmadelmacho/ai-usage/main/get.ps1 | iex
```

Run the same command anytime to update, or click **Update to vX.Y.Z** right inside the app when a new release drops. Every download is SHA-256 verified against GitHub, with automatic rollback if an update fails.

**Needs:** Windows 10 or 11, plus a signed-in **Claude Code**, **Codex**, or **Antigravity** subscription (API-key logins don't have plan limits).

---

## Highlights

- **Taskbar numbers at a glance** — **Orange** for Claude, **white** for Codex, **purple** for Antigravity (5-hour % left, or weekly when a plan has no 5-hour window). Turns **amber** at 25% and **red** at 10%.
- **Zero tokens spent** — Reads limits directly from your local logins. No prompts, no model calls, updates every 5 seconds.
- **Hover cards & pace tracking** — Hover any bar for reset countdown, even-pace marker, plan, and blurred email (click to reveal). Supports **Dark**, **Light**, and **Match Windows** themes.
- **One-click free resets** — Shows banked Claude and Codex free resets on each bar and lets you redeem them (with confirmation).
- **Zero clutter for what you don't use** — Missing CLIs get no tray number, and **Antigravity stays completely hidden** (no tray icon, no window section, no Settings row) unless you have it.
- **Optional multi-account hub** — Connect a [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI) hub to see side-by-side bars per account and the pooled average.

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/light.png" width="420" alt="Light mode and Match Windows theme"><br>
      <sub><b>Light mode &amp; Match Windows</b></sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/hub.png" width="420" alt="Multi-account CLIProxyAPI hub with side-by-side bars per account"><br>
      <sub><b>Multi-account CLIProxyAPI hub</b></sub>
    </td>
  </tr>
</table>

---

## Multi-account hub (optional)

Running [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI) with multiple Claude, Codex, or Antigravity accounts?

1. Open **Settings** (gear icon in the window, or right-click a tray number → **Settings…**).
2. Under **Hub**, enter your hub URL (e.g. `http://localhost:8317`) and management key.
3. Click **Save**.

Each limit shows one bar per account side by side, with the pooled average as the big number and tray number. Providers with no hub account fall back to your local PC login automatically.

---

<details>
<summary><b>Privacy &amp; what it reads</b></summary>

- **Zero prompts / zero token spend.** Email and plan stay in memory only — never saved, logged, or sent anywhere.
- **Claude free resets:** reads `claudeAiOauth.accessToken` from `~/.claude/.credentials.json` (or `CLAUDE_CONFIG_DIR`) only for the two Anthropic reset calls, over HTTPS with Windows certificate verification and no redirects. Never saved, logged, or refreshed.
- **Local state:** reads account ID, org ID, and cached utilization from `~/.claude.json`, file mtime only from `~/.codex/auth.json`, and (if running) the local Antigravity daemon descriptor in `~/.gemini/antigravity/daemon`.
- **Hub key:** stored encrypted with Windows DPAPI in `%LOCALAPPDATA%\AIUsage\settings.json` (locked to your Windows login) and sent only to the hub URL you configure. Use `https://` or a private/local network.
- **Logs & cache:** kept locally in `%LOCALAPPDATA%\AIUsage`. Review `app.log` before sharing it, as it can contain CLI error messages.

</details>

<details>
<summary><b>How it works under the hood</b></summary>

Uses the same local probing approach as [T3 Code](https://github.com/pingdotgg/t3code) (MIT):

- **Claude Code:** persistent `claude -p --input-format stream-json` session with `get_usage` control requests (plugins & auto-updates disabled; restarted every 30 min or on login switch). Free resets use `GET /api/oauth/usage?cedar_ember=1` and `POST /api/organizations/<org>/reset_rate_limits`.
- **Codex:** persistent `codex app-server` session calling `account/rateLimits/read`, `account/read`, and `account/rateLimitResetCredit/consume`.
- **Antigravity (optional):** queries a running local Antigravity daemon (`RetrieveUserQuotaSummary` & `GetUserStatus` over loopback) or your CLIProxyAPI hub (`v1internal:retrieveUserQuotaSummary` & `v1internal:loadCodeAssist`).
- **Hub:** lists accounts via `GET <hub>/v0/management/auth-files` and fetches usage through `POST <hub>/v0/management/api-call` every 5 minutes (or immediately on Refresh).

</details>

<details>
<summary><b>Build from source &amp; uninstall</b></summary>

**Build (Python 3.13 on Windows):**

```powershell
py -3.13 -m venv .venv
.\.venv\Scripts\pip install --require-hashes -r requirements.lock
.\build.ps1      # builds dist\AIUsage\AIUsage.exe
.\install.ps1    # adds shortcuts and starts it
.\.venv\Scripts\python -m pytest -q   # set $env:LIVE=1 to also test real signed-in CLIs
```

To release, update `__version__` in `usage_tray/__init__.py`, commit, and push tag `vX.Y.Z` — GitHub Actions tests, builds, and publishes `AIUsage.zip`.

**Uninstall:**

1. Right-click a tray number → **Close**.
2. Delete `AI Usage.lnk` from Start Menu (`shell:programs`) and Startup (`shell:startup`).
3. Delete `%LOCALAPPDATA%\Programs\AIUsage` and `%LOCALAPPDATA%\AIUsage`.

</details>

---

<sub>MIT License ([LICENSE](LICENSE)) · Not affiliated with Anthropic, OpenAI, or Google · Claude and Codex icons via [Lobe Icons](https://github.com/lobehub/lobe-icons) (MIT, see [usage_tray/logos/LICENSE](usage_tray/logos/LICENSE)) · Screenshots generated from synthetic data via `python docs/screenshots/make.py`</sub>
