//! Candidates replaced by an isolated rebase. Old state files omit the list.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One pinned candidate that a later rebase superseded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PriorEvidence {
    pub old_candidate: String,
    pub old_base: String,
    pub old_tree: String,
    pub superseded_at: String,
    pub recovery_ref: String,
    pub had_verify: bool,
    pub had_review: bool,
    /// True once this record replaced the live candidate. A paused conflict still
    /// records the previous pin so it cannot be merged again by mistake.
    pub superseded: bool,
}
