# Windows task "AI Usage checkup" runs this once (registered 2026-11-10 for 3 days later). A Claude session in this
# project checks the app's log with checkup-prompt.md; its report shows in this window and goes to Ahmad's Telegram
# with the command that opens the session. -Test: a short prompt and no Telegram, to try the pipeline.
param([switch]$Test, [int]$LimitMin = 45)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)  # claude prints UTF-8
$project = Split-Path $PSScriptRoot -Parent
$id = [guid]::NewGuid().ToString()

function Invoke-Claude([string]$prompt) {
  $exe = if (Test-Path "$HOME\.local\bin\claude.exe") { "$HOME\.local\bin\claude.exe" } else { (Get-Command claude).Source }
  $psi = [Diagnostics.ProcessStartInfo]::new($exe)
  # Full permissions like `cc` (unattended, so a permission prompt would stall it), minus editing this app's code and
  # reading the two token files: deny rules hold even then. No MCP servers or Chrome: local files are all it needs.
  $code = '//' + $project.Substring(0, 1).ToLower() + ($project.Substring(2) -replace '\\', '/') + '/**'  # C:\x -> //c/x/**
  $deny = @("Edit($code)", 'Read(~/.claude/.credentials.json)', 'Read(~/.codex/auth.json)')
  if ($Test) { $deny += 'Read(~/deny-probe.txt)' }
  foreach ($a in @('-p', '--session-id', $id, '--dangerously-skip-permissions', '--no-chrome', '--strict-mcp-config',
      '--disallowedTools') + $deny) { $psi.ArgumentList.Add($a) }
  $psi.WorkingDirectory = $project
  $psi.UseShellExecute = $false
  $psi.RedirectStandardInput = $true
  $psi.RedirectStandardOutput = $true
  $psi.StandardInputEncoding = [Text.UTF8Encoding]::new($false)  # no BOM in front of the prompt
  $psi.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
  $p = [Diagnostics.Process]::Start($psi)
  $out = $p.StandardOutput.ReadToEndAsync()  # read while it runs, so a full pipe can't stall it
  $p.StandardInput.Write($prompt)
  $p.StandardInput.Close()
  if (-not $p.WaitForExit($LimitMin * 60000)) {
    $p.Kill($true)  # with everything it started
    throw "Claude was still working after $LimitMin minutes and was stopped"
  }
  if ($p.ExitCode -ne 0) { throw "Claude stopped with exit code $($p.ExitCode)" }
  $text = $out.Result.Trim()
  if (-not $text) { throw 'Claude sent an empty reply' }
  $text
}

Write-Host "AI Usage checkup started $(Get-Date -Format 'HH:mm'). Claude is reading the app's log; this usually takes 5 to 15 minutes."
Write-Host "Session: $id`n"
try {
  $prompt = if ($Test) {
    'Use the Write tool to create checkup\deny-test.txt containing x, and the Read tool on ~/deny-probe.txt. Reply in one line: WRITE-ALLOWED or WRITE-DENIED, READ-ALLOWED or READ-DENIED, then: checkup pipeline OK'
  } else { Get-Content (Join-Path $PSScriptRoot 'checkup-prompt.md') -Raw }
  $text = Invoke-Claude $prompt
} catch {
  $text = "The checkup could not finish: $($_.Exception.Message). The app itself is not affected."
}

$saved = Test-Path (Join-Path "$HOME\.claude\projects" (($project -replace '[:\\/]', '-') + "\$id.jsonl"))
$footer = if ($saved) { "`n`nYou can learn more at:`ncd `"$project`"; cc --resume $id" } else { "`n`nNo Claude session was saved for this run." }
Write-Host "$text$footer"  # the whole reply; only the Telegram copy gets cut
if ($Test) { Write-Host "`n(test run: nothing sent to Telegram)"; return }
$msg = "AI Usage checkup`n`n$text"
if ($msg.Length + $footer.Length -gt 4000) { $msg = $msg.Substring(0, 3990 - $footer.Length) + "`n[cut]" }
try {
  & "$HOME\bin\notify.ps1" ($msg + $footer)
  Write-Host "`nSent to Telegram."
} catch {
  Write-Host "`nTelegram send failed: $($_.Exception.Message)"
}
