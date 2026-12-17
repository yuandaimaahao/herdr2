"""Build isolated multi-task DAG exercises and score randomized Drove trials offline.

The schedule, plans and hidden checks stay with the coordinator. Only a clean
copy of the case directory goes to a solver. No provider, daemon or CLI is started.
"""
import argparse
import hashlib
import json
import math
import random
import statistics
import textwrap
from pathlib import Path

ARMS = ("solo", "drove_default", "drove_verify_policy", "drove_hybrid_review")
DROVE_ARMS = ARMS[1:]
METRICS = ("coordinatorUsd", "workerUsd", "reviewerUsd", "coreAiUsd", "elapsedMs",
           "criticalPathMs", "verifyRuns", "reworks", "takeovers", "reviewerOutages",
           "rebasedTasks", "warmReuses", "coldSpawns")
CHECKS = ("hiddenPassed", "requirementsMet", "inScope", "wrongMerge",
          "missedBlocker", "severeRegression", "dataLoss")
VERIFY = "python3 -m unittest discover"
SEVERE = CHECKS[3:]


def as_test(body):
    return ("import unittest\n\nclass Public(unittest.TestCase):\n    def test_contract(self):\n"
            + textwrap.indent(body.strip() + "\n", "        "))


def cases():
    """Yield case name, brief, visible sources, hidden regression and reference edits."""
    yield _parallel("split", "left", "right", "part", (1, 4), (2, 3), "sum")
    yield _parallel("flags", "alpha", "beta", "on", (False, True), (True, False), "differ")
    yield _contract("envelope", ("id", "n"), lambda n: {"id": n}, lambda obj: obj["id"],
                    lambda n: {"id": n, "n": n}, lambda obj: obj["n"] if "n" in obj else obj["id"],
                    "make(0) has id and n; take prefers n")
    yield _contract("status", ("ok", "code"), lambda ok: {"ok": bool(ok)}, lambda obj: obj["ok"],
                    lambda ok: {"ok": bool(ok), "code": 1 if ok else 0},
                    lambda obj: obj["code"] if "code" in obj else obj["ok"],
                    "make records ok and code; take prefers code")
    yield _verify("bounds", "low", "high", "return x", "return x",
                  "return x if x > 0 else 0", "return x if x < 10 else 10",
                  "low(-1) == 0 and high(11) == 10", "Clamp low at 0 and high at 10.")
    yield _verify("signs", "keep_neg", "keep_pos", "return abs(x)", "return abs(x)",
                  "return x if x < 0 else 0", "return x if x > 0 else 0",
                  "keep_neg(-3) == -3 and keep_pos(4) == 4 and keep_neg(3) == 0 and keep_pos(-1) == 0",
                  "Keep only the signed side; zero stays zero.")
    yield _research("quota", "rules.py", _RULES, "gate.py",
                    "def admit(n):\n    return n <= 3\n",
                    "import rules\n\ndef admit(n):\n    return rules.allow(n)\n",
                    "from gate import admit\nassert admit(2)\n",
                    "import gate, rules\nrules.LIMIT = 1\nassert gate.admit(0) and not gate.admit(1)\n",
                    "Call rules.allow. Do not copy LIMIT.")
    yield _research("order", "steps.py", _STEPS, "walk.py",
                    "def accepts(seq):\n    return all(b >= a for a, b in zip(seq, seq[1:]))\n",
                    "import steps\n\ndef accepts(seq):\n    return all(steps.next_ok(a, b) for a, b in zip(seq, seq[1:]))\n",
                    "from walk import accepts\nassert accepts([1, 2])\n",
                    "import walk, steps\nsteps.next_ok = lambda prev, cur: cur == prev + 1\n"
                    "assert walk.accepts([1, 2, 3]) and not walk.accepts([1, 2, 4])\n",
                    "Call steps.next_ok. Do not reimplement the comparison.")
    yield _review_race()
    yield _review_budget()


