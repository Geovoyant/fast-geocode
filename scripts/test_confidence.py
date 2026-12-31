import json
import unittest

from confidence import evaluate


class ConfidenceTest(unittest.TestCase):
    def test_empty_and_fallback_count_toward_coverage_but_do_not_hide_score_error(self):
        refs, scores = [], []
        for i, (split, p, label) in enumerate([
            ("fit", 1, False), ("scale", 0.9, False), ("test", None, None),
            ("test", None, True), ("test", 0, False), ("test", 0.9, False),
            ("test", 1.0, True),
        ]):
            refs.append(json.dumps(dict(id=i, split=split, state="MA")))
            scores.append(json.dumps(dict(id=i, raw=p, scaled=p, correct=label, fallback=p == 0)))
        report = evaluate(refs, scores)["all"]
        self.assertEqual(report["all_scored"]["n"], 3)
        self.assertEqual(report["unscored"], 1)
        self.assertEqual(report["empty"], 1)
        self.assertAlmostEqual(report["scaled"]["brier"], 0.405)
        self.assertAlmostEqual(report["scaled"]["ece"], 0.45)
        self.assertAlmostEqual(report["thresholds"]["0.95"]["coverage"], 0.2)
        self.assertEqual(report["thresholds"]["0.95"]["observed"], 1)
        with self.assertRaises(ValueError):
            evaluate(refs, scores[:-1])
