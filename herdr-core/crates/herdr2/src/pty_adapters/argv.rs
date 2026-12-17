#[allow(unused_imports)]
use super::*;

/// Unwraps npm/JS interpreter shims such as `["node.exe", "C:\\...\\@anthropic-ai\\claude-code\\cli.js", "--flag"]`
/// into `(PtyCliKind::Claude, ["claude", "--flag"])`.
pub(super) fn unwrap_interpreter_cli_argv(argv: &[String]) -> Option<(PtyCliKind, Vec<String>)> {
    let first = argv.first()?;
    if !matches!(exe_stem(first).as_str(), "node" | "bun" | "deno") {
        return None;
    }
    for (idx, arg) in argv.iter().enumerate().skip(1) {
        if arg.starts_with('-') {
            continue;
        }
        let kind = PtyCliKind::detect_cmd_token(arg);
        if kind != PtyCliKind::Generic {
            let mut normalized = vec![kind.as_str().to_string()];
            normalized.extend(argv[idx + 1..].iter().cloned());
            return Some((kind, normalized));
        }
        break;
    }
    None
}

pub(super) fn cmd_quote(raw: &str) -> String {
    if raw.is_empty()
        || raw
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '&' | '|' | '<' | '>' | '^' | '%' | '(' | ')' | '!'))
    {
        format!("\"{}\"", raw.replace('"', "\\\""))
    } else {
        raw.to_string()
    }
}

pub(super) fn format_cmd_wrapper_command(cli_argv: &[String]) -> String {
    let joined = cli_argv.iter().map(|a| cmd_quote(a)).collect::<Vec<_>>().join(" ");
    if joined.starts_with('"') { format!("\"{joined}\"") } else { joined }
}

pub(super) fn cmd_command_arg_index(argv: &[String]) -> Option<usize> {
    argv.iter().position(|a| a.eq_ignore_ascii_case("/k") || a.eq_ignore_ascii_case("/c"))
}

/// Extracts `(shell_exe, cli_argv)` from a Windows `cmd.exe /k ...` or `/c ...` wrapper.
pub(super) fn extract_cmd_cli_argv(argv: &[String]) -> Option<(String, Vec<String>)> {
    let sh = argv.first()?;
    if exe_stem(sh) != "cmd" {
        return None;
    }
    let cmd_pos = cmd_command_arg_index(argv)?;
    let rest = argv.get(cmd_pos + 1..)?;
    if rest.is_empty() {
        return None;
    }
    let tokens = if rest.len() == 1 {
        let mut raw = rest[0].trim();
        // `cmd /k ""C:\path\claude.exe" --flag"` wraps the whole command in outer quotes.
        if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') && raw[1..raw.len() - 1].contains('"') {
            raw = &raw[1..raw.len() - 1];
        }
        parse_powershell_command_tokens(raw)
    } else {
        rest.to_vec()
    };
    (!tokens.is_empty()).then(|| (sh.clone(), tokens))
}

pub(super) fn powershell_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "''"))
}

/// Parses a single- or double-quoted PowerShell command string like `& 'claude' '--flag'`.
pub(super) fn parse_powershell_command_tokens(cmd: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = cmd.trim().chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '\'' {
            chars.next();
            let mut tok = String::new();
            while let Some(ch) = chars.next() {
                if ch == '\'' {
                    if chars.peek() == Some(&'\'') {
                        chars.next();
                        tok.push('\'');
                    } else {
                        break;
                    }
                } else {
                    tok.push(ch);
                }
            }
            tokens.push(tok);
        } else if c == '"' {
            chars.next();
            let mut tok = String::new();
            while let Some(ch) = chars.next() {
                if ch == '\\' && chars.peek() == Some(&'"') {
                    chars.next();
                    tok.push('"');
                } else if ch == '"' {
                    break;
                } else {
                    tok.push(ch);
                }
            }
            tokens.push(tok);
        } else {
            let mut tok = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                tok.push(ch);
                chars.next();
            }
            tokens.push(tok);
        }
    }
    if tokens.first().is_some_and(|t| t == "&") {
        tokens.remove(0);
    }
    tokens
}

pub(super) fn powershell_command_arg_index(argv: &[String]) -> Option<usize> {
    argv.iter().position(|a| a.eq_ignore_ascii_case("-Command") || a.eq_ignore_ascii_case("-c"))
}

/// Extracts `(shell_exe, cli_argv)` from a PowerShell wrapper like
/// `["pwsh", "-ExecutionPolicy", "Bypass", "-NoExit", "-Command", "& 'claude' '--flag'"]`.
pub(super) fn extract_powershell_cli_argv(argv: &[String]) -> Option<(String, Vec<String>)> {
    let sh = argv.first()?;
    if !matches!(exe_stem(sh).as_str(), "pwsh" | "powershell") {
        return None;
    }
    let cmd_pos = powershell_command_arg_index(argv)?;
    let cmd_str = argv.get(cmd_pos + 1)?;
    let tokens = parse_powershell_command_tokens(cmd_str);
    (!tokens.is_empty()).then(|| (sh.clone(), tokens))
}

