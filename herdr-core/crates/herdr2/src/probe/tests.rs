use super::acp::{
    AcpProbeTarget, ProbePolicy, is_unc_path, probe_acp_targets_with_policy, probe_one_acp, probe_working_dir,
    resolve_probe_command,
};
use super::cli::{format_probe_acp_error, sanitize_probe_error};
use super::local::{discover_local_models, discover_local_models_in_homes, normalize_agy_model_id};
use super::models::parse_cli_models;
use super::{ProbeSnapshot, probe_cache_path, read_cache, write_cache};
use crate::paths::Paths;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

#[test]
fn discover_local_models_reads_claude_and_codex_configs() {
    let tmp = crate::test_tmp().join(format!("probe-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(tmp.join(".claude")).unwrap();
    std::fs::write(
        tmp.join(".claude/settings.json"),
        r#"{"model":"claude-opus-4-6","availableModels":["claude-sonnet-4-6","custom-proxy"]}"#,
    )
    .unwrap();
    let (models, def) = discover_local_models_in_homes("claude", true, std::slice::from_ref(&tmp));
    assert_eq!(def.as_deref(), Some("claude-opus-4-6"));
    assert!(models.contains(&"custom-proxy".to_string()));
    assert!(models.contains(&"claude-sonnet-4-6".to_string()));

    std::fs::create_dir_all(tmp.join(".codex")).unwrap();
    std::fs::write(tmp.join(".codex/config.toml"), "model = \"gpt-5.4-pro\"\n").unwrap();
    std::fs::write(tmp.join(".codex/models_cache.json"), r#"{"models":[{"slug":"gpt-5.3-codex"},{"slug":"gpt-5.4"}]}"#)
        .unwrap();
    let (codex_models, codex_def) = discover_local_models_in_homes("codex", true, &[tmp]);
    assert_eq!(codex_def.as_deref(), Some("gpt-5.4-pro"));
    assert!(codex_models.contains(&"gpt-5.3-codex".to_string()));
    assert!(codex_models.contains(&"gpt-5.4-pro".to_string()));
}

#[test]
fn parse_cli_models_handles_agy_carriage_return_spinner_and_ansi() {
    let raw = "\r\x1b[2K⠋ Fetching available models...\r\x1b[2K⠙ Fetching available models...\rgemini-4-carbon-medium         Gemini 4 Carbon (Medium)\ngemini-4-carbon-high           Gemini 4 Carbon (High)\nclaude-opus-5-5-high           Claude Opus 5.5 (High)\n";
    assert_eq!(
        parse_cli_models("agy", raw),
        vec!["gemini-4-carbon-medium", "gemini-4-carbon-high", "claude-opus-5-5-high"]
    );
}

#[test]
fn discover_local_models_reads_picker_caps_and_agy_settings() {
    let tmp = crate::test_tmp().join(format!("probe-magpie-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(tmp.join(".cache/claude-magpie")).unwrap();
    std::fs::create_dir_all(tmp.join(".claude")).unwrap();
    std::fs::create_dir_all(tmp.join(".gemini/antigravity-cli")).unwrap();

    std::fs::write(
        tmp.join(".cache/claude-magpie/picker-settings.json"),
        r#"{"modelPicker":{"options":[{"model":"group/deepseek-v4.1-flash[1m]"},{"model":"zcode/GLM-5.3[1m]"}]}}"#,
    )
    .unwrap();
    std::fs::write(
        tmp.join(".cache/claude-magpie/capabilities"),
        "codex/gpt-6.1-sol=1m;agy-cli/gemini-4-carbon[1m]=1m",
    )
    .unwrap();
    std::fs::write(
            tmp.join(".claude/settings.json"),
            r#"{"env":{"ANTHROPIC_DEFAULT_OPUS_MODEL":"zcode/GLM-5.3[1m]","CLAUDE_CODE_MODEL_CAPABILITIES":"cursor/grok-4.7@500k=500k"}}"#,
        )
        .unwrap();
    std::fs::write(tmp.join(".gemini/antigravity-cli/settings.json"), r#"{"model":"gemini-4-hydrogen-high"}"#).unwrap();

    let (claude_models, _) = discover_local_models_in_homes("claude", true, std::slice::from_ref(&tmp));
    for expected in [
        "group/deepseek-v4.1-flash[1m]",
        "zcode/GLM-5.3[1m]",
        "codex/gpt-6.1-sol",
        "agy-cli/gemini-4-carbon[1m]",
        "cursor/grok-4.7@500k",
        "opusplan",
        "claude-opus-4-7",
    ] {
        assert!(claude_models.contains(&expected.to_string()), "missing {expected} in {claude_models:?}");
    }

    let (agy_models, agy_def) = discover_local_models_in_homes("agy", false, std::slice::from_ref(&tmp));
    assert_eq!(agy_def.as_deref(), Some("gemini-4-hydrogen-high"));
    assert!(agy_models.contains(&"gemini-4-carbon-medium".to_string()));
    assert!(agy_models.contains(&"claude-opus-5-5-high".to_string()));
    assert_eq!(normalize_agy_model_id("Gemini 4 Carbon (Medium)").as_deref(), Some("gemini-4-carbon-medium"));
    assert_eq!(normalize_agy_model_id("Orchestrator (Carbon)").as_deref(), Some("gemini-pro-orchestrator"));
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn discover_local_models_reads_zcode_provider_and_builtin_configs() {
    let tmp = crate::test_tmp().join(format!("probe-zcode-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(tmp.join(".zcode/v2")).unwrap();
    std::fs::create_dir_all(tmp.join(".zcode/runtime/current/agent/provider")).unwrap();
    std::fs::write(
            tmp.join(".zcode/v2/provider_config.json"),
            r#"{
                "config": {
                    "defaultModelSelection": { "providerId": "account:bigmodel-individual-coding-plan", "modelId": "GLM-5.3-Flash" },
                    "providerConfigRules": {
                        "providerRules": [
                            { "providerId": "account:bigmodel-individual-coding-plan", "config": { "personalModelIds": ["GLM-5.4"], "modelOrder": ["GLM-5.3", "GLM-5.3-Flash", "GLM-5.4"] } }
                        ]
                    },
                    "modelConfigRules": {
                        "providerModelRules": [
                            { "providerId": "account:bigmodel-individual-coding-plan", "modelId": "GLM-5.4", "config": { "enabled": true } }
                        ]
                    }
                }
            }"#,
        )
        .unwrap();
    std::fs::write(
            tmp.join(".zcode/runtime/current/agent/provider/zcode-builtin.json"),
            r#"{
                "config": {
                    "providerConfigRules": {
                        "providerRules": [
                            { "providerId": "account:bigmodel-individual-coding-plan", "config": { "builtinModelIds": ["GLM-5.3", "GLM-5.3-Flash"] } }
                        ]
                    },
                    "modelConfigRules": {
                        "builtinProviderModelRules": [
                            { "providerId": "account:bigmodel-individual-coding-plan", "modelId": "GLM-5.2", "config": { "enabled": true } },
                            { "providerId": "account:bigmodel-individual-coding-plan", "modelId": "GLM-5-Turbo", "config": { "enabled": true } }
                        ]
                    }
                }
            }"#,
        )
        .unwrap();

    let (models, def) = discover_local_models_in_homes("zcode", false, std::slice::from_ref(&tmp));
    assert_eq!(def.as_deref(), Some("GLM-5.3-Flash"));
    for expected in ["GLM-5.3-Flash", "GLM-5.3", "GLM-5.4", "GLM-5.2", "GLM-5-Turbo"] {
        assert!(models.contains(&expected.to_string()), "missing {expected} in {models:?}");
    }
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn sanitize_probe_error_strips_ansi_and_spinner_noise() {
    let raw = "\r\x1b[2K⠋ Fetching available models...\r\x1b[31mError: authentication expired\x1b[0m\n\nPlease run login again";
    assert_eq!(sanitize_probe_error(raw), "Error: authentication expired\nPlease run login again");
}

#[cfg(unix)]
#[tokio::test]
async fn probe_one_acp_reports_error_when_agent_exits_nonzero_even_with_local_models() {
    let tmp = crate::test_tmp().join(format!("probe-err-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(tmp.join(".claude")).unwrap();
    std::fs::write(tmp.join(".claude/settings.json"), r#"{"model":"claude-opus-4-6"}"#).unwrap();

    let mut env = BTreeMap::new();
    env.insert("HOME".into(), tmp.display().to_string());
    let probed = probe_one_acp(
        "claude".into(),
        vec!["/bin/sh".into(), "-c".into(), "echo 'Error: Not logged in (401)' >&2; exit 1".into()],
        "/bin/sh".into(),
        env,
        tmp.display().to_string(),
    )
    .await;

    assert!(probed.installed);
    assert!(probed.models.contains(&"claude-opus-4-6".to_string()));
    let err = probed.error.as_deref().expect("expected non-empty probe error");
    assert!(err.contains("Not logged in (401)"), "unexpected error: {err}");
    let _ = std::fs::remove_dir_all(tmp);
}

#[cfg(unix)]
#[tokio::test]
async fn probe_cli_models_reports_error_on_nonzero_agy_exit() {
    let tmp = crate::test_tmp().join(format!("probe-agy-err-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&tmp).unwrap();
    let fake_agy = tmp.join("agy");
    std::fs::write(&fake_agy, "#!/bin/sh\necho 'Auth token invalid' >&2\nexit 2\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut env = BTreeMap::new();
    env.insert("PATH".into(), format!("{}:/usr/bin:/bin", tmp.display()));
    env.insert("HOME".into(), tmp.display().to_string());

    let probed = probe_one_acp(
        "agy".into(),
        vec![fake_agy.display().to_string(), "acp".into()],
        fake_agy.display().to_string(),
        env,
        tmp.display().to_string(),
    )
    .await;

    assert!(probed.installed);
    let err = probed.error.as_deref().expect("expected agy probe error");
    assert!(err.contains("Auth token invalid"), "unexpected agy error: {err}");
    let _ = std::fs::remove_dir_all(tmp);
}

#[cfg(unix)]
fn write_exec_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn probe_acp_targets_retries_once_on_timeout_and_recovers() {
    let tmp = crate::test_tmp().join(format!("probe-retry-ok-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&tmp).unwrap();
    let marker = tmp.join("attempts");
    let fake_agent = tmp.join("fake-acp");
    write_exec_script(
        &fake_agent,
        &format!(
            r#"#!/bin/sh
MARKER="{marker}"
if [ ! -f "$MARKER" ]; then
  echo 1 > "$MARKER"
  sleep 5
  exit 0
fi
echo 2 >> "$MARKER"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentInfo":{{"name":"FakeCursor","version":"1.2.3"}},"agentCapabilities":{{}}}}}}'
      ;;
    *'"session/new"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s-1","configOptions":[{{"id":"model","category":"model","currentValue":"m-fast","options":[{{"value":"m-fast"}}]}}]}}}}'
      ;;
  esac
done
"#,
            marker = marker.display()
        ),
    );

    let mut env = BTreeMap::new();
    env.insert("HOME".into(), tmp.display().to_string());
    let policy = ProbePolicy {
        concurrency: 2,
        retry_concurrency: 1,
        initial_timeout: Duration::from_millis(300),
        retry_timeout: Duration::from_secs(3),
        retry_backoff: Duration::from_millis(20),
        total_budget: Duration::from_secs(10),
        max_retry_agents: 3,
    };
    let results = probe_acp_targets_with_policy(
        vec![AcpProbeTarget {
            id: "custom-slow".into(),
            argv: vec![fake_agent.display().to_string()],
            exe_path: fake_agent.display().to_string(),
            env,
            cwd: tmp.display().to_string(),
        }],
        policy,
    )
    .await;

    assert_eq!(results.len(), 1);
    let a = &results[0];
    assert!(a.error.is_none(), "expected recovery on retry, got: {:?}", a.error);
    assert_eq!(a.agent_info.as_deref(), Some("FakeCursor 1.2.3"));
    assert!(a.models.contains(&"m-fast".to_string()));
    let attempts = std::fs::read_to_string(&marker).unwrap().lines().count();
    assert_eq!(attempts, 2);
    let _ = std::fs::remove_dir_all(tmp);
}

#[cfg(unix)]
#[tokio::test]
async fn probe_acp_targets_does_not_retry_non_timeout_errors() {
    let tmp = crate::test_tmp().join(format!("probe-no-retry-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&tmp).unwrap();
    let marker = tmp.join("attempts");
    let fake_agent = tmp.join("fake-err");
    write_exec_script(
        &fake_agent,
        &format!("#!/bin/sh\necho x >> \"{}\"\necho 'Error: unauthorized' >&2\nexit 1\n", marker.display()),
    );

    let mut env = BTreeMap::new();
    env.insert("HOME".into(), tmp.display().to_string());
    let policy = ProbePolicy {
        concurrency: 2,
        retry_concurrency: 1,
        initial_timeout: Duration::from_secs(2),
        retry_timeout: Duration::from_secs(2),
        retry_backoff: Duration::from_millis(10),
        total_budget: Duration::from_secs(10),
        max_retry_agents: 3,
    };
    let results = probe_acp_targets_with_policy(
        vec![AcpProbeTarget {
            id: "custom-err".into(),
            argv: vec![fake_agent.display().to_string()],
            exe_path: fake_agent.display().to_string(),
            env,
            cwd: tmp.display().to_string(),
        }],
        policy,
    )
    .await;

    assert_eq!(results.len(), 1);
    let err = results[0].error.as_deref().expect("expected error");
    assert!(err.contains("unauthorized"), "unexpected error: {err}");
    let attempts = std::fs::read_to_string(&marker).unwrap().lines().count();
    assert_eq!(attempts, 1, "non-timeout errors must not be retried");
    let _ = std::fs::remove_dir_all(tmp);
}

#[cfg(unix)]
#[tokio::test]
async fn probe_acp_targets_timeout_preserves_phase_and_stderr() {
    let tmp = crate::test_tmp().join(format!("probe-timeout-stderr-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&tmp).unwrap();
    let fake_agent = tmp.join("fake-hang-session");
    write_exec_script(
        &fake_agent,
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
      ;;
    *'"session/new"'*)
      echo 'proxy handshake stalled on connect' >&2
      sleep 5
      ;;
  esac
done
"#,
    );

    let mut env = BTreeMap::new();
    env.insert("HOME".into(), tmp.display().to_string());
    let policy = ProbePolicy {
        concurrency: 2,
        retry_concurrency: 1,
        initial_timeout: Duration::from_millis(350),
        retry_timeout: Duration::from_millis(350),
        retry_backoff: Duration::from_millis(20),
        total_budget: Duration::from_secs(10),
        max_retry_agents: 3,
    };
    let results = probe_acp_targets_with_policy(
        vec![AcpProbeTarget {
            id: "custom-hang".into(),
            argv: vec![fake_agent.display().to_string()],
            exe_path: fake_agent.display().to_string(),
            env,
            cwd: tmp.display().to_string(),
        }],
        policy,
    )
    .await;

    assert_eq!(results.len(), 1);
    let err = results[0].error.as_deref().expect("expected timeout error");
    assert!(err.contains("ACP probe timed out"), "missing timeout prefix: {err}");
    assert!(err.contains("retried once"), "missing retry marker: {err}");
    assert!(err.contains("ACP session/new failed"), "missing stalled phase: {err}");
    assert!(err.contains("proxy handshake stalled on connect"), "missing child stderr: {err}");
    let _ = std::fs::remove_dir_all(tmp);
}

#[cfg(unix)]
#[tokio::test]
async fn probe_acp_targets_skips_retry_when_too_many_agents_time_out() {
    let tmp = crate::test_tmp().join(format!("probe-systemic-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&tmp).unwrap();
    let marker = tmp.join("attempts");
    let fake_agent = tmp.join("fake-hang");
    write_exec_script(&fake_agent, &format!("#!/bin/sh\necho x >> \"{}\"\nsleep 5\n", marker.display()));

    let mut env = BTreeMap::new();
    env.insert("HOME".into(), tmp.display().to_string());
    let policy = ProbePolicy {
        concurrency: 4,
        retry_concurrency: 2,
        initial_timeout: Duration::from_millis(250),
        retry_timeout: Duration::from_millis(250),
        retry_backoff: Duration::from_millis(10),
        total_budget: Duration::from_secs(10),
        max_retry_agents: 2,
    };
    let targets = (0..3)
        .map(|i| AcpProbeTarget {
            id: format!("hang-{i}"),
            argv: vec![fake_agent.display().to_string()],
            exe_path: fake_agent.display().to_string(),
            env: env.clone(),
            cwd: tmp.display().to_string(),
        })
        .collect();
    let results = probe_acp_targets_with_policy(targets, policy).await;

    assert_eq!(results.len(), 3);
    for a in &results {
        let err = a.error.as_deref().expect("expected timeout error");
        assert!(err.contains("ACP probe timed out"), "unexpected error: {err}");
        assert!(!err.contains("retried once"), "systemic outage should skip retry: {err}");
    }
    let attempts = std::fs::read_to_string(&marker).unwrap().lines().count();
    assert_eq!(attempts, 3, "expected exactly 1 attempt per agent when systemic outage skips retry");
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn probe_working_dir_skips_unc_paths_and_prefers_local_home() {
    assert!(is_unc_path(Path::new(r"\\wsl.localhost\Ubuntu2404\home\dev\repo")));
    assert!(is_unc_path(Path::new("//server/share/dir")));
    assert!(!is_unc_path(Path::new(r"D:\Users\dev")));
    assert!(!is_unc_path(Path::new("/home/dev")));

    let tmp = crate::test_tmp().join(format!("probe-cwd-{}", crate::platform::random_hex()));
    std::fs::create_dir_all(&tmp).unwrap();

    let mut env = BTreeMap::new();
    env.insert("HOME".into(), tmp.display().to_string());
    env.insert("USERPROFILE".into(), tmp.display().to_string());
    assert_eq!(probe_working_dir(&env), tmp.display().to_string());

    let mut unc_env = BTreeMap::new();
    unc_env.insert("HOME".into(), r"\\wsl.localhost\Ubuntu2404\home\dev".into());
    unc_env.insert("USERPROFILE".into(), r"\\wsl.localhost\Ubuntu2404\home\dev".into());
    let picked = probe_working_dir(&unc_env);
    assert!(!is_unc_path(Path::new(&picked)), "must never return UNC path: {picked}");
    assert!(Path::new(&picked).is_dir(), "must return existing dir: {picked}");
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn resolve_probe_command_skips_pi_acp_when_pi_cli_is_missing() {
    let tmp = crate::test_tmp().join(format!("probe-pi-companion-{}", crate::platform::random_hex()));
    let bin_dir = tmp.join("bin");
    let adapters_dir = tmp.join("adapters");
    let pi_bin_dir = adapters_dir.join("pi/node_modules/.bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&pi_bin_dir).unwrap();

    let pi_acp = pi_bin_dir.join(if cfg!(windows) { "pi-acp.cmd" } else { "pi-acp" });
    std::fs::write(&pi_acp, "#!/bin/sh\n").unwrap();

    let env = BTreeMap::from([
        ("HOME".into(), tmp.display().to_string()),
        ("PATH".into(), bin_dir.display().to_string()),
        ("HERDR2_ADAPTERS_DIR".into(), adapters_dir.display().to_string()),
    ]);

    // Without `pi` CLI on PATH, `pi-acp` cannot run and must not be probed as installed.
    assert!(resolve_probe_command("pi", &["pi-acp".into()], &env).is_none());

    // Once `pi` CLI is installed on PATH, `resolve_probe_command` resolves the managed `pi-acp`.
    let pi_cli = bin_dir.join(if cfg!(windows) { "pi.cmd" } else { "pi" });
    std::fs::write(&pi_cli, "#!/bin/sh\n").unwrap();
    let resolved = resolve_probe_command("pi", &["pi-acp".into()], &env).expect("pi-acp should resolve with pi CLI");
    assert_eq!(resolved.0, pi_acp);

    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn format_probe_acp_error_normalizes_pi_auth_and_discovers_local_pi_models() {
    let raw_win_err = r#"ACP session/new failed: Authentication required: Configure an API key or log in with an OAuth provider.: {"authMethods":[{"_meta":{"terminal-auth":{"args":["D:\\Users\\zhihao.zou\\AppData\\Local\\herdr2\\adapters\\pi\\node_modules\\pi-acp\\dist\\index.js","--terminal-login"],"command":"C:\\Program Files\\nodejs\\node.exe","label":"Launch pi"}},"args":["--terminal-login"],"description":"Start pi in an interactive terminal to configure API keys or login"}]} (code -32000)
stderr:
Error handling request {
  id: 2,
  jsonrpc: '2.0',
  method: 'session/new',
  params: { cwd: 'D:\\Users\\zhihao.zou', mcpServers: [] }
} {
  code: -32000
}"#;
    let pi_formatted = format_probe_acp_error("pi", raw_win_err);
    assert!(pi_formatted.starts_with("Authentication required:"));
    assert!(pi_formatted.contains("/login"));
    assert!(pi_formatted.contains("models.json"));
    assert!(!pi_formatted.contains("authMethods"));
    assert!(!pi_formatted.contains("Error handling request"));

    let other_formatted = format_probe_acp_error("custom-acp", raw_win_err);
    assert!(
        !other_formatted.contains("authMethods"),
        "other agents must also strip authMethods JSON: {other_formatted}"
    );
    assert!(!other_formatted.contains("Error handling request"), "other agents must strip SDK echo: {other_formatted}");
    assert!(other_formatted.contains("(code -32000)"));

    let tmp = crate::test_tmp().join(format!("probe-pi-models-{}", crate::platform::random_hex()));
    let home_pi_dir = tmp.join("home/.pi/agent");
    let custom_pi_dir = tmp.join("custom-pi-agent");
    std::fs::create_dir_all(&home_pi_dir).unwrap();
    std::fs::create_dir_all(&custom_pi_dir).unwrap();

    std::fs::write(
            home_pi_dir.join("settings.json"),
            r#"{"defaultProvider":"anthropic","defaultModel":"claude-sonnet-4-5","enabledModels":["openai/gpt-5.4","anthropic/*"]}"#,
        )
        .unwrap();
    std::fs::write(
        home_pi_dir.join("models.json"),
        r#"{"providers":{"ollama":{"models":[{"id":"qwen2.5-coder:7b"}]}}}"#,
    )
    .unwrap();
    std::fs::write(custom_pi_dir.join("settings.json"), r#"{"defaultModel":"deepseek/deepseek-chat"}"#).unwrap();

    let home_env = BTreeMap::from([("HOME".into(), tmp.join("home").display().to_string())]);
    let (models, dm) = discover_local_models("pi", true, &home_env);
    assert_eq!(dm.as_deref(), Some("anthropic/claude-sonnet-4-5"));
    assert_eq!(models, vec!["anthropic/claude-sonnet-4-5", "openai/gpt-5.4", "ollama/qwen2.5-coder:7b"]);

    let override_env = BTreeMap::from([
        ("HOME".into(), tmp.join("home").display().to_string()),
        ("PI_CODING_AGENT_DIR".into(), custom_pi_dir.display().to_string()),
    ]);
    let (models2, dm2) = discover_local_models("pi", true, &override_env);
    assert_eq!(dm2.as_deref(), Some("deepseek/deepseek-chat"));
    assert_eq!(models2[0], "deepseek/deepseek-chat");
    assert!(models2.contains(&"ollama/qwen2.5-coder:7b".to_string()));

    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn parses_cli_models_and_discovers_local_models_for_both_cursor_and_grok() {
    let cursor_parsed = parse_cli_models(
        "cursor",
        "auto - Auto\ngrok-4.7-high - Grok 4.7 High\nclaude-4.6-sonnet-thinking - Claude 4.6 Sonnet\n",
    );
    assert_eq!(cursor_parsed, vec!["auto", "grok-4.7-high", "claude-4.6-sonnet-thinking"]);

    let grok_parsed = parse_cli_models("grok", "Available models:\n  * ergou-grok-4.6 (default)\n  - grok-4.7\n");
    assert_eq!(grok_parsed, vec!["ergou-grok-4.6", "grok-4.7"]);

    let tmp = crate::test_tmp().join(format!("probe-cursor-grok-{}", crate::platform::random_hex()));
    let home = tmp.join("home");
    std::fs::create_dir_all(home.join(".cursor")).unwrap();
    std::fs::create_dir_all(home.join(".grok")).unwrap();
    std::fs::write(home.join(".cursor/cli-config.json"), r#"{"model":{"modelId":"grok-4.7"}}"#).unwrap();
    std::fs::write(home.join(".grok/config.toml"), "[models]\ndefault = \"ergou-grok-4.6\"\n").unwrap();

    let env = BTreeMap::from([("HOME".into(), home.display().to_string())]);
    let (c_models, c_def) = discover_local_models("cursor", true, &env);
    assert_eq!(c_def.as_deref(), Some("grok-4.7"));
    assert!(c_models.contains(&"grok-4.7".to_string()));
    assert!(c_models.contains(&"auto".to_string()));

    let (g_models, g_def) = discover_local_models("grok", true, &env);
    assert_eq!(g_def.as_deref(), Some("ergou-grok-4.6"));
    assert!(g_models.contains(&"ergou-grok-4.6".to_string()));

    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn probe_cache_roundtrips_under_state_dir() {
    let tmp = crate::test_tmp().join(format!("probe-cache-{}", crate::platform::random_hex()));
    let paths = Paths {
        socket: tmp.join("s.sock"),
        holder_socket: tmp.join("h.sock"),
        state: tmp.join("state"),
        config: tmp.join("config.toml"),
    };
    let path = probe_cache_path(&paths);
    assert_eq!(path, tmp.join("state").join("probe-cache.json"));
    let snap = ProbeSnapshot { probed_at: "2026-01-02T03:04:05.678Z".into(), full_probe: true, agents: vec![] };
    write_cache(&path, &snap);
    assert_eq!(read_cache(&path), Some(snap));
    let _ = std::fs::remove_dir_all(&tmp);
}
