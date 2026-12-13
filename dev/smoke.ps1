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
$tests = cargo test --release --workspace 2>&1 | Where-Object { $_ -match "test result|^error" }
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
   "extensions": { "abcd1234efgh": { "manifest": { "version": "1.0.1" } } },
   "untouched_sibling": { "keep": "me", "nested": { "deep": [1, 2, 3] } }
}
'@
$prefsPath = Join-Path $default "Preferences"
# -Encoding utf8NoBOM is what Chromium writes; a BOM would break its parser.
[System.IO.File]::WriteAllText($prefsPath, $preferences)
$before = (Get-Item $prefsPath).Length
Write-Host "   wrote $prefsPath ($before bytes)"

Step "prune plan across every profile"
$alt = Join-Path $fixture "Profile 1"
New-Item -ItemType Directory -Path (Join-Path $alt "Cache") -Force | Out-Null
Set-Content -Path (Join-Path $alt "Preferences") -Value "{}"
Set-Content -Path (Join-Path $alt "Cache\data_0") -Value ("y" * 8192)
New-Item -ItemType Directory -Path (Join-Path $default "Cache") -Force | Out-Null
Set-Content -Path (Join-Path $default "Cache\data_0") -Value ("z" * 4096)

$one = (& $exe prune --user-data $fixture --profile Default --json 2>&1 | Out-String) | ConvertFrom-Json
$all = (& $exe prune --user-data $fixture --all-profiles --json 2>&1 | Out-String) | ConvertFrom-Json
Write-Host "   profile Default: $($one.total_bytes) bytes, $($one.targets.Count) targets"
Write-Host "   all profiles:    $($all.total_bytes) bytes, $($all.targets.Count) targets"
if ($all.total_bytes -le $one.total_bytes) { throw "--all-profiles did not add the second profile" }
$labels = $all.targets.label -join "|"
if ($labels -notmatch "Profile 1/Cache") { throw "second profile missing from the plan" }
if ($labels -notmatch "Default/Cache") { throw "Default/Cache missing from the plan" }
if ($one.total_bytes -ge $all.total_bytes) { throw "plans are identical, --all-profiles is a no-op" }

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

Step "port (what survives a change of engine)"
# Its own tree: the stale step below counts findings in $fixture and must not
# see extra extension directories.
$portProfile = Join-Path $workspace "port-fixture\Default"
Remove-Item (Join-Path $workspace "port-fixture") -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $portProfile -Force | Out-Null
$bookmarksJson = '{"roots":{"bookmark_bar":{"children":[{"name":"Alpha","type":"url","url":"https://alpha.example/x"},{"children":[{"name":"Beta","type":"url","url":"https://beta.example/"}],"name":"Dev","type":"folder"}],"name":"Bookmarks bar","type":"folder"}}}'
Set-Content -Path (Join-Path $portProfile "Bookmarks") -Value $bookmarksJson -NoNewline
# A fake History: one URL twice and another once, so the counter is exercised.
$histBytes = [Text.Encoding]::ASCII.GetBytes("x`0https://seen.example/a`0y`0https://seen.example/a`0z`0https://other.example/")
[IO.File]::WriteAllBytes((Join-Path $portProfile "History"), $histBytes)
$portExt = Join-Path $portProfile "Extensions\xy12ab34cd56\2.0.1_0"
New-Item -ItemType Directory -Path $portExt -Force | Out-Null
Set-Content -Path (Join-Path $portExt "manifest.json") -Value '{"name":"Fixture Ext","version":"2.0.1"}'

$portJson = & $exe port --user-data (Join-Path $workspace "port-fixture") --profile Default --json 2>&1 | Out-String
$port = $portJson | ConvertFrom-Json
Write-Host "   bookmarks: $($port.bookmarks), history: $($port.history_urls), extensions: $($port.extensions)"
if ($port.bookmarks -ne 2) { throw "expected 2 bookmarks, got $($port.bookmarks)" }
if ($port.history_urls -ne 2) { throw "expected 2 distinct urls, got $($port.history_urls)" }
if ($port.extensions -ne 1) { throw "expected 1 extension, got $($port.extensions)" }