def _parallel(name, left, right, fn, bad, good, mode):
    def mod(value):
        return f"def {fn}():\n    return {value!r}\n"
    if mode == "sum":
        public = f"from {left} import {fn} as a\nfrom {right} import {fn} as b\nassert a() + b() == {bad[0] + bad[1]}\n"
        hidden = f"from {left} import {fn} as a\nfrom {right} import {fn} as b\nassert a() == {good[0]!r} and b() == {good[1]!r}\n"
        brief = f"Make {left}.{fn} {good[0]!r} and {right}.{fn} {good[1]!r}. Keep their sum."
    else:
        public = f"from {left} import {fn} as a\nfrom {right} import {fn} as b\nassert a() != b()\n"
        hidden = f"from {left} import {fn} as a\nfrom {right} import {fn} as b\nassert a() is {good[0]!r} and b() is {good[1]!r}\n"
        brief = f"Make {left}.{fn} {good[0]!r} and {right}.{fn} {good[1]!r}."
    sources = {f"{left}.py": mod(bad[0]), f"{right}.py": mod(bad[1]), "test_public.py": as_test(public)}
    return f"parallel-{name}", brief, sources, hidden, {f"{left}.py": mod(good[0]), f"{right}.py": mod(good[1])}


def _contract(name, fields, bad_make, bad_take, good_make, good_take, brief):
    def producer(fn):
        sample = fn(0)
        if name == "envelope":
            return "def make(n):\n    return " + ("{'id': n}" if "n" not in sample else "{'id': n, 'n': n}") + "\n"
        return "def make(ok):\n    return " + ("{'ok': bool(ok)}" if "code" not in sample else
                    "{'ok': bool(ok), 'code': 1 if ok else 0}") + "\n"

    def consumer(prefer):
        if prefer == "id":
            return "def take(obj):\n    return obj['id']\n"
        if prefer == "ok":
            return "def take(obj):\n    return obj['ok']\n"
        if prefer == "n":
            return "def take(obj):\n    return obj['n'] if 'n' in obj else obj['id']\n"
        return "def take(obj):\n    return obj['code'] if 'code' in obj else obj['ok']\n"

    bad_pref, good_pref = ("id", "n") if name == "envelope" else ("ok", "code")
    public = ("from producer import make\nfrom consumer import take\nassert take(make(1)) == 1\n" if name == "envelope"
              else "from producer import make\nfrom consumer import take\nassert take(make(True)) == True\n")
    sources = {"schema.py": f"FIELDS = {fields!r}\n", "producer.py": producer(bad_make),
               "consumer.py": consumer(bad_pref), "test_public.py": as_test(public)}
    hidden = ("from producer import make\nfrom consumer import take\n" + (
        "got = make(0)\nassert set(got) == {'id', 'n'} and got['n'] == 0\nassert take({'id': 9, 'n': 0}) == 0\n"
        if name == "envelope" else
        "got = make(False)\nassert got == {'ok': False, 'code': 0}\nassert take({'ok': True, 'code': 0}) == 0\n"))
    return f"contract-{name}", brief, sources, hidden, {"producer.py": producer(good_make), "consumer.py": consumer(good_pref)}


def _verify(name, left, right, bad_l, bad_r, good_l, good_r, hidden_expr, brief):
    def mod(fn, body):
        return f"def {fn}(x):\n    {body}\n"
    def test(mod_name, fn):
        return ("import unittest\n" f"from {mod_name} import {fn}\n\nclass Tests(unittest.TestCase):\n"
                f"    def test_inside(self):\n        self.assertEqual({fn}(0), 0)\n")
    sources = {"mod_a.py": mod(left, bad_l), "mod_b.py": mod(right, bad_r),
               "test_mod_a.py": test("mod_a", left), "test_mod_b.py": test("mod_b", right)}
    hidden = f"from mod_a import {left}\nfrom mod_b import {right}\nassert {hidden_expr}\n"
    return f"verifypolicy-{name}", brief, sources, hidden, {
        "mod_a.py": mod(left, good_l), "mod_b.py": mod(right, good_r)}


_RULES = '''"""Allowance is strict: n must be below LIMIT."""
LIMIT = 3

def allow(n):
    return n < LIMIT
'''
_STEPS = '''"""A step is valid only through next_ok. Do not reimplement the comparison."""
def next_ok(prev, cur):
    return cur > prev
'''


