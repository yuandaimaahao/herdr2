#[path = "drove/batch.rs"]
mod batch;
mod common;
#[path = "common/delivery.rs"]
mod delivery;
#[path = "drove/drive.rs"]
mod drive;
#[path = "drove/gates.rs"]
mod gates;
#[path = "drove/recap.rs"]
mod recap;
#[path = "drove/restricted.rs"]
mod restricted;
#[path = "drove/strict_files.rs"]
mod strict_files;
#[path = "drove/worker_check.rs"]
mod worker_check;

use common::*;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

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
                },
                "researcher": {
                    "label": "Researcher",
                    "access": "readonly",
                    "primary": { "agent": rev_spec, "effort": "medium" },
                    "fallbacks": []
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    s.json(&["drove", "settings-set", "--file", req_file.to_str().unwrap(), "--consume"]);
}

fn http_get_json(port: u16, path: &str) -> Value {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8_lossy(&raw);
    let (_, body) = text.split_once("\r\n\r\n").unwrap_or((&text, "{}"));
    serde_json::from_str(body).unwrap_or_else(|e| panic!("bad HTTP JSON ({e}): {body}"))
}

#[test]
fn drove_reviewer_prompt_readonly_allows_mcp_and_exec_reads_round1_review_patch_and_reverts_accidental_mutations() {
    let s = drove_session();
    let port = wait_web_port(&s);

    let repo = s.root.join("local_repo");
    init_git_repo_with_file(&repo, "service.rs", "pub fn handle() -> i32 { 1 }\n");
    std::fs::write(repo.join("unrelated_dirty.txt"), "pre-dirty\n").unwrap();

    let rev_probe_out = s.root.join("rev_r1_probe.txt");
    let rev_disk_patch_out = s.root.join("rev_r1_disk_patch.txt");
    let drove_state = s.root.join("state/herdr2/test/drove");
    let rev_plan = s.root.join("rev_r1_plan.json");
    // Reviewer verifies:
    // 1) `H2_DROVE_ACCESS=prompt-readonly` and `H2_DROVE_ROLE=reviewer`
    // 2) external MCP read (`kind=None`) and diagnostic exec (`kind="execute"`) are both auto-approved
    // 3) `herdr2 drove worker read review` AND direct on-disk `<state>/drove/artifacts/<run>/review-*.patch`
    //    both succeed inside `bwrap` while `<state>/drove/secrets/coordinator.token` remains masked!
    // 4) accidental local edit (`service.rs` clobbered + `rogue_scratch.tmp` created) is silently reverted by Drove
    let probe_cmd = format!(
        "herdr2 --json drove worker read review > {out} && cat {drove_state}/artifacts/$H2_DROVE_RUN_ID/review-*.patch > {disk_out} && ! test -f {drove_state}/secrets/coordinator.token && echo 'corrupted_by_reviewer' > {repo}/service.rs && echo 'rogue' > {repo}/rogue_scratch.tmp",
        out = rev_probe_out.display(),
        disk_out = rev_disk_patch_out.display(),
        drove_state = drove_state.display(),
        repo = repo.display(),
    );
    std::fs::write(
        &rev_plan,
        serde_json::to_vec(&json!([
            {
                "verdict": "approved",
                "summary": "Verified Round 1 patch, MCP permissions, and read-only contract",
                "findings": [],
                "steps": [
                    "ASSERT_ENV:H2_DROVE_ACCESS=prompt-readonly",
                    "ASSERT_ENV:H2_DROVE_ROLE=reviewer",
                    "PERM:none:mcp__buildlink__server_read",
                    "PERM:execute:git log -n 1",
                    format!("SH:{probe_cmd}")
                ]
            }
        ]))
        .unwrap(),
    )
    .unwrap();
    configure_drove_roles(&s, &rev_plan);

    let plan_yaml = s.root.join("r1-plan.yaml");
    std::fs::write(
        &plan_yaml,
        concat!(
            "objective: Verify prompt-readonly Drove reviewer\n",
            "tasks:\n",
            "  - key: impl\n",
            "    title: Update service\n",
            "    role: coder\n",
            "    review:\n",
            "      maxRounds: 2\n",
            "    spec:\n",
            "      target: service.rs\n",
            "      change: |\n",
            "        SH:herdr2 drove worker patch-init && printf 'pub fn handle() -> i32 { 42 }\\n' > service.rs && ! herdr2 drove worker done --outcome done --summary \"forgot export\" && herdr2 drove worker patch-export && herdr2 drove worker done --outcome done --summary \"updated handle\"\n",
            "      acceptance: returns 42\n",
        ),
    )
    .unwrap();

    let planned = s.json(&["drove", "plan", "--file", plan_yaml.to_str().unwrap(), "--cwd", repo.to_str().unwrap()]);
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();
    let waited = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run_id, "--timeout", "20"]);
    assert_eq!(waited["settled"], true, "waited: {waited}");
    assert_eq!(waited["tasks"][0]["status"], "succeeded", "task: {waited}");

    // 1. Round 1 `drove worker read review` succeeded without 404 and returned the Round 1 diff.
    let read_review_raw = std::fs::read_to_string(&rev_probe_out).expect("reviewer read review output");
    let read_review_json: Value = serde_json::from_str(&read_review_raw).unwrap();
    assert!(
        read_review_json["content"].as_str().unwrap_or("").contains("+pub fn handle() -> i32 { 42 }"),
        "Round 1 `drove worker read review` must return full candidate patch: {read_review_json}"
    );
    let disk_patch_raw = std::fs::read_to_string(&rev_disk_patch_out).expect("reviewer direct on-disk patch read");
    assert!(
        disk_patch_raw.contains("+pub fn handle() -> i32 { 42 }"),
        "on-disk artifact patch must be readable inside reviewer sandbox: {disk_patch_raw}"
    );

    // 2. Prompt carried `STRICTLY READ-ONLY BY CONTRACT` and on-disk `.patch` path.
    let prompts = read_review_prompt_log(&rev_plan);
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("STRICTLY READ-ONLY BY CONTRACT"), "prompt: {}", prompts[0]);
    assert!(prompts[0].contains(".patch`"), "prompt must expose on-disk patch path: {}", prompts[0]);
    assert!(
        !prompts[0].contains("unrelated_dirty.txt"),
        "programmer patch-init/export must exclude pre-existing dirty files: {}",
        prompts[0]
    );

    // 3. Reviewer ACP permission probes (`mcp__buildlink__server_read` & `git log`) were approved (`allow-1`).
    let snap = s.json(&["drove", "show", &run_id]);
    let rev_worker = snap["workers"].as_array().unwrap().iter().find(|w| w["role"] == "reviewer").unwrap();
    let rev_addr = rev_worker["h2Agent"].as_str().unwrap();
    let rev_out = s.cmd().args(["read", "--wait", rev_addr]).output().unwrap();
    let rev_transcript = String::from_utf8_lossy(&rev_out.stdout);
    assert!(
        rev_transcript.contains("perm:mcp__buildlink__server_read=selected:allow")
            && rev_transcript.contains("perm:git log -n 1=selected:allow")
            && !rev_transcript.contains("!=EXPECTED:"),
        "expected MCP & diagnostic permissions auto-approved in prompt-readonly reviewer:\n{rev_transcript}"
    );

    // 4. Reviewer's accidental local clobber & rogue scratch file were surgically reverted!
    assert_eq!(std::fs::read_to_string(repo.join("service.rs")).unwrap(), "pub fn handle() -> i32 { 42 }\n");
    assert_eq!(std::fs::read_to_string(repo.join("unrelated_dirty.txt")).unwrap(), "pre-dirty\n");
    assert!(!repo.join("rogue_scratch.tmp").exists(), "rogue untracked file must be removed");
    let evs = http_get_json(port, &format!("/api/daemon/events?runId={run_id}"));
    let has_revert_event =
        evs["events"].as_array().is_some_and(|list| list.iter().any(|e| e["kind"] == "reviewer_mutation_reverted"));
    assert!(has_revert_event, "expected `reviewer_mutation_reverted` warn event in daemon events: {evs}");
}

