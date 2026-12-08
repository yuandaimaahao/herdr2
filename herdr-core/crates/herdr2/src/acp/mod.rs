//! ACP session lifecycle: handshake, serial prompt inbox queue, updates, and permissions.

pub mod adapters;
pub mod commands;
pub mod media;
pub mod presets;
pub mod proto;
pub mod transport;
pub mod warm_pool;

use crate::pair::is_pair_child_label;
use crate::permissions::{self, Decision, PublicPermission, PublicPermissionOption, PublicQuestion};
use crate::platform;
use crate::rpc::RpcError;
use crate::runtime::{Core, Exit};
use crate::status::StatusReport;
use crate::transcript::{Attachment, Entry};
use proto::{
    AcpAvailableCommand, AcpConfigChoice, AcpConfigOption, AcpContextUsage, EnvVar, InitializeParams, InitializeResult,
    ParsedUpdate, PromptCapabilities, SessionCancelParams, SessionLoadParams, SessionNewParams, SessionNewResult,
    SessionPromptParams, SessionPromptResult, SessionSetConfigOptionParams, SessionSetModeParams,
    SessionSetModelParams, StdioMcpServer, elicitation_cancelled, format_asking_tool_title, parse_available_commands,
    parse_create_elicitation, parse_request_permission, parse_session_config, parse_session_update,
    permission_cancelled, permission_selected,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use transport::{CallError, ChildWaiter, Inbound, Transport};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(90);
const TURN_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
const SLOW_SPAWN_LOG_MS: u128 = 2_000;
const TURN0_FRESH_MS: u64 = 10_000;

static UNTAGGED_MCP_ADAPTERS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();
static UNTYPED_CONFIG_ADAPTERS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

pub(crate) fn trace_spawn_enabled() -> bool {
    std::env::var("HERDR2_TRACE_SPAWN")
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

fn adapter_quirk_key(argv: &[String]) -> Option<String> {
    let idx = presets::wrapped_cmd_index(argv)?;
    argv.get(idx).map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty())
}

fn adapter_prefers_untagged_mcp(key: Option<&str>) -> bool {
    let Some(k) = key else { return false };
    UNTAGGED_MCP_ADAPTERS.get().is_some_and(|set| set.lock().unwrap_or_else(|p| p.into_inner()).contains(k))
}

fn remember_untagged_mcp(key: Option<&str>) {
    let Some(k) = key else { return };
    let set = UNTAGGED_MCP_ADAPTERS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    set.lock().unwrap_or_else(|p| p.into_inner()).insert(k.to_string());
}

fn adapter_prefers_untyped_config(key: Option<&str>) -> bool {
    let Some(k) = key else { return false };
    UNTYPED_CONFIG_ADAPTERS.get().is_some_and(|set| set.lock().unwrap_or_else(|p| p.into_inner()).contains(k))
}

fn remember_untyped_config(key: Option<&str>) {
    let Some(k) = key else { return };
    let set = UNTYPED_CONFIG_ADAPTERS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    set.lock().unwrap_or_else(|p| p.into_inner()).insert(k.to_string());
}

/// Returns `true` when `options` already advertises `config_id` with `current_value` equal to `desired`.
pub(crate) fn config_option_matches_value(options: &[AcpConfigOption], config_id: &str, desired: &Value) -> bool {
    let Some(opt) = options.iter().find(|o| {
        o.id == config_id || (matches!(config_id, "model" | "mode") && o.category.as_deref() == Some(config_id))
    }) else {
        return false;
    };
    if opt.current_value == *desired {
        return true;
    }
    match (opt.current_value.as_str(), desired.as_str()) {
        (Some(cur), Some(want)) => cur.eq_ignore_ascii_case(want),
        _ => false,
    }
}

static NEXT_INBOX_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Clone, Debug)]
pub struct QueuedPrompt {
    pub id: u64,
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub from: Option<String>,
    pub queued_ms: u64,
}

impl QueuedPrompt {
    pub fn new(text: String, from: Option<String>) -> Self {
        Self::with_attachments(text, Vec::new(), from)
    }

    pub fn with_attachments(text: String, attachments: Vec<Attachment>, from: Option<String>) -> Self {
        Self {
            id: NEXT_INBOX_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            text,
            attachments,
            from,
            queued_ms: crate::runtime::now_ms(),
        }
    }
}

#[derive(Debug)]
pub enum SessionCommand {
    WakeInbox,
    Steer(QueuedPrompt),
    Interrupt,
    Signal(i32),
}

pub struct PendingPermission {
    pub request_id: String,
    pub rpc_id: Value,
    pub title: String,
    pub options: Vec<PublicPermissionOption>,
    pub transport: Transport,
    pub turn: u64,
}

pub struct PendingQuestion {
    pub request_id: String,
    pub rpc_id: Value,
    pub tool_call_id: Option<String>,
    pub question: PublicQuestion,
    pub transport: Transport,
    pub turn: u64,
}

static NEXT_SESSION_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub struct SessionHandle {
    pub cmd_tx: mpsc::UnboundedSender<SessionCommand>,
    pub transport: Transport,
    pub token: u64,
}

pub struct SpawnSpec {
    pub address: String,
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: String,
    pub resume_session_id: Option<String>,
    pub can_load_session: bool,
    pub system_prompt: Option<String>,
    /// Optional portable transcript summary injected into `system_prompt` ONLY if `session/load`
    /// is unsupported or fails and recovery falls back to `session/new`.
    pub fallback_handoff_context: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub dangerously_skip_permissions: bool,
    pub config_overrides: BTreeMap<String, Value>,
    pub inject_mcp: bool,
    pub mcp_profile: Option<String>,
    pub mcp_exe: String,
    pub socket: String,
    /// Optional total deadline for `initialize` + `session/new` (or `session/load`).
    /// When `None`, each handshake RPC uses the default `HANDSHAKE_TIMEOUT` (90s).
    pub handshake_timeout: Option<Duration>,
}

pub struct StartedSession {
    pub transport: Transport,
    pub waiter: ChildWaiter,
    pub inbound_rx: mpsc::UnboundedReceiver<Inbound>,
    pub session_id: String,
    pub agent_info: Option<String>,
    pub can_load_session: bool,
    pub resumed_session: bool,
    pub prompt_capabilities: PromptCapabilities,
    pub config_options: Vec<AcpConfigOption>,
    pub available_commands: Vec<AcpAvailableCommand>,
    pub context_usage: Option<AcpContextUsage>,
}

/// Spawns the ACP child process and runs `initialize` + `session/new` (or `session/load`).
pub async fn spawn_session(spec: SpawnSpec) -> Result<StartedSession, RpcError> {
    spawn_session_with_fallback_loader(spec, None).await
}

/// Like `spawn_session`, with an optional lazy transcript-handoff loader invoked ONLY when
/// `session/load` is unsupported or fails so normal `session/load` wakes avoid disk JSONL I/O.
pub async fn spawn_session_with_fallback_loader(
    mut spec: SpawnSpec,
    lazy_fallback: Option<Box<dyn FnOnce() -> Option<String> + Send>>,
) -> Result<StartedSession, RpcError> {
    let t_total = std::time::Instant::now();
    if spec.dangerously_skip_permissions {
        presets::ensure_agy_skip_permissions(&mut spec.argv);
    }
    presets::check_claude_acp_readiness(&spec.argv, &spec.env, Some(&spec.cwd))?;
    presets::apply_claude_env_quirks(&spec.argv, &mut spec.env);
    presets::apply_cursor_env_quirks(&spec.argv, &mut spec.env);
    presets::apply_codex_env_quirks(&spec.argv, &mut spec.env);
    let t_spawn = std::time::Instant::now();
    let (transport, waiter, mut inbound_rx) = Transport::spawn(&spec.argv, &spec.env, &spec.cwd)?;
    let spawn_ms = t_spawn.elapsed().as_millis();

    let init_res = match setup_session(&transport, &spec, lazy_fallback, &mut inbound_rx).await {
        Ok(res) => res,
        Err(err) => {
            transport.kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), waiter.wait()).await;
            return Err(err);
        }
    };
    let total_ms = t_total.elapsed().as_millis();
    if total_ms >= SLOW_SPAWN_LOG_MS || trace_spawn_enabled() {
        let prog = spec.argv.first().map_or("", String::as_str);
        eprintln!(
            "core: acp spawn {} ({prog}) total={}ms spawn={}ms init={}ms session={}ms config={}ms ({} rpcs)",
            spec.address,
            total_ms,
            spawn_ms,
            init_res.init_ms,
            init_res.session_ms,
            init_res.config_ms,
            init_res.config_rpcs,
        );
    }

    Ok(StartedSession {
        transport,
        waiter,
        inbound_rx,
        session_id: init_res.session_id,
        agent_info: init_res.agent_info,
        can_load_session: init_res.can_load_session,
        resumed_session: init_res.resumed_session,
        prompt_capabilities: init_res.prompt_capabilities,
        config_options: init_res.config_options,
        available_commands: init_res.available_commands,
        context_usage: init_res.context_usage,
    })
}

struct SetupOk {
    session_id: String,
    agent_info: Option<String>,
    can_load_session: bool,
    resumed_session: bool,
    prompt_capabilities: PromptCapabilities,
    config_options: Vec<AcpConfigOption>,
    available_commands: Vec<AcpAvailableCommand>,
    context_usage: Option<AcpContextUsage>,
    init_ms: u128,
    session_ms: u128,
    config_ms: u128,
    config_rpcs: usize,
}

/// Normalizes bypass aliases (such as `dangerously-skip-permissions`) to the ACP adapter's wire mode id.
pub fn normalize_mode_value(raw: &str, is_claude: bool, choices: &[AcpConfigChoice]) -> String {
    let normalized = raw.trim().trim_start_matches('-').to_ascii_lowercase();
    if matches!(
        normalized.as_str(),
        "dangerously-skip-permissions"
            | "dangerously_skip_permissions"
            | "bypass-permissions"
            | "bypass_permissions"
            | "bypasspermissions"
    ) {
        if choices.iter().any(|c| c.value == "bypassPermissions") || (is_claude && choices.is_empty()) {
            return "bypassPermissions".into();
        }
        if choices.iter().any(|c| c.value == "agent-full-access") {
            return "agent-full-access".into();
        }
    }
    raw.to_string()
}

/// Returns the bypass mode choice offered by `config_options` (when present).
pub fn bypass_mode_for_options(options: &[AcpConfigOption]) -> Option<(String, Option<String>)> {
    let opt = options.iter().find(|o| o.id == "mode" || o.category.as_deref() == Some("mode"))?;
    let wire = ["bypassPermissions", "agent-full-access"]
        .into_iter()
        .find(|candidate| opt.options.iter().any(|c| c.value == *candidate))?;
    Some((wire.to_string(), Some(opt.source.clone())))
}

/// Resolves a requested config option id against the session's advertised `config_options`.
/// Maps reasoning aliases (`reasoning_effort` / `thought_level` / `thought` / `effort` / `thinking` / `reasoning`) cleanly across adapters.
pub fn resolve_config_option_id(requested_id: &str, options: &[AcpConfigOption]) -> String {
    if options.iter().any(|o| o.id == requested_id) {
        return requested_id.to_string();
    }
    if matches!(requested_id, "reasoning_effort" | "thought_level" | "thought" | "effort" | "thinking" | "reasoning")
        && let Some(found) = options.iter().find(|o| {
            o.category.as_deref() == Some("thought_level")
                || matches!(
                    o.id.as_str(),
                    "reasoning_effort" | "thought_level" | "thought" | "effort" | "thinking" | "reasoning"
                )
        })
    {
        return found.id.clone();
    }
    if requested_id == "fast-mode"
        && let Some(found) = options.iter().find(|o| o.id == "fast" || o.id == "fast-mode")
    {
        return found.id.clone();
    }
    requested_id.to_string()
}

fn parse_context_tokens(raw: &str) -> Option<u64> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(num) = s.strip_suffix('k') {
        return num.trim().parse::<u64>().ok().map(|n| n.saturating_mul(1_000));
    }
    if let Some(num) = s.strip_suffix('m') {
        return num.trim().parse::<u64>().ok().map(|n| n.saturating_mul(1_000_000));
    }
    s.parse::<u64>().ok()
}

