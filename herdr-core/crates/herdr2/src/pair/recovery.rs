//! Recovery point management (`pair.recovery.*`) and cross-session hidden ref inventory (`pair.refs`).
//!
//! Recovery points under `refs/herdr2/recovery/*` are immutable and never pruned by age.
//! Inspection and listing are strictly read-only (`GIT_OPTIONAL_LOCKS=0`); restoration always
//! materializes into an empty/new directory outside the owner repository; deletion requires an
//! exact `--expected-oid` atomic CAS check.

use super::*;
use crate::worktree;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const RECOVERY_PREFIX: &str = "refs/herdr2/recovery/";
const MAX_INSPECT_PATCH_BYTES: usize = 128 * 1024;
const RO_ENV: &[(&str, &str)] = &[("GIT_OPTIONAL_LOCKS", "0")];

fn resolve_repo_root(core: &Core, repo: Option<&str>) -> Result<PathBuf, RpcError> {
    let raw = match repo.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => {
            let inner = core.pair.inner.lock().unwrap_or_else(|p| p.into_inner());
            let from_binding = inner.state.bindings.values().next().map(|b| PathBuf::from(&b.cwd));
            let from_retired = inner.state.retired_worktrees.values().next().map(|r| PathBuf::from(&r.owner));
            from_binding
                .or(from_retired)
                .or_else(|| std::env::current_dir().ok())
                .ok_or_else(|| RpcError::invalid_params("pass `--repo <path>` to select a Git repository"))?
        }
    };
    worktree::normalize_owner(&raw)
        .map(|o| o.repo_root)
        .map_err(|e| RpcError::invalid_params(format!("invalid Git repository `{}`: {e}", raw.display())))
}

fn resolve_recovery_ref(target: &str) -> Result<(String, String), RpcError> {
    let trimmed = target.trim();
    let id = trimmed.strip_prefix(RECOVERY_PREFIX).unwrap_or(trimmed);
    if id.is_empty()
        || id.len() > 160
        || id.contains("..")
        || id.starts_with('/')
        || id.ends_with('/')
        || id.contains("//")
        || !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'/' | b'.'))
    {
        return Err(RpcError::invalid_params(format!("invalid recovery target `{target}`")));
    }
    Ok((format!("{RECOVERY_PREFIX}{id}"), id.to_string()))
}

fn run_git_ro(repo: &Path, args: &[&str]) -> Result<String, RpcError> {
    let out = crate::checkpoint::run_git_bytes(repo, args, RO_ENV, None).map_err(RpcError::internal)?;
    Ok(String::from_utf8_lossy(&out).trim_end_matches(['\r', '\n']).to_string())
}

fn validate_restore_destination(repo_root: &Path, to: &str) -> Result<PathBuf, RpcError> {
    let raw = to.trim();
    if raw.is_empty() {
        return Err(RpcError::invalid_params("`--to <path>` is required"));
    }
    let dest = PathBuf::from(raw);
    if !dest.is_absolute() {
        return Err(RpcError::invalid_params(format!("restore destination `{raw}` must be an absolute path")));
    }
    let repo_canon = repo_root.canonicalize().unwrap_or_else(|_| repo_root.to_path_buf());
    if let Ok(meta) = dest.symlink_metadata() {
        if meta.is_symlink() {
            return Err(RpcError::invalid_params(format!("refusing symlink restore destination `{raw}`")));
        }
        if !meta.is_dir() {
            return Err(RpcError::invalid_params(format!("restore destination `{raw}` exists and is not a directory")));
        }
        let mut entries = std::fs::read_dir(&dest)
            .map_err(|e| RpcError::internal(format!("failed reading destination `{raw}`: {e}")))?;
        if entries.next().is_some() {
            return Err(RpcError::invalid_params(format!(
                "refusing non-empty restore destination `{raw}`; choose a new or empty directory"
            )));
        }
        let dest_canon = dest.canonicalize().unwrap_or_else(|_| dest.clone());
        if dest_canon.starts_with(&repo_canon) || repo_canon.starts_with(&dest_canon) {
            return Err(RpcError::invalid_params(format!(
                "refusing to restore inside or above the owner repository (`{}`)",
                repo_canon.display()
            )));
        }
        return Ok(dest_canon);
    }
    // Check nearest existing ancestor so `--to` cannot sneak inside the owner repository.
    let mut probe = dest.parent();
    while let Some(p) = probe {
        if let Ok(c) = p.canonicalize() {
            if c.starts_with(&repo_canon) {
                return Err(RpcError::invalid_params(format!(
                    "refusing to restore inside the owner repository (`{}`)",
                    repo_canon.display()
                )));
            }
            break;
        }
        probe = p.parent();
    }
    if repo_canon.starts_with(&dest) {
        return Err(RpcError::invalid_params(format!(
            "refusing to restore above the owner repository (`{}`)",
            repo_canon.display()
        )));
    }
    Ok(dest)
}

