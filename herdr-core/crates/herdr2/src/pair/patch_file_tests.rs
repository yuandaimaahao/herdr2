use super::*;

#[test]
fn extracts_and_strips_multi_repo_pair_result_receipt() {
    let raw = "Updated 2 remote repos.\n\n<pair-result>{\"changed\":true,\"repos\":[\"buildlink:/work/aosp/frameworks/base\",\"buildlink:/work/aosp/vendor/TranGame\"],\"targets\":[\"frameworks/base/Foo.java\",\"vendor/TranGame/Bar.cpp\"]}</pair-result>\n";
    let (clean, rec) = extract_and_strip_sub_receipt(raw);
    assert_eq!(clean, "Updated 2 remote repos.");
    let rec = rec.expect("receipt parsed");
    assert!(rec.changed);
    assert_eq!(rec.repos.len(), 2);
    assert_eq!(rec.targets, vec!["frameworks/base/Foo.java", "vendor/TranGame/Bar.cpp"]);

    let unchanged =
        "Checked everything; no edits required.\n<pair-result>{\"changed\":false,\"targets\":[]}</pair-result>";
    let (clean2, rec2) = extract_and_strip_sub_receipt(unchanged);
    assert_eq!(clean2, "Checked everything; no edits required.");
    assert!(!rec2.unwrap().changed);

    // Quoted or echoed instruction lines after a real standalone receipt must not shadow it.
    let with_echo = "<pair-result>{\"changed\":true,\"repos\":[\"r1\"],\"targets\":[\"r1/a.c\"]}</pair-result>\necho: instruction `<pair-result>{\"changed\":true|false}</pair-result>`\n";
    let (clean3, rec3) = extract_and_strip_sub_receipt(with_echo);
    assert!(clean3.starts_with("echo: instruction"));
    assert_eq!(rec3.unwrap().repos, vec!["r1"]);
}

#[test]
fn patch_record_and_scoped_export_exclude_prior_dirty_and_concurrent_edits() {
    let tmp = std::env::temp_dir().join(format!("h2-patch-cli-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let run_git = |args: &[&str]| {
        let out = crate::platform::bg_command("git")
            .args(args)
            .current_dir(&tmp)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success());
    };
    run_git(&["init"]);
    fs::write(tmp.join("target.rs"), "fn base() {}\n").unwrap();
    fs::write(tmp.join("concurrent.rs"), "fn human() {}\n").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "init"]);
    // Dirty edit from an earlier uncommitted round: must NOT leak into this round's patch.
    fs::write(tmp.join("target.rs"), "fn base() {}\n// dirty-round-0\n").unwrap();

    let id = format!("dp_unit_{}", std::process::id());
    let p = prepare_dispatch_patch_slot(&id);
    assert!(!p.exists());
    let root_str = tmp.display().to_string();
    let rec = cli_patch_record(&id, std::slice::from_ref(&root_str)).expect("record");
    assert_eq!(rec["recorded"].as_array().map(Vec::len), Some(1));
    // Second record call on same repo is idempotent even after editing.
    fs::write(tmp.join("target.rs"), "fn base() {}\n// dirty-round-0\nfn sub_added() {}\n").unwrap();
    fs::write(tmp.join("new_sub.rs"), "pub struct SubNew;\n").unwrap();
    // Concurrent human edit in the same workspace: must NOT appear when sub exports `--files`.
    fs::write(tmp.join("concurrent.rs"), "fn human() { /* concurrent */ }\n").unwrap();
    let rec_again = cli_patch_record(&id, std::slice::from_ref(&root_str)).expect("idempotent record");
    assert_eq!(rec_again["skippedExisting"].as_array().map(Vec::len), Some(1));

    let exp = cli_patch_export(
        &id,
        std::slice::from_ref(&root_str),
        &[format!("{root_str}/target.rs"), format!("{root_str}/new_sub.rs")],
        false,
        false,
    )
    .expect("export");
    assert!(exp["patchFile"].is_string());
    let loaded = read_patch_file_bounded(&p).expect("loaded");
    assert!(loaded.contains("+fn sub_added() {}") && loaded.contains("+pub struct SubNew;"), "{loaded}");
    assert!(!loaded.contains("+dirty-round-0") && !loaded.contains("+// dirty-round-0"), "{loaded}");
    assert!(!loaded.contains("concurrent"), "concurrent human edit must be excluded: {loaded}");

    delete_dispatch_patch_files(&[id]);
    let _ = fs::remove_dir_all(&tmp);
    assert!(!p.exists());
}

