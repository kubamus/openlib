#!/bin/sh
set -eu

if [ "$(uname -s)" != Darwin ]; then
    printf '%s\n' 'Packaging OpenLib.app requires macOS.' >&2
    exit 1
fi

cd "$(dirname "$0")/.."
sh scripts/setup-beat-this.sh
export MACOSX_DEPLOYMENT_TARGET=14.0
target_dir="${CARGO_TARGET_DIR:-target}"
host_target="$(rustc -vV | sed -n 's/^host: //p')"
cargo build --locked --release --bin openlib --target "$host_target" --target-dir "$target_dir"

mkdir -p dist
stage="$(mktemp -d dist/.openlib-stage.XXXXXXXX)"
trap 'rm -rf "$stage"' EXIT
bundle="$stage/OpenLib.app"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
cp "$target_dir/$host_target/release/openlib" "$bundle/Contents/MacOS/OpenLib"
cp assets/OpenLib.Info.plist "$bundle/Contents/Info.plist"
cp ui/fonts/*-LICENSE.txt "$bundle/Contents/Resources/"
mkdir -p "$bundle/Contents/Resources/key-analysis"
cp scripts/setup-keymyna.sh scripts/keymyna.py "$bundle/Contents/Resources/key-analysis/"
mkdir -p "$bundle/Contents/Resources/beat-this"
cp assets/models/beat-this/beat_this.onnx assets/models/beat-this/beat_this_small.onnx \
    assets/models/beat-this/mel_spectrogram.onnx assets/models/beat-this-LICENSE.txt \
    assets/models/beat-this-NOTICE.txt "$bundle/Contents/Resources/beat-this/"
cp assets/models/drone-v2-LICENSE.txt assets/models/vibe-LICENSE.txt assets/models/vibe-NOTICE.txt \
    assets/models/sections-LICENSE.txt assets/models/sections-NOTICE.txt \
    "$bundle/Contents/Resources/"
printf '%s' 'APPL????' > "$bundle/Contents/PkgInfo"

if [ -n "${OPENLIB_ICON:-}" ]; then
    cp "$OPENLIB_ICON" "$bundle/Contents/Resources/OpenLib.icns"
else
    iconset="$stage/OpenLib.iconset"
    mkdir "$iconset"
    sips -s format png -z 1024 1024 assets/icon.svg --out "$iconset/icon_512x512@2x.png" >/dev/null
    for size in 16 32 128 256 512; do
        sips -z "$size" "$size" "$iconset/icon_512x512@2x.png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
        if [ "$size" -lt 512 ]; then
            doubled=$((size * 2))
            sips -z "$doubled" "$doubled" "$iconset/icon_512x512@2x.png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
        fi
    done
    iconutil -c icns "$iconset" -o "$bundle/Contents/Resources/OpenLib.icns"
fi

codesign --force --sign "${OPENLIB_SIGN_IDENTITY:--}" "$bundle"
codesign --verify --strict "$bundle"

destination=dist/OpenLib.app
if [ -e "$destination" ]; then
    mv "$destination" "$stage/previous.app"
fi
if ! mv "$bundle" "$destination"; then
    if [ -e "$stage/previous.app" ]; then
        mv "$stage/previous.app" "$destination"
    fi
    exit 1
fi
printf '%s\n' "$PWD/$destination"
