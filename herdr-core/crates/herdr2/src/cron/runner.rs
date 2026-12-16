//! Scheduled job execution engine for both headless ACP agents (`a*`) and
//! interactive PTY CLI agents (`t*`).

use crate::api::Call;
use crate::cron::schedule::{TimeZone, format_iso_ms};
use crate::cron::types::{CronAgentKind, CronJob, CronRunStatus};
use crate::permissions::PermissionMode;
use crate::pty_adapters::PtyCliKind;
use crate::rpc::RpcError;
use crate::runtime::{Core, TargetKey, now_ms};
use crate::wait::{WaitResult, WaitSpec};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// Outcome produced by one execution of a scheduled job.
pub struct RunOutcome {
    pub status: CronRunStatus,
    pub target: Option<String>,
    pub exit_reason: Option<String>,
    pub error: Option<String>,
    pub output: String,
    /// Updated warm session address when `reuse_session` spawned a replacement session.
    pub warm_target: Option<String>,
}

/// Callback invoked as soon as a spawned/reused target address (`a*` or `t*`) is known.
pub type TargetHook = Box<dyn Fn(String) + Send + Sync>;

/// Per-trigger execution routing options overriding a task's default target/reuse behavior.
#[derive(Clone, Debug, Default)]
pub struct RunDispatchOptions {
    /// Force spawning a brand-new Agent session (ignoring `job.target` and `job.reuse_session`).
    pub force_new: bool,
    /// Dispatch directly into an explicit live ACP agent (`a*`) or CLI terminal (`t*`).
    pub override_target: Option<String>,
}

/// Assemble the prompt delivered to the agent (context header, optional
/// previous run continuity, optional `context_from` upstream outputs, task prompt).
pub fn assemble_prompt(
    job: &CronJob,
    run_started_ms: u64,
    tz: &TimeZone,
    continuity_body: Option<&str>,
    upstream_contexts: &[(String, String)],
    extra_prompt: Option<&str>,
) -> String {
    let base = job.prompt.trim();
    let extra = extra_prompt.map(str::trim).filter(|s| !s.is_empty());
    if base.is_empty() && extra.is_none() {
        return String::new();
    }
    let mut sections: Vec<String> = Vec::new();
    let task_header = if job.seq > 0 {
        format!("[Task #{}: {} ({})]\n[Run Time: {}]", job.seq, job.name, job.id, format_iso_ms(run_started_ms, tz))
    } else {
        format!("[Task: {} ({})]\n[Run Time: {}]", job.name, job.id, format_iso_ms(run_started_ms, tz))
    };
    sections.push(task_header);
    if let Some(prev) = continuity_body.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(format!("[Previous Run Output]\n{prev}"));
    }
    for (name, body) in upstream_contexts {
        if !body.trim().is_empty() {
            sections.push(format!("[Context from Scheduled Task: {name}]\n{}", body.trim()));
        }
    }
    if !base.is_empty() {
        sections.push(base.to_string());
    }
    if let Some(ex) = extra {
        sections.push(format!("[Manual Run Note]\n{ex}"));
    }
    sections.join("\n\n")
}

/// Returns `true` when `name` matches any built-in CLI or ACP agent preset alias.
pub(crate) fn is_known_agent_preset(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    matches!(
        lower.as_str(),
        "claude"
            | "claude-code"
            | "codex"
            | "agy"
            | "antigravity"
            | "antigravity-cli"
            | "hermes"
            | "hermes-agent"
            | "kimi"
            | "kimi-code"
            | "kimicodecli"
            | "copilot"
            | "github-copilot"
            | "amp"
            | "kiro"
            | "kiro-cli"
            | "crush"
            | "qoder"
            | "qodercli"
            | "qodercn"
            | "qoder-cn"
            | "qoderclicn"
            | "qoder-cli-cn"
            | "dsh"
            | "dsh-tui"
            | "opencode"
            | "cursor"
            | "cursor-agent"
            | "grok"
            | "zcode"
            | "zcode-cli"
            | "qwen"
            | "qwen-code"
            | "pi"
            | "omp"
            | "oh-my-pi"
            | "trae"
            | "traecli"
            | "traex"
            | "trae-cli"
            | "codebuddy"
            | "codebuddy-code"
            | "cbc"
            | "codebuddy-cli"
            | "goose"
    ) || crate::acp::presets::BUILTIN_PRESETS.iter().any(|(k, _)| k.eq_ignore_ascii_case(&lower))
}

fn is_machine_prefix(prefix: &str) -> bool {
    !prefix.is_empty()
        && prefix.as_bytes()[0].is_ascii_alphanumeric()
        && prefix.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Strips an accidental `<machine>/` prefix from a known built-in agent preset (e.g.
/// `"ubuntu-wsl/claude"` -> `"claude"`) while leaving filesystem paths (`/usr/local/bin/claude`,
/// `./claude`, `~/bin/claude`, existing relative files) and multi-word commands untouched.
pub(crate) fn normalize_agent_preset_in_cwd<'a>(raw: &'a str, cwd: Option<&str>) -> &'a str {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with(['/', '.', '~'])
        || trimmed.contains('\\')
        || trimmed.chars().any(char::is_whitespace)
    {
        return trimmed;
    }
    if let Some((prefix, tail)) = trimmed.split_once('/')
        && !tail.is_empty()
        && !tail.contains('/')
        && is_machine_prefix(prefix)
        && is_known_agent_preset(tail)
    {
        let path_exists = std::path::Path::new(trimmed).is_file()
            || cwd.is_some_and(|dir| std::path::Path::new(dir).join(trimmed).is_file());
        if !path_exists {
            return tail;
        }
    }
    trimmed
}

