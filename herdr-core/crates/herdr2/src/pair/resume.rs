//! Persisted resume metadata for a hibernated or rebooted paired sub-agent.
//!
//! Pair children are not kept processes. Before Core drops the dead `a*` / `t*`, the binding
//! stores enough session identity (and an ACP transcript snapshot) to wake the same conversation.

use super::types::{PairBinding, PairSubKind, PairSubSpec};
use crate::acp::proto::AcpContextUsage;
use crate::agents::Agent;
use crate::checkpoint::TargetCheckpoints;
use crate::pty_adapters::{PtyCliKind, verify_cli_session_exists};
use crate::pty_transcript::{argv_has_resume, latest_cursor_or_grok, session_id_from_transcript_path};
use crate::resume::SavedResumeState;
use crate::runtime::{Core, State, TargetKey};
use crate::terminals::SavedCliResume;
use crate::transcript::{self, Transcript, build_portable_handoff};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairSubResume {
    pub kind: String,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub argv: Vec<String>,
    /// Execution cwd the sub-agent was spawned in (isolated worktree, not the owner checkout).
    pub cwd: String,
    #[serde(default)]
    pub context_synced: bool,
    #[serde(default)]
    pub last_synced_main_turn: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub can_load_session: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub turn: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<AcpContextUsage>,
    /// File name under `<state>/pair/transcripts/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_transcript_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_cli: Option<SavedCliResume>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_resume: Option<SavedResumeState>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

/// ACP `session/load` arguments plus the snapshot used to refill peek after a new `a*` id.
#[derive(Clone, Debug)]
pub(crate) struct AcpSpawnResume {
    pub session_id: String,
    pub can_load_session: bool,
    pub fallback_handoff: Option<String>,
    pub transcript_path: Option<PathBuf>,
    pub turn: u64,
    pub context_usage: Option<AcpContextUsage>,
    pub context_synced: bool,
    pub last_synced_main_turn: u64,
}

/// Verified CLI session to inject into a direct (not shell-wrapped) argv.
#[derive(Clone, Debug)]
pub(crate) struct CliSpawnResume {
    pub session_id: String,
    pub transcript_path: Option<String>,
    pub context_synced: bool,
    pub last_synced_main_turn: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct CliMeta {
    pub cli_kind: Option<String>,
    pub cli_session_id: Option<String>,
    pub cli_transcript_path: Option<String>,
    pub saved_cli: Option<SavedCliResume>,
    pub saved_resume: Option<SavedResumeState>,
}

#[derive(Clone, Debug)]
pub(crate) enum SpawnPlan {
    None,
    /// Matched the binding, but the session is missing or still 0-turn.
    Stale,
    Acp(AcpSpawnResume),
    Cli(CliSpawnResume),
}

impl SpawnPlan {
    pub(crate) fn acp(&self) -> Option<&AcpSpawnResume> {
        match self {
            Self::Acp(r) => Some(r),
            _ => None,
        }
    }

    pub(crate) fn cli(&self) -> Option<&CliSpawnResume> {
        match self {
            Self::Cli(r) => Some(r),
            _ => None,
        }
    }
}

pub(crate) fn recorded_exec_cwd(b: &PairBinding) -> String {
    if let Some(cwd) = b.sub_cwd.as_deref().filter(|s| !s.is_empty()) {
        return cwd.to_string();
    }
    if let Some(dir) = b.active_worktree.as_deref().filter(|s| !s.is_empty()) {
        let sub = b.active_worktree_subdir.as_deref().unwrap_or("");
        if sub.is_empty() {
            return dir.to_string();
        }
        return Path::new(dir).join(sub).to_string_lossy().into_owned();
    }
    b.cwd.clone()
}

pub(crate) fn matches(resume: &PairSubResume, b: &PairBinding, exec_cwd: &str) -> bool {
    resume.kind == b.spec.kind.as_str()
        && resume.agent == b.spec.agent
        && resume.argv == b.spec.argv
        && resume.cwd == exec_cwd
}

pub(crate) fn core_identity_changed(prev: &PairBinding, spec: &PairSubSpec, cwd: &str) -> bool {
    prev.spec.agent != spec.agent
        || prev.spec.kind != spec.kind
        || prev.spec.argv != spec.argv
        || prev.spec.system_prompt != spec.system_prompt
        || prev.cwd != cwd
}

fn safe_main(main: &str) -> String {
    let local = main.rsplit_once('/').map_or(main, |(_, tail)| tail);
    let mut out: String = local.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if out.is_empty() {
        out = "main".into();
    }
    out
}

fn snapshot_name(main: &str) -> String {
    format!("{}.sub.jsonl", safe_main(main))
}

fn snapshot_file(state: &Path, main: &str, name: Option<&str>) -> PathBuf {
    let file = name.filter(|s| !s.is_empty()).unwrap_or("").to_string();
    let file = if file.is_empty() { snapshot_name(main) } else { file };
    let path = PathBuf::from(&file);
    if path.is_absolute() { path } else { state.join("pair").join("transcripts").join(file) }
}

fn nonempty(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

pub(crate) fn delete_snapshot(state: &Path, main: &str) {
    let _ = std::fs::remove_file(state.join("pair").join("transcripts").join(snapshot_name(main)));
}

pub(crate) fn clear_sub_resume(state: &Path, b: &mut PairBinding) {
    if let Some(resume) = b.sub_resume.take()
        && let Some(name) = resume.transcript_snapshot.filter(|s| !s.is_empty())
    {
        let _ = std::fs::remove_file(snapshot_file(state, &b.main_addr, Some(&name)));
    }
    delete_snapshot(state, &b.main_addr);
}

pub(crate) fn commit_resumed(state: &Path, b: &mut PairBinding, synced: bool, turn: u64) {
    b.context_synced = synced;
    b.last_synced_main_turn = turn;
    clear_sub_resume(state, b);
}

fn copy_acp_snapshot(state: &Path, address: &str, main: &str) -> Option<String> {
    let src = transcript::path(state, address);
    if !nonempty(&src) {
        return None;
    }
    let name = snapshot_name(main);
    let dest = state.join("pair").join("transcripts").join(&name);
    std::fs::create_dir_all(dest.parent()?).ok()?;
    std::fs::copy(&src, &dest).ok()?;
    Some(name)
}

fn read_checkpoint(state: &Path, addr: &str) -> TargetCheckpoints {
    let path = state.join("checkpoints").join(format!("{addr}.json"));
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn blank(b: &PairBinding, cwd: &str) -> PairSubResume {
    PairSubResume {
        kind: b.spec.kind.as_str().into(),
        agent: b.spec.agent.clone(),
        argv: b.spec.argv.clone(),
        cwd: cwd.to_string(),
        context_synced: b.context_synced,
        last_synced_main_turn: b.last_synced_main_turn,
        ..PairSubResume::default()
    }
}

fn harvest_agent(state: &Path, b: &PairBinding, agent: &Agent, cwd: &str) -> Option<PairSubResume> {
    let sid = agent.acp_session_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if agent.turn == 0 || sid.is_none() {
        return None;
    }
    let mut resume = blank(b, cwd);
    resume.kind = "acp".into();
    resume.acp_session_id = sid.map(str::to_string);
    resume.can_load_session = agent.can_load_session;
    resume.turn = agent.turn;
    resume.context_usage = agent.context_usage;
    resume.transcript_snapshot = copy_acp_snapshot(state, &agent.address, &b.main_addr);
    Some(resume)
}

fn cursorish(agent: &str, argv: &[String]) -> bool {
    matches!(canonical_key(agent, argv).as_str(), "cursor" | "grok")
}

fn harvest_terminal(state: &Path, b: &PairBinding, t: &crate::terminals::Terminal, cwd: &str) -> Option<PairSubResume> {
    let ckpt = read_checkpoint(state, &t.address);
    let mut sid = t
        .saved_cli
        .as_ref()
        .and_then(|s| s.session_id.clone())
        .filter(|s| !s.trim().is_empty())
        .or(ckpt.cli_session_id.filter(|s| !s.trim().is_empty()));
    let mut path = t
        .saved_cli
        .as_ref()
        .and_then(|s| s.transcript_path.clone())
        .filter(|s| !s.trim().is_empty())
        .or(ckpt.cli_transcript_path.filter(|s| !s.trim().is_empty()));
    if sid.is_none()
        && path.is_none()
        && cursorish(&b.spec.agent, &b.spec.argv)
        && let Some(home) = home_dir()
        && let Some((found, found_path)) = latest_cursor_or_grok(&home, cwd)
    {
        sid = Some(found);
        path = Some(found_path.to_string_lossy().into_owned());
    }
    let useful = sid.as_ref().is_some() || path.as_deref().is_some_and(|p| nonempty(Path::new(p)));
    if !useful {
        return None;
    }
    let mut resume = blank(b, cwd);
    resume.kind = "cli".into();
    resume.cli_kind = ckpt.cli_kind.or_else(|| t.saved_cli.as_ref().map(|s| s.kind.clone())).or_else(|| {
        let kind = PtyCliKind::detect(t.saved_cli.as_ref().map(|s| s.cli_argv.as_slice()).unwrap_or(&t.argv));
        (kind != PtyCliKind::Generic).then(|| kind.as_str().to_string())
    });
    resume.cli_session_id = sid;
    resume.cli_transcript_path = path;
    resume.saved_cli = t.saved_cli.clone();
    resume.saved_resume = t.saved_resume.clone();
    Some(resume)
}

/// Copies resume identity off a dead or idle sub-agent that is still in the registry.
pub(crate) fn harvest_from_binding(state: &Path, st: &State, b: &PairBinding) -> Option<PairSubResume> {
    let addr = b.sub_addr.as_deref()?;
    let local = addr.rsplit_once('/').map_or(addr, |(_, tail)| tail);
    let cwd = recorded_exec_cwd(b);
    match TargetKey::parse(local)? {
        TargetKey::Agent(id) => harvest_agent(state, b, st.reg.agents.get(&id)?, &cwd),
        TargetKey::Terminal(id) => harvest_terminal(state, b, st.pty_reg.terminals.get(&id)?, &cwd),
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).filter(|s| !s.is_empty()).map(PathBuf::from)
}

fn canonical_key(agent: &str, argv: &[String]) -> String {
    let raw = if agent.trim().is_empty() { argv.first().map(String::as_str).unwrap_or("") } else { agent.trim() };
    let stem = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let stem = stem.strip_suffix(".exe").unwrap_or(stem).to_ascii_lowercase();
    match stem.as_str() {
        "cursor-agent" | "cursor" => "cursor".into(),
        "antigravity" | "antigravity-cli" => "agy".into(),
        "qodercli" => "qoder".into(),
        "qoderclicn" => "qodercn".into(),
        "oh-my-pi" => "omp".into(),
        "codebuddy-cli" | "cbc" => "codebuddy".into(),
        other => other.to_string(),
    }
}

fn kind_for(resume: &PairSubResume) -> PtyCliKind {
    let named = PtyCliKind::from_str_name(resume.cli_kind.as_deref().unwrap_or(""));
    if named != PtyCliKind::Generic {
        return named;
    }
    let from_argv = if resume.argv.is_empty() { PtyCliKind::Generic } else { PtyCliKind::detect(&resume.argv) };
    if from_argv != PtyCliKind::Generic {
        return from_argv;
    }
    let from_saved =
        resume.saved_cli.as_ref().map(|s| PtyCliKind::detect(&s.cli_argv)).filter(|k| *k != PtyCliKind::Generic);
    from_saved.unwrap_or_else(|| PtyCliKind::from_str_name(&resume.agent))
}

fn verify_generic_at(
    home: Option<&Path>,
    agent: &str,
    argv: &[String],
    cwd: &str,
    sid: Option<&str>,
    path: Option<&str>,
) -> Option<(String, Option<String>)> {
    if let Some(p) = path.map(str::trim).filter(|s| !s.is_empty())
        && nonempty(Path::new(p))
    {
        let hint = match canonical_key(agent, argv).as_str() {
            "grok" => Some("grok"),
            "agy" => Some("agy"),
            "codex" => Some("codex"),
            "pi" | "omp" => Some("pi"),
            _ => None,
        };
        let resolved = sid
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| session_id_from_transcript_path(Path::new(p), hint));
        return resolved.map(|s| (s, Some(p.to_string())));
    }
    let key = canonical_key(agent, argv);
    let owned = home_dir();
    let home = home.or(owned.as_deref());
    if matches!(key.as_str(), "cursor" | "grok")
        && let Some(home) = home
        && let Some((found, found_path)) = latest_cursor_or_grok(home, cwd)
        && sid.map(str::trim).filter(|s| !s.is_empty()).is_none_or(|s| s == found)
    {
        return Some((found, Some(found_path.to_string_lossy().into_owned())));
    }
    None
}

pub(crate) fn prepare(state: &Path, b: &PairBinding, exec_cwd: &str) -> SpawnPlan {
    let Some(resume) = b.sub_resume.as_ref() else {
        return SpawnPlan::None;
    };
    if !matches(resume, b, exec_cwd) {
        return SpawnPlan::None;
    }
    match b.spec.kind {
        PairSubKind::Acp => prepare_acp(state, b, resume),
        PairSubKind::Cli => prepare_cli(resume, exec_cwd),
    }
}

fn prepare_acp(state: &Path, b: &PairBinding, resume: &PairSubResume) -> SpawnPlan {
    let Some(sid) = resume.acp_session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return SpawnPlan::Stale;
    };
    if resume.turn == 0 {
        return SpawnPlan::Stale;
    }
    let path = snapshot_file(state, &b.main_addr, resume.transcript_snapshot.as_deref());
    let transcript_path = nonempty(&path).then(|| path.clone());
    let fallback_handoff = transcript_path.as_ref().and_then(|p| handoff_from(p, resume.turn));
    SpawnPlan::Acp(AcpSpawnResume {
        session_id: sid.to_string(),
        can_load_session: resume.can_load_session,
        fallback_handoff,
        transcript_path,
        turn: resume.turn,
        context_usage: resume.context_usage,
        context_synced: resume.context_synced,
        last_synced_main_turn: resume.last_synced_main_turn,
    })
}

fn handoff_from(path: &Path, turn: u64) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let mut transcript = Transcript::default();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        if let Ok(entry) = serde_json::from_str(line) {
            transcript.push(entry);
        }
    }
    build_portable_handoff(transcript.entries(), turn, 16 * 1024)
}