impl PairRuntime {
    pub async fn recovery_list(
        &self,
        core: &Arc<Core>,
        p: PairRecoveryListParams,
    ) -> Result<PairRecoveryListResult, RpcError> {
        let repo_root = resolve_repo_root(core, p.repo.as_deref())?;
        let linked_map: BTreeMap<String, String> = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let mut m = BTreeMap::new();
            for r in inner.state.retired_worktrees.values() {
                for rref in &r.recovery_refs {
                    m.insert(rref.clone(), r.checkout_id.clone());
                }
            }
            m
        };
        let repo_str = repo_root.to_string_lossy().into_owned();
        let entries = tokio::task::spawn_blocking(move || -> Result<Vec<PairRecoveryEntry>, RpcError> {
            let raw = run_git_ro(
                &repo_root,
                &[
                    "for-each-ref",
                    "--sort=-committerdate",
                    "--format=%(refname)%09%(objectname)%09%(committerdate:iso-strict)%09%(subject)",
                    RECOVERY_PREFIX,
                ],
            )?;
            let mut out = Vec::new();
            for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                let mut parts = line.splitn(4, '\t');
                let reference = parts.next().unwrap_or("").to_string();
                let oid = parts.next().unwrap_or("").to_string();
                let created_iso = parts.next().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
                let subject = parts.next().unwrap_or("").to_string();
                let Some(id) = reference.strip_prefix(RECOVERY_PREFIX).map(str::to_owned) else {
                    continue;
                };
                let base_commit = run_git_ro(&repo_root, &["rev-parse", "--verify", "--quiet", &format!("{oid}^1")])
                    .ok()
                    .filter(|s| !s.is_empty());
                let changed_files = match base_commit.as_deref() {
                    Some(base) => run_git_ro(&repo_root, &["diff", "--no-renames", "--name-only", base, &oid])
                        .map(|s| s.lines().filter(|l| !l.is_empty()).count())
                        .unwrap_or(0),
                    None => 0,
                };
                out.push(PairRecoveryEntry {
                    linked_checkout: linked_map.get(&reference).cloned(),
                    reference,
                    id,
                    oid,
                    base_commit,
                    created_iso,
                    subject,
                    changed_files,
                });
            }
            Ok(out)
        })
        .await
        .map_err(|e| RpcError::internal(format!("recovery list task failed: {e}")))??;
        Ok(PairRecoveryListResult { repo_root: repo_str, entries })
    }

    pub async fn recovery_inspect(
        &self,
        core: &Arc<Core>,
        p: PairRecoveryInspectParams,
    ) -> Result<PairRecoveryInspectResult, RpcError> {
        let repo_root = resolve_repo_root(core, p.repo.as_deref())?;
        let (reference, _id) = resolve_recovery_ref(&p.target)?;
        let repo_str = repo_root.to_string_lossy().into_owned();
        tokio::task::spawn_blocking(move || -> Result<PairRecoveryInspectResult, RpcError> {
            let oid = run_git_ro(&repo_root, &["rev-parse", "--verify", "--quiet", &reference]).map_err(|_| {
                RpcError::new(
                    "not_found",
                    format!("recovery ref `{reference}` not found"),
                    "run `h2 pair recovery list` to inspect available recovery points",
                )
            })?;
            let meta = run_git_ro(&repo_root, &["show", "-s", "--format=%cI%09%s", &oid]).unwrap_or_default();
            let mut mp = meta.splitn(2, '\t');
            let created_iso = mp.next().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            let subject = mp.next().unwrap_or("").to_string();
            let base_commit = run_git_ro(&repo_root, &["rev-parse", "--verify", "--quiet", &format!("{oid}^1")])
                .ok()
                .filter(|s| !s.is_empty());
            let (stat, raw_patch) = match base_commit.as_deref() {
                Some(base) => (
                    run_git_ro(&repo_root, &["diff", "--no-renames", "--stat", base, &oid]).unwrap_or_default(),
                    crate::checkpoint::run_git_bytes(
                        &repo_root,
                        &["diff", "--no-renames", "--binary", base, &oid],
                        RO_ENV,
                        None,
                    )
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default(),
                ),
                None => {
                    (run_git_ro(&repo_root, &["show", "--stat", "--format=", &oid]).unwrap_or_default(), String::new())
                }
            };
            let (patch, truncated) = prompts::truncate_utf8(&raw_patch, MAX_INSPECT_PATCH_BYTES);
            Ok(PairRecoveryInspectResult {
                repo_root: repo_str,
                reference,
                oid,
                base_commit,
                created_iso,
                subject,
                stat,
                patch,
                truncated,
            })
        })
        .await
        .map_err(|e| RpcError::internal(format!("recovery inspect task failed: {e}")))?
    }

    pub async fn recovery_restore(
        &self,
        core: &Arc<Core>,
        p: PairRecoveryRestoreParams,
    ) -> Result<PairRecoveryRestoreResult, RpcError> {
        let repo_root = resolve_repo_root(core, p.repo.as_deref())?;
        let (reference, _id) = resolve_recovery_ref(&p.target)?;
        let dest = validate_restore_destination(&repo_root, &p.to)?;
        let repo_str = repo_root.to_string_lossy().into_owned();
        tokio::task::spawn_blocking(move || -> Result<PairRecoveryRestoreResult, RpcError> {
            let oid = run_git_ro(&repo_root, &["rev-parse", "--verify", "--quiet", &reference]).map_err(|_| {
                RpcError::new(
                    "not_found",
                    format!("recovery ref `{reference}` not found"),
                    "run `h2 pair recovery list` to inspect available recovery points",
                )
            })?;
            // Materialize the commit tree into a brand-new / empty destination using a private
            // temporary index file so the owner repository's HEAD, index, and files stay untouched.
            std::fs::create_dir_all(&dest)
                .map_err(|e| RpcError::internal(format!("failed creating `{}`: {e}", dest.display())))?;
            let dest_canon = dest.canonicalize().unwrap_or(dest);
            let tmp_index = std::env::temp_dir().join(format!(
                "herdr2-recovery-idx-{}-{}",
                std::process::id(),
                crate::drove::crypto::rand_id("idx")
            ));
            let idx_str = tmp_index.to_string_lossy().into_owned();
            let idx_env = [("GIT_INDEX_FILE", idx_str.as_str()), ("GIT_OPTIONAL_LOCKS", "0")];
            let mut prefix = dest_canon.to_string_lossy().into_owned();
            if !prefix.ends_with(std::path::MAIN_SEPARATOR) {
                prefix.push(std::path::MAIN_SEPARATOR);
            }
            let res = (|| -> Result<usize, RpcError> {
                crate::checkpoint::run_git_bytes(&repo_root, &["read-tree", &oid], &idx_env, None)
                    .map_err(RpcError::internal)?;
                let files_raw = crate::checkpoint::run_git_bytes(&repo_root, &["ls-files", "-z"], &idx_env, None)
                    .map_err(RpcError::internal)?;
                let file_count = files_raw.split(|b| *b == 0).filter(|s| !s.is_empty()).count();
                crate::checkpoint::run_git_bytes(
                    &repo_root,
                    &["checkout-index", "--all", &format!("--prefix={prefix}")],
                    &idx_env,
                    None,
                )
                .map_err(RpcError::internal)?;
                Ok(file_count)
            })();
            let _ = std::fs::remove_file(&tmp_index);
            let files = res?;
            Ok(PairRecoveryRestoreResult {
                repo_root: repo_str,
                reference,
                oid,
                restored_to: dest_canon.to_string_lossy().into_owned(),
                files,
            })
        })
        .await
        .map_err(|e| RpcError::internal(format!("recovery restore task failed: {e}")))?
    }

    pub async fn recovery_delete(
        &self,
        core: &Arc<Core>,
        p: PairRecoveryDeleteParams,
    ) -> Result<PairRecoveryDeleteResult, RpcError> {
        let repo_root = resolve_repo_root(core, p.repo.as_deref())?;
        let (reference, _id) = resolve_recovery_ref(&p.target)?;
        let expected = p.expected_oid.trim().to_string();
        if expected.len() < 7 || expected.len() > 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(RpcError::invalid_params(
                "`--expected-oid <sha>` must be a valid Git object SHA from `h2 pair recovery list`",
            ));
        }
        let repo_str = repo_root.to_string_lossy().into_owned();
        tokio::task::spawn_blocking(move || -> Result<PairRecoveryDeleteResult, RpcError> {
            let live_oid = run_git_ro(&repo_root, &["rev-parse", "--verify", "--quiet", &reference]).map_err(|_| {
                RpcError::new(
                    "not_found",
                    format!("recovery ref `{reference}` not found"),
                    "run `h2 pair recovery list` to check remaining recovery points",
                )
            })?;
            if live_oid != expected {
                return Err(RpcError::new(
                    "stale_oid",
                    format!("recovery ref `{reference}` points to {live_oid}, not {expected}"),
                    "re-inspect with `h2 pair recovery list` and pass the exact full OID",
                ));
            }
            // Atomic CAS delete: fails if the ref changed concurrently.
            crate::checkpoint::run_git_bytes(&repo_root, &["update-ref", "-d", &reference, &expected], &[], None)
                .map_err(|e| RpcError::internal(format!("failed deleting `{reference}`: {e}")))?;
            Ok(PairRecoveryDeleteResult { repo_root: repo_str, reference, deleted_oid: expected })
        })
        .await
        .map_err(|e| RpcError::internal(format!("recovery delete task failed: {e}")))?
    }

    /// Read-only cross-session aware inventory of all `refs/herdr2/*` hidden refs in a repository.
    /// Never mutates refs; unknown refs (potentially owned by another `H2_SESSION`) are marked
    /// `unknown_or_other_session` with `safe_to_prune = false`.
    pub async fn list_refs(&self, core: &Arc<Core>, p: PairRefsParams) -> Result<PairRefsResult, RpcError> {
        let repo_root = resolve_repo_root(core, p.repo.as_deref())?;
        let (active_mains, active_cands, active_applied, active_pair_refs, retired_recovery, retired_cands) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let mut mains = BTreeSet::new();
            let mut cands: BTreeMap<String, String> = BTreeMap::new();
            let mut applied: BTreeMap<String, String> = BTreeMap::new();
            let mut pair_refs = BTreeSet::new();
            for b in inner.state.bindings.values() {
                mains.insert(b.main_addr.clone());
                for r in &b.history {
                    if let Some(c) = r.candidate.as_ref() {
                        let landing = r.landed.as_ref().map(|l| {
                            if l.manual {
                                "manual_mixed"
                            } else if l.worktree_applied {
                                "worktree_applied"
                            } else {
                                "fast_forwarded"
                            }
                        });
                        let desc = match landing {
                            Some(kind) => format!("binding {} dispatch {} ({}, {})", b.main_addr, r.id, r.status, kind),
                            None => format!("binding {} dispatch {} ({})", b.main_addr, r.id, r.status),
                        };
                        cands.insert(c.commit.clone(), desc.clone());
                        applied.insert(c.commit.clone(), desc);
                    }
                    if let Some(pre) = r.pre_ref.as_deref() {
                        pair_refs.insert(pre.to_string());
                    }
                    if let Some(post) = r.post_ref.as_deref() {
                        pair_refs.insert(post.to_string());
                    }
                }
            }
            let mut r_rec: BTreeMap<String, String> = BTreeMap::new();
            let mut r_cands: BTreeMap<String, String> = BTreeMap::new();
            for r in inner.state.retired_worktrees.values() {
                for rref in &r.recovery_refs {
                    r_rec.insert(rref.clone(), format!("retired checkout {} ({:?})", r.checkout_id, r.state));
                }
                if let Some(c) = r.landed_candidate.as_ref() {
                    r_cands.insert(c.commit.clone(), format!("retired checkout {}", r.checkout_id));
                }
            }
            (mains, cands, applied, pair_refs, r_rec, r_cands)
        };
        let drove_cands: BTreeMap<String, String> = {
            let mut m = BTreeMap::new();
            for run in core.drove.store.list_runs() {
                for task in core.drove.store.list_tasks(&run.id) {
                    if let Some(candidate) = task.delivery.and_then(|delivery| delivery.candidate) {
                        m.insert(candidate.commit, format!("drove run {} task {}", run.id, task.id));
                    }
                }
            }
            m
        };

        let repo_str = repo_root.to_string_lossy().into_owned();
        let entries = tokio::task::spawn_blocking(move || -> Result<Vec<PairRefEntry>, RpcError> {
            let raw = run_git_ro(
                &repo_root,
                &["for-each-ref", "--format=%(refname)%09%(objectname)%09%(objecttype)", "refs/herdr2/"],
            )?;
            let mut out = Vec::new();
            for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                let mut parts = line.splitn(3, '\t');
                let reference = parts.next().unwrap_or("").to_string();
                let oid = parts.next().unwrap_or("").to_string();
                let obj_type = parts.next().unwrap_or("");
                let (category, ownership, detail, safe_to_prune) = if reference.starts_with(RECOVERY_PREFIX) {
                    let det = retired_recovery.get(&reference).cloned().or_else(|| {
                        Some("immutable recovery snapshot (explicit delete with --expected-oid only)".into())
                    });
                    ("recovery", "recovery_point", det, false)
                } else if let Some(sha) = reference.strip_prefix("refs/herdr2/candidates/") {
                    if let Some(d) = active_cands.get(sha) {
                        ("candidate", "active_binding", Some(d.clone()), false)
                    } else if let Some(d) = retired_cands.get(sha) {
                        ("candidate", "retired_checkout", Some(d.clone()), false)
                    } else if let Some(d) = drove_cands.get(sha) {
                        ("candidate", "drove_run", Some(d.clone()), false)
                    } else {
                        (
                            "candidate",
                            "unknown_or_other_session",
                            Some("not referenced by this session; do not auto-prune".into()),
                            false,
                        )
                    }
                } else if let Some(sha) = reference.strip_prefix("refs/herdr2/applied/") {
                    if let Some(d) = active_applied.get(sha) {
                        ("applied", "active_binding", Some(d.clone()), false)
                    } else {
                        (
                            "applied",
                            "unknown_or_other_session",
                            Some("worktree-applied receipt (or another session); keep for undo safety".into()),
                            false,
                        )
                    }
                } else if let Some(rest) = reference.strip_prefix("refs/herdr2/pair/") {
                    let main_part = rest.split('/').next().unwrap_or("");
                    if active_pair_refs.contains(&reference) || active_mains.contains(main_part) {
                        let extra = if obj_type == "tree" {
                            format!("active binding {main_part} (tree-pointing pre/post ref)")
                        } else {
                            format!("active binding {main_part}")
                        };
                        ("pair", "active_binding", Some(extra), false)
                    } else {
                        (
                            "pair",
                            "unknown_or_other_session",
                            Some("not referenced by this session; do not auto-prune".into()),
                            false,
                        )
                    }
                } else {
                    ("other", "unknown_or_other_session", None, false)
                };
                out.push(PairRefEntry {
                    reference,
                    category: category.into(),
                    oid,
                    ownership: ownership.into(),
                    detail,
                    safe_to_prune,
                });
            }
            Ok(out)
        })
        .await
        .map_err(|e| RpcError::internal(format!("refs inventory task failed: {e}")))??;
        Ok(PairRefsResult { repo_root: repo_str, entries })
    }
}
