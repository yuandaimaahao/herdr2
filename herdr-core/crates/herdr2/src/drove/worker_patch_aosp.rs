//! AOSP Harness (local multi-repo & remote Buildlink) baseline discovery and diff export.

use super::*;

pub(super) enum AospHarnessPatchContext {
    Local { repos: Vec<(String, String)> },
    Buildlink { profile: String, root_arg: Option<String>, repos: Vec<(String, String)> },
}

fn parse_aosp_repos_tsv(tsv_path: &Path) -> Vec<(String, Option<String>)> {
    let Ok(raw) = fs::read_to_string(tsv_path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
        let Some(repo_id) = cols.first().copied().filter(|s| !s.is_empty()) else {
            continue;
        };
        let third = cols.get(2).copied().filter(|s| !s.is_empty()).map(String::from);
        if !out.iter().any(|(id, _)| id == repo_id) {
            out.push((repo_id.to_string(), third));
        }
    }
    out
}

pub(super) fn discover_aosp_harness_context(harness_dir: &str) -> Option<AospHarnessPatchContext> {
    let dir = Path::new(harness_dir);
    let main_root = fs::canonicalize(dir.join("bin"))
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| dir.to_path_buf());
    let cfg_raw = fs::read_to_string(dir.join("harness.json"))
        .or_else(|_| fs::read_to_string(main_root.join("harness.json")))
        .ok()?;
    let cfg_val: Value = serde_json::from_str(&cfg_raw).ok()?;
    let feature = cfg_val.get("feature").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())?;
    let tsv_path = {
        let p = dir.join("features").join(feature).join("repos.tsv");
        if p.is_file() { p } else { main_root.join("features").join(feature).join("repos.tsv") }
    };
    let manifest = parse_aosp_repos_tsv(&tsv_path);
    if manifest.is_empty() {
        return None;
    }

    let wt_meta: Option<Value> =
        fs::read_to_string(dir.join(".harness-worktree.json")).ok().and_then(|s| serde_json::from_str(&s).ok());
    let target_meta: Option<Value> = fs::read_to_string(dir.join(".harness-target.json"))
        .or_else(|_| fs::read_to_string(main_root.join(".harness-target.json")))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let ext_bindings: Option<Value> = fs::read_to_string(dir.join(".harness-ext-repos.json"))
        .or_else(|_| fs::read_to_string(main_root.join(".harness-ext-repos.json")))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());

    if let Some(ref target) = target_meta
        && target.get("mode").and_then(Value::as_str) == Some("buildlink")
    {
        let profile = target.get("profile").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())?;
        let effective_root =
            target.get("physical_root").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).or_else(
                || target.get("remote_root").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()),
            )?;
        let primary_root = target
            .get("primary_remote_root")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                wt_meta
                    .as_ref()
                    .and_then(|m| m.get("remote_root"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(effective_root);
        let root_arg = target
            .get("physical_root")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| target.get("root_arg").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()))
            .or_else(|| target.get("remote_root").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()))
            .map(String::from);

        let mut repos = Vec::new();
        for (repo_id, third_col) in manifest {
            let from_wt = wt_meta.as_ref().and_then(|m| {
                m.get("repo_worktrees")
                    .and_then(|rw| rw.get(&repo_id))
                    .or_else(|| m.get("wt_paths").and_then(|wp| wp.get(&repo_id)))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
            });
            let remote_dir = if let Some(wt_p) = from_wt {
                Some(wt_p)
            } else if let Some(alias) = repo_id.strip_prefix('@') {
                wt_meta
                    .as_ref()
                    .and_then(|m| m.get("repo_paths").and_then(|rp| rp.get(&repo_id)).and_then(Value::as_str))
                    .or_else(|| {
                        ext_bindings
                            .as_ref()
                            .and_then(|eb| eb.get(alias).and_then(|info| info.get("path")).and_then(Value::as_str))
                    })
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .or_else(|| third_col.filter(|c| !c.starts_with('@')))
            } else {
                let base = if wt_meta.is_some() { primary_root } else { effective_root };
                Some(format!("{}/{repo_id}", base.trim_end_matches('/')))
            };
            if let Some(rdir) = remote_dir {
                repos.push((repo_id, rdir));
            }
        }
        return Some(AospHarnessPatchContext::Buildlink { profile: profile.to_string(), root_arg, repos });
    }

    let mut local_repos = Vec::new();
    for (repo_id, third_col) in manifest {
        let from_wt = wt_meta.as_ref().and_then(|m| {
            m.get("repo_worktrees")
                .and_then(|rw| rw.get(&repo_id))
                .or_else(|| m.get("wt_paths").and_then(|wp| wp.get(&repo_id)))
                .and_then(Value::as_str)
                .map(PathBuf::from)
        });
        let cand = if let Some(wt_p) = from_wt {
            Some(wt_p)
        } else if let Some(alias) = repo_id.strip_prefix('@') {
            let link1 = dir.join("ext").join(alias);
            let link2 = main_root.join("ext").join(alias);
            if link1.exists() {
                Some(link1)
            } else if link2.exists() {
                Some(link2)
            } else {
                ext_bindings
                    .as_ref()
                    .and_then(|eb| eb.get(alias).and_then(|info| info.get("path")).and_then(Value::as_str))
                    .map(PathBuf::from)
                    .or_else(|| third_col.filter(|c| !c.starts_with('@')).map(PathBuf::from))
            }
        } else {
            let p1 = dir.join("aosp").join(&repo_id);
            let p2 = main_root.join("aosp").join(&repo_id);
            if p1.exists() {
                Some(p1)
            } else if p2.exists() {
                Some(p2)
            } else {
                None
            }
        };
        if let Some(cand_path) = cand
            && cand_path.exists()
            && let Some(git_root) = detect_git_toplevel(&cand_path.display().to_string())
        {
            local_repos.push((repo_id, git_root));
        }
    }
    Some(AospHarnessPatchContext::Local { repos: local_repos })
}

