//! End-to-end coverage for coordinator task takeover (`h2 drove takeover/verify TASK`).
use super::*;
use serde_json::Value;

/// CLI call bound to a coordinator identity (`H2_AGENT_ID` or `H2_TERMINAL_ID`).
fn coord_cmd(s: &Session, coord: &str, args: &[&str]) -> std::process::Command {
    let mut c = s.cmd();
    if coord.starts_with('t') {
        c.env("H2_TERMINAL_ID", coord);
    } else {
        c.env("H2_AGENT_ID", coord);
    }
    c.args([&["--json"], args].concat());
    c
}

fn coord_json(s: &Session, coord: &str, args: &[&str]) -> Value {
    let out = coord_cmd(s, coord, args).output().unwrap();
    assert!(out.status.success(), "h2 {args:?} failed: {}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("h2 {args:?}: bad json ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

fn coord_err(s: &Session, coord: &str, args: &[&str]) -> (i32, Value) {
    let out = coord_cmd(s, coord, args).output().unwrap();
    assert!(!out.status.success(), "h2 {args:?} unexpectedly succeeded: {}", String::from_utf8_lossy(&out.stdout));
    let err = serde_json::from_slice(&out.stderr)
        .unwrap_or_else(|e| panic!("h2 {args:?}: bad json error ({e}): {}", String::from_utf8_lossy(&out.stderr)));
    (out.status.code().unwrap_or(-1), err)
}

/// Pending-candidate takeover with hold guards, wrong-owner and stale-token rejection,
/// a successful coordinator verify and an explicit merge. Deterministic via an exec task.
#[test]
fn coordinator_task_takeover_pending_verify_merge_and_hold_guards() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let coord = "t91";

    let repo = s.root.join("tko_pending_repo");
    std::fs::create_dir_all(&repo).unwrap();
    delivery::init(&repo);

    let plan_path = s.root.join("tko-pending-plan.yaml");
    std::fs::write(
        &plan_path,
        "objective: Pending takeover\n\
             tasks:\n  \
               - key: fix\n    \
                 title: Fix\n    \
                 kind: exec\n    \
                 isolation: worktree\n    \
                 exec:\n      \
                   cmd: echo author > out.txt\n    \
                 spec:\n      \
                   target: out.txt\n      \
                   change: write out.txt\n      \
                   acceptance: out.txt merged\n      \
                   verify: grep -q author out.txt\n",
    )
    .unwrap();
    let planned = coord_json(
        &s,
        coord,
        &["drove", "plan", "--file", plan_path.to_str().unwrap(), "--cwd", repo.to_str().unwrap()],
    );
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();

    let w = s.json(&["drove", "wait", "--run", &run_id, "--timeout", "15", "--full"]);
    let task = &w["tasks"][0];
    assert_eq!(task["status"], "awaiting_approval", "{w}");
    let tid = task["id"].as_str().unwrap().to_string();
    let pinned = delivery::candidate(task).to_string();
    let worktree = task["delivery"]["worktree"].as_str().unwrap().to_string();

    // Wrong owner: any session other than the run coordinator is fenced out.
    let (code, err) = coord_err(&s, "t92", &["drove", "takeover", "fix", "--run", &run_id]);
    assert_eq!(code, 1, "outsider takeover: {err}");
    assert_eq!(err["error"]["kind"], "fenced", "{err}");

    // A pending claim must repeat the exact pinned candidate.
    let (code, err) = coord_err(&s, coord, &["drove", "takeover", "fix", "--run", &run_id, "--candidate", "deadbeef"]);
    assert_eq!(code, 1, "wrong candidate takeover: {err}");
    assert_eq!(err["error"]["kind"], "stale_attempt", "{err}");

    let took = coord_json(&s, coord, &["drove", "takeover", "fix", "--run", &run_id, "--candidate", &pinned]);
    let token = took["takeover"]["token"].as_str().unwrap().to_string();
    assert!(!token.is_empty(), "{took}");
    assert_eq!(took["takeover"]["worktree"], worktree);
    assert_eq!(took["takeover"]["expectedCandidate"], pinned);
    assert_eq!(took["takeover"]["evidence"]["verifyCmd"], "grep -q author out.txt");
    assert_eq!(
        took["nextActions"].as_array().map(|a| a.len()),
        Some(3),
        "expected edit/verify/release next actions: {took}"
    );

    // Held-work protections: retry, delivery decisions and cancellation are all fenced.
    for args in [
        vec!["drove", "retry", "fix", "--run", &run_id],
        vec!["drove", "reject", &tid, "--candidate", &pinned],
        vec!["drove", "rollback", &tid, "--candidate", &pinned],
        vec!["drove", "cancel", &tid],
    ] {
        let (code, err) = coord_err(&s, coord, &args);
        assert_eq!(code, 1, "{}: {err}", args.join(" "));
        assert_eq!(err["error"]["kind"], "task_held", "{}: {err}", args.join(" "));
    }
    // A stale fencing token cannot start verification.
    let (code, err) = coord_err(&s, coord, &["drove", "verify", "fix", "--run", &run_id, "--token", "tko_stale"]);
    assert_eq!(code, 1, "stale token verify: {err}");
    assert_eq!(err["error"]["kind"], "stale_attempt", "{err}");

    // Coordinator edits the held checkout, then releases the hold: edits are preserved.
    std::fs::write(std::path::Path::new(&worktree).join("out.txt"), "author plus coordinator edits\n").unwrap();
    let released =
        coord_json(&s, coord, &["drove", "takeover", "fix", "--run", &run_id, "--release", "--token", &token]);
    assert_eq!(released["task"]["status"], "awaiting_approval", "{released}");
    assert!(released["task"]["takeover"].is_null(), "release must clear the hold: {released}");
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&worktree).join("out.txt")).unwrap(),
        "author plus coordinator edits\n",
        "release must preserve retained edits"
    );

    // Retaking issues a fresh fencing token; the first token is permanently rejected.
    let retook = coord_json(&s, coord, &["drove", "takeover", "fix", "--run", &run_id, "--candidate", &pinned]);
    let token2 = retook["takeover"]["token"].as_str().unwrap().to_string();
    assert!(!token2.is_empty() && token2 != token, "retake must mint a new token: {retook}");
    let (code, err) = coord_err(&s, coord, &["drove", "verify", "fix", "--run", &run_id, "--token", &token]);
    assert_eq!(code, 1, "first token after retake: {err}");
    assert_eq!(err["error"]["kind"], "stale_attempt", "{err}");

    // Verification under the current token freezes the coordinator edits as a candidate.
    let verified = coord_json(
        &s,
        coord,
        &["drove", "verify", "fix", "--run", &run_id, "--token", &token2, "--summary", "coordinator fix"],
    );
    assert_eq!(verified["awaitingApproval"], true, "{verified}");
    let candidate = verified["candidate"].as_str().unwrap().to_string();
    assert!(!candidate.is_empty() && candidate != pinned, "{verified}");

    let after = s.json(&["drove", "show", &run_id]);
    let held = after["tasks"].as_array().unwrap().iter().find(|t| t["id"] == tid.as_str()).unwrap();
    assert_eq!(held["status"], "awaiting_approval", "{after}");
    assert!(held["takeover"].is_null(), "hold must clear on success: {after}");
    let coord_att = after["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["workerId"] == "coordinator")
        .unwrap_or_else(|| panic!("no coordinator attempt in {after}"));
    assert_eq!(coord_att["kind"], "author");
    assert_eq!(coord_att["routeReason"], "coordinator_takeover");
    assert_eq!(coord_att["outcome"], "succeeded");
    assert!(coord_att["verifyLogArtifactId"].as_str().is_some_and(|v| !v.is_empty()), "{coord_att}");

    // Explicit merge of the frozen candidate; nothing auto-merges.
    let merged = coord_json(&s, coord, &["drove", "merge", "fix", "--run", &run_id, "--candidate", &candidate]);
    assert_eq!(merged["task"]["status"], "succeeded", "{merged}");
    assert_eq!(std::fs::read_to_string(repo.join("out.txt")).unwrap_or_default(), "author plus coordinator edits\n");
    let completed = coord_json(&s, coord, &["drove", "complete", "--run", &run_id, "--summary", "done"]);
    assert_eq!(completed["run"]["status"], "done", "{completed}");
}

