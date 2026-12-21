use super::*;

fn temp_paths() -> (Paths, PathBuf) {
    let dir = crate::test_tmp().join(format!("h2-migration-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(dir.join("state/transcripts")).unwrap();
    std::fs::create_dir_all(dir.join("config/herdr2")).unwrap();
    let paths = Paths {
        socket: dir.join("core.sock"),
        holder_socket: dir.join("holder.sock"),
        state: dir.join("state"),
        config: dir.join("config/herdr2/config.toml"),
    };
    (paths, dir)
}

#[test]
fn marker_matching_only_targets_herdr2_entries() {
    assert!(is_herdr2_mcp_entry("herdr2_pair", "{}", None, "").is_some());
    assert!(is_herdr2_mcp_entry("h2", r#"{"command":"h2","args":["mcp"]}"#, Some("h2"), r#"["mcp"]"#).is_some());
    assert!(
        is_herdr2_mcp_entry(
            "worker",
            r#"{"args":["mcp","--profile","pair-worker"]}"#,
            None,
            r#"["mcp","--profile","pair-worker"]"#
        )
        .is_some()
    );
    assert!(is_herdr2_mcp_entry("tool", r#"{"command":"npx","args":["foo"]}"#, Some("npx"), r#"["foo"]"#).is_none());
    assert!(is_herdr2_mcp_entry("buildlink", r#"{"command":"buildlink"}"#, Some("buildlink"), "[]").is_none());
}

#[test]
fn json_pointer_removal_preserves_siblings() {
    let mut value = json!({
        "mcpServers": {
            "herdr2_pair": {"command": "h2", "args": ["mcp", "--profile", "pair-worker"]},
            "third": {"command": "npx", "args": ["tool"]}
        },
        "projects": {
            "/a": {"mcpServers": {"herdr2": {"command": "h2", "args": ["mcp"]}}}
        }
    });
    remove_json_pointer(&mut value, "/mcpServers/herdr2_pair");
    remove_json_pointer(&mut value, "/projects/~1a/mcpServers/herdr2");
    assert!(value["mcpServers"].get("herdr2_pair").is_none());
    assert_eq!(value["mcpServers"]["third"]["command"], "npx");
    assert!(value["projects"]["/a"]["mcpServers"].as_object().unwrap().is_empty());
}

#[test]
fn scan_archives_sessions_and_export_renders_markdown_and_json() {
    let (paths, dir) = temp_paths();
    std::fs::write(
        paths.state.join("agents.json"),
        json!({
            "next_id": 2,
            "agents": {
                "1": {
                    "address": "a1",
                    "agent": "claude",
                    "acp_session_id": "sess-abc",
                    "cwd": "/work/demo",
                    "state": "finished",
                    "created_ms": 100,
                    "finished_ms": 200
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        paths.state.join("transcripts/a1.jsonl"),
        "{\"kind\":\"user\",\"turn\":1,\"text\":\"fix the parser\",\"ts_ms\":1}\n{\"kind\":\"assistant\",\"turn\":1,\"text\":\"done\",\"ts_ms\":2}\n",
    )
    .unwrap();
    std::fs::write(&paths.config, "inject_mcp = true\nshell = [\"sh\"]\n").unwrap();

    let status = status(&paths).unwrap();
    assert_eq!(status.acp_sessions.len(), 1);
    let session = &status.acp_sessions[0];
    assert_eq!(session.session_id, "sess-abc");
    assert_eq!(session.address, "a1");
    assert!(session.read_only && session.archived);
    assert_eq!(session.transcript_entries, 2);
    assert_eq!(status.session_summary.archived, 1);
    assert!(status.inject_mcp_configured);
    assert_eq!(status.legacy_config_keys, vec!["inject_mcp"]);
    assert!(status.notice.is_some());
    let persisted = load_state(&paths).unwrap();
    assert!(persisted.archived_sessions.get("sess-abc").is_some_and(|a| a.read_only && a.archived));

    let md = export(&paths, MigrationExportParams { session_id: "sess-abc".into(), format: None, out: None }).unwrap();
    assert_eq!(md.format, "md");
    assert!(md.content.contains("# Archived ACP Session sess-abc"));
    assert!(md.content.contains("fix the parser"));
    assert!(md.read_only && md.archived);

    let json =
        export(&paths, MigrationExportParams { session_id: "a1".into(), format: Some("json".into()), out: None })
            .unwrap();
    let parsed: Value = serde_json::from_str(&json.content).unwrap();
    assert_eq!(parsed["read_only"], true);
    assert_eq!(parsed["archived"], true);
    assert_eq!(parsed["entries"].as_array().unwrap().len(), 2);

    let missing =
        export(&paths, MigrationExportParams { session_id: "missing".into(), format: None, out: None }).unwrap_err();
    assert_eq!(missing.kind, "not_found");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn clean_mcp_previews_by_default_and_preserves_third_party_on_confirm() {
    let (paths, dir) = temp_paths();
    let mcp_file = paths.config.parent().unwrap().join("mcp.json");
    let original = json!({
        "mcpServers": {
            "herdr2_pair": {"command": "h2", "args": ["mcp", "--profile", "pair-worker"]},
            "herdr2": {"command": "h2", "args": ["mcp"]},
            "third_party": {"command": "npx", "args": ["third-tool"]}
        }
    });
    std::fs::write(&mcp_file, serde_json::to_string_pretty(&original).unwrap()).unwrap();

    let preview = clean_mcp(&paths, MigrationCleanMcpParams { confirm: false }).unwrap();
    assert!(preview.dry_run);
    assert!(preview.confirm_required);
    assert_eq!(preview.candidates.len(), 2);
    assert_eq!(preview.removed_count, 0);
    assert!(preview.backup_path.is_none());
    assert_eq!(preview.third_party_preserved, 1);
    assert!(std::fs::read_to_string(&mcp_file).unwrap().contains("herdr2_pair"));

    let applied = clean_mcp(&paths, MigrationCleanMcpParams { confirm: true }).unwrap();
    assert!(!applied.dry_run);
    assert_eq!(applied.removed_count, 2);
    assert_eq!(applied.files_modified, vec![mcp_file.display().to_string()]);
    assert_eq!(applied.third_party_preserved, 1);
    let backup = PathBuf::from(applied.backup_path.as_deref().unwrap());
    assert!(backup.is_file());
    assert!(std::fs::read_to_string(&backup).unwrap().contains("herdr2_pair"));
    let rewritten: Value = serde_json::from_str(&std::fs::read_to_string(&mcp_file).unwrap()).unwrap();
    let servers = rewritten["mcpServers"].as_object().unwrap();
    assert!(!servers.contains_key("herdr2_pair"));
    assert!(!servers.contains_key("herdr2"));
    assert_eq!(servers["third_party"]["command"], "npx");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn toml_mcp_sections_are_cleaned_without_touching_other_sections() {
    let (paths, dir) = temp_paths();
    let codex = paths.config.parent().unwrap().join("codex.toml");
    std::fs::write(
        &codex,
        "[model]\nname = \"x\"\n\n[mcp_servers.herdr2_pair]\ncommand = \"h2\"\nargs = [\"mcp\", \"--profile\", \"pair-worker\"]\n\n[mcp_servers.third]\ncommand = \"npx\"\nargs = [\"third\"]\n",
    )
    .unwrap();
    let preview = clean_mcp(&paths, MigrationCleanMcpParams { confirm: false }).unwrap();
    assert_eq!(preview.candidates.len(), 1);
    assert_eq!(preview.candidates[0].server_name, "herdr2_pair");
    assert_eq!(preview.third_party_preserved, 1);
    let applied = clean_mcp(&paths, MigrationCleanMcpParams { confirm: true }).unwrap();
    assert_eq!(applied.removed_count, 1);
    let text = std::fs::read_to_string(&codex).unwrap();
    assert!(!text.contains("herdr2_pair"));
    assert!(text.contains("[mcp_servers.third]"));
    assert!(text.contains("[model]"));
    std::fs::remove_dir_all(dir).unwrap();
}
