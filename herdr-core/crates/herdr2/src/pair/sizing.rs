//! Deterministic pre-dispatch split guard and post-dispatch delivery size metrics.
use super::types::*;
use crate::checkpoint::CheckpointFileStat;
use crate::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Advisory produced by the deterministic pre-dispatch size scorer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairSplitAdvisory {
    /// `"normal" | "large" | "oversized"`.
    pub level: String,
    pub score: u8,
    pub reasons: Vec<String>,
    pub hint: String,
}

/// Post-dispatch delivery size summary derived from the task and changed files.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairDeliverySizeMetrics {
    pub task_bytes: u32,
    pub files_changed: u32,
    pub lines_added: u32,
    pub lines_deleted: u32,
    /// `"small" | "medium" | "large"`.
    pub bucket: String,
}

fn is_deliverable_item(line: &str) -> bool {
    let t = line.trim_start();
    if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("- [ ]") || t.starts_with("## ") {
        return true;
    }
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    digits > 0 && t[digits..].starts_with('.')
}

fn file_prefix(path: &str) -> Option<String> {
    let p = path.trim().trim_start_matches("./");
    if p.is_empty() {
        return None;
    }
    let mut parts = p.split('/').filter(|s| !s.is_empty());
    let first = parts.next()?;
    if first == "crates"
        && let Some(crate_name) = parts.next()
    {
        return Some(format!("crates/{crate_name}"));
    }
    Some(first.to_string())
}

fn layer_count(task: &str) -> usize {
    let lower = task.to_ascii_lowercase();
    let tokens: BTreeSet<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()).collect();
    const LAYERS: [&[&str]; 5] = [
        &["schema", "schemas", "protocol", "protocols", "openrpc", "rpc", "rpcs"],
        &["core", "cores", "backend", "backends", "runtime", "runtimes", "daemon", "daemons"],
        &["ui", "uis", "frontend", "frontends", "webview", "webviews", "mod", "mods"],
        &["cli", "clis", "mcp", "mcps", "subcommand", "subcommands", "flag", "flags"],
        &["doc", "docs", "qa", "changelog", "changelogs", "catalog", "catalogs"],
    ];
    LAYERS.iter().filter(|keywords| keywords.iter().any(|kw| tokens.contains(kw))).count()
}

/// Deterministic pre-dispatch scorer; never calls AI.
pub fn assess_dispatch(p: &PairDispatchParams, binding: &PairBinding, is_rework: bool) -> PairSplitAdvisory {
    let _ = is_rework;
    let mut score: u8 = 0;
    let mut reasons = Vec::new();

    let chars = p.task.chars().count();
    if chars > 3500 {
        score += 3;
        reasons.push(format!("task is {chars} chars (>3500)"));
    } else if chars > 1800 {
        score += 2;
        reasons.push(format!("task is {chars} chars (>1800)"));
    }

    let items = p.task.lines().filter(|l| is_deliverable_item(l)).count();
    if items >= 7 {
        score += 3;
        reasons.push(format!("{items} deliverable items in task (>=7)"));
    } else if items >= 4 {
        score += 2;
        reasons.push(format!("{items} deliverable items in task (>=4)"));
    }

    let hint_count = p.files_hint.len();
    if hint_count > 12 {
        score += 3;
        reasons.push(format!("{hint_count} files_hint entries (>12)"));
    } else if hint_count > 6 {
        score += 2;
        reasons.push(format!("{hint_count} files_hint entries (>6)"));
    }
    let prefixes: BTreeSet<String> = p.files_hint.iter().filter_map(|f| file_prefix(f)).collect();
    if prefixes.len() >= 3 {
        score += 2;
        reasons.push(format!("{} distinct top-level directory/crate prefixes in files_hint", prefixes.len()));
    }

    let layers = layer_count(&p.task);
    if layers >= 3 {
        score += 2;
        reasons.push(format!("task spans {layers} architectural layers"));
    }

    let base_score = score;
    let has_boundary = p.out_of_scope.as_deref().is_some_and(|s| !s.trim().is_empty()) || p.slice.is_some();
    if base_score >= 3 && !has_boundary {
        score += 1;
        reasons.push("no out-of-scope boundaries or slice metadata".into());
    }
    let usage = &binding.total_usage;
    if base_score >= 3 && usage.context_size > 0 && usage.context_used.saturating_mul(100) / usage.context_size >= 50 {
        score += 1;
        reasons.push("worker context is at least 50% full; run `h2 pair compact` or `h2 pair clear`".into());
    }

    let has_slice = p.slice.is_some();
    let has_guardrails = p.out_of_scope.as_deref().is_some_and(|s| !s.trim().is_empty())
        || p.constraints.as_deref().is_some_and(|s| !s.trim().is_empty());
    let has_acceptance = p.acceptance.as_deref().is_some_and(|s| !s.trim().is_empty());
    let scope_focused = hint_count <= 15 && prefixes.len() <= 2 && chars <= 5000;
    if has_slice && has_guardrails && has_acceptance && scope_focused {
        score = score.saturating_sub(4);
        if score >= 4 {
            reasons.push("well-specified bounded slice (--slice + guardrails + acceptance)".into());
        }
    } else if !has_slice && has_guardrails && has_acceptance && hint_count <= 8 && prefixes.len() <= 2 && chars <= 3500
    {
        score = score.saturating_sub(2);
        if score >= 4 {
            reasons.push("well-specified bounded dispatch with guardrails and acceptance".into());
        }
    }

    let level = if score >= 6 {
        "oversized"
    } else if score >= 4 {
        "large"
    } else {
        "normal"
    };
    let hint = if score >= 4 {
        "Split into sequential slices with --slice K/N and --out-of-scope, or retry with --allow-large if truly indivisible."
            .to_string()
    } else {
        "Dispatch size looks bounded.".to_string()
    };
    PairSplitAdvisory { level: level.to_string(), score, reasons, hint }
}

