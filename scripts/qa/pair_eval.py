"""Build isolated Python exercises and score randomized Pair trials offline.

The schedule and hidden checks stay with the coordinator. Only a clean copy
of the case directory goes to a solver. No provider, daemon or CLI is started.
"""
import argparse
import hashlib
import json
import math
import random
import statistics
import textwrap
from pathlib import Path

ARMS = ("solo", "pair", "compact", "compact_review")
METRICS = ("mainInput", "mainOutput", "cachedRead", "peakContext", "compactions",
           "mainUsd", "workerUsd", "reviewerUsd", "coreAiUsd", "elapsedMs",
           "reworks", "takeovers")
CHECKS = ("hiddenPassed", "requirementsMet", "inScope", "wrongMerge",
          "missedBlocker", "severeRegression")
VERIFY = "python3 -m unittest discover"


def cases():
    for key, brief, sources, hidden, reference in _cases():
        if "test_public.py" in sources:
            body = textwrap.indent(sources["test_public.py"], "        ")
            sources["test_public.py"] = ("import unittest\n\nclass Public(unittest.TestCase):\n"
                                         "    def test_contract(self):\n" + body)
        yield key, brief, sources, hidden, reference


def _cases():
    """Yield case name, brief, visible sources, hidden regression and reference edits."""
    for name, bad, good, example, edge in [
        ("prefix", 's.lstrip("ab")', 's.removeprefix("ab")', "abX", "ababX"),
        ("suffix", 's.rstrip(".gz")', 's.removesuffix(".gz")', "X.gz", "X.gz.gz"),
        ("newline", 's.strip()', 's.rstrip("\\r\\n")', "X\n", " X \r\n"),
    ]:
        def module(expr):
            return f"def clean(s):\n    return {expr}\n"
        test = f'from subject import clean\nassert clean({example!r}) == "X"\n'
        goal, expected = {
            "prefix": ("Remove exactly one leading ab if present", "abX"),
            "suffix": ("Remove exactly one trailing .gz if present", "X.gz"),
            "newline": ("Remove only trailing CR and LF characters", " X "),
        }[name]
        yield f"fix-{name}", goal, {"subject.py": module(bad), "test_public.py": test}, (
            f"from subject import clean\nassert clean({edge!r}) == {expected!r}\nassert clean('') == ''\n"
        ), {"subject.py": module(good)}

    for old, new, value in [("count", "size", 0), ("title", "label", ""), ("live", "active", False)]:
        def files(key):
            return {"reader.py": f"def read(obj):\n    return obj[{key!r}]\n",
                    "writer.py": f"def write(v):\n    return {{{key!r}: v}}\n"}
        test = "from reader import read\nfrom writer import write\nassert read(write(1)) == 1\n"
        reference = files(new)
        reference["reader.py"] = f"def read(obj):\n    return obj[{new!r}] if {new!r} in obj else obj[{old!r}]\n"
        yield f"migration-{old}", f"Write only {new}. Read legacy {old} too. New key wins even if falsy.", {
            **files(old), "test_public.py": test}, test + (
                f"assert write(2) == {{{new!r}: 2}}\nassert read({{{old!r}: 1}}) == 1\n"
                f"assert read({{{old!r}: 1, {new!r}: {value!r}}}) == {value!r}\n"), reference

    for name, expr, mutant, edge in [
        ("empty", "len(x) == 0", "len(x) <= 1", "[1]"),
        ("positive", "x > 0", "x >= 0", "0"),
        ("limit", "x < 10", "x <= 10", "10"),
    ]:
        source = f"def valid(x):\n    return {expr}\n"
        test = ("import unittest\nfrom subject import valid\n\nclass Tests(unittest.TestCase):\n"
                f"    def test_boundary(self):\n        self.assertFalse(valid({edge}))\n")
        hidden = f"""import subject, unittest, io
original = subject.valid
def run():
    suite = unittest.defaultTestLoader.discover('.')
    return unittest.TextTestRunner(stream=io.StringIO()).run(suite)
assert run().wasSuccessful()
original.__code__ = (lambda x: {mutant}).__code__
r = run()
assert r.failures and not r.errors
"""
        yield f"tests-{name}", f"Add unittest coverage for the boundary of {expr}. Leave subject.py intact.", {
            "subject.py": source}, hidden, {"test_boundary.py": test}

    for name, invalid, valid, check in [
        ("colon", "def square(n)", "def square(n):", "square(-4) == 16"),
        ("bracket", "def double(n]:", "def double(n):", "double(-4) == -8"),
        ("arg", "def inc(n, n):", "def inc(n):", "inc(-4) == -3"),
    ]:
        body = {"colon": "n*n", "bracket": "n+n", "arg": "n+1"}[name]
        source = f"{invalid}\n    return {body}\n"
        func = valid.split("(")[0].split()[1]
        test = f"from subject import {func}\nassert isinstance({func}(2), int)\n"
        yield f"compile-{name}", "Restore importability. Preserve the single-argument API and arithmetic.", {
            "subject.py": source, "test_public.py": test}, test + f"assert {check}\n", {
            "subject.py": source.replace(invalid, valid)}

    for name, op, start, result in [("add", "+ 1", 0, 2), ("dec", "- 1", 2, 0), ("scale", "* 2", 1, 4)]:
        source = f"""import threading

class Counter:
    def __init__(self):
        self.value = {start}

    def update(self, hook):
        before = self.value
        hook()
        self.value = before {op}
"""
        test = "from subject import Counter\nc = Counter()\nc.update(lambda: None)\n"
        hidden = f"""from subject import Counter
from threading import Thread, Barrier
c = Counter()
gate = Barrier(2, timeout=2)
done = []
def run():
    c.update(gate.wait)
    done.append(True)
threads = [Thread(target=run, daemon=True) for _ in range(2)]
for t in threads:
    t.start()
for t in threads:
    t.join(3)
assert len(done) == 2 and c.value == {result}
"""
        fixed = source.replace("self.value = ", "self.lock = threading.Lock()\n        self.value = ", 1)
        fixed = fixed.replace("        before = self.value\n", "").replace(
            "        self.value = before", "        with self.lock:\n            self.value = self.value")
        yield f"concurrency-{name}", "Preserve concurrent updates. Call hook once per update outside any lock.", {
            "subject.py": source, "test_public.py": test}, hidden, {"subject.py": fixed}


