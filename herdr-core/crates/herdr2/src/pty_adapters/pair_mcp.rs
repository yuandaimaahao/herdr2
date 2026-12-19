//! Inject a per-process server only. CLI configuration and persisted argv never contain a worker key.
use super::{PtyCliKind, h2_exe_string, pty_command_offset};
use std::collections::BTreeMap;

pub(crate) fn inject(argv: &mut Vec<String>, env: &BTreeMap<String, String>, enabled: bool) {
    if !enabled || !env.contains_key("H2_TERMINAL_ID") {
        return;
    }
    let profile = match env.get("H2_PAIR_ROLE").map(String::as_str) {
        Some("sub") if env.contains_key("H2_PAIR_RECEIPT_KEY") => "pair-worker",
        None | Some("main") => "pair-main",
        _ => return,
    };
    let Some(offset) = pty_command_offset(argv) else { return };
    let args = &argv[offset..];
    if args.iter().any(|v| v.contains("herdr2_pair")) {
        return;
    }
    let exe = h2_exe_string();
    let options = match PtyCliKind::detect_cmd_token(&args[0]) {
        PtyCliKind::Codex if super::launch::codex_is_interactive(args) => {
            let mut names = vec![
                "H2_SESSION",
                "H2_TERMINAL_ID",
                "H2_TERMINAL_SOCKET",
                "XDG_RUNTIME_DIR",
                "XDG_CONFIG_HOME",
                "XDG_STATE_HOME",
            ];
            if profile == "pair-worker" {
                names.extend(["H2_PAIR_MAIN", "H2_PAIR_ROLE", "H2_PAIR_RECEIPT_KEY"]);
            }
            names.retain(|n| env.contains_key(*n));
            let config = format!(
                "mcp_servers.herdr2_pair={{command={},args=[\"mcp\",\"--profile\",\"{profile}\"],env_vars={}}}",
                serde_json::json!(exe),
                serde_json::json!(names)
            );
            vec!["-c".to_string(), config]
        }
        PtyCliKind::Claude
            if !args.iter().any(|v| {
                v == "--mcp-config"
                    || v.starts_with("--mcp-config=")
                    || v == "--strict-mcp-config"
                    || v == "mcp"
                    || v == "--help"
                    || v == "--version"
            }) =>
        {
            let config = serde_json::json!({"mcpServers":{"herdr2_pair":{"type":"stdio","command":exe,"args":["mcp","--profile",profile]}}});
            vec![format!("--mcp-config={config}")]
        }
        _ => return,
    };
    argv.splice(offset + 1..offset + 1, options);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_scoped_profiles_skip_overrides_and_never_serialize_keys() {
        let mut env = BTreeMap::from([("H2_TERMINAL_ID".to_owned(), "t1".to_owned())]);
        for bin in ["claude", "codex"] {
            let mut argv = vec![bin.to_owned()];
            inject(&mut argv, &env, false);
            assert_eq!(argv.len(), 1);
            inject(&mut argv, &env, true);
            assert!(argv.join(" ").contains("pair-main"));
            let first = argv.clone();
            inject(&mut argv, &env, true);
            assert_eq!(first, argv);
        }
        env.insert("H2_PAIR_ROLE".into(), "sub".into());
        env.insert("H2_PAIR_RECEIPT_KEY".into(), "private-test-secret".into());
        for bin in ["claude", "codex"] {
            let mut argv = vec![bin.to_owned()];
            inject(&mut argv, &env, true);
            assert!(argv.join(" ").contains("pair-worker"));
            assert!(!argv.join(" ").contains("private-test-secret"));
        }
        for args in [
            vec!["agy"],
            vec!["codex", "exec"],
            vec!["claude", "--mcp-config", "custom"],
            vec!["codex", "-c", "mcp_servers.herdr2_pair.command='custom'"],
        ] {
            let mut argv: Vec<_> = args.iter().map(|v| v.to_string()).collect();
            inject(&mut argv, &env, true);
            assert_eq!(argv, args);
        }
        env.insert("H2_PAIR_ROLE".into(), "reviewer".into());
        let mut argv = vec!["codex".to_string()];
        inject(&mut argv, &env, true);
        assert_eq!(argv.len(), 1);
    }
}
