//! Optional per-dispatch provider verification requirements and evidence evaluation.
//!
//! Requirements stay generic across workspace providers and never grant device or build
//! permissions. Provider evidence (`kind: "provider_verified"`) is evaluated separately
//! from worker self-reports (`workerCheck`) and checked both at finalize and before merge.

use crate::rpc::RpcError;
use crate::worktree::provider as backend;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One supported verification check in a provider verification requirement.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
#[clap(rename_all = "kebab-case")]
pub enum PairVerificationCheck {
    Build,
    Deploy,
    DeviceCheck,
    FeatureCheck,
}

impl PairVerificationCheck {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Deploy => "deploy",
            Self::DeviceCheck => "device-check",
            Self::FeatureCheck => "feature-check",
        }
    }
}

/// Optional dispatch-level verification requirement passed to workspace providers (`op=verification`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairVerificationSpec {
    pub target: String,
    pub required: Vec<PairVerificationCheck>,
}

fn valid_target(target: &str) -> bool {
    !target.is_empty()
        && target.len() <= 128
        && target.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && target.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

impl PairVerificationSpec {
    pub fn normalize(mut self) -> Result<Self, RpcError> {
        self.target = self.target.trim().to_string();
        if !valid_target(&self.target) {
            return Err(RpcError::invalid_params(
                "verification.target must be a 1-128 byte identifier using letters, digits, _, . or -",
            ));
        }
        if self.required.is_empty() {
            return Err(RpcError::invalid_params("verification.required must list at least one check"));
        }
        let mut seen = BTreeSet::new();
        for check in &self.required {
            if !seen.insert(*check) {
                return Err(RpcError::invalid_params(format!(
                    "verification.required contains duplicate check {}",
                    check.as_str()
                )));
            }
        }
        Ok(self)
    }

    pub fn required_names(&self) -> Vec<&'static str> {
        self.required.iter().map(|c| c.as_str()).collect()
    }
}

/// Builds the RPC `verification` value from CLI flags, rejecting partial or invalid specs.
pub(crate) fn cli_verification_params(
    target: Option<String>,
    required: Vec<PairVerificationCheck>,
) -> Result<Option<Value>, String> {
    match target {
        Some(target) => {
            if required.is_empty() {
                return Err("--verify-target requires --verify-required <CHECK,...>".into());
            }
            let spec = PairVerificationSpec { target, required }.normalize().map_err(|e| e.message)?;
            serde_json::to_value(spec).map(Some).map_err(|e| format!("failed to encode verification: {e}"))
        }
        None => {
            if !required.is_empty() {
                return Err("--verify-required requires --verify-target <TARGET>".into());
            }
            Ok(None)
        }
    }
}

/// Structured evidence returned by a workspace provider (`op=verification`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairVerificationEvidence {
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub candidate: String,
    #[serde(default)]
    pub build_id: String,
    #[serde(default)]
    pub checks: BTreeMap<String, String>,
    #[serde(default)]
    pub fresh: bool,
    #[serde(default)]
    pub source_restored: bool,
}

/// Evaluated provider verification outcome stored separately from `workerCheck`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairVerificationOutcome {
    pub ok: bool,
    /// Always `"provider_verified"` so callers distinguish this from `"self_report"`.
    pub kind: String,
    pub target: String,
    pub candidate: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<PairVerificationEvidence>,
}

impl PairVerificationOutcome {
    pub(crate) fn failed(
        target: &str,
        candidate: &str,
        reason: impl Into<String>,
        evidence: Option<PairVerificationEvidence>,
    ) -> Self {
        Self {
            ok: false,
            kind: "provider_verified".into(),
            target: target.to_string(),
            candidate: candidate.to_string(),
            reason: Some(reason.into()),
            evidence,
        }
    }
}

