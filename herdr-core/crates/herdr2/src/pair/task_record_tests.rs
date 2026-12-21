use super::*;
use crate::pair::types::PairSliceSpec;

fn rec() -> PairTaskRecord {
    PairTaskRecord::refresh_from_dispatch(
        "dp_t1",
        "Implement the persistent task record.",
        DispatchTaskFields {
            title: Some("title"),
            acceptance: Some("tests pass"),
            constraints: Some("no protocol changes"),
            scope_files: &["src/a.rs".to_string()],
            ..Default::default()
        },
        1_000,
    )
}

#[test]
fn refresh_seeds_goal_and_caps_fields() {
    let r = PairTaskRecord::refresh_from_dispatch(
        "dp_t1",
        &format!("goal\n{}", "x".repeat(8 * 1024)),
        DispatchTaskFields::default(),
        5,
    );
    assert_eq!(r.version, 0);
    assert!(r.original_goal.len() <= 4 * 1024 + 32, "{}", r.original_goal.len());
    assert!(r.revisions.is_empty());
    // Old state.json without task fields deserializes into an empty record (legacy compat).
    let legacy: PairTaskRecord = serde_json::from_str(
        "{\"taskId\":\"dp_t1\",\"createdMs\":1,\"updatedMs\":1,\"version\":0,\"originalGoal\":\"g\"}",
    )
    .unwrap();
    assert_eq!(legacy.original_goal, "g");
    assert!(legacy.progress.is_empty() && legacy.revisions.is_empty());
}

#[test]
fn revisions_validate_kind_target_and_version() {
    let mut r = rec();
    // Default append.
    assert_eq!(r.push_revision("", "also cover CLI", None, Some("dp_2"), 2_000).unwrap(), 1);
    // correct must name an existing target.
    assert!(r.push_revision("correct", "fixed", None, None, 2_001).is_err());
    assert!(r.push_revision("correct", "fixed", Some(9), None, 2_002).is_err());
    // correcting the original goal (target 0) and an existing revision both work.
    assert_eq!(r.push_revision("correct", "fixed typo", Some(0), None, 2_003).unwrap(), 2);
    assert_eq!(r.push_revision("replace", "new direction", Some(1), None, 2_004).unwrap(), 3);
    assert!(r.push_revision("bump", "x", None, None, 2_005).is_err());
    assert!(r.push_revision("append", "   ", None, None, 2_006).is_err());
    // An UNDELIVERED rewrite retires nothing: retrying the same target stays allowed.
    assert!(r.push_revision("correct", "retry after failed delivery", Some(1), None, 2_006).is_ok());
    // A DELIVERED rewrite retires its target: correcting it would resurrect a replaced
    // requirement.
    r.mark_delivery(3, true, 2_007);
    assert!(r.push_revision("correct", "again", Some(1), None, 2_008).is_err());
    // Correcting the effective version still works after a delivered replace.
    assert_eq!(r.push_revision("correct", "adjust", Some(3), None, 2_009).unwrap(), 5);
    // Append never carries supersedes; correct/replace do.
    assert!(r.revisions.iter().all(|x| x.supersedes.is_none() || x.kind != "append"));
    assert_eq!(r.revisions.iter().find(|x| x.kind == "replace").unwrap().supersedes, Some(1));
    // Revision text is bounded.
    let mut r2 = rec();
    r2.push_revision("append", &"y".repeat(4 * 1024), None, None, 3_000).unwrap();
    assert!(r2.revisions[0].text.len() <= 1024 + 32);
}

#[test]
fn delivery_acknowledgement_and_receipt_revision_check() {
    let mut r = rec();
    r.push_revision("append", "first steer", None, Some("dp_2"), 2_000).unwrap();
    r.push_revision("append", "second steer", None, Some("dp_2"), 2_100).unwrap();
    r.mark_delivery(1, true, 2_050);
    r.mark_delivery(2, false, 2_150);
    assert_eq!(r.unconfirmed_revisions(), vec![1]);
    // Receipt confirming v1 while v2 exists -> explicit behind diagnostic.
    assert!(r.check_receipt_revision(Some(1)).is_some_and(|d| d.contains("v1") && d.contains("v2")));
    assert!(r.check_receipt_revision(Some(2)).is_none());
    // A future/unknown version is never silently accepted.
    assert!(r.check_receipt_revision(Some(9)).is_some_and(|d| d.contains("unknown future revision")));
    // Absent (legacy receipt) is never checked.
    assert!(r.check_receipt_revision(None).is_none());
    // Failed delivery never becomes acknowledged.
    r.acknowledge_receipt(Some(2), 3_000);
    assert!(!r.revisions[1].acknowledged, "undelivered revision cannot be confirmed");
    r.mark_delivery(2, true, 3_100);
    r.acknowledge_receipt(Some(2), 3_200);
    assert!(r.unconfirmed_revisions().is_empty());
    assert!(r.check_receipt_revision(Some(1)).is_some(), "behind check stays factual even after ack");
}

