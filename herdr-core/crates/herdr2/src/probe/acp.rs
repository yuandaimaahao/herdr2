//! Headless ACP agent probing: discover installed binaries, perform ACP handshakes,
//! and collect available models, efforts, and context options.

use super::cli::{
    default_efforts, format_probe_acp_error, merge_model_lists, probe_cli_models, probe_cli_version, push_unique,
    sanitize_probe_error,
};
use super::local::discover_local_catalog;
use super::models::{is_noise_model_id, sanitize_agent_models};
use super::{ProbeSnapshot, ProbedAgent, now_iso};
use crate::acp::presets::{BUILTIN_PRESETS, resolve_acp_command_in_env, resolve_non_shim_binary_in_path};
use crate::acp::{SpawnSpec, spawn_session};
use crate::runtime::Core;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const ACP_PROBE_CONCURRENCY: usize = 4;
const ACP_PROBE_RETRY_CONCURRENCY: usize = 2;
const ACP_PROBE_TIMEOUT: Duration = Duration::from_secs(45);
const ACP_PROBE_RETRY_TIMEOUT: Duration = Duration::from_secs(45);
const ACP_PROBE_RETRY_BACKOFF: Duration = Duration::from_secs(1);
const ACP_PROBE_TOTAL_BUDGET: Duration = Duration::from_secs(135);
const ACP_PROBE_MAX_RETRY_AGENTS: usize = 3;

#[derive(Clone, Copy, Debug)]
pub(super) struct ProbePolicy {
    pub(super) concurrency: usize,
    pub(super) retry_concurrency: usize,
    pub(super) initial_timeout: Duration,
    pub(super) retry_timeout: Duration,
    pub(super) retry_backoff: Duration,
    pub(super) total_budget: Duration,
    pub(super) max_retry_agents: usize,
}

impl Default for ProbePolicy {
    fn default() -> Self {
        Self {
            concurrency: ACP_PROBE_CONCURRENCY,
            retry_concurrency: ACP_PROBE_RETRY_CONCURRENCY,
            initial_timeout: ACP_PROBE_TIMEOUT,
            retry_timeout: ACP_PROBE_RETRY_TIMEOUT,
            retry_backoff: ACP_PROBE_RETRY_BACKOFF,
            total_budget: ACP_PROBE_TOTAL_BUDGET,
            max_retry_agents: ACP_PROBE_MAX_RETRY_AGENTS,
        }
    }
}

pub(super) struct AcpProbeTarget {
    pub(super) id: String,
    pub(super) argv: Vec<String>,
    pub(super) exe_path: String,
    pub(super) env: BTreeMap<String, String>,
    pub(super) cwd: String,
}

struct TimedOutAttempt {
    target: AcpProbeTarget,
    detail: Option<String>,
    timeout: Duration,
}

enum ProbeAttemptOutcome {
    Done(ProbedAgent),
    TimedOut(TimedOutAttempt),
}

pub(super) fn env_ignore_case<'a>(env: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    env.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str()).filter(|s| !s.is_empty())
}

pub(super) fn is_unc_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    raw.starts_with(r"\\") || raw.starts_with("//")
}

/// Picks a stable, local, non-UNC working directory for headless ACP/CLI agent probing.
/// Inheriting `herdr2 serve`'s arbitrary `current_dir()` breaks Windows `.CMD` shims and
/// ACP adapters (e.g. `claude-agent-acp`) whenever the daemon started inside a WSL UNC share
/// (`\\wsl.localhost\...`), a read-only system directory, or a removed folder.
pub(super) fn probe_working_dir(env: &BTreeMap<String, String>) -> String {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let home_keys: &[&str] = if cfg!(windows) { &["USERPROFILE", "HOME"] } else { &["HOME", "USERPROFILE"] };
    for key in home_keys {
        if let Some(val) = env_ignore_case(env, key) {
            candidates.push(PathBuf::from(val.trim()));
        }
        if let Ok(val) = std::env::var(key)
            && !val.trim().is_empty()
        {
            candidates.push(PathBuf::from(val.trim()));
        }
    }
    candidates.push(std::env::temp_dir());
    if let Ok(cur) = std::env::current_dir() {
        candidates.push(cur);
    }
    for cand in candidates {
        if !cand.as_os_str().is_empty() && !is_unc_path(&cand) && cand.is_dir() {
            return cand.display().to_string();
        }
    }
    std::env::temp_dir().display().to_string()
}

