# Installer for a teammate's PC, shipped inside AIUsage.zip by pack.ps1. Copies the app to
# %LOCALAPPDATA%\Programs\AIUsage, adds Start menu + startup shortcuts, starts it, pins both tray numbers.
# -Dest and -CopyOnly are for tests/test_install.py: copy only, no stop, shortcuts, start or registry.
param([string]$Dest = (Join-Path $env:LOCALAPPDATA 'Programs\AIUsage'), [switch]$CopyOnly)
$ErrorActionPreference = 'Stop'
try {
    if (-not (Test-Path -LiteralPath "$PSScriptRoot\AIUsage.exe")) {
        throw 'Unzip first: right-click the zip > Extract All, then double-click Install.cmd in the unzipped folder.'
    }
    $dest = $Dest.TrimEnd('\', '/')  # a trailing slash would put .new inside the install
    $exe = "$dest\AIUsage.exe"

    if (-not $CopyOnly) {
        Get-Process AIUsage -ErrorAction SilentlyContinue | Stop-Process -Force
        Start-Sleep -Milliseconds 800  # let Windows release the exe
    }
    if ((Resolve-Path -LiteralPath $PSScriptRoot).Path -ne $dest) {
        $new = "$dest.new"  # copy fully first, so a failed copy keeps the old install
        if (Test-Path -LiteralPath $new) { Remove-Item -LiteralPath $new -Recurse -Force }
        Copy-Item -LiteralPath $PSScriptRoot $new -Recurse
        $old = "$dest.old"  # set the old install aside, so a failed swap can put it back
        if (Test-Path -LiteralPath $old) { Remove-Item -LiteralPath $old -Recurse -Force }
        if (Test-Path -LiteralPath $dest) { Rename-Item -LiteralPath $dest (Split-Path $old -Leaf) }
        try { Rename-Item -LiteralPath $new (Split-Path $dest -Leaf) }
        catch { if (Test-Path -LiteralPath $old) { Rename-Item -LiteralPath $old (Split-Path $dest -Leaf) }; throw }
        if (Test-Path -LiteralPath $old) { Remove-Item -LiteralPath $old -Recurse -Force }
    }
    Get-ChildItem -LiteralPath $dest -Recurse -File | Unblock-File  # downloaded files would trip SmartScreen on every start
    if ($CopyOnly) { Write-Host "Copied to $dest"; return }

    $shell = New-Object -ComObject WScript.Shell
    foreach ($spot in @(
            @{ Dir = [Environment]::GetFolderPath('Programs'); Args = '' },
            @{ Dir = [Environment]::GetFolderPath('Startup'); Args = '--hidden' })) {
        $lnk = $shell.CreateShortcut((Join-Path $spot.Dir 'AI Usage.lnk'))
        $lnk.TargetPath = $exe
        $lnk.Arguments = $spot.Args
        $lnk.WorkingDirectory = $dest
        $lnk.IconLocation = "$exe,0"
        $lnk.Description = 'Claude Code and Codex usage limits'
        $lnk.Save()
    }
    Start-Process $exe

    # IsPromoted=1 shows a tray icon on the taskbar instead of under the ^ arrow (only set once).
    # Windows 10 has no such key: there the numbers sit under the ^ arrow until dragged out.
    $promoted = 0
    for ($i = 0; $i -lt 20 -and $promoted -lt 2 -and (Test-Path 'HKCU:\Control Panel\NotifyIconSettings'); $i++) {
        Start-Sleep -Milliseconds 500
        $promoted = 0
        foreach ($k in Get-ChildItem 'HKCU:\Control Panel\NotifyIconSettings') {
            $p = Get-ItemProperty $k.PSPath
            if ($p.ExecutablePath -eq $exe) {
                if ($null -eq $p.IsPromoted) { Set-ItemProperty $k.PSPath -Name IsPromoted -Value 1 -Type DWord }
                $promoted++
            }
        }
    }

    Write-Host "`nAI Usage is installed and running. Look for two numbers next to the clock." -ForegroundColor Green
    if ($promoted -lt 2) { Write-Host "If you don't see them, click the ^ arrow by the clock and drag them out." }
    foreach ($cli in @(@{ Cmd = 'claude'; Name = 'Claude Code' }, @{ Cmd = 'codex'; Name = 'Codex (optional)' })) {
        if (-not (Get-Command $cli.Cmd -ErrorAction SilentlyContinue)) {
            Write-Host "Note: $($cli.Name) is not installed, so its number shows '-'." -ForegroundColor Yellow
        }
    }
} catch {
    Write-Host "`nInstall failed: $($_.Exception.Message)" -ForegroundColor Red
}
