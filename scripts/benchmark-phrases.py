#!/usr/bin/env python3
"""Compare exported phrase maps against hand annotations; no audio/models required."""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass, field
import json
import math
from pathlib import Path
import re
import sys
from typing import Any

EPSILON = 1e-8
UNLABELLED = frozenset({"", "unknown", "unlabelled", "unlabeled", "none"})
NO_PREDICTION = "<no prediction>"
ALIASES = {
    "introduction": "intro",
    "hook": "chorus",
    "instrumental break": "break",
    "prechorus": "pre chorus",
    "postchorus": "post chorus",
    "break down": "breakdown",
    "ending": "outro",
}


def finite(value: Any, title: str) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ValueError(f"{title} must be a number in seconds")
    if not math.isfinite(value):
        raise ValueError(f"{title} must be finite")
    return float(value)


def at_time(value: Any, duration: float, title: str) -> float:
    t = finite(value, title)
    if t < -EPSILON or t > duration + EPSILON:
        raise ValueError(f"{title} ({t}) lies outside [0, {duration}]")
    return min(duration, max(0.0, t))


def label_for(value: Any) -> str:
    if not isinstance(value, str):
        raise ValueError("section label must be a string")
    label = " ".join(re.sub(r"[-_]+", " ", value.casefold()).split())
    label = re.sub(r"^(intro|verse|chorus|bridge|outro|hook|drop)(?:\s*\d+)$", r"\1", label)
    return ALIASES.get(label, label)


def events_key(value: Any, title: str) -> str:
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"{title} must be a non-empty event kind")
    return re.sub(r"[\s_]+", "-", value.casefold().strip())


@dataclass(frozen=True)
class Section:
    start: float
    end: float
    label: str


@dataclass
class PhraseMap:
    sections: list[Section] = field(default_factory=list)
    phrases: list[Section] = field(default_factory=list)
    phrases_supplied: bool = False
    anchors: dict[str, list[float]] = field(default_factory=dict)
    vocals: dict[str, list[float]] = field(default_factory=dict)
    anchors_supplied: bool = False
    vocals_supplied: bool = False
    notes: list[str] = field(default_factory=list)
    algorithm: Any = None


def normalize(raw: Any, duration: float) -> PhraseMap:
    source = {"sections": raw} if isinstance(raw, list) else raw
    if not isinstance(source, dict) or not isinstance(source.get("sections"), list):
        raise ValueError("expected a phrase-map object with sections or a SongFormer section array")
    result = PhraseMap(algorithm=source.get("algorithm"))
    if source.get("duration") is not None:
        declared = finite(source["duration"], "duration")
        if declared <= 0:
            raise ValueError("duration must be positive")
        if abs(declared - duration) > 0.01:
            result.notes.append(f"declared duration {declared:g}s differs from reference {duration:g}s; no rescaling")
    anchors: defaultdict[str, list[float]] = defaultdict(list)

    def anchor(raw_anchor: Any, default_time: float | None = None) -> None:
        if raw_anchor is None or raw_anchor is False:
            return
        if raw_anchor is True or isinstance(raw_anchor, str):
            if default_time is None:
                raise ValueError("standalone mix anchor requires an explicit time")
            kind = events_key(raw_anchor, "mix anchor kind") if isinstance(raw_anchor, str) else "anchor"
            t = default_time
        elif isinstance(raw_anchor, dict):
            if "time" not in raw_anchor and default_time is None:
                raise ValueError("standalone mix anchor requires an explicit time")
            kind = events_key(raw_anchor.get("kind", "anchor"), "mix anchor kind")
            t = at_time(raw_anchor.get("time", default_time), duration, "mix anchor")
        else:
            kind = "anchor"
            t = at_time(raw_anchor, duration, "mix anchor")
        anchors[kind].append(t)

    def regions(rows: list[Any], group: str) -> list[Section]:
        output = []
        for index, row in enumerate(rows):
            title = f"{group} {index + 1}"
            if not isinstance(row, dict):
                raise ValueError(f"{title} must be an object")
            start = at_time(row.get("start"), duration, f"{title} start")
            end = at_time(row.get("end"), duration, f"{title} end")
            if end - start <= EPSILON:
                raise ValueError(f"{title} has nonpositive duration")
            output.append(Section(start, end, label_for(row.get("label", ""))))
            if group == "section" and "mixAnchor" in row:
                result.anchors_supplied = True
                anchor(row["mixAnchor"], start)
        output.sort(key=lambda section: (section.start, section.end))
        for a, b in zip(output, output[1:]):
            if b.start < a.end - EPSILON:
                raise ValueError(f"{group}s overlap; annotate disjoint intervals")
        return output

    result.sections = regions(source["sections"], "section")
    if "phrases" in source:
        result.phrases_supplied = True
        if not isinstance(source["phrases"], list):
            raise ValueError("phrases must be an array when supplied")
        result.phrases = regions(source["phrases"], "phrase")

    if "mixAnchors" in source:
        result.anchors_supplied = True
        if not isinstance(source["mixAnchors"], list):
            raise ValueError("mixAnchors must be an array when supplied")
        for item in source["mixAnchors"]:
            anchor(item)
    result.anchors = dict(anchors)

    if "vocalEvents" in source:
        result.vocals_supplied = True
        if not isinstance(source["vocalEvents"], list):
            raise ValueError("vocalEvents must be an array when supplied")
        vocals: defaultdict[str, list[float]] = defaultdict(list)
        for index, item in enumerate(source["vocalEvents"]):
            if not isinstance(item, dict):
                raise ValueError(f"vocal event {index + 1} must be an object")
            kind = events_key(item.get("kind"), f"vocal event {index + 1} kind")
            canonical_kind = {"enter": "start", "exit": "end"}.get(kind, kind)
            vocals[canonical_kind].append(at_time(item.get("time"), duration, f"vocal event {index + 1}"))
        result.vocals = dict(vocals)
    return result


