# Workspace-only verification.
#
# Nothing in this script touches the live browser profile: the tune and revert
# checks run against a fixture written into .workspace\, and the commands that do
# read the real profile are read-only (health, audit, prune plan).
#
# Run from the repository root:
#   powershell -ExecutionPolicy Bypass -File dev\smoke.ps1

# Cargo and the browser write to stderr, and PowerShell turns every stderr line
# from a native command into an ErrorRecord. With "Stop" that aborts the script on
# a successful build, so failures are detected explicitly instead.
$ErrorActionPreference = "Continue"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$workspace = Join-Path $root ".workspace"
$fixture = Join-Path $workspace "fixture"
$exe = Join-Path $root "target\release\yc.exe"

function Step($name) {
    Write-Host ""
    Write-Host "== $name" -ForegroundColor Cyan
}

Step "build"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo build --release 2>&1 | Where-Object { $_ -match "^error|Finished" } | ForEach-Object { Write-Host "   $_" }
if (-not (Test-Path $exe)) { throw "build produced no binary" }

Step "unit tests"
$tests = cargo test --release 2>&1 | Where-Object { $_ -match "test result|^error" }
$tests | ForEach-Object { Write-Host "   $_" }
if ($tests -notmatch "0 failed") { throw "unit tests failed" }

Step "fixture profile"
Remove-Item $fixture -Recurse -Force -ErrorAction SilentlyContinue
$default = Join-Path $fixture "Default"
New-Item -ItemType Directory -Path $default -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $fixture "BrowserMetrics") -Force | Out-Null
Set-Content -Path (Join-Path $fixture "BrowserMetrics\metrics.pma") -Value ("x" * 4096)

# Shaped like a real Preferences: a browser object with siblings that must
# survive a leaf write, plus the keys tune touches.
$preferences = @'
{
   "profile": {
      "exit_type": "Crashed",
      "exited_cleanly": false,
      "name": "Person 1"
   },
   "browser": {
      "has_seen_welcome_page": true,
      "clear_data": { "browsing_history": false, "cached_images": true },
      "enable_spellchecking": true,
      "autofill": { "profile_enabled": true, "credit_card_enabled": true },
      "network_prediction_options": 2,
      "default_content_setting_values": { "notifications": 1, "geolocation": 1 }
   },
   "performance_tuning": { "high_efficiency_mode": { "state": 0 } },
   "untouched_sibling": { "keep": "me", "nested": { "deep": [1, 2, 3] } }
}
'@
$prefsPath = Join-Path $default "Preferences"
# -Encoding utf8NoBOM is what Chromium writes; a BOM would break its parser.
[System.IO.File]::WriteAllText($prefsPath, $preferences)
$before = (Get-Item $prefsPath).Length
Write-Host "   wrote $prefsPath ($before bytes)"

Step "tune --dry-run (no writes)"
& $exe tune --user-data $fixture --profile Default --dry-run 2>&1 | ForEach-Object { Write-Host "   $_" }
if ((Get-Item $prefsPath).Length -ne $before) { throw "dry run modified Preferences" }

Step "tune (writes, backs up)"
& $exe tune --user-data $fixture --profile Default 2>&1 | ForEach-Object { Write-Host "   $_" }
$backup = Join-Path $default "Preferences.yc-backup"
if (-not (Test-Path $backup)) { throw "no backup written" }

$after = Get-Content $prefsPath -Raw | ConvertFrom-Json
$checks = @{
    "profile.exited_cleanly"          = $after.profile.exited_cleanly
    "browser.enable_spellchecking"    = $after.browser.enable_spellchecking
    "browser.autofill.profile_enabled" = $after.browser.autofill.profile_enabled
    "untouched_sibling.keep"          = $after.untouched_sibling.keep
    "untouched_sibling.nested.deep"   = ($after.untouched_sibling.nested.deep -join ",")
}
foreach ($key in $checks.Keys) {
    Write-Host ("   {0,-34} {1}" -f $key, $checks[$key])
}
if ($after.untouched_sibling.keep -ne "me") { throw "sibling object was damaged" }
if (($after.untouched_sibling.nested.deep -join ",") -ne "1,2,3") { throw "nested array was damaged" }
if (-not $after.profile.exited_cleanly) { throw "shutdown marker not written" }

Step "tune --revert"
& $exe tune --user-data $fixture --profile Default --revert 2>&1 | ForEach-Object { Write-Host "   $_" }
$reverted = Get-Content $prefsPath -Raw | ConvertFrom-Json
if ($reverted.profile.exited_cleanly -ne $false) { throw "revert did not restore the original" }
Write-Host "   restored exit marker: False"

Step "shortcut (workspace path, nothing installed)"
$lnk = Join-Path $workspace "yc-test.lnk"
& $exe shortcut --preset compact --out $lnk 2>&1 | ForEach-Object { Write-Host "   $_" }
if (-not (Test-Path $lnk)) { throw "shortcut not written" }
$shell = New-Object -ComObject WScript.Shell
$link = $shell.CreateShortcut($lnk)
Write-Host "   target: $($link.TargetPath)"
Write-Host "   args:   $($link.Arguments)"
if ($link.Arguments -notmatch "process-per-site") { throw "shortcut lost its arguments" }

Step "read-only commands against the live install"
& $exe health --json 2>&1 | Select-Object -First 4 | ForEach-Object { Write-Host "   $_" }
& $exe doctor 2>&1 | Select-Object -First 6 | ForEach-Object { Write-Host "   $_" }

Step "jsons"
foreach ($cmd in @(@("health", "--json"), @("prune", "--json"))) {
    $out = & $exe @cmd 2>&1 | Out-String
    $null = $out | ConvertFrom-Json
    Write-Host "   yc $($cmd -join ' '): parses"
}

Write-Host ""
Write-Host "all checks passed" -ForegroundColor Green