/// Applies the configured split guard mode. `ConfirmOnce` blocks only oversized fresh dispatches.
pub fn evaluate_dispatch(
    mode: PairSplitGuardMode,
    p: &PairDispatchParams,
    binding: &PairBinding,
    is_rework: bool,
) -> Result<Option<PairSplitAdvisory>, RpcError> {
    if mode == PairSplitGuardMode::Off {
        return Ok(None);
    }
    let advisory = assess_dispatch(p, binding, is_rework);
    if mode == PairSplitGuardMode::ConfirmOnce
        && advisory.level == "oversized"
        && !p.allow_large
        && p.slice.is_none()
        && !is_rework
    {
        return Err(RpcError::new(
            "oversized_dispatch",
            format!(
                "dispatch looks oversized (score {}): {}. Reasons: {}",
                advisory.score,
                advisory.hint,
                advisory.reasons.join("; ")
            ),
            "Split into sequential slices with --slice 1/N and --out-of-scope, or retry with --allow-large if truly indivisible",
        ));
    }
    if advisory.score >= 4 { Ok(Some(advisory)) } else { Ok(None) }
}

/// Bucket label for a file/line delivery delta.
pub(crate) fn size_bucket(files_changed: u32, total_lines: u32) -> &'static str {
    if files_changed <= 4 && total_lines <= 180 {
        "small"
    } else if files_changed <= 9 && total_lines <= 450 {
        "medium"
    } else {
        "large"
    }
}

/// Computes post-dispatch delivery size metrics.
pub fn delivery_size_metrics(task: &str, files: &[CheckpointFileStat]) -> PairDeliverySizeMetrics {
    let files_changed = u32::try_from(files.len()).unwrap_or(u32::MAX);
    let lines_added = files.iter().fold(0u64, |acc, f| acc.saturating_add(f.added)).min(u64::from(u32::MAX)) as u32;
    let lines_deleted = files.iter().fold(0u64, |acc, f| acc.saturating_add(f.deleted)).min(u64::from(u32::MAX)) as u32;
    let total = lines_added.saturating_add(lines_deleted);
    PairDeliverySizeMetrics {
        task_bytes: u32::try_from(task.len()).unwrap_or(u32::MAX),
        files_changed,
        lines_added,
        lines_deleted,
        bucket: size_bucket(files_changed, total).to_string(),
    }
}