#[test]
fn progress_is_ordered_and_deduplicated() {
    let mut r = rec();
    r.push_progress("dispatched", None, 1);
    r.push_progress("dispatched", None, 2); // collapsed
    r.push_progress("blocked", Some("startup dialog".to_string()), 3);
    r.push_progress("settled:pending", None, 4);
    r.push_progress("settled:pending", None, 5); // collapsed
    let phases: Vec<&str> = r.progress.iter().map(|m| m.phase.as_str()).collect();
    assert_eq!(phases, vec!["dispatched", "blocked", "settled:pending"]);
    assert_eq!(r.progress[0].at_ms, 1, "first occurrence is kept");
    // Bounded ring.
    for i in 0..40 {
        r.push_progress(&format!("p{i}"), None, 10 + i);
    }
    assert!(r.progress.len() <= MAX_PROGRESS_MARKS);
    assert_eq!(r.progress.last().unwrap().phase, "p39");
    assert_eq!(r.progress.last().unwrap().sequence, 43);
}

#[test]
fn worker_anchor_is_bounded_and_versions_the_receipt() {
    let mut r = rec();
    r.push_revision("append", &"a".repeat(3 * 1024), None, None, 2_000).unwrap();
    r.mark_delivery(1, true, 2_050);
    let anchor = r.worker_anchor();
    assert!(anchor.contains("[Pair Task Record v1 dp_t1]"), "{anchor}");
    assert!(anchor.contains("Cite taskRev 1"));
    assert!(anchor.len() < 3 * 1024, "{}", anchor.len());
    // Undelivered revisions never enter the effective set.
    r.push_revision("append", "never delivered", None, None, 3_000).unwrap();
    assert!(!r.worker_anchor().contains("never delivered"));
}

#[test]
fn prune_keeps_newest_and_never_the_active_task() {
    let mut tasks = std::collections::BTreeMap::new();
    for (i, id) in ["dp_a", "dp_b", "dp_c", "dp_d", "dp_e"].iter().enumerate() {
        let mut r = PairTaskRecord::refresh_from_dispatch(id, "g", DispatchTaskFields::default(), i as u64);
        r.updated_ms = i as u64;
        tasks.insert(id.to_string(), r);
    }
    prune_tasks(&mut tasks, "dp_a"); // oldest is active: must survive
    assert!(tasks.contains_key("dp_a"));
    assert_eq!(tasks.len(), MAX_TASKS_PER_BINDING);
    assert!(!tasks.contains_key("dp_b"), "newest-kept eviction skips only the active task");
}

#[test]
fn goal_lineage_replacement_is_persistent_and_eviction_proof() {
    let mut r = rec();
    // Delivered replace of the original goal: the anchor presents the NEW goal.
    r.push_revision("replace", "completely new goal", Some(0), None, 1_000).unwrap();
    r.mark_delivery(1, false, 1_050);
    assert!(r.effective_goal.is_none(), "failed replace must not take effect");
    assert_eq!(r.original_goal, "Implement the persistent task record.");
    r.mark_delivery(1, true, 1_100);
    assert!(r.worker_anchor().contains("completely new goal"));
    assert!(!r.worker_anchor().contains("Implement the persistent task record"));
    assert_eq!(r.goal_version, 1);
    // Replacing the original goal again is refused even though v1 is the lineage.
    assert!(r.push_revision("replace", "x", Some(0), None, 1_200).is_err());
    // Rewriting the CURRENT goal version is allowed.
    assert_eq!(r.push_revision("replace", "refined goal", Some(1), None, 1_300).unwrap(), 2);
    r.mark_delivery(2, true, 1_400);
    assert!(r.worker_anchor().contains("refined goal"));
    assert_eq!(r.goal_version, 2);
    // Sliding the replacing revisions out of the bounded window never resurrects the old goal.
    for i in 0..40 {
        let v = r.push_revision("append", &format!("noise {i}"), None, None, 2_000 + i).unwrap();
        r.mark_delivery(v, true, 2_100 + i);
    }
    assert!(r.revisions.iter().all(|x| x.text != "refined goal"), "lineage slid out of the window");
    assert!(r.worker_anchor().contains("refined goal"), "persisted effective goal survives eviction");
    assert!(r.push_revision("replace", "x", Some(0), None, 9_999).is_err());
}

