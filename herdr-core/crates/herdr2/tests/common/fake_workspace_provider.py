#!/usr/bin/env python3
"""A non-Git workspace using content-addressed text snapshots for the v1 tests."""
from pathlib import Path
import hashlib
import json
import shutil
import sys

request = json.loads(sys.argv[1])
op = request["op"]
assert request["version"] == 1
with Path("calls").open("a") as log:
    print(op, file=log)
result = dict(version=1, op=op, ok=True)
wt = Path(request.get("worktree") or ".")
mode = Path("mode").read_text() if Path("mode").exists() else ""
source = Path("remote-note") if mode == "mapped" else wt / "note"
content = source.read_text() if source.exists() else ""
digest = lambda text: hashlib.sha256(text.encode()).hexdigest()
base = digest("")
current = digest(content)
files = [dict(path="doc/note", change="added")] if content else []
if op == "capabilities":
    caps = ("preflight prepare snapshot diff live status verify merge preview-rollback rollback release").split()
    if mode in ("v2", "v2-partial"):
        caps += ["inspect-release", "save-recovery", "release-if-unchanged"]
    result["capabilities"] = caps
    if mode == "incomplete":
        result["capabilities"].remove("merge")
    elif mode == "incompatible":
        result["version"] = 2
elif op == "preflight":
    if mode == "preflight_fail":
        result.update(ok=False, error="in_progress_op", fix_hint="finish the active operation in the workspace, then retry")
        print(json.dumps(result))
        sys.exit(1)
elif op == "prepare":
    wt.mkdir()
    if mode == "mapped":
        result["pathRoots"] = {"/remote/project/doc": "doc"}
        (wt / "note").symlink_to(source.resolve())
        (wt / "config").write_text("prepared")
        (wt / "guide").symlink_to(Path.cwd() / "guide")
    result["workerHint"] = "Edit note in this directory."
    result["reviewHint"] = f"Read the isolated note under {wt} for this review."
elif op == "status":
    result.update(treeSha=current, changedFiles=[f["path"] for f in files],
                  fileHashes={"doc/note": current} if files else {}, patch="", truncated=False)
elif op == "snapshot":
    Path(current).write_text(content)
    result.update(id=current, tree=current, target="main", files=files,
                  repos={"doc": dict(base=base, tree=current, commit=current)})
elif op in ("diff", "live"):
    text = Path(request["id"]).read_text() if op == "diff" else content
    files = [dict(path="doc/note", change="added")]
    patch = "diff --git a/doc/note b/doc/note\n--- /dev/null\n+++ b/doc/note\n@@ -0,0 +1 @@\n+" + text
    if op == "diff" and request.get("from"):
        # Manifest-to-manifest delta (previous pinned id -> current pinned id), including
        # modifications and deletions, so coordinator incremental reads can be exercised.
        prev = Path(request["from"]).read_text()
        if text == prev:
            files, patch = [], ""
        elif not prev:
            files = [dict(path="doc/note", change="added")]
        elif not text:
            files = [dict(path="doc/note", change="deleted")]
            patch = "diff --git a/doc/note b/doc/note\n--- a/doc/note\n+++ /dev/null\n@@ -1 +0,0 @@\n-" + prev
        else:
            files = [dict(path="doc/note", change="modified")]
            patch = ("diff --git a/doc/note b/doc/note\n--- a/doc/note\n+++ b/doc/note\n@@ -1 +1 @@\n-"
                     + prev + "+" + text)
    if request.get("path") and mode != "ignore-filter":
        # Literal display-only filter: keep only exact path matches.
        keep = [f for f in files if f["path"] == request["path"]]
        patch = patch if len(keep) == len(files) else ""
        files = keep
    if mode == "truncate-diff" or (mode == "truncate-from-diff" and op == "diff" and request.get("from")):
        result.update(patch="", files=[], truncated=True)
    else:
        result.update(patch=patch, files=files, truncated=False)
elif op in ("merge", "verify"):
    assert current == request["id"]
    if op == "merge":
        Path("published").write_text(Path(current).read_text())
elif op == "rollback":
    Path("published").unlink()
    result.update(receipt=base, landed={"doc": dict(before=request["id"], after=base)})
elif op == "inspect-release":
    extra = [dict(path=p.name, reason="uncovered_provider_file") for p in sorted(wt.iterdir()) if p.name != "note"]
    clean = (current == request.get("id")) and not extra
    result.update(clean=clean, fingerprint=current, uncovered=extra)
elif op == "save-recovery":
    extra = [dict(path=p.name, reason="uncovered_provider_file") for p in sorted(wt.iterdir()) if p.name != "note"]
    rec_path = Path(f"recovery-{current[:12]}")
    rec_path.write_text(content)
    result.update(complete=(not extra), reference=f"provider-recovery/{current[:12]}", fingerprint=current, uncovered=extra)
elif op == "release-if-unchanged":
    assert wt.is_absolute() and wt.parent != Path.cwd() and wt.is_dir()
    if request.get("expectedFingerprint") != current:
        result.update(released=False, failedRepos=[], reason="fingerprint mismatch")
    elif mode == "v2-partial" and not Path("partial-done").exists():
        Path("partial-done").write_text("1")
        result.update(released=False, failedRepos=["doc-b"], reason="simulated transient repo lock")
    else:
        shutil.rmtree(wt)
        result.update(released=True, failedRepos=[])
elif op == "release":
    assert wt.is_absolute() and wt.parent != Path.cwd() and wt.is_dir()
    shutil.rmtree(wt)
else:
    assert op == "preview-rollback"
print(json.dumps(result))
