import importlib.util
import itertools
from pathlib import Path
import tempfile
import unittest
import json
import random
import sys

HERE = Path(__file__).parent
SPEC = importlib.util.spec_from_file_location("benchmark_phrases", HERE.parent / "benchmark-phrases.py")
assert SPEC is not None and SPEC.loader is not None
BENCH = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = BENCH
SPEC.loader.exec_module(BENCH)


class Matching(unittest.TestCase):
    def test_one_to_one_and_lexicographic_priority(self):
        # Greedily matching 0.55 with 0.5 loses the match for the later reference.
        errors = BENCH.match_points([0.5, 1.0], [0.05, 0.55], 0.5)
        self.assertEqual(len(errors), 2)
        self.assertAlmostEqual(sum(map(abs, errors)), 0.9)
        self.assertEqual(BENCH.match_points([2, 4], [2, 2.1, 4], 0.5), [0, 0])
        self.assertEqual(BENCH.match_points([2], [2.5], 0.5), [0.5])
        self.assertEqual(BENCH.match_points([2], [2.5001], 0.5), [])

    def test_dynamic_program_matches_exhaustive_small_cases(self):
        def brute(refs, preds, tolerance):
            score = (0, 0)
            for pair_count in range(1, min(len(refs), len(preds)) + 1):
                for left in itertools.combinations(refs, pair_count):
                    for right in itertools.permutations(preds, pair_count):
                        distances = [abs(a - b) for a, b in zip(left, right)]
                        if all(d <= tolerance for d in distances):
                            score = max(score, (pair_count, -sum(distances)))
            return score

        rng = random.Random(3)
        for _ in range(50):
            refs = rng.sample(range(21), 4)
            preds = rng.sample(range(21), 4)
            expected = brute(refs, preds, 3)
            errors = BENCH.match_points(refs, preds, 3)
            self.assertEqual((len(errors), -sum(map(abs, errors))), expected)


class Benchmark(unittest.TestCase):
    def test_fixture_groups_counts_and_units(self):
        report = BENCH.run(HERE / "fixture.json", 0.5, False)
        self.assertTrue(report["synthetic"])
        current = report["systems"]["current-fixture"]
        self.assertEqual(current["overall"]["tracks"], 2)
        rap = current["byGenre"]["rap"]
        house = current["byGenre"]["house"]
        self.assertEqual(rap["boundary"]["f1"], 0.5)
        self.assertEqual(house["boundary"]["f1"], 1.0)
        self.assertEqual(rap["boundary"]["timingErrorSeconds"]["meanAbsolute"], 0.25)
        self.assertEqual(rap["boundary"]["timingErrorBeats"]["meanAbsolute"], 0.5)
        self.assertEqual(house["boundary"]["timingErrorBeats"]["count"], 0)
        self.assertEqual(rap["vocal"]["matched"], 1)
        self.assertEqual(rap["vocal"]["byKind"]["end"]["falseNegative"], 1)
        self.assertAlmostEqual(rap["semantic"]["accuracy"], 10.75 / 12)
        self.assertEqual(rap["mixAnchor"]["matched"], 1)
        self.assertEqual(rap["phraseBoundary"]["matched"], 1)
        self.assertEqual(house["phraseBoundary"]["annotatedTracks"], 0)
        self.assertEqual(house["vocal"]["annotatedTracks"], 0)
        section_only = report["systems"]["sections-only-fixture"]["byTrack"]["rap-fixture"]
        self.assertEqual(section_only["semantic"]["macroF1"], 1)
        self.assertEqual(section_only["vocal"]["falseNegative"], 2)
        self.assertFalse(section_only["predictionSuppliesVocalEvents"])
        self.assertEqual(section_only["mixAnchor"]["f1"], 0)
        self.assertEqual(section_only["phraseBoundary"]["falseNegative"], 1)

    def test_missing_and_invalid_predictions_are_not_silently_excluded(self):
        with tempfile.TemporaryDirectory() as root:
            manifest = Path(root) / "manifest.json"
            manifest.write_text(json.dumps({
                "tracks": [{"id": "x", "genre": "test", "duration": 2, "reference": [
                    {"start": 0, "end": 1, "label": "verse"},
                    {"start": 1, "end": 2, "label": "chorus"}
                ]}],
                "systems": {"missing": {}}
            }))
            with self.assertRaisesRegex(ValueError, "no prediction"):
                BENCH.run(manifest, 0.5, False)
            report = BENCH.run(manifest, 0.5, True)["systems"]["missing"]["overall"]
            self.assertEqual(report["boundary"]["falseNegative"], 1)
            self.assertEqual(report["boundary"]["f1"], 0)
        with self.assertRaisesRegex(ValueError, "overlap"):
            BENCH.normalize([
                {"start": 0, "end": 1.5, "label": "verse"},
                {"start": 1, "end": 2, "label": "chorus"},
            ], 2)

    def test_only_internal_boundaries_and_annotated_semantic_spans(self):
        ref = BENCH.normalize([
            {"start": 0, "end": 1, "label": "intro"},
            {"start": 1, "end": 2, "label": "unknown"},
            {"start": 2, "end": 3, "label": "verse"},
        ], 3)
        pred = BENCH.normalize([
            {"start": 0, "end": 1, "label": "intro"},
            {"start": 1, "end": 2, "label": "bridge"},
        ], 3)
        scores = BENCH.Scores()
        scores.add(ref, pred, 3, 0.5, None)
        report = scores.summary()
        self.assertEqual(BENCH.boundaries(ref.sections, 3), [1, 2])
        self.assertEqual(report["semantic"]["referenceSeconds"], 2)
        self.assertEqual(report["semantic"]["macroF1"], 0.5)
        self.assertNotIn("bridge", report["semantic"]["byLabel"])


if __name__ == "__main__":
    unittest.main()