/// Evaluates a raw `verification` JSON object from a provider `op=verification` response.
pub(crate) fn evaluate(
    spec: &PairVerificationSpec,
    candidate_id: &str,
    raw: Option<&Value>,
) -> PairVerificationOutcome {
    let Some(obj) = raw.and_then(Value::as_object) else {
        return PairVerificationOutcome::failed(
            &spec.target,
            candidate_id,
            "provider verification response is missing verification object",
            None,
        );
    };

    let target = obj.get("target").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let candidate = obj.get("candidate").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let build_id = obj.get("buildId").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let fresh = obj.get("fresh").and_then(Value::as_bool).unwrap_or(false);
    let source_restored = obj.get("sourceRestored").and_then(Value::as_bool).unwrap_or(false);
    let mut checks = BTreeMap::new();
    if let Some(map) = obj.get("checks").and_then(Value::as_object) {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                checks.insert(k.clone(), s.to_string());
            }
        }
    }

    let evidence = PairVerificationEvidence {
        target: target.clone(),
        candidate: candidate.clone(),
        build_id: build_id.clone(),
        checks: checks.clone(),
        fresh,
        source_restored,
    };

    let mut problems = Vec::new();
    if target != spec.target {
        problems.push(format!("target mismatch (expected {:?}, got {:?})", spec.target, target));
    }
    if candidate != candidate_id {
        problems.push(format!("candidate mismatch (expected {candidate_id}, got {candidate})"));
    }
    if build_id.is_empty() {
        problems.push("missing non-empty buildId".to_string());
    }
    if obj.get("fresh").and_then(Value::as_bool) != Some(true) {
        problems.push("evidence is not fresh".to_string());
    }
    if obj.get("sourceRestored").and_then(Value::as_bool) != Some(true) {
        problems.push("sourceRestored is not true".to_string());
    }
    let mut bad_checks = Vec::new();
    for req in &spec.required {
        let name = req.as_str();
        match checks.get(name).map(String::as_str) {
            Some("PASS") => {}
            Some(other) => bad_checks.push(format!("{name}={other}")),
            None => bad_checks.push(format!("{name}=missing")),
        }
    }
    if !bad_checks.is_empty() {
        problems.push(format!("required checks not PASS: {}", bad_checks.join(", ")));
    }

    if problems.is_empty() {
        PairVerificationOutcome {
            ok: true,
            kind: "provider_verified".into(),
            target: spec.target.clone(),
            candidate: candidate_id.to_string(),
            reason: None,
            evidence: Some(evidence),
        }
    } else {
        PairVerificationOutcome::failed(&spec.target, candidate_id, problems.join("; "), Some(evidence))
    }
}

/// Invokes the trusted provider hook (`op=verification`, routed via `paired.route` when needed)
/// and validates the returned evidence against `spec` and `candidate_id`.
pub(crate) fn verify_provider(
    repo_root: &Path,
    worktree_dir: &Path,
    candidate_id: &str,
    spec: &PairVerificationSpec,
) -> PairVerificationOutcome {
    if !backend::capabilities(repo_root).iter().any(|c| c == "verification") {
        return PairVerificationOutcome::failed(
            &spec.target,
            candidate_id,
            "workspace provider does not advertise verification capability",
            None,
        );
    }
    let spec_val = match serde_json::to_value(spec) {
        Ok(v) => v,
        Err(e) => return PairVerificationOutcome::failed(&spec.target, candidate_id, e.to_string(), None),
    };
    match backend::verify_evidence(repo_root, worktree_dir, candidate_id, &spec_val) {
        Ok(resp) => evaluate(spec, candidate_id, resp.get("verification")),
        Err(err) => PairVerificationOutcome::failed(&spec.target, candidate_id, err, None),
    }
}

/// Checks provider verification evidence during dispatch finalization when applicable.
pub(super) async fn check_settlement(
    ctx: &super::DispatchFinalizeCtx,
    candidate: Option<&crate::worktree::Candidate>,
    skip: bool,
) -> (Option<PairVerificationOutcome>, bool) {
    let (Some(spec), Some(iso), Some(cand)) = (&ctx.verification, &ctx.isolation, candidate) else {
        return (None, false);
    };
    if skip {
        return (None, false);
    }
    let repo = iso.repo_root.clone();
    let dir = iso.worktree_dir.clone();
    let id = cand.commit.clone();
    let spec_bg = spec.clone();
    let outcome = tokio::task::spawn_blocking(move || verify_provider(&repo, &dir, &id, &spec_bg))
        .await
        .unwrap_or_else(|e| PairVerificationOutcome::failed(&spec.target, &cand.commit, e.to_string(), None));
    let failed = !outcome.ok;
    (Some(outcome), failed)
}

