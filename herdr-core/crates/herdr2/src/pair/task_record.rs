//! Persistent, bounded per-task requirement record (§5.2): original goal, acceptance,
//! constraints, revision history (steers), observable progress marks and receipt-revision
//! tracking. Survives rework rounds, restarts and compaction because it lives on the binding in
//! `state.json`; stores redacted requirement excerpts, never a chat transcript. Every text field is
//! capped, and views only ever expose excerpts.
use super::prompts::truncate_utf8;
use serde::{Deserialize, Serialize};

/// Hard caps keeping one task record small (bytes are UTF-8 caps via `truncate_utf8`).
pub(crate) const MAX_GOAL_BYTES: usize = 4 * 1024;
pub(crate) const MAX_FIELD_BYTES: usize = 2 * 1024;
pub(crate) const MAX_REVISION_BYTES: usize = 1024;
pub(crate) const MAX_REVISIONS: usize = 32;
pub(crate) const MAX_PROGRESS_MARKS: usize = 24;
pub(crate) const MAX_SCOPE_FILES: usize = 32;
/// Tasks retained per binding (newest kept; the active task is never evicted).
pub(crate) const MAX_TASKS_PER_BINDING: usize = 4;

fn capped(s: &str, max: usize) -> String {
    // Reuse the AI-compaction secret filter (env assignments, URL credentials, bearer/prefixed
    // tokens, PEM blocks): truncation alone does NOT sanitize, and the record persists to disk.
    let redacted = crate::ai::compact::redact_secrets(s);
    let (out, _) = truncate_utf8(redacted.trim(), max);
    out
}

/// One instruction revision. `version` is the monotonic record version AFTER applying it;
/// `correct`/`replace` carry `supersedes` naming the revision (or `0` = the original goal)
/// they rewrite. `delivered` records steer delivery — delivery is NOT worker confirmation.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairTaskRevision {
    pub version: u64,
    /// `append` | `correct` | `replace`.
    pub kind: String,
    pub text: String,
    pub supersedes: Option<u64>,
    pub created_ms: u64,
    pub dispatch_id: Option<String>,
    /// Steer reached the worker transport (false = delivery failed; requirement NOT in effect).
    pub delivered: bool,
    /// Worker's receipt cited this revision version (explicit confirmation).
    pub acknowledged: bool,
}

/// Observable phase mark for async readability. Only phases Core itself observed — never
/// guessed from ordinary output text.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairTaskProgressMark {
    #[serde(default)]
    pub sequence: u64,
    pub at_ms: u64,
    /// `dispatched` | `steered` | `blocked` | `settled:<record status>` | `takeover`.
    pub phase: String,
    pub detail: Option<String>,
}

/// Bounded requirement record for one `taskId`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairTaskRecord {
    pub task_id: String,
    pub created_ms: u64,
    pub updated_ms: u64,
    /// Monotonic revision version; `0` = original goal only.
    pub version: u64,
    pub original_goal: String,
    /// Effective goal text: the original goal, or the text of the last DELIVERED revision that
    /// rewrote the goal lineage. Persisted separately so the revision-window limit can never
    /// resurrect a replaced goal, and a failed replace never takes effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_goal: Option<String>,
    /// Version of the effective goal (`0` = the original goal text above).
    #[serde(default)]
    pub goal_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraints: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_of_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice: Option<super::types::PairSliceSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<super::verification::PairVerificationSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revisions: Vec<PairTaskRevision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub progress: Vec<PairTaskProgressMark>,
}

