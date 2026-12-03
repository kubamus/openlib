# Offline phrase-map benchmark

The evaluator compares **exported predictions** from named systems (e.g. current DSP,
SongFormer-only and hybrid) with manually annotated tracks. It does not run models,
download recordings, invent ground truth, or infer genres. No Python dependencies.

```sh
python3 scripts/benchmark-phrases.py path/to/manifest.json --output phrase-report.json
python3 scripts/benchmark-phrases.py scripts/phrase-benchmark/fixture.json
python3 scripts/phrase-benchmark/test_benchmark.py
```

The included fixture is **synthetic** and only tests the metric pipeline. It is not
evidence of performance on music. Do not select production thresholds or report real
genre results from it.

## Data

Build a manifest with a `tracks` array of `{id, genre, bpm?, duration?, reference}` and
a `systems` object mapping system name → track ID → prediction. A reference/prediction
may be a JSON value or a JSON path relative to the manifest. Example:

```json
{
  "dataset": "DJ library holdout",
  "tracks": [{"id": "track-01", "genre": "hip-hop", "bpm": 98, "reference": "human/01.json"}],
  "systems": {
    "current": {"track-01": "current/01.json"},
    "model": {"track-01": "model/01.json"},
    "hybrid": {"track-01": "hybrid/01.json"}
  }
}
```

Supply the authoritative duration in the track manifest or reference object. A map
is an object with `duration` (when available), `sections` containing
`{start, end, label, confidence?, mixAnchor?}`, optional
`vocalEvents: [{time, kind, confidence?}]` and optional algorithm metadata. Optional
`phrases: [{start, end, confidence?}]` carries separately annotated metric phrases.
A plain SongFormer-style array of sections is also accepted. All times are absolute
seconds in the same audio timeline. There is no alignment, trimming, or duration
rescaling between systems. Intervals must be disjoint; gaps are allowed.
The sections' internal endpoints are evaluated, but obligatory start/end of track
markers are not counted as boundaries. For vocals, use consistent `kind` names such
as `start` and `end` across hand labels and systems (`enter`/`exit` are normalized).

A section's `mixAnchor` can be a boolean at the section start, an absolute timestamp,
a kind string at the section start, or `{time, kind?}`. A top-level `mixAnchors` array
can also hold timestamps or objects, as an alternative representation. Do not
supply the same anchor in both places. Mix-anchor scoring compares timing regardless
of kind. Set a reference's `mixAnchors: []` or `vocalEvents: []` if the track has
been explicitly reviewed and has no corresponding events. Omit the field for
unannotated tracks, which are excluded from that metric. A sections-only prediction
on an annotated track has no event detections; the report records this separately
from a map that explicitly provided an empty list.

## Metrics

- Section and optional metric phrase boundaries are reported independently. Phrase
  scores only apply to tracks with a reference `phrases` field.
- Overall and genre reports pool the matched counts across tracks (micro boundary
  F1). A match uses a one-to-one assignment within absolute ±0.5 s by default.
  Among maximum-cardinality assignments we minimize total absolute error. Events
  use the same tolerance; vocal event matching additionally requires the same kind.
- Timing errors are computed on matched points only, separately in seconds and in
  beats when a positive per-track BPM was supplied. Beat error is an approximation
  at that BPM, not a local variable-tempo beatgrid measure.
- Semantic accuracy and label macro F1 use time overlap, not a frame sampling
  interval. Unknown/unlabelled reference regions are ignored. Missing or unknown
  predictions on labelled regions reduce coverage and recall. A limited alias map
  normalizes common synonyms (e.g. `hook` to `chorus`) without mapping a
  genre-specific `drop` to a pop `chorus`.
- Reports include TP/FP/FN and underlying counts. An undefined metric is `null`.
  Predictions missing from the manifest are rejected by default. With
  `--allow-missing` they are scored as empty and shown as unavailable, not dropped.

Use the same hand labels and the same tracks for all systems. Keep several tracks
per genre, include difficult cases (variable tempo, short edits, non-gridded
intros), record the exact algorithm/model versions, and keep the evaluation tracks
separate from tuning. Any licensed/private annotations or source audio can stay
outside the repository; the CLI only reads the JSON files named in your manifest.