pub(super) fn is_shell_stem(stem: &str) -> bool {
    matches!(
        stem,
        "sh" | "bash"
            | "zsh"
            | "dash"
            | "ksh"
            | "mksh"
            | "ash"
            | "fish"
            | "nu"
            | "tcsh"
            | "pwsh"
            | "powershell"
            | "cmd"
    )
}

/// Returns the shell executable if `argv` launches an interactive shell (with or without login/interactive flags,
/// e.g. `["/usr/bin/zsh"]`, `["/usr/bin/zsh", "-l"]`, `["/bin/bash", "-li"]`, `["pwsh.exe", "-NoLogo"]`,
/// `["bash.exe", "--rcfile", ".../git-bash-init.sh", "-i"]`).
pub(crate) fn extract_interactive_shell(argv: &[String]) -> Option<String> {
    let first = argv.first()?;
    if !is_shell_stem(&exe_stem(first)) {
        return None;
    }
    let mut i = 1;
    while i < argv.len() {
        let arg = argv[i].as_str();
        if matches!(arg, "--rcfile" | "--init-file") {
            i += 2;
            continue;
        }
        let is_cmd = (!arg.starts_with('-') && !arg.starts_with('+'))
            || matches!(
                arg.split('=').next(),
                Some("--command" | "--commands" | "-Command" | "/c" | "/C" | "/k" | "/K")
            )
            || (arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('c'));
        if is_cmd {
            return None;
        }
        i += 1;
    }
    Some(first.clone())
}

/// Detects `herdr-app`'s `remote_shell` dynamic shell dispatcher (`sh -c 'shell=${SHELL:-/bin/sh} ...' sh <cli>`).
/// Its outer `sh` only exists to select and `exec` the target machine's real `$SHELL`, so recovery must never
/// record `"sh"` as the user's interactive wrapper shell.
pub(super) fn is_remote_shell_dispatcher(argv: &[String], sh_idx: usize) -> bool {
    let Some(sh) = argv.get(sh_idx) else {
        return false;
    };
    if exe_stem(sh) != "sh" {
        return false;
    }
    if argv.get(sh_idx + 1).map(String::as_str) != Some("-c") {
        return false;
    }
    argv.get(sh_idx + 2).is_some_and(|script| script.contains("shell=${SHELL:-") && script.contains("exec \"$shell\""))
}

/// Returns true when a shell command's option flags (before any `-c`/command) request a login shell (`-l`/`--login`).
pub(crate) fn shell_flags_use_login(argv: &[String]) -> bool {
    let mut i = 1;
    while i < argv.len() {
        let arg = argv[i].as_str();
        if arg == "--" {
            break;
        }
        if matches!(arg, "--rcfile" | "--init-file") {
            i += 2;
            continue;
        }
        if arg == "--login" {
            return true;
        }
        if arg.starts_with('-') && !arg.starts_with("--") {
            if arg[1..].contains('l') {
                return true;
            }
            if arg[1..].contains('c') {
                break;
            }
        } else if !arg.starts_with('+') {
            break;
        }
        i += 1;
    }
    false
}

/// Returns the outer shell executable if `argv` is a Herdr shell wrapper around a CLI command.
pub(super) fn extract_wrapper_shell(argv: &[String]) -> Option<String> {
    let cmd_idx = pty_command_offset(argv)?;
    if cmd_idx < 4 {
        return None;
    }
    let sh_idx = cmd_idx - 4;
    if is_remote_shell_dispatcher(argv, sh_idx) {
        return None;
    }
    // Prefer `$0` (`argv[cmd_idx - 1]`) when it names a known shell: for non-POSIX shells (`nu`, `tcsh`),
    // `herdr-app` runs `/bin/sh -c '"$@"; exec "$0" -i' /usr/bin/nu <cli>`, so `$0` is the real target shell.
    if let Some(target) = argv.get(cmd_idx - 1)
        && is_shell_stem(&exe_stem(target))
    {
        return Some(target.clone());
    }
    let sh = argv.get(sh_idx)?;
    is_shell_stem(&exe_stem(sh)).then(|| sh.clone())
}

pub(crate) fn unwrap_shell_cli_argv(argv: &[String]) -> Vec<String> {
    if let Some((_, ps_cli)) = extract_powershell_cli_argv(argv) {
        return ps_cli;
    }
    if let Some((_, cmd_cli)) = extract_cmd_cli_argv(argv) {
        return cmd_cli;
    }
    if let Some(cmd_idx) = pty_command_offset(argv)
        && cmd_idx > 0
    {
        return argv[cmd_idx..].to_vec();
    }
    argv.to_vec()
}