fn resolve_buildlink_bin() -> PathBuf {
    if let Ok(explicit) = std::env::var("H2_BUILDLINK_BIN")
        && !explicit.trim().is_empty()
    {
        return PathBuf::from(explicit.trim());
    }
    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            for cand in crate::acp::presets::candidate_files_in_dir(&dir, "buildlink", None) {
                if cand.is_file() {
                    return cand;
                }
            }
        }
    }
    for key in ["HOME", "USERPROFILE"] {
        if let Ok(home) = std::env::var(key)
            && !home.trim().is_empty()
        {
            let fb = Path::new(&home).join(".local/bin/buildlink");
            if fb.is_file() {
                return fb;
            }
        }
    }
    PathBuf::from("buildlink")
}

pub(super) fn posix_shell_quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', "'\\''"))
}

fn run_buildlink_python_json(
    cwd: &str,
    profile: &str,
    root_arg: Option<&str>,
    py_script: &str,
    payload: &Value,
) -> Result<Value, String> {
    let payload_str = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    let remote_cmd = format!("python3 -c {} {}", posix_shell_quote(py_script), posix_shell_quote(&payload_str),);
    let mut cmd = super::super::bg_std_command(resolve_buildlink_bin());
    cmd.args(["--profile", profile]);
    if let Some(root) = root_arg.filter(|s| !s.trim().is_empty()) {
        cmd.args(["--root", root]);
    }
    cmd.args(["exec", "--", &remote_cmd]);
    let out = cmd
        .current_dir(cwd)
        .output()
        .map_err(|e| format!("failed invoking buildlink exec (profile={profile}): {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    const MARKER: &str = "H2_DROVE_BL_JSON:";
    for line in stdout.lines().rev() {
        if let Some(rest) = line.trim().strip_prefix(MARKER)
            && let Ok(val) = serde_json::from_str::<Value>(rest)
        {
            if val.get("ok").and_then(Value::as_bool) == Some(true) {
                return Ok(val);
            }
            let err = val.get("error").and_then(Value::as_str).unwrap_or("remote buildlink git op failed");
            return Err(err.to_string());
        }
    }
    let detail = String::from_utf8_lossy(&out.stderr);
    let detail = if detail.trim().is_empty() { stdout.trim() } else { detail.trim() };
    Err(format!("buildlink exec (profile={profile}) failed: {detail}"))
}

const BUILDLINK_REMOTE_GIT_SCRIPT: &str = r##"import hashlib, json, os, shutil, subprocess, sys, tempfile, time

EXCLUDES = [
    ":(exclude)**/__pycache__/**",
    ":(exclude)**/*.pyc",
    ":(exclude)**/*.pyo",
    ":(exclude)**/.pytest_cache/**",
    ":(exclude)**/.mypy_cache/**",
    ":(exclude)**/.ruff_cache/**",
]
EMPTY_TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904"

def gc_stale_quarantines(tmp_root):
    cutoff = time.time() - 86400
    try:
        for name in os.listdir(tmp_root):
            if name.startswith("h2-drove-objs-"):
                p = os.path.join(tmp_root, name)
                try:
                    if os.path.getmtime(p) < cutoff:
                        shutil.rmtree(p, ignore_errors=True)
                except OSError:
                    pass
    except OSError:
        pass

def quarantine_dir(att_id, rdir):
    safe_att = "".join(c for c in (att_id or "default") if c.isalnum() or c in ("-", "_")) or "default"
    repo_hash = hashlib.sha256(rdir.encode("utf-8", errors="surrogateescape")).hexdigest()[:12]
    q_dir = os.path.join(tempfile.gettempdir(), f"h2-drove-objs-{safe_att}", repo_hash)
    os.makedirs(q_dir, mode=0o700, exist_ok=True)
    return q_dir

def resolve_alts(repo_dir):
    r = subprocess.run(["git", "-C", repo_dir, "rev-parse", "--git-path", "objects"], capture_output=True, text=True)
    if r.returncode != 0 or not r.stdout.strip():
        return None
    raw = r.stdout.strip()
    real_objs = os.path.realpath(raw if os.path.isabs(raw) else os.path.join(repo_dir, raw))
    alts = [real_objs]
    info_alts = os.path.join(real_objs, "info", "alternates")
    if os.path.isfile(info_alts):
        for line in open(info_alts, encoding="utf-8", errors="ignore"):
            t = line.strip()
            if t and not t.startswith("#"):
                p = t if os.path.isabs(t) else os.path.join(real_objs, t)
                if p not in alts:
                    alts.append(p)
    return os.pathsep.join(alts)

def snapshot_tree(repo_dir, q_obj_dir, alts):
    fd, tmp_idx = tempfile.mkstemp(prefix="h2-drove-idx-")
    os.close(fd)
    os.unlink(tmp_idx)
    env = os.environ.copy()
    env["GIT_INDEX_FILE"] = tmp_idx
    env["GIT_OBJECT_DIRECTORY"] = q_obj_dir
    env["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = alts
    try:
        has_head = subprocess.run(["git", "-C", repo_dir, "rev-parse", "--verify", "-q", "HEAD^{tree}"], capture_output=True).returncode == 0
        if has_head:
            subprocess.run(["git", "-C", repo_dir, "read-tree", "HEAD"], env=env, check=True, capture_output=True)
        subprocess.run(["git", "-C", repo_dir, "add", "-A", "--", ".", *EXCLUDES], env=env, check=True, capture_output=True)
        wt = subprocess.run(["git", "-C", repo_dir, "write-tree"], env=env, check=True, capture_output=True, text=True)
        return wt.stdout.strip() or EMPTY_TREE
    finally:
        if os.path.exists(tmp_idx):
            os.unlink(tmp_idx)

try:
    req = json.loads(sys.argv[1])
    op = req.get("op")
    att_id = req.get("attempt_id") or "default"
    safe_att = "".join(c for c in att_id if c.isalnum() or c in ("-", "_")) or "default"
    tmp_root = tempfile.gettempdir()
    gc_stale_quarantines(tmp_root)
    if op == "init":
        if req.get("reset"):
            shutil.rmtree(os.path.join(tmp_root, f"h2-drove-objs-{safe_att}"), ignore_errors=True)
        trees = {}
        for item in req.get("repos", []):
            rdir = os.path.expanduser(item["root"])
            if not os.path.isdir(rdir):
                continue
            alts = resolve_alts(rdir)
            if not alts:
                continue
            q_dir = quarantine_dir(safe_att, rdir)
            trees[item["root"]] = snapshot_tree(rdir, q_dir, alts)
        print("H2_DROVE_BL_JSON:" + json.dumps({"ok": True, "trees": trees}))
    elif op == "diff":
        chunks = []
        for item in req.get("entries", []):
            rdir = os.path.expanduser(item["root"])
            if not os.path.isdir(rdir):
                continue
            alts = resolve_alts(rdir)
            if not alts:
                continue
            q_dir = quarantine_dir(safe_att, rdir)
            base = item.get("baseline") or ""
            if not base:
                hr = subprocess.run(["git", "-C", rdir, "rev-parse", "--verify", "HEAD^{tree}"], capture_output=True, text=True)
                base = hr.stdout.strip() if hr.returncode == 0 and hr.stdout.strip() else EMPTY_TREE
            post = snapshot_tree(rdir, q_dir, alts)
            if post == base:
                continue
            prefix = item.get("prefix") or ""
            env = os.environ.copy()
            env["GIT_OBJECT_DIRECTORY"] = q_dir
            env["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = alts
            cmd = ["git", "-C", rdir, "diff", "--no-color", f"--src-prefix=a/{prefix}", f"--dst-prefix=b/{prefix}", base, post, "--"]
            filters = item.get("filters") or []
            excludes = item.get("excludes") or []
            if filters:
                cmd.extend(filters)
            else:
                cmd.append(".")
                cmd.extend(EXCLUDES)
                for ex in excludes:
                    cmd.append(f":(exclude){ex}")
            dr = subprocess.run(cmd, env=env, capture_output=True, text=True)
            if dr.returncode != 0:
                raise RuntimeError(f"git diff in {rdir} failed: {dr.stderr.strip()}")
            if dr.stdout.strip():
                chunks.append(dr.stdout.rstrip())
        print("H2_DROVE_BL_JSON:" + json.dumps({"ok": True, "patch": "\n".join(chunks)}))
    else:
        print("H2_DROVE_BL_JSON:" + json.dumps({"ok": False, "error": f"unknown op {op}"}))
except Exception as e:
    print("H2_DROVE_BL_JSON:" + json.dumps({"ok": False, "error": str(e)}))
"##;

pub(super) fn capture_buildlink_remote_tree_shas(
    attempt_id: &str,
    work_cwd: &str,
    profile: &str,
    root_arg: Option<&str>,
    repos: &[(String, String)],
    reset_quarantine: bool,
) -> Result<BTreeMap<String, String>, String> {
    let items: Vec<Value> = repos.iter().map(|(lbl, rdir)| json!({ "label": lbl, "root": rdir })).collect();
    let val = run_buildlink_python_json(
        work_cwd,
        profile,
        root_arg,
        BUILDLINK_REMOTE_GIT_SCRIPT,
        &json!({ "op": "init", "attempt_id": attempt_id, "reset": reset_quarantine, "repos": items }),
    )?;
    let mut out = BTreeMap::new();
    if let Some(obj) = val.get("trees").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(sha) = v.as_str() {
                out.insert(k.clone(), sha.to_string());
            }
        }
    }
    Ok(out)
}

pub(super) fn export_buildlink_remote_diffs(
    attempt_id: &str,
    work_cwd: &str,
    batch: &[(&LedgerEntry, Vec<String>, Vec<String>, String)],
) -> Result<String, String> {
    let (profile, root_arg) = match discover_aosp_harness_context(work_cwd) {
        Some(AospHarnessPatchContext::Buildlink { profile, root_arg, .. }) => (profile, root_arg),
        _ => ("buildlink".to_string(), None),
    };
    let entries_json: Vec<Value> = batch
        .iter()
        .map(|(entry, filters, excludes, prefix)| {
            json!({
                "label": entry.label,
                "root": entry.root,
                "baseline": entry.baseline,
                "filters": filters,
                "excludes": excludes,
                "prefix": prefix,
            })
        })
        .collect();
    let val = run_buildlink_python_json(
        work_cwd,
        &profile,
        root_arg.as_deref(),
        BUILDLINK_REMOTE_GIT_SCRIPT,
        &json!({ "op": "diff", "attempt_id": attempt_id, "entries": entries_json }),
    )?;
    Ok(val.get("patch").and_then(Value::as_str).unwrap_or("").to_string())
}

fn normalize_aosp_rel_filter(raw: &str) -> String {
    let clean = raw.trim().trim_start_matches("./").trim_matches('/').replace('\\', "/");
    clean.strip_prefix("aosp/").unwrap_or(&clean).to_string()
}

fn path_matches_filter_entry(patch_path: &str, filter: &str) -> bool {
    let pp = normalize_aosp_rel_filter(patch_path);
    let nf = normalize_aosp_rel_filter(filter);
    !pp.is_empty()
        && !nf.is_empty()
        && (pp == nf
            || pp.starts_with(&format!("{nf}/"))
            || super::super::review_patch::patch_guard::paths_refer_to_same_file(&pp, &nf))
}

/// Filters unified diff `diff --git a/... b/<path>` sections against optional `--files` inclusions
/// and sibling-worker file exclusions (normalizing optional `aosp/` prefixes).
pub(super) fn filter_unified_diff_sections(patch: &str, filters: &[String], excludes: &[String]) -> String {
    if patch.trim().is_empty() || (filters.is_empty() && excludes.is_empty()) {
        return patch.to_string();
    }
    let mut kept = Vec::new();
    let mut current = String::new();
    let mut current_path: Option<String> = None;

    let flush = |sec: &mut String, path_opt: &mut Option<String>, out: &mut Vec<String>| {
        if sec.trim().is_empty() {
            sec.clear();
            *path_opt = None;
            return;
        }
        let keep = match path_opt.as_deref() {
            Some(p) if !filters.is_empty() => filters.iter().any(|f| path_matches_filter_entry(p, f)),
            Some(p) if !excludes.is_empty() => !excludes.iter().any(|ex| path_matches_filter_entry(p, ex)),
            _ => filters.is_empty(),
        };
        if keep {
            out.push(sec.trim_end().to_string());
        }
        sec.clear();
        *path_opt = None;
    };

    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(&mut current, &mut current_path, &mut kept);
            let parsed_b = rest.rsplit_once(" b/").map(|(_, b)| b.trim_matches('"').to_string()).or_else(|| {
                rest.split_whitespace().last().map(|s| s.trim_matches('"').trim_start_matches("b/").to_string())
            });
            current_path = parsed_b;
        }
        current.push_str(line);
        current.push('\n');
    }
    flush(&mut current, &mut current_path, &mut kept);
    kept.join("\n")
}
