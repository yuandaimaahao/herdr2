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
source = wt / "note"
content = source.read_text() if source.exists() else ""
digest = lambda text: hashlib.sha256(text.encode()).hexdigest()
base = digest("")
current = digest(content)
files = [dict(path="doc/note", change="added")] if content else []
mode = Path("mode").read_text() if Path("mode").exists() else ""
if op == "capabilities":
    result["capabilities"] = ("preflight prepare snapshot diff live status verify merge preview-rollback rollback release").split()
    if mode == "incomplete":
        result["capabilities"].remove("merge")
    elif mode == "incompatible":
        result["version"] = 2
elif op == "preflight":
    pass
elif op == "prepare":
    wt.mkdir()
    result["workerHint"] = "Edit note in this directory."
elif op == "status":
    result.update(treeSha=current, changedFiles=[f["path"] for f in files],
                  fileHashes={"doc/note": current} if files else {}, patch="", truncated=False)
elif op == "snapshot":
    Path(current).write_text(content)
    result.update(id=current, tree=current, target="main", files=files,
                  repos={"doc": dict(base=base, tree=current, commit=current)})
elif op in ("diff", "live"):
    text = Path(request["id"]).read_text() if op == "diff" else content
    result.update(patch="diff --git a/doc/note b/doc/note\n--- /dev/null\n+++ b/doc/note\n@@ -0,0 +1 @@\n+" + text,
                  files=[dict(path="doc/note", change="added")], truncated=False)
elif op in ("merge", "verify"):
    assert current == request["id"]
    if op == "merge":
        Path("published").write_text(Path(current).read_text())
elif op == "rollback":
    Path("published").unlink()
    result.update(receipt=base, landed={"doc": dict(before=request["id"], after=base)})
elif op == "release":
    assert wt.is_absolute() and wt.parent != Path.cwd() and wt.is_dir()
    shutil.rmtree(wt)
else:
    assert op == "preview-rollback"
print(json.dumps(result))