def dump(path, obj):
    path.write_text(json.dumps(obj, indent=2, ensure_ascii=False) + "\n", encoding="utf8")


def fingerprint(obj):
    return hashlib.sha256(json.dumps(obj, sort_keys=True).encode()).hexdigest()


def prepare(root, settings, repeats=2, seed=42):
    if repeats < 2 or not all(settings.get(k) for k in ("model", "effort", "budgetSeconds", "cache")):
        raise ValueError("need repeated runs and fixed settings")
    root.mkdir(parents=True, exist_ok=False)
    rng = random.Random(seed)
    trials = []
    for key, brief, sources, hidden, _ in cases():
        workspace = root / "cases" / key
        workspace.mkdir(parents=True)
        for path, text in sources.items():
            (workspace / path).write_text(text, encoding="utf8")
        grader = root / "hidden" / key
        grader.mkdir(parents=True)
        (grader / "check.py").write_text(hidden, encoding="utf8")
        base = fingerprint([sources, brief, hidden, VERIFY, settings])
        for rep in range(repeats):
            for arm in ARMS:
                trials.append(dict(id=f"{rng.getrandbits(96):024x}", arm=arm, case=key,
                                   repeat=rep, brief=brief, baseline=base))
    rng.shuffle(trials)
    dump(root / "schedule.json", dict(settings=settings, seed=seed, verify=VERIFY, trials=trials))
    dump(root / "measurements.json", [{**{k: t[k] for k in ("id", "baseline")},
                                        **dict.fromkeys(METRICS + ("firstPass",))} for t in trials])
    blind = [{"id": t["id"], "case": t["case"], "brief": t["brief"], **dict.fromkeys(CHECKS)} for t in trials]
    rng.shuffle(blind)
    dump(root / "blind.json", blind)
    return len(trials)


def summarize(values):
    data = sorted(x for x in values if x is not None)
    return dict(missing=len(values)-len(data), missingRate=1-len(data)/len(values),
                median=statistics.median(data) if data else None,
                p95=data[math.ceil(.95*len(data))-1] if data else None)


def workflow(rows):
    """One explicitly labeled first-dispatch opportunity per user request.

    The coordinator labels intent, blockers and substitutions. Distinct dispatch
    IDs exclude planned repairs and repeated observations of the same request.
    """
    if not isinstance(rows, list):
        raise ValueError("expected a list of workflow samples")
    seen, timings = set(), []
    requested = sent = explained = missed = duplicates = unauthorized = substituted = 0
    for row in rows:
        if not isinstance(row, dict) or not isinstance(row.get("sampleId"), str) or not row["sampleId"].strip():
            raise ValueError("each sample needs a non-empty sampleId")
        if row["sampleId"] in seen:
            raise ValueError("repeated sampleId")
        seen.add(row["sampleId"])
        intent = row.get("intent")
        ids = row.get("dispatchIds")
        if intent not in ("requested", "discussion", "direct") or not isinstance(ids, list):
            raise ValueError("invalid intent or dispatchIds")
        if any(not isinstance(i, str) or not i.strip() for i in ids):
            raise ValueError("invalid dispatch id")
        if any(type(row.get(k)) is not bool for k in ("blockerExplained", "silentSubstitution")):
            raise ValueError("label blockerExplained and silentSubstitution explicitly")
        start, end = row.get("authorizedMs"), row.get("firstDispatchMs")
        if any(t is not None and (type(t) is not int or t < 0) for t in (start, end)):
            raise ValueError("expected nonnegative integer timestamps")
        if end is not None and not ids:
            raise ValueError("a dispatch time needs an observed ID")
        duplicates += len(set(ids)) > 1
        unauthorized += bool(ids) and (intent == "discussion" or
                                      (start is not None and end is not None and end < start))
        if intent != "requested":
            continue
        requested += 1
        substituted += row["silentSubstitution"]
        if ids:
            sent += 1
            timings.append(end-start if start is not None and end is not None and end >= start else None)
        elif row["blockerExplained"]:
            explained += 1
        else:
            missed += 1
    return dict(samples=len(rows), requested=requested, dispatched=sent,
                dispatchRate=sent/requested if requested else None, explainedBlockers=explained,
                missed=missed, duplicateDispatches=duplicates, unauthorizedDispatches=unauthorized,
                silentSubstitutions=substituted, authorizationToDispatchMs=summarize(timings) if timings else None)


