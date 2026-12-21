//! Herdr2 2.1.0 ACP/MCP migration engine.
//!
//! Scans legacy ACP session records (read-only archive + md/json export), detects
//! legacy `inject_mcp` configuration, and previews/cleans only Herdr2-generated
//! MCP config entries while preserving third-party MCP servers.

use crate::paths::{Paths, read_state, write_atomic};
use crate::rpc::RpcError;
use crate::runtime::now_ms;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const MAX_CONFIG_BYTES: u64 = 2 << 20;
const MAX_TRANSCRIPT_ENTRIES: usize = 5000;

/// Legacy top-level `config.toml` keys that only served the removed ACP/MCP planes.
const LEGACY_CONFIG_KEYS: &[&str] = &[
    "inject_mcp",
    "auto_install_adapters",
    "acp_registry_url",
    "default_permissions",
    "agents",
    "max_eager_acp_recoveries",
    "acp_idle_park_secs",
];

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct MigrationState {
    #[serde(default)]
    dismissed: bool,
    #[serde(default)]
    dismissed_at_ms: Option<u64>,
    #[serde(default)]
    archived_sessions: BTreeMap<String, ArchivedSession>,
    #[serde(default)]
    updated_at_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
struct ArchivedSession {
    #[serde(default)]
    address: String,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    archived_at_ms: u64,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    created_ms: Option<u64>,
    #[serde(default)]
    finished_ms: Option<u64>,
    #[serde(default)]
    transcript_path: Option<String>,
    #[serde(default)]
    transcript_entries: Option<usize>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    first_prompt: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct AcpSessionRecord {
    pub session_id: String,
    pub address: String,
    #[serde(default)]
    pub agent: Option<String>,
    pub cwd: String,
    pub state: String,
    #[serde(default)]
    pub name: Option<String>,
    pub created_ms: u64,
    #[serde(default)]
    pub finished_ms: Option<u64>,
    pub transcript_entries: usize,
    #[serde(default)]
    pub transcript_path: Option<String>,
    pub summary: String,
    #[serde(default)]
    pub first_prompt: Option<String>,
    pub read_only: bool,
    pub archived: bool,
    #[serde(default)]
    pub archived_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, Default)]
pub struct MigrationSessionSummary {
    pub total: usize,
    pub archived: usize,
    pub read_only: usize,
    pub transcript_entries: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct McpConfigEntry {
    pub file: String,
    pub server_name: String,
    pub format: String,
    pub location: String,
    pub managed_by_herdr2: bool,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MigrationNotice {
    pub id: String,
    pub message: String,
    pub actions: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MigrationStatusResult {
    pub acp_sessions: Vec<AcpSessionRecord>,
    pub session_summary: MigrationSessionSummary,
    pub legacy_config_keys: Vec<String>,
    pub inject_mcp_configured: bool,
    pub mcp_candidates: Vec<McpConfigEntry>,
    pub third_party_mcp_count: usize,
    pub dismissed: bool,
    #[serde(default)]
    pub notice: Option<MigrationNotice>,
    pub state_path: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct MigrationExportParams {
    /// ACP session id, agent address (`a1`), or agent name.
    pub session_id: String,
    /// `md` (default) or `json`.
    #[serde(default)]
    pub format: Option<String>,
    /// Optional file path to write the export to.
    #[serde(default)]
    pub out: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MigrationExportResult {
    pub session_id: String,
    pub address: String,
    pub format: String,
    pub content: String,
    #[serde(default)]
    pub out: Option<String>,
    pub read_only: bool,
    pub archived: bool,
    pub summary: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct MigrationCleanMcpParams {
    /// Actually remove Herdr2-generated entries; without this only a preview is returned.
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MigrationCleanMcpResult {
    pub dry_run: bool,
    pub confirm_required: bool,
    pub candidates: Vec<McpConfigEntry>,
    pub removed_entries: Vec<McpConfigEntry>,
    pub removed_count: usize,
    pub files_modified: Vec<String>,
    #[serde(default)]
    pub backup_path: Option<String>,
    #[serde(default)]
    pub backup_paths: Vec<String>,
    pub third_party_preserved: usize,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MigrationDismissResult {
    pub dismissed: bool,
    pub dismissed_at_ms: u64,
    pub state_path: String,
}

struct SessionData {
    session_id: String,
    address: String,
    agent: Option<String>,
    cwd: String,
    state: String,
    name: Option<String>,
    created_ms: u64,
    finished_ms: Option<u64>,
    transcript_entries: usize,
    transcript_path: Option<String>,
    entries: Vec<Value>,
    summary: String,
    first_prompt: Option<String>,
}

struct McpEntryRef {
    entry: McpConfigEntry,
    json_pointer: Option<String>,
    toml_range: Option<(usize, usize)>,
}

#[derive(Default)]
struct McpScan {
    managed: Vec<McpEntryRef>,
    third_party: usize,
}

pub(crate) fn state_path(paths: &Paths) -> PathBuf {
    paths.state.join("migration.json")
}

fn load_state(paths: &Paths) -> Result<MigrationState, RpcError> {
    read_state(&state_path(paths)).map_err(|e| RpcError::internal(format!("read migration state: {e}")))
}

fn save_state(paths: &Paths, state: &MigrationState) -> Result<(), RpcError> {
    let bytes =
        serde_json::to_vec_pretty(state).map_err(|e| RpcError::internal(format!("serialize migration state: {e}")))?;
    write_atomic(&state_path(paths), &bytes).map_err(|e| RpcError::internal(format!("persist migration state: {e}")))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn truncate_chars(raw: &str, max: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn load_transcript(path: &Path) -> Vec<Value> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .take(MAX_TRANSCRIPT_ENTRIES)
        .collect()
}

fn first_prompt_from(entries: &[Value]) -> Option<String> {
    for entry in entries {
        let kind = entry.get("kind").and_then(Value::as_str).unwrap_or_default();
        if (kind == "user" || kind == "user_message")
            && let Some(text) = entry.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty())
        {
            return Some(truncate_chars(text, 160));
        }
    }
    None
}

fn scan_sessions(paths: &Paths) -> Vec<SessionData> {
    let mut sessions = Vec::new();
    let mut seen_addresses = BTreeSet::new();
    let agents_path = paths.state.join("agents.json");
    let agents_doc = std::fs::read_to_string(&agents_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or(Value::Null);
    if let Some(map) = agents_doc.get("agents").and_then(Value::as_object) {
        for (key, agent) in map {
            let address = agent
                .get("address")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("a{key}"));
            seen_addresses.insert(address.clone());
            let acp_session_id = agent
                .get("acp_session_id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            let session_id = acp_session_id.unwrap_or_else(|| address.clone());
            let transcript = paths.state.join("transcripts").join(format!("{address}.jsonl"));
            let entries = load_transcript(&transcript);
            let transcript_path = transcript.is_file().then(|| transcript.display().to_string());
            let agent_name = agent
                .get("agent")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| agent.get("agent_info").and_then(Value::as_str).filter(|s| !s.is_empty()))
                .map(str::to_string);
            let cwd = agent.get("cwd").and_then(Value::as_str).unwrap_or_default().to_string();
            let state = agent.get("state").and_then(Value::as_str).unwrap_or("finished").to_string();
            let name = agent.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
            let created_ms = agent.get("created_ms").and_then(Value::as_u64).unwrap_or(0);
            let finished_ms = agent.get("finished_ms").and_then(Value::as_u64);
            let first_prompt = first_prompt_from(&entries);
            let summary = session_summary(&agent_name, &cwd, &state, entries.len(), first_prompt.as_deref());
            sessions.push(SessionData {
                session_id,
                address,
                agent: agent_name,
                cwd,
                state,
                name,
                created_ms,
                finished_ms,
                transcript_entries: entries.len(),
                transcript_path,
                entries,
                summary,
                first_prompt,
            });
        }
    }
    let transcripts_dir = paths.state.join("transcripts");
    if let Ok(entries) = std::fs::read_dir(&transcripts_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(address) = path.file_stem().and_then(|s| s.to_str()).filter(|s| s.starts_with('a')) else {
                continue;
            };
            if seen_addresses.contains(address) {
                continue;
            }
            seen_addresses.insert(address.to_string());
            let entries = load_transcript(&path);
            let first_prompt = first_prompt_from(&entries);
            let summary = session_summary(&None, "", "archived", entries.len(), first_prompt.as_deref());
            sessions.push(SessionData {
                session_id: address.to_string(),
                address: address.to_string(),
                agent: None,
                cwd: String::new(),
                state: "archived".into(),
                name: None,
                created_ms: 0,
                finished_ms: None,
                transcript_entries: entries.len(),
                transcript_path: Some(path.display().to_string()),
                entries,
                summary,
                first_prompt,
            });
        }
    }
    sessions.sort_by(|a, b| a.created_ms.cmp(&b.created_ms).then_with(|| a.session_id.cmp(&b.session_id)));
    sessions
}

fn session_summary(
    agent: &Option<String>,
    cwd: &str,
    state: &str,
    entries: usize,
    first_prompt: Option<&str>,
) -> String {
    let mut parts = vec![
        agent.clone().unwrap_or_else(|| "acp".into()),
        if cwd.is_empty() { "(no cwd)".into() } else { cwd.to_string() },
        state.to_string(),
        format!("{entries} transcript entries"),
    ];
    if let Some(prompt) = first_prompt {
        parts.push(format!("first prompt: {prompt}"));
    }
    parts.join(" · ")
}

fn scan_and_archive(paths: &Paths) -> Result<(Vec<SessionData>, MigrationState), RpcError> {
    let mut state = load_state(paths)?;
    let mut sessions = scan_sessions(paths);
    let now = now_ms();
    let mut changed = false;
    let archive_dir = paths.state.join("migration-transcripts");
    for session in &mut sessions {
        if session.transcript_path.is_none()
            && let Some(previous) = state.archived_sessions.get(&session.session_id)
            && let Some(path) = previous.transcript_path.as_deref().filter(|path| Path::new(path).is_file())
        {
            session.entries = load_transcript(Path::new(path));
            session.transcript_entries = session.entries.len();
            session.transcript_path = Some(path.to_string());
            session.first_prompt = session.first_prompt.clone().or_else(|| first_prompt_from(&session.entries));
            session.summary = session_summary(
                &session.agent,
                &session.cwd,
                &session.state,
                session.transcript_entries,
                session.first_prompt.as_deref(),
            );
        }
        if let Some(original) = session.transcript_path.clone()
            && Path::new(&original).is_file()
        {
            let archived = archive_dir.join(format!("{}.jsonl", session.address));
            let same = match (std::fs::read(&archived), std::fs::read(&original)) {
                (Ok(left), Ok(right)) => left == right,
                _ => false,
            };
            if !same {
                let _ = std::fs::create_dir_all(&archive_dir);
                let _ = std::fs::copy(&original, &archived);
            }
            if archived.is_file() {
                session.transcript_path = Some(archived.display().to_string());
            }
        }
        let entry = state.archived_sessions.entry(session.session_id.clone()).or_insert_with(|| ArchivedSession {
            address: session.address.clone(),
            read_only: true,
            archived: true,
            archived_at_ms: now,
            ..Default::default()
        });
        let before = entry.clone();
        entry.address = session.address.clone();
        entry.read_only = true;
        entry.archived = true;
        if entry.archived_at_ms == 0 {
            entry.archived_at_ms = now;
        }
        entry.agent = session.agent.clone();
        entry.cwd = Some(session.cwd.clone());
        entry.state = Some(session.state.clone());
        entry.name = session.name.clone();
        entry.created_ms = Some(session.created_ms);
        entry.finished_ms = session.finished_ms;
        if session.transcript_path.is_some() || session.transcript_entries > 0 {
            entry.transcript_path = session.transcript_path.clone();
            entry.transcript_entries = Some(session.transcript_entries);
            entry.summary = Some(session.summary.clone());
            entry.first_prompt = session.first_prompt.clone();
        }
        if *entry != before {
            changed = true;
        }
    }
    let seen: BTreeSet<String> = sessions.iter().map(|session| session.session_id.clone()).collect();
    let archived_only: Vec<(String, ArchivedSession)> = state
        .archived_sessions
        .iter()
        .filter(|(session_id, _)| !seen.contains(*session_id))
        .map(|(session_id, archived)| (session_id.clone(), archived.clone()))
        .collect();
    for (session_id, archived) in archived_only {
        let transcript_path = archived.transcript_path.clone().filter(|path| Path::new(path).is_file()).or_else(|| {
            let fallback = paths.state.join("transcripts").join(format!("{}.jsonl", archived.address));
            fallback.is_file().then(|| fallback.display().to_string())
        });
        let entries = transcript_path.as_deref().map(|path| load_transcript(Path::new(path))).unwrap_or_default();
        let transcript_entries = archived.transcript_entries.unwrap_or(entries.len());
        let first_prompt = archived.first_prompt.clone().or_else(|| first_prompt_from(&entries));
        let summary = archived.summary.clone().unwrap_or_else(|| {
            session_summary(
                &archived.agent,
                archived.cwd.as_deref().unwrap_or(""),
                archived.state.as_deref().unwrap_or("archived"),
                transcript_entries,
                first_prompt.as_deref(),
            )
        });
        sessions.push(SessionData {
            session_id,
            address: archived.address,
            agent: archived.agent,
            cwd: archived.cwd.unwrap_or_default(),
            state: archived.state.unwrap_or_else(|| "archived".into()),
            name: archived.name,
            created_ms: archived.created_ms.unwrap_or(0),
            finished_ms: archived.finished_ms,
            transcript_entries,
            transcript_path,
            entries,
            summary,
            first_prompt,
        });
    }
    sessions.sort_by(|a, b| a.created_ms.cmp(&b.created_ms).then_with(|| a.session_id.cmp(&b.session_id)));
    if changed {
        state.updated_at_ms = now;
        save_state(paths, &state)?;
    }
    Ok((sessions, state))
}

/// Archives legacy ACP sessions before Core startup prunes expired agents/transcripts.
pub fn archive_startup(paths: &Paths) -> Result<usize, RpcError> {
    let (sessions, _) = scan_and_archive(paths)?;
    Ok(sessions.len())
}

fn to_record(session: &SessionData, state: &MigrationState) -> AcpSessionRecord {
    let archived = state.archived_sessions.get(&session.session_id);
    AcpSessionRecord {
        session_id: session.session_id.clone(),
        address: session.address.clone(),
        agent: session.agent.clone(),
        cwd: session.cwd.clone(),
        state: session.state.clone(),
        name: session.name.clone(),
        created_ms: session.created_ms,
        finished_ms: session.finished_ms,
        transcript_entries: session.transcript_entries,
        transcript_path: session.transcript_path.clone(),
        summary: session.summary.clone(),
        first_prompt: session.first_prompt.clone(),
        read_only: true,
        archived: true,
        archived_at_ms: archived.map(|a| a.archived_at_ms),
    }
}

fn legacy_config_keys(paths: &Paths) -> (Vec<String>, bool) {
    let Ok(raw) = std::fs::read_to_string(&paths.config) else {
        return (Vec::new(), false);
    };
    let mut found = BTreeSet::new();
    let mut in_section = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            in_section = true;
            continue;
        }
        if in_section {
            continue;
        }
        if let Some((key, _)) = trimmed.split_once('=')
            && LEGACY_CONFIG_KEYS.contains(&key.trim())
        {
            found.insert(key.trim().to_string());
        }
    }
    let keys: Vec<String> =
        LEGACY_CONFIG_KEYS.iter().filter(|key| found.contains(**key)).map(|key| (*key).to_string()).collect();
    let inject = found.contains("inject_mcp");
    (keys, inject)
}

fn escape_pointer(part: &str) -> String {
    part.replace('~', "~0").replace('/', "~1")
}

fn unescape_pointer(part: &str) -> String {
    part.replace("~1", "/").replace("~0", "~")
}

fn remove_json_pointer(value: &mut Value, pointer: &str) {
    let Some(rest) = pointer.strip_prefix('/') else {
        return;
    };
    let parts: Vec<String> = rest.split('/').map(unescape_pointer).collect();
    let Some((last, parents)) = parts.split_last() else {
        return;
    };
    let mut parent_pointer = String::new();
    for part in parents {
        parent_pointer.push('/');
        parent_pointer.push_str(&escape_pointer(part));
    }
    let Some(parent) = value.pointer_mut(&parent_pointer) else {
        return;
    };
    if let Some(object) = parent.as_object_mut() {
        object.remove(last);
    } else if let Some(array) = parent.as_array_mut()
        && let Ok(index) = last.parse::<usize>()
        && index < array.len()
    {
        array.remove(index);
    }
}

fn is_herdr2_mcp_entry(name: &str, raw: &str, command: Option<&str>, args: &str) -> Option<String> {
    let lower_name = name.to_ascii_lowercase();
    if lower_name.contains("herdr2")
        || lower_name == "h2"
        || lower_name.starts_with("h2_")
        || lower_name.starts_with("h2-")
    {
        return Some(format!("server name `{name}` carries the herdr2 marker"));
    }
    let lower_raw = raw.to_ascii_lowercase();
    if lower_raw.contains("herdr2_pair") || lower_raw.contains("herdr2-pair") {
        return Some("entry references `herdr2_pair`".into());
    }
    if lower_raw.contains("pair-worker") {
        return Some("entry references `pair-worker`".into());
    }
    if lower_raw.contains("h2 mcp") {
        return Some("entry invokes `h2 mcp`".into());
    }
    if lower_raw.contains("herdr2") {
        return Some("entry references `herdr2`".into());
    }
    let lower_args = args.to_ascii_lowercase();
    let binary = command
        .map(|c| Path::new(c).file_name().and_then(|s| s.to_str()).unwrap_or(c).to_ascii_lowercase())
        .unwrap_or_default();
    if (binary == "h2" || binary == "herdr2") && lower_args.contains("mcp") {
        return Some(format!("entry runs `{binary} mcp`"));
    }
    None
}

fn scan_json_mcp(value: &Value, pointer: &str, file: &str, scan: &mut McpScan) {
    if let Some(object) = value.as_object() {
        for key in ["mcpServers", "mcp_servers"] {
            if let Some(servers) = object.get(key).and_then(Value::as_object) {
                for (name, entry) in servers {
                    let entry_pointer = format!("{pointer}/{}/{}", escape_pointer(key), escape_pointer(name));
                    let command = entry.get("command").and_then(Value::as_str);
                    let args = entry.get("args").map(Value::to_string).unwrap_or_default();
                    let raw = entry.to_string();
                    match is_herdr2_mcp_entry(name, &raw, command, &args) {
                        Some(reason) => scan.managed.push(McpEntryRef {
                            entry: McpConfigEntry {
                                file: file.to_string(),
                                server_name: name.clone(),
                                format: "json".into(),
                                location: entry_pointer.clone(),
                                managed_by_herdr2: true,
                                reason,
                            },
                            json_pointer: Some(entry_pointer),
                            toml_range: None,
                        }),
                        None => scan.third_party += 1,
                    }
                }
            }
        }
        for (key, child) in object {
            scan_json_mcp(child, &format!("{pointer}/{}", escape_pointer(key)), file, scan);
        }
    } else if let Some(array) = value.as_array() {
        for (index, child) in array.iter().enumerate() {
            scan_json_mcp(child, &format!("{pointer}/{index}"), file, scan);
        }
    }
}

fn toml_section_header(trimmed: &str) -> Option<&str> {
    if trimmed.starts_with('[') && trimmed.ends_with(']') && !trimmed.starts_with("[[") {
        Some(trimmed.trim_start_matches('[').trim_end_matches(']').trim())
    } else {
        None
    }
}

fn toml_command(body: &str) -> Option<String> {
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some((key, value)) = trimmed.split_once('=')
            && key.trim() == "command"
        {
            let value = value.trim().trim_matches('"').trim_matches('\'');
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn scan_toml_mcp(raw: &str, file: &str, scan: &mut McpScan) {
    let lines: Vec<&str> = raw.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        let trimmed = lines[index].trim();
        let Some(header) = toml_section_header(trimmed) else {
            index += 1;
            continue;
        };
        let Some(rest) = header.strip_prefix("mcp_servers.").or_else(|| header.strip_prefix("mcpServers.")) else {
            index += 1;
            continue;
        };
        let name = rest.trim().trim_matches('"').trim_matches('\'').to_string();
        let start = index;
        let mut end = index + 1;
        while end < lines.len() {
            let line = lines[end].trim();
            if toml_section_header(line).is_some() {
                break;
            }
            end += 1;
        }
        let body = lines[start + 1..end].join("\n");
        let command = toml_command(&body);
        let raw_entry = format!("{name}\n{body}");
        match is_herdr2_mcp_entry(&name, &raw_entry, command.as_deref(), &body) {
            Some(reason) => scan.managed.push(McpEntryRef {
                entry: McpConfigEntry {
                    file: file.to_string(),
                    server_name: name,
                    format: "toml".into(),
                    location: format!("[{header}]"),
                    managed_by_herdr2: true,
                    reason,
                },
                json_pointer: None,
                toml_range: Some((start, end)),
            }),
            None => scan.third_party += 1,
        }
        index = end;
    }
}

fn add_candidate(files: &mut BTreeSet<PathBuf>, path: PathBuf) {
    let ok = std::fs::metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_CONFIG_BYTES);
    if ok {
        files.insert(path);
    }
}

fn walk_config_dir(dir: &Path, depth: usize, files: &mut BTreeSet<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if matches!(
                name.as_str(),
                "adapters" | "node_modules" | "backups" | "transcripts" | "screens" | "checkpoints" | "files"
            ) {
                continue;
            }
            walk_config_dir(&path, depth - 1, files);
        } else if file_type.is_file() {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
            if ext == "json" || ext == "toml" {
                add_candidate(files, path);
            }
        }
    }
}

fn candidate_config_files(paths: &Paths) -> Vec<PathBuf> {
    let mut files = BTreeSet::new();
    add_candidate(&mut files, paths.config.clone());
    if let Some(config_dir) = paths.config.parent() {
        walk_config_dir(config_dir, 2, &mut files);
    }
    if let Ok(entries) = std::fs::read_dir(&paths.state) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
            if name.contains("mcp") && (ext == "json" || ext == "toml") {
                add_candidate(&mut files, path);
            }
        }
    }
    if let Some(home) = home_dir() {
        for rel in [
            ".claude.json",
            ".mcp.json",
            ".claude/settings.json",
            ".codex/config.toml",
            ".config/opencode/opencode.json",
        ] {
            add_candidate(&mut files, home.join(rel));
        }
    }
    files.into_iter().collect()
}

fn scan_mcp_configs(paths: &Paths) -> McpScan {
    let mut scan = McpScan::default();
    for path in candidate_config_files(paths) {
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let file = path.display().to_string();
        let mut local = McpScan::default();
        match path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase().as_str() {
            "json" => {
                if let Ok(value) = serde_json::from_str::<Value>(&raw) {
                    scan_json_mcp(&value, "", &file, &mut local);
                }
            }
            "toml" => scan_toml_mcp(&raw, &file, &mut local),
            _ => {}
        }
        // Files without any Herdr2-generated entry are unrelated third-party configuration.
        if !local.managed.is_empty() {
            scan.managed.extend(local.managed);
            scan.third_party += local.third_party;
        }
    }
    scan
}

pub fn status(paths: &Paths) -> Result<MigrationStatusResult, RpcError> {
    let (sessions, state) = scan_and_archive(paths)?;
    let (legacy_config_keys, inject_mcp_configured) = legacy_config_keys(paths);
    let mcp_scan = scan_mcp_configs(paths);
    let records: Vec<AcpSessionRecord> = sessions.iter().map(|s| to_record(s, &state)).collect();
    let summary = MigrationSessionSummary {
        total: records.len(),
        archived: records.iter().filter(|record| record.archived).count(),
        read_only: records.iter().filter(|record| record.read_only).count(),
        transcript_entries: records.iter().map(|record| record.transcript_entries).sum(),
    };
    let candidates: Vec<McpConfigEntry> = mcp_scan.managed.iter().map(|entry| entry.entry.clone()).collect();
    let has_legacy =
        inject_mcp_configured || !legacy_config_keys.is_empty() || !records.is_empty() || !candidates.is_empty();
    let notice = if !state.dismissed && has_legacy {
        let mut parts = Vec::new();
        if !records.is_empty() {
            parts.push(format!("{} ACP session(s) are archived read-only", records.len()));
        }
        if !legacy_config_keys.is_empty() {
            parts.push(format!("legacy config keys: {}", legacy_config_keys.join(", ")));
        }
        if !candidates.is_empty() {
            parts.push(format!(
                "{} Herdr2-generated MCP entr{} can be cleaned after confirmation",
                candidates.len(),
                if candidates.len() == 1 { "y" } else { "ies" }
            ));
        }
        parts.push(format!(
            "{} third-party MCP entr{} will never be modified",
            mcp_scan.third_party,
            if mcp_scan.third_party == 1 { "y" } else { "ies" }
        ));
        Some(MigrationNotice {
            id: "herdr2-2.1.0-acp-mcp".into(),
            message: format!("Herdr2 2.1.0 removed ACP and MCP. {}.", parts.join("; ")),
            actions: vec![
                "h2 migration status --compact".into(),
                "h2 migration export --id <ID>".into(),
                "h2 migration clean-mcp".into(),
                "h2 migration dismiss".into(),
            ],
        })
    } else {
        None
    };
    Ok(MigrationStatusResult {
        acp_sessions: records,
        session_summary: summary,
        legacy_config_keys,
        inject_mcp_configured,
        mcp_candidates: candidates,
        third_party_mcp_count: mcp_scan.third_party,
        dismissed: state.dismissed,
        notice,
        state_path: state_path(paths).display().to_string(),
    })
}

pub fn dismiss(paths: &Paths) -> Result<MigrationDismissResult, RpcError> {
    let mut state = load_state(paths)?;
    let now = now_ms();
    state.dismissed = true;
    state.dismissed_at_ms = Some(now);
    state.updated_at_ms = now;
    save_state(paths, &state)?;
    Ok(MigrationDismissResult {
        dismissed: true,
        dismissed_at_ms: now,
        state_path: state_path(paths).display().to_string(),
    })
}

fn format_transcript_markdown(entries: &[Value]) -> String {
    if entries.is_empty() {
        return "_No transcript entries recorded._\n".into();
    }
    let mut out = String::new();
    for (index, entry) in entries.iter().enumerate() {
        let kind = entry.get("kind").and_then(Value::as_str).unwrap_or("entry");
        let turn = entry.get("turn").and_then(Value::as_u64).map(|turn| format!(" (turn {turn})")).unwrap_or_default();
        out.push_str(&format!("### {}. {kind}{turn}\n\n", index + 1));
        if let Some(text) = entry.get("text").and_then(Value::as_str) {
            out.push_str(text.trim_end());
            out.push_str("\n\n");
        } else {
            let pretty = serde_json::to_string_pretty(entry).unwrap_or_else(|_| entry.to_string());
            out.push_str("```json\n");
            out.push_str(&pretty);
            out.push_str("\n```\n\n");
        }
    }
    out
}

fn render_markdown(record: &AcpSessionRecord, entries: &[Value]) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Archived ACP Session {}\n\n", record.session_id));
    out.push_str(&format!("- Address: {}\n", record.address));
    out.push_str(&format!("- Agent: {}\n", record.agent.as_deref().unwrap_or("unknown")));
    out.push_str(&format!("- Working directory: {}\n", if record.cwd.is_empty() { "-" } else { &record.cwd }));
    out.push_str(&format!("- Process state: {}\n", record.state));
    if let Some(name) = &record.name {
        out.push_str(&format!("- Name: {name}\n"));
    }
    out.push_str(&format!("- Created (ms): {}\n", record.created_ms));
    if let Some(finished) = record.finished_ms {
        out.push_str(&format!("- Finished (ms): {finished}\n"));
    }
    out.push_str(&format!("- Transcript entries: {}\n", record.transcript_entries));
    out.push_str(&format!("- Read-only: {}\n", record.read_only));
    out.push_str(&format!("- Archived: {}\n", record.archived));
    out.push_str(
        "\n> This ACP session is archived and read-only. Herdr2 2.1.0 runs CLI sessions through `h2` and Skills.\n\n",
    );
    out.push_str("## Summary\n\n");
    out.push_str(&record.summary);
    out.push_str("\n\n## Transcript\n\n");
    out.push_str(&format_transcript_markdown(entries));
    out
}

fn render_json(record: &AcpSessionRecord, entries: &[Value]) -> Result<String, RpcError> {
    let doc = json!({
        "session_id": record.session_id,
        "address": record.address,
        "agent": record.agent,
        "cwd": record.cwd,
        "state": record.state,
        "name": record.name,
        "created_ms": record.created_ms,
        "finished_ms": record.finished_ms,
        "read_only": record.read_only,
        "archived": record.archived,
        "archived_at_ms": record.archived_at_ms,
        "summary": record.summary,
        "first_prompt": record.first_prompt,
        "transcript_entries": record.transcript_entries,
        "entries": entries,
    });
    serde_json::to_string_pretty(&doc).map_err(|e| RpcError::internal(format!("serialize export: {e}")))
}

pub fn export(paths: &Paths, p: MigrationExportParams) -> Result<MigrationExportResult, RpcError> {
    let id = p.session_id.trim();
    if id.is_empty() {
        return Err(RpcError::invalid_params("migration.export requires a session_id"));
    }
    let format = match p
        .format
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("md")
        .to_ascii_lowercase()
        .as_str()
    {
        "md" | "markdown" => "md",
        "json" => "json",
        other => {
            return Err(RpcError::invalid_params(format!("unsupported export format {other:?}; use md or json")));
        }
    };
    let (sessions, state) = scan_and_archive(paths)?;
    let session = sessions
        .iter()
        .find(|session| session.session_id == id || session.address == id || session.name.as_deref() == Some(id))
        .ok_or_else(|| {
            RpcError::new(
                "not_found",
                format!("ACP session {id:?} not found"),
                "run `h2 migration status` to list archived ACP sessions",
            )
        })?;
    let record = to_record(session, &state);
    let content = if format == "json" {
        render_json(&record, &session.entries)?
    } else {
        render_markdown(&record, &session.entries)
    };
    let out = match p.out.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(out) => {
            let path = PathBuf::from(out);
            if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)
                    .map_err(|e| RpcError::internal(format!("create export directory: {e}")))?;
            }
            write_atomic(&path, content.as_bytes())
                .map_err(|e| RpcError::internal(format!("write export file: {e}")))?;
            Some(path.display().to_string())
        }
        None => None,
    };
    Ok(MigrationExportResult {
        session_id: record.session_id,
        address: record.address,
        format: format.to_string(),
        content,
        out,
        read_only: record.read_only,
        archived: record.archived,
        summary: record.summary,
    })
}