$portOut = Join-Path $workspace "port-out"
& $exe port --user-data (Join-Path $workspace "port-fixture") --profile Default --export --out $portOut 2>&1 | Out-Null
$bmHtml = Get-Content (Join-Path $portOut "bookmarks.html") -Raw
if ($bmHtml -notmatch 'HREF="https://alpha.example/x"') { throw "bookmark url missing from the export" }
if ($bmHtml -notmatch "<H3>Dev</H3>") { throw "folder name missing from the export" }
$extTsv = Get-Content (Join-Path $portOut "extensions.tsv") -Raw
if ($extTsv -notmatch "Fixture Ext") { throw "extension name missing from the export" }
if ($extTsv -match "2.0.1_0") { throw "the crx suffix leaked into the version" }
$histTsv = Get-Content (Join-Path $portOut "history.tsv") -Raw
if ($histTsv -notmatch "https://seen.example/a`t2") { throw "history counter wrong" }
Write-Host "   exported 3 files, urls, folders and versions intact"

Step "engine (render to PNG, no window)"
$engineShot = Join-Path $workspace "engine-shot.png"
Remove-Item $engineShot -Force -ErrorAction SilentlyContinue
cargo build --release -p yc-engine 2>&1 | Where-Object { $_ -match "^error|Finished" } | ForEach-Object { Write-Host "   $_" }
$browser = Join-Path $root "target\release\yc-browser.exe"
if (-not (Test-Path $browser)) { throw "engine binary was not built" }
& $browser --screenshot $engineShot --width 400 2>&1 | ForEach-Object { Write-Host "   $_" }
if (-not (Test-Path $engineShot)) { throw "engine wrote no screenshot" }
$bytes = (Get-Item $engineShot).Length
Add-Type -AssemblyName System.Drawing
$img = [System.Drawing.Bitmap]::FromFile($engineShot)
$width = $img.Width
$height = $img.Height
$seen = @{}
for ($x = 0; $x -lt $width; $x += 7) {
    for ($y = 0; $y -lt $height; $y += 7) { $seen[$img.GetPixel($x, $y).ToArgb()] = 1 }
}
$img.Dispose()
$distinct = $seen.Keys.Count
Write-Host "   png ${width}x${height}, $bytes bytes, $distinct distinct colours"
if ($bytes -lt 5000) { throw "screenshot is suspiciously small" }
if ($width -lt 300) { throw "viewport width is wrong" }
# A flat fill would mean layout or paint silently produced nothing.
if ($distinct -lt 5) { throw "render is a flat rectangle, not a page" }

Step "fork (portable Rust browser over the fixture profile)"
$forkOut = Join-Path $workspace "fork"
Remove-Item $forkOut -Recurse -Force -ErrorAction SilentlyContinue
& $exe fork --out $forkOut --user-data $fixture --profile Default --json | Out-Null
foreach ($name in @("YandexFork.exe", "home.html", "start.cmd", "README.txt")) {
    if (-not (Test-Path (Join-Path $forkOut $name))) { throw "fork is missing $name" }
}
$forkHtml = Get-Content (Join-Path $forkOut "home.html") -Raw -Encoding UTF8
if ($forkHtml -notmatch "<h1>Yandex Fork</h1>") { throw "fork home page has no heading" }
if ($forkHtml -notmatch "<h2>") { throw "fork home page has no sections" }
$forkJson = & $exe fork --out (Join-Path $workspace "fork2") --user-data $fixture --profile Default --json | Out-String
if ($forkJson -notmatch '"bookmarks"') { throw "fork json has no bookmark count" }
Remove-Item (Join-Path $workspace "fork2") -Recurse -Force -ErrorAction SilentlyContinue
Write-Host "   fork folder built over the fixture profile"