pub(crate) fn normalize_agent_preset(raw: &str) -> &str {
    normalize_agent_preset_in_cwd(raw, None)
}

/// Resolve default interactive CLI argv for a preset name (extending `handoff::default_pty_argv`
/// with additional CLI presets shipped in `programs.json`).
pub fn resolve_cli_preset_argv(preset: &str) -> Vec<String> {
    let clean = normalize_agent_preset(preset);
    match clean.to_ascii_lowercase().as_str() {
        "hermes" | "hermes-agent" => vec!["hermes".into(), "--yolo".into(), "--accept-hooks".into()],
        "kimi" | "kimi-code" | "kimicodecli" => vec!["kimi".into(), "--auto".into()],
        "copilot" | "github-copilot" => vec!["copilot".into(), "--allow-all".into()],
        "amp" => vec!["amp".into(), "--dangerously-allow-all".into()],
        "kiro" | "kiro-cli" => vec!["kiro-cli".into(), "chat".into(), "--trust-all-tools".into()],
        "crush" => vec!["crush".into(), "--yolo".into()],
        "qoder" | "qodercli" => vec!["qodercli".into(), "--dangerously-skip-permissions".into()],
        "qodercn" | "qoder-cn" | "qoderclicn" | "qoder-cli-cn" => {
            vec!["qoderclicn".into(), "--dangerously-skip-permissions".into()]
        }
        "codebuddy" | "codebuddy-code" | "cbc" | "codebuddy-cli" => {
            vec!["codebuddy".into(), "--dangerously-skip-permissions".into()]
        }
        "dsh" | "dsh-tui" => vec!["dsh-tui".into()],
        _ => crate::handoff::default_pty_argv(clean),
    }
}

/// Resolve interactive CLI argv respecting the requested permission policy:
/// - `ApproveAll`: includes preset auto-approve/yolo flags (for sandboxed automation).
/// - Other policies: launches interactive confirmation mode without auto-approve flags.
pub(crate) fn resolve_cli_preset_argv_with_permissions(
    preset: &str,
    permissions: crate::permissions::PermissionMode,
) -> Vec<String> {
    let clean = normalize_agent_preset(preset);
    if permissions == crate::permissions::PermissionMode::ApproveAll {
        return resolve_cli_preset_argv(clean);
    }
    match clean.to_ascii_lowercase().as_str() {
        "claude" | "claude-code" => vec!["claude".into()],
        "codex" => vec!["codex".into(), "--no-daemon".into()],
        "agy" | "antigravity" | "antigravity-cli" => vec!["agy".into()],
        "hermes" | "hermes-agent" => vec!["hermes".into(), "--accept-hooks".into()],
        "kimi" | "kimi-code" | "kimicodecli" => vec!["kimi".into()],
        "copilot" | "github-copilot" => vec!["copilot".into()],
        "amp" => vec!["amp".into()],
        "kiro" | "kiro-cli" => vec!["kiro-cli".into(), "chat".into()],
        "crush" => vec!["crush".into()],
        "qoder" | "qodercli" => vec!["qodercli".into()],
        "qodercn" | "qoder-cn" | "qoderclicn" | "qoder-cli-cn" => vec!["qoderclicn".into()],
        "dsh" | "dsh-tui" => vec!["dsh-tui".into()],
        "opencode" => vec!["opencode".into()],
        "cursor" | "cursor-agent" => vec!["cursor-agent".into()],
        "grok" => vec!["grok".into()],
        "zcode" | "zcode-cli" => vec!["zcode".into()],
        "qwen" | "qwen-code" => vec!["qwen".into()],
        "pi" | "omp" | "oh-my-pi" => vec!["pi".into()],
        "trae" | "traecli" | "traex" | "trae-cli" => vec!["traecli".into()],
        "codebuddy" | "codebuddy-code" | "cbc" | "codebuddy-cli" => vec!["codebuddy".into()],
        "goose" => vec!["goose".into()],
        _ if !clean.is_empty() => vec![clean.to_string()],
        _ => Vec::new(),
    }
}

pub(crate) fn append_cli_model_effort(argv: &mut Vec<String>, model: Option<&str>, effort: Option<&str>) {
    let cli_kind = PtyCliKind::detect(argv);
    if let Some(m) = model.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default")) {
        let has_model = argv.iter().any(|a| a == "--model" || a.starts_with("--model=") || a == "-m");
        if !has_model {
            argv.push("--model".into());
            argv.push(m.to_string());
        }
    }
    if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default")) {
        match cli_kind {
            PtyCliKind::Claude | PtyCliKind::Codebuddy
                if !argv.iter().any(|a| a == "--effort" || a.starts_with("--effort=")) =>
            {
                argv.push("--effort".into());
                argv.push(eff.to_string());
            }
            PtyCliKind::Agy => {
                let embeds = model.is_some_and(crate::acp::model_has_embedded_effort);
                if !embeds && !argv.iter().any(|a| a == "--effort" || a.starts_with("--effort=")) {
                    argv.push("--effort".into());
                    argv.push(eff.to_string());
                }
            }
            PtyCliKind::Codex if !argv.iter().any(|a| a.contains("model_reasoning_effort")) => {
                argv.push("-c".into());
                argv.push(format!("model_reasoning_effort={eff}"));
            }
            _ => {
                let is_qoder = crate::pty_adapters::unwrap_shell_cli_argv(argv)
                    .first()
                    .and_then(|s| crate::providers::canonical_agent_key(s))
                    .is_some_and(|k| matches!(k, "qoder" | "qodercn"));
                if is_qoder && !argv.iter().any(|a| a == "--reasoning-effort" || a.starts_with("--reasoning-effort=")) {
                    argv.push("--reasoning-effort".into());
                    argv.push(eff.to_string());
                }
            }
        }
    }
}

