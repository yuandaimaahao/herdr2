use super::*;

#[test]
fn patch_init_and_export_handles_multi_repo_git_and_preserves_ledger_across_verify_retries() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("herdr2-wpatch-{}", super::super::crypto::rand_id("t")));
    let r1 = root.join("frameworks/base");
    let r2 = root.join("vendor/Tran");
    for r in [&r1, &r2] {
        fs::create_dir_all(r).unwrap();
        for args in [
            &["init", "-b", "main"][..],
            &["config", "user.email", "t@drove.local"][..],
            &["config", "user.name", "Test"][..],
        ] {
            assert!(super::super::bg_std_command("git").arg("-C").arg(r).args(args).output().unwrap().status.success());
        }
        fs::write(r.join("Base.java"), "class Base {}\n").unwrap();
        assert!(
            super::super::bg_std_command("git")
                .args(["-C", r.to_str().unwrap(), "add", "."])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            super::super::bg_std_command("git")
                .args(["-C", r.to_str().unwrap(), "commit", "-m", "init"])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    // Pre-existing uncommitted file in r1 before task starts.
    fs::write(r1.join("OtherWorker.java"), "class OtherWorker {}\n").unwrap();

    let att = format!("att_wpatch_{}", super::super::crypto::rand_id("a"));
    let paths = vec![r1.display().to_string(), r2.display().to_string()];
    let (init_val, _) = execute_patch_init(&att, &paths).unwrap();
    assert_eq!(init_val["totalTrackedRoots"], 2);

    // First edit + export.
    fs::write(r1.join("Base.java"), "class Base { int x = 1; }\n").unwrap();
    let (exp1, _) = execute_patch_export(&att, &[], &[]).unwrap();
    assert_eq!(exp1["changed"], true);

    // Simulate fixing a `verify` failure in r2 and re-exporting in the SAME round:
    // must include BOTH r1 and r2 edits while still excluding `OtherWorker.java`!
    fs::write(r2.join("NewSrv.java"), "class NewSrv {}\n").unwrap();
    let (exp2, _) = execute_patch_export(&att, &[], &[]).unwrap();
    let patch_txt = fs::read_to_string(attempt_patch_path(&att)).unwrap();
    assert!(patch_txt.contains("int x = 1") && patch_txt.contains("class NewSrv"), "{patch_txt}");
    assert!(!patch_txt.contains("OtherWorker"), "leaked pre-existing dirty file: {patch_txt}");
    assert_eq!(exp2["files"].as_array().unwrap().len(), 2);

    super::super::review_patch::delete_attempt_patch_files(&[att]);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn quarantined_patch_export_captures_new_untracked_files_in_worktree_with_readonly_main_git_objects() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("herdr2-wt-roobj-{}", super::super::crypto::rand_id("t")));
    let main_repo = root.join("main_repo");
    let wt_dir = root.join("external_wt");
    fs::create_dir_all(&main_repo).unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.email", "t@drove.local"][..],
        &["config", "user.name", "Test"][..],
    ] {
        assert!(
            super::super::bg_std_command("git").arg("-C").arg(&main_repo).args(args).output().unwrap().status.success()
        );
    }
    fs::write(main_repo.join("README.md"), "# base\n").unwrap();
    assert!(
        super::super::bg_std_command("git")
            .args(["-C", main_repo.to_str().unwrap(), "add", "."])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        super::super::bg_std_command("git")
            .args(["-C", main_repo.to_str().unwrap(), "commit", "-m", "init"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        super::super::bg_std_command("git")
            .args(["-C", main_repo.to_str().unwrap(), "worktree", "add", "--detach", wt_dir.to_str().unwrap(), "HEAD"])
            .output()
            .unwrap()
            .status
            .success()
    );

    // Lock `<main_repo>/.git/objects` and all existing subdirs read-only (simulating Codex's
    // Landlock sandbox denying writes outside the linked worktree `cwd`).
    let objs_dir = main_repo.join(".git/objects");
    let set_tree_ro = |ro: bool| {
        if let Ok(rd) = fs::read_dir(&objs_dir) {
            for entry in rd.flatten() {
                if entry.path().is_dir()
                    && let Ok(meta) = entry.metadata()
                {
                    let mut p = meta.permissions();
                    p.set_readonly(ro);
                    let _ = fs::set_permissions(entry.path(), p);
                }
            }
        }
        if let Ok(meta) = fs::metadata(&objs_dir) {
            let mut p = meta.permissions();
            p.set_readonly(ro);
            let _ = fs::set_permissions(&objs_dir, p);
        }
    };
    set_tree_ro(true);

    let att = format!("att_roobj_{}", super::super::crypto::rand_id("a"));
    let wt_paths = vec![wt_dir.display().to_string()];
    execute_patch_init(&att, &wt_paths).expect("patch-init must succeed with readonly .git/objects");

    fs::create_dir_all(wt_dir.join("docs/diagrams")).unwrap();
    fs::write(wt_dir.join("docs/diagrams/pipeline.svg"), "<svg viewBox=\"0 0 100 50\"></svg>\n").unwrap();
    fs::write(wt_dir.join("sibling_file.py"), "x = 1\n").unwrap();

    let (exp, _) = execute_patch_export_with_excludes(&att, &wt_paths, &[], &["sibling_file.py".to_string()]).unwrap();
    set_tree_ro(false);

    assert_eq!(exp["changed"], true, "must detect new untracked file in worktree: {exp}");
    let patch_txt = fs::read_to_string(attempt_patch_path(&att)).unwrap();
    assert!(patch_txt.contains("docs/diagrams/pipeline.svg") && patch_txt.contains("+<svg"), "{patch_txt}");
    assert!(!patch_txt.contains("sibling_file.py"), "excluded sibling file must be omitted: {patch_txt}");

    super::super::review_patch::delete_attempt_patch_files(&[att]);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn multi_repo_scoped_files_and_append_exclude_unrelated_dirty_files_without_patch_init() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("herdr2-wpatch-append-{}", super::super::crypto::rand_id("t")));
    let r1 = root.join("frameworks/base");
    let r2 = root.join("vendor/Tran");
    for r in [&r1, &r2] {
        fs::create_dir_all(r).unwrap();
        for args in [
            &["init", "-b", "main"][..],
            &["config", "user.email", "t@drove.local"][..],
            &["config", "user.name", "Test"][..],
        ] {
            assert!(super::super::bg_std_command("git").arg("-C").arg(r).args(args).output().unwrap().status.success());
        }
        fs::write(r.join("Base.java"), "class Base {}\n").unwrap();
        assert!(
            super::super::bg_std_command("git")
                .args(["-C", r.to_str().unwrap(), "add", "."])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            super::super::bg_std_command("git")
                .args(["-C", r.to_str().unwrap(), "commit", "-m", "init"])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    // Pre-existing uncommitted dirty files in both repos AND omitted `patch-init`:
    // `HEAD^{tree}` fallback + `--files` repo mapping must capture ONLY the requested files
    // (including brand-new untracked `NewHelper.java`) and preserve `--append` patches!
    fs::write(r1.join("PreDirty1.java"), "class PreDirty1 {}\n").unwrap();
    fs::write(r2.join("PreDirty2.java"), "class PreDirty2 {}\n").unwrap();
    fs::write(r1.join("Base.java"), "class Base { int fw = 2; }\n").unwrap();
    fs::write(r2.join("NewHelper.java"), "class NewHelper {}\n").unwrap();

    let att = format!("att_append_{}", super::super::crypto::rand_id("a"));
    let (exp1, _) = execute_patch_export_opts(
        &att,
        &[r1.display().to_string()],
        &["frameworks/base/Base.java".to_string()],
        &[],
        false,
        false,
    )
    .unwrap();
    assert_eq!(exp1["changed"], true, "{exp1}");

    // Append second repo via absolute file path filter.
    let abs_new = r2.join("NewHelper.java").display().to_string();
    let (exp2, _) = execute_patch_export_opts(&att, &[r2.display().to_string()], &[abs_new], &[], true, false).unwrap();
    assert_eq!(exp2["files"].as_array().map(Vec::len), Some(2), "{exp2}");

    // Empty `--append` export (filter matching clean file) must NOT delete existing `.patch`!
    let _ = finalize_exported_patch(&att, &attempt_patch_path(&att), "", true, false).unwrap();
    let body = fs::read_to_string(attempt_patch_path(&att)).unwrap();
    assert!(body.contains("+class Base { int fw = 2; }") && body.contains("+class NewHelper {}"), "{body}");
    assert!(!body.contains("PreDirty1") && !body.contains("PreDirty2"), "leaked dirty files: {body}");

    super::super::review_patch::delete_attempt_patch_files(&[att]);
    let _ = fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn workspace_patch_provider_tracks_per_round_remote_deltas_labels_and_omitted_init_diff() {
    use std::os::unix::fs::PermissionsExt;

    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("herdr2-ws-prov-wpatch-{}", super::super::crypto::rand_id("t")));
    let ws = root.join("workspace");
    let remote_aosp = root.join("remote_server/aosp");
    let remote_wt = root.join("remote_server/aosp.worktrees/drove-wt-1");
    let fw_wt = remote_wt.join("frameworks/base");
    let sep_main = remote_aosp.join("system/sepolicy");

    for r in [&fw_wt, &sep_main] {
        fs::create_dir_all(r).unwrap();
        for args in [
            &["init", "-b", "dev-sidebar"][..],
            &["config", "user.email", "t@drove.local"][..],
            &["config", "user.name", "Test"][..],
        ] {
            assert!(super::super::bg_std_command("git").arg("-C").arg(r).args(args).output().unwrap().status.success());
        }
        fs::write(r.join("Base.txt"), "v0\n").unwrap();
        assert!(
            super::super::bg_std_command("git")
                .args(["-C", r.to_str().unwrap(), "add", "."])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            super::super::bg_std_command("git")
                .args(["-C", r.to_str().unwrap(), "commit", "-m", "init"])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    // Pre-existing dirty file on remote before Round 1 starts.
    fs::write(fw_wt.join("PreDirty.java"), "class PreDirty {}\n").unwrap();

    fs::create_dir_all(ws.join(".herdr2")).unwrap();
    let provider_py = ws.join(".herdr2/patch-provider");
    fs::write(
        &provider_py,
        format!(
            r#"#!/usr/bin/env python3
import json, os, subprocess, sys, tempfile

REPOS = [
    ("frameworks/base", {fw:?}),
    ("system/sepolicy", {sep:?}),
]

def snapshot_tree(repo):
    fd, idx = tempfile.mkstemp(prefix="prov-idx-")
    os.close(fd)
    os.unlink(idx)
    env = os.environ.copy()
    env["GIT_INDEX_FILE"] = idx
    try:
        subprocess.run(["git", "-C", repo, "read-tree", "HEAD"], env=env, capture_output=True)
        subprocess.check_call(["git", "-C", repo, "add", "-A"], env=env)
        return subprocess.check_output(["git", "-C", repo, "write-tree"], env=env, text=True).strip()
    finally:
        if os.path.exists(idx):
            os.unlink(idx)

req = json.loads(sys.stdin.read())
op = req["op"]
if op == "init":
    repos_out = [{{"label": lbl, "root": path, "baseline": snapshot_tree(path)}} for lbl, path in REPOS]
    print("H2_DROVE_PATCH_JSON:" + json.dumps({{"ok": True, "repos": repos_out}}))
elif op == "diff":
    entries = req.get("entries") or []
    chunks = []
    if entries:
        for e in entries:
            post = snapshot_tree(e["root"])
            if post == e["baseline"]:
                continue
            cmd = ["git", "-C", e["root"], "diff", f"--src-prefix=a/{{e['prefix']}}", f"--dst-prefix=b/{{e['prefix']}}", e["baseline"], post, "--"]
            if e.get("filters"):
                cmd.extend(e["filters"])
            else:
                cmd.append(".")
                for ex in e.get("excludes") or []:
                    cmd.append(f":(exclude){{ex}}")
            d = subprocess.check_output(cmd, text=True)
            if d.strip():
                chunks.append(d.rstrip())
    else:
        filters = req.get("filters") or []
        excludes = req.get("excludes") or []
        for lbl, path in REPOS:
            head = subprocess.check_output(["git", "-C", path, "rev-parse", "HEAD^{{tree}}"], text=True).strip()
            post = snapshot_tree(path)
            if post == head:
                continue
            scoped_f = [f[len(lbl) + 1:] for f in filters if f.startswith(lbl + "/")]
            if filters and not scoped_f:
                continue
            scoped_ex = [f[len(lbl) + 1:] for f in excludes if f.startswith(lbl + "/")]
            cmd = ["git", "-C", path, "diff", f"--src-prefix=a/{{lbl}}/", f"--dst-prefix=b/{{lbl}}/", head, post, "--"]
            if scoped_f:
                cmd.extend(scoped_f)
            else:
                cmd.append(".")
                for ex in scoped_ex:
                    cmd.append(f":(exclude){{ex}}")
            d = subprocess.check_output(cmd, text=True)
            if d.strip():
                chunks.append(d.rstrip())
    print("H2_DROVE_PATCH_JSON:" + json.dumps({{"ok": True, "patch": "\n".join(chunks), "truncated": False}}))
"#,
            fw = fw_wt.display().to_string(),
            sep = sep_main.display().to_string(),
        ),
    )
    .unwrap();
    fs::set_permissions(&provider_py, fs::Permissions::from_mode(0o755)).unwrap();

    let prev_cfg = std::env::var_os("H2_DROVE_CONFIG");
    let prev_prov = std::env::var_os("H2_DROVE_PATCH_PROVIDER");
    let fake_cfg = root.join("nonexistent-drove.json");
    unsafe {
        std::env::set_var("H2_DROVE_CONFIG", &fake_cfg);
        std::env::remove_var("H2_DROVE_PATCH_PROVIDER");
    }

    let att = format!("att_ws_prov_{}", super::super::crypto::rand_id("a"));
    let ws_str = ws.display().to_string();

    // Round 1: `patch-init` preserves semantic multi-level labels (`frameworks/base`, `system/sepolicy`)!
    let (init1, _) = execute_patch_init(&att, std::slice::from_ref(&ws_str)).unwrap();
    assert_eq!(init1["provider"], json!("workspace"), "{init1}");
    assert_eq!(init1["totalTrackedRoots"], 2, "{init1}");
    fs::write(fw_wt.join("SidebarService.java"), "class SidebarService { int r = 1; }\n").unwrap();
    let (exp1, _) = execute_patch_export_opts(&att, std::slice::from_ref(&ws_str), &[], &[], false, false).unwrap();
    assert_eq!(exp1["changed"], true, "{exp1}");
    let p1 = fs::read_to_string(attempt_patch_path(&att)).unwrap();
    assert!(p1.contains("a/frameworks/base/SidebarService.java") && p1.contains("int r = 1;"), "{p1}");
    assert!(!p1.contains("PreDirty"), "must exclude pre-existing dirty file: {p1}");

    // Round 2 rework after review consumes R1 patch -> pure R2 delta in `system/sepolicy/sidebar.te`.
    let _ = super::super::review_patch::take_attempt_external_patch(&att);
    let _ = execute_patch_init(&att, std::slice::from_ref(&ws_str)).unwrap();
    fs::write(sep_main.join("sidebar.te"), "type sidebar_service, service_manager_type;\n").unwrap();
    let (exp2, _) = execute_patch_export_opts(&att, std::slice::from_ref(&ws_str), &[], &[], false, false).unwrap();
    assert_eq!(exp2["changed"], true, "{exp2}");
    let p2 = fs::read_to_string(attempt_patch_path(&att)).unwrap();
    assert!(p2.contains("a/system/sepolicy/sidebar.te"), "{p2}");
    assert!(!p2.contains("SidebarService.java"), "R2 export must be pure R2 delta: {p2}");
    super::super::review_patch::delete_attempt_patch_files(&[att]);

    // Omitted `patch-init`: invokes `op: "diff"` with empty `entries` and top-level `filters`/`excludes`.
    let att_fb = format!("att_ws_prov_fb_{}", super::super::crypto::rand_id("a"));
    let (exp_fb, _) = execute_patch_export_opts(
        &att_fb,
        std::slice::from_ref(&ws_str),
        &["frameworks/base/SidebarService.java".to_string()],
        &["system/sepolicy/sidebar.te".to_string()],
        false,
        false,
    )
    .unwrap();
    assert_eq!(exp_fb["files"], json!(["frameworks/base/SidebarService.java"]), "{exp_fb}");
    let p_fb = fs::read_to_string(attempt_patch_path(&att_fb)).unwrap();
    assert!(p_fb.contains("SidebarService.java") && !p_fb.contains("sidebar.te"), "{p_fb}");

    unsafe {
        match prev_cfg {
            Some(v) => std::env::set_var("H2_DROVE_CONFIG", v),
            None => std::env::remove_var("H2_DROVE_CONFIG"),
        }
        match prev_prov {
            Some(v) => std::env::set_var("H2_DROVE_PATCH_PROVIDER", v),
            None => std::env::remove_var("H2_DROVE_PATCH_PROVIDER"),
        }
    }
    super::super::review_patch::delete_attempt_patch_files(&[att_fb]);
    let _ = fs::remove_dir_all(root);
}

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn external_patch_provider_graceful_fallback_and_from_file_truncation() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("h2-drove-provider-test-{}", super::super::crypto::rand_id("p")));
    let _ = fs::remove_dir_all(&root);
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();

    let prev_cfg = std::env::var_os("H2_DROVE_CONFIG");
    let prev_cwd = std::env::var_os("H2_DROVE_WORK_CWD");
    let prev_prov = std::env::var_os("H2_DROVE_PATCH_PROVIDER");
    let fake_cfg = root.join("nonexistent-drove.json");
    let provider_py = root.join("prov.py");
    fs::write(
        &provider_py,
        r#"import json, sys
req = json.loads(sys.stdin.read())
if req["op"] == "init":
    print(json.dumps({"ok": True, "trees": {"remote/r1": "sha_pre_1"}}))
elif req["op"] == "diff":
    entries = req.get("entries", [])
    assert entries and entries[0]["root"] == "remote/r1"
    print(json.dumps({"ok": True, "patch": "diff --git a/remote/r1/a.rs b/remote/r1/a.rs\n+fn x() {}\n", "truncated": False}))
"#,
    )
    .unwrap();

    let prov_cmd = serde_json::to_string(&vec!["python3".to_string(), provider_py.display().to_string()]).unwrap();
    // SAFETY: test-local env overrides restored at the end of this test (serialized by ENV_LOCK).
    unsafe {
        std::env::set_var("H2_DROVE_CONFIG", &fake_cfg);
        std::env::set_var("H2_DROVE_WORK_CWD", &ws);
        std::env::set_var("H2_DROVE_PATCH_PROVIDER", &prov_cmd);
    }

    let att = format!("att_prov_{}", super::super::crypto::rand_id("a"));
    let (init_val, _) = execute_patch_init(&att, &[]).unwrap();
    assert_eq!(init_val["provider"], json!("env"), "{init_val}");
    assert_eq!(init_val["totalTrackedRoots"], json!(1), "{init_val}");

    let (exp_val, _) = execute_patch_export_full(&att, &[], &[], &[], false, false, None).unwrap();
    assert_eq!(exp_val["changed"], json!(true), "{exp_val}");
    assert_eq!(exp_val["truncated"], json!(false), "{exp_val}");
    let exported = fs::read_to_string(attempt_patch_path(&att)).unwrap();
    assert!(exported.contains("+fn x() {}"), "{exported}");
    super::super::review_patch::delete_attempt_patch_files(&[att]);

    // Failing provider must NOT crash `patch-init`: gracefully falls back with `fallbackNotice`.
    let att_fb = format!("att_prov_fb_{}", super::super::crypto::rand_id("a"));
    let bad_cmd = serde_json::to_string(&vec![
        "python3".to_string(),
        "-c".to_string(),
        "print('{\"ok\":false,\"error\":\"remote unreachable\"}')".to_string(),
    ])
    .unwrap();
    unsafe {
        std::env::set_var("H2_DROVE_PATCH_PROVIDER", &bad_cmd);
    }
    let (fb_init, fb_msg) = execute_patch_init(&att_fb, &[]).unwrap();
    assert!(fb_init["fallbackNotice"].as_str().is_some_and(|s| s.contains("remote unreachable")), "{fb_init}");
    assert!(fb_msg.contains("fallback"), "{fb_msg}");

    // `--from-file` fallback imports oversized patch and flags `truncated: true`, and `--append` preserves `truncated: true`.
    let big_file = root.join("big_remote.patch");
    let mut big = String::from("diff --git a/remote/r1/big.rs b/remote/r1/big.rs\n");
    let line = "+// yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy\n";
    while big.len() <= crate::pair::patch_file::MAX_SAVED_PATCH_BYTES + 1024 {
        big.push_str(line);
    }
    fs::write(&big_file, &big).unwrap();
    let (ff_val, ff_msg) =
        execute_patch_export_full(&att_fb, &[], &[], &[], false, false, Some(big_file.to_str().unwrap())).unwrap();
    assert_eq!(ff_val["truncated"], json!(true), "{ff_val}");
    assert!(ff_msg.contains("TRUNCATED at 2 MiB"), "{ff_msg}");

    let (app_val, _) = finalize_exported_patch(
        &att_fb,
        &attempt_patch_path(&att_fb),
        "diff --git a/remote/r1/extra.rs b/remote/r1/extra.rs\n+fn y() {}\n",
        true,
        false,
    )
    .unwrap();
    assert_eq!(app_val["truncated"], json!(true), "append must preserve truncation marker: {app_val}");

    unsafe {
        match prev_cfg {
            Some(v) => std::env::set_var("H2_DROVE_CONFIG", v),
            None => std::env::remove_var("H2_DROVE_CONFIG"),
        }
        match prev_cwd {
            Some(v) => std::env::set_var("H2_DROVE_WORK_CWD", v),
            None => std::env::remove_var("H2_DROVE_WORK_CWD"),
        }
        match prev_prov {
            Some(v) => std::env::set_var("H2_DROVE_PATCH_PROVIDER", v),
            None => std::env::remove_var("H2_DROVE_PATCH_PROVIDER"),
        }
    }
    super::super::review_patch::delete_attempt_patch_files(&[att_fb]);
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn local_symlink_provider_maps_relative_and_absolute_symlink_files_including_deletions() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("herdr2-symlink-prov-{}", super::super::crypto::rand_id("s")));
    let ws = root.join("harness");
    let real_aosp = root.join("real_aosp");
    let fw = real_aosp.join("frameworks/base");
    let ext_sdk = root.join("real_ext_sdk");

    for r in [&fw, &ext_sdk] {
        fs::create_dir_all(r).unwrap();
        for args in [
            &["init", "-b", "main"][..],
            &["config", "user.email", "t@drove.local"][..],
            &["config", "user.name", "Test"][..],
        ] {
            assert!(super::super::bg_std_command("git").arg("-C").arg(r).args(args).output().unwrap().status.success());
        }
        fs::write(r.join("Base.txt"), "v0\n").unwrap();
        fs::write(r.join("Gone.txt"), "bye\n").unwrap();
        assert!(
            super::super::bg_std_command("git")
                .args(["-C", r.to_str().unwrap(), "add", "."])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            super::super::bg_std_command("git")
                .args(["-C", r.to_str().unwrap(), "commit", "-m", "init"])
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    fs::create_dir_all(ws.join(".herdr2")).unwrap();
    fs::create_dir_all(ws.join("ext")).unwrap();
    symlink(&real_aosp, ws.join("aosp")).unwrap();
    symlink(&ext_sdk, ws.join("ext/sdk")).unwrap();

    let hook = ws.join(".herdr2/patch-provider");
    fs::write(
        &hook,
        format!(
            r#"#!/usr/bin/env python3
import json, os, subprocess, sys, tempfile
REPOS = [("frameworks/base", {fw:?}), ("@sdk", {sdk:?})]
def snap(repo):
    fd, idx = tempfile.mkstemp(prefix="sym-idx-")
    os.close(fd); os.unlink(idx)
    env = os.environ.copy(); env["GIT_INDEX_FILE"] = idx
    try:
        subprocess.run(["git", "-C", repo, "read-tree", "HEAD"], env=env, capture_output=True)
        subprocess.check_call(["git", "-C", repo, "add", "-A"], env=env)
        return subprocess.check_output(["git", "-C", repo, "write-tree"], env=env, text=True).strip()
    finally:
        if os.path.exists(idx): os.unlink(idx)
req = json.loads(sys.stdin.read())
if req["op"] == "init":
    print("H2_DROVE_PATCH_JSON:" + json.dumps({{"ok": True, "repos": [{{"label": l, "root": p, "baseline": snap(p)}} for l, p in REPOS]}}))
elif req["op"] == "diff":
    chunks = []
    for e in req.get("entries") or []:
        post = snap(e["root"])
        if post == e["baseline"]: continue
        cmd = ["git", "-C", e["root"], "diff", f"--src-prefix=a/{{e['prefix']}}", f"--dst-prefix=b/{{e['prefix']}}", e["baseline"], post, "--"] + (e.get("filters") or ["."])
        d = subprocess.check_output(cmd, text=True)
        if d.strip(): chunks.append(d.rstrip())
    print("H2_DROVE_PATCH_JSON:" + json.dumps({{"ok": True, "patch": "\n".join(chunks), "truncated": False}}))
"#,
            fw = fw.display().to_string(),
            sdk = ext_sdk.display().to_string(),
        ),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    let prev_cfg = std::env::var_os("H2_DROVE_CONFIG");
    let prev_cwd = std::env::var_os("H2_DROVE_WORK_CWD");
    let prev_prov = std::env::var_os("H2_DROVE_PATCH_PROVIDER");
    let fake_cfg = root.join("nonexistent-drove.json");
    unsafe {
        std::env::set_var("H2_DROVE_CONFIG", &fake_cfg);
        std::env::set_var("H2_DROVE_WORK_CWD", &ws);
        std::env::remove_var("H2_DROVE_PATCH_PROVIDER");
    }

    let att = format!("att_sym_{}", super::super::crypto::rand_id("a"));
    execute_patch_init(&att, &[]).unwrap();
    fs::write(ws.join("aosp/frameworks/base/Base.txt"), "v1\n").unwrap();
    fs::remove_file(ws.join("ext/sdk/Gone.txt")).unwrap();

    // Relative symlink paths (`aosp/...`, `ext/sdk/...`)
    let (e1, _) = execute_patch_export_opts(
        &att,
        &[],
        &["aosp/frameworks/base/Base.txt".into(), "ext/sdk/Gone.txt".into()],
        &[],
        false,
        false,
    )
    .unwrap();
    assert_eq!(e1["files"], json!(["frameworks/base/Base.txt", "@sdk/Gone.txt"]), "{e1}");

    // Absolute symlink paths (`<ws>/aosp/...`, `<ws>/ext/sdk/...`)
    let (e2, _) = execute_patch_export_opts(
        &att,
        &[],
        &[
            ws.join("aosp/frameworks/base/Base.txt").display().to_string(),
            ws.join("ext/sdk/Gone.txt").display().to_string(),
        ],
        &[],
        false,
        false,
    )
    .unwrap();
    assert_eq!(e2["files"], json!(["frameworks/base/Base.txt", "@sdk/Gone.txt"]), "{e2}");

    unsafe {
        match prev_cfg {
            Some(v) => std::env::set_var("H2_DROVE_CONFIG", v),
            None => std::env::remove_var("H2_DROVE_CONFIG"),
        }
        match prev_cwd {
            Some(v) => std::env::set_var("H2_DROVE_WORK_CWD", v),
            None => std::env::remove_var("H2_DROVE_WORK_CWD"),
        }
        match prev_prov {
            Some(v) => std::env::set_var("H2_DROVE_PATCH_PROVIDER", v),
            None => std::env::remove_var("H2_DROVE_PATCH_PROVIDER"),
        }
    }
    super::super::review_patch::delete_attempt_patch_files(&[att]);
    let _ = fs::remove_dir_all(&root);
}
