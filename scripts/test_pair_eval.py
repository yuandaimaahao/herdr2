import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from qa import pair_eval as ev


class PairEvalTests(unittest.TestCase):
    def test_workflow_counts_requests_not_retries_or_discussion(self):
        def sample(key, ids, **overrides):
            return dict(dict(sampleId=key, intent="requested", dispatchIds=ids, blockerExplained=False,
                             silentSubstitution=False), **overrides)
        rows = [sample("talk", ["bad"], intent="discussion"), sample("solo", [], intent="direct")]
        self.assertIsNone(ev.workflow(rows)["dispatchRate"])
        rows.extend([sample("retry", ["a", "a"], authorizedMs=10, firstDispatchMs=14),
                     sample("duplicate", ["b", "c"]), sample("dirty", [], blockerExplained=True),
                     sample("substitution", [], silentSubstitution=True)])
        result = ev.workflow(rows)
        self.assertEqual(result["requested"], 4)
        self.assertEqual(result["dispatchRate"], .5)
        for key in ("duplicateDispatches", "unauthorizedDispatches", "silentSubstitutions", "explainedBlockers", "missed"):
            self.assertEqual(result[key], 1, key)
        self.assertEqual(result["authorizationToDispatchMs"]["median"], 4)
        self.assertEqual(result["authorizationToDispatchMs"]["missing"], 1)
        for invalid in (rows + rows, [{"sampleId": "no-intent"}], [sample("missing", [], firstDispatchMs=70)]):
            with self.assertRaises(ValueError):
                ev.workflow(invalid)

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

    def test_report_rejects_tampered_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp, "trial")
            settings = dict(model="fake", effort="fixed", budgetSeconds=300, cache="cold")
            self.assertEqual(ev.prepare(root, settings), 120)
            files = {name: json.loads((root / name).read_text())
                     for name in ("schedule.json", "measurements.json", "blind.json")}
            for row in files["measurements.json"]:
                row.update(firstPass=True, mainUsd=1, peakContext=10)
            for row in files["blind.json"]:
                row.update({k: k in ev.CHECKS[:3] for k in ev.CHECKS})
            ev.dump(root / "measurements.json", files["measurements.json"])
            ev.dump(root / "blind.json", files["blind.json"])
            self.assertIn("arms", ev.report(root))

            def rejects(mutate, pattern):
                edited = json.loads(json.dumps(files))
                mutate(edited)
                for name, rows in edited.items():
                    ev.dump(root / name, rows)
                with self.assertRaisesRegex(ValueError, pattern):
                    ev.report(root)

            foreign = next(brief for key, brief, _, _, _ in ev.cases() if key == "fix-prefix")

            def swap_briefs(edited):
                for t in edited["schedule.json"]["trials"]:
                    if t["case"] == "fix-suffix":
                        t["brief"] = foreign
                for row in edited["blind.json"]:
                    if row["case"] == "fix-suffix":
                        row["brief"] = foreign

            rejects(swap_briefs, "brief mismatch")

            def edit_schedule_brief(edited):
                for t in edited["schedule.json"]["trials"]:
                    if t["case"] == "fix-suffix":
                        t["brief"] = foreign

            rejects(edit_schedule_brief, "brief mismatch")

            def shift_repeats(edited):
                for t in edited["schedule.json"]["trials"]:
                    t["repeat"] += 1

            rejects(shift_repeats, "invalid repeats")

            def gap_repeats(edited):
                for t in edited["schedule.json"]["trials"]:
                    if t["repeat"]:
                        t["repeat"] = 2

            rejects(gap_repeats, "invalid repeats")

            def float_repeat(edited):
                edited["schedule.json"]["trials"][0]["repeat"] = 1.0

            rejects(float_repeat, "invalid repeat 1.0")

            def unknown_arm(edited):
                edited["schedule.json"]["trials"][0]["arm"] = "trio"

            rejects(unknown_arm, "unknown arm 'trio'")

            def unknown_case(edited):
                t = edited["schedule.json"]["trials"][0]
                t["case"] = "fix-nope"
                for row in edited["blind.json"]:
                    if row["id"] == t["id"]:
                        row["case"] = "fix-nope"

            rejects(unknown_case, "unknown case 'fix-nope'")

            root3 = Path(tmp, "three")
            self.assertEqual(ev.prepare(root3, settings, repeats=3), 180)
            measures3 = json.loads((root3 / "measurements.json").read_text())
            for row in measures3:
                row.update(firstPass=True)
            blind3 = json.loads((root3 / "blind.json").read_text())
            for row in blind3:
                row.update({k: k in ev.CHECKS[:3] for k in ev.CHECKS})
            ev.dump(root3 / "measurements.json", measures3)
            ev.dump(root3 / "blind.json", blind3)
            self.assertEqual(len(ev.report(root3)["arms"]), len(ev.ARMS))
