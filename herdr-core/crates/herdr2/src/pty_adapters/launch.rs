#[allow(unused_imports)]
use super::*;

pub(crate) fn h2_exe_string() -> String {
    crate::client::exe_path().map(|p| p.display().to_string()).unwrap_or_else(|| "h2".into())
}

/// Ensures global `~/.gemini/config/plugins/herdr2-checkpoints/{plugin.json,hooks.json}` exists for `agy`.
///
/// Outside `herdr2`-managed panes (`H2_TERMINAL_ID` unset), `h2 checkpoint hook` immediately outputs `{}`
/// in <1ms without connecting to the daemon, leaving standalone `agy` sessions completely unaffected.
/// Under unit tests (`cfg(test)`), never clobbers the developer's real `$HOME` plugin config; tests
/// that verify plugin generation call [`ensure_agy_plugin_at`] with a scratch directory.
pub fn ensure_agy_plugin_installed(h2_exe: &str) -> Result<PathBuf, String> {
    if cfg!(test) {
        return Ok(PathBuf::new());
    }
    let effective_exe = if (h2_exe.contains('/') || h2_exe.contains('\\')) && !Path::new(h2_exe).is_file() {
        let live = h2_exe_string();
        if (live.contains('/') || live.contains('\\')) && !Path::new(&live).is_file() {
            return Err(format!("refusing to write agy hooks plugin with nonexistent h2 path {h2_exe:?}"));
        }
        live
    } else {
        h2_exe.to_string()
    };
    let Some(home) = user_home_dir() else {
        return Err("cannot resolve user home directory for agy plugin".into());
    };
    ensure_agy_plugin_at(&home, &effective_exe)
}

