#!/usr/bin/env python3
"""Train assets/models/sections.bin again, the model that finds the sections of a song.

    scripts/train-sections.py HARMONIXSET [LOUDNESS]

HARMONIXSET is a checkout of https://github.com/urinieto/harmonixset, and LOUDNESS the folder from
its release Harmonix_loudness.tgz, by default HARMONIXSET/dataset/loudness. Needs only Python and
rustc. The same data gives the same file.
"""

import argparse
from pathlib import Path
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / "assets/models/sections.bin"

# The place in LABELS of src/audio/section_model.rs. Other labels only mark a section start.
LABELS = {
    "intro": 0,
    "verse": 1, "prechorus": 1,
    "chorus": 2, "postchorus": 2, "instchorus": 2, "altchorus": 2,
    "bridge": 3, "break": 3, "breakdown": 3, "transition": 3,
    "inst": 3, "instrumental": 3, "solo": 3, "gtr": 3,
    "outro": 4,
}
OTHER = 5

# Held out for testing: the model must never learn from these songs.
HELD_OUT = set("""
    0026_blackandyellow 0037_breakyourheart 0043_callmemaybe 0084_dropitlikeitshot 0095_firework
    0114_givemeeverything 0135_igottafeeling 0137_iknowyouwantme 0141_indaclub 0150_justdance
    0164_low 0179_moveslikejagger 0217_pokerface 0239_sandm 0261_starships 0274_temperature
    0288_thewayiare 0295_toxic 0323_yeah 0356_californiagurls 0375_dynamite 0388_gangnamstyle
    0430_lastfridaynight 0445_memories 0450_more 0467_onthefloor 0472_partofme 0492_sm
    0507_teenagedream 0510_theonethatgotaway 0585_beautyandabeat 0607_cantholdus 0635_daynnite
    0636_daynnitecrookersremix 0645_dontstopthemusic 0653_dynamite 0654_dynamitemixinmarc
    0690_givemeeverything 0723_hotelroomservice 0725_hotncold 0736_igotafeeling
    0739_ikissedagirl 0740_ikissedagirljasonnevins 0742_iknowyouwantme2 0766_justdance
    0810_memoriesextended 0866_pokerfacedave 0867_pokerfacedos 0881_rightround
    0882_rightroundbenny 0934_teenagedreamkaskade 0945_thewayiareradio
""".split())


def rows(path):
    return [line.split() for line in path.read_text().splitlines() if line.strip()]


def pack(dataset, curve, folder):
    """Write what train-sections.rs reads for one song. Returns whether it is of use."""
    name = curve.stem
    beats = rows(dataset / "beats_and_downbeats" / f"{name}.txt")
    downbeats = [float(row[0]) for row in beats if float(row[1]) == 1]
    if len(downbeats) < 24:
        return False
    with zipfile.ZipFile(curve) as archive:
        array = archive.read("level.npy")
    header = array[: 10 + int.from_bytes(array[8:10], "little")]
    if b"'|u1'" not in header or b"'fortran_order': False" not in header:
        raise SystemExit(f"{curve} has another format than expected.")
    (folder / f"{name}.raw").write_bytes(array[len(header) :])
    lines = ["D " + " ".join(f"{time:.4f}" for time in downbeats)]
    for time, label, *_ in rows(dataset / "segments" / f"{name}.txt"):
        label = label.rstrip("0123456789").lower()
        lines.append(f"S {float(time):.4f} {-1 if label == 'end' else LABELS.get(label, OTHER)}")
    (folder / f"{name}.txt").write_text("\n".join(lines) + "\n")
    return True


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("harmonixset", type=Path)
    parser.add_argument("loudness", type=Path, nargs="?")
    parser.add_argument("--output", type=Path, default=OUTPUT)
    options = parser.parse_args()
    dataset = options.harmonixset / "dataset"
    curves = sorted((options.loudness or dataset / "loudness").glob("*.npz"))
    if not curves:
        raise SystemExit("There are no loudness curves in that folder.")
    with tempfile.TemporaryDirectory() as temporary:
        songs = Path(temporary) / "songs"
        songs.mkdir()
        for curve in curves:
            if curve.stem not in HELD_OUT:
                pack(dataset, curve, songs)
        trainer = Path(temporary) / "train-sections"
        source = ROOT / "scripts/train-sections.rs"
        subprocess.run(
            ["rustc", "--edition=2024", "-O", "-o", trainer, source], check=True
        )
        subprocess.run([trainer, songs, options.output], check=True)


if __name__ == "__main__":
    main()