/// Appends read-only sandbox and non-interactive approval flags for read-only CLI roles (e.g.
/// Pair Mode reviewers). For Codex, `--sandbox read-only --ask-for-approval never` enforces true
/// read-only access without blocking on approvals and avoids nested `bwrap` `workspace-write`
/// failures when Herdr2 already mounts `<cwd>` read-only.
pub(crate) fn append_cli_readonly_flags(argv: &mut Vec<String>) {
    if PtyCliKind::detect(argv) != PtyCliKind::Codex {
        return;
    }
    let has_bypass = argv.iter().any(|a| a == "--dangerously-bypass-approvals-and-sandbox");
    let has_sandbox = has_bypass || argv.iter().any(|a| a == "--sandbox" || a.starts_with("--sandbox=") || a == "-s");
    if !has_sandbox {
        argv.push("--sandbox".into());
        argv.push("read-only".into());
    }
    let has_approval = has_bypass
        || argv.iter().any(|a| a == "--ask-for-approval" || a.starts_with("--ask-for-approval=") || a == "-a");
    if !has_approval {
        argv.push("--ask-for-approval".into());
        argv.push("never".into());
    }
}

fn build_cron_env(job: &CronJob, run_id: &str) -> BTreeMap<String, String> {
    let mut env = job.env.clone();
    env.insert("H2_CRON_JOB_ID".into(), job.id.clone());
    if job.seq > 0 {
        env.insert("H2_CRON_JOB_SEQ".into(), job.seq.to_string());
    }
    env.insert("H2_CRON_RUN_ID".into(), run_id.to_string());
    env.insert("H2_CRON_JOB_NAME".into(), job.name.clone());
    env
}

fn build_cron_labels(job: &CronJob, run_id: &str) -> BTreeMap<String, String> {
    let mut labels = job.labels.clone();
    labels.insert("herdr.cron".into(), "true".into());
    labels.insert("herdr.cron_job".into(), job.id.clone());
    if job.seq > 0 {
        labels.insert("herdr.cron_seq".into(), job.seq.to_string());
    }
    labels.insert("herdr.cron_run".into(), run_id.to_string());
    labels.insert("herdr.cron_name".into(), job.name.clone());
    labels
}

pub(super) async fn call_api(core: &Arc<Core>, method: &str, params: Value) -> Result<Value, RpcError> {
    let ctx = Call { core, conn: None, plain: None };
    Box::pin(crate::api::dispatch(&ctx, method, params)).await
}

/// Execute one task run on either the ACP plane or the CLI PTY plane.
pub async fn execute_job(
    core: &Arc<Core>,
    job: &CronJob,
    run_id: &str,
    prompt: &str,
    opts: RunDispatchOptions,
    cancel_rx: watch::Receiver<Option<String>>,
    on_target: TargetHook,
) -> RunOutcome {
    // Check cancellation before spawning anything.
    if let Some(reason) = cancel_rx.borrow().clone() {
        return RunOutcome {
            status: CronRunStatus::Cancelled,
            target: None,
            exit_reason: Some("cancelled".into()),
            error: Some(reason),
            output: String::new(),
            warm_target: job.warm_target.clone(),
        };
    }

    if let Some(ref explicit_target) = opts.override_target {
        if live_agent_id(core, explicit_target).is_some() {
            return execute_acp(core, job, run_id, prompt, &opts, cancel_rx, on_target).await;
        }
        if live_terminal_id(core, explicit_target).is_some() {
            return execute_cli(core, job, run_id, prompt, &opts, cancel_rx, on_target).await;
        }
        return RunOutcome {
            status: CronRunStatus::Failed,
            target: Some(explicit_target.clone()),
            exit_reason: Some("target_unavailable".into()),
            error: Some(format!("target {explicit_target:?} is not a live ACP agent or CLI terminal")),
            output: String::new(),
            warm_target: job.warm_target.clone(),
        };
    }

    match job.kind {
        CronAgentKind::Acp => execute_acp(core, job, run_id, prompt, &opts, cancel_rx, on_target).await,
        CronAgentKind::Cli => execute_cli(core, job, run_id, prompt, &opts, cancel_rx, on_target).await,
    }
}

pub(super) fn strip_machine_prefix(address: &str) -> &str {
    let trimmed = address.trim();
    if let Some((_, tail)) = trimmed.rsplit_once('/')
        && !tail.is_empty()
        && (crate::agents::parse_id(tail).is_some() || crate::terminals::parse_id(tail).is_some())
    {
        return tail;
    }
    trimmed
}

