use std::io::{IsTerminal, Read as _};
use std::path::PathBuf;

use clap::{Args, Subcommand};
use serde_json::{Value, json};

use crate::paths::Paths;
use crate::rpc::RpcError;

use super::Out;

#[derive(Args)]
pub struct CheckpointCli {
    #[command(subcommand)]
    pub sub: CheckpointSub,
}

#[derive(Subcommand)]
pub enum CheckpointSub {
    /// List hidden Git ref checkpoints and workspace isolation state.
    Ls {
        /// Agent (`a1`), terminal (`t1`), remote (`machine/t1`), or unique name.
        target: String,
    },
    /// Manually capture a checkpoint for an agent or terminal (defaults to current pane/agent).
    Snap {
        /// Agent (`a1`), terminal (`t1`), remote (`machine/t1`), or unique name.
        target: Option<String>,
        /// Optional bookmark label recorded alongside this checkpoint.
        #[arg(long)]
        label: Option<String>,
    },
    /// Show the pure authored diff between two checkpoints.
    Diff {
        /// Agent (`a1`), terminal (`t1`), remote (`machine/t1`), or unique name.
        target: String,
        /// Starting checkpoint turn (defaults to highest snapshot before `to`).
        #[arg(long)]
        from: Option<u64>,
        /// Ending checkpoint turn (defaults to latest checkpoint).
        #[arg(long)]
        to: Option<u64>,
    },
    /// Roll back session state (and optionally workspace files) to an earlier turn.
    Rollback {
        /// Agent (`a1`), terminal (`t1`), remote (`machine/t1`), or unique name.
        target: String,
        /// Target checkpoint turn (`0` = baseline before turn 1).
        #[arg(long)]
        to: u64,
        /// Rewind conversation memory only; keep current workspace files intact.
        #[arg(long = "no-files")]
        no_files: bool,
        /// Confirm destructive file restore on a main checkout or with co-located idle shells.
        #[arg(long)]
        confirm: bool,
    },
    /// Locate which checkpoint turn most likely introduced a bug or regression.
    Bisect {
        /// Agent (`a1`), terminal (`t1`), remote (`machine/t1`), or unique name.
        target: String,
        /// Symptom or regression query (e.g. "which turn broke auth tests?").
        #[arg(long)]
        query: String,
        /// Caller UI language (`zh` / `en`).
        #[arg(long)]
        lang: Option<String>,
    },
    /// Internal CLI hook bridge (`claude`, `codebuddy`, `codex-notify`, `agy`, `zcode`, `dsh`).
    #[command(hide = true)]
    Hook {
        #[arg(long)]
        source: String,
        #[arg(long)]
        phase: Option<String>,
        #[arg(long)]
        event: Option<String>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        extra: Vec<String>,
        // The worktree guard reads stdin before any IPC. Forward only event metadata.
        #[arg(skip)]
        guard_payload: Option<Value>,
    },
}

