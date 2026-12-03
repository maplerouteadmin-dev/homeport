<#
.SYNOPSIS
  Soak test (docs/process.md step 4): runs a prepared game unattended for
  hours and records its memory once a minute, to find leaks and late
  crashes (Shield's only showed after 17 minutes and at scale).

.EXAMPLE
  # Animal Crossing, 2.5 hours on the island (the default script walks there):
  powershell -ExecutionPolicy Bypass -File tools\soak.ps1 -Game "D:\Homeport Games\Animal Crossing New Horizons" -Hours 2.5

.NOTES
  Saves go to a throwaway folder (never the game's own saves). Output (log,
  memory CSV, a summary) goes to -Out, default <Game>\soak_<date>.
  The swrc.exe used is -Swrc, default the one beside this checkout's build.
#>
param(
    [Parameter(Mandatory = $true)] [string] $Game,
    [double] $Hours = 2.5,
    [string] $Out = "",
    [string] $Swrc = "",
    # Inputs: the intro to the island, then a walk loop (left/right/up/down
    # in turn) and A now and then, for the rest of the run.
    [string] $Press = "A:900-17400/45;PLUS:1500-15000/180;LEFT:17500-17525/1;UP:17525-17760/1;A:17800-99999999/600;LEFT:18000-99999999/1200;UP:18300-99999999/1200;RIGHT:18600-99999999/1200;DOWN:18900-99999999/1200"
)

$ErrorActionPreference = "Stop"
if (-not $Swrc) {
    $candidates = @("$PSScriptRoot\..\target\release\swrc.exe")
    $Swrc = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $Swrc -or -not (Test-Path $Swrc)) { throw "swrc.exe not found; pass -Swrc" }
$module = Join-Path $Game "recomp\game.dll"
if (-not (Test-Path $module)) { throw "no prepared game at $Game (recomp\game.dll)" }
if (-not $Out) { $Out = Join-Path $Game ("soak_" + (Get-Date -Format "yyyyMMdd_HHmm")) }
New-Item -ItemType Directory -Force $Out | Out-Null
$saves = Join-Path $Out "save"
New-Item -ItemType Directory -Force $saves | Out-Null

$frames = [int]($Hours * 3600 * 30)
$csv = Join-Path $Out "memory.csv"
"time,minutes,working_set_mb,private_mb" | Set-Content -Encoding utf8 $csv

$env:SWRC_PRESS = $Press
$env:SWRC_SHOT_EVERY = "18000"   # a picture every 10 minutes
$env:SWRC_SHADER_CACHE = Join-Path $Game "shader_cache"
$q = { param($s) '"' + $s + '"' }   # Start-Process does not quote (paths with spaces)
$argLine = "run --lenient --module $(& $q $module) --romfs $(& $q (Join-Path $Game 'romfs.bin')) " +
    "--shared-fonts $(& $q (Join-Path $Game 'fonts')) --saves $(& $q $saves) --headless --mute " +
    "--exit-after-frames $frames --log $(& $q (Join-Path $Out 'run.log'))"
Write-Host "Soak: $Hours h ($frames frames) of $Game -> $Out"
$p = Start-Process -FilePath $Swrc -ArgumentList $argLine -WorkingDirectory $Out -PassThru -WindowStyle Hidden
$start = Get-Date
$peak = 0; $first = 0; $settled = 0
while (-not $p.HasExited) {
    Start-Sleep -Seconds 60
    $p.Refresh()
    if ($p.HasExited) { break }
    $min = [math]::Round(((Get-Date) - $start).TotalMinutes, 1)
    $ws = [math]::Round($p.WorkingSet64 / 1MB); $pv = [math]::Round($p.PrivateMemorySize64 / 1MB)
    "{0},{1},{2},{3}" -f (Get-Date -Format "HH:mm:ss"), $min, $ws, $pv | Add-Content $csv
    if ($first -eq 0) { $first = $pv }
    if ($min -ge 15 -and $settled -eq 0) { $settled = $pv }   # the island loaded by then
    if ($pv -gt $peak) { $peak = $pv }
}
$elapsed = [math]::Round(((Get-Date) - $start).TotalMinutes, 1)
$rows = Import-Csv $csv
$last = if ($rows) { [int]$rows[-1].private_mb } else { 0 }
$log = Join-Path $Out "run.log"
$crash = if (Test-Path $log) { Select-String -Path $log -Pattern "host crash|fatal|panicked" -List } else { $null }
$summary = @(
    "Soak of $Game, $elapsed minutes (asked $([math]::Round($Hours*60)) min), exit code $($p.ExitCode)",
    "Private memory: first $first MB, at 15 min $settled MB, peak $peak MB, last $last MB",
    "Growth after the island loaded: $($last - $settled) MB",
    $(if ($crash) { "CRASH: $($crash.Line)" } else { "No crash in the log." })
)
$summary | Set-Content -Encoding utf8 (Join-Path $Out "summary.txt")
$summary | ForEach-Object { Write-Host $_ }