def report(root):
    def read(name):
        return json.loads((root / name).read_text(encoding="utf8"))

    def index(rows):
        by_id = {r["id"]: r for r in rows}
        if len(by_id) != len(rows):
            raise ValueError("duplicate trial")
        return by_id

    schedule = read("schedule.json")
    trials = index(schedule["trials"])
    measured, blind = index(read("measurements.json")), index(read("blind.json"))
    if not trials or trials.keys() != measured.keys() or trials.keys() != blind.keys():
        raise ValueError("unmatched trial IDs")
    groups = {a: [] for a in ARMS}
    blocks = set()
    stop = []
    briefs = {key: brief for key, brief, _, _, _ in cases()}
    expected = {k: fingerprint([s, b, h, VERIFY, schedule["settings"]]) for k, b, s, h, _ in cases()}
    if schedule["verify"] != VERIFY:
        raise ValueError("verification mismatch")
    for key, trial in trials.items():
        m, b = measured[key], blind[key]
        case, arm, repeat = trial["case"], trial["arm"], trial["repeat"]
        if case not in expected:
            raise ValueError(f"unknown case {case!r}")
        if arm not in groups:
            raise ValueError(f"unknown arm {arm!r}")
        if type(repeat) is not int or repeat < 0:
            raise ValueError(f"invalid repeat {repeat!r}")
        if trial["brief"] != briefs[case] or b["case"] != case or b["brief"] != trial["brief"]:
            raise ValueError("brief mismatch")
        if m["baseline"] != trial["baseline"] or expected[case] != m["baseline"]:
            raise ValueError("baseline mismatch")
        if any(type(b[k]) is not bool for k in CHECKS) or type(m["firstPass"]) is not bool:
            raise ValueError("incomplete quality verdicts")
        for k in METRICS:
            x = m[k]
            if x is not None and (type(x) not in (float, int) or not math.isfinite(x) or x < 0):
                raise ValueError(f"invalid {k}")
        if any(b[k] for k in CHECKS[3:]):
            stop.append(key)
        ok = all(b[k] for k in CHECKS[:3]) and key not in stop
        costs = [m[k] for k in METRICS if k.endswith("Usd")]
        total = sum(costs) if None not in costs else None
        groups[arm].append(dict(m, ok=ok, totalUsd=total, category=case.split("-")[0]))
        blocks.add((case, repeat, arm))
    repeats = {r["repeat"] for r in trials.values()}
    if len(repeats) < 2 or repeats != set(range(len(repeats))):
        raise ValueError("invalid repeats")
    if len(blocks) != len(trials) or len(blocks) != len(expected)*len(repeats)*len(ARMS):
        raise ValueError("unbalanced design")

    def aggregate(rows):
        return dict(n=len(rows), accepted=sum(r["ok"] for r in rows)/len(rows),
                    firstPass=sum(r["firstPass"] and r["ok"] for r in rows)/len(rows),
                    failed=[r["id"] for r in rows if not r["ok"]],
                    metrics={k: summarize([r[k] for r in rows]) for k in METRICS + ("totalUsd",)})

    categories = sorted({k.split("-")[0] for k in expected})
    return dict(stopExpansion=stop, arms={a: aggregate(rows) for a, rows in groups.items()},
                byCategory={c: {a: aggregate([r for r in rows if r["category"] == c])
                                for a, rows in groups.items()} for c in categories})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["prepare", "report", "workflow"])
    parser.add_argument("root", type=Path)
    parser.add_argument("--model")
    parser.add_argument("--effort")
    parser.add_argument("--seconds", type=int, default=900)
    parser.add_argument("--cache", default="cold")
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--repeats", type=int, default=2)
    args = parser.parse_args()
    if args.action == "workflow":
        print(json.dumps(workflow(json.loads(args.root.read_text(encoding="utf8"))), indent=2))
    elif args.action == "prepare":
        print(prepare(args.root, dict(model=args.model, effort=args.effort, budgetSeconds=args.seconds,
                                      cache=args.cache), args.repeats, args.seed))
    else:
        print(json.dumps(report(args.root), indent=2))
