//! End-to-end coverage for coordinator incremental candidate inspection
//! (`h2 drove inspect TASK --since-read` / `--record-read`).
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

/// First read is the full frozen patch, an acknowledged read collapses to `unchanged`,
/// a same-base coordinator rework yields a tree delta with reversions, and stale or
/// non-pending acknowledgements are rejected. Reading never mutates the task.
#[test]
fn incremental_inspect_full_unchanged_delta_and_stale_guards() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let coord = "t91";

    let repo = s.root.join("incp_repo");
    std::fs::create_dir_all(&repo).unwrap();
    delivery::init(&repo);
    std::fs::write(repo.join("keep.txt"), "keep\n").unwrap();
    delivery::git(&repo, &["add", "keep.txt"]);
    delivery::git(&repo, &["commit", "-m", "keep"]);

    let plan_path = s.root.join("incp-plan.yaml");
    std::fs::write(
        &plan_path,
        "objective: Incremental inspect\n\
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
               verify: test -s out.txt\n",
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

    // Wrong session: only the run coordinator may read increments.
    let (code, err) = coord_err(&s, "t92", &["drove", "inspect", "fix", "--run", &run_id, "--since-read"]);
    assert_eq!(code, 1, "outsider since-read: {err}");
    assert_eq!(err["error"]["kind"], "fenced", "{err}");

    // First read: full patch, and no receipt is written implicitly.
    let before = s.json(&["drove", "show", &run_id, "--full"]);
    let first = coord_json(&s, coord, &["drove", "inspect", "fix", "--run", &run_id, "--since-read"]);
    assert_eq!(first["mode"], "full", "{first}");
    assert_eq!(first["reason"], "first read", "{first}");
    assert!(first["patch"].as_str().unwrap_or("").contains("+author"), "{first}");
    assert_eq!(first["completeLocalPatch"], true, "{first}");
    let nav = first["navigation"].as_array().unwrap_or_else(|| panic!("navigation: {first}"));
    let out_nav = nav.iter().find(|e| e["path"] == "out.txt").unwrap_or_else(|| panic!("{first}"));
    assert_eq!(out_nav["category"], "source", "{out_nav}");
    assert_eq!(out_nav["changedSinceRead"], true, "{out_nav}");
    assert!(out_nav["signals"].as_array().unwrap().is_empty(), "{out_nav}");
    assert!(out_nav["findingLines"].as_array().unwrap().is_empty(), "{out_nav}");

    // Literal --path on a full Git read. A missing path is an empty patch, never a partial ack.
    let filtered =
        coord_json(&s, coord, &["drove", "inspect", "fix", "--run", &run_id, "--since-read", "--path", "out.txt"]);
    assert_eq!(filtered["mode"], "full", "{filtered}");
    assert_eq!(filtered["path"], "out.txt", "{filtered}");
    assert_eq!(filtered["filtered"], true, "{filtered}");
    assert_eq!(filtered["completeLocalPatch"], false, "{filtered}");
    assert!(filtered["patch"].as_str().unwrap_or("").contains("+author"), "{filtered}");
    let missing =
        coord_json(&s, coord, &["drove", "inspect", "fix", "--run", &run_id, "--since-read", "--path", "missing.txt"]);
    assert_eq!(missing["mode"], "full", "{missing}");
    assert_eq!(missing["filtered"], true, "{missing}");
    assert_eq!(missing["completeLocalPatch"], false, "{missing}");
    assert_eq!(missing["patch"], "", "{missing}");
    let again = coord_json(&s, coord, &["drove", "inspect", "fix", "--run", &run_id, "--since-read"]);
    assert_eq!(again["mode"], "full", "no implicit receipt: {again}");
    let after = s.json(&["drove", "show", &run_id, "--full"]);
    let task_of = |v: &Value| {
        v["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == tid.as_str())
            .unwrap_or_else(|| panic!("task missing: {v}"))
            .clone()
    };
    assert_eq!(task_of(&before), task_of(&after), "since-read must not mutate the task");

    // Acknowledgement guards: missing candidate, wrong candidate, then the real one.
    let (code, err) = coord_err(&s, coord, &["drove", "inspect", "fix", "--run", &run_id, "--record-read"]);
    assert_eq!(code, 6, "record-read without candidate: {err}");
    assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
    let (code, err) = coord_err(
        &s,
        coord,
        &["drove", "inspect", "fix", "--run", &run_id, "--record-read", "--candidate", &pinned, "--path", "out.txt"],
    );
    assert_eq!(code, 6, "record-read --path: {err}");
    assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
    let (code, err) = coord_err(
        &s,
        coord,
        &["drove", "inspect", "fix", "--run", &run_id, "--record-read", "--candidate", "deadbeef"],
    );
    assert_eq!(code, 1, "record-read wrong candidate: {err}");
    assert_eq!(err["error"]["kind"], "stale_attempt", "{err}");

    let acked =
        coord_json(&s, coord, &["drove", "inspect", "fix", "--run", &run_id, "--record-read", "--candidate", &pinned]);
    assert_eq!(acked["ok"], true, "{acked}");
    assert_eq!(acked["receipt"]["candidate"], pinned, "{acked}");
    let show = s.json(&["drove", "show", &run_id]);
    assert_eq!(acked["receipt"]["session"], show["run"]["coordinator"]["hostSession"], "{acked} {show}");
    assert_eq!(acked["receipt"]["generation"], show["run"]["coordinator"]["generation"], "{acked} {show}");
    // Acknowledging must not touch the task either (no approval invalidation).
    let after_ack = s.json(&["drove", "show", &run_id, "--full"]);
    assert_eq!(task_of(&after), task_of(&after_ack), "record-read must not mutate the task");

    let same = coord_json(&s, coord, &["drove", "inspect", "fix", "--run", &run_id, "--since-read"]);
    assert_eq!(same["mode"], "unchanged", "{same}");
    assert_eq!(same["patch"], "", "{same}");
    assert_eq!(same["previousTree"], same["currentTree"], "{same}");
    assert_eq!(same["completeLocalPatch"], false, "{same}");
    assert!(same["navigation"].as_array().unwrap().iter().all(|e| e["changedSinceRead"] == false), "{same}");

    // Same-base rework: reject the candidate, let the exec task re-pin, then take over,
    // revert the author line and add a file, and verify as a new frozen candidate.
    let _ = coord_json(&s, coord, &["drove", "reject", &tid, "--candidate", &pinned]);
    let w2 = s.json(&["drove", "wait", "--run", &run_id, "--timeout", "15", "--full"]);
    let task2 = w2["tasks"].as_array().unwrap().iter().find(|t| t["id"] == tid.as_str()).unwrap();
    assert_eq!(task2["status"], "awaiting_approval", "{w2}");
    let rework = delivery::candidate(task2).to_string();
    assert_ne!(rework, pinned, "rework must pin a fresh candidate: {w2}");
    let base = task2["delivery"]["candidate"]["baseCommit"].as_str().unwrap_or("").to_string();

    let took = coord_json(&s, coord, &["drove", "takeover", "fix", "--run", &run_id, "--candidate", &rework]);
    let token = took["takeover"]["token"].as_str().unwrap().to_string();
    let worktree = took["takeover"]["worktree"].as_str().unwrap().to_string();
    let held = std::path::Path::new(&worktree);
    std::fs::write(held.join("out.txt"), "coordinator only\n").unwrap();
    std::fs::write(held.join("extra.txt"), "added line\n").unwrap();
    std::fs::remove_file(held.join("keep.txt")).unwrap();
    let verified = coord_json(
        &s,
        coord,
        &["drove", "verify", "fix", "--run", &run_id, "--token", &token, "--summary", "coordinator rework"],
    );
    assert_eq!(verified["awaitingApproval"], true, "{verified}");
    let rework_candidate = verified["candidate"].as_str().unwrap().to_string();

    // Delta since the acknowledged read: the reverted author line and the added file,
    // previous-tree -> current-tree.
    let delta = coord_json(&s, coord, &["drove", "inspect", "fix", "--run", &run_id, "--since-read"]);
    assert_eq!(delta["mode"], "delta", "{delta}");
    let patch = delta["patch"].as_str().unwrap_or("");
    assert!(patch.contains("-author"), "delta must include the reversion: {delta}");
    assert!(patch.contains("+coordinator only"), "{delta}");
    assert!(patch.contains("+added line"), "{delta}");
    assert!(patch.contains("keep.txt"), "delta must include the deletion: {delta}");
    assert_eq!(delta["base"], base, "{delta}");
    assert_ne!(delta["previousTree"], delta["currentTree"], "{delta}");
    assert_eq!(delta["completeLocalPatch"], false, "{delta}");
    let dnav = delta["navigation"].as_array().unwrap_or_else(|| panic!("navigation: {delta}"));
    let gone = dnav.iter().find(|e| e["path"] == "keep.txt").unwrap_or_else(|| panic!("{delta}"));
    assert!(gone["signals"].as_array().unwrap().iter().any(|s| s == "deletion"), "{gone}");
    assert_eq!(gone["changedSinceRead"], true, "{gone}");
    let extra = dnav.iter().find(|e| e["path"] == "extra.txt").unwrap_or_else(|| panic!("{delta}"));
    assert_eq!(extra["category"], "source", "{extra}");
    assert_eq!(extra["changedSinceRead"], true, "{extra}");
    assert!(extra["findingLines"].as_array().unwrap().is_empty(), "{extra}");

    let only_extra =
        coord_json(&s, coord, &["drove", "inspect", "fix", "--run", &run_id, "--since-read", "--path", "extra.txt"]);
    assert_eq!(only_extra["mode"], "delta", "{only_extra}");
    assert_eq!(only_extra["path"], "extra.txt", "{only_extra}");
    assert_eq!(only_extra["filtered"], true, "{only_extra}");
    assert_eq!(only_extra["completeLocalPatch"], false, "{only_extra}");
    let extra_patch = only_extra["patch"].as_str().unwrap_or("");
    assert!(extra_patch.contains("+added line"), "{only_extra}");
    assert!(!extra_patch.contains("keep.txt"), "{only_extra}");
    assert!(!extra_patch.contains("coordinator only"), "{only_extra}");
    let only_missing =
        coord_json(&s, coord, &["drove", "inspect", "fix", "--run", &run_id, "--since-read", "--path", "missing.txt"]);
    assert_eq!(only_missing["mode"], "delta", "{only_missing}");
    assert_eq!(only_missing["filtered"], true, "{only_missing}");
    assert_eq!(only_missing["completeLocalPatch"], false, "{only_missing}");
    assert_eq!(only_missing["patch"], "", "{only_missing}");

    // Acknowledge the rework; the next read collapses again.
    let _ = coord_json(
        &s,
        coord,
        &["drove", "inspect", "fix", "--run", &run_id, "--record-read", "--candidate", &rework_candidate],
    );
    let settled = coord_json(&s, coord, &["drove", "inspect", "fix", "--run", &run_id, "--since-read"]);
    assert_eq!(settled["mode"], "unchanged", "{settled}");

    // Non-pending tasks have no frozen candidate to acknowledge.
    let merged = coord_json(&s, coord, &["drove", "merge", "fix", "--run", &run_id, "--candidate", &rework_candidate]);
    assert_eq!(merged["task"]["status"], "succeeded", "{merged}");
    let (code, err) = coord_err(
        &s,
        coord,
        &["drove", "inspect", "fix", "--run", &run_id, "--record-read", "--candidate", &rework_candidate],
    );
    assert_eq!(code, 1, "record-read after merge: {err}");
    assert_eq!(err["error"]["kind"], "invalid_state", "{err}");
    let (code, err) = coord_err(&s, coord, &["drove", "inspect", "fix", "--run", &run_id, "--since-read"]);
    assert_eq!(code, 1, "since-read after merge: {err}");
    assert_eq!(err["error"]["kind"], "invalid_state", "{err}");
    let completed = coord_json(&s, coord, &["drove", "complete", "--run", &run_id, "--summary", "done"]);
    assert_eq!(completed["run"]["status"], "done", "{completed}");
}

/// A coordinator transfer bumps the run generation and rebinds the session: the new
/// coordinator gets a full patch (the old read is not their baseline), and a fresh
/// acknowledgement works under the new identity.
#[test]
fn incremental_inspect_coordinator_transfer_falls_back_to_full() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let first = run_fake(&s, &[]);
    let second = run_fake(&s, &[]);

    let repo = s.root.join("incp_transfer_repo");
    std::fs::create_dir_all(&repo).unwrap();
    delivery::init(&repo);

    let plan_path = s.root.join("incp-transfer-plan.yaml");
    std::fs::write(
        &plan_path,
        "objective: Transfer inspect\n\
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
               verify: test -s out.txt\n",
    )
    .unwrap();
    let planned = coord_json(
        &s,
        &first,
        &["drove", "plan", "--file", plan_path.to_str().unwrap(), "--cwd", repo.to_str().unwrap()],
    );
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();

    let w = s.json(&["drove", "wait", "--run", &run_id, "--timeout", "15", "--full"]);
    let task = &w["tasks"][0];
    assert_eq!(task["status"], "awaiting_approval", "{w}");
    let tid = task["id"].as_str().unwrap().to_string();
    let pinned = delivery::candidate(task).to_string();

    let acked = coord_json(&s, &first, &["drove", "inspect", &tid, "--record-read", "--candidate", &pinned]);
    assert_eq!(acked["receipt"]["generation"], 1, "{acked}");
    let same = coord_json(&s, &first, &["drove", "inspect", &tid, "--since-read"]);
    assert_eq!(same["mode"], "unchanged", "{same}");

    // The old coordinator closes; the run pauses and a new coordinator takes over.
    s.json(&["kill", &first]);
    wait_until("coordinator closed", || {
        s.json(&["drove", "recap", &run_id])["run"]["pauseReason"] == "coordinator_closed"
    });
    let (code, err) = coord_err(&s, &second, &["drove", "inspect", &tid, "--since-read"]);
    assert_eq!(code, 1, "outsider after close: {err}");
    assert_eq!(err["error"]["kind"], "fenced", "{err}");

    let taken = coord_json(&s, &second, &["drove", "resume", &run_id, "--takeover"]);
    assert_eq!(taken["coordinator"]["generation"], 2, "{taken}");
    assert_eq!(taken["coordinator"]["hostSession"], second, "{taken}");

    // The previous read belongs to another coordinator identity: full fallback.
    let fresh = coord_json(&s, &second, &["drove", "inspect", &tid, "--since-read"]);
    assert_eq!(fresh["mode"], "full", "{fresh}");
    assert_eq!(fresh["reason"], "coordinator changed since the last read", "{fresh}");
    assert!(fresh["patch"].as_str().unwrap_or("").contains("+author"), "{fresh}");

    // A fresh acknowledgement under the new identity collapses again.
    let reacked = coord_json(&s, &second, &["drove", "inspect", &tid, "--record-read", "--candidate", &pinned]);
    assert_eq!(reacked["receipt"]["generation"], 2, "{reacked}");
    assert_eq!(reacked["receipt"]["session"], second, "{reacked}");
    let settled = coord_json(&s, &second, &["drove", "inspect", &tid, "--since-read"]);
    assert_eq!(settled["mode"], "unchanged", "{settled}");
}

