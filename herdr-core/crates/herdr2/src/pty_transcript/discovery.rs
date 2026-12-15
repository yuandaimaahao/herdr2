#[allow(unused_imports)]
use super::*;

pub(crate) fn normalize_cwd(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed == "/" {
        return "/".to_string();
    }
    if trimmed.len() == 3 && trimmed.as_bytes()[1] == b':' && (trimmed.ends_with('\\') || trimmed.ends_with('/')) {
        return trimmed.to_string();
    }
    let stripped = trimmed.trim_end_matches(['/', '\\']);
    if stripped.is_empty() { "/".to_string() } else { stripped.to_string() }
}

pub(crate) fn cwd_matches(a: &str, b: &str) -> bool {
    let na = normalize_cwd(a);
    let nb = normalize_cwd(b);
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    #[cfg(windows)]
    {
        na.replace('\\', "/").eq_ignore_ascii_case(&nb.replace('\\', "/"))
    }
    #[cfg(not(windows))]
    {
        na == nb
    }
}

pub(crate) fn mtime_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

pub(crate) fn created_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.created())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(target_os = "linux")]
pub(super) fn proc_started_ms(pid: u32) -> Option<u64> {
    let ms = mtime_ms(Path::new(&format!("/proc/{pid}")));
    (ms > 0).then_some(ms)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn proc_started_ms(_pid: u32) -> Option<u64> {
    None
}

pub(super) fn pick_best_candidate(
    candidates: Vec<Candidate>,
    started_ms: u64,
    fg_started_ms: Option<u64>,
    allow_older_fallback: bool,
    start_slack_ms: u64,
) -> Option<Candidate> {
    if candidates.is_empty() {
        return None;
    }
    let effective_start =
        if allow_older_fallback { started_ms } else { fg_started_ms.map_or(started_ms, |f| started_ms.max(f)) };
    let start_floor = effective_start.saturating_sub(start_slack_ms);
    let fg_floor = fg_started_ms.map(|ms| ms.saturating_sub(start_slack_ms));
    let mut after_start: Vec<Candidate> = Vec::new();
    let mut older: Vec<Candidate> = Vec::new();
    for c in candidates {
        let qualifies = if start_floor == 0 {
            true
        } else if c.first_ts_ms > 0 {
            c.first_ts_ms >= start_floor
        } else {
            // Never let a timestamp-less old session bypass start_floor for a brand-new 0-turn CLI.
            allow_older_fallback
        };
        if qualifies {
            after_start.push(c);
        } else {
            older.push(c);
        }
    }
    if !after_start.is_empty() {
        after_start.sort_by(|a, b| {
            let a_fg = fg_floor.is_some_and(|f| a.first_ts_ms > 0 && a.first_ts_ms >= f);
            let b_fg = fg_floor.is_some_and(|f| b.first_ts_ms > 0 && b.first_ts_ms >= f);
            b_fg.cmp(&a_fg).then_with(|| b.mtime_ms.cmp(&a.mtime_ms)).then_with(|| b.first_ts_ms.cmp(&a.first_ts_ms))
        });
        after_start.into_iter().next()
    } else if allow_older_fallback {
        older.sort_by_key(|c| std::cmp::Reverse(c.mtime_ms));
        older.into_iter().next()
    } else {
        None
    }
}

pub(crate) fn claude_slug(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

pub(crate) fn claude_root(home: &Path, override_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = override_dir {
        return dir.to_path_buf();
    }
    if let Some(env_dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|s| !s.is_empty()) {
        return PathBuf::from(env_dir);
    }
    home.join(".claude")
}

pub(crate) fn qoder_root(home: &Path, is_cn: bool) -> PathBuf {
    let env_key = if is_cn { "QODERCN_CONFIG_DIR" } else { "QODER_CONFIG_DIR" };
    if let Some(env_dir) = std::env::var_os(env_key).filter(|s| !s.is_empty()) {
        return PathBuf::from(env_dir);
    }
    home.join(if is_cn { ".qoder-cn" } else { ".qoder" })
}

pub(super) fn discover_claude_projects(
    projects_dir: &Path,
    provider: Provider,
    cwd: &str,
    min_mtime: u64,
) -> Vec<Candidate> {
    if !projects_dir.is_dir() {
        return Vec::new();
    }
    let slug_dir = projects_dir.join(claude_slug(cwd));
    let mut out = Vec::new();
    if slug_dir.is_dir() {
        collect_claude_dir(&slug_dir, provider, cwd, min_mtime, false, &mut out);
    }
    if !out.is_empty() {
        return out;
    }

    // Fallback: scan up to the 12 most recent project directories and check JSONL `"cwd"`.
    let Ok(entries) = fs::read_dir(projects_dir) else {
        return out;
    };
    let mut dirs: Vec<(u64, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && *p != slug_dir)
        .map(|p| (mtime_ms(&p), p))
        .filter(|(m, _)| *m == 0 || *m >= min_mtime)
        .collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.0));
    for (_, dir) in dirs.into_iter().take(12) {
        collect_claude_dir(&dir, provider, cwd, min_mtime, true, &mut out);
    }
    out
}