fn collect_probe_targets(core: &Core) -> Vec<(String, Vec<String>)> {
    let settings = core.settings();
    let mut seen_cmds: BTreeSet<Vec<String>> = BTreeSet::new();
    let mut targets: Vec<(String, Vec<String>)> = Vec::new();

    // Canonical display names avoid duplicate aliases (e.g. `agy` vs `antigravity`, `cursor` vs `cursor-agent`, `qodercn` vs `qoder-cn`, `codebuddy` vs `codebuddy-code`/`cbc`).
    for (name, cmd) in BUILTIN_PRESETS {
        if matches!(*name, "antigravity" | "cursor-agent" | "qoder-cn" | "codebuddy-code" | "cbc") {
            continue;
        }
        let argv: Vec<String> = cmd.iter().map(|s| (*s).to_string()).collect();
        if !settings.agents.contains_key(*name) && seen_cmds.insert(argv.clone()) {
            targets.push(((*name).to_string(), argv));
        }
    }
    for (name, cmd) in &settings.agents {
        if !cmd.is_empty() {
            seen_cmds.insert(cmd.clone());
            targets.push((name.clone(), cmd.clone()));
        }
    }
    targets.sort_by(|a, b| a.0.cmp(&b.0));
    targets
}

/// Resolves an ACP agent command for probing, skipping adapters whose required companion CLI
/// is missing from `PATH` (for example `pi-acp` installed without the `pi` CLI binary).
pub(super) fn resolve_probe_command(
    id: &str,
    argv: &[String],
    env: &BTreeMap<String, String>,
) -> Option<(PathBuf, Vec<String>)> {
    let first = argv.first()?;
    if let Some(spec) = crate::acp::adapters::lookup_spec_for_preset_or_program(Some(id), first)
        && spec.requires_companion_cli
        && let Some(companion) = spec.companion_cli
    {
        let path_override = env_ignore_case(env, "PATH");
        let pathext_override = env_ignore_case(env, "PATHEXT");
        resolve_non_shim_binary_in_path(companion, path_override, pathext_override)?;
    }
    resolve_acp_command_in_env(Some(id), argv, env)
}

