#!/usr/bin/env python3
"""Programmable ACP v1 stdio agent test double for herdr2 integration tests."""

import json
import os
import queue
import re
import subprocess
import sys
import threading
import time

stdout_lock = threading.Lock()
cancel_event = threading.Event()
work_queue: queue.Queue = queue.Queue()
pending_lock = threading.Lock()
pending_replies: dict[str, tuple[threading.Event, dict]] = {}
next_rpc_id = 1000

client_caps: dict = {}
session_id: str = ""
was_loaded: bool = False
mcp_servers: list = []
system_prompt: str | None = None
current_model: str | None = None
current_mode: str | None = None
reasoning_effort: str = "high"
fast_mode: bool = False
last_cwd: str = ""
reject_load = "--reject-load" in sys.argv
no_load_cap = "--no-load-cap" in sys.argv
no_image_cap = "--no-image-cap" in sys.argv
reject_image = "--reject-image" in sys.argv
hang_init = "--hang-init" in sys.argv
emit_commands = "--emit-commands" in sys.argv

review_plan_path: str | None = None
for i, a in enumerate(sys.argv):
    if a == "--review-plan" and i + 1 < len(sys.argv):
        review_plan_path = sys.argv[i + 1]
review_plan_path = review_plan_path or os.environ.get("H2_FAKE_REVIEW_PLAN") or None
review_log_path: str | None = (review_plan_path + ".log") if review_plan_path else None
review_plan: list[dict] = []
if review_plan_path and os.path.isfile(review_plan_path):
    try:
        with open(review_plan_path, encoding="utf-8") as fh:
            review_plan = json.load(fh)
    except Exception:
        review_plan = []

TINY_PNG_B64 = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAAEUlEQVR4nGMUMgn7z8DAwAAACQ0BnfdmzRUAAAAASUVORK5CYII="


def send(obj: dict) -> None:
    line = json.dumps(obj, separators=(",", ":")) + "\n"
    with stdout_lock:
        sys.stdout.write(line)
        sys.stdout.flush()


def notify(method: str, params: dict) -> None:
    send({"jsonrpc": "2.0", "method": method, "params": params})


def reply_ok(rpc_id, result: dict) -> None:
    send({"jsonrpc": "2.0", "id": rpc_id, "result": result})


def reply_err(rpc_id, code: int, message: str) -> None:
    send({"jsonrpc": "2.0", "id": rpc_id, "error": {"code": code, "message": message}})


def call_client(method: str, params: dict, timeout: float = 30.0) -> dict:
    global next_rpc_id
    with pending_lock:
        next_rpc_id += 1
        cid = f"cli-{next_rpc_id}"
        ev = threading.Event()
        pending_replies[cid] = (ev, {})
    send({"jsonrpc": "2.0", "id": cid, "method": method, "params": params})
    if not ev.wait(timeout):
        raise TimeoutError(f"timed out waiting for client reply to {method}")
    with pending_lock:
        _, msg = pending_replies.pop(cid)
    if "error" in msg:
        raise RuntimeError(f"client error: {msg['error']}")
    return msg.get("result", {})


def emit_text(text: str) -> None:
    notify(
        "session/update",
        {
            "sessionId": session_id,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text},
            },
        },
    )


def request_permission(tool_id: str, title: str, kind: str) -> dict:
    notify(
        "session/update",
        {
            "sessionId": session_id,
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": tool_id,
                "title": title,
                "kind": kind,
                "status": "in_progress",
            },
        },
    )
    res = call_client(
        "session/request_permission",
        {
            "sessionId": session_id,
            "toolCall": {"toolCallId": tool_id, "title": title, "kind": kind},
            "options": [
                {"optionId": "allow-once", "name": "Allow once", "kind": "allow_once"},
                {"optionId": "allow-always", "name": "Allow always", "kind": "allow_always"},
                {"optionId": "reject-once", "name": "Reject once", "kind": "reject_once"},
            ],
        },
    )
    outcome = res.get("outcome", {})
    status = "completed" if outcome.get("outcome") == "selected" and str(outcome.get("optionId", "")).startswith("allow") else "failed"
    notify(
        "session/update",
        {
            "sessionId": session_id,
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": tool_id,
                "status": status,
            },
        },
    )
    return outcome