pub(super) fn discover_claude(home: &Path, override_dir: Option<&Path>, cwd: &str, min_mtime: u64) -> Vec<Candidate> {
    discover_claude_projects(&claude_root(home, override_dir).join("projects"), Provider::Claude, cwd, min_mtime)
}

pub(super) fn discover_qoder(home: &Path, is_cn: bool, cwd: &str, min_mtime: u64) -> Vec<Candidate> {
    let provider = if is_cn { Provider::QoderCn } else { Provider::Qoder };
    discover_claude_projects(&qoder_root(home, is_cn).join("projects"), provider, cwd, min_mtime)
}

pub(super) fn collect_claude_dir(
    dir: &Path,
    provider: Provider,
    cwd: &str,
    min_mtime: u64,
    require_cwd: bool,
    out: &mut Vec<Candidate>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("jsonl") || !path.is_file() {
            continue;
        }
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.starts_with("agent-") {
            continue;
        }
        let mt = mtime_ms(&path);
        if mt > 0 && mt < min_mtime {
            continue;
        }
        let (matched_cwd, first_ts) = inspect_claude_header(&path);
        if require_cwd && !matched_cwd.as_deref().is_some_and(|c| cwd_matches(c, cwd)) {
            continue;
        }
        if let Some(c) = matched_cwd.as_deref()
            && !cwd_matches(c, cwd)
        {
            continue;
        }
        out.push(Candidate { path, provider, mtime_ms: mt, first_ts_ms: first_ts });
    }
}

pub(super) fn inspect_claude_header(path: &Path) -> (Option<String>, u64) {
    let Ok(file) = File::open(path) else {
        return (None, 0);
    };
    let reader = BufReader::new(file);
    let mut found_cwd = None;
    let mut first_ts = 0u64;
    for line in reader.lines().take(24).flatten() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if found_cwd.is_none()
            && let Some(c) = v.get("cwd").and_then(Value::as_str)
        {
            found_cwd = Some(c.to_string());
        }
        if first_ts == 0
            && let Some(ts) = v.get("timestamp").and_then(Value::as_str)
        {
            first_ts = parse_ts_ms(ts);
        }
        if found_cwd.is_some() && first_ts > 0 {
            break;
        }
    }
    (found_cwd, first_ts)
}

pub(crate) fn codex_root(home: &Path, override_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = override_dir {
        return dir.to_path_buf();
    }
    if let Some(env_dir) = std::env::var_os("CODEX_HOME").filter(|s| !s.is_empty()) {
        return PathBuf::from(env_dir);
    }
    home.join(".codex")
}

pub(super) fn discover_codex(home: &Path, override_dir: Option<&Path>, cwd: &str, min_mtime: u64) -> Vec<Candidate> {
    let sessions_dir = codex_root(home, override_dir).join("sessions");
    if !sessions_dir.is_dir() {
        return Vec::new();
    }
    // Collect YYYY/MM/DD directories (sorted descending, taking up to 4 most recent).
    let mut day_dirs = Vec::new();
    for year in sorted_subdirs_desc(&sessions_dir) {
        for month in sorted_subdirs_desc(&year) {
            for day in sorted_subdirs_desc(&month) {
                day_dirs.push(day);
                if day_dirs.len() >= 4 {
                    break;
                }
            }
            if day_dirs.len() >= 4 {
                break;
            }
        }
        if day_dirs.len() >= 4 {
            break;
        }
    }
    if day_dirs.is_empty() {
        day_dirs.push(sessions_dir);
    }

    let mut out = Vec::new();
    for dir in day_dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !name.starts_with("rollout-")
                || path.extension().and_then(|s| s.to_str()) != Some("jsonl")
                || !path.is_file()
            {
                continue;
            }
            let mt = mtime_ms(&path);
            if mt > 0 && mt < min_mtime {
                continue;
            }
            if let Some(first_ts) = inspect_codex_header(&path, cwd) {
                out.push(Candidate { path, provider: Provider::Codex, mtime_ms: mt, first_ts_ms: first_ts });
            }
        }
    }
    out
}

