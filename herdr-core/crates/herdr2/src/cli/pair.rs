//! `h2 pair`: 1-to-1 Master (`t*` / `a*`) <-> Sub-Agent (headless ACP `a*` by default, or
//! background PTY CLI `t*` via `--kind cli`) collaboration CLI.

use super::Out;
use crate::client;
use crate::pair::types::{PairSubKind, PairSubSpec};
use crate::paths::Paths;
use crate::permissions::PermissionMode;
use crate::rpc::RpcError;
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[derive(Args)]
pub struct PairCli {
    #[command(subcommand)]
    pub sub: PairSub,
}

#[derive(Subcommand)]
pub enum PairSub {
    /// Read global and per-workspace default Pair Mode configuration.
    Config {
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Update global Pair Mode default sub-agent configuration (`pair.json`).
    ConfigSet {
        /// Default ACP sub-agent preset (`codex`, `claude`, `agy`, `qwen`, ...).
        #[arg(long)]
        agent: Option<String>,
        /// Sub-agent execution plane: `acp` (default, headless ACP `a*`) or `cli` (background PTY CLI `t*`).
        #[arg(long, value_enum)]
        kind: Option<PairSubKind>,
        /// Shorthand for `--kind cli` (background PTY CLI sub-agent).
        #[arg(long)]
        cli: bool,
        /// Custom CLI command/argument (repeatable) used when `kind` is `cli`.
        #[arg(long = "arg")]
        argv: Vec<String>,
        /// Clear the configured custom CLI command/arguments.
        #[arg(long)]
        clear_args: bool,
        /// Default model override.
        #[arg(long)]
        model: Option<String>,
        /// Default reasoning effort (`low`, `medium`, `high`, `xhigh`).
        #[arg(long)]
        effort: Option<String>,
        /// Enable or disable fast execution mode for adapters supporting it (e.g. Codex).
        #[arg(long)]
        fast: Option<bool>,
        /// Default ACP permission policy (`approve-all`, `approve-reads`, `ask`, `deny-all`).
        #[arg(long, value_enum)]
        permissions: Option<PermissionMode>,
        /// Enable or disable OS process sandboxing for paired sub-agents.
        #[arg(long)]
        sandbox: Option<bool>,
        /// Enable or disable automatic hidden Git Ref checkpoints around dispatches.
        #[arg(long)]
        auto_checkpoint: Option<bool>,
        /// Enable or disable first-turn distilled context sync from main -> sub.
        #[arg(long)]
        auto_sync_context: Option<bool>,
        /// Default wait timeout in seconds per dispatch.
        #[arg(long)]
        timeout: Option<u64>,
        /// Idle TTL in seconds before an unused paired sub-agent process hibernates (`0` disables hibernation).
        #[arg(long)]
        idle_ttl: Option<u64>,
        /// Auto-bind newly opened main sessions with the default sub-agent.
        #[arg(long)]
        auto_bind: Option<bool>,
        /// Save the sub-agent spec as a per-workspace override for `<DIR>` instead of global default.
        #[arg(long, value_name = "DIR")]
        workspace: Option<String>,
        /// Remove the per-workspace default override for `<DIR>`.
        #[arg(long, value_name = "DIR")]
        clear_workspace: Option<String>,
        /// Clear the configured default sub-agent.
        #[arg(long)]
        clear_default: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Bind a sub-agent (headless ACP by default, or background PTY CLI via `--kind cli`) to a main CLI (`t*`) or ACP (`a*`) session (spawns and allocates an ID immediately unless `--lazy`).
    Bind {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current `$H2_AGENT_ID` / `$H2_TERMINAL_ID`.
        #[arg(long)]
        main: Option<String>,
        /// ACP sub-agent preset (`codex`, `claude`, `agy`, `qwen`, ...) or custom command spec. Omit to use default.
        #[arg(long)]
        agent: Option<String>,
        /// Sub-agent execution plane: `acp` (default, headless ACP `a*`) or `cli` (background PTY CLI `t*`).
        #[arg(long, value_enum)]
        kind: Option<PairSubKind>,
        /// Shorthand for `--kind cli` (background PTY CLI sub-agent).
        #[arg(long)]
        cli: bool,
        /// Custom CLI command/argument (repeatable) used when `kind` is `cli`.
        #[arg(long = "arg")]
        argv: Vec<String>,
        /// Clear the bound custom CLI command/arguments.
        #[arg(long)]
        clear_args: bool,
        /// Optional model override.
        #[arg(long)]
        model: Option<String>,
        /// Optional reasoning effort (`low`, `medium`, `high`, `xhigh`).
        #[arg(long)]
        effort: Option<String>,
        /// Enable or disable fast execution mode for adapters supporting it (e.g. Codex).
        #[arg(long)]
        fast: Option<bool>,
        /// ACP permission policy (`approve-all` by default).
        #[arg(long, value_enum)]
        permissions: Option<PermissionMode>,
        /// Run the sub-agent under Herdr2's OS sandbox (default true).
        #[arg(long)]
        sandbox: Option<bool>,
        /// Capture hidden Git Ref checkpoints before/after each dispatch (default true).
        #[arg(long)]
        auto_checkpoint: Option<bool>,
        /// Sync recent main-session context to the sub-agent on first dispatch (default true).
        #[arg(long)]
        auto_sync_context: Option<bool>,
        /// Default wait timeout in seconds per dispatch.
        #[arg(long)]
        timeout: Option<u64>,
        /// Idle TTL in seconds before an unused paired sub-agent process hibernates (`0` disables hibernation).
        #[arg(long)]
        idle_ttl: Option<u64>,
        /// Optional system prompt appended to the sub-agent.
        #[arg(long)]
        system_prompt: Option<String>,
        /// Optional working directory override.
        #[arg(long)]
        cwd: Option<String>,
        /// Defer spawning the sub-agent until first dispatch instead of allocating its session immediately.
        #[arg(long)]
        lazy: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Unbind the paired sub-agent from a main session (optionally keeping its process alive).
    Unbind {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Keep any live sub-agent process running instead of terminating it.
        #[arg(long)]
        keep_sub: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Show the paired sub-agent status, config, and recent dispatch history for a main session.
    #[command(visible_alias = "get")]
    Status {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// List all active 1-to-1 pair bindings and default Pair Mode configuration.
    #[command(visible_alias = "list")]
    Ls {
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Delegate a concrete task to the paired sub-agent and return its reply, diff stat, and verify result.
    Dispatch {
        /// Concrete task specification for the sub-agent (omit or pass `-` with `--stdin` to read from stdin).
        task: Option<String>,
        /// Read the task specification from standard input (ideal for multi-line heredocs `<<'EOF'`).
        #[arg(long)]
        stdin: bool,
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Optional concise title for history/UI display.
        #[arg(long)]
        title: Option<String>,
        /// Focus file paths (comma-separated or repeatable).
        #[arg(long = "files", value_delimiter = ',')]
        files: Vec<String>,
        /// Acceptance criteria for the delegated task.
        #[arg(long)]
        acceptance: Option<String>,
        /// Guardrails or out-of-scope constraints.
        #[arg(long)]
        constraints: Option<String>,
        /// Optional lightweight syntax/type-check command the sub-agent may run before final `--verify`.
        #[arg(long)]
        check: Option<String>,
        /// Optional shell verification command run independently after the sub-agent completes.
        #[arg(long)]
        verify: Option<String>,
        /// Force or skip first-turn main->sub context sync.
        #[arg(long)]
        sync_context: Option<bool>,
        /// Revert files modified outside `--files` back to the pre-dispatch checkpoint before verification.
        #[arg(long)]
        strict_files: bool,
        /// Enable/disable the 1-round auto-fix retry when `--verify` fails (default: enabled).
        #[arg(long)]
        auto_fix: Option<bool>,
        /// Return immediately without waiting for the sub-agent turn to settle.
        #[arg(long)]
        no_wait: bool,
        /// Timeout in seconds for waiting on this dispatch.
        #[arg(long)]
        timeout: Option<f64>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Send mid-turn steering guidance to the paired sub-agent.
    Steer {
        /// Steering guidance text.
        text: String,
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Queue behind the current turn instead of interrupting immediately.
        #[arg(long)]
        no_interrupt: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Read the checkpoint unified diff produced by the latest (or specified) paired dispatch.
    Diff {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Specific dispatch ID (`dp_...`). Defaults to latest dispatch with checkpoints.
        #[arg(long)]
        dispatch_id: Option<String>,
        /// Filter unified diff to a specific relative file path.
        #[arg(long)]
        path: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Roll back workspace files to the hidden Git Ref checkpoint captured before a dispatch.
    Rollback {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Specific dispatch ID (`dp_...`). Defaults to latest dispatch.
        #[arg(long)]
        dispatch_id: Option<String>,
        /// Overwrite post-dispatch workspace changes if a surgical reverse diff conflicts.
        #[arg(long)]
        force: bool,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Terminate the live paired sub-agent and clear its context while keeping the binding.
    Reset {
        /// Main agent or terminal (`t*`, `a*`, or name). Defaults to current session.
        #[arg(long)]
        main: Option<String>,
        /// Target remote machine (`h2 machine ls`).
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
}

fn current_caller() -> Option<String> {
    client::agent_id().or_else(client::terminal_id)
}

/// Resolves `--cli` shorthand against `--kind`: the two conflict when `--cli` is combined with `--kind acp`.
fn effective_sub_kind(cli: bool, kind: Option<PairSubKind>) -> Result<Option<PairSubKind>, RpcError> {
    if cli && kind == Some(PairSubKind::Acp) {
        return Err(RpcError::invalid_params(
            "`--cli` conflicts with `--kind acp`; pass only one of `--cli` / `--kind <acp|cli>`",
        ));
    }
    Ok(if cli { Some(PairSubKind::Cli) } else { kind })
}

/// Human-readable sub-spec: agent preset, or the CLI argv when `agent` is empty.
fn spec_display(spec: &Value) -> String {
    let agent = spec["agent"].as_str().filter(|s| !s.is_empty());
    let argv: Vec<&str> =
        spec["argv"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    match (agent, argv.as_slice()) {
        (Some(a), []) => (*a).to_string(),
        (Some(a), args) => format!("{a} {}", args.join(" ")),
        (None, args) if !args.is_empty() => args.join(" "),
        (None, _) => "?".into(),
    }
}

fn spec_kind(spec: &Value) -> &str {
    spec["kind"].as_str().unwrap_or("acp")
}

fn rpc_call(paths: &Paths, method: &str, params: Value) -> Result<Value, RpcError> {
    let stream = client::connect_or_start(paths)?;
    client::call(&stream, method, params).map_err(|e| client::explain_closed(paths, e))
}

pub fn execute(paths: &Paths, cli: PairCli) -> Result<Out, RpcError> {
    let caller = current_caller();
    match cli.sub {
        PairSub::Config { on } => {
            let mut params = json!({});
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.config.get", params)?;
            let human = format_config(&r);
            Ok(Out { json: r, human })
        }
        PairSub::ConfigSet {
            agent,
            kind,
            cli,
            argv,
            clear_args,
            model,
            effort,
            fast,
            permissions,
            sandbox,
            auto_checkpoint,
            auto_sync_context,
            timeout,
            idle_ttl,
            auto_bind,
            workspace,
            clear_workspace,
            clear_default,
            on,
        } => {
            let effective_kind = effective_sub_kind(cli, kind)?;
            let mut params = json!({ "clearDefault": clear_default });
            if let Some(m) = on.clone() {
                params["on"] = json!(m);
            }
            if let Some(ab) = auto_bind {
                params["autoBindNewSessions"] = json!(ab);
            }
            if let Some(cw) = clear_workspace {
                params["clearWorkspace"] = json!(cw);
            }
            let has_sub_fields = agent.is_some()
                || effective_kind.is_some()
                || !argv.is_empty()
                || clear_args
                || model.is_some()
                || effort.is_some()
                || fast.is_some()
                || permissions.is_some()
                || sandbox.is_some()
                || auto_checkpoint.is_some()
                || auto_sync_context.is_some()
                || timeout.is_some()
                || idle_ttl.is_some();
            if has_sub_fields {
                let mut cur_params = json!({});
                if let Some(m) = on {
                    cur_params["on"] = json!(m);
                }
                let cur = rpc_call(paths, "pair.config.get", cur_params).unwrap_or_else(|_| json!({}));
                let norm_ws = workspace.as_deref().map(crate::pair::store::normalize_workspace_key);
                let base_val = if let Some(ref wk) = norm_ws {
                    cur.get("workspaces").and_then(|w| w.get(wk)).or_else(|| cur.get("defaultSub"))
                } else {
                    cur.get("defaultSub")
                };
                let mut spec: PairSubSpec = base_val
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_else(|| PairSubSpec::with_agent(agent.clone().unwrap_or_default()));
                if let Some(a) = agent
                    && spec.agent != a
                {
                    spec.agent = a;
                    if model.is_none() {
                        spec.model = None;
                    }
                    if effort.is_none() {
                        spec.effort = None;
                    }
                    if fast.is_none() {
                        spec.fast = None;
                    }
                }
                if let Some(k) = effective_kind {
                    spec.kind = k;
                }
                if clear_args {
                    spec.argv.clear();
                }
                if !argv.is_empty() {
                    spec.argv = argv;
                }
                if let Some(m) = model {
                    spec.model = (!m.trim().is_empty()).then_some(m);
                }
                if let Some(e) = effort {
                    spec.effort = (!e.trim().is_empty()).then_some(e);
                }
                if let Some(f) = fast {
                    spec.fast = Some(f);
                }
                if let Some(p) = permissions {
                    spec.permissions = p;
                }
                if let Some(sb) = sandbox {
                    spec.sandbox = sb;
                }
                if let Some(cp) = auto_checkpoint {
                    spec.auto_checkpoint = cp;
                }
                if let Some(sc) = auto_sync_context {
                    spec.auto_sync_context = sc;
                }
                if let Some(t) = timeout {
                    spec.dispatch_timeout_sec = t;
                }
                if let Some(ttl) = idle_ttl {
                    spec.idle_ttl_sec = ttl;
                }
                let spec_val = serde_json::to_value(spec).map_err(|e| RpcError::internal(e.to_string()))?;
                if let Some(ws) = workspace {
                    params["workspace"] = json!(ws);
                    params["workspaceSub"] = spec_val;
                } else {
                    params["defaultSub"] = spec_val;
                }
            }
            let r = rpc_call(paths, "pair.config.set", params)?;
            let human = format_config(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Bind {
            main,
            agent,
            kind,
            cli,
            argv,
            clear_args,
            model,
            effort,
            fast,
            permissions,
            sandbox,
            auto_checkpoint,
            auto_sync_context,
            timeout,
            idle_ttl,
            system_prompt,
            cwd,
            lazy,
            on,
        } => {
            let effective_kind = effective_sub_kind(cli, kind)?;
            let mut params = json!({ "lazy": lazy });
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(a) = agent {
                params["agent"] = json!(a);
            }
            if let Some(k) = effective_kind {
                params["kind"] = json!(k);
            }
            if clear_args {
                params["argv"] = json!([]);
            } else if !argv.is_empty() {
                params["argv"] = json!(argv);
            }
            if let Some(m) = model {
                params["model"] = json!(m);
            }
            if let Some(e) = effort {
                params["effort"] = json!(e);
            }
            if let Some(f) = fast {
                params["fast"] = json!(f);
            }
            if let Some(p) = permissions {
                params["permissions"] = json!(p);
            }
            if let Some(sb) = sandbox {
                params["sandbox"] = json!(sb);
            }
            if let Some(cp) = auto_checkpoint {
                params["autoCheckpoint"] = json!(cp);
            }
            if let Some(sc) = auto_sync_context {
                params["autoSyncContext"] = json!(sc);
            }
            if let Some(t) = timeout {
                params["dispatchTimeoutSec"] = json!(t);
            }
            if let Some(ttl) = idle_ttl {
                params["idleTtlSec"] = json!(ttl);
            }
            if let Some(sp) = system_prompt {
                params["systemPrompt"] = json!(sp);
            }
            if let Some(d) = cwd {
                params["cwd"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.bind", params)?;
            let main_a = r["mainAddr"].as_str().unwrap_or("?");
            let sub_agent = spec_display(&r["spec"]);
            let kind_upper = match r["spec"]["kind"].as_str() {
                Some("cli") => "CLI",
                _ => "ACP",
            };
            let model_str = r["spec"]["model"].as_str().map(|m| format!(" ({m})")).unwrap_or_default();
            let sub_tag = match r["subAddr"].as_str() {
                Some(sub) => format!(" [{sub}]"),
                None => " (lazy)".into(),
            };
            let human = format!("Bound {main_a} -> {kind_upper} sub-agent {sub_agent}{model_str}{sub_tag}");
            Ok(Out { json: r, human })
        }
        PairSub::Unbind { main, keep_sub, on } => {
            let mut params = json!({ "killSub": !keep_sub });
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.unbind", params)?;
            let main_a = r["mainAddr"].as_str().unwrap_or("?");
            let human = if r["unbound"].as_bool() == Some(true) {
                match r["killedSub"].as_str() {
                    Some(sub) => format!("Unbound {main_a} and stopped sub-agent {sub}"),
                    None => format!("Unbound {main_a}"),
                }
            } else {
                format!("{main_a} had no paired sub-agent")
            };
            Ok(Out { json: r, human })
        }
        PairSub::Status { main, on } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.get", params)?;
            let human = format_status(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Ls { on } => {
            let mut params = json!({});
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.list", params)?;
            let human = format_list(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Dispatch {
            task,
            stdin,
            main,
            title,
            files,
            acceptance,
            constraints,
            check,
            verify,
            sync_context,
            strict_files,
            auto_fix,
            no_wait,
            timeout,
            on,
        } => {
            let resolved_task = if stdin || task.as_deref() == Some("-") {
                use std::io::Read as _;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| RpcError::invalid_params(format!("failed reading dispatch task from stdin: {e}")))?;
                buf
            } else if let Some(t) = task {
                t
            } else if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                use std::io::Read as _;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| RpcError::invalid_params(format!("failed reading dispatch task from stdin: {e}")))?;
                buf
            } else {
                return Err(RpcError::invalid_params(
                    "give `<TASK>` or pass `--stdin` (`<<'EOF' ... EOF`) to provide a task specification",
                ));
            };
            if resolved_task.trim().is_empty() {
                return Err(RpcError::invalid_params("dispatch task cannot be empty"));
            }
            let mut params = json!({
                "task": resolved_task,
                "wait": !no_wait,
            });
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(t) = title {
                params["title"] = json!(t);
            }
            if !files.is_empty() {
                params["filesHint"] = json!(files);
            }
            if let Some(a) = acceptance {
                params["acceptance"] = json!(a);
            }
            if let Some(c) = constraints {
                params["constraints"] = json!(c);
            }
            if let Some(c) = check {
                params["checkCmd"] = json!(c);
            }
            if let Some(v) = verify {
                params["verifyCmd"] = json!(v);
            }
            if let Some(sc) = sync_context {
                params["syncContext"] = json!(sc);
            }
            if strict_files {
                params["strictFiles"] = json!(true);
            }
            if let Some(af) = auto_fix {
                params["autoFix"] = json!(af);
            }
            if let Some(t) = timeout {
                params["timeout"] = json!(t);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            // Progress ticker: while the dispatch RPC is in flight, a lightweight thread pings
            // `pair.get` every 30s and prints wait status to stderr (stdout carries only the result).
            let done = Arc::new((Mutex::new(false), Condvar::new()));
            let ticker = (!no_wait).then(|| {
                let done = Arc::clone(&done);
                let paths2 = Paths {
                    socket: paths.socket.clone(),
                    holder_socket: paths.holder_socket.clone(),
                    state: paths.state.clone(),
                    config: paths.config.clone(),
                };
                let mut get_params = json!({});
                for k in ["main", "caller", "on"] {
                    if let Some(v) = params.get(k) {
                        get_params[k] = v.clone();
                    }
                }
                std::thread::spawn(move || {
                    let started = std::time::Instant::now();
                    let (lock, cvar) = &*done;
                    let mut finished = lock.lock().unwrap_or_else(|p| p.into_inner());
                    loop {
                        let (guard, _timed_out) = cvar
                            .wait_timeout_while(finished, Duration::from_secs(30), |f| !*f)
                            .unwrap_or_else(|p| p.into_inner());
                        finished = guard;
                        if *finished {
                            break;
                        }
                        if let Ok(get_r) = rpc_call(&paths2, "pair.get", get_params.clone())
                            && get_r["bound"].as_bool() == Some(true)
                            && get_r["binding"]["activeDispatchId"].is_string()
                        {
                            let sub = get_r["binding"]["subAddr"].as_str().unwrap_or("?");
                            let state = get_r["binding"]["subState"].as_str().unwrap_or("working");
                            let ctx = get_r["binding"]["totalUsage"]["contextUsed"].as_u64().unwrap_or(0);
                            eprintln!(
                                "[h2 pair] waiting on {sub} ({}s, state={state}, ctx={ctx})...",
                                started.elapsed().as_secs()
                            );
                        }
                    }
                })
            });
            let result = rpc_call(paths, "pair.dispatch", params);
            {
                let (lock, cvar) = &*done;
                *lock.lock().unwrap_or_else(|p| p.into_inner()) = true;
                cvar.notify_all();
            }
            if let Some(t) = ticker {
                let _ = t.join();
            }
            let r = result?;
            let human = format_dispatch(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Steer { text, main, no_interrupt, on } => {
            let mut params = json!({ "text": text, "interrupt": !no_interrupt });
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.steer", params)?;
            let sub = r["subAddr"].as_str().unwrap_or("?");
            let human = format!("Steered paired sub-agent {sub} ({})", r["status"].as_str().unwrap_or("working"));
            Ok(Out { json: r, human })
        }
        PairSub::Diff { main, dispatch_id, path, on } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if let Some(p) = path {
                params["path"] = json!(p);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.diff", params)?;
            let patch = r["patch"].as_str().unwrap_or("");
            let human = if patch.is_empty() {
                format!("No diff changes for dispatch {}", r["dispatchId"].as_str().unwrap_or("?"))
            } else {
                patch.to_string()
            };
            Ok(Out { json: r, human })
        }
        PairSub::Rollback { main, dispatch_id, force, on } => {
            let mut params = json!({ "force": force });
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.rollback", params)?;
            let mode_tag =
                if r["surgical"].as_bool() == Some(true) { "surgical reverse diff" } else { "full snapshot" };
            let human = format!(
                "Rolled back {} ({mode_tag}) for dispatch {} ({})",
                r["mainAddr"].as_str().unwrap_or("?"),
                r["dispatchId"].as_str().unwrap_or("?"),
                r["restoredRef"].as_str().unwrap_or("?"),
            );
            Ok(Out { json: r, human })
        }
        PairSub::Reset { main, on } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.reset", params)?;
            let main_a = r["mainAddr"].as_str().unwrap_or("?");
            let human = match r["killedSub"].as_str() {
                Some(sub) => format!("Reset paired sub-agent for {main_a} (stopped {sub}; next dispatch spawns fresh)"),
                None => format!("Reset paired sub-agent state for {main_a}"),
            };
            Ok(Out { json: r, human })
        }
    }
}

fn format_config(r: &Value) -> String {
    let mut lines = Vec::new();
    if let Some(sub) = r.get("defaultSub").filter(|v| !v.is_null()) {
        let kind = spec_kind(sub);
        let model = sub["model"].as_str().unwrap_or("default");
        let effort = sub["effort"].as_str().unwrap_or("default");
        let perm = sub["permissions"].as_str().unwrap_or("approve-all");
        lines.push(format!(
            "Default {kind} sub-agent: {} (model={model}, effort={effort}, permissions={perm})",
            spec_display(sub)
        ));
    } else {
        lines.push("Default sub-agent: (not configured)".into());
    }
    let auto_bind = r["autoBindNewSessions"].as_bool().unwrap_or(false);
    lines.push(format!("Auto-bind new sessions: {auto_bind}"));
    if let Some(ws) = r.get("workspaces").and_then(Value::as_object)
        && !ws.is_empty()
    {
        lines.push(format!("Workspace overrides: {}", ws.len()));
        for (dir, spec) in ws {
            lines.push(format!("  {dir} -> {} [{}]", spec_display(spec), spec_kind(spec)));
        }
    }
    lines.join("\n")
}

fn format_status(r: &Value) -> String {
    let main_a = r["mainAddr"].as_str().unwrap_or("?");
    if r["bound"].as_bool() != Some(true) {
        let hint = r
            .get("suggestedDefault")
            .filter(|v| !v.is_null())
            .map(|v| format!(" (default configured: {}; run `h2 pair bind`)", spec_display(v)))
            .unwrap_or_else(|| " (run `h2 pair bind --agent <preset>`)".into());
        return format!("{main_a}: not bound{hint}");
    }
    let b = &r["binding"];
    let kind = spec_kind(&b["spec"]);
    let model = b["spec"]["model"].as_str().map(|m| format!("/{m}")).unwrap_or_default();
    let sub = b["subAddr"].as_str().unwrap_or("lazy");
    let status = b["status"].as_str().unwrap_or("ready");
    let mut lines =
        vec![format!("{main_a} -> {}{model} [{kind}, sub={sub}, status={status}]", spec_display(&b["spec"]))];
    if let Some(err) = b["lastError"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("Last error: {err}"));
    }
    if let Some(u) = b.get("totalUsage").filter(|v| v.is_object()) {
        let inp = u["inputTokens"].as_u64().unwrap_or(0);
        let out = u["outputTokens"].as_u64().unwrap_or(0);
        let cached = u["cachedReadTokens"].as_u64().unwrap_or(0);
        let ctx_used = u["contextUsed"].as_u64().unwrap_or(0);
        let delta_ctx = u["deltaContextTokens"].as_u64().unwrap_or(0);
        if inp == 0 && out == 0 && (ctx_used > 0 || delta_ctx > 0) {
            lines.push(format!("Sub-agent context: used={ctx_used} (+{delta_ctx})"));
        } else {
            let total_in = inp.saturating_add(cached);
            let cache_str = if cached > 0 && total_in > 0 {
                let pct = ((cached as f64 / total_in as f64) * 100.0).round() as u64;
                format!(" (+{cached} cached, {pct}% hit)")
            } else {
                String::new()
            };
            lines.push(format!("Sub-agent usage: in={inp}{cache_str}, out={out}, context_used={ctx_used}"));
        }
    }
    if let Some(hist) = b["history"].as_array()
        && let Some(last) = hist.last()
    {
        lines.push(format!(
            "Last dispatch: {} [{}] {}",
            last["id"].as_str().unwrap_or("?"),
            last["status"].as_str().unwrap_or("?"),
            last["summary"].as_str().unwrap_or(""),
        ));
    }
    lines.join("\n")
}

fn format_list(r: &Value) -> String {
    let bindings = r["bindings"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if bindings.is_empty() {
        return format!("No active pair bindings.\n{}", format_config(&r["config"]));
    }
    let mut lines =
        vec![format!("{:<8} {:<16} {:<5} {:<10} {:<12} {}", "MAIN", "SUB SPEC", "KIND", "SUB", "STATUS", "CWD")];
    for b in bindings {
        let main_a = b["mainAddr"].as_str().unwrap_or("-");
        let sub = b["subAddr"].as_str().unwrap_or("lazy");
        let status = b["status"].as_str().unwrap_or("-");
        let cwd = b["cwd"].as_str().unwrap_or("-");
        lines.push(format!(
            "{main_a:<8} {:<16} {:<5} {sub:<10} {status:<12} {cwd}",
            spec_display(&b["spec"]),
            spec_kind(&b["spec"]),
        ));
    }
    lines.join("\n")
}

fn format_dispatch(r: &Value) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Dispatch {} [{}] via {} ({} ms)",
        r["dispatchId"].as_str().unwrap_or("?"),
        r["status"].as_str().unwrap_or("?"),
        r["subAddr"].as_str().unwrap_or("?"),
        r["elapsedMs"].as_u64().unwrap_or(0),
    ));
    if let Some(summary) = r["summary"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("Summary: {summary}"));
    }
    if r["circuitBreakerTripped"].as_bool() == Some(true) {
        lines.push(format!(
            "Circuit breaker: {} consecutive failed dispatches — rollback and complete directly in main session.",
            r["consecutiveFailures"].as_u64().unwrap_or(2)
        ));
    }
    if let Some(u) = r.get("usage").filter(|v| v.is_object()) {
        let inp = u["inputTokens"].as_u64().unwrap_or(0);
        let out = u["outputTokens"].as_u64().unwrap_or(0);
        let cached = u["cachedReadTokens"].as_u64().unwrap_or(0);
        let ctx_used = u["contextUsed"].as_u64().unwrap_or(0);
        let delta_ctx = u["deltaContextTokens"].as_u64().unwrap_or(0);
        if inp == 0 && out == 0 && (ctx_used > 0 || delta_ctx > 0) {
            lines.push(format!("Context: used={ctx_used}, +context={delta_ctx}"));
        } else {
            let total_in = inp.saturating_add(cached);
            let cache_str = if cached > 0 && total_in > 0 {
                let pct = ((cached as f64 / total_in as f64) * 100.0).round() as u64;
                format!(" (+{cached} cached, {pct}% hit)")
            } else {
                String::new()
            };
            lines.push(format!("Tokens: in={inp}{cache_str}, out={out}, +context={delta_ctx}"));
        }
    }
    if let Some(unhinted) = r["unhintedFiles"].as_array()
        && !unhinted.is_empty()
    {
        let joined: Vec<&str> = unhinted.iter().filter_map(Value::as_str).collect();
        lines.push(format!("Out-of-hint files: {}", joined.join(", ")));
    }
    if let Some(reverted) = r["revertedUnhintedFiles"].as_array()
        && !reverted.is_empty()
    {
        let joined: Vec<&str> = reverted.iter().filter_map(Value::as_str).collect();
        lines.push(format!("Reverted collateral files: {}", joined.join(", ")));
    }
    if let Some(files) = r["files"].as_array()
        && !files.is_empty()
    {
        lines.push("Changed files:".into());
        for f in files {
            lines.push(format!(
                "  {} (+{} / -{})",
                f["path"].as_str().unwrap_or("?"),
                f["added"].as_u64().unwrap_or(0),
                f["deleted"].as_u64().unwrap_or(0),
            ));
        }
        if !matches!(r["status"].as_str(), Some("done" | "dispatching")) {
            lines.push("(inspect with 'h2 pair diff' or revert with 'h2 pair rollback')".into());
        }
    }
    if let Some(v) = r.get("verify").filter(|v| !v.is_null()) {
        let pass = v["ok"].as_bool() == Some(true);
        let tag = if v["skippedDuplicate"].as_bool() == Some(true) {
            "PASS · deduped"
        } else if pass && v["autoRetried"].as_bool() == Some(true) {
            "PASS · after 1 auto-fix"
        } else if pass {
            "PASS"
        } else {
            "FAIL"
        };
        lines.push(format!("Verify [{tag}]: {}", v["cmd"].as_str().unwrap_or("")));
        if let Some(out) = v["output"].as_str().filter(|s| !s.is_empty()) {
            lines.push(out.to_string());
        }
        if !pass && let Some(d) = v["digest"].as_str().filter(|s| !s.is_empty()) {
            lines.push(format!("Verify root cause: {d}"));
        }
    }
    if let Some(reply) = r["subReply"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("\nSub-agent reply:\n{reply}"));
    }
    if let Some(diff) = r["diffExcerpt"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("\nDiff excerpt:\n{diff}"));
        if r["diffTruncated"].as_bool() == Some(true) {
            lines.push("(diff truncated; run `h2 pair diff --path <file>` for full patch)".into());
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_status_shows_last_error_and_cache_hit_percentage() {
        let v = json!({
            "mainAddr": "t:main",
            "bound": true,
            "binding": {
                "spec": { "agent": "claude", "model": "glm" },
                "subAddr": "a1",
                "status": "error",
                "lastError": "spawn failed",
                "totalUsage": {
                    "inputTokens": 76398,
                    "cachedReadTokens": 306496,
                    "outputTokens": 4404,
                    "contextUsed": 45825
                }
            }
        });
        let out = format_status(&v);
        assert!(out.contains("Last error: spawn failed"), "out: {out}");
        assert!(out.contains("(+306496 cached, 80% hit)"), "out: {out}");
    }

    #[test]
    fn format_dispatch_shows_changed_files_and_hint_on_non_done_status() {
        let v = json!({
            "dispatchId": "dp_1",
            "status": "timeout",
            "subAddr": "a1",
            "elapsedMs": 1200,
            "files": [{ "path": "src/a.rs", "added": 3, "deleted": 1 }]
        });
        let out = format_dispatch(&v);
        assert!(out.contains("Changed files:"), "out: {out}");
        assert!(out.contains("src/a.rs (+3 / -1)"), "out: {out}");
        assert!(out.contains("(inspect with 'h2 pair diff' or revert with 'h2 pair rollback')"), "out: {out}");
    }

    #[test]
    fn format_status_and_dispatch_show_context_only_when_in_and_out_zero() {
        let status_v = json!({
            "mainAddr": "t:main",
            "bound": true,
            "binding": {
                "spec": { "agent": "claude" },
                "status": "ready",
                "totalUsage": {
                    "inputTokens": 0,
                    "outputTokens": 0,
                    "contextUsed": 4096,
                    "deltaContextTokens": 4096
                }
            }
        });
        let status_out = format_status(&status_v);
        assert!(status_out.contains("Sub-agent context: used=4096 (+4096)"), "out: {status_out}");

        let dispatch_v = json!({
            "dispatchId": "dp_2",
            "status": "done",
            "subAddr": "a1",
            "elapsedMs": 100,
            "usage": {
                "inputTokens": 0,
                "outputTokens": 0,
                "contextUsed": 4096,
                "deltaContextTokens": 4096
            }
        });
        let dispatch_out = format_dispatch(&dispatch_v);
        assert!(dispatch_out.contains("Context: used=4096, +context=4096"), "out: {dispatch_out}");
    }
}