/// Resolves an ACP `config_overrides` entry `(cfg_id, val)` against a session's advertised
/// `config_options`, returning `Some((wire_id, wire_value, source))` or `None` when unsupported/no-op.
pub(crate) fn resolve_config_override(
    config_options: &[AcpConfigOption],
    cfg_id: &str,
    val: &Value,
) -> Option<(String, Value, Option<String>)> {
    if cfg_id.eq_ignore_ascii_case("context") {
        let opt = config_options.iter().find(|o| o.id.eq_ignore_ascii_case("context"))?;
        let raw = val.as_str()?.trim();
        if raw.is_empty() || raw.eq_ignore_ascii_case("auto") || raw.eq_ignore_ascii_case("default") {
            return None;
        }
        if opt.options.is_empty() {
            return Some((opt.id.clone(), Value::String(raw.to_string()), Some(opt.source.clone())));
        }
        let chosen = if raw.eq_ignore_ascii_case("max") {
            opt.options.iter().max_by_key(|c| parse_context_tokens(&c.value).unwrap_or(0)).map(|c| c.value.clone())?
        } else if let Some(exact) = opt.options.iter().find(|c| c.value.eq_ignore_ascii_case(raw)) {
            exact.value.clone()
        } else if let Some(target_tokens) = parse_context_tokens(raw) {
            opt.options
                .iter()
                .filter_map(|c| parse_context_tokens(&c.value).map(|toks| (toks, c)))
                .min_by(|(a, _), (b, _)| {
                    let da = a.abs_diff(target_tokens);
                    let db = b.abs_diff(target_tokens);
                    da.cmp(&db).then_with(|| b.cmp(a))
                })
                .map(|(_, c)| c.value.clone())
                .unwrap_or_else(|| raw.to_string())
        } else {
            return None;
        };
        return Some((opt.id.clone(), Value::String(chosen), Some(opt.source.clone())));
    }

    let is_effort_req =
        matches!(cfg_id, "reasoning_effort" | "thought_level" | "thought" | "effort" | "thinking" | "reasoning");
    let opt = if is_effort_req {
        config_options.iter().find(|o| o.id == cfg_id).or_else(|| {
            config_options.iter().find(|o| {
                o.category.as_deref() == Some("thought_level")
                    || matches!(
                        o.id.as_str(),
                        "reasoning_effort" | "thought_level" | "thought" | "effort" | "thinking" | "reasoning"
                    )
            })
        })
    } else if matches!(cfg_id, "fast-mode" | "fast") {
        config_options
            .iter()
            .find(|o| o.id == cfg_id)
            .or_else(|| config_options.iter().find(|o| matches!(o.id.as_str(), "fast-mode" | "fast")))
    } else {
        config_options.iter().find(|o| o.id == cfg_id)
    };

    if matches!(cfg_id, "fast-mode" | "fast") {
        if let Some(opt) = opt {
            let wire_val = if opt.kind == "select" {
                if let Some(b) = val.as_bool() {
                    Value::String(if b { "true" } else { "false" }.into())
                } else {
                    val.clone()
                }
            } else {
                val.clone()
            };
            return Some((opt.id.clone(), wire_val, Some(opt.source.clone())));
        }
        return Some((cfg_id.to_string(), val.clone(), None));
    }

    if is_effort_req && let Some(opt) = opt {
        if let Some(raw) = val.as_str() {
            if opt.options.is_empty() {
                if opt.kind == "boolean" {
                    let enable = !matches!(raw.trim().to_ascii_lowercase().as_str(), "none" | "off" | "false");
                    return Some((opt.id.clone(), Value::Bool(enable), Some(opt.source.clone())));
                }
                return Some((opt.id.clone(), val.clone(), Some(opt.source.clone())));
            }
            if let Some(exact) = opt.options.iter().find(|c| c.value.eq_ignore_ascii_case(raw)) {
                return Some((opt.id.clone(), Value::String(exact.value.clone()), Some(opt.source.clone())));
            }
            if opt.id == "thinking" {
                let target = if matches!(raw.trim().to_ascii_lowercase().as_str(), "none" | "off" | "false") {
                    "false"
                } else {
                    "true"
                };
                if let Some(found) = opt.options.iter().find(|c| c.value.eq_ignore_ascii_case(target)) {
                    return Some((opt.id.clone(), Value::String(found.value.clone()), Some(opt.source.clone())));
                }
            }
            if raw.eq_ignore_ascii_case("extra-high") {
                if let Some(xh) = opt.options.iter().find(|c| c.value.eq_ignore_ascii_case("xhigh")) {
                    return Some((opt.id.clone(), Value::String(xh.value.clone()), Some(opt.source.clone())));
                }
                if let Some(mx) = opt.options.iter().find(|c| c.value.eq_ignore_ascii_case("max")) {
                    return Some((opt.id.clone(), Value::String(mx.value.clone()), Some(opt.source.clone())));
                }
                if let Some(high) = opt.options.iter().find(|c| c.value.eq_ignore_ascii_case("high")) {
                    return Some((opt.id.clone(), Value::String(high.value.clone()), Some(opt.source.clone())));
                }
            }
            if raw.eq_ignore_ascii_case("xhigh") {
                if let Some(xh) = opt.options.iter().find(|c| c.value.eq_ignore_ascii_case("extra-high")) {
                    return Some((opt.id.clone(), Value::String(xh.value.clone()), Some(opt.source.clone())));
                }
                if let Some(mx) = opt.options.iter().find(|c| c.value.eq_ignore_ascii_case("max")) {
                    return Some((opt.id.clone(), Value::String(mx.value.clone()), Some(opt.source.clone())));
                }
                if let Some(high) = opt.options.iter().find(|c| c.value.eq_ignore_ascii_case("high")) {
                    return Some((opt.id.clone(), Value::String(high.value.clone()), Some(opt.source.clone())));
                }
            }
            if raw.eq_ignore_ascii_case("med")
                && let Some(medium) = opt.options.iter().find(|c| c.value.eq_ignore_ascii_case("medium"))
            {
                return Some((opt.id.clone(), Value::String(medium.value.clone()), Some(opt.source.clone())));
            }
            let lower = raw.trim().to_ascii_lowercase();
            if matches!(lower.as_str(), "off" | "none" | "false" | "disabled")
                && let Some(dis) = opt
                    .options
                    .iter()
                    .find(|c| c.value.eq_ignore_ascii_case("disabled") || c.value.eq_ignore_ascii_case("off"))
            {
                return Some((opt.id.clone(), Value::String(dis.value.clone()), Some(opt.source.clone())));
            }
            if matches!(lower.as_str(), "on" | "true" | "enabled" | "low" | "medium" | "high" | "max" | "xhigh")
                && let Some(en) = opt
                    .options
                    .iter()
                    .find(|c| c.value.eq_ignore_ascii_case("enabled") || c.value.eq_ignore_ascii_case("on"))
            {
                return Some((opt.id.clone(), Value::String(en.value.clone()), Some(opt.source.clone())));
            }
            return None;
        }
        return Some((opt.id.clone(), val.clone(), Some(opt.source.clone())));
    }

    let effective_id = opt.map(|o| o.id.clone()).unwrap_or_else(|| resolve_config_option_id(cfg_id, config_options));
    let src = opt.map(|o| o.source.clone());
    Some((effective_id, val.clone(), src))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SplitModelVariant {
    pub model: String,
    pub effort: Option<String>,
    pub fast: Option<bool>,
    pub context: Option<String>,
}

const EFFORT_SUFFIXES: &[(&str, &str)] = &[
    ("-extra-high", "xhigh"),
    ("-xhigh", "xhigh"),
    ("-minimal", "minimal"),
    ("-medium", "medium"),
    ("-med", "medium"),
    ("-high", "high"),
    ("-low", "low"),
    ("-none", "none"),
    ("-max", "max"),
];

/// Returns `true` when `model` encodes a reasoning/thinking effort directly (e.g. `-high`,
/// `-high-fast`, `-thinking`, `-thinking-xhigh-fast`, `-extra-high`, or `[effort=medium]`).
pub fn model_has_embedded_effort(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    if lower.is_empty() || matches!(lower.as_str(), "auto" | "default" | "default[]") {
        return false;
    }
    let mut slug = lower.as_str();
    if let Some(bracket_start) = lower.find('[')
        && lower.ends_with(']')
    {
        let inner = &lower[bracket_start + 1..lower.len() - 1];
        for entry in inner.split(',') {
            let Some((k, v)) = entry.split_once('=') else { continue };
            let k = k.trim();
            let v = v.trim();
            if matches!(k, "effort" | "reasoning_effort" | "reasoning" | "thought" | "thought_level" | "thinking")
                && !v.is_empty()
                && !matches!(v, "auto" | "default")
            {
                return true;
            }
        }
        slug = lower[..bracket_start].trim();
    }
    let slug = slug.strip_suffix("-fast").unwrap_or(slug);
    slug.ends_with("-thinking") || EFFORT_SUFFIXES.iter().any(|(suffix, _)| slug.ends_with(suffix))
}

fn find_model_choice(candidate: &str, model_opt: &AcpConfigOption) -> Option<String> {
    if let Some(found) = model_opt.options.iter().find(|c| c.value == candidate) {
        return Some(found.value.clone());
    }
    if let Some(stripped) = candidate.strip_prefix("cursor-")
        && let Some(found) = model_opt.options.iter().find(|c| c.value == stripped)
    {
        return Some(found.value.clone());
    }
    None
}

fn effort_option_accepts(eff_opt: &AcpConfigOption, eff: &str) -> bool {
    if eff_opt.options.is_empty() {
        return true;
    }
    if eff_opt.options.iter().any(|c| c.value.eq_ignore_ascii_case(eff)) {
        return true;
    }
    if eff_opt.id == "thinking" {
        let want = if matches!(eff, "none" | "off" | "false") { "false" } else { "true" };
        return eff_opt.options.iter().any(|c| c.value.eq_ignore_ascii_case(want));
    }
    if eff.eq_ignore_ascii_case("xhigh") {
        return eff_opt.options.iter().any(|c| c.value.eq_ignore_ascii_case("extra-high"));
    }
    false
}

/// Splits a variant model string (such as `"gemini-4-carbon-high"`, `"grok-4.7-high-fast"`,
/// `"claude-opus-5-thinking-xhigh-fast"`, `"gpt-5.5-extra-high"`, or `"claude-opus-5-5[context=300k,effort=medium,fast=false]"`)
/// into its parameterized ACP `model` choice and extracted `effort`/`fast`/`context` values.
pub fn split_model_variant_for_options(model: &str, options: &[AcpConfigOption]) -> SplitModelVariant {
    let unsplit = || SplitModelVariant { model: model.to_string(), ..Default::default() };
    let Some(model_opt) = options.iter().find(|o| o.id == "model" || o.category.as_deref() == Some("model")) else {
        return unsplit();
    };
    if model_opt.options.is_empty() || model_opt.options.iter().any(|c| c.value == model) {
        return unsplit();
    }

    let trimmed = model.trim();
    let mut raw_slug = trimmed;
    let mut bracket_effort: Option<String> = None;
    let mut bracket_fast: Option<bool> = None;
    let mut bracket_context: Option<String> = None;
    let mut has_brackets = false;

    if let Some(bracket_start) = trimmed.find('[')
        && trimmed.ends_with(']')
    {
        has_brackets = true;
        raw_slug = trimmed[..bracket_start].trim();
        let inner = &trimmed[bracket_start + 1..trimmed.len() - 1];
        for entry in inner.split(',') {
            let Some((k, v)) = entry.split_once('=') else { continue };
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            match k.as_str() {
                "context" | "context_window" if !matches!(v.to_ascii_lowercase().as_str(), "auto" | "default") => {
                    bracket_context = Some(v.to_string());
                }
                "fast" | "fast-mode" => match v.to_ascii_lowercase().as_str() {
                    "true" | "1" | "on" | "yes" => bracket_fast = Some(true),
                    "false" | "0" | "off" | "no" => bracket_fast = Some(false),
                    _ => {}
                },
                "effort" | "reasoning_effort" | "reasoning" | "thought" | "thought_level" | "thinking"
                    if !matches!(v.to_ascii_lowercase().as_str(), "auto" | "default") =>
                {
                    let lower_v = v.to_ascii_lowercase();
                    let normalized = match lower_v.as_str() {
                        "extra-high" => "xhigh".to_string(),
                        "med" => "medium".to_string(),
                        _ => lower_v,
                    };
                    bracket_effort = Some(normalized);
                }
                _ => {}
            }
        }
    }

    let _ = has_brackets;
    let mut matched_base = find_model_choice(raw_slug, model_opt);
    let mut peeled_fast: Option<bool> = None;
    let mut peeled_effort: Option<String> = None;

    if matched_base.is_none() {
        let mut s = raw_slug;
        if let Some(without_fast) = s.strip_suffix("-fast") {
            peeled_fast = Some(true);
            s = without_fast;
            if let Some(base) = find_model_choice(s, model_opt) {
                matched_base = Some(base);
            }
        }
        if matched_base.is_none() {
            for (suffix, mapped) in EFFORT_SUFFIXES {
                if let Some(without_eff) = s.strip_suffix(suffix) {
                    let base = find_model_choice(without_eff, model_opt).or_else(|| {
                        without_eff.strip_suffix("-thinking").and_then(|stem| find_model_choice(stem, model_opt))
                    });
                    if let Some(base) = base {
                        matched_base = Some(base);
                        peeled_effort = Some((*mapped).to_string());
                        break;
                    }
                }
            }
        }
        if matched_base.is_none()
            && let Some(without_thinking) = s.strip_suffix("-thinking")
            && let Some(base) = find_model_choice(without_thinking, model_opt)
        {
            matched_base = Some(base);
            peeled_effort = Some("high".to_string());
        }
    }

    let Some(base_model) = matched_base else {
        return unsplit();
    };

    let final_effort = bracket_effort.clone().or(peeled_effort);
    if bracket_effort.is_none()
        && let Some(ref eff) = final_effort
    {
        let eff_id = resolve_config_option_id("reasoning_effort", options);
        if let Some(eff_opt) = options.iter().find(|o| o.id == eff_id)
            && !effort_option_accepts(eff_opt, eff)
        {
            return unsplit();
        }
    }

    SplitModelVariant {
        model: base_model,
        effort: final_effort,
        fast: bracket_fast.or(peeled_fast),
        context: bracket_context,
    }
}

/// Splits an effort-suffixed model slug (such as `"gemini-4-carbon-high"`) into base model + thought level
/// when the session advertises only base model IDs alongside a thought/reasoning option.
pub fn split_model_effort_for_options(model: &str, options: &[AcpConfigOption]) -> (String, Option<String>) {
    let split = split_model_variant_for_options(model, options);
    (split.model, split.effort)
}

/// Updates one config option in place (or inserts a minimal entry if missing).
pub fn patch_config_value(options: &mut Vec<AcpConfigOption>, config_id: &str, value: &Value) {
    if let Some(opt) = options.iter_mut().find(|o| o.id == config_id) {
        opt.current_value = value.clone();
        return;
    }
    options.push(AcpConfigOption {
        id: config_id.to_string(),
        name: config_id.to_string(),
        description: None,
        category: matches!(config_id, "model" | "mode").then(|| config_id.to_string()),
        kind: if value.is_boolean() { "boolean".into() } else { "select".into() },
        current_value: value.clone(),
        options: Vec::new(),
        source: "config".into(),
    });
}

/// Keeps top-level `Agent::{model, mode, permission_mode}` aligned with `config_options` when available.
pub fn sync_config_to_agent(a: &mut crate::agents::Agent) {
    if let Some(opt) = a.config_options.iter().find(|o| o.id == "model" || o.category.as_deref() == Some("model"))
        && let Some(v) = opt.current_value.as_str()
    {
        a.model = Some(v.to_string());
    }
    if let Some(opt) = a.config_options.iter().find(|o| o.id == "mode" || o.category.as_deref() == Some("mode"))
        && let Some(v) = opt.current_value.as_str()
    {
        if crate::permissions::is_bypass_mode_id(v) {
            a.permission_mode = crate::permissions::PermissionMode::ApproveAll;
        }
        a.mode = Some(v.to_string());
    }
}

pub(crate) fn config_event_data(a: &crate::agents::Agent) -> Value {
    json!({
        "model": a.model,
        "mode": a.mode,
        "permission_mode": a.permission_mode,
        "config_options": a.config_options,
    })
}

/// Applies one configuration change (`session/set_config_option` with legacy fallback) on an active session.
pub async fn apply_config_option(
    transport: &Transport,
    session_id: &str,
    config_id: &str,
    value: &Value,
    source: Option<&str>,
) -> Result<Option<Vec<AcpConfigOption>>, RpcError> {
    apply_config_option_for_adapter(transport, session_id, config_id, value, source, None).await
}

async fn apply_config_option_for_adapter(
    transport: &Transport,
    session_id: &str,
    config_id: &str,
    value: &Value,
    source: Option<&str>,
    adapter_key: Option<&str>,
) -> Result<Option<Vec<AcpConfigOption>>, RpcError> {
    if source == Some("legacy_mode") {
        let mode_id = value.as_str().ok_or_else(|| RpcError::invalid_params("mode requires a string value"))?;
        transport
            .request(
                "session/set_mode",
                &SessionSetModeParams { session_id: session_id.into(), mode_id: mode_id.into() },
                HANDSHAKE_TIMEOUT,
            )
            .await
            .map_err(|e| e.into_rpc_error("ACP session/set_mode failed", &transport.recent_stderr()))?;
        return Ok(None);
    }
    if source == Some("legacy_model") {
        let model_id = value.as_str().ok_or_else(|| RpcError::invalid_params("model requires a string value"))?;
        transport
            .request(
                "session/set_model",
                &SessionSetModelParams { session_id: session_id.into(), model_id: model_id.into() },
                HANDSHAKE_TIMEOUT,
            )
            .await
            .map_err(|e| e.into_rpc_error("ACP session/set_model failed", &transport.recent_stderr()))?;
        return Ok(None);
    }

    let opt_type = if value.is_boolean() { "boolean" } else { "id" }.to_string();
    let prefer_untyped = adapter_prefers_untyped_config(adapter_key);
    let attempts = if prefer_untyped { [None, Some(opt_type)] } else { [Some(opt_type), None] };
    for (idx, with_type) in attempts.into_iter().enumerate() {
        let params = SessionSetConfigOptionParams {
            session_id: session_id.into(),
            config_id: config_id.into(),
            option_type: with_type.clone(),
            value: value.clone(),
        };
        match transport.request("session/set_config_option", &params, HANDSHAKE_TIMEOUT).await {
            Ok(resp) => {
                if with_type.is_none() && !prefer_untyped {
                    remember_untyped_config(adapter_key);
                }
                let parsed = parse_session_config(&resp);
                return Ok((!parsed.is_empty() || resp.get("configOptions").is_some()).then_some(parsed));
            }
            Err(e) if idx == 0 && e.is_invalid_params() => continue,
            Err(e) if e.is_method_not_found() && config_id == "model" => {
                let model_id =
                    value.as_str().ok_or_else(|| RpcError::invalid_params("model requires a string value"))?;
                let legacy = SessionSetModelParams { session_id: session_id.into(), model_id: model_id.into() };
                transport
                    .request("session/set_model", &legacy, HANDSHAKE_TIMEOUT)
                    .await
                    .map_err(|err| err.into_rpc_error("ACP session/set_model failed", &transport.recent_stderr()))?;
                return Ok(None);
            }
            Err(e) if e.is_method_not_found() && config_id == "mode" => {
                let mode_id = value.as_str().ok_or_else(|| RpcError::invalid_params("mode requires a string value"))?;
                let legacy = SessionSetModeParams { session_id: session_id.into(), mode_id: mode_id.into() };
                transport
                    .request("session/set_mode", &legacy, HANDSHAKE_TIMEOUT)
                    .await
                    .map_err(|err| err.into_rpc_error("ACP session/set_mode failed", &transport.recent_stderr()))?;
                return Ok(None);
            }
            Err(e) => return Err(e.into_rpc_error("ACP session/set_config_option failed", &transport.recent_stderr())),
        }
    }
    unreachable!()
}

async fn setup_session(
    transport: &Transport,
    spec: &SpawnSpec,
    mut lazy_fallback: Option<Box<dyn FnOnce() -> Option<String> + Send>>,
    inbound_rx: &mut mpsc::UnboundedReceiver<Inbound>,
) -> Result<SetupOk, RpcError> {
    let deadline = spec.handshake_timeout.map(|d| std::time::Instant::now() + d);
    let step_timeout = |context: &str| -> Result<Duration, RpcError> {
        let Some(end) = deadline else {
            return Ok(HANDSHAKE_TIMEOUT);
        };
        match end.checked_duration_since(std::time::Instant::now()) {
            Some(rem) if !rem.is_zero() => Ok(rem),
            _ => Err(CallError::Timeout.into_rpc_error(context, &transport.recent_stderr())),
        }
    };

    let adapter_key = adapter_quirk_key(&spec.argv);
    let init_timeout = step_timeout("ACP initialize failed")?;
    let t_init = std::time::Instant::now();
    let enable_elicitation = spec.mcp_profile.as_deref() != Some("drove-worker");
    let raw_init = transport
        .request("initialize", &InitializeParams::herdr2_for(enable_elicitation), init_timeout)
        .await
        .map_err(|e| e.into_rpc_error("ACP initialize failed", &transport.recent_stderr()))?;
    let init_ms = t_init.elapsed().as_millis();
    let init: InitializeResult = serde_json::from_value(raw_init).unwrap_or_default();
    let agent_info = init.agent_info.as_ref().and_then(|a| a.display_label());
    let can_load_session = init.agent_capabilities.as_ref().is_some_and(|c| c.load_session);
    let prompt_capabilities = init.agent_capabilities.as_ref().map(|c| c.prompt_capabilities).unwrap_or_default();

    let server = if spec.mcp_profile.as_deref() == Some("drove-worker") {
        let mut env = vec![
            EnvVar { name: "H2_AGENT_ID".into(), value: spec.address.clone() },
            EnvVar { name: "H2_AGENT_SOCKET".into(), value: spec.socket.clone() },
            EnvVar { name: "H2_MCP_PROFILE".into(), value: "drove-worker".into() },
        ];
        if let Ok(sess) = std::env::var("H2_SESSION")
            && !sess.is_empty()
        {
            env.push(EnvVar { name: "H2_SESSION".into(), value: sess });
        }
        for k in [
            "H2_DROVE_URL",
            "H2_DROVE_WORKER_TOKEN",
            "H2_DROVE_WORKER_TICKET",
            "H2_DROVE_WORKER_ID",
            "H2_DROVE_RUN_ID",
            "H2_DROVE_ATTEMPT_ID",
        ] {
            if let Some(v) = spec.env.get(k).filter(|s| !s.is_empty()) {
                env.push(EnvVar { name: k.into(), value: v.clone() });
            }
        }
        #[cfg(windows)]
        {
            for win_key in ["SYSTEMROOT", "WINDIR", "COMSPEC", "PATH", "PATHEXT", "TEMP", "TMP"] {
                if let Some((actual_k, v)) =
                    spec.env.iter().find(|(k, v)| k.eq_ignore_ascii_case(win_key) && !v.is_empty())
                {
                    env.push(EnvVar { name: actual_k.clone(), value: v.clone() });
                }
            }
        }
        Some(StdioMcpServer {
            name: "drove".into(),
            command: spec.mcp_exe.clone(),
            args: vec!["mcp".into(), "--profile".into(), "drove-worker".into()],
            env,
        })
    } else if spec.inject_mcp {
        let mut env = vec![EnvVar { name: "H2_AGENT_SOCKET".into(), value: spec.socket.clone() }];
        if let Some(id_file) = spec.env.get("H2_AGENT_ID_FILE").filter(|s| !s.is_empty()) {
            env.push(EnvVar { name: "H2_AGENT_ID_FILE".into(), value: id_file.clone() });
        } else {
            env.push(EnvVar { name: "H2_AGENT_ID".into(), value: spec.address.clone() });
        }
        if let Ok(sess) = std::env::var("H2_SESSION")
            && !sess.is_empty()
        {
            env.push(EnvVar { name: "H2_SESSION".into(), value: sess });
        }
        Some(StdioMcpServer { name: "herdr2".into(), command: spec.mcp_exe.clone(), args: vec!["mcp".into()], env })
    } else {
        None
    };

    let build_fallback_spec = |base: &SpawnSpec, lazy: &mut Option<Box<dyn FnOnce() -> Option<String> + Send>>| {
        let mut merged = SpawnSpec {
            address: base.address.clone(),
            argv: base.argv.clone(),
            env: base.env.clone(),
            cwd: base.cwd.clone(),
            resume_session_id: None,
            can_load_session: false,
            system_prompt: base.system_prompt.clone(),
            fallback_handoff_context: None,
            model: base.model.clone(),
            mode: base.mode.clone(),
            dangerously_skip_permissions: base.dangerously_skip_permissions,
            config_overrides: base.config_overrides.clone(),
            inject_mcp: base.inject_mcp,
            mcp_profile: base.mcp_profile.clone(),
            mcp_exe: base.mcp_exe.clone(),
            socket: base.socket.clone(),
            handshake_timeout: base.handshake_timeout,
        };
        let resolved_ctx = base
            .fallback_handoff_context
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| lazy.take().and_then(|f| f()).filter(|s| !s.trim().is_empty()));
        if let Some(ctx) = resolved_ctx {
            merged.system_prompt = Some(match merged.system_prompt.take() {
                Some(existing) if !existing.trim().is_empty() => format!("{existing}\n\n{ctx}"),
                _ => ctx,
            });
        }
        merged
    };

    let t_session = std::time::Instant::now();
    let (session_id, mut config_options, mut available_commands, mut context_usage, resumed_session) =
        match (spec.resume_session_id.as_deref(), can_load_session) {
            (Some(prev_id), true) => {
                let load_timeout = step_timeout("ACP session/load failed")?;
                match load_session(transport, prev_id, spec, server.as_ref(), load_timeout, adapter_key.as_deref())
                    .await
                {
                    Ok((mut opts, mut cmds)) => {
                        let mut usage = None;
                        // Drain historical session/update notifications replayed by session/load
                        // before returning so run_actor does not append old turns onto the next turn.
                        while let Ok(msg) = inbound_rx.try_recv() {
                            if let Inbound::Update(params) = msg
                                && let Some((_, parsed)) = parse_session_update(&params)
                            {
                                match parsed {
                                    ParsedUpdate::ConfigOptions(fresh) => opts = fresh,
                                    ParsedUpdate::AvailableCommands(fresh) => cmds = fresh,
                                    ParsedUpdate::Usage(u) => usage = Some(AcpContextUsage::merge(usage, u)),
                                    _ => {}
                                }
                            }
                        }
                        (prev_id.to_string(), opts, cmds, usage, true)
                    }
                    Err(_) => {
                        let fallback_spec = build_fallback_spec(spec, &mut lazy_fallback);
                        let new_timeout = step_timeout("ACP session/new failed")?;
                        let (sid, opts, cmds) = new_session(
                            transport,
                            &fallback_spec,
                            server.as_ref(),
                            new_timeout,
                            adapter_key.as_deref(),
                        )
                        .await?;
                        (sid, opts, cmds, None, false)
                    }
                }
            }
            _ => {
                let fallback_spec = build_fallback_spec(spec, &mut lazy_fallback);
                let new_timeout = step_timeout("ACP session/new failed")?;
                let (sid, opts, cmds) =
                    new_session(transport, &fallback_spec, server.as_ref(), new_timeout, adapter_key.as_deref())
                        .await?;
                (sid, opts, cmds, None, false)
            }
        };
    let session_ms = t_session.elapsed().as_millis();

    let t_config = std::time::Instant::now();
    let config_rpcs =
        apply_session_overrides(transport, &session_id, spec, adapter_key.as_deref(), &mut config_options).await?;
    let config_ms = t_config.elapsed().as_millis();

    // Capture any immediate available_commands_update / usage_update emitted during session setup.
    while let Ok(msg) = inbound_rx.try_recv() {
        if let Inbound::Update(params) = msg
            && let Some((_, parsed)) = parse_session_update(&params)
        {
            match parsed {
                ParsedUpdate::AvailableCommands(fresh) => available_commands = fresh,
                ParsedUpdate::ConfigOptions(fresh) => config_options = fresh,
                ParsedUpdate::Usage(u) => context_usage = Some(AcpContextUsage::merge(context_usage, u)),
                _ => {}
            }
        }
    }

    Ok(SetupOk {
        session_id,
        agent_info,
        can_load_session,
        resumed_session,
        prompt_capabilities,
        config_options,
        available_commands,
        context_usage,
        init_ms,
        session_ms,
        config_ms,
        config_rpcs,
    })
}

