Scheduled checkup of the AI Usage tray app. Ahmad asked for it on 2026-11-10, to run 3 days later. Nobody is watching this run. Your last message is shown in a PowerShell window and sent to Ahmad's Telegram as plain text; the script adds the line telling him how to open this session.

Rules for this run
- Look, don't change: no code edits, no rebuild, no restart or stop of the app or its hidden copies, no settings or scheduled task changes. If you find a bug, describe the fix and how sure you are; Ahmad will open this session later to approve it.
- Write the vault as the global CLAUDE.md requires (build log + Dashboard). Never print or store the contents of ~/.claude/.credentials.json or ~/.codex/auth.json (tokens).
- This is a scheduled run: never run the mesh watcher, and don't send Telegram messages yourself.

What the app is
- Project: C:\Users\Buhmeed\Documents\Claude\Projects\usage-tray. Read README.md first; its "Log" section explains every log line. The installed exe is dist\AIUsage\AIUsage.exe, started hidden from the Startup shortcut.
- Two tray numbers: Claude weekly % left, and Codex 5-hour % left (Ahmad's current Codex account has only a weekly limit, so it shows weekly). It checks every 5 s through hidden copies of the claude and codex CLIs that stay running.
- Log: %LOCALAPPDATA%\AIUsage\app.log, which rotates at 1 MB into app.log.1 (read both). last.json holds the last numbers.
- The build to judge started at 2026-11-10 23:46:58 (line "started (hidden=True)"). Read everything from there on.

Baseline from the 3-hour check on 2026-11-10 (20:38 to 23:41)
- App: 34-51 MB, 236-238 handles, 39 GDI, 31 USER, 6-7 threads, about 1.1 s of CPU per 10 min.
- Claude copy: 254-277 MB, 0 failed checks. Its numbers are sometimes 4-5 min old when Anthropic makes it wait; expected, the window says so.
- Codex copy: 123-128 MB. "no answer in 25 s" came in 4 short episodes that day (20:12, 20:31, 22:45), each fixed by itself within 2.5 min. Claude's checks were slow at the same moment, so probably the network or the providers.
- Expected restarts: "every 30 min", about 48 a day per CLI. "the login changed" should now be rare: Claude restarts only on a real account switch, Codex on a sign-in or a token refresh (every few days).

Check
1. Is the app running now? Get-Process AIUsage, its claude/codex children, and how old last.json is (should be seconds).
2. App health over all "health:" lines: MB, handles, GDI, USER, threads, CPU per 10 min. Flat or growing? Give first, last and highest.
3. Claude and Codex, each: checks ok and failed in total; failure messages with counts and times, grouped into episodes; the longest outage; how often the numbers were over 2 min old; copies started by reason; memory range.
4. "the login changed" restarts: how many and when. Do they match a real account switch (Claude: oauthAccount.accountUuid in ~/.claude.json, show only its first 8 characters) or look like a loop?
5. Gaps: health lines come every 10 min while the app runs. List gaps over 15 min and say whether the PC was off or asleep (Windows System log around the gap: Kernel-Power 42/107/41, EventLog 6005/6006/6008) or the app died (a "started" line after the gap with no Close health line before it). List any traceback, ERROR or "unexpected error" lines.
6. Anything else odd, such as the log growing fast or messages the README doesn't explain.

Then
- Append a section to G:\My Drive\Second-Brain\01-Operations\Claude-Workstation\07-Build-Log\<today>.md and update the AI Usage line in that project's Dashboard.md (Current state, last-updated).
- Your final message is what Ahmad gets on his phone: plain text, under 2,500 characters, no tables, no markdown headings or bold, no code words, no em dashes. Follow "Talking to Ahmad" in the global CLAUDE.md: one or two sentences on how the app did; the key numbers in short lines; then anything he should decide, with your recommendation answerable in one word, or "Nothing for you to do." Don't add a line about opening this session.