fn prepare_cli_at(resume: &PairSubResume, cwd: &str, home: Option<&Path>) -> SpawnPlan {
    let sid = resume
        .cli_session_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| resume.saved_cli.as_ref().and_then(|s| s.session_id.clone()))
        .filter(|s| !s.trim().is_empty());
    let path = resume
        .cli_transcript_path
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| resume.saved_cli.as_ref().and_then(|s| s.transcript_path.clone()))
        .filter(|s| !s.trim().is_empty());
    let kind = kind_for(resume);
    let ready = if kind == PtyCliKind::Generic {
        verify_generic_at(home, &resume.agent, &resume.argv, cwd, sid.as_deref(), path.as_deref())
    } else {
        verify_cli_session_exists(kind, cwd, sid.as_deref(), path.as_deref())
            .map(|s| (s, path.filter(|p| nonempty(Path::new(p)))))
    };
    match ready {
        Some((session_id, transcript_path)) => SpawnPlan::Cli(CliSpawnResume {
            session_id,
            transcript_path,
            context_synced: resume.context_synced,
            last_synced_main_turn: resume.last_synced_main_turn,
        }),
        None => SpawnPlan::Stale,
    }
}

fn prepare_cli(resume: &PairSubResume, cwd: &str) -> SpawnPlan {
    prepare_cli_at(resume, cwd, None)
}