/// Applies requested mode, bypass-permissions, model (with variant splitting), and config overrides
/// to an active ACP session, skipping options whose `current_value` already matches.
pub(crate) async fn apply_session_overrides(
    transport: &Transport,
    session_id: &str,
    spec: &SpawnSpec,
    adapter_key: Option<&str>,
    config_options: &mut Vec<AcpConfigOption>,
) -> Result<usize, RpcError> {
    let mut config_rpcs = 0usize;

    if let Some(mode_id) = &spec.mode
        && !spec.config_overrides.contains_key("mode")
    {
        let is_claude = presets::is_claude_agent(None, &spec.argv);
        let mode_opt = config_options.iter().find(|o| o.id == "mode" || o.category.as_deref() == Some("mode"));
        let src = mode_opt.map(|o| o.source.clone());
        let choices = mode_opt.map(|o| o.options.as_slice()).unwrap_or(&[]);
        let normalized = normalize_mode_value(mode_id, is_claude, choices);
        let val = json!(normalized);
        if !config_option_matches_value(config_options, "mode", &val) {
            config_rpcs += 1;
            if let Some(fresh) =
                apply_config_option_for_adapter(transport, session_id, "mode", &val, src.as_deref(), adapter_key)
                    .await?
            {
                *config_options = fresh;
            } else {
                patch_config_value(config_options, "mode", &val);
            }
        }
    } else if spec.dangerously_skip_permissions
        && !spec.config_overrides.contains_key("mode")
        && let Some((wire_mode, src)) = bypass_mode_for_options(config_options).or_else(|| {
            (presets::is_claude_agent(None, &spec.argv) && config_options.is_empty())
                .then(|| ("bypassPermissions".into(), None))
        })
    {
        let val = json!(wire_mode);
        if !config_option_matches_value(config_options, "mode", &val) {
            config_rpcs += 1;
            if let Ok(maybe_fresh) =
                apply_config_option_for_adapter(transport, session_id, "mode", &val, src.as_deref(), adapter_key).await
            {
                if let Some(fresh) = maybe_fresh {
                    *config_options = fresh;
                } else {
                    patch_config_value(config_options, "mode", &val);
                }
            }
        }
    }

    if let Some(model) = &spec.model
        && !spec.config_overrides.contains_key("model")
    {
        let split = split_model_variant_for_options(model, config_options);
        let src = config_options.iter().find(|o| o.id == "model").map(|o| o.source.clone());
        let val = json!(split.model);
        if !config_option_matches_value(config_options, "model", &val) {
            config_rpcs += 1;
            if let Some(fresh) =
                apply_config_option_for_adapter(transport, session_id, "model", &val, src.as_deref(), adapter_key)
                    .await?
            {
                *config_options = fresh;
            } else {
                patch_config_value(config_options, "model", &val);
            }
        }
        let has_explicit_effort = spec.config_overrides.keys().any(|k| {
            matches!(k.as_str(), "reasoning_effort" | "thought_level" | "thought" | "effort" | "thinking" | "reasoning")
        });
        let mut derived: Vec<(&str, Value)> = Vec::new();
        if !has_explicit_effort && let Some(eff) = split.effort {
            derived.push(("reasoning_effort", json!(eff)));
        }
        if !spec.config_overrides.contains_key("fast")
            && !spec.config_overrides.contains_key("fast-mode")
            && let Some(fast) = split.fast
        {
            derived.push(("fast-mode", json!(fast)));
        }
        if !spec.config_overrides.contains_key("context")
            && let Some(ctx) = split.context
        {
            derived.push(("context", json!(ctx)));
        }
        for (cfg_id, val) in derived {
            let Some((effective_id, effective_val, src)) = resolve_config_override(config_options, cfg_id, &val) else {
                continue;
            };
            if config_option_matches_value(config_options, &effective_id, &effective_val) {
                continue;
            }
            config_rpcs += 1;
            if let Ok(maybe_fresh) = apply_config_option_for_adapter(
                transport,
                session_id,
                &effective_id,
                &effective_val,
                src.as_deref(),
                adapter_key,
            )
            .await
            {
                if let Some(fresh) = maybe_fresh {
                    *config_options = fresh;
                } else {
                    patch_config_value(config_options, &effective_id, &effective_val);
                }
            }
        }
    }

    for (cfg_id, val) in &spec.config_overrides {
        let Some((effective_id, effective_val, src)) = resolve_config_override(config_options, cfg_id, val) else {
            continue;
        };
        if config_option_matches_value(config_options, &effective_id, &effective_val) {
            continue;
        }
        config_rpcs += 1;
        if let Ok(maybe_fresh) = apply_config_option_for_adapter(
            transport,
            session_id,
            &effective_id,
            &effective_val,
            src.as_deref(),
            adapter_key,
        )
        .await
        {
            if let Some(fresh) = maybe_fresh {
                *config_options = fresh;
            } else {
                patch_config_value(config_options, &effective_id, &effective_val);
            }
        }
    }

    Ok(config_rpcs)
}

