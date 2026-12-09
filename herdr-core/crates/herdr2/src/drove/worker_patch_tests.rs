use super::*;

#[test]
fn patch_init_and_export_handles_multi_repo_git_and_preserves_ledger_across_verify_retries() {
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
    let _ = finalize_exported_patch(&att, &attempt_patch_path(&att), "", true).unwrap();
    let body = fs::read_to_string(attempt_patch_path(&att)).unwrap();
    assert!(body.contains("+class Base { int fw = 2; }") && body.contains("+class NewHelper {}"), "{body}");
    assert!(!body.contains("PreDirty1") && !body.contains("PreDirty2"), "leaked dirty files: {body}");

    super::super::review_patch::delete_attempt_patch_files(&[att]);
    let _ = fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn aosp_harness_buildlink_patch_init_and_export_tracks_per_round_remote_deltas_and_fallback_diff() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("herdr2-aosp-bl-wpatch-{}", super::super::crypto::rand_id("t")));
    let harness_dir = root.join("harness");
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

    fs::create_dir_all(harness_dir.join("bin")).unwrap();
    fs::create_dir_all(harness_dir.join("features/dev-sidebar")).unwrap();
    fs::write(harness_dir.join("harness.json"), r#"{"feature":"dev-sidebar"}"#).unwrap();
    fs::write(
        harness_dir.join("features/dev-sidebar/repos.tsv"),
        "frameworks/base\tFramework service\nsystem/sepolicy\tSELinux policy\n",
    )
    .unwrap();
    fs::write(
        harness_dir.join(".harness-target.json"),
        serde_json::to_vec(&json!({
            "mode": "buildlink",
            "profile": "buildlink",
            "remote_root": remote_wt.display().to_string(),
            "physical_root": remote_wt.display().to_string(),
            "primary_remote_root": remote_aosp.display().to_string(),
            "root_arg": remote_wt.display().to_string(),
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        harness_dir.join(".harness-worktree.json"),
        serde_json::to_vec(&json!({
            "mode": "buildlink",
            "feature": "dev-sidebar",
            "profile": "buildlink",
            "remote_root": remote_aosp.display().to_string(),
            "remote_worktree": remote_wt.display().to_string(),
            "repos": ["frameworks/base"],
            "repo_worktrees": {
                "frameworks/base": fw_wt.display().to_string()
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Mock `bin/harness` supporting `diff --json` for the omitted `patch-init` fallback test.
    let harness_bin = harness_dir.join("bin/harness");
    let fallback_patch = "diff --git a/frameworks/base/Fallback.java b/frameworks/base/Fallback.java\nnew file mode 100644\n--- /dev/null\n+++ b/frameworks/base/Fallback.java\n@@ -0,0 +1 @@\n+class Fallback {}\ndiff --git a/system/sepolicy/Sibling.te b/system/sepolicy/Sibling.te\nnew file mode 100644\n--- /dev/null\n+++ b/system/sepolicy/Sibling.te\n@@ -0,0 +1 @@\n+allow sib;\n";
    let fallback_json = serde_json::to_string(&json!({
        "ok": true,
        "tree_sha": "agg_sha_1",
        "changed_files": ["frameworks/base/Fallback.java", "system/sepolicy/Sibling.te"],
        "file_hashes": {},
        "patch": fallback_patch,
    }))
    .unwrap();
    fs::write(&harness_bin, format!("#!/usr/bin/env bash\nprintf '%s\\n' {}\n", posix_shell_quote(&fallback_json)))
        .unwrap();
    fs::set_permissions(&harness_bin, fs::Permissions::from_mode(0o755)).unwrap();

    // Mock `buildlink` CLI that executes `exec -- <remote_cmd>` locally in bash.
    let mock_bl = root.join("mock-buildlink");
    fs::write(
        &mock_bl,
        "#!/usr/bin/env bash\nwhile [[ $# -gt 0 ]]; do\n  if [[ \"$1\" == \"--\" ]]; then shift; exec bash -c \"$1\"; fi\n  shift\ndone\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&mock_bl, fs::Permissions::from_mode(0o755)).unwrap();

    let att = format!("att_aosp_bl_{}", super::super::crypto::rand_id("a"));
    let h_str = harness_dir.display().to_string();
    let prev_bl = std::env::var_os("H2_BUILDLINK_BIN");
    // SAFETY: test-local override for mock buildlink binary resolution.
    unsafe {
        std::env::set_var("H2_BUILDLINK_BIN", &mock_bl);
    }

    // Round 1: `patch-init` -> edit remote worktree `frameworks/base` -> `patch-export`
    let (init1, _) = execute_patch_init(&att, std::slice::from_ref(&h_str)).unwrap();
    assert_eq!(init1["totalTrackedRoots"], 2, "{init1}");
    fs::write(fw_wt.join("SidebarService.java"), "class SidebarService { int r = 1; }\n").unwrap();
    let (exp1, _) = execute_patch_export_opts(&att, std::slice::from_ref(&h_str), &[], &[], false, false).unwrap();
    assert_eq!(exp1["changed"], true, "{exp1}");
    let p1 = fs::read_to_string(attempt_patch_path(&att)).unwrap();
    assert!(p1.contains("a/frameworks/base/SidebarService.java") && p1.contains("int r = 1;"), "{p1}");
    assert!(!p1.contains("PreDirty"), "must exclude pre-existing dirty file: {p1}");

    // Simulate Review R1 consuming patch & resetting ledger, then Round 2 rework delta!
    let _ = super::super::review_patch::take_attempt_external_patch(&att);
    let _ = execute_patch_init(&att, std::slice::from_ref(&h_str)).unwrap();
    fs::write(sep_main.join("sidebar.te"), "type sidebar_service, service_manager_type;\n").unwrap();
    let (exp2, _) = execute_patch_export_opts(&att, std::slice::from_ref(&h_str), &[], &[], false, false).unwrap();
    assert_eq!(exp2["changed"], true, "{exp2}");
    let p2 = fs::read_to_string(attempt_patch_path(&att)).unwrap();
    assert!(p2.contains("a/system/sepolicy/sidebar.te"), "{p2}");
    assert!(!p2.contains("SidebarService.java"), "R2 export must be pure R2 delta: {p2}");
    super::super::review_patch::delete_attempt_patch_files(&[att]);

    // Fallback when `patch-init` was omitted: uses `./bin/harness diff --json` + `aosp/` filter normalization!
    let att_fb = format!("att_aosp_fb_{}", super::super::crypto::rand_id("a"));
    let (exp_fb, _) = execute_patch_export_opts(
        &att_fb,
        std::slice::from_ref(&h_str),
        &["aosp/frameworks/base/Fallback.java".to_string()],
        &["system/sepolicy/Sibling.te".to_string()],
        false,
        false,
    )
    .unwrap();
    assert_eq!(exp_fb["files"], json!(["frameworks/base/Fallback.java"]), "{exp_fb}");
    let p_fb = fs::read_to_string(attempt_patch_path(&att_fb)).unwrap();
    assert!(p_fb.contains("Fallback.java") && !p_fb.contains("Sibling.te"), "{p_fb}");

    unsafe {
        match prev_bl {
            Some(v) => std::env::set_var("H2_BUILDLINK_BIN", v),
            None => std::env::remove_var("H2_BUILDLINK_BIN"),
        }
    }
    super::super::review_patch::delete_attempt_patch_files(&[att_fb]);
    let _ = fs::remove_dir_all(root);
}
