//! An export is a review attachment. Never feed it into a local Git candidate.
use super::{patch_file::*, types::*, verify};
use crate::{crypto::sha256_hex, rpc::RpcError};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_BATCHES: usize = 64;
const MAX_MANIFEST: usize = 16 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub(super) struct Batch {
    repo: String,
    source: String,
    base: Option<String>,
    body: String,
    truncated: bool,
}

impl Batch {
    pub(super) fn new(repo: &str, source: &str, base: Option<String>, text: &str, truncated: bool) -> Self {
        let (body, capped) = truncate_patch_bytes_safely(text.as_bytes(), MAX_SAVED_PATCH_BYTES);
        Self { repo: repo.to_owned(), source: source.into(), base, body, truncated: truncated || capped }
    }
}

fn manifest(id: &str) -> PathBuf {
    dispatch_patch_dir().join(format!("{id}.exports.json"))
}

fn slot(id: &str, index: usize) -> PathBuf {
    dispatch_patch_dir().join(format!("{id}.external.{index}.patch"))
}

pub(super) fn cleanup(id: &str) {
    let _ = fs::remove_file(manifest(id));
    let _ = fs::remove_file(manifest(id).with_extension("lock"));
    let _ = fs::remove_file(dispatch_patch_dir().join(format!("{id}.local.patch")));
    for i in 1..=MAX_BATCHES {
        let _ = fs::remove_file(slot(id, i));
    }
}

fn load(id: &str) -> Result<Option<Vec<Batch>>, String> {
    let file = match fs::File::open(manifest(id)) {
        Ok(f) => f,
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(e) => return Err(e.to_string()),
    };
    let batches: Vec<Batch> = serde_json::from_reader(std::io::BufReader::new(file.take(MAX_MANIFEST as u64 + 1)))
        .map_err(|e| e.to_string())?;
    if batches.len() > MAX_BATCHES || batches.iter().any(|b| b.body.len() > MAX_SAVED_PATCH_BYTES) {
        return Err("oversized Pair attachment".into());
    }
    Ok(Some(batches))
}

/// Serialize concurrent appenders through both manifest and compatibility patch writes.
pub(super) fn export_lock(id: &str) -> Result<fs::File, String> {
    let guard = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(manifest(id).with_extension("lock"))
        .map_err(|e| e.to_string())?;
    guard.lock().map_err(|e| e.to_string())?;
    Ok(guard)
}

pub(super) fn save(id: &str, append: bool, new: Vec<Batch>) -> Result<(), String> {
    let mut batches = if append {
        load(id)?.unwrap_or_else(|| {
            read_patch_file_bounded_with_status(&dispatch_patch_path(id))
                .map(|(s, t)| vec![Batch::new("", "legacy", None, &s, t)])
                .unwrap_or_default()
        })
    } else {
        Vec::new()
    };
    batches.extend(new.into_iter().filter(|b| !b.body.trim().is_empty()));
    let data = serde_json::to_vec(&batches).map_err(|e| e.to_string())?;
    if batches.len() > MAX_BATCHES || data.len() > MAX_MANIFEST {
        return Err("too many Pair attachments (64 batches or 16 MiB serialized)".into());
    }
    let path = manifest(id);
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, data).and_then(|_| fs::rename(&tmp, &path)).map_err(|e| e.to_string())
}

// Older senders can pipe one diff with a unique repo basename prefix per section.
fn split_legacy(batch: Batch, repos: &[String]) -> Vec<Batch> {
    if !batch.repo.is_empty() || repos.len() < 2 {
        return vec![batch];
    }
    let mut split: Vec<Batch> = Vec::new();
    let mut start = 0;
    for end in batch.body.match_indices("\ndiff --git ").map(|(idx, _)| idx + 1).chain([batch.body.len()]) {
        let section = &batch.body[start..end];
        start = end;
        let Some(stat) = parse_unified_diff_stats(section).into_iter().next() else { return vec![batch] };
        let mut roots = repos
            .iter()
            .filter(|root| root.rsplit('/').next().is_some_and(|name| stat.path.starts_with(&format!("{name}/"))));
        let Some(repo) = roots.next() else { return vec![batch] };
        if roots.next().is_some() {
            return vec![batch];
        }
        if let Some(prev) = split.iter_mut().find(|b| b.repo == *repo) {
            prev.body.push_str(section);
        } else {
            split.push(Batch::new(repo, &batch.source, None, section, batch.truncated));
        }
    }
    split
}

#[derive(Default)]
pub(super) struct Evidence {
    pub patches: Vec<PairExternalPatch>,
    pub issues: Vec<String>,
}