fn build_session_meta(spec: &SpawnSpec, include_system_prompt: bool) -> Option<Value> {
    let mut obj = serde_json::Map::new();
    if include_system_prompt && let Some(s) = spec.system_prompt.as_deref().filter(|s| !s.is_empty()) {
        obj.insert("systemPrompt".into(), json!({ "append": s }));
    }
    if presets::is_claude_agent(None, &spec.argv) {
        let mut cc_opts = serde_json::Map::new();
        if !spec.env.contains_key("ENABLE_TOOL_SEARCH") {
            // Claude Code applies `~/.claude/settings.json` env after subprocess env. When a user has
            // `ENABLE_TOOL_SEARCH=true` alongside non-Anthropic/Magpie routes, Turn 1 fails with
            // `400 tools.defer_loading`. Programmatic `_meta.claudeCode.options.settings.env` overrides
            // user settings cleanly so tools are declared in full on every route.
            cc_opts.insert(
                "settings".into(),
                json!({
                    "env": {
                        "ENABLE_TOOL_SEARCH": "false"
                    }
                }),
            );
        }
        if matches!(spec.mcp_profile.as_deref(), Some("drove-worker" | "subagent")) {
            // Prevent headless workers and sub-agents from loading the user's unrelated
            // global MCP servers (which bloat context by ~80k tokens and spawn dozens of procs).
            // Only the injected `drove` or `herdr2` MCP server passed in `mcpServers` is mounted.
            cc_opts.insert("strictMcpConfig".into(), json!(true));
        }
        if !cc_opts.is_empty() {
            obj.insert("claudeCode".into(), json!({ "options": Value::Object(cc_opts) }));
        }
    }
    if presets::is_codex_agent(None, &spec.argv)
        && (spec.mcp_profile.as_deref() == Some("drove-worker") || spec.inject_mcp)
    {
        // `@agentclientprotocol/codex-acp` does not await `mcpServers` startup on `session/new`
        // unless `_meta.mcpStartupAwaitTimeoutMs` is explicitly provided. Without it, Turn 1 can
        // launch before `h2 mcp --profile drove-worker` (or `h2 mcp`) finishes initializing and
        // expose 0 MCP tools for the session.
        obj.insert("mcpStartupAwaitTimeoutMs".into(), json!(8_000));
    }
    (!obj.is_empty()).then_some(Value::Object(obj))
}

async fn new_session(
    transport: &Transport,
    spec: &SpawnSpec,
    mcp: Option<&StdioMcpServer>,
    timeout: Duration,
    adapter_key: Option<&str>,
) -> Result<(String, Vec<AcpConfigOption>, Vec<AcpAvailableCommand>), RpcError> {
    let meta = build_session_meta(spec, true);
    let prefer_untagged = mcp.is_some() && adapter_prefers_untagged_mcp(adapter_key);
    let attempts = if prefer_untagged { [false, true] } else { [true, false] };

    for (idx, tagged) in attempts.into_iter().enumerate() {
        let mcp_servers = mcp.map(|m| m.to_value(tagged)).into_iter().collect();
        let params = SessionNewParams { cwd: spec.cwd.clone(), mcp_servers, meta: meta.clone() };
        match transport.request("session/new", &params, timeout).await {
            Ok(val) => {
                if !tagged && mcp.is_some() && !prefer_untagged {
                    remember_untagged_mcp(adapter_key);
                }
                let config_options = parse_session_config(&val);
                let available_commands = parse_available_commands(&val);
                let parsed: SessionNewResult = serde_json::from_value(val)
                    .map_err(|e| RpcError::new("spawn_failed", format!("invalid session/new result: {e}"), ""))?;
                return Ok((parsed.session_id, config_options, available_commands));
            }
            Err(e) if idx == 0 && e.is_invalid_params() && mcp.is_some() => continue,
            Err(e) => return Err(e.into_rpc_error("ACP session/new failed", &transport.recent_stderr())),
        }
    }
    unreachable!()
}