/// Post-handoff takeover: verify failure keeps the hold and consumes no review slot,
/// the successful verify uses the single post-handoff final review, and the circuit
/// clears only on an approving review round.
#[test]
fn coordinator_task_takeover_handoff_verify_failure_then_review_circuit() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    configure_fake_roles(&s);
    let coord = run_fake(&s, &[]);

    let repo = s.root.join("tko_handoff_repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").arg("-C").arg(&repo).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init"]);
    git(&["config", "user.email", "test@drove.local"]);
    git(&["config", "user.name", "Drove Test"]);
    std::fs::write(repo.join("out.txt"), "base\n").unwrap();
    git(&["add", "out.txt"]);
    git(&["commit", "-m", "init"]);

    // Static review criteria: rounds 1-2 request changes (tripping the handoff), then approve.
    let rev_script = s.root.join("tko_review.py");
    let count_file = s.root.join("tko_review_count.txt");
    std::fs::write(
        &rev_script,
        format!(
            r#"import json, os
p = {count:?}
n = int(open(p).read()) + 1 if os.path.exists(p) else 1
open(p, 'w').write(str(n))
if n <= 2:
    print(json.dumps({{"verdict": "changes_requested", "summary": "R%d blocking" % n, "findings": [{{"severity": "high", "file": "out.txt", "message": "fix round %d" % n}}]}}))
else:
    print(json.dumps({{"verdict": "approve", "summary": "LGTM"}}))
"#,
            count = count_file.display().to_string()
        ),
    )
    .unwrap();

    let plan_path = s.root.join("tko-handoff-plan.yaml");
    std::fs::write(
        &plan_path,
        format!(
            "objective: Handoff takeover\n\
             tasks:\n  \
               - key: impl\n    \
                 title: Impl\n    \
                 isolation: worktree\n    \
                 review:\n      \
                   maxRounds: 2\n      \
                   criteria: SH:python3 {crit}\n    \
                 spec:\n      \
                   target: out.txt\n      \
                   change: |\n        \
                     SH:echo v1 >> out.txt && (herdr2 drove worker done --outcome done --summary v1 || (echo v2 >> out.txt && (herdr2 drove worker done --outcome done --summary v2 || true)))\n      \
                   acceptance: approved\n      \
                   verify: grep -q v out.txt\n",
            crit = rev_script.display()
        ),
    )
    .unwrap();
    let planned = coord_json(
        &s,
        &coord,
        &["drove", "plan", "--file", plan_path.to_str().unwrap(), "--cwd", repo.to_str().unwrap()],
    );
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();

    // Two rejected review rounds trip the circuit into coordinator handoff.
    let w = s.json(&["drove", "wait", "--run", &run_id, "--timeout", "25", "--full"]);
    let task = &w["tasks"][0];
    assert_eq!(task["status"], "failed", "handoff wait: {w}");
    assert_eq!(task["reviewCircuit"]["stage"], "handoff_to_coordinator", "{w}");
    let tid = task["id"].as_str().unwrap().to_string();

    // Wrong owner: a session that is not the run coordinator is fenced out.
    let outsider = run_fake(&s, &[]);
    let (code, err) = coord_err(&s, &outsider, &["drove", "takeover", "impl", "--run", &run_id]);
    assert_eq!(code, 1, "outsider takeover: {err}");
    assert_eq!(err["error"]["kind"], "fenced", "{err}");

    // Coordinator claims the retained checkout.
    let took = coord_json(&s, &coord, &["drove", "takeover", "impl", "--run", &run_id]);
    let token = took["takeover"]["token"].as_str().unwrap().to_string();
    let worktree = took["takeover"]["worktree"].as_str().unwrap().to_string();
    assert!(!token.is_empty());
    assert!(std::path::Path::new(&worktree).join("out.txt").exists(), "worktree {worktree}");

    // Verify with a stale fencing token is rejected.
    let (code, err) = coord_err(&s, &coord, &["drove", "verify", "impl", "--run", &run_id, "--token", "tko_stale"]);
    assert_eq!(code, 1, "stale token verify: {err}");
    assert_eq!(err["error"]["kind"], "stale_attempt", "{err}");

    // Verify with invalid coordinator contents fails the real gate: no review slot consumed.
    std::fs::write(std::path::Path::new(&worktree).join("out.txt"), "base\nbroken\n").unwrap();
    let (code, err) = coord_err(&s, &coord, &["drove", "verify", "impl", "--run", &run_id, "--token", &token]);
    assert_eq!(code, 1, "first verify: {err}");
    assert_eq!(err["error"]["kind"], "verify_failed", "{err}");
    assert!(err["error"]["message"].as_str().unwrap_or("").contains("[held]"), "{err}");
    assert_eq!(std::fs::read_to_string(&count_file).unwrap(), "2", "verify failure must not consume a review slot");
    let after_fail = s.json(&["drove", "show", &run_id]);
    let held_fail = after_fail["tasks"].as_array().unwrap().iter().find(|t| t["id"] == tid.as_str()).unwrap();
    assert_eq!(held_fail["status"], "failed", "{after_fail}");
    assert_eq!(held_fail["takeover"]["token"], Value::from(token.clone()), "{after_fail}");

    // Coordinator edits the held checkout and verifies again: verify passes, the single
    // post-handoff final review runs, approves, and the circuit clears.
    std::fs::write(std::path::Path::new(&worktree).join("out.txt"), "base\nv1\nv2\nfinal\n").unwrap();
    let verified = coord_json(
        &s,
        &coord,
        &["drove", "verify", "impl", "--run", &run_id, "--token", &token, "--summary", "coordinator fix"],
    );
    assert_eq!(verified["awaitingApproval"], true, "{verified}");
    let candidate = verified["candidate"].as_str().unwrap().to_string();
    assert!(!candidate.is_empty());
    let after = s.json(&["drove", "show", &run_id]);
    let done_task = after["tasks"].as_array().unwrap().iter().find(|t| t["id"] == tid.as_str()).unwrap();
    assert_eq!(done_task["status"], "awaiting_approval", "{after}");
    assert_eq!(done_task["reviewCircuit"]["stage"], "cleared", "{after}");
    assert!(done_task["takeover"].is_null(), "hold must clear on success: {after}");
    let coord_atts: Vec<&Value> =
        after["attempts"].as_array().unwrap().iter().filter(|a| a["workerId"] == "coordinator").collect();
    assert_eq!(coord_atts.len(), 2, "expected failed + succeeded coordinator attempts: {after}");
    assert_eq!(coord_atts[0]["outcome"], "failed", "first coordinator attempt: {after}");
    let coord_att = coord_atts[1];
    assert_eq!(coord_att["kind"], "author");
    assert_eq!(coord_att["routeReason"], "coordinator_takeover");
    assert_eq!(coord_att["outcome"], "succeeded");
    assert!(coord_att["verifyLogArtifactId"].as_str().is_some_and(|v| !v.is_empty()), "{coord_att}");
    assert_eq!(std::fs::read_to_string(&count_file).unwrap(), "3");

    // Explicit merge of the frozen candidate; nothing auto-merged.
    let merged = coord_json(&s, &coord, &["drove", "merge", "impl", "--run", &run_id, "--candidate", &candidate]);
    assert_eq!(merged["task"]["status"], "succeeded", "{merged}");
    let completed = coord_json(&s, &coord, &["drove", "complete", "--run", &run_id, "--summary", "done"]);
    assert_eq!(completed["run"]["status"], "done", "{completed}");
}
