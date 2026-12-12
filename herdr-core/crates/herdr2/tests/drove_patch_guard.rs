mod common;

use common::*;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

fn drove_session() -> Session {
    let mut s = Session::new();
    s.env.push(("H2_DROVE_NO_OPEN".into(), "1".into()));
    s.env.push(("H2_DROVE_PORT".into(), "0".into()));
    s
}

fn wait_web_port(s: &Session) -> u16 {
    let mut port = 0u16;
    wait_until("drove web port", || {
        let cfg = s.json(&["drove", "settings"]);
        port = cfg["webPort"].as_u64().unwrap_or(0) as u16;
        port > 0
    });
    port
}

fn init_git_repo_with_file(dir: &Path, filename: &str, content: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Drove Test")
            .env("GIT_AUTHOR_EMAIL", "test@drove.local")
            .env("GIT_COMMITTER_NAME", "Drove Test")
            .env("GIT_COMMITTER_EMAIL", "test@drove.local")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    };
    run_git(&["init", "-b", "main"]);
    std::fs::write(dir.join(filename), content).unwrap();
    run_git(&["add", filename]);
    run_git(&["commit", "-m", "init"]);
}

fn read_review_prompt_log(plan_path: &Path) -> Vec<String> {
    let log_path = std::path::PathBuf::from(format!("{}.log", plan_path.display()));
    let Ok(raw) = std::fs::read_to_string(&log_path) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|v| v["prompt"].as_str().map(String::from))
        .collect()
}

