#![cfg(unix)]

mod common;

use common::*;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;

#[test]
fn im_account_crud_secrets_allowlist_and_schema() {
    let s = Session::new();

    // 1. Initial empty status
    let st0 = s.json(&["im", "status"]);
    assert_eq!(st0["accounts"].as_array().unwrap().len(), 0);

    // 2. Add first Feishu account with credentials (--no-start so no external network calls)
    let added1 = s.json(&[
        "im",
        "add",
        "feishu",
        "--name",
        "主力飞书",
        "--app-id",
        "cli_a1b2c3d4",
        "--app-secret",
        "super_secret_token_9876",
        "--no-start",
    ]);
    assert_eq!(added1["id"], "feishu");
    assert_eq!(added1["platform"], "feishu");
    assert_eq!(added1["name"], "主力飞书");
    assert_eq!(added1["configured"], true);
    assert_eq!(added1["hasSecret"], true);
    assert_eq!(added1["secretPreview"], "supe••••9876");
    // Raw secret must never leak into status payload
    assert!(!added1.to_string().contains("super_secret_token_9876"));

    // 3. Multi-account allocation on same platform + all other platforms
    let added2 = s.json(&["im", "add", "feishu", "--name", "飞书二号", "--no-start"]);
    assert_eq!(added2["id"], "feishu_2");
    assert_eq!(added2["configured"], false);

    let tg = s.json(&[
        "im",
        "add",
        "telegram",
        "--bot-token",
        "123456:ABCDEFGH9876",
        "--proxy",
        "http://127.0.0.1:7890",
        "--no-start",
    ]);
    assert_eq!(tg["id"], "telegram");
    assert_eq!(tg["configured"], true);
    assert_eq!(tg["config"]["proxy"], "http://127.0.0.1:7890");

    let wx = s.json(&["im", "add", "wechat", "--no-start"]);
    assert_eq!(wx["id"], "wechat");
    assert_eq!(wx["capabilities"]["supportsQrLogin"], true);

    let qq = s.json(&["im", "add", "qq", "--app-id", "10203040", "--app-secret", "qq_secret_abcd1234", "--no-start"]);
    assert_eq!(qq["id"], "qq");
    assert_eq!(qq["configured"], true);

    // 4. Verify secrets file has 0600 permissions and config file does not contain raw secrets
    let cfg_path = st0["configPath"].as_str().unwrap();
    let cfg_raw = std::fs::read_to_string(cfg_path).unwrap();
    assert!(!cfg_raw.contains("super_secret_token_9876"));
    assert!(!cfg_raw.contains("123456:ABCDEFGH9876"));

    let diag_path = std::path::Path::new(st0["diagnosticsPath"].as_str().unwrap());
    let secrets_path = diag_path.parent().unwrap().parent().unwrap().join("secrets/im.json");
    let mode = std::fs::metadata(&secrets_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "secrets file must be 0600");

    // 5. Update via --file --consume (how herdr-app Settings UI safely passes secrets)
    let req_file = s.root.join("im_update.json");
    std::fs::write(
        &req_file,
        serde_json::to_string(&json!({
            "name": "主力飞书（已更新）",
            "streamReply": false,
            "showActivity": true,
            "alwaysNotifyAsk": true,
            "defaultExecutor": "cli",
            "cliOutputMode": "clean",
            "defaultPreset": "codex",
            "defaultMachine": "ubuntu-wsl",
            "defaultModel": "gpt-5.4",
            "defaultEffort": "high",
            "defaultCwd": "/home/tester/project",
            "appSecret": "new_rotated_secret_4321",
        }))
        .unwrap(),
    )
    .unwrap();
    let updated = s.json(&["im", "update", "feishu", "--file", req_file.to_str().unwrap(), "--consume"]);
    assert!(!req_file.exists(), "--consume must delete temp JSON file");
    assert_eq!(updated["name"], "主力飞书（已更新）");
    assert_eq!(updated["secretPreview"], "new_••••4321");
    assert_eq!(updated["config"]["streamReply"], false);
    assert_eq!(updated["config"]["showActivity"], true);
    assert_eq!(updated["config"]["alwaysNotifyAsk"], true);
    assert_eq!(updated["config"]["defaultExecutor"], "cli");
    assert_eq!(updated["config"]["cliOutputMode"], "clean");
    assert_eq!(updated["config"]["defaultPreset"], "codex");
    assert_eq!(updated["config"]["defaultMachine"], "ubuntu-wsl");
    assert_eq!(updated["config"]["defaultModel"], "gpt-5.4");
    assert_eq!(updated["config"]["defaultEffort"], "high");
    assert_eq!(updated["config"]["defaultCwd"], "/home/tester/project");

    // Switching back via CLI flags --mode acp, --cli-output-mode auto, and --machine local works cleanly.
    let reset_machine =
        s.json(&["im", "update", "feishu", "--mode", "acp", "--cli-output-mode", "auto", "--machine", "local"]);
    assert_eq!(reset_machine["config"]["defaultExecutor"], "acp");
    assert_eq!(reset_machine["config"]["cliOutputMode"], "auto");
    assert!(reset_machine["config"].get("defaultMachine").is_none());

    // 6. Allowlist add / rm / clear
    let a1 = s.json(&["im", "allowlist", "feishu", "add", "ou_alice"]);
    assert_eq!(a1["config"]["allowFrom"], json!(["ou_alice"]));
    let a2 = s.json(&["im", "allowlist", "feishu", "add", "ou_bob"]);
    assert_eq!(a2["config"]["allowFrom"], json!(["ou_alice", "ou_bob"]));
    let a3 = s.json(&["im", "allowlist", "feishu", "rm", "ou_alice"]);
    assert_eq!(a3["config"]["allowFrom"], json!(["ou_bob"]));
    let a4 = s.json(&["im", "allowlist", "feishu", "clear"]);
    assert_eq!(a4["config"]["allowFrom"], json!([]));

    // 7. Diagnostics logs endpoint works
    let logs = s.json(&["im", "logs", "--lines", "20"]);
    assert!(logs["lines"].is_array());

    // 8. Remove account
    let rm = s.json(&["im", "rm", "feishu_2"]);
    assert_eq!(rm["removed"], true);
    let st_after = s.json(&["im", "status"]);
    assert_eq!(st_after["accounts"].as_array().unwrap().len(), 4);

    // 9. OpenRPC schema advertises all im.* methods
    let schema = s.json(&["schema"]);
    let methods: Vec<&str> = schema["methods"].as_array().unwrap().iter().filter_map(|m| m["name"].as_str()).collect();
    for expected in [
        "im.status",
        "im.account.add",
        "im.account.update",
        "im.account.remove",
        "im.account.start",
        "im.account.stop",
        "im.account.login",
        "im.account.login.status",
        "im.account.login.cancel",
        "im.account.allowlist",
        "im.account.test",
        "im.logs",
    ] {
        assert!(methods.contains(&expected), "OpenRPC schema missing {expected}");
    }
    let _ = Value::Null;
}