def boundaries(sections: list[Section], duration: float) -> list[float]:
    times = sorted(t for s in sections for t in (s.start, s.end) if EPSILON < t < duration - EPSILON)
    unique: list[float] = []
    for t in times:
        if not unique or t - unique[-1] > EPSILON:
            unique.append(t)
    return unique


def match_points(reference: list[float], predicted: list[float], tolerance: float) -> list[float]:
    """Maximize one-to-one matches, then minimize total absolute error.

    In one dimension an optimal matching can always be made order-preserving:
    uncrossing two pairs preserves tolerance feasibility and cannot increase L1 cost.
    Store the traceback in a byte per cell; score rows only need rolling storage.
    Return prediction-minus-reference errors in seconds.
    """
    refs, preds = sorted(reference), sorted(predicted)
    n, m = len(refs), len(preds)
    choices = [bytearray(m + 1) for _ in range(n + 1)]
    previous = [(0, 0.0)] * (m + 1)
    for i, ref in enumerate(refs, 1):
        row = [(0, 0.0)] * (m + 1)
        for j, pred in enumerate(preds, 1):
            # Score order compares maximum count, then minimum error as a negative.
            best, direction = (previous[j], 1) if previous[j] >= row[j - 1] else (row[j - 1], 2)
            offset = abs(pred - ref)
            if offset <= tolerance + EPSILON:
                count, negative_cost = previous[j - 1]
                pair = (count + 1, negative_cost - offset)
                if pair >= best:
                    best, direction = pair, 3
            row[j] = best
            choices[i][j] = direction
        previous = row
    errors: list[float] = []
    while n and m:
        direction = choices[n][m]
        if direction == 3:
            errors.append(preds[m - 1] - refs[n - 1])
            n -= 1
            m -= 1
        elif direction == 1:
            n -= 1
        else:
            m -= 1
    return list(reversed(errors))


def ratio(numerator: float, denominator: float) -> float | None:
    return numerator / denominator if denominator > 0 else None


@dataclass
class PointScore:
    reference: int = 0
    predicted: int = 0
    errors_seconds: list[float] = field(default_factory=list)
    errors_beats: list[float] = field(default_factory=list)

    def add(self, reference: list[float], predicted: list[float], tolerance: float, bpm: float | None) -> None:
        errors = match_points(reference, predicted, tolerance)
        self.reference += len(reference)
        self.predicted += len(predicted)
        self.errors_seconds.extend(errors)
        if bpm is not None:
            self.errors_beats.extend(error * bpm / 60.0 for error in errors)

    def merge(self, other: PointScore) -> None:
        self.reference += other.reference
        self.predicted += other.predicted
        self.errors_seconds.extend(other.errors_seconds)
        self.errors_beats.extend(other.errors_beats)

    def summary(self) -> dict[str, Any]:
        matches = len(self.errors_seconds)

        def stats(errors: list[float]) -> dict[str, float | int | None]:
            return {
                "count": len(errors),
                "meanAbsolute": ratio(sum(map(abs, errors)), len(errors)),
                "rootMeanSquare": math.sqrt(sum(x * x for x in errors) / len(errors)) if errors else None,
                "meanSigned": ratio(sum(errors), len(errors)),
            }

        return {
            "referenceCount": self.reference,
            "predictedCount": self.predicted,
            "matched": matches,
            "falsePositive": self.predicted - matches,
            "falseNegative": self.reference - matches,
            "precision": ratio(matches, self.predicted),
            "recall": ratio(matches, self.reference),
            "f1": ratio(2 * matches, self.reference + self.predicted),
            "timingErrorSeconds": stats(self.errors_seconds),
            "timingErrorBeats": stats(self.errors_beats),
        }


