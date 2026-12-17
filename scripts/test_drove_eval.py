import json
import math
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from qa import drove_eval as ev


def _fill(root, *, verify=None, warm=1, cold=1, first=True, usd=1):
    schedule = json.loads((root / "schedule.json").read_text())
    arms = {t["id"]: t["arm"] for t in schedule["trials"]}
    measures = json.loads((root / "measurements.json").read_text())
    blind = json.loads((root / "blind.json").read_text())
    for row in measures:
        row.update(firstPass=first, coordinatorUsd=usd, workerUsd=usd, reviewerUsd=0, coreAiUsd=0,
                   elapsedMs=10, criticalPathMs=8, reworks=0, takeovers=0, reviewerOutages=0,
                   rebasedTasks=0, warmReuses=warm, coldSpawns=cold,
                   verifyRuns=verify if verify is not None else {"drove_default": 4, "drove_verify_policy": 2}.get(arms[row["id"]], 3))
    for row in blind:
        row.update({k: k in ev.CHECKS[:3] for k in ev.CHECKS})
    return schedule, measures, blind


class DroveEvalTests(unittest.TestCase):
    def test_hidden_oracles(self):
        found = list(ev.cases())
        self.assertEqual(len(found), 10)
        self.assertEqual(sorted({k.split("-", 1)[0] for k, *_ in found}),
                         ["contract", "parallel", "research", "review", "verifypolicy"])
        for name, _, sources, hidden, reference in found:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as tmp:
                for path, text in sources.items():
                    Path(tmp, path).write_text(text, encoding="utf8")
                bad = subprocess.run([sys.executable, "-B", "-"], input=hidden, cwd=tmp,
                                     capture_output=True, text=True, timeout=10)
                self.assertNotEqual(bad.returncode, 0, bad.stdout + bad.stderr)
                for path, text in reference.items():
                    Path(tmp, path).write_text(text, encoding="utf8")
                good = subprocess.run([sys.executable, "-B", "-"], input=hidden, cwd=tmp,
                                      capture_output=True, text=True, timeout=10)
                self.assertEqual(good.returncode, 0, good.stderr)
                subprocess.run([sys.executable, "-B", "-m", "unittest", "discover"], cwd=tmp,
                               check=True, capture_output=True, timeout=10)

    def test_prepare_layout_and_report_math(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp, "trial")
            settings = dict(model="fake", effort="fixed", budgetSeconds=300, cache="cold")
            self.assertEqual(ev.prepare(root, settings), 80)
            with self.assertRaises(FileExistsError):
                ev.prepare(root, settings)
            schedule, measures, blind = _fill(root)
            self.assertEqual(schedule["verify"], ev.VERIFY)
            self.assertNotEqual([r["id"] for r in blind], [t["id"] for t in schedule["trials"]])
            self.assertEqual({r["id"] for r in blind}, {t["id"] for t in schedule["trials"]})
            self.assertNotIn("arm", blind[0])
            self.assertEqual(sum(1 for _ in (root / "cases").iterdir()), 10)
            self.assertTrue((root / "plans" / "verifypolicy-bounds" / "drove_verify_policy.json").is_file())
            self.assertFalse((root / "plans" / "verifypolicy-bounds" / "solo.json").exists())
            plan = json.loads((root / "plans" / "verifypolicy-bounds" / "drove_verify_policy.json").read_text())
            local = {t["key"]: t.get("localVerify") for t in plan["tasks"]}
            self.assertEqual(local["mod_a"], "python3 -m unittest test_mod_a")
            self.assertEqual(local["mod_b"], "python3 -m unittest test_mod_b")
            review = json.loads((root / "plans" / "review-race" / "drove_hybrid_review.json").read_text())
            self.assertEqual(review["tasks"][-1]["kind"], "review")
            key, brief, sources, hidden, _ = next(ev.cases())
            base = ev.fingerprint([sources, brief, hidden, ev.VERIFY, settings])
            self.assertEqual(next(t["baseline"] for t in schedule["trials"] if t["case"] == key), base)
            ev.dump(root / "measurements.json", measures)
            ev.dump(root / "blind.json", blind)
            report = ev.report(root)
            self.assertEqual(report["stopExpansion"], [])
            self.assertEqual(report["verifyRunsVsDefault"], {"defaultMedian": 4, "policyMedian": 2, "reduction": 2})
            self.assertEqual(len(report["byCategory"]), 5)
            for name, arm in report["arms"].items():
                self.assertEqual(arm["n"], 20, name)
                self.assertEqual(arm["accepted"], 1)
                self.assertEqual(arm["firstPass"], 1)
                self.assertEqual(arm["costCoverage"], 1)
                self.assertEqual(arm["warmReuseRate"], 0.5)
                self.assertEqual(arm["failed"], [])
                self.assertEqual(report["byCategory"]["parallel"][name]["n"], 4)
            measures[0]["coordinatorUsd"] = None
            measures[1]["firstPass"] = False
            blind[0]["dataLoss"] = True
            ev.dump(root / "measurements.json", measures)
            ev.dump(root / "blind.json", blind)
            report = ev.report(root)
            self.assertEqual(report["stopExpansion"], [blind[0]["id"]])
            owner = next(t["arm"] for t in schedule["trials"] if t["id"] == measures[0]["id"])
            self.assertEqual(report["arms"][owner]["costCoverage"], 19 / 20)
            starter = next(t["arm"] for t in schedule["trials"] if t["id"] == measures[1]["id"])
            lost = next(t["arm"] for t in schedule["trials"] if t["id"] == blind[0]["id"])
            self.assertLess(report["arms"][starter]["firstPass"], 1)
            self.assertLess(report["arms"][lost]["accepted"], 1)
            self.assertEqual(report["arms"]["drove_default"]["warmReuseRate"], 0.5)

    def test_report_rejects_bad_trials(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp, "trial")
            settings = dict(model="fake", effort="fixed", budgetSeconds=300, cache="cold")
            with self.assertRaises(ValueError):
                ev.prepare(root, dict(settings, model=""), repeats=2)
            self.assertEqual(ev.prepare(root, settings), 80)
            with self.assertRaisesRegex(ValueError, "incomplete"):
                ev.report(root)
            _, measures, blind = _fill(root)
            ev.dump(root / "measurements.json", measures)
            ev.dump(root / "blind.json", blind)
            self.assertIn("arms", ev.report(root))
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp, "trial")
            settings = dict(model="fake", effort="fixed", budgetSeconds=300, cache="cold")
            ev.prepare(root, settings)
            schedule, measures, blind = _fill(root)
            files = {"schedule.json": schedule, "measurements.json": measures, "blind.json": blind}
            for name, obj in files.items():
                ev.dump(root / name, obj)

            def rejects(mutate, pattern):
                edited = json.loads(json.dumps(files))
                mutate(edited)
                for name, obj in edited.items():
                    ev.dump(root / name, obj)
                with self.assertRaisesRegex(ValueError, pattern):
                    ev.report(root)

            rejects(lambda e: e["measurements.json"].append(e["measurements.json"][0]), "duplicate")
            rejects(lambda e: e["measurements.json"][0].__setitem__("baseline", "other"), "baseline")
            rejects(lambda e: e["blind.json"][0].__setitem__("hiddenPassed", None), "incomplete")
            rejects(lambda e: e["measurements.json"][0].__setitem__("elapsedMs", -1), "invalid elapsedMs")
            rejects(lambda e: e["measurements.json"][0].__setitem__("elapsedMs", float("nan")), "invalid elapsedMs")
            rejects(lambda e: e["measurements.json"][0].__setitem__("warmReuses", float("inf")), "invalid warmReuses")

            def unbalance(edited):
                a, b = edited["schedule.json"]["trials"][:2]
                b.update(case=a["case"], repeat=a["repeat"], arm=a["arm"], brief=a["brief"], baseline=a["baseline"])
                for row in edited["measurements.json"]:
                    if row["id"] == b["id"]:
                        row["baseline"] = a["baseline"]
                for row in edited["blind.json"]:
                    if row["id"] == b["id"]:
                        row.update(case=a["case"], brief=a["brief"])

            rejects(unbalance, "unbalanced")

    def test_cli_prepare_and_report(self):
        script = Path(__file__).resolve().parent / "qa" / "drove_eval.py"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp, "cli")
            proc = subprocess.run([sys.executable, str(script), "prepare", str(root), "--model", "fake",
                                   "--effort", "fixed", "--seconds", "300", "--cache", "cold"],
                                  check=True, capture_output=True, text=True, timeout=20)
            self.assertEqual(proc.stdout.strip(), "80")
            _, measures, blind = _fill(root)
            ev.dump(root / "measurements.json", measures)
            ev.dump(root / "blind.json", blind)
            reported = subprocess.run([sys.executable, str(script), "report", str(root)],
                                      check=True, capture_output=True, text=True, timeout=20)
            body = json.loads(reported.stdout)
            self.assertEqual(body["verifyRunsVsDefault"]["reduction"], 2)
            self.assertEqual(set(body["arms"]), set(ev.ARMS))
            self.assertTrue(math.isclose(body["arms"]["solo"]["warmReuseRate"], 0.5))