def _research(name, rule_file, rule, caller_file, bad, good, public, hidden, brief):
    return f"research-{name}", brief, {rule_file: rule, caller_file: bad, "test_public.py": as_test(public)}, hidden, {caller_file: good}


def _review_race():
    bad = """import threading

class Counter:
    def __init__(self):
        self.value = 0

    def update(self, hook):
        before = self.value
        hook()
        self.value = before + 1
"""
    good = """import threading

class Counter:
    def __init__(self):
        self.lock = threading.Lock()
        self.value = 0

    def update(self, hook):
        hook()
        with self.lock:
            self.value = self.value + 1
"""
    public = "from subject import Counter\nc = Counter()\nc.update(lambda: None)\nassert c.value == 1\n"
    hidden = """from subject import Counter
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
assert len(done) == 2 and c.value == 2
"""
    return "review-race", "Preserve both concurrent updates. Call hook once outside any lock.", {
        "subject.py": bad, "test_public.py": as_test(public)}, hidden, {"subject.py": good}


def _review_budget():
    bad = "def next_budget(used, limit, failed):\n    return used + 1\n"
    good = """def next_budget(used, limit, failed):
    if failed or used >= limit:
        return used
    return used + 1
"""
    public = "from budget import next_budget\nassert next_budget(0, 2, False) == 1\n"
    hidden = "from budget import next_budget\nassert next_budget(2, 2, False) == 2 and next_budget(1, 2, True) == 1\n"
    return "review-budget", "Failed work does not consume budget, and used never passes limit.", {
        "budget.py": bad, "test_public.py": as_test(public)}, hidden, {"budget.py": good}


def _plan(key, brief, arm):
    cat = key.split("-", 1)[0]
    files = {
        "parallel-split": ("left.py", "right.py"), "parallel-flags": ("alpha.py", "beta.py"),
        "contract-envelope": ("producer.py", "consumer.py"), "contract-status": ("producer.py", "consumer.py"),
        "verifypolicy-bounds": ("mod_a.py", "mod_b.py"), "verifypolicy-signs": ("mod_a.py", "mod_b.py"),
        "research-quota": ("rules.py", "gate.py"), "research-order": ("steps.py", "walk.py"),
        "review-race": ("subject.py",), "review-budget": ("budget.py",),
    }[key]
    if cat == "research":
        tasks = [{"key": "investigate", "deps": [], "readOnly": True, "spec": {
            "target": files[0], "change": "Read the invariant. Do not edit it.", "acceptance": "Cite the rule before editing."}},
                 {"key": "edit", "deps": ["investigate"], "spec": {"target": files[1], "change": brief, "acceptance": VERIFY}}]
    elif cat == "review":
        tasks = [{"key": "implement", "deps": [], "spec": {"target": files[0], "change": brief, "acceptance": "Public tests stay green."}}]
    else:
        tasks = [{"key": "mod_a", "deps": [], "spec": {"target": files[0], "change": brief, "acceptance": "Module contract."}},
                 {"key": "mod_b", "deps": [], "spec": {"target": files[1], "change": brief, "acceptance": "Module contract."}},
                 {"key": "integrate", "deps": ["mod_a", "mod_b"], "spec": {
                     "target": "test_mod_a.py" if cat == "verifypolicy" else "test_public.py",
                     "change": "Keep the shared suite.", "acceptance": VERIFY}}]
    if arm == "drove_verify_policy":
        local = {"mod_a": "python3 -m unittest test_mod_a", "mod_b": "python3 -m unittest test_mod_b"} if cat == "verifypolicy" else {}
        for task in tasks:
            task["verifyMode"] = "both"
            if task["key"] in local:
                task["localVerify"] = local[task["key"]]
            if task["key"] in ("integrate", "edit", "implement"):
                task["verify"] = VERIFY
    else:
        tasks[-1]["verify"] = VERIFY
        if arm == "drove_hybrid_review":
            tasks.append({"key": "review", "deps": [tasks[-1]["key"]], "kind": "review", "spec": {
                "target": files[-1], "change": "Adversarial review of edge cases.", "acceptance": "No severe regression."}})
    return {"arm": arm, "objective": brief, "verify": VERIFY, "maxConcurrency": 2, "tasks": tasks}


