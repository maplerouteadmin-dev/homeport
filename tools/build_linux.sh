#!/bin/sh
# Builds Homeport for Linux (Steam Deck): dist/homeport-linux/ and a .tar.gz.
#
#   sh tools/build_linux.sh
#
# Needs Rust, a C compiler (gcc or clang), pkg-config, the udev and ALSA
# development files, and the .NET 10 SDK; see docs/steam-deck.md. The shader
# translator is published self-contained, since SteamOS has no .NET.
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

cargo build --release -p swrc-cli -p swrc-gui -p swrc-server
cp target/release/swrc target/release/swrc-gui target/release/swrc-server "$out/"

# One self-contained file beside swrc (where the runtime looks for it).
"$DOTNET" publish tools/xlate/swrc_xlate.csproj -c Release -r linux-x64 --self-contained \
    -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true "-p:PathMap=$PWD=/homeport" -o dist/xlate-linux
cp dist/xlate-linux/swrc_xlate "$out/"
chmod +x "$out/swrc" "$out/swrc-gui" "$out/swrc-server" "$out/swrc_xlate"

cp README.md docs/steam-deck.md "$out/" 2>/dev/null || true
tar -C dist -czf dist/homeport-linux.tar.gz homeport-linux
echo "built $out and dist/homeport-linux.tar.gz"