Step "code (read the installed browser.dll, no launch)"
$dll = Join-Path $env:ProgramFiles "Yandex\YandexBrowser\Application"
$binary = $null
if (Test-Path $dll) {
    $binary = Get-ChildItem $dll -Recurse -Filter browser.dll -ErrorAction SilentlyContinue |
        Sort-Object FullName -Descending | Select-Object -First 1
}
if ($binary) {
    $info = & $exe code info --target $binary.FullName --json | Out-String
    if ($info -notmatch '"chromium":\s*"\d+\.\d+\.\d+') { throw "code info found no engine version" }
    if ($info -notmatch '"sections":\s*1[0-9]') { throw "code info parsed no section table" }
    $mods = & $exe code modules --target $binary.FullName --json | Out-String
    if ($mods -notmatch 'v8') { throw "code modules found no v8 sources" }
    $hit = & $exe code strings "Yandex Browser" --target $binary.FullName --limit 1 --json | Out-String
    if ($hit -notmatch 'offset') { throw "code strings matched nothing" }
    $dry = & $exe code patch "Yandex Browser" "RustBrowser XL" --target $binary.FullName --limit 1 | Out-String
    if ($dry -notmatch 'dry run') { throw "code patch did not report a dry run" }
    Write-Host "   engine and sections read from $($binary.Directory.Name)"
} else {
    Write-Host "   no Yandex install on this machine, read-only step skipped"
}

Step "stale (old extension copy, orphan folder, aged dump)"
$extRoot = Join-Path $default "Extensions"
$current = Join-Path $extRoot "abcd1234efgh\1.0.1"
$older = Join-Path $extRoot "abcd1234efgh\1.0.0"
$orphan = Join-Path $extRoot "deadbeefdead\1.0"
$dumps = Join-Path $fixture "Crashpad\reports"
foreach ($dir in @($current, $older, $orphan, $dumps)) {
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
}
Set-Content -Path (Join-Path $orphan "bg.js") -Value "orphan"
Set-Content -Path (Join-Path $dumps "abc.dmp") -Value "dump"
# The version ranking is by newest mtime, so the version that must survive is
# written last. Same ordering a real browser update produces.
Set-Content -Path (Join-Path $older "payload.js") -Value "old"
Start-Sleep -Milliseconds 40
Set-Content -Path (Join-Path $current "payload.js") -Value "new"

$staleJson = & $exe stale --user-data $fixture --profile Default --min-age-days 0 --json 2>&1 | Out-String
$stalePlan = $staleJson | ConvertFrom-Json
Write-Host "   findings: $($stalePlan.findings.Count), bytes: $($stalePlan.total_bytes)"
foreach ($f in $stalePlan.findings) { Write-Host ("   {0,-14} {1}" -f $f.kind, $f.label) }
if ($stalePlan.findings.Count -ne 4) {
    throw "expected 4 findings (old version, orphan, dump, metrics spool), got $($stalePlan.findings.Count)"
}
if (($stalePlan.findings.kind -join ",") -notmatch "stale version") {
    throw "the older extension copy was not detected"
}

Step "stale --apply"
& $exe stale --user-data $fixture --profile Default --min-age-days 0 --apply 2>&1 |
    ForEach-Object { Write-Host "   $_" }
if (Test-Path $older) { throw "old extension version survived" }
if (Test-Path $orphan) { throw "orphan extension folder survived" }
if (Test-Path (Join-Path $dumps "abc.dmp")) { throw "aged dump survived" }
if (-not (Test-Path (Join-Path $current "payload.js"))) { throw "current extension version was deleted" }
Write-Host "   old copy, orphan and dump gone; 1.0.1 intact"

Step "schedule (dry run, registers nothing)"
& $exe schedule 2>&1 | ForEach-Object { Write-Host "   $_" }

