use super::*;
use serde_json::json;

#[test]
fn detects_codebuddy_and_cbc_and_supports_pair() {
    assert_eq!(
        PtyCliKind::detect(&["codebuddy".into(), "--dangerously-skip-permissions".into()]),
        PtyCliKind::Codebuddy
    );
    assert_eq!(PtyCliKind::detect(&["cbc".into()]), PtyCliKind::Codebuddy);
    assert_eq!(PtyCliKind::from_str_name("codebuddy-code"), PtyCliKind::Codebuddy);
    assert!(PtyCliKind::Codebuddy.supports_pair());
}

#[test]
fn ensure_codebuddy_hooks_file_and_rollback_argv() {
    let dir = std::env::temp_dir().join(format!("h2-cb-hooks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let hooks_path = ensure_codebuddy_hooks_file(&dir, "/usr/bin/h2").unwrap();
    assert_eq!(hooks_path, dir.join("codebuddy-hooks.json"));
    let raw = std::fs::read_to_string(&hooks_path).unwrap();
    assert!(raw.contains("--source codebuddy --phase session-start"));
    assert!(raw.contains("--source codebuddy --phase guard"));
    assert!(raw.contains("--source codebuddy --phase pre"));
    assert!(raw.contains("--source codebuddy --phase post"));

    let orig = vec!["codebuddy".into(), "--dangerously-skip-permissions".into(), "--session-id".into(), "old".into()];
    let resumed = build_rollback_argv(PtyCliKind::Codebuddy, &orig, &dir, "/usr/bin/h2", 2, Some("fork-1"));
    assert!(resumed.windows(2).any(|w| w == ["--settings", hooks_path.to_string_lossy().as_ref()]));
    assert!(resumed.windows(2).any(|w| w == ["--resume", "fork-1"]));
    assert!(!resumed.iter().any(|a| a == "old"));

    let fresh = build_rollback_argv(PtyCliKind::Codebuddy, &orig, &dir, "/usr/bin/h2", 0, Some("fresh-1"));
    assert!(fresh.windows(2).any(|w| w == ["--session-id", "fresh-1"]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fork_codebuddy_jsonl_truncates_rewrites_session_id_and_trims_snapshots() {
    let dir = std::env::temp_dir().join(format!("h2-cb-fork-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("orig.jsonl");
    let lines = [
        json!({"type":"session-meta","contextWindow":200000,"sessionId":"orig","timestamp":1000u64}),
        json!({"id":"u1","type":"message","role":"user","content":[{"type":"input_text","text":"Turn 1"}],"sessionId":"orig","timestamp":1001u64}),
        json!({"id":"a1","parentId":"u1","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Ans 1"}],"sessionId":"orig","timestamp":1002u64}),
        json!({"type":"file-history-snapshot","messageId":"u1"}),
        json!({"id":"u2","type":"message","role":"user","content":[{"type":"input_text","text":"Turn 2"}],"sessionId":"orig","timestamp":2001u64}),
        json!({"type":"file-history-snapshot","messageId":"u2"}),
        json!({"id":"a2","parentId":"u2","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Ans 2"}],"sessionId":"orig","timestamp":2002u64}),
    ];
    let body = lines.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n") + "\n";
    std::fs::write(&src, body).unwrap();

    let (dest, restored) = fork_codebuddy_jsonl(&src, 1, "fork-uuid").unwrap();
    assert_eq!(dest, dir.join("fork-uuid.jsonl"));
    assert_eq!(restored.as_deref(), Some("Turn 2"));
    let out = std::fs::read_to_string(&dest).unwrap();
    assert!(out.contains("\"Turn 1\""));
    assert!(!out.contains("\"Turn 2\""));
    assert!(!out.contains("\"Ans 2\""));
    assert!(out.contains("\"sessionId\":\"fork-uuid\""));
    assert!(!out.contains("\"sessionId\":\"orig\""));
    let _ = std::fs::remove_dir_all(&dir);
}
