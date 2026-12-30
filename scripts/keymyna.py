#!/usr/bin/env python3
"""Use the published Myna-Vertical encoder and KeyMyna-BB classifier."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys


ROOTS = ("C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B")
MAX_SECONDS = 1800
BATCH_SIZE = 8


def load_models(model_dir):
    import torch
    from torch import nn
    from transformers import AutoModel

    torch.set_num_threads(min(4, os.cpu_count() or 1))
    encoder = AutoModel.from_pretrained(
        str(model_dir / "myna-vertical"),
        local_files_only=True,
        trust_remote_code=True,
        use_safetensors=True,
    ).eval()
    classifier = nn.Sequential(
        nn.Linear(384, 2048), nn.ReLU(), nn.Dropout(0.75), nn.Linear(2048, 24)
    )
    classifier.load_state_dict(
        torch.load(model_dir / "keymyna-bb.pth", map_location="cpu", weights_only=True)
    )
    classifier.eval()
    return encoder, classifier


def decode(path, target_rate):
    import numpy as np
    import soundfile
    import torch
    import torchaudio

    try:
        with soundfile.SoundFile(path) as audio:
            rate = audio.samplerate
            resample = torchaudio.transforms.Resample(rate, target_rate)
            blocks = audio.blocks(
                blocksize=rate * 10, frames=MAX_SECONDS * rate, dtype="float32", always_2d=True
            )
            samples = [
                resample(torch.from_numpy(block.mean(axis=1)).unsqueeze(0))
                for block in blocks
            ]
        return torch.cat(samples, dim=-1) if samples else torch.empty((1, 0))
    except soundfile.SoundFileError as error:
        ffmpeg = shutil.which(
            "ffmpeg", path=os.pathsep.join([os.environ.get("PATH", os.defpath), "/opt/homebrew/bin", "/usr/local/bin"])
        )
        if not ffmpeg:
            raise RuntimeError("The audio format requires FFmpeg for KeyMyna.") from error
        result = subprocess.run(
            [ffmpeg, "-nostdin", "-v", "error", "-i", str(path), "-t", str(MAX_SECONDS),
             "-map", "0:a:0", "-ac", "1", "-ar", str(target_rate), "-f", "f32le", "-"],
            check=True,
            capture_output=True,
            timeout=180,
        )
        return torch.from_numpy(np.frombuffer(result.stdout, dtype="<f4").copy()).unsqueeze(0)


def predict(path, encoder, classifier):
    import torch
    from torch.nn import functional

    signal = decode(path, encoder.config.sr)
    if signal.numel() == 0 or signal.abs().max().item() < 1e-5:
        return None

    # The classifier was trained on 100,000-sample embeddings. Pad short clips
    # to one embedding and use the same Mel preprocessor as the published model.
    embedding_samples = 100_000
    frames = encoder.config._get_n_frames(embedding_samples)
    if signal.shape[-1] < embedding_samples:
        signal = functional.pad(signal, (0, embedding_samples - signal.shape[-1]))
    with torch.inference_mode():
        spectrogram = encoder.preprocessor.mel_spec(signal)
        batches = spectrogram.unfold(-1, frames, frames).permute(2, 0, 1, 3)
        scores = torch.zeros(24)
        for batch in batches.split(BATCH_SIZE):
            scores += classifier(encoder(batch)).sum(dim=0)
        index = int(scores.argmax())
    return ROOTS[index // 2] + (" minor" if index % 2 else " major")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--model-dir", type=Path, default=Path(__file__).resolve().parent)
    parser.add_argument("--check", action="store_true", help="Check that the models load.")
    parser.add_argument("audio", nargs="?", type=Path, help="Local audio file.")
    args = parser.parse_args()
    if not args.check and args.audio is None:
        parser.error("an audio file is required")
    os.environ["HF_HUB_OFFLINE"] = "1"
    os.environ["HF_MODULES_CACHE"] = str(args.model_dir / "python-cache")
    encoder, classifier = load_models(args.model_dir)
    if args.check:
        return
    key = predict(args.audio, encoder, classifier)
    if key:
        print(key)


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        print(error, file=sys.stderr)
        sys.exit(1)