fn configure_drove_roles(s: &Session, rev_plan_path: &Path) {
    let coder_spec = fake_acp_spec();
    let rev_spec = format!("python3 {} --review-plan {}", fake_acp_path(), rev_plan_path.display());
    let req_file = s.root.join("drove-rev-roles.json");
    std::fs::write(
        &req_file,
        serde_json::to_vec(&json!({
            "roles": {
                "coder": {
                    "label": "Coder",
                    "access": "writable",
                    "primary": { "agent": coder_spec, "effort": "high" },
                    "fallbacks": []
                },
                "reviewer": {
                    "label": "Reviewer",
                    "access": "readonly",
                    "primary": { "agent": rev_spec, "effort": "high" },
                    "fallbacks": []
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    s.json(&["drove", "settings-set", "--file", req_file.to_str().unwrap(), "--consume"]);
}

#[test]
fn drove_blocks_false_no_changes_stale_post_verify_and_incomplete_patches_and_surfaces_diff_on_inspect() {
    let s = drove_session();
    let _ = wait_web_port(&s);

    let local_repo = s.root.join("guard_local_repo");
    init_git_repo_with_file(&local_repo, "fix.rs", "pub fn calc() -> i32 { 0 }\n");

    let remote_fw = s.root.join("guard_remote/frameworks/base");
    let remote_vendor = s.root.join("guard_remote/vendor/Tran");
    init_git_repo_with_file(&remote_fw, "WindowState.java", "class WindowState { int v = 1; }\n");
    init_git_repo_with_file(&remote_vendor, "TranService.java", "class TranService { int v = 1; }\n");
    std::fs::write(remote_fw.join("PreDirty.java"), "class PreDirty {}\n").unwrap();

    let rev_plan = s.root.join("guard_rev_plan.json");
    std::fs::write(
        &rev_plan,
        serde_json::to_vec(&json!([
            { "verdict": "approved", "summary": "local stale guard verified", "findings": [] },
            { "verdict": "approved", "summary": "remote stdin + append verified", "findings": [] }
        ]))
        .unwrap(),
    )
    .unwrap();
    configure_drove_roles(&s, &rev_plan);

    // Script 1: local edits + false `--no-changes` rejection + post-verify stale `.patch` rejection.
    let local_script = s.root.join("author_local_guard.py");
    std::fs::write(
        &local_script,
        r#"import subprocess, time

# 1. Edit `fix.rs` (V1_BROKEN) and try `--no-changes` -> MUST fail with 422 missing_patch!
open("fix.rs", "w").write("pub fn calc() -> i32 { 1 } // V1_BROKEN\n")
false_nc = subprocess.run(
    ["herdr2", "--json", "drove", "worker", "done", "--outcome", "done", "--no-changes", "--summary", "lied no changes"],
    capture_output=True, text=True,
)
assert false_nc.returncode != 0 and "missing_patch" in (false_nc.stdout + false_nc.stderr), f"expected false no-changes block: {false_nc}"

# 2. Export V1_BROKEN patch, call `done` -> fails `spec.verify` (`grep -q V2_FIXED fix.rs`).
subprocess.check_call(["herdr2", "drove", "worker", "patch-export", "--files", "fix.rs"])
v1_done = subprocess.run(
    ["herdr2", "--json", "drove", "worker", "done", "--outcome", "done", "--summary", "v1 try"],
    capture_output=True, text=True,
)
assert v1_done.returncode != 0 and "verify_failed" in (v1_done.stdout + v1_done.stderr), f"expected verify_failed: {v1_done}"

# 3. Fix `fix.rs` to `V2_FIXED` WITHOUT re-running `patch-export` -> MUST fail with 422 missing_patch (stale patch)!
time.sleep(0.05)
open("fix.rs", "w").write("pub fn calc() -> i32 { 2 } // V2_FIXED\n")
stale = subprocess.run(
    ["herdr2", "--json", "drove", "worker", "done", "--outcome", "done", "--summary", "forgot refresh after verify fail"],
    capture_output=True, text=True,
)
assert stale.returncode != 0 and "Stale diff patch" in (stale.stdout + stale.stderr), f"expected stale patch block: {stale}"

# 4. Refresh `patch-export` and succeed!
subprocess.check_call(["herdr2", "drove", "worker", "patch-export", "--files", "fix.rs"])
subprocess.check_call(["herdr2", "drove", "worker", "done", "--outcome", "done", "--summary", "fixed v2"])
"#,
    )
    .unwrap();

    // Script 2: multi-repo remote diff using `--files` + `--stdin --append` + incomplete `--files` check.
    let remote_script = s.root.join("author_remote_guard.py");
    std::fs::write(
        &remote_script,
        format!(
            r#"import os, subprocess, tempfile

fw = {fw:?}
vendor = {vendor:?}

open(os.path.join(fw, "WindowState.java"), "w").write("class WindowState {{ int v = 2; // FW_SCOPED_OK }}\n")
open(os.path.join(vendor, "NewHelper.java"), "w").write("class NewHelper {{ // VENDOR_STDIN_OK }}\n")

# 1. Export ONLY `fw` via `patch-export <fw> --files frameworks/base/WindowState.java` (omitting `patch-init` to test HEAD^tree + --files scoping).
subprocess.check_call(["herdr2", "drove", "worker", "patch-export", fw, "--files", "frameworks/base/WindowState.java"])

# 2. Declare BOTH files in `--files` while patch only covers `fw` -> MUST reject once with 422 Incomplete diff patch!
inc = subprocess.run(
    [
        "herdr2", "--json", "drove", "worker", "done", "--outcome", "done",
        "--files", "frameworks/base/WindowState.java,vendor/Tran/NewHelper.java",
        "--summary", "partial export",
    ],
    capture_output=True, text=True,
)
assert inc.returncode != 0 and "Incomplete diff patch" in (inc.stdout + inc.stderr), f"expected incomplete patch block: {{inc}}"

# 3. Pipe `vendor` git diff into `patch-export --stdin --append` (simulating `buildlink exec ... | h2 drove worker patch-export --stdin --append`).
fd, tmp = tempfile.mkstemp()
os.close(fd)
env = os.environ.copy()
env["GIT_INDEX_FILE"] = tmp
subprocess.check_call(["git", "-C", vendor, "read-tree", "HEAD"], env=env)
subprocess.check_call(["git", "-C", vendor, "add", "-A"], env=env)
post = subprocess.check_output(["git", "-C", vendor, "write-tree"], env=env, text=True).strip()
head = subprocess.check_output(["git", "-C", vendor, "rev-parse", "--verify", "HEAD^{{tree}}"], text=True).strip()
os.remove(tmp)
vendor_diff = subprocess.check_output(
    ["git", "-C", vendor, "diff", "--src-prefix=a/vendor/Tran/", "--dst-prefix=b/vendor/Tran/", head, post, "--", "NewHelper.java"],
    text=True,
)
subprocess.run(["herdr2", "drove", "worker", "patch-export", "--stdin", "--append"], input=vendor_diff, text=True, check=True)

subprocess.check_call([
    "herdr2", "drove", "worker", "done", "--outcome", "done",
    "--files", "frameworks/base/WindowState.java,vendor/Tran/NewHelper.java",
    "--summary", "both remote repos exported",
])
"#,
            fw = remote_fw.display().to_string(),
            vendor = remote_vendor.display().to_string(),
        ),
    )
    .unwrap();

    // Script 3: exports `.patch` on a remote repo, then fails (`verify` exhausted) — `drove inspect` MUST salvage & expose `patchFile` + `diffExcerpt`!
    let fail_script = s.root.join("author_fail_salvage.py");
    std::fs::write(
        &fail_script,
        r#"import subprocess

subprocess.run(
    ["herdr2", "drove", "worker", "patch-export", "--stdin"],
    input="diff --git a/remote/Salvaged.java b/remote/Salvaged.java\nnew file mode 100644\n--- /dev/null\n+++ b/remote/Salvaged.java\n@@ -0,0 +1 @@\n+class Salvaged { // SALVAGED_ON_FAIL }\n",
    text=True,
    check=True,
)
# Trigger verify failure (`maxRejections: 1`) so the attempt fails and runs `cleanup_attempt`.
res = subprocess.run(["herdr2", "drove", "worker", "done", "--outcome", "done", "--summary", "will fail verify"])
assert res.returncode != 0
"#,
    )
    .unwrap();

    let plan_yaml = s.root.join("guard-plan.yaml");
    std::fs::write(
        &plan_yaml,
        format!(
            "objective: Validate Pair-inspired Drove patch guards and salvage\n\
             tasks:\n  \
               - key: local_guard\n    \
                 title: Local stale and false-no-changes guard\n    \
                 role: coder\n    \
                 review:\n      \
                   maxRounds: 1\n    \
                 spec:\n      \
                   target: fix.rs\n      \
                   verify: \"grep -q V2_FIXED fix.rs\"\n      \
                   change: |\n        \
                     SH:python3 {local_s}\n      \
                   acceptance: V2_FIXED reviewed\n  \
               - key: remote_combo\n    \
                 title: Multi-repo remote scoped + stdin append\n    \
                 role: coder\n    \
                 deps: [local_guard]\n    \
                 review:\n      \
                   maxRounds: 1\n    \
                 spec:\n      \
                   target: WindowState.java, NewHelper.java\n      \
                   change: |\n        \
                     SH:python3 {remote_s}\n      \
                   acceptance: Both remote repos reviewed\n  \
               - key: fail_salvage\n    \
                 title: Failed attempt patch salvage\n    \
                 role: coder\n    \
                 deps: [remote_combo]\n    \
                 maxAttempts: 1\n    \
                 spec:\n      \
                   target: remote/Salvaged.java\n      \
                   verify:\n        \
                     cmd: \"false\"\n        \
                     maxRejections: 1\n      \
                   change: |\n        \
                     SH:python3 {fail_s}\n      \
                   acceptance: Salvaged on failure\n",
            local_s = local_script.display(),
            remote_s = remote_script.display(),
            fail_s = fail_script.display(),
        ),
    )
    .unwrap();

    let planned =
        s.json(&["drove", "plan", "--file", plan_yaml.to_str().unwrap(), "--cwd", local_repo.to_str().unwrap()]);
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();
    let waited = s.json(&["drove", "wait", "--run", &run_id, "--timeout", "25"]);
    assert_eq!(waited["settled"], true, "waited: {waited}");

    let prompts = read_review_prompt_log(&rev_plan);
    assert_eq!(prompts.len(), 2, "expected 2 review prompts");
    // Reviewer 1 saw `V2_FIXED`, NOT the stale `V1_BROKEN` patch!
    assert!(prompts[0].contains("V2_FIXED") && !prompts[0].contains("V1_BROKEN"), "prompt 0:\n{}", prompts[0]);
    // Reviewer 2 saw BOTH remote repos and excluded `PreDirty.java`!
    assert!(prompts[1].contains("FW_SCOPED_OK") && prompts[1].contains("VENDOR_STDIN_OK"), "prompt 1:\n{}", prompts[1]);
    assert!(!prompts[1].contains("PreDirty"), "PreDirty leaked into prompt 1:\n{}", prompts[1]);

    // `h2 drove inspect` exposes `patchFile` and `diffExcerpt` for BOTH succeeded (`remote_combo`) AND failed (`fail_salvage`) tasks!
    let insp_remote = s.json(&["drove", "inspect", "remote_combo", "--run", &run_id]);
    assert!(insp_remote["patchFile"].as_str().is_some_and(|p| p.ends_with(".patch")), "{insp_remote}");
    let exc_remote = insp_remote["diffExcerpt"].as_str().unwrap_or("");
    assert!(exc_remote.contains("FW_SCOPED_OK") && exc_remote.contains("VENDOR_STDIN_OK"), "{insp_remote}");

    let insp_fail = s.json(&["drove", "inspect", "fail_salvage", "--run", &run_id]);
    assert_eq!(insp_fail["task"]["status"], "failed", "{insp_fail}");
    let salvaged_pf = insp_fail["patchFile"].as_str().expect("failed attempt patchFile must be salvaged");
    assert!(std::path::Path::new(salvaged_pf).is_file(), "salvaged artifact exists on disk: {salvaged_pf}");
    assert!(
        insp_fail["diffExcerpt"].as_str().unwrap_or("").contains("SALVAGED_ON_FAIL"),
        "failed attempt diffExcerpt must contain salvaged remote patch: {insp_fail}"
    );
    assert_eq!(insp_fail["filesModified"], json!(["remote/Salvaged.java"]), "{insp_fail}");

    // Also verify:
    // A) Completed ACP edit tool (`WRITE_TOOL`) with clean local workspace blocks lazy first `--no-changes`,
    //    then permits explicit second `--no-changes` confirmation if genuinely reverted;
    // B) `PostHandoffReview` (`h2 drove retry` after 2 rejections where Coordinator fixed `local_repo` directly
    //    before retrying and retried worker passes `--no-changes`) feeds Coordinator's candidate diff + prior findings!
    let ph_rev_plan = s.root.join("post_handoff_rev_plan.json");
    std::fs::write(
        &ph_rev_plan,
        serde_json::to_vec(&json!([
            { "verdict": "changes_requested", "summary": "R1 need overflow check", "findings": [{ "severity": "high", "file": "fix.rs", "message": "Add saturating_add" }] },
            { "verdict": "changes_requested", "summary": "R2 still missing overflow guard", "findings": [{ "severity": "high", "file": "fix.rs", "message": "Use saturating_add(10)" }] },
            { "verdict": "approved", "summary": "Post-handoff Coordinator fix verified", "findings": [] }
        ]))
        .unwrap(),
    )
    .unwrap();
    configure_drove_roles(&s, &ph_rev_plan);

    let ph_script = s.root.join("author_ph.py");
    std::fs::write(
        &ph_script,
        r#"import os, subprocess

# If Coordinator already applied `COORD_DIRECT_FIX`, worker just verifies and passes `--no-changes`!
if "COORD_DIRECT_FIX" in open("fix.rs").read():
    subprocess.check_call(["herdr2", "drove", "worker", "done", "--outcome", "done", "--no-changes", "--summary", "verified coordinator fix"])
else:
    subprocess.check_call(["herdr2", "drove", "worker", "patch-init"])
    open("fix.rs", "w").write("pub fn calc() -> i32 { 3 } // WORKER_R1\n")
    subprocess.check_call(["herdr2", "drove", "worker", "patch-export"])
    r1 = subprocess.run(["herdr2", "drove", "worker", "done", "--outcome", "done", "--summary", "r1"])
    assert r1.returncode != 0
    subprocess.check_call(["herdr2", "drove", "worker", "patch-init"])
    open("fix.rs", "w").write("pub fn calc() -> i32 { 4 } // WORKER_R2\n")
    subprocess.check_call(["herdr2", "drove", "worker", "patch-export"])
    r2 = subprocess.run(["herdr2", "drove", "worker", "done", "--outcome", "done", "--summary", "r2"])
    assert r2.returncode != 0
"#,
    )
    .unwrap();

    let ph_yaml = s.root.join("ph-plan.yaml");
    std::fs::write(
        &ph_yaml,
        format!(
            "objective: Validate remote tool no-changes challenge and PostHandoffReview diff\n\
             tasks:\n  \
               - key: remote_tool_nc\n    \
                 title: Remote write tool blocks first lazy no-changes\n    \
                 role: coder\n    \
                 spec:\n      \
                   target: remote_probe.java\n      \
                   change: |\n        \
                     WRITE_TOOL\n        \
                     SH:! herdr2 drove worker done --outcome done --no-changes --summary \"lazy first try\" && herdr2 drove worker done --outcome done --no-changes --summary \"confirmed reverted to zero net diff\"\n      \
                   acceptance: 1-shot tool challenge enforced\n  \
               - key: ph_task\n    \
                 title: Handoff to coordinator then post-handoff review\n    \
                 role: coder\n    \
                 deps: [remote_tool_nc]\n    \
                 review:\n      \
                   maxRounds: 2\n    \
                 spec:\n      \
                   target: fix.rs\n      \
                   change: |\n        \
                     SH:python3 {ph_s}\n      \
                   acceptance: Coordinator direct fix reviewed\n",
            ph_s = ph_script.display(),
        ),
    )
    .unwrap();

    // Commit current `local_repo` baseline so post-handoff candidate diff against HEAD is crisp.
    assert!(
        Command::new("git").args(["-C", local_repo.to_str().unwrap(), "add", "."]).output().unwrap().status.success()
    );
    assert!(
        Command::new("git")
            .args(["-C", local_repo.to_str().unwrap(), "commit", "-m", "base2"])
            .output()
            .unwrap()
            .status
            .success()
    );

    let planned2 =
        s.json(&["drove", "plan", "--file", ph_yaml.to_str().unwrap(), "--cwd", local_repo.to_str().unwrap()]);
    let run2 = planned2["run"]["id"].as_str().unwrap().to_string();
    let waited2 = s.json(&["drove", "wait", "--run", &run2, "--timeout", "25"]);
    assert_eq!(waited2["settled"], true, "waited2: {waited2}");

    // Escalation inbox message includes `候选改动补丁文件：` path!
    let inbox = s.json(&["drove", "inbox", "--run", &run2]);
    let esc_body = inbox["messages"][0]["body"].as_str().unwrap_or("");
    assert!(
        esc_body.contains("候选改动补丁文件：") && esc_body.contains(".patch"),
        "missing patchFile in escalation:\n{esc_body}"
    );

    // Coordinator fixes `fix.rs` directly in `local_repo` and runs `h2 drove retry ph_task`!
    std::fs::write(local_repo.join("fix.rs"), "pub fn calc() -> i32 { 0i32.saturating_add(10) } // COORD_DIRECT_FIX\n")
        .unwrap();
    s.json(&["drove", "retry", "ph_task", "--run", &run2]);
    let waited3 = s.json(&["drove", "wait", "--run", &run2, "--timeout", "25"]);
    assert_eq!(waited3["settled"], true, "waited3: {waited3}");
    assert_eq!(waited3["tasks"][1]["status"], "succeeded", "{waited3}");

    let ph_prompts = read_review_prompt_log(&ph_rev_plan);
    assert_eq!(ph_prompts.len(), 3, "expected R1, R2, and Post-Handoff R3");
    assert!(
        ph_prompts[2].contains("COORD_DIRECT_FIX") && !ph_prompts[2].contains("No workspace changes"),
        "Post-handoff review prompt must carry Coordinator's candidate diff:\n{}",
        ph_prompts[2]
    );
}

#[cfg(unix)]
#[test]
fn drove_aosp_harness_buildlink_worktree_retires_ephemeral_worker_and_exports_remote_patches() {
    use std::os::unix::fs::PermissionsExt;

    let s = drove_session();
    let remote_aosp = s.root.join("bl_server/aosp");
    let remote_fw = remote_aosp.join("frameworks/base");
    init_git_repo_with_file(&remote_fw, "SidebarService.java", "class SidebarService { int phase = 0; }\n");
    let _ = wait_web_port(&s);

    let harness_dir = s.root.join("sidebar-harness");
    std::fs::create_dir_all(harness_dir.join("bin")).unwrap();
    std::fs::create_dir_all(harness_dir.join(".herdr2")).unwrap();
    std::fs::create_dir_all(harness_dir.join("features/dev-sidebar")).unwrap();
    std::fs::write(harness_dir.join("harness.json"), r#"{"feature":"dev-sidebar"}"#).unwrap();
    std::fs::write(
        harness_dir.join("features/dev-sidebar/repos.tsv"),
        "frameworks/base\tSystem service\n",
    )
    .unwrap();
    std::fs::write(
        harness_dir.join(".harness-target.json"),
        serde_json::to_vec(&json!({
            "mode": "buildlink",
            "profile": "buildlink",
            "remote_root": remote_aosp.display().to_string(),
            "physical_root": remote_aosp.display().to_string(),
            "root_arg": remote_aosp.display().to_string(),
        }))
        .unwrap(),
    )
    .unwrap();

    // Realistic `./bin/harness` simulator for `buildlink` mode (`worktree preflight/add/merge/remove` + `diff --json`).
    let harness_py = s.root.join("harness_sim.py");
    std::fs::write(
        &harness_py,
        format!(
            r#"import hashlib, json, os, shutil, subprocess, sys

MAIN_HARNESS = {main_h:?}
REMOTE_AOSP = {remote_a:?}
REPO_REL = "frameworks/base"
MAIN_REPO = os.path.join(REMOTE_AOSP, REPO_REL)

args = sys.argv[1:]
if args[:2] == ["worktree", "preflight"]:
    print(json.dumps({{"ok": True, "is_aosp": True, "feature": "dev-sidebar", "repos": [REPO_REL]}}))
    sys.exit(0)
if args[:2] == ["worktree", "add"]:
    wt_dir = os.path.abspath(args[2])
    wt_id = os.path.basename(wt_dir)
    remote_wt = f"{{REMOTE_AOSP}}.worktrees/drove-{{wt_id}}"
    remote_wt_repo = os.path.join(remote_wt, REPO_REL)
    os.makedirs(os.path.dirname(remote_wt_repo), exist_ok=True)
    subprocess.check_call(["git", "-C", MAIN_REPO, "worktree", "add", "-q", "-b", f"drove/{{wt_id}}", remote_wt_repo, "HEAD"])
    os.makedirs(wt_dir, exist_ok=True)
    for entry in ("bin", ".herdr2", "harness.json", "features"):
        dst = os.path.join(wt_dir, entry)
        if not os.path.lexists(dst):
            os.symlink(os.path.join(MAIN_HARNESS, entry), dst)
    with open(os.path.join(wt_dir, ".harness-target.json"), "w") as f:
        json.dump({{
            "mode": "buildlink",
            "profile": "buildlink",
            "remote_root": remote_wt,
            "physical_root": remote_wt,
            "primary_remote_root": REMOTE_AOSP,
            "root_arg": remote_wt,
        }}, f)
    with open(os.path.join(wt_dir, ".harness-worktree.json"), "w") as f:
        json.dump({{
            "mode": "buildlink",
            "feature": "dev-sidebar",
            "profile": "buildlink",
            "remote_root": REMOTE_AOSP,
            "remote_worktree": remote_wt,
            "wt_id": wt_id,
            "branch": f"drove/{{wt_id}}",
            "repos": [REPO_REL],
            "repo_worktrees": {{REPO_REL: remote_wt_repo}},
        }}, f)
    print(json.dumps({{"ok": True, "worktree": wt_dir, "remote_worktree": remote_wt}}))
    sys.exit(0)
if args[:2] == ["worktree", "merge"]:
    wt_dir = os.path.abspath(args[2])
    meta = json.load(open(os.path.join(wt_dir, ".harness-worktree.json")))
    wt_repo = meta["repo_worktrees"][REPO_REL]
    br = meta["branch"]
    subprocess.check_call(["git", "-C", wt_repo, "add", "-A"])
    st = subprocess.check_output(["git", "-C", wt_repo, "status", "--porcelain"], text=True).strip()
    changed = []
    if st:
        subprocess.check_call(["git", "-C", wt_repo, "-c", "user.name=Test", "-c", "user.email=t@drove.local", "commit", "-q", "-m", "wt changes"])
        names = subprocess.check_output(["git", "-C", MAIN_REPO, "diff", "--name-only", "HEAD", br], text=True).splitlines()
        changed = [f"{{REPO_REL}}/{{n.strip()}}" for n in names if n.strip()]
        subprocess.check_call(["git", "-C", MAIN_REPO, "merge", "--squash", "-q", br])
        subprocess.check_call(["git", "-C", MAIN_REPO, "-c", "user.name=Test", "-c", "user.email=t@drove.local", "commit", "-q", "-m", "squash merge"])
    subprocess.call(["git", "-C", MAIN_REPO, "worktree", "remove", "--force", wt_repo])
    subprocess.call(["git", "-C", MAIN_REPO, "branch", "-D", br])
    shutil.rmtree(meta["remote_worktree"], ignore_errors=True)
    print(json.dumps({{"ok": True, "status": "merged", "changed_files": changed, "base_diverged": False}}))
    sys.exit(0)
if args[:2] == ["worktree", "remove"]:
    wt_dir = args[-1]
    if os.path.isfile(os.path.join(wt_dir, ".harness-worktree.json")):
        meta = json.load(open(os.path.join(wt_dir, ".harness-worktree.json")))
        wt_repo = meta["repo_worktrees"][REPO_REL]
        subprocess.call(["git", "-C", MAIN_REPO, "worktree", "remove", "--force", wt_repo])
        subprocess.call(["git", "-C", MAIN_REPO, "branch", "-D", meta["branch"]])
        shutil.rmtree(meta["remote_worktree"], ignore_errors=True)
    shutil.rmtree(wt_dir, ignore_errors=True)
    print(json.dumps({{"ok": True}}))
    sys.exit(0)
if args[:1] == ["patch-provider"]:
    req = json.loads(sys.stdin.read())
    wt_dir = req.get("cwd") or os.getcwd()
    repo = MAIN_REPO
    meta_file = os.path.join(wt_dir, ".harness-worktree.json")
    if os.path.isfile(meta_file):
        repo = json.load(open(meta_file))["repo_worktrees"][REPO_REL]
    if req["op"] == "init":
        tree = subprocess.check_output(["git", "-C", repo, "rev-parse", "HEAD^{{tree}}"], text=True).strip()
        print("H2_DROVE_PATCH_JSON:" + json.dumps({{"ok": True, "repos": [{{"label": REPO_REL, "root": repo, "baseline": tree}}]}}))
    elif req["op"] == "diff":
        subprocess.check_call(["git", "-C", repo, "add", "-A"])
        post = subprocess.check_output(["git", "-C", repo, "write-tree"], text=True).strip()
        base = (req.get("entries") or [{{}}])[0].get("baseline") or subprocess.check_output(["git", "-C", repo, "rev-parse", "HEAD^{{tree}}"], text=True).strip()
        diff = subprocess.check_output(["git", "-C", repo, "diff", f"--src-prefix=a/{{REPO_REL}}/", f"--dst-prefix=b/{{REPO_REL}}/", base, post], text=True)
        print("H2_DROVE_PATCH_JSON:" + json.dumps({{"ok": True, "patch": diff, "truncated": False}}))
    sys.exit(0)
if args[:1] == ["diff"]:
    wt_dir = None
    if "--worktree" in args:
        wt_dir = args[args.index("--worktree") + 1]
    elif os.path.isfile(".harness-worktree.json"):
        wt_dir = os.getcwd()
    repo = MAIN_REPO
    if wt_dir and os.path.isfile(os.path.join(wt_dir, ".harness-worktree.json")):
        repo = json.load(open(os.path.join(wt_dir, ".harness-worktree.json")))["repo_worktrees"][REPO_REL]
    tree = subprocess.check_output(["git", "-C", repo, "rev-parse", "HEAD^{{tree}}"], text=True).strip()
    diff = subprocess.check_output(["git", "-C", repo, "diff", f"--src-prefix=a/{{REPO_REL}}/", f"--dst-prefix=b/{{REPO_REL}}/", "HEAD"], text=True)
    names = subprocess.check_output(["git", "-C", repo, "diff", "--name-only", "HEAD"], text=True).splitlines()
    changed = [f"{{REPO_REL}}/{{n.strip()}}" for n in names if n.strip()]
    hashes = {{}}
    for n in names:
        n = n.strip()
        if n:
            p = os.path.join(repo, n)
            hashes[f"{{REPO_REL}}/{{n}}"] = hashlib.sha256(open(p, "rb").read()).hexdigest() if os.path.isfile(p) else "deleted"
    print(json.dumps({{"ok": True, "tree_sha": hashlib.sha256((tree + diff).encode()).hexdigest(), "changed_files": changed, "file_hashes": hashes, "patch": diff}}))
    sys.exit(0)
sys.exit(0)
"#,
            main_h = harness_dir.display().to_string(),
            remote_a = remote_aosp.display().to_string(),
        ),
    )
    .unwrap();
    let harness_bin = harness_dir.join("bin/harness");
    std::fs::write(&harness_bin, format!("#!/usr/bin/env bash\nexec python3 {:?} \"$@\"\n", harness_py.display().to_string()))
        .unwrap();
    std::fs::set_permissions(&harness_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let provider_hook = harness_dir.join(".herdr2/patch-provider");
    std::fs::write(&provider_hook, "#!/usr/bin/env bash\nSCRIPT_DIR=\"$(cd \"$(dirname \"${BASH_SOURCE[0]}\")\" && pwd -P)\"\nexec \"$SCRIPT_DIR/../bin/harness\" patch-provider \"$@\"\n")
        .unwrap();
    std::fs::set_permissions(&provider_hook, std::fs::Permissions::from_mode(0o755)).unwrap();

    let rev_plan = s.root.join("aosp_bl_rev.json");
    std::fs::write(
        &rev_plan,
        serde_json::to_vec(&json!([
            { "verdict": "approved", "summary": "Remote buildlink worktree patch & root rule verified", "findings": [] }
        ]))
        .unwrap(),
    )
    .unwrap();
    configure_drove_roles(&s, &rev_plan);

    let wt_author_py = s.root.join("aosp_wt_author.py");
    std::fs::write(
        &wt_author_py,
        r#"import json, os, subprocess

# 1. Native `patch-init` in AOSP Harness + buildlink isolated worktree!
subprocess.check_call(["herdr2", "drove", "worker", "patch-init"])

# 2. Simulate `buildlink.server_edit` modifying the remote worktree repository.
meta = json.load(open(".harness-worktree.json"))
wt_repo = meta["repo_worktrees"]["frameworks/base"]
open(os.path.join(wt_repo, "SidebarService.java"), "w").write("class SidebarService { int phase = 500; // AOSP_BL_WT_OK }\n")

# 3. Native `patch-export` (no manual shell LEDGER or `--stdin` needed!) + `done`.
subprocess.check_call(["herdr2", "drove", "worker", "patch-export"])
subprocess.check_call(["herdr2", "drove", "worker", "done", "--outcome", "done", "--summary", "updated boot phase in remote worktree"])
"#,
    )
    .unwrap();

    let downstream_py = s.root.join("aosp_downstream.py");
    std::fs::write(
        &downstream_py,
        format!(
            r#"import os, subprocess

# Must run in a live existing `cwd` == main harness dir (NEVER warm-reusing the deleted worktree process!).
cwd = os.path.realpath(os.getcwd())
expected = os.path.realpath({main_h:?})
assert os.path.isdir(cwd) and cwd == expected, f"dangling or wrong cwd: {{cwd}} != {{expected}}"
merged_txt = open(os.path.join({remote_fw:?}, "SidebarService.java")).read()
assert "AOSP_BL_WT_OK" in merged_txt, f"upstream remote worktree not merged: {{merged_txt}}"
subprocess.check_call(["herdr2", "drove", "worker", "done", "--outcome", "done", "--no-changes", "--summary", "verified merged main tree"])
"#,
            main_h = harness_dir.display().to_string(),
            remote_fw = remote_fw.display().to_string(),
        ),
    )
    .unwrap();

    let plan_yaml = s.root.join("aosp-bl-plan.yaml");
    std::fs::write(
        &plan_yaml,
        format!(
            "objective: Validate AOSP Harness + buildlink worktree patch-export, review root, and worker retirement\n\
             tasks:\n  \
               - key: impl_wt\n    \
                 title: Edit SidebarService in isolated remote buildlink worktree\n    \
                 role: coder\n    \
                 isolation: worktree\n    \
                 review:\n      \
                   maxRounds: 1\n    \
                 spec:\n      \
                   target: aosp/frameworks/base/SidebarService.java\n      \
                   change: |\n        \
                     SH:python3 {wt_s}\n      \
                   acceptance: Boot phase >= 500\n  \
               - key: downstream_verify\n    \
                 title: Downstream main-tree check after worktree removal\n    \
                 role: coder\n    \
                 deps: [impl_wt]\n    \
                 spec:\n      \
                   target: flows/build-services-jar.md\n      \
                   change: |\n        \
                     SH:python3 {ds_s}\n      \
                   acceptance: Main remote branch has squash-merged change and live cwd\n",
            wt_s = wt_author_py.display(),
            ds_s = downstream_py.display(),
        ),
    )
    .unwrap();

    let planned =
        s.json(&["drove", "plan", "--file", plan_yaml.to_str().unwrap(), "--cwd", harness_dir.to_str().unwrap()]);
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();
    let waited = s.json(&["drove", "wait", "--run", &run_id, "--timeout", "30"]);
    assert_eq!(waited["settled"], true, "waited: {waited}");
    assert_eq!(waited["tasks"][0]["status"], "succeeded", "{waited}");
    assert_eq!(waited["tasks"][1]["status"], "succeeded", "{waited}");

    let prompts = read_review_prompt_log(&rev_plan);
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("AOSP_BL_WT_OK"), "review prompt missing remote diff:\n{}", prompts[0]);
    assert!(
        prompts[0].contains("IMPORTANT REMOTE WORKTREE PATH RULE") && prompts[0].contains(".worktrees/drove-"),
        "review prompt missing remote buildlink worktree root guidance:\n{}",
        prompts[0]
    );

    // Ephemeral worktree worker from `impl_wt` must be `closed`, never left `idle` with a deleted cwd!
    let show = s.json(&["drove", "show", &run_id]);
    let workers = show["workers"].as_array().unwrap();
    let coder_workers: Vec<&Value> = workers.iter().filter(|w| w["role"] == "coder").collect();
    assert_eq!(coder_workers.len(), 2, "downstream task must spawn a fresh coder worker after wt removal: {workers:?}");
    assert_eq!(coder_workers[0]["state"], "closed", "ephemeral AOSP wt worker must be closed: {coder_workers:?}");
}