def call_mcp(tool_name: str, args: dict) -> str:
    want = "drove" if tool_name.startswith("drove_") else "herdr2"
    srv = next((s for s in mcp_servers if s.get("name") == want), None) or (mcp_servers[0] if mcp_servers else None)
    if not srv:
        raise RuntimeError(f"{want} MCP server not injected")
    env = os.environ.copy()
    for item in srv.get("env", []):
        env[item["name"]] = item["value"]
    proc = subprocess.Popen(
        [srv["command"], *srv.get("args", [])],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=env,
        text=True,
    )
    assert proc.stdin and proc.stdout
    try:
        proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}}) + "\n")
        proc.stdin.flush()
        proc.stdout.readline()
        proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool_name, "arguments": args}}) + "\n")
        proc.stdin.flush()
        line = proc.stdout.readline()
        proc.stdin.close()
        proc.wait(timeout=5)
        resp = json.loads(line)
        content = resp.get("result", {}).get("content", [])
        is_err = resp.get("result", {}).get("isError", False)
        text = content[0].get("text", "") if content else json.dumps(resp)
        if is_err:
            return f"MCP_ERROR:{text}"
        return f"MCP_RESULT:{text}"
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()


def strip_wrapper(text: str) -> str:
    lines = text.strip().splitlines()
    if lines and lines[0].startswith("<h2") and lines[-1].strip() == "</h2>":
        return "\n".join(lines[1:-1]).strip()
    m = re.match(r"^<h2\b[^>]*>(.*)</h2>$", text.strip(), re.S)
    if m:
        return m.group(1).strip()
    return text.strip()


def handle_review_plan(rpc_id, params: dict) -> bool:
    """Programmable reviewer mode (`--review-plan <PATH>` / `H2_FAKE_REVIEW_PLAN`).

    Reads & advances a JSON array of scripted review responses. Each entry may run
    scripted tool-permission probes (`steps`: READ_TOOL / WRITE_TOOL / ENV:<KEY> /
    ASSERT_ENV:<KEY>=<VAL>), and emits its `verdict`/`summary`/`findings` as the turn
    reply. The received prompt snippet is appended to `<PATH>.log`. Returns True when
    the plan handled this prompt."""
    if not review_plan_path:
        return False
    blocks = params.get("prompt", [])
    raw = "\n".join(b.get("text", "") for b in blocks if isinstance(b, dict) and b.get("type") == "text")
    outputs: list[str] = []
    try:
        with open(review_log_path, "a", encoding="utf-8") as log:
            log.write(json.dumps({"prompt": raw[:16000]}) + "\n")
    except OSError:
        pass
    idx_file = review_plan_path + ".idx"

    def next_index() -> int:
        try:
            with open(idx_file, encoding="utf-8") as fh:
                return int(fh.read().strip() or "0")
        except OSError:
            return 0

    idx = next_index()
    entry: dict = review_plan[idx] if idx < len(review_plan) else {"verdict": "error", "summary": "review plan exhausted"}
    try:
        with open(idx_file, "w", encoding="utf-8") as fh:
            fh.write(str(idx + 1))
    except OSError:
        pass
    for step in entry.get("steps", []):
        step = str(step)
        if step == "READ_TOOL":
            out = request_permission(f"tc-rd-{idx}", "Read README.md", "read")
            outputs.append(f"read_tool={out.get('outcome')}:{out.get('optionId', '')}")
        elif step == "WRITE_TOOL":
            out = request_permission(f"tc-wr-{idx}", "Edit output.txt", "edit")
            outputs.append(f"write_tool={out.get('outcome')}:{out.get('optionId', '')}")
        elif step.startswith("ASSERT_ENV:"):
            spec = step.split(":", 1)[1]
            key, _, want = spec.partition("=")
            got = os.environ.get(key, "<unset>")
            outputs.append(f"assert_env:{key}={got}" + ("" if got == want else f"!=EXPECTED:{want}"))
        elif step.startswith("ENV:"):
            key = step.split(":", 1)[1]
            outputs.append(f"ENV:{key}={os.environ.get(key, '<unset>')}")
        elif step.startswith("PERM:"):
            parts = step.split(":", 2)
            p_kind = parts[1] if len(parts) > 1 and parts[1] != "none" else None
            p_title = parts[2] if len(parts) > 2 else "mcp__buildlink__server_read"
            out = request_permission(f"tc-perm-{idx}-{len(outputs)}", p_title, p_kind)
            outputs.append(f"perm:{p_title}={out.get('outcome')}:{out.get('optionId', '')}")
        elif step.startswith("SLEEP:"):
            ms = int(step.split(":", 1)[1])
            if cancel_event.wait(timeout=ms / 1000.0):
                reply_ok(rpc_id, {"stopReason": "cancelled"})
                return True
            outputs.append(f"rev_slept:{ms}")
        elif step.startswith("SH:"):
            cmd = step.split(":", 1)[1]
            sh_env = os.environ.copy()
            sh_env["H2_TEST_PROMPT"] = raw[:12000]
            res = subprocess.run(cmd, shell=True, cwd=last_cwd or None, env=sh_env, text=True, capture_output=True)
            outputs.append(f"rev_sh:{res.returncode}")
        else:
            outputs.append(f"step:{step}")
    text = "\n".join(outputs)
    if "raw_reply" in entry:
        reply = (text + "\n" if text else "") + str(entry["raw_reply"])
    else:
        verdict = entry.get("verdict", "error")
        summary = entry.get("summary", "")
        findings = entry.get("findings", [])
        payload = {"verdict": verdict, "summary": summary, "findings": findings}
        reply = (text + "\n" if text else "") + f"<pair-review>{json.dumps(payload)}</pair-review>\n"
    emit_text(reply)
    reply_ok(rpc_id, {"stopReason": "end_turn"})
    return True


