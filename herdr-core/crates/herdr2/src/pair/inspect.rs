//! A reading bookmark never carries a reviewer verdict or changes eligibility.
use super::insights;
use super::*;
use crate::worktree;

fn identity(r: &PairDispatchRecord) -> Result<PairReadReceipt, RpcError> {
    let c = r.candidate.as_ref().ok_or_else(|| RpcError::invalid_params("no pinned candidate"))?;
    c.validate().map_err(RpcError::internal)?;
    let evidence: Vec<_> = r
        .external_patches
        .iter()
        .map(|p| (&p.repo, p.batch, &p.source, &p.base, &p.sha256, &p.files, p.truncated))
        .collect();
    let digest = crate::drove::crypto::sha256_hex(
        &serde_json::to_vec(&(&r.external_repos, &r.external_files, evidence))
            .map_err(|e| RpcError::internal(e.to_string()))?,
    );
    Ok(PairReadReceipt {
        task_id: r.task_id.clone().unwrap_or_else(|| r.id.clone()),
        dispatch_id: r.id.clone(),
        base_commit: c.base_commit.clone(),
        commit: c.commit.clone(),
        tree: c.tree.clone(),
        evidence_digest: digest,
    })
}

fn scope(now: &PairReadReceipt, old: Option<&PairReadReceipt>) -> (&'static str, &'static str) {
    match old {
        None => ("full", "first_read"),
        Some(prev) if prev.task_id != now.task_id => ("full", "new_task"),
        Some(prev) if prev.base_commit != now.base_commit => ("full", "base_changed"),
        Some(prev) if prev.evidence_digest != now.evidence_digest => ("full", "external_changed"),
        Some(prev) if prev == now => ("unchanged", "same_candidate"),
        Some(_) => ("incremental", "new_candidate"),
    }
}

fn navigation(b: &PairBinding, r: &PairDispatchRecord, read: &PairInspectResult) -> Vec<PairReviewPath> {
    use std::collections::BTreeMap;
    let files: BTreeMap<_, _> = r.files.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut cited = BTreeMap::<&str, Vec<u32>>::new();
    for record in b.history.iter().rev().filter(|x| x.task_id.as_deref().unwrap_or(&x.id) == read.identity.task_id) {
        for finding in record.review.iter().flat_map(|review| &review.findings) {
            if let Some(file) = finding.file.as_deref() {
                let lines = cited.entry(file).or_default();
                if let Some(line) = finding.line
                    && lines.len() < 8
                    && !lines.contains(&line)
                {
                    lines.push(line);
                }
            }
        }
    }
    let mut paths = Vec::new();
    for path in &read.files {
        let name = path.to_ascii_lowercase();
        let mut signals = Vec::new();
        let stats = files.get(path.as_str());
        if let Some(reason) = insights::path_risk(&name) {
            signals.push(reason.to_owned());
        }
        if stats.is_some_and(|f| matches!(f.status.as_deref(), Some("deleted" | "D"))) {
            signals.push("deletion".into());
        }
        if cited.contains_key(path.as_str()) {
            signals.push("review_finding".into());
        }
        let category = if stats.is_some_and(|f| f.binary) {
            "binary"
        } else if name.ends_with(".md") || name.starts_with("docs/") {
            "docs"
        } else if name.starts_with("tests/")
            || name.contains("/tests/")
            || name.contains("_test")
            || name.contains(".test.")
        {
            "test"
        } else if name.ends_with(".lock")
            || name.ends_with(".toml")
            || name.ends_with(".json")
            || name.ends_with(".yaml")
        {
            "configuration"
        } else {
            "source"
        };
        paths.push(PairReviewPath {
            path: path.clone(),
            category: category.into(),
            signals,
            finding_lines: cited.get(path.as_str()).cloned().unwrap_or_default(),
            changed_since_read: read.scope == "incremental",
        });
    }
    paths.sort_by_key(|p| p.signals.is_empty());
    paths.truncate(100);
    paths
}

