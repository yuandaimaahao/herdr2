//! Verification gate contracts shared by tasks, Runs and the Drove Web UI.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum VerifySpec {
    Cmd(String),
    Obj(VerifySpecObj),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VerifySpecObj {
    pub cmd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rejections: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_stagnant_rejections: Option<u32>,
}

/// Explicit opt-in plan policy that converges selected tasks' identical full verification
/// command into the final Run verification. Selected tasks still run a lightweight local
/// verification command or require a passed workerCheck; default per-task verification is
/// unchanged when this policy is absent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VerifyPolicy {
    /// Only `defer_to_run` is supported (default when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Task keys whose identical full verification command is deferred to final Run verify.
    #[serde(default, alias = "deferToRun", alias = "deferTasks")]
    pub tasks: Vec<String>,
    /// Optional lightweight local check per selected task; replaces that task's deferred command.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub local_verify: BTreeMap<String, String>,
    /// Derived full command executed once by the final Run verification (set by Core).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// Task verification evidence source. Absent means `independent` (the historical
/// Core-owned `spec.verify` command). `worker` trusts only an explicit worker
/// self-report; `both` requires that report AND the command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum VerifyMode {
    #[default]
    Independent,
    Worker,
    Both,
}

/// Worker self-reported check verdict. Core never generates this itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WorkerCheckStatus {
    Passed,
    Failed,
    Skipped,
}

/// One worker self-report, bound to the attempt that submitted it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerCheckReport {
    pub status: WorkerCheckStatus,
    #[serde(default)]
    pub summary: String,
}