#[test]
fn truncate_patch_bytes_safely_preserves_utf8_lines_and_reports_truncation() {
    let small = b"diff --git a/a.rs b/a.rs\n+ok\n";
    let (txt, tr) = truncate_patch_bytes_safely(small, 64);
    assert!(!tr);
    assert_eq!(txt, String::from_utf8_lossy(small));

    // Cut right inside a 3-byte Chinese UTF-8 character on line 2 -> trims back to line 1 `\n`.
    let multi = "line1\n中文测试\n".as_bytes();
    let (cut_txt, cut_tr) = truncate_patch_bytes_safely(multi, 8);
    assert!(cut_tr);
    assert_eq!(cut_txt, "line1\n");
}

#[test]
fn patch_export_from_file_imports_appends_and_flags_oversized_patch() {
    let tmp = std::env::temp_dir().join(format!("h2-patch-from-file-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let id = format!("dp_from_file_{}", std::process::id());
    let p = prepare_dispatch_patch_slot(&id);

    let part1 = tmp.join("p1.patch");
    let part2 = tmp.join("p2.patch");
    fs::write(&part1, "diff --git a/a.rs b/a.rs\n+fn a() {}\n").unwrap();
    fs::write(&part2, "diff --git a/b.rs b/b.rs\n+fn b() {}\n").unwrap();

    let r1 = cli_patch_export_from_file(&id, part1.to_str().unwrap(), false, None).unwrap();
    assert_eq!(r1["fromFile"], json!(true));
    assert_eq!(r1["truncated"], json!(false));

    let r2 = cli_patch_export_from_file(&id, part2.to_str().unwrap(), true, None).unwrap();
    assert_eq!(r2["truncated"], json!(false));
    assert_eq!(r2["files"], json!(["a.rs", "b.rs"]));

    // Oversized (> 2 MiB) patch must surface `truncated: true` and `warning`.
    let big_path = tmp.join("big.patch");
    let mut big = String::from("diff --git a/big.rs b/big.rs\n");
    let line = "+// xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n";
    while big.len() <= MAX_SAVED_PATCH_BYTES + 1024 {
        big.push_str(line);
    }
    fs::write(&big_path, &big).unwrap();
    let r_big = cli_patch_export_from_file(&id, big_path.to_str().unwrap(), false, None).unwrap();
    assert_eq!(r_big["truncated"], json!(true), "{r_big}");
    assert!(r_big["warning"].as_str().is_some_and(|w| w.contains("2 MiB")), "{r_big}");
    let (loaded, loaded_tr) = read_patch_file_bounded_with_status(&p).unwrap();
    assert!(loaded_tr);
    let evidence = evidence::collect(&id, None, &mut vec![], &mut vec![]);
    assert!(evidence.patches[0].truncated);
    assert!(!evidence.issues.is_empty());
    assert!(loaded.len() <= MAX_SAVED_PATCH_BYTES);
    assert!(loaded.ends_with('\n'));

    delete_dispatch_patch_files(&[id]);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn detect_completed_edit_tool_calls_catches_remote_and_local_writes_and_ignores_patch_dir() {
    use crate::transcript::Entry;
    let entries = vec![
        Entry::ToolCall {
            turn: 1,
            id: "1".into(),
            title: "buildlink.server_read src/foo.rs".into(),
            tool_kind: Some("read".into()),
            status: "completed".into(),
            detail: None,
            attachments: Vec::new(),
            ts_ms: 1,
        },
        Entry::ToolCall {
            turn: 1,
            id: "2".into(),
            title: "Write /tmp/herdr2-pair-diffs/dp_1.patch".into(),
            tool_kind: Some("edit".into()),
            status: "completed".into(),
            detail: None,
            attachments: Vec::new(),
            ts_ms: 2,
        },
        Entry::ToolCall {
            turn: 1,
            id: "3".into(),
            title: "mcp__buildlink__server_edit frameworks/base/A.java".into(),
            tool_kind: None,
            status: "completed".into(),
            detail: None,
            attachments: Vec::new(),
            ts_ms: 3,
        },
    ];
    assert_eq!(detect_completed_edit_tool_calls(&entries), vec!["server_edit"]);
}
