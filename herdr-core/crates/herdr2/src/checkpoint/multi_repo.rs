//! Multi-repository checkpoint capture helpers extracted from `checkpoint.rs`.
use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) async fn capture_non_git_target_checkpoint(
    core: &std::sync::Arc<crate::runtime::Core>,
    target: crate::runtime::TargetKey,
    addr: &str,
    cwd: &str,
    ckpt_turn: u64,
    session_turn: Option<u64>,
    prev_multi_repo: Option<MultiRepoCheckpointMeta>,
    effective_prompt: Option<String>,
    label: Option<String>,
    skip_if_present: bool,
    record_transcript_entry: bool,
    session_slug: &str,
    ref_owner: &str,
) -> Result<Option<CheckpointMeta>, String> {
    if !crate::workspace_repos::discover_local_git_repos(Path::new(cwd)).is_empty() {
        return capture_multi_repo_target_checkpoint(
            core,
            target,
            addr,
            cwd,
            ckpt_turn,
            session_turn,
            prev_multi_repo,
            effective_prompt,
            label,
            skip_if_present,
            record_transcript_entry,
            session_slug,
            ref_owner,
        )
        .await;
    }
    if ckpt_turn > 0 {
        let mut st = core.lock();
        let mut tc = core.target_checkpoints(&mut st, addr);
        if tc.active_turn_num.is_none() || tc.active_turn_num == Some(ckpt_turn) {
            let had =
                tc.active_turn_num.is_some() || tc.active_turn_prompt.is_some() || tc.active_session_turn.is_some();
            tc.active_turn_num = None;
            tc.active_turn_prompt = None;
            tc.active_session_turn = None;
            if had {
                core.save_target_checkpoints(&mut st, tc);
            }
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn capture_non_git_noop_target_checkpoint(
    core: &std::sync::Arc<crate::runtime::Core>,
    target: crate::runtime::TargetKey,
    addr: &str,
    cwd: &str,
    turn: u64,
    prev_meta: Option<CheckpointMeta>,
    stale_pre_ref: Option<String>,
    effective_prompt: Option<String>,
    skip_if_present: bool,
    record_transcript_entry: bool,
    session_slug: &str,
    ref_owner: &str,
) -> Result<Option<CheckpointMeta>, String> {
    if !crate::workspace_repos::discover_local_git_repos(Path::new(cwd)).is_empty() {
        return capture_multi_repo_noop_target_checkpoint(
            core,
            target,
            addr,
            cwd,
            turn,
            prev_meta.and_then(|meta| meta.multi_repo),
            stale_pre_ref,
            effective_prompt,
            skip_if_present,
            record_transcript_entry,
            session_slug,
            ref_owner,
        )
        .await;
    }
    if turn > 0 {
        let mut st = core.lock();
        let mut tc = core.target_checkpoints(&mut st, addr);
        if tc.active_turn_num.is_none() || tc.active_turn_num == Some(turn) {
            let had =
                tc.active_turn_num.is_some() || tc.active_turn_prompt.is_some() || tc.active_session_turn.is_some();
            tc.active_turn_num = None;
            tc.active_turn_prompt = None;
            tc.active_session_turn = None;
            if had {
                core.save_target_checkpoints(&mut st, tc);
            }
        }
    }
    Ok(None)
}

/// Restores every repository in a multi-repository checkpoint. Callers must perform their
/// destructive-operation safety checks before invoking this helper.
pub fn restore_multi_repo_checkpoint(meta: &crate::workspace_repos::MultiRepoCheckpointMeta) -> Result<(), String> {
    for repo_meta in &meta.repos {
        let repo = probe_repo(Path::new(&repo_meta.root))
            .ok_or_else(|| format!("repository `{}` is no longer a Git worktree", repo_meta.root))?;
        restore_checkpoint(&repo, &repo_meta.ref_name, Some(&repo.toplevel))?;
    }
    Ok(())
}

/// Captures one checkpoint per independent Git repository below a non-Git workspace root.
/// Each repository owns its own hidden ref and metadata record. This deliberately keeps the
/// existing single-repository checkpoint path unchanged.
#[allow(clippy::too_many_arguments)]
async fn capture_multi_repo_target_checkpoint(
    core: &std::sync::Arc<crate::runtime::Core>,
    target: crate::runtime::TargetKey,
    addr: &str,
    cwd: &str,
    ckpt_turn: u64,
    session_turn: Option<u64>,
    prev_multi_repo: Option<crate::workspace_repos::MultiRepoCheckpointMeta>,
    effective_prompt: Option<String>,
    label: Option<String>,
    skip_if_present: bool,
    record_transcript_entry: bool,
    session_slug: &str,
    ref_owner: &str,
) -> Result<Option<CheckpointMeta>, String> {
    let root = Path::new(cwd).to_path_buf();
    let discovered = crate::workspace_repos::discover_local_git_repos(&root);
    let session_slug_for_capture = session_slug.to_string();
    let ref_owner_for_capture = ref_owner.to_string();
    let snapshots =
        tokio::task::spawn_blocking(move || -> Result<Vec<crate::workspace_repos::RepoCheckpointSnapshot>, String> {
            let mut snapshots = Vec::new();
            for local in discovered {
                let Some(repo) = probe_repo(&local.root) else {
                    continue;
                };
                let ref_name = crate::workspace_repos::repo_checkpoint_ref(
                    &session_slug_for_capture,
                    &ref_owner_for_capture,
                    &local.logical_name,
                    ckpt_turn,
                );
                let previous = prev_multi_repo
                    .as_ref()
                    .and_then(|multi| multi.repos.iter().find(|item| item.logical_name == local.logical_name));
                let (commit_oid, base_head, files) =
                    capture_checkpoint(&repo, &ref_name).map(|(commit, head, _)| {
                        let files = if ckpt_turn > 0 {
                            previous
                                .and_then(|item| summarize_turn_files(&repo, &item.ref_name, &ref_name).ok())
                                .unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        (commit, head, files)
                    })?;
                snapshots.push(crate::workspace_repos::RepoCheckpointSnapshot {
                    repo: local,
                    base_head,
                    commit_oid,
                    files,
                });
            }
            Ok(snapshots)
        })
        .await
        .map_err(|e| format!("multi-repository checkpoint task panicked: {e}"))??;
    if snapshots.is_empty() {
        return Ok(None);
    }

    let clean_label = label.and_then(|s| {
        let trimmed = s.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    });
    let label_source = clean_label.as_ref().map(|_| "manual".to_string());
    let mut multi =
        crate::workspace_repos::multi_repo_checkpoint_meta(session_slug, ref_owner, ckpt_turn, now_ms(), snapshots);
    multi.session_turn = (ckpt_turn > 0).then_some(session_turn).flatten();
    multi.prompt = (ckpt_turn > 0).then(|| effective_prompt.clone()).flatten();
    multi.label = clean_label.clone();
    multi.label_source = label_source.clone();
    let serialized = serde_json::to_vec(&multi).map_err(|e| format!("serialize multi-repository checkpoint: {e}"))?;
    let commit_oid = crate::drove::crypto::sha256_hex(&serialized);
    let ref_name =
        format!("refs/herdr2/multi-checkpoints/{}/{}", crate::checkpoint::slug_segment(ref_owner), ckpt_turn);
    let mut files = Vec::new();
    for repo in &multi.repos {
        files.extend(repo.files.iter().cloned().map(|mut file| {
            file.path = format!("{}/{}", repo.logical_name, file.path);
            file
        }));
    }
    if files.len() > 200 {
        files.truncate(200);
    }
    let meta = {
        let mut st = core.lock();
        let still_exists = match target {
            crate::runtime::TargetKey::Agent(id) => st.reg.agents.contains_key(&id),
            crate::runtime::TargetKey::Terminal(id) => st.pty_reg.terminals.contains_key(&id),
        };
        if !still_exists {
            return Ok(None);
        }
        let mut tc = core.target_checkpoints(&mut st, addr);
        if skip_if_present && tc.checkpoints.iter().any(|item| item.turn == ckpt_turn) {
            return Ok(None);
        }
        let prompt_final = if ckpt_turn > 0 {
            let prompt = effective_prompt.or_else(|| tc.active_turn_prompt.clone());
            if tc.active_turn_num.is_none() || tc.active_turn_num == Some(ckpt_turn) {
                tc.active_turn_prompt = None;
                tc.active_turn_num = None;
                tc.active_session_turn = None;
            }
            prompt
        } else {
            None
        };
        let meta = CheckpointMeta {
            turn: ckpt_turn,
            session_turn: (ckpt_turn > 0).then_some(session_turn).flatten(),
            ref_name: ref_name.clone(),
            commit_oid: commit_oid.clone(),
            head_oid: None,
            prompt: prompt_final,
            label: clean_label,
            label_source,
            files: files.clone(),
            multi_repo: Some(multi.clone()),
            ts_ms: multi.ts_ms,
        };
        tc.repo_root = Some(cwd.to_string());
        tc.checkpoints.retain(|item| item.turn != ckpt_turn);
        tc.checkpoints.push(meta.clone());
        tc.checkpoints.sort_by_key(|item| item.turn);
        while tc.checkpoints.len() > 80 {
            let drop_idx = usize::from(tc.checkpoints.first().is_some_and(|item| item.turn == 0));
            tc.checkpoints.remove(drop_idx);
        }
        core.save_target_checkpoints(&mut st, tc);
        match target {
            crate::runtime::TargetKey::Agent(id) => {
                if turn_is_new(ckpt_turn, &st.reg.agents.get(&id).map(|a| a.turn))
                    && let Some(agent) = st.reg.agents.get_mut(&id)
                {
                    agent.turn = ckpt_turn;
                    core.save(&st);
                }
                if record_transcript_entry && ckpt_turn > 0 {
                    core.record_transcript(
                        &mut st,
                        id,
                        crate::transcript::Entry::Checkpoint {
                            turn: ckpt_turn,
                            ref_name: ref_name.clone(),
                            commit_oid: commit_oid.clone(),
                            head_oid: None,
                            files: files.clone(),
                            ts_ms: multi.ts_ms,
                        },
                    );
                }
                core.emit(&mut st, "checkpoint", id, serde_json::json!({ "meta": &meta }));
            }
            crate::runtime::TargetKey::Terminal(id) => {
                if turn_is_new(ckpt_turn, &st.pty_reg.terminals.get(&id).map(|terminal| terminal.turn))
                    && let Some(terminal) = st.pty_reg.terminals.get_mut(&id)
                {
                    terminal.turn = ckpt_turn;
                    core.save_pty(&st);
                }
                core.emit_pty(&mut st, "checkpoint", id, serde_json::json!({ "meta": &meta }));
            }
        }
        meta
    };
    Ok(Some(meta))
}

fn turn_is_new(turn: u64, current: &Option<u64>) -> bool {
    current.is_none_or(|value| turn > value)
}

fn multi_repo_checkpoint_envelope(
    ref_owner: &str,
    turn: u64,
    session_turn: Option<u64>,
    prompt: Option<String>,
    label: Option<String>,
    label_source: Option<String>,
    files: Vec<CheckpointFileStat>,
    mut multi: MultiRepoCheckpointMeta,
) -> Result<CheckpointMeta, String> {
    multi.session_turn = (turn > 0).then_some(session_turn).flatten();
    multi.prompt = (turn > 0).then(|| prompt.clone()).flatten();
    multi.label = label.clone();
    multi.label_source = label_source.clone();
    let serialized = serde_json::to_vec(&multi).map_err(|e| format!("serialize multi-repository checkpoint: {e}"))?;
    let commit_oid = crate::drove::crypto::sha256_hex(&serialized);
    let ref_name = crate::workspace_repos::multi_repo_checkpoint_ref(ref_owner, turn);
    let ts_ms = multi.ts_ms;
    Ok(CheckpointMeta {
        turn,
        session_turn: (turn > 0).then_some(session_turn).flatten(),
        ref_name,
        commit_oid,
        head_oid: None,
        prompt,
        label,
        label_source,
        files,
        multi_repo: Some(multi),
        ts_ms,
    })
}

fn capture_multi_repo_noop_snapshots(
    root: &Path,
    session_slug: &str,
    ref_owner: &str,
    turn: u64,
    prev_multi_repo: Option<MultiRepoCheckpointMeta>,
    stale_pre_ref: bool,
) -> Result<Vec<RepoCheckpointSnapshot>, String> {
    let discovered = crate::workspace_repos::discover_local_git_repos(root);
    let mut snapshots = Vec::new();
    for local in discovered {
        let Some(repo) = probe_repo(&local.root) else {
            continue;
        };
        if stale_pre_ref {
            let pre_ref = crate::workspace_repos::repo_pre_turn_checkpoint_ref(
                session_slug,
                ref_owner,
                &local.logical_name,
                turn,
            );
            let _ = delete_checkpoint_ref_names(&repo, &[pre_ref]);
        }
        let ref_name = crate::workspace_repos::repo_checkpoint_ref(session_slug, ref_owner, &local.logical_name, turn);
        let previous = prev_multi_repo
            .as_ref()
            .and_then(|multi| multi.repos.iter().find(|item| item.logical_name == local.logical_name));
        if let Some(prev) = previous
            && let Ok(oid) = resolve_commit(&repo, &prev.ref_name)
        {
            run_git_bytes(&repo.toplevel, &["update-ref", &ref_name, &oid], &[], None)?;
            snapshots.push(RepoCheckpointSnapshot {
                repo: local,
                base_head: prev.base_head.clone(),
                commit_oid: oid,
                files: Vec::new(),
            });
            continue;
        }
        let (commit_oid, base_head, _) = capture_checkpoint(&repo, &ref_name)?;
        snapshots.push(RepoCheckpointSnapshot { repo: local, base_head, commit_oid, files: Vec::new() });
    }
    Ok(snapshots)
}

#[allow(clippy::too_many_arguments)]
async fn capture_multi_repo_noop_target_checkpoint(
    core: &std::sync::Arc<crate::runtime::Core>,
    target: crate::runtime::TargetKey,
    addr: &str,
    cwd: &str,
    turn: u64,
    prev_multi_repo: Option<MultiRepoCheckpointMeta>,
    stale_pre_ref: Option<String>,
    effective_prompt: Option<String>,
    skip_if_present: bool,
    record_transcript_entry: bool,
    session_slug: &str,
    ref_owner: &str,
) -> Result<Option<CheckpointMeta>, String> {
    use crate::runtime::TargetKey;
    let root = Path::new(cwd).to_path_buf();
    let slug = session_slug.to_string();
    let owner = ref_owner.to_string();
    let snapshots = tokio::task::spawn_blocking(move || {
        capture_multi_repo_noop_snapshots(&root, &slug, &owner, turn, prev_multi_repo, stale_pre_ref.is_some())
    })
    .await
    .map_err(|e| format!("multi-repository noop checkpoint task panicked: {e}"))??;
    if snapshots.is_empty() {
        return Ok(None);
    }
    let ts_ms = now_ms();
    let mut st = core.lock();
    let still_exists = match target {
        TargetKey::Agent(id) => st.reg.agents.contains_key(&id),
        TargetKey::Terminal(id) => st.pty_reg.terminals.contains_key(&id),
    };
    if !still_exists {
        return Ok(None);
    }
    let mut tc = core.target_checkpoints(&mut st, addr);
    if skip_if_present && tc.checkpoints.iter().any(|c| c.turn == turn) {
        return Ok(None);
    }
    tc.pre_turn_refs.remove(&turn);
    let prompt_final = if turn > 0 {
        let p = effective_prompt.or_else(|| tc.active_turn_prompt.clone());
        if tc.active_turn_num.is_none() || tc.active_turn_num == Some(turn) {
            tc.active_turn_prompt = None;
            tc.active_turn_num = None;
            tc.active_session_turn = None;
        }
        p
    } else {
        None
    };
    let multi = multi_repo_checkpoint_meta(session_slug, ref_owner, turn, ts_ms, snapshots);
    let meta = multi_repo_checkpoint_envelope(ref_owner, turn, None, prompt_final, None, None, Vec::new(), multi)?;
    tc.repo_root = Some(cwd.to_string());
    tc.checkpoints.retain(|c| c.turn != turn);
    tc.checkpoints.push(meta.clone());
    tc.checkpoints.sort_by_key(|c| c.turn);
    while tc.checkpoints.len() > 80 {
        let drop_idx = usize::from(tc.checkpoints.first().is_some_and(|c| c.turn == 0));
        tc.checkpoints.remove(drop_idx);
    }
    core.save_target_checkpoints(&mut st, tc);
    match target {
        TargetKey::Agent(id) => {
            if turn_is_new(turn, &st.reg.agents.get(&id).map(|a| a.turn))
                && let Some(agent) = st.reg.agents.get_mut(&id)
            {
                agent.turn = turn;
                core.save(&st);
            }
            if record_transcript_entry && turn > 0 {
                core.record_transcript(
                    &mut st,
                    id,
                    crate::transcript::Entry::Checkpoint {
                        turn,
                        ref_name: meta.ref_name.clone(),
                        commit_oid: meta.commit_oid.clone(),
                        head_oid: None,
                        files: Vec::new(),
                        ts_ms: meta.ts_ms,
                    },
                );
            }
            core.emit(&mut st, "checkpoint", id, serde_json::json!({ "meta": &meta }));
        }
        TargetKey::Terminal(id) => {
            if turn_is_new(turn, &st.pty_reg.terminals.get(&id).map(|t| t.turn))
                && let Some(terminal) = st.pty_reg.terminals.get_mut(&id)
            {
                terminal.turn = turn;
                core.save_pty(&st);
            }
            core.emit_pty(&mut st, "checkpoint", id, serde_json::json!({ "meta": &meta }));
        }
    }
    Ok(Some(meta))
}

pub(super) async fn capture_multi_repo_pre_turn_baseline(
    core: &std::sync::Arc<crate::runtime::Core>,
    target: crate::runtime::TargetKey,
    addr: &str,
    cwd: &str,
    turn: u64,
    session_slug: &str,
    ref_owner: &str,
) -> Result<Option<String>, String> {
    use crate::runtime::TargetKey;
    let root = Path::new(cwd).to_path_buf();
    let discovered = crate::workspace_repos::discover_local_git_repos(&root);
    if discovered.is_empty() {
        return Ok(None);
    }
    let mut captured = 0usize;
    for local in discovered {
        let Some(repo) = probe_repo(&local.root) else {
            continue;
        };
        let pre_ref =
            crate::workspace_repos::repo_pre_turn_checkpoint_ref(session_slug, ref_owner, &local.logical_name, turn);
        let _guard = core.repo_ckpt_lock(&repo.toplevel).lock_owned().await;
        let repo_clone = repo.clone();
        let ref_clone = pre_ref.clone();
        tokio::task::spawn_blocking(move || capture_checkpoint(&repo_clone, &ref_clone))
            .await
            .map_err(|e| format!("multi-repository pre-turn checkpoint task panicked: {e}"))??;
        captured += 1;
    }
    if captured == 0 {
        return Ok(None);
    }
    let marker = crate::workspace_repos::multi_repo_pre_turn_marker(ref_owner, turn);
    let mut st = core.lock();
    let still_exists = match target {
        TargetKey::Agent(id) => st.reg.agents.contains_key(&id),
        TargetKey::Terminal(id) => st.pty_reg.terminals.contains_key(&id),
    };
    if !still_exists {
        return Ok(None);
    }
    let mut tc = core.target_checkpoints(&mut st, addr);
    tc.repo_root = Some(cwd.to_string());
    tc.pre_turn_refs.insert(turn, marker.clone());
    core.save_target_checkpoints(&mut st, tc);
    Ok(Some(marker))
}

#[cfg(test)]
mod tests {
    use super::super::{
        capture_noop_target_checkpoint, capture_pre_turn_baseline, capture_target_checkpoint, probe_repo,
        resolve_commit, run_git_text,
    };
    use super::*;
    use std::process::Command;

    fn git_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> String {
        let mut cmd = Command::new("git");
        cmd.args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        git_env(dir, args, &[])
    }

    fn init_multi_workspace(workspace: &Path) -> Vec<(String, PathBuf)> {
        std::fs::create_dir_all(workspace).unwrap();
        ["A1", "A2"]
            .into_iter()
            .map(|name| {
                let repo = workspace.join(name);
                std::fs::create_dir_all(&repo).unwrap();
                git(&repo, &["init", "-b", "main"]);
                std::fs::write(repo.join("README.md"), "base\n").unwrap();
                git(&repo, &["add", "."]);
                git_env(
                    &repo,
                    &["commit", "-m", "init"],
                    &[("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z"), ("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")],
                );
                (name.to_string(), repo)
            })
            .collect()
    }

    fn test_core(root: &Path) -> std::sync::Arc<crate::runtime::Core> {
        let paths = crate::paths::Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.join("state"),
            config: root.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        crate::runtime::Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap()
    }

    fn test_terminal(core: &std::sync::Arc<crate::runtime::Core>, cwd: &Path) -> u32 {
        let mut st = core.lock();
        st.pty_reg
            .create(
                crate::terminals::NewTerminal {
                    argv: vec!["sh".into()],
                    cwd: cwd.to_string_lossy().into_owned(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                1,
            )
            .unwrap()
    }

    #[tokio::test]
    async fn multi_repo_noop_reuses_previous_refs_with_empty_files() {
        let root = crate::test_tmp().join(format!("h2-ckpt-multi-noop-{}", crate::platform::random_hex()));
        let workspace = root.join("workspace");
        let repos = init_multi_workspace(&workspace);
        let core = test_core(&root);
        let id = test_terminal(&core, &workspace);
        let key = crate::runtime::TargetKey::Terminal(id);
        let addr = crate::terminals::address(id);

        let baseline = capture_target_checkpoint(&core, key, Some(0), None, None, false, false)
            .await
            .unwrap()
            .expect("multi-repo baseline checkpoint");
        let prev_multi = baseline.multi_repo.clone().expect("baseline has multi_repo metadata");
        assert_eq!(prev_multi.repos.len(), 2);

        // A concurrent edit after the baseline must not change what the no-op records.
        std::fs::write(repos[0].1.join("README.md"), "concurrent edit\n").unwrap();
        let noop = capture_noop_target_checkpoint(&core, key, 1, Some("noop prompt".into()), false, false)
            .await
            .unwrap()
            .expect("multi-repo no-op checkpoint");
        assert_eq!(noop.turn, 1);
        assert_eq!(noop.prompt.as_deref(), Some("noop prompt"));
        assert!(noop.files.is_empty());
        assert!(noop.label.is_none() && noop.label_source.is_none());
        assert!(noop.head_oid.is_none());
        let multi = noop.multi_repo.as_ref().expect("no-op has multi_repo metadata");
        assert_eq!(multi.turn, 1);
        assert_eq!(multi.repos.iter().map(|repo| repo.logical_name.as_str()).collect::<Vec<_>>(), vec!["A1", "A2"]);
        let session_slug = core.session_slug();
        for (repo_meta, (name, path)) in multi.repos.iter().zip(&repos) {
            assert_eq!(repo_meta.logical_name, *name);
            assert!(repo_meta.files.is_empty(), "no-op per-repo files stay empty");
            let previous = prev_multi.repos.iter().find(|repo| repo.logical_name == *name).unwrap();
            assert_eq!(repo_meta.commit_oid, previous.commit_oid, "previous commit is reused");
            assert_eq!(repo_meta.base_head, previous.base_head);
            assert_eq!(repo_meta.ref_name, crate::workspace_repos::repo_checkpoint_ref(&session_slug, &addr, name, 1));
            let repo = probe_repo(path).unwrap();
            assert_eq!(resolve_commit(&repo, &repo_meta.ref_name).unwrap(), previous.commit_oid);
        }
        {
            let mut st = core.lock();
            let tc = core.target_checkpoints(&mut st, &addr);
            assert_eq!(tc.checkpoints.iter().find(|c| c.turn == 1), Some(&noop));
            assert_eq!(tc.repo_root.as_deref(), Some(workspace.to_string_lossy().as_ref()));
            assert!(tc.pre_turn_refs.get(&1).is_none());
        }
        drop(core);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn multi_repo_noop_captures_baselines_without_previous_checkpoints() {
        let root = crate::test_tmp().join(format!("h2-ckpt-multi-noop-base-{}", crate::platform::random_hex()));
        let workspace = root.join("workspace");
        let repos = init_multi_workspace(&workspace);
        let core = test_core(&root);
        let id = test_terminal(&core, &workspace);
        let key = crate::runtime::TargetKey::Terminal(id);
        let addr = crate::terminals::address(id);
        let session_slug = core.session_slug();

        let noop = capture_noop_target_checkpoint(&core, key, 0, None, false, false)
            .await
            .unwrap()
            .expect("baseline no-op checkpoint");
        assert_eq!(noop.turn, 0);
        assert!(noop.files.is_empty());
        let multi = noop.multi_repo.as_ref().expect("baseline no-op has multi_repo metadata");
        assert_eq!(multi.repos.len(), 2);
        for (repo_meta, (name, path)) in multi.repos.iter().zip(&repos) {
            assert_eq!(repo_meta.logical_name, *name);
            assert!(repo_meta.files.is_empty());
            assert_eq!(repo_meta.ref_name, crate::workspace_repos::repo_checkpoint_ref(&session_slug, &addr, name, 0));
            let repo = probe_repo(path).unwrap();
            assert_eq!(resolve_commit(&repo, &repo_meta.ref_name).unwrap(), repo_meta.commit_oid);
            assert_eq!(git(path, &["rev-parse", "HEAD"]), repo_meta.base_head.clone().unwrap());
        }
        drop(core);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn multi_repo_pre_turn_baseline_captures_all_repos_and_returns_marker() {
        let root = crate::test_tmp().join(format!("h2-ckpt-multi-pre-{}", crate::platform::random_hex()));
        let workspace = root.join("workspace");
        let repos = init_multi_workspace(&workspace);
        let core = test_core(&root);
        let id = test_terminal(&core, &workspace);
        let key = crate::runtime::TargetKey::Terminal(id);
        let addr = crate::terminals::address(id);
        let session_slug = core.session_slug();

        assert!(capture_pre_turn_baseline(&core, key, 0).await.unwrap().is_none());
        std::fs::write(repos[0].1.join("README.md"), "before turn 2\n").unwrap();
        let marker = crate::workspace_repos::multi_repo_pre_turn_marker(&addr, 2);
        let returned = capture_pre_turn_baseline(&core, key, 2).await.unwrap();
        assert_eq!(returned.as_deref(), Some(marker.as_str()));
        for (name, path) in &repos {
            let pre_ref = crate::workspace_repos::repo_pre_turn_checkpoint_ref(&session_slug, &addr, name, 2);
            let repo = probe_repo(path).unwrap();
            assert!(resolve_commit(&repo, &pre_ref).is_ok(), "pre-turn ref {pre_ref} must exist in {name}");
        }
        let snapshot = run_git_text(
            Path::new(&repos[0].1),
            &[
                "show",
                &format!(
                    "{}:README.md",
                    crate::workspace_repos::repo_pre_turn_checkpoint_ref(&session_slug, &addr, "A1", 2)
                ),
            ],
            &[],
        )
        .unwrap();
        assert_eq!(snapshot, "before turn 2");
        {
            let mut st = core.lock();
            let tc = core.target_checkpoints(&mut st, &addr);
            assert_eq!(tc.pre_turn_refs.get(&2).map(String::as_str), Some(marker.as_str()));
            assert_eq!(tc.repo_root.as_deref(), Some(workspace.to_string_lossy().as_ref()));
        }
        let again = capture_pre_turn_baseline(&core, key, 2).await.unwrap();
        assert_eq!(again.as_deref(), Some(marker.as_str()), "aggregate marker is deterministic");
        drop(core);
        let _ = std::fs::remove_dir_all(&root);
    }
}