def add_confusion(confusion: Counter, reference: list[Section], predicted: list[Section]) -> None:
    """Compare labels by duration on human-labelled spans; ignored gaps are not negatives."""
    i = 0
    for target in reference:
        if target.label in UNLABELLED:
            continue
        start = target.start
        while i < len(predicted) and predicted[i].end <= start + EPSILON:
            i += 1
        j = i
        while j < len(predicted) and predicted[j].start < target.end - EPSILON:
            candidate = predicted[j]
            if candidate.start > start + EPSILON:
                confusion[target.label, NO_PREDICTION] += candidate.start - start
            overlap = min(target.end, candidate.end) - max(start, candidate.start)
            if overlap > EPSILON:
                label = candidate.label if candidate.label not in UNLABELLED else NO_PREDICTION
                confusion[target.label, label] += overlap
            start = max(start, min(target.end, candidate.end))
            if candidate.end >= target.end - EPSILON:
                break
            j += 1
        if target.end > start + EPSILON:
            confusion[target.label, NO_PREDICTION] += target.end - start


def semantic_summary(confusion: Counter) -> dict[str, Any]:
    labels = sorted({x for pair in confusion for x in pair if x != NO_PREDICTION})
    per_label = {}
    for label in labels:
        match = confusion[label, label]
        expected = sum(n for (reference, _), n in confusion.items() if reference == label)
        actual = sum(n for (_, detected), n in confusion.items() if detected == label)
        per_label[label] = {
            "referenceSeconds": expected,
            "predictedSeconds": actual,
            "f1": ratio(2 * match, expected + actual),
        }
    duration = sum(confusion.values())
    return {
        "referenceSeconds": duration,
        "accuracy": ratio(sum(confusion[label, label] for label in labels), duration),
        "macroF1": ratio(sum(row["f1"] for row in per_label.values() if row["f1"] is not None), len(labels)),
        "byLabel": per_label,
    }


@dataclass
class Scores:
    track_count: int = 0
    boundary: PointScore = field(default_factory=PointScore)
    phrase: PointScore = field(default_factory=PointScore)
    phrase_track_count: int = 0
    anchor: PointScore = field(default_factory=PointScore)
    anchor_track_count: int = 0
    vocal: dict[str, PointScore] = field(default_factory=dict)
    vocal_track_count: int = 0
    semantic: Counter = field(default_factory=Counter)

    def add(self, ref: PhraseMap, pred: PhraseMap, duration: float, tolerance: float, bpm: float | None) -> None:
        self.track_count += 1
        self.boundary.add(boundaries(ref.sections, duration), boundaries(pred.sections, duration), tolerance, bpm)
        add_confusion(self.semantic, ref.sections, pred.sections)
        if ref.phrases_supplied:
            self.phrase_track_count += 1
            self.phrase.add(
                boundaries(ref.phrases, duration), boundaries(pred.phrases, duration), tolerance, bpm
            )
        if ref.anchors_supplied:
            self.anchor_track_count += 1
            # Standalone or section-level anchors may have optional kinds. Timing is comparable either way.
            self.anchor.add(
                [t for points in ref.anchors.values() for t in points],
                [t for points in pred.anchors.values() for t in points],
                tolerance,
                bpm,
            )
        if ref.vocals_supplied:
            self.vocal_track_count += 1
            for kind in set(ref.vocals) | set(pred.vocals):
                self.vocal.setdefault(kind, PointScore()).add(
                    ref.vocals.get(kind, []), pred.vocals.get(kind, []), tolerance, bpm
                )

    def summary(self) -> dict[str, Any]:
        vocal_total = PointScore()
        for score in self.vocal.values():
            vocal_total.merge(score)
        return {
            "tracks": self.track_count,
            "boundary": self.boundary.summary(),
            "phraseBoundary": {"annotatedTracks": self.phrase_track_count, **self.phrase.summary()},
            "semantic": semantic_summary(self.semantic),
            "mixAnchor": {"annotatedTracks": self.anchor_track_count, **self.anchor.summary()},
            "vocal": {
                "annotatedTracks": self.vocal_track_count,
                **vocal_total.summary(),
                "byKind": {name: score.summary() for name, score in sorted(self.vocal.items())},
            },
        }


def read_json(path: Path) -> Any:
    try:
        # Keep accidental NaN/Infinity out of annotation payloads and serialized reports.
        def invalid_constant(token: str) -> None:
            raise ValueError(f"{token} is not valid JSON")
        return json.loads(path.read_text(encoding="utf-8"), parse_constant=invalid_constant)
    except (OSError, ValueError) as error:
        raise ValueError(f"{path}: {error}") from error