/// Fast (<2ms) stat-only refresh of `installed`/`path`/`command` flags against the current environment
/// so newly installed agents never remain stuck as "missing" in a cached probe snapshot.
/// Returns `true` if `snap` was modified.
pub async fn refresh_installed_status(core: &Core, snap: &mut ProbeSnapshot) -> bool {
    let targets = collect_probe_targets(core);
    let base_env = crate::platform::program_env().await;
    let mut changed = false;

    let target_ids: BTreeSet<String> = targets.iter().map(|(id, _)| id.clone()).collect();
    let before_len = snap.agents.len();
    snap.agents.retain(|a| target_ids.contains(&a.id));
    if snap.agents.len() != before_len {
        changed = true;
    }

    for (id, base_argv) in targets {
        let resolved = resolve_probe_command(&id, &base_argv, &base_env);
        let now_installed = resolved.is_some();
        let (now_path, now_cmd) = match resolved {
            Some((p, cmd)) => (Some(p.display().to_string()), cmd),
            None => (None, base_argv),
        };
        if let Some(existing) = snap.agents.iter_mut().find(|a| a.id == id) {
            let was_installed = existing.installed;
            if existing.installed != now_installed || existing.path != now_path || existing.command != now_cmd {
                existing.installed = now_installed;
                existing.path = now_path;
                existing.command = now_cmd;
                changed = true;
            }
            if !was_installed && now_installed {
                existing.error = None;
                if snap.full_probe {
                    snap.full_probe = false;
                    changed = true;
                }
            } else if was_installed && !now_installed && (existing.error.is_some() || !existing.models.is_empty()) {
                existing.error = None;
                existing.models.clear();
                changed = true;
            }
            if now_installed {
                let cleaned_noise = sanitize_agent_models(&id, &mut existing.models, &mut existing.default_model);
                if cleaned_noise {
                    changed = true;
                    if matches!(id.as_str(), "cursor" | "cursor-agent" | "grok") && snap.full_probe {
                        snap.full_probe = false;
                    }
                }
                let local = discover_local_catalog(&id, true, &base_env, existing.path.as_deref());
                let before_models = existing.models.len();
                for m in local.models {
                    if !is_noise_model_id(&id, &m) {
                        push_unique(&mut existing.models, &m);
                    }
                }
                if existing.models.len() != before_models {
                    changed = true;
                }
                if existing.default_model.as_deref().is_none_or(|s| s.trim().is_empty())
                    && let Some(dm) = local.default_model
                {
                    existing.default_model = Some(dm);
                    changed = true;
                }
                for (k, v) in local.model_efforts {
                    if let std::collections::btree_map::Entry::Vacant(entry) = existing.model_efforts.entry(k) {
                        entry.insert(v);
                        changed = true;
                    }
                }
                if matches!(id.as_str(), "cursor" | "cursor-agent" | "grok")
                    && existing.error.is_none()
                    && existing.models.is_empty()
                    && snap.full_probe
                {
                    snap.full_probe = false;
                    changed = true;
                }
            }
        } else {
            let local = discover_local_catalog(&id, now_installed, &base_env, now_path.as_deref());
            snap.agents.push(ProbedAgent {
                id,
                command: now_cmd,
                installed: now_installed,
                path: now_path,
                agent_info: None,
                models: local.models,
                default_model: local.default_model,
                efforts: default_efforts(),
                default_effort: Some("medium".into()),
                model_contexts: BTreeMap::new(),
                model_efforts: local.model_efforts,
                error: None,
            });
            if now_installed && snap.full_probe {
                snap.full_probe = false;
            }
            changed = true;
        }
    }

    if changed {
        snap.agents.sort_by(|a, b| b.installed.cmp(&a.installed).then_with(|| a.id.cmp(&b.id)));
    }
    changed
}

/// Probes installed ACP agents (and custom `[agents]` entries in `config.toml`) to extract
/// live model and reasoning-effort options for Settings and agent pickers.
pub async fn probe_agents(core: &Core, skip_acp_handshake: bool) -> ProbeSnapshot {
    let targets = collect_probe_targets(core);
    let base_env = crate::platform::program_env().await;
    let cwd = probe_working_dir(&base_env);

    let probe_scope = crate::sweep::token();
    let mut quick_handles = Vec::new();
    let mut acp_targets = Vec::new();
    for (id, argv) in targets {
        let resolved = resolve_probe_command(&id, &argv, &base_env);
        let mut env = base_env.clone();
        if resolved.is_none() || skip_acp_handshake {
            let installed = resolved.is_some();
            let (exe_path, effective_argv) = match resolved {
                Some((p, cmd)) => (Some(p), cmd),
                None => (None, argv),
            };
            quick_handles.push(tokio::spawn(async move {
                let path_str = exe_path.map(|p| p.display().to_string());
                let local = discover_local_catalog(&id, installed, &env, path_str.as_deref());
                ProbedAgent {
                    id,
                    command: effective_argv,
                    installed,
                    path: path_str,
                    agent_info: None,
                    models: local.models,
                    default_model: local.default_model,
                    efforts: default_efforts(),
                    default_effort: Some("medium".into()),
                    model_contexts: BTreeMap::new(),
                    model_efforts: local.model_efforts,
                    error: None,
                }
            }));
            continue;
        }
        let (exe_path, effective_argv) = resolved.unwrap();
        env.insert(crate::sweep::VAR.into(), probe_scope.clone());
        acp_targets.push(AcpProbeTarget {
            id,
            argv: effective_argv,
            exe_path: exe_path.display().to_string(),
            env,
            cwd: cwd.clone(),
        });
    }

    let mut agents = probe_acp_targets_with_policy(acp_targets, ProbePolicy::default()).await;
    for h in quick_handles {
        if let Ok(item) = h.await {
            agents.push(item);
        }
    }
    if !skip_acp_handshake {
        let _ = tokio::task::spawn_blocking(move || crate::sweep::sweep(&[probe_scope])).await;
    }
    agents.sort_by(|a, b| b.installed.cmp(&a.installed).then_with(|| a.id.cmp(&b.id)));
    ProbeSnapshot { probed_at: now_iso(), full_probe: !skip_acp_handshake, agents }
}

