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
fn screen_receipt_recovery_requires_current_dispatch_identity() {
    let good = "<pair-result>{\"dispatchId\":\"dp_cur\",\"changed\":true,\"targets\":[\"a.rs\"],\"workerCheck\":{\"status\":\"passed\",\"summary\":\"cargo test\"}}</pair-result>";
    assert_eq!(recover_screen_receipt_line(good, "dp_cur").as_deref(), Some(good));
    // Legacy id-less receipts, foreign dispatch ids and non-standalone mentions never recover
    // from a screen (the screen cannot be scoped to the current turn).
    assert!(
        recover_screen_receipt_line(
            "<pair-result>{\"changed\":true,\"workerCheck\":{\"status\":\"passed\",\"summary\":\"x\"}}</pair-result>",
            "dp_cur"
        )
        .is_none()
    );
    assert!(recover_screen_receipt_line(good, "dp_other").is_none());
    assert!(recover_screen_receipt_line(&format!("End with one standalone {good}"), "dp_cur").is_none());
    // No fallback past an invalid newest receipt: a foreign-id receipt below a valid current-id
    // one means the newest output is not this turn's report.
    let screen = format!("{good}\n<pair-result>{{\"dispatchId\":\"dp_old\",\"changed\":false}}</pair-result>");
    assert!(recover_screen_receipt_line(&screen, "dp_cur").is_none());
}

#[test]
fn screen_receipt_recovery_rejects_prompt_template_echoes() {
    let tpl = super::super::prompts::receipt_template_payload("dp_cur");
    // Exact payload echo...
    assert!(recover_screen_receipt_line(&format!("<pair-result>{tpl}</pair-result>"), "dp_cur").is_none());
    // ...and a structurally identical echo with reordered JSON keys.
    let reordered = "<pair-result>{\"workerCheck\":{\"summary\":\"commands and outcomes\",\"status\":\"skipped\"},\"targets\":[],\"repos\":[],\"changed\":true,\"dispatchId\":\"dp_cur\"}</pair-result>";
    assert!(recover_screen_receipt_line(reordered, "dp_cur").is_none());
    let receipt = parse_receipt_json(&tpl).expect("template parses");
    assert!(receipt_is_prompt_template_echo(&receipt, "dp_cur"));
    assert!(!receipt_is_prompt_template_echo(&receipt, "dp_other"));
    let mut real = receipt;
    real.worker_check = Some(crate::pair::types::PairWorkerCheck {
        status: crate::pair::types::PairCheckStatus::Passed,
        summary: "ran tests".into(),
    });
    assert!(!receipt_is_prompt_template_echo(&real, "dp_cur"));
}

#[test]
fn nested_opening_tag_is_rejected_and_stripped_only_once() {
    let raw = "before\n<pair-result>{\n<pair-result>{}</pair-result>\nafter";
    assert!(extract_and_strip_sub_receipt(raw).1.is_none());
    assert_eq!(strip_all_standalone_receipts(raw), "before\nafter");
}

#[test]
fn strip_all_standalone_receipts_removes_every_occurrence() {
    let raw = "intro\n<pair-result>{\"changed\":false}</pair-result>\nmid\n<pair-result>{\"dispatchId\":\"dp_x\",\"changed\":true}</pair-result>\ntail";
    let stripped = strip_all_standalone_receipts(raw);
    assert_eq!(stripped, "intro\nmid\ntail");
    assert!(!stripped.contains("<pair-result>"));
    assert_eq!(strip_all_standalone_receipts("no receipts here"), "no receipts here");
}

#[test]
fn explicit_invalid_identity_conflict_and_malformed_newest_reject_receipts() {
    for invalid in [
        r#"{"dispatchId":"dp_old","dispatchId":"dp_cur","changed":true}"#,
        r#"{"dispatchId":"dp_cur","dispatch":null,"changed":true}"#,
        r#"{"dispatchId":"dp_cur","taskRev":1,"task_rev":2}"#,
        r#"{"changed":true} hidden trailing content"#,
    ] {
        assert!(parse_receipt_json(invalid).is_none(), "{invalid}");
    }
    // An explicit empty/invalid dispatchId is NOT a legacy id-less receipt.
    assert!(extract_and_strip_sub_receipt(
        "<pair-result>{\"dispatchId\":\"\",\"changed\":true,\"workerCheck\":{\"status\":\"passed\",\"summary\":\"x\"}}</pair-result>"
    )
    .1
    .is_none());
    assert!(extract_and_strip_sub_receipt(
        "<pair-result>{\"dispatchId\":42,\"changed\":true,\"workerCheck\":{\"status\":\"passed\",\"summary\":\"x\"}}</pair-result>"
    )
    .1
    .is_none());
    // A malformed NEWEST standalone receipt never falls back to an older passed one.
    let fallback = "worked\n<pair-result>{\"changed\":true,\"workerCheck\":{\"status\":\"passed\",\"summary\":\"ok\"}}</pair-result>\nmid\n<pair-result>{\"dispatchId\":\"dp_9\",\"changed\":</pair-result>";
    let (clean, rec) = extract_and_strip_sub_receipt(fallback);
    assert!(rec.is_none(), "malformed newest must reject, not fall back");
    assert!(clean.contains("worked") && clean.contains("mid"), "{clean}");
    // Repeated IDENTICAL receipts count exactly once.
    let same = "<pair-result>{\"dispatchId\":\"dp_1\",\"changed\":true,\"workerCheck\":{\"status\":\"passed\",\"summary\":\"ok\"}}</pair-result>";
    let (clean, rec) = extract_and_strip_sub_receipt(&format!("head\n{same}\nmid\n{same}\ntail"));
    let rec = rec.expect("identical duplicates dedupe to one");
    assert_eq!(rec.dispatch_id.as_deref(), Some("dp_1"));
    assert_eq!(clean, "head\nmid\ntail");
    // Conflicting payloads (same reply) are rejected outright.
    let other = "<pair-result>{\"dispatchId\":\"dp_1\",\"changed\":false,\"workerCheck\":{\"status\":\"failed\",\"summary\":\"no\"}}</pair-result>";
    let (clean, rec) = extract_and_strip_sub_receipt(&format!("head\n{same}\nmid\n{other}\ntail"));
    assert!(rec.is_none(), "conflicting receipts must be rejected");
    assert_eq!(clean, format!("head\n{same}\nmid\n{other}\ntail"), "rejected receipts keep the body intact");
}

#[test]
fn truncated_newest_open_tag_never_falls_back_to_older_receipt() {
    let good = "<pair-result>{\"dispatchId\":\"dp_1\",\"changed\":true,\"workerCheck\":{\"status\":\"passed\",\"summary\":\"ok\"}}</pair-result>";
    let truncated = "<pair-result>{\"dispatchId\":\"dp_1\",\"changed\":true,\"workerChe";
    let raw = format!("head\n{good}\nmid\n{truncated}");
    let (clean, rec) = extract_and_strip_sub_receipt(&raw);
    assert!(rec.is_none(), "truncated newest open tag must reject, not resurrect the older passed receipt");
    assert_eq!(clean, raw.trim());
    // The marker is detected even with nothing before it.
    assert!(has_truncated_receipt_open("<pair-result>{\"changed\":"));
    // Once closed it is no longer a truncated marker.
    assert!(!has_truncated_receipt_open(&format!("{truncated}</pair-result>")));
    // Screen recovery: newest occurrence truncated -> no receipt, no fallback to the older good line.
    assert!(recover_screen_receipt_line(&raw, "dp_1").is_none());
}
