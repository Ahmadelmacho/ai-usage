# Installs or updates AI Usage from the latest GitHub release. One command, for both:
#   irm https://raw.githubusercontent.com/Ahmadelmacho/ai-usage/main/get.ps1 | iex
# Downloads AIUsage.zip, checks its SHA-256 against the digest GitHub lists for it, unzips it and runs
# the install.ps1 inside (which stops the old app, swaps the folder in and starts the new one).
# -Api, -Dest and -CopyOnly are for tests/test_get.py: a fake API, and install.ps1's test-only switches.
param([string]$Api = 'https://api.github.com', [string]$Dest, [switch]$CopyOnly)
& {  # own scope, so 'Stop' and the progress setting don't leak into the shell that ran irm | iex
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'  # Windows PowerShell 5.1 downloads far slower with the progress bar
    $tmp = $null
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        $rel = Invoke-RestMethod -UseBasicParsing -Uri "$($Api.TrimEnd('/'))/repos/Ahmadelmacho/ai-usage/releases/latest" `
            -Headers @{ 'User-Agent' = 'ai-usage-installer'; 'Accept' = 'application/vnd.github+json' }
        $asset = @($rel.assets | Where-Object { $_.name -eq 'AIUsage.zip' })[0]
        if (-not $asset) { throw "release $($rel.tag_name) has no AIUsage.zip" }
        if ("$($asset.digest)" -notmatch '^sha256:([0-9a-fA-F]{64})$') { throw "release $($rel.tag_name) lists no SHA-256 for AIUsage.zip, so it can't be checked" }
        $want = $Matches[1]
        Write-Host "Downloading AI Usage $($rel.tag_name) ..."
        $tmp = Join-Path ([IO.Path]::GetTempPath()) ('AIUsage-' + [guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory $tmp | Out-Null
        $zip = Join-Path $tmp 'AIUsage.zip'
        Invoke-WebRequest -UseBasicParsing -Uri $asset.browser_download_url -OutFile $zip -Headers @{ 'User-Agent' = 'ai-usage-installer' }
        # .NET, not Get-FileHash/Expand-Archive: those are script modules, and Windows PowerShell started under a
        # pwsh 7 PSModulePath (e.g. by an app launched from a pwsh 7 terminal) loads pwsh 7's copies, which fail
        $stream = [IO.File]::OpenRead($zip)
        try { $got = -join ([Security.Cryptography.SHA256]::Create().ComputeHash($stream) | ForEach-Object { $_.ToString('x2') }) }
        finally { $stream.Dispose() }
        if ($got -ne $want) { throw "the download is damaged or changed (SHA-256 $got, expected $want). Nothing was installed." }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::ExtractToDirectory($zip, "$tmp\app")
        $install = @(Get-ChildItem -LiteralPath "$tmp\app" -Recurse -Filter 'install.ps1')[0]
        if (-not $install) { throw 'the zip has no install.ps1' }
        # A child PowerShell with Bypass: the default policy (Restricted) would refuse to run the .ps1 file in this one
        $argv = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $install.FullName)
        if ($Dest) { $argv += @('-Dest', $Dest) }
        if ($CopyOnly) { $argv += '-CopyOnly' }
        $ps = Join-Path $PSHOME $(if ($PSVersionTable.PSEdition -eq 'Core') { 'pwsh.exe' } else { 'powershell.exe' })  # not ISE's host
        & $ps @argv  # prints its own "Install failed: ..." and keeps the old app on failure
    } catch {
        Write-Host "`nInstall failed: $($_.Exception.Message)" -ForegroundColor Red
    } finally {
        if ($tmp) { Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue }
    }
}