/// Runs ACP probes in two phases:
/// 1) Bounded concurrent wave (`policy.concurrency`, default 4) where each agent runs its ACP
///    handshake before any CLI model probe (preventing self-contention on compile caches/state).
/// 2) If only a small number of agents timed out (likely cold-start or transient network contention)
///    and total budget permits, retries those timed-out agents once at lower concurrency
///    (`policy.retry_concurrency`, default 2) after Phase 1 agents have exited.
pub(super) async fn probe_acp_targets_with_policy(
    targets: Vec<AcpProbeTarget>,
    policy: ProbePolicy,
) -> Vec<ProbedAgent> {
    if targets.is_empty() {
        return Vec::new();
    }
    let started = Instant::now();
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(policy.concurrency.max(1)));
    let mut handles = Vec::with_capacity(targets.len());
    for target in targets {
        let permit_sem = sem.clone();
        handles.push(tokio::spawn(async move {
            let _permit = permit_sem.acquire_owned().await;
            probe_one_acp_attempt(target, policy.initial_timeout).await
        }));
    }

    let mut agents = Vec::with_capacity(handles.len());
    let mut timed_out = Vec::new();
    for h in handles {
        match h.await {
            Ok(ProbeAttemptOutcome::Done(agent)) => agents.push(agent),
            Ok(ProbeAttemptOutcome::TimedOut(attempt)) => timed_out.push(attempt),
            Err(_) => {}
        }
    }

    if timed_out.is_empty() {
        return agents;
    }

    let can_retry = timed_out.len() <= policy.max_retry_agents
        && started.elapsed().saturating_add(policy.retry_backoff).saturating_add(policy.retry_timeout)
            <= policy.total_budget;

    if can_retry {
        if !policy.retry_backoff.is_zero() {
            tokio::time::sleep(policy.retry_backoff).await;
        }
        let retry_sem = std::sync::Arc::new(tokio::sync::Semaphore::new(policy.retry_concurrency.max(1)));
        let mut retry_handles = Vec::with_capacity(timed_out.len());
        for attempt in timed_out {
            let permit_sem = retry_sem.clone();
            retry_handles.push(tokio::spawn(async move {
                let _permit = permit_sem.acquire_owned().await;
                match probe_one_acp_attempt(attempt.target, policy.retry_timeout).await {
                    ProbeAttemptOutcome::Done(agent) => agent,
                    ProbeAttemptOutcome::TimedOut(final_attempt) => finalize_timed_out_probe(final_attempt, true).await,
                }
            }));
        }
        for h in retry_handles {
            if let Ok(agent) = h.await {
                agents.push(agent);
            }
        }
    } else {
        for attempt in timed_out {
            agents.push(finalize_timed_out_probe(attempt, false).await);
        }
    }

    agents
}

fn is_handshake_timeout_error(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("timed out waiting for acp response")
}

fn format_timeout_error(timeout: Duration, retried: bool, acp_detail: Option<&str>, cli_error: Option<&str>) -> String {
    let secs = timeout.as_secs();
    let header = if retried {
        format!("ACP probe timed out after {secs}s (retried once)")
    } else {
        format!("ACP probe timed out after {secs}s")
    };
    let mut parts = vec![header];
    if let Some(detail) = acp_detail.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(detail.to_string());
    }
    if let Some(cli_err) = cli_error.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("CLI fallback error: {cli_err}"));
    }
    sanitize_probe_error(&parts.join("\n"))
}