/// Size bucket for a raw dispatch record, preferring persisted metrics and falling back to `files`.
pub(crate) fn record_size_bucket(r: &serde_json::Value) -> Option<&'static str> {
    if let Some(bucket) = r["sizeMetrics"]["bucket"].as_str()
        && matches!(bucket, "small" | "medium" | "large")
    {
        return Some(match bucket {
            "small" => "small",
            "medium" => "medium",
            _ => "large",
        });
    }
    let files = r["files"].as_array()?;
    let files_changed = u32::try_from(files.len()).unwrap_or(u32::MAX);
    let total = files
        .iter()
        .fold(0u64, |acc, f| acc.saturating_add(f["added"].as_u64().unwrap_or(0)))
        .saturating_add(files.iter().fold(0u64, |acc, f| acc.saturating_add(f["deleted"].as_u64().unwrap_or(0))));
    Some(size_bucket(files_changed, u32::try_from(total).unwrap_or(u32::MAX)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding_with_context(used: u64, size: u64) -> PairBinding {
        let mut b: PairBinding = serde_json::from_value(serde_json::json!({
            "mainAddr": "t1", "cwd": "/tmp", "spec": {"agent": "fake"}, "boundMs": 0, "updatedMs": 0
        }))
        .unwrap();
        b.total_usage.context_used = used;
        b.total_usage.context_size = size;
        b
    }

    #[test]
    fn small_dispatch_scores_normal_and_returns_no_advisory() {
        let p = PairDispatchParams { task: "Fix one small bug".into(), ..Default::default() };
        let b = binding_with_context(0, 0);
        let advisory = assess_dispatch(&p, &b, false);
        assert_eq!(advisory.score, 0);
        assert_eq!(advisory.level, "normal");
        assert_eq!(evaluate_dispatch(PairSplitGuardMode::ConfirmOnce, &p, &b, false).unwrap(), None);
    }

    #[test]
    fn layer_keywords_match_whole_tokens_only() {
        let p = PairDispatchParams { task: "Modify the client build to fix the score".into(), ..Default::default() };
        let b = binding_with_context(0, 0);
        assert_eq!(layer_count(&p.task), 0);
        let advisory = assess_dispatch(&p, &b, false);
        assert_eq!(advisory.score, 0);
        assert_eq!(advisory.level, "normal");
        assert!(advisory.reasons.is_empty(), "{advisory:?}");
        // Plural/singular tokens still match on word boundaries.
        assert_eq!(layer_count("Update docs, flags, subcommands and mods"), 3);
    }

    #[test]
    fn deterministic_signals_accumulate_to_oversized_and_block_confirm_once() {
        let task = format!(
            "Implement schema and protocol changes in core runtime and cli flag wiring, docs and qa updates.\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            "1. step one",
            "2. step two",
            "- bullet three",
            "* bullet four",
            "- [ ] checkbox five",
            "## heading six",
            "7. step seven"
        );
        let p = PairDispatchParams {
            task,
            files_hint: vec![
                "crates/a/src/x.rs".into(),
                "crates/b/src/y.rs".into(),
                "crates/c/src/z.rs".into(),
                "crates/d/src/w.rs".into(),
                "crates/e/src/v.rs".into(),
                "crates/f/src/u.rs".into(),
                "crates/g/src/t.rs".into(),
            ],
            ..Default::default()
        };
        let b = binding_with_context(60, 100);
        let advisory = assess_dispatch(&p, &b, false);
        assert_eq!(advisory.level, "oversized");
        assert!(advisory.score >= 6, "{advisory:?}");
        assert!(advisory.reasons.iter().any(|r| r.contains("deliverable items")), "{advisory:?}");
        assert!(advisory.reasons.iter().any(|r| r.contains("files_hint")), "{advisory:?}");
        assert!(advisory.reasons.iter().any(|r| r.contains("architectural layers")), "{advisory:?}");
        assert!(advisory.reasons.iter().any(|r| r.contains("out-of-scope")), "{advisory:?}");
        assert!(advisory.reasons.iter().any(|r| r.contains("context")), "{advisory:?}");
        let err = evaluate_dispatch(PairSplitGuardMode::ConfirmOnce, &p, &b, false).unwrap_err();
        assert_eq!(err.kind, "oversized_dispatch");
        assert!(err.message.contains("deliverable items"), "{}", err.message);
        assert!(err.hint.contains("--allow-large"), "{}", err.hint);
        // Slice, out-of-scope, allow-large, rework and Warn mode never block.
        let mut sliced = p.clone();
        sliced.slice = Some(PairSliceSpec { index: 1, total: Some(3), ..Default::default() });
        assert!(evaluate_dispatch(PairSplitGuardMode::ConfirmOnce, &sliced, &b, false).is_ok());
        let mut allowed = p.clone();
        allowed.allow_large = true;
        assert!(evaluate_dispatch(PairSplitGuardMode::ConfirmOnce, &allowed, &b, false).is_ok());
        assert!(evaluate_dispatch(PairSplitGuardMode::ConfirmOnce, &p, &b, true).is_ok());
        assert!(evaluate_dispatch(PairSplitGuardMode::Warn, &p, &b, false).unwrap().is_some());
        assert_eq!(evaluate_dispatch(PairSplitGuardMode::Off, &p, &b, false).unwrap(), None);
    }

    #[test]
    fn well_specified_bounded_slices_are_discounted_but_unbounded_dumps_stay_oversized() {
        let task = format!(
            "Implement slice in schema, core runtime and cli wiring.\n{}\n{}\n{}\n{}\n{}",
            "- update the schema types and regenerate docs",
            "- wire the core runtime handler and error mapping",
            "- add cli flags and human-readable output",
            "- cover tests and update changelog",
            "- keep scope bounded to this slice only"
        );
        let detailed = PairDispatchParams {
            task: format!("{task}\n{}", "Detailed requirement line with rationale. ".repeat(40)),
            files_hint: vec!["crates/a/src/x.rs".into(), "crates/a/src/y.rs".into()],
            acceptance: Some("all targeted tests and clippy pass".into()),
            out_of_scope: Some("do not touch unrelated crates".into()),
            slice: Some(PairSliceSpec { index: 1, total: Some(3), ..Default::default() }),
            ..Default::default()
        };
        assert!(detailed.task.chars().count() > 1800);
        let b = binding_with_context(60, 100);
        let advisory = assess_dispatch(&detailed, &b, false);
        assert_ne!(advisory.level, "oversized", "{advisory:?}");
        assert!(advisory.score < 6, "{advisory:?}");
        assert!(evaluate_dispatch(PairSplitGuardMode::ConfirmOnce, &detailed, &b, false).is_ok());

        let mut unbounded = detailed;
        unbounded.slice = None;
        unbounded.out_of_scope = None;
        unbounded.acceptance = None;
        unbounded.files_hint = vec![
            "crates/a/x.rs".into(),
            "crates/b/y.rs".into(),
            "crates/c/z.rs".into(),
            "crates/d/w.rs".into(),
            "crates/e/v.rs".into(),
            "crates/f/u.rs".into(),
        ];
        let raw = assess_dispatch(&unbounded, &b, false);
        assert_eq!(raw.level, "oversized", "{raw:?}");
        assert!(evaluate_dispatch(PairSplitGuardMode::ConfirmOnce, &unbounded, &b, false).is_err());
    }

    #[test]
    fn delivery_metrics_bucket_thresholds_and_legacy_fallback() {
        let stat = |added: u64, deleted: u64| CheckpointFileStat {
            path: "x".into(),
            status: None,
            added,
            deleted,
            binary: false,
        };
        let m = delivery_size_metrics("abc", &[stat(10, 5)]);
        assert_eq!((m.task_bytes, m.files_changed, m.lines_added, m.lines_deleted), (3, 1, 10, 5));
        assert_eq!(m.bucket, "small");
        let m = delivery_size_metrics("abc", &[stat(300, 100)]);
        assert_eq!(m.bucket, "medium");
        let m = delivery_size_metrics("abc", &[stat(500, 0)]);
        assert_eq!(m.bucket, "large");
        let many: Vec<_> = (0..10).map(|_| stat(1, 0)).collect();
        assert_eq!(delivery_size_metrics("abc", &many).bucket, "large");

        let legacy = serde_json::json!({"files":[{"added":500,"deleted":0}]});
        assert_eq!(record_size_bucket(&legacy), Some("large"));
        let persisted = serde_json::json!({"sizeMetrics":{"bucket":"medium"},"files":[{"added":900,"deleted":0}]});
        assert_eq!(record_size_bucket(&persisted), Some("medium"));
        assert_eq!(record_size_bucket(&serde_json::json!({})), None);
    }
}