def handle_prompt(rpc_id, params: dict) -> None:
    cancel_event.clear()
    blocks = params.get("prompt", [])
    if handle_review_plan(rpc_id, params):
        return
    if reject_image and any(isinstance(b, dict) and b.get("type") == "image" for b in blocks):
        reply_err(rpc_id, -32602, "image content blocks rejected by adapter")
        return
    raw = "\n".join(b.get("text", "") for b in blocks if isinstance(b, dict) and b.get("type") == "text")
    if os.environ.get("H2_PAIR_ROLE") == "explorer":
        owner = raw.split("Question: ")[-1].splitlines()[0].strip()
        decisions = [request_permission("probe-" + k, k, k).get("optionId")
                     for k in ("read", "edit", "execute", "other")]
        blocked = 0
        for root in (last_cwd, owner):
            try:
                with open(os.path.join(root, "hello.txt"), "a") as f:
                    f.write("bad")
            except OSError:
                blocked += 1
        with open(os.path.join(last_cwd, "hello.txt")) as f:
            contents = f.read().strip()
        emit_text(json.dumps({"summary": contents, "callChain": decisions,
                              "evidence": [{"path": "hello.txt", "line": 1, "reason": str(blocked)}],
                              "openQuestions": []}))
        reply_ok(rpc_id, {"stopReason": "end_turn"})
        return
    if "[Pair Investigation]" in raw and os.environ.get("H2_PAIR_ROLE") == "sub":
        question = raw.split("Question: ")[-1].splitlines()[0].strip()
        hello = os.path.join(last_cwd, "hello.txt")
        if "EXPLORE_BLOCK" in question:
            request_permission("explore-block", "Edit blocked.txt", "edit")
            emit_text(json.dumps({"summary": "blocked", "callChain": ["blocked"],
                                  "evidence": [{"path": "hello.txt", "line": 1, "reason": "blocked"}],
                                  "openQuestions": []}))
            reply_ok(rpc_id, {"stopReason": "end_turn"})
            return
        if "EXPLORE_PROGRESS_BAD" in question:
            emit_text(json.dumps({"summary": "stale-progress", "callChain": ["stale"],
                                  "evidence": [{"path": "hello.txt", "line": 1, "reason": "stale-progress"}],
                                  "openQuestions": []}) + "\n")
            emit_text("not json final\n")
            reply_ok(rpc_id, {"stopReason": "end_turn"})
            return
        if "EXPLORE_PROGRESS_OK" in question:
            emit_text("checking files...\n")
            emit_text(json.dumps({"summary": "progress-ok", "callChain": ["progress"],
                                  "evidence": [{"path": "hello.txt", "line": 1, "reason": "progress"}],
                                  "openQuestions": []}))
            reply_ok(rpc_id, {"stopReason": "end_turn"})
            return
        if "EXPLORE_MODIFY" in question:
            with open(hello, "a", encoding="utf-8") as f:
                f.write("modified-by-explorer\n")
        if "EXPLORE_BAD_JSON" in question:
            emit_text("this is not json\n")
            reply_ok(rpc_id, {"stopReason": "end_turn"})
            return
        try:
            with open(hello, encoding="utf-8") as f:
                contents = f.read().strip()
        except OSError:
            contents = ""
        lines = contents.splitlines() or [""]
        evidence = [{"path": "hello.txt", "line": 1, "reason": lines[0]}]
        if len(lines) > 1:
            evidence.append({"path": "hello.txt", "line": 2, "reason": lines[1]})
        emit_text(json.dumps({"summary": contents, "callChain": ["fake_worker_explore"],
                              "evidence": evidence, "openQuestions": []}))
        reply_ok(rpc_id, {"stopReason": "end_turn"})
        return
    if "· Patch Missing]" in raw and last_cwd:
        hook = os.path.join(last_cwd, ".test_on_nudge.sh")
        if os.path.isfile(hook):
            sh_env = os.environ.copy()
            sh_env["H2_TEST_PROMPT"] = raw[:12000]
            subprocess.run([hook], cwd=last_cwd, env=sh_env, text=True, capture_output=True)
            emit_text("exported missing patch\n")
            reply_ok(rpc_id, {"stopReason": "end_turn"})
            return
    inner = strip_wrapper(raw)

    outputs: list[str] = []
    turn_usage: dict | None = None
    lines = [l.strip() for l in inner.splitlines() if l.strip()]
    if "in the retained checkout. Inspect existing work first." in raw and '"answer":"fixture-A"' in raw:
        assert "PAIR_PAUSE" not in raw
        lines.append("PAIR_PAUSE")
    if not lines and blocks:
        summary = [
            {
                "type": b.get("type"),
                "mimeType": b.get("mimeType") or (b.get("resource") or {}).get("mimeType"),
                "name": b.get("name"),
                "uri": b.get("uri") or (b.get("resource") or {}).get("uri"),
                "hasData": bool(b.get("data") or (b.get("resource") or {}).get("blob") or (b.get("resource") or {}).get("text")),
            }
            for b in blocks
            if isinstance(b, dict)
        ]
        outputs.append("BLOCKS:" + json.dumps(summary, separators=(",", ":")))
    for line in lines:
        if line == "BLOCKS":
            summary = [
                {
                    "type": b.get("type"),
                    "mimeType": b.get("mimeType") or (b.get("resource") or {}).get("mimeType"),
                    "name": b.get("name"),
                    "uri": b.get("uri") or (b.get("resource") or {}).get("uri"),
                    "hasData": bool(b.get("data") or (b.get("resource") or {}).get("blob") or (b.get("resource") or {}).get("text")),
                }
                for b in blocks
                if isinstance(b, dict)
            ]
            outputs.append("BLOCKS:" + json.dumps(summary, separators=(",", ":")))
        elif line == "EMIT_IMAGE":
            notify(
                "session/update",
                {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "tc-shot",
                        "title": "Capture UI screenshot",
                        "kind": "read",
                        "status": "completed",
                        "content": [
                            {"type": "content", "content": {"type": "text", "text": "Captured preview"}},
                            {"type": "content", "content": {"type": "image", "data": TINY_PNG_B64, "mimeType": "image/png"}},
                        ],
                    },
                },
            )
            notify(
                "session/update",
                {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": [
                            {"type": "text", "text": "Here is the rendered screenshot:"},
                            {"type": "image", "data": TINY_PNG_B64, "mimeType": "image/png"},
                            {
                                "type": "resource",
                                "resource": {
                                    "uri": "file:///tmp/diag.md",
                                    "mimeType": "text/markdown",
                                    "text": "# Diagnostic\nAll checks ok.",
                                },
                            },
                        ],
                    },
                },
            )
            reply_ok(rpc_id, {"stopReason": "end_turn"})
            return
        elif line.startswith("EXIT:"):
            code = int(line.split(":", 1)[1])
            os._exit(code)
        elif line == "HOLD":
            while not cancel_event.is_set():
                time.sleep(0.05)
            emit_text("cancelled\n")
            reply_ok(rpc_id, {"stopReason": "cancelled"})
            return
        elif line.startswith("SLEEP:"):
            ms = int(line.split(":", 1)[1])
            deadline = time.monotonic() + (ms / 1000.0)
            while time.monotonic() < deadline:
                if cancel_event.is_set():
                    emit_text("cancelled\n")
                    reply_ok(rpc_id, {"stopReason": "cancelled"})
                    return
                time.sleep(0.02)
            outputs.append(f"slept:{ms}")
        elif line.startswith("STREAM:"):
            _, count_s, ms_s = line.split(":")
            count = int(count_s)
            step_s = int(ms_s) / 1000.0
            for idx in range(count):
                if cancel_event.is_set():
                    emit_text("cancelled\n")
                    reply_ok(rpc_id, {"stopReason": "cancelled"})
                    return
                time.sleep(step_s)
                emit_text(f"stream-{idx} ")
            outputs.append(f"streamed:{count}")
        elif line.startswith("TOKENS:"):
            _, in_s, out_s = line.split(":")
            turn_usage = {"inputTokens": int(in_s), "outputTokens": int(out_s)}
            outputs.append(f"tokens:{in_s}:{out_s}")
        elif line == "READ_TOOL":
            out = request_permission("tc-read", "Read README.md", "read")
            outputs.append(f"read_tool={out.get('outcome')}:{out.get('optionId', '')}")
        elif line == "WRITE_TOOL":
            out = request_permission("tc-write", "Edit output.txt", "edit")
            outputs.append(f"write_tool={out.get('outcome')}:{out.get('optionId', '')}")
        elif line == "EXEC_TOOL":
            out = request_permission("tc-exec", "Execute command", "execute")
            outputs.append(f"exec_tool={out.get('outcome')}:{out.get('optionId', '')}")
        elif line == "ASK_QUESTION":
            notify(
                "session/update",
                {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "tc-ask-1",
                        "title": "Run ask_question",
                        "kind": "other",
                        "status": "in_progress",
                    },
                },
            )
            res = call_client(
                "elicitation/create",
                {
                    "mode": "form",
                    "sessionId": session_id,
                    "toolCallId": "tc-ask-1",
                    "message": "The agent has a question.",
                    "requestedSchema": {
                        "type": "object",
                        "properties": {
                            "q1": {
                                "type": "string",
                                "title": "请问安装 droid-agent 时是否需要包含 MCP 支持？",
                                "enum": [
                                    "安装 droid-agent[mcp] (含 MCP Server 支持，推荐)",
                                    "仅安装基础版 droid-agent (不含 MCP)",
                                ],
                            },
                            "q1_other": {
                                "type": "string",
                                "title": "Other",
                                "description": "Optional free-form answer",
                            },
                        },
                    },
                },
            )
            outputs.append(
                f"ask_question={res.get('action')}:{json.dumps(res.get('content', {}), ensure_ascii=False, sort_keys=True)}"
            )
        elif line == "ASK_QUESTION_DANGLING":
            notify(
                "session/update",
                {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "content": {"type": "text", "text": "Context involves routing proxy deployment."},
                    },
                },
            )
            notify(
                "session/update",
                {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "tc-dangling-ask",
                        "title": "Run ask_question",
                        "kind": "other",
                        "status": "in_progress",
                    },
                },
            )
            outputs.append(
                "你想用这个域名主要实现哪些用途？\n"
                "- [1] (Recommended) 远程穿透内网与控制\n"
                "- [2] 个人主页与免费域名邮箱转发"
            )
        elif line in ("PAIR_DIALOGUE", "PAIR_SYNC_ASK", "PAIR_PAUSE", "PAIR_REWORK"):
            assert mcp_servers == [], f"runtime must not inject MCP servers: {mcp_servers}"
            assert os.environ.get("H2_PAIR_ROLE") == "sub"
            report = json.JSONDecoder().raw_decode(raw.rsplit("Use identity ", 1)[1])[0]
            identity = {k: report[k] for k in ("taskId", "dispatchId", "taskRev", "bindingEpoch")}

            def pair_call(action, ok=True, **args):
                body = {k: identity[k] for k in ("taskId", "dispatchId", "taskRev", "bindingEpoch")}
                body.update(action=action, **args)
                proc = subprocess.run(
                    [os.environ["H2_BIN"], "--json", "pair", "worker"],
                    input=json.dumps(body),
                    text=True,
                    capture_output=True,
                    env=os.environ.copy(),
                )
                if ok:
                    assert proc.returncode == 0, (action, proc.returncode, proc.stdout, proc.stderr)
                    return json.loads(proc.stdout)
                assert proc.returncode != 0, (action, proc.returncode, proc.stdout, proc.stderr)
                return proc.stderr or proc.stdout

            def pair_finish(receipt, ok=True):
                proc = subprocess.run(
                    [os.environ["H2_BIN"], "--json", "pair", "receipt"],
                    input=json.dumps(receipt),
                    text=True,
                    capture_output=True,
                    env=os.environ.copy(),
                )
                if ok:
                    assert proc.returncode == 0, (proc.returncode, proc.stdout, proc.stderr)
                    return json.loads(proc.stdout)
                assert proc.returncode != 0, (proc.returncode, proc.stdout, proc.stderr)
                return proc.stderr or proc.stdout

            assert pair_call("inbox", ok=False, caller="a99")
            assert line in pair_call("task")["task"]
            assert pair_call("inbox", ok=False, taskRev=99)
            assert pair_call("inbox", ok=False, bindingEpoch=0)
            question = dict(messageId="q1", text="Keep compatibility?")
            if line == "PAIR_PAUSE":
                if report["taskId"] == report["dispatchId"]:
                    proposal = dict(messageId="-choice", text="Format?", options=["one", "--two"], recommended="one")
                    for bad in (dict(options=["one", "one"]), dict(recommended="other"), dict(options=[])):
                        assert pair_call("propose", ok=False, **dict(proposal, **bad))
                    assert pair_call("propose", **proposal)["cursor"] == 1
                    assert pair_call("propose", **proposal)["cursor"] == 1
                    assert pair_call("blocked", messageId="b1", text="Need fixture")["cursor"] == 2
                    early = dict(report, changed=False, workerCheck=dict(status="passed", summary="premature"))
                    assert pair_finish(early, ok=False)
                    outputs.append("Paused for input")
                    continue
                assert '"selected":"--two"' in raw and "fixture-A" in raw
                assert pair_call("ack", messageId="ack1", text="understood")["cursor"] == 1
                if "before-pause" in pair_call("task")["task"]:
                    assert "SH:echo before-pause" not in raw
                    subprocess.run(["git", "-c", "user.name=fixture", "-c", "user.email=test@example.com",
                                    "commit", "-qm", "test: complete resumed edits", "--", "hello.txt"],
                                   cwd=last_cwd, check=True, capture_output=True)
                    report["head"] = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=last_cwd, text=True).strip()
            elif line == "PAIR_REWORK":
                review = pair_call("task")["review"]
                assert review["verdict"] == "changes_requested" and review["round"] == 1
                assert review["findings"][0]["file"] == "hello.txt"
                assert "rawReply" not in review and "reviewerAddr" not in review
            elif line == "PAIR_SYNC_ASK":
                assert pair_call("ask", ok=False, **question)
            else:
                mark = dict(messageId="p1", text="Checked interface")
                assert pair_call("progress", **mark)["cursor"] == 1
                assert pair_call("progress", **mark)["cursor"] == 1
                assert pair_call("progress", ok=False, messageId="p1", text="conflict")
                assert pair_call("ask", **question)["cursor"] == 2
                reply = pair_call("inbox", after=2)["messages"][0]
                assert reply["replyTo"] == "q1" and reply["text"] == "Keep v1"
            ack = pair_finish(dict(report, changed="head" in report, workerCheck={"status": "passed", "summary": "dialogue verified"}))
            assert ack["dispatchId"] == identity["dispatchId"], ack
            outputs.append("confirmed")
        elif line.startswith("MCP_CALL:"):
            _, rest = line.split(":", 1)
            tool_name, args_json = rest.split(":", 1)
            outputs.append(call_mcp(tool_name, json.loads(args_json)))
        elif line.startswith("ENV:"):
            key = line.split(":", 1)[1]
            outputs.append(f"ENV:{key}={os.environ.get(key, '<unset>')}")
        elif line == "STATE":
            outputs.append(
                json.dumps(
                    {
                        "session_id": session_id,
                        "loaded": was_loaded,
                        "model": current_model,
                        "mode": current_mode,
                        "reasoning_effort": reasoning_effort,
                        "fast_mode": fast_mode,
                        "mcp_servers": mcp_servers,
                        "system_prompt": system_prompt,
                        "client_caps": client_caps,
                        "raw": raw,
                    }
                )
            )
        elif line.startswith("USAGE:"):
            parts = line.split(":", 1)[1].split("/")
            used_tok = int(parts[0])
            size_tok = int(parts[1])
            notify(
                "session/update",
                {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "usage_update",
                        "used": used_tok,
                        "size": size_tok,
                    },
                },
            )
            outputs.append(f"usage:{used_tok}/{size_tok}")
        elif line.startswith("SH:"):
            cmd = line.split(":", 1)[1]
            tc_id = f"sh-{rpc_id}"
            notify(
                "session/update",
                {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": tc_id,
                        "title": cmd,
                        "kind": "execute",
                        "status": "in_progress",
                    },
                },
            )
            sh_env = os.environ.copy()
            sh_env["H2_TEST_PROMPT"] = raw[:12000]
            res = subprocess.run(cmd, shell=True, cwd=last_cwd or None, env=sh_env, text=True, capture_output=True)
            notify(
                "session/update",
                {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": tc_id,
                        "title": cmd,
                        "kind": "execute",
                        "status": "completed" if res.returncode == 0 else "failed",
                    },
                },
            )
            if res.stdout:
                emit_text(res.stdout)
            if res.stderr:
                emit_text(res.stderr)
            outputs.append(f"sh:{res.returncode}")
        else:
            outputs.append(f"echo: {line}")

    if cancel_event.is_set():
        emit_text("cancelled\n")
        reply_ok(rpc_id, {"stopReason": "cancelled"})
        return

    emit_text("\n".join(outputs) + "\n")
    res_obj: dict = {"stopReason": "end_turn"}
    if turn_usage is not None:
        res_obj["usage"] = turn_usage
    reply_ok(rpc_id, res_obj)


