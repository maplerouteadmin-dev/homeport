#!/usr/bin/env bash
# Inside WSL, for build_linux_wsl.sh: <release-out folder as /mnt/... path>.
# Reads linux.env, src.tar and src.blobs from it; writes the tarball and linux/.
set -eu
OUT=$1
. "$OUT/linux.env"
STAMP=$(date +%Y%m%d-%H%M%S)
R=/root/homeport-rel-$VERSION-$STAMP
C=/root/homeport-cargo-$VERSION-$STAMP
N=/root/homeport-nuget-$VERSION-$STAMP
case "$R$C$N" in */root/homeport-rel-*-2*/root/homeport-cargo-*/root/homeport-nuget-*) ;; *) echo "bad folders"; exit 9 ;; esac
cleanup() { cd /; rm -rf --one-file-system "$R" "$C" "$N"; echo "build folders removed"; }
trap cleanup EXIT
mkdir -p "$R" "$C" "$N"
tar -x -C "$R" -f "$OUT/src.tar"

# Source: every file is the one git has (catches damaged copies).
python3 - "$R" "$OUT/src.blobs" <<'P'
import hashlib, os, sys
R, blobs = sys.argv[1], sys.argv[2]
bad = n = 0
for l in open(blobs, encoding="utf-8"):
    h, p = l.rstrip("\n").split("  ", 1); n += 1
    try:
        b = open(os.path.join(R, p), "rb").read()
    except FileNotFoundError:
        print("MISSING", p); bad += 1; continue
    if hashlib.sha1(b"blob %d\0" % len(b) + b).hexdigest() != h:
        print("BAD", p); bad += 1
print("SOURCE CHECK", n, "files", bad, "bad")
sys.exit(1 if bad else 0)
P

# Toolchain: every file its manifest lists is there.
T=/root/.rustup/toolchains/$CHANNEL-x86_64-unknown-linux-gnu
[ -d "$T" ] || { echo "toolchain $T missing"; exit 1; }
miss=0
for m in "$T"/lib/rustlib/manifest-*; do
    while IFS=: read -r k f; do [ -e "$T/$f" ] || { echo "toolchain missing $f"; miss=$((miss + 1)); }; done < "$m"
done
echo "TOOLCHAIN missing $miss"; [ $miss -eq 0 ]

export CARGO_HOME=$C RUSTUP_HOME=/root/.rustup PATH=$T/bin:/root/.dotnet:$PATH
export HOMEPORT_UPDATE_FEED HOMEPORT_REPORT_URL HOMEPORT_DISCORD_URL
export DOTNET_CLI_TELEMETRY_OPTOUT=1 NUGET_PACKAGES=$N CARGO_BUILD_JOBS=$JOBS
cd "$R"
# build_linux.sh maps $R, $CARGO_HOME and $RUSTUP_HOME away itself.
nice sh tools/build_linux.sh
cp dist/homeport-linux.tar.gz "$OUT/homeport-$VERSION-linux.tar.gz"
rm -rf "$OUT/linux"; mkdir -p "$OUT/linux"
tar -x -C "$OUT/linux" --strip-components=1 -f dist/homeport-linux.tar.gz \
    homeport-linux/swrc homeport-linux/swrc-gui homeport-linux/swrc-server homeport-linux/swrc_xlate
ls -la "$OUT/linux"
echo "LINUX PACKAGE COPIED"
