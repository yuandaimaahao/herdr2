//! Serialized request/response and status types for Core AI.

use super::AiProtocol;
use super::client;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AiTaskTier {
    /// Trivial classification/routing: suppresses thinking (`none` -> `low`), temperature 0, strict max_tokens.
    Nano,
    /// Concise extraction/summarization: `low` effort, bounded output tokens.
    #[default]
    Fast,
    /// Deeper analysis (loop audit, diagnosis, role architect): honors user's configured effort/max_tokens.
    Standard,
}

#[derive(Clone, Debug, Default)]
pub enum AiConversationMode {
    /// Reuses canonical static system prompt with no accumulated prior history (best for independent snapshots).
    #[default]
    StatelessSharedPrefix,
    /// Shares static system prompt + read-only pinned seed context with zero lock contention across concurrent calls.
    SeededStateless { seed_context: String },
    /// Appends onto an existing per-scope KV-cached conversation (`drove:loop:<attempt_id>`).
    Session { key: String, seed_context: Option<String> },
    /// Custom standalone system prompt (e.g. role architect or generic `ai.complete` RPC caller).
    CustomSystem(String),
}

#[derive(Clone, Debug)]
pub struct AiCompleteRequest {
    pub op: String,
    pub tier: AiTaskTier,
    pub mode: AiConversationMode,
    pub user_prompt: String,
    pub max_tokens: u32,
    pub timeout: Duration,
    pub cache_key: Option<String>,
    pub cache_ttl: Option<Duration>,
    pub prompt_cache_bucket: Option<String>,
    pub url_override: Option<String>,
    pub key_override: Option<String>,
    pub model_override: Option<String>,
}

impl Default for AiCompleteRequest {
    fn default() -> Self {
        Self {
            op: "custom".into(),
            tier: AiTaskTier::Fast,
            mode: AiConversationMode::StatelessSharedPrefix,
            user_prompt: String::new(),
            max_tokens: 256,
            timeout: client::AI_CHAT_TIMEOUT,
            cache_key: None,
            cache_ttl: None,
            prompt_cache_bucket: None,
            url_override: None,
            key_override: None,
            model_override: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
}

#[derive(Clone, Debug)]
pub struct AiCompleteResponse {
    pub content: String,
    pub model: String,
    pub latency_ms: u64,
    pub usage: AiUsage,
    pub from_local_cache: bool,
    pub session_reused: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiOpMetrics {
    pub calls: u64,
    pub local_cache_hits: u64,
    pub failures: u64,
    pub parse_errors: u64,
    pub low_confidence_rejects: u64,
    pub total_latency_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiUsageStats {
    pub total_calls: u64,
    pub local_cache_hits: u64,
    pub sessions_reused: u64,
    pub active_sessions: u64,
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    /// `cached_input_tokens / input_tokens` in `0.0..=1.0`.
    pub cache_hit_ratio: f64,
    /// True when the active endpoint repeatedly reported 0 cached input tokens and automatically fell back to compact prompts.
    #[serde(default)]
    pub prompt_cache_auto_degraded: bool,
    /// Remembered auto-detected prompt mode for the active `(base_url, model)`: `"shared_prefix"`, `"compact"`, or `None` (pending/reset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache_detected_mode: Option<String>,
    /// Effective prompt mode currently applied for stateless control-plane ops (`"shared_prefix"` or `"compact"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_prompt_mode: Option<String>,
    /// Number of consecutive >=1024-token shared-prefix probes without KV-cache hits so far.
    #[serde(default)]
    pub prompt_cache_probe_misses: u8,
    /// Probe threshold before auto mode degrades to compact prompts.
    #[serde(default)]
    pub prompt_cache_probe_threshold: u8,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_op: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub op_metrics: BTreeMap<String, AiOpMetrics>,
}

fn default_true() -> bool {
    true
}

fn default_prompt_mode() -> String {
    "auto".into()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiCoreSwitches {
    pub pty_status_arbitration: bool,
    pub notes_digest: bool,
    pub prompt_cache_enabled: bool,
    #[serde(default = "default_prompt_mode")]
    pub prompt_mode: String,
    pub handoff_distill: bool,
    pub checkpoint_labeling: bool,
    pub semantic_summary: bool,
    #[serde(default = "default_true")]
    pub redact_secrets: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiStatus {
    pub enabled: bool,
    pub configured: bool,
    pub key_source: String,
    pub key_file_path: String,
    pub config_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_masked: Option<String>,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<AiProtocol>,
    pub model: String,
    pub effort: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default)]
    pub available_models: Vec<String>,
    pub circuit_open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<String>,
    pub consecutive_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub switches: AiCoreSwitches,
    pub usage: AiUsageStats,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiOnParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiSettingsSetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear_key: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty_status_arbitration: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_digest: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_prompt_cache_detection: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_distill: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_labeling: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_summary: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redact_secrets: Option<bool>,
}

impl AiSettingsSetParams {
    /// True when this patch only updates `language` and touches no endpoint, key, model, or switch.
    pub fn is_language_only(&self) -> bool {
        self.language.is_some()
            && self.enabled.is_none()
            && self.base_url.is_none()
            && self.model.is_none()
            && self.effort.is_none()
            && self.context_window.is_none()
            && self.max_tokens.is_none()
            && self.api_key.is_none()
            && self.clear_key.is_none()
            && self.pty_status_arbitration.is_none()
            && self.notes_digest.is_none()
            && self.prompt_cache_enabled.is_none()
            && self.prompt_mode.is_none()
            && self.reset_prompt_cache_detection.is_none()
            && self.handoff_distill.is_none()
            && self.checkpoint_labeling.is_none()
            && self.semantic_summary.is_none()
            && self.redact_secrets.is_none()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiProbePromptModeResult {
    pub ok: bool,
    /// Detected prompt mode: `"shared_prefix"`, `"compact"`, or `"pending"`.
    pub detected_mode: String,
    pub probes_run: u8,
    pub cached_input_tokens: u64,
    pub input_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub status: AiStatus,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiModelsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiTestParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiCompleteParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    pub user_prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<AiTaskTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiCompleteResult {
    pub content: String,
    pub model: String,
    pub latency_ms: u64,
    pub usage: AiUsage,
    pub from_local_cache: bool,
    pub session_reused: bool,
}