impl PairRuntime {
    pub async fn inspect(&self, core: &Arc<Core>, p: PairInspectParams) -> Result<PairInspectResult, RpcError> {
        let (b, _guard) = self.owner_binding(core, p.main.as_deref(), p.caller.as_deref())?;
        let r = b
            .history
            .last()
            .filter(|r| r.id == p.dispatch_id && !matches!(r.status.as_str(), "merged" | "rolled_back"))
            .ok_or_else(|| RpcError::invalid_params("inspect the latest unintegrated dispatch"))?;
        let now = identity(r)?;
        if !r.evidence_issues.is_empty() {
            return Err(RpcError::invalid_params("incomplete external evidence"));
        }
        let patches = r.external_patches.clone();
        let ack = p.candidate.is_some();
        if p.candidate.as_ref().is_some_and(|c| c != &now.commit)
            || p.evidence_digest.as_ref().is_some_and(|d| d != &now.evidence_digest)
            || (ack && !r.external_patches.is_empty() && p.evidence_digest.is_none())
        {
            return Err(RpcError::invalid_params("match the current candidate and external evidence digest"));
        }
        let old = b.history.iter().rev().find_map(|prior| {
            prior.inspection.as_ref().filter(|receipt| identity(prior).as_ref().ok() == Some(*receipt))
        });
        let (mode, reason) = scope(&now, old);
        let mut result = PairInspectResult {
            identity: now.clone(),
            navigation: Vec::new(),
            navigation_truncated: false,
            complete_local_patch: false,
            recorded: r.inspection.as_ref() == Some(&now),
            scope: mode.into(),
            reason: reason.into(),
            previous_dispatch_id: old.map(|o| o.dispatch_id.clone()),
            files: Vec::new(),
            external_repos: r.external_repos.clone(),
            cumulative_files: r.files.len(),
            patch: String::new(),
            truncated: false,
        };
        let mut candidate = r.candidate.clone().expect("identity checked");
        let iso = takeover::checkout(&b)?;
        let previous = old.cloned();
        let mut result = tokio::task::spawn_blocking(move || {
            evidence::check(&patches).map_err(|issue| {
                RpcError::new("invalid_state", issue, "refresh external evidence before inspection")
            })?;
            if let Some(drift) = isolation::drift(&iso, Some(&candidate)) {
                return Err(RpcError::new("invalid_state", drift, "refresh the candidate before recording a read"));
            }
            if ack || mode == "unchanged" {
                return Ok(result);
            }
            if !candidate.provider_repos.is_empty() {
                let from = previous.as_ref().filter(|_| mode == "incremental").map(|p| p.commit.as_str());
                let d = provider::diff(&iso.repo_root, &candidate.commit, from, None).map_err(RpcError::internal)?;
                result.files = d.files.into_iter().map(|f| f.path).collect();
                (result.patch, result.truncated) = truncate_utf8(&d.patch, MAX_DIFF_EXCERPT_BYTES);
                result.truncated |= d.truncated;
                return Ok(result);
            }
            if mode == "incremental"
                && let Some(prev) = previous
            {
                // The earlier attempt's ref may have expired. The current cumulative diff
                // is always the conservative fallback, including deletions and reversions.
                match worktree::changed_files_between(&iso.repo_root, &prev.tree, &candidate.tree) {
                    Ok(changes) => {
                        candidate.base_commit = prev.tree;
                        result.files = changes.into_iter().map(|f| f.path).collect();
                    }
                    Err(_) => {
                        result.scope = "full".into();
                        result.reason = "prior_tree_unavailable".into();
                    }
                }
            }
            if result.scope == "full" {
                result.files = candidate.changed_files.iter().map(|f| f.path.clone()).collect();
            }
            let patch = worktree::diff_patch(&iso.repo_root, &candidate, &[]).map_err(RpcError::internal)?;
            (result.patch, result.truncated) = truncate_utf8(&patch, MAX_DIFF_EXCERPT_BYTES);
            Ok::<_, RpcError>(result)
        })
        .await
        .map_err(|e| RpcError::internal(e.to_string()))??;
        if !ack && result.scope != "unchanged" {
            result.complete_local_patch = result.scope == "full"
                && !result.truncated
                && result.files.len() == r.files.len()
                && !r.files.iter().any(|f| f.binary)
                && !result.patch.is_empty()
                && result.files.iter().collect::<std::collections::BTreeSet<_>>()
                    == r.files.iter().map(|f| &f.path).collect();
            result.navigation = navigation(&b, r, &result);
            result.navigation_truncated = result.navigation.len() < result.files.len();
        }
        if ack && !result.recorded {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let rec = inner
                .state
                .bindings
                .get_mut(&b.main_addr)
                .filter(|cur| cur.bound_ms == b.bound_ms && cur.active_dispatch_id.is_none())
                .and_then(|cur| cur.history.last_mut())
                .filter(|last| identity(last).ok().as_ref() == Some(&now) && last.status == r.status)
                .ok_or_else(|| RpcError::invalid_params("candidate changed during inspection"))?;
            let prior = rec.inspection.replace(now);
            if let Err(e) = save_state(&self.state_path, &inner.state) {
                inner.state.bindings.get_mut(&b.main_addr).unwrap().history.last_mut().unwrap().inspection = prior;
                return Err(RpcError::internal(e.to_string()));
            }
            drop(inner);
            self.notify_change(core);
            result.recorded = true;
        }
        Ok(result)
    }
}

#[test]
fn different_baselines_tasks_and_evidence_invalidate_read_scope() {
    let old = PairReadReceipt {
        task_id: "t".into(),
        dispatch_id: "d".into(),
        base_commit: "base".into(),
        commit: "sha".into(),
        tree: "tree".into(),
        evidence_digest: "e".into(),
    };
    for next in [
        PairReadReceipt { task_id: "next".into(), ..old.clone() },
        PairReadReceipt { base_commit: "new".into(), ..old.clone() },
        PairReadReceipt { evidence_digest: "changed".into(), ..old.clone() },
    ] {
        assert_eq!(scope(&next, Some(&old)).0, "full");
    }
    let next = PairReadReceipt { dispatch_id: "another".into(), ..old.clone() };
    assert_eq!(scope(&next, Some(&old)).0, "incremental");
}