/// Direct resumed argv. Preserves model, effort, permission and readonly flags already on `argv`.
pub(crate) fn inject_cli_resume_argv(argv: &[String], agent: &str, sid: &str) -> Vec<String> {
    let sid = sid.trim();
    if sid.is_empty() || argv.is_empty() {
        return argv.to_vec();
    }
    match PtyCliKind::detect(argv) {
        PtyCliKind::Claude | PtyCliKind::Codebuddy => claude_resume(argv, sid),
        PtyCliKind::Codex => codex_resume(argv, sid),
        PtyCliKind::Agy => flag_resume(argv, sid, "--conversation", &["--conversation", "--resume", "-r"]),
        PtyCliKind::Zcode | PtyCliKind::Dsh => flag_resume(argv, sid, "--resume", &["--resume", "--session-id"]),
        PtyCliKind::Generic => generic_resume(argv, agent, sid),
    }
}

fn claude_resume(argv: &[String], sid: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        if matches!(arg.as_str(), "--session-id" | "--resume" | "-r" | "--settings") {
            i += 2;
            continue;
        }
        if arg.starts_with("--session-id=")
            || arg.starts_with("--resume=")
            || arg.starts_with("--settings=")
            || matches!(arg.as_str(), "-c" | "--continue" | "--fork-session" | "--reply-on-resume")
        {
            i += 1;
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    out.push("--resume".into());
    out.push(sid.to_string());
    out
}

fn codex_resume(argv: &[String], sid: &str) -> Vec<String> {
    let bin = argv.first().cloned().unwrap_or_else(|| "codex".into());
    let mut flags = Vec::new();
    let mut i = 1;
    while i < argv.len() {
        let arg = &argv[i];
        if arg == "resume" {
            i += 1;
            if argv.get(i).is_some_and(|s| !s.starts_with('-')) {
                i += 1;
            }
            continue;
        }
        if matches!(arg.as_str(), "--resume" | "-r") {
            i += 2;
            continue;
        }
        flags.push(arg.clone());
        i += 1;
    }
    let mut out = vec![bin, "resume".into(), sid.to_string()];
    out.extend(flags);
    out
}

fn flag_resume(argv: &[String], sid: &str, flag: &str, strip: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        if strip.iter().any(|f| arg == f) {
            i += 2;
            continue;
        }
        if strip.iter().any(|f| arg.starts_with(&format!("{f}="))) || matches!(arg.as_str(), "-c" | "--continue") {
            i += 1;
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    out.push(flag.into());
    out.push(sid.to_string());
    out
}

fn already_resumes(argv: &[String]) -> bool {
    argv_has_resume(argv)
        || argv.windows(2).any(|w| w[0] == "--session")
        || argv.windows(3).any(|w| w[0] == "threads" && w[1] == "continue")
}

fn generic_resume(argv: &[String], agent: &str, sid: &str) -> Vec<String> {
    if already_resumes(argv) {
        return argv.to_vec();
    }
    let mut out = argv.to_vec();
    match canonical_key(agent, argv).as_str() {
        "opencode" | "pi" | "omp" | "kimi" => {
            out.push("--session".into());
            out.push(sid.to_string());
        }
        "amp" => {
            out.push("threads".into());
            out.push("continue".into());
            out.push(sid.to_string());
        }
        _ => {
            out.push("--resume".into());
            out.push(sid.to_string());
        }
    }
    out
}

/// Copies the snapshot and restores turn/context only after `session/load` succeeds.
pub(crate) fn hydrate_if_resumed(
    state: &Path,
    st: &mut crate::runtime::State,
    id: u32,
    address: &str,
    resume: Option<&AcpSpawnResume>,
    resumed: bool,
) {
    if !resumed {
        return;
    }
    if let Some(hydrated) = stage_transcript(state, address, resume) {
        st.transcripts.insert(id, hydrated);
    }
    if let Some(agent) = st.reg.agents.get_mut(&id) {
        apply_hydrated_fields(agent, resume);
    }
}

/// Model, effort, readonly, then a resume flag. Templates pass `resume_sid = None`.
pub(crate) fn finish_cli_argv(
    argv: &mut Vec<String>,
    agent: &str,
    model: Option<&str>,
    effort: Option<&str>,
    readonly: bool,
    resume_sid: Option<&str>,
) -> bool {
    crate::cron::runner::append_cli_model_effort(argv, model, effort);
    if readonly {
        crate::cron::runner::append_cli_readonly_flags(argv);
    }
    let Some(sid) = resume_sid.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let next = inject_cli_resume_argv(argv, agent, sid);
    let injected = next.iter().any(|arg| arg == sid);
    *argv = next;
    injected
}

pub(crate) async fn claim(
    core: &std::sync::Arc<crate::runtime::Core>,
    preset: Option<&str>,
    spec: crate::acp::SpawnSpec,
    custom_env: bool,
    id: u32,
) -> Result<(crate::acp::StartedSession, Option<String>, bool), crate::rpc::RpcError> {
    match crate::api::run::spawn_or_claim_session(core, preset, spec, custom_env).await {
        Ok((started, scope)) => {
            let resumed = started.resumed_session;
            Ok((started, scope, resumed))
        }
        Err(err) => {
            let mut st = core.lock();
            st.recovering.remove(&id);
            core.remove(&mut st, id);
            Err(err)
        }
    }
}

pub(crate) fn stage_transcript(state: &Path, address: &str, resume: Option<&AcpSpawnResume>) -> Option<Transcript> {
    let src = resume.and_then(|r| r.transcript_path.as_ref())?;
    if !nonempty(src) {
        return None;
    }
    let dest = transcript::path(state, address);
    std::fs::create_dir_all(dest.parent()?).ok()?;
    std::fs::copy(src, &dest).ok()?;
    transcript::load(state, address).ok().filter(|t| !t.entries().is_empty())
}

pub(crate) fn apply_hydrated_fields(agent: &mut Agent, resume: Option<&AcpSpawnResume>) {
    let Some(resume) = resume else {
        return;
    };
    if resume.turn > agent.turn {
        agent.turn = resume.turn;
    }
    if let Some(saved) = resume.context_usage {
        agent.context_usage = Some(match agent.context_usage {
            Some(live) => AcpContextUsage::merge(Some(saved), live),
            None => saved,
        });
    }
}

fn discover_hookless(home: Option<&Path>, agent: &str, argv: &[String], cwd: &str) -> Option<(String, String)> {
    if !(cursorish(agent, argv) || cursorish("", argv)) {
        return None;
    }
    let owned = home_dir();
    let home = home.or(owned.as_deref())?;
    let (sid, path) = latest_cursor_or_grok(home, cwd)?;
    Some((sid, path.to_string_lossy().into_owned()))
}

pub(crate) fn capture_cli_meta(core: &Core, tid: u32) -> Option<CliMeta> {
    let snap = {
        let mut st = core.lock();
        let t = st.pty_reg.terminals.get(&tid)?.clone();
        let ckpt = core.target_checkpoints(&mut st, &t.address);
        let sid = t
            .saved_cli
            .as_ref()
            .and_then(|s| s.session_id.clone())
            .filter(|s| !s.is_empty())
            .or(ckpt.cli_session_id.filter(|s| !s.is_empty()));
        let path = t
            .saved_cli
            .as_ref()
            .and_then(|s| s.transcript_path.clone())
            .filter(|s| !s.is_empty())
            .or(ckpt.cli_transcript_path.filter(|s| !s.is_empty()));
        (t, ckpt.cli_kind, sid, path)
    };
    let (t, cli_kind, mut sid, mut path) = snap;
    if sid.is_none() && path.is_none() {
        let argv =
            t.saved_cli.as_ref().map(|s| s.cli_argv.as_slice()).filter(|a| !a.is_empty()).unwrap_or(t.argv.as_slice());
        let hint = t.saved_cli.as_ref().map(|s| s.kind.as_str()).unwrap_or("");
        if let Some((found, found_path)) = discover_hookless(None, hint, argv, &t.cwd) {
            sid = Some(found);
            path = Some(found_path);
        }
    }
    if sid.is_none() && path.is_none() {
        return None;
    }
    Some(CliMeta {
        cli_kind: cli_kind.or_else(|| t.saved_cli.as_ref().map(|s| s.kind.clone())),
        cli_session_id: sid,
        cli_transcript_path: path,
        saved_cli: t.saved_cli,
        saved_resume: t.saved_resume,
    })
}

pub(crate) fn merge_cli_meta(b: &mut PairBinding, meta: CliMeta) {
    if b.sub_addr.is_none() || b.spec.kind != PairSubKind::Cli {
        return;
    }
    let cwd = recorded_exec_cwd(b);
    let mut resume = b.sub_resume.take().unwrap_or_else(|| blank(b, &cwd));
    resume.kind = "cli".into();
    resume.agent = b.spec.agent.clone();
    resume.argv = b.spec.argv.clone();
    resume.cwd = cwd;
    resume.context_synced = b.context_synced;
    resume.last_synced_main_turn = b.last_synced_main_turn;
    if meta.cli_kind.is_some() {
        resume.cli_kind = meta.cli_kind;
    }
    if meta.cli_session_id.is_some() {
        resume.cli_session_id = meta.cli_session_id;
    }
    if meta.cli_transcript_path.is_some() {
        resume.cli_transcript_path = meta.cli_transcript_path;
    }
    if meta.saved_cli.is_some() {
        resume.saved_cli = meta.saved_cli;
    }
    if meta.saved_resume.is_some() {
        resume.saved_resume = meta.saved_resume;
    }
    b.sub_resume = Some(resume);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminals::{NewTerminal, Registry as PtyRegistry};
    use std::collections::BTreeMap;

    fn binding(kind: &str, agent: &str, cwd: &str) -> PairBinding {
        serde_json::from_value(serde_json::json!({
            "mainAddr": "t9",
            "cwd": cwd,
            "spec": {"agent": agent, "kind": kind},
            "boundMs": 1,
            "updatedMs": 1
        }))
        .unwrap()
    }

    fn touch(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, body).unwrap();
    }

    #[test]
    fn finish_keeps_pair_child_cli_resume_across_restart_and_clears_normal_exits() {
        let mut reg = PtyRegistry::default();
        let id = reg
            .create(
                NewTerminal {
                    argv: vec!["claude".into(), "--dangerously-skip-permissions".into()],
                    cwd: "/work".into(),
                    keep: false,
                    labels: BTreeMap::from([("pair.role".into(), "sub".into())]),
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        reg.terminals.get_mut(&id).unwrap().saved_cli = Some(SavedCliResume {
            kind: "claude".into(),
            session_id: Some("sid-1".into()),
            transcript_path: Some("/tmp/sid-1.jsonl".into()),
            cli_argv: vec!["claude".into()],
            wrapper_shell: None,
        });
        reg.finish(id, None, None, "stopped_by_restart", 10);
        let t = &reg.terminals[&id];
        assert_eq!(t.state, "finished");
        assert_eq!(t.saved_cli.as_ref().and_then(|s| s.session_id.as_deref()), Some("sid-1"));

        let plain = reg
            .create(
                NewTerminal { argv: vec!["claude".into()], cwd: "/work".into(), keep: false, ..Default::default() },
                2,
            )
            .unwrap();
        reg.terminals.get_mut(&plain).unwrap().saved_cli = Some(SavedCliResume {
            kind: "claude".into(),
            session_id: Some("gone".into()),
            transcript_path: None,
            cli_argv: vec!["claude".into()],
            wrapper_shell: None,
        });
        reg.finish(plain, Some(0), None, "exited", 11);
        assert!(reg.terminals[&plain].saved_cli.is_none());

        let killed = reg
            .create(
                NewTerminal {
                    argv: vec!["claude".into()],
                    cwd: "/work".into(),
                    keep: false,
                    labels: BTreeMap::from([("pair.role".into(), "sub".into())]),
                    ..Default::default()
                },
                3,
            )
            .unwrap();
        reg.terminals.get_mut(&killed).unwrap().saved_cli = Some(SavedCliResume {
            kind: "claude".into(),
            session_id: Some("killed".into()),
            transcript_path: None,
            cli_argv: vec!["claude".into()],
            wrapper_shell: None,
        });
        reg.finish(killed, None, Some(9), "killed", 12);
        assert!(reg.terminals[&killed].saved_cli.is_none());
    }

    #[test]
    fn resume_argv_preserves_flags_for_claude_codex_agy_cursor_and_grok() {
        let claude = inject_cli_resume_argv(
            &["claude".into(), "--dangerously-skip-permissions".into(), "--model".into(), "sonnet".into()],
            "claude",
            "sid-c",
        );
        assert_eq!(
            claude,
            vec![
                "claude".to_string(),
                "--dangerously-skip-permissions".into(),
                "--model".into(),
                "sonnet".into(),
                "--resume".into(),
                "sid-c".into(),
            ]
        );
        let codex = inject_cli_resume_argv(
            &["codex".into(), "--no-daemon".into(), "resume".into(), "old".into()],
            "codex",
            "sid-x",
        );
        assert_eq!(codex, vec!["codex".to_string(), "resume".into(), "sid-x".into(), "--no-daemon".into()]);
        let agy = inject_cli_resume_argv(&["agy".into(), "--dangerously-skip-permissions".into()], "agy", "cid-1");
        assert!(agy.windows(2).any(|w| w == ["--conversation".to_string(), "cid-1".into()]));
        let cursor =
            inject_cli_resume_argv(&["cursor-agent".into(), "--yolo".into(), "--trust".into()], "cursor", "chat-9");
        assert!(cursor.windows(2).any(|w| w == ["--resume".to_string(), "chat-9".into()]));
        assert!(cursor.iter().any(|a| a == "--yolo"));
        let grok = inject_cli_resume_argv(&["grok".into(), "--always-approve".into()], "grok", "g-1");
        assert!(grok.windows(2).any(|w| w == ["--resume".to_string(), "g-1".into()]));
        let again = inject_cli_resume_argv(&grok, "grok", "other");
        assert_eq!(again, grok, "an argv that already resumes is left alone");
    }

    #[test]
    fn verified_session_resumes_and_missing_or_empty_falls_back() {
        let root =
            crate::test_tmp().join(format!("h2-pair-resume-{}-{}", std::process::id(), crate::platform::random_hex()));
        let cwd = root.to_string_lossy().to_string();
        let good = root.join("sid.jsonl");
        touch(&good, "{\"type\":\"user\"}\n");
        let empty = root.join("empty.jsonl");
        touch(&empty, "");
        let mut live = binding("cli", "claude", &cwd);
        live.sub_cwd = Some(cwd.clone());
        live.sub_resume = Some(PairSubResume {
            kind: "cli".into(),
            agent: "claude".into(),
            cwd: cwd.clone(),
            cli_kind: Some("claude".into()),
            cli_session_id: Some("sid".into()),
            cli_transcript_path: Some(good.display().to_string()),
            context_synced: true,
            last_synced_main_turn: 3,
            ..PairSubResume::default()
        });
        match prepare(&root, &live, &cwd) {
            SpawnPlan::Cli(plan) => {
                assert_eq!(plan.session_id, "sid");
                assert!(plan.context_synced && plan.last_synced_main_turn == 3);
            }
            other => panic!("expected cli resume, got {other:?}"),
        }
        live.sub_resume.as_mut().unwrap().cli_transcript_path = Some(empty.display().to_string());
        live.sub_resume.as_mut().unwrap().cli_session_id = Some("missing-sid".into());
        assert!(matches!(prepare(&root, &live, &cwd), SpawnPlan::Stale));
        live.sub_resume.as_mut().unwrap().cwd = "/elsewhere".into();
        assert!(matches!(prepare(&root, &live, &cwd), SpawnPlan::None));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cursor_discovery_prefers_cursor_projects_then_grok_sessions() {
        let home =
            crate::test_tmp().join(format!("h2-pair-cursor-{}-{}", std::process::id(), crate::platform::random_hex()));
        let cwd = home.join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd_s = cwd.to_string_lossy().to_string();
        let slug = crate::pty_transcript::cursor_project_slug(&cwd_s);
        let cursor = home.join(".cursor").join("projects").join(&slug).join("agent-transcripts").join("chat-1");
        touch(&cursor.join("chat-1.jsonl"), "{\"type\":\"user\"}\n");
        let (sid, path) = latest_cursor_or_grok(&home, &cwd_s).expect("cursor transcript");
        assert_eq!(sid, "chat-1");
        assert!(path.ends_with("chat-1.jsonl"));

        std::fs::remove_dir_all(home.join(".cursor")).unwrap();
        let grok_slug = crate::pty_transcript::grok_project_slug(&cwd_s);
        let grok = home.join(".grok").join("sessions").join(grok_slug).join("sess-g");
        touch(&grok.join("chat_history.jsonl"), "{\"type\":\"user\"}\n");
        let (sid, path) = latest_cursor_or_grok(&home, &cwd_s).expect("grok fallback");
        assert_eq!(sid, "sess-g");
        assert!(path.ends_with("chat_history.jsonl"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn cursor_and_grok_resume_verify_against_their_session_dirs() {
        let home =
            crate::test_tmp().join(format!("h2-pair-verify-{}-{}", std::process::id(), crate::platform::random_hex()));
        let cwd = home.join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd_s = cwd.to_string_lossy().to_string();
        let slug = crate::pty_transcript::cursor_project_slug(&cwd_s);
        touch(
            &home
                .join(".cursor")
                .join("projects")
                .join(slug)
                .join("agent-transcripts")
                .join("chat-7")
                .join("chat-7.jsonl"),
            "{\"type\":\"user\"}\n",
        );
        let (sid, path) =
            verify_generic_at(Some(&home), "cursor", &["cursor-agent".into()], &cwd_s, None, None).unwrap();
        assert_eq!(sid, "chat-7");
        assert!(path.unwrap().ends_with("chat-7.jsonl"));
        std::fs::remove_dir_all(home.join(".cursor")).unwrap();
        let grok =
            home.join(".grok").join("sessions").join(crate::pty_transcript::grok_project_slug(&cwd_s)).join("g-7");
        touch(&grok.join("chat_history.jsonl"), "{\"type\":\"user\"}\n");
        let (sid, _) = verify_generic_at(Some(&home), "grok", &["grok".into()], &cwd_s, Some("g-7"), None).unwrap();
        assert_eq!(sid, "g-7");
        assert!(verify_generic_at(Some(&home), "grok", &["grok".into()], &cwd_s, Some("other"), None).is_none());
        let mut grok_binding = binding("cli", "grok", &cwd_s);
        grok_binding.sub_resume = Some(PairSubResume {
            kind: "cli".into(),
            agent: "grok".into(),
            argv: vec!["grok".into(), "--always-approve".into()],
            cwd: cwd_s.clone(),
            cli_session_id: Some("g-7".into()),
            ..PairSubResume::default()
        });
        match prepare_cli_at(grok_binding.sub_resume.as_ref().unwrap(), &cwd_s, Some(&home)) {
            SpawnPlan::Cli(plan) => {
                let argv =
                    inject_cli_resume_argv(&grok_binding.sub_resume.as_ref().unwrap().argv, "grok", &plan.session_id);
                assert!(argv.windows(2).any(|w| w == ["--resume".to_string(), "g-7".into()]));
            }
            other => panic!("{other:?}"),
        }
        grok_binding.sub_resume.as_mut().unwrap().cli_session_id = None;
        assert!(matches!(
            prepare_cli_at(grok_binding.sub_resume.as_ref().unwrap(), &cwd_s, Some(&home.join("missing"))),
            SpawnPlan::Stale
        ));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn identity_change_clears_snapshot_and_unchanged_spec_keeps_it() {
        let root =
            crate::test_tmp().join(format!("h2-pair-ident-{}-{}", std::process::id(), crate::platform::random_hex()));
        std::fs::create_dir_all(&root).unwrap();
        let mut b = binding("acp", "claude", "/repo");
        b.sub_resume = Some(PairSubResume {
            kind: "acp".into(),
            agent: "claude".into(),
            cwd: "/repo".into(),
            turn: 2,
            acp_session_id: Some("s".into()),
            transcript_snapshot: Some(snapshot_name("t9")),
            ..PairSubResume::default()
        });
        let snap = snapshot_file(&root, "t9", None);
        touch(&snap, "{\"kind\":\"user\",\"turn\":1,\"text\":\"hi\",\"ts_ms\":1}\n");
        assert!(!core_identity_changed(&b, &b.spec, &b.cwd));
        let mut changed = b.spec.clone();
        changed.agent = "codex".into();
        assert!(core_identity_changed(&b, &changed, &b.cwd));
        clear_sub_resume(&root, &mut b);
        assert!(b.sub_resume.is_none());
        assert!(!snap.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hydrate_copies_snapshot_turn_and_context_before_display() {
        let root =
            crate::test_tmp().join(format!("h2-pair-hydrate-{}-{}", std::process::id(), crate::platform::random_hex()));
        let paths = crate::paths::Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.clone(),
            config: root.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
        let snap = root.join("snap.jsonl");
        touch(
            &snap,
            &format!(
                "{}\n",
                serde_json::to_string(&crate::transcript::Entry::User {
                    turn: 4,
                    from: None,
                    text: "remember this".into(),
                    attachments: vec![],
                    ts_ms: 9,
                })
                .unwrap()
            ),
        );
        let resume = AcpSpawnResume {
            session_id: "sess".into(),
            can_load_session: true,
            fallback_handoff: None,
            transcript_path: Some(snap),
            turn: 4,
            context_usage: Some(AcpContextUsage { used: 1200, size: 8000 }),
            context_synced: true,
            last_synced_main_turn: 6,
        };
        let (id, address) = {
            let mut st = core.lock();
            let id = st
                .reg
                .create(
                    crate::agents::NewAgent {
                        argv: vec!["agy".into(), "acp".into()],
                        cwd: root.to_string_lossy().into(),
                        ..Default::default()
                    },
                    1,
                )
                .unwrap();
            let address = st.reg.agents[&id].address.clone();
            (id, address)
        };
        {
            let mut st = core.lock();
            hydrate_if_resumed(&root, &mut st, id, &address, Some(&resume), false);
            let agent = &st.reg.agents[&id];
            assert_eq!(agent.turn, 0, "a failed session/load must not import the old turn");
            assert!(agent.context_usage.is_none());
            assert!(!st.transcripts.contains_key(&id));
            assert!(!transcript::path(&root, &address).exists());
            hydrate_if_resumed(&root, &mut st, id, &address, Some(&resume), true);
            let agent = &st.reg.agents[&id];
            assert_eq!(agent.turn, 4);
            assert_eq!(agent.context_usage.unwrap().used, 1200);
            let text = st.transcripts[&id].render(None, false).0;
            assert!(text.contains("remember this"), "{text}");
        }
        drop(core);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_context_usage_stays_absent() {
        use crate::agents::{NewAgent, Registry};
        let mut reg = Registry::default();
        let id = reg.create(NewAgent { argv: vec!["agy".into(), "acp".into()], ..Default::default() }, 1).unwrap();
        let agent = reg.agents.get_mut(&id).unwrap();
        let resume = AcpSpawnResume {
            session_id: "s".into(),
            can_load_session: true,
            fallback_handoff: None,
            transcript_path: None,
            turn: 2,
            context_usage: None,
            context_synced: false,
            last_synced_main_turn: 0,
        };
        apply_hydrated_fields(agent, Some(&resume));
        assert_eq!(agent.turn, 2);
        assert!(agent.context_usage.is_none());
    }

    #[test]
    fn preset_cursor_launch_appends_resume_after_preset_argv() {
        use crate::permissions::PermissionMode;
        let mut argv =
            crate::cron::runner::resolve_cli_preset_argv_with_permissions("cursor", PermissionMode::ApproveAll);
        assert_eq!(argv.first().map(String::as_str), Some("cursor-agent"));
        let injected = finish_cli_argv(&mut argv, "cursor", None, None, false, Some("chat-7"));
        assert!(injected);
        assert!(argv.windows(2).any(|w| w == ["--resume".to_string(), "chat-7".into()]), "{argv:?}");
        assert!(argv.iter().any(|a| a == "--yolo"));
    }

    #[test]
    fn hookless_cursor_and_grok_sessions_are_visible_to_capture() {
        let home = crate::test_tmp().join(format!(
            "h2-pair-hookless-{}-{}",
            std::process::id(),
            crate::platform::random_hex()
        ));
        let cwd = home.join("repo");
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd_s = cwd.to_string_lossy().to_string();
        let slug = crate::pty_transcript::cursor_project_slug(&cwd_s);
        touch(
            &home
                .join(".cursor")
                .join("projects")
                .join(slug)
                .join("agent-transcripts")
                .join("chat-3")
                .join("chat-3.jsonl"),
            "{\"type\":\"user\"}\n",
        );
        let (sid, path) =
            discover_hookless(Some(&home), "", &["cursor-agent".into(), "--yolo".into()], &cwd_s).unwrap();
        assert_eq!(sid, "chat-3");
        assert!(path.ends_with("chat-3.jsonl"));
        std::fs::remove_dir_all(home.join(".cursor")).unwrap();
        let grok =
            home.join(".grok").join("sessions").join(crate::pty_transcript::grok_project_slug(&cwd_s)).join("g-3");
        touch(&grok.join("chat_history.jsonl"), "{\"type\":\"user\"}\n");
        let (sid, _) = discover_hookless(Some(&home), "", &["grok".into()], &cwd_s).unwrap();
        assert_eq!(sid, "g-3");
        let _ = std::fs::remove_dir_all(&home);
    }
}
