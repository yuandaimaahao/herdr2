#![cfg(unix)]

mod common;

use common::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn state_dir(s: &Session) -> PathBuf {
    s.root.join("state/herdr2/test")
}

fn config_path(s: &Session) -> PathBuf {
    s.root.join("config/herdr2/config.toml")
}

fn seed_legacy_state(s: &Session) {
    let state = state_dir(s);
    std::fs::create_dir_all(state.join("transcripts")).unwrap();
    std::fs::create_dir_all(config_path(s).parent().unwrap()).unwrap();
    std::fs::write(
        state.join("agents.json"),
        json!({
            "next_id": 2,
            "agents": {
                "1": {
                    "address": "a1",
                    "name": null,
                    "labels": {},
                    "argv": ["claude-agent-acp"],
                    "cwd": "/work/demo",
                    "agent": "claude",
                    "acp_session_id": "sess-abc",
                    "state": "finished",
                    "pid": null,
                    "exit_code": 0,
                    "signal": null,
                    "reason": "exited",
                    "created_ms": 100,
                    "finished_ms": 200
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        state.join("transcripts/a1.jsonl"),
        "{\"kind\":\"user\",\"turn\":1,\"text\":\"fix the parser\",\"ts_ms\":1}\n{\"kind\":\"assistant\",\"turn\":1,\"text\":\"done\",\"ts_ms\":2}\n",
    )
    .unwrap();
    std::fs::write(config_path(s), "inject_mcp = true\nshell = [\"sh\"]\n").unwrap();
}

fn seed_mcp_config(s: &Session) -> PathBuf {
    let config_dir = config_path(s).parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&config_dir).unwrap();
    let mcp_file = config_dir.join("mcp.json");
    let doc = json!({
        "mcpServers": {
            "herdr2_pair": {"command": "h2", "args": ["mcp", "--profile", "pair-worker"]},
            "herdr2": {"command": "h2", "args": ["mcp"]},
            "third_party": {"command": "npx", "args": ["third-tool"]}
        }
    });
    std::fs::write(&mcp_file, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
    mcp_file
}

fn write_transcript_file(path: &Path, entries: &[Value]) {
    let lines: Vec<String> = entries.iter().map(Value::to_string).collect();
    std::fs::write(path, lines.join("\n") + "\n").unwrap();
}

#[test]
fn status_archives_legacy_acp_sessions_and_dismisses_notice_once() {
    let s = Session::new();
    seed_legacy_state(&s);
    seed_mcp_config(&s);

    let status = s.json(&["migration", "status"]);
    assert_eq!(status["acp_sessions"].as_array().unwrap().len(), 1, "{status}");
    let session = &status["acp_sessions"][0];
    assert_eq!(session["session_id"], "sess-abc");
    assert_eq!(session["address"], "a1");
    assert_eq!(session["read_only"], true);
    assert_eq!(session["archived"], true);
    assert_eq!(session["transcript_entries"], 2);
    assert_eq!(status["session_summary"]["archived"], 1);
    assert_eq!(status["inject_mcp_configured"], true);
    assert!(status["legacy_config_keys"].as_array().unwrap().iter().any(|key| key == "inject_mcp"), "{status}");
    assert_eq!(status["mcp_candidates"].as_array().unwrap().len(), 2, "{status}");
    assert_eq!(status["third_party_mcp_count"], 1);
    assert!(status["notice"].is_object(), "one-time notice expected: {status}");
    assert_eq!(status["dismissed"], false);

    // Archive marks persist in state_dir/migration.json.
    let migration_file = state_dir(&s).join("migration.json");
    assert!(migration_file.is_file(), "migration state must persist");
    let persisted: Value = serde_json::from_str(&std::fs::read_to_string(&migration_file).unwrap()).unwrap();
    assert_eq!(persisted["archived_sessions"]["sess-abc"]["read_only"], true);
    assert_eq!(persisted["archived_sessions"]["sess-abc"]["archived"], true);

    // RPC surface matches the CLI.
    let rpc = rpc_ok(&s, "migration.status", json!({}));
    assert_eq!(rpc["acp_sessions"].as_array().unwrap().len(), 1);
    assert!(rpc["notice"].is_object());

    // --compact is accepted.
    let compact = s.h2(&["migration", "status", "--compact"]);
    assert!(compact.status.success(), "{}", String::from_utf8_lossy(&compact.stderr));

    // Dismissing hides the notice on subsequent reads.
    let dismissed = s.json(&["migration", "dismiss"]);
    assert_eq!(dismissed["dismissed"], true);
    let after = s.json(&["migration", "status"]);
    assert!(after["notice"].is_null(), "{after}");
    assert_eq!(after["dismissed"], true);
}

#[test]
fn export_supports_markdown_json_and_out_file() {
    let s = Session::new();
    seed_legacy_state(&s);

    let md = s.json(&["migration", "export", "--id", "sess-abc", "--format", "md"]);
    assert_eq!(md["format"], "md");
    assert_eq!(md["read_only"], true);
    assert_eq!(md["archived"], true);
    let content = md["content"].as_str().unwrap();
    assert!(content.contains("# Archived ACP Session sess-abc"), "{content}");
    assert!(content.contains("fix the parser"), "{content}");
    assert!(content.contains("Read-only: true"), "{content}");

    let out_path = s.root.join("exports/session.md");
    let out = s.json(&["migration", "export", "--id", "a1", "--format", "md", "--out", out_path.to_str().unwrap()]);
    assert_eq!(out["out"], out_path.display().to_string());
    let written = std::fs::read_to_string(&out_path).unwrap();
    assert!(written.contains("fix the parser"));

    let json_export = s.json(&["migration", "export", "--id", "sess-abc", "--format", "json"]);
    let parsed: Value = serde_json::from_str(json_export["content"].as_str().unwrap()).unwrap();
    assert_eq!(parsed["read_only"], true);
    assert_eq!(parsed["archived"], true);
    assert_eq!(parsed["entries"].as_array().unwrap().len(), 2);

    let (code, err) = s.err(&["--json", "migration", "export", "--id", "missing", "--format", "md"]);
    assert_eq!(code, 3);
    assert_eq!(err["error"]["kind"], "not_found");

    // Orphan transcripts are also archived and exportable.
    let state = state_dir(&s);
    write_transcript_file(
        &state.join("transcripts/a2.jsonl"),
        &[json!({"kind": "user", "turn": 1, "text": "orphan session", "ts_ms": 5})],
    );
    let orphan = s.json(&["migration", "export", "--id", "a2", "--format", "md"]);
    assert!(orphan["content"].as_str().unwrap().contains("orphan session"));
}

#[test]
fn clean_mcp_previews_by_default_and_confirm_removes_only_herdr2_entries() {
    let s = Session::new();
    let mcp_file = seed_mcp_config(&s);
    let original = std::fs::read_to_string(&mcp_file).unwrap();

    let preview = s.json(&["migration", "clean-mcp"]);
    assert_eq!(preview["dry_run"], true, "{preview}");
    assert_eq!(preview["confirm_required"], true);
    assert_eq!(preview["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(preview["removed_count"], 0);
    assert!(preview["backup_path"].is_null());
    assert_eq!(preview["third_party_preserved"], 1);
    assert_eq!(std::fs::read_to_string(&mcp_file).unwrap(), original, "dry run must not modify files");

    let applied = s.json(&["migration", "clean-mcp", "--confirm"]);
    assert_eq!(applied["dry_run"], false);
    assert_eq!(applied["confirm_required"], false);
    assert_eq!(applied["removed_count"], 2, "{applied}");
    assert_eq!(applied["files_modified"].as_array().unwrap().len(), 1);
    assert_eq!(applied["third_party_preserved"], 1);
    let backup_path = applied["backup_path"].as_str().expect("backup path");
    assert_eq!(std::fs::read_to_string(backup_path).unwrap(), original, "backup keeps original content");
    let rewritten: Value = serde_json::from_str(&std::fs::read_to_string(&mcp_file).unwrap()).unwrap();
    let servers = rewritten["mcpServers"].as_object().unwrap();
    assert!(!servers.contains_key("herdr2_pair"));
    assert!(!servers.contains_key("herdr2"));
    assert_eq!(servers["third_party"]["command"], "npx");
    assert_eq!(servers.len(), 1, "third-party MCP must be preserved");

    // After cleanup there is nothing left to remove.
    let again = s.json(&["migration", "clean-mcp"]);
    assert_eq!(again["candidates"].as_array().unwrap().len(), 0, "{again}");
}

#[test]
fn clean_mcp_handles_toml_sections_without_touching_third_party() {
    let s = Session::new();
    let config_dir = config_path(&s).parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&config_dir).unwrap();
    let codex = config_dir.join("codex.toml");
    std::fs::write(
        &codex,
        "[model]\nname = \"x\"\n\n[mcp_servers.herdr2_pair]\ncommand = \"h2\"\nargs = [\"mcp\", \"--profile\", \"pair-worker\"]\n\n[mcp_servers.third]\ncommand = \"npx\"\nargs = [\"third\"]\n",
    )
    .unwrap();
    let preview = s.json(&["migration", "clean-mcp"]);
    assert_eq!(preview["candidates"].as_array().unwrap().len(), 1, "{preview}");
    assert_eq!(preview["third_party_preserved"], 1);
    let applied = s.json(&["migration", "clean-mcp", "--confirm"]);
    assert_eq!(applied["removed_count"], 1);
    let text = std::fs::read_to_string(&codex).unwrap();
    assert!(!text.contains("herdr2_pair"));
    assert!(text.contains("[mcp_servers.third]"));
    assert!(text.contains("[model]"));
}