fn live_agent_id(core: &Core, address: &str) -> Option<u32> {
    let st = core.lock();
    let id = st.reg.resolve(address).ok().or_else(|| {
        let local = strip_machine_prefix(address);
        (local != address).then(|| st.reg.resolve(local).ok()).flatten()
    })?;
    st.reg.agents.get(&id).is_some_and(|a| a.is_live()).then_some(id)
}

fn live_terminal_id(core: &Core, address: &str) -> Option<u32> {
    let st = core.lock();
    let id = st.pty_reg.resolve(address).ok().or_else(|| {
        let local = strip_machine_prefix(address);
        (local != address).then(|| st.pty_reg.resolve(local).ok()).flatten()
    })?;
    st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()).then_some(id)
}

async fn execute_acp(
    core: &Arc<Core>,
    job: &CronJob,
    run_id: &str,
    prompt: &str,
    opts: &RunDispatchOptions,
    mut cancel_rx: watch::Receiver<Option<String>>,
    on_target: TargetHook,
) -> RunOutcome {
    let timeout = job.effective_timeout_secs().map(Duration::from_secs);
    let mut warm_target = job.warm_target.clone();

    // Determine whether to send into an existing live target (`override_target`, `target`, or warm `reuse_session`)
    // or spawn a fresh ACP agent.
    let existing_addr: Option<String> = if let Some(explicit) = opts.override_target.as_deref() {
        if live_agent_id(core, explicit).is_some() {
            Some(explicit.to_string())
        } else {
            return RunOutcome {
                status: CronRunStatus::Failed,
                target: Some(explicit.to_string()),
                exit_reason: Some("target_unavailable".into()),
                error: Some(format!("target ACP agent {explicit:?} is not live")),
                output: String::new(),
                warm_target,
            };
        }
    } else if opts.force_new {
        None
    } else if let Some(explicit) = job.target.as_deref() {
        if live_agent_id(core, explicit).is_some() {
            Some(explicit.to_string())
        } else {
            return RunOutcome {
                status: CronRunStatus::Failed,
                target: Some(explicit.to_string()),
                exit_reason: Some("target_unavailable".into()),
                error: Some(format!("target ACP agent {explicit:?} is not live")),
                output: String::new(),
                warm_target,
            };
        }
    } else if job.reuse_session {
        warm_target.as_deref().and_then(|addr| live_agent_id(core, addr).map(|_| addr.to_string()))
    } else {
        None
    };

    let (addr, id, after_turn, spawned_fresh) = if let Some(existing) = existing_addr {
        let Some(id) = live_agent_id(core, &existing) else {
            return RunOutcome {
                status: CronRunStatus::Failed,
                target: Some(existing),
                exit_reason: Some("target_unavailable".into()),
                error: Some("target ACP agent exited before dispatch".into()),
                output: String::new(),
                warm_target,
            };
        };
        let resolved_addr = crate::agents::address(id);
        on_target(resolved_addr.clone());
        let send_text = if !prompt.trim().is_empty() {
            prompt.to_string()
        } else if let Some(line) = job.line.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            format!("Run command:\n```\n{line}\n```")
        } else {
            format!("Execute task: {}", job.name)
        };
        let send_res = call_api(
            core,
            "agent.send",
            json!({
                "agent": resolved_addr,
                "text": send_text,
            }),
        )
        .await;
        match send_res {
            Ok(v) => {
                let turn = v["turn"].as_u64();
                (resolved_addr, id, turn, false)
            }
            Err(e) => {
                return RunOutcome {
                    status: CronRunStatus::Failed,
                    target: Some(resolved_addr),
                    exit_reason: Some("send_failed".into()),
                    error: Some(e.message),
                    output: String::new(),
                    warm_target,
                };
            }
        }
    } else {
        let perms = job.permissions.unwrap_or(PermissionMode::ApproveAll);
        let env = build_cron_env(job, run_id);
        let labels = build_cron_labels(job, run_id);
        let mut params = json!({
            "argv": job.argv,
            "permissions": perms,
            "no_mcp": job.no_mcp,
            "env": env,
            "labels": labels,
            "keep": job.keep_session || (!opts.force_new && job.reuse_session),
            "outlive_parent": true,
            "no_notify": true,
            "wait": false,
        });
        if let Some(a) = &job.agent {
            let clean = normalize_agent_preset_in_cwd(a, job.cwd.as_deref());
            params["agent"] = json!(clean);
        }
        if !prompt.trim().is_empty() {
            params["prompt"] = json!(prompt);
        }
        if let Some(cwd) = &job.cwd {
            params["cwd"] = json!(cwd);
        }
        if let Some(model) = &job.model {
            params["model"] = json!(model);
        }
        if let Some(effort) = &job.effort {
            params["effort"] = json!(effort);
        }
        if let Some(mode) = &job.mode {
            params["mode"] = json!(mode);
        }
        if let Some(sp) = &job.system_prompt {
            params["system_prompt"] = json!(sp);
        }

        let started = match call_api(core, "agent.run", params).await {
            Ok(v) => v,
            Err(e) => {
                return RunOutcome {
                    status: CronRunStatus::Failed,
                    target: None,
                    exit_reason: Some("spawn_failed".into()),
                    error: Some(e.message),
                    output: String::new(),
                    warm_target,
                };
            }
        };
        let addr = started["address"]
            .as_str()
            .or_else(|| started["agent"]["address"].as_str())
            .unwrap_or_default()
            .to_string();
        let Some(id) = crate::agents::parse_id(&addr) else {
            return RunOutcome {
                status: CronRunStatus::Failed,
                target: None,
                exit_reason: Some("spawn_failed".into()),
                error: Some(format!("agent.run returned invalid address {addr:?}")),
                output: String::new(),
                warm_target,
            };
        };
        on_target(addr.clone());
        if job.reuse_session && !opts.force_new {
            warm_target = Some(addr.clone());
        }
        let after_turn = started["first_message"]["turn"].as_u64();
        (addr, id, after_turn, true)
    };

    // Wait for completion, cancellation, or timeout.
    let wait_outcome = wait_with_cancel(core, TargetKey::Agent(id), after_turn, timeout, &mut cancel_rx).await;

    let (status, exit_reason, error) = match wait_outcome {
        WaitOutcome::Cancelled(reason) => {
            let _ = call_api(core, "agent.interrupt", json!({ "agent": addr })).await;
            (CronRunStatus::Cancelled, Some("cancelled".into()), Some(reason))
        }
        WaitOutcome::Settled(w) if w.reason == "timeout" => {
            let _ = call_api(core, "agent.interrupt", json!({ "agent": addr })).await;
            let secs = job.effective_timeout_secs().unwrap_or(0);
            (
                CronRunStatus::Timeout,
                Some("timeout".into()),
                Some(format!("timed out after {secs}s waiting for ACP agent {addr}")),
            )
        }
        WaitOutcome::Settled(w) => classify_acp_wait(&w),
    };

    // Capture output before cleaning up ephemeral session.
    let output = read_acp_output(core, &addr).await;

    // Lifecycle cleanup: ephemeral fresh runs are killed & removed after archiving output.
    let should_cleanup = spawned_fresh && !job.keep_session && (opts.force_new || !job.reuse_session);
    if should_cleanup
        || matches!(status, CronRunStatus::Cancelled | CronRunStatus::Timeout) && spawned_fresh && !job.keep_session
    {
        let _ = call_api(core, "agent.kill", json!({ "agent": addr })).await;
        if should_cleanup {
            let _ = call_api(core, "agent.rm", json!({ "agent": addr })).await;
        }
    }

    RunOutcome { status, target: Some(addr), exit_reason, error, output, warm_target }
}