#[test]
fn drove_multi_repo_remote_write_tree_patches_isolate_round1_and_round2_delta_without_git_commits() {
    let s = drove_session();
    let _ = wait_web_port(&s);

    let local_cwd = s.root.join("local_hub");
    init_git_repo_with_file(&local_cwd, "README.md", "# hub\n");

    // Two external/remote repositories outside `local_cwd`, each with pre-existing uncommitted edits!
    let remote_fw = s.root.join("remote_aosp/frameworks/base");
    let remote_vendor = s.root.join("remote_aosp/vendor/TranSystemServer");
    init_git_repo_with_file(&remote_fw, "WindowState.java", "class WindowState { int base = 1; }\n");
    init_git_repo_with_file(&remote_vendor, "TranService.java", "class TranService { int v = 1; }\n");
    std::fs::write(remote_fw.join("PreDirty.java"), "class PreDirty {}\n").unwrap();

    let rev_plan = s.root.join("multi_repo_rev_plan.json");
    std::fs::write(
        &rev_plan,
        serde_json::to_vec(&json!([
            {
                "verdict": "changes_requested",
                "summary": "Add null guard in TranHelper",
                "findings": [
                    { "severity": "high", "file": "TranHelper.java", "message": "Check null context before bind" }
                ]
            },
            {
                "verdict": "approved",
                "summary": "R2 delta resolved null guard cleanly",
                "findings": []
            }
        ]))
        .unwrap(),
    )
    .unwrap();
    configure_drove_roles(&s, &rev_plan);

    // Author script:
    // Round 1: edits BOTH remote repos using index-free `git write-tree` -> `$H2_DROVE_PATCH_FILE` -> rejected by R1.
    // Round 2: edits ONLY `remote_vendor/TranHelper.java` using `git write-tree` -> `$H2_DROVE_PATCH_FILE` -> approved by R2.
    let author_script = s.root.join("author_multi_remote.py");
    std::fs::write(
        &author_script,
        format!(
            r#"import os, subprocess, tempfile

fw = {fw:?}
vendor = {vendor:?}
patch_file = os.environ["H2_DROVE_PATCH_FILE"]

def snap_tree(repo):
    idx = subprocess.check_output(["git", "-C", repo, "rev-parse", "--git-path", "index"], text=True).strip()
    if not os.path.isabs(idx):
        idx = os.path.join(repo, idx)
    fd, tmp = tempfile.mkstemp()
    os.close(fd)
    try:
        if os.path.exists(idx):
            open(tmp, "wb").write(open(idx, "rb").read())
        env = os.environ.copy()
        env["GIT_INDEX_FILE"] = tmp
        subprocess.check_call(["git", "-C", repo, "add", "-A"], env=env)
        return subprocess.check_output(["git", "-C", repo, "write-tree"], env=env, text=True).strip()
    finally:
        if os.path.exists(tmp):
            os.remove(tmp)

def export_diff(pairs):
    chunks = []
    for label, repo, pre in pairs:
        post = snap_tree(repo)
        if pre != post:
            d = subprocess.check_output(
                ["git", "-C", repo, "diff", f"--src-prefix=a/{{label}}/", f"--dst-prefix=b/{{label}}/", pre, post],
                text=True,
            )
            chunks.append(d)
    open(patch_file, "w", encoding="utf-8").write("".join(chunks))

# Round 1: touch both remote repos without git commit
pre_fw = snap_tree(fw)
pre_vendor = snap_tree(vendor)
open(os.path.join(fw, "WindowState.java"), "w").write("class WindowState {{ int base = 2; // R1_FW_EDIT }}\n")
open(os.path.join(vendor, "TranHelper.java"), "w").write("class TranHelper {{ void bind() {{}} // R1_VENDOR_NEW }}\n")
export_diff([("frameworks/base", fw, pre_fw), ("vendor/TranSystemServer", vendor, pre_vendor)])

rc1 = subprocess.call(["herdr2", "drove", "worker", "done", "--outcome", "done", "--summary", "r1 multi-repo"])
assert rc1 != 0, "expected R1 review rejection"

# Round 2: R1 consumed patch_file; forgetting to export R2 patch must be rejected with 422 missing_patch!
assert not os.path.exists(patch_file), "R1 review gate must consume patch_file"
missing_r2 = subprocess.run(
    ["herdr2", "--json", "drove", "worker", "done", "--outcome", "done", "--summary", "forgot r2 patch"],
    capture_output=True,
    text=True,
)
assert missing_r2.returncode != 0 and "missing_patch" in (missing_r2.stdout + missing_r2.stderr), f"expected missing_patch: {{missing_r2}}"

# Touch ONLY vendor repo (still zero git commits anywhere!)
pre_fw_r2 = snap_tree(fw)
pre_vendor_r2 = snap_tree(vendor)
open(os.path.join(vendor, "TranHelper.java"), "w").write("class TranHelper {{ void bind(Object ctx) {{ if (ctx == null) return; }} // R2_ONLY_NULL_GUARD }}\n")
export_diff([("frameworks/base", fw, pre_fw_r2), ("vendor/TranSystemServer", vendor, pre_vendor_r2)])

subprocess.check_call(["herdr2", "drove", "worker", "done", "--outcome", "done", "--summary", "r2 fixed null guard"])
"#,
            fw = remote_fw.display().to_string(),
            vendor = remote_vendor.display().to_string(),
        ),
    )
    .unwrap();

    let plan_yaml = s.root.join("multi-remote-plan.yaml");
    std::fs::write(
        &plan_yaml,
        format!(
            "objective: Multi-repo remote review delta test\n\
             tasks:\n  \
               - key: remote-fix\n    \
                 title: Fix across two remote AOSP repos\n    \
                 role: coder\n    \
                 review:\n      \
                   maxRounds: 2\n    \
                 spec:\n      \
                   target: WindowState.java, TranHelper.java\n      \
                   change: |\n        \
                     SH:python3 {}\n      \
                   acceptance: Lock & null guard verified\n",
            author_script.display()
        ),
    )
    .unwrap();

    let planned =
        s.json(&["drove", "plan", "--file", plan_yaml.to_str().unwrap(), "--cwd", local_cwd.to_str().unwrap()]);
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();
    let waited = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run_id, "--timeout", "20"]);
    assert_eq!(waited["settled"], true, "waited: {waited}");
    assert_eq!(waited["tasks"][0]["status"], "succeeded");

    let prompts = read_review_prompt_log(&rev_plan);
    assert_eq!(prompts.len(), 2, "expected 2 review rounds");

    // Round 1 prompt contains BOTH remote repos' edits and excludes pre-existing `PreDirty.java`.
    assert!(prompts[0].contains("R1_FW_EDIT"), "R1 missing frameworks/base diff:\n{}", prompts[0]);
    assert!(prompts[0].contains("R1_VENDOR_NEW"), "R1 missing vendor new file diff:\n{}", prompts[0]);
    assert!(!prompts[0].contains("PreDirty"), "R1 leaked pre-existing dirty file:\n{}", prompts[0]);
    assert!(!prompts[0].contains("No workspace changes"), "R1 falsely reported no workspace changes");

    // Round 2 prompt feeds ONLY Round 2's incremental delta (`R2_ONLY_NULL_GUARD`), NOT Round 1's `R1_FW_EDIT`,
    // plus includes R1's prior finding!
    assert!(prompts[1].contains("R2_ONLY_NULL_GUARD"), "R2 missing R2 delta:\n{}", prompts[1]);
    assert!(!prompts[1].contains("R1_FW_EDIT"), "R2 inline delta leaked R1 untouched repo diff:\n{}", prompts[1]);
    assert!(prompts[1].contains("Check null context before bind"), "R2 missing R1 finding context:\n{}", prompts[1]);

    // Both remote repos still have only 1 git commit (`init`) — zero temporary wip commits!
    for r in [&remote_fw, &remote_vendor] {
        let log_out = Command::new("git").args(["-C", r.to_str().unwrap(), "log", "--oneline"]).output().unwrap();
        let lines: Vec<_> = String::from_utf8_lossy(&log_out.stdout).lines().map(str::to_string).collect();
        assert_eq!(lines.len(), 1, "remote git log must stay clean without wip commits in {r:?}: {lines:?}");
    }
}

