//! Drove checkout retention, recovery, occupancy and CLI safety regressions.
use super::*;
use serde_json::Value;
use std::path::Path;

fn show(s: &Session, run: &str) -> Value {
    s.json(&["drove", "show", run, "--full"])
}

fn wait_task_status(s: &Session, run: &str, key: &str, want: &str, timeout_s: u64) {
    wait_until_for("task status", Duration::from_secs(timeout_s), || {
        show(s, run)["tasks"]
            .as_array()
            .and_then(|a| a.iter().find(|t| t["key"] == key))
            .is_some_and(|t| t["status"] == want)
    });
}

#[test]
fn failed_worker_edits_are_restored_by_real_immutable_ref_and_recovery_cli_works() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    configure_fake_coder(&s);
    let repo = s.root.join("retention-restore-repo");
    delivery::init(&repo);
    let marker = s.root.join("retention-fail-once");

    let plan = s.root.join("retention-restore.json");
    let script = format!(
        "SH:if [ ! -f '{marker}' ]; then touch '{marker}'; printf 'normal\\n' > recovered.txt; herdr2 drove worker patch-export; herdr2 drove worker done --outcome failed --reason 'first attempt failed'; else test \"$(cat recovered.txt)\" = normal && printf 'second\\n' >> recovered.txt && herdr2 drove worker patch-export && herdr2 drove worker done --outcome done --summary 'restored and finished'; fi",
        marker = marker.display()
    );
    std::fs::write(
        &plan,
        json!({
            "maxConcurrency": 1,
            "tasks": [{
                "key": "flaky",
                "title": "Flaky worker",
                "role": "coder",
                "retryOnWorkerReported": true,
                "isolation": "worktree",
                "spec": {
                    "target": "recovered.txt",
                    "change": script,
                    "acceptance": "recovered.txt restored and merged"
                }
            }]
        })
        .to_string(),
    )
    .unwrap();
    let started = s.json(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", plan.to_str().unwrap()]);
    let run = started["run"]["id"].as_str().unwrap().to_owned();
    wait_task_status(&s, &run, "flaky", "awaiting_approval", 25);

    let snap = show(&s, &run);
    let task = snap["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "flaky").unwrap();
    assert_eq!(task["status"], "awaiting_approval", "{task}");
    let attempts: Vec<&Value> =
        snap["attempts"].as_array().unwrap().iter().filter(|a| a["taskId"] == task["id"]).collect();
    assert_eq!(attempts.len(), 2, "worker failure should auto-retry once: {attempts:?}");
    assert_eq!(attempts[0]["outcome"], "failed", "{attempts:?}");
    assert!(attempts[0]["failure"]["message"].as_str().unwrap_or("").contains("Recovery:"));
    let worktree = Path::new(task["delivery"]["worktree"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(worktree.join("recovered.txt")).unwrap(), "normal\nsecond\n");

    // The immutable ref recorded by the failed attempt is the one used to restore the retry;
    // cleanup/warm-refresh must not allocate a duplicate recovery ref for the same content.
    let refs = delivery::git(&repo, &["for-each-ref", "--format=%(refname)", "refs/herdr2/recovery/"]);
    let recovery_refs: Vec<&str> = refs.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(recovery_refs.len(), 1, "expected one immutable recovery ref: {recovery_refs:?}");
    let id = recovery_refs[0].strip_prefix("refs/herdr2/recovery/").unwrap();
    assert!(id.starts_with("att_"), "{id}");

    let list = s.json(&["drove", "recovery", "list", "--repo", repo.to_str().unwrap()]);
    let entries = list["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{list}");
    assert_eq!(entries[0]["id"], id);
    let inspected = s.json(&["drove", "recovery", "inspect", id, "--repo", repo.to_str().unwrap()]);
    assert!(inspected["patch"].as_str().unwrap().contains("+normal"), "{inspected}");
    let restored_dir = s.root.join("retention-restored-tree");
    let restored = s.json(&[
        "drove",
        "recovery",
        "restore",
        id,
        "--repo",
        repo.to_str().unwrap(),
        "--to",
        restored_dir.to_str().unwrap(),
    ]);
    assert_eq!(restored["files"], 1, "{restored}");
    assert_eq!(std::fs::read_to_string(restored_dir.join("recovered.txt")).unwrap(), "normal\n");

    // Pair refs stay hidden from the Drove recovery list.
    delivery::git(&repo, &["update-ref", "refs/herdr2/recovery/kept_pair_test", "HEAD"]);
    let list2 = s.json(&["drove", "recovery", "list", "--repo", repo.to_str().unwrap()]);
    assert_eq!(list2["entries"].as_array().unwrap().len(), 1, "{list2}");
    let (_, bad) =
        s.err(&["--json", "drove", "recovery", "inspect", "kept_pair_test", "--repo", repo.to_str().unwrap()]);
    assert_eq!(bad["error"]["kind"], "invalid_params", "{bad}");

    // Merge the candidate so the task settles and the run can be managed through the CLI.
    let candidate = delivery::candidate(task).to_owned();
    s.json(&["drove", "merge", task["id"].as_str().unwrap(), "--candidate", &candidate]);
    assert_eq!(std::fs::read_to_string(repo.join("recovered.txt")).unwrap(), "normal\nsecond\n");
}

#[test]
fn failed_worker_uncovered_files_block_auto_retry_survive_gc_and_cancel_quarantine() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    configure_fake_coder(&s);
    let repo = s.root.join("retention-uncovered-repo");
    delivery::init(&repo);
    std::fs::write(repo.join(".gitignore"), "ignored.txt\n.env\n").unwrap();
    delivery::git(&repo, &["add", ".gitignore"]);
    delivery::git(&repo, &["commit", "-m", "ignore secrets"]);

    let plan = s.root.join("retention-uncovered.json");
    std::fs::write(
        &plan,
        json!({
            "maxConcurrency": 1,
            "tasks": [{
                "key": "dirty",
                "title": "Dirty worker",
                "role": "coder",
                "retryOnWorkerReported": true,
                "isolation": "worktree",
                "spec": {
                    "target": "normal.txt",
                    "change": "SH:printf 'normal\\n' > normal.txt && printf 'secret\\n' > .env && printf 'ignored\\n' > ignored.txt && printf 'staged\\n' > split.txt && git add split.txt && printf 'working\\n' > split.txt && herdr2 drove worker done --outcome failed --reason 'has uncovered changes'",
                    "acceptance": "retained for manual resolution"
                }
            }]
        })
        .to_string(),
    )
    .unwrap();
    let started = s.json(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", plan.to_str().unwrap()]);
    let run = started["run"]["id"].as_str().unwrap().to_owned();
    wait_task_status(&s, &run, "dirty", "failed", 15);

    let snap = show(&s, &run);
    let task = snap["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "dirty").unwrap();
    let tid = task["id"].as_str().unwrap().to_owned();
    assert_eq!(task["execPhase"], "rework", "uncovered failure must preserve the checkout for rework: {task}");
    assert_eq!(task["failures"], 1);
    let attempts: Vec<&Value> =
        snap["attempts"].as_array().unwrap().iter().filter(|a| a["taskId"] == task["id"]).collect();
    assert_eq!(attempts.len(), 1, "uncovered edits must not be auto-retried: {attempts:?}");
    let fail_msg = attempts[0]["failure"]["message"].as_str().unwrap_or("");
    assert!(fail_msg.contains("uncovered paths prevent automatic cleanup"), "{fail_msg}");
    let worktree = Path::new(task["delivery"]["worktree"].as_str().unwrap()).to_path_buf();
    assert!(worktree.is_dir(), "retained checkout must stay on disk");
    assert_eq!(std::fs::read_to_string(worktree.join("normal.txt")).unwrap(), "normal\n");
    assert_eq!(std::fs::read_to_string(worktree.join(".env")).unwrap(), "secret\n");
    assert_eq!(std::fs::read_to_string(worktree.join("ignored.txt")).unwrap(), "ignored\n");
    assert_eq!(std::fs::read_to_string(worktree.join("split.txt")).unwrap(), "working\n");
    assert_eq!(delivery::git(&worktree, &["show", ":split.txt"]), "staged");
    let refs_before = delivery::git(&repo, &["for-each-ref", "--format=%(refname)", "refs/herdr2/recovery/"]);
    assert!(refs_before.lines().any(|l| l.contains("refs/herdr2/recovery/att_")), "{refs_before}");

    // Preview/apply GC must not release an active reserved checkout.
    let dry = s.json(&["drove", "gc", "--dry-run", "--run", &run]);
    assert_eq!(dry["dryRun"], true, "{dry}");
    let inv = s.json(&["drove", "worktrees", "--run", &run]);
    assert!(
        inv["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| { r["path"] == worktree.to_str().unwrap() && r["state"] == "reserved" && r["eligible"] == false }),
        "{inv}"
    );
    assert!(worktree.is_dir(), "gc dry-run must not touch files");
    s.json(&["drove", "gc", "--apply", "--run", &run]);
    assert!(worktree.is_dir(), "gc --apply must not delete a reserved checkout");

    // Manual retry of a Rework task keeps the retained checkout and all uncovered files.
    s.json(&["drove", "retry", "dirty", "--run", &run, "--hint", "still here"]);
    wait_until_for("manual retry settled", Duration::from_secs(15), || {
        show(&s, &run)["tasks"]
            .as_array()
            .and_then(|a| a.iter().find(|t| t["key"] == "dirty"))
            .is_some_and(|t| matches!(t["status"].as_str(), Some("awaiting_approval" | "failed")))
    });
    let snap = show(&s, &run);
    let task = snap["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "dirty").unwrap();
    // The fake worker script runs again and writes the same uncovered files in the same checkout.
    assert_eq!(task["delivery"]["worktree"], worktree.to_str().unwrap(), "{task}");
    assert!(worktree.join(".env").is_file());

    // Cancelling the retained task retires the checkout through quarantine, preserving every file.
    s.json(&["drove", "cancel", &tid, "--run", &run]);
    let inv = s.json(&["drove", "worktrees", "--run", &run]);
    let row = inv["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == worktree.to_str().unwrap())
        .expect("retired checkout row")
        .clone();
    assert_eq!(row["state"], "quarantined", "{row}");
    assert!(row["uncovered"].as_array().is_some_and(|u| !u.is_empty()), "{row}");
    assert!(row["fingerprint"].is_string(), "{row}");
    assert!(worktree.join(".env").is_file() && worktree.join("ignored.txt").is_file());
    assert!(worktree.join("normal.txt").is_file());

    let refs_after = delivery::git(&repo, &["for-each-ref", "--format=%(refname)", "refs/herdr2/recovery/"]);
    let count_after = refs_after.lines().filter(|l| !l.trim().is_empty()).count();
    assert!(count_after >= 1, "{refs_after}");
    // Retrying GC keeps the quarantine and does not delete files or duplicate identical refs.
    let applied = s.json(&["drove", "gc", "--apply", "--run", &run]);
    assert!(
        applied["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| { r["path"] == worktree.to_str().unwrap() && r["state"] == "quarantined" }),
        "{applied}"
    );
    assert!(worktree.join(".env").is_file() && worktree.join("ignored.txt").is_file());
    let refs_again = delivery::git(&repo, &["for-each-ref", "--format=%(refname)", "refs/herdr2/recovery/"]);
    let count_again = refs_again.lines().filter(|l| !l.trim().is_empty()).count();
    assert_eq!(count_again, count_after, "retry should reuse immutable refs: {refs_after:?} -> {refs_again:?}");
}

#[test]
fn orphan_inventory_is_read_only_worker_guarded_and_spoof_paths_never_release() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let repo = s.root.join("retention-inventory-repo");
    delivery::init(&repo);

    // A pre-existing unclaimed directory under the managed root shows up read-only as an orphan.
    let state_dir = s.root.join("state/herdr2/test/drove");
    let orphan_dir = state_dir.join("worktrees").join("run_orphan").join("repo-wt_orphan");
    std::fs::create_dir_all(&orphan_dir).unwrap();
    std::fs::write(orphan_dir.join("keep.txt"), "keep\n").unwrap();
    let orphan_str = orphan_dir.to_string_lossy().into_owned();

    let inv = s.json(&["drove", "worktrees"]);
    let row = inv["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == orphan_str.as_str())
        .expect("orphan row")
        .clone();
    assert_eq!(row["state"], "orphan", "{row}");
    assert_eq!(row["eligible"], false, "{row}");
    assert!(
        row["reason"].as_str().unwrap_or("").contains("orphan") || row["reason"] == "unknown_unmarked_directory",
        "{row}"
    );
    let gc = s.json(&["drove", "gc", "--apply"]);
    assert!(gc["worktrees"].as_array().unwrap().iter().any(|r| r["path"] == orphan_str.as_str()), "{gc}");
    assert!(orphan_dir.join("keep.txt").is_file(), "gc --apply must never delete an orphan");

    // Path-spoofed retired entries cannot cause deletion outside the managed root.
    let victim = s.root.join("victim-outside");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::write(victim.join("precious.txt"), "do not delete\n").unwrap();
    let spoof_plan = s.root.join("retention-spoof.json");
    std::fs::write(
        &spoof_plan,
        json!({"tasks":[{"key":"spoof","title":"Spoof","kind":"exec",
            "exec":{"cmd":"echo ok"},"spec":{"target":"out","change":"noop","acceptance":"ok"}}]})
        .to_string(),
    )
    .unwrap();
    let started = s.json(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", spoof_plan.to_str().unwrap()]);
    let run = started["run"]["id"].as_str().unwrap().to_owned();
    wait_until_for("spoof task settled", Duration::from_secs(15), || {
        show(&s, &run)["tasks"].as_array().is_some_and(|a| {
            a.iter().all(|t| matches!(t["status"].as_str(), Some("awaiting_approval" | "succeeded" | "failed")))
        })
    });
    // Stop the daemon, inject a spoofed retirement ledger entry, and restart so Core loads it.
    assert!(s.cmd().args(["server", "stop"]).output().unwrap().status.success());
    wait_until_for("daemon stopped", Duration::from_secs(5), || !s.connect_ok());
    std::thread::sleep(Duration::from_millis(150));
    let state_file = state_dir.join("state.json");
    let mut state: Value = serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap()).unwrap();
    state["checkouts"]["retired"][victim.to_string_lossy().as_ref()] = json!({
        "runId": run,
        "path": victim.to_string_lossy(),
        "state": "waiting",
        "refs": [],
        "marker": "repo=/tmp/not-real\nbase=0000000000000000000000000000000000000000\n",
        "owner": repo.to_string_lossy(),
        "base": "0000000000000000000000000000000000000000",
        "providerConcluded": false,
        "attempts": 0,
        "retryAtMs": 0,
        "reason": ""
    });
    std::fs::write(&state_file, serde_json::to_vec(&state).unwrap()).unwrap();
    let inv2 = s.json(&["drove", "worktrees"]);
    let row2 = inv2["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == victim.to_string_lossy().as_ref())
        .expect("spoofed row is reported but not eligible")
        .clone();
    assert_eq!(row2["eligible"], false, "{row2}");
    s.json(&["drove", "gc", "--apply"]);
    assert_eq!(std::fs::read_to_string(victim.join("precious.txt")).unwrap(), "do not delete\n");

    // Worker CLI environment is fenced from maintenance commands.
    for args in [
        vec!["--json", "drove", "worktrees"],
        vec!["--json", "drove", "gc", "--apply"],
        vec!["--json", "drove", "recovery", "list", "--repo", repo.to_str().unwrap()],
    ] {
        let out = s.cmd().env("H2_DROVE_WORKER_ID", "wkr_test").args(&args).output().unwrap();
        assert!(!out.status.success(), "{args:?} must reject workers");
        assert!(String::from_utf8_lossy(&out.stderr).contains("Worker cannot maintain checkouts"), "{out:?}");
    }
    let (_, bad_run) = s.err(&["--json", "drove", "worktrees", "--run", "../escape"]);
    assert_eq!(bad_run["error"]["kind"], "invalid_params", "{bad_run}");

    // Worktrees maintenance is internal-admin only over HTTP too.
    let (port, _) = wait_web_port(&s);
    let web_tok = read_web_token(port);
    let denied = http_req(port, "GET", "/api/worktrees", &[], None);
    assert_eq!(denied.status, 403, "{}", denied.body);
    let denied_worker = http_req(port, "GET", "/api/worktrees", &[("x-drove-worker-token", "wkr_test")], None);
    assert_eq!(denied_worker.status, 403, "{}", denied_worker.body);
    let denied_web = http_req(port, "GET", "/api/worktrees", &[("x-drove-token", &web_tok)], None);
    assert_eq!(denied_web.status, 403, "{}", denied_web.body);
}

#[test]
fn provider_v2_quarantines_uncovered_files_and_releases_after_explicit_retry() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let owner = workspace::fixture(&s);
    workspace::trust(&s, &owner);
    std::fs::write(owner.join("mode"), "v2").unwrap();
    let plan = s.root.join("provider-retention.json");
    std::fs::write(
        &plan,
        json!({"objective":"provider retention","tasks":[{
            "key":"edit","kind":"exec","title":"write note","isolation":"worktree",
            "exec":{"cmd":"echo test > note"},
            "spec":{"target":"doc/note","change":"add note","acceptance":"test"}
        }]})
        .to_string(),
    )
    .unwrap();
    let started = s.json(&["drove", "plan", "--file", plan.to_str().unwrap(), "--cwd", owner.to_str().unwrap()]);
    let run = started["run"]["id"].as_str().unwrap().to_owned();
    wait_task_status(&s, &run, "edit", "awaiting_approval", 15);
    let snap = show(&s, &run);
    let task = snap["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "edit").unwrap();
    let candidate = delivery::candidate(task).to_owned();
    let worktree = Path::new(task["delivery"]["worktree"].as_str().unwrap()).to_path_buf();
    assert!(worktree.is_dir());
    std::fs::write(worktree.join("secret.txt"), "keep me\n").unwrap();
    s.json(&["drove", "merge", "edit", "--run", &run, "--candidate", &candidate]);
    assert_eq!(std::fs::read_to_string(owner.join("published")).unwrap(), "test\n");
    let (port, _) = wait_web_port(&s);
    let web_tok = read_web_token(port);
    let trashed = http_req(port, "POST", &format!("/api/runs/{run}/trash"), &[("x-drove-token", &web_tok)], None);
    assert_eq!(trashed.status, 200, "trash failed: {}", trashed.body);
    wait_until_for("provider checkout quarantined", Duration::from_secs(10), || {
        let inv = s.json(&["drove", "worktrees", "--run", &run]);
        inv["worktrees"].as_array().is_some_and(|rows| {
            rows.iter().any(|r| r["path"] == worktree.to_string_lossy().as_ref() && r["state"] == "quarantined")
        })
    });
    let inv = s.json(&["drove", "worktrees", "--run", &run]);
    let row = inv["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == worktree.to_string_lossy().as_ref())
        .unwrap()
        .clone();
    assert!(row["uncovered"].as_array().is_some_and(|u| u.iter().any(|v| v["path"] == "secret.txt")), "{row}");
    assert!(worktree.join("secret.txt").is_file(), "uncovered provider file must be preserved");
    let calls = std::fs::read_to_string(owner.join("calls")).unwrap();
    assert!(calls.contains("inspect-release"), "{calls}");

    std::fs::remove_file(worktree.join("secret.txt")).unwrap();
    let released = s.json(&["drove", "gc", "--apply", "--run", &run]);
    assert!(
        released["worktrees"].as_array().unwrap().iter().all(|r| r["path"] != worktree.to_string_lossy().as_ref()),
        "released provider checkout should leave the retired ledger without refs: {released}"
    );
    assert!(!worktree.exists(), "provider v2 release-if-unchanged should remove checkout");
    let calls = std::fs::read_to_string(owner.join("calls")).unwrap();
    assert!(calls.contains("release-if-unchanged"), "{calls}");
}

fn warm_run_with_checkout(s: &Session, repo: &Path, tag: &str) -> (String, String, std::path::PathBuf) {
    let plan = s.root.join(format!("warm-{tag}.json"));
    std::fs::write(
        &plan,
        json!({"objective":"warm checkout","maxConcurrency":1,"tasks":[{
            "key":"warm","title":"Warm","role":"coder","isolation":"worktree",
            "spec":{"target":"noop","change":"SH:herdr2 drove worker done --outcome done --no-changes --summary warm","acceptance":"warm"}
        }]})
        .to_string(),
    )
    .unwrap();
    let started = s.json(&["drove", "plan", "--cwd", repo.to_str().unwrap(), "--file", plan.to_str().unwrap()]);
    let run = started["run"]["id"].as_str().unwrap().to_owned();
    wait_task_status(s, &run, "warm", "succeeded", 20);
    wait_until_for("warm worker idle with checkout", Duration::from_secs(10), || {
        show(s, &run)["workers"].as_array().is_some_and(|workers| {
            workers.iter().any(|w| {
                w["role"] == "coder"
                    && w["state"] == "idle"
                    && w["worktree"].as_str().is_some_and(|p| !p.is_empty())
                    && w["h2Agent"].is_string()
            })
        })
    });
    let snap = show(s, &run);
    let worker = snap["workers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["role"] == "coder" && w["state"] == "idle" && w["worktree"].is_string())
        .unwrap();
    let worker_id = worker["id"].as_str().unwrap().to_owned();
    let worktree = std::path::PathBuf::from(worker["worktree"].as_str().unwrap());
    (run, worker_id, worktree)
}

fn add_second_no_change_task(s: &Session, run: &str, tag: &str) {
    let file = s.root.join(format!("second-{tag}.json"));
    std::fs::write(
        &file,
        json!({"tasks":[{
            "key":"second","title":"Second","role":"coder","isolation":"worktree",
            "spec":{"target":"noop","change":"SH:herdr2 drove worker done --outcome done --no-changes --summary second","acceptance":"second"}
        }]})
        .to_string(),
    )
    .unwrap();
    s.json(&["drove", "add", "--run", run, "--file", file.to_str().unwrap()]);
    wait_task_status(s, run, "second", "succeeded", 20);
}

fn assert_new_checkout_allocated(s: &Session, run: &str, old_wt: &Path) {
    let snap = show(s, run);
    let workers = snap["workers"].as_array().unwrap();
    let old = old_wt.to_string_lossy();
    assert!(
        !workers.iter().any(|w| {
            !matches!(w["state"].as_str(), Some("closed" | "dead")) && w["worktree"].as_str() == Some(old.as_ref())
        }),
        "occupied checkout must not be reused by an active worker: {workers:?}"
    );
    assert!(
        workers.iter().any(|w| {
            w["state"] == "idle" && w["worktree"].as_str().is_some_and(|p| !p.is_empty() && p != old.as_ref())
        }),
        "a fresh checkout must be allocated for the new task: {workers:?}"
    );
}

#[test]
fn hot_reuse_blocks_foreign_terminal_or_agent_occupancy_and_exempts_only_owner() {
    for occupant in ["terminal", "agent"] {
        let s = drove_session();
        let _ = wait_web_port(&s);
        configure_fake_coder(&s);
        let repo = s.root.join(format!("reuse-{occupant}-repo"));
        delivery::init(&repo);
        let (run, _worker_id, warm_wt) = warm_run_with_checkout(&s, &repo, occupant);
        std::fs::write(warm_wt.join("sentinel.txt"), "do-not-reset\n").unwrap();

        let foreign = if occupant == "terminal" {
            let term = spawn_mock_claude_terminal(&s, warm_wt.to_str().unwrap());
            wait_until_for("occupying terminal live", Duration::from_secs(10), || {
                s.json(&["ls"])["terminals"]
                    .as_array()
                    .is_some_and(|ts| ts.iter().any(|t| t["address"] == term.as_str() && t["state"] == "live"))
            });
            term
        } else {
            let agent = run_fake(&s, &["--cwd", warm_wt.to_str().unwrap(), "--prompt", "HOLD"]);
            wait_until_for("occupying agent live", Duration::from_secs(10), || {
                s.json(&["get", &agent])["state"] == "live"
            });
            agent
        };

        add_second_no_change_task(&s, &run, occupant);
        assert_new_checkout_allocated(&s, &run, &warm_wt);
        assert_eq!(
            std::fs::read_to_string(warm_wt.join("sentinel.txt")).unwrap(),
            "do-not-reset\n",
            "{occupant} occupancy must prevent resetting the warm checkout"
        );
        wait_until_for("occupied checkout held for release", Duration::from_secs(10), || {
            let inv = s.json(&["drove", "worktrees", "--run", &run]);
            inv["worktrees"].as_array().is_some_and(|rows| {
                rows.iter().any(|r| {
                    r["path"] == warm_wt.to_string_lossy().as_ref() && r["state"] == "waiting" && r["held"] == true
                })
            })
        });
        let _ = s.cmd().args(["kill", &foreign]).output();
    }
}

#[test]
fn hot_reuse_requires_managed_nonsymlink_checkout_and_falls_back_to_new() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    configure_fake_coder(&s);
    let repo = s.root.join("reuse-symlink-repo");
    delivery::init(&repo);
    let (run, _worker_id, warm_wt) = warm_run_with_checkout(&s, &repo, "symlink");
    std::fs::write(warm_wt.join("sentinel.txt"), "kept\n").unwrap();
    let moved = warm_wt.with_file_name("moved-warm-checkout");
    std::fs::rename(&warm_wt, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &warm_wt).unwrap();

    add_second_no_change_task(&s, &run, "symlink");
    assert_new_checkout_allocated(&s, &run, &warm_wt);
    assert!(warm_wt.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read_to_string(moved.join("sentinel.txt")).unwrap(), "kept\n");
}

#[test]
fn marked_unregistered_orphan_survives_same_run_trash_and_gc() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    configure_fake_coder(&s);
    let repo = s.root.join("orphan-marked-repo");
    delivery::init(&repo);
    let (run, _worker_id, _warm_wt) = warm_run_with_checkout(&s, &repo, "orphan-trash");

    let state_dir = s.root.join("state/herdr2/test/drove");
    let orphan = state_dir.join("worktrees").join(&run).join("herdr2-wt-marked-orphan");
    let head = delivery::git(&repo, &["rev-parse", "HEAD"]);
    delivery::git(&repo, &["worktree", "add", "--detach", orphan.to_str().unwrap(), head.as_str()]);
    let dot = std::fs::read_to_string(orphan.join(".git")).unwrap();
    let admin_rel = dot.trim_end().strip_prefix("gitdir: ").expect("worktree gitdir");
    let admin =
        if Path::new(admin_rel).is_absolute() { std::path::PathBuf::from(admin_rel) } else { orphan.join(admin_rel) };
    let canonical_repo = repo.canonicalize().unwrap();
    std::fs::write(
        admin.join("herdr2-owned"),
        format!("repo={}\nbase={head}\ncreated=orphan-regression\n", canonical_repo.display()),
    )
    .unwrap();
    std::fs::write(admin.join("herdr2-base"), format!("{head}\n")).unwrap();
    std::fs::write(orphan.join("keep.txt"), "orphan data\n").unwrap();
    let orphan_str = orphan.to_string_lossy().into_owned();

    let before = s.json(&["drove", "worktrees"]);
    let row = before["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == orphan_str.as_str())
        .expect("marked orphan row")
        .clone();
    assert_eq!(row["state"], "orphan", "{row}");
    assert_eq!(row["eligible"], false, "{row}");
    assert_eq!(row["reason"], "untracked_on_disk_orphan", "{row}");

    let (port, _) = wait_web_port(&s);
    let web_tok = read_web_token(port);
    let trashed = http_req(port, "POST", &format!("/api/runs/{run}/trash"), &[("x-drove-token", &web_tok)], None);
    assert_eq!(trashed.status, 200, "trash failed: {}", trashed.body);
    assert!(orphan.is_dir(), "trash must not retire an untracked marked orphan");
    assert_eq!(std::fs::read_to_string(orphan.join("keep.txt")).unwrap(), "orphan data\n");
    let worktrees = delivery::git(&repo, &["worktree", "list", "--porcelain"]);
    assert!(worktrees.contains(orphan_str.as_str()), "orphan registration must stay: {worktrees}");
    let after_trash = s.json(&["drove", "worktrees"]);
    assert!(
        after_trash["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["path"] == orphan_str.as_str() && r["state"] == "orphan"),
        "{after_trash}"
    );
    s.json(&["drove", "gc", "--apply"]);
    assert!(orphan.is_dir(), "gc --apply must not delete an untracked marked orphan");
    assert_eq!(std::fs::read_to_string(orphan.join("keep.txt")).unwrap(), "orphan data\n");
    let worktrees = delivery::git(&repo, &["worktree", "list", "--porcelain"]);
    assert!(worktrees.contains(orphan_str.as_str()), "orphan registration must stay after gc: {worktrees}");
}

#[test]
fn missing_provider_checkout_is_unverified_without_remote_release() {
    let s = drove_session();
    let _ = wait_web_port(&s);
    let owner = workspace::fixture(&s);
    workspace::trust(&s, &owner);
    std::fs::write(owner.join("mode"), "v2").unwrap();
    let plan = s.root.join("provider-missing.json");
    std::fs::write(
        &plan,
        json!({"objective":"provider missing","tasks":[{
            "key":"edit","kind":"exec","title":"write note","isolation":"worktree",
            "exec":{"cmd":"echo test > note"},
            "spec":{"target":"doc/note","change":"add note","acceptance":"test"}
        }]})
        .to_string(),
    )
    .unwrap();
    let started = s.json(&["drove", "plan", "--file", plan.to_str().unwrap(), "--cwd", owner.to_str().unwrap()]);
    let run = started["run"]["id"].as_str().unwrap().to_owned();
    wait_task_status(&s, &run, "edit", "awaiting_approval", 15);
    let snap = show(&s, &run);
    let task = snap["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "edit").unwrap();
    let candidate = delivery::candidate(task).to_owned();
    let worktree = std::path::PathBuf::from(task["delivery"]["worktree"].as_str().unwrap());
    std::fs::write(worktree.join("secret.txt"), "uncovered\n").unwrap();
    s.json(&["drove", "merge", "edit", "--run", &run, "--candidate", &candidate]);
    wait_until_for("provider checkout quarantined", Duration::from_secs(10), || {
        let inv = s.json(&["drove", "worktrees", "--run", &run]);
        inv["worktrees"].as_array().is_some_and(|rows| {
            rows.iter().any(|r| r["path"] == worktree.to_string_lossy().as_ref() && r["state"] == "quarantined")
        })
    });
    let calls_before = std::fs::read_to_string(owner.join("calls")).unwrap();
    std::fs::remove_dir_all(&worktree).unwrap();
    assert!(!worktree.exists());

    let gc = s.json(&["drove", "gc", "--apply", "--run", &run]);
    let row = gc["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == worktree.to_string_lossy().as_ref())
        .expect("retired provider row")
        .clone();
    assert_eq!(row["state"], "unverified", "{row}");
    assert_eq!(row["eligible"], false, "{row}");
    assert!(row["reason"].as_str().unwrap_or("").contains("missing locally"), "{row}");
    let calls_after = std::fs::read_to_string(owner.join("calls")).unwrap();
    assert_eq!(calls_after, calls_before, "missing local provider checkout must not invoke remote release");
}