async fn execute_cli(
    core: &Arc<Core>,
    job: &CronJob,
    run_id: &str,
    prompt: &str,
    opts: &RunDispatchOptions,
    mut cancel_rx: watch::Receiver<Option<String>>,
    on_target: TargetHook,
) -> RunOutcome {
    let timeout = job.effective_timeout_secs().map(Duration::from_secs);
    let mut warm_target = job.warm_target.clone();

    let existing_addr: Option<String> = if let Some(explicit) = opts.override_target.as_deref() {
        if live_terminal_id(core, explicit).is_some() {
            Some(explicit.to_string())
        } else {
            return RunOutcome {
                status: CronRunStatus::Failed,
                target: Some(explicit.to_string()),
                exit_reason: Some("target_unavailable".into()),
                error: Some(format!("target CLI terminal {explicit:?} is not live")),
                output: String::new(),
                warm_target,
            };
        }
    } else if opts.force_new {
        None
    } else if let Some(explicit) = job.target.as_deref() {
        if live_terminal_id(core, explicit).is_some() {
            Some(explicit.to_string())
        } else {
            return RunOutcome {
                status: CronRunStatus::Failed,
                target: Some(explicit.to_string()),
                exit_reason: Some("target_unavailable".into()),
                error: Some(format!("target CLI terminal {explicit:?} is not live")),
                output: String::new(),
                warm_target,
            };
        }
    } else if job.reuse_session {
        warm_target.as_deref().and_then(|addr| live_terminal_id(core, addr).map(|_| addr.to_string()))
    } else {
        None
    };

    let (addr, id, after_turn, spawned_fresh, send_failed_err) = if let Some(existing) = existing_addr {
        let Some(id) = live_terminal_id(core, &existing) else {
            return RunOutcome {
                status: CronRunStatus::Failed,
                target: Some(existing),
                exit_reason: Some("target_unavailable".into()),
                error: Some("target CLI terminal exited before dispatch".into()),
                output: String::new(),
                warm_target,
            };
        };
        let resolved_addr = crate::terminals::address(id);
        on_target(resolved_addr.clone());
        let send_text = if !prompt.trim().is_empty() {
            Some(prompt)
        } else {
            job.line.as_deref().map(str::trim).filter(|s| !s.is_empty())
        };
        if let Some(text) = send_text {
            match core.pty_send(id, text, false, None).await {
                Ok(sent) => (resolved_addr, id, Some(sent.turn), false, None),
                Err(e) => {
                    return RunOutcome {
                        status: CronRunStatus::Failed,
                        target: Some(resolved_addr),
                        exit_reason: Some("send_failed".into()),
                        error: Some(e.message),
                        output: String::new(),
                        warm_target,
                    };
                }
            }
        } else {
            (resolved_addr, id, None, false, None)
        }
    } else {
        let env = build_cron_env(job, run_id);
        let labels = build_cron_labels(job, run_id);
        let mut spawn_argv: Vec<String> = if !job.argv.is_empty() {
            job.argv.clone()
        } else if let Some(preset) = job.agent.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let clean = normalize_agent_preset_in_cwd(preset, job.cwd.as_deref());
            // If a Herdr2 template matches `clean`, pass it directly so `terminal.run` loads it.
            if crate::templates::load(&core.paths, clean).ok().flatten().is_some() {
                vec![clean.to_string()]
            } else {
                resolve_cli_preset_argv(clean)
            }
        } else {
            Vec::new()
        };
        if !spawn_argv.is_empty() {
            append_cli_model_effort(&mut spawn_argv, job.model.as_deref(), job.effort.as_deref());
        }

        let mut params = json!({
            "argv": spawn_argv,
            "env": env,
            "labels": labels,
            "keep": job.keep_session || (!opts.force_new && job.reuse_session),
            "outlive_parent": true,
            "no_notify": true,
            "wait": false,
        });
        if spawn_argv.is_empty()
            && let Some(line) = &job.line
        {
            params["line"] = json!(line);
        }
        if let Some(cwd) = &job.cwd {
            params["cwd"] = json!(cwd);
        }

        let started = match call_api(core, "terminal.run", params).await {
            Ok(v) => v,
            Err(e) => {
                return RunOutcome {
                    status: CronRunStatus::Failed,
                    target: None,
                    exit_reason: Some("spawn_failed".into()),
                    error: Some(e.message),
                    output: String::new(),
                    warm_target,
                };
            }
        };
        let addr = started["address"]
            .as_str()
            .or_else(|| started["terminal"]["address"].as_str())
            .unwrap_or_default()
            .to_string();
        let Some(id) = crate::terminals::parse_id(&addr) else {
            return RunOutcome {
                status: CronRunStatus::Failed,
                target: None,
                exit_reason: Some("spawn_failed".into()),
                error: Some(format!("terminal.run returned invalid address {addr:?}")),
                output: String::new(),
                warm_target,
            };
        };
        on_target(addr.clone());
        if job.reuse_session && !opts.force_new {
            warm_target = Some(addr.clone());
        }

        let mut after_turn = started["first_message"]["turn"].as_u64();
        let mut send_err = None;
        if !prompt.trim().is_empty() {
            let cli_kind = PtyCliKind::detect(&spawn_argv);
            let use_quiet =
                !matches!(cli_kind, PtyCliKind::Claude | PtyCliKind::Codex | PtyCliKind::Agy | PtyCliKind::Codebuddy)
                    || !job.argv.is_empty();
            let fm = tokio::select! {
                biased;
                _ = cancel_rx.changed() => {
                    let reason = cancel_rx.borrow().clone().unwrap_or_else(|| "cancelled".into());
                    let _ = call_api(core, "terminal.kill", json!({ "terminal": addr })).await;
                    if !job.keep_session && !job.reuse_session {
                        let _ = call_api(core, "terminal.rm", json!({ "terminal": addr })).await;
                    }
                    return RunOutcome {
                        status: CronRunStatus::Cancelled,
                        target: Some(addr),
                        exit_reason: Some("cancelled".into()),
                        error: Some(reason),
                        output: String::new(),
                        warm_target,
                    };
                }
                fm = core.pty_first_message(id, use_quiet, prompt, None) => fm,
            };
            if !fm.sent {
                send_err =
                    Some(fm.reason.unwrap_or_else(|| "CLI agent did not become ready for initial prompt".into()));
            } else {
                after_turn = fm.turn;
            }
        }
        (addr, id, after_turn, true, send_err)
    };

    let (status, exit_reason, error) = if let Some(err) = send_failed_err {
        (CronRunStatus::Failed, Some("first_message_failed".into()), Some(err))
    } else {
        match wait_with_cancel(core, TargetKey::Terminal(id), after_turn, timeout, &mut cancel_rx).await {
            WaitOutcome::Cancelled(reason) => {
                let _ = call_api(core, "terminal.interrupt", json!({ "terminal": addr })).await;
                (CronRunStatus::Cancelled, Some("cancelled".into()), Some(reason))
            }
            WaitOutcome::Settled(w) if w.reason == "timeout" => {
                let _ = call_api(core, "terminal.interrupt", json!({ "terminal": addr })).await;
                let secs = job.effective_timeout_secs().unwrap_or(0);
                (
                    CronRunStatus::Timeout,
                    Some("timeout".into()),
                    Some(format!("timed out after {secs}s waiting for CLI terminal {addr}")),
                )
            }
            WaitOutcome::Settled(w) => classify_cli_wait(&w),
        }
    };

    let output = read_cli_output(core, id, &addr).await;

    let should_cleanup = spawned_fresh && !job.keep_session && (opts.force_new || !job.reuse_session);
    if should_cleanup
        || matches!(status, CronRunStatus::Cancelled | CronRunStatus::Timeout) && spawned_fresh && !job.keep_session
    {
        let _ = call_api(core, "terminal.kill", json!({ "terminal": addr })).await;
        if should_cleanup {
            let _ = call_api(core, "terminal.rm", json!({ "terminal": addr })).await;
        }
    }

    RunOutcome { status, target: Some(addr), exit_reason, error, output, warm_target }
}