/// Provider manifest deliveries: full/unchanged/delta with evidence-bound receipts,
/// literal `--path` filtered deltas (never exposing the ack digest), drift/tamper never
/// collapsing to `unchanged`, a drifted previous baseline falling back to full, filter
/// honoring enforced, and truncated evidence rejected. Reading never mutates the task.
#[test]
fn incremental_inspect_provider_manifests_bind_evidence_and_filter_paths() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let coord = "t93";
    let owner = workspace::fixture(&s);
    workspace::trust(&s, &owner);

    let plan = s.root.join("incp-prov-plan.json");
    let spec = json!({"objective":"provider incremental inspect","tasks":[{
        "key":"edit","kind":"exec","title":"write note","isolation":"worktree",
        "exec":{"cmd":"echo run-$(date +%s%N) > note"},
        "spec":{"target":"doc/note","change":"add note","acceptance":"test"}
    }]});
    std::fs::write(&plan, spec.to_string()).unwrap();
    let planned =
        coord_json(&s, coord, &["drove", "plan", "--file", plan.to_str().unwrap(), "--cwd", owner.to_str().unwrap()]);
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();

    let w = s.json(&["drove", "wait", "--run", &run_id, "--timeout", "15", "--full"]);
    let task = &w["tasks"][0];
    assert_eq!(task["status"], "awaiting_approval", "{w}");
    let tid = task["id"].as_str().unwrap().to_string();
    let id1 = delivery::candidate(task).to_string();
    assert!(task["delivery"]["providerBase"].is_string(), "{task}");

    // First read: full frozen evidence with its digest; nothing is mutated.
    let first = coord_json(&s, coord, &["drove", "inspect", "edit", "--run", &run_id, "--since-read"]);
    assert_eq!(first["mode"], "full", "{first}");
    assert_eq!(first["reason"], "first read", "{first}");
    assert!(first["patch"].as_str().unwrap_or("").contains("+run-"), "{first}");
    assert_eq!(first["fileCounts"]["cumulative"], 1, "{first}");
    assert_eq!(first["completeLocalPatch"], false, "provider full reads are not a Git patch: {first}");
    assert!(first["navigation"].is_array(), "{first}");
    let digest1 = first["evidenceDigest"].as_str().unwrap().to_string();

    // Filtered first read respects --path and never exposes the ack digest.
    let ffirst =
        coord_json(&s, coord, &["drove", "inspect", "edit", "--run", &run_id, "--since-read", "--path", "doc/note"]);
    assert_eq!(ffirst["mode"], "full", "{ffirst}");
    assert_eq!(ffirst["path"], "doc/note", "{ffirst}");
    assert_eq!(ffirst["filtered"], true, "{ffirst}");
    assert_eq!(ffirst["completeLocalPatch"], false, "{ffirst}");
    assert!(ffirst["evidenceDigest"].is_null(), "filtered reads must not expose the ack digest: {ffirst}");

    // Unsafe literal filters are rejected client-side by the shared validator.
    for bad in ["../escape", "/abs/path", "doc/*.md", "doc/", "C:/win", ":ads", "doc/\u{1}x", ""] {
        let (_, err) =
            coord_err(&s, coord, &["drove", "inspect", "edit", "--run", &run_id, "--since-read", "--path", bad]);
        assert_eq!(err["error"]["kind"], "invalid_params", "{bad:?}: {err}");
    }

    // Evidence-bound acknowledgement: missing, wrong, then matching digest.
    let (_, err) =
        coord_err(&s, coord, &["drove", "inspect", "edit", "--run", &run_id, "--record-read", "--candidate", &id1]);
    assert_eq!(err["error"]["kind"], "evidence_digest_required", "{err}");
    let (_, err) = coord_err(
        &s,
        coord,
        &[
            "drove",
            "inspect",
            "edit",
            "--run",
            &run_id,
            "--record-read",
            "--candidate",
            &id1,
            "--evidence-digest",
            "deadbeef",
        ],
    );
    assert_eq!(err["error"]["kind"], "evidence_mismatch", "{err}");
    let acked = coord_json(
        &s,
        coord,
        &[
            "drove",
            "inspect",
            "edit",
            "--run",
            &run_id,
            "--record-read",
            "--candidate",
            &id1,
            "--evidence-digest",
            &digest1,
        ],
    );
    assert_eq!(acked["receipt"]["evidenceDigest"], digest1, "{acked}");
    assert_eq!(acked["receipt"]["base"], task["delivery"]["providerBase"], "{acked}");

    let same = coord_json(&s, coord, &["drove", "inspect", "edit", "--run", &run_id, "--since-read"]);
    assert_eq!(same["mode"], "unchanged", "{same}");
    assert_eq!(same["patch"], "", "{same}");
    assert_eq!(same["evidenceDigest"], digest1, "{same}");

    // Rework pins a fresh manifest: the read becomes a previous->current delta.
    coord_json(&s, coord, &["drove", "reject", &tid, "--candidate", &id1]);
    let w2 = s.json(&["drove", "wait", "--run", &run_id, "--timeout", "15", "--full"]);
    let task2 = w2["tasks"].as_array().unwrap().iter().find(|t| t["id"] == tid.as_str()).unwrap();
    assert_eq!(task2["status"], "awaiting_approval", "{w2}");
    let id2 = delivery::candidate(task2).to_string();
    assert_ne!(id2, id1, "rework must pin a fresh manifest: {w2}");
    // Snapshot after the reject/rework (which legitimately bumps the version): the
    // remaining read/acknowledge operations must not mutate anything.
    let before = s.json(&["drove", "show", &run_id, "--full"]);

    let delta = coord_json(&s, coord, &["drove", "inspect", "edit", "--run", &run_id, "--since-read"]);
    assert_eq!(delta["mode"], "delta", "{delta}");
    let patch = delta["patch"].as_str().unwrap_or("");
    assert!(patch.contains("-run-") && patch.contains("+run-"), "delta must show previous->current: {delta}");
    assert_eq!(delta["fileCounts"]["delta"], 1, "{delta}");
    assert_eq!(delta["fileCounts"]["cumulative"], 1, "{delta}");
    assert_eq!(delta["completeLocalPatch"], false, "{delta}");
    let digest2 = delta["evidenceDigest"].as_str().unwrap().to_string();

    // Literal path filter: matching file keeps the delta, foreign path empties it; the
    // ack digest stays hidden either way.
    let filtered =
        coord_json(&s, coord, &["drove", "inspect", "edit", "--run", &run_id, "--since-read", "--path", "doc/note"]);
    assert_eq!(filtered["mode"], "delta", "{filtered}");
    assert!(filtered["patch"].as_str().unwrap_or("").contains("+run-"), "{filtered}");
    assert!(filtered["evidenceDigest"].is_null(), "{filtered}");
    let foreign =
        coord_json(&s, coord, &["drove", "inspect", "edit", "--run", &run_id, "--since-read", "--path", "doc/other"]);
    assert_eq!(foreign["mode"], "delta", "{foreign}");
    assert_eq!(foreign["patch"], "", "{foreign}");
    assert_eq!(foreign["fileCounts"]["delta"], 0, "{foreign}");

    // A provider that ignores the literal filter fails closed instead of over-showing.
    std::fs::write(owner.join("mode"), "ignore-filter").unwrap();
    let (_, err) =
        coord_err(&s, coord, &["drove", "inspect", "edit", "--run", &run_id, "--since-read", "--path", "doc/other"]);
    assert_eq!(err["error"]["kind"], "filter_not_honored", "{err}");
    std::fs::remove_file(owner.join("mode")).unwrap();

    // Acknowledge the rework, then tamper the frozen evidence behind the same manifest
    // id: the read must never collapse to `unchanged` again.
    let acked2 = coord_json(
        &s,
        coord,
        &[
            "drove",
            "inspect",
            "edit",
            "--run",
            &run_id,
            "--record-read",
            "--candidate",
            &id2,
            "--evidence-digest",
            &digest2,
        ],
    );
    assert_eq!(acked2["ok"], true, "{acked2}");
    assert_eq!(
        coord_json(&s, coord, &["drove", "inspect", "edit", "--run", &run_id, "--since-read"])["mode"],
        "unchanged"
    );

    std::fs::write(owner.join(&id2), "tampered\n").unwrap();
    let drifted = coord_json(&s, coord, &["drove", "inspect", "edit", "--run", &run_id, "--since-read"]);
    assert_eq!(drifted["mode"], "full", "same candidate + changed evidence is never unchanged: {drifted}");
    assert_eq!(drifted["reason"], "candidate evidence drifted since the last read", "{drifted}");
    assert!(drifted["patch"].as_str().unwrap_or("").contains("+tampered"), "{drifted}");
    let digest_t = drifted["evidenceDigest"].as_str().unwrap().to_string();
    assert_ne!(digest_t, digest2, "{drifted}");
    let (_, err) = coord_err(
        &s,
        coord,
        &[
            "drove",
            "inspect",
            "edit",
            "--run",
            &run_id,
            "--record-read",
            "--candidate",
            &id2,
            "--evidence-digest",
            &digest2,
        ],
    );
    assert_eq!(err["error"]["kind"], "evidence_mismatch", "stale digest must not acknowledge drifted evidence: {err}");
    let reacked = coord_json(
        &s,
        coord,
        &[
            "drove",
            "inspect",
            "edit",
            "--run",
            &run_id,
            "--record-read",
            "--candidate",
            &id2,
            "--evidence-digest",
            &digest_t,
        ],
    );
    assert_eq!(reacked["receipt"]["evidenceDigest"], digest_t, "{reacked}");

    // Truncated provider evidence is rejected outright, never silently degraded.
    std::fs::write(owner.join("mode"), "truncate-diff").unwrap();
    let (_, err) = coord_err(&s, coord, &["drove", "inspect", "edit", "--run", &run_id, "--since-read"]);
    assert_eq!(err["error"]["kind"], "evidence_truncated", "{err}");
    std::fs::remove_file(owner.join("mode")).unwrap();

    // Reading and acknowledging never mutated the task.
    let after = s.json(&["drove", "show", &run_id, "--full"]);
    let task_of = |v: &Value| v["tasks"].as_array().unwrap().iter().find(|t| t["id"] == tid.as_str()).unwrap().clone();
    assert_eq!(
        task_of(&before)["executionVersion"],
        task_of(&after)["executionVersion"],
        "reads must not bump execution versions"
    );
}