#[test]
fn drove_core_ai_salvages_free_form_prose_review_and_guard_hook_allows_out_of_scope_reads() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mock_port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();

    let srv = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = stream.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            let cl = String::from_utf8_lossy(&raw[..pos])
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    k.eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            if raw.len() >= pos + 4 + cl {
                                break;
                            }
                        }
                    }
                    let req = String::from_utf8_lossy(&raw);
                    let content = if req.contains(r#"\"op\":\"pair_review_parse\""#)
                        || req.contains(r#""op":"pair_review_parse""#)
                    {
                        r#"{"verdict":"approved","summary":"All remote callers and locks verified cleanly.","findings":[]}"#
                    } else {
                        "drove-test-title"
                    };
                    let body = serde_json::to_string(&json!({
                        "choices": [{ "message": { "content": content } }],
                        "usage": { "prompt_tokens": 80, "completion_tokens": 20 }
                    }))
                    .unwrap();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
    });

    let s = drove_session();
    let _ = wait_web_port(&s);

    // 1. Verify `h2 drove worker guard-hook` allows read-only tools (`Read`, `mcp__buildlink__server_read`)
    // even when `path` / `file_path` is outside `H2_DROVE_ALLOWED_PATHS`, while still blocking `Edit`.
    let repo = s.root.join("prose_repo");
    init_git_repo_with_file(&repo, "lib.rs", "pub fn x() -> u32 { 1 }\n");

    for (tool_name, input_json, should_pass) in [
        ("Read", json!({ "tool_name": "Read", "tool_input": { "file_path": "src/prod.rs" } }), true),
        (
            "mcp__buildlink__server_read",
            json!({ "tool_name": "mcp__buildlink__server_read", "tool_input": { "path": "/work/aosp/WindowState.java" } }),
            true,
        ),
        ("Edit", json!({ "tool_name": "Edit", "tool_input": { "file_path": "src/prod.rs" } }), false),
    ] {
        let mut child = s
            .cmd()
            .args(["drove", "worker", "guard-hook"])
            .env("H2_DROVE_WORK_CWD", repo.to_str().unwrap())
            .env("H2_DROVE_ACCESS", "scoped_write")
            .env("H2_DROVE_ALLOWED_PATHS", r#"["tests/**"]"#)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(input_json.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(
            out.status.success(),
            should_pass,
            "guard-hook mismatch for {tool_name}: status={:?} stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 2. Configure Core AI + reviewer outputting pure free-form prose (no JSON block at all!).
    let rev_plan = s.root.join("prose_rev_plan.json");
    std::fs::write(
        &rev_plan,
        serde_json::to_vec(&json!([
            {
                "raw_reply": "Checked lib.rs and all callers across the repository. Everything looks solid — LGTM, no blocking or minor issues found!"
            }
        ]))
        .unwrap(),
    )
    .unwrap();
    configure_drove_roles(&s, &rev_plan);

    let ai_cfg = s.root.join("ai-cfg.json");
    std::fs::write(
        &ai_cfg,
        serde_json::to_vec(&json!({
            "ai": {
                "enabled": true,
                "baseUrl": format!("http://127.0.0.1:{mock_port}/v1"),
                "apiKey": "sk-mock-key",
                "model": "mock-nano"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    s.json(&["drove", "settings-set", "--file", ai_cfg.to_str().unwrap(), "--consume"]);

    let plan_yaml = s.root.join("prose-plan.yaml");
    std::fs::write(
        &plan_yaml,
        concat!(
            "objective: Salvage prose review verdict via Core AI\n",
            "tasks:\n",
            "  - key: prose-reviewed\n",
            "    title: Prose Reviewed Task\n",
            "    role: coder\n",
            "    review:\n",
            "      maxRounds: 2\n",
            "    spec:\n",
            "      target: lib.rs\n",
            "      change: |\n",
            "        SH:herdr2 drove worker patch-init && printf 'pub fn x() -> u32 { 7 }\\n' > lib.rs && herdr2 drove worker patch-export && herdr2 drove worker done --outcome done --summary \"updated x\"\n",
            "      acceptance: returns 7\n",
        ),
    )
    .unwrap();

    let planned = s.json(&["drove", "plan", "--file", plan_yaml.to_str().unwrap(), "--cwd", repo.to_str().unwrap()]);
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();
    let waited = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run_id, "--timeout", "20"]);

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();

    assert_eq!(waited["settled"], true, "waited: {waited}");
    assert_eq!(
        waited["tasks"][0]["status"], "succeeded",
        "free-form prose approval must be salvaged by Core AI instead of false rejection: {waited}"
    );
    let snap = s.json(&["drove", "show", &run_id]);
    let author_att = snap["attempts"].as_array().unwrap().iter().find(|a| a["kind"] == "author").unwrap();
    assert_eq!(author_att["reviewRound"]["round"], 1);
    assert_eq!(author_att["reviewRound"]["verdict"], "approve");
}

#[test]
fn drove_standalone_reviewer_receives_upstream_remote_patch_and_researcher_readonly_allows_read_mcp_only() {
    let s = drove_session();
    let _ = wait_web_port(&s);

    let repo = s.root.join("dag_repo");
    init_git_repo_with_file(&repo, "main.rs", "fn main() {}\n");

    let rev_plan = s.root.join("dag_rev_plan.json");
    std::fs::write(
        &rev_plan,
        serde_json::to_vec(&json!([
            {
                "verdict": "approved",
                "summary": "Standalone reviewer task done",
                "steps": [
                    "ASSERT_ENV:H2_DROVE_ACCESS=prompt-readonly",
                    "SH:herdr2 drove worker done --outcome done --summary \"standalone review lgtm\" --data '{\"verdict\":\"approved\"}'"
                ]
            },
            {
                "verdict": "approved",
                "summary": "Researcher readonly MCP check",
                "steps": [
                    "ASSERT_ENV:H2_DROVE_ACCESS=readonly",
                    "PERM:none:mcp__buildlink__server_read",
                    "PERM:none:mcp__buildlink__server_edit",
                    "SH:herdr2 drove worker done --outcome done --summary \"research complete\""
                ]
            }
        ]))
        .unwrap(),
    )
    .unwrap();
    configure_drove_roles(&s, &rev_plan);

    let plan_yaml = s.root.join("dag-plan.yaml");
    std::fs::write(
        &plan_yaml,
        concat!(
            "objective: Standalone reviewer handover & researcher MCP readonly check\n",
            "maxConcurrency: 1\n",
            "tasks:\n",
            "  - key: remote-edit\n",
            "    title: Remote edit without inline review\n",
            "    role: coder\n",
            "    spec:\n",
            "      target: frameworks/base/Foo.java\n",
            "      change: |\n",
            "        SH:printf 'diff --git a/frameworks/base/Foo.java b/frameworks/base/Foo.java\\n--- a/frameworks/base/Foo.java\\n+++ b/frameworks/base/Foo.java\\n@@ -1 +1,2 @@\\n class Foo {}\\n+// remote change\\n' > \"$H2_DROVE_PATCH_FILE\" && herdr2 drove worker done --outcome done --summary \"exported remote diff\"\n",
            "      acceptance: remote patch archived\n",
            "  - key: audit\n",
            "    title: Standalone Reviewer Audit\n",
            "    role: reviewer\n",
            "    deps: [remote-edit]\n",
            "    spec:\n",
            "      target: frameworks/base/Foo.java\n",
            "      change: Audit upstream remote patch\n",
            "      acceptance: approved\n",
            "  - key: research\n",
            "    title: Researcher MCP Check\n",
            "    role: researcher\n",
            "    deps: [audit]\n",
            "    spec:\n",
            "      target: frameworks/base/Foo.java\n",
            "      change: Inspect remote via MCP\n",
            "      acceptance: read allowed and edit blocked\n",
            "  - key: noop-verify\n",
            "    title: Zero-edit coder verification\n",
            "    role: coder\n",
            "    deps: [research]\n",
            "    spec:\n",
            "      target: main.rs\n",
            "      change: |\n",
            "        SH:! herdr2 drove worker done --outcome done --summary \"missing patch\" && herdr2 drove worker done --outcome done --no-changes --summary \"zero edits verified\"\n",
            "      acceptance: no-changes flag accepted\n",
        ),
    )
    .unwrap();

    let planned = s.json(&["drove", "plan", "--file", plan_yaml.to_str().unwrap(), "--cwd", repo.to_str().unwrap()]);
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();
    let waited = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run_id, "--timeout", "25"]);
    assert_eq!(waited["settled"], true, "waited: {waited}");
    for t in waited["tasks"].as_array().unwrap() {
        assert_eq!(t["status"], "succeeded", "task failed: {t}");
    }

    // 1. `remote-edit` recorded `frameworks/base/Foo.java` in `filesModified` from its exported `.patch`.
    let remote_task = waited["tasks"].as_array().unwrap().iter().find(|t| t["key"] == "remote-edit").unwrap();
    assert_eq!(remote_task["result"]["filesModified"][0], "frameworks/base/Foo.java");

    // 2. Standalone `reviewer` received `STRICTLY READ-ONLY BY CONTRACT` and `patchFile:` pointing to archived `.patch`.
    let prompts = read_review_prompt_log(&rev_plan);
    assert_eq!(prompts.len(), 2);
    assert!(prompts[0].contains("STRICTLY READ-ONLY BY CONTRACT"), "standalone reviewer prompt:\n{}", prompts[0]);
    assert!(
        prompts[0].contains("patchFile: `") && prompts[0].contains(".patch`"),
        "missing upstream patchFile:\n{}",
        prompts[0]
    );

    // 3. `researcher` (`readonly`) auto-approved `mcp__buildlink__server_read` and auto-denied `mcp__buildlink__server_edit`.
    let snap = s.json(&["drove", "show", &run_id]);
    let res_worker = snap["workers"].as_array().unwrap().iter().find(|w| w["role"] == "researcher").unwrap();
    let res_addr = res_worker["h2Agent"].as_str().unwrap();
    let res_out = s.cmd().args(["read", "--wait", res_addr]).output().unwrap();
    let res_transcript = String::from_utf8_lossy(&res_out.stdout);
    assert!(
        res_transcript.contains("perm:mcp__buildlink__server_read=selected:allow")
            && res_transcript.contains("perm:mcp__buildlink__server_edit=selected:reject")
            && !res_transcript.contains("!=EXPECTED:"),
        "researcher readonly must allow read MCP and deny edit MCP:\n{res_transcript}"
    );
}

#[test]
fn drove_parallel_review_affinity_shared_cwd_sibling_filter_and_standalone_review_complete_guard() {
    let s = drove_session();
    let _ = wait_web_port(&s);

    let spec = fake_acp_spec();
    let roles_file = s.root.join("affinity-roles.json");
    std::fs::write(
        &roles_file,
        serde_json::to_vec(&json!({
            "roles": {
                "coder": {
                    "label": "Coder",
                    "access": "writable",
                    "primary": { "agent": spec, "effort": "high" },
                    "fallbacks": []
                },
                "reviewer": {
                    "label": "Reviewer",
                    "access": "readonly",
                    "primary": { "agent": spec, "effort": "high" },
                    "fallbacks": []
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    s.json(&["drove", "settings-set", "--file", roles_file.to_str().unwrap(), "--consume"]);

    let repo = s.root.join("shared_parallel_repo");
    init_git_repo_with_file(&repo, "alpha.py", "def alpha(): return 0\n");
    std::fs::write(repo.join("beta.py"), "def beta(): return 0\n").unwrap();
    assert!(
        Command::new("git").args(["-C", repo.to_str().unwrap(), "add", "beta.py"]).output().unwrap().status.success()
    );
    assert!(
        Command::new("git")
            .args(["-C", repo.to_str().unwrap(), "commit", "-m", "add beta"])
            .env("GIT_AUTHOR_NAME", "Drove Test")
            .env("GIT_AUTHOR_EMAIL", "test@drove.local")
            .env("GIT_COMMITTER_NAME", "Drove Test")
            .env("GIT_COMMITTER_EMAIL", "test@drove.local")
            .output()
            .unwrap()
            .status
            .success()
    );

    let sync_dir = s.root.join("sync_flags");
    std::fs::create_dir_all(&sync_dir).unwrap();

    // Reviewer scripts synchronize on Round 1 so BOTH inline reviews run concurrently (spawning 2 distinct
    // reviewer workers), then on Round 2 `t_beta` enters review FIRST while both reviewer workers are idle
    // to prove `t_beta` reuses its own Round 1 reviewer instead of grabbing the first worker in the list.
    for (own, peer) in [("alpha", "beta"), ("beta", "alpha")] {
        let rev_py = s.root.join(format!("rev_{own}.py"));
        std::fs::write(
            &rev_py,
            format!(
                r#"import json, os, time
sync = {sync:?}
r1_own = os.path.join(sync, "rev_r1_{own}")
r1_peer = os.path.join(sync, "rev_r1_{peer}")
if not os.path.exists(r1_own):
    open(r1_own, "w").write("1")
    deadline = time.time() + 4.0
    while not os.path.exists(r1_peer) and time.time() < deadline:
        time.sleep(0.03)
    print(json.dumps({{"verdict": "changes_requested", "summary": "R1 fix {own}", "findings": [{{"severity": "high", "file": "{own}.py", "message": "upgrade {own} to r2"}}]}}))
else:
    print(json.dumps({{"verdict": "approve", "summary": "R2 {own} approved", "findings": []}}))
"#,
                sync = sync_dir.display().to_string(),
                own = own,
                peer = peer,
            ),
        )
        .unwrap();

        let author_py = s.root.join(format!("author_{own}.py"));
        let r2_delay = if own == "alpha" { "time.sleep(0.25)" } else { "pass" };
        std::fs::write(
            &author_py,
            format!(
                r#"import os, subprocess, time
sync = {sync:?}
subprocess.check_call(["herdr2", "drove", "worker", "patch-init"])
open("{own}.py", "w").write("def {own}(): return 1 # {own}_r1\n")
open(os.path.join(sync, "wrote_{own}"), "w").write("1")
deadline = time.time() + 4.0
while not os.path.exists(os.path.join(sync, "wrote_{peer}")) and time.time() < deadline:
    time.sleep(0.03)
# Export WITHOUT `--files`: must auto-exclude concurrent shared-cwd sibling `{peer}.py`!
subprocess.check_call(["herdr2", "drove", "worker", "patch-export"])
rc = subprocess.call(["herdr2", "drove", "worker", "done", "--outcome", "done", "--summary", "{own} r1"])
assert rc != 0, "expected R1 review rejection"

subprocess.check_call(["herdr2", "drove", "worker", "patch-init"])
open("{own}.py", "w").write("def {own}(): return 2 # {own}_r2\n")
subprocess.check_call(["herdr2", "drove", "worker", "patch-export"])
{r2_delay}
subprocess.check_call(["herdr2", "drove", "worker", "done", "--outcome", "done", "--summary", "{own} r2"])
"#,
                sync = sync_dir.display().to_string(),
                own = own,
                peer = peer,
                r2_delay = r2_delay,
            ),
        )
        .unwrap();
    }

    let drove_state = s.root.join("state/herdr2/test/drove");
    let plan_yaml = s.root.join("affinity-plan.yaml");
    std::fs::write(
        &plan_yaml,
        format!(
            "objective: Verify parallel reviewer affinity, shared-cwd sibling patch exclusion, and complete guard\n\
             maxConcurrency: 3\n\
             tasks:\n  \
               - key: t_alpha\n    \
                 title: Alpha module\n    \
                 role: coder\n    \
                 files: [alpha.py]\n    \
                 review:\n      \
                   maxRounds: 2\n      \
                   criteria: \"SH:python3 {rev_a}\"\n    \
                 spec:\n      \
                   target: alpha.py\n      \
                   change: \"SH:python3 {auth_a}\"\n      \
                   acceptance: alpha approved\n  \
               - key: t_beta\n    \
                 title: Beta module\n    \
                 role: coder\n    \
                 files: [beta.py]\n    \
                 review:\n      \
                   maxRounds: 2\n      \
                   criteria: \"SH:python3 {rev_b}\"\n    \
                 spec:\n      \
                   target: beta.py\n      \
                   change: \"SH:python3 {auth_b}\"\n      \
                   acceptance: beta approved\n  \
               - key: final_gate\n    \
                 title: Final cross-module review\n    \
                 role: reviewer\n    \
                 deps: [t_alpha, t_beta]\n    \
                 spec:\n      \
                   target: alpha.py, beta.py\n      \
                   change: |\n        \
                     SH:cat {drove_state}/artifacts/$H2_DROVE_RUN_ID/review-*.patch | grep -q 'alpha_r2' && herdr2 drove worker done --outcome done --summary \"Changes requested on final gate\" --data '{{\"review_status\":\"changes_requested\",\"findings\":[\"P1 reentrancy\"]}}'\n      \
                   acceptance: audited\n",
            rev_a = s.root.join("rev_alpha.py").display(),
            rev_b = s.root.join("rev_beta.py").display(),
            auth_a = s.root.join("author_alpha.py").display(),
            auth_b = s.root.join("author_beta.py").display(),
            drove_state = drove_state.display(),
        ),
    )
    .unwrap();

    let planned = s.json(&["drove", "plan", "--file", plan_yaml.to_str().unwrap(), "--cwd", repo.to_str().unwrap()]);
    let run_id = planned["run"]["id"].as_str().unwrap().to_string();

    // `--compact` compatibility flag works on both `wait` and `show`.
    let waited = delivery::approve_and_wait(&s, &["drove", "wait", "--run", &run_id, "--timeout", "25", "--compact"]);
    assert_eq!(waited["settled"], true, "waited: {waited}");
    assert_eq!(
        waited["needsAttention"], true,
        "unresolved standalone review verdict must flag needsAttention: {waited}"
    );
    assert_eq!(waited["reviewVerdicts"][0]["taskKey"], "final_gate", "{waited}");
    let compact_shown = s.json(&["drove", "show", &run_id, "--compact"]);
    assert_eq!(compact_shown["reviewVerdicts"][0]["taskKey"], "final_gate", "{compact_shown}");

    let full_shown = s.json(&["drove", "show", &run_id, "--full"]);
    let tasks = full_shown["tasks"].as_array().unwrap();
    let t_alpha = tasks.iter().find(|t| t["key"] == "t_alpha").unwrap();
    let t_beta = tasks.iter().find(|t| t["key"] == "t_beta").unwrap();
    assert_eq!(
        t_alpha["result"]["filesModified"],
        json!(["alpha.py"]),
        "sibling beta.py leaked into t_alpha: {t_alpha}"
    );
    assert_eq!(t_beta["result"]["filesModified"], json!(["beta.py"]), "sibling alpha.py leaked into t_beta: {t_beta}");

    // Verify Round 2 review of each task reused THAT task's own Round 1 reviewer worker!
    let atts = full_shown["attempts"].as_array().unwrap();
    let alpha_revs: Vec<&Value> =
        atts.iter().filter(|a| a["kind"] == "review" && a["taskId"] == t_alpha["id"]).collect();
    let beta_revs: Vec<&Value> = atts.iter().filter(|a| a["kind"] == "review" && a["taskId"] == t_beta["id"]).collect();
    assert_eq!(alpha_revs.len(), 2, "alpha_revs: {alpha_revs:?}");
    assert_eq!(beta_revs.len(), 2, "beta_revs: {beta_revs:?}");
    assert_eq!(alpha_revs[0]["workerId"], alpha_revs[1]["workerId"], "t_alpha R2 must reuse t_alpha R1 reviewer");
    assert_eq!(beta_revs[0]["workerId"], beta_revs[1]["workerId"], "t_beta R2 must reuse t_beta R1 reviewer");
    assert_ne!(alpha_revs[0]["workerId"], beta_revs[0]["workerId"], "parallel R1 reviews must use 2 distinct workers");

    // `h2 drove complete` without `--force` MUST block when `final_gate` returned `changes_requested`!
    let blocked = s.cmd().args(["--json", "drove", "complete", &run_id]).output().unwrap();
    assert!(!blocked.status.success(), "complete without --force must reject unresolved review changes_requested");
    let blocked_out =
        format!("{}{}", String::from_utf8_lossy(&blocked.stdout), String::from_utf8_lossy(&blocked.stderr));
    assert!(blocked_out.contains("review_changes_requested"), "expected review_changes_requested, got: {blocked_out}");

    // Explicit `--force` allows closing the Run cleanly.
    let forced = s.json(&["drove", "complete", &run_id, "--force", "--summary", "accepted with force"]);
    assert_eq!(forced["run"]["status"], "done");
}