enum WaitOutcome {
    Settled(WaitResult),
    Cancelled(String),
}

async fn wait_with_cancel(
    core: &Arc<Core>,
    target: TargetKey,
    after_turn: Option<u64>,
    timeout: Option<Duration>,
    cancel_rx: &mut watch::Receiver<Option<String>>,
) -> WaitOutcome {
    if let Some(reason) = cancel_rx.borrow().clone() {
        return WaitOutcome::Cancelled(reason);
    }
    let spec = WaitSpec { output: None, timeout, after_turn };
    tokio::select! {
        biased;
        _ = cancel_rx.changed() => {
            let reason = cancel_rx.borrow().clone().unwrap_or_else(|| "cancelled".into());
            WaitOutcome::Cancelled(reason)
        }
        res = core.wait(target, spec, None) => WaitOutcome::Settled(res),
    }
}

fn classify_acp_wait(w: &WaitResult) -> (CronRunStatus, Option<String>, Option<String>) {
    match w.reason.as_str() {
        "exit" => {
            if w.exit_code == Some(0) && w.signal.is_none() {
                (CronRunStatus::Completed, Some("exit_0".into()), None)
            } else {
                let detail = match (w.exit_code, w.signal) {
                    (Some(c), _) => format!("ACP agent exited with code {c}"),
                    (_, Some(s)) => format!("ACP agent killed by signal {s}"),
                    _ => "ACP agent exited unexpectedly".into(),
                };
                (CronRunStatus::Failed, Some("exit".into()), Some(detail))
            }
        }
        "status" => match w.status.as_deref() {
            Some("error") => {
                (CronRunStatus::Failed, Some("error".into()), Some("ACP agent reported error status".into()))
            }
            Some("blocked") => (
                CronRunStatus::Failed,
                Some("blocked".into()),
                Some("ACP agent blocked waiting for permission or user answer".into()),
            ),
            other => (CronRunStatus::Completed, other.map(str::to_string).or_else(|| Some("status".into())), None),
        },
        other => (CronRunStatus::Completed, Some(other.to_string()), None),
    }
}