#[test]
fn core_autostarts_and_heals_im_daemon_on_cold_boot() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    let s = Session::new();

    // Seed an enabled & configured Feishu account BEFORE the core starts (cold-boot state).
    // Point proxy at refused localhost port 1 so no external network traffic occurs.
    let cfg_dir = s.root.join("config/herdr2");
    let secrets_dir = s.root.join("state/herdr2/test/secrets");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::create_dir_all(&secrets_dir).unwrap();
    std::fs::write(
        cfg_dir.join("im.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "accounts": [{
                "id": "feishu",
                "platform": "feishu",
                "name": "Cold Boot Bot",
                "enabled": true,
                "appId": "cli_cold_boot",
                "domain": "feishu",
                "proxy": "http://127.0.0.1:1"
            }],
            "workspaces": []
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        secrets_dir.join("im.json"),
        serde_json::to_vec_pretty(&json!({
            "accounts": { "feishu": { "appSecret": "sec_cold_boot" } }
        }))
        .unwrap(),
    )
    .unwrap();

    // Start core via a non-IM command (just like reopening herdr-app after reboot).
    let _ = s.json(&["ls"]);

    // Core's IM supervisor must proactively bring up im-daemon without any `im.*` call.
    let im_sock = s.socket().with_extension("im.sock");
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut pid1 = 0u64;
    while Instant::now() < deadline {
        if let Ok(mut stream) = UnixStream::connect(&im_sock) {
            let _ = writeln!(stream, r#"{{"jsonrpc":"2.0","id":1,"method":"im.daemon.ping","params":{{}}}}"#);
            let _ = stream.flush();
            let mut line = String::new();
            if BufReader::new(stream).read_line(&mut line).is_ok()
                && let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["result"]["ok"] == json!(true)
            {
                pid1 = v["result"]["pid"].as_u64().unwrap_or(0);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(pid1 > 0, "core must proactively autostart im-daemon on cold boot");
    assert!(
        s.root.join("state/herdr2/test/im-daemon.log").exists(),
        "im-daemon must log stderr to <state>/im-daemon.log instead of /dev/null"
    );

    // Stop im-daemon unexpectedly while core remains running, then simulate a desktop
    // framed client reconnect (`hello` with `framed: true`) after debounce window.
    {
        let mut stream = UnixStream::connect(&im_sock).unwrap();
        let _ = writeln!(stream, r#"{{"jsonrpc":"2.0","id":1,"method":"im.daemon.stop","params":{{}}}}"#);
        let _ = stream.flush();
    }
    let stop_deadline = Instant::now() + Duration::from_secs(4);
    while UnixStream::connect(&im_sock).is_ok() && Instant::now() < stop_deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(UnixStream::connect(&im_sock).is_err(), "im-daemon should stop cleanly");

    // Wait past the 3s poke debounce, then send a framed hello to nudge the supervisor.
    std::thread::sleep(Duration::from_millis(3200));
    {
        let mut conn = s.connect();
        let _ = conn.call(1, "hello", json!({"framed": true}));
    }

    let heal_deadline = Instant::now() + Duration::from_secs(8);
    let mut pid2 = 0u64;
    while Instant::now() < heal_deadline {
        if let Ok(mut stream) = UnixStream::connect(&im_sock) {
            let _ = writeln!(stream, r#"{{"jsonrpc":"2.0","id":1,"method":"im.daemon.ping","params":{{}}}}"#);
            let _ = stream.flush();
            let mut line = String::new();
            if BufReader::new(stream).read_line(&mut line).is_ok()
                && let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["result"]["ok"] == json!(true)
            {
                pid2 = v["result"]["pid"].as_u64().unwrap_or(0);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(pid2 > 0 && pid2 != pid1, "core supervisor must self-heal im-daemon (pid1={pid1}, pid2={pid2})");
}