pub(crate) fn sorted_subdirs_desc(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    dirs
}

pub(super) fn inspect_codex_header(path: &Path, cwd: &str) -> Option<u64> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);
    let mut matched = false;
    let mut first_ts = 0u64;
    for line in reader.lines().take(12).flatten() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if first_ts == 0
            && let Some(ts) = v.get("timestamp").and_then(Value::as_str)
        {
            first_ts = parse_ts_ms(ts);
        }
        if v.get("type").and_then(Value::as_str) == Some("session_meta") {
            let meta_cwd = v.pointer("/payload/cwd").and_then(Value::as_str).unwrap_or("");
            if cwd_matches(meta_cwd, cwd) {
                matched = true;
            } else {
                return None;
            }
            if first_ts == 0
                && let Some(ts) = v.pointer("/payload/timestamp").and_then(Value::as_str)
            {
                first_ts = parse_ts_ms(ts);
            }
            break;
        }
    }
    matched.then_some(first_ts)
}

pub(super) fn discover_qwen(home: &Path, cwd: &str, min_mtime: u64) -> Vec<Candidate> {
    let mut out = discover_gemini_or_qwen(home, ".qwen", Provider::Qwen, cwd, min_mtime);
    let slug_chats = home.join(".qwen/projects").join(claude_slug(cwd)).join("chats");
    if slug_chats.is_dir() {
        collect_claude_dir(&slug_chats, Provider::Qwen, cwd, min_mtime, false, &mut out);
    }
    out
}

