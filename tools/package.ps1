# Builds the Windows release of Homeport into dist\homeport-windows\ and a zip.
#
#   powershell -File tools\package.ps1 [-Feed https://.../homeport-feed.json] [-Report https://...] [-Discord https://discord.gg/...]
#
# Needs Rust, Visual Studio Build Tools (C++) and the .NET 10 SDK (for the
# shader translator). -Feed bakes the release feed's address in, so the
# build checks it for updates (see docs\releasing.md). -Report is the page
# Homeport's Report a problem opens (the issue tracker's new-issue page).
# -Discord is the Discord server's invite (not mentioned without one).
param([string]$Feed = "", [string]$Report = "", [string]$Discord = "")
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

foreach ($tool in "cargo", "dotnet") {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "missing: $tool" }
}

$out = "dist\homeport-windows"
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory $out | Out-Null

# Hide this computer's folders in the programs: panic messages and debug
# paths would otherwise carry the source folder, CARGO_HOME and RUSTUP_HOME
# (the account's home folder). Links (e.g. .cargo pointing to another drive)
# are mapped under both names. tools/release/privacy_scan.py checks the result.
function Get-RealPaths([string]$p) {
    $list = @()
    if ($p -and (Test-Path $p)) {
        $full = (Resolve-Path $p).Path.TrimEnd('\')
        $list += $full
        $item = Get-Item $full -Force
        if ($item.LinkType -and $item.Target) { $list += ([string]@($item.Target)[0]).TrimEnd('\') }
    }
    return $list
}
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME ".cargo" }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $HOME ".rustup" }
$remap = @()
foreach ($p in Get-RealPaths (Get-Location).Path) { $remap += "--remap-path-prefix=$p=/homeport" }
foreach ($p in Get-RealPaths $cargoHome) { $remap += "--remap-path-prefix=$p=/cargo" }
foreach ($p in Get-RealPaths $rustupHome) { $remap += "--remap-path-prefix=$p=/rustup" }
$env:RUSTFLAGS = (@($env:RUSTFLAGS) + $remap | Where-Object { $_ }) -join ' '
# The packaged programs come from target\release here, whatever the shell set.
Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue

if ($Feed) { $env:HOMEPORT_UPDATE_FEED = $Feed }
if ($Report) { $env:HOMEPORT_REPORT_URL = $Report }
if ($Discord) { $env:HOMEPORT_DISCORD_URL = $Discord }
cargo build --release -p swrc-cli -p swrc-gui -p swrc-server
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
Copy-Item target\release\swrc.exe, target\release\swrc-gui.exe, target\release\swrc-server.exe $out

# The shader translator as one self-contained file beside swrc.exe (players
# needn't install .NET).
dotnet publish tools\xlate\swrc_xlate.csproj -c Release -r win-x64 --self-contained `
    -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true "-p:PathMap=$((Get-Location).Path)=/homeport" -o dist\xlate-windows
if ($LASTEXITCODE -ne 0) { throw "dotnet publish failed" }
Copy-Item dist\xlate-windows\swrc_xlate.exe $out

Copy-Item README.md, LICENSE, CHANGELOG.md $out
$version = (Select-String -Path crates\swrc-gui\Cargo.toml -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
Compress-Archive -Path "$out\*" -DestinationPath "dist\homeport-$version-windows.zip" -Force
"built $out and dist\homeport-$version-windows.zip"
