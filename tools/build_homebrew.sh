#!/usr/bin/env bash
# Builds the homebrew test programs in tests/homebrew/* with devkitPro, so the
# end-to-end runtime tests (crates/swrc-runtime/tests/guest.rs) really run
# instead of reporting NOT RUN.
#
#   tools/build_homebrew.sh            build every program (skips ones already built)
#   tools/build_homebrew.sh --clean    remove the build outputs first
#   tools/build_homebrew.sh --check    only say which programs are built
#
# devkitPro is found through $DEVKITPRO, then devkitPro's MSYS2 on Windows
# (C:\msys64, `pacman -S switch-dev`), then /opt/devkitpro on Linux.
# Every output is listed with its sha256 in tests/homebrew/BUILT.sha256
# (untracked), so a gate run can say exactly which programs it used.
set -u
cd "$(dirname "$0")/.."
ROOT=$(pwd)
HB=tests/homebrew
MODE=build
case "${1:-}" in
    --clean) MODE=clean ;;
    --check) MODE=check ;;
    "") ;;
    *) echo "usage: $0 [--clean|--check]"; exit 2 ;;
esac

# What each program's tests read (see run_homebrew_with / run_exefs).
outputs() {
    local n=$1
    if [ "$n" = retail ]; then
        echo "$HB/retail/exefs/rtld.nso $HB/retail/exefs/main.nso $HB/retail/exefs/sdk.nso $HB/retail/exefs/main.npdm"
    else
        echo "$HB/$n/$n.nro"
    fi
}

programs=$(cd $HB && for d in */; do [ -f "$d/Makefile" ] && echo "${d%/}"; done)

built() { local f; for f in $(outputs "$1"); do [ -s "$f" ] || return 1; done; }

if [ $MODE = check ]; then
    for n in $programs; do
        if built "$n"; then echo "built      $n"; else echo "NOT BUILT  $n"; fi
    done
    exit 0
fi

# Find devkitPro and a way to run its make.
run_make=""
if [ -n "${DEVKITPRO:-}" ] && command -v make >/dev/null 2>&1; then
    run_make="make"
elif [ -x /c/msys64/usr/bin/bash.exe ] && [ -d /c/msys64/opt/devkitpro/devkitA64 ]; then
    run_make="msys2"
elif [ -d /opt/devkitpro/devkitA64 ] && command -v make >/dev/null 2>&1; then
    export DEVKITPRO=/opt/devkitpro DEVKITA64=/opt/devkitpro/devkitA64
    run_make="make"
fi
if [ -z "$run_make" ]; then
    echo "NOT RUN: devkitPro not found (set DEVKITPRO, or install devkitPro's switch-dev)."
    echo "The homebrew end-to-end tests will report NOT RUN."
    exit 3
fi

mk() { # mk <program> [target]
    if [ "$run_make" = msys2 ]; then
        local w; w=$(cygpath -m "$ROOT")
        /c/msys64/usr/bin/bash.exe -lc "source /etc/profile.d/devkit-env.sh; make -C '$w/$HB/$1' $2"
    else
        make -C "$HB/$1" $2
    fi
}

fail=0
for n in $programs; do
    if [ $MODE = clean ]; then
        mk "$n" clean >/dev/null 2>&1
        rm -rf "$HB/$n/exefs" "$HB/$n/build"
    fi
    if built "$n"; then echo "up to date $n"; continue; fi
    if mk "$n" "" > "$HB/$n/build.log" 2>&1 && built "$n"; then
        echo "built      $n"
        rm -f "$HB/$n/build.log"
    else
        echo "FAILED     $n (log: $HB/$n/build.log)"
        fail=$((fail + 1))
    fi
done

: > $HB/BUILT.sha256
for n in $programs; do
    built "$n" || continue
    for f in $(outputs "$n"); do sha256sum "$f" >> $HB/BUILT.sha256; done
done
echo "$(wc -l < $HB/BUILT.sha256) files listed in $HB/BUILT.sha256"
[ $fail -eq 0 ] || { echo "$fail program(s) failed to build"; exit 1; }