pub(super) fn discover_gemini_or_qwen(
    home: &Path,
    dot_dir: &str,
    provider: Provider,
    cwd: &str,
    min_mtime: u64,
) -> Vec<Candidate> {
    let tmp_dir = home.join(dot_dir).join("tmp");
    if !tmp_dir.is_dir() {
        return Vec::new();
    }
    let cwd_hash = sha256_hex(cwd.as_bytes());
    let Ok(project_dirs) = fs::read_dir(&tmp_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in project_dirs.flatten() {
        let proj = entry.path();
        if !proj.is_dir() {
            continue;
        }
        let dir_name = proj.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let root_file = proj.join(".project_root");
        let root_matches = fs::read_to_string(&root_file).ok().is_some_and(|s| cwd_matches(&s, cwd));
        let hash_matches = dir_name == cwd_hash;

        let chats = proj.join("chats");
        if !chats.is_dir() {
            continue;
        }
        let Ok(chat_files) = fs::read_dir(&chats) else {
            continue;
        };
        for cf in chat_files.flatten() {
            let path = cf.path();
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !name.starts_with("session-")
                || path.extension().and_then(|s| s.to_str()) != Some("json")
                || !path.is_file()
            {
                continue;
            }
            let mt = mtime_ms(&path);
            if mt > 0 && mt < min_mtime {
                continue;
            }
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            if meta.len() > MAX_FILE_BYTES {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let json_hash_matches = v.get("projectHash").and_then(Value::as_str) == Some(cwd_hash.as_str());
            if !(root_matches || hash_matches || json_hash_matches) {
                continue;
            }
            let first_ts = v
                .get("startTime")
                .and_then(Value::as_str)
                .map(parse_ts_ms)
                .filter(|t| *t > 0)
                .or_else(|| {
                    v.get("messages")
                        .and_then(Value::as_array)
                        .and_then(|m| m.first())
                        .and_then(|m| m.get("timestamp"))
                        .and_then(Value::as_str)
                        .map(parse_ts_ms)
                })
                .unwrap_or(0);
            out.push(Candidate { path, provider, mtime_ms: mt, first_ts_ms: first_ts });
        }
    }
    out
}

pub(super) fn discover_pi(home: &Path, cwd: &str, min_mtime: u64) -> Vec<Candidate> {
    let mut out = Vec::new();
    for rel in [".pi/agent/sessions", ".omp/agent/sessions"] {
        let base = home.join(rel);
        if !base.is_dir() {
            continue;
        }
        let Ok(dirs) = fs::read_dir(&base) else {
            continue;
        };
        for dir in dirs.flatten() {
            let pdir = dir.path();
            if !pdir.is_dir() {
                continue;
            }
            let Ok(files) = fs::read_dir(&pdir) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                if path.extension().and_then(|s| s.to_str()) != Some("jsonl") || !path.is_file() {
                    continue;
                }
                let mt = mtime_ms(&path);
                if mt > 0 && mt < min_mtime {
                    continue;
                }
                if let Some(first_ts) = inspect_pi_header(&path, cwd) {
                    out.push(Candidate { path, provider: Provider::Pi, mtime_ms: mt, first_ts_ms: first_ts });
                }
            }
        }
    }
    out
}

pub(super) fn inspect_pi_header(path: &Path, cwd: &str) -> Option<u64> {
    let file = File::open(path).ok()?;
    let mut line = String::new();
    BufReader::new(file).read_line(&mut line).ok()?;
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if v.get("type").and_then(Value::as_str) != Some("session") {
        return None;
    }
    let scwd = v.get("cwd").and_then(Value::as_str)?;
    if !cwd_matches(scwd, cwd) {
        return None;
    }
    let ts = v.get("timestamp").and_then(Value::as_str).map(parse_ts_ms).unwrap_or(0);
    Some(ts)
}

pub(crate) fn pick_agy_log_file(logs_dir: &Path) -> Option<PathBuf> {
    let full = logs_dir.join("transcript_full.jsonl");
    if full.is_file() && fs::metadata(&full).is_ok_and(|m| m.len() > 0) {
        return Some(full);
    }
    let compact = logs_dir.join("transcript.jsonl");
    compact.is_file().then_some(compact)
}

pub(super) fn agy_first_ts(path: &Path) -> u64 {
    File::open(path)
        .ok()
        .and_then(|f| {
            let mut line = String::new();
            BufReader::new(f).read_line(&mut line).ok()?;
            let v: Value = serde_json::from_str(line.trim()).ok()?;
            v.get("created_at").and_then(Value::as_str).map(parse_ts_ms)
        })
        .unwrap_or(0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum ProcAgyProbe {
    /// Process (or its direct child) holds an open `presence/<uuid>.lock`.
    Locked(String),
    /// Process is a live `agy` process whose `/proc/<pid>/fd` was inspected and has no lock yet
    /// (i.e. brand-new idle session before Turn 1 — must never fall back to global brain scan).
    IdleNoLock,
    /// Platform or PID does not support authoritative `/proc/<pid>/fd` inspection.
    Unavailable,
}

#[cfg(target_os = "linux")]
pub(super) fn scan_proc_fd_for_agy_lock(pid: u32) -> Option<Option<String>> {
    let entries = fs::read_dir(PathBuf::from(format!("/proc/{pid}/fd"))).ok()?;
    for entry in entries.flatten() {
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        let target_str = target.to_string_lossy();
        if !target_str.contains("/antigravity-cli/presence/") || !target_str.ends_with(".lock") {
            continue;
        }
        if let Some(uuid) = target.file_stem().and_then(|s| s.to_str()).filter(|s| is_valid_agy_cid(s)) {
            return Some(Some(uuid.to_string()));
        }
    }
    Some(None)
}

#[cfg(target_os = "linux")]
pub(super) fn proc_looks_like_agy(pid: u32) -> bool {
    if let Ok(comm) = fs::read_to_string(format!("/proc/{pid}/comm")) {
        let lower = comm.trim().to_ascii_lowercase();
        let clean = lower.strip_suffix(".real").unwrap_or(&lower);
        if matches!(clean, "agy" | "antigravity" | "antigravity-cli") {
            return true;
        }
    }
    if let Ok(cmdline) = fs::read(format!("/proc/{pid}/cmdline")) {
        for part in cmdline.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let s = String::from_utf8_lossy(part);
            if hint_from_words(std::iter::once(s.as_ref())) == Some("agy") {
                return true;
            }
        }
    }
    false
}

#[cfg(target_os = "linux")]
pub(crate) fn probe_agy_proc(fg_pid: u32) -> ProcAgyProbe {
    let Some(direct) = scan_proc_fd_for_agy_lock(fg_pid) else {
        return ProcAgyProbe::Unavailable;
    };
    if let Some(uuid) = direct {
        return ProcAgyProbe::Locked(uuid);
    }
    let mut child_is_agy = false;
    if let Ok(children_raw) = fs::read_to_string(format!("/proc/{fg_pid}/task/{fg_pid}/children")) {
        for tok in children_raw.split_whitespace() {
            let Ok(cpid) = tok.parse::<u32>() else { continue };
            if let Some(Some(uuid)) = scan_proc_fd_for_agy_lock(cpid) {
                return ProcAgyProbe::Locked(uuid);
            }
            if proc_looks_like_agy(cpid) {
                child_is_agy = true;
            }
        }
    }
    if proc_looks_like_agy(fg_pid) || child_is_agy { ProcAgyProbe::IdleNoLock } else { ProcAgyProbe::Unavailable }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn probe_agy_proc(_fg_pid: u32) -> ProcAgyProbe {
    ProcAgyProbe::Unavailable
}

pub(super) fn discover_agy(home: &Path, min_mtime: u64, fg_pid: Option<u32>) -> Vec<Candidate> {
    if let Some(pid) = fg_pid {
        match probe_agy_proc(pid) {
            ProcAgyProbe::Locked(uuid) => {
                let logs = home.join(".gemini/antigravity-cli/brain").join(&uuid).join(".system_generated/logs");
                return match pick_agy_log_file(&logs) {
                    Some(path) => vec![Candidate {
                        mtime_ms: mtime_ms(&path),
                        first_ts_ms: agy_first_ts(&path),
                        path,
                        provider: Provider::Agy,
                    }],
                    None => Vec::new(),
                };
            }
            ProcAgyProbe::IdleNoLock => {
                // Live agy process has not opened a conversation lock yet; never hijack another session.
                return Vec::new();
            }
            ProcAgyProbe::Unavailable => {}
        }
    }
    let brain = home.join(".gemini/antigravity-cli/brain");
    if !brain.is_dir() {
        return Vec::new();
    }
    let Ok(dirs) = fs::read_dir(&brain) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dir in dirs.flatten() {
        let logs = dir.path().join(".system_generated/logs");
        let Some(path) = pick_agy_log_file(&logs) else {
            continue;
        };
        let mt = mtime_ms(&path);
        if mt > 0 && mt < min_mtime {
            continue;
        }
        let first_ts = agy_first_ts(&path);
        out.push(Candidate { path, provider: Provider::Agy, mtime_ms: mt, first_ts_ms: first_ts });
    }
    out
}

pub(crate) fn find_claude_session_file(cwd: &str, session_id: &str) -> Option<PathBuf> {
    if session_id.trim().is_empty() {
        return None;
    }
    let home = home_dir()?;
    let projects_dir = claude_root(&home, None).join("projects");
    let direct = projects_dir.join(claude_slug(cwd)).join(format!("{session_id}.jsonl"));
    if direct.is_file() {
        return Some(direct);
    }
    let entries = fs::read_dir(&projects_dir).ok()?;
    for entry in entries.flatten() {
        let candidate = entry.path().join(format!("{session_id}.jsonl"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub(crate) fn find_codex_rollout_by_sid(cwd: &str, sid: &str) -> Option<PathBuf> {
    let home = home_dir()?;
    let suffix = format!("-{sid}.jsonl");
    let mut matches = Vec::new();
    for c in discover_codex(&home, None, cwd, 0) {
        let name = c.path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.ends_with(&suffix) {
            matches.push(c);
        }
    }
    matches.sort_by_key(|c| std::cmp::Reverse(c.mtime_ms));
    matches.into_iter().next().map(|c| c.path)
}

pub(crate) fn find_agy_transcript_by_cid(cid: &str) -> Option<PathBuf> {
    if cid.trim().is_empty() {
        return None;
    }
    let home = home_dir()?;
    let logs = home.join(".gemini/antigravity-cli/brain").join(cid).join(".system_generated/logs");
    pick_agy_log_file(&logs)
}

pub(crate) fn cursor_project_slug(cwd: &str) -> String {
    let mut out = String::with_capacity(cwd.len());
    let mut prev_dash = true;
    for ch in cwd.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub(super) fn discover_cursor(home: &Path, cwd: &str, min_mtime: u64) -> Vec<Candidate> {
    let projects_dir = home.join(".cursor").join("projects");
    if !projects_dir.is_dir() {
        return Vec::new();
    }
    let slug = cursor_project_slug(cwd);
    if slug.is_empty() {
        return Vec::new();
    }
    let direct_dir = projects_dir.join(&slug);
    let slug_dir = if direct_dir.is_dir() {
        Some(direct_dir)
    } else {
        // On Windows, drive letter casing can differ (`d-Users-...` vs `D-Users-...`).
        fs::read_dir(&projects_dir).ok().into_iter().flatten().flatten().map(|e| e.path()).find(|p| {
            p.is_dir() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(&slug))
        })
    };
    let Some(slug_dir) = slug_dir else {
        return Vec::new();
    };
    let transcripts_dir = slug_dir.join("agent-transcripts");
    let Ok(entries) = fs::read_dir(&transcripts_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let jsonl = if path.is_dir() {
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let nested = path.join(format!("{name}.jsonl"));
            if nested.is_file() {
                nested
            } else {
                let Some(found) = fs::read_dir(&path)
                    .ok()
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
                else {
                    continue;
                };
                found
            }
        } else if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            path
        } else {
            continue;
        };
        let mt = mtime_ms(&jsonl);
        if mt > 0 && mt < min_mtime {
            continue;
        }
        let first_ts = cursor_first_ts_ms(&jsonl, mt);
        out.push(Candidate { path: jsonl, provider: Provider::Cursor, mtime_ms: mt, first_ts_ms: first_ts });
    }
    out
}

pub(super) fn cursor_first_ts_ms(path: &Path, mtime: u64) -> u64 {
    // Prefer exact filesystem creation time (NTFS/APFS/ext4 statx) because Cursor's inline
    // `<timestamp>` tag has minute granularity (`11:19 AM`), which can precede `started_ms` by up to 59s.
    let ctime = created_ms(path);
    if ctime > 0 {
        return ctime;
    }
    if let Ok(file) = File::open(path) {
        for line in BufReader::new(file).lines().take(8).flatten() {
            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            if let Some(ts) = extract_cursor_message_ts_ms(&v) {
                // Minute-granular timestamp: clamp upper bound to mtime if written within the same minute.
                return if mtime >= ts { mtime.min(ts.saturating_add(59_999)) } else { ts };
            }
        }
    }
    0
}

pub(crate) fn grok_project_slug(cwd: &str) -> String {
    let mut out = String::with_capacity(cwd.len() * 2);
    for b in cwd.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

pub(crate) fn grok_sid_from_path(path: &Path) -> Option<String> {
    path.parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('/') && !s.contains('\\'))
        .map(str::to_string)
}

pub(super) fn discover_grok(home: &Path, cwd: &str, min_mtime: u64) -> Vec<Candidate> {
    let sessions_dir = home.join(".grok").join("sessions");
    if !sessions_dir.is_dir() {
        return Vec::new();
    }
    let slug = grok_project_slug(cwd);
    if slug.is_empty() {
        return Vec::new();
    }
    let direct_dir = sessions_dir.join(&slug);
    let slug_dir = if direct_dir.is_dir() {
        Some(direct_dir)
    } else {
        fs::read_dir(&sessions_dir).ok().into_iter().flatten().flatten().map(|e| e.path()).find(|p| {
            p.is_dir() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(&slug))
        })
    };
    let Some(slug_dir) = slug_dir else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&slug_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let jsonl = path.join("chat_history.jsonl");
        if !jsonl.is_file() {
            continue;
        }
        let mt = mtime_ms(&jsonl);
        if mt > 0 && mt < min_mtime {
            continue;
        }
        let first_ts = grok_first_ts_ms(&path, &jsonl);
        out.push(Candidate { path: jsonl, provider: Provider::Grok, mtime_ms: mt, first_ts_ms: first_ts });
    }
    out
}

pub(super) fn grok_first_ts_ms(session_dir: &Path, jsonl: &Path) -> u64 {
    if let Ok(raw) = fs::read_to_string(session_dir.join("summary.json"))
        && let Ok(v) = serde_json::from_str::<Value>(&raw)
        && let Some(ts) = v.get("created_at").and_then(Value::as_str).map(parse_ts_ms).filter(|&t| t > 0)
    {
        return ts;
    }
    created_ms(jsonl)
}
