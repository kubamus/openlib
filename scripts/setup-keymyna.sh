#!/bin/sh
set -eu

if [ "${1:-}" = "--help" ]; then
    printf '%s\n' \
        'Install KeyMyna locally for OpenLib Performance key analysis.' \
        'Run: sh setup-keymyna.sh' \
        'On macOS this setup requires Apple silicon and Python 3.11 or 3.12.' \
        'It downloads PyTorch and the official model weights into the per-user installation directory.' \
        'Set OPENLIB_KEYMYNA_PYTHON to use a specific compatible interpreter.' \
        'Set OPENLIB_KEYMYNA_DIR to override the default per-user installation directory.'
    exit 0
fi

script_dir="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
if [ "$(uname -s)" = Darwin ]; then
    if [ "$(uname -m)" != arm64 ]; then
        printf '%s\n' 'The packaged KeyMyna setup uses PyTorch for Apple silicon.' \
            'To use your own KeyMyna runtime, set OPENLIB_KEYMYNA_COMMAND to its absolute executable path.' >&2
        exit 1
    fi
    default_dir="$HOME/Library/Application Support/OpenLib/KeyMyna"
else
    default_dir="${XDG_DATA_HOME:-$HOME/.local/share}/OpenLib/KeyMyna"
fi
install_dir="${OPENLIB_KEYMYNA_DIR:-$default_dir}"
python="${OPENLIB_KEYMYNA_PYTHON:-}"
if [ -z "$python" ]; then
    python="$(command -v python3.11 || command -v python3.12 || true)"
fi
if [ -z "$python" ]; then
    printf '%s\n' 'Install Python 3.11 or 3.12, then run this setup again.' >&2
    exit 1
fi

umask 077
mkdir -p "$install_dir/myna-vertical"
stage="$(mktemp -d "$install_dir/.setup.XXXXXXXX")"
trap 'rm -rf "$stage"' EXIT

download() {
    file="$1"
    checksum="$2"
    url="$3"
    if [ -f "$install_dir/$file" ] && printf '%s  %s\n' "$checksum" "$install_dir/$file" | shasum -a 256 -c --status; then
        return
    fi
    local_file="$stage/$(basename -- "$file")"
    curl --fail --location --retry 2 --silent --show-error "$url" --output "$local_file"
    if ! printf '%s  %s\n' "$checksum" "$local_file" | shasum -a 256 -c --status; then
        printf 'The downloaded %s does not match the official version.\n' "$file" >&2
        exit 1
    fi
    mv "$local_file" "$install_dir/$file"
}

checkpoint='https://drive.usercontent.google.com/download?id=1pgBB9rMd0fY8fS_ROonai7mBWDoDHLey&export=download&confirm=t'
myna='https://huggingface.co/oriyonay/myna-vertical/resolve/6b9e1e5aae0832335d61d7a38764114e496824d4'
download 'keymyna-bb.pth' 'cc940e81996ec39f389e63ee6eb50e78fcb126c65100c64df4715b33d6fcc2ac' "$checkpoint"
download 'myna-vertical/config.json' '1374c8d189e03b4a56f8a857987ac39b87ed65b71ed6a59aab72e15064f0dfb1' "$myna/config.json"
download 'myna-vertical/myna.py' '0812647ca9a2abbcd2bdba4f139dffdfbb12278451a3229b650a493c9faf6f57' "$myna/myna.py"
download 'myna-vertical/model.safetensors' '5dde8aa186da0fc0bfdd2e5a7c1ea3e6c6af6cd4683089b65c4fed6af8335374' "$myna/model.safetensors"

"$python" -m venv "$install_dir/venv"
runtime="$install_dir/venv/bin/python"
"$runtime" -m pip --disable-pip-version-check install \
    'torch==2.8.0' 'torchaudio==2.8.0' 'transformers==4.55.4' \
    'nnAudio==0.3.3' 'einops==0.8.1' 'soundfile==0.13.1'
cp "$script_dir/keymyna.py" "$stage/keymyna.py"
"$runtime" -B "$stage/keymyna.py" --model-dir "$install_dir" --check
mv "$stage/keymyna.py" "$install_dir/keymyna.py"
printf 'KeyMyna is ready in %s. Open OpenLib Settings and choose Performance.\n' "$install_dir"