async fn finalize_timed_out_probe(attempt: TimedOutAttempt, retried: bool) -> ProbedAgent {
    let AcpProbeTarget { id, argv, exe_path, env, cwd } = attempt.target;
    let local = discover_local_catalog(&id, true, &env, Some(&exe_path));
    let cli_probe = probe_cli_models(&id, &env, &cwd).await;
    let err_msg = format_timeout_error(attempt.timeout, retried, attempt.detail.as_deref(), cli_probe.error.as_deref());
    let mut models = merge_model_lists(&[cli_probe.models, local.models]);
    let mut default_model = local.default_model.or_else(|| models.first().cloned());
    sanitize_agent_models(&id, &mut models, &mut default_model);
    let mut model_efforts = local.model_efforts;
    for (k, v) in infer_model_efforts_from_variants(&models) {
        model_efforts.entry(k).or_insert(v);
    }
    ProbedAgent {
        id,
        command: argv,
        installed: true,
        path: Some(exe_path),
        agent_info: None,
        models,
        default_model,
        efforts: default_efforts(),
        default_effort: Some("medium".into()),
        model_contexts: BTreeMap::new(),
        model_efforts,
        error: Some(err_msg),
    }
}

#[cfg(test)]
pub(super) async fn probe_one_acp(
    id: String,
    argv: Vec<String>,
    exe_path: String,
    env: BTreeMap<String, String>,
    cwd: String,
) -> ProbedAgent {
    let target = AcpProbeTarget { id, argv, exe_path, env, cwd };
    match probe_one_acp_attempt(target, ACP_PROBE_TIMEOUT).await {
        ProbeAttemptOutcome::Done(agent) => agent,
        ProbeAttemptOutcome::TimedOut(attempt) => finalize_timed_out_probe(attempt, false).await,
    }
}

