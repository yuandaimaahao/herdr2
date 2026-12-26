//! Notice delivery, awareness, and delegation guardrail runtime types for Pair Mode.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PairNoticeState {
    #[serde(default)]
    pub samples: Vec<PairNoticeSample>,
    #[serde(default)]
    pub wait_for_prompt: bool,
    pub revision: String,
    pub delivered: Option<String>,
    pub ack: Option<PairAcknowledgement>,
}

/// An observed delivery, explicit confirmation or first worker dispatch.
/// No prompt, file path, raw process identity or inferred user intent is retained.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairNoticeSample {
    pub notice_id: String,
    pub delivered_ms: Option<u64>,
    pub acknowledged_ms: Option<u64>,
    pub first_dispatch_ms: Option<u64>,
    #[serde(default)]
    pub confirmed_before_delivery: bool,
}

/// Runtime-only delegation guardrail & anti-amnesia counters (no prompts or paths retained).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairGuardStats {
    #[serde(default)]
    pub guard_blocks: u32,
    #[serde(default)]
    pub guard_conversions: u32,
    #[serde(default)]
    pub explore_nudges: u32,
    #[serde(default)]
    pub local_edit_drift_turns: u32,
    #[serde(default)]
    pub periodic_refreshes: u32,
    /// Single-file micro-edits (`<= 20` changed lines) fast-pathed directly without blocking.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub micro_edit_passes: u32,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

impl PairGuardStats {
    pub fn is_empty(&self) -> bool {
        self.guard_blocks == 0
            && self.guard_conversions == 0
            && self.explore_nudges == 0
            && self.local_edit_drift_turns == 0
            && self.periodic_refreshes == 0
            && self.micro_edit_passes == 0
    }
}

/// Current process only. Missing on older daemons. Independent of task status.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairAwareness {
    pub launch_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_issue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hook_failure_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_ms: Option<u64>,
    pub notice_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hook: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hook_ms: Option<u64>,
    /// Files modified directly in the bound repo during the most recent main turn without
    /// delegating to the worker (cleared once the worker is used or a clean turn completes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_edit_drift_files: Option<u32>,
    /// Lightweight guardrail and anti-amnesia counters for this live daemon process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_stats: Option<PairGuardStats>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairAcknowledgement {
    pub notice_id: String,
    pub acknowledged_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairAcknowledgeParams {
    pub caller: String,
    pub notice_id: String,
}
