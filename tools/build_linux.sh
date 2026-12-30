#!/bin/sh
# Builds Homeport for Linux (Steam Deck): dist/homeport-linux/ and a .tar.gz.
#
#   sh tools/build_linux.sh
#
# Needs Rust, a C compiler (gcc or clang), pkg-config, the udev and ALSA
# development files, and the .NET 10 SDK; see docs/steam-deck.md. The shader
# translator is published self-contained, since SteamOS has no .NET.
#
# For a release, set these addresses too (docs/releasing.md):
#   HOMEPORT_UPDATE_FEED  where Homeport looks for new versions
#   HOMEPORT_REPORT_URL   the page Report a problem opens
#   HOMEPORT_DISCORD_URL  the Discord server's invite
set -eu
cd "$(dirname "$0")/.."

# DOTNET: the dotnet to publish with (default: the one on PATH).
DOTNET=${DOTNET:-dotnet}
for tool in cargo cc pkg-config "$DOTNET"; do
    command -v "$tool" >/dev/null 2>&1 || { echo "missing: $tool (see docs/steam-deck.md)"; exit 1; }
done

out=dist/homeport-linux
rm -rf "$out"
mkdir -p "$out"

# Hide this computer's folders in the programs (panic messages, debug paths,
# C files compiled by build scripts): the source folder, CARGO_HOME and
# RUSTUP_HOME become /homeport, /cargo and /rustup. tools/release/privacy_scan.py
# checks the result.
src=$(pwd -P)
cargo_home=${CARGO_HOME:-$HOME/.cargo}
rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
remap="--remap-path-prefix=$src=/homeport"
cmap="-ffile-prefix-map=$src=/homeport"
for pair in "$cargo_home=/cargo" "$rustup_home=/rustup"; do
    dir=${pair%=*}; to=${pair##*=}
    [ -d "$dir" ] || continue
    for d in "$dir" "$(cd "$dir" && pwd -P)"; do
        remap="$remap --remap-path-prefix=$d=$to"; cmap="$cmap -ffile-prefix-map=$d=$to"
    done
done
export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }$remap"
export CFLAGS="${CFLAGS:+$CFLAGS }$cmap" CXXFLAGS="${CXXFLAGS:+$CXXFLAGS }$cmap"
unset CARGO_TARGET_DIR  # the packaged programs come from target/dist

# (dist: the release build, optimized as a whole; takes minutes longer.
# Games draw faster with it on a Steam Deck.)
cargo build --profile dist -p swrc-cli -p swrc-gui -p swrc-server
cp target/dist/swrc target/dist/swrc-gui target/dist/swrc-server "$out/"

# One self-contained file beside swrc (where the runtime looks for it).
"$DOTNET" publish tools/xlate/swrc_xlate.csproj -c Release -r linux-x64 --self-contained \
    -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true "-p:PathMap=$PWD=/homeport" -o dist/xlate-linux
cp dist/xlate-linux/swrc_xlate "$out/"
chmod +x "$out/swrc" "$out/swrc-gui" "$out/swrc-server" "$out/swrc_xlate"

cp README.md LICENSE CHANGELOG.md docs/steam-deck.md "$out/" 2>/dev/null || true
# Licences of what the programs carry besides Homeport's own code (SDL 3 isn't
# shipped on Linux: swrc uses the system's libSDL3.so.0 when there is one).
{
    printf 'Third-party notices for Homeport\n\nHomeport itself is MIT licensed (LICENSE). The programs also contain:\n\n'
    printf '== libvpx (movie decoding, built into swrc), https://chromium.googlesource.com/webm/libvpx ==\n\n'
    cat third_party/libvpx/LICENSE; echo; cat third_party/libvpx/PATENTS; echo
    printf '== Pluckomp and TotK Recomp (GPU-side writes model in swrc, opt-in), MIT licence ==\n\n'
    cat crates/swrc-runtime/src/vk/LICENSE.side_writes
} > "$out/THIRD-PARTY-NOTICES.txt"
tar -C dist -czf dist/homeport-linux.tar.gz homeport-linux
echo "built $out and dist/homeport-linux.tar.gz"