pub fn ensure_agy_plugin_at(home: &Path, h2_exe: &str) -> Result<PathBuf, String> {
    let dir = home.join(".gemini/config/plugins/herdr2-checkpoints");
    std::fs::create_dir_all(&dir).map_err(|e| format!("failed creating {}: {e}", dir.display()))?;

    let plugin_json = serde_json::to_vec_pretty(&json!({
        "name": "herdr2-checkpoints",
        "description": "Herdr2 per-turn checkpoint capture and rollback context handoff"
    }))
    .map_err(|e| e.to_string())?;
    crate::paths::write_atomic(&dir.join("plugin.json"), &plugin_json).map_err(|e| e.to_string())?;

    let quoted = shell_quote(h2_exe);
    let hooks_json = serde_json::to_vec_pretty(&json!({
        "herdr2-checkpoints": {
            "SessionStart": [{
                "type": "command",
                "command": format!("{quoted} checkpoint hook --source agy --event SessionStart"),
                "timeout": 10
            }],
            "PreInvocation": [{
                "type": "command",
                "command": format!("{quoted} checkpoint hook --source agy --event PreInvocation"),
                "timeout": 10
            }],
            "PreToolUse": [{
                "matcher": "edit_file|write_file|replace_file_content|multi_replace_file_content|read_file|view_file|view_file_outline|view_code_item|grep_search|find_by_name|list_dir",
                "hooks": [{
                    "type": "command",
                    "command": format!("{quoted} checkpoint hook --source agy --event PreToolUse"),
                    "timeout": 10
                }]
            }],
            "Stop": [{
                "type": "command",
                "command": format!("{quoted} checkpoint hook --source agy --event Stop"),
                "timeout": 15
            }]
        }
    }))
    .map_err(|e| e.to_string())?;
    crate::paths::write_atomic(&dir.join("hooks.json"), &hooks_json).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn ensure_claude_style_hooks_file(
    hooks_dir: &Path,
    filename: &str,
    source: &str,
    h2_exe: &str,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(hooks_dir).map_err(|e| format!("failed creating {}: {e}", hooks_dir.display()))?;
    let path = hooks_dir.join(filename);
    let quoted = shell_quote(h2_exe);
    let payload = serde_json::to_vec_pretty(&json!({
        "hooks": {
            "SessionStart": [{
                "hooks": [{
                    "type": "command",
                    "command": format!("{quoted} checkpoint hook --source {source} --phase session-start")
                }]
            }],
            "PreToolUse": [{
                "matcher": "Read|Edit|Write|MultiEdit|NotebookEdit|Bash|Glob|Grep",
                "hooks": [{
                    "type": "command",
                    "command": format!("{quoted} checkpoint hook --source {source} --phase guard")
                }]
            }],
            "UserPromptSubmit": [{
                "hooks": [{
                    "type": "command",
                    "command": format!("{quoted} checkpoint hook --source {source} --phase pre")
                }]
            }],
            "Stop": [{
                "hooks": [{
                    "type": "command",
                    "command": format!("{quoted} checkpoint hook --source {source} --phase post")
                }]
            }]
        }
    }))
    .map_err(|e| e.to_string())?;
    crate::paths::write_atomic(&path, &payload).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Ensures `<hooks_dir>/claude-hooks.json` exists with `SessionStart`, `PreToolUse`, `UserPromptSubmit`, and `Stop` handlers.
pub fn ensure_claude_hooks_file(hooks_dir: &Path, h2_exe: &str) -> Result<PathBuf, String> {
    ensure_claude_style_hooks_file(hooks_dir, "claude-hooks.json", "claude", h2_exe)
}

/// Ensures `<hooks_dir>/codebuddy-hooks.json` exists with `SessionStart`, `PreToolUse`, `UserPromptSubmit`, and `Stop` handlers.
pub fn ensure_codebuddy_hooks_file(hooks_dir: &Path, h2_exe: &str) -> Result<PathBuf, String> {
    ensure_claude_style_hooks_file(hooks_dir, "codebuddy-hooks.json", "codebuddy", h2_exe)
}

/// Ensures `<hooks_dir>/dsh-herdr2-pair.mjs` and `<hooks_dir>/dsh-herdr2.patch.yml` exist so
/// DeepSeek Harness (`dsh-tui` / `dst` / `dsh`) receives invisible per-turn Pair Mode context
/// via its native `systemPrompt.context` -> `RuntimeContext` `<system-reminder>` pipeline.
pub fn ensure_dsh_hooks_files(hooks_dir: &Path, h2_exe: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(hooks_dir).map_err(|e| format!("failed creating {}: {e}", hooks_dir.display()))?;
    let mjs_path = hooks_dir.join("dsh-herdr2-pair.mjs");
    let patch_path = hooks_dir.join("dsh-herdr2.patch.yml");
    let mjs_src = r#"import { spawnSync } from "node:child_process";

export const name = "herdr2-pair";
export const inject = ["systemPrompt"];

export function apply(ctx, config) {
  const h2Exe = config?.h2Exe || "h2";
  const lastByTurn = new Map();

  ctx.systemPrompt.context({
    name: "herdr2:pair",
    order: 125,
    interpolate: false,
    text: (c) => {
      const tid = process.env.H2_TERMINAL_ID;
      if (!tid || !c?.agent) return "";
      const sid = String(c.agent?.session?.id ?? "");
      const turn = Number(c.agent?.phase?.turn ?? 0);
      const cacheKey = `${sid}:${turn}`;
      if (turn > 0 && lastByTurn.has(cacheKey)) {
        return lastByTurn.get(cacheKey);
      }
      try {
        const payload = JSON.stringify({ session_id: sid, turn });
        const res = spawnSync(
          h2Exe,
          ["checkpoint", "hook", "--source", "dsh", "--phase", "pre"],
          { input: payload, encoding: "utf8", timeout: 3000, windowsHide: true },
        );
        if (res.status !== 0 || !res.stdout) return "";
        const parsed = JSON.parse(res.stdout);
        const raw = String(parsed?.hookSpecificOutput?.additionalContext ?? "").trim();
        const text = raw && turn > 0 ? `${raw}\n<!-- turn:${turn} -->` : raw;
        if (turn > 0) {
          lastByTurn.clear();
          lastByTurn.set(cacheKey, text);
        }
        return text;
      } catch {
        return "";
      }
    },
  });
}
"#;
    crate::paths::write_atomic(&mjs_path, mjs_src.as_bytes()).map_err(|e| e.to_string())?;
    let mjs_norm = mjs_path.to_string_lossy().replace('\\', "/");
    let mjs_json = serde_json::to_string(&mjs_norm).map_err(|e| e.to_string())?;
    let exe_json = serde_json::to_string(h2_exe).map_err(|e| e.to_string())?;
    let patch_yml =
        format!("- insert:\n    - id: herdr2-pair\n      name: {mjs_json}\n      config:\n        h2Exe: {exe_json}\n");
    crate::paths::write_atomic(&patch_path, patch_yml.as_bytes()).map_err(|e| e.to_string())?;
    Ok(patch_path)
}

/// Normalizes a Windows executable path for Codex's TOML `-c notify=[...]` override.
/// Forward slashes avoid `\\` escaping inside quoted strings, which MSYS2/Git Bash collapses
/// into single backslashes (invalid TOML escapes) when parsing Windows command lines.
pub(super) fn normalize_codex_notify_exe(h2_exe: &str) -> String {
    let trimmed = if let Some(rest) = h2_exe.strip_prefix(r"\\?\UNC\") {
        return format!("//{}", rest.replace('\\', "/"));
    } else if let Some(rest) = h2_exe.strip_prefix(r"\\?\") {
        rest
    } else {
        h2_exe
    };
    let looks_windows_path = cfg!(windows)
        || (trimmed.len() >= 3
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
            && trimmed.as_bytes()[2] == b'\\')
        || trimmed.starts_with(r"\\");
    if looks_windows_path { trimmed.replace('\\', "/") } else { trimmed.to_string() }
}

/// Formats Codex's `-c notify=[...]` TOML array override.
/// Uses single-quoted TOML literal strings when safe (no `'`) so Windows PowerShell 5.1's
/// native-command double-quote stripping and `cmd.exe` batch shims cannot corrupt the array,
/// falling back to JSON double-quoted strings otherwise.
pub(super) fn codex_notify_override(h2_exe: &str) -> String {
    let exe = normalize_codex_notify_exe(h2_exe);
    let parts = [exe.as_str(), "checkpoint", "hook", "--source", "codex-notify"];
    if parts.iter().all(|p| !p.contains(['\'', '\r', '\n'])) {
        let items = parts.iter().map(|p| format!("'{p}'")).collect::<Vec<_>>().join(",");
        format!("notify=[{items}]")
    } else {
        let arr = serde_json::to_string(&parts).unwrap_or_default();
        format!("notify={arr}")
    }
}

/// Formats Codex's `-c hooks.{event}=[...]` SessionFlags TOML override for a Herdr2 checkpoint
/// hook without mutating `~/.codex/hooks.json` or user configuration.
pub(super) fn codex_command_hook_override(h2_exe: &str, event: &str, phase: &str) -> Option<String> {
    let exe = normalize_codex_notify_exe(h2_exe);
    if exe.contains(['\r', '\n']) {
        return None;
    }
    let quoted_exe =
        if exe.chars().any(char::is_whitespace) { format!("\"{}\"", exe.replace('"', "\\\"")) } else { exe };
    let cmd = format!("{quoted_exe} checkpoint hook --source codex --phase {phase}");
    if !cmd.contains('\'') {
        Some(format!("hooks.{event}=[{{hooks=[{{type='command',command='{cmd}'}}]}}]"))
    } else {
        let escaped = serde_json::to_string(&cmd).ok()?;
        Some(format!("hooks.{event}=[{{hooks=[{{type=\"command\",command={escaped}}}]}}]"))
    }
}

/// Formats Codex's `-c hooks.UserPromptSubmit=[...]` SessionFlags TOML override so Herdr2 can
/// inject invisible per-turn `additionalContext` (Pair Mode anchors, etc.) without mutating `~/.codex/hooks.json`.
pub(super) fn codex_user_prompt_hook_override(h2_exe: &str) -> Option<String> {
    codex_command_hook_override(h2_exe, "UserPromptSubmit", "pre")
}

/// Formats Codex's `-c hooks.PostCompact=[...]` SessionFlags TOML override so the next user
/// prompt after manual or automatic compaction can re-inject the full Pair protocol once.
pub(super) fn codex_post_compact_hook_override(h2_exe: &str) -> Option<String> {
    codex_command_hook_override(h2_exe, "PostCompact", "postcompact")
}

/// Formats Codex's `-c hooks.PostToolUse=[...]` SessionFlags TOML override so a binding created
/// mid-turn can inject its automatic notice as `hookSpecificOutput.additionalContext` without
/// typing into the PTY or inferring CLI state.
pub(super) fn codex_post_tool_use_hook_override(h2_exe: &str) -> Option<String> {
    codex_command_hook_override(h2_exe, "PostToolUse", "posttool")
}

/// Result of launch-time CLI instrumentation for a PTY terminal.
#[derive(Clone, Debug)]
pub struct PreparedPtyLaunch {
    pub kind: PtyCliKind,
    pub session_id: Option<String>,
}

fn option_prefix(argv: &[String]) -> &[String] {
    let end = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
    &argv[..end]
}

fn insert_cli_args(cli_argv: &mut Vec<String>, args: Vec<String>) {
    if args.is_empty() {
        return;
    }
    let at = cli_argv.iter().position(|a| a == "--").unwrap_or(cli_argv.len());
    cli_argv.splice(at..at, args);
}

pub(super) fn codex_is_interactive(cli_argv: &[String]) -> bool {
    const NON_INTERACTIVE: &[&str] = &[
        "login",
        "logout",
        "mcp",
        "plugin",
        "exec",
        "e",
        "review",
        "app-server",
        "remote-control",
        "completion",
        "update",
        "doctor",
        "sandbox",
        "debug",
        "agents",
        "queue",
        "archive",
        "delete",
        "migrate-rollouts",
        "migrate-nfs-db",
        "unarchive",
        "exec-server",
        "features",
        "help",
    ];
    if option_prefix(cli_argv).iter().skip(1).any(|a| matches!(a.as_str(), "--help" | "-h" | "--version" | "-V")) {
        return false;
    }
    let mut skip_value = false;
    for arg in cli_argv.iter().skip(1) {
        if skip_value {
            skip_value = false;
            continue;
        }
        if arg == "--" {
            return true;
        }
        if crate::pty_transcript::CODEX_RESUME_VALUE_FLAGS.contains(&arg.as_str()) {
            skip_value = true;
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        return matches!(arg.as_str(), "resume" | "fork") || !NON_INTERACTIVE.contains(&arg.as_str());
    }
    true
}

fn instrument_cli_argv(
    core: &Core,
    kind: PtyCliKind,
    h2_exe: &str,
    cli_argv: &mut Vec<String>,
) -> (Option<String>, bool) {
    let mut session_id = extract_flag_value(option_prefix(cli_argv), &["--session-id", "--resume", "-r"]);
    let mut mutated = false;
    match kind {
        PtyCliKind::Claude | PtyCliKind::Codebuddy => {
            let hooks_res = if kind == PtyCliKind::Codebuddy {
                ensure_codebuddy_hooks_file(&core.hooks_dir(), h2_exe)
            } else {
                ensure_claude_hooks_file(&core.hooks_dir(), h2_exe)
            };
            if let Ok(settings_path) = hooks_res {
                let opts = option_prefix(cli_argv);
                let has_settings = opts.iter().any(|a| a == "--settings" || a.starts_with("--settings="));
                if !has_settings {
                    insert_cli_args(cli_argv, vec!["--settings".into(), settings_path.to_string_lossy().to_string()]);
                    mutated = true;
                }
            }
            let has_session_flag = option_prefix(cli_argv).iter().any(|a| {
                a == "--session-id"
                    || a.starts_with("--session-id=")
                    || a == "--resume"
                    || a.starts_with("--resume=")
                    || a == "-r"
                    || a == "--continue"
                    || a == "-c"
            });
            if !has_session_flag {
                let sid = random_uuid_v4();
                insert_cli_args(cli_argv, vec!["--session-id".into(), sid.clone()]);
                session_id = Some(sid);
                mutated = true;
            }
        }
        PtyCliKind::Codex => {
            if session_id.is_none() {
                session_id = extract_codex_resume_id(option_prefix(cli_argv));
            }
            if !codex_is_interactive(cli_argv) {
                return (session_id, false);
            }
            let opts = option_prefix(cli_argv);
            let has_notify = opts.windows(2).any(|w| w[0] == "-c" && w[1].starts_with("notify="))
                || opts.iter().any(|a| a.starts_with("-cnotify=") || a.contains("notify=["));
            let has_prompt_hook = opts.iter().any(|a| a.contains("hooks.UserPromptSubmit"));
            let has_post_compact_hook = opts.iter().any(|a| a.contains("hooks.PostCompact"));
            let has_post_tool_use_hook = opts.iter().any(|a| a.contains("hooks.PostToolUse"));
            let has_no_daemon = opts.iter().any(|a| a == "--no-daemon");
            let mut additions = Vec::new();
            if !has_no_daemon {
                additions.push("--no-daemon".to_string());
            }
            if !has_notify {
                additions.push("-c".into());
                additions.push(codex_notify_override(h2_exe));
            }
            if !has_prompt_hook && let Some(hook_override) = codex_user_prompt_hook_override(h2_exe) {
                additions.push("-c".into());
                additions.push(hook_override);
            }
            if !has_post_compact_hook && let Some(hook_override) = codex_post_compact_hook_override(h2_exe) {
                additions.push("-c".into());
                additions.push(hook_override);
            }
            if !has_post_tool_use_hook && let Some(hook_override) = codex_post_tool_use_hook_override(h2_exe) {
                additions.push("-c".into());
                additions.push(hook_override);
            }
            if !additions.is_empty() {
                insert_cli_args(cli_argv, additions);
                mutated = true;
            }
        }
        PtyCliKind::Agy => {
            let _ = ensure_agy_plugin_installed(h2_exe);
            if session_id.is_none() {
                session_id = extract_flag_value(option_prefix(cli_argv), &["--conversation", "--resume", "-r"]);
            }
        }
        // ZCode has no flags for hooks or a session of its own choosing: its hooks live in
        // one runtime config (registered here, see `zcode`), and it names its session itself.
        PtyCliKind::Zcode => register_zcode_hooks(h2_exe),
        PtyCliKind::Dsh => {
            if session_id.is_none() {
                session_id = extract_flag_value(option_prefix(cli_argv), &["--resume"]);
            }
            let already_patched = cli_argv.iter().any(|a| a.contains("dsh-herdr2.patch.yml"));
            if !already_patched
                && let Ok(patch_path) = ensure_dsh_hooks_files(&core.hooks_dir(), h2_exe)
                && let Some(insert_at) = dsh_patch_insert_index(cli_argv, 0)
            {
                let patch_str = patch_path.to_string_lossy().to_string();
                cli_argv.splice(insert_at..insert_at, ["--patch".to_string(), patch_str]);
                mutated = true;
            }
        }
        PtyCliKind::Generic => {}
    }
    (session_id, mutated)
}

/// Injects zero-pollution hooks/session IDs into `argv` before spawning inside `holder`.
pub fn prepare_pty_launch(
    core: &Core,
    _id: u32,
    argv: &mut Vec<String>,
    _env: &mut BTreeMap<String, String>,
) -> PreparedPtyLaunch {
    let kind = PtyCliKind::detect(argv);
    let h2_exe = h2_exe_string();
    if let Some(cmd_idx) = pty_command_offset(argv)
        && PtyCliKind::detect_cmd_token(&argv[cmd_idx]) == kind
    {
        let mut cli_argv = argv.split_off(cmd_idx);
        let (session_id, _) = instrument_cli_argv(core, kind, &h2_exe, &mut cli_argv);
        argv.extend(cli_argv);
        return PreparedPtyLaunch { kind, session_id };
    }
    if let Some((_, mut cli_argv)) = extract_powershell_cli_argv(argv)
        && cli_argv.first().is_some_and(|first| PtyCliKind::detect_cmd_token(first) == kind)
    {
        let (session_id, mutated) = instrument_cli_argv(core, kind, &h2_exe, &mut cli_argv);
        if mutated && let Some(pos) = powershell_command_arg_index(argv) {
            let rendered = format!("& {}", cli_argv.iter().map(|a| powershell_quote(a)).collect::<Vec<_>>().join(" "));
            argv[pos + 1] = rendered;
        }
        return PreparedPtyLaunch { kind, session_id };
    }
    if let Some((_, mut cli_argv)) = extract_cmd_cli_argv(argv)
        && cli_argv.first().is_some_and(|first| PtyCliKind::detect_cmd_token(first) == kind)
    {
        let (session_id, mutated) = instrument_cli_argv(core, kind, &h2_exe, &mut cli_argv);
        if mutated && let Some(pos) = cmd_command_arg_index(argv) {
            let rendered = format_cmd_wrapper_command(&cli_argv);
            argv.truncate(pos + 1);
            argv.push(rendered);
        }
        return PreparedPtyLaunch { kind, session_id };
    }
    match kind {
        PtyCliKind::Agy => {
            let _ = ensure_agy_plugin_installed(&h2_exe);
        }
        PtyCliKind::Zcode => register_zcode_hooks(&h2_exe),
        _ => {}
    }
    let session_id = pty_command_offset(argv)
        .map(|cmd_idx| extract_flag_value(&argv[cmd_idx..], &["--session-id", "--resume", "-r"]))
        .unwrap_or(None);
    PreparedPtyLaunch { kind, session_id }
}

/// Computes the `argv` index where `--patch <file>` should be spliced for `dsh-tui` / `dst` / `dsh`,
/// or `None` if `argv` invokes a non-interactive management subcommand (`doctor`, `update`, `plugin`, etc.).
pub(super) fn dsh_patch_insert_index(argv: &[String], cmd_idx: usize) -> Option<usize> {
    let stem = exe_stem(argv.get(cmd_idx)?);
    let next = argv.get(cmd_idx + 1).map(String::as_str);
    if matches!(stem.as_str(), "dsh-tui" | "dst") {
        if matches!(
            next,
            Some(
                "run"
                    | "-p"
                    | "cli"
                    | "dsh"
                    | "plugin"
                    | "update"
                    | "migrate"
                    | "doctor"
                    | "safe"
                    | "version"
                    | "help"
                    | "-V"
                    | "--version"
                    | "--help"
                    | "-h"
                    | "--dump-config"
                    | "--dump-default-config"
                    | "--dump-config-schema"
            )
        ) {
            return None;
        }
        return Some(cmd_idx + 1);
    }
    if stem == "dsh" {
        match next {
            Some(
                "plugin"
                | "headless"
                | "-V"
                | "--version"
                | "--help"
                | "-h"
                | "--dump-config"
                | "--dump-default-config"
                | "--dump-config-schema",
            ) => {
                return None;
            }
            Some("--profile") if argv.get(cmd_idx + 2).is_some() => return Some(cmd_idx + 3),
            Some(p) if !p.starts_with('-') => return Some(cmd_idx + 2),
            _ => return Some(cmd_idx + 1),
        }
    }
    None
}

/// Makes sure ZCode's runtime config has Herdr2's hooks; a failure keeps `zcode` usable
/// (recognized, with status), only without checkpoints, and is said in the core log.
pub(super) fn register_zcode_hooks(h2_exe: &str) {
    let registered = user_home_dir()
        .ok_or_else(|| "cannot resolve the user's home folder".to_string())
        .and_then(|home| crate::zcode::ensure_hooks_registered(&home, h2_exe));
    if let Err(e) = registered {
        eprintln!("core: zcode hooks not registered: {e}");
    }
}

pub(super) fn extract_flag_value(argv: &[String], flags: &[&str]) -> Option<String> {
    for (idx, arg) in argv.iter().enumerate() {
        for flag in flags {
            if arg == flag {
                return argv.get(idx + 1).cloned();
            }
            if let Some(rest) = arg.strip_prefix(&format!("{flag}=")) {
                return Some(rest.to_string());
            }
        }
    }
    None
}

pub(super) fn extract_codex_resume_id(argv: &[String]) -> Option<String> {
    crate::pty_transcript::parse_codex_resume_id(argv)
}

/// Bound the metadata read even for a large rollout. An arbitrary filename is
/// not sufficient evidence to contradict an explicit session ID.
pub(super) fn codex_transcript_id(path: &Path) -> Option<String> {
    use std::io::{BufRead, BufReader, Read};
    let file = std::fs::File::open(path).ok()?;
    for line in BufReader::new(file.take(256 * 1024)).lines().take(12).map_while(Result::ok) {
        if let Ok(v) = serde_json::from_str::<Value>(line.trim())
            && v.get("type").and_then(Value::as_str) == Some("session_meta")
            && let Some(sid) = v.pointer("/payload/id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
        {
            return Some(sid.to_owned());
        }
    }
    None
}

/// Extracts a stable CLI session ID from a discovered transcript file path.
pub(crate) fn session_id_from_transcript(cli_kind: &str, path: &Path) -> Option<String> {
    match cli_kind {
        "claude" => {
            let stem = path.file_stem()?.to_string_lossy().trim().to_string();
            (!stem.is_empty()).then_some(stem)
        }
        "codex" => {
            if let Some(id) = codex_transcript_id(path) {
                return Some(id);
            }
            let stem = path.file_stem()?.to_string_lossy();
            if stem.len() >= 36 {
                let tail = &stem[stem.len() - 36..];
                if tail.chars().filter(|&c| c == '-').count() == 4 {
                    return Some(tail.to_string());
                }
            }
            (!stem.is_empty()).then(|| stem.to_string())
        }
        "agy" => {
            if let Some(cid) = crate::pty_transcript::agy_cid_from_path(path) {
                return Some(cid);
            }
            let stem = path.file_stem()?.to_string_lossy().trim().to_string();
            crate::pty_transcript::is_valid_agy_cid(&stem).then_some(stem)
        }
        _ => None,
    }
}

/// Returns the active command argv if the terminal is currently running a resumed CLI
/// (`-c`, `--continue`, `-r`, `--resume`, `codex resume`).
///
/// When OS foreground tracking knows the live foreground process (`t.foreground`), that process is
/// authoritative: we never fall back to a historical `t.argv` (e.g. a post-rollback login-shell
/// wrapper containing `--resume <old-sid>` after the CLI has exited back to `zsh -li` or been
/// replaced by a fresh non-resumed `claude`).
pub(crate) fn terminal_active_resume_argv(t: &crate::terminals::Terminal) -> Option<&[String]> {
    if let Some(ref fg) = t.foreground
        && !fg.argv.is_empty()
    {
        if crate::foreground::is_shell_root(fg) {
            return None;
        }
        return crate::pty_transcript::argv_has_resume(&fg.argv).then_some(fg.argv.as_slice());
    }
    crate::pty_transcript::argv_has_resume(&t.argv).then_some(t.argv.as_slice())
}

/// Returns true when a terminal running a resumed CLI (`-c`, `--continue`, `--resume`, `codex resume`)
/// should attempt to re-attach archived session checkpoints.
pub(crate) fn needs_resumed_reattach(tc: &crate::checkpoint::TargetCheckpoints, fg_pid: Option<u32>) -> bool {
    let only_anonymous_baseline = tc.cli_session_id.is_none() && tc.checkpoints.iter().all(|c| c.turn == 0);
    if tc.checkpoints.is_empty() || only_anonymous_baseline {
        return true;
    }
    fg_pid.is_some() && tc.cli_fg_pid != fg_pid
}

/// Re-attaches archived checkpoints when a user resumes a previous CLI conversation
/// (e.g. `claude --dangerously-skip-permissions -c`, `claude --resume <id>`, `codex resume`).
pub async fn reattach_resumed_cli_checkpoints(core: &Arc<Core>, id: u32) -> bool {
    let (addr, cwd, fg_pid, cli_kind, argv, only_anonymous_or_empty, current_sid, excluded) = {
        let mut st = core.lock();
        if st.pty_respawning.contains(&id) {
            return false;
        }
        let Some(t) = st.pty_reg.terminals.get(&id).cloned() else {
            return false;
        };
        if !t.is_live() {
            return false;
        }
        let Some(active_argv) = terminal_active_resume_argv(&t).map(<[String]>::to_vec) else {
            return false;
        };
        let cli_kind = detect_terminal_cli_kind(&t, None);
        if cli_kind == PtyCliKind::Generic {
            return false;
        }
        let cwd = t
            .foreground
            .as_ref()
            .map(|f| f.cwd.as_str())
            .filter(|s| !s.is_empty())
            .or(t.last_cwd.as_deref())
            .unwrap_or(&t.cwd)
            .to_string();
        let fg_pid = t.foreground.as_ref().and_then(|f| u32::try_from(f.pid).ok());
        let mut excluded = std::collections::HashSet::new();
        for other in st.pty_reg.terminals.values() {
            if other.id() == id || !other.is_live() {
                continue;
            }
            if let Some(s) = other.saved_cli.as_ref().and_then(|sc| sc.session_id.as_deref()) {
                excluded.insert(s.to_string());
            }
            if let Some(s) = st.checkpoints.get(&other.address).and_then(|c| c.cli_session_id.as_deref()) {
                excluded.insert(s.to_string());
            }
        }
        for other_agent in st.reg.agents.values() {
            if other_agent.is_live()
                && let Some(s) = other_agent.acp_session_id.as_deref()
            {
                excluded.insert(s.to_string());
            }
        }
        let tc = core.target_checkpoints(&mut st, &t.address);
        if !needs_resumed_reattach(&tc, fg_pid) {
            return false;
        }
        let only_anonymous_or_empty =
            tc.checkpoints.is_empty() || (tc.cli_session_id.is_none() && tc.checkpoints.iter().all(|c| c.turn == 0));
        (t.address, cwd, fg_pid, cli_kind, active_argv, only_anonymous_or_empty, tc.cli_session_id, excluded)
    };

    let kind_str = cli_kind.as_str().to_string();
    let explicit_sid = match cli_kind {
        PtyCliKind::Claude | PtyCliKind::Codebuddy | PtyCliKind::Agy => {
            extract_flag_value(&argv, &["--resume", "-r", "--conversation"])
        }
        PtyCliKind::Codex => extract_codex_resume_id(&argv),
        PtyCliKind::Zcode | PtyCliKind::Dsh => extract_flag_value(&argv, &["--resume"]),
        PtyCliKind::Generic => None,
    };

    let cwd_c = cwd.clone();
    let kind_c = kind_str.clone();
    let explicit_c = explicit_sid.clone();
    let core_c = Arc::clone(core);
    let resolved = tokio::task::spawn_blocking(move || {
        // Resolve transcript file for explicit sid or `-c` / `--continue` (allow_older_fallback = true).
        let transcript_path = match (&kind_c[..], explicit_c.as_deref()) {
            ("claude", Some(s)) => find_claude_session_file(&cwd_c, s),
            ("codebuddy", Some(s)) => find_codebuddy_session_file(&cwd_c, s),
            ("codex", Some(s)) => find_codex_rollout_by_sid(&cwd_c, s),
            ("agy", Some(s)) => find_agy_transcript_by_cid(s),
            _ => crate::pty_transcript::discover_cli_transcript_excluding(&kind_c, &cwd_c, 0, None, true, &excluded),
        };
        let resolved_sid =
            explicit_c.or_else(|| transcript_path.as_deref().and_then(|p| session_id_from_transcript(&kind_c, p)));

        let archived =
            core_c.load_archived_cli_session(&kind_c, resolved_sid.as_deref(), Some(&cwd_c)).and_then(|mut arch| {
                let repo_dir = arch.repo_root.as_deref().filter(|s| !s.is_empty()).unwrap_or(&cwd_c);
                if let Some(repo) = crate::checkpoint::probe_repo(Path::new(repo_dir)) {
                    arch.checkpoints.retain(|c| crate::checkpoint::ref_exists(&repo, &c.ref_name));
                    if arch.repo_root.is_none() {
                        arch.repo_root = Some(repo.toplevel.to_string_lossy().to_string());
                    }
                }
                if arch.checkpoints.is_empty() {
                    return None;
                }
                if arch.cli_transcript_path.is_none() {
                    arch.cli_transcript_path = transcript_path.as_ref().map(|p| p.to_string_lossy().to_string());
                }
                Some(arch)
            });

        (archived, resolved_sid, transcript_path)
    })
    .await
    .ok();

    let Some((archived_opt, resolved_sid, transcript_path)) = resolved else {
        return false;
    };

    let Some(mut restored) = archived_opt else {
        // No archived checkpoints exist for this resumed session, but bind its discovered
        // `cli_session_id` & `cli_transcript_path` when the target is blank/anonymous OR when
        // the live process explicitly resumed a different session ID (self-healing stale bindings).
        let explicit_mismatch = explicit_sid.as_deref().is_some_and(|es| current_sid.as_deref() != Some(es));
        if (only_anonymous_or_empty || explicit_mismatch) && (resolved_sid.is_some() || transcript_path.is_some()) {
            let mut st = core.lock();
            if st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()) {
                let mut tc = core.target_checkpoints(&mut st, &addr);
                tc.cli_kind = Some(kind_str);
                if let Some(s) = resolved_sid {
                    tc.cli_session_id = Some(s);
                }
                if let Some(p) = transcript_path {
                    tc.cli_transcript_path = Some(p.to_string_lossy().to_string());
                } else if explicit_mismatch {
                    tc.cli_transcript_path = None;
                }
                if let Some(pid) = fg_pid {
                    tc.cli_fg_pid = Some(pid);
                }
                core.save_target_checkpoints(&mut st, tc);
                if explicit_mismatch {
                    let mut digest_cleared = false;
                    if let Some(t) = st.pty_reg.terminals.get_mut(&id)
                        && (t.semantic_title.take().is_some() | t.micro_summary.take().is_some())
                    {
                        digest_cleared = true;
                    }
                    st.title_anchors.remove(&crate::runtime::TargetKey::Terminal(id));
                    if digest_cleared {
                        core.emit_pty(
                            &mut st,
                            "digest",
                            id,
                            json!({ "semantic_title": Value::Null, "micro_summary": Value::Null }),
                        );
                        core.save_pty_soon();
                    }
                }
            }
        }
        return false;
    };

    let sid_final = resolved_sid.or_else(|| restored.cli_session_id.clone()).unwrap_or_default();
    if !only_anonymous_or_empty && !sid_final.is_empty() && current_sid.as_deref() == Some(sid_final.as_str()) {
        // Same session already attached; just record the new foreground PID so we don't re-scan.
        let mut st = core.lock();
        let mut tc = core.target_checkpoints(&mut st, &addr);
        tc.cli_fg_pid = fg_pid;
        core.save_target_checkpoints(&mut st, tc);
        return false;
    }

    let max_turn = restored.checkpoints.iter().map(|c| c.turn).max().unwrap_or(0);
    restored.addr = addr.clone();
    restored.cli_kind = Some(kind_str);
    if !sid_final.is_empty() {
        restored.cli_session_id = Some(sid_final.clone());
    }
    restored.cli_fg_pid = fg_pid;
    restored.pending_handoff = None;
    restored.pending_rollback_turn = None;
    restored.active_turn_num = None;
    restored.active_turn_prompt = None;

    let mut st = core.lock();
    if !st.pty_reg.terminals.get(&id).is_some_and(|t| t.is_live()) {
        return false;
    }
    core.save_target_checkpoints(&mut st, restored);
    let mut turn_changed = false;
    if let Some(t) = st.pty_reg.terminals.get_mut(&id)
        && t.turn != max_turn
    {
        t.turn = max_turn;
        turn_changed = true;
        core.save_pty_soon();
    }
    if turn_changed {
        core.emit_pty(&mut st, "turn", id, json!({ "turn": max_turn }));
    }
    core.emit_pty(&mut st, "checkpoint", id, json!({ "restored_session": sid_final }));
    true
}

/// Discovers and pins the CLI session ID & transcript path for a live terminal running a supported
/// CLI agent (e.g. manually launched `codex` / `claude` / `agy` inside a shell before any hook fires).
pub async fn discover_and_bind_cli_session(core: &Arc<Core>, id: u32) {
    let (addr, kind_str, cwd, started_ms, fg_pid, resumed, excluded) = {
        let st = core.lock();
        let Some(t) = st.pty_reg.terminals.get(&id).filter(|t| t.is_live()) else {
            return;
        };
        let Some(ref saved) = t.saved_cli else {
            return;
        };
        if saved
            .session_id
            .as_deref()
            .is_some_and(|s| saved.kind != "agy" || crate::pty_transcript::is_valid_agy_cid(s))
            && saved.transcript_path.is_some()
        {
            return;
        }
        let cwd = t
            .foreground
            .as_ref()
            .map(|f| f.cwd.as_str())
            .filter(|s| !s.is_empty())
            .or(t.last_cwd.as_deref())
            .unwrap_or(&t.cwd)
            .to_string();
        let fg_pid = t.foreground.as_ref().and_then(|f| u32::try_from(f.pid).ok());
        let resumed = terminal_active_resume_argv(t).is_some();
        let mut excluded = std::collections::HashSet::new();
        for (other_id, other) in &st.pty_reg.terminals {
            if *other_id != id && other.is_live() {
                if let Some(s) = other.saved_cli.as_ref().and_then(|c| c.session_id.as_deref())
                    && (saved.kind != "agy" || crate::pty_transcript::is_valid_agy_cid(s))
                {
                    excluded.insert(s.to_string());
                }
                if let Some(s) = st.checkpoints.get(&other.address).and_then(|c| c.cli_session_id.as_deref())
                    && (saved.kind != "agy" || crate::pty_transcript::is_valid_agy_cid(s))
                {
                    excluded.insert(s.to_string());
                }
                if saved.kind == "agy"
                    && let Some(opid) = other.foreground.as_ref().and_then(|f| u32::try_from(f.pid).ok())
                    && let crate::pty_transcript::ProcAgyProbe::Locked(cid) =
                        crate::pty_transcript::probe_agy_proc(opid)
                {
                    excluded.insert(cid);
                }
            }
        }
        for other_agent in st.reg.agents.values() {
            if other_agent.is_live()
                && let Some(s) = other_agent.acp_session_id.as_deref()
            {
                excluded.insert(s.to_string());
            }
        }
        (
            t.address.clone(),
            saved.kind.clone(),
            cwd,
            t.program_started_ms.unwrap_or(t.created_ms),
            fg_pid,
            resumed,
            excluded,
        )
    };

    let kind_c = kind_str.clone();
    let found = tokio::task::spawn_blocking(move || {
        let path = crate::pty_transcript::discover_cli_transcript_excluding(
            &kind_c,
            &cwd,
            if resumed { 0 } else { started_ms },
            fg_pid,
            resumed,
            &excluded,
        )?;
        let sid = session_id_from_transcript(&kind_c, &path)?;
        if excluded.contains(&sid) {
            return None;
        }
        Some((sid, path.to_string_lossy().to_string()))
    })
    .await
    .ok()
    .flatten();

    let Some((sid, tpath)) = found else {
        return;
    };

    let mut st = core.lock();
    let Some(t) = st.pty_reg.terminals.get_mut(&id).filter(|t| t.is_live()) else {
        return;
    };
    let Some(saved) = t.saved_cli.as_mut() else {
        return;
    };
    if saved.kind != kind_str {
        return;
    }
    let mut changed = false;
    let needs_sid_update =
        saved.session_id.as_deref().is_none_or(|s| kind_str == "agy" && !crate::pty_transcript::is_valid_agy_cid(s));
    if needs_sid_update {
        saved.session_id = Some(sid.clone());
        changed = true;
    }
    if saved.transcript_path.is_none() {
        saved.transcript_path = Some(tpath.clone());
        changed = true;
    }
    if changed {
        let mut tc = core.target_checkpoints(&mut st, &addr);
        if tc.cli_kind.is_none() || tc.cli_kind.as_deref() == Some("generic") {
            tc.cli_kind = Some(kind_str.clone());
        }
        if tc.cli_session_id.as_deref().is_none_or(|s| kind_str == "agy" && !crate::pty_transcript::is_valid_agy_cid(s))
        {
            tc.cli_session_id = Some(sid);
        }
        if tc.cli_transcript_path.is_none() {
            tc.cli_transcript_path = Some(tpath);
        }
        core.save_target_checkpoints(&mut st, tc);
        core.save_pty_soon();
    }
}