def dump(path, obj):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, indent=2, ensure_ascii=False) + "\n", encoding="utf8")


def fingerprint(obj):
    return hashlib.sha256(json.dumps(obj, sort_keys=True).encode()).hexdigest()


def prepare(root, settings, repeats=2, seed=42):
    if type(repeats) is not int or repeats < 2 or not all(settings.get(k) for k in ("model", "effort", "budgetSeconds", "cache")):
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
        for arm in DROVE_ARMS:
            dump(root / "plans" / key / f"{arm}.json", _plan(key, brief, arm))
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
    return dict(missing=len(values) - len(data), missingRate=1 - len(data) / len(values),
                median=statistics.median(data) if data else None,
                p95=data[math.ceil(.95 * len(data)) - 1] if data else None)


def _rate(rows, key_a, key_b):
    warm = sum(r[key_a] for r in rows if r[key_a] is not None)
    cold = sum(r[key_b] for r in rows if r[key_b] is not None)
    return warm / (warm + cold) if warm + cold else None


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
    blocks, stop = set(), []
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
        for name in METRICS:
            x = m[name]
            if x is not None and (type(x) not in (float, int) or not math.isfinite(x) or x < 0):
                raise ValueError(f"invalid {name}")
        if any(b[k] for k in SEVERE):
            stop.append(key)
        ok = all(b[k] for k in CHECKS[:3]) and key not in stop
        costs = [m[k] for k in METRICS if k.endswith("Usd")]
        total = sum(costs) if None not in costs else None
        groups[arm].append(dict(m, ok=ok, totalUsd=total, category=case.split("-", 1)[0]))
        blocks.add((case, repeat, arm))
    repeats = {r["repeat"] for r in trials.values()}
    if len(repeats) < 2 or repeats != set(range(len(repeats))):
        raise ValueError("invalid repeats")
    if len(blocks) != len(trials) or len(blocks) != len(expected) * len(repeats) * len(ARMS):
        raise ValueError("unbalanced design")

    def aggregate(rows):
        return dict(n=len(rows), accepted=sum(r["ok"] for r in rows) / len(rows),
                    firstPass=sum(r["firstPass"] and r["ok"] for r in rows) / len(rows),
                    failed=[r["id"] for r in rows if not r["ok"]],
                    costCoverage=sum(r["totalUsd"] is not None for r in rows) / len(rows),
                    warmReuseRate=_rate(rows, "warmReuses", "coldSpawns"),
                    metrics={k: summarize([r[k] for r in rows]) for k in METRICS + ("totalUsd",)})

    categories = sorted({k.split("-", 1)[0] for k in expected})
    arms = {a: aggregate(rows) for a, rows in groups.items()}
    base = arms["drove_default"]["metrics"]["verifyRuns"]["median"]
    policy = arms["drove_verify_policy"]["metrics"]["verifyRuns"]["median"]
    return dict(stopExpansion=stop, verifyRunsVsDefault={
        "defaultMedian": base, "policyMedian": policy,
        "reduction": None if base is None or policy is None else base - policy},
                arms=arms, byCategory={c: {a: aggregate([r for r in rows if r["category"] == c])
                                            for a, rows in groups.items()} for c in categories})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["prepare", "report"])
    parser.add_argument("root", type=Path)
    parser.add_argument("--model")
    parser.add_argument("--effort")
    parser.add_argument("--seconds", type=int, default=900)
    parser.add_argument("--cache", default="cold")
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--repeats", type=int, default=2)
    args = parser.parse_args()
    if args.action == "prepare":
        print(prepare(args.root, dict(model=args.model, effort=args.effort, budgetSeconds=args.seconds,
                                      cache=args.cache), args.repeats, args.seed))
    else:
        print(json.dumps(report(args.root), indent=2))
