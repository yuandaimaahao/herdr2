//! Read-only exploration contracts: explicit research handoff references and validated evidence.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Explicit reference from a downstream task to one succeeded exploration task result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResearchRef {
    #[serde(alias = "runId")]
    pub run: String,
    #[serde(alias = "taskKey", alias = "taskId", alias = "key")]
    pub task: String,
    /// Required actual source task executionVersion (> 0). Pins the selected result identity.
    #[serde(default, alias = "executionVersion")]
    pub version: u64,
    /// Optional sha256 of the selected normalized report to pin exact evidence content.
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "resultHash", alias = "resultSha256")]
    pub result_sha256: Option<String>,
}

/// One bounded exploration evidence item with Core verification status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExploreEvidence {
    pub source: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_chain: Vec<String>,
    /// Set for non-verified evidence: `external` or `unverifiable` (locally verified citations
    /// keep the historical shape and are validated/accepted by Core).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Validated exploration output stored as task result data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExploreReport {
    pub conclusions: Vec<String>,
    pub evidence: Vec<ExploreEvidence>,
    pub risks: Vec<String>,
    pub open_questions: Vec<String>,
}

/// Explicitly marked untrusted, structured research handoff injected into a downstream task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExploreHandoff {
    pub untrusted: bool,
    pub notice: String,
    pub run_id: String,
    pub task_id: String,
    pub task_key: String,
    pub execution_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    pub result_sha256: String,
    pub topic: String,
    pub summary: String,
    pub report: ExploreReport,
}
