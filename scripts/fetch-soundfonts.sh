#!/bin/bash
# Downloads FluidR3_GM (MIT, 148 MB: all 128 General MIDI instruments and its
# drum kits) into the folder the instrument picker reads, by default
# soundfonts/ in the app's config directory. Pass another folder to override.
set -euo pipefail

url="https://deb.debian.org/debian/pool/main/f/fluid-soundfont/fluid-soundfont_3.1.orig.tar.gz"
sha256="2621acaa1c78e4abdb24bdd163230cc577e61276936d6aa6e3180582142f0343"

if [[ $# -gt 0 ]]; then
    dest="$1"
elif [[ "$(uname)" == "Darwin" ]]; then
    dest="$HOME/Library/Application Support/midi-party/soundfonts"
else
    dest="${XDG_CONFIG_HOME:-$HOME/.config}/midi-party/soundfonts"
fi

if [[ -f "$dest/FluidR3_GM.sf2" ]]; then
    echo "already installed: $dest/FluidR3_GM.sf2"
    exit 0
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "downloading FluidR3_GM (135 MB)..."
curl -fL --progress-bar -o "$tmp/fluid.tar.gz" "$url"

if command -v sha256sum >/dev/null; then
    actual="$(sha256sum "$tmp/fluid.tar.gz" | cut -d' ' -f1)"
else
    actual="$(shasum -a 256 "$tmp/fluid.tar.gz" | cut -d' ' -f1)"
fi
if [[ "$actual" != "$sha256" ]]; then
    echo "checksum mismatch: expected $sha256, got $actual" >&2
    exit 1
fi

tar -xzf "$tmp/fluid.tar.gz" -C "$tmp" fluid-soundfont-3.1/FluidR3_GM.sf2 fluid-soundfont-3.1/COPYING
mkdir -p "$dest"
mv "$tmp/fluid-soundfont-3.1/COPYING" "$dest/FluidR3_GM-LICENSE.txt"
chmod 644 "$tmp/fluid-soundfont-3.1/FluidR3_GM.sf2"
mv "$tmp/fluid-soundfont-3.1/FluidR3_GM.sf2" "$dest/FluidR3_GM.sf2"
echo "installed: $dest/FluidR3_GM.sf2"