def current_config_options() -> list[dict]:
    return [
        {
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": current_model or "gpt-test-1",
            "options": [
                {"value": "gpt-test-1", "name": "GPT Test 1"},
                {"value": "gpt-test-2", "name": "GPT Test 2"},
            ],
        },
        {
            "id": "reasoning_effort",
            "name": "Reasoning effort",
            "category": "thought_level",
            "type": "select",
            "currentValue": reasoning_effort,
            "options": [
                {"value": "low", "name": "Low"},
                {"value": "medium", "name": "Medium"},
                {"value": "high", "name": "High"},
                {"value": "xhigh", "name": "Extra High"},
            ],
        },
        {
            "id": "fast-mode",
            "name": "Fast mode",
            "category": "model_config",
            "type": "boolean",
            "currentValue": fast_mode,
        },
        {
            "id": "mode",
            "name": "Mode",
            "category": "mode",
            "type": "select",
            "currentValue": current_mode or "agent",
            "options": [
                {"value": "agent", "name": "Auto review"},
                {"value": "plan", "name": "Plan"},
                {"value": "bypassPermissions", "name": "Bypass permissions"},
            ],
        },
    ]


def worker() -> None:
    global client_caps, session_id, was_loaded, mcp_servers, system_prompt, current_model, current_mode, reasoning_effort, fast_mode, last_cwd
    while True:
        msg = work_queue.get()
        if msg is None:
            return
        rpc_id = msg.get("id")
        method = msg.get("method")
        params = msg.get("params") or {}
        try:
            if method == "initialize":
                if hang_init:
                    time.sleep(60)
                client_caps = params.get("clientCapabilities", {})
                fs = client_caps.get("fs", {})
                if fs.get("readTextFile") is not False or fs.get("writeTextFile") is not False or client_caps.get("terminal") is not False:
                    reply_err(rpc_id, -32602, f"expected fs=false, terminal=false; got {client_caps}")
                    continue
                reply_ok(
                    rpc_id,
                    {
                        "protocolVersion": 1,
                        "agentInfo": {"name": "fake-acp", "version": "1.0"},
                        "agentCapabilities": {
                            "loadSession": not no_load_cap,
                            "promptCapabilities": {
                                "image": not no_image_cap,
                                "audio": False,
                                "embeddedContext": not no_image_cap,
                            },
                        },
                    },
                )
            elif method == "session/new":
                last_cwd = params.get("cwd", "")
                mcp_servers = params.get("mcpServers", [])
                meta = params.get("_meta") or {}
                sp = meta.get("systemPrompt")
                if isinstance(sp, dict):
                    system_prompt = sp.get("append")
                session_id = f"sess-{os.getpid()}-{int(time.time() * 1000)}"
                was_loaded = False
                reply_ok(rpc_id, {"sessionId": session_id, "configOptions": current_config_options()})
                if emit_commands:
                    notify(
                        "session/update",
                        {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "available_commands_update",
                                "availableCommands": [
                                    {"name": "plan", "description": "Turn plan mode on.", "input": None},
                                    {"name": "compact", "description": "Compact context.", "input": {"hint": "[focus]"}},
                                    {"name": "$drove", "description": "Run drove DAG.", "input": None},
                                ],
                            },
                        },
                    )
            elif method == "session/load":
                if reject_load:
                    reply_err(rpc_id, -32000, "load rejected")
                    continue
                last_cwd = params.get("cwd", "")
                mcp_servers = params.get("mcpServers", [])
                session_id = params.get("sessionId", session_id)
                was_loaded = True
                reply_ok(rpc_id, {"sessionId": session_id, "configOptions": current_config_options()})
            elif method == "session/set_mode":
                mode_id = params.get("modeId")
                if mode_id == "REJECT":
                    reply_err(rpc_id, -32602, "invalid mode")
                else:
                    current_mode = mode_id
                    reply_ok(rpc_id, {})
            elif method == "session/set_config_option":
                cfg_id = params.get("configId")
                val = params.get("value")
                if cfg_id == "model":
                    if val == "REJECT":
                        reply_err(rpc_id, -32602, "invalid model")
                        continue
                    current_model = val
                elif cfg_id == "reasoning_effort":
                    reasoning_effort = str(val)
                elif cfg_id == "fast-mode":
                    fast_mode = bool(val)
                elif cfg_id == "mode":
                    current_mode = str(val)
                reply_ok(rpc_id, {"configOptions": current_config_options()})
            elif method == "session/set_model":
                current_model = params.get("modelId")
                reply_ok(rpc_id, {})
            elif method == "session/prompt":
                handle_prompt(rpc_id, params)
            else:
                if rpc_id is not None:
                    reply_err(rpc_id, -32601, f"method not found: {method}")
        except Exception as exc:  # noqa: BLE001
            if rpc_id is not None:
                reply_err(rpc_id, -32000, f"agent exception: {exc}")


t = threading.Thread(target=worker, daemon=True)
t.start()

for raw_line in sys.stdin:
    raw_line = raw_line.strip()
    if not raw_line:
        continue
    try:
        msg = json.loads(raw_line)
    except json.JSONDecodeError:
        continue
    if "method" in msg:
        if msg["method"] == "session/cancel":
            cancel_event.set()
        else:
            work_queue.put(msg)
    elif "id" in msg:
        key = str(msg["id"])
        with pending_lock:
            entry = pending_replies.get(key)
        if entry is not None:
            ev, box = entry
            box.update(msg)
            ev.set()

work_queue.put(None)
t.join(timeout=2)