/// PreToolUse isolation runs before any Pair logic, including for external processes.
/// A denied tool never consumes a reminder. A main may claim it after local checks.
pub fn worktree_guard_hook(cli: &mut CheckpointCli) -> Option<(i32, Option<String>)> {
    let CheckpointSub::Hook { source, phase, event, extra, guard_payload } = &mut cli.sub else {
        return None;
    };
    let is_agy_pre_tool = source == "agy" && event.as_deref() == Some("PreToolUse");
    if phase.as_deref() != Some("guard") && !is_agy_pre_tool {
        return None;
    }
    let origin = std::env::var("H2_WORKTREE_ORIGIN").unwrap_or_default();
    let wt_path = std::env::var("H2_WORKTREE_PATH").unwrap_or_default();
    let payload = read_hook_payload(source, extra);
    if !origin.trim().is_empty()
        && !wt_path.trim().is_empty()
        && normalize_path(&origin) != normalize_path(&wt_path)
        && let Some(reason) = check_worktree_guard(&payload, origin.trim(), wt_path.trim())
    {
        if is_agy_pre_tool {
            return Some((0, Some(json!({ "decision": "deny", "reason": reason }).to_string())));
        }
        return Some((2, Some(reason)));
    }
    if crate::pair::is_pair_child_role(std::env::var("H2_PAIR_ROLE").ok().as_deref()) {
        return Some((0, Some("{}".into())));
    }
    if is_agy_pre_tool {
        let tool_name = payload
            .pointer("/toolCall/name")
            .or_else(|| payload.get("tool_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(tool_name) = tool_name else {
            return Some((0, Some("{}".into())));
        };
        let target_paths = crate::pair::guard::extract_target_paths(&payload);
        *guard_payload = Some(json!({
            "hookEventName": "PreToolUse",
            "tool_name": tool_name,
            "conversationId": payload.get("conversationId").and_then(Value::as_str),
            "cwd": payload.get("cwd").and_then(Value::as_str),
            "target_paths": target_paths,
        }));
        return None;
    }
    if payload.get("hook_event_name").and_then(Value::as_str).is_some_and(|s| s != "PreToolUse")
        || payload["tool_name"].as_str().is_none_or(|s| s.trim().is_empty())
    {
        return Some((0, Some("{}".into())));
    }
    let target_paths = crate::pair::guard::extract_target_paths(&payload);
    *guard_payload = Some(json!({
        "tool_name": payload["tool_name"],
        "session_id": payload["session_id"].as_str(),
        "cwd": payload.get("cwd").and_then(Value::as_str),
        "target_paths": target_paths,
    }));
    None
}

fn normalize_path(p: &str) -> String {
    let s = p.trim().replace('\\', "/");
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() && s.starts_with('/') { "/".to_string() } else { trimmed.to_string() }
}

fn eq_path_prefix(a: &str, b: &str) -> bool {
    if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
}

fn is_under_dir(path_norm: &str, dir_norm: &str) -> bool {
    if dir_norm.is_empty() {
        return false;
    }
    if path_norm.len() < dir_norm.len() || !path_norm.is_char_boundary(dir_norm.len()) {
        return false;
    }
    if !eq_path_prefix(&path_norm[..dir_norm.len()], dir_norm) {
        return false;
    }
    path_norm.len() == dir_norm.len() || path_norm.as_bytes()[dir_norm.len()] == b'/'
}

fn resolve_lexical(raw: &str, base_norm: &str) -> String {
    let s = raw.trim().replace('\\', "/");
    let is_win_abs =
        s.len() >= 3 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':' && s.as_bytes()[2] == b'/';
    let full = if s.starts_with('/') || is_win_abs || base_norm.is_empty() { s } else { format!("{base_norm}/{s}") };
    let (prefix, rest) = if full.len() >= 3
        && full.as_bytes()[0].is_ascii_alphabetic()
        && full.as_bytes()[1] == b':'
        && full.as_bytes()[2] == b'/'
    {
        (&full[..3], &full[3..])
    } else if let Some(stripped) = full.strip_prefix('/') {
        ("/", stripped)
    } else {
        ("", full.as_str())
    };
    let mut stack: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    format!("{prefix}{}", stack.join("/"))
}

fn path_hits_origin(raw: &str, origin_norm: &str, wt_norm: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let resolved = resolve_lexical(trimmed, wt_norm);
    if is_under_dir(&resolved, wt_norm) {
        return false;
    }
    is_under_dir(&resolved, origin_norm)
}

fn is_path_word_char(b: u8) -> bool {
    matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.')
}

fn command_hits_origin(cmd: &str, origin_norm: &str, wt_norm: &str) -> bool {
    if origin_norm.is_empty() {
        return false;
    }
    let cmd_norm = cmd.replace('\\', "/");
    let haystack = if cfg!(windows) { cmd_norm.to_ascii_lowercase() } else { cmd_norm };
    let needle = if cfg!(windows) { origin_norm.to_ascii_lowercase() } else { origin_norm.to_string() };
    let wt_needle = if cfg!(windows) { wt_norm.to_ascii_lowercase() } else { wt_norm.to_string() };
    let bytes = haystack.as_bytes();
    let nlen = needle.len();
    let mut i = 0usize;
    while i + nlen <= haystack.len() {
        if haystack.is_char_boundary(i) && haystack[i..].starts_with(&needle) {
            let left_ok = i == 0 || (!is_path_word_char(bytes[i - 1]) && bytes[i - 1] != b'/');
            let end = i + nlen;
            let right_ok = end == haystack.len() || !is_path_word_char(bytes[end]);
            if left_ok && right_ok {
                let inside_wt = !wt_needle.is_empty()
                    && haystack[i..].starts_with(&wt_needle)
                    && (i + wt_needle.len() == haystack.len() || !is_path_word_char(bytes[i + wt_needle.len()]));
                if !inside_wt {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

/// Checks a Claude Code `PreToolUse` hook JSON payload against `(origin, wt_path)`.
/// Returns `Some(reason)` if the tool call attempts to access `origin` outside `wt_path`.
pub fn check_worktree_guard(payload: &Value, origin: &str, wt_path: &str) -> Option<String> {
    let origin_norm = normalize_path(origin);
    let wt_norm = normalize_path(wt_path);
    if origin_norm.is_empty() || wt_norm.is_empty() || eq_path_prefix(&origin_norm, &wt_norm) {
        return None;
    }
    let input = payload.get("tool_input").or_else(|| payload.pointer("/toolCall/args"))?;
    let tool_name = payload
        .get("tool_name")
        .or_else(|| payload.pointer("/toolCall/name"))
        .and_then(Value::as_str)
        .unwrap_or("tool");

    let mut violation: Option<String> = None;
    for key in ["file_path", "Path", "notebook_path", "path", "target_file", "TargetFile", "directory", "cwd"] {
        if let Some(p) = input.get(key).and_then(Value::as_str)
            && path_hits_origin(p, &origin_norm, &wt_norm)
        {
            violation = Some(format!("{key}={p}"));
            break;
        }
    }
    if violation.is_none()
        && let Some(edits) = input.get("edits").and_then(Value::as_array)
    {
        for ed in edits {
            for key in ["file_path", "Path", "path"] {
                if let Some(p) = ed.get(key).and_then(Value::as_str)
                    && path_hits_origin(p, &origin_norm, &wt_norm)
                {
                    violation = Some(format!("edits.{key}={p}"));
                    break;
                }
            }
            if violation.is_some() {
                break;
            }
        }
    }
    if violation.is_none()
        && let Some(cmd) = input.get("command").or_else(|| input.get("CommandLine")).and_then(Value::as_str)
        && command_hits_origin(cmd, &origin_norm, &wt_norm)
    {
        violation = Some("command references parent workspace path".into());
    }

    violation.map(|detail| {
        format!(
            "BLOCKED by herdr2 worktree guard: `{tool_name}` targeted parent workspace `{origin}` ({detail}). \
             You are running in an isolated Git worktree `{wt_path}`. \
             Retry strictly inside `{wt_path}` and NEVER read, edit, or run commands in `{origin}`."
        )
    })
}

/// Returns `Some(json!({}))` immediately without touching IPC sockets when an external process outside `herdr2` runs `checkpoint hook`.
pub fn fast_noop_hook(cli: &CheckpointCli) -> Option<String> {
    if !matches!(cli.sub, CheckpointSub::Hook { .. }) {
        return None;
    }
    let has_tid = std::env::var("H2_TERMINAL_ID").ok().is_some_and(|s| !s.trim().is_empty());
    (!has_tid).then(|| "{}".to_string())
}

pub fn execute(paths: &Paths, cli: CheckpointCli) -> Result<Out, RpcError> {
    match cli.sub {
        CheckpointSub::Ls { target } => {
            let target = super::target(paths, Some(target), true)?;
            let r = super::call(paths, "checkpoint.list", json!({ "target": target }))?;
            let human = render_list(&r);
            Ok(Out { json: r, human })
        }
        CheckpointSub::Snap { target, label } => {
            let resolved = match target {
                Some(t) => Some(super::target(paths, Some(t), false)?),
                None => crate::client::terminal_id().or_else(crate::client::agent_id),
            };
            let r = super::call(paths, "checkpoint.capture", json!({ "target": resolved, "label": label }))?;
            let turn = r["checkpoint"]["turn"].as_u64().unwrap_or(0);
            let ref_name = r["checkpoint"]["ref_name"].as_str().unwrap_or_default();
            let tgt = r["target"].as_str().unwrap_or_default();
            Ok(Out { json: r.clone(), human: format!("captured {tgt} turn {turn} ({ref_name})") })
        }
        CheckpointSub::Diff { target, from, to } => {
            let target = super::target(paths, Some(target), true)?;
            let r = super::call(paths, "checkpoint.diff", json!({ "target": target, "from": from, "to": to }))?;
            let human = render_diff(&r);
            Ok(Out { json: r, human })
        }
        CheckpointSub::Rollback { target, to, no_files, confirm } => {
            let target = super::target(paths, Some(target), false)?;
            let r = super::call(
                paths,
                "checkpoint.rollback",
                json!({
                    "target": target,
                    "to": to,
                    "restore_files": !no_files,
                    "confirm": confirm,
                }),
            )?;
            let tgt = r["target"].as_str().unwrap_or_default();
            let files_msg =
                if r["restored_files"].as_bool() == Some(true) { "files + session" } else { "session only" };
            Ok(Out { json: r.clone(), human: format!("rolled back {tgt} to turn {to} ({files_msg})") })
        }
        CheckpointSub::Bisect { target, query, lang } => {
            let target = super::target(paths, Some(target), true)?;
            let r = super::call(
                paths,
                "checkpoint.bisect",
                json!({
                    "target": target,
                    "query": query,
                    "language": lang,
                }),
            )?;
            let suspect = r["suspectTurn"].as_u64().unwrap_or(0);
            let safe = r["recommendedRollbackTurn"].as_u64().unwrap_or(0);
            let conf = (r["confidence"].as_f64().unwrap_or(0.0) * 100.0).round() as u64;
            let reason = r["reason"].as_str().unwrap_or("");
            Ok(Out {
                json: r.clone(),
                human: format!("suspect T{suspect} ({conf}%) -> recommend rollback to T{safe}: {reason}"),
            })
        }
        CheckpointSub::Hook { source, phase, event, extra, guard_payload } => {
            let Some(terminal) = std::env::var("H2_TERMINAL_ID").ok().filter(|s| !s.trim().is_empty()) else {
                return Ok(Out { json: json!({}), human: "{}".into() });
            };
            let payload = guard_payload.unwrap_or_else(|| read_hook_payload(&source, &extra));
            let mut hook_paths = Paths {
                socket: paths.socket.clone(),
                holder_socket: paths.holder_socket.clone(),
                state: paths.state.clone(),
                config: paths.config.clone(),
            };
            if let Ok(sock) = std::env::var("H2_TERMINAL_SOCKET")
                && !sock.trim().is_empty()
            {
                let p = PathBuf::from(sock);
                hook_paths.holder_socket = p.with_extension("holder.sock");
                hook_paths.socket = p;
            }
            let launch_id =
                std::env::var(crate::sweep::VAR).ok().map(|v| crate::drove::crypto::sha256_hex(v.as_bytes()));
            let failed = || {
                if let Some(id) = &launch_id {
                    hook_paths.note_hook_failure(&terminal, id);
                }
            };
            let Some(stream) = crate::client::connect_existing(&hook_paths) else {
                failed();
                return Ok(Out { json: json!({}), human: "{}".into() });
            };
            let resp = crate::client::call(
                &stream,
                "checkpoint.hook",
                json!({
                    "terminal": terminal,
                    "launch_id": launch_id,
                    "source": source,
                    "phase": phase,
                    "event": event,
                    "payload": payload,
                }),
            )
            .unwrap_or_else(|_| {
                failed();
                json!({})
            });
            // `agy` reads `injectSteps` directly. Claude Code, Codex CLI, ZCode, and DeepSeek Harness (`dsh`)
            // read `{ "hookSpecificOutput": { ... } }` at the top level.
            let printed = if matches!(source.as_str(), "claude" | "codebuddy" | "codex" | "zcode" | "dsh") {
                resp.pointer("/injectSteps/0/hookSpecificOutput")
                    .cloned()
                    .map(|out| json!({ "hookSpecificOutput": out }))
                    .unwrap_or_else(|| json!({}))
            } else {
                resp
            };
            let serialized = printed.to_string();
            Ok(Out { json: printed, human: serialized })
        }
    }
}

fn read_hook_payload(source: &str, extra: &[String]) -> Value {
    if source == "codex-notify"
        && let Some(last) = extra.last()
        && let Ok(v) = serde_json::from_str::<Value>(last)
    {
        return v;
    }
    if std::io::stdin().is_terminal() {
        return json!({});
    }
    let mut buf = String::new();
    if std::io::stdin().read_to_string(&mut buf).is_ok()
        && let Ok(v) = serde_json::from_str::<Value>(buf.trim())
    {
        return v;
    }
    json!({})
}

fn render_list(r: &Value) -> String {
    let target = r["target"].as_str().unwrap_or("");
    let has_repo = r.get("repo_root").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    let iso = if has_repo { r["isolation"]["level"].as_str().unwrap_or("unknown") } else { "non_git" };
    let mut lines = vec![format!("{target}  isolation={iso}")];
    if let Some(ckpts) = r["checkpoints"].as_array() {
        if ckpts.is_empty() {
            if !has_repo {
                if let Some(cwd) = r.get("cwd").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    lines.push(format!(
                        "  (no checkpoints — `{cwd}` is not a Git repository; run `git init` to enable snapshots)"
                    ));
                } else {
                    lines.push(
                        "  (no checkpoints — workspace is not a Git repository; run `git init` to enable snapshots)"
                            .into(),
                    );
                }
            } else {
                lines.push("  (no checkpoints)".into());
            }
        } else {
            for c in ckpts {
                let turn = c["turn"].as_u64().unwrap_or(0);
                let files = c["files"].as_array().map_or(0, Vec::len);
                let add: u64 = c["files"].as_array().map_or(0, |a| a.iter().filter_map(|f| f["added"].as_u64()).sum());
                let del: u64 =
                    c["files"].as_array().map_or(0, |a| a.iter().filter_map(|f| f["deleted"].as_u64()).sum());
                let summary = c["label"].as_str().or_else(|| c["prompt"].as_str()).unwrap_or(if turn == 0 {
                    "baseline"
                } else {
                    ""
                });
                let short: String = summary.chars().take(60).collect();
                lines.push(format!("  turn {turn:<3}  {files} file(s) (+{add} -{del})  {short}"));
            }
        }
    }
    lines.join("\n")
}

fn render_diff(r: &Value) -> String {
    let from = r["from_turn"].as_u64().unwrap_or(0);
    let to = r["to_turn"].as_u64().unwrap_or(0);
    let files = r["files"].as_array().map_or(0, Vec::len);
    let patch = r["patch"].as_str().unwrap_or("");
    let mut out = format!("=== turn {from} -> {to} ({files} file(s)) ===\n{patch}");
    if r["truncated"].as_bool() == Some(true) {
        out.push_str("\n... [diff truncated at 512 KiB]");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_guard_blocks_parent_workspace_and_allows_worktree() {
        let origin = "/home/user/temp/test";
        let wt = "/home/user/.local/state/herdr2/default/worktrees/forks/test-fk1";

        // Direct Write/Edit/Read/Glob into parent workspace -> BLOCKED
        for (tool, key, path) in [
            ("Write", "file_path", "/home/user/temp/test/calc.py"),
            ("Edit", "file_path", "/home/user/temp/test/calc.py"),
            ("Read", "file_path", "/home/user/temp/test/calc.py"),
            ("Glob", "path", "/home/user/temp/test"),
            ("NotebookEdit", "notebook_path", "/home/user/temp/test/nb.ipynb"),
            ("Edit", "file_path", "../../../../../../../temp/test/calc.py"),
        ] {
            let payload = json!({ "tool_name": tool, "tool_input": { key: path } });
            assert!(check_worktree_guard(&payload, origin, wt).is_some(), "expected block for {tool} {key}={path}");
        }

        // Bash referencing parent workspace -> BLOCKED
        for cmd in [
            "cd /home/user/temp/test && python3 calc.py",
            "python3 /home/user/temp/test/calc.py",
            "git -C /home/user/temp/test status",
        ] {
            let payload = json!({ "tool_name": "Bash", "tool_input": { "command": cmd } });
            assert!(check_worktree_guard(&payload, origin, wt).is_some(), "expected block for bash: {cmd}");
        }

        // Allowed: inside worktree, staged handoff.md, relative inside worktree, sibling dir
        for (tool, input) in [
            ("Edit", json!({ "file_path": format!("{wt}/calc.py") })),
            ("Write", json!({ "file_path": "calc.py" })),
            ("Read", json!({ "file_path": "/home/user/.local/state/herdr2/default/files/t3s/handoff.md" })),
            ("Edit", json!({ "file_path": "/home/user/temp/test-other/calc.py" })),
            ("Bash", json!({ "command": "python3 calc.py && git status" })),
            ("Bash", json!({ "command": format!("cd {wt} && python3 calc.py") })),
            ("Bash", json!({ "command": "ls /home/user/temp/test-other" })),
        ] {
            let payload = json!({ "tool_name": tool, "tool_input": input });
            assert!(check_worktree_guard(&payload, origin, wt).is_none(), "expected allow for {tool} {input}");
        }

        // Nested worktree inside origin: worktree allowed, parent outside worktree blocked
        let nested_wt = "/home/user/temp/test/.wt/fk1";
        assert!(
            check_worktree_guard(
                &json!({ "tool_name": "Edit", "tool_input": { "file_path": "/home/user/temp/test/.wt/fk1/calc.py" } }),
                origin,
                nested_wt
            )
            .is_none()
        );
        assert!(
            check_worktree_guard(
                &json!({ "tool_name": "Bash", "tool_input": { "command": "cd /home/user/temp/test/.wt/fk1 && ls" } }),
                origin,
                nested_wt
            )
            .is_none()
        );
        assert!(
            check_worktree_guard(
                &json!({ "tool_name": "Edit", "tool_input": { "file_path": "/home/user/temp/test/calc.py" } }),
                origin,
                nested_wt
            )
            .is_some()
        );
    }

    #[test]
    fn render_list_explains_non_git_workspace_clearly() {
        let non_git = json!({
            "target": "t9",
            "cwd": "/home/user/temp",
            "cli_kind": "claude",
            "checkpoints": []
        });
        let rendered = render_list(&non_git);
        assert!(rendered.contains("isolation=non_git"), "{rendered}");
        assert!(rendered.contains("/home/user/temp"), "{rendered}");
        assert!(rendered.contains("not a Git repository"), "{rendered}");
    }
}