async fn probe_one_acp_attempt(target: AcpProbeTarget, timeout: Duration) -> ProbeAttemptOutcome {
    let AcpProbeTarget { id, argv, exe_path, env, cwd } = target;
    let local = discover_local_catalog(&id, true, &env, Some(&exe_path));
    let (local_models, local_default, local_model_efforts) = (local.models, local.default_model, local.model_efforts);
    if matches!(id.as_str(), "agy" | "antigravity") {
        // `agy acp` takes ~29s to boot CCPA + MCP servers on session/new; `agy models` returns the live catalog in ~5s.
        let (cli_probe, cli_ver) =
            tokio::join!(probe_cli_models(&id, &env, &cwd), probe_cli_version(&exe_path, &env, &cwd));
        let (agent_info, ver_err) = match cli_ver {
            Ok(ver) => (ver.map(|v| format!("Antigravity CLI {v}")), None),
            Err(err) => (None, Some(err)),
        };
        let error = cli_probe.error.or(ver_err);
        let models = merge_model_lists(&[cli_probe.models, local_models]);
        let model_efforts = infer_model_efforts_from_variants(&models);
        let default_model = local_default.or_else(|| models.first().cloned());
        return ProbeAttemptOutcome::Done(ProbedAgent {
            id,
            command: argv,
            installed: true,
            path: Some(exe_path),
            agent_info,
            models,
            default_model,
            efforts: default_efforts(),
            default_effort: Some("medium".into()),
            model_contexts: BTreeMap::new(),
            model_efforts,
            error,
        });
    }

    let spec = SpawnSpec {
        address: format!("probe-{id}"),
        argv: argv.clone(),
        env: env.clone(),
        cwd: cwd.clone(),
        resume_session_id: None,
        can_load_session: false,
        system_prompt: None,
        fallback_handoff_context: None,
        model: None,
        mode: None,
        dangerously_skip_permissions: false,
        config_overrides: BTreeMap::new(),
        socket: String::new(),
        handshake_timeout: Some(timeout),
    };
    // Keep a small outer safety margin so inner `setup_session` timeouts fire first and preserve
    // the exact stalled phase (`initialize` vs `session/new`) and child stderr.
    let outer_timeout = timeout.saturating_add(Duration::from_secs(5));
    let res = tokio::time::timeout(outer_timeout, spawn_session(spec)).await;

    match res {
        Ok(Ok(started)) => {
            let mut acp_models = Vec::new();
            let mut acp_default = None;
            let mut efforts = Vec::new();
            let mut default_effort = None;
            let mut model_contexts: BTreeMap<String, Vec<String>> = BTreeMap::new();
            let mut model_efforts: BTreeMap<String, Vec<String>> = BTreeMap::new();
            let mut default_model_contexts = Vec::new();

            // Grok Build CLI shares Cursor's ACP runtime, so it answers
            // `cursor/list_available_models` too; a short timeout keeps unsupported
            // runtimes from stalling the probe.
            if matches!(id.as_str(), "cursor" | "cursor-agent" | "grok")
                && let Ok(extra) =
                    started.transport.request("cursor/list_available_models", &json!({}), Duration::from_secs(8)).await
                && let Some(models) = extra.get("models").and_then(Value::as_array)
            {
                for item in models {
                    let Some(m_id) = item["value"]
                        .as_str()
                        .or_else(|| item["modelId"].as_str())
                        .or_else(|| item["id"].as_str())
                        .map(str::trim)
                        .filter(|s| !is_noise_model_id(&id, s))
                    else {
                        continue;
                    };
                    push_unique(&mut acp_models, m_id);
                    if let Some(opts) = item.get("configOptions").and_then(Value::as_array) {
                        if let Some(ctx_opt) = opts.iter().find(|o| o["id"].as_str() == Some("context"))
                            && let Some(choices) = ctx_opt.get("options").and_then(Value::as_array)
                        {
                            let mut vals = Vec::new();
                            for ch in choices {
                                if let Some(v) = ch["value"].as_str() {
                                    push_unique(&mut vals, v);
                                }
                            }
                            if !vals.is_empty() {
                                model_contexts.insert(m_id.to_string(), vals);
                            }
                        }
                        if let Some(eff_opt) = opts.iter().find(|o| {
                            let oid = o["id"].as_str().unwrap_or("").to_ascii_lowercase();
                            let ocat = o["category"].as_str().unwrap_or("").to_ascii_lowercase();
                            oid.contains("effort")
                                || oid == "reasoning"
                                || oid == "thinking"
                                || oid == "thought"
                                || oid == "thought_level"
                                || ocat == "thought_level"
                                || ocat == "effort"
                        }) && let Some(choices) = eff_opt.get("options").and_then(Value::as_array)
                        {
                            let mut vals = Vec::new();
                            for ch in choices {
                                if let Some(v) = ch["value"].as_str() {
                                    push_unique(&mut vals, v);
                                }
                            }
                            if !vals.is_empty() {
                                model_efforts.insert(m_id.to_string(), vals);
                            }
                        }
                    }
                }
            }

            for opt in &started.config_options {
                let lower_id = opt.id.to_ascii_lowercase();
                let lower_cat = opt.category.as_deref().unwrap_or("").to_ascii_lowercase();
                if lower_id == "model" || lower_cat == "model" {
                    for choice in &opt.options {
                        push_unique(&mut acp_models, &choice.value);
                    }
                    acp_default = opt.current_value.as_str().map(String::from);
                    if let Some(dm) = &acp_default
                        && !acp_models.contains(dm)
                    {
                        acp_models.insert(0, dm.clone());
                    }
                } else if lower_id.contains("effort")
                    || lower_id == "thought"
                    || lower_cat == "thought_level"
                    || lower_cat == "effort"
                {
                    for choice in &opt.options {
                        push_unique(&mut efforts, &choice.value);
                    }
                    default_effort = opt.current_value.as_str().map(String::from);
                } else if lower_id == "context" {
                    for choice in &opt.options {
                        push_unique(&mut default_model_contexts, &choice.value);
                    }
                }
            }
            if efforts.is_empty() {
                efforts = default_efforts();
                default_effort = Some("medium".into());
            }
            let agent_info = started.agent_info.clone();
            started.transport.kill();
            let _ = tokio::time::timeout(Duration::from_secs(1), started.waiter.wait()).await;

            // Run CLI model catalog discovery AFTER the ACP child has exited so agents like
            // `cursor-agent` never launch two Node processes concurrently competing on compile
            // cache (`NODE_COMPILE_CACHE`), state files, and proxy connections.
            let cli_probe = probe_cli_models(&id, &env, &cwd).await;

            let mut models = merge_model_lists(&[acp_models, cli_probe.models, local_models]);
            let mut default_model = acp_default
                .filter(|s| !is_noise_model_id(&id, s))
                .or(local_default)
                .or_else(|| models.first().cloned());
            sanitize_agent_models(&id, &mut models, &mut default_model);
            if default_model.is_none() {
                default_model = models.first().cloned();
            }
            if !default_model_contexts.is_empty()
                && let Some(ref dm) = default_model
            {
                model_contexts.entry(dm.clone()).or_insert(default_model_contexts);
            }

            for (k, v) in local_model_efforts {
                model_efforts.entry(k).or_insert(v);
            }
            for (k, v) in infer_model_efforts_from_variants(&models) {
                model_efforts.entry(k).or_insert(v);
            }

            ProbeAttemptOutcome::Done(ProbedAgent {
                id,
                command: argv,
                installed: true,
                path: Some(exe_path),
                agent_info,
                models,
                default_model,
                efforts,
                default_effort,
                model_contexts,
                model_efforts,
                error: None,
            })
        }
        Ok(Err(err)) if is_handshake_timeout_error(&err.message) => {
            let detail = sanitize_probe_error(&err.message);
            ProbeAttemptOutcome::TimedOut(TimedOutAttempt {
                target: AcpProbeTarget { id, argv, exe_path, env, cwd },
                detail: (!detail.is_empty()).then_some(detail),
                timeout,
            })
        }
        Ok(Err(err)) => {
            // Always surface ACP spawn/handshake failures even when CLI or local model catalogs
            // are still available, so broken/unauthenticated agents are never misreported as healthy.
            let cli_probe = probe_cli_models(&id, &env, &cwd).await;
            let err_msg = format_probe_acp_error(&id, &err.message);
            let err_opt = Some(if err_msg.is_empty() { "ACP probe failed".to_string() } else { err_msg });
            let mut models = merge_model_lists(&[cli_probe.models, local_models]);
            let mut default_model = local_default.or_else(|| models.first().cloned());
            sanitize_agent_models(&id, &mut models, &mut default_model);
            let mut model_efforts = local_model_efforts;
            for (k, v) in infer_model_efforts_from_variants(&models) {
                model_efforts.entry(k).or_insert(v);
            }
            ProbeAttemptOutcome::Done(ProbedAgent {
                id,
                command: argv,
                installed: true,
                path: Some(exe_path),
                agent_info: None,
                models,
                default_model,
                efforts: default_efforts(),
                default_effort: Some("medium".into()),
                model_contexts: BTreeMap::new(),
                model_efforts,
                error: err_opt,
            })
        }
        Err(_) => ProbeAttemptOutcome::TimedOut(TimedOutAttempt {
            target: AcpProbeTarget { id, argv, exe_path, env, cwd },
            detail: None,
            timeout,
        }),
    }
}

fn infer_model_efforts_from_variants(models: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for m in models {
        let lower = m.trim().to_ascii_lowercase();
        let trimmed = lower.strip_suffix("-fast").unwrap_or(&lower);
        for &(suf, norm) in &[
            ("-extra-high", "xhigh"),
            ("-xhigh", "xhigh"),
            ("-high", "high"),
            ("-medium", "medium"),
            ("-med", "medium"),
            ("-low", "low"),
        ] {
            if let Some(base) = trimmed.strip_suffix(suf)
                && !base.is_empty()
            {
                let entry = map.entry(base.to_string()).or_default();
                push_unique(entry, norm);
                break;
            }
        }
    }
    map.retain(|_, v| v.len() >= 2);
    map
}