/// Prompt addendum describing required verification checks without granting permissions.
pub(crate) fn prompt_section(spec: &PairVerificationSpec) -> String {
    let required = spec.required_names().join(", ");
    format!(
        "\n\nVerification requirement (does NOT grant device or build permissions): target `{}` must satisfy [{required}] with fresh provider evidence and sourceRestored=true before merge. For Harness workspaces, use `./bin/harness worktree build --target {}` or `./bin/harness worktree test --target {}` only when explicitly authorized; report unavailable checks honestly via pair_progress/workerCheck.",
        spec.target, spec.target, spec.target
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn full_spec() -> PairVerificationSpec {
        PairVerificationSpec {
            target: "services".into(),
            required: vec![
                PairVerificationCheck::Build,
                PairVerificationCheck::Deploy,
                PairVerificationCheck::DeviceCheck,
                PairVerificationCheck::FeatureCheck,
            ],
        }
    }

    #[test]
    fn normalize_validates_target_subset_and_duplicates() {
        assert!(full_spec().normalize().is_ok());
        let subset = PairVerificationSpec {
            target: "services".into(),
            required: vec![PairVerificationCheck::Build, PairVerificationCheck::FeatureCheck],
        };
        assert_eq!(subset.normalize().unwrap().required_names(), vec!["build", "feature-check"]);

        for bad in ["../bad", ".hidden", "-flag", "_under", ""] {
            assert!(
                PairVerificationSpec { target: bad.into(), required: vec![PairVerificationCheck::Build] }
                    .normalize()
                    .is_err(),
                "expected target {bad:?} to be rejected"
            );
        }
        assert!(PairVerificationSpec { target: "services".into(), required: vec![] }.normalize().is_err());
        assert!(
            PairVerificationSpec {
                target: "services".into(),
                required: vec![PairVerificationCheck::Build, PairVerificationCheck::Build],
            }
            .normalize()
            .is_err()
        );
    }

    #[test]
    fn evaluate_accepts_only_complete_fresh_restored_matching_pass_evidence() {
        let spec = full_spec();
        let good = json!({
            "target": "services",
            "candidate": "cand123",
            "buildId": "b_42",
            "checks": {
                "build": "PASS",
                "deploy": "PASS",
                "device-check": "PASS",
                "feature-check": "PASS"
            },
            "fresh": true,
            "sourceRestored": true
        });
        let ok = evaluate(&spec, "cand123", Some(&good));
        assert!(ok.ok);
        assert_eq!(ok.kind, "provider_verified");
        assert!(ok.reason.is_none());

        // Subset requirement ignores unrequired missing checks.
        let subset = PairVerificationSpec { target: "services".into(), required: vec![PairVerificationCheck::Build] };
        let partial = json!({
            "target": "services",
            "candidate": "cand123",
            "buildId": "b_42",
            "checks": { "build": "PASS" },
            "fresh": true,
            "sourceRestored": true
        });
        assert!(evaluate(&subset, "cand123", Some(&partial)).ok);

        // Missing object, wrong candidate/target, empty buildId, stale, not restored, non-PASS check.
        assert!(!evaluate(&spec, "cand123", None).ok);
        for (mut bad, needle) in [
            (good.clone(), "candidate mismatch"),
            (good.clone(), "target mismatch"),
            (good.clone(), "buildId"),
            (good.clone(), "fresh"),
            (good.clone(), "sourceRestored"),
            (good.clone(), "deploy=FAIL"),
        ] {
            match needle {
                "candidate mismatch" => bad["candidate"] = json!("other"),
                "target mismatch" => bad["target"] = json!("framework"),
                "buildId" => bad["buildId"] = json!("  "),
                "fresh" => bad["fresh"] = json!(false),
                "sourceRestored" => bad["sourceRestored"] = json!(false),
                "deploy=FAIL" => bad["checks"]["deploy"] = json!("FAIL"),
                _ => {}
            }
            let out = evaluate(&spec, "cand123", Some(&bad));
            assert!(!out.ok, "expected failure for {needle}");
            assert!(out.reason.as_deref().unwrap().contains(needle), "{out:?}");
        }
        let mut missing_check = good;
        missing_check["checks"].as_object_mut().unwrap().remove("feature-check");
        let out = evaluate(&spec, "cand123", Some(&missing_check));
        assert!(!out.ok);
        assert!(out.reason.unwrap().contains("feature-check=missing"));
    }
}
