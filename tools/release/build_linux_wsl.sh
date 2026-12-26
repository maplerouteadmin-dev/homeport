#!/usr/bin/env bash
# Builds the Linux release package in WSL with the privacy steps (audit X6):
# a fresh folder and a fresh cargo registry for every build, the source
# checked against git's blob hashes, the toolchain checked against its own
# manifest, tools/build_linux.sh (which hides the build folders in the
# programs), then the personal-data scan of the tarball. Fails on any hit.
#
#   bash tools/release/build_linux_wsl.sh <version> [--allow-dirty]
#
# Run from Git Bash on Windows. Settings: tools/release/local.env.
# Output in $RELEASE_OUT: homeport-<version>-linux.tar.gz, linux/ (the single
# files the feed lists), build-linux.log, scan-linux.txt, SHA256SUMS.linux.
set -u
cd "$(dirname "$0")/../.."
VERSION=${1:?usage: build_linux_wsl.sh <version> [--allow-dirty]}
ALLOW_DIRTY=${2:-}
ENV=tools/release/local.env
[ -f "$ENV" ] || { echo "missing $ENV (copy tools/release/local.env.example)"; exit 2; }
set -a; . "$ENV"; set +a
: "${RELEASE_OUT:?RELEASE_OUT not set in $ENV}" "${HOMEPORT_UPDATE_FEED:?}" "${HOMEPORT_REPORT_URL:?}" "${HOMEPORT_DISCORD_URL:?}"
mkdir -p "$RELEASE_OUT"
L=$RELEASE_OUT/build-linux.log
say() { echo "$* $(date +%T)" | tee -a "$L"; }

have=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/swrc-gui/Cargo.toml | head -1)
[ "$have" = "$VERSION" ] || { say "version in crates/swrc-gui/Cargo.toml is $have, not $VERSION"; exit 2; }
dirty=$(git status --porcelain --untracked-files=no | wc -l)
if [ "$dirty" -ne 0 ] && [ "$ALLOW_DIRTY" != --allow-dirty ]; then
    say "the working tree has $dirty changed files: commit first (or --allow-dirty for a trial)"; exit 2
fi
[ -f tools/release/private-patterns.txt ] || [ -n "${HOMEPORT_PRIVATE_PATTERNS:-}" ] || {
    say "no tools/release/private-patterns.txt: the scan can't run, so the package isn't built"; exit 2; }

# The committed tree only (what the tag will be), with git's hash of each file.
rev=$(git rev-parse HEAD)
# LF line endings as git stores them (core.autocrlf on Windows would add CR and fail the blob check).
git -c core.autocrlf=false -c core.eol=lf archive --format=tar -o "$RELEASE_OUT/src.tar" "$rev"
git ls-tree -r "$rev" | awk -F'\t' '$1 ~ / blob / {split($1, a, " "); print a[3] "  " $2}' > "$RELEASE_OUT/src.blobs"
channel=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
# The build settings travel as a file, never through `wsl.exe -- bash -c`.
{
    printf 'HOMEPORT_UPDATE_FEED=%q\nHOMEPORT_REPORT_URL=%q\nHOMEPORT_DISCORD_URL=%q\n' \
        "$HOMEPORT_UPDATE_FEED" "$HOMEPORT_REPORT_URL" "$HOMEPORT_DISCORD_URL"
    printf 'VERSION=%q\nCHANNEL=%q\nJOBS=%q\n' "$VERSION" "$channel" "${CARGO_BUILD_JOBS:-4}"
} > "$RELEASE_OUT/linux.env"
wslpath_of() { local p; p=$(cygpath -m "$1"); echo "/mnt/$(echo "${p:0:1}" | tr A-Z a-z)${p:2}"; }
say "linux start ${rev:0:8} dirty=$dirty"
MSYS_NO_PATHCONV=1 wsl.exe -d "${WSL_DISTRO:-Ubuntu-24.04}" -u root -- bash \
    "$(wslpath_of tools/release/linux_inner.sh)" "$(wslpath_of "$RELEASE_OUT")" >> "$L" 2>&1
code=$?
rm -f "$RELEASE_OUT/src.tar"
[ $code -eq 0 ] && [ -f "$RELEASE_OUT/homeport-$VERSION-linux.tar.gz" ] || { say "LINUX BUILD FAILED (exit $code, see $L)"; exit 1; }

python tools/release/privacy_scan.py "$RELEASE_OUT/homeport-$VERSION-linux.tar.gz" > "$RELEASE_OUT/scan-linux.txt" 2>&1
scan=$?
tail -2 "$RELEASE_OUT/scan-linux.txt" | tee -a "$L"
(cd "$RELEASE_OUT" && sha256sum "homeport-$VERSION-linux.tar.gz" linux/* > SHA256SUMS.linux)
[ $scan -eq 0 ] || { say "PRIVACY SCAN FAILED: read $RELEASE_OUT/scan-linux.txt before anything is published"; exit 1; }
say "LINUX DONE"
