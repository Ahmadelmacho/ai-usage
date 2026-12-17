<div align="center">

# AI Usage

**A Windows system tray app for tracking Claude Code, OpenAI Codex, and Google Antigravity usage limits.**

See your remaining allowance next to the clock. Click a number to see when your limit resets.

[![Windows 10/11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D6?style=flat-square&logo=windows&logoColor=white)](#install)
[![Built with Rust + Tauri v2](https://img.shields.io/badge/Rust-Tauri%20v2-d97757?style=flat-square&logo=rust&logoColor=white)](#build-from-source)
[![Latest Release](https://img.shields.io/github/v/release/Ahmadelmacho/ai-usage?style=flat-square&color=d97757)](https://github.com/Ahmadelmacho/ai-usage/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-555?style=flat-square)](LICENSE)

<br>

<a href="https://raw.githubusercontent.com/Ahmadelmacho/ai-usage/main/docs/screenshots/tray.png"><img src="docs/screenshots/tray.png" width="560" alt="Windows system tray showing 94% left for Claude Code, 100% for Codex, and 96% for Antigravity"></a>

<br><br>

<a href="https://raw.githubusercontent.com/Ahmadelmacho/ai-usage/main/docs/screenshots/dark.png"><img src="docs/screenshots/dark.png" width="840" alt="AI Usage in dark mode with plan limits, reset countdowns, and pace markers"></a>

</div>

<a name="install"></a>

## Install on Windows

You'll need Windows 10 or 11 with [WebView2](https://developer.microsoft.com/microsoft-edge/webview2/). For local tracking, sign in to Claude Code or Codex with an account that has plan limits, or run Antigravity on your PC. One provider is enough.

Open PowerShell and run this command. It installs AI Usage for your Windows user and starts the app. You don't need administrator access.

```powershell
irm https://raw.githubusercontent.com/Ahmadelmacho/ai-usage/main/get.ps1 | iex
```

To update, run the same command again or click **Update to vX.Y.Z** when it appears in the app. AI Usage checks GitHub for new releases every 12 hours and verifies the download before installing it.

---

<a name="highlights"></a>

## What do the tray numbers mean?

Each number is the percentage of a plan limit you have left. An orange **94** means you have 94% of your Claude Code allowance left for the displayed window. Codex is white and Antigravity is purple by default. The numbers turn amber at 25% remaining and red at 10%.

- **Check your reset time.** Click a tray number to open the usage window. Claude shows the five-hour limit in the tray when available and uses the weekly limit otherwise. The window shows the other limits your provider reports.
- **See if you're on pace.** The marker on each timed bar shows where you'd be if you spread your usage evenly until reset. Hover over a bar for the countdown and account details.
- **Use a free reset.** When a Claude or Codex account has a banked reset credit, its bar shows a ticket with the count. Hover over the bar and click **Use reset**. This works for your local login and for each hub account. The app asks you to confirm first.
- **Make the numbers easier to read.** Pick a color for each provider, choose a light or dark theme, or match Windows. Hold `Ctrl` and scroll to zoom the window.

<table>
  <tr>
    <td align="center" width="50%">
      <a href="https://raw.githubusercontent.com/Ahmadelmacho/ai-usage/main/docs/screenshots/light.png"><img src="docs/screenshots/light.png" width="420" alt="Usage window showing plan limits in the light theme"></a><br>
      <sub><b>Light mode &amp; Match Windows</b></sub>
    </td>
    <td align="center" width="50%">
      <a href="https://raw.githubusercontent.com/Ahmadelmacho/ai-usage/main/docs/screenshots/settings.png"><img src="docs/screenshots/settings.png" width="420" alt="Settings with a color picker for the tray numbers and usage bars"></a><br>
      <sub><b>Custom tray and bar colors</b></sub>
    </td>
  </tr>
  <tr>
    <td align="center" colspan="2">
      <a href="https://raw.githubusercontent.com/Ahmadelmacho/ai-usage/main/docs/screenshots/hub.png"><img src="docs/screenshots/hub.png" width="520" alt="Multi-account CLIProxyAPI hub with side-by-side bars per account"></a><br>
      <sub><b>Multi-account CLIProxyAPI hub</b></sub>
    </td>
  </tr>
</table>

---

<a name="multi-account-hub-optional"></a>

## Can I track multiple accounts?

Yes. Connect a [CLIProxyAPI](https://github.com/router-for-me/CLIProxyAPI) hub to see each account's limit side by side. Each bar starts with the account's initials. The tray shows the average for that provider.

1. Right-click a tray number and choose **Settings**.
2. Under **Hub (optional)**, enter the hub address (for example, `http://localhost:8317`) and its management key.
3. Click **Save**. If the hub has no account for a provider, AI Usage checks your local login for that provider.

## Common questions

### Does checking my usage spend tokens?

No. AI Usage reads the limits your provider reports. Checking how much you have left sends no prompts and uses no model tokens.

### Can I track API spending with AI Usage?

No. AI Usage shows how much of your plan you have left. For API token counts and charges, check your provider's billing dashboard.

### How often do the numbers refresh?

AI Usage normally checks local limits every five seconds and hub accounts every five minutes. To check sooner, right-click a tray number and choose **Refresh**.

---

<details>
<summary><b>Privacy &amp; what it reads</b></summary>

- Account email and plan details stay in memory. The window hides your email until you click to reveal it. When a hub has two or more accounts for one provider, each bar shows a short badge from that account's email: the first character of the name and the first of the domain. Accounts that would share a badge get a letter and a number.
- For Claude free resets, the app reads the sign-in token from `~/.claude/.credentials.json` (or the directory set by `CLAUDE_CONFIG_DIR`). It uses the token over HTTPS to check available resets and to redeem one when you confirm. The token goes only to `api.anthropic.com` and is never saved or logged. For hub accounts, AI Usage never sees the account's token. It asks the hub to make the same calls, and the hub adds the token.
- AI Usage reads Claude account information and cached usage from `~/.claude.json`. It checks the modification time of the Codex sign-in file to detect account changes. For local Antigravity, it reads the running daemon's descriptor from `~/.gemini/antigravity/daemon`.
- If you connect a hub, Windows encrypts its management key for your Windows login in `%LOCALAPPDATA%\AIUsage\settings.json`. The app sends the key only to the hub address you set. Plain HTTP is allowed for localhost and Tailscale addresses (`*.ts.net` or `100.64.0.0/10`). Other hosts require HTTPS.
- The usage cache in `%LOCALAPPDATA%\AIUsage\last.json` holds the last readings and reset information. It excludes account emails and sign-in credentials.

</details>

<details>
<summary><b>How it works under the hood</b></summary>

AI Usage is a native Windows app built with Rust and Tauri v2. Like [T3 Code](https://github.com/pingdotgg/t3code), it keeps CLI sessions open to read usage. Windows closes the child processes when AI Usage exits.

- **Claude Code** reads plan limits with `get_usage` in a `claude -p --input-format stream-json` session. Free resets use Anthropic's usage and reset endpoints.
- **Codex** uses `codex app-server` and its `account/rateLimits/read`, `account/read`, and `account/rateLimitResetCredit/consume` methods.
- **Antigravity** reads quota and account details from the local daemon over loopback, or through the optional hub. Antigravity stays hidden if you don't use it.
- **CLIProxyAPI** lists accounts through `GET /v0/management/auth-files` and reads their usage in parallel through `POST /v0/management/api-call`. The same endpoint checks and redeems each account's free resets: Anthropic's usage, profile and reset endpoints for Claude, and ChatGPT's `wham/rate-limit-reset-credits` endpoints for Codex.

</details>

<a name="build-from-source--uninstall"></a>
<a name="build-from-source"></a>

<details>
<summary><b>Build from source &amp; uninstall</b></summary>

On Windows 10 or 11, use the Rust MSVC toolchain to build the app.

```powershell
.\build.ps1                   # builds dist\AIUsage\AIUsage.exe (~7 MB standalone)
.\pack.ps1                    # builds dist\AIUsage.zip ready to share or release
cargo test --manifest-path src-tauri/Cargo.toml  # runs the Rust tests
```

To regenerate the screenshots with sample data, use Chrome or Edge and install Pillow.

```powershell
.\.venv\Scripts\python.exe docs\screenshots\make.py
```

**Uninstall**

1. Right-click a tray number and select **Close**.
2. Delete `AI Usage.lnk` from Start Menu (`shell:programs`) and Startup (`shell:startup`).
3. Delete `%LOCALAPPDATA%\Programs\AIUsage` and `%LOCALAPPDATA%\AIUsage`.

</details>

---

<sub>MIT License ([LICENSE](LICENSE)) · Not affiliated with Anthropic, OpenAI, or Google · Claude and Codex icons via [Lobe Icons](https://github.com/lobehub/lobe-icons) (MIT, see [usage_tray/logos/LICENSE](usage_tray/logos/LICENSE)) · Screenshots generated from synthetic data via `python docs/screenshots/make.py`</sub>
