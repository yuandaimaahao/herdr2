//! The `fs.*` channel-FS method handlers (stat, list, byte read/write, folder
//! watch), plus the moved `file.*` / `agent.put` / `events.subscribe`
//! handlers and their shared wire types.

use super::*;
use crate::fs_watch as fsw;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use crate::fs_watch::{FsDirEntry, FsListResult, FsReadBytesResult, FsStatResult, FsWatchResult};

fn default_true() -> bool {
    true
}

/// A file here or on a machine.
#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct FileAt {
    /// The file: absolute, or from `cwd`.
    pub path: String,
    /// On another machine (see `h2 machine ls`).
    #[arg(long, value_name = "MACHINE")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// Where a relative path starts (default: where h2 runs; through the API,
    /// the core's; with --on, that machine's home).
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct FileReadParams {
    #[command(flatten)]
    #[serde(flatten)]
    pub at: FileAt,
    /// The first line to give, from 1.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    /// At most this many lines (default: all, up to 8 MB).
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Serialize, JsonSchema)]
pub struct FileReadResult {
    /// The lines as they are in the file, line ends kept.
    pub text: String,
    /// The first and last line given (last < first: none).
    pub first: usize,
    pub last: usize,
    /// Lines in the file.
    pub lines: usize,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct FileWriteParams {
    #[command(flatten)]
    #[serde(flatten)]
    pub at: FileAt,
    /// Its new content, base64, at most 8 MB raw (CLI: what is piped in).
    #[arg(skip)]
    pub data: String,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct FileEditParams {
    #[command(flatten)]
    #[serde(flatten)]
    pub at: FileAt,
    /// Replacements, all made or none (CLI: --old/--new pairs).
    #[arg(skip)]
    pub edits: Vec<Edit>,
    /// Exact text found once in the file (repeatable, paired with --new in order).
    #[arg(long, required = true)]
    #[serde(skip)]
    #[schemars(skip)]
    pub old: Vec<String>,
    /// What replaces it.
    #[arg(long, required = true)]
    #[serde(skip)]
    #[schemars(skip)]
    pub new: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Edit {
    /// Exact text, found exactly once in the file as it was.
    pub old: String,
    pub new: String,
}

#[derive(Serialize, JsonSchema)]
pub struct FileResult {
    /// The file written, absolute.
    pub path: String,
    pub bytes: usize,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct FsStatParams {
    /// The file or folder: absolute, `~/...`, or from `cwd`.
    pub path: String,
    /// Where a relative path starts (default: the caller's folder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct FsListParams {
    /// The folder: absolute, `~/...`, or from `cwd`.
    pub path: String,
    /// Where a relative path starts (default: the caller's folder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// At most this many entries (default 500, cap 5000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_entries: Option<usize>,
    /// Dot-files too (default true).
    #[serde(default = "default_true")]
    pub include_hidden: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct FsReadBytesParams {
    /// The file: absolute, `~/...`, or from `cwd`.
    pub path: String,
    /// Where a relative path starts (default: the caller's folder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// First byte to read, from 0 (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// At most this many bytes (default 8 MB, cap 16 MB).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<usize>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct FsWriteBytesParams {
    /// The file: absolute, `~/...`, or from `cwd`.
    pub path: String,
    /// Where a relative path starts (default: the caller's folder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Its new content, standard base64, at most 16 MB raw.
    pub data: String,
    /// Make missing folders (default true).
    #[serde(default = "default_true")]
    pub create_dirs: bool,
    /// Write to a temp sibling and rename, atomic (default true).
    #[serde(default = "default_true")]
    pub atomic: bool,
    /// Unix permission bits to apply, e.g. `420` for 0644.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct FsWatchParams {
    /// The folder to watch, recursively.
    pub path: String,
    /// Where a relative path starts (default: the caller's folder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Give up with `timed_out` after this long, ms (default 25000, clamp 50..60000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

pub(super) async fn file_read(core: Ctx<'_>, p: FileReadParams) -> Result<FileReadResult, RpcError> {
    let afar = from_afar(core);
    blocking(move || crate::files::read(p, afar)).await
}

pub(super) async fn file_write(core: Ctx<'_>, p: FileWriteParams) -> Result<FileResult, RpcError> {
    let afar = from_afar(core);
    blocking(move || crate::files::write(p, afar)).await
}

pub(super) async fn file_edit(core: Ctx<'_>, p: FileEditParams) -> Result<FileResult, RpcError> {
    let afar = from_afar(core);
    blocking(move || crate::files::edit(p, afar)).await
}

pub(super) async fn agent_put(core: Ctx<'_>, p: PutParams) -> Result<PutResult, RpcError> {
    match resolve_any(core, &p.agent)? {
        TargetKey::Terminal(id) => {
            terminal_put(
                core,
                TerminalPutParams { terminal: crate::terminals::address(id), name: p.name, data: p.data },
            )
            .await
        }
        TargetKey::Agent(id) => {
            let too_big = || RpcError::invalid_params(format!("at most {} MB per put", crate::put::MAX_BYTES >> 20));
            if p.data.len() / 4 * 3 > crate::put::MAX_BYTES + 3 {
                return Err(too_big());
            }
            let bytes = crate::put::decode(&p.data).ok_or_else(|| RpcError::invalid_params("data is not base64"))?;
            if bytes.len() > crate::put::MAX_BYTES {
                return Err(too_big());
            }
            if !record(core, id)?.is_live() {
                return Err(RpcError::new(
                    "finished",
                    format!("{} has finished", crate::agents::address(id)),
                    "nothing there to read it",
                ));
            }
            let path = crate::put::stage(&core.paths.state, id, &p.name, &bytes)
                .map_err(|e| RpcError::internal(format!("cannot write the file: {e}")))?;
            Ok(PutResult { path: path.display().to_string(), bytes: bytes.len() })
        }
    }
}

pub(super) async fn events_subscribe(core: Ctx<'_>, p: SubscribeParams) -> Result<SubscribeResult, RpcError> {
    use crate::events::{Filter, Sink};
    let address_agent =
        |a: &str| match a.split_once('/').filter(|(m, _)| core.lock().machines.iter().any(|x| x.name == *m)) {
            Some(_) => Ok(a.to_string()),
            None => resolve(core, a).map(crate::agents::address),
        };
    let address_term =
        |t: &str| match t.split_once('/').filter(|(m, _)| core.lock().machines.iter().any(|x| x.name == *m)) {
            Some(_) => Ok(t.to_string()),
            None => resolve_pty(core, t).map(crate::terminals::address),
        };
    let address_any =
        |x: &str| match x.split_once('/').filter(|(m, _)| core.lock().machines.iter().any(|x| x.name == *m)) {
            Some(_) => Ok(x.to_string()),
            None => resolve_any(core, x).map(TargetKey::address),
        };
    let agent = p.agent.as_deref().map(address_agent).transpose()?;
    let terminal = p.terminal.as_deref().map(address_term).transpose()?;
    let children_of = p.children_of.as_deref().map(address_any).transpose()?;
    let filter = Filter {
        agent,
        terminal,
        children_of,
        labels: labels(&p.labels),
        docs: p.docs,
        here_only: from_afar(core) || p.here_only,
    };
    let (sink, channel) = match (core.conn, core.plain) {
        (Some(conn), _) => {
            let channel = conn.new_channel();
            conn.with(|out| out.open(channel));
            (Sink::Framed { conn: conn.clone(), channel }, Some(channel))
        }
        (None, Some(slot)) => {
            let (tx, rx) = tokio::sync::mpsc::channel(crate::events::PLAIN_QUEUE);
            let behind = Arc::new(std::sync::atomic::AtomicBool::new(false));
            *slot.lock().unwrap_or_else(|p| p.into_inner()) =
                Some(PlainSub { rx, behind: behind.clone(), filter: filter.clone() });
            (Sink::Plain { tx, behind }, None)
        }
        (None, None) => return Err(RpcError::internal("no connection to deliver events on")),
    };
    let (seq, agents, terminals) = {
        let mut st = core.lock();
        let agents = core.matching(&st, &filter);
        let terminals = core.matching_terminals(&st, &filter);
        core.subscribe(&mut st, filter, sink);
        (st.events.seq, agents, terminals)
    };
    if let Some(channel) = channel {
        crate::server::heartbeat(core.core.clone(), core.conn.expect("framed").clone(), channel);
    }
    Ok(SubscribeResult { seq, agents, terminals, channel })
}

pub(super) async fn fs_stat(core: Ctx<'_>, p: FsStatParams) -> Result<FsStatResult, RpcError> {
    let afar = from_afar(core);
    let path = fsw::resolve_fs_path(&p.path, p.cwd.as_deref(), afar);
    blocking(move || Ok(fsw::stat_path(&path))).await
}

pub(super) async fn fs_list(core: Ctx<'_>, p: FsListParams) -> Result<FsListResult, RpcError> {
    let afar = from_afar(core);
    let (path, max, hidden) = (
        fsw::resolve_fs_path(&p.path, p.cwd.as_deref(), afar),
        p.max_entries.unwrap_or(fsw::DEFAULT_LIST_ENTRIES),
        p.include_hidden,
    );
    blocking(move || fsw::list_dir(&path, max, hidden)).await
}

pub(super) async fn fs_read_bytes(core: Ctx<'_>, p: FsReadBytesParams) -> Result<FsReadBytesResult, RpcError> {
    let afar = from_afar(core);
    let (path, offset, max) = (
        fsw::resolve_fs_path(&p.path, p.cwd.as_deref(), afar),
        p.offset.unwrap_or(0),
        p.max_bytes.unwrap_or(fsw::DEFAULT_READ_BYTES),
    );
    blocking(move || fsw::read_bytes(&path, offset, max)).await
}

pub(super) async fn fs_write_bytes(core: Ctx<'_>, p: FsWriteBytesParams) -> Result<FileResult, RpcError> {
    let afar = from_afar(core);
    let path = fsw::resolve_fs_path(&p.path, p.cwd.as_deref(), afar);
    let (resolved, bytes) = blocking(move || fsw::write_bytes(&path, &p.data, p.create_dirs, p.atomic, p.mode)).await?;
    Ok(FileResult { path: resolved, bytes })
}

pub(super) async fn fs_watch_next(core: Ctx<'_>, p: FsWatchParams) -> Result<FsWatchResult, RpcError> {
    let afar = from_afar(core);
    let path = fsw::resolve_fs_path(&p.path, p.cwd.as_deref(), afar);
    fsw::watch_next(&path, p.timeout_ms).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::NewAgent;
    use crate::api::CoreInfo;
    use crate::events::Filter;
    use crate::paths::Paths;
    use crate::terminals::NewTerminal;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn test_core(tag: &str) -> (std::path::PathBuf, Arc<Core>) {
        let root = crate::test_tmp().join(format!("h2fs-{}-{tag}", crate::platform::random_hex()));
        let paths = Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.join("state"),
            config: root.join("cfg").join("config.toml"),
        };
        paths.create_dirs().unwrap();
        let core = Core::start(paths, CoreInfo { id: "c1".into(), name: "box".into() }).unwrap();
        (root, core)
    }

    #[test]
    fn fs_params_defaults_fill_from_serde() {
        let p: FsListParams = serde_json::from_value(json!({"path": "/tmp"})).unwrap();
        assert_eq!(p.max_entries, None);
        assert!(p.include_hidden, "hidden default to included");
        let w: FsWriteBytesParams = serde_json::from_value(json!({"path": "/tmp/f", "data": ""})).unwrap();
        assert!(w.create_dirs && w.atomic);
        let r: FsReadBytesParams = serde_json::from_value(json!({"path": "/tmp/f"})).unwrap();
        assert_eq!(r.offset, None);
        let s: FsStatParams = serde_json::from_value(json!({"path": "~/x"})).unwrap();
        assert_eq!(s.cwd, None);
        let w: FsWatchParams = serde_json::from_value(json!({"path": "/tmp"})).unwrap();
        assert_eq!(w.timeout_ms, None);
    }

    #[test]
    fn moved_file_types_still_round_trip() {
        let at: FileAt = serde_json::from_value(json!({"path": "f.txt", "on": "devbox", "cwd": "/w"})).unwrap();
        assert_eq!(at.on.as_deref(), Some("devbox"));
        let e: Edit = serde_json::from_value(json!({"old": "a", "new": "b"})).unwrap();
        assert_eq!((e.old.as_str(), e.new.as_str()), ("a", "b"));
        let res = FileResult { path: "/f".into(), bytes: 1 };
        assert_eq!(serde_json::to_value(&res).unwrap(), json!({"path": "/f", "bytes": 1}));
        let rd: FileReadParams = serde_json::from_value(json!({"path": "f", "offset": 2})).unwrap();
        assert_eq!(rd.offset, Some(2));
    }

    #[tokio::test]
    async fn here_only_filters_mirrors_and_records_carry_session_metadata() {
        let (root, core) = test_core("enrich");
        {
            let mut st = core.lock();
            st.reg
                .create(
                    NewAgent {
                        argv: vec!["claude-agent-acp".into()],
                        agent: Some("claude".into()),
                        model: Some("claude-opus-4-6".into()),
                        cwd: "/work".into(),
                        keep: true,
                        ..Default::default()
                    },
                    10,
                )
                .unwrap();
            st.pty_reg
                .create(
                    NewTerminal {
                        argv: vec![
                            "codex".into(),
                            "--model".into(),
                            "gpt-5.4".into(),
                            "-c".into(),
                            "model_reasoning_effort=xhigh".into(),
                        ],
                        cwd: "/work/cli".into(),
                        cols: 120,
                        rows: 40,
                        keep: true,
                        ..Default::default()
                    },
                    100,
                )
                .unwrap();
            st.pty_reg
                .create(
                    NewTerminal {
                        argv: vec!["/bin/zsh".into(), "-l".into()],
                        cwd: "/work/shell".into(),
                        cols: 120,
                        rows: 40,
                        keep: true,
                        ..Default::default()
                    },
                    110,
                )
                .unwrap();
            // A mirrored remote agent record: visible unless the filter says here only.
            st.mirrors
                .entry("devbox".into())
                .or_default()
                .insert("devbox/a1".into(), json!({"address": "devbox/a1", "state": "live", "agent": "codex"}));
            st.terminal_mirrors
                .entry("devbox".into())
                .or_default()
                .insert("devbox/t1".into(), json!({"address": "devbox/t1", "state": "live"}));
        }
        let custom_agents = BTreeMap::new();
        let (agents, terminals) = {
            let st = core.lock();
            // First-party enrichment, as agent.list / terminal.list apply it.
            let agent = st.reg.agents.values().next().unwrap().clone();
            let mut agent_val = json!(crate::agents::Public(agent.clone()));
            crate::im::bridge::enrich_agent_public_json(&core, &st, &agent, &custom_agents, &mut agent_val);
            let term = st
                .pty_reg
                .terminals
                .values()
                .find(|t| t.argv.first().map(String::as_str) == Some("codex"))
                .unwrap()
                .clone();
            let mut term_val = json!(crate::terminals::Public(term.clone()));
            crate::im::bridge::enrich_terminal_public_json(&core, &st, &term, &custom_agents, &mut term_val);
            (agent_val, term_val)
        };
        assert_eq!(agents["agent_type"], json!("claude"));
        assert_eq!(agents["model"], json!("claude-opus-4-6"));
        if let Some(e) = agents.get("effort") {
            assert!(e.is_string(), "effort, when resolved, is a string: {agents}");
        }

        assert_eq!(terminals["agent_type"], json!("codex"));
        assert_eq!(terminals["model"], json!("gpt-5.4"));
        assert_eq!(terminals["effort"], json!("xhigh"));

        // A plain shell terminal gets no metadata: no disk scan, no invented fields.
        let shell = {
            let st = core.lock();
            st.pty_reg.terminals.values().find(|t| t.argv.first().map(String::as_str) == Some("/bin/zsh")).cloned()
        };
        if let Some(shell) = shell {
            let mut shell_val = json!(crate::terminals::Public(shell.clone()));
            {
                let st = core.lock();
                crate::im::bridge::enrich_terminal_public_json(&core, &st, &shell, &custom_agents, &mut shell_val);
            }
            assert!(shell_val.get("agent_type").is_none(), "{}", shell_val);
        }

        // here_only drops mirrored records from matching; without it they are in.
        let here = Filter { here_only: true, ..Filter::default() };
        let everywhere = Filter { here_only: false, ..Filter::default() };
        let (only_here, all) = {
            let st = core.lock();
            (core.matching(&st, &here), core.matching(&st, &everywhere))
        };
        assert!(!only_here.iter().any(|r| r["address"] == "devbox/a1"));
        assert!(all.iter().any(|r| r["address"] == "devbox/a1"));
        let (terms_here, terms_all) = {
            let st = core.lock();
            (core.matching_terminals(&st, &here), core.matching_terminals(&st, &everywhere))
        };
        assert!(!terms_here.iter().any(|r| r["address"] == "devbox/t1"));
        assert!(terms_all.iter().any(|r| r["address"] == "devbox/t1"));

        drop(core);
        std::fs::remove_dir_all(&root).ok();
    }
}
