#!/usr/bin/env bash
# Builds the Windows release package with the privacy steps (audit X6):
# tools/package.ps1 (which hides this computer's folders in the programs),
# then the personal-data scan of the zip. Fails on any scan hit.
#
#   bash tools/release/build_windows.sh <version> [--allow-dirty]
#
# Settings come from tools/release/local.env (copy local.env.example).
# Output in $RELEASE_OUT: homeport-<version>-windows.zip, windows/ (the single
# files the feed lists), build-windows.log, scan-windows.txt, SHA256SUMS.
set -u
cd "$(dirname "$0")/../.."
REPO=$(pwd)
VERSION=${1:?usage: build_windows.sh <version> [--allow-dirty]}
ALLOW_DIRTY=${2:-}
ENV=tools/release/local.env
[ -f "$ENV" ] || { echo "missing $ENV (copy tools/release/local.env.example)"; exit 2; }
set -a; . "$ENV"; set +a
: "${RELEASE_OUT:?RELEASE_OUT not set in $ENV}" "${HOMEPORT_UPDATE_FEED:?}" "${HOMEPORT_REPORT_URL:?}" "${HOMEPORT_DISCORD_URL:?}"
mkdir -p "$RELEASE_OUT"
L=$RELEASE_OUT/build-windows.log
say() { echo "$* $(date +%T)" | tee -a "$L"; }

have=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/swrc-gui/Cargo.toml | head -1)
[ "$have" = "$VERSION" ] || { say "version in crates/swrc-gui/Cargo.toml is $have, not $VERSION"; exit 2; }
dirty=$(git status --porcelain --untracked-files=no | wc -l)
if [ "$dirty" -ne 0 ] && [ "$ALLOW_DIRTY" != --allow-dirty ]; then
    say "the working tree has $dirty changed files: commit first (or --allow-dirty for a trial)"; exit 2
fi
[ -f tools/release/private-patterns.txt ] || [ -n "${HOMEPORT_PRIVATE_PATTERNS:-}" ] || {
    say "no tools/release/private-patterns.txt: the scan can't run, so the package isn't built"; exit 2; }

if [ -n "${BUILD_LOCK:-}" ]; then
    for i in $(seq 120); do mkdir "$BUILD_LOCK" 2>/dev/null && break; sleep 30; done
    [ -f "$BUILD_LOCK/owner" ] && { say "windows: no build lock after 60 minutes"; exit 9; }
    echo "release $VERSION windows package $(date +%T)" > "$BUILD_LOCK/owner"
    trap 'rm -rf "$BUILD_LOCK"' EXIT
fi
say "windows start $(git rev-parse --short HEAD) dirty=$dirty"
export DOTNET_CLI_TELEMETRY_OPTOUT=1 CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}
powershell -NoProfile -ExecutionPolicy Bypass -File tools/package.ps1 \
    -Feed "$HOMEPORT_UPDATE_FEED" -Report "$HOMEPORT_REPORT_URL" -Discord "$HOMEPORT_DISCORD_URL" >> "$L" 2>&1
code=$?
[ -n "${BUILD_LOCK:-}" ] && { rm -rf "$BUILD_LOCK"; trap - EXIT; }
[ $code -eq 0 ] || { say "PACKAGE FAILED (exit $code, see $L)"; exit 1; }

zip=dist/homeport-$VERSION-windows.zip
rm -rf "$RELEASE_OUT/windows"; mkdir -p "$RELEASE_OUT/windows"
cp dist/homeport-windows/{swrc.exe,swrc-gui.exe,swrc-server.exe,swrc_xlate.exe} "$RELEASE_OUT/windows/" &&
    cp "$zip" "$RELEASE_OUT/" || { say "copy failed"; exit 1; }
say "windows copied"

python tools/release/privacy_scan.py "$RELEASE_OUT/homeport-$VERSION-windows.zip" > "$RELEASE_OUT/scan-windows.txt" 2>&1
scan=$?
tail -2 "$RELEASE_OUT/scan-windows.txt" | tee -a "$L"
(cd "$RELEASE_OUT" && sha256sum "homeport-$VERSION-windows.zip" windows/* > SHA256SUMS.windows)
[ $scan -eq 0 ] || { say "PRIVACY SCAN FAILED: read $RELEASE_OUT/scan-windows.txt before anything is published"; exit 1; }
say "WINDOWS DONE"
