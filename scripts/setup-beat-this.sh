#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
model_dir=assets/models/beat-this
source_revision=1ae768e78f1ad83b0ed3886241dc29ffde853c40
source_models="https://raw.githubusercontent.com/danigb/beat-this-rs/$source_revision/models"
mkdir -p "$model_dir"

if command -v shasum >/dev/null 2>&1; then
    hash_file() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
else
    hash_file() { sha256sum "$1" | cut -d ' ' -f 1; }
fi

download_model() (
    filename=$1
    url=$2
    checksum=$3
    destination="$model_dir/$filename"
    if [ -f "$destination" ] && [ "$(hash_file "$destination")" = "$checksum" ]; then
        exit 0
    fi

    pending="$(mktemp "$destination.XXXXXXXX")"
    trap 'rm -f "$pending"' EXIT
    printf 'Fetching Beat This! model %s\n' "$filename"
    curl --fail --location --retry 3 --silent --show-error --output "$pending" "$url"
    if [ "$(hash_file "$pending")" != "$checksum" ]; then
        printf 'Unexpected SHA-256 for %s.\n' "$filename" >&2
        exit 1
    fi
    chmod 644 "$pending"
    mv -f "$pending" "$destination"
)

download_model mel_spectrogram.onnx "$source_models/mel_spectrogram.onnx" \
    fdd59e65c515331308e4c8841edf99972deca646bdf6197744c2a5b7755e3de9
download_model beat_this.onnx \
    https://github.com/danigb/beat-this-rs/releases/download/model-large/beat_this.onnx \
    5f810debe53459b559127fb55bbad40035bb47cc567b20e501670f968c770f02
download_model beat_this_small.onnx "$source_models/beat_this_small.onnx" \
    a5f8d39d989f31859454ba27afe61c5317ca95e4d9373e6853e5361b8937172f