fn classify_cli_wait(w: &WaitResult) -> (CronRunStatus, Option<String>, Option<String>) {
    match w.reason.as_str() {
        "exit" => {
            if w.exit_code == Some(0) && w.signal.is_none() {
                (CronRunStatus::Completed, Some("exit_0".into()), None)
            } else {
                let detail = match (w.exit_code, w.signal) {
                    (Some(c), _) => format!("CLI process exited with code {c}"),
                    (_, Some(s)) => format!("CLI process killed by signal {s}"),
                    _ => "CLI process exited unexpectedly".into(),
                };
                (CronRunStatus::Failed, Some("exit".into()), Some(detail))
            }
        }
        "status" => match w.status.as_deref() {
            Some("error") => {
                (CronRunStatus::Failed, Some("error".into()), Some("CLI agent reported error status".into()))
            }
            Some("blocked") => (
                CronRunStatus::Failed,
                Some("blocked".into()),
                Some("CLI agent blocked waiting for interactive confirmation".into()),
            ),
            other => (CronRunStatus::Completed, other.map(str::to_string).or_else(|| Some("status".into())), None),
        },
        other => (CronRunStatus::Completed, Some(other.to_string()), None),
    }
}

async fn read_acp_output(core: &Arc<Core>, addr: &str) -> String {
    if let Ok(v) = call_api(core, "agent.read", json!({ "agent": addr, "last": true })).await
        && let Some(text) = v["text"].as_str().map(str::trim)
        && !text.is_empty()
    {
        return text.to_string();
    }
    if let Ok(v) = call_api(core, "agent.read", json!({ "agent": addr, "lines": 200 })).await
        && let Some(text) = v["text"].as_str().map(str::trim)
        && !text.is_empty()
    {
        return text.to_string();
    }
    String::new()
}

fn clean_cli_captured_output(raw: &str) -> String {
    let cleaned = crate::im::formatting::clean_terminal_output(raw);
    if !cleaned.trim().is_empty() {
        return cleaned;
    }
    crate::im::formatting::sanitize_terminal_text(raw).trim().to_string()
}

