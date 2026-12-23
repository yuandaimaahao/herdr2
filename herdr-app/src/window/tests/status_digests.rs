use crate::window::status_arbitration::DigestWatermark;
use crate::window::status_digests::{apply_digest_result, digest_status_title, digest_title_changed};
use serde_json::json;
use std::time::Instant;

fn watermark(title: &str, status_title: &str) -> DigestWatermark {
    let now = Instant::now();
    DigestWatermark {
        turn: 0,
        transcript_seq: 0,
        status: None,
        title: title.to_owned(),
        status_title: status_title.to_owned(),
        output_at: None,
        typed_at: None,
        attempted_at: now,
    }
}

#[test]
fn digest_watermark_tracks_report_title_changes() {
    let rec = json!({
        "title": "",
        "report": { "state": "working", "title": "✳ 新任务" }
    });
    let status_title = digest_status_title(&rec);
    assert_eq!(status_title, "新任务");
    let prev = watermark("", "旧任务");
    assert!(digest_title_changed(&prev, "", &status_title));
    let same = watermark("", &status_title);
    assert!(!digest_title_changed(&same, "", &status_title));
    assert!(digest_title_changed(&same, "新任务", &status_title));
    assert!(!digest_title_changed(&watermark("新任务", &status_title), "新任务", &status_title));
    assert_eq!(digest_status_title(&json!({})), "");
}

#[test]
fn apply_digest_result_applies_non_ai_semantic_title_updates() {
    let mut obj = serde_json::Map::new();
    obj.insert("semantic_title".into(), json!("旧标题"));
    obj.insert("micro_summary".into(), json!("旧进度"));
    assert!(apply_digest_result(&mut obj, Some("新任务".into()), Some("新进度".into())));
    assert_eq!(obj["semantic_title"], json!("新任务"));
    assert_eq!(obj["micro_summary"], json!("新进度"));
    assert!(!apply_digest_result(&mut obj, Some("新任务".into()), None));
    assert!(apply_digest_result(&mut obj, Some("更新任务".into()), None));
    assert_eq!(obj["micro_summary"], json!("新进度"));
    assert!(apply_digest_result(&mut obj, None, Some("仅进度".into())));
    assert_eq!(obj["semantic_title"], json!("更新任务"));
    obj.insert("semantic_title".into(), json!("Claude Code 会话启动"));
    assert!(apply_digest_result(&mut obj, Some("修复登录".into()), None));
    assert_eq!(obj["semantic_title"], json!("修复登录"));
}