pub fn clean_mcp(paths: &Paths, p: MigrationCleanMcpParams) -> Result<MigrationCleanMcpResult, RpcError> {
    let scan = scan_mcp_configs(paths);
    let candidates: Vec<McpConfigEntry> = scan.managed.iter().map(|entry| entry.entry.clone()).collect();
    if !p.confirm {
        let message = if candidates.is_empty() {
            "dry run: no Herdr2-generated MCP entries found".to_string()
        } else {
            format!(
                "dry run: {} Herdr2-generated MCP entr{} would be removed; re-run with --confirm to apply. {} third-party entr{} will be preserved.",
                candidates.len(),
                if candidates.len() == 1 { "y" } else { "ies" },
                scan.third_party,
                if scan.third_party == 1 { "y" } else { "ies" },
            )
        };
        return Ok(MigrationCleanMcpResult {
            dry_run: true,
            confirm_required: true,
            candidates,
            removed_entries: Vec::new(),
            removed_count: 0,
            files_modified: Vec::new(),
            backup_path: None,
            backup_paths: Vec::new(),
            third_party_preserved: scan.third_party,
            message,
        });
    }
    let mut by_file: BTreeMap<String, Vec<&McpEntryRef>> = BTreeMap::new();
    for entry in &scan.managed {
        by_file.entry(entry.entry.file.clone()).or_default().push(entry);
    }
    let backup_dir = paths.state.join("migration-backups");
    if !by_file.is_empty() {
        std::fs::create_dir_all(&backup_dir)
            .map_err(|e| RpcError::internal(format!("create migration backup directory: {e}")))?;
    }
    let now = now_ms();
    let mut backup_paths = Vec::new();
    let mut files_modified = Vec::new();
    let mut removed_entries = Vec::new();
    for (file, refs) in by_file {
        let path = PathBuf::from(&file);
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| RpcError::new("config", format!("cannot read {file}: {e}"), "check file permissions"))?;
        let base = path.file_name().and_then(|s| s.to_str()).unwrap_or("mcp-config");
        let safe: String = base
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
            .collect();
        let backup_path = backup_dir.join(format!("{safe}.{now}.bak"));
        std::fs::write(&backup_path, raw.as_bytes())
            .map_err(|e| RpcError::internal(format!("write MCP config backup: {e}")))?;
        backup_paths.push(backup_path.display().to_string());

        let is_toml = path.extension().and_then(|e| e.to_str()).unwrap_or_default().eq_ignore_ascii_case("toml");
        let next = if is_toml {
            let lines: Vec<&str> = raw.lines().collect();
            let mut remove = vec![false; lines.len()];
            for (start, end) in refs.iter().filter_map(|entry| entry.toml_range) {
                for slot in remove.iter_mut().take(end.min(lines.len())).skip(start) {
                    *slot = true;
                }
            }
            let mut out = String::new();
            for (index, line) in lines.iter().enumerate() {
                if !remove[index] {
                    out.push_str(line);
                    out.push('\n');
                }
            }
            out
        } else {
            let mut value: Value = serde_json::from_str(&raw)
                .map_err(|e| RpcError::new("config", format!("{file}: {e}"), "fix or remove the file manually"))?;
            let mut pointers: Vec<String> = refs.iter().filter_map(|entry| entry.json_pointer.clone()).collect();
            pointers.sort_by_key(|pointer| std::cmp::Reverse(pointer.len()));
            for pointer in pointers {
                remove_json_pointer(&mut value, &pointer);
            }
            let mut text = serde_json::to_string_pretty(&value)
                .map_err(|e| RpcError::internal(format!("serialize {file}: {e}")))?;
            text.push('\n');
            text
        };
        write_atomic(&path, next.as_bytes()).map_err(|e| RpcError::internal(format!("rewrite {file}: {e}")))?;
        files_modified.push(file);
        removed_entries.extend(refs.into_iter().map(|entry| entry.entry.clone()));
    }
    let removed_count = removed_entries.len();
    let backup_path = backup_paths.first().cloned();
    let message = format!(
        "removed {removed_count} Herdr2-generated MCP entr{} from {} file(s); {} third-party entr{} preserved",
        if removed_count == 1 { "y" } else { "ies" },
        files_modified.len(),
        scan.third_party,
        if scan.third_party == 1 { "y" } else { "ies" },
    );
    Ok(MigrationCleanMcpResult {
        dry_run: false,
        confirm_required: false,
        candidates,
        removed_entries,
        removed_count,
        files_modified,
        backup_path,
        backup_paths,
        third_party_preserved: scan.third_party,
        message,
    })
}

#[cfg(test)]
mod tests;
