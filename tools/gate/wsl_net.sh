#!/usr/bin/env bash
# Runs inside WSL for `tools/gate.sh --net` on Windows: the tests that open
# network ports, on a fresh copy of the commit (never an old build folder),
# with the compiler's memory capped, then removes the copy.
#   wsl_net.sh <src.tar> <out.json> <jobs> <release|debug> [crate...]
# Paths come in as arguments, never expanded inside `wsl.exe -- bash -c`.
set -u
TAR=$1; OUT=$2; JOBS=${3:-2}; PROFILE=${4:-release}
shift 4 2>/dev/null || shift $#
PKGS=""; for p in "$@"; do PKGS="$PKGS -p $p"; done
STAMP=$(date +%Y%m%d-%H%M%S)-$$
W=/root/gate-net-$STAMP
# A target folder kept between runs only when asked (GATE_WSL_TARGET=/root/...).
T=${GATE_WSL_TARGET:-$W/target}
case "$W" in /root/gate-net-2*) ;; *) echo "bad work folder '$W'"; exit 9 ;; esac
mkdir -p "$W/src"
tar -x -C "$W/src" -f "$TAR" || { echo "could not unpack $TAR"; exit 3; }
export PATH=/root/.cargo/bin:$PATH CARGO_TARGET_DIR=$T CARGO_TERM_COLOR=never
export GATE_MIN_FREE_GB=${GATE_MIN_FREE_GB:-6}
DBG=""; [ "$PROFILE" = debug ] && DBG=--debug
CAP=${GATE_WSL_MEMORY_MAX:-10G}
cd "$W/src"
if command -v systemd-run >/dev/null 2>&1 && systemctl is-system-running >/dev/null 2>&1; then
    systemd-run --quiet --scope -p MemoryMax=$CAP -- \
        python3 tools/gate/gate.py --no-integrity --jobs "$JOBS" $DBG $PKGS --out "$W/gate-net.txt" --json-section "$OUT"
else
    python3 tools/gate/gate.py --no-integrity --jobs "$JOBS" $DBG $PKGS --out "$W/gate-net.txt" --json-section "$OUT"
fi
code=$?
cat "$W/gate-net.log" 2>/dev/null | tail -n 400
cd /
rm -rf --one-file-system "$W"
command -v fstrim >/dev/null 2>&1 && fstrim / 2>/dev/null
sync; echo 3 > /proc/sys/vm/drop_caches 2>/dev/null
exit $code