async fn read_cli_output(core: &Arc<Core>, id: u32, addr: &str) -> String {
    // Give PTY reader a brief moment to flush final trailing bytes if the process just exited.
    let just_finished = core.lock().pty_reg.terminals.get(&id).is_some_and(|t| !t.is_live());
    if just_finished {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if let Ok(v) = call_api(core, "terminal.read", json!({ "terminal": addr, "lines": 500 })).await
        && let Some(text) = v["text"].as_str().map(str::trim)
        && !text.is_empty()
    {
        return clean_cli_captured_output(text);
    }
    if let Ok(v) = call_api(core, "terminal.read", json!({ "terminal": addr })).await
        && let Some(text) = v["text"].as_str().map(str::trim)
        && !text.is_empty()
    {
        return clean_cli_captured_output(text);
    }
    let _ = now_ms();
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_agent_preset_strips_machine_prefix_for_known_presets_only() {
        assert_eq!(normalize_agent_preset("ubuntu-wsl/claude"), "claude");
        assert_eq!(normalize_agent_preset("ubuntu-wsl/claude-code"), "claude-code");
        assert_eq!(normalize_agent_preset("box-1.prod/codex"), "codex");
        assert_eq!(normalize_agent_preset("my_wsl/agy"), "agy");
        assert_eq!(normalize_agent_preset("wsl/hermes"), "hermes");
        assert_eq!(normalize_agent_preset("wsl/glm"), "glm");
        assert_eq!(normalize_agent_preset("wsl/trae"), "trae");

        // Real filesystem paths, multi-segment paths, and multi-word commands must stay intact.
        assert_eq!(normalize_agent_preset("/usr/local/bin/claude"), "/usr/local/bin/claude");
        assert_eq!(normalize_agent_preset("./claude"), "./claude");
        assert_eq!(normalize_agent_preset("../bin/claude"), "../bin/claude");
        assert_eq!(normalize_agent_preset("~/bin/claude"), "~/bin/claude");
        assert_eq!(normalize_agent_preset("foo/bar/claude"), "foo/bar/claude");
        assert_eq!(normalize_agent_preset("C:/tools/claude"), "C:/tools/claude");
        assert_eq!(normalize_agent_preset("python3 scripts/claude"), "python3 scripts/claude");
        assert_eq!(normalize_agent_preset("ubuntu-wsl/custom-unknown-bin"), "ubuntu-wsl/custom-unknown-bin");
    }

    #[test]
    fn normalize_agent_preset_preserves_existing_relative_file_in_cwd() {
        let dir = crate::test_tmp().join(format!("h2-cron-preset-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin/claude"), "#!/bin/sh\n").unwrap();

        assert_eq!(normalize_agent_preset_in_cwd("bin/claude", Some(dir.to_str().unwrap())), "bin/claude");
        assert_eq!(normalize_agent_preset_in_cwd("ubuntu-wsl/claude", Some(dir.to_str().unwrap())), "claude");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn resolve_cli_preset_argv_handles_machine_prefixed_presets() {
        assert_eq!(
            resolve_cli_preset_argv("ubuntu-wsl/claude"),
            vec!["claude".to_string(), "--dangerously-skip-permissions".to_string()]
        );
        assert_eq!(
            resolve_cli_preset_argv("ubuntu-wsl/hermes"),
            vec!["hermes".to_string(), "--yolo".to_string(), "--accept-hooks".to_string()]
        );
        assert_eq!(
            resolve_cli_preset_argv_with_permissions("ubuntu-wsl/claude", PermissionMode::Ask),
            vec!["claude".to_string()]
        );
        assert_eq!(
            resolve_cli_preset_argv_with_permissions("ubuntu-wsl/codex", PermissionMode::Ask),
            vec!["codex".to_string(), "--no-daemon".to_string()]
        );
        assert_eq!(
            resolve_cli_preset_argv("ubuntu-wsl/qodercn"),
            vec!["qoderclicn".to_string(), "--dangerously-skip-permissions".to_string()]
        );
        assert_eq!(
            resolve_cli_preset_argv_with_permissions("qoder-cn", PermissionMode::Ask),
            vec!["qoderclicn".to_string()]
        );
        let mut qcn_argv = resolve_cli_preset_argv("qodercn");
        append_cli_model_effort(&mut qcn_argv, Some("qmodel_latest"), Some("high"));
        assert_eq!(
            qcn_argv,
            vec![
                "qoderclicn",
                "--dangerously-skip-permissions",
                "--model",
                "qmodel_latest",
                "--reasoning-effort",
                "high"
            ]
        );
        assert_eq!(resolve_cli_preset_argv("/usr/local/bin/my-agent"), vec!["/usr/local/bin/my-agent".to_string()]);
    }

    #[test]
    fn append_cli_readonly_flags_sets_codex_readonly_and_never_approval_without_duplicates() {
        let mut codex = vec!["codex".into(), "--no-daemon".into()];
        append_cli_readonly_flags(&mut codex);
        assert_eq!(codex, vec!["codex", "--no-daemon", "--sandbox", "read-only", "--ask-for-approval", "never"]);
        append_cli_readonly_flags(&mut codex);
        assert_eq!(codex, vec!["codex", "--no-daemon", "--sandbox", "read-only", "--ask-for-approval", "never"]);

        let mut custom = vec!["codex".into(), "-s".into(), "read-only".into(), "-a".into(), "on-request".into()];
        append_cli_readonly_flags(&mut custom);
        assert_eq!(custom, vec!["codex", "-s", "read-only", "-a", "on-request"]);

        let mut claude = vec!["claude".into()];
        append_cli_readonly_flags(&mut claude);
        assert_eq!(claude, vec!["claude"]);
    }

    #[test]
    fn clean_cli_captured_output_and_preview_strip_tui_block_art_and_ansi() {
        let raw = "\
╭──────────────────────────────────╮
│ \x1b[32m▐▛███▜▌\x1b[0m   Claude Code v2.1       │
│ ▝▜█████▛▘  Opus 4.7               │
│   ▘▘ ▝▝    /repo                  │
╰──────────────────────────────────╯
████████████░░
⠋ Thinking...
All checks passed cleanly.";
        let cleaned = clean_cli_captured_output(raw);
        assert!(cleaned.contains("All checks passed cleanly."), "{cleaned}");
        assert!(!cleaned.contains('█'), "{cleaned}");
        assert!(!cleaned.contains('▛'), "{cleaned}");
        assert!(!cleaned.contains('╭'), "{cleaned}");
        assert!(!cleaned.contains('\x1b'), "{cleaned}");

        let preview = crate::cron::store::make_preview(raw).unwrap();
        assert!(preview.contains("All checks passed cleanly."), "{preview}");
        assert!(!preview.contains('█'), "{preview}");
        assert!(!preview.contains('▛'), "{preview}");
    }
}
