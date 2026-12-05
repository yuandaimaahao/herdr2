//! `h2 im`: manage native IM Bots (currently Feishu/Lark; other channels parked until verified).

use super::Out;
use crate::im::config::ImPlatformKind;
use crate::paths::Paths;
use crate::rpc::RpcError;
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use std::io::{IsTerminal as _, Read as _};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Args)]
pub struct ImCli {
    #[command(subcommand)]
    pub action: ImCmd,
}

#[derive(Subcommand)]
pub enum ImCmd {
    /// Show IM bot accounts, connection status, and bound sessions.
    Status {
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Add a new IM bot account (currently: feishu).
    Add {
        /// Platform (currently: feishu).
        platform: Option<String>,
        /// JSON payload file (safe for passing secrets; combine with --consume).
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        /// Delete --file immediately after reading.
        #[arg(long)]
        consume: bool,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        app_id: Option<String>,
        #[arg(long)]
        app_secret: Option<String>,
        #[arg(long)]
        bot_token: Option<String>,
        #[arg(long)]
        domain: Option<String>,
        #[arg(long)]
        proxy: Option<String>,
        /// Execution mode: `acp` (headless structured agent) or `cli` (interactive PTY agent).
        #[arg(long, alias = "executor", alias = "kind", value_name = "acp|cli")]
        mode: Option<String>,
        /// Output rendering mode for CLI (PTY) sessions: `auto`, `transcript`, `clean`, or `raw`.
        #[arg(long, value_name = "auto|transcript|clean|raw")]
        cli_output_mode: Option<String>,
        #[arg(long)]
        preset: Option<String>,
        #[arg(long)]
        machine: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        no_start: bool,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Update an existing IM bot account's configuration or secrets.
    Update {
        /// Account ID (e.g. feishu).
        id: String,
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        #[arg(long)]
        consume: bool,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        app_id: Option<String>,
        #[arg(long)]
        app_secret: Option<String>,
        #[arg(long)]
        bot_token: Option<String>,
        #[arg(long)]
        domain: Option<String>,
        #[arg(long)]
        proxy: Option<String>,
        /// Execution mode: `acp` (headless structured agent) or `cli` (interactive PTY agent).
        #[arg(long, alias = "executor", alias = "kind", value_name = "acp|cli")]
        mode: Option<String>,
        /// Output rendering mode for CLI (PTY) sessions: `auto`, `transcript`, `clean`, or `raw`.
        #[arg(long, value_name = "auto|transcript|clean|raw")]
        cli_output_mode: Option<String>,
        #[arg(long)]
        preset: Option<String>,
        #[arg(long)]
        machine: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        reconnect: bool,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Remove an IM bot account and its stored credentials.
    Rm {
        id: String,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Start / connect an IM bot account.
    Start {
        id: String,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Stop / disconnect an IM bot account.
    Stop {
        id: String,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Start one-click QR app registration (Feishu).
    Login {
        id: String,
        /// Start in background and return immediately without blocking for scan completion.
        #[arg(long)]
        no_wait: bool,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Poll current QR login state for an IM bot account.
    LoginStatus {
        id: String,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Cancel an in-progress QR login flow.
    LoginCancel {
        id: String,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Manage sender allowlist (`add <sender>`, `rm <sender>`, `clear`).
    Allowlist {
        id: String,
        action: String,
        sender_id: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Send a test message to the last active peer of an online IM bot.
    Test {
        id: String,
        #[arg(long)]
        text: Option<String>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Send a message through an online Herdr2 IM bot (e.g. Feishu) to a chat/user or last active peer.
    Send {
        /// Message text (pass `-` or pipe stdin, or use `--text-file`).
        text: Option<String>,
        /// IM bot account ID (e.g. `feishu`). Defaults to auto-selecting an online bot (preferring Feishu).
        #[arg(long, short = 'a', alias = "id")]
        account: Option<String>,
        /// Target peer/chat ID (e.g. Feishu `oc_...` chat_id or `ou_...` open_id). Defaults to last active peer.
        #[arg(long, alias = "peer")]
        to: Option<String>,
        /// Read message text from a UTF-8 file instead of an inline argument.
        #[arg(long, value_name = "FILE")]
        text_file: Option<PathBuf>,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Show recent IM diagnostics log lines.
    Logs {
        #[arg(long, default_value_t = 50)]
        lines: usize,
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Run the standalone IM bot gateway daemon in this process (persistent across core restarts).
    Daemon,
    /// Restart the standalone IM bot gateway daemon.
    Restart,
}

fn read_json_file(file: &PathBuf, consume: bool) -> Result<Value, RpcError> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| RpcError::new("usage", format!("cannot read {}: {e}", file.display()), ""))?;
    if consume {
        let _ = std::fs::remove_file(file);
    }
    serde_json::from_str(&text)
        .map_err(|e| RpcError::new("usage", format!("invalid JSON in {}: {e}", file.display()), ""))
}

pub fn run(paths: &Paths, cli: ImCli, json_mode: bool) -> Result<Out, RpcError> {
    let call = |method: &str, params: Value| super::call(paths, method, params);
    /// One im-daemon call from this sync CLI context (own current-thread runtime).
    fn daemon_call(paths: &Paths, method: &str, params: Value, autostart: bool) -> Result<Value, RpcError> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| RpcError::internal(format!("cannot start runtime: {e}")))?
            .block_on(crate::im::daemon::call_daemon(paths, method, params, autostart))
    }
    match cli.action {
        ImCmd::Status { on } => {
            let mut params = json!({});
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = call("im.status", params)?;
            let accounts = r["accounts"].as_array().cloned().unwrap_or_default();
            let human = if accounts.is_empty() {
                "No IM bot accounts configured. Run `h2 im add feishu` or open Settings -> IM Bots.".into()
            } else {
                let mut rows = vec![format!("IM Bots ({} accounts):", accounts.len())];
                for a in &accounts {
                    rows.push(format!(
                        "  {:<12} {:<9} {:<12} target={:<6} allow={}",
                        a["id"].as_str().unwrap_or("-"),
                        a["platform"].as_str().unwrap_or("-"),
                        a["status"].as_str().unwrap_or("idle"),
                        a["activeTarget"].as_str().unwrap_or("-"),
                        a["config"]["allowFrom"].as_array().map_or(0, Vec::len),
                    ));
                }
                rows.join("\n")
            };
            Ok(Out { json: r, human })
        }
        ImCmd::Add {
            platform,
            file,
            consume,
            name,
            app_id,
            app_secret,
            bot_token,
            domain,
            proxy,
            mode,
            cli_output_mode,
            preset,
            machine,
            model,
            effort,
            cwd,
            no_start,
            on,
        } => {
            let mut params = if let Some(f) = file { read_json_file(&f, consume)? } else { json!({}) };
            let obj =
                params.as_object_mut().ok_or_else(|| RpcError::invalid_params("JSON payload must be an object"))?;
            if let Some(p) = platform {
                let kind = ImPlatformKind::parse(&p).ok_or_else(|| {
                    RpcError::invalid_params(format!("unknown platform {p:?}; use feishu, wechat, qq, or telegram"))
                })?;
                obj.insert("platform".into(), json!(kind.as_str()));
            }
            if let Some(v) = name {
                obj.insert("name".into(), json!(v));
            }
            if let Some(v) = app_id {
                obj.insert("appId".into(), json!(v));
            }
            if let Some(v) = app_secret {
                obj.insert("appSecret".into(), json!(v));
            }
            if let Some(v) = bot_token {
                obj.insert("botToken".into(), json!(v));
            }
            if let Some(v) = domain {
                obj.insert("domain".into(), json!(v));
            }
            if let Some(v) = proxy {
                obj.insert("proxy".into(), json!(v));
            }
            if let Some(v) = mode {
                obj.insert("defaultExecutor".into(), json!(v));
            }
            if let Some(v) = cli_output_mode {
                obj.insert("cliOutputMode".into(), json!(v));
            }
            if let Some(v) = preset {
                obj.insert("defaultPreset".into(), json!(v));
            }
            if let Some(v) = machine {
                obj.insert("defaultMachine".into(), json!(v));
            }
            if let Some(v) = model {
                obj.insert("defaultModel".into(), json!(v));
            }
            if let Some(v) = effort {
                obj.insert("defaultEffort".into(), json!(v));
            }
            if let Some(v) = cwd {
                obj.insert("defaultCwd".into(), json!(v));
            }
            if no_start {
                obj.insert("autoStart".into(), json!(false));
            }
            if let Some(m) = on {
                obj.insert("on".into(), json!(m));
            }
            let r = call("im.account.add", params)?;
            let human = format!(
                "Added IM account {} ({}) — status: {}",
                r["id"].as_str().unwrap_or("-"),
                r["platform"].as_str().unwrap_or("-"),
                r["status"].as_str().unwrap_or("idle"),
            );
            Ok(Out { json: r, human })
        }
        ImCmd::Update {
            id,
            file,
            consume,
            name,
            app_id,
            app_secret,
            bot_token,
            domain,
            proxy,
            mode,
            cli_output_mode,
            preset,
            machine,
            model,
            effort,
            cwd,
            reconnect,
            on,
        } => {
            let mut params = if let Some(f) = file { read_json_file(&f, consume)? } else { json!({}) };
            let obj =
                params.as_object_mut().ok_or_else(|| RpcError::invalid_params("JSON payload must be an object"))?;
            obj.insert("id".into(), json!(id));
            if let Some(v) = name {
                obj.insert("name".into(), json!(v));
            }
            if let Some(v) = app_id {
                obj.insert("appId".into(), json!(v));
            }
            if let Some(v) = app_secret {
                obj.insert("appSecret".into(), json!(v));
            }
            if let Some(v) = bot_token {
                obj.insert("botToken".into(), json!(v));
            }
            if let Some(v) = domain {
                obj.insert("domain".into(), json!(v));
            }
            if let Some(v) = proxy {
                obj.insert("proxy".into(), json!(v));
            }
            if let Some(v) = mode {
                obj.insert("defaultExecutor".into(), json!(v));
            }
            if let Some(v) = cli_output_mode {
                obj.insert("cliOutputMode".into(), json!(v));
            }
            if let Some(v) = preset {
                obj.insert("defaultPreset".into(), json!(v));
            }
            if let Some(v) = machine {
                obj.insert("defaultMachine".into(), json!(v));
            }
            if let Some(v) = model {
                obj.insert("defaultModel".into(), json!(v));
            }
            if let Some(v) = effort {
                obj.insert("defaultEffort".into(), json!(v));
            }
            if let Some(v) = cwd {
                obj.insert("defaultCwd".into(), json!(v));
            }
            if reconnect {
                obj.insert("reconnect".into(), json!(true));
            }
            if let Some(m) = on {
                obj.insert("on".into(), json!(m));
            }
            let r = call("im.account.update", params)?;
            let human = format!(
                "Updated IM account {} — status: {}",
                r["id"].as_str().unwrap_or("-"),
                r["status"].as_str().unwrap_or("idle"),
            );
            Ok(Out { json: r, human })
        }
        ImCmd::Rm { id, on } => {
            let mut params = json!({ "id": id });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = call("im.account.remove", params)?;
            Ok(Out { json: r, human: format!("Removed IM account {id}") })
        }
        ImCmd::Start { id, on } => {
            let mut params = json!({ "id": id });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = call("im.account.start", params)?;
            Ok(Out {
                json: r.clone(),
                human: format!("IM account {id}: {}", r["status"].as_str().unwrap_or("starting")),
            })
        }
        ImCmd::Stop { id, on } => {
            let mut params = json!({ "id": id });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = call("im.account.stop", params)?;
            Ok(Out { json: r, human: format!("Stopped IM account {id}") })
        }
        ImCmd::Login { id, no_wait, on } => {
            let mut params = json!({ "id": id });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let mut state = call("im.account.login", params.clone())?;
            if no_wait || json_mode {
                let human = state["message"].as_str().unwrap_or("QR login started").to_string();
                return Ok(Out { json: state, human });
            }
            let mut printed_qr = String::new();
            for _ in 0..480 {
                let phase = state["phase"].as_str().unwrap_or("idle");
                if let Some(qr) = state["qrTerminal"].as_str()
                    && !qr.is_empty()
                    && qr != printed_qr
                {
                    printed_qr = qr.to_string();
                    eprintln!("\n{qr}");
                    if let Some(url) = state["qrUrl"].as_str() {
                        eprintln!("URL: {url}");
                    }
                    if let Some(msg) = state["message"].as_str() {
                        eprintln!("{msg}");
                    }
                }
                if phase == "done" {
                    let msg = state["message"].as_str().unwrap_or("Login succeeded").to_string();
                    return Ok(Out { json: state, human: msg });
                }
                if phase == "error" {
                    let err = state["error"].as_str().unwrap_or("Login failed");
                    return Err(RpcError::new("unavailable", err, ""));
                }
                std::thread::sleep(Duration::from_secs(1));
                state = call("im.account.login.status", params.clone())?;
            }
            Err(RpcError::new("unavailable", "QR login timed out", ""))
        }
        ImCmd::LoginStatus { id, on } => {
            let mut params = json!({ "id": id });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = call("im.account.login.status", params)?;
            let human = format!("phase={}", r["phase"].as_str().unwrap_or("idle"));
            Ok(Out { json: r, human })
        }
        ImCmd::LoginCancel { id, on } => {
            let mut params = json!({ "id": id });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = call("im.account.login.cancel", params)?;
            Ok(Out { json: r, human: format!("Cancelled QR login for {id}") })
        }
        ImCmd::Allowlist { id, action, sender_id, on } => {
            let mut params = json!({ "id": id, "action": action });
            if let Some(s) = sender_id {
                params["senderId"] = json!(s);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = call("im.account.allowlist", params)?;
            let count = r["config"]["allowFrom"].as_array().map_or(0, Vec::len);
            Ok(Out { json: r, human: format!("Updated allowlist for {id} ({count} authorized senders)") })
        }
        ImCmd::Test { id, text, on } => {
            let mut params = json!({ "id": id });
            if let Some(t) = text {
                params["text"] = json!(t);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = call("im.account.test", params)?;
            let peer = r["peerId"].as_str().unwrap_or("-").to_string();
            Ok(Out { json: r, human: format!("Test message sent to {peer}") })
        }
        ImCmd::Send { text, account, to, text_file, on } => {
            let body = if let Some(path) = text_file {
                std::fs::read_to_string(&path)
                    .map_err(|e| RpcError::new("usage", format!("cannot read {}: {e}", path.display()), ""))?
            } else if let Some(t) = text {
                if t == "-" {
                    let mut buf = String::new();
                    std::io::stdin()
                        .read_to_string(&mut buf)
                        .map_err(|e| RpcError::new("usage", format!("failed reading stdin: {e}"), ""))?;
                    buf
                } else {
                    t
                }
            } else if !std::io::stdin().is_terminal() {
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| RpcError::new("usage", format!("failed reading stdin: {e}"), ""))?;
                buf
            } else {
                return Err(RpcError::invalid_params(
                    "missing message text (pass text argument, --text-file <FILE>, or pipe stdin)",
                ));
            };
            let mut params = json!({ "text": body });
            if let Some(acc) = account {
                params["accountId"] = json!(acc);
            }
            if let Some(peer) = to {
                params["peerId"] = json!(peer);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = call("im.send", params)?;
            let human = format!(
                "Sent via {} to {} ({} chunk(s))",
                r["accountId"].as_str().unwrap_or("-"),
                r["peerId"].as_str().unwrap_or("-"),
                r["chunksSent"].as_u64().unwrap_or(1)
            );
            Ok(Out { json: r, human })
        }
        ImCmd::Logs { lines, on } => {
            let mut params = json!({ "lines": lines });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = call("im.logs", params)?;
            let out_lines: Vec<&str> = r["lines"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let human =
                if out_lines.is_empty() { "No IM diagnostics logged yet.".into() } else { out_lines.join("\n") };
            Ok(Out { json: r, human })
        }
        ImCmd::Daemon => {
            // Serves until `im.daemon.stop` or a termination signal; only then returns.
            let code = crate::im::daemon::run(Paths::from_env()?);
            std::process::exit(code);
        }
        ImCmd::Restart => {
            // Best effort when nothing is running; then wait for the endpoint to vanish.
            let _ = daemon_call(paths, "im.daemon.stop", json!({}), false);
            for _ in 0..40 {
                if crate::platform::connect(&paths.im_socket()).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if !crate::im::daemon::has_local_accounts(paths) {
                let r = call("im.status", json!({})).unwrap_or_else(|_| json!({"accounts": [], "workspaces": []}));
                let human = "No local IM bot accounts configured; local IM daemon stopped.".into();
                return Ok(Out { json: r, human });
            }
            let r = daemon_call(paths, "im.status", json!({}), true)?;
            let accounts = r["accounts"].as_array().cloned().unwrap_or_default();
            let human = if accounts.is_empty() {
                "IM daemon restarted; no IM bot accounts configured.".into()
            } else {
                let mut rows = vec![format!("IM daemon restarted ({} accounts):", accounts.len())];
                for a in &accounts {
                    rows.push(format!(
                        "  {:<12} {:<9} {:<12}",
                        a["id"].as_str().unwrap_or("-"),
                        a["platform"].as_str().unwrap_or("-"),
                        a["status"].as_str().unwrap_or("idle"),
                    ));
                }
                rows.join("\n")
            };
            Ok(Out { json: r, human })
        }
    }
}