def map_input(folder: Path, input_name: Any, duration: float, role: str) -> PhraseMap:
    raw = read_json(folder / input_name) if isinstance(input_name, str) else input_name
    try:
        return normalize(raw, duration)
    except ValueError as error:
        raise ValueError(f"{role}: {error}") from error


def reference_input(folder: Path, track: dict[str, Any]) -> tuple[PhraseMap, float]:
    value = track.get("reference")
    raw = read_json(folder / value) if isinstance(value, str) else value
    duration = finite(track.get("duration", raw.get("duration") if isinstance(raw, dict) else None), "reference duration")
    if duration <= 0:
        raise ValueError("reference duration must be positive")
    return map_input(folder, raw, duration, "reference"), duration


def run(manifest_path: Path, tolerance: float, allow_missing: bool) -> dict[str, Any]:
    manifest = read_json(manifest_path)
    if not isinstance(manifest, dict):
        raise ValueError("manifest must be an object")
    tracks = manifest.get("tracks")
    systems = manifest.get("systems")
    if not isinstance(tracks, list) or not tracks:
        raise ValueError("manifest tracks must be a non-empty array")
    if not isinstance(systems, dict) or not systems:
        raise ValueError("manifest systems must be a non-empty object")
    if not all(name.strip() and isinstance(by_id, dict) for name, by_id in systems.items()):
        raise ValueError("systems must map model names to predictions keyed by track ID")

    by_system = {name: (Scores(), {}, {}) for name in systems}
    folder = manifest_path.parent
    seen: set[str] = set()
    for track in tracks:
        if not isinstance(track, dict):
            raise ValueError("track entry must be an object")
        name, genre = track.get("id"), track.get("genre")
        if not isinstance(name, str) or not name.strip() or name in seen:
            raise ValueError(f"track IDs must be unique non-empty strings: {name!r}")
        if not isinstance(genre, str) or not genre.strip():
            raise ValueError(f"{name}: genre must be a non-empty string")
        genre = genre.strip()
        seen.add(name)
        try:
            ref, duration = reference_input(folder, track)
            bpm = finite(track["bpm"], "bpm") if "bpm" in track else None
            if bpm is not None and bpm <= 0:
                raise ValueError("bpm must be positive")
            for system, inputs in systems.items():
                missing = inputs.get(name) is None
                if missing and not allow_missing:
                    raise ValueError(f"system {system!r} has no prediction; use --allow-missing to score all omissions as misses")
                pred = PhraseMap(notes=["missing prediction; scored as empty"]) if missing else map_input(folder, inputs[name], duration, system)
                overall, by_genre, by_track = by_system[system]
                by_genre.setdefault(genre, Scores())
                detail = Scores()
                for accumulator in (overall, by_genre[genre], detail):
                    accumulator.add(ref, pred, duration, tolerance, bpm)
                by_track[name] = {
                    "genre": genre, "duration": duration, "bpm": bpm,
                    "predictionAvailable": not missing, "algorithm": pred.algorithm,
                    "predictionSuppliesPhrases": pred.phrases_supplied,
                    "predictionSuppliesMixAnchors": pred.anchors_supplied,
                    "predictionSuppliesVocalEvents": pred.vocals_supplied,
                    "notes": ref.notes + pred.notes, **detail.summary(),
                }
        except ValueError as error:
            raise ValueError(f"{name}: {error}") from error
    for system, inputs in systems.items():
        extras = sorted(set(inputs) - seen)
        if extras:
            raise ValueError(f"system {system!r} lists unknown track IDs: {', '.join(extras)}")

    return {
        "dataset": manifest.get("dataset", manifest_path.stem),
        "synthetic": manifest.get("synthetic", False) is True,
        "boundaryToleranceSeconds": tolerance,
        "eventToleranceSeconds": tolerance,
        "systems": {
            name: {
                "overall": overall.summary(),
                "byGenre": {genre: group.summary() for genre, group in sorted(genres.items())},
                "byTrack": details,
            }
            for name, (overall, genres, details) in by_system.items()
        },
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path, help="JSON dataset manifest; track map paths are relative to its directory")
    parser.add_argument("--tolerance", type=float, default=0.5, help="absolute match tolerance in seconds, default: 0.5")
    parser.add_argument("--allow-missing", action="store_true", help="score missing predictions as empty instead of failing")
    parser.add_argument("--output", type=Path, help="optional JSON report path; default: standard output")
    args = parser.parse_args()
    if not math.isfinite(args.tolerance) or args.tolerance < 0:
        parser.error("--tolerance must be finite and at least zero")
    try:
        report = run(args.manifest, args.tolerance, args.allow_missing)
        output = json.dumps(report, indent=2, ensure_ascii=False, allow_nan=False) + "\n"
        if args.output:
            args.output.write_text(output, encoding="utf-8")
        else:
            print(output, end="")
    except (ValueError, OSError) as error:
        print(f"benchmark-phrases: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
