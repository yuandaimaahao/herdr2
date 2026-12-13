import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from qa import pair_eval as ev


class PairEvalTests(unittest.TestCase):
    def test_hidden_oracles(self):
        cases = list(ev.cases())
        self.assertEqual(len(cases), 15)
        for name, _, sources, hidden, reference in cases:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as tmp:
                for fixed, changes in [(False, sources), (True, reference)]:
                    for path, text in changes.items():
                        Path(tmp, path).write_text(text, encoding="utf8")
                    result = subprocess.run([sys.executable, "-B", "-c", hidden], cwd=tmp,
                                            capture_output=True, text=True, timeout=10)
                    self.assertEqual(result.returncode == 0, fixed, result.stderr)
                    if fixed:
                        subprocess.run([sys.executable, "-B", "-m", "unittest", "discover"],
                                       cwd=tmp, check=True, capture_output=True, timeout=10)

    def test_blinded_balanced_trials_and_missing_cost(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp, "trial")
            settings = dict(model="fake", effort="fixed", budgetSeconds=300, cache="cold")
            self.assertEqual(ev.prepare(root, settings), 120)
            measures = json.loads((root / "measurements.json").read_text())
            blind = json.loads((root / "blind.json").read_text())
            with self.assertRaises(ValueError):
                ev.report(root)
            for row in measures:
                row.update(firstPass=True, mainUsd=1, peakContext=10)
            for row in blind:
                self.assertNotIn("arm", row)
                row.update({k: k in ev.CHECKS[:3] for k in ev.CHECKS})
            blind[0]["missedBlocker"] = True
            ev.dump(root / "measurements.json", measures)
            ev.dump(root / "blind.json", blind)
            report = ev.report(root)
            self.assertEqual(report["stopExpansion"], [blind[0]["id"]])
            self.assertEqual(len(report["byCategory"]), 5)
            for arm in report["arms"].values():
                self.assertEqual(arm["n"], 30)
                self.assertIsNone(arm["metrics"]["totalUsd"]["median"])
                self.assertEqual(arm["metrics"]["peakContext"]["p95"], 10)
            measures[0]["baseline"] = "other"
            ev.dump(root / "measurements.json", measures)
            with self.assertRaisesRegex(ValueError, "baseline"):
                ev.report(root)
            ev.dump(root / "measurements.json", measures + measures[:1])
            with self.assertRaisesRegex(ValueError, "duplicate"):
                ev.report(root)