pub(super) fn collect(id: &str, local: Option<&Path>, repos: &mut Vec<String>, files: &mut Vec<String>) -> Evidence {
    let mut result = Evidence::default();
    let mut seen = files.iter().cloned().collect::<std::collections::BTreeSet<_>>();
    // Serialize against concurrent `pair patch export` writers before reading the manifest (#13).
    let _lock = export_lock(id).ok();
    let batches = match load(id) {
        Ok(Some(v)) => v,
        Ok(None) => read_patch_file_bounded_with_status(&dispatch_patch_path(id))
            .map(|(s, t)| vec![Batch::new("", "legacy", None, &s, t)])
            .unwrap_or_default(),
        Err(e) => {
            result.issues.push(format!("cannot read exports: {e}"));
            vec![]
        }
    };
    let declared = repos.clone();
    for batch in batches.into_iter().flat_map(|b| split_legacy(b, &declared)) {
        if batch.source == "git" && local.is_some_and(|wt| wt == Path::new(&batch.repo)) {
            continue;
        }
        let repo = if batch.repo.is_empty() {
            if declared.len() == 1 { declared[0].clone() } else { "external".to_owned() }
        } else {
            batch.repo
        };
        let index = result.patches.len() + 1;
        if index > MAX_BATCHES {
            result.issues.push("too many external batches".into());
            break;
        }
        let path = slot(id, index);
        if let Err(e) =
            fs::File::create_new(&path).and_then(|mut f| std::io::Write::write_all(&mut f, batch.body.as_bytes()))
        {
            result.issues.push(format!("{repo}: cannot save external patch: {e}"));
            continue;
        }
        let paths: Vec<_> = parse_unified_diff_stats(&batch.body).into_iter().map(|s| s.path).collect();
        if paths.is_empty() || batch.truncated {
            result.issues.push(format!("{repo}: empty, invalid or truncated external patch"));
        }
        for name in &paths {
            if seen.insert(name.clone()) {
                files.push(name.clone());
            }
        }
        if !repos.contains(&repo) {
            repos.push(repo.clone());
        }
        result.patches.push(PairExternalPatch {
            repo,
            source: batch.source,
            base: batch.base,
            batch: index,
            files: paths,
            patch_file: path.display().to_string(),
            sha256: sha256_hex(batch.body.as_bytes()),
            truncated: batch.truncated,
        });
    }
    for repo in declared {
        if !result.patches.iter().any(|p| p.repo == repo) {
            result.issues.push(format!("missing external patch for {repo}"));
        }
    }
    result
}

pub(super) fn read(p: &PairExternalPatch) -> Result<String, String> {
    let path = Path::new(&p.patch_file);
    if !path.is_symlink()
        && let Some((body, false)) = read_patch_file_bounded_with_status(path)
        && sha256_hex(body.as_bytes()) == p.sha256
    {
        return Ok(body);
    }
    Err(format!("{} batch {} is missing or changed", p.repo, p.batch))
}

pub(super) fn check(patches: &[PairExternalPatch]) -> Result<(), String> {
    for p in patches {
        read(p)?;
    }
    Ok(())
}

pub(super) fn review_material(patches: &[PairExternalPatch]) -> Result<String, String> {
    let mut text = String::new();
    let budget = MAX_DIFF_EXCERPT_BYTES / patches.len().max(1);
    for p in patches {
        let body = read(p)?;
        let (excerpt, truncated) = verify::head_and_tail_truncate_utf8(&body, budget);
        text.push_str(&format!(
            "\nExternal repo {:?}, batch {}, base {:?}, SHA256 {}, file {:?}, excerpt truncated={}\n{}\n",
            p.repo, p.batch, p.base, p.sha256, p.patch_file, truncated, excerpt
        ));
    }
    Ok(text)
}

pub(super) fn diff(
    main_addr: String,
    rec: PairDispatchRecord,
    repo: Option<&str>,
    view: &super::diff_view::DiffView,
) -> Result<PairDiffResult, RpcError> {
    let mut patch = String::new();
    let mut files = Vec::new();
    let mut truncated = false;
    let mut found = false;
    for p in rec.external_patches.iter().filter(|p| repo.is_none_or(|r| p.repo == r)) {
        found = true;
        let raw = read(p).map_err(RpcError::invalid_params)?;
        let part = view.filter_patch(&raw);
        files.extend(parse_unified_diff_stats(&part));
        if patch.len() < MAX_SAVED_PATCH_BYTES {
            if !patch.is_empty() && !patch.ends_with('\n') {
                patch.push('\n');
            }
            let remaining = MAX_SAVED_PATCH_BYTES - patch.len();
            if part.len() > remaining {
                let (cut, _) = truncate_patch_bytes_safely(part.as_bytes(), remaining);
                patch.push_str(&cut);
                truncated = true;
            } else {
                patch.push_str(&part);
            }
        } else {
            truncated = true;
        }
        truncated |= p.truncated;
    }
    if !found {
        return Err(RpcError::invalid_params("no such external repository on this dispatch"));
    }
    let (patch, capped) = truncate_patch_bytes_safely(patch.as_bytes(), MAX_SAVED_PATCH_BYTES);
    Ok(view.apply(PairDiffResult {
        attempt: false,
        dispatch_id: rec.id,
        main_addr,
        pre_ref: String::new(),
        post_ref: format!("external:{}", repo.unwrap_or("*")),
        files,
        patch,
        truncated: truncated || capped,
        stat: false,
        total_bytes: 0,
        next_offset: None,
        live: false,
        worktree: None,
    }))
}
