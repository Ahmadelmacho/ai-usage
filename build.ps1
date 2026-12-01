# Builds dist\AIUsage\AIUsage.exe (standalone Rust + Tauri v2 binary). Usage: .\build.ps1
$ErrorActionPreference = 'Stop'
Push-Location "$PSScriptRoot\src-tauri"
try {
    cargo build --release
    if ($LASTEXITCODE) { throw 'cargo build --release failed' }
} finally {
    Pop-Location
}

$outDir = "$PSScriptRoot\dist\AIUsage"
$running = Get-Process AIUsage -ErrorAction SilentlyContinue |
    Where-Object { "$($_.Path)".StartsWith("$outDir\", [StringComparison]::OrdinalIgnoreCase) }
if ($running) {
    $running | Stop-Process -Force
    $running | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
}
if (Test-Path -LiteralPath $outDir) { Remove-Item -LiteralPath $outDir -Recurse -Force }
New-Item -ItemType Directory -Force $outDir | Out-Null
Copy-Item "$PSScriptRoot\src-tauri\target\release\ai-usage.exe" "$outDir\AIUsage.exe" -Force
$mb = [math]::Round((Get-Item "$outDir\AIUsage.exe").Length / 1MB, 2)
Write-Host "Built $outDir\AIUsage.exe ($mb MB)"