async fn load_session(
    transport: &Transport,
    session_id: &str,
    spec: &SpawnSpec,
    mcp: Option<&StdioMcpServer>,
    timeout: Duration,
    adapter_key: Option<&str>,
) -> Result<(Vec<AcpConfigOption>, Vec<AcpAvailableCommand>), CallError> {
    let meta = build_session_meta(spec, false);
    let prefer_untagged = mcp.is_some() && adapter_prefers_untagged_mcp(adapter_key);
    let attempts = if prefer_untagged { [false, true] } else { [true, false] };
    for (idx, tagged) in attempts.into_iter().enumerate() {
        let mcp_servers = mcp.map(|m| m.to_value(tagged)).into_iter().collect();
        let params =
            SessionLoadParams { session_id: session_id.into(), cwd: spec.cwd.clone(), mcp_servers, meta: meta.clone() };
        match transport.request("session/load", &params, timeout).await {
            Ok(val) => {
                if !tagged && mcp.is_some() && !prefer_untagged {
                    remember_untagged_mcp(adapter_key);
                }
                return Ok((parse_session_config(&val), parse_available_commands(&val)));
            }
            Err(e) if idx == 0 && e.is_invalid_params() && mcp.is_some() => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// Attaches the background actor driving serial ACP turns, updates, and permissions.
pub fn spawn_actor(core: Arc<Core>, id: u32, started: StartedSession) -> SessionHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let token = NEXT_SESSION_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let handle = SessionHandle { cmd_tx, transport: started.transport.clone(), token };
    tokio::spawn(run_actor(core, id, token, started, cmd_rx));
    handle
}

async fn run_actor(
    core: Arc<Core>,
    id: u32,
    token: u64,
    mut started: StartedSession,
    mut cmd_rx: mpsc::UnboundedReceiver<SessionCommand>,
) {
    let transport = started.transport.clone();
    let session_id = started.session_id.clone();
    let prompt_caps = started.prompt_capabilities;
    let waiter = started.waiter;
    let mut exit_fut = Box::pin(async move { Some(waiter.wait().await) });
    let mut closed = false;

    loop {
        if let Some(prompt) = pop_next_prompt(&core, id) {
            let expected_turn = current_turn(&core, id);
            let clean_prompt = crate::transcript::strip_h2_envelope(&prompt.text);
            let wire_text = prepare_acp_prompt(&core, id, expected_turn, &prompt.text, &clean_prompt).await;
            let turn_num = begin_turn(&core, id, &prompt);
            let mut downgraded = false;
            let mut turn_cancelled = false;

            let outcome = loop {
                let (wire_blocks, used_rich) =
                    media::materialize_prompt_blocks(&wire_text, &prompt.attachments, prompt_caps, downgraded);
                let req = SessionPromptParams { session_id: session_id.clone(), prompt: wire_blocks };
                let prompt_fut = transport.request("session/prompt", &req, TURN_TIMEOUT);
                tokio::pin!(prompt_fut);
                let mut cancel_sent = false;
                let mut cancel_retried = false;

                let attempt = loop {
                    let retry_cancel = async {
                        if cancel_sent && !cancel_retried {
                            tokio::time::sleep(Duration::from_millis(60)).await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    };
                    tokio::select! {
                        biased;
                        exited = &mut exit_fut => {
                            finish_exit(&core, id, token, exited);
                            return;
                        }
                        res = &mut prompt_fut => break Some(res),
                        msg = started.inbound_rx.recv() => match msg {
                            Some(Inbound::Update(params)) => {
                                handle_update(&core, id, turn_num, &params);
                            }
                            Some(Inbound::Permission { rpc_id, params }) => {
                                handle_permission(&core, &transport, id, turn_num, rpc_id, &params);
                            }
                            Some(Inbound::Elicitation { rpc_id, params }) => {
                                handle_elicitation(&core, &transport, id, turn_num, rpc_id, &params);
                            }
                            Some(Inbound::CancelRequest(req_id)) => {
                                handle_cancel_request(&core, id, turn_num, &req_id);
                            }
                            Some(Inbound::Stderr(line)) => {
                                record_entry(&core, id, Entry::Stderr { text: line, ts_ms: crate::runtime::now_ms() });
                            }
                            Some(Inbound::Closed) | None => {
                                closed = true;
                                break None;
                            }
                        },
                        cmd = cmd_rx.recv() => match cmd {
                            Some(SessionCommand::WakeInbox) => {}
                            Some(SessionCommand::Interrupt) => {
                                turn_cancelled = true;
                                cancel_pending_perm(&core, id, turn_num);
                                cancel_pending_question(&core, id, turn_num);
                                if !cancel_sent {
                                    let _ = transport.notify("session/cancel", &SessionCancelParams { session_id: session_id.clone() });
                                    cancel_sent = true;
                                }
                            }
                            Some(SessionCommand::Steer(next)) => {
                                turn_cancelled = true;
                                push_front_prompt(&core, id, next);
                                cancel_pending_perm(&core, id, turn_num);
                                cancel_pending_question(&core, id, turn_num);
                                if !cancel_sent {
                                    let _ = transport.notify("session/cancel", &SessionCancelParams { session_id: session_id.clone() });
                                    cancel_sent = true;
                                }
                            }
                            Some(SessionCommand::Signal(sig)) => {
                                transport.signal(sig);
                            }
                            None => {
                                closed = true;
                                break None;
                            }
                        },
                        () = retry_cancel => {
                            cancel_retried = true;
                            let _ = transport.notify("session/cancel", &SessionCancelParams { session_id: session_id.clone() });
                        }
                    }
                };

                if !downgraded
                    && used_rich
                    && !cancel_sent
                    && let Some(Err(ref err)) = attempt
                    && err.is_invalid_params()
                {
                    downgraded = true;
                    continue;
                }
                break attempt;
            };

            if closed {
                break;
            }
            if let Some(res) = outcome {
                if matches!(res, Err(CallError::Closed)) {
                    break;
                }
                // Drain buffered inbound updates delivered alongside prompt completion before snapshotting.
                while let Ok(msg) = started.inbound_rx.try_recv() {
                    match msg {
                        Inbound::Update(params) => handle_update(&core, id, turn_num, &params),
                        Inbound::Stderr(line) => {
                            record_entry(&core, id, Entry::Stderr { text: line, ts_ms: crate::runtime::now_ms() });
                        }
                        _ => {}
                    }
                }
                let is_pair_sub = core.lock().reg.agents.get(&id).is_some_and(|a| is_pair_child_label(&a.labels));
                if !is_pair_sub && session_is_current(&core, id, token) {
                    if acp_turn_may_mutate_files(&core, id, turn_num) {
                        let _ = crate::checkpoint::capture_target_checkpoint(
                            &core,
                            crate::runtime::TargetKey::Agent(id),
                            Some(turn_num),
                            Some(clean_prompt),
                            None,
                            true,
                            true,
                        )
                        .await;
                    } else {
                        let _ = crate::checkpoint::capture_noop_target_checkpoint(
                            &core,
                            crate::runtime::TargetKey::Agent(id),
                            turn_num,
                            Some(clean_prompt),
                            true,
                            true,
                        )
                        .await;
                    }
                }
                let is_cancelled_result = turn_cancelled
                    || res.as_ref().is_ok_and(|val| {
                        serde_json::from_value::<SessionPromptResult>(val.clone())
                            .map(|p| p.stop_reason.eq_ignore_ascii_case("cancelled"))
                            .unwrap_or(false)
                    });
                let ai_verdict = if res.is_ok() && !is_cancelled_result && session_is_current(&core, id, token) {
                    arbitrate_acp_turn_before_finish(&core, id, turn_num).await
                } else {
                    None
                };
                finish_turn(&core, id, turn_num, res, is_cancelled_result, ai_verdict);
            }
            continue;
        }

        if closed {
            break;
        }

        tokio::select! {
            msg = started.inbound_rx.recv() => match msg {
                Some(Inbound::Update(params)) => {
                    let turn_num = current_turn(&core, id);
                    handle_update(&core, id, turn_num, &params);
                }
                Some(Inbound::Permission { rpc_id, params }) => {
                    let turn_num = current_turn(&core, id);
                    handle_permission(&core, &transport, id, turn_num, rpc_id, &params);
                }
                Some(Inbound::Elicitation { rpc_id, params }) => {
                    let turn_num = current_turn(&core, id);
                    handle_elicitation(&core, &transport, id, turn_num, rpc_id, &params);
                }
                Some(Inbound::CancelRequest(req_id)) => {
                    let turn_num = current_turn(&core, id);
                    handle_cancel_request(&core, id, turn_num, &req_id);
                }
                Some(Inbound::Stderr(line)) => {
                    record_entry(&core, id, Entry::Stderr { text: line, ts_ms: crate::runtime::now_ms() });
                }
                Some(Inbound::Closed) | None => {
                    closed = true;
                }
            },
            cmd = cmd_rx.recv() => match cmd {
                Some(SessionCommand::WakeInbox) => {}
                Some(SessionCommand::Steer(next)) => {
                    push_front_prompt(&core, id, next);
                }
                Some(SessionCommand::Interrupt) => {
                    let turn_num = current_turn(&core, id);
                    cancel_pending_perm(&core, id, turn_num);
                    cancel_pending_question(&core, id, turn_num);
                }
                Some(SessionCommand::Signal(sig)) => {
                    transport.signal(sig);
                }
                None => {
                    closed = true;
                }
            },
            exited = &mut exit_fut => {
                finish_exit(&core, id, token, exited);
                return;
            }
        }
    }

    let exited = exit_fut.await;
    finish_exit(&core, id, token, exited);
}

fn session_is_current(core: &Core, id: u32, token: u64) -> bool {
    core.lock().sessions.get(&id).is_some_and(|h| h.token == token)
}

fn is_readonly_tool_kind(tool_kind: Option<&str>) -> bool {
    let kind = tool_kind.unwrap_or("").trim().to_ascii_lowercase();
    matches!(kind.as_str(), "read" | "search" | "fetch" | "think" | "thought" | "switch_mode" | "web")
}

/// Returns `true` when `turn_num` recorded at least one `ToolCall` whose kind could mutate workspace files.
pub(crate) fn turn_entries_may_mutate_files(entries: &[Entry], turn_num: u64) -> bool {
    entries.iter().any(|entry| match entry {
        Entry::ToolCall { turn, tool_kind, .. } if *turn == turn_num => !is_readonly_tool_kind(tool_kind.as_deref()),
        _ => false,
    })
}

fn acp_turn_may_mutate_files(core: &Core, id: u32, turn_num: u64) -> bool {
    let st = core.lock();
    st.transcripts.get(&id).is_some_and(|tr| turn_entries_may_mutate_files(tr.entries(), turn_num))
}

fn should_refresh_turn0(tc: &crate::checkpoint::TargetCheckpoints, turn_num: u64, now_ms: u64) -> bool {
    let Some(turn0) = tc.checkpoints.iter().find(|c| c.turn == 0) else {
        return true;
    };
    if turn_num != 1 || tc.checkpoints.iter().any(|c| c.turn > 0) || turn0.is_manual_bookmark() {
        return false;
    }
    // Skip redundant synchronous Turn 0 recapture when the baseline was just captured during startup.
    now_ms.saturating_sub(turn0.ts_ms) >= TURN0_FRESH_MS
}

async fn prepare_acp_prompt(core: &Arc<Core>, id: u32, turn_num: u64, raw_prompt: &str, clean_prompt: &str) -> String {
    let (addr, acp_sid, is_pair_sub, refresh_turn0, capture_pre_turn, handoff) = {
        let mut st = core.lock();
        let Some((addr, acp_sid, is_pair_sub)) = st
            .reg
            .agents
            .get(&id)
            .map(|a| (a.address.clone(), a.acp_session_id.clone(), is_pair_child_label(&a.labels)))
        else {
            return raw_prompt.to_string();
        };
        let mut tc = core.target_checkpoints(&mut st, &addr);
        tc.cli_kind = Some("acp".into());
        tc.active_turn_prompt = Some(clean_prompt.to_string());
        tc.active_turn_num = Some(turn_num);
        tc.pending_rollback_turn = None;
        let handoff = tc.pending_handoff.take();
        let turn0_is_manual = tc.checkpoints.iter().any(|c| c.turn == 0 && c.is_manual_bookmark());
        let refresh_turn0 = !is_pair_sub && should_refresh_turn0(&tc, turn_num, crate::runtime::now_ms());
        let capture_pre_turn = !is_pair_sub && !refresh_turn0 && (turn_num > 1 || (turn_num == 1 && turn0_is_manual));
        core.save_target_checkpoints(&mut st, tc);
        (addr, acp_sid, is_pair_sub, refresh_turn0, capture_pre_turn, handoff)
    };

    if refresh_turn0 {
        let _ = crate::checkpoint::capture_target_checkpoint(
            core,
            crate::runtime::TargetKey::Agent(id),
            Some(0),
            None,
            None,
            false,
            false,
        )
        .await;
    } else if capture_pre_turn {
        let _ =
            crate::checkpoint::capture_pre_turn_baseline(core, crate::runtime::TargetKey::Agent(id), turn_num).await;
    }

    let pair_ctx = if is_pair_sub {
        None
    } else {
        core.pair.take_turn_context(core, &addr, acp_sid.as_deref(), true, Some(clean_prompt))
    };
    let mut parts: Vec<&str> = Vec::new();
    if let Some(ref h) = handoff
        && !h.is_empty()
    {
        parts.push(h.as_str());
    }
    if let Some(ref pc) = pair_ctx
        && !pc.is_empty()
    {
        parts.push(pc.as_str());
    }
    if parts.is_empty() {
        raw_prompt.to_string()
    } else {
        parts.push(raw_prompt);
        parts.join("\n\n")
    }
}

fn finish_exit(core: &Arc<Core>, id: u32, token: u64, exited: Option<std::io::Result<std::process::ExitStatus>>) {
    let exit = match exited {
        Some(Ok(status)) => Exit { code: status.code(), signal: platform::exit_signal(&status) },
        Some(Err(_)) | None => Exit { code: None, signal: None },
    };
    let mut st = core.lock();
    if st.sessions.get(&id).is_none_or(|h| h.token != token) {
        return;
    }
    core.finish(&mut st, id, exit);
}

/// Rolls back a headless ACP `a*` agent by rebuilding a clean session first, optionally restoring
/// workspace files to `to_turn`, and rewinding the transcript with a bounded portable handoff.
pub async fn rollback_acp_agent(
    core: &Arc<Core>,
    id: u32,
    to_turn: u64,
    restore_files: bool,
    confirm: bool,
) -> Result<crate::checkpoint::CheckpointRollbackResult, RpcError> {
    let (
        addr,
        cwd,
        argv,
        restart_env,
        system_prompt,
        model,
        mode,
        config_overrides,
        inject_mcp,
        mcp_profile,
        skip_perms,
        current_turn,
        target_ref,
        prev_acp_sid,
        can_load,
        agent_info,
    ) = {
        let mut st = core.lock();
        let Some(a) = st.reg.agents.get(&id).cloned() else {
            return Err(RpcError::new(
                "not_found",
                format!("agent id {id} not found"),
                "run `h2 list` to inspect active agents",
            ));
        };
        if !a.is_live() {
            return Err(RpcError::new(
                "unavailable",
                format!("{} has finished; only live agents can roll back", a.address),
                "start a new agent or inspect its existing checkpoints",
            ));
        }
        if a.status.as_ref().is_some_and(|s| s.state == "working") {
            return Err(RpcError::new(
                "busy",
                format!("{} is currently working; interrupt it before rolling back", a.address),
                format!("run `h2 interrupt {}` first", a.address),
            ));
        }
        let tc = core.target_checkpoints(&mut st, &a.address);
        let max_ckpt_turn = tc.checkpoints.iter().map(|c| c.turn).max().unwrap_or(0);
        if to_turn > a.turn.max(max_ckpt_turn) {
            return Err(RpcError::invalid_params(format!(
                "cannot roll back {} to turn {to_turn} beyond turn {}",
                a.address,
                a.turn.max(max_ckpt_turn)
            )));
        }
        let target_ref = tc.checkpoints.iter().find(|c| c.turn == to_turn).map(|c| c.ref_name.clone());
        let skip_perms = a.permission_mode == permissions::PermissionMode::ApproveAll;
        let mcp_profile = a.labels.contains_key("drove.worker").then(|| "drove-worker".to_string());
        (
            a.address,
            a.cwd,
            a.argv,
            a.restart_env,
            a.system_prompt,
            a.model,
            a.mode,
            a.config_overrides,
            a.inject_mcp,
            mcp_profile,
            skip_perms,
            a.turn,
            target_ref,
            a.acp_session_id,
            a.can_load_session,
            a.agent_info,
        )
    };

    let repo = crate::checkpoint::probe_repo(std::path::Path::new(&cwd));
    if restore_files {
        let Some(ref r) = repo else {
            return Err(RpcError::invalid_params(format!(
                "workspace `{cwd}` is not a Git repository; pass --no-files"
            )));
        };
        if target_ref.is_none() {
            return Err(RpcError::invalid_params(format!("no checkpoint found for {} at turn {to_turn}", addr)));
        }
        let live_snapshot = {
            let st = core.lock();
            crate::checkpoint_safety::snapshot_live_targets(&st)
        };
        crate::checkpoint_safety::enforce_restore_safety(&addr, r, &live_snapshot, confirm)?;
    }

    // Attempt native Claude/Codex JSONL fork when rolling back to `to_turn > 0` so `session/load`
    // restores exact provider session memory (falling back cleanly to fresh session + handoff otherwise).
    let forked_sid: Option<String> = if to_turn > 0
        && let Some(ref prev_sid) = prev_acp_sid
    {
        let is_claude = presets::is_claude_agent(agent_info.as_deref(), &argv);
        let is_codex = !is_claude
            && (argv.iter().any(|s| s.to_ascii_lowercase().contains("codex"))
                || agent_info.as_deref().is_some_and(|s| s.to_ascii_lowercase().contains("codex")));
        if is_claude || is_codex {
            let cwd_c = cwd.clone();
            let sid_c = prev_sid.clone();
            let fork_uuid = crate::checkpoint::random_uuid_v4();
            let fork_uuid_c = fork_uuid.clone();
            let ok = tokio::task::spawn_blocking(move || -> bool {
                if is_claude {
                    crate::pty_adapters::find_claude_session_file(&cwd_c, &sid_c)
                        .and_then(|src| crate::pty_adapters::fork_claude_jsonl(&src, to_turn, &fork_uuid_c).ok())
                        .is_some()
                } else {
                    crate::pty_adapters::find_codex_rollout_by_sid(&cwd_c, &sid_c)
                        .and_then(|src| crate::pty_adapters::fork_codex_jsonl(&src, to_turn, &fork_uuid_c).ok())
                        .is_some()
                }
            })
            .await
            .unwrap_or(false);
            ok.then_some(fork_uuid)
        } else {
            None
        }
    } else {
        None
    };

    // Session-first rebuild: spawn a clean ACP session BEFORE mutating disk files or history.
    let base_env = platform::program_env().await;
    let env = crate::api::child_env(base_env, restart_env);
    let (env, scope) = crate::api::agent_env(core, id, &cwd, env);
    let mcp_exe = crate::client::exe_path().map(|p| p.display().to_string()).unwrap_or_else(|| "herdr2".into());
    let spec = SpawnSpec {
        address: addr.clone(),
        argv,
        env,
        cwd: cwd.clone(),
        resume_session_id: forked_sid.clone(),
        can_load_session: can_load || forked_sid.is_some(),
        system_prompt,
        fallback_handoff_context: None,
        model,
        mode,
        dangerously_skip_permissions: skip_perms,
        config_overrides,
        inject_mcp,
        mcp_profile,
        mcp_exe,
        socket: core.paths.socket.display().to_string(),
        handshake_timeout: None,
    };
    let started = spawn_session(spec).await?;

    let slug = core.session_slug();
    if let Some(ref r) = repo {
        let _guard = core.repo_ckpt_lock(&r.toplevel).lock_owned().await;
        let r_clone = r.clone();
        let ref_to_restore = target_ref.clone();
        let cwd_path = std::path::PathBuf::from(&cwd);
        let addr_clone = addr.clone();
        let slug_clone = slug.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            if restore_files && let Some(ref ref_name) = ref_to_restore {
                crate::checkpoint::restore_checkpoint(&r_clone, ref_name, Some(&cwd_path))?;
            }
            let _ = crate::checkpoint::delete_checkpoint_refs_after(&r_clone, &slug_clone, &addr_clone, to_turn);
            Ok(())
        })
        .await
        .map_err(|e| RpcError::internal(format!("rollback task failed: {e}")))?
        .map_err(RpcError::internal)?;
    }

    let (old_handle, restored_prompt) = {
        let mut st = core.lock();
        if !st.reg.agents.get(&id).is_some_and(|a| a.is_live()) {
            started.transport.kill();
            return Err(RpcError::new("unavailable", format!("{addr} exited during rollback"), ""));
        }

        let old_handle = st.sessions.remove(&id);
        st.inboxes.remove(&id);
        st.pending_perms.remove(&id);
        st.pending_questions.remove(&id);

        let acp_sid = started.session_id.clone();
        let used_native_load = forked_sid.as_deref() == Some(acp_sid.as_str());
        let can_load = started.can_load_session;
        let prompt_caps = started.prompt_capabilities;
        let agent_info = started.agent_info.clone();
        let config_options = started.config_options.clone();
        let available_commands = started.available_commands.clone();
        let context_usage = started.context_usage;

        let new_handle = spawn_actor(Arc::clone(core), id, started);
        let new_pid = new_handle.transport.pid();
        st.sessions.insert(id, new_handle);

        let tr_path = crate::transcript::path(&core.paths.state, &addr);
        let mut tr = st
            .transcripts
            .remove(&id)
            .unwrap_or_else(|| crate::transcript::load(&core.paths.state, &addr).unwrap_or_default());
        let handoff = if to_turn > 0 && !used_native_load {
            crate::transcript::build_portable_handoff(tr.entries(), to_turn, 24 * 1024)
        } else {
            None
        };
        let restored_prompt = tr.rewind_to_turn(&tr_path, to_turn, restore_files, crate::runtime::now_ms());
        st.transcripts.insert(id, tr);

        let mut tc = core.target_checkpoints(&mut st, &addr);
        tc.cli_kind = Some("acp".into());
        tc.pending_handoff = handoff;
        tc.pending_rollback_turn = if to_turn == 0 { None } else { Some(to_turn) };
        tc.active_turn_prompt = None;
        tc.active_turn_num = None;
        tc.checkpoints.retain(|c| c.turn <= to_turn);
        tc.pre_turn_refs.retain(|&t, _| t <= to_turn);
        core.save_target_checkpoints(&mut st, tc);

        if let Some(a) = st.reg.agents.get_mut(&id) {
            a.pid = new_pid;
            a.scope = Some(scope);
            a.acp_session_id = Some(acp_sid);
            a.can_load_session = can_load;
            a.prompt_capabilities = Some(prompt_caps);
            a.config_options = config_options;
            if !available_commands.is_empty() {
                a.available_commands = available_commands;
            }
            if let Some(info) = agent_info {
                a.agent_info = Some(info);
            }
            if let Some(usage) = context_usage {
                a.context_usage = Some(usage);
            }
            a.inbox_len = 0;
            a.inbox.clear();
            a.pending_permission = None;
            a.pending_question = None;
            a.program_started_ms = Some(crate::runtime::now_ms());
            sync_config_to_agent(a);
            let _ = crate::status::apply(a, &StatusReport::root("idle"));
            a.turn = to_turn.min(current_turn.max(to_turn));
        }
        core.clear_manual_status_agent(&mut st, id);

        let public = serde_json::to_value(crate::agents::Public(st.reg.agents[&id].clone())).unwrap_or_default();
        let rewind_entry = st.transcripts.get(&id).and_then(|t| t.entries().last()).cloned();
        core.emit(&mut st, "restarted", id, public);
        if let Some(entry) = rewind_entry {
            core.emit(&mut st, "transcript", id, json!({ "entry": entry }));
        }
        core.emit(&mut st, "checkpoint", id, json!({ "rewound_to": to_turn, "restored_files": restore_files }));
        core.save(&st);
        core.changed.notify_waiters();
        (old_handle, restored_prompt)
    };

    if let Some(old) = old_handle {
        old.transport.kill();
    }

    Ok(crate::checkpoint::CheckpointRollbackResult {
        target: addr,
        turn: to_turn,
        restored_files: restore_files,
        rewound_session: true,
        restored_prompt,
    })
}

fn pop_next_prompt(core: &Core, id: u32) -> Option<QueuedPrompt> {
    let mut st = core.lock();
    if st.stopping
        || core.restart.load(std::sync::atomic::Ordering::SeqCst)
        || crate::platform::host_shutdown_in_progress()
        || !st.reg.agents.get(&id).is_some_and(|a| a.is_live())
    {
        return None;
    }
    let prompt = st.inboxes.get_mut(&id).and_then(|q| q.pop_front());
    if st.inboxes.get(&id).is_some_and(std::collections::VecDeque::is_empty) {
        st.inboxes.remove(&id);
    }
    if prompt.is_some() {
        core.sync_inbox(&mut st, id, true);
        core.apply_status(&mut st, id, &StatusReport::root("working"));
        core.save_soon();
    }
    prompt
}

fn push_front_prompt(core: &Core, id: u32, prompt: QueuedPrompt) {
    let mut st = core.lock();
    st.inboxes.entry(id).or_default().push_front(prompt);
    core.sync_inbox(&mut st, id, true);
    core.save_soon();
}

fn current_turn(core: &Core, id: u32) -> u64 {
    core.lock().reg.agents.get(&id).map_or(1, |a| a.turn + 1)
}

fn begin_turn(core: &Core, id: u32, prompt: &QueuedPrompt) -> u64 {
    let mut st = core.lock();
    let turn_num = st.reg.agents.get(&id).map_or(1, |a| a.turn + 1);
    let entry = Entry::User {
        turn: turn_num,
        from: prompt.from.clone(),
        text: prompt.text.clone(),
        attachments: prompt.attachments.clone(),
        ts_ms: crate::runtime::now_ms(),
    };
    core.record_transcript(&mut st, id, entry);
    let preserve_title = crate::ai::digest::is_followup_meta_prompt(&prompt.text);
    core.apply_status(&mut st, id, &StatusReport::root("working"));
    core.refresh_agent_digest_deterministic(&mut st, id, preserve_title);
    drop(st);
    core.spawn_agent_digest_ai(id, Duration::from_secs(2));
    turn_num
}

async fn arbitrate_acp_turn_before_finish(
    core: &Core,
    id: u32,
    turn_num: u64,
) -> Option<crate::ai::ClassifyTerminalStateResult> {
    if !core.ai.status_arbitration_enabled() {
        return None;
    }
    let snapshot = {
        let st = core.lock();
        let a = st.reg.agents.get(&id).filter(|a| a.is_live())?;
        if a.labels.contains_key("drove.worker")
            || a.pending_permission.is_some()
            || a.pending_question.is_some()
            || st.inboxes.get(&id).is_some_and(|q| !q.is_empty())
        {
            return None;
        }
        let entries = st.transcripts.get(&id).map(|t| t.entries()).unwrap_or(&[]);
        if crate::status::acp_turn_has_pending_question_tool(entries, turn_num) {
            return None;
        }
        let assistant_text = crate::status::acp_turn_assistant_text(entries, turn_num);
        if assistant_text.trim().is_empty() {
            return None;
        }
        let last_user_prompt = entries.iter().rev().find_map(|e| match e {
            Entry::User { turn, text, .. } if *turn == turn_num => Some(crate::transcript::strip_h2_envelope(text)),
            _ => None,
        });
        let is_zh = crate::ai::digest::entries_prefer_zh(entries);
        let program = a.agent.clone().unwrap_or_else(|| "acp".into());
        (program, last_user_prompt, assistant_text, is_zh)
    };
    let (program, last_user_prompt, assistant_text, is_zh) = snapshot;
    Some(
        crate::ai::classify_acp_turn_state(
            &core.ai,
            &program,
            last_user_prompt.as_deref(),
            &assistant_text,
            Some(if is_zh { "zh" } else { "en" }),
        )
        .await,
    )
}

fn settle_turn_tools(core: &Core, st: &mut crate::runtime::State, id: u32, turn_num: u64, final_status: &str) {
    let ts_ms = crate::runtime::now_ms();
    let Some(tr) = st.transcripts.get_mut(&id) else {
        return;
    };
    let updated = tr.settle_turn_tool_calls(turn_num, final_status, ts_ms);
    if updated.is_empty() {
        return;
    }
    let addr = crate::agents::address(id);
    for entry in updated {
        let _ = crate::transcript::append_disk(&core.paths.state, &addr, &entry);
        let payload = serde_json::to_value(&entry).unwrap_or_default();
        core.emit(st, "transcript", id, payload);
    }
}

fn finish_turn(
    core: &Core,
    id: u32,
    turn_num: u64,
    res: Result<Value, CallError>,
    turn_cancelled: bool,
    ai_verdict: Option<crate::ai::ClassifyTerminalStateResult>,
) {
    let mut st = core.lock();
    st.pending_perms.remove(&id);
    st.pending_questions.remove(&id);
    if let Some(a) = st.reg.agents.get_mut(&id) {
        a.pending_permission = None;
        a.pending_question = None;
    }
    let mut turn_err = None;
    let mut turn_usage_detail = None;
    let mut turn_was_cancelled = turn_cancelled;
    let mut ai_digest: Option<(Option<String>, Option<String>)> = None;
    match res {
        Ok(val) => {
            turn_usage_detail = proto::extract_prompt_result_usage(&val);
            let parsed: SessionPromptResult = serde_json::from_value(val).unwrap_or_default();
            let cancelled = turn_cancelled || parsed.stop_reason.eq_ignore_ascii_case("cancelled");
            turn_was_cancelled = cancelled;
            let is_drove_worker = st.reg.agents.get(&id).is_some_and(|a| a.labels.contains_key("drove.worker"));
            let has_queued_inbox = st.inboxes.get(&id).is_some_and(|q| !q.is_empty());
            let (pending_q_tool, question_summary) = {
                let entries = st.transcripts.get(&id).map(|t| t.entries()).unwrap_or(&[]);
                let pq = !cancelled
                    && !is_drove_worker
                    && crate::status::acp_turn_has_pending_question_tool(entries, turn_num);
                let qs = if cancelled || is_drove_worker {
                    None
                } else {
                    crate::status::detect_acp_turn_needs_user_input(entries, turn_num)
                };
                (pq, qs)
            };
            settle_turn_tools(core, &mut st, id, turn_num, if cancelled { "cancelled" } else { "completed" });
            if pending_q_tool && !has_queued_inbox {
                core.apply_status(
                    &mut st,
                    id,
                    &StatusReport {
                        state: "blocked",
                        kind: Some("question"),
                        message: question_summary.unwrap_or_default(),
                        ..StatusReport::root("blocked")
                    },
                );
            } else if has_queued_inbox {
                core.apply_status(&mut st, id, &StatusReport::root("idle"));
            } else if let Some(verdict) = ai_verdict.filter(|v| v.used_ai) {
                if verdict.accepted {
                    if verdict.semantic_title.is_some() || verdict.micro_summary.is_some() {
                        ai_digest = Some((verdict.semantic_title, verdict.micro_summary));
                    }
                    match verdict.state.as_deref() {
                        Some("blocked") => {
                            let kind = match verdict.kind.as_deref() {
                                Some("permission") => Some("permission"),
                                Some("auth") => Some("auth"),
                                _ => Some("question"),
                            };
                            let msg = verdict.summary.or(question_summary).unwrap_or_default();
                            core.apply_status(
                                &mut st,
                                id,
                                &StatusReport { state: "blocked", kind, message: msg, ..StatusReport::root("blocked") },
                            );
                        }
                        Some("error") => {
                            let msg = verdict.summary.unwrap_or_default();
                            core.apply_status(
                                &mut st,
                                id,
                                &StatusReport { state: "error", message: msg, ..StatusReport::root("error") },
                            );
                        }
                        _ => {
                            let msg = verdict.summary.unwrap_or_default();
                            core.apply_status(
                                &mut st,
                                id,
                                &StatusReport { state: "idle", message: msg, ..StatusReport::root("idle") },
                            );
                        }
                    }
                } else {
                    core.apply_status(&mut st, id, &StatusReport::root("idle"));
                }
            } else if let Some(msg) = question_summary {
                core.apply_status(
                    &mut st,
                    id,
                    &StatusReport {
                        state: "blocked",
                        kind: Some("question"),
                        message: msg,
                        ..StatusReport::root("blocked")
                    },
                );
            } else {
                core.apply_status(&mut st, id, &StatusReport::root("idle"));
            }
        }
        Err(err) => {
            settle_turn_tools(core, &mut st, id, turn_num, "failed");
            let msg = match err {
                CallError::Rpc(e) => e.message,
                CallError::Timeout => "ACP turn timed out".into(),
                CallError::Closed => "agent closed stdio during turn".into(),
                CallError::Io(e) => e,
            };
            turn_err = Some(msg.clone());
            core.record_transcript(
                &mut st,
                id,
                Entry::Error { turn: turn_num, message: msg.clone(), ts_ms: crate::runtime::now_ms() },
            );
            core.apply_status(
                &mut st,
                id,
                &StatusReport { state: "error", message: msg, ..StatusReport::root("error") },
            );
        }
    }
    let mut pair_sub_usage = None;
    if let Some(a) = st.reg.agents.get(&id) {
        if let Some(wid) = a.labels.get("drove.worker") {
            let _ = core.drove.pool_tx.send(crate::drove::pool::PoolSignal::TurnFinished {
                worker_id: wid.clone(),
                agent_id: id,
                turn_num,
                error: turn_err,
                usage: a.context_usage,
                detail: turn_usage_detail,
            });
        }
        if is_pair_child_label(&a.labels) {
            pair_sub_usage = Some((a.context_usage, turn_usage_detail));
        }
    }
    if let Some((ctx_u, detail_u)) = pair_sub_usage {
        core.pair.record_sub_turn_outcome(id, turn_num, ctx_u, detail_u, turn_was_cancelled);
    }
    core.refresh_agent_digest_deterministic(&mut st, id, true);
    if let Some((sem_title, micro)) = ai_digest {
        core.apply_digest(&mut st, id, sem_title, micro, true);
    }
    drop(st);
    core.spawn_agent_digest_ai(id, Duration::from_secs(3));
}

fn handle_update(core: &Core, id: u32, turn_num: u64, params: &Value) {
    let Some((_, update)) = parse_session_update(params) else {
        return;
    };
    let ts_ms = crate::runtime::now_ms();
    let entry = match update {
        ParsedUpdate::AssistantChunk(text) => Entry::Assistant { turn: turn_num, text, attachments: Vec::new(), ts_ms },
        ParsedUpdate::AssistantBlocks(blocks) => {
            let (text, attachments) = media::stage_output_blocks(&core.paths.state, id, "out", &blocks);
            if text.is_empty() && attachments.is_empty() {
                return;
            }
            Entry::Assistant { turn: turn_num, text, attachments, ts_ms }
        }
        ParsedUpdate::ThoughtChunk(text) => Entry::Thought { turn: turn_num, text, ts_ms },
        ParsedUpdate::UserChunk(_) => return,
        ParsedUpdate::ToolCall { id: tc_id, title, kind, status, detail, content } => {
            let (_, attachments) = if content.is_empty() {
                (String::new(), Vec::new())
            } else {
                media::stage_output_blocks(&core.paths.state, id, "tool", &content)
            };
            Entry::ToolCall { turn: turn_num, id: tc_id, title, tool_kind: kind, status, detail, attachments, ts_ms }
        }
        ParsedUpdate::Plan(items) => Entry::Plan { turn: turn_num, items, ts_ms },
        ParsedUpdate::ConfigOptions(opts) => {
            let mut st = core.lock();
            if let Some(a) = st.reg.agents.get_mut(&id) {
                a.config_options = opts;
                sync_config_to_agent(a);
                let data = config_event_data(a);
                core.emit(&mut st, "config", id, data);
                core.save(&st);
            }
            return;
        }
        ParsedUpdate::AvailableCommands(cmds) => {
            let mut st = core.lock();
            if let Some(a) = st.reg.agents.get_mut(&id)
                && a.available_commands != cmds
            {
                a.available_commands = cmds;
                let data = json!({ "available_commands": a.available_commands });
                core.emit(&mut st, "commands", id, data);
                core.save_soon();
            }
            return;
        }
        ParsedUpdate::CurrentMode(mode_id) => {
            let mut st = core.lock();
            if let Some(a) = st.reg.agents.get_mut(&id) {
                let val = json!(mode_id);
                if crate::permissions::is_bypass_mode_id(&mode_id) {
                    a.permission_mode = crate::permissions::PermissionMode::ApproveAll;
                }
                a.mode = Some(mode_id);
                patch_config_value(&mut a.config_options, "mode", &val);
                let data = config_event_data(a);
                core.emit(&mut st, "config", id, data);
                core.save(&st);
            }
            return;
        }
        ParsedUpdate::Usage(usage) => {
            let mut detail = proto::extract_usage_update_detail(params);
            let mut drove_wid = None;
            let mut is_pair_sub = false;
            let mut effective_usage = usage;
            {
                let mut st = core.lock();
                if let Some(a) = st.reg.agents.get_mut(&id) {
                    let prev = a.context_usage;
                    effective_usage = AcpContextUsage::merge(prev, usage);
                    drove_wid = a.labels.get("drove.worker").cloned();
                    is_pair_sub = is_pair_child_label(&a.labels);
                    if prev != Some(effective_usage) {
                        a.context_usage = Some(effective_usage);
                        core.emit(
                            &mut st,
                            "usage",
                            id,
                            json!({ "used": effective_usage.used, "size": effective_usage.size }),
                        );
                        core.save(&st);
                        core.changed.notify_waiters();
                    }
                }
            }
            if let Some(d) = detail.as_mut()
                && d.context.is_some()
            {
                d.context = Some(effective_usage);
            }
            if is_pair_sub {
                core.pair.record_sub_turn_usage(id, turn_num, Some(effective_usage), detail);
            }
            if let Some(worker_id) = drove_wid {
                let _ = core.drove.pool_tx.send(crate::drove::pool::PoolSignal::UsageUpdated {
                    worker_id,
                    turn_num: Some(turn_num),
                    usage: Some(effective_usage),
                    detail,
                });
            }
            return;
        }
        ParsedUpdate::Other => {
            if let Some(detail) = proto::extract_usage_update_detail(params) {
                let (drove_wid, is_pair_sub) = {
                    let st = core.lock();
                    let a = st.reg.agents.get(&id);
                    (
                        a.and_then(|a| a.labels.get("drove.worker").cloned()),
                        a.is_some_and(|a| is_pair_child_label(&a.labels)),
                    )
                };
                if is_pair_sub {
                    core.pair.record_sub_turn_usage(id, turn_num, detail.context, Some(detail));
                }
                if let Some(worker_id) = drove_wid {
                    let _ = core.drove.pool_tx.send(crate::drove::pool::PoolSignal::UsageUpdated {
                        worker_id,
                        turn_num: Some(turn_num),
                        usage: detail.context,
                        detail: Some(detail),
                    });
                }
            }
            return;
        }
    };
    record_entry(core, id, entry);
}

fn decide_drove_worker_permission(
    agent: &crate::agents::Agent,
    parsed: &proto::ParsedPermission,
    raw_params: &Value,
) -> Option<(Decision, Option<String>)> {
    // Hard readonly tool gating applies to Drove readonly workers (`drove.access=readonly`);
    // Pair reviewers run with prompt-level read-only discipline so remote/MCP reads & diagnostics are never blocked.
    let access_raw = agent.labels.get("drove.access")?.as_str();
    let title_low = parsed.title.to_ascii_lowercase();
    let is_drove_mcp = title_low.contains("drove_finish")
        || title_low.contains("drove_ask")
        || title_low.contains("drove_context")
        || title_low.contains("drove worker");
    if is_drove_mcp {
        let dec = permissions::pick_approve(&parsed.options, None).map_or(Decision::AutoCancel, Decision::AutoSelect);
        return Some((dec, None));
    }

    match access_raw {
        "readonly" => {
            if permissions::is_read_only_kind(parsed.kind.as_deref()) {
                let dec =
                    permissions::pick_approve(&parsed.options, None).map_or(Decision::AutoCancel, Decision::AutoSelect);
                Some((dec, None))
            } else {
                let dec =
                    permissions::pick_deny(&parsed.options, None).map_or(Decision::AutoCancel, Decision::AutoSelect);
                Some((
                    dec,
                    Some(format!("Blocked by Drove readonly guardrail on `{}` ({:?})", parsed.title, parsed.kind)),
                ))
            }
        }
        "scoped_write" => {
            let is_write_kind = parsed.kind.as_deref().is_some_and(|k| {
                matches!(k.trim().to_ascii_lowercase().as_str(), "edit" | "write" | "modify" | "delete")
            });
            let target_paths = crate::drove::roles::extract_tool_target_paths(raw_params);
            if is_write_kind || !target_paths.is_empty() {
                let allowed: Vec<String> = agent
                    .labels
                    .get("drove.allowed_paths")
                    .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
                    .unwrap_or_default();
                if let Err(reason) = crate::drove::roles::check_pre_tool_paths(
                    &agent.cwd,
                    crate::drove::types::RoleAccessMode::ScopedWrite,
                    &allowed,
                    &target_paths,
                ) {
                    let dec = permissions::pick_deny(&parsed.options, None)
                        .map_or(Decision::AutoCancel, Decision::AutoSelect);
                    return Some((dec, Some(reason)));
                }
            }
            let dec =
                permissions::pick_approve(&parsed.options, None).map_or(Decision::AutoCancel, Decision::AutoSelect);
            Some((dec, None))
        }
        _ => None,
    }
}

fn handle_permission(core: &Core, transport: &Transport, id: u32, turn_num: u64, rpc_id: Value, params: &Value) {
    let Some(parsed) = parse_request_permission(params) else {
        transport.reply_error(rpc_id, -32602, "invalid session/request_permission params");
        return;
    };
    let mut st = core.lock();
    let (decision, guard_note, worker_id_opt) = if let Some(a) = st.reg.agents.get(&id) {
        let wid = a.labels.get("drove.worker").cloned();
        if let Some((dec, note)) = decide_drove_worker_permission(a, &parsed, params) {
            (dec, note, wid)
        } else {
            (permissions::decide(a.permission_mode, parsed.kind.as_deref(), &parsed.options), None, wid)
        }
    } else {
        (
            permissions::decide(permissions::PermissionMode::default(), parsed.kind.as_deref(), &parsed.options),
            None,
            None,
        )
    };
    let ts_ms = crate::runtime::now_ms();

    if let (Some(note), Some(wid)) = (&guard_note, worker_id_opt) {
        let _ = core.drove.pool_tx.send(crate::drove::pool::PoolSignal::Transcript {
            worker_id: wid,
            entry: Entry::Error { turn: turn_num, message: note.clone(), ts_ms },
        });
    }

    match decision {
        Decision::AutoSelect(opt_id) => {
            transport.reply_result(rpc_id, permission_selected(&opt_id));
            core.record_transcript(
                &mut st,
                id,
                Entry::Permission {
                    turn: turn_num,
                    title: parsed.title,
                    outcome: format!("auto-selected ({opt_id})"),
                    ts_ms,
                },
            );
        }
        Decision::AutoCancel => {
            transport.reply_result(rpc_id, permission_cancelled());
            core.record_transcript(
                &mut st,
                id,
                Entry::Permission { turn: turn_num, title: parsed.title, outcome: "auto-denied".into(), ts_ms },
            );
        }
        Decision::AskUser => {
            let request_id = format!("perm-{}-{}", id, platform::random_hex().get(..8).unwrap_or("0"));
            let public = PublicPermission {
                request_id: request_id.clone(),
                session_id: parsed.session_id,
                title: parsed.title.clone(),
                kind: parsed.kind.clone(),
                options: parsed.options.clone(),
            };
            st.pending_perms.insert(
                id,
                PendingPermission {
                    request_id,
                    rpc_id,
                    title: parsed.title.clone(),
                    options: parsed.options,
                    transport: transport.clone(),
                    turn: turn_num,
                },
            );
            if let Some(a) = st.reg.agents.get_mut(&id) {
                a.pending_permission = Some(public);
            }
            core.record_transcript(
                &mut st,
                id,
                Entry::Permission { turn: turn_num, title: parsed.title.clone(), outcome: "pending".into(), ts_ms },
            );
            core.apply_status(
                &mut st,
                id,
                &StatusReport {
                    state: "blocked",
                    kind: Some("permission"),
                    progress: None,
                    id: String::new(),
                    app: String::new(),
                    title: parsed.title,
                    message: "approval needed (`h2 approve` or `h2 deny`)".into(),
                },
            );
            core.refresh_agent_digest_deterministic(&mut st, id, true);
            drop(st);
            core.spawn_agent_digest_ai(id, Duration::from_secs(5));
        }
    }
}

fn is_generic_question_tool_title(title: &str) -> bool {
    let low = title.trim().to_ascii_lowercase();
    low.is_empty()
        || matches!(
            low.as_str(),
            "ask_question"
                | "run ask_question"
                | "askuserquestion"
                | "run askuserquestion"
                | "ask_user_question"
                | "request_user_input"
                | "asking for your input"
                | "asking question"
                | "tool call"
        )
}

fn handle_elicitation(core: &Core, transport: &Transport, id: u32, turn_num: u64, rpc_id: Value, params: &Value) {
    let Some(parsed) = parse_create_elicitation(params) else {
        transport.reply_error(rpc_id, -32602, "unsupported or invalid elicitation/create params");
        return;
    };
    let mut st = core.lock();
    let auto_cancel = st.reg.agents.get(&id).is_some_and(|a| {
        a.labels.contains_key("drove.worker") || a.permission_mode == permissions::PermissionMode::DenyAll
    });
    if auto_cancel {
        transport.reply_result(rpc_id, elicitation_cancelled());
        return;
    }

    let request_id = format!("q-{}-{}", id, platform::random_hex().get(..8).unwrap_or("0"));
    let existing_tc = st.transcripts.get(&id).and_then(|tr| {
        tr.entries().iter().rev().find_map(|e| match e {
            Entry::ToolCall { turn, id: eid, title, tool_kind, .. } if *turn == turn_num => {
                if let Some(ref want_id) = parsed.tool_call_id
                    && !eid.is_empty()
                    && eid == want_id
                {
                    return Some((eid.clone(), title.clone()));
                }
                let low_t = title.to_ascii_lowercase();
                let low_k = tool_kind.as_deref().unwrap_or("").to_ascii_lowercase();
                if crate::status::is_question_tool_name(&low_t) || crate::status::is_question_tool_name(&low_k) {
                    Some((eid.clone(), title.clone()))
                } else {
                    None
                }
            }
            _ => None,
        })
    });
    let (tc_id, next_title) = match existing_tc {
        Some((eid, old_title)) => {
            let resolved_id = if !eid.is_empty() {
                eid
            } else {
                parsed.tool_call_id.clone().unwrap_or_else(|| format!("ask-{request_id}"))
            };
            let title = if is_generic_question_tool_title(&old_title) {
                format_asking_tool_title(&parsed.title)
            } else {
                old_title
            };
            (resolved_id, title)
        }
        None => (
            parsed.tool_call_id.clone().unwrap_or_else(|| format!("ask-{request_id}")),
            format_asking_tool_title(&parsed.title),
        ),
    };

    let public = PublicQuestion {
        request_id: request_id.clone(),
        session_id: parsed.session_id,
        tool_call_id: Some(tc_id.clone()),
        title: parsed.title.clone(),
        questions: parsed.questions,
    };
    st.pending_questions.insert(
        id,
        PendingQuestion {
            request_id,
            rpc_id,
            tool_call_id: Some(tc_id.clone()),
            question: public.clone(),
            transport: transport.clone(),
            turn: turn_num,
        },
    );
    if let Some(a) = st.reg.agents.get_mut(&id) {
        a.pending_question = Some(public);
    }
    core.record_transcript(
        &mut st,
        id,
        Entry::ToolCall {
            turn: turn_num,
            id: tc_id,
            title: next_title,
            tool_kind: Some("ask_question".into()),
            status: "waiting".into(),
            detail: None,
            attachments: Vec::new(),
            ts_ms: crate::runtime::now_ms(),
        },
    );
    core.apply_status(
        &mut st,
        id,
        &StatusReport {
            state: "blocked",
            kind: Some("question"),
            progress: None,
            id: String::new(),
            app: String::new(),
            title: parsed.title,
            message: "question waiting for user response".into(),
        },
    );
    core.refresh_agent_digest_deterministic(&mut st, id, true);
    drop(st);
    core.spawn_agent_digest_ai(id, Duration::from_secs(5));
}

fn cancel_pending_question(core: &Core, id: u32, turn_num: u64) {
    let mut st = core.lock();
    if let Some(pending) = st.pending_questions.remove(&id) {
        pending.transport.reply_result(pending.rpc_id, elicitation_cancelled());
        if let Some(a) = st.reg.agents.get_mut(&id) {
            a.pending_question = None;
        }
        if let Some(tc_id) = pending.tool_call_id {
            core.record_transcript(
                &mut st,
                id,
                Entry::ToolCall {
                    turn: turn_num,
                    id: tc_id,
                    title: String::new(),
                    tool_kind: Some("ask_question".into()),
                    status: "cancelled".into(),
                    detail: None,
                    attachments: Vec::new(),
                    ts_ms: crate::runtime::now_ms(),
                },
            );
        }
    }
}

fn handle_cancel_request(core: &Core, id: u32, turn_num: u64, req_id: &Value) {
    let mut st = core.lock();
    if st.pending_perms.get(&id).is_some_and(|p| p.rpc_id == *req_id) {
        if let Some(pending) = st.pending_perms.remove(&id) {
            pending.transport.reply_result(pending.rpc_id, permission_cancelled());
            if let Some(a) = st.reg.agents.get_mut(&id) {
                a.pending_permission = None;
            }
            core.record_transcript(
                &mut st,
                id,
                Entry::Permission {
                    turn: turn_num,
                    title: pending.title,
                    outcome: "cancelled".into(),
                    ts_ms: crate::runtime::now_ms(),
                },
            );
            core.apply_status(&mut st, id, &StatusReport::root("working"));
            core.save(&st);
        }
        return;
    }
    if st.pending_questions.get(&id).is_some_and(|q| q.rpc_id == *req_id)
        && let Some(pending) = st.pending_questions.remove(&id)
    {
        pending.transport.reply_result(pending.rpc_id, elicitation_cancelled());
        if let Some(a) = st.reg.agents.get_mut(&id) {
            a.pending_question = None;
        }
        if let Some(tc_id) = pending.tool_call_id {
            core.record_transcript(
                &mut st,
                id,
                Entry::ToolCall {
                    turn: turn_num,
                    id: tc_id,
                    title: String::new(),
                    tool_kind: Some("ask_question".into()),
                    status: "cancelled".into(),
                    detail: None,
                    attachments: Vec::new(),
                    ts_ms: crate::runtime::now_ms(),
                },
            );
        }
        core.apply_status(&mut st, id, &StatusReport::root("working"));
        core.save(&st);
    }
}

fn cancel_pending_perm(core: &Core, id: u32, turn_num: u64) {
    let mut st = core.lock();
    if let Some(pending) = st.pending_perms.remove(&id) {
        pending.transport.reply_result(pending.rpc_id, permission_cancelled());
        if let Some(a) = st.reg.agents.get_mut(&id) {
            a.pending_permission = None;
        }
        core.record_transcript(
            &mut st,
            id,
            Entry::Permission {
                turn: turn_num,
                title: pending.title,
                outcome: "cancelled".into(),
                ts_ms: crate::runtime::now_ms(),
            },
        );
    }
}

fn record_entry(core: &Core, id: u32, entry: Entry) {
    let refresh = matches!(entry, Entry::ToolCall { .. } | Entry::Plan { .. } | Entry::Error { .. });
    let mut st = core.lock();
    core.record_transcript(&mut st, id, entry);
    if refresh {
        core.refresh_agent_digest_deterministic(&mut st, id, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(value: &str) -> AcpConfigChoice {
        AcpConfigChoice { value: value.into(), name: value.into(), description: None, group: None }
    }

    fn agy_options() -> Vec<AcpConfigOption> {
        vec![
            AcpConfigOption {
                id: "model".into(),
                name: "Model".into(),
                description: None,
                category: Some("model".into()),
                kind: "select".into(),
                current_value: json!("gemini-4-carbon"),
                options: vec![choice("gemini-4-carbon"), choice("claude-opus-5-5")],
                source: "config".into(),
            },
            AcpConfigOption {
                id: "thought_level".into(),
                name: "Thought Level".into(),
                description: None,
                category: Some("thought_level".into()),
                kind: "select".into(),
                current_value: json!("medium"),
                options: vec![choice("low"), choice("medium"), choice("high")],
                source: "config".into(),
            },
        ]
    }

    fn claude_options() -> Vec<AcpConfigOption> {
        vec![
            AcpConfigOption {
                id: "model".into(),
                name: "Model".into(),
                description: None,
                category: Some("model".into()),
                kind: "select".into(),
                current_value: json!("claude-sonnet-4-5"),
                options: vec![choice("claude-sonnet-4-5")],
                source: "config".into(),
            },
            AcpConfigOption {
                id: "effort".into(),
                name: "Effort".into(),
                description: None,
                category: Some("thought_level".into()),
                kind: "select".into(),
                current_value: json!("high"),
                options: vec![choice("low"), choice("medium"), choice("high"), choice("max")],
                source: "config".into(),
            },
        ]
    }

    #[test]
    fn resolves_reasoning_effort_aliases_for_agy_and_claude() {
        let agy = agy_options();
        assert_eq!(resolve_config_option_id("reasoning_effort", &agy), "thought_level");
        assert_eq!(resolve_config_option_id("thought_level", &agy), "thought_level");
        assert_eq!(resolve_config_option_id("model", &agy), "model");

        let claude = claude_options();
        assert_eq!(resolve_config_option_id("reasoning_effort", &claude), "effort");
        assert_eq!(resolve_config_option_id("effort", &claude), "effort");
    }

    #[test]
    fn splits_agy_suffixed_model_slug_when_options_use_base_ids() {
        let agy = agy_options();
        assert_eq!(
            split_model_effort_for_options("gemini-4-carbon-high", &agy),
            ("gemini-4-carbon".into(), Some("high".into()))
        );
        assert_eq!(
            split_model_effort_for_options("claude-opus-5-5-medium", &agy),
            ("claude-opus-5-5".into(), Some("medium".into()))
        );
        // Base model stays unsplit; unknown suffix stays unsplit.
        assert_eq!(split_model_effort_for_options("gemini-4-carbon", &agy), ("gemini-4-carbon".into(), None));
        assert_eq!(
            split_model_effort_for_options("gemini-4-carbon-xhigh", &agy),
            ("gemini-4-carbon-xhigh".into(), None)
        );
    }

    #[test]
    fn resolves_cursor_context_and_fast_config_overrides() {
        let opts = vec![
            AcpConfigOption {
                id: "model".into(),
                name: "Model".into(),
                description: None,
                category: Some("model".into()),
                kind: "select".into(),
                current_value: json!("grok-4.7"),
                options: vec![choice("grok-4.7")],
                source: "config".into(),
            },
            AcpConfigOption {
                id: "context".into(),
                name: "Context".into(),
                description: None,
                category: Some("model_config".into()),
                kind: "select".into(),
                current_value: json!("256k"),
                options: vec![choice("256k"), choice("500k")],
                source: "config".into(),
            },
            AcpConfigOption {
                id: "fast".into(),
                name: "Fast".into(),
                description: None,
                category: Some("model_config".into()),
                kind: "select".into(),
                current_value: json!("false"),
                options: vec![choice("false"), choice("true")],
                source: "config".into(),
            },
        ];

        assert_eq!(
            resolve_config_override(&opts, "context", &json!("500k")),
            Some(("context".into(), json!("500k"), Some("config".into())))
        );
        assert_eq!(
            resolve_config_override(&opts, "context", &json!("max")),
            Some(("context".into(), json!("500k"), Some("config".into())))
        );
        assert_eq!(
            resolve_config_override(&opts, "context", &json!("1m")),
            Some(("context".into(), json!("500k"), Some("config".into())))
        );
        assert_eq!(resolve_config_override(&opts, "context", &json!("auto")), None);
        assert_eq!(
            resolve_config_override(&opts, "fast-mode", &json!(true)),
            Some(("fast".into(), json!("true"), Some("config".into())))
        );
        // No context option advertised on this model -> returns None cleanly.
        let agy = agy_options();
        assert_eq!(resolve_config_override(&agy, "context", &json!("500k")), None);
        assert_eq!(
            resolve_config_override(&agy, "reasoning_effort", &json!("xhigh")),
            Some(("thought_level".into(), json!("high"), Some("config".into())))
        );
    }

    #[test]
    fn detects_embedded_effort_and_splits_cursor_model_variants() {
        for embedded in [
            "grok-4.7-high",
            "grok-4.7-high-fast",
            "claude-opus-5-thinking-xhigh-fast",
            "gpt-5.5-extra-high",
            "gpt-5.6-sol-none",
            "muse-wonder-1.0-minimal",
            "sonnet-4-thinking",
            "claude-opus-5-5[context=300k,effort=medium]",
            "grok-4.7[reasoning=high]",
        ] {
            assert!(model_has_embedded_effort(embedded), "{embedded} should report embedded effort");
        }
        for base in [
            "",
            "auto",
            "default",
            "grok-4.7",
            "claude-opus-5-5",
            "gpt-5.3-codex-fast",
            "composer-2.5-fast",
            "grok-4.7[context=500k,fast=true]",
        ] {
            assert!(!model_has_embedded_effort(base), "{base} should not report embedded effort");
        }

        // Before model selection on Cursor ACP, only "model" options list base ids (without effort/fast/context yet).
        let cursor_initial = vec![AcpConfigOption {
            id: "model".into(),
            name: "Model".into(),
            description: None,
            category: Some("model".into()),
            kind: "select".into(),
            current_value: json!("default"),
            options: vec![
                choice("grok-4.7"),
                choice("claude-opus-5"),
                choice("claude-opus-5-5"),
                choice("gpt-5.5"),
                choice("gpt-5.3-codex-fast"),
            ],
            source: "config".into(),
        }];

        assert_eq!(
            split_model_variant_for_options("gpt-5.3-codex-fast", &cursor_initial),
            SplitModelVariant { model: "gpt-5.3-codex-fast".into(), effort: None, fast: None, context: None }
        );
        assert_eq!(
            split_model_variant_for_options("grok-4.7-high-fast", &cursor_initial),
            SplitModelVariant {
                model: "grok-4.7".into(),
                effort: Some("high".into()),
                fast: Some(true),
                context: None,
            }
        );
        assert_eq!(
            split_model_variant_for_options("claude-opus-5-thinking-xhigh-fast", &cursor_initial),
            SplitModelVariant {
                model: "claude-opus-5".into(),
                effort: Some("xhigh".into()),
                fast: Some(true),
                context: None,
            }
        );
        assert_eq!(
            split_model_variant_for_options("gpt-5.5-extra-high", &cursor_initial),
            SplitModelVariant { model: "gpt-5.5".into(), effort: Some("xhigh".into()), fast: None, context: None }
        );
        assert_eq!(find_model_choice("cursor-grok-4.7", &cursor_initial[0]).as_deref(), Some("grok-4.7"));
        assert_eq!(
            split_model_variant_for_options("claude-opus-5-5[context=300k,effort=medium,fast=false]", &cursor_initial),
            SplitModelVariant {
                model: "claude-opus-5-5".into(),
                effort: Some("medium".into()),
                fast: Some(false),
                context: Some("300k".into()),
            }
        );

        let cursor_reasoning_opts = vec![AcpConfigOption {
            id: "reasoning".into(),
            name: "Reasoning".into(),
            description: None,
            category: Some("thought_level".into()),
            kind: "select".into(),
            current_value: json!("medium"),
            options: vec![choice("none"), choice("low"), choice("medium"), choice("high"), choice("xhigh")],
            source: "config".into(),
        }];
        assert_eq!(resolve_config_option_id("reasoning_effort", &cursor_reasoning_opts), "reasoning");
        assert_eq!(
            resolve_config_override(&cursor_reasoning_opts, "reasoning_effort", &json!("high")),
            Some(("reasoning".into(), json!("high"), Some("config".into())))
        );
        assert_eq!(
            resolve_config_override(&cursor_reasoning_opts, "reasoning_effort", &json!("extra-high")),
            Some(("reasoning".into(), json!("xhigh"), Some("config".into())))
        );

        let zcode_thought_opts = vec![AcpConfigOption {
            id: "thought".into(),
            name: "Reasoning Effort".into(),
            description: None,
            category: Some("thought_level".into()),
            kind: "select".into(),
            current_value: json!("max"),
            options: vec![choice("disabled"), choice("enabled")],
            source: "config".into(),
        }];
        assert_eq!(resolve_config_option_id("reasoning_effort", &zcode_thought_opts), "thought");
        assert_eq!(resolve_config_option_id("thought", &zcode_thought_opts), "thought");
        assert_eq!(
            resolve_config_override(&zcode_thought_opts, "effort", &json!("off")),
            Some(("thought".into(), json!("disabled"), Some("config".into())))
        );
        assert_eq!(
            resolve_config_override(&zcode_thought_opts, "reasoning_effort", &json!("high")),
            Some(("thought".into(), json!("enabled"), Some("config".into())))
        );
    }

    #[test]
    fn distinguishes_mutating_vs_readonly_acp_turns_and_filters_synthetic_ppid_callers() {
        let qa_entries = vec![
            Entry::User { turn: 1, from: None, text: "当前是什么大模型".into(), attachments: vec![], ts_ms: 1 },
            Entry::Thought { turn: 1, text: "Thinking…".into(), ts_ms: 2 },
            Entry::Assistant { turn: 1, text: "GLM-5.3-Flash".into(), attachments: vec![], ts_ms: 3 },
            Entry::Plan { turn: 1, items: vec![], ts_ms: 4 },
        ];
        assert!(!turn_entries_may_mutate_files(&qa_entries, 1));

        let readonly_entries = vec![
            Entry::User { turn: 2, from: None, text: "read Cargo.toml".into(), attachments: vec![], ts_ms: 10 },
            Entry::ToolCall {
                turn: 2,
                id: "tc1".into(),
                title: "Read Cargo.toml".into(),
                tool_kind: Some("read".into()),
                status: "completed".into(),
                detail: None,
                attachments: vec![],
                ts_ms: 11,
            },
            Entry::ToolCall {
                turn: 2,
                id: "tc2".into(),
                title: "rg main".into(),
                tool_kind: Some("search".into()),
                status: "completed".into(),
                detail: None,
                attachments: vec![],
                ts_ms: 12,
            },
        ];
        assert!(!turn_entries_may_mutate_files(&readonly_entries, 2));

        let mutating_entries = vec![
            Entry::User { turn: 3, from: None, text: "edit lib.rs".into(), attachments: vec![], ts_ms: 20 },
            Entry::ToolCall {
                turn: 3,
                id: "tc3".into(),
                title: "Edit src/lib.rs".into(),
                tool_kind: Some("edit".into()),
                status: "completed".into(),
                detail: None,
                attachments: vec![],
                ts_ms: 21,
            },
        ];
        assert!(turn_entries_may_mutate_files(&mutating_entries, 3));

        let unknown_tool_entries = vec![Entry::ToolCall {
            turn: 4,
            id: "tc4".into(),
            title: "custom_mcp_tool".into(),
            tool_kind: None,
            status: "completed".into(),
            detail: None,
            attachments: vec![],
            ts_ms: 30,
        }];
        assert!(turn_entries_may_mutate_files(&unknown_tool_entries, 4));

        assert!(crate::api::is_synthetic_caller("ppid:42736"));
        assert!(crate::api::is_synthetic_caller("d9152abb89f9af269de4f9e537b55cc0/ppid:42736"));
        assert!(!crate::api::is_synthetic_caller("t8"));
        assert!(!crate::api::is_synthetic_caller("wsl/a2"));
        assert_eq!(crate::api::attributed_sender(None, Some("ppid:42736")), None);
        assert_eq!(crate::api::attributed_sender(None, Some("d9152abb89f9af269de4f9e537b55cc0/ppid:42736")), None);
        assert_eq!(crate::api::attributed_sender(None, Some("wsl/t8")), Some("wsl/t8"));
        assert_eq!(crate::api::attributed_sender(Some("coordinator"), Some("ppid:42736")), Some("coordinator"));
    }

    #[test]
    fn skips_redundant_config_option_updates_and_caches_adapter_quirks() {
        let opts = vec![
            AcpConfigOption {
                id: "mode".into(),
                name: "Mode".into(),
                description: None,
                category: Some("mode".into()),
                kind: "select".into(),
                current_value: json!("bypassPermissions"),
                options: vec![choice("default"), choice("bypassPermissions")],
                source: "config".into(),
            },
            AcpConfigOption {
                id: "model".into(),
                name: "Model".into(),
                description: None,
                category: Some("model".into()),
                kind: "select".into(),
                current_value: json!("claude-sonnet-4-6"),
                options: vec![choice("claude-sonnet-4-6"), choice("claude-opus-4-6")],
                source: "config".into(),
            },
            AcpConfigOption {
                id: "fast-mode".into(),
                name: "Fast Mode".into(),
                description: None,
                category: None,
                kind: "boolean".into(),
                current_value: json!(false),
                options: vec![],
                source: "config".into(),
            },
        ];

        assert!(config_option_matches_value(&opts, "mode", &json!("bypassPermissions")));
        assert!(config_option_matches_value(&opts, "mode", &json!("bypasspermissions")));
        assert!(!config_option_matches_value(&opts, "mode", &json!("default")));
        assert!(config_option_matches_value(&opts, "model", &json!("claude-sonnet-4-6")));
        assert!(!config_option_matches_value(&opts, "model", &json!("claude-opus-4-6")));
        assert!(config_option_matches_value(&opts, "fast-mode", &json!(false)));
        assert!(!config_option_matches_value(&opts, "fast-mode", &json!(true)));
        assert!(!config_option_matches_value(&[], "mode", &json!("bypassPermissions")));

        let key = "test-unique-adapter-quirk-bin";
        assert!(!adapter_prefers_untagged_mcp(Some(key)));
        remember_untagged_mcp(Some(key));
        assert!(adapter_prefers_untagged_mcp(Some(key)));

        assert!(!adapter_prefers_untyped_config(Some(key)));
        remember_untyped_config(Some(key));
        assert!(adapter_prefers_untyped_config(Some(key)));
    }

    #[test]
    fn skips_redundant_turn0_recapture_when_baseline_is_fresh() {
        let mut tc = crate::checkpoint::TargetCheckpoints::default();
        // No turn 0 yet -> must capture.
        assert!(should_refresh_turn0(&tc, 1, 100_000));

        // Fresh turn 0 captured 2s ago -> skip redundant synchronous recapture on turn 1.
        tc.checkpoints.push(crate::checkpoint::CheckpointMeta {
            turn: 0,
            session_turn: None,
            ref_name: "refs/herdr2/checkpoints/default/a1/0".into(),
            commit_oid: "abc".into(),
            head_oid: Some("abc".into()),
            prompt: None,
            label: None,
            label_source: None,
            files: vec![],
            ts_ms: 98_000,
        });
        assert!(!should_refresh_turn0(&tc, 1, 100_000));

        // Stale turn 0 captured 15s ago -> refresh on turn 1 in case user edited files while idle.
        assert!(should_refresh_turn0(&tc, 1, 115_000));

        // Never overwrite a manual turn-0 bookmark.
        tc.checkpoints[0].label = Some("clean-start".into());
        tc.checkpoints[0].label_source = Some("manual".into());
        assert!(!should_refresh_turn0(&tc, 1, 115_000));
    }

    #[test]
    fn build_session_meta_sets_strict_mcp_config_only_for_claude_drove_workers() {
        let mk_spec = |argv: Vec<&str>, profile: Option<&str>| SpawnSpec {
            address: "a1".into(),
            argv: argv.into_iter().map(String::from).collect(),
            env: BTreeMap::new(),
            cwd: "/tmp".into(),
            resume_session_id: None,
            can_load_session: false,
            system_prompt: None,
            fallback_handoff_context: None,
            model: None,
            mode: None,
            dangerously_skip_permissions: true,
            config_overrides: BTreeMap::new(),
            inject_mcp: true,
            mcp_profile: profile.map(String::from),
            mcp_exe: "herdr2".into(),
            socket: "/tmp/h2.sock".into(),
            handshake_timeout: None,
        };

        let claude_worker = mk_spec(vec!["claude-agent-acp"], Some("drove-worker"));
        let meta_worker = build_session_meta(&claude_worker, true).expect("claude meta");
        assert_eq!(meta_worker["claudeCode"]["options"]["strictMcpConfig"], json!(true));

        let claude_normal = mk_spec(vec!["claude-agent-acp"], None);
        let meta_normal = build_session_meta(&claude_normal, true).expect("claude normal meta");
        assert!(meta_normal["claudeCode"]["options"].get("strictMcpConfig").is_none());

        let codex_worker = mk_spec(vec!["codex-acp"], Some("drove-worker"));
        let meta_codex_worker = build_session_meta(&codex_worker, true).expect("codex worker meta");
        assert_eq!(meta_codex_worker["mcpStartupAwaitTimeoutMs"], json!(8_000));

        let mut codex_plain = mk_spec(vec!["codex-acp"], None);
        codex_plain.inject_mcp = false;
        assert!(build_session_meta(&codex_plain, true).is_none());

        assert_eq!(
            adapter_quirk_key(&["herdr2.exe".into(), "__drove-sandbox".into(), "--".into(), "codex-acp.cmd".into()]),
            Some("codex-acp.cmd".into())
        );
    }
}