pub(crate) fn wrap_cli_in_shell(shell: &str, cli_argv: Vec<String>) -> Vec<String> {
    wrap_cli_in_shell_with_login(shell, cli_argv, cfg!(target_os = "macos"))
}

pub(crate) fn wrap_cli_in_shell_with_login(shell: &str, cli_argv: Vec<String>, login: bool) -> Vec<String> {
    let stem = exe_stem(shell);
    let use_login = login || cfg!(windows);
    if stem == "fish" {
        let (flag, script) = if use_login {
            ("-lic", "command $argv[2..]; exec $argv[1] -li")
        } else {
            ("-ic", "command $argv[2..]; exec $argv[1] -i")
        };
        let mut out = vec![shell.to_string(), flag.into(), script.into(), shell.to_string()];
        out.extend(cli_argv);
        return out;
    }
    if matches!(stem.as_str(), "pwsh" | "powershell") {
        let joined = cli_argv.iter().map(|a| powershell_quote(a)).collect::<Vec<_>>().join(" ");
        return vec![
            shell.to_string(),
            "-ExecutionPolicy".into(),
            "Bypass".into(),
            "-NoExit".into(),
            "-Command".into(),
            format!("& {joined}"),
        ];
    }
    if stem == "cmd" {
        let cmdline = format_cmd_wrapper_command(&cli_argv);
        return vec![shell.to_string(), "/d".into(), "/k".into(), cmdline];
    }
    if !matches!(stem.as_str(), "sh" | "bash" | "zsh" | "dash" | "ksh" | "mksh" | "ash") {
        // Non-POSIX interactive shells (e.g. nushell, tcsh) do not accept POSIX `-ic`/`-lic` `"$@"`.
        let mut out = vec!["/bin/sh".into(), "-c".into(), "\"$@\"; exec \"$0\" -i".into(), shell.to_string()];
        out.extend(cli_argv);
        return out;
    }
    let (flag, script) =
        if use_login { ("-lic", "\"$@\"; exec \"$0\" -li") } else { ("-ic", "\"$@\"; exec \"$0\" -i") };
    let mut out = vec![shell.to_string(), flag.into(), script.into(), shell.to_string()];
    out.extend(cli_argv);
    out
}

/// Returns the index in `argv` where the actual program (and appendable CLI flags) start,
/// unwrapping leading `env VAR=val` and Herdr's `sh -c '... "$@" ...' sh <cmd> ...` wrapper.
pub fn pty_command_offset(argv: &[String]) -> Option<usize> {
    let mut idx = 0usize;
    if let Some(first) = argv.first()
        && exe_stem(first) == "env"
    {
        idx += 1;
        while idx < argv.len() && argv[idx].contains('=') && !argv[idx].starts_with('-') {
            idx += 1;
        }
    }
    if let Some(sh) = argv.get(idx)
        && is_shell_stem(&exe_stem(sh))
        && argv.get(idx + 1).is_some_and(|f| matches!(f.as_str(), "-c" | "-lc" | "-lic" | "-ic"))
        && argv.len() >= idx + 5
        && argv.get(idx + 2).is_some_and(|script| script.contains("\"$@\"") || script.contains("$argv"))
    {
        return Some(idx + 4);
    }
    (idx < argv.len()).then_some(idx)
}

pub(super) fn exe_stem(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let lower = base.to_ascii_lowercase();
    let no_exe = lower.strip_suffix(".exe").unwrap_or(&lower);
    no_exe.strip_suffix(".real").unwrap_or(no_exe).to_string()
}