Step "relief (dry run only: nothing is demoted here)"
# A dry run measures and reports; it never calls SetProcessInformation and never
# opens a DevTools socket. That is what makes it safe to run against the live
# browser from a test harness.
$reliefOut = & $exe relief --dry-run 2>&1 | Out-String
$reliefOut.Trim() -split "`n" | ForEach-Object { Write-Host "   $_" }

$running = (Get-Process browser -ErrorAction SilentlyContinue | Measure-Object).Count
if ($running -gt 0) {
    $reliefJson = & $exe relief --dry-run --json 2>&1 | Out-String
    $r = $reliefJson | ConvertFrom-Json
    Write-Host "   json: seen=$($r.seen) idle=$($r.idle) busy=$($r.busy)"
    if ($r.seen -le 0) { throw "relief saw no browser processes" }
    if ($r.idle + $r.busy -ne $r.seen) { throw "idle + busy does not add up to seen" }
    # The whole point of the dry run: it must not report a saving it did not
    # cause, because the browser allocates between any two readings.
    if ($r.commit_before_mb -ne $r.commit_after_mb) { throw "dry run reported a commit delta" }
    if ($r.resident_before_mb -ne $r.resident_after_mb) { throw "dry run reported a resident delta" }
    Write-Host "   dry run reports no delta: honest"
} else {
    Write-Host "   no browser running, skipping the measurement checks"
}

Step "flags --debug carries the loopback endpoint"
$debugLine = & $exe flags --preset compact --debug 2>&1 | Out-String
if ($debugLine -notmatch "--remote-debugging-port=9222") { throw "--debug lost the port" }
if ($debugLine -notmatch "--remote-debugging-address=127.0.0.1") { throw "--debug is not loopback" }
Write-Host "   port 9222 on loopback, user-data-dir pinned"

$debugLnk = Join-Path $workspace "yc-test-debug.lnk"
& $exe shortcut --preset compact --debug --out $debugLnk 2>&1 | Out-Null
$link = $shell.CreateShortcut($debugLnk)
Write-Host "   shortcut args: $($link.Arguments)"
if ($link.Arguments -notmatch "--remote-debugging-port") { throw "shortcut --debug lost the endpoint" }
if ($link.Arguments -notmatch "process-per-site") { throw "shortcut --debug lost the preset flags" }

Step "host (dry run, starts nothing)"
$hostOut = & $exe host --dry-run --lean 2>&1 | Out-String
$hostOut.Trim() -split "`n" | Select-Object -First 4 | ForEach-Object { Write-Host "   $_" }
if ($hostOut -notmatch "--user-data-dir=") { throw "host does not pin the profile" }
if ($hostOut -notmatch "browser\.exe") { throw "host does not name the engine" }
if ($hostOut -match "--disable-extensions") { throw "host disables extensions" }
if ($hostOut -match "--disable-sync") { throw "host disables sync" }
if ($hostOut -notmatch "--process-per-site") { throw "host lost the preset flags" }
Write-Host "   profile pinned, extensions and sync untouched"

& $exe host --dry-run --interval 5 2>&1 | Out-Null
if ($LASTEXITCODE -eq 0) { throw "host accepted a 5-second tick" }
Write-Host "   a 5-second tick is refused, as intended"

Step "read-only commands against the live install"
& $exe health --json 2>&1 | Select-Object -First 4 | ForEach-Object { Write-Host "   $_" }
& $exe doctor 2>&1 | Select-Object -First 6 | ForEach-Object { Write-Host "   $_" }

Step "jsons"
foreach ($cmd in @(@("health", "--json"), @("prune", "--json"), @("stale", "--json"))) {
    $out = & $exe @cmd 2>&1 | Out-String
    $null = $out | ConvertFrom-Json
    Write-Host "   yc $($cmd -join ' '): parses"
}

Write-Host ""
Write-Host "all checks passed" -ForegroundColor Green