#[test]
fn failed_replacement_retires_nothing_and_can_be_retried() {
    let mut r = rec();
    assert_eq!(r.push_revision("replace", "new goal", Some(0), None, 1_000).unwrap(), 1);
    r.mark_delivery(1, false, 1_100); // delivery failed
    // The original requirement is still effective and confirmable.
    assert!(r.unconfirmed_revisions().is_empty(), "undelivered revision is not a live requirement");
    assert!(r.effective_goal.is_none());
    assert_eq!(r.goal_version, 0);
    assert!(!r.worker_anchor().contains(&r.original_goal));
    // Retrying the same replacement target is allowed.
    assert_eq!(r.push_revision("replace", "new goal retry", Some(0), None, 1_200).unwrap(), 2);
    r.mark_delivery(2, true, 1_300);
    assert!(r.worker_anchor().contains("new goal retry"));
    assert_eq!(r.goal_version, 2);
    // The failed v1 never retires anything and is not an effective steer.
    assert!(!r.worker_anchor().contains("new goal\n"));
}

#[test]
fn superseded_revisions_are_not_effective_requirements() {
    let mut r = rec();
    r.push_revision("append", "old direction", None, None, 1).unwrap();
    r.mark_delivery(1, true, 1_100);
    r.push_revision("replace", "new direction", Some(1), None, 2_000).unwrap();
    r.mark_delivery(2, true, 2_100);
    // v1 was replaced: it is neither unconfirmed nor shown as an effective steer.
    assert!(!r.unconfirmed_revisions().contains(&1));
    assert!(!r.worker_anchor().contains("old direction"));
    assert!(r.worker_anchor().contains("new direction"));
    // A receipt confirming only v1 is still reported as behind (v2 not confirmed).
    assert!(r.check_receipt_revision(Some(1)).is_some());
}

#[test]
fn persisted_text_is_secret_redacted_not_just_truncated() {
    let mut r = PairTaskRecord::refresh_from_dispatch(
        "dp_t1",
        "goal with https://user:supersecretpw@host/repo and inline token abcdefghijklmnopqrstuvwxyz",
        DispatchTaskFields {
            title: Some("deploy API_KEY=sk-1234567890abcdef"),
            acceptance: Some("acceptance without secrets"),
            constraints: Some("send Authorization: Bearer qwertyuiopasdfgh"),
            ..Default::default()
        },
        1,
    );
    let raw = serde_json::to_string(&r).unwrap();
    assert!(!raw.contains("sk-1234567890abcdef"), "{raw}");
    assert!(!raw.contains("supersecretpw"), "{raw}");
    assert!(!raw.contains("qwertyuiopasdfgh"), "{raw}");
    assert!(raw.contains("<REDACTED>"), "redaction marker present: {raw}");
    r.push_revision("append", "also read password=topsecretpw123", None, None, 2).unwrap();
    assert!(!serde_json::to_string(&r).unwrap().contains("topsecretpw123"));
}

#[test]
fn slice_and_out_of_scope_persist_redact_and_enter_worker_anchor() {
    let slice = PairSliceSpec {
        index: 1,
        total: Some(3),
        label: Some("types".into()),
        plan_summary: Some("add slice metadata".into()),
    };
    let long_oos = format!("do not touch scripts/ Authorization: Bearer qwertyuiopasdfgh {}", "z".repeat(6 * 1024));
    let mut r = PairTaskRecord::refresh_from_dispatch(
        "dp_t1",
        "goal",
        DispatchTaskFields { out_of_scope: Some(&long_oos), slice: Some(&slice), ..Default::default() },
        1,
    );
    assert_eq!(r.slice.as_ref().unwrap().index, 1);
    assert_eq!(r.slice.as_ref().unwrap().total, Some(3));
    let oos = r.out_of_scope.as_deref().unwrap();
    assert!(oos.len() <= MAX_FIELD_BYTES + 32, "{}", oos.len());
    assert!(!oos.contains("qwertyuiopasdfgh") && oos.contains("<REDACTED>"), "{oos}");
    let anchor = r.worker_anchor();
    assert!(anchor.contains("Slice 1/3 (types) — Overall plan: add slice metadata"), "{anchor}");
    assert!(anchor.contains("Out of scope: do not touch scripts/"), "{anchor}");
    // Legacy state.json without the new fields still deserializes.
    let legacy: PairTaskRecord = serde_json::from_str(
        "{\"taskId\":\"dp_t1\",\"createdMs\":1,\"updatedMs\":1,\"version\":0,\"originalGoal\":\"g\"}",
    )
    .unwrap();
    assert!(legacy.slice.is_none() && legacy.out_of_scope.is_none());
    // update_from_dispatch refreshes slice and out_of_scope.
    let next = PairSliceSpec { index: 2, total: Some(3), label: None, plan_summary: None };
    r.update_from_dispatch(
        DispatchTaskFields { out_of_scope: Some("later boundary"), slice: Some(&next), ..Default::default() },
        2,
    );
    assert_eq!(r.slice.as_ref().unwrap().index, 2);
    assert!(r.out_of_scope.as_deref().unwrap().contains("later boundary"));
    assert!(r.worker_anchor().contains("Slice 2/3"), "{}", r.worker_anchor());
}
