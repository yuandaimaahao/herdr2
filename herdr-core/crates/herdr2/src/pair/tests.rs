use super::*;

#[test]
fn infer_startup_dialog_keys_handles_claude_no_exit_and_yes_defaults() {
    let claude_no_first = "\
Quick safety check: Is this a project you created or one you trust?
❯ No, exit
  Yes, I trust this folder
Enter to confirm · Esc to cancel";
    assert_eq!(infer_startup_dialog_keys(claude_no_first), (Some("down,enter".into()), Some("esc".into())));

    let yes_first = "\
Quick safety check: Is this a project you created or one you trust?
❯ Yes, I trust this folder
  No, exit";
    assert_eq!(infer_startup_dialog_keys(yes_first), (Some("enter".into()), Some("esc".into())));

    let generic = "Some unknown startup prompt\nPress a key";
    assert_eq!(infer_startup_dialog_keys(generic), (None, Some("esc".into())));
}

#[test]
fn build_dispatch_summary_formats_verify_exit_code_cleanly() {
    let failed = PairVerifyResult {
        cmd: "pytest".into(),
        exit_code: Some(1),
        ok: false,
        output: "AssertionError".into(),
        truncated: false,
        duration_ms: 42,
        auto_retried: false,
        skipped_duplicate: false,
        digest: None,
        ..Default::default()
    };
    let summary = build_dispatch_summary(
        "verify_failed",
        &[],
        &[],
        &[],
        Some(&failed),
        false,
        Some("Final summary line\nDetails"),
        &[],
    );
    assert!(summary.contains("verify failed (exit 1)"), "summary: {summary}");
    assert!(!summary.contains("Some("), "must not leak Option Debug format: {summary}");
    assert!(summary.contains("Final summary line"), "summary: {summary}");

    let failed_none = PairVerifyResult { exit_code: None, ..failed };
    let summary_none = build_dispatch_summary("verify_failed", &[], &[], &[], Some(&failed_none), false, Some(""), &[]);
    assert!(summary_none.contains("verify failed"), "summary: {summary_none}");
    assert!(!summary_none.contains("None"), "summary: {summary_none}");
}

#[test]
fn build_dispatch_summary_reports_autofix_and_reverts() {
    let passed = PairVerifyResult {
        cmd: "cargo test".into(),
        exit_code: Some(0),
        ok: true,
        output: String::new(),
        truncated: false,
        duration_ms: 0,
        auto_retried: false,
        skipped_duplicate: false,
        digest: None,
        ..Default::default()
    };
    let summary = build_dispatch_summary("done", &[], &[], &[], Some(&passed), false, None, &[]);
    assert!(summary.contains("verify passed"), "summary: {summary}");
    assert!(!summary.contains("deduped"), "summary: {summary}");

    let fixed = PairVerifyResult { auto_retried: true, ..passed };
    let summary = build_dispatch_summary("done", &[], &[], &[], Some(&fixed), false, None, &[]);
    assert!(summary.contains("verify passed (after 1 auto-fix)"), "summary: {summary}");

    let reverted = vec!["vendor/x.js".to_string(), "node_modules/y.js".to_string()];
    let summary = build_dispatch_summary("done", &[], &[], &[], None, false, None, &reverted);
    assert!(summary.contains("reverted 2 collateral file(s)"), "summary: {summary}");
}