pub(super) fn shell_quote(raw: &str) -> String {
    #[cfg(windows)]
    {
        format!("\"{}\"", raw.replace('"', "\\\""))
    }
    #[cfg(not(windows))]
    {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}

/// Builds replacement `argv` to re-launch a CLI inside the same PTY pane after rollback,
/// preserving Herdr's login-shell `"$@"` wrapper when present.
pub fn build_rollback_argv(
    kind: PtyCliKind,
    orig_argv: &[String],
    hooks_dir: &Path,
    h2_exe: &str,
    to_turn: u64,
    fork_session_id: Option<&str>,
) -> Vec<String> {
    if let Some(cmd_idx) = pty_command_offset(orig_argv)
        && cmd_idx > 0
        && PtyCliKind::detect_cmd_token(&orig_argv[cmd_idx]) == kind
    {
        let mut out = orig_argv[..cmd_idx].to_vec();
        out.extend(build_direct_cli_argv(kind, &orig_argv[cmd_idx..], hooks_dir, h2_exe, to_turn, fork_session_id));
        return out;
    }
    build_direct_cli_argv(kind, orig_argv, hooks_dir, h2_exe, to_turn, fork_session_id)
}

/// Builds replacement `argv` for PTY rollback, wrapping foreground-started CLIs (typed inside an
/// interactive shell like `/usr/bin/zsh`) back into a login-shell wrapper so the shell stays open on exit.
pub fn build_rollback_argv_for_terminal(
    kind: PtyCliKind,
    orig_argv: &[String],
    fg_argv: Option<&[String]>,
    hooks_dir: &Path,
    h2_exe: &str,
    to_turn: u64,
    fork_session_id: Option<&str>,
) -> Vec<String> {
    if kind != PtyCliKind::Generic
        && let Some(cmd_idx) = pty_command_offset(orig_argv)
        && PtyCliKind::detect_cmd_token(&orig_argv[cmd_idx]) == kind
    {
        return build_rollback_argv(kind, orig_argv, hooks_dir, h2_exe, to_turn, fork_session_id);
    }
    if let Some(sh) = extract_interactive_shell(orig_argv).or_else(|| extract_wrapper_shell(orig_argv)) {
        let login = cfg!(target_os = "macos") || shell_flags_use_login(orig_argv);
        if kind != PtyCliKind::Generic {
            let cli_base: Vec<String> = fg_argv
                .filter(|a| !a.is_empty() && PtyCliKind::detect(a) == kind)
                .map(<[String]>::to_vec)
                .unwrap_or_else(|| vec![kind.as_str().to_string()]);
            let rebuilt_cli = build_direct_cli_argv(kind, &cli_base, hooks_dir, h2_exe, to_turn, fork_session_id);
            return wrap_cli_in_shell_with_login(&sh, rebuilt_cli, login);
        }
        if let Some(fg) = fg_argv.filter(|a| !a.is_empty() && extract_interactive_shell(a).is_none()) {
            return wrap_cli_in_shell_with_login(&sh, fg.to_vec(), login);
        }
    }
    build_rollback_argv(kind, orig_argv, hooks_dir, h2_exe, to_turn, fork_session_id)
}

pub(super) fn build_direct_cli_argv(
    kind: PtyCliKind,
    orig_argv: &[String],
    hooks_dir: &Path,
    h2_exe: &str,
    to_turn: u64,
    fork_session_id: Option<&str>,
) -> Vec<String> {
    match kind {
        PtyCliKind::Claude | PtyCliKind::Codebuddy => {
            let is_cb = kind == PtyCliKind::Codebuddy;
            let raw_bin = orig_argv.first().cloned().unwrap_or_else(|| kind.as_str().into());
            let bin = if !is_cb && raw_bin.replace('\\', "/").to_ascii_lowercase().contains("/claude/versions/") {
                "claude".to_string()
            } else {
                raw_bin
            };
            let mut out = vec![bin];
            let mut i = 1usize;
            while i < orig_argv.len() {
                let arg = &orig_argv[i];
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
            let hooks_res = if is_cb {
                ensure_codebuddy_hooks_file(hooks_dir, h2_exe)
            } else {
                ensure_claude_hooks_file(hooks_dir, h2_exe)
            };
            if let Ok(settings_path) = hooks_res {
                out.push("--settings".into());
                out.push(settings_path.to_string_lossy().to_string());
            }
            if to_turn > 0
                && let Some(sid) = fork_session_id
            {
                out.push("--resume".into());
                out.push(sid.to_string());
            } else {
                let sid =
                    fork_session_id.filter(|s| !s.trim().is_empty()).map(str::to_string).unwrap_or_else(random_uuid_v4);
                out.push("--session-id".into());
                out.push(sid);
            }
            out
        }
        PtyCliKind::Codex => {
            let bin = orig_argv.first().cloned().unwrap_or_else(|| "codex".into());
            let old_resume_sid_idx = crate::pty_transcript::parse_codex_resume_id_pos(orig_argv).map(|(idx, _)| idx);
            let mut flags = Vec::new();
            let mut custom_prompt_hook = false;
            let mut custom_post_compact_hook = false;
            let mut custom_post_tool_use_hook = false;
            let mut i = 1usize;
            while i < orig_argv.len() {
                let arg = &orig_argv[i];
                if arg == "resume" || arg == "--last" || Some(i) == old_resume_sid_idx {
                    i += 1;
                    continue;
                }
                let attached_hook = arg.strip_prefix("-c").filter(|rest| !rest.is_empty());
                let hook_value = if arg == "-c" { orig_argv.get(i + 1).map(String::as_str) } else { attached_hook };
                if let Some(value) = hook_value {
                    let step = if arg == "-c" { 2 } else { 1 };
                    if value.starts_with("notify=") {
                        i += step;
                        continue;
                    }
                    if value.starts_with("hooks.UserPromptSubmit=") {
                        if value.contains("checkpoint hook --source codex --phase pre") {
                            i += step;
                            continue;
                        }
                        custom_prompt_hook = true;
                    } else if value.starts_with("hooks.PostCompact=") {
                        if value.contains("checkpoint hook --source codex --phase postcompact") {
                            i += step;
                            continue;
                        }
                        custom_post_compact_hook = true;
                    } else if value.starts_with("hooks.PostToolUse=") {
                        if value.contains("checkpoint hook --source codex --phase posttool") {
                            i += step;
                            continue;
                        }
                        custom_post_tool_use_hook = true;
                    }
                }
                flags.push(arg.clone());
                i += 1;
            }
            let mut out = vec![bin];
            if to_turn > 0
                && let Some(sid) = fork_session_id
            {
                out.push("resume".into());
                out.push(sid.to_string());
            }
            out.extend(flags);
            if !out.iter().any(|a| a == "--no-daemon") {
                out.push("--no-daemon".into());
            }
            out.push("-c".into());
            out.push(codex_notify_override(h2_exe));
            if !custom_prompt_hook && let Some(hook_override) = codex_user_prompt_hook_override(h2_exe) {
                out.push("-c".into());
                out.push(hook_override);
            }
            if !custom_post_compact_hook && let Some(hook_override) = codex_post_compact_hook_override(h2_exe) {
                out.push("-c".into());
                out.push(hook_override);
            }
            if !custom_post_tool_use_hook && let Some(hook_override) = codex_post_tool_use_hook_override(h2_exe) {
                out.push("-c".into());
                out.push(hook_override);
            }
            out
        }
        PtyCliKind::Agy => {
            let _ = ensure_agy_plugin_installed(h2_exe);
            let raw_bin = orig_argv.first().cloned().unwrap_or_else(|| "agy".into());
            let bin =
                if raw_bin.ends_with(".real") || raw_bin.ends_with(".real.exe") { "agy".to_string() } else { raw_bin };
            let mut out = vec![bin];
            let mut i = 1usize;
            while i < orig_argv.len() {
                let arg = &orig_argv[i];
                if matches!(arg.as_str(), "--conversation" | "--resume" | "-r" | "-i" | "--prompt-interactive") {
                    i += 2;
                    continue;
                }
                if matches!(arg.as_str(), "-c" | "--continue")
                    || arg.starts_with("--conversation=")
                    || arg.starts_with("--resume=")
                    || arg.starts_with("--prompt-interactive=")
                {
                    i += 1;
                    continue;
                }
                out.push(arg.clone());
                i += 1;
            }
            out
        }
        PtyCliKind::Zcode => {
            // A ZCode started by hand in a shell shows only its title, `zcode-cli`: not a command.
            // (Its hooks were registered when this terminal's `zcode` was first started.)
            let raw_bin = orig_argv.first().cloned().unwrap_or_else(|| "zcode".into());
            let bin = if exe_stem(&raw_bin) == "zcode-cli" && !raw_bin.contains(['/', '\\']) {
                "zcode".to_string()
            } else {
                raw_bin
            };
            let mut out = vec![bin];
            let mut i = 1usize;
            while i < orig_argv.len() {
                let arg = &orig_argv[i];
                if matches!(arg.as_str(), "--resume" | "--session-id") {
                    i += 2;
                    continue;
                }
                if matches!(arg.as_str(), "-c" | "--continue")
                    || arg.starts_with("--resume=")
                    || arg.starts_with("--session-id=")
                {
                    i += 1;
                    continue;
                }
                out.push(arg.clone());
                i += 1;
            }
            if to_turn > 0
                && let Some(sid) = fork_session_id
            {
                out.push("--resume".into());
                out.push(sid.to_string());
            }
            out
        }
        PtyCliKind::Dsh => {
            let raw_bin = orig_argv.first().cloned().unwrap_or_else(|| "dsh-tui".into());
            let mut out = vec![raw_bin];
            let mut i = 1usize;
            while i < orig_argv.len() {
                let arg = &orig_argv[i];
                if arg == "--patch" && orig_argv.get(i + 1).is_some_and(|v| v.contains("dsh-herdr2.patch.yml")) {
                    i += 2;
                    continue;
                }
                if arg == "--resume" {
                    if orig_argv.get(i + 1).is_some_and(|v| !v.starts_with('-')) {
                        i += 2;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if matches!(arg.as_str(), "-c" | "--continue") || arg.starts_with("--resume=") {
                    i += 1;
                    continue;
                }
                out.push(arg.clone());
                i += 1;
            }
            if to_turn > 0
                && let Some(sid) = fork_session_id
            {
                out.push("--resume".into());
                out.push(sid.to_string());
            }
            if let Ok(patch_path) = ensure_dsh_hooks_files(hooks_dir, h2_exe)
                && let Some(insert_at) = dsh_patch_insert_index(&out, 0)
            {
                out.splice(insert_at..insert_at, ["--patch".into(), patch_path.to_string_lossy().to_string()]);
            }
            out
        }
        PtyCliKind::Generic => orig_argv.to_vec(),
    }
}

/// Planned recovery command for a kept PTY terminal that was running a supported CLI agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveredCliPlan {
    pub argv: Vec<String>,
    pub cli_argv: Vec<String>,
    pub wrapper_shell: String,
    pub resumed_existing: bool,
    pub session_id: Option<String>,
}

/// Extracts a persisted `SavedCliResume` snapshot from a terminal's argv (unwrapping login-shell
/// or PowerShell wrappers). Returns `None` for non-CLI / generic programs.
pub fn extract_saved_cli_from_argv(
    argv: &[String],
    fallback_wrapper_shell: Option<&str>,
    session_id: Option<String>,
    transcript_path: Option<String>,
) -> Option<crate::terminals::SavedCliResume> {
    let (wrapper_shell, mut cli_argv) = if let Some((ps_shell, ps_cli)) = extract_powershell_cli_argv(argv) {
        (Some(ps_shell), ps_cli)
    } else if let Some((cmd_shell, cmd_cli)) = extract_cmd_cli_argv(argv) {
        (Some(cmd_shell), cmd_cli)
    } else if let Some(cmd_idx) = pty_command_offset(argv) {
        let slice = argv[cmd_idx..].to_vec();
        let wrapper = extract_wrapper_shell(argv).or_else(|| fallback_wrapper_shell.map(str::to_string));
        (wrapper, slice)
    } else {
        return None;
    };

    if cli_argv.is_empty() {
        return None;
    }
    if let Some((_, normalized)) = unwrap_interpreter_cli_argv(&cli_argv) {
        cli_argv = normalized;
    }
    let kind = PtyCliKind::detect(&cli_argv);
    if kind == PtyCliKind::Generic {
        return None;
    }

    let sid = session_id
        .filter(|s| !s.trim().is_empty() && (kind != PtyCliKind::Agy || crate::pty_transcript::is_valid_agy_cid(s)))
        .or_else(|| match kind {
            PtyCliKind::Claude | PtyCliKind::Codebuddy => {
                extract_flag_value(&cli_argv, &["--session-id", "--resume", "-r"])
            }
            PtyCliKind::Codex => extract_codex_resume_id(&cli_argv),
            PtyCliKind::Agy => extract_flag_value(&cli_argv, &["--conversation", "--resume", "-r"])
                .filter(|s| crate::pty_transcript::is_valid_agy_cid(s)),
            PtyCliKind::Zcode | PtyCliKind::Dsh => extract_flag_value(&cli_argv, &["--resume"]),
            PtyCliKind::Generic => None,
        });

    Some(crate::terminals::SavedCliResume {
        kind: kind.as_str().to_string(),
        session_id: sid,
        transcript_path: transcript_path.filter(|p| !p.trim().is_empty()),
        cli_argv,
        wrapper_shell: wrapper_shell.filter(|s| !s.trim().is_empty()),
    })
}

/// Returns the interactive or wrapper shell executable recorded in `argv`, if any.
pub fn terminal_shell_executable(argv: &[String]) -> Option<String> {
    extract_interactive_shell(argv)
        .or_else(|| extract_wrapper_shell(argv))
        .or_else(|| extract_powershell_cli_argv(argv).map(|(sh, _)| sh))
        .or_else(|| extract_cmd_cli_argv(argv).map(|(sh, _)| sh))
}

/// Builds a shell-wrapped CLI `argv` when `current_argv` is a bare shell (no detectable CLI command)
/// and `saved` records an active CLI agent session, so parked terminals preserve their CLI identity
/// on public snapshots and event streams while their OS process is hibernated.
pub(crate) fn parked_cli_argv(
    current_argv: &[String],
    saved: &crate::terminals::SavedCliResume,
) -> Option<Vec<String>> {
    let kind = PtyCliKind::from_str_name(&saved.kind);
    if kind == PtyCliKind::Generic || PtyCliKind::detect(current_argv) != PtyCliKind::Generic {
        return None;
    }
    let root_shell = terminal_shell_executable(current_argv);
    let wrapper_shell = saved
        .wrapper_shell
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "sh")
        .or_else(|| root_shell.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .or_else(|| saved.wrapper_shell.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("/bin/sh");
    let cli_argv = if !saved.cli_argv.is_empty() { saved.cli_argv.clone() } else { vec![kind.as_str().to_string()] };
    let login = cfg!(target_os = "macos") || shell_flags_use_login(current_argv);
    Some(wrap_cli_in_shell_with_login(wrapper_shell, cli_argv, login))
}

pub(super) fn non_empty_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// Verifies that a saved CLI session has a real, non-empty transcript/rollout file on disk,
/// returning the resolved session ID if safe to resume (avoiding `--resume` errors on 0-turn or deleted sessions).
pub fn verify_cli_session_exists(
    kind: PtyCliKind,
    cwd: &str,
    sid: Option<&str>,
    transcript_path: Option<&str>,
) -> Option<String> {
    let clean_sid = sid
        .map(str::trim)
        .filter(|s| !s.is_empty() && (kind != PtyCliKind::Agy || crate::pty_transcript::is_valid_agy_cid(s)));
    if let Some(tp) = transcript_path.map(str::trim).filter(|s| !s.is_empty()) {
        let p = Path::new(tp);
        if non_empty_file(p) {
            if let Some(s) = clean_sid {
                let recorded = match kind {
                    PtyCliKind::Codex => codex_transcript_id(p),
                    PtyCliKind::Claude => session_id_from_transcript("claude", p),
                    PtyCliKind::Agy => crate::pty_transcript::agy_cid_from_path(p),
                    _ => None,
                };
                if recorded.as_deref().is_some_and(|actual| actual != s) {
                    return None;
                }
                return Some(s.to_string());
            }
            if let Some(inferred) = session_id_from_transcript(kind.as_str(), p) {
                return Some(inferred);
            }
        }
    }
    // ZCode keeps its history in its own database: there is no file to check. Herdr2 learns
    // a ZCode session's id from the hook after its first prompt, so an id in hand has a turn.
    if kind == PtyCliKind::Zcode {
        return clean_sid.filter(|s| s.starts_with("sess_")).map(str::to_string);
    }
    let sid_str = clean_sid?;
    let found = match kind {
        PtyCliKind::Claude => find_claude_session_file(cwd, sid_str),
        PtyCliKind::Codebuddy => find_codebuddy_session_file(cwd, sid_str),
        PtyCliKind::Codex => find_codex_rollout_by_sid(cwd, sid_str),
        PtyCliKind::Agy => find_agy_transcript_by_cid(sid_str),
        PtyCliKind::Generic | PtyCliKind::Zcode | PtyCliKind::Dsh => None,
    };
    found.filter(|p| non_empty_file(p)).map(|_| sid_str.to_string())
}

/// Keep launch options, never replay the original interactive user turn on a cold start.
/// The rollback builder owns its notification target. A normal resume instead honors
/// explicit caller overrides just as prepare_pty_launch does.
fn recovery_input(kind: PtyCliKind, argv: &[String]) -> Vec<String> {
    let value_flags: &[&str] = match kind {
        PtyCliKind::Codex => crate::pty_transcript::CODEX_RESUME_VALUE_FLAGS,
        PtyCliKind::Claude | PtyCliKind::Codebuddy => &[
            "--session-id",
            "--settings",
            "--resume",
            "-r",
            "--model",
            "--permission-mode",
            "--agent",
            "--add-dir",
            "--mcp-config",
            "--system-prompt",
            "--append-system-prompt",
            "--allowedTools",
            "--disallowedTools",
            "--tools",
            "--effort",
            "--agents",
            "--plugin-dir",
            "--setting-sources",
            "--output-format",
            "--input-format",
            "--fallback-model",
            "--name",
            "-n",
            "--debug-file",
        ],
        _ => return argv.to_vec(),
    };
    let mut args = argv.first().cloned().into_iter().collect::<Vec<_>>();
    let mut it = argv.iter().skip(1);
    while let Some(flag) = it.next() {
        if flag == "--" {
            break;
        }
        if !flag.starts_with('-') {
            continue;
        }
        if kind == PtyCliKind::Codex && matches!(flag.as_str(), "--last" | "--image" | "-i") {
            if flag != "--last" {
                it.next();
            }
            continue;
        }
        if kind == PtyCliKind::Codex
            && let Some(value) = flag.strip_prefix("--config=")
        {
            args.extend(["-c".into(), value.to_owned()]);
            continue;
        }
        if flag == "--config" && kind == PtyCliKind::Codex {
            args.push("-c".into());
        } else {
            args.push(flag.clone());
        }
        if value_flags.contains(&flag.as_str())
            && let Some(value) = it.next()
        {
            args.push(value.clone());
        }
    }
    args
}

fn restore_custom_option(kind: PtyCliKind, input: &[String], output: &mut Vec<String>, hooks: &Path) {
    let (flag, key) = match kind {
        PtyCliKind::Claude | PtyCliKind::Codebuddy => ("--settings", ""),
        PtyCliKind::Codex => ("-c", "notify="),
        _ => return,
    };
    let mut it = input.iter();
    while let Some(arg) = it.next() {
        let value = if arg == flag {
            it.next().map(String::as_str)
        } else if flag == "-c" {
            arg.strip_prefix("-c")
        } else {
            arg.strip_prefix("--settings=")
        };
        let Some(value) = value.filter(|s| s.starts_with(key)) else { continue };
        if flag == "-c" {
            if value.contains("codex-notify") && value.contains("checkpoint") {
                continue;
            }
        } else if Path::new(value) == hooks.join("claude-hooks.json")
            || Path::new(value) == hooks.join("codebuddy-hooks.json")
        {
            continue;
        }
        if let Some(i) = output.windows(2).position(|args| args[0] == flag && args[1].starts_with(key)) {
            output[i + 1] = value.to_owned();
        } else {
            output.extend([flag.into(), value.into()]);
        }
    }
}

/// Builds the recovery command for a kept PTY terminal that was running a CLI agent before reboot/restart.
///
/// - When the saved session exists on disk, resumes it (`claude --resume <id>`, `codex resume <id>`, `agy --conversation <id>`,
///   `zcode --resume <id>`).
/// - When 0-turn / missing on disk, launches a clean fresh session with the original CLI flags.
/// - Always wraps inside a login/interactive shell (`wrap_cli_in_shell`) so resume failures gracefully drop to a usable shell.
pub fn build_recovery_argv(
    saved: &crate::terminals::SavedCliResume,
    cwd: &str,
    default_shell: &[String],
    hooks_dir: &Path,
    h2_exe: &str,
) -> Option<RecoveredCliPlan> {
    let kind = PtyCliKind::from_str_name(&saved.kind);
    if kind == PtyCliKind::Generic {
        return None;
    }
    let resolved_sid =
        verify_cli_session_exists(kind, cwd, saved.session_id.as_deref(), saved.transcript_path.as_deref());
    // Treat bare `"sh"` (previously captured from `remote_shell`'s `sh -c` dispatcher) as
    // deferring to the machine's real configured/default shell when available.
    let wrapper_shell = saved
        .wrapper_shell
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "sh")
        .or_else(|| default_shell.first().map(String::as_str).map(str::trim).filter(|s| !s.is_empty()))
        .or_else(|| saved.wrapper_shell.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("/bin/sh")
        .to_string();

    let input = recovery_input(kind, &saved.cli_argv);
    let (mut cli_argv, resumed_existing, final_sid) = match kind {
        PtyCliKind::Claude | PtyCliKind::Codebuddy => {
            if let Some(sid) = resolved_sid {
                let built = build_direct_cli_argv(kind, &input, hooks_dir, h2_exe, 1, Some(&sid));
                (built, true, Some(sid))
            } else {
                let fresh_sid = random_uuid_v4();
                let built = build_direct_cli_argv(kind, &input, hooks_dir, h2_exe, 0, Some(&fresh_sid));
                (built, false, Some(fresh_sid))
            }
        }
        PtyCliKind::Codex => {
            if let Some(sid) = resolved_sid {
                let built = build_direct_cli_argv(PtyCliKind::Codex, &input, hooks_dir, h2_exe, 1, Some(&sid));
                (built, true, Some(sid))
            } else {
                let built = build_direct_cli_argv(PtyCliKind::Codex, &input, hooks_dir, h2_exe, 0, None);
                (built, false, None)
            }
        }
        PtyCliKind::Agy => {
            let mut built = build_direct_cli_argv(PtyCliKind::Agy, &input, hooks_dir, h2_exe, 0, None);
            if let Some(cid) = resolved_sid {
                built.push("--conversation".into());
                built.push(cid.clone());
                (built, true, Some(cid))
            } else {
                (built, false, None)
            }
        }
        PtyCliKind::Zcode | PtyCliKind::Dsh => {
            let mut built = build_direct_cli_argv(kind, &input, hooks_dir, h2_exe, 0, None);
            if let Some(sid) = resolved_sid {
                built.push("--resume".into());
                built.push(sid.clone());
                (built, true, Some(sid))
            } else {
                (built, false, None)
            }
        }
        PtyCliKind::Generic => return None,
    };

    restore_custom_option(kind, &input, &mut cli_argv, hooks_dir);
    let login = cfg!(target_os = "macos") || shell_flags_use_login(default_shell);
    let argv = wrap_cli_in_shell_with_login(&wrapper_shell, cli_argv.clone(), login);
    Some(RecoveredCliPlan { argv, cli_argv, wrapper_shell, resumed_existing, session_id: final_sid })
}