impl PairTaskRecord {
    /// Creates or refreshes the record from a dispatch. The first dispatch of a task seeds the
    /// original goal; a rework dispatch may refine acceptance/constraints/scope (latest wins),
    /// but never rewrites the original goal — that is what revisions are for.
    pub(crate) fn refresh_from_dispatch(
        task_id: &str,
        title: Option<&str>,
        goal: &str,
        acceptance: Option<&str>,
        constraints: Option<&str>,
        out_of_scope: Option<&str>,
        slice: Option<&super::types::PairSliceSpec>,
        scope_files: &[String],
        now_ms: u64,
    ) -> Self {
        let mut rec = Self {
            task_id: task_id.to_string(),
            created_ms: now_ms,
            updated_ms: now_ms,
            version: 0,
            original_goal: capped(goal, MAX_GOAL_BYTES),
            ..Default::default()
        };
        rec.apply_dispatch_fields(title, acceptance, constraints, out_of_scope, slice, scope_files, now_ms);
        rec
    }

    fn apply_dispatch_fields(
        &mut self,
        title: Option<&str>,
        acceptance: Option<&str>,
        constraints: Option<&str>,
        out_of_scope: Option<&str>,
        slice: Option<&super::types::PairSliceSpec>,
        scope_files: &[String],
        now_ms: u64,
    ) {
        if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty()) {
            self.title = Some(capped(t, 256));
        }
        if let Some(a) = acceptance.map(str::trim).filter(|s| !s.is_empty()) {
            self.acceptance = Some(capped(a, MAX_FIELD_BYTES));
        }
        if let Some(c) = constraints.map(str::trim).filter(|s| !s.is_empty()) {
            self.constraints = Some(capped(c, MAX_FIELD_BYTES));
        }
        if let Some(o) = out_of_scope.map(str::trim).filter(|s| !s.is_empty()) {
            self.out_of_scope = Some(capped(o, MAX_FIELD_BYTES));
        }
        if let Some(s) = slice {
            self.slice = Some(s.clone());
        }
        if !scope_files.is_empty() {
            self.scope_files = scope_files.iter().map(|f| capped(f, 512)).take(MAX_SCOPE_FILES).collect();
        }
        self.updated_ms = now_ms;
    }

    /// Refreshes an existing record from a rework dispatch (bounds enforced, identity kept).
    pub(crate) fn update_from_dispatch(
        &mut self,
        title: Option<&str>,
        acceptance: Option<&str>,
        constraints: Option<&str>,
        out_of_scope: Option<&str>,
        slice: Option<&super::types::PairSliceSpec>,
        scope_files: &[String],
        now_ms: u64,
    ) {
        self.apply_dispatch_fields(title, acceptance, constraints, out_of_scope, slice, scope_files, now_ms);
    }

    /// Ordered, deduplicated progress mark: consecutive repeats of the same phase collapse.
    pub(crate) fn push_progress(&mut self, phase: &str, detail: Option<String>, now_ms: u64) {
        if self.progress.last().is_some_and(|m| m.phase == phase) {
            return;
        }
        let sequence = self.progress.last().map_or(1, |m| m.sequence.saturating_add(1));
        self.progress.push(PairTaskProgressMark {
            sequence,
            at_ms: now_ms,
            phase: phase.to_string(),
            detail: detail.map(|d| capped(&d, 256)),
        });
        if self.progress.len() > MAX_PROGRESS_MARKS {
            self.progress.remove(0);
        }
        self.updated_ms = now_ms;
    }

    /// Validates and appends a steer revision. `correct`/`replace` must name the revision
    /// version they rewrite (`0` = original goal); a mismatch is an optimistic-concurrency
    /// error the caller reports as "refresh" — never a silent overwrite.
    pub(crate) fn push_revision(
        &mut self,
        kind: &str,
        text: &str,
        supersedes: Option<u64>,
        dispatch_id: Option<&str>,
        now_ms: u64,
    ) -> Result<u64, String> {
        let text = capped(text, MAX_REVISION_BYTES);
        if text.is_empty() {
            return Err("revision text cannot be empty".into());
        }
        let kind = match kind {
            "" | "append" => "append",
            "correct" | "replace" => {
                let target = supersedes.ok_or("correct/replace revisions must name the target revision version")?;
                if target > self.version {
                    return Err(format!(
                        "revision target v{target} does not exist (effective version is v{}); refresh the task record",
                        self.version
                    ));
                }
                // A target another DELIVERED revision already rewrote is retired: correcting it
                // would silently resurrect a replaced requirement. An undelivered (failed)
                // rewrite retires nothing — the caller may retry the replacement.
                if let Some(r) = self.revisions.iter().find(|r| r.supersedes == Some(target) && r.delivered) {
                    return Err(format!(
                        "revision target v{target} was already rewritten by v{}; target the effective version v{} instead",
                        r.version, self.version
                    ));
                }
                // History-limit eviction means old targets can no longer be verified as
                // un-replaced; only retained targets may be rewritten. The original goal is
                // guarded by the persisted goal lineage instead: replacing goal v0 after a
                // delivered replacement (even one that slid out of the window) always refuses.
                if target == 0 && self.goal_version != 0 {
                    return Err(format!(
                        "the original goal was already replaced by v{}; target the effective goal version instead",
                        self.goal_version
                    ));
                }
                if let Some(oldest) = self.revisions.first().map(|r| r.version)
                    && target != 0
                    && target != self.goal_version
                    && target < oldest
                {
                    return Err(format!(
                        "revision target v{target} predates the retained revision window (v{oldest}..=v{}); replace the effective version instead",
                        self.version
                    ));
                }
                kind
            }
            other => return Err(format!("unknown revision kind {other:?} (use append, correct or replace)")),
        };
        self.version = self.version.checked_add(1).ok_or("task revision limit reached")?;
        self.revisions.push(PairTaskRevision {
            version: self.version,
            kind: kind.to_string(),
            text,
            supersedes: supersedes.filter(|_| kind != "append"),
            created_ms: now_ms,
            dispatch_id: dispatch_id.map(str::to_string),
            delivered: false,
            acknowledged: false,
        });
        if self.revisions.len() > MAX_REVISIONS {
            self.revisions.remove(0);
        }
        self.updated_ms = now_ms;
        Ok(self.version)
    }

    /// Marks the latest revision delivered (or not) after the steer transport attempt.
    pub(crate) fn mark_delivery(&mut self, version: u64, delivered: bool, now_ms: u64) {
        if let Some(r) = self.revisions.iter_mut().rev().find(|r| r.version == version) {
            r.delivered = delivered;
            // A DELIVERED rewrite of the current goal advances the persisted goal lineage;
            // a failed one changes nothing, so the previous goal stays effective and the
            // replacement can be retried.
            if delivered && r.supersedes == Some(self.goal_version) {
                self.goal_version = r.version;
                self.effective_goal = Some(r.text.clone());
            }
            self.updated_ms = now_ms;
        }
    }

    /// Checks a receipt-cited revision version. `Ok(Some(diagnostic))` when the worker
    /// confirmed an older revision set (later steers are NOT confirmed/implemented);
    /// `None` when current; absent versions are legacy receipts and never checked.
    pub(crate) fn check_receipt_revision(&self, task_rev: Option<u64>) -> Option<String> {
        let v = task_rev?;
        if v == self.version {
            return None;
        }
        if v > self.version {
            return Some(format!(
                "worker receipt cites task revision v{v} but the effective revision is v{}: unknown future revision, not accepted",
                self.version
            ));
        }
        Some(format!(
            "worker receipt confirms task revision v{v} but the effective revision is v{}: later steers are NOT yet confirmed or implemented",
            self.version
        ))
    }

    /// Marks revisions acknowledged when a receipt cited this version (or newer).
    pub(crate) fn acknowledge_receipt(&mut self, task_rev: Option<u64>, now_ms: u64) {
        let Some(v) = task_rev else { return };
        if v > self.version {
            return;
        }
        let mut changed = false;
        for r in self.revisions.iter_mut() {
            // Only revisions the worker actually received can be confirmed — a failed delivery
            // never turns into an acknowledgement.
            if r.version <= v && r.delivered && !r.acknowledged {
                r.acknowledged = true;
                changed = true;
            }
        }
        if changed {
            self.updated_ms = now_ms;
        }
    }

    /// Revisions that were delivered but never acknowledged by any receipt.
    #[cfg(test)]
    fn unconfirmed_revisions(&self) -> Vec<u64> {
        self.revisions
            .iter()
            .filter(|r| r.delivered && !r.acknowledged && !self.is_superseded(r.version))
            .map(|r| r.version)
            .collect()
    }

    /// `true` when some later DELIVERED revision rewrote `version` (it is no longer an
    /// effective requirement, so it is neither confirmable nor unconfirmed). A failed
    /// replacement never retires its target.
    fn is_superseded(&self, version: u64) -> bool {
        self.revisions.iter().any(|r| r.supersedes == Some(version) && r.delivered)
    }

    /// Bounded anchor block for worker prompts (dispatch rework rounds and steers): the
    /// effective requirement set with its version, so a compacted/restarted worker re-reads the
    /// CURRENT requirements instead of guessing from stale conversation memory.
    pub(crate) fn worker_anchor(&self) -> String {
        // A rework request already supplies its own task. Replaying an earlier command
        // as the goal could execute it twice or override the new request.
        let mut out = format!("[Pair Task Record v{} {}]", self.version, self.task_id);
        if let Some(goal) = &self.effective_goal {
            out.push_str(&format!("\nRevised goal: {}", excerpt(goal, 360)));
        }
        if let Some(c) = self.constraints.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push_str(&format!("\nConstraints: {}", excerpt(c, 240)));
        }
        if let Some(a) = self.acceptance.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push_str(&format!("\nAcceptance: {}", excerpt(a, 240)));
        }
        if let Some(slice) = &self.slice {
            let mut line = format!("Slice {}", slice.index);
            if let Some(total) = slice.total {
                line.push_str(&format!("/{total}"));
            }
            if let Some(label) = slice.label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                line.push_str(&format!(" ({label})"));
            }
            if let Some(plan) = slice.plan_summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                line.push_str(&format!(" — Overall plan: {}", excerpt(plan, 240)));
            }
            out.push_str(&format!("\n{line}"));
        }
        if let Some(o) = self.out_of_scope.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push_str(&format!("\nOut of scope: {}", excerpt(o, 240)));
        }
        let active: Vec<&PairTaskRevision> = self
            .revisions
            .iter()
            // Goal-lineage revisions are already presented as the Goal above.
            .filter(|r| r.delivered && r.version != self.goal_version && !self.is_superseded(r.version))
            .collect();
        if !active.is_empty() {
            out.push_str("\nEffective steers (latest wins):");
            for r in active.iter().rev().take(4) {
                let tag = match (r.kind.as_str(), r.supersedes) {
                    ("append", _) => "",
                    ("correct", Some(s)) => &format!(" (corrects v{s})"),
                    ("replace", Some(s)) => &format!(" (replaces v{s})"),
                    _ => "",
                };
                out.push_str(&format!("\n- v{}{tag}: {}", r.version, excerpt(&r.text, 220)));
            }
        }
        out.push_str(&format!(
            "\nCite taskRev {} in your <pair-result> receipt when you finish this dispatch.",
            self.version
        ));
        out
    }
}

fn excerpt(s: &str, max: usize) -> String {
    let (out, _) = truncate_utf8(s.trim(), max);
    out.replace('\n', " ⏎ ")
}

/// Keeps only the newest tasks, never evicting `keep_task`.
pub(crate) fn prune_tasks(tasks: &mut std::collections::BTreeMap<String, PairTaskRecord>, keep_task: &str) {
    while tasks.len() > MAX_TASKS_PER_BINDING {
        let evict = tasks.keys().filter(|k| k.as_str() != keep_task).min_by_key(|k| tasks[*k].updated_ms).cloned();
        match evict {
            Some(k) => {
                tasks.remove(&k);
            }
            None => break,
        }
    }
}

#[cfg(test)]
#[path = "task_record_tests.rs"]
mod task_record_tests;
