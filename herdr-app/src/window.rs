//! The window. The chrome (`layouts/<name>.json`) is a tree of the locked
//! primitives; a `{ "tab": "active" }` block shows the selected
//! tab's terminals as it arranges them. Every visible part that isn't a
//! terminal is a mod. Commands (commands.rs) are the one way to change
//! anything: keys, mods, menus and agents all run them.

use crate::hc::Core;
mod agent_restore;
mod agent_trash;
mod files_routing;
mod floats;
mod movable;
mod pair_close;
mod pane_drag;
mod pane_size;
mod prompt_assist;
mod render;
mod shell_probe;
mod space_close;
mod space_routing;
mod splits;
mod status_arbitration;
mod status_digests;
mod term_retention;
#[cfg(test)]
mod tests;
mod titlebar;
mod vscode;
mod worktrees;

pub use shell_probe::shell;
pub(crate) use render::shown_terminal;
use prompt_assist::*;
use render::*;
use shell_probe::*;
use status_arbitration::*;

use crate::layout::{Axis, Background as Paint, Content, Fit, HeaderContent, Kind, Line, Node, PaneFrame, Size as Span};
use crate::model::{self, Tab, Model};
use crate::mods::{self, Found, Instance, Request};
use crate::settings;
use crate::layout_sync;
use crate::terminal::{TerminalEvent, TerminalView, scroll_target};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_shell::action::ShellAction;
use gpui_shell::{ShellRoot, ShellRuntime, Watcher};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const HEADER_HEIGHT: f32 = 30.0;
const HANDLE: f32 = 6.0;

fn file(name: &str) -> PathBuf {
    mods::app_dir().join(name)
}

fn is_dark(a: gpui::WindowAppearance) -> bool {
    matches!(a, gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark)
}

/// A layout's theme after picking `name`: it takes the half of its own
/// lightness; the other half stays (a single theme of the other lightness
/// becomes that half).
fn with_theme(was: Option<crate::layout::ThemeChoice>, name: String) -> crate::layout::ThemeChoice {
    use crate::layout::ThemeChoice::{One, Pair};
    let light = settings::theme_is_light(&name);
    let (l, d) = match was {
        Some(Pair { light, dark }) => (light, dark),
        Some(One(x)) if settings::theme_is_light(&x) == light => return One(name),
        Some(One(x)) => (x.clone(), x),
        None => (settings::DEFAULT_LIGHT.into(), settings::DEFAULT_DARK.into()),
    };
    if light { Pair { light: name, dark: d } } else { Pair { light: l, dark: name } }
}

fn mtime(p: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(p).ok()?.modified().ok()
}

fn cli_model_has_embedded_effort(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    if lower.is_empty() || matches!(lower.as_str(), "auto" | "default" | "default[]") {
        return false;
    }
    let mut slug = lower.as_str();
    if let Some(b) = lower.find('[')
        && lower.ends_with(']')
    {
        let inner = &lower[b + 1..lower.len() - 1];
        for entry in inner.split(',') {
            if let Some((k, v)) = entry.split_once('=') {
                let k = k.trim();
                let v = v.trim();
                if matches!(k, "effort" | "reasoning_effort" | "reasoning" | "thought_level" | "thinking")
                    && !v.is_empty()
                    && !matches!(v, "auto" | "default")
                {
                    return true;
                }
            }
        }
        slug = lower[..b].trim();
    }
    let slug = slug.strip_suffix("-fast").unwrap_or(slug);
    slug.ends_with("-thinking")
        || ["-extra-high", "-xhigh", "-minimal", "-medium", "-med", "-high", "-low", "-none", "-max"]
            .iter()
            .any(|s| slug.ends_with(s))
}

fn detect_cli_agent_key(cmd: &[String]) -> String {
    let key = crate::programs::of(None, cmd)["key"].as_str().unwrap_or("").to_owned();
    if !key.is_empty() && key != "program" && key != "agent" {
        return key;
    }
    if let Some(first) = cmd.first() {
        let base = first.rsplit(['/', '\\']).next().unwrap_or(first).to_ascii_lowercase();
        let stem = [".exe", ".cmd", ".bat", ".ps1", ".real"]
            .iter()
            .fold(base.as_str(), |acc, ext| acc.strip_suffix(ext).unwrap_or(acc));
        if matches!(stem, "agy" | "antigravity" | "antigravity-cli") {
            return "antigravity".into();
        }
    }
    key
}

fn format_cursor_cli_model(model: &str, effort: Option<&str>) -> String {
    let trimmed = model.trim();
    // Strip ACP-style bracket overrides (`grok-4.7[effort=high,fast=true]`) into hyphenated CLI slugs
    // because `cursor-agent --model` rejects bracket syntax on non-parameterized models.
    let mut base = trimmed.to_owned();
    let mut bracket_effort: Option<String> = None;
    let mut bracket_fast = false;
    if let Some(b) = trimmed.find('[')
        && trimmed.ends_with(']')
    {
        base = trimmed[..b].trim().to_owned();
        for entry in trimmed[b + 1..trimmed.len() - 1].split(',') {
            if let Some((k, v)) = entry.split_once('=') {
                let k = k.trim().to_ascii_lowercase();
                let v = v.trim();
                if matches!(k.as_str(), "effort" | "reasoning_effort" | "reasoning" | "thought_level" | "thinking")
                    && !v.is_empty()
                    && !matches!(v.to_ascii_lowercase().as_str(), "auto" | "default")
                {
                    bracket_effort = Some(v.to_ascii_lowercase());
                } else if k == "fast" && matches!(v.to_ascii_lowercase().as_str(), "true" | "1" | "yes") {
                    bracket_fast = true;
                }
            }
        }
    }
    if bracket_fast && !base.to_ascii_lowercase().ends_with("-fast") {
        base.push_str("-fast");
    }
    let eff = effort
        .map(str::trim)
        .filter(|e| !e.is_empty() && !matches!(e.to_ascii_lowercase().as_str(), "auto" | "default"))
        .map(str::to_ascii_lowercase)
        .or(bracket_effort);
    if let Some(eff) = eff
        && !cli_model_has_embedded_effort(&base)
    {
        if let Some(stem) = base.strip_suffix("-fast") {
            return format!("{stem}-{eff}-fast");
        }
        return format!("{base}-{eff}");
    }
    base
}

fn apply_cli_agent_flags(mut cmd: Vec<String>, model: Option<&str>, effort: Option<&str>) -> Vec<String> {
    if cmd.is_empty() {
        return cmd;
    }
    let key = detect_cli_agent_key(&cmd);
    let clean_model = model
        .map(str::trim)
        .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("default"));
    let clean_effort = effort
        .map(str::trim)
        .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"));

    if let Some(m) = clean_model {
        // ZCode selects models inside the TUI via `/model` and rejects `--model` on startup.
        let accepts_model_flag = key != "zcode";
        let has_model = cmd.iter().any(|a| a == "--model" || a.starts_with("--model=") || a == "-m");
        if accepts_model_flag && !has_model {
            let effective_model = if key == "cursor" {
                format_cursor_cli_model(m, clean_effort)
            } else {
                m.to_owned()
            };
            cmd.push("--model".into());
            cmd.push(effective_model);
        }
    }

    if let Some(eff) = clean_effort {
        match key.as_str() {
            "claude" => {
                if !cmd.iter().any(|a| a == "--effort" || a.starts_with("--effort=")) {
                    cmd.push("--effort".into());
                    cmd.push(eff.to_owned());
                }
            }
            "grok" => {
                if !cmd.iter().any(|a| {
                    a == "--reasoning-effort"
                        || a.starts_with("--reasoning-effort=")
                        || a == "--effort"
                        || a.starts_with("--effort=")
                }) {
                    cmd.push("--reasoning-effort".into());
                    cmd.push(eff.to_owned());
                }
            }
            "antigravity" => {
                let model_embeds_effort = clean_model.is_some_and(cli_model_has_embedded_effort);
                if !model_embeds_effort && !cmd.iter().any(|a| a == "--effort" || a.starts_with("--effort=")) {
                    cmd.push("--effort".into());
                    cmd.push(eff.to_owned());
                }
            }
            "codex" => {
                if !cmd.iter().any(|a| a.contains("model_reasoning_effort")) {
                    cmd.push("-c".into());
                    cmd.push(format!("model_reasoning_effort={eff}"));
                }
            }
            _ => {}
        }
    }
    cmd
}

fn append_cli_agent_task(mut cmd: Vec<String>, task: Option<&str>) -> Vec<String> {
    let Some(t) = task.map(str::trim).filter(|t| !t.is_empty()) else {
        return cmd;
    };
    match detect_cli_agent_key(&cmd).as_str() {
        "antigravity" => {
            let has_prompt_flag = cmd.iter().any(|a| {
                matches!(a.as_str(), "-i" | "--prompt-interactive" | "-p" | "--print" | "--prompt")
                    || a.starts_with("--prompt-interactive=")
                    || a.starts_with("--print=")
                    || a.starts_with("--prompt=")
            });
            if !has_prompt_flag {
                cmd.push("--prompt-interactive".into());
                cmd.push(t.to_owned());
            }
        }
        // ZCode reads its first word as a command, not a message: given one, it won't start.
        "zcode" => {}
        _ => cmd.push(t.to_owned()),
    }
    cmd
}

#[cfg(test)]
fn build_cli_agent_argv(cmd: Vec<String>, model: Option<&str>, effort: Option<&str>, task: Option<&str>) -> Vec<String> {
    append_cli_agent_task(apply_cli_agent_flags(cmd, model, effort), task)
}

/// `cmd` in the person's shell, after their rc files (and so their PATH). `stay`: the
/// shell stays after it (a tab); else the shell becomes it, so its pane ends with it.
fn unix_agent_argv(sh: String, cmd: Vec<String>, login: bool, stay: bool) -> Vec<String> {
    let name = std::path::Path::new(&sh).file_name().and_then(|s| s.to_str());
    if !matches!(name, Some("sh" | "bash" | "zsh" | "dash" | "ksh" | "fish")) {
        if !stay {
            return cmd;
        }
        // Other shells cannot parse our wrapper: sh runs the command on the app's PATH, which the
        // installed check searches when the shell can't run it (`programs::installed_here`),
        // then the person's shell takes over.
        let path = std::env::var("PATH").map(|p| format!("PATH='{}' ", p.replace('\'', "'\\''"))).unwrap_or_default();
        let mut run = vec!["/bin/sh".into(), "-c".into(), format!("{path}\"$@\"; exec \"$0\" -i"), sh];
        run.extend(cmd);
        return run;
    }
    let fish = name == Some("fish");
    let script = match (fish, login, stay) {
        (true, true, true) => "command $argv[2..]; exec $argv[1] -li",
        (true, false, true) => "command $argv[2..]; exec $argv[1] -i",
        (false, true, true) => "\"$@\"; exec \"$0\" -li",
        (false, false, true) => "\"$@\"; exec \"$0\" -i",
        (true, _, false) => crate::remote_shell::FISH_EXEC,
        (false, _, false) => crate::remote_shell::POSIX_EXEC,
    };
    let mut run = vec![sh.clone(), if login { "-lic" } else { "-ic" }.into(), script.into(), sh];
    run.extend(cmd);
    run
}

/// A terminal that ended within 2 s, with an error. A split's wrapper that can't find its
/// program says so only after the person's shell config, however long that took.
fn launch_failure(record: &Value, output: impl FnOnce() -> String) -> Option<String> {
    let code = record["exit_code"].as_i64().filter(|c| *c != 0)?;
    let elapsed = record["finished_ms"].as_u64()?.checked_sub(record["created_ms"].as_u64()?)?;
    if record["reason"].as_str() != Some("exited") || (elapsed > 2000 && code != 127) {
        return None;
    }
    if elapsed > 2000 && !crate::remote_shell::cannot_start(record) {
        return None;
    }
    let output = output();
    let lines = output.lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>();
    let tail = lines[lines.len().saturating_sub(5)..].join("\n");
    Some(if tail.is_empty() { format!("Exit code {code}") } else { format!("Exit code {code}\n{tail}") })
}

fn acp_login_command(agent_key: &str) -> Option<&'static [&'static str]> {
    match agent_key.trim().to_ascii_lowercase().as_str() {
        "cursor" | "cursor-agent" => Some(&["cursor-agent", "login"]),
        "grok" => Some(&["grok", "login"]),
        // Interactive `claude` handles both first-time onboarding (theme selection + login) and `/login`.
        "claude" | "claude-code" => Some(&["claude"]),
        "codex" => Some(&["codex", "login"]),
        "copilot" | "github-copilot" => Some(&["copilot", "login"]),
        "kimi" | "kimi-code" => Some(&["kimi", "login"]),
        "qwen" | "qwen-code" => Some(&["qwen"]),
        "pi" | "pi-acp" => Some(&["pi"]),
        _ => None,
    }
}

fn acp_agent_identity(record: &Value) -> (String, String) {
    let raw = record
        .get("agent")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            record
                .get("argv")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .map(|s| s.rsplit(['/', '\\']).next().unwrap_or(s).trim())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("agent");
    let lower = raw.to_ascii_lowercase();
    let display = match lower.as_str() {
        "cursor" | "cursor-agent" => "Cursor".to_string(),
        "grok" => "Grok".to_string(),
        "claude" | "claude-code" => "Claude".to_string(),
        "codex" => "Codex".to_string(),
        "copilot" | "github-copilot" => "Copilot".to_string(),
        "kimi" | "kimi-code" => "Kimi".to_string(),
        "qwen" | "qwen-code" => "Qwen".to_string(),
        "opencode" => "OpenCode".to_string(),
        "agy" | "antigravity" => "Antigravity".to_string(),
        "pi" | "pi-acp" => "Pi".to_string(),
        _ => {
            let mut chars = raw.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => "Agent".to_string(),
            }
        }
    };
    (lower, display)
}

fn is_acp_auth_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("authentication required")
        || lower.contains("auth_required")
        || lower.contains("cursor_login")
        || lower.contains("cursor-agent login")
        || lower.contains("grok login")
        || lower.contains("agent login")
        || lower.contains("onboarding is incomplete")
        || lower.contains("please run /login")
        || lower.contains("not logged in")
        || lower.contains("login required")
        || lower.contains("please log in")
        || lower.contains("please login")
        || lower.contains("sign in required")
        || lower.contains("session expired")
        || lower.contains("unauthenticated")
        || lower.contains("unauthorized")
        || (lower.contains("-32000") && (lower.contains("auth") || lower.contains("login")))
}

fn extract_acp_error_message(read: &Value) -> Option<String> {
    if let Some(entries) = read.get("entries").and_then(Value::as_array) {
        for entry in entries.iter().rev() {
            if entry.get("kind").and_then(Value::as_str) == Some("error")
                && let Some(msg) = entry.get("message").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            {
                return Some(msg.to_string());
            }
        }
    }
    read.get("text")
        .and_then(Value::as_str)
        .and_then(|t| t.lines().rev().map(str::trim).find(|l| !l.is_empty()))
        .map(str::to_string)
}

fn acp_launch_failure_toast_spec(record: &Value, error_msg: Option<&str>, is_zh: bool, is_remote: bool) -> Value {
    let (agent_key, display_name) = acp_agent_identity(record);
    let raw_err = error_msg.map(str::trim).filter(|s| !s.is_empty()).unwrap_or_default();
    if is_acp_auth_error(raw_err) {
        let login_cmd = acp_login_command(&agent_key);
        let cmd_text = login_cmd.map(|c| c.join(" "));
        let is_claude = matches!(agent_key.as_str(), "claude" | "claude-code");
        let is_claude_onboarding = is_claude && raw_err.to_ascii_lowercase().contains("onboarding");
        let title = if is_claude {
            if is_zh {
                "Claude 需要先在 CLI 中完成登录".to_string()
            } else if is_claude_onboarding {
                "Claude CLI setup & login required".to_string()
            } else {
                "Claude CLI login required".to_string()
            }
        } else if is_zh {
            format!("{display_name} 需要先登录")
        } else {
            format!("{display_name} login required")
        };
        let body = if is_claude_onboarding {
            if is_zh {
                "首次启动需先在 Claude CLI 中选择主题并完成登录，完成后再使用 ACP 模式。".to_string()
            } else {
                "First-time setup requires choosing a theme and signing in via Claude CLI before using ACP.".to_string()
            }
        } else if is_claude {
            if is_zh {
                "Claude 尚未登录，请先打开 Claude CLI 完成登录（或运行 /login）后再试。".to_string()
            } else {
                "Not logged in. Open Claude CLI to sign in, then try ACP mode again.".to_string()
            }
        } else {
            match (&cmd_text, is_zh) {
                (Some(cmd), true) => format!("尚未完成登录认证，请先运行 `{cmd}` 完成登录后重试。"),
                (Some(cmd), false) => format!("Authentication required. Run `{cmd}` to sign in, then try again."),
                (None, true) => format!("尚未完成登录认证，请先完成 {display_name} 登录后再启动。"),
                (None, false) => format!("Authentication required. Sign in to {display_name}, then try again."),
            }
        };
        let mut note = json!({
            "title": title,
            "body": body,
            "level": "warning",
            "timeout": 15000,
        });
        if let Some(cmd) = login_cmd
            && !is_remote
        {
            let tab_name = if is_claude { "Claude CLI".to_string() } else { format!("{display_name} Login") };
            let mut args = json!({
                "argv": cmd,
                "name": tab_name,
                "focus": true,
            });
            if let Some(cwd) = record.get("cwd").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                args["folder"] = json!(cwd);
            }
            let cmd_display = cmd.join(" ");
            note["actionLabel"] = json!(if is_claude {
                if is_zh { "打开 Claude CLI" } else { "Open Claude CLI" }
            } else if is_zh {
                "打开终端登录"
            } else {
                "Sign in"
            });
            note["actionTooltip"] = json!(if is_zh {
                format!("打开终端运行 {cmd_display}")
            } else {
                format!("Open terminal to run {cmd_display}")
            });
            note["buttonAction"] = json!({ "name": "tab.new", "args": args });
        }
        return json!({ "kind": "toast", "width": 460, "notification": note });
    }

    let title = if is_zh {
        format!("{display_name} ACP 启动失败")
    } else {
        format!("{display_name} failed to start")
    };
    let lower = raw_err.to_ascii_lowercase();
    let body = if lower.contains("timed out") {
        if is_zh {
            format!("启动超时：{raw_err}")
        } else {
            raw_err.to_string()
        }
    } else if !raw_err.is_empty() {
        let head = raw_err.lines().next().unwrap_or(raw_err).trim();
        let stderr_detail = raw_err
            .split_once("\nstderr:\n")
            .and_then(|(_, rest)| rest.lines().map(str::trim).find(|l| !l.is_empty()));
        match stderr_detail {
            Some(detail) if !head.contains(detail) => format!("{head}\n{detail}"),
            _ => head.to_string(),
        }
    } else if is_zh {
        "ACP 进程未能完成初始化，请检查该工具是否已安装并可用。".to_string()
    } else {
        "ACP process failed to initialize. Check that the tool is installed and signed in.".to_string()
    };
    json!({
        "kind": "toast",
        "width": 440,
        "notification": {
            "title": title,
            "body": body,
            "level": "error",
            "timeout": 10000,
        }
    })
}

/// The shipped layouts (defaults/layouts): `main` is Herdr's window (spaces
/// sidebar, tab bar).
const LAYOUTS: &[(&str, &str)] = &[
    ("main", include_str!("../defaults/layouts/main.json")),
    ("terminals", include_str!("../defaults/layouts/terminals.json")),
    ("win98", include_str!("../defaults/layouts/win98.json")),
];

/// Pictures shipped layouts name as their `preview`, written beside them.
const LAYOUT_PREVIEWS: &[(&str, &str)] = &[("win98.svg", include_str!("../defaults/layouts/win98.svg"))];

pub fn shipped_layouts() -> Vec<&'static str> {
    LAYOUTS.iter().map(|(n, _)| *n).collect()
}

fn shipped_layout(name: &str) -> &'static str {
    LAYOUTS.iter().find(|(n, _)| *n == name).unwrap_or(&LAYOUTS[0]).1
}

/// A layout as shipped (main for names Herdr doesn't ship).
fn default_layout(name: &str) -> Node {
    serde_json::from_str(shipped_layout(name)).expect("defaults/layouts are valid")
}

fn layout_path(name: &str) -> PathBuf {
    file(&format!("layouts/{name}.json"))
}

/// Layout names on disk, in order: main first, then the rest alphabetically.
/// A layout whose mods are gone (Zen after the update) isn't offered;
/// `layout.switch {name}` still reaches it.
pub(crate) fn layout_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(file("layouts"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").map(str::to_owned))
        .filter(|n| missing_mods(n).is_empty())
        .collect();
    names.sort_by_key(|n| (n != "main", n.clone()));
    names
}

fn state_path(name: &str) -> PathBuf {
    file(&format!("layouts/.state/{name}.json"))
}

/// The clicks on a layout (layout_sync.rs), none if unreadable.
fn read_state(name: &str) -> layout_sync::State {
    std::fs::read_to_string(state_path(name)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn state_text(s: &layout_sync::State) -> String {
    serde_json::to_string_pretty(s).unwrap_or_default() + "\n"
}

/// Where to set `path` aside: `<path>.<tag>-<time>`, with `-2`, `-3` ... when
/// that's taken, so an older one is never replaced.
pub(crate) fn aside(path: &std::path::Path, tag: &str) -> PathBuf {
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    (1..).map(|i| path.with_file_name(if i == 1 { format!("{name}.{tag}-{stamp}") } else { format!("{name}.{tag}-{stamp}-{i}") })).find(|p| !p.exists()).unwrap_or_else(|| path.to_path_buf())
}

/// Writes through a temporary file and a rename, so a reader never sees half
/// a file. Says whether it worked.
fn write_atomic(path: &std::path::Path, text: &str) -> bool {
    match crate::persist::write_atomic(path, text) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!("cannot write {}: {error}", path.display());
            false
        }
    }
}

/// The mods a layout file names that aren't in mods/ (frame mods are always there).
fn missing_mods(name: &str) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(o) => o.iter().for_each(|(k, v)| match v {
                Value::String(s) if k == "mod" => out.push(s.clone()),
                _ => walk(v, out),
            }),
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let Some(layout) = std::fs::read_to_string(layout_path(name)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { return vec![] };
    let mut used = Vec::new();
    walk(&layout, &mut used);
    used.sort();
    used.dedup();
    used.retain(|m| !m.starts_with("frame-") && !mods::mods_dir().join(m).is_dir());
    used
}

fn install_layouts() {
    if let Err(e) = mods::sync_layouts(&mods::app_dir(), LAYOUTS) {
        tracing::warn!("cannot install layouts: {e}");
    }
    for (name, text) in LAYOUT_PREVIEWS {
        let _ = std::fs::write(file(&format!("layouts/{name}")), text);
    }
}

fn clone_layout(name: &str, to: &str) -> std::io::Result<()> {
    if !mods::valid_name(name) || !mods::valid_name(to) {
        return Err(std::io::Error::other("names use letters, digits, - or _"));
    }
    let mut node: Node = serde_json::from_str(&std::fs::read_to_string(layout_path(name))?)?;
    node.cloned_from = Some(crate::layout::ClonedFrom { name: name.into(), version: env!("CARGO_PKG_VERSION").into() });
    let text = layout_sync::text_of(&node);
    use std::io::Write;
    let mut dest = std::fs::OpenOptions::new().write(true).create_new(true).open(layout_path(to))?;
    let result = (|| {
        dest.write_all(text.as_bytes())?;
        mods::copy_layout_state(&mods::app_dir(), name, to)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(layout_path(to));
        let _ = std::fs::remove_file(state_path(to));
    }
    result
}

struct Term {
    view: Entity<TerminalView>,
    address: String,
    focus: FocusHandle,
    _sub: Subscription,
}

enum TerminalChange {
    Keep { space: String, tab: String, pane: String, name: String, target: Option<String>, axis: Axis, create_space: Option<(String, Option<String>)>, focus: bool },
    Park,
}

struct PendingTerminalChange {
    change: TerminalChange,
    reply: std::sync::mpsc::Receiver<Result<(), String>>,
}

/// The slot of a terminal shown in a pane in place of its own (`<pane>#swap`).
const SWAP: &str = "#swap";

/// The share of the script VM's heap ceiling past which a mod edit starts a
/// new VM instead of reloading into the old one (`files_changed`).
const RESTART_MODS_AT: f64 = 0.75;

/// QuickJS reports allocation failures both as exceptions and as host errors.
fn out_of_memory(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        let message = cause.to_string();
        message.contains("out of memory") || message.contains("Allocation failed while creating object")
    })
}

struct Copy {
    inst: Instance,
    /// Its number for commands (`mods::prepare_load`); 0 if it never loaded.
    id: u64,
    root: Option<Entity<ShellRoot>>,
    _watch: Option<Watcher>,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum OverlayKind {
    Dialog,
    Popup,
    Toast,
    /// Non-blocking floating card (e.g. polish progress) anchored cleanly without stealing focus.
    Float,
    /// Stays until closed, moves where it's dropped, comes to the front when
    /// pressed (`movable.rs`). Never holds the keyboard on its own.
    Window,
}

impl OverlayKind {
    /// Dialogs and popups hold the keyboard while open (Esc closes them).
    fn modal_keys(self) -> bool {
        matches!(self, OverlayKind::Dialog | OverlayKind::Popup)
    }
}

struct Overlay {
    id: String,
    kind: OverlayKind,
    slot: String,
    at: Point<Pixels>,
    /// As designed; drawn at the current zoom. Up to 1: a share of the window.
    size: Size<f32>,
    expires: Option<Instant>,
    focus: FocusHandle,
    /// Blocks instead of one mod (terminals too), ids prefixed with the overlay's.
    layout: Option<Node>,
    /// `at: "top"`: centered, this far below the window's top.
    top: Option<f32>,
    /// `at: "bottom"`: centered, this far above the window's bottom.
    bottom: Option<f32>,
    /// As tall as its content (size.height is the most).
    fit: bool,
    /// A click beside it doesn't close it (the first-run welcome).
    modal: bool,
    /// `frame: "none"`: no border, corners, shadow or background; the mod draws its own.
    bare: bool,
    /// A window: where its top left is (None: centered) and its name (`key`).
    place: Option<Point<Pixels>>,
    key: Option<String>,
    /// Resizable floating window (`kind: "window"`, `resizable: true`).
    resizable: bool,
    min_size: Size<f32>,
    /// The app's own screen (a `frame-` mod: What's new, the welcome): only
    /// its own close ends it, never a layout switch.
    frame: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PtyView {
    Terminal,
    Peek,
    Split,
}

impl PtyView {
    fn has_chat(self) -> bool {
        self != Self::Terminal
    }
}

struct Drag {
    container: String,
    index: usize,
    axis: Axis,
}

#[derive(Default)]
struct Watched {
    settings: Option<SystemTime>,
    keys: Option<SystemTime>,
    programs: Option<SystemTime>,
}

pub struct AppWindow {
    core: Arc<Core>,
    runtime: Option<Rc<ShellRuntime>>,
    restarting_mods: bool,
    load_recovery: Option<Instant>,
    failed_loads: HashSet<String>,
    mod_stamps: RefCell<HashMap<String, crate::files::ModStamp>>,
    chrome: Node,
    /// Which layout `chrome` is (`layouts/<name>.json`).
    layout_name: String,
    /// The agent an `{ "agent": "focused" }` block shows (by address); any core
    /// terminal, so sub-agents outside workspaces work too.
    agent: Option<String>,
    /// The agent view that has the keyboard, so it's only taken on change.
    agent_focused: Option<String>,
    /// Panes showing another terminal for now (pane → address), e.g. a sub-agent
    /// looked at in place of its parent. Not saved; the pane keeps its own.
    swapped: HashMap<String, String>,
    float_drag: Option<floats::FloatDrag>,
    pane_drag: Option<pane_drag::PaneDrag>,
    pane_grip_hover: Option<String>,
    /// Each pane's top row the grip sits centered in: its top header, else a strip.
    pane_grip_rows: RefCell<HashMap<String, f32>>,
    /// A window (`kind: "window"` overlay) being pressed or dragged.
    win_drag: Option<movable::WinDrag>,
    float_anims: HashMap<String, floats::FloatAnim>,
    float_reveal: HashMap<String, floats::Reveal>,
    float_hover: HashSet<String>,
    /// Bumped on every hover change, so a delayed leave knows it's still current.
    float_leave: HashMap<String, u64>,
    model: Model,
    /// Terminal views by block id (panes and chrome terminal blocks).
    terms: HashMap<String, Term>,
    /// Mod copies by slot (block id, `<stack>#header`, or `overlay:<id>`).
    copies: HashMap<String, Copy>,
    overlays: Vec<Overlay>,
    folders: BTreeMap<String, Found>,
    /// Mods placed once; later the layout decides where (or whether) they show.
    seen: BTreeSet<String>,
    bounds: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    hidden_fit: pane_size::HiddenFit,
    drag: Option<Drag>,
    // Local divider positions, independent of the shared tab layout.
    split_ratios: HashMap<String, f32>,
    split_drag: Option<String>,
    written_layout: String,
    /// The shown layout as its file has it; `chrome` is this plus the clicks
    /// (layout_sync.rs).
    file_chrome: Node,
    written_state: String,
    picked_theme: Option<crate::layout::ThemeChoice>,
    /// Whether the shown layout's file read and parsed (or is simply
    /// missing): a broken one is never written over.
    layout_file_ok: bool,
    written_view: String,
    /// settings.json: zoom and sounds.
    person: settings::Person,
    /// What the last command made or why it didn't (for callers that wait for it).
    reply: Option<Value>,
    /// The `where` label last written per terminal address.
    written_where: HashMap<String, String>,
    /// `herdr.seen` turns written but not yet back from the core.
    written_seen: HashMap<String, u64>,
    /// Agents the person is looking at, and the turn they were shared as seen at.
    looked: HashMap<String, u64>,
    watched: Watched,
    /// Core's terminal and headless ACP agent records by address.
    live: HashMap<String, Value>,
    /// Mounted ACP sessions that finished externally and stay open read-only until closed.
    ended_acp: HashMap<String, Value>,
    /// Deterministic order matching the last `terminals_listed` batch.
    live_order: Vec<String>,
    /// PTY addresses mapped to the root shell PID that has hosted a distinct child foreground PID.
    shell_child_seen: HashMap<String, u64>,
    /// Live CLI agent PTYs already routed for their observed `(space_id, cwd)`,
    /// cleared when returning to shell, trashed, or moved to a different space.
    routed_cli_agents: HashMap<String, (String, String)>,
    /// Headless ACP agent currently shown inside the `terminal-peek` dialog overlay.
    peeked_agent: Option<String>,
    /// True when the right side-chat panel was auto-retracted because the focused agent has no side-chats.
    side_panel_auto_hidden: bool,
    /// Which sidebar/work target F2 rename acts on (`Tab`, `Space`, or `Agent`).
    rename_focus: RenameFocus,
    /// Manual status overrides (`herdr.status`), keyed by terminal/agent address.
    manual_statuses: HashMap<String, ManualStatus>,
    /// Latched `"blocked"` ("Needs you") holds: once an agent is judged `"blocked"`, its internal
    /// and sidebar status stays locked until the user performs a concrete operation or manually changes status.
    blocked_holds: HashMap<String, BlockedHold>,
    /// Per-agent timestamp of the latest concrete user operation (prompt submit, permission decision, interrupt, review/handoff delivery).
    user_action_at: HashMap<String, Instant>,
    /// Recently written `herdr.name` labels awaiting Core echo so in-flight listings don't revert renames.
    pending_names: HashMap<String, (String, Instant)>,
    /// Recently written `herdr.trashed` labels awaiting Core echo so in-flight listings don't revert trash/restore.
    pending_trash: HashMap<String, (String, Instant)>,
    /// Recently unbound main agents awaiting Core echo so in-flight listings don't flash stale `pair.*` labels / `pair-pending` rows.
    pending_pair_unbind: HashMap<String, (Option<String>, Instant)>,
    /// Cached async semantic arbitration verdicts for non-OSC-7501 PTY CLI agents.
    ai_terminal_states: HashMap<String, AiTerminalVerdict>,
    /// Last `output_at` timestamp already acknowledged as seen by the user per terminal, preventing late AI `"done"` verdicts from re-marking read turns.
    acknowledged_output_at: HashMap<String, Instant>,
    /// Deferred alerts queued from async AI status callbacks to be presented on the next window tick.
    pending_ai_alerts: Vec<(String, model::Alert)>,
    /// PTY addresses currently awaiting an in-flight `ai.classify_terminal_state` RPC.
    ai_inflight: HashSet<String>,
    polish_inflight: HashSet<String>,
    polish_seq: u64,
    polish_progress: Option<PolishProgress>,
    polish_undo: HashMap<String, PolishUndo>,
    predict_inflight: HashSet<String>,
    predict_seq: u64,
    predict_session: Option<PredictSession>,
    /// Occupied `prompt.polish` chord already warned about when no fallback was available.
    polish_conflict_notified: Option<String>,
    /// Monotonic counter for `keys.reassigned` notifications sent to mods (e.g. Settings).
    keys_reassigned_seq: u64,
    /// Deferred conflict dialog captured during startup before layout/theme initialization.
    pending_polish_conflict: Option<crate::keys::PolishShortcutResolution>,
    /// Per-terminal throttle timestamp for semantic status arbitration.
    ai_last_attempt: HashMap<String, Instant>,
    /// Agent/terminal addresses currently awaiting an in-flight `ai.summarize_agent` RPC.
    ai_digest_inflight: HashSet<String>,
    /// Last conversation activity watermark attempted for automatic `ai.summarize_agent` refresh.
    ai_digest_attempted: HashMap<String, DigestWatermark>,
    /// Last terminal title observed while a PTY was running a CLI agent,
    /// used to clear stale CLI titles when returning to a shell without title hooks.
    last_agent_titles: HashMap<String, String>,
    /// Backoff deadline when local Core AI is unconfigured or disabled.
    ai_unavailable_until: Option<Instant>,
    /// Last interface language pushed to each connected core (`""` = local, else remote machine name).
    synced_ai_language: HashMap<String, settings::Language>,
    /// Machines whose Drove agent/model cache has already been checked (and pre-warmed if missing) this session.
    warmed_drove_probe: HashSet<String>,
    /// Monotonic counter for `files.open` requests routed to the Files panel.
    file_open_seq: u64,
    /// Monotonic counter for `files.new_file` / `files.new_folder` requests routed to the Files panel.
    file_create_seq: u64,
    /// Monotonic counter for `files.rename` requests routed to the Files panel.
    file_rename_seq: u64,
    /// Monotonic counter for `files.delete` requests routed to the Files panel.
    file_delete_seq: u64,
    listed_once: bool,
    /// Live folders by address (from the shell process).
    cwds: HashMap<String, String>,
    /// When each terminal's repo and branch were last read, and what it was doing.
    folders_checked: HashMap<String, FolderCheck>,
    /// When Herdr started each terminal: a listing already in flight can't know them yet.
    born: RefCell<HashMap<String, Instant>>,
    /// Connection epoch: ignore replies from an old connection.
    core_generation: u64,
    checking_closed: bool,
    documents_watching: bool,
    draining: bool,
    changing_terminals: HashSet<String>,
    /// Closed terminals stay excluded until kill completes and a listing drops them.
    closing_terminals: HashMap<String, bool>,
    pending_terminals: std::collections::BTreeMap<String, PendingTerminalChange>,
    /// Each machine owns a document; the empty key is this core.
    documents: std::collections::BTreeMap<String, crate::mirror_sync::Slot>,
    initial_view: Option<crate::mirror::View>,
    pointer: Point<Pixels>,
    /// Where a press on a `window_drag` node started, until it moves the window.
    drag_from: Option<Point<Pixels>>,
    titlebar_applied: Option<(crate::layout::Titlebar, Option<[f32; 2]>)>,
    blur_applied: bool,
    focused_pane: Option<String>,
    /// The mod block holding the keyboard for directional navigation.
    focused_block: Option<String>,
    synced_model_pane: Option<String>,
    /// A terminal block in a window (an overlay's layout) holding the keyboard.
    /// `focused()` reports it like a layout terminal block; the focused pane stays.
    window_terminal: Option<String>,
    /// Whether the last sync showed the tab, to hand it the keyboard back when a stack shows it again.
    tab_shown: bool,
    pane_history: Vec<String>,
    window_active: bool,
    /// When the window last lost OS focus, for away-return Catch-up Briefing detection.
    blurred_at: Option<Instant>,
    /// Agent/terminal statuses snapshotted at blur time to count new changes while away.
    away_statuses: HashMap<String, String>,
    /// The system's appearance; a layout with a light and a dark theme follows it.
    system_dark: bool,
    /// The OS tells us when files change (`files.rs`); else the disk is polled.
    file_events: Option<crate::files::FileEvents>,
    polls: u64,
    /// The downloaded update the frame's pill offers, and the one closed for now.
    /// What's waiting, in words (`update_label`).
    update_ready: Option<String>,
    #[allow(dead_code)]
    update_dismissed: Option<String>,
    core_update_error_dismissed: Option<String>,
    #[allow(dead_code)]
    update_success: bool,
    update_status: String,
    focus: FocusHandle,
    _tasks: Vec<Task<()>>,
    /// Gives the keyboard back when what had it leaves the screen (`restore_focus`).
    _focus_lost: Option<Subscription>,
    /// Remembers where the window is (`place.rs`); the write waiting to settle.
    _place: Option<Subscription>,
    place_write: Option<Task<()>>,
}

impl AppWindow {
    pub fn new(core: Arc<Core>, requests: async_channel::Receiver<Request>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dev_defaults = mods::dev_defaults_dir();
        let file_events = crate::files::watch(&mods::app_dir(), dev_defaults.as_deref(), #[cfg(test)] cx.background_executor().clone());
        Self::with_file_events(core, requests, file_events, window, cx)
    }

    fn with_file_events(core: Arc<Core>, requests: async_channel::Receiver<Request>, file_events: Option<crate::files::FileEvents>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let runtime = ShellRuntime::new(cx).map_err(|e| tracing::error!("script runtime failed, mods are off: {e:#}")).ok();
        if let Some(runtime) = &runtime {
            runtime.set_shared_module_root("@herdr/shared", mods::shared_dir());
            if let Some(events) = &file_events {
                runtime.set_source_revision_provider(events.revision_provider());
            }
        }
        mods::note_fonts(cx);
        let seen = std::fs::read_to_string(file("seen.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let mut w = AppWindow {
            core,
            runtime,
            restarting_mods: false,
            load_recovery: None,
            failed_loads: HashSet::new(),
            mod_stamps: RefCell::new(HashMap::new()),
            chrome: default_layout("main"),
            layout_name: "main".into(),
            agent: None,
            agent_focused: None,
            swapped: HashMap::new(),
            float_drag: None,
            pane_drag: None,
            pane_grip_hover: None,
            pane_grip_rows: RefCell::default(),
            win_drag: None,
            float_anims: HashMap::new(),
            float_reveal: HashMap::new(),
            float_hover: HashSet::new(),
            float_leave: HashMap::new(),
            model: Model::default(),
            terms: HashMap::new(),
            copies: HashMap::new(),
            overlays: Vec::new(),
            folders: mods::scan().into_iter().map(|f| (f.id.clone(), f)).collect(),
            seen,
            bounds: Default::default(),
            hidden_fit: Default::default(),
            drag: None,
            split_ratios: HashMap::new(),
            split_drag: None,
            written_layout: String::new(),
            file_chrome: default_layout("main"),
            written_state: String::new(),
            picked_theme: None,
            layout_file_ok: true,
            written_view: String::new(),
            person: settings::Person::default(),
            reply: None,
            written_where: HashMap::new(),
            written_seen: HashMap::new(),
            looked: HashMap::new(),
            watched: Watched::default(),
            live: HashMap::new(),
            ended_acp: HashMap::new(),
            live_order: Vec::new(),
            shell_child_seen: HashMap::new(),
            routed_cli_agents: HashMap::new(),
            peeked_agent: None,
            side_panel_auto_hidden: false,
            rename_focus: RenameFocus::Tab,
            manual_statuses: HashMap::new(),
            blocked_holds: HashMap::new(),
            user_action_at: HashMap::new(),
            pending_names: HashMap::new(),
            pending_trash: HashMap::new(),
            pending_pair_unbind: HashMap::new(),
            ai_terminal_states: HashMap::new(),
            acknowledged_output_at: HashMap::new(),
            pending_ai_alerts: Vec::new(),
            ai_inflight: HashSet::new(),
            polish_inflight: HashSet::new(),
            polish_seq: 0,
            polish_progress: None,
            polish_undo: HashMap::new(),
            predict_inflight: HashSet::new(),
            predict_seq: 0,
            predict_session: None,
            polish_conflict_notified: None,
            keys_reassigned_seq: 0,
            pending_polish_conflict: None,
            ai_last_attempt: HashMap::new(),
            ai_digest_inflight: HashSet::new(),
            ai_digest_attempted: HashMap::new(),
            last_agent_titles: HashMap::new(),
            ai_unavailable_until: None,
            synced_ai_language: HashMap::new(),
            warmed_drove_probe: HashSet::new(),
            file_open_seq: 0,
            file_create_seq: 0,
            file_rename_seq: 0,
            file_delete_seq: 0,
            listed_once: false,
            cwds: HashMap::new(),
            folders_checked: HashMap::new(),
            born: RefCell::new(HashMap::new()),
            core_generation: 0,
            checking_closed: false,
            documents_watching: false,
            draining: false,
            changing_terminals: HashSet::new(),
            closing_terminals: HashMap::new(),
            pending_terminals: Default::default(),
            documents: {
                let mut local = crate::mirror_sync::Slot::default();
                local.connection(true, None, None);
                [(String::new(), local)].into()
            },
            initial_view: std::fs::read_to_string(file("view.json")).ok().and_then(|s| serde_json::from_str(&s).ok()),
            pointer: Point::default(),
            drag_from: None,
            titlebar_applied: None,
            // Windows open opaque: leave the platform alone until a layout asks for blur.
            blur_applied: false,
            focused_pane: None,
            focused_block: None,
            synced_model_pane: None,
            window_terminal: None,
            tab_shown: true,
            pane_history: Vec::new(),
            window_active: true,
            blurred_at: None,
            away_statuses: HashMap::new(),
            system_dark: is_dark(window.appearance()),
            file_events,
            polls: 0,
            update_ready: None,
            update_dismissed: None,
            core_update_error_dismissed: None,
            update_success: false,
            update_status: String::new(),
            focus: cx.focus_handle(),
            _tasks: Vec::new(),
            _focus_lost: None,
            _place: None,
            place_write: None,
        };
        w._focus_lost = Some(cx.on_focus_lost(window, |this, window, cx| this.restore_focus(window, cx)));
        w._place = Some(cx.observe_window_bounds(window, |this, window, cx| {
            if let Some(t) = crate::place::changed(window, cx) {
                this.place_write = Some(t);
            }
        }));
        let closing = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            // macOS: the red button hides the app instead, so alerts keep ringing;
            // the Dock icon or a new launch brings it back, Cmd+Q quits.
            if cfg!(target_os = "macos") {
                cx.hide();
                return false;
            }
            let _ = closing.update(cx, |this, cx| {
                this.drain_documents(window, cx);
                this.close_mods_now(std::time::Instant::now() + Duration::from_millis(250), window, cx);
            });
            crate::place::save(window, cx);
            true
        });
        settings::install_themes();
        crate::programs::install_icons();
        w.reload_config(window, cx);
        install_layouts();
        let name = mods::shared("layout").and_then(|v| v.as_str().map(str::to_owned)).filter(|n| layout_path(n).exists());
        // A layout whose mods are gone (Zen, T4, ADE after the update took
        // theirs) starts on Herdr's instead of a wall of "did not load".
        let gone = name.as_deref().map(missing_mods).unwrap_or_default();
        w.load_layout(if gone.is_empty() { name.as_deref().unwrap_or("main") } else { "main" });
        #[cfg(target_os = "macos")]
        crate::macos::refresh_menus(cx);
        w.apply_look(window, cx);
        w.show_layout_notes(window, cx);
        if let Some(conflict) = w.pending_polish_conflict.take() {
            w.show_polish_shortcut_conflict_dialog(conflict, window, cx);
        }
        if let (Some(n), false) = (&name, gone.is_empty()) {
            let note = json!({ "title": format!("{n} needs mods that aren't here"), "body": format!("Showing Herdr instead. Missing: {}. Your {n} layout file is still there.", gone.join(", ")), "level": "info", "timeout": 12000 });
            w.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": note }), window, cx);
        }

        w._tasks.push(cx.spawn_in(window, async move |this, cx| {
            loop {
                if this.update_in(cx, |this, window, cx| this.poll(window, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(400)).await;
            }
        }));
        if let Some(events) = w.file_events.clone() {
            w._tasks.push(cx.spawn_in(window, async move |this, cx| {
                while let Ok(mut changed) = events.changes.recv().await {
                    // An editor's save is several events: take them together.
                    cx.background_executor().timer(Duration::from_millis(80)).await;
                    while let Ok(more) = events.changes.try_recv() {
                        changed.extend(more);
                    }
                    if this.update_in(cx, |this, window, cx| this.files_changed(changed, window, cx)).is_err() {
                        break;
                    }
                }
            }));
        }
        w._tasks.push(cx.spawn_in(window, async move |this, cx| {
            while let Ok(req) = requests.recv().await {
                let req = match req {
                    Request::Control { cmd, reply } => {
                        if let Some(path) = cmd.get("shot").and_then(Value::as_str) {
                            if this.upgrade().is_none() {
                                break;
                            }
                            (**cx).update(crate::terminal::flush_output_clock);
                            let body = match crate::control::save_shot(
                                cx.window_handle(),
                                cx,
                                std::path::Path::new(path),
                            ) {
                                Ok(()) => json!({ "path": path }),
                                Err(error) => {
                                    json!({ "error": format!("cannot save screenshot: {error:#}") })
                                }
                            };
                            let _ = reply.send(body);
                            continue;
                        }
                        Request::Control { cmd, reply }
                    }
                    other => other,
                };
                if this.update_in(cx, |this, window, cx| this.handle(req, window, cx)).is_err() {
                    break;
                }
            }
        }));
        w._tasks.push(cx.spawn_in(window, async move |this, cx| {
            // The terminals come from the core's events (a snapshot, then each
            // change), not from listing them all every tick; machines, which
            // send no events, are asked now and then.
            let mut subscription = None;
            let mut subscribed_generation = u64::MAX;
            let mut event_lines = crate::hc::EventLines::default();
            let mut known_machines = Value::Null;
            let (mut tick, mut relist) = (0u64, false);
            loop {
                let Ok((core, generation)) = this.update(cx, |this, _| {
                    (this.core.clone(), this.core_generation)
                }) else { break };
                if generation != subscribed_generation {
                    drop(subscription.take());
                    event_lines = crate::hc::EventLines::default();
                    subscribed_generation = generation;
                    let local_core = core.clone();
                    let (sub, result) = cx.background_executor().spawn(async move {
                        let sub = local_core.subscribe().ok();
                        let result = crate::mirror_sync::round(&local_core, crate::mirror_sync::Work {
                            machine: String::new(), version: 0, write: None,
                        });
                        (sub, result)
                    }).await;
                    subscription = sub.map(|(channel, events, snapshot)| {
                        event_lines = crate::hc::EventLines::new(&snapshot);
                        (channel, events)
                    });
                    (tick, relist) = (0, true);
                    if this.update_in(cx, |this, window, cx| {
                        if generation != this.core_generation { return; }
                        this.documents.entry(String::new()).or_default().connection(true, None, None);
                        this.documents_updated(None, vec![result], window, cx);
                        this.sync(window, cx);
                    }).is_err() { break; }
                }
                let ask_machines = tick.is_multiple_of(5);
                tick += 1;
                let relisting = std::mem::take(&mut relist);
                let (sub, machines, refresh, listed, lines, machine_names) = cx.background_executor().spawn(async move {
                    // The local stream forwards remote doc events too.
                    let mut sub = subscription;
                    let (mut refresh, mut terminals) = (false, relisting);
                    if sub.is_none() && let Ok((channel, events, snapshot)) = core.subscribe() {
                        event_lines = crate::hc::EventLines::new(&snapshot);
                        sub = Some((channel, events));
                        (refresh, terminals) = (true, true);
                    }
                    let mut closed = false;
                    if let Some((channel, events)) = &sub {
                        while let Ok(event) = events.try_recv() {
                            if let crate::hc::Stream::Data(bytes) = event {
                                let pushed = event_lines.push(&bytes);
                                refresh |= pushed.docs;
                                terminals |= pushed.terminals;
                                core.credit(*channel, bytes.len());
                            } else { (refresh, closed) = (true, true); }
                        }
                    }
                    // A stream that ended is subscribed to again, with a fresh snapshot.
                    if closed { sub = None; }
                    let machines = if ask_machines || terminals { core.call("machine.list", json!({})).ok() } else { None };
                    let machines_changed = machines.as_ref().is_some_and(|m| m != &known_machines);
                    if let Some(m) = &machines { known_machines = m.clone(); }
                    let listed = (terminals || machines_changed).then(|| event_lines.live_for(&core.hello, &known_machines));
                    (sub, machines, refresh, listed, event_lines, known_machines)
                }).await;
                let watching = sub.is_some();
                subscription = sub;
                event_lines = lines;
                known_machines = machine_names;
                let (seen, resynced) = event_lines.take_seen();
                if this.update_in(cx, |this, window, cx| {
                    if generation != this.core_generation { return; }
                    // Our seen writes the core has applied (or, after a fresh
                    // snapshot, can't tell): its labels decide again.
                    if resynced {
                        this.written_seen.clear();
                    } else {
                        this.written_seen.retain(|a, w| seen.get(a).is_none_or(|s| s < w));
                    }
                    this.documents_watching = watching;
                    if watching { this.documents.entry(String::new()).or_default().connection(true, None, None); }
                    let changed = this.documents_updated(machines, vec![], window, cx);
                    match listed {
                        Some(v) => this.terminals_listed(v, window, cx),
                        None => this.tend_terminals(false, window, cx),
                    }
                    if changed { this.sync_without_marking_seen(window, cx); }
                    this.fit_hidden_tabs(window, cx);
                    this.flush_documents(refresh, window, cx);
                }).is_err() { break; }
                cx.background_executor().timer(Duration::from_millis(500)).await;
            }
        }));
        w._tasks.push(cx.spawn_in(window, async move |this, cx| {
            // Cores restart (upgrades, crashes) and their programs survive: keep
            // the panes, reconnect, reattach the same terminals.
            loop {
                let Ok(core) = this.update(cx, |this, _| this.core.clone()) else { break };
                core.closed().await;
                tracing::warn!("lost the core; reconnecting");
                let fresh = loop {
                    cx.background_executor().timer(Duration::from_millis(1000)).await;
                    if let Ok(core) = cx.background_executor().spawn(async { Core::connect() }).await {
                        break core;
                    }
                };
                if this.update(cx, |this, cx| this.reconnected(fresh, cx)).is_err() {
                    break;
                }
            }
        }));
        Self::note_core(&w.core);
        w.sync_ai_language();
        w.warm_drove_probe();
        w.sync(window, cx);
        w.restore_focus(window, cx);
        // The first time the app opens: the frame's welcome (it sets
        // "frame.welcomed" when you start or skip).
        cx.defer_in(window, |this, window, cx| this.open_kept_windows(window, cx));
        // 0.1.0 kept space colors under its own word.
        if mods::shared("space.colors").is_none()
            && let Some(c) = mods::shared("project.colors")
        {
            mods::set_shared("space.colors".into(), c);
        }
        if mods::shared("frame.welcomed").is_none() {
            cx.defer_in(window, |this, window, cx| this.open_welcome(window, cx));
        }
        w
    }

    fn open_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A window over the live app (nothing dims), centered and movable:
        // each step changes what's behind it, and a click beside it doesn't end it.
        let spec = json!({ "mod": "frame-welcome", "kind": "window", "width": 680, "height": 580 });
        self.open_overlay(mods::new_overlay_id(), spec, window, cx);
    }

    /// Tells the updater which core this is and who owns it (off the UI thread).
    fn note_core(core: &Arc<Core>) {
        mods::set_live_core(core);
        let core = core.clone();
        std::thread::spawn(move || {
            gpui_shell::warm_syntax();
            if let Ok(s) = core.call("server.status", json!({})) {
                let text = |k: &str| s.get(k).and_then(Value::as_str).map(str::to_owned);
                crate::update::set_core(text("version").map(|v| v.trim_start_matches("h2 ").trim_start_matches("hc ").to_owned()), text("installed_by"));
            }
        });
    }

    /// Pushes the user's configured interface language to the local core, which automatically
    /// replicates the shared AI configuration to every connected remote machine.
    fn sync_ai_language(&mut self) {
        let lang = self.person.language;
        if self.synced_ai_language.get("").copied() == Some(lang) {
            return;
        }
        self.synced_ai_language.insert(String::new(), lang);
        let lang_str = if lang == settings::Language::ZhCn { "zh-CN" } else { "en" };
        let core = self.core.clone();
        std::thread::spawn(move || {
            let _ = core.call("ai.settings.set", json!({ "language": lang_str }));
        });
    }

    /// Returns true when a `drove.probe` snapshot has no full probe cache yet, or has installed
    /// agents without any discovered models cached.
    fn probe_snapshot_needs_full_refresh(snap: &Value) -> bool {
        if snap.get("fullProbe").and_then(Value::as_bool) != Some(true) {
            return true;
        }
        let Some(agents) = snap.get("agents").and_then(Value::as_array) else {
            return true;
        };
        let installed: Vec<&Value> =
            agents.iter().filter(|a| a.get("installed").and_then(Value::as_bool) == Some(true)).collect();
        if installed.is_empty() {
            return false;
        }
        !installed.iter().any(|a| a.get("models").and_then(Value::as_array).is_some_and(|m| !m.is_empty()))
    }

    /// Pre-warms Drove agent & model probe caches in the background right after the app starts
    /// (and whenever a remote machine connects) when no cached full probe exists yet, so opening
    /// Settings -> Drove displays agents and models immediately.
    fn warm_drove_probe(&mut self) {
        if cfg!(test) || std::env::var_os("HERDR2_NO_AUTO_PROBE").is_some() {
            return;
        }
        let targets: Vec<String> = self
            .documents
            .iter()
            .filter(|(_, slot)| slot.connected)
            .map(|(m, _)| m.clone())
            .filter(|m| !self.warmed_drove_probe.contains(m))
            .collect();
        if targets.is_empty() {
            return;
        }
        for m in &targets {
            self.warmed_drove_probe.insert(m.clone());
        }
        for m in targets {
            let core = self.core.clone();
            std::thread::spawn(move || {
                // Defer briefly so initial window paint and terminal hydration stay completely snappy.
                std::thread::sleep(Duration::from_millis(1500));
                let mut quick_params = json!({ "refresh": false });
                if !m.is_empty() {
                    quick_params["on"] = json!(&m);
                }
                let Ok(snap) = core.call_timeout("drove.probe", quick_params, Duration::from_secs(15)) else {
                    return;
                };
                if !Self::probe_snapshot_needs_full_refresh(&snap) {
                    return;
                }
                tracing::info!(
                    "drove: warming uncached agent/model probe in background ({})",
                    if m.is_empty() { "local" } else { m.as_str() }
                );
                let mut full_params = json!({ "refresh": true });
                if !m.is_empty() {
                    full_params["on"] = json!(&m);
                }
                if let Err(err) = core.call_timeout("drove.probe", full_params, Duration::from_secs(210)) {
                    tracing::debug!(
                        "drove: background probe warm-up skipped/failed ({}): {err}",
                        if m.is_empty() { "local" } else { m.as_str() }
                    );
                }
            });
        }
    }

    fn reconnected(&mut self, core: Arc<Core>, cx: &mut Context<Self>) {
        tracing::info!("reconnected to the core");
        self.core_generation += 1;
        self.ended_acp.clear();
        self.synced_ai_language.clear();
        self.warmed_drove_probe.clear();
        self.documents_watching = false;
        for (machine, slot) in &mut self.documents {
            slot.available = false;
            slot.connected = machine.is_empty();
            slot.read_attempted = false;
            slot.pending = None;
            slot.blocked = false;
        }
        Self::note_core(&core);
        self.core = core.clone();
        self.sync_ai_language();
        self.warm_drove_probe();
        self.publish(cx);
        for t in self.terms.values() {
            t.view.update(cx, |v, cx| v.reattach(core.clone(), cx));
        }
        cx.notify();
    }

    fn report(&self, what: &str, message: &str) {
        tracing::warn!("{what}.json not applied: {message}");
        let _ = std::fs::write(file(&format!("{what}.error")), format!("{what}.json was not applied: {message}\n"));
    }

    // ---- config files ------------------------------------------------------

    /// Changes settings.json from inside the app (the zoom keys). If the file
    /// is broken mid-edit, the change applies for now without touching it.
    fn write_person(&mut self, change: impl FnOnce(&mut settings::Person), window: &mut Window, cx: &mut Context<Self>) {
        let broken = settings::load_person().is_err();
        change(&mut self.person);
        if !broken {
            if let Err(e) = settings::write_person(&self.person) {
                tracing::warn!("cannot write settings.json: {e}");
            }
            self.watched.settings = mtime(&settings::path());
        }
        self.apply_look(window, cx);
    }

    /// Runs with the shown layout's look (its root node) at the person's zoom.
    fn apply_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A layout's fonts arrive with its mod: added since the start, they load now.
        if settings::load_home_fonts(cx) {
            mods::note_fonts(cx);
        }
        let s = settings::Settings::compose(&self.person, &self.chrome.look, self.system_dark);
        let problems = s.problems();
        if !problems.is_empty() {
            self.report_layout(&problems.join("; "));
        }
        if settings::set(s) {
            for term in self.terms.values() {
                term.view.read(cx).refresh_theme();
            }
            mods::apply_theme(cx);
            self.refresh_mods(cx);
            window.refresh();
        }
        self.sync_ai_language();
    }

    fn reload_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s_time = mtime(&settings::path());
        if s_time.is_none() || s_time != self.watched.settings {
            let loaded = settings::load_person();
            match loaded {
                Ok(p) => {
                    self.person = p;
                    let _ = std::fs::remove_file(file("settings.error"));
                }
                Err(e) => self.report("settings", &e),
            }
            self.watched.settings = mtime(&settings::path());
            self.apply_look(window, cx);
        }
        let k_time = mtime(&crate::keys::path());
        if k_time.is_none() || k_time != self.watched.keys {
            let initial_keys = self.watched.keys.is_none();
            let mut installed_ok = false;
            match crate::keys::load() {
                Ok(bindings) => {
                    crate::keys::install(bindings, cx);
                    let _ = std::fs::remove_file(file("keys.error"));
                    self.polish_conflict_notified = None;
                    installed_ok = true;
                }
                Err(e) => {
                    self.report("keys", &e);
                    if initial_keys {
                        crate::keys::install(vec![], cx);
                    }
                }
            }
            self.watched.keys = mtime(&crate::keys::path());
            if installed_ok {
                self.check_polish_shortcut_conflict(initial_keys, window, cx);
                if !initial_keys {
                    self.refresh_mods(cx);
                }
            }
        }
        let p_time = mtime(&crate::programs::path());
        if p_time != self.watched.programs {
            match crate::programs::load() {
                Ok(()) => {
                    let _ = std::fs::remove_file(file("programs.error"));
                }
                Err(e) => self.report("programs", &e),
            }
            self.watched.programs = p_time;
            self.publish(cx);
        }
    }

    /// Makes `name` the shown layout (its file, or its default if missing or
    /// broken), with the person's clicks on it.
    fn load_layout(&mut self, name: &str) {
        self.layout_name = name.to_owned();
        self.written_layout.clear();
        let mut from_file = false;
        // A file that's there but broken or unreadable is shown as shipped for
        // now and never written to (nor its clicks) until it's fixed.
        self.layout_file_ok = true;
        let mut chrome = match std::fs::read_to_string(layout_path(name)) {
            Ok(text) => match serde_json::from_str::<Node>(&text) {
                Ok(n) => {
                    self.written_layout = text;
                    from_file = true;
                    let _ = std::fs::remove_file(file("layout.error"));
                    n
                }
                Err(e) => {
                    self.report_layout(&e.to_string());
                    self.layout_file_ok = false;
                    default_layout(name)
                }
            },
            Err(e) => {
                self.layout_file_ok = e.kind() == std::io::ErrorKind::NotFound;
                default_layout(name)
            }
        };
        if from_file {
            self.keep_ids(&mut chrome);
        } else {
            fill_ids(&mut chrome, &mut self.model);
        }
        self.file_chrome = chrome.clone();
        let mut state = read_state(name);
        if self.layout_file_ok {
            // Clicks on fields the file changed since (an edit while the app
            // was closed or another layout showed, an update) give way.
            state.forget_since_saved(&chrome);
        }
        self.picked_theme = state.theme.clone();
        state.apply(&mut chrome);
        self.chrome = chrome;
        self.written_state.clear();
        if self.layout_file_ok {
            self.write_state(&state);
        }
        mods::set_shared("layout".into(), json!(name));
    }

    fn report_layout(&self, message: &str) {
        let name = &self.layout_name;
        tracing::warn!("layouts/{name}.json not applied: {message}");
        let _ = std::fs::write(file("layout.error"), format!("layouts/{name}.json was not applied: {message}\n"));
    }

    /// Shows the layout `name`, or the next one after the current.
    fn switch_layout(&mut self, name: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let names = layout_names();
        let next = match name {
            Some(n) if mods::valid_name(n) && layout_path(n).exists() => n.to_owned(),
            Some(n) => {
                tracing::warn!("no layout {n:?} in layouts/");
                return;
            }
            None => {
                let i = names.iter().position(|n| *n == self.layout_name).map_or(0, |i| i + 1);
                match names.get(i % names.len().max(1)) {
                    Some(n) => n.clone(),
                    None => return,
                }
            }
        };
        self.save();
        self.float_drag = None;
        self.pane_drag = None;
        self.float_anims.clear();
        self.float_reveal.clear();
        self.float_hover.clear();
        let other = next != self.layout_name;
        if other {
            self.close_windows(window, cx);
            self.drop_layout_copies(window, cx);
        }
        self.load_layout(&next);
        #[cfg(target_os = "macos")]
        crate::macos::refresh_menus(cx);
        self.apply_look(window, cx);
        // Whatever the new layout shows takes the keyboard.
        self.focused_pane = None;
        self.agent_focused = None;
        self.sync(window, cx);
        if other {
            self.open_kept_windows(window, cx);
        }
    }

    fn check_layout_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(text) = std::fs::read_to_string(layout_path(&self.layout_name)) else { return };
        if text == self.written_layout {
            return;
        }
        match serde_json::from_str::<Node>(&text) {
            Ok(mut n) => {
                self.written_layout = text;
                let was_broken = !self.layout_file_ok;
                self.layout_file_ok = true;
                self.keep_ids(&mut n);
                // What the file now sets on purpose wins over a click on it.
                // Coming back from a broken file, the clicks are the saved ones
                // (what showed meanwhile was only the shipped stand-in).
                let state = if was_broken {
                    let mut s = read_state(&self.layout_name);
                    s.forget_since_saved(&n);
                    s
                } else {
                    let mut s = layout_sync::State::between(&self.file_chrome, &self.chrome);
                    s.theme = self.picked_theme.clone();
                    s.forget_edited(&self.file_chrome, &n);
                    s
                };
                self.file_chrome = n.clone();
                self.chrome = n;
                self.picked_theme = state.theme.clone();
                state.apply(&mut self.chrome);
                self.write_state(&state);
                let _ = std::fs::remove_file(file("layout.error"));
                self.apply_look(window, cx);
                self.sync_without_marking_seen(window, cx);
            }
            Err(e) => {
                self.written_layout = text;
                self.layout_file_ok = false;
                self.report_layout(&e.to_string());
            }
        }
    }

    /// Writes the clicks to the layout's state file and, only when something
    /// else changed (a mod docked, `layout.set`), the layout file.
    fn save(&mut self) {
        // Quitting (also the OS ending the session): programs may end in any
        // order now. Their panes aren't closing; the next start brings them back.
        if QUITTING.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        self.note_pane_folders();
        let mut state = layout_sync::State::between(&self.file_chrome, &self.chrome);
        state.theme = self.picked_theme.clone();
        if self.layout_file_ok {
            self.write_state(&state);
        }
        let edited = layout_sync::without_clicks(&self.file_chrome, &self.chrome);
        if edited != self.file_chrome && self.layout_file_ok && !shipped_layouts().contains(&self.layout_name.as_str()) {
            let path = layout_path(&self.layout_name);
            // Someone (an agent) changed the file since we read it: theirs
            // wins; the watcher loads it next.
            let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
            if !self.written_layout.is_empty() && on_disk != self.written_layout {
                tracing::info!("layouts/{}.json changed meanwhile: not overwritten", self.layout_name);
            } else {
                let layout = layout_sync::text_of(&edited);
                if write_atomic(&path, &layout) {
                    self.written_layout = layout;
                    self.file_chrome = edited;
                }
            }
        }
        self.save_view();
    }

    fn save_view(&mut self) {
        let mut view = crate::mirror::View::capture(&self.model);
        if let Some(saved) = &self.initial_view {
            view.preserve_unloaded(saved, |machine| self.documents.get(machine.unwrap_or("")).is_some_and(|s| s.document.is_some()));
        }
        let view = serde_json::to_string_pretty(&view).unwrap_or_default() + "\n";
        if self.documents.values().any(|s| s.document.is_some()) && view != self.written_view && write_atomic(&file("view.json"), &view) {
            self.written_view = view;
        }
    }

    /// What installing layouts kept of the person's own, as toasts.
    fn show_layout_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for clone in mods::take_sync_notes() {
            let n = json!({ "title": format!("Your edits are in {clone}"), "body": "Herdr's own layouts and mods can't be changed: clone one to make it yours.", "level": "info", "timeout": 12000 });
            self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": n }), window, cx);
        }
    }

    /// Writes the clicks, with the file they were made on (so a later change
    /// to the file can win over them).
    fn write_state(&mut self, state: &layout_sync::State) {
        let mut state = state.clone();
        if !state.is_empty() {
            state.file = serde_json::to_value(&self.file_chrome).ok();
        }
        let text = state_text(&state);
        if text == self.written_state {
            return;
        }
        let path = state_path(&self.layout_name);
        let ok = if state.is_empty() {
            std::fs::remove_file(&path).is_ok() || !path.exists()
        } else {
            let _ = std::fs::create_dir_all(file("layouts/.state"));
            write_atomic(&path, &text)
        };
        if ok {
            self.written_state = text;
        }
    }

    /// Gives nodes without an id one and writes it into the file, so clicks
    /// on them (keyed by id) still find them next time.
    fn keep_ids(&mut self, n: &mut Node) {
        let before = n.clone();
        // Never one the tree (or yesterday's generated ids in it) already has.
        let taken: std::collections::HashSet<String> = n.walk().iter().map(|x| x.id.clone()).collect();
        let mut i = 0;
        n.fill_ids(&mut || loop {
            i += 1;
            let id = format!("node-{i}");
            if !taken.contains(&id) {
                break id;
            }
        });
        if *n != before {
            let text = layout_sync::text_of(n);
            if write_atomic(&layout_path(&self.layout_name), &text) {
                self.written_layout = text;
            }
        }
    }

    // ---- making the screen match the model ---------------------------------

    fn pty_view(&self, addr: &str) -> PtyView {
        if is_acp_addr(addr) {
            return PtyView::Terminal;
        }
        match self.live.get(addr).and_then(|r| r.pointer("/labels/herdr.view")).and_then(Value::as_str) {
            Some("peek") => PtyView::Peek,
            Some("split") => PtyView::Split,
            _ => PtyView::Terminal,
        }
    }

    fn use_chat_composer(&self, addr: &str, window: &Window, cx: &App) -> bool {
        is_acp_addr(addr) || match self.pty_view(addr) {
            PtyView::Terminal => false,
            PtyView::Peek => true,
            PtyView::Split => !self.terms.values().any(|t| t.address == addr && t.view.read(cx).owns_keyboard_focus(window, cx)),
        }
    }

    fn resolve_peer_addr(raw: &str, sibling: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.contains('/') {
            return trimmed.to_owned();
        }
        match sibling.rfind('/') {
            Some(idx) => format!("{}{}", &sibling[..=idx], trimmed),
            None => trimmed.to_owned(),
        }
    }

    fn focused_main_terminal(&self) -> Option<String> {
        self.model
            .focused_pane()
            .and_then(|p| self.model.any_address_of(&p))
            .or_else(|| self.shown_agent())
    }

    fn is_side_chat(&self, addr: &str) -> bool {
        self.live
            .get(addr)
            .or_else(|| self.ended_acp.get(addr))
            .is_some_and(is_side_chat_record)
    }

    /// Removes a side-chat agent from any tab/pane and clears tab-mounting labels so it only lives
    /// in its parent agent's right-side side-chat panel.
    fn evict_side_chat_from_tabs(&mut self, addr: &str, cx: &mut Context<Self>) -> bool {
        let mut evicted = false;
        let machine = addr.split_once('/').map(|(m, _)| m);
        let mut owner_space = self
            .model
            .any_pane_of(addr)
            .and_then(|pane| self.model.space_of(&pane))
            .map(|s| crate::mirror::local(&s.id, machine).to_owned())
            .or_else(|| {
                self.live.get(addr).and_then(|r| {
                    r.pointer("/labels/herdr.space")
                        .or_else(|| r.pointer("/labels/herdr.owner_space"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
            });
        while let Some(pane) = self.model.any_pane_of(addr) {
            if owner_space.is_none() {
                owner_space = self
                    .model
                    .space_of(&pane)
                    .map(|s| crate::mirror::local(&s.id, machine).to_owned());
            }
            self.swapped.remove(&pane);
            self.model.remove_pane(&pane);
            evicted = true;
        }
        let has_tab_labels = self.live.get(addr).is_some_and(|r| {
            r.pointer("/labels/herdr.space").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
                || r.pointer("/labels/herdr.tab").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
        });
        if evicted || has_tab_labels {
            let is_acp = is_acp_addr(addr);
            if let Some(obj) = self.live.get_mut(addr).and_then(Value::as_object_mut) {
                if !is_acp {
                    obj.insert("keep".into(), json!(false));
                }
                if let Some(labels) = obj.entry("labels").or_insert_with(|| json!({})).as_object_mut() {
                    labels.insert("herdr.space".into(), json!(""));
                    labels.insert("herdr.tab".into(), json!(""));
                    labels.insert("herdr.parked".into(), json!("1"));
                    if let Some(ref owner) = owner_space {
                        labels.insert("herdr.owner_space".into(), json!(owner));
                    }
                }
            }
            let core = self.core.clone();
            let address = addr.to_owned();
            let mut labels = json!({
                "herdr.space": "",
                "herdr.tab": "",
                "herdr.parked": "1",
            });
            if let Some(owner) = owner_space {
                labels["herdr.owner_space"] = json!(owner);
            }
            cx.background_executor()
                .spawn(async move {
                    let (l_method, l_key) = if is_acp {
                        ("agent.label", "agent")
                    } else {
                        ("terminal.label", "terminal")
                    };
                    let _ = core.call(l_method, json!({ l_key: address, "labels": labels }));
                    if !is_acp {
                        let _ = core.call("terminal.keep", json!({ "terminal": address, "keep": false }));
                    }
                })
                .detach();
        }
        evicted
    }

    fn side_chats_for(&self, main_addr: &str) -> Vec<String> {
        let ordered = self.ordered_live_values();
        ordered
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                if r.get("state").and_then(Value::as_str) != Some("live") {
                    return None;
                }
                if r.pointer("/labels/herdr.trashed").is_some_and(|v| {
                    v.as_bool() == Some(true) || v.as_str().is_some_and(|s| !s.is_empty())
                }) {
                    return None;
                }
                let kind = r
                    .pointer("/lineage/kind")
                    .and_then(Value::as_str)
                    .map(|k| k.to_ascii_lowercase().replace('_', "-"));
                if kind.as_deref() != Some("side-chat") {
                    return None;
                }
                let addr = r.get("address").and_then(Value::as_str)?;
                let raw_parent = r
                    .pointer("/lineage/parent")
                    .or_else(|| r.get("parent"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let parent = Self::resolve_peer_addr(raw_parent, addr);
                (parent == main_addr).then(|| addr.to_owned())
            })
            .collect()
    }

    fn sync_side_chat_panel(&mut self) {
        let Some(body_active) = self
            .chrome
            .find("panel-body")
            .and_then(|n| n.active_child())
            .map(|c| c.id.clone())
        else {
            return;
        };
        let panel_hidden = self.chrome.find("panel").map(|n| n.hidden).unwrap_or(true);
        let main_addr = self.focused_main_terminal();
        let candidates = main_addr.as_deref().map(|m| self.side_chats_for(m)).unwrap_or_default();
        if candidates.is_empty() {
            if !panel_hidden && body_active == "side-chat" {
                if let Some(panel) = self.chrome.find_mut("panel") {
                    panel.hidden = true;
                }
                self.side_panel_auto_hidden = true;
            }
        } else {
            let saved = mods::shared("side-chat.active").and_then(|v| v.as_str().map(str::to_owned));
            if !saved.as_deref().is_some_and(|s| candidates.iter().any(|c| c == s))
                && let Some(latest) = candidates.last()
            {
                mods::set_shared("side-chat.active".to_string(), json!(latest));
            }
            if self.side_panel_auto_hidden && panel_hidden && body_active == "side-chat" {
                if let Some(panel) = self.chrome.find_mut("panel") {
                    panel.hidden = false;
                }
                self.side_panel_auto_hidden = false;
            }
        }
    }

    fn side_chat_terminal_mode(&self) -> Option<String> {
        let main_addr = self.focused_main_terminal()?;
        let candidates = self.side_chats_for(&main_addr);
        if candidates.is_empty() {
            return None;
        }
        let saved = mods::shared("side-chat.active").and_then(|v| v.as_str().map(str::to_owned));
        let active = saved
            .filter(|addr| candidates.iter().any(|c| c == addr))
            .or_else(|| candidates.last().cloned())?;
        let is_acp = is_acp_addr(&active)
            || self.live.get(&active).and_then(|r| r.get("acp")).and_then(Value::as_bool) == Some(true);
        if is_acp || self.pty_view(&active).has_chat() {
            None
        } else {
            Some(active)
        }
    }

    // A temporary replacement always shows its own grid, regardless of the original's view.
    fn tab_pty_view(&self, pane: &str, addr: &str) -> PtyView {
        if self.swapped.contains_key(pane) { PtyView::Terminal } else { self.pty_view(addr) }
    }

    fn pane_view(&self, pane: &str) -> PtyView {
        self.model.address_of(pane).map_or(PtyView::Terminal, |addr| self.tab_pty_view(pane, &addr))
    }

    fn structured_peek_mod(pane: &str, terminal: &str) -> (String, Instance) {
        (
            format!("{pane}#peek"),
            Instance {
                name: "peek".into(),
                props: json!({ "terminal": terminal, "acp": true, "pty": true, "tab": true, "pane": pane }),
            },
        )
    }

    /// Visible slots: terminal blocks (id → address) and mod slots (key → instance).
    fn visible(&self) -> (Vec<(String, String)>, Vec<(String, Instance)>) {
        let mut terms = Vec::new();
        let mut mods = Vec::new();
        let visit = |n: &Node, terms: &mut Vec<(String, String)>, mods: &mut Vec<(String, Instance)>| match n.content() {
            Some(Content::Terminal { terminal }) => terms.push((n.id.clone(), terminal.clone())),
            Some(Content::Mod { name, props }) => mods.push((n.id.clone(), Instance { name: name.clone(), props: props.clone() })),
            _ => {}
        };
        let stacks = |root: &Node, mods: &mut Vec<(String, Instance)>| {
            for n in visible_nodes(root) {
                if let Kind::Stack { header: Some(h), .. } = &n.kind
                    && let HeaderContent::Mod { name, props } = &h.content
                {
                    mods.push((format!("{}#header", n.id), Instance { name: name.clone(), props: props.clone() }));
                }
            }
        };
        for n in self.chrome.visible_blocks() {
            visit(n, &mut terms, &mut mods);
            if n.id == "side-chat"
                && let Some(addr) = self.side_chat_terminal_mode()
            {
                terms.push(("side-chat#term".into(), addr));
                mods.push((
                    "side-chat#term-header".into(),
                    Instance {
                        name: "peek".into(),
                        props: json!({ "sidePanel": true, "sideTermHeader": true }),
                    },
                ));
            }
            // An agent block with an agent outside every tab gets its own view.
            if matches!(n.content(), Some(Content::Agent { .. }))
                && let Some(addr) = self.shown_agent()
                && self.model.pane_of(&addr).is_none()
            {
                terms.push((n.id.clone(), addr));
            }
        }
        stacks(&self.chrome, &mut mods);
        for n in visible_nodes(&self.chrome) {
            for f in n.floating.iter().filter(|f| !f.hidden) {
                match &f.content {
                    Content::Mod { name, props } => mods.push(float_mod(&f.id, name, props)),
                    Content::Terminal { terminal } => terms.push((floats::slot(&f.id), terminal.clone())),
                    _ => {}
                }
            }
        }
        if self.shows_tab()
            && let Some(c) = self.model.active_tab()
        {
            let header = self.pane_frame().and_then(|f| f.header.as_ref()).and_then(|h| match &h.content {
                HeaderContent::Mod { name, props } => Some((name.clone(), props.clone())),
                HeaderContent::Builtin(_) => None,
            });
            for n in c.shown().visible_blocks() {
                if let Some((name, props)) = &header
                    && n.is_pane()
                {
                    mods.push(pane_header_mod(n, name, props));
                }
                if let Some(terminal) = n.terminal() {
                    let view = self.tab_pty_view(&n.id, terminal);
                    if view.has_chat() {
                        mods.push(Self::structured_peek_mod(&n.id, terminal));
                    }
                    if view == PtyView::Peek {
                        continue;
                    }
                }
                visit(n, &mut terms, &mut mods);
                if let Some(a) = self.swapped.get(&n.id) {
                    terms.push((format!("{}{SWAP}", n.id), a.clone()));
                }
            }
        }
        for o in &self.overlays {
            if let Some(c) = self.copies.get(&o.slot) {
                mods.push((o.slot.clone(), c.inst.clone()));
            }
            if let Some(l) = &o.layout {
                for n in l.visible_blocks() {
                    visit(n, &mut terms, &mut mods);
                }
            }
        }
        (terms, mods)
    }

    /// Mod slots whose copy may stay alive: every one in the layout (hidden
    /// nodes, inactive stack children, hidden floats), every pane mod of every
    /// tab (zoomed or not shown), and the overlays.
    fn owned_mods(&self) -> HashMap<String, Instance> {
        let mut out = HashMap::new();
        let inst = |name: &String, props: &Value| Instance { name: name.clone(), props: props.clone() };
        for n in self.chrome.walk() {
            if let Some(Content::Mod { name, props }) = n.content() {
                out.insert(n.id.clone(), inst(name, props));
                if n.id == "side-chat" {
                    out.insert(
                        "side-chat#term-header".into(),
                        Instance {
                            name: "peek".into(),
                            props: json!({ "sidePanel": true, "sideTermHeader": true }),
                        },
                    );
                }
            }
            if let Kind::Stack { header: Some(h), .. } = &n.kind
                && let HeaderContent::Mod { name, props } = &h.content
            {
                out.insert(format!("{}#header", n.id), inst(name, props));
            }
            for f in &n.floating {
                if let Content::Mod { name, props } = &f.content {
                    let (slot, i) = float_mod(&f.id, name, props);
                    out.insert(slot, i);
                }
            }
        }
        // The layout's pane header, shown or not (`pane_frame` says what's drawn now).
        let header = self
            .chrome
            .walk()
            .into_iter()
            .find_map(|n| match n.content() {
                Some(Content::Context { pane: Some(f), .. }) => f.header.as_ref(),
                _ => None,
            })
            .and_then(|h| match &h.content {
                HeaderContent::Mod { name, props } => Some((name.clone(), props.clone())),
                HeaderContent::Builtin(_) => None,
            });
        if let Some(c) = self.model.active_tab() {
            for n in c.root.walk() {
                if let Some(Content::Mod { name, props }) = n.content() {
                    out.insert(n.id.clone(), inst(name, props));
                }
                if let Some(terminal) = n.terminal()
                    && self.tab_pty_view(&n.id, terminal).has_chat()
                {
                    let (slot, i) = Self::structured_peek_mod(&n.id, terminal);
                    out.insert(slot, i);
                }
                if let Some((name, props)) = &header
                    && n.is_pane()
                {
                    let (slot, i) = pane_header_mod(n, name, props);
                    out.insert(slot, i);
                }
            }
        }
        for o in &self.overlays {
            if let Some(c) = self.copies.get(&o.slot) {
                out.insert(o.slot.clone(), c.inst.clone());
            }
            if let Some(l) = &o.layout {
                for n in l.visible_blocks() {
                    if let Some(Content::Mod { name, props }) = n.content() {
                        out.insert(n.id.clone(), inst(name, props));
                    }
                }
            }
        }
        out
    }

    /// Another layout: its mods start fresh. Pane mods (they belong to their
    /// tab) and overlays stay.
    fn drop_layout_copies(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let gone: Vec<_> = self.copies.keys().filter(|s| {
            self.model.tab_of(s.strip_suffix("#peek").unwrap_or(s)).is_none()
                && !self.overlays.iter().any(|o| o.slot == **s || o.layout.as_ref().is_some_and(|l| l.find(s).is_some()))
        }).cloned().collect();
        for slot in gone {
            self.remove_copy(&slot, window, cx);
        }
    }

    fn remove_copy(&mut self, slot: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(copy) = self.copies.remove(slot)
            && let (Some(runtime), Some(root)) = (&self.runtime, copy.root)
        {
            runtime.close(&root, std::time::Instant::now() + Duration::from_millis(250), window, cx).detach();
        }
    }

    pub(crate) fn close_mods_now(&self, deadline: std::time::Instant, window: &mut Window, cx: &mut Context<Self>) {
        let Some(runtime) = &self.runtime else { return };
        mods::final_cleanup(self.core.clone(), deadline, || {
            for root in self.copies.values().filter_map(|copy| copy.root.as_ref()) {
                runtime.close_now(root, deadline, window, cx);
            }
        });
    }

    fn shows_tab(&self) -> bool {
        self.chrome.visible_blocks().iter().any(|n| matches!(n.content(), Some(Content::Context { .. })))
    }

    fn agent_block(&self) -> Option<String> {
        self.chrome.visible_blocks().iter().find(|n| matches!(n.content(), Some(Content::Agent { .. }))).map(|n| n.id.clone())
    }

    fn shows_agent(&self) -> bool {
        self.agent_block().is_some()
    }

    /// The mod listing agents chooses navigation order; model order is the fallback.
    fn agent_order(&self) -> Vec<String> {
        let m = &self.model;
        mods::agent_order(m.all_addresses().into_iter().filter(|a| !is_acp_addr(a) && m.status(a).is_some()).collect())
    }

    /// The agent an agent block shows: the chosen one while it lives, else the
    /// focused pane if it's an agent, else the first agent.
    fn shown_agent(&self) -> Option<String> {
        let focused = self.model.focused_pane().and_then(|p| self.model.address_of(&p));
        self.agent
            .clone()
            .filter(|a| !is_acp_addr(a) && self.live.contains_key(a))
            .or_else(|| focused.filter(|a| !is_acp_addr(a) && self.model.status(a).is_some()))
            .or_else(|| self.agent_order().into_iter().next())
    }

    /// The terminal view showing `addr` in an agent block: its pane's, or the block's own.
    fn agent_view(&self, block: &str, addr: &str) -> Option<&Term> {
        self.model.pane_of(addr).and_then(|p| self.terms.get(&p)).or_else(|| self.terms.get(block).filter(|t| t.address == addr))
    }

    /// What's on screen now, for alerts and visibility checks.
    fn visible_addresses(&self) -> Vec<String> {
        let (terms, _) = self.visible();
        // A swapped-in terminal is drawn instead of its pane's own.
        let covered: HashSet<&str> = terms.iter().filter_map(|(slot, _)| slot.strip_suffix(SWAP)).collect();
        let mut out: Vec<String> = terms.iter().filter(|(slot, _)| !covered.contains(slot.as_str())).map(|(_, a)| a.clone()).collect();
        if self.shows_agent() {
            out.extend(self.shown_agent());
        }
        if self.shows_tab()
            && let Some(tab) = self.model.active_tab()
        {
            for block in tab.shown().visible_blocks() {
                if let Some(addr) = block.acp_terminal() {
                    out.push(addr.to_owned());
                } else if !covered.contains(block.id.as_str())
                    && let Some(addr) = block.terminal()
                    && self.pty_view(addr) == PtyView::Peek
                {
                    out.push(addr.to_owned());
                }
            }
        }
        if self.chrome.visible_blocks().iter().any(|b| b.id == "side-chat")
            && let Some(addr) = mods::shared("side-chat.active").and_then(|v| v.as_str().map(str::to_owned))
            && !addr.is_empty()
        {
            out.push(addr);
        }
        if self.overlays.iter().any(|o| o.id == "terminal-peek")
            && let Some(addr) = &self.peeked_agent
        {
            out.push(addr.clone());
        }
        out
    }

    /// The specific agent(s) the user is actively viewing/focusing right now.
    /// Used when user navigation or interaction clears `"done"` -> `"idle"`.
    fn viewed_addresses(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.overlays.iter().any(|o| o.id == "terminal-peek") {
            if let Some(addr) = &self.peeked_agent {
                out.push(addr.clone());
            }
            return out;
        }
        if let Some(focused) = self.focused_pane.as_deref()
            && let Some(addr) = terminal_block(&self.chrome, Some(focused)).and_then(|n| n.terminal())
        {
            out.push(addr.to_owned());
            return out;
        }
        if self.shows_agent() {
            out.extend(self.shown_agent());
            return out;
        }
        if self.shows_tab()
            && let Some(pane) = self.focused_pane.as_deref().or(self.model.focused_pane().as_deref())
        {
            if let Some(swapped) = self.swapped.get(pane) {
                out.push(swapped.clone());
            } else if let Some(addr) = self.model.any_address_of(pane) {
                out.push(addr);
            }
        }
        out
    }

    /// Resolves the agent address currently drawn under a window-space pointer position.
    fn agent_address_at(&self, pos: Point<Pixels>) -> Option<String> {
        let bounds = self.bounds.borrow();
        if self.overlays.iter().any(|o| o.id == "terminal-peek") {
            if let Some(addr) = &self.peeked_agent {
                return Some(addr.clone());
            }
        }
        if self.chrome.visible_blocks().iter().any(|b| b.id == "side-chat")
            && bounds.get("side-chat").is_some_and(|b| b.contains(&pos))
            && let Some(addr) = mods::shared("side-chat.active").and_then(|v| v.as_str().map(str::to_owned))
            && !addr.is_empty()
        {
            return Some(addr);
        }
        if self.shows_tab()
            && let Some(tab) = self.model.active_tab()
        {
            for block in tab.shown().visible_blocks() {
                if bounds.get(&block.id).is_some_and(|b| b.contains(&pos)) {
                    if let Some(swapped) = self.swapped.get(&block.id) {
                        return Some(swapped.clone());
                    }
                    if let Some(addr) = block.any_terminal() {
                        return Some(addr.to_owned());
                    }
                }
            }
        }
        for block in self.chrome.visible_blocks() {
            if bounds.get(&block.id).is_some_and(|b| b.contains(&pos)) {
                if let Some(addr) = block.terminal() {
                    return Some(addr.to_owned());
                }
                if matches!(block.content(), Some(Content::Agent { .. })) {
                    return self.shown_agent();
                }
            }
        }
        None
    }

    /// Makes `addr` the shown agent; a pane showing it also becomes the focused pane.
    fn focus_agent(&mut self, addr: &str) {
        if let Some(p) = self.model.pane_of(addr) {
            self.model.focus_pane(&p);
        }
        self.focused_pane = None;
        self.agent = Some(addr.to_owned());
    }

    /// The parent chain's top: the agent a sub-agent belongs to in the agent order.
    fn root_agent(&self, addr: &str) -> String {
        let mut cur = addr.to_owned();
        for _ in 0..32 {
            let parent = self.live.get(&cur).and_then(|r| r.get("parent")).and_then(Value::as_str);
            match parent {
                Some(p) if self.live.contains_key(p) => cur = p.to_owned(),
                _ => break,
            }
        }
        cur
    }

    /// Creates what's visible, drops what isn't, publishes state, saves, focuses,
    /// and marks the actively viewed agent(s) as seen.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_inner(window, cx, true);
    }

    /// Same as `sync`, without clearing `"done"` -> `"idle"` on background updates.
    fn sync_without_marking_seen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_inner(window, cx, false);
    }

    fn sync_inner(&mut self, window: &mut Window, cx: &mut Context<Self>, mark_viewed_seen: bool) {
        let had_structured_focus = self.focused_pane.as_deref().is_some_and(|p| self.copies.contains_key(&format!("{p}#peek")));
        self.model.order_spaces();
        self.split_ratios.retain(|id, _| self.model.tab_of(id).is_some());
        self.sync_side_chat_panel();
        let (model, live) = (&self.model, &self.live);
        self.swapped.retain(|p, a| model.address_of(p).is_some() && live.contains_key(a));
        let (mut terms, mods_visible) = self.visible();
        let covered: HashSet<&str> = terms.iter().filter_map(|(slot, _)| slot.strip_suffix(SWAP)).collect();
        let mut displayed: HashSet<String> = terms.iter().filter(|(slot, _)| !covered.contains(slot.as_str())).map(|(slot, _)| slot.clone()).collect();
        // Agent blocks reuse their agent's pane view even when its tab isn't shown.
        if self.shows_agent()
            && let Some(addr) = self.shown_agent()
            && let Some(pane) = self.model.pane_of(&addr)
        {
            displayed.insert(pane);
        }
        let no_dialog_now = !self.overlays.iter().any(|o| o.kind.modal_keys());
        for (id, t) in &self.terms {
            if !displayed.contains(id) {
                t.view.update(cx, |v, _| v.blur());
                if no_dialog_now && t.view.read(cx).owns_keyboard_focus(window, cx) {
                    self.focus.focus(window, cx);
                }
            }
        }
        // Keep active-tab terminals attached plus up to 2 recent non-settled background tabs in
        // the active space (excluding `#peek`-mode structured panes and parked sessions so
        // background tabs never allocate unused client `Vt`s or wake parked CLI processes).
        let max_warm_bg_tabs = Self::max_warm_bg_tabs();
        if let Some(active_tab) = self.model.active_tab() {
            for n in active_tab.root.terminals() {
                if let Some(a) = n.terminal()
                    && !terms.iter().any(|(id, _)| *id == n.id)
                {
                    let is_peek_pane = self.tab_pty_view(&n.id, a) == PtyView::Peek;
                    let is_parked = self.live.get(a).and_then(|r| r.get("reason")).and_then(Value::as_str) == Some("parked");
                    if !is_peek_pane && (!is_parked || displayed.contains(&n.id)) {
                        terms.push((n.id.clone(), a.to_owned()));
                    }
                }
            }
        }
        if let Some(space) = self.model.active_space() {
            let active_tab_id = self.model.active_tab().map(|c| c.id.as_str());
            let mut warm_bg = 0usize;
            for c in space.tabs.iter().rev() {
                if Some(c.id.as_str()) == active_tab_id || c.settled.is_some() {
                    continue;
                }
                if warm_bg >= max_warm_bg_tabs {
                    break;
                }
                let mut added_tab = false;
                for n in c.root.terminals() {
                    if let Some(a) = n.terminal()
                        && !terms.iter().any(|(id, _)| *id == n.id)
                    {
                        let is_peek_pane = self.tab_pty_view(&n.id, a) == PtyView::Peek;
                        let is_parked =
                            self.live.get(a).and_then(|r| r.get("reason")).and_then(Value::as_str) == Some("parked");
                        if !is_peek_pane && !is_parked {
                            terms.push((n.id.clone(), a.to_owned()));
                            added_tab = true;
                        }
                    }
                }
                if added_tab {
                    warm_bg += 1;
                }
            }
        }
        // Cross-space retention (Windows + WSL both connected): keep live PTY agents in
        // other spaces attached so VT status tracking survives the space switch.
        {
            let wanted: HashSet<&str> = terms.iter().map(|(id, _)| id.as_str()).collect();
            let attached: HashSet<&str> = self.terms.keys().map(String::as_str).collect();
            let active_space = self.model.active_space().map(|s| s.id.as_str());
            let candidates = self
                .model
                .spaces
                .iter()
                .filter(|s| Some(s.id.as_str()) != active_space)
                .flat_map(|s| s.tabs.iter().filter(|c| c.settled.is_none()))
                .flat_map(|c| c.root.terminals())
                .filter_map(|n| {
                    n.terminal().map(|a| term_retention::CrossSpacePane {
                        pane_id: n.id.as_str(),
                        addr: a,
                        is_peek_pane: self.tab_pty_view(&n.id, a) == PtyView::Peek,
                        rec: self.live.get(a),
                    })
                });
            for p in term_retention::select_cross_space_agent_panes(
                candidates,
                &wanted,
                &attached,
                term_retention::MAX_CROSS_SPACE_AGENT_TERMS,
            ) {
                terms.push((p.pane_id, p.addr));
            }
        }
        for c in self.model.tabs() {
            for n in c.root.terminals() {
                if let Some(a) = n.terminal()
                    && !terms.iter().any(|(id, _)| *id == n.id)
                    && self
                        .terms
                        .get(&n.id)
                        .is_some_and(|t| t.address == a && t.view.read(cx).has_open_search())
                {
                    terms.push((n.id.clone(), a.to_owned()));
                }
            }
        }
        let want_terms: HashSet<String> = terms.iter().map(|(id, _)| id.clone()).collect();
        for (id, address) in terms {
            if self.terms.get(&id).is_some_and(|t| t.address == address) {
                continue;
            }
            let rec = self.live.get(&address);
            let dim = |k: &str, d: u64| rec.and_then(|r| r.get(k)).and_then(Value::as_u64).unwrap_or(d) as u16;
            let size_hint = (dim("cols", 120), dim("rows", 40));
            let view = cx.new(|cx| TerminalView::attach(self.core.clone(), address.clone(), size_hint, cx));
            self.tell_term(&view, &address, cx);
            mods::track_pane_view(id.clone(), &view);
            let (block, addr) = (id.clone(), address.clone());
            let sub = cx.subscribe_in(&view, window, move |this, _, ev: &TerminalEvent, window, cx| match ev {
                TerminalEvent::Peek(address) => this.peek_terminal(address, window, cx),
                TerminalEvent::OpenFile { path, line, end_line, on } => {
                    let pane_id = block.trim_end_matches(SWAP);
                    let mut focus_changed = false;
                    if this.focused_pane.as_deref() != Some(pane_id)
                        && (this.model.tab_of(pane_id).is_some() || terminal_block(&this.chrome, Some(pane_id)).is_some())
                    {
                        this.model.focus_pane(pane_id);
                        this.focused_pane = Some(pane_id.to_owned());
                        this.synced_model_pane = this.model.focused_pane();
                        focus_changed = true;
                    }
                    let term_cwd = this
                        .cwds
                        .get(&addr)
                        .cloned()
                        .or_else(|| this.live.get(&addr).and_then(|r| r.get("cwd")).and_then(Value::as_str).map(str::to_owned));
                    if focus_changed {
                        this.publish(cx);
                    }
                    this.open_file_in_panel(path, *line, *end_line, on.as_deref(), term_cwd.as_deref(), window, cx);
                }
                TerminalEvent::TitleChanged => {
                    this.publish(cx);
                    this.refresh_missing_semantic_digests(cx);
                }
                TerminalEvent::ScrollChanged => {
                    mods::panes_scrolled();
                    this.refresh_snapshot_mods(cx);
                }
                TerminalEvent::SelectionChanged => this.publish_selection(&addr, window, cx),
                TerminalEvent::Ended => this.terminal_ended(&block, window, cx),
                TerminalEvent::ContextMenu(at) => {
                    this.open_menu("pane", json!({ "pane": block.trim_end_matches(SWAP), "terminal": addr }), Some(*at), window, cx)
                }
                TerminalEvent::Notice { title, body } => {
                    let spec = json!({"kind":"toast", "notification":{"title":title, "body":body, "level":"error"}});
                    this.open_overlay(mods::new_overlay_id(), spec, window, cx)
                }
            });
            let focus = view.read(cx).focus_handle().clone();
            if let Some(previous) = self.terms.insert(id, Term { view, address, focus, _sub: sub }) {
                self.publish_selection(&previous.address, window, cx);
            }
        }
        let gone: Vec<String> = self.terms.keys().filter(|id| !want_terms.contains(*id)).cloned().collect();
        for id in gone {
            if let Some(t) = self.terms.remove(&id) {
                t.view.read(cx).detach();
                self.publish_selection(&t.address, window, cx);
            }
        }

        // A mod copy lives while its slot is in the layout, hidden or not (an
        // inactive stack child, a hidden column, a pane in another tab), so it
        // keeps its place; only shown slots start a copy. Gone or changed: dropped.
        let owned = self.owned_mods();
        let gone: Vec<_> = self.copies.iter().filter(|(slot, copy)| owned.get(*slot).is_none_or(|inst| *inst != copy.inst)).map(|(slot, _)| slot.clone()).collect();
        for slot in gone {
            self.remove_copy(&slot, window, cx);
        }
        let want: HashMap<String, Instance> = mods_visible.into_iter().collect();
        for (slot, inst) in want {
            if !self.copies.contains_key(&slot) {
                let copy = self.load(inst, window, cx);
                if (slot.starts_with("float:") || slot == "side-chat#term-header")
                    && let Some(root) = &copy.root
                {
                    root.update(cx, |r, cx| r.set_fit_content(true, cx));
                }
                self.copies.insert(slot, copy);
            }
        }
        self.publish_shown_copies();

        // Keyboard to the focused pane when it changes (never steal it from an open dialog).
        let model_pane = self.model.focused_pane();
        let block = terminal_block(&self.chrome, self.focused_pane.as_deref());
        let focused = if block.is_some() && model_pane == self.synced_model_pane {
            self.focused_pane.clone()
        } else {
            model_pane.clone()
        };
        let pane_changed = focused != self.focused_pane;
        // A pane focused some other way, or the block leaving, ends it.
        if (pane_changed && self.focused_block != focused) || self.focused_block.as_ref().is_some_and(|b| !self.mod_block_shown(b)) {
            self.focused_block = None;
        }
        // Mod blocks too, so `pane.go` goes back to a mod it came from.
        self.pane_history.retain(|id| {
            self.copies.contains_key(id) || self.model.spaces.iter().any(|s| s.tabs.iter().any(|t| t.root.find(id).is_some()))
        });
        if let Some(id) = self.focused_block.as_ref().or(model_pane.as_ref()) {
            remember_pane(&mut self.pane_history, id);
        }
        self.synced_model_pane = model_pane;
        self.focused_pane = focused.clone();
        let no_dialog = !self.overlays.iter().any(|o| o.kind.modal_keys());
        // The tab shown again (`layout.select` back from another stack child): its
        // focused pane gets the keyboard, which went to the window while it was hidden.
        let tab_shown = self.shows_tab();
        let revealed = tab_shown && !self.tab_shown;
        self.tab_shown = tab_shown;
        if terminal_block(&self.chrome, focused.as_deref()).is_some() {
            if pane_changed && no_dialog && let Some(f) = focused.as_deref().and_then(|p| self.pane_focus(p, cx)) {
                f.focus(window, cx);
            }
        } else if let Some(block) = self.agent_block() {
            let shown = self.shown_agent();
            if shown != self.agent_focused || pane_changed {
                self.agent_focused = shown.clone();
                if no_dialog && let Some(t) = shown.and_then(|a| self.agent_view(&block, &a)) {
                    t.focus.focus(window, cx);
                }
            }
        } else if pane_changed {
            // Outside an agent view, the agent shown later follows the focused pane.
            self.agent = None;
            // A mod pane takes the keyboard on a click; until then the window holds
            // it, so another tab's terminal can't keep it (and pull its tab back).
            if no_dialog {
                focused.and_then(|p| self.pane_focus(&p, cx)).unwrap_or_else(|| self.focus.clone()).focus(window, cx);
            }
        } else if had_structured_focus && focused.as_deref().is_some_and(|p| !self.pane_view(p).has_chat()) {
            if no_dialog && let Some(f) = focused.as_deref().and_then(|p| self.pane_focus(p, cx)) {
                f.focus(window, cx);
            }
        } else if revealed {
            self.refocus_pane(window, cx);
        }
        if mark_viewed_seen && self.window_active {
            let viewed = self.viewed_addresses();
            self.acknowledge_seen(&viewed, cx);
            self.wake_viewed_parked_agents(&viewed, cx);
        }
        self.publish(cx);
        self.save();
        cx.notify();
    }

    /// Marks the given agent address(es) as viewed by the user (`"done"` -> `"idle"`)
    /// and shares `herdr.seen=<turn>` with core (docs/labels.md) for core-tracked turns.
    fn acknowledge_seen(&mut self, addresses: &[String], cx: &mut Context<Self>) -> bool {
        let mut changed = self.model.mark_seen(addresses);
        let mut uniq: HashSet<&str> = HashSet::new();
        for addr in addresses {
            if !uniq.insert(addr.as_str()) {
                continue;
            }
            if let Some(out_at) = self.best_terminal_view(addr, cx).and_then(|v| v.read(cx).last_output_at()) {
                self.acknowledged_output_at.insert(addr.clone(), out_at);
            }
            let Some(a) = self.model.agents.get(addr) else { continue };
            let turn = a.turn;
            if a.word.is_none() || !self.live.contains_key(addr) || turn == 0 {
                continue;
            }
            if a.seen_turn.is_some_and(|s| s >= turn) {
                continue;
            }
            self.looked.insert(addr.clone(), turn);
            // Shown as seen now, not after the core's round trip.
            changed |= self.model.set_turn(addr, turn, Some(turn));
            self.written_seen.insert(addr.clone(), turn);
            let core = self.core.clone();
            let addr_owned = addr.clone();
            cx.spawn(async move |this, cx| {
                let (method, params) = if is_acp_addr(&addr_owned) {
                    ("agent.label", json!({ "agent": addr_owned, "labels": { "herdr.seen": turn.to_string() } }))
                } else {
                    ("terminal.label", json!({ "terminal": addr_owned, "labels": { "herdr.seen": turn.to_string() } }))
                };
                let Err(e) = cx.background_executor().spawn(async move { core.call(method, params) }).await else { return };
                tracing::warn!("seen label for {addr_owned}: {e:#}");
                let _ = this.update(cx, |this, _| {
                    if this.written_seen.get(&addr_owned) == Some(&turn) {
                        this.written_seen.remove(&addr_owned);
                        this.looked.remove(&addr_owned);
                    }
                });
            })
            .detach();
        }
        changed
    }

    /// The keyboard never ends up nowhere. When what had it leaves the screen (a
    /// mod hidden but kept alive, a closed pane, a hidden mod focusing itself on a
    /// reload), it goes to the top dialog, else the shown agent or focused pane,
    /// else the window, where the app's keys work.
    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = self.overlays.iter().rev().find(|o| o.kind.modal_keys()).map(|o| o.focus.clone());
        // A mod block holding the keyboard gets it back (a popup over it closed).
        if dialog.is_none() && self.focused_block.as_ref().is_some_and(|b| self.mod_block_shown(b)) {
            self.focus.focus(window, cx);
            return self.hand_keyboard();
        }
        let shown = if terminal_block(&self.chrome, self.focused_pane.as_deref()).is_some() {
            self.focused_pane.as_deref().and_then(|p| self.pane_focus(p, cx))
        } else if let Some(block) = self.agent_block() {
            self.shown_agent().and_then(|a| self.agent_view(&block, &a)).map(|t| t.focus.clone())
        } else if self.shows_tab() {
            self.model.focused_pane().and_then(|p| self.pane_focus(&p, cx))
        } else {
            None
        };
        dialog.or(shown).unwrap_or_else(|| self.focus.clone()).focus(window, cx);
    }

    /// The terminal view a pane shows: the swapped-in one, else its own.
    fn pane_term(&self, pane: &str) -> Option<&Term> {
        self.swapped.get(pane).and_then(|_| self.terms.get(&format!("{pane}{SWAP}"))).or_else(|| self.terms.get(pane))
    }

    /// Key path for `terminal.copy`. Copies and clears when there is a selection.
    /// Returns whether it copied. False means the key should reach the program.
    fn copy_key(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(t) = self.focused_terminal(window, cx) else { return true };
        t.view.update(cx, |v, cx| {
            if !v.copy(cx) {
                return false;
            }
            v.clear_selection(cx);
            true
        })
    }

    /// Peeks, floats and swapped-in views own keyboard focus without changing the model pane.
    fn focused_terminal(&self, window: &Window, cx: &App) -> Option<&Term> {
        self.terms.values().find(|t| t.view.read(cx).owns_keyboard_focus(window, cx))
            .or_else(|| self.focused_pane.as_deref().filter(|p| !self.pane_view(p).has_chat()).and_then(|p| self.pane_term(p)))
            .or_else(|| self.model.focused_pane().filter(|p| !self.pane_view(p).has_chat()).and_then(|p| self.pane_term(&p)))
    }

    fn shown_terminal_view(&self, address: &str, window: &Window, cx: &App) -> Result<Entity<TerminalView>, String> {
        if !self.live.contains_key(address) {
            return Err(format!("no running terminal {address:?}"));
        }

        let own_pane = self.model.pane_of(address);
        // The view the person sees wins over a hidden one, such as a peek over its own tab's pane.
        let best = self.terms.iter().filter(|(_, t)| t.address == address).max_by_key(|(pane, t)| {
            let view = t.view.read(cx);
            (view.owns_keyboard_focus(window, cx), view.on_screen_this_frame(), own_pane.as_deref() == Some(pane.as_str()))
        });
        best.map(|(_, t)| t.view.clone()).ok_or_else(|| format!("terminal {address:?} is running but not shown in this window, so it has no view"))
    }

    fn publish_selection(&self, address: &str, window: &Window, cx: &mut Context<Self>) {
        let selection = self.shown_terminal_view(address, window, cx).ok().and_then(|view| view.read(cx).selection());
        let changed = mods::publish_selection(address, json!(selection));
        self.publish_focused_selection(window, cx);
        if changed {
            self.refresh_snapshot_mods(cx);
        }
    }

    fn publish_focused_selection(&self, window: &Window, cx: &mut Context<Self>) {
        let selection = self.focused_terminal(window, cx).and_then(|t| t.view.read(cx).selection());
        if mods::publish_focused_selection(json!(selection)) {
            self.refresh_snapshot_mods(cx);
        }
    }

    fn scroll_terminal(&self, args: &Value, window: &Window, cx: &mut Context<Self>) -> Result<(), String> {
        let target = scroll_target(args)?;

        let view = match Self::owned(args, "terminal") {
            Some(address) => self.shown_terminal_view(&address, window, cx)?,
            None => self.focused_terminal(window, cx).map(|t| t.view.clone()).ok_or("no focused terminal to scroll")?,
        };

        view.update(cx, |view, cx| view.scroll_history(target, cx));
        Ok(())
    }

    /// Gives the focused pane the keyboard, unless something other than the
    /// window holds it: a dialog, a mod block, an input.
    fn refocus_pane(&self, window: &mut Window, cx: &mut App) {
        let dialog = self.overlays.iter().any(|o| o.kind.modal_keys());
        let window_holds_keys = window.focused(cx).is_none() || self.focus.is_focused(window);
        if dialog || self.focused_block.is_some() || !window_holds_keys {
            return;
        }
        if let Some(f) = self.focused_pane.as_ref().and_then(|p| self.pane_focus(p, cx)) {
            f.focus(window, cx);
        }
    }

    fn pane_focus(&self, pane: &str, cx: &App) -> Option<FocusHandle> {
        if self.pane_view(pane) == PtyView::Peek {
            return None;
        }
        self.pane_term(pane).map(|t| t.view.read(cx).focus_target(cx))
    }

    fn load(&self, inst: Instance, window: &mut Window, cx: &mut Context<Self>) -> Copy {
        let mut copy = Copy { inst, id: 0, root: None, _watch: None, error: None };
        let (Some(runtime), Some(folder)) = (&self.runtime, self.folders.get(&copy.inst.name)) else {
            copy.error = Some(format!("no mod folder ~/.config/herdr2-app/mods/{}", copy.inst.name));
            return copy;
        };
        copy.id = mods::prepare_load(&copy.inst);
        self.mod_stamps.borrow_mut().entry(copy.inst.name.clone()).or_insert_with(|| crate::files::mod_stamp(&folder.dir));
        match runtime.try_load(&folder.dir, window, cx) {
            Ok(root) => {
                if self.file_events.is_none() {
                    copy._watch = runtime.watch(&root, window, cx).map_err(|e| tracing::warn!("{}: no hot reload: {e:#}", copy.inst.name)).ok();
                }
                copy.root = Some(root);
            }
            Err(e) => {
                tracing::warn!("mod {} failed to load: {e:#}", copy.inst.name);
                copy.error = Some(format!("{e:#}"));
                if !self.restarting_mods && (out_of_memory(&e) || runtime.memory_share() >= RESTART_MODS_AT) {
                    // Finish mounting before retrying all copies. Other failures on
                    // this VM must not restart the replacement again.
                    let failed = Rc::downgrade(runtime);
                    let name = copy.inst.name.clone();
                    cx.defer_in(window, move |this, window, cx| {
                        if failed.upgrade().is_some_and(|failed| this.runtime.as_ref().is_some_and(|current| Rc::ptr_eq(&failed, current))) {
                            this.recover_mods(&BTreeSet::from([name]), window, cx);
                        }
                    });
                }
            }
        }
        copy
    }

    fn refresh_mods(&self, cx: &mut Context<Self>) {
        self.refresh_mods_matching(|_| true, cx);
    }

    fn refresh_snapshot_mods(&self, cx: &mut Context<Self>) {
        self.refresh_mods_matching(mods::snapshot_changed, cx);
    }

    fn refresh_mods_matching(&self, changed: impl Fn(u64) -> bool, cx: &mut Context<Self>) {
        if let Some(runtime) = &self.runtime {
            for c in self.copies.values() {
                if let Some(root) = &c.root
                    && changed(c.id)
                {
                    let _ = runtime.refresh(root, cx);
                }
            }
        }
    }

    fn refresh_mod_slot(&self, slot: &str, cx: &mut Context<Self>) {
        if let Some(runtime) = &self.runtime
            && let Some(copy) = self.copies.get(slot)
            && let Some(root) = &copy.root
        {
            let _ = runtime.refresh(root, cx);
        }
    }

    /// How a terminal or ACP agent shows (`program` for mods): its agent, else what it runs.
    fn program(&self, addr: &str) -> Value {
        if let Some(p) = self.live.get(addr).or_else(|| self.ended_acp.get(addr)).and_then(|r| r.get("program")).filter(|v| !v.is_null()) {
            return p.clone();
        }
        let rec = self.live.get(addr).or_else(|| self.ended_acp.get(addr)).and_then(Value::as_object);
        program_of(rec.and_then(|r| r.get("report")).unwrap_or(&Value::Null), rec.and_then(running_argv))
    }

    fn normalize_ended_acp(addr: &str, mut v: Value) -> Value {
        let Some(obj) = v.as_object_mut() else {
            return json!({
                "address": addr,
                "acp": true,
                "reported": true,
                "state": "finished",
                "status": "ended",
            });
        };
        let report = obj.remove("status").unwrap_or(Value::Null);
        let app_hint = report
            .get("app")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| obj.get("agent").and_then(Value::as_str).filter(|s| !s.is_empty()));
        let mut prog = program_of(&json!({ "app": app_hint }), obj.get("argv"));
        prog["agent"] = json!(true);
        let raw_title = obj
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| obj.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()))
            .or(app_hint)
            .unwrap_or(addr)
            .to_owned();
        let shown = crate::terminal::shown_title(&raw_title).into_owned();
        obj.insert("acp".into(), json!(true));
        obj.insert("reported".into(), json!(true));
        obj.insert("state".into(), json!("finished"));
        obj.insert("status".into(), json!("ended"));
        obj.insert("report".into(), report);
        obj.insert("program".into(), prog);
        obj.insert("raw_title".into(), raw_title.into());
        obj.insert("title".into(), shown.into());
        v
    }

    /// Tells mods what changed (they re-render only if something did).
    fn publish(&mut self, cx: &mut Context<Self>) {
        self.note_pane_folders();
        let _ = self.sync_locked_space_folders(true);
        let m = &self.model;
        let home = home();
        let spaces: Vec<Value> = m
            .spaces
            .iter()
            .enumerate()
            .map(|(i, p)| {
                // The branch of the terminal the space shows first; for a space locked by an
                // open agent, prefer an agent pane so a plain shell cd'ing elsewhere doesn't drift it.
                let first = if m.locked_space_folders.contains_key(&p.id) {
                    p.tabs
                        .iter()
                        .flat_map(|c| c.root.panes())
                        .filter_map(|n| n.any_terminal().map(str::to_owned))
                        .find(|a| m.folder_info.contains_key(a) && (is_acp_addr(a) || self.is_agent_pty(a)))
                } else {
                    p.active_tab().and_then(|c| c.focused_pane()).and_then(|pane| m.any_address_of(&pane))
                };
                let branch = first.and_then(|a| m.folder_info.get(&a)).and_then(|f| f.branch.clone());
                model::space_json(m, p, i, branch.as_deref(), &home)
            })
            .collect();
        // A window's terminal with the keyboard first, then a layout terminal block.
        let block = overlay_terminal_block(&self.overlays, self.window_terminal.as_deref())
            .or_else(|| terminal_block(&self.chrome, self.focused_pane.as_deref()));
        let focused_pane = if block.is_some() { None } else { m.focused_pane() };
        let mut agents = Vec::new();
        let mut panes = Vec::new();
        let pane_addrs: HashSet<String> = m.spaces.iter().flat_map(|pr| pr.tabs.iter().flat_map(|ctx| ctx.root.panes().into_iter().filter_map(|p| p.any_terminal().map(str::to_owned)))).collect();
        let mut acp_by_space: HashMap<String, Vec<String>> = HashMap::new();
        let mut acp_unmatched: Vec<(String, String, String)> = Vec::new();
        for (addr, rec) in &self.live {
            let is_acp = rec.get("acp").and_then(Value::as_bool) == Some(true) || is_acp_addr(addr);
            let is_cli_agent = !is_acp && self.is_agent_pty(addr);
            if self.closing_terminals.contains_key(addr)
                || is_trashed_record(rec)
                || (!is_acp && !is_cli_agent)
                || rec.get("state").and_then(Value::as_str) != Some("live")
            {
                continue;
            }
            if pane_addrs.contains(addr)
                || (!self.is_cross_space_shell_launched_acp(addr, rec)
                    && (has_pane_ancestor(addr, &self.live, &pane_addrs)
                        || has_live_parent(addr, &self.live, &self.closing_terminals)))
            {
                continue;
            }
            let machine = addr.split_once('/').map(|(mc, _)| mc);
            let cwd = self.cwds.get(addr).map(String::as_str).or_else(|| rec.get("cwd").and_then(Value::as_str));
            if let Some(sp) = self.resolve_agent_space(addr, rec) {
                acp_by_space.entry(sp.id.clone()).or_default().push(addr.clone());
            } else {
                let space_id = match machine {
                    Some(mc) => format!("headless:{mc}"),
                    None => "headless:local".into(),
                };
                let space_name = cwd
                    .and_then(|c| std::path::Path::new(c).file_name().and_then(|n| n.to_str()).filter(|s| !s.is_empty()))
                    .map(str::to_owned)
                    .or_else(|| machine.map(str::to_owned))
                    .unwrap_or_else(|| "ACP Agents".into());
                acp_unmatched.push((space_id, space_name, addr.clone()));
            }
        }
        let acp_meta = |addr: &str| {
            let rec = self.live.get(addr).or_else(|| self.ended_acp.get(addr));
            let a = m.agents.get(addr);
            let title = rec
                .and_then(|r| r.get("title"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| addr.to_owned());
            let pinned = rec.and_then(|r| r.pointer("/labels/herdr.pinned")).and_then(Value::as_str).is_some_and(|v| !v.is_empty());
            let custom_name = rec
                .and_then(|r| r.pointer("/labels/herdr.name"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && !Self::is_auto_tab_name_for_addr(s, rec, addr))
                .map(str::to_owned);
            let app = a
                .and_then(|a| a.app.clone())
                .or_else(|| rec.and_then(|r| r.get("agent")).and_then(Value::as_str).map(str::to_owned));
            let cwd = self.cwds.get(addr).cloned().or_else(|| rec.and_then(|r| r.get("cwd")).and_then(Value::as_str).map(str::to_owned));
            let context_usage = rec.and_then(|r| r.get("context_usage")).cloned().unwrap_or(Value::Null);
            (rec.is_some(), a, title, pinned, custom_name, app, cwd, context_usage)
        };
        let agent_timing = |addr: &str| -> (Option<u64>, Option<u64>, u64) {
            let rec = self.live.get(addr).or_else(|| self.ended_acp.get(addr));
            let a = m.agents.get(addr);
            let is_ended = !self.live.contains_key(addr) && self.ended_acp.contains_key(addr);
            let working_since = if is_ended {
                None
            } else {
                a.and_then(|a| a.working_since)
                    .or_else(|| rec.and_then(|r| r.get("working_since")).and_then(Value::as_u64))
            };
            let mut work_ms = a
                .and_then(|a| a.work_ms)
                .or_else(|| rec.and_then(|r| r.get("work_ms")).and_then(Value::as_u64));
            if is_ended
                && work_ms.is_none()
                && rec.and_then(|r| r.get("turn")).and_then(Value::as_u64).unwrap_or(0) > 0
                && let (Some(c), Some(f)) = (
                    rec.and_then(|r| r.get("created_ms")).and_then(Value::as_u64),
                    rec.and_then(|r| r.get("finished_ms")).and_then(Value::as_u64),
                )
            {
                work_ms = Some(f.saturating_sub(c));
            }
            let total_work_ms = a
                .map(|a| a.total_work_ms)
                .unwrap_or(0)
                .max(rec.and_then(|r| r.get("total_work_ms")).and_then(Value::as_u64).unwrap_or(0))
                .max(work_ms.unwrap_or(0));
            (working_since, work_ms, total_work_ms)
        };
        let agent_appeared_ms = |addr: &str| -> u64 {
            let rec = self.live.get(addr).or_else(|| self.ended_acp.get(addr));
            rec.and_then(|r| r.get("program_started_ms"))
                .and_then(Value::as_u64)
                .filter(|&v| v > 0)
                .or_else(|| rec.and_then(|r| r.get("created_ms")).and_then(Value::as_u64))
                .unwrap_or(0)
        };
        let appearance_sort_key = |ts: u64| if ts > 0 { ts } else { u64::MAX };
        let push_acp = |agents: &mut Vec<Value>, addr: &str, space_id: &str, space_name: &str| {
            let (has_rec, a, title, pinned, custom_name, app, _, context_usage) = acp_meta(addr);
            if !has_rec { return; }
            let is_acp = is_acp_addr(addr)
                || self.live.get(addr).and_then(|r| r.get("acp")).and_then(Value::as_bool) == Some(true);
            let (working_since, work_ms, total_work_ms) = agent_timing(addr);
            let created_ms = agent_appeared_ms(addr);
            let live_rec = self.live.get(addr).or_else(|| self.ended_acp.get(addr));
            let semantic_title = live_rec.and_then(|r| r.get("semantic_title")).and_then(Value::as_str).filter(|s| !s.is_empty());
            let micro_summary = live_rec.and_then(|r| r.get("micro_summary")).and_then(Value::as_str).filter(|s| !s.is_empty());
            let eff_status = m.status(addr).unwrap_or("idle");
            let (status_source, status_kind, status_reason) = self.status_presentation_meta(addr, Some(eff_status));
            agents.push(json!({
                "address": addr, "acp": is_acp, "pane": Value::Null, "space": space_id, "space_name": space_name,
                "tab": Value::Null, "tab_index": 0, "tab_name": "headless",
                "status": eff_status,
                "manual_status": a.and_then(|a| a.manual_status.clone()),
                "status_source": status_source,
                "status_kind": status_kind,
                "status_reason": status_reason,
                "ai_status_kind": status_kind,
                "ai_status_summary": status_reason,
                "app": app, "program": self.program(addr), "title": title,
                "custom_name": custom_name,
                "semantic_title": semantic_title,
                "micro_summary": micro_summary,
                "context_usage": context_usage,
                "created_ms": created_ms,
                "working_since": working_since,
                "work_ms": work_ms,
                "total_work_ms": total_work_ms,
                "seq": a.map(|a| a.seq).unwrap_or(0),
                "pinned": pinned,
                "focused": self.peeked_agent.as_deref() == Some(addr),
            }));
        };
        for pr in &m.spaces {
            let sp_start = agents.len();
            for (ci, ctx) in pr.tabs.iter().enumerate() {
                for p in ctx.root.panes() {
                    let focused = m.active.as_deref() == Some(pr.id.as_str()) && focused_pane.as_deref() == Some(p.id.as_str());
                    let tab_focused = ctx.focused_pane().as_deref() == Some(p.id.as_str());
                    let zoomed = ctx.zoomed.as_deref() == Some(p.id.as_str());
                    if let Some(addr) = p.acp_terminal() {
                        let (_, a, title, pinned, custom_name, app, cwd, context_usage) = acp_meta(addr);
                        let is_live = self.live.contains_key(addr);
                        let is_ended = !is_live && self.ended_acp.contains_key(addr);
                        let status = if is_ended { "ended" } else { m.status(addr).unwrap_or("idle") };
                        let (working_since, work_ms, total_work_ms) = agent_timing(addr);
                        let live_rec = self.live.get(addr).or_else(|| self.ended_acp.get(addr));
                        let semantic_title = live_rec.and_then(|r| r.get("semantic_title")).and_then(Value::as_str).filter(|s| !s.is_empty());
                        let micro_summary = live_rec.and_then(|r| r.get("micro_summary")).and_then(Value::as_str).filter(|s| !s.is_empty());
                        let manual_status = a.and_then(|a| a.manual_status.clone());
                        let (status_source, status_kind, status_reason) = self.status_presentation_meta(addr, Some(status));
                        panes.push(json!({
                            "pane": p.id, "acp": true, "mod": "peek", "terminal": addr, "tab": ctx.id, "title": title,
                            "custom_name": custom_name,
                            "semantic_title": semantic_title,
                            "micro_summary": micro_summary,
                            "cwd": cwd, "branch": m.folder_info.get(addr).and_then(|f| f.branch.clone()),
                            "status": status,
                            "manual_status": manual_status,
                            "status_source": status_source,
                            "status_kind": status_kind,
                            "status_reason": status_reason,
                            "ai_status_kind": status_kind,
                            "ai_status_summary": status_reason,
                            "app": app, "program": self.program(addr),
                            "context_usage": context_usage,
                            "working_since": working_since,
                            "work_ms": work_ms,
                            "total_work_ms": total_work_ms,
                            "focused": focused, "tab_focused": tab_focused, "zoomed": zoomed, "movable": self.pane_movable(&p.id),
                        }));
                        // Never emit unlisted ACP tabs (e.g. finished agents awaiting `check_closed`)
                        // as transient ghost rows in the Agents sidebar.
                        if (is_live || self.just_born(addr))
                            && !is_ended
                            && !self.closing_terminals.contains_key(addr)
                            && !self.live.get(addr).is_some_and(is_trashed_record)
                        {
                            let created_ms = agent_appeared_ms(addr);
                            agents.push(json!({
                                "address": addr, "acp": true, "pane": p.id, "space": pr.id, "space_name": m.space_name(pr, &home),
                                "tab": ctx.id, "tab_index": ci + 1, "tab_name": Model::tab_name(pr, ctx),
                                "status": status,
                                "manual_status": manual_status,
                                "status_source": status_source,
                                "status_kind": status_kind,
                                "status_reason": status_reason,
                                "ai_status_kind": status_kind,
                                "ai_status_summary": status_reason,
                                "app": app, "program": self.program(addr), "title": title,
                                "custom_name": custom_name,
                                "semantic_title": semantic_title,
                                "micro_summary": micro_summary,
                                "context_usage": context_usage,
                                "created_ms": created_ms,
                                "working_since": working_since,
                                "work_ms": work_ms,
                                "total_work_ms": total_work_ms,
                                "seq": a.map(|a| a.seq).unwrap_or(0),
                                "pinned": pinned,
                                "focused": focused || self.peeked_agent.as_deref() == Some(addr),
                            }));
                        }
                        continue;
                    }
                    // A mod pane: what it shows, no terminal.
                    if let Some(Content::Mod { name, .. }) = p.content() {
                        panes.push(json!({ "pane": p.id, "terminal": null, "mod": name, "tab": ctx.id, "title": name, "focused": focused, "tab_focused": tab_focused, "zoomed": zoomed, "movable": self.pane_movable(&p.id) }));
                        continue;
                    }
                    let Some(addr) = p.terminal() else { continue };
                    let a = m.agents.get(addr);
                    let title = self
                        .terms
                        .get(&p.id)
                        .map(|t| t.view.read(cx).title.clone())
                        .filter(|s| !s.is_empty() && s != addr)
                        .or_else(|| {
                            self.live
                                .get(addr)
                                .and_then(|r| r.get("title"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                        });
                    let view = self.tab_pty_view(&p.id, addr);
                    let live_rec = self.live.get(addr);
                    let custom_name = live_rec
                        .and_then(|r| r.pointer("/labels/herdr.name"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty() && !Self::is_auto_tab_name_for_addr(s, live_rec, addr));
                    let semantic_title = self.live.get(addr).and_then(|r| r.get("semantic_title")).and_then(Value::as_str).filter(|s| !s.is_empty());
                    let micro_summary = self.live.get(addr).and_then(|r| r.get("micro_summary")).and_then(Value::as_str).filter(|s| !s.is_empty());
                    let (working_since, work_ms, total_work_ms) = agent_timing(addr);
                    let pane_status = m.status(addr);
                    let manual_status = a.and_then(|a| a.manual_status.clone());
                    let (pane_status_source, pane_status_kind, pane_status_reason) =
                        self.status_presentation_meta(addr, pane_status);
                    let pane_cwd = self
                        .cwds
                        .get(addr)
                        .cloned()
                        .or_else(|| live_rec.and_then(|r| self.agent_live_cwd(addr, r)));
                    panes.push(json!({
                        "pane": p.id, "terminal": addr, "tab": ctx.id, "title": title.clone().unwrap_or_default(),
                        "custom_name": custom_name,
                        "semantic_title": semantic_title,
                        "micro_summary": micro_summary,
                        "cwd": pane_cwd, "branch": m.folder_info.get(addr).and_then(|f| f.branch.clone()),
                        "status": pane_status,
                        "manual_status": manual_status,
                        "status_source": pane_status_source,
                        "status_kind": pane_status_kind,
                        "status_reason": pane_status_reason,
                        "ai_status_kind": pane_status_kind,
                        "ai_status_summary": pane_status_reason,
                        "app": a.and_then(|a| a.app.clone()), "program": self.program(addr),
                        "structured": view.has_chat(), "splitView": view == PtyView::Split,
                        "working_since": working_since,
                        "work_ms": work_ms,
                        "total_work_ms": total_work_ms,
                        "focused": focused, "tab_focused": tab_focused, "zoomed": zoomed, "movable": self.pane_movable(&p.id),
                    }));
                    if self.closing_terminals.contains_key(addr) || self.live.get(addr).is_some_and(is_trashed_record) {
                        continue;
                    }
                    let Some(status) = pane_status
                        .or_else(|| self.has_live_owned_child(addr).then_some("idle"))
                        .or_else(|| self.is_agent_pty(addr).then_some("idle"))
                    else {
                        continue;
                    };
                    let (status_source, status_kind, status_reason) = self.status_presentation_meta(addr, Some(status));
                    let created_ms = agent_appeared_ms(addr);
                    agents.push(json!({
                        "address": addr, "pane": p.id, "space": pr.id, "space_name": m.space_name(pr, &home),
                        "tab": ctx.id, "tab_index": ci + 1, "tab_name": Model::tab_name(pr, ctx),
                        "status": status,
                        "manual_status": manual_status,
                        "status_source": status_source,
                        "status_kind": status_kind,
                        "status_reason": status_reason,
                        "ai_status_kind": status_kind,
                        "ai_status_summary": status_reason,
                        "app": a.and_then(|a| a.app.clone()), "program": self.program(addr), "title": title.unwrap_or_default(),
                        "custom_name": custom_name,
                        "semantic_title": semantic_title,
                        "micro_summary": micro_summary,
                        "created_ms": created_ms,
                        "working_since": working_since,
                        "work_ms": work_ms,
                        "total_work_ms": total_work_ms,
                        "seq": a.map(|a| a.seq).unwrap_or(0),
                        "pinned": self.live.get(addr).and_then(|r| r.pointer("/labels/herdr.pinned")).and_then(Value::as_str).is_some_and(|v| !v.is_empty()),
                        "focused": m.active.as_deref() == Some(pr.id.as_str()) && focused_pane.as_deref() == Some(p.id.as_str()),
                    }));
                }
            }
            if let Some(mut matched) = acp_by_space.remove(&pr.id) {
                matched.sort_by(|a, b| {
                    appearance_sort_key(agent_appeared_ms(a))
                        .cmp(&appearance_sort_key(agent_appeared_ms(b)))
                        .then_with(|| a.cmp(b))
                });
                let sp_name = m.space_name(pr, &home);
                for addr in matched {
                    push_acp(&mut agents, &addr, &pr.id, &sp_name);
                }
            }
            agents[sp_start..].sort_by_key(|v| appearance_sort_key(v.get("created_ms").and_then(Value::as_u64).unwrap_or(0)));
        }
        acp_unmatched.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| appearance_sort_key(agent_appeared_ms(&a.2)).cmp(&appearance_sort_key(agent_appeared_ms(&b.2))))
                .then_with(|| a.2.cmp(&b.2))
        });
        for (space_id, space_name, addr) in acp_unmatched {
            push_acp(&mut agents, &addr, &space_id, &space_name);
        }
        let focused = m.active_space().and_then(|p| {
            let ctx = p.active_tab()?;
            if let Some(block) = block {
                let address = block.terminal()?;
                return Some(json!({ "space": p.id, "tab": ctx.id, "pane": null, "terminal": address,
                    "shown": null, "agent": self.shown_agent(), "cwd": self.cwds.get(address) }));
            }
            let pane = ctx.focused_pane()?;
            let cwd = (if self.shows_agent() { self.shown_agent() } else { m.any_address_of(&pane) }).and_then(|a| self.cwds.get(&a).cloned());
            Some(json!({ "space": p.id, "tab": ctx.id, "terminal": m.any_address_of(&pane), "shown": self.swapped.get(&pane),
                "pane": pane, "agent": self.shown_agent(), "cwd": cwd }))
        });
        let machines = self.documents.iter().map(|(name, slot)| json!({
            "name": (!name.is_empty()).then_some(name), "layout": slot.layout(),
        })).collect();
        let mut changed = mods::publish_machines(Value::Array(machines));
        self.sync_trashed_agents();
        let away_changed = self.reconcile_briefing_away(&agents);
        changed |= mods::publish_spaces(Value::Array(spaces));
        changed |= mods::publish_agents(Value::Array(agents));
        changed |= mods::publish_panes(Value::Array(panes));
        changed |= mods::publish_focused(focused.unwrap_or(Value::Null));
        changed |= mods::publish_floats(self.float_placements());
        changed |= mods::publish_layout(&self.chrome);
        if away_changed {
            self.refresh_mods(cx);
        } else if changed {
            self.refresh_snapshot_mods(cx);
        }
        self.write_where(cx);
    }

    /// Tells the core where each terminal lives, in words: the `where` label,
    /// `<space> / <tab>`, which hc shows in its picker and `ls`.
    /// Sub-agents get their parent's. The ids (`herdr.space`,
    /// `herdr.tab`) are what the app groups by; only this follows renames
    /// and moves. Written only when it changes.
    fn write_where(&mut self, cx: &mut Context<Self>) {
        let m = &self.model;
        let home = home();
        let mut want: HashMap<String, String> = HashMap::new();
        for p in &m.spaces {
            let name = m.space_name(p, &home);
            for c in &p.tabs {
                for a in model::any_addresses(&c.root) {
                    want.insert(a, format!("{name} / {}", Model::tab_name(p, c)));
                }
            }
        }
        for addr in self.live.keys() {
            if want.contains_key(addr) {
                continue;
            }
            let mut cur = addr.clone();
            for _ in 0..32 {
                let Some(p) = self.live.get(&cur).and_then(|r| r.get("parent")).and_then(Value::as_str) else { break };
                if let Some(place) = want.get(p).cloned() {
                    want.insert(addr.clone(), place);
                    break;
                }
                cur = p.to_owned();
            }
        }
        self.written_where.retain(|a, _| self.live.contains_key(a));
        for (addr, place) in want {
            if self.written_where.get(&addr) == Some(&place) || !self.live.contains_key(&addr) {
                continue;
            }
            // Off the UI thread (a terminal on a slow machine answers late); a
            // failed write is forgotten so the next publish tries again.
            self.written_where.insert(addr.clone(), place.clone());
            let core = self.core.clone();
            cx.spawn(async move |this, cx| {
                let (method, params) = if is_acp_addr(&addr) {
                    ("agent.label", json!({ "agent": addr, "labels": { "where": place } }))
                } else {
                    ("terminal.label", json!({ "terminal": addr, "labels": { "where": place } }))
                };
                let Err(e) = cx.background_executor().spawn(async move { core.call(method, params) }).await else { return };
                tracing::warn!("where label for {addr}: {e:#}");
                let _ = this.update(cx, |this, _| {
                    if this.written_where.get(&addr) == Some(&place) {
                        this.written_where.remove(&addr);
                    }
                });
            })
            .detach();
        }
    }

    fn flush_documents(&mut self, refresh: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.draining || !self.documents_watching { return; }
        let generation = self.core_generation;
        for (machine, slot) in &mut self.documents {
            slot.dirty |= refresh;
            if !slot.ready() { continue; }
            let doc = crate::mirror::Document::capture(&self.model, (!machine.is_empty()).then_some(machine.as_str()));
            let write = (self.drag.is_none() && slot.available && slot.document.as_ref() != Some(&doc)).then_some(doc);
            if write.is_none() && slot.available && !slot.dirty { continue; }
            let (tx, rx) = std::sync::mpsc::channel();
            slot.pending = Some(rx);
            slot.dirty = false;
            let work = crate::mirror_sync::Work { machine: machine.clone(), version: slot.version, write };
            let core = self.core.clone();
            // Quit can block the foreground before the continuation gets a turn.
            let job = cx.background_executor().spawn(async move {
                let (machine, outcome) = crate::mirror_sync::round(&core, work);
                let _ = tx.send(outcome);
                machine
            });
            cx.spawn_in(window, async move |this, cx| {
                let machine = job.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if generation != this.core_generation || this.draining { return; }
                    let result = this.documents.get_mut(&machine).and_then(|s| s.pending.take()).and_then(|rx| rx.try_recv().ok());
                    if let Some(result) = result
                        && this.documents_updated(None, vec![(machine, result)], window, cx) { this.sync(window, cx); }
                });
            }).detach();
        }
    }

    fn layout_notice(&mut self, title: &str, body: &str, window: &mut Window, cx: &mut Context<Self>) {
        let spec = json!({"kind":"toast", "notification":{"title":title,"body":body,"level":"info"}});
        self.open_overlay(mods::new_overlay_id(), spec, window, cx);
    }

    /// Finish the accepted edit and any newer projection before the window goes.
    pub fn drain_documents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.draining { return; }
        self.save();
        self.draining = true;
        QUITTING.store(true, std::sync::atomic::Ordering::SeqCst);
        while let Some(address) = self.pending_terminals.keys().next().cloned() {
            let pending = self.pending_terminals.remove(&address).unwrap();
            let timeout = Duration::from_secs(if address.contains('/') { 2 } else { 10 });
            let result = pending.reply.recv_timeout(timeout).unwrap_or_else(|e| Err(format!("terminal change did not finish before quit: {e}")));
            self.apply_terminal_change(address, pending.change, result, window, cx);
        }
        let machines = self.documents.keys().cloned().collect::<Vec<_>>();
        for machine in machines {
            let timeout = Duration::from_secs(if machine.is_empty() { 10 } else { 2 });
            let deadline = Instant::now() + timeout;
            let pending = self.documents.get_mut(&machine).and_then(|s| s.pending.take());
            if let Some(pending) = pending {
                match pending.recv_timeout(timeout) {
                    Ok(result) => { self.documents_updated(None, vec![(machine.clone(), result)], window, cx); }
                    Err(e) => {
                        tracing::error!("layout on {machine:?} could not finish saving before quit: {e}");
                        continue;
                    }
                }
            }
            let slot = &self.documents[&machine];
            let doc = crate::mirror::Document::capture(&self.model, (!machine.is_empty()).then_some(machine.as_str()));
            if slot.document.as_ref() == Some(&doc) { continue; }
            if !slot.available {
                tracing::error!("layout on {machine:?} could not save before quit: {}", slot.error.as_deref().unwrap_or("machine unavailable"));
                continue;
            }
            let work = crate::mirror_sync::Work { machine: machine.clone(), version: slot.version, write: Some(doc) };
            let result = crate::mirror_sync::round_timeout(&self.core, work, deadline.saturating_duration_since(Instant::now()));
            self.documents_updated(None, vec![result], window, cx);
        }
        self.save_view();
    }

    fn documents_updated(&mut self, machines: Option<Value>, results: Vec<(String, crate::mirror_sync::Outcome)>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        use crate::mirror_sync::Outcome;
        let mut changed = false;
        // The listing every 500 ms brings the machines alone: redraw only when
        // one's state moved, or the whole window draws twice a second for nothing.
        let shown = |d: &std::collections::BTreeMap<String, crate::mirror_sync::Slot>| {
            d.iter().map(|(m, s)| (m.clone(), s.connected, s.available, s.blocked, s.error.clone(), s.layout())).collect::<Vec<_>>()
        };
        let (listing, was) = (results.is_empty(), shown(&self.documents));
        for (machine, result) in results {
            let Some(slot) = self.documents.get_mut(&machine) else { continue };
            let first = slot.document.is_none();
            slot.read_attempted = true;
            let (document, version, replace, conflict) = match result {
                Outcome::Read(d, v) => {
                    let replace = !slot.available || slot.version != v || slot.document.is_none();
                    let projection = crate::mirror::Document::capture(&self.model, (!machine.is_empty()).then_some(machine.as_str()));
                    let unsent = slot.document.as_ref().is_some_and(|old| old != &projection);
                    let conflict = replace && unsent && projection != d;
                    (d, v, replace, conflict)
                }
                Outcome::Written(d, v) => (d, v, false, false),
                Outcome::Conflict(d, v) => (d, v, true, true),
                error @ (Outcome::Unavailable(_) | Outcome::Undecodable(_) | Outcome::Blocked(_)) => {
                    let blocked = !matches!(&error, Outcome::Unavailable(_));
                    let error = match error {
                        Outcome::Unavailable(e) | Outcome::Undecodable(e) | Outcome::Blocked(e) => e,
                        _ => unreachable!(),
                    };
                    let notify = slot.connected && blocked && slot.notified_error.as_ref() != Some(&error);
                    slot.available = false;
                    slot.blocked = blocked;
                    if slot.connected || slot.error.is_none() { slot.error = Some(error.clone()); }
                    if notify {
                        tracing::warn!("layout on {machine:?} unavailable: {error}");
                        slot.notified_error = Some(error.clone());
                        self.layout_notice("Layout unavailable", &format!("{}: {error}", if machine.is_empty() { "This machine" } else { &machine }), window, cx);
                    }
                    continue;
                }
            };
            slot.version = version;
            slot.available = slot.connected;
            slot.blocked = false;
            if slot.connected { slot.error = None; slot.notified_error = None; }
            slot.document = Some(document.clone());
            if replace {
                let on = (!machine.is_empty()).then_some(machine.as_str());
                document.replace(&mut self.model, on);
                if first && let Some(view) = &self.initial_view { view.apply_machine(&mut self.model, on); }
                changed = true;
            }
            if conflict {
                self.layout_notice("Layout changed elsewhere", "The other screen's layout is shown.", window, cx);
            }
        }
        if let Some(machines) = machines {
            // Temporary machines are agents' short-lived sandboxes: the app leaves them out.
            let kept = || machines["machines"].as_array().into_iter().flatten().filter(|m| m["temporary"] != true);
            let states = kept().filter_map(|m| Some((m["name"].as_str()?, m["state"].as_str()?))).collect::<HashMap<_, _>>();
            for machine in kept() {
                let Some(name) = machine["name"].as_str() else { continue };
                let state = machine["state"].as_str().unwrap_or("unavailable");
                let reason = (state != "connected").then(|| machine["why"].as_str().map(str::to_owned).unwrap_or_else(|| match state {
                    "needs_update" => format!("{name} needs a core update; run h2 machine update {name}"),
                    "needs_login" => format!("{name} needs login; run h2 machine login {name}"),
                    _ => format!("{name} is {state}"),
                }));
                self.documents.entry(name.to_owned()).or_default().connection(state == "connected", machine["since_ms"].as_u64(), reason);
            }
            if self.model.spaces.iter().any(|s| s.machine.as_deref().is_some_and(|m| !states.contains_key(m))) {
                let mut view = crate::mirror::View::capture(&self.model);
                if let Some(saved) = &self.initial_view {
                    view.preserve_unloaded(saved, |m| self.documents.get(m.unwrap_or("")).is_some_and(|s| s.document.is_some()));
                }
                self.initial_view = Some(view);
            }
            self.documents.retain(|m, _| m.is_empty() || states.contains_key(m.as_str()));
            self.synced_ai_language.retain(|m, _| {
                self.documents.get(m).is_some_and(|slot| slot.connected)
            });
            self.sync_ai_language();
            self.warm_drove_probe();
            let before = self.model.spaces.len();
            self.model.spaces.retain(|s| s.machine.as_deref().is_none_or(|m| states.contains_key(m)));
            changed |= before != self.model.spaces.len();
        }
        if !listing || changed || shown(&self.documents) != was {
            self.publish(cx);
            cx.notify();
        }
        changed
    }

    // ---- core facts --------------------------------------------------------

    /// What a terminal view takes from the core's facts: its folder, fallback roots, and where right-clicks go.
    fn tell_term(&self, view: &Entity<TerminalView>, addr: &str, cx: &mut Context<Self>) {
        let space_folder = self
            .model
            .pane_of(addr)
            .and_then(|p| self.model.space_of(&p))
            .or_else(|| self.model.active_space())
            .map(|s| s.folder.as_str())
            .filter(|f| !f.is_empty());
        let cwd = self
            .cwds
            .get(addr)
            .map(String::as_str)
            .or_else(|| self.live.get(addr).and_then(|r| r.get("cwd")).and_then(Value::as_str))
            .or(space_folder)
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from);
        let mut fallback_roots = Vec::new();
        if let Some(top) = self.model.folder_info.get(addr).map(|f| f.top.as_str()).filter(|s| !s.is_empty()) {
            let p = std::path::PathBuf::from(top);
            if cwd.as_ref() != Some(&p) {
                fallback_roots.push(p);
            }
        }
        if let Some(sf) = space_folder {
            let p = std::path::PathBuf::from(sf);
            if cwd.as_ref() != Some(&p) && !fallback_roots.contains(&p) {
                fallback_roots.push(p);
            }
        }
        let to_program = self.live.get(addr).and_then(|r| r.pointer("/labels/herdr.right-click")).and_then(Value::as_str) == Some("program");
        view.update(cx, |v, _| {
            v.cwd = cwd;
            v.fallback_roots = fallback_roots;
            v.right_click_to_program = to_program;
        });
    }

    fn ordered_live_values(&self) -> Value {
        Value::Array(
            self.live_order
                .iter()
                .filter(|a| !self.closing_terminals.contains_key(*a))
                .filter_map(|a| self.live.get(a).cloned())
                .collect(),
        )
    }

    fn write_core_label(core: Arc<Core>, addr: String, key: &'static str, value: String, cx: &App) {
        let labels = json!({ key: value });
        cx.background_executor()
            .spawn(async move {
                let (method, params) = if is_acp_addr(&addr) {
                    ("agent.label", json!({ "agent": addr, "labels": labels }))
                } else {
                    ("terminal.label", json!({ "terminal": addr, "labels": labels }))
                };
                if let Err(e) = core.call(method, params) {
                    tracing::warn!("{key} label: {e:#}");
                }
            })
            .detach();
    }

    /// Updates `herdr.name` locally, shields it briefly against in-flight core listings,
    /// publishes `terminals()` (refreshing sub-agent rows immediately), and persists to Core.
    /// Auto/generic program names (e.g. "Antigravity", "Claude Code") are normalized to empty
    /// so dynamic `semantic_title` / live title updates remain active.
    fn apply_agent_custom_name(&mut self, addr: &str, trimmed: &str, cx: &mut Context<Self>) {
        let effective = {
            let rec = self.live.get(addr).or_else(|| self.ended_acp.get(addr));
            if trimmed.is_empty() || Self::is_auto_tab_name_for_addr(trimmed, rec, addr) {
                ""
            } else {
                trimmed
            }
        };
        for map in [&mut self.live, &mut self.ended_acp] {
            if let Some(obj) = map.get_mut(addr).and_then(Value::as_object_mut)
                && let Some(labels) = obj.entry("labels").or_insert_with(|| json!({})).as_object_mut()
            {
                if effective.is_empty() {
                    labels.remove("herdr.name");
                } else {
                    labels.insert("herdr.name".into(), json!(effective));
                }
            }
        }
        self.pending_names.insert(addr.to_owned(), (effective.to_owned(), Instant::now()));
        if mods::publish_terminals(self.ordered_live_values()) {
            self.refresh_snapshot_mods(cx);
        }
        Self::write_core_label(self.core.clone(), addr.to_owned(), "herdr.name", effective.to_owned(), cx);
    }

    fn best_terminal_view(&self, address: &str, cx: &App) -> Option<Entity<TerminalView>> {
        let own_pane = self.model.pane_of(address);
        self.terms
            .iter()
            .filter(|(_, t)| t.address == address)
            .max_by_key(|(pane, t)| {
                let view = t.view.read(cx);
                (view.on_screen_this_frame(), own_pane.as_deref() == Some(pane.as_str()))
            })
            .map(|(_, t)| t.view.clone())
    }

    fn terminals_listed(&mut self, v: Value, window: &mut Window, cx: &mut Context<Self>) {
        let mut live = HashMap::new();
        let mut order = Vec::new();
        for mut t in v.get("terminals").and_then(Value::as_array).cloned().unwrap_or_default() {
            let Some(obj) = t.as_object_mut() else { continue };
            if let Some(a) = self.normalize_listed_terminal(obj) {
                order.push(a.clone());
                live.insert(a, Value::Object(obj.clone()));
            }
        }
        for mut agent in v.get("agents").and_then(Value::as_array).cloned().unwrap_or_default() {
            let Some(obj) = agent.as_object_mut() else { continue };
            let Some(addr) = obj.get("address").and_then(Value::as_str).map(str::to_owned) else { continue };
            let report = obj.remove("status").unwrap_or(Value::Null);
            let raw_state = report.get("state").and_then(Value::as_str).or_else(|| report.as_str()).map(str::to_owned);
            let inbox_len = obj.get("inbox_len").and_then(Value::as_u64).unwrap_or(0);
            let word = match raw_state.as_deref() {
                Some("working") => json!("working"),
                Some("starting") if inbox_len > 0 => json!("working"),
                Some("starting") => json!("starting"),
                Some("blocked" | "error") => json!("blocked"),
                _ => json!("idle"),
            };
            let app_hint = report
                .get("app")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| obj.get("agent").and_then(Value::as_str).filter(|s| !s.is_empty()));
            let mut prog = program_of(&json!({ "app": app_hint }), obj.get("argv"));
            prog["agent"] = json!(true);
            let raw_title = obj
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| obj.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()))
                .or(app_hint)
                .unwrap_or(&addr)
                .to_owned();
            let shown = crate::terminal::shown_title(&raw_title).into_owned();
            let rep_kind = report
                .get("kind")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or(Value::Null, |s| json!(s));
            let perm_title = obj
                .get("pending_permission")
                .and_then(|p| p.get("title"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    obj.get("pending_question")
                        .and_then(|q| q.get("title"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });
            let rep_msg = perm_title
                .or_else(|| {
                    report
                        .get("msg")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && !s.starts_with("approval needed"))
                })
                .map_or(Value::Null, |s| json!(s));
            obj.insert("acp".into(), json!(true));
            obj.insert("reported".into(), json!(true));
            obj.insert("raw_state".into(), raw_state.map_or(Value::Null, Value::String));
            obj.insert("status".into(), word);
            obj.insert("ai_status_kind".into(), rep_kind);
            obj.insert("ai_status_summary".into(), rep_msg);
            obj.insert("report".into(), report);
            obj.insert("program".into(), prog);
            obj.insert("raw_title".into(), raw_title.into());
            obj.insert("title".into(), shown.into());
            order.push(addr.clone());
            live.insert(addr, Value::Object(obj.clone()));
        }
        let prev_workspace_agents = self.collect_active_workspace_agent_spaces();
        self.live = live;
        self.live_order = order;
        self.shell_child_seen.retain(|a, _| self.live.contains_key(a));
        self.manual_statuses.retain(|a, _| self.live.contains_key(a));
        self.blocked_holds.retain(|a, _| self.live.contains_key(a));
        self.user_action_at.retain(|a, _| self.live.contains_key(a));
        let now_pending = Instant::now();
        self.pending_names.retain(|addr, (want, at)| {
            let Some(rec) = self.live.get(addr) else {
                return false;
            };
            let cur = rec.pointer("/labels/herdr.name").and_then(Value::as_str).unwrap_or_default();
            if cur == want.as_str() || now_pending.saturating_duration_since(*at) >= Duration::from_secs(3) {
                return false;
            }
            true
        });
        for (addr, (want, _)) in &self.pending_names {
            if let Some(obj) = self.live.get_mut(addr).and_then(Value::as_object_mut)
                && let Some(labels) = obj.entry("labels").or_insert_with(|| json!({})).as_object_mut()
            {
                if want.is_empty() {
                    labels.remove("herdr.name");
                } else {
                    labels.insert("herdr.name".into(), json!(want));
                }
            }
        }
        self.pending_trash.retain(|addr, (want, at)| {
            let Some(rec) = self.live.get(addr) else {
                return false;
            };
            let cur = rec.pointer("/labels/herdr.trashed").and_then(Value::as_str).unwrap_or_default();
            if cur == want.as_str() || now_pending.saturating_duration_since(*at) >= Duration::from_secs(3) {
                return false;
            }
            true
        });
        for (addr, (want, _)) in &self.pending_trash {
            if let Some(obj) = self.live.get_mut(addr).and_then(Value::as_object_mut)
                && let Some(labels) = obj.entry("labels").or_insert_with(|| json!({})).as_object_mut()
            {
                labels.insert("herdr.trashed".into(), json!(want));
                if !want.is_empty() {
                    labels.insert("herdr.space".into(), json!(""));
                    labels.insert("herdr.tab".into(), json!(""));
                    labels.insert("herdr.parked".into(), json!("1"));
                }
            }
        }
        let closed_spaces = self.reconcile_closed_agents_after_listing(prev_workspace_agents, cx);
        self.pending_pair_unbind.retain(|addr, (closed_sub, at)| {
            let Some(rec) = self.live.get(addr) else {
                return false;
            };
            let has_pair_agent = rec
                .pointer("/labels/pair.agent")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            let live_sub = rec
                .pointer("/labels/pair.sub")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| qualify_peer_addr(s, addr));
            if !has_pair_agent && live_sub.is_none() {
                return false;
            }
            // A newly bound live sub-agent (`pair.sub`) always supersedes a pending unbind,
            // whether the unbind closed a live sub-agent (`Some(old)`) or a `pair-pending`
            // placeholder (`None`).
            if let Some(cur) = live_sub.as_deref()
                && closed_sub.as_deref() != Some(cur)
            {
                return false;
            }
            // Likewise, if a brand-new live `pair.role=sub` child of `addr` already appeared in
            // `self.live` (and is not being closed), the user has re-bound a fresh sub-agent.
            let has_new_live_sub = self.live.iter().any(|(sub_a, sub_r)| {
                !self.closing_terminals.contains_key(sub_a)
                    && is_pair_sub_record(sub_r)
                    && is_sub_agent_of(sub_a, sub_r, addr)
                    && closed_sub.as_deref() != Some(sub_a.as_str())
            });
            if has_new_live_sub {
                return false;
            }
            now_pending.saturating_duration_since(*at) < Duration::from_secs(3)
        });
        for addr in self.pending_pair_unbind.keys() {
            clear_pair_labels_on_record(self.live.get_mut(addr));
        }
        self.ai_terminal_states.retain(|a, _| self.live.contains_key(a));
        self.acknowledged_output_at.retain(|a, _| self.live.contains_key(a));
        self.pending_ai_alerts.retain(|(a, _)| self.live.contains_key(a));
        self.ai_last_attempt.retain(|a, _| self.live.contains_key(a));
        self.ai_digest_attempted.retain(|a, _| self.live.contains_key(a));
        self.last_agent_titles.retain(|a, _| self.live.contains_key(a));
        self.closing_terminals.retain(|addr, completed| !*completed || self.live.contains_key(addr));
        // Seed `manual_status` on live records before inferring or publishing `terminals()`.
        // Also strip any lingering CLI agent task info when a PTY terminal has returned to its shell.
        let addrs: Vec<String> = self.live.keys().cloned().collect();
        for addr in addrs {
            let is_acp = is_acp_addr(&addr)
                || self.live.get(&addr).and_then(|r| r.get("acp")).and_then(Value::as_bool) == Some(true);
            let is_agent_prog = self.live.get(&addr).and_then(|r| r.pointer("/program/agent")).and_then(Value::as_bool) == Some(true);
            let is_parked = self.live.get(&addr).is_some_and(Self::is_parked_terminal_record);
            let is_shell_prog = !is_acp
                && !is_parked
                && !is_agent_prog
                && self.live.get(&addr).and_then(|r| r.pointer("/program/shell")).and_then(Value::as_bool) == Some(true);
            if !is_acp && is_agent_prog {
                let view_title = self
                    .best_terminal_view(&addr, cx)
                    .map(|v| v.read(cx).title.clone())
                    .filter(|s| !s.is_empty());
                let rec_title = self
                    .live
                    .get(&addr)
                    .and_then(|r| r.get("title"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if let Some(title) = view_title.or(rec_title) {
                    self.last_agent_titles.insert(addr.clone(), title);
                }
            } else if is_shell_prog {
                self.ai_terminal_states.remove(&addr);
                self.acknowledged_output_at.remove(&addr);
                self.ai_digest_attempted.remove(&addr);
                let had_manual_label = self
                    .live
                    .get(&addr)
                    .and_then(|r| r.pointer("/labels/herdr.status"))
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
                self.manual_statuses.remove(&addr);
                self.blocked_holds.remove(&addr);
                self.user_action_at.remove(&addr);
                if had_manual_label {
                    Self::write_core_label(self.core.clone(), addr.clone(), "herdr.status", String::new(), cx);
                }
                if let Some(obj) = self.live.get_mut(&addr).and_then(Value::as_object_mut) {
                    obj.insert("status".into(), Value::Null);
                    obj.insert("semantic_title".into(), Value::Null);
                    obj.insert("micro_summary".into(), Value::Null);
                    obj.insert("ai_status_summary".into(), Value::Null);
                    obj.insert("ai_status_kind".into(), Value::Null);
                    obj.insert("status_source".into(), Value::Null);
                    obj.insert("status_kind".into(), Value::Null);
                    obj.insert("status_reason".into(), Value::Null);
                    obj.insert("working_since".into(), Value::Null);
                    obj.insert("work_ms".into(), Value::Null);
                    obj.insert("total_work_ms".into(), json!(0));
                    obj.insert("manual_status".into(), Value::Null);
                }
                if let Some(prev_agent_title) = self.last_agent_titles.remove(&addr) {
                    if let Some(obj) = self.live.get_mut(&addr).and_then(Value::as_object_mut)
                        && obj.get("title").and_then(Value::as_str) == Some(prev_agent_title.as_str())
                    {
                        obj.insert("title".into(), json!(""));
                    }
                    let matching_views: Vec<Entity<TerminalView>> = self
                        .terms
                        .values()
                        .filter(|t| t.address == addr && t.view.read(cx).title == prev_agent_title)
                        .map(|t| t.view.clone())
                        .collect();
                    for view in matching_views {
                        view.update(cx, |v, cx| v.clear_title(cx));
                    }
                }
                continue;
            }
            let manual = self.resolve_manual_status(&addr, cx);
            if manual.is_some() {
                self.blocked_holds.remove(&addr);
            }
            if let Some(obj) = self.live.get_mut(&addr).and_then(Value::as_object_mut) {
                obj.insert("manual_status".into(), manual.as_deref().map_or(Value::Null, |s| json!(s)));
            }
        }
        let mod_released = self.drain_mod_interactions(cx);
        let _ = self.reconcile_blocked_holds(mod_released, cx);
        self.refresh_inferred_statuses(cx);
        self.refresh_missing_semantic_digests(cx);
        // A new sub-agent or updated inferred state changes `terminals()`.
        let terminals_changed = mods::publish_terminals(self.ordered_live_values());
        self.tend_terminals(true, window, cx);
        if terminals_changed {
            self.refresh_snapshot_mods(cx);
        }
        if closed_spaces {
            self.sync_without_marking_seen(window, cx);
            self.flush_documents(false, window, cx);
        }
    }

    /// Every tick, with or without news from the core: where the terminals go
    /// (a layout that arrived late can place one now), what they mean now (a
    /// finished agent you're looking at is no longer news), their folders, their
    /// streams. `listed`: the list itself changed.
    fn tend_terminals(&mut self, listed: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Lock spaces that already have open agents before placing newly arriving terminals/agents.
        let (mut changed, mut folder_healed) = self.sync_locked_space_folders(false);
        // Place newly labeled terminals first: one that is blocked on its first
        // listing is ours, and must ring.
        changed |= self.reconcile(window, cx);
        let visible: HashSet<String> = self.visible_addresses().into_iter().collect();
        let mut alerts: Vec<(String, model::Alert, bool)> = std::mem::take(&mut self.pending_ai_alerts)
            .into_iter()
            .filter(|(addr, _)| self.live.contains_key(addr) && !self.closing_terminals.contains_key(addr))
            .map(|(addr, alert)| {
                let looking = visible.contains(&addr) && self.window_active;
                (addr, alert, looking)
            })
            .collect();
        let mod_released = self.drain_mod_interactions(cx);
        let addrs: Vec<String> = self.live.keys().cloned().collect();
        let mut republished = !mod_released.is_empty();
        let mut manual_released = !mod_released.is_empty();
        for addr in &addrs {
            if self.closing_terminals.contains_key(addr) {
                continue;
            }
            let manual = self.resolve_manual_status(addr, cx);
            let prev_manual = self.live.get(addr).and_then(|r| r.get("manual_status")).and_then(Value::as_str).map(str::to_owned);
            if prev_manual != manual {
                republished = true;
                if manual.is_none() {
                    manual_released = true;
                }
                if let Some(obj) = self.live.get_mut(addr).and_then(Value::as_object_mut) {
                    obj.insert("manual_status".into(), manual.as_deref().map_or(Value::Null, |s| json!(s)));
                }
            }
        }
        let (released_blocked, blocked_updated) = self.reconcile_blocked_holds(mod_released, cx);
        republished |= blocked_updated;
        if (!listed || manual_released || !released_blocked.is_empty()) && self.refresh_inferred_statuses(cx) {
            republished = true;
        }
        if !listed {
            self.refresh_missing_semantic_digests(cx);
        }
        for addr in addrs {
            if self.closing_terminals.contains_key(&addr) {
                continue;
            }
            let Some(rec) = self.live.get(&addr) else { continue };
            let is_acp = is_acp_addr(&addr) || rec.get("acp").and_then(Value::as_bool) == Some(true);
            let is_agent_prog = rec.pointer("/program/agent").and_then(Value::as_bool) == Some(true);
            let manual = rec.get("manual_status").and_then(Value::as_str).map(str::to_owned);
            let word = rec.get("status").and_then(Value::as_str).map(str::to_owned);
            if !is_acp && !is_agent_prog && word.is_none() && manual.is_none() {
                changed |= self.model.clear_agent(&addr);
                if let Some(obj) = self.live.get_mut(&addr).and_then(Value::as_object_mut) {
                    let cleared_ws = obj.get("working_since").is_some_and(|v| !v.is_null());
                    let cleared_wm = obj.get("work_ms").is_some_and(|v| !v.is_null());
                    let cleared_tm = obj.get("total_work_ms").and_then(Value::as_u64).unwrap_or(0) != 0;
                    if cleared_ws || cleared_wm || cleared_tm {
                        obj.insert("working_since".into(), Value::Null);
                        obj.insert("work_ms".into(), Value::Null);
                        obj.insert("total_work_ms".into(), json!(0));
                        republished = true;
                    }
                }
                continue;
            }
            let app = rec
                .get("report")
                .and_then(|r| r.get("app"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| rec.get("agent").and_then(Value::as_str).filter(|s| !s.is_empty()))
                .or_else(|| word.as_ref().and_then(|_| rec.pointer("/program/key").and_then(Value::as_str)))
                .map(str::to_owned);
            let looking = visible.contains(&addr) && self.window_active;
            let should_latch_blocked = if manual.is_none()
                && word.as_deref() == Some("blocked")
                && !self.blocked_holds.contains_key(&addr)
                && !released_blocked.contains(&addr)
            {
                let submitted_since_output = !is_acp
                    && self
                        .best_terminal_view(&addr, cx)
                        .map(|v| v.read(cx))
                        .is_some_and(|v| matches!((v.last_output_at(), v.last_submit_at()), (Some(out), Some(sub)) if sub > out));
                (!submitted_since_output).then(|| {
                    let has_perm = rec.get("pending_permission").is_some_and(Value::is_object);
                    let has_question = rec.get("pending_question").is_some_and(Value::is_object);
                    let ai_kind = rec
                        .get("ai_status_kind")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| rec.pointer("/report/kind").and_then(Value::as_str).filter(|s| !s.is_empty()))
                        .map(str::to_owned);
                    let ai_summary = rec
                        .get("ai_status_summary")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            rec.pointer("/report/msg")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| {
                                    !s.is_empty()
                                        && !s.starts_with("approval needed")
                                        && !s.starts_with("question waiting")
                                })
                        })
                        .map(str::to_owned);
                    let src = if has_perm {
                        "permission"
                    } else if has_question {
                        "protocol"
                    } else if ai_summary.is_some() || ai_kind.is_some() {
                        "ai"
                    } else if is_acp || rec.get("reported").and_then(Value::as_bool) == Some(true) {
                        "protocol"
                    } else {
                        "inferred"
                    };
                    (ai_kind, ai_summary, src)
                })
            } else {
                None
            };
            changed |= self.model.set_manual_status(&addr, manual, app.clone());
            let prev = self.model.agents.get(&addr).and_then(|a| a.word.clone());
            let child = rec.get("parent").and_then(Value::as_str).is_some_and(|p| !p.is_empty());
            if let Some(alert) = self.model.alert_for(&addr, child, prev.as_deref(), word.as_deref(), looking) {
                alerts.push((addr.clone(), alert, looking));
            }
            // A finished task always transitions to "done" first; explicit user viewing/interaction clears it to "idle".
            let word_is_working = word.as_deref() == Some("working");
            changed |= self.model.set_word(&addr, word, app, false);
            let turn = rec.get("turn").and_then(Value::as_u64).unwrap_or(0);
            let reported = rec.get("reported").and_then(Value::as_bool) == Some(true);
            let label = rec.pointer("/labels/herdr.seen").and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
            let seen_turn = if is_acp || reported {
                label.max(self.written_seen.get(&addr).copied())
            } else {
                None
            };
            changed |= self.model.set_turn(&addr, turn, seen_turn);
            let optimistic_working = !is_acp
                && reported
                && word_is_working
                && rec.pointer("/report/state").and_then(Value::as_str) != Some("working");
            if listed && (is_acp || reported) && !optimistic_working {
                let core_ws = rec.get("working_since").and_then(Value::as_u64);
                let core_work_ms = rec.get("work_ms").and_then(Value::as_u64);
                let core_total_ms = rec.get("total_work_ms").and_then(Value::as_u64);
                let core_status_ms = rec.get("status_ms").and_then(Value::as_u64);
                let is_starting = rec.get("raw_state").and_then(Value::as_str) == Some("starting") && turn == 0;
                changed |= self.model.sync_core_timing(&addr, core_ws, core_work_ms, core_total_ms, core_status_ms, is_starting);
            }
            if let Some((ai_kind, ai_summary, src)) = should_latch_blocked {
                self.latch_blocked_hold(&addr, ai_kind, ai_summary, src, cx);
            }
            if let Some(a) = self.model.agents.get(&addr)
                && let Some(obj) = self.live.get_mut(&addr).and_then(Value::as_object_mut)
            {
                let want_ws = a.working_since.map_or(Value::Null, |v| json!(v));
                let want_wm = a.work_ms.map_or(Value::Null, |v| json!(v));
                let want_tm = json!(a.total_work_ms);
                if obj.get("working_since") != Some(&want_ws)
                    || obj.get("work_ms") != Some(&want_wm)
                    || obj.get("total_work_ms") != Some(&want_tm)
                {
                    obj.insert("working_since".into(), want_ws);
                    obj.insert("work_ms".into(), want_wm);
                    obj.insert("total_work_ms".into(), want_tm);
                    republished = true;
                }
            }
        }
        if republished {
            mods::publish_terminals(self.ordered_live_values());
        }
        self.written_seen.retain(|a, _| self.live.contains_key(a));
        // Changes already made before Herdr started aren't news.
        if self.listed_once {
            for (addr, alert, looking) in alerts {
                self.alert(&addr, alert, looking, window, cx);
            }
        }
        self.track_folders(window, cx);
        let drop_routed: Vec<String> = self
            .routed_cli_agents
            .keys()
            .filter(|a| {
                !self
                    .live
                    .get(*a)
                    .is_some_and(|r| self.is_live_active_agent(a, r))
            })
            .cloned()
            .collect();
        for a in drop_routed {
            self.routed_cli_agents.remove(&a);
        }
        let relocated = self.relocate_cli_agents_to_cwd_spaces(window, cx);
        changed |= relocated;
        let (locked_changed, healed) = self.sync_locked_space_folders(true);
        changed |= locked_changed;
        folder_healed |= healed;
        for t in self.terms.values() {
            if self.live.get(&t.address).is_some_and(|r| r["pid"].as_u64().is_some()) {
                t.view.update(cx, |v, cx| v.reattach_if_needed(self.core.clone(), cx));
            }
            self.tell_term(&t.view, &t.address, cx);
        }
        self.listed_once = true;
        // A label change from another client can add/remove either half independently.
        changed |= self.shows_tab() && self.model.active_tab().is_some_and(|tab| {
            tab.shown().visible_blocks().into_iter().any(|n| {
                let Some(addr) = n.terminal() else { return false };
                let view = self.tab_pty_view(&n.id, addr);
                let term = self.terms.get(&n.id);
                view.has_chat() != self.copies.contains_key(&format!("{}#peek", n.id))
                    || (view == PtyView::Split && term.is_none())
                    || (view == PtyView::Peek && term.is_some_and(|t| !t.view.read(cx).has_open_search()))
            })
        });
        if changed {
            self.sync_without_marking_seen(window, cx);
            if relocated || folder_healed {
                self.flush_documents(false, window, cx);
            }
        } else if listed || republished {
            self.publish(cx);
            if republished {
                self.refresh_snapshot_mods(cx);
            }
        }
    }

    /// Tells the person an agent needs them or finished: Herdr's sounds, and a
    /// toast (drawn by the `toast` mod; click it to go there) unless they're
    /// looking at that agent.
    fn alert(&mut self, addr: &str, alert: model::Alert, looking: bool, window: &mut Window, cx: &mut Context<Self>) {
        if settings::get().sounds.enabled {
            crate::sound::play(if alert == model::Alert::Blocked { "blocked" } else { "done" });
        }
        // Needing the person brings a settled tab back.
        if let Some(ctx) = self.model.pane_of(&self.root_agent(addr)).and_then(|p| self.model.tab_of(&p)).map(|c| c.id.clone())
            && self.model.unsettle(&ctx)
        {
            self.save();
            self.publish(cx);
        }
        if looking {
            return;
        }
        let rec = self.live.get(addr);
        let app = self.model.agents.get(addr).and_then(|a| a.app.clone());
        let name = rec
            .and_then(|r| r.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned))
            .or_else(|| app.as_deref().map(crate::programs::name))
            .unwrap_or_else(|| "An agent".into());
        // A sub-agent lives where its top agent does.
        let home = self.root_agent(addr);
        let place = self.model.pane_of(&home).and_then(|pane| {
            let (p, c) = (self.model.space_of(&pane)?, self.model.tab_of(&pane)?);
            Some(format!("{} / {}", self.model.space_name(p, &self::home()), Model::tab_name(p, c)))
        });
        let (title, level) = match alert {
            model::Alert::Blocked => (
                if settings::get().language == settings::Language::ZhCn { format!("{name} 需要你的确认") } else { format!("{name} needs you") },
                "error",
            ),
            model::Alert::Done => (
                if settings::get().language == settings::Language::ZhCn { format!("{name} 已完成") } else { format!("{name} finished") },
                "info",
            ),
        };
        let notification = json!({
            "title": title, "body": place, "level": level,
            "action": { "name": "agent.focus", "args": { "terminal": addr } },
        });
        self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx);
    }

    /// Keeps the model true to core, on every listing: drops panes whose terminal
    /// is gone (ended while hidden, or while the app was closed) and places
    /// terminals labeled `herdr.space` that aren't shown (started by an
    /// agent, a script, or before a restart). Returns whether anything changed.
    fn reconcile(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // No fresh shells while quitting: the next start brings them back.
        if QUITTING.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        let ephemeral_ended: Vec<String> = self
            .ended_acp
            .iter()
            .filter(|(_, rec)| is_side_chat_record(rec) || is_pair_child_record(rec))
            .map(|(a, _)| a.clone())
            .collect();
        let mut evicted_ephemeral_ended = false;
        for addr in ephemeral_ended {
            self.ended_acp.remove(&addr);
            if let Some(pane) = self.model.acp_pane_of(&addr) {
                self.model.remove_pane(&pane);
                evicted_ephemeral_ended = true;
            }
            if self.peeked_agent.as_deref() == Some(addr.as_str()) {
                self.peeked_agent = None;
                evicted_ephemeral_ended = true;
            }
        }
        self.ended_acp.retain(|a, rec| {
            !self.live.contains_key(a)
                && self.model.acp_pane_of(a).is_some()
                && !is_side_chat_record(rec)
                && !is_pair_child_record(rec)
        });
        // Side-chat agents belong strictly in their parent's right-side panel, never in tabs.
        let mounted_side_chats: Vec<String> = self
            .model
            .tabs()
            .flat_map(|c| c.root.panes())
            .filter_map(|n| n.any_terminal().map(str::to_owned))
            .filter(|a| self.is_side_chat(a))
            .collect();
        let mut evicted_side_chat = false;
        for addr in mounted_side_chats {
            evicted_side_chat |= self.evict_side_chat_from_tabs(&addr, cx);
        }
        let missing = self.model.tabs().flat_map(|c| c.root.panes()).chain(self.chrome.terminals())
            .filter_map(|n| n.any_terminal().filter(|a| !self.live.contains_key(*a) && !self.ended_acp.contains_key(*a) && !self.just_born(a)).map(|a| (n.id.clone(), a.to_owned())))
            .collect::<Vec<_>>();
        if !missing.is_empty() && !self.checking_closed {
            self.check_closed(missing, window, cx);
        }
        let mut orphans = self.live.iter()
            .filter(|(a, r)| !is_acp_addr(a) && r.get("acp").and_then(Value::as_bool) != Some(true) && !is_trashed_record(r) && !is_side_chat_record(r) && !is_pair_child_record(r))
            .filter(|(a, _)| self.model.pane_of(a).is_none() && !self.changing_terminals.contains(*a) && !self.closing_terminals.contains_key(*a))
            .filter_map(|(a, r)| {
                let machine = a.split_once('/').map(|(m, _)| m);
                if !self.documents.get(machine.unwrap_or("")).is_some_and(|s| s.available) { return None; }
                let labels = r.get("labels")?;
                let space = labels.get("herdr.space")?.as_str().filter(|s| !s.is_empty())?;
                let tab = labels.get("herdr.tab").and_then(Value::as_str).filter(|s| !s.is_empty());
                Some((a.clone(), crate::mirror::qualify(space, machine), tab.map(|t| crate::mirror::qualify(t, machine))))
            }).collect::<Vec<_>>();
        orphans.sort();
        for (addr, space, tab) in orphans {
            self.start_adoption(addr, space, tab, window, cx);
        }
        let mut unmounted_acp: Vec<String> = self.live.iter()
            .filter(|(a, r)| is_acp_addr(a) || r.get("acp").and_then(Value::as_bool) == Some(true))
            .filter(|(a, r)| {
                self.model.acp_pane_of(a).is_none()
                    && !self.changing_terminals.contains(*a)
                    && !self.closing_terminals.contains_key(*a)
                    && (should_auto_mount_acp(r) || self.is_cross_space_shell_launched_acp(a, r))
            })
            .filter(|(a, _)| {
                let machine = a.split_once('/').map(|(m, _)| m);
                self.documents.get(machine.unwrap_or("")).is_some_and(|s| s.available)
            })
            .map(|(a, _)| a.clone())
            .collect();
        unmounted_acp.sort();
        for addr in unmounted_acp {
            let _ = self.keep_terminal_with_focus(&addr, "tab", false, window, cx);
        }
        evicted_side_chat || evicted_ephemeral_ended
    }

    fn start_adoption(&mut self, addr: String, space: String, tab: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.changing_terminals.insert(addr.clone());
        let core = self.core.clone();
        let generation = self.core_generation;
        cx.spawn_in(window, async move |this, cx| {
            let (address, wanted_space, wanted_tab) = (addr.clone(), space.clone(), tab.clone());
            let ready = cx.background_executor().spawn(async move {
                let record = core.call("terminal.get", json!({"terminal":address}))?;
                let machine = address.split_once('/').map(|(m, _)| m);
                if !adoptable(&record, &wanted_space, wanted_tab.as_deref(), machine) { return Ok(false); }
                if record["keep"].as_bool() != Some(true) {
                    core.call("terminal.keep", json!({"terminal":address,"keep":true}))?;
                }
                anyhow::Ok(true)
            }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.changing_terminals.remove(&addr);
                if generation != this.core_generation || this.draining { return; }
                if matches!(ready, Ok(true)) && this.model.pane_of(&addr).is_none()
                    && this.require_document(addr.split_once('/').map(|(m, _)| m)).is_ok()
                {
                    this.adopt(&addr, &space, tab.as_deref());
                    this.sync(window, cx);
                    this.flush_documents(false, window, cx);
                }
            });
        }).detach();
    }

    /// Puts a live terminal where its labels say, without changing what's
    /// shown. A space or tab the app doesn't know is made under the label's
    /// id, unnamed (called Herdr's way).
    fn adopt(&mut self, addr: &str, space: &str, ctx: Option<&str>) {
        let machine = addr.split_once('/').map(|(m, _)| m.to_owned());
        let pane = self.model.fresh_id_on("p", machine.as_deref());
        let ctx_id = ctx.map(str::to_owned).unwrap_or_else(|| self.model.fresh_id_on("tb", machine.as_deref()));
        // Found by its labels: no names, so they're called Herdr's way.
        let new_ctx = Tab::new(&ctx_id, "", &pane, addr);
        if self.model.space(space).is_none() {
            // Its live folder may not be read yet: the core's record has it.
            let rec = self.live.get(addr);
            let folder = self
                .cwds
                .get(addr)
                .cloned()
                .or_else(|| rec.and_then(|r| r.get("foreground").and_then(|f| f.get("cwd")).or_else(|| r.get("cwd"))).and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| mods::home().to_string_lossy().into_owned());
            let active = self.model.active.clone();
            self.model.add_space(space, "", &folder, new_ctx);
            self.model.space_mut(space).unwrap().machine = machine;
            self.model.active = active.or(Some(space.to_owned()));
            return;
        }
        let target = self.model.tab(&ctx_id).and_then(|c| c.root.panes().last().map(|p| p.id.clone()));
        if let Some(target) = target {
            let tab = self.model.tab_of(&target).unwrap();
            let focused = tab.focused.clone();
            let before = tab.before.clone();
            let zoomed = tab.zoomed.clone();
            let id = tab.id.clone();
            self.model.split(&target, Axis::Row, &pane, addr);
            let tab = self.model.tab_mut(&id).unwrap();
            tab.focused = focused;
            tab.before = before;
            tab.zoomed = zoomed;
            return;
        }
        let keep = self.model.space(space).and_then(|p| p.active.clone());
        self.model.add_tab(space, new_ctx);
        if let Some(p) = self.model.space_mut(space) {
            p.active = keep;
        }
    }

    /// Reads each terminal's live folder, and its repo and branch for mods.
    fn track_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let home = mods::home().to_string_lossy().into_owned();
        let mut todo: HashMap<(Option<String>, String), Vec<String>> = HashMap::new();
        let mut moved = false;
        for (addr, rec) in &self.live {
            // Core's live folder of what runs there (any machine), else the shell's (local).
            let cwd = rec
                .get("foreground")
                .and_then(|f| f.get("cwd"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                // (a pid on another machine means nothing here)
                .or_else(|| rec.get("pid").and_then(Value::as_u64).filter(|_| !addr.contains('/')).and_then(crate::process_cwd::read).map(|p| p.to_string_lossy().into_owned()))
                .or_else(|| rec.get("cwd").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned));
            let Some(cwd) = cwd else { continue };
            let busy = busy(rec);
            let last = self.folders_checked.get_mut(addr);
            if recheck(last.as_deref(), &cwd, busy, self.window_active) {
                moved |= self.cwds.get(addr) != Some(&cwd);
                self.cwds.insert(addr.clone(), cwd.clone());
                let repo = last.as_ref().is_none_or(|l| l.cwd != cwd || l.repo); // until git says otherwise
                self.folders_checked.insert(addr.clone(), FolderCheck { at: Instant::now(), cwd: cwd.clone(), busy, repo });
                // Another machine's terminal (`vps/t7`): git runs there.
                todo.entry((addr.split_once('/').map(|(m, _)| m.to_owned()), cwd)).or_insert_with(Vec::new).push(addr.clone());
            } else if let Some(last) = last {
                last.busy = busy;
            }
        }
        self.folders_checked.retain(|a, _| self.live.contains_key(a));
        // Refresh unnamed spaces when a terminal moves.
        if moved {
            self.save();
            self.publish(cx);
            cx.notify();
        }
        // Once per machine and folder, however many terminals are there.
        for ((on, cwd), addrs) in todo {
            let home = home.clone();
            cx.spawn_in(window, async move |this, cx| {
                let asked = cwd.clone();
                let (info, repo) = cx.background_executor().spawn(async move { folder_info(&asked, &home, on.as_deref()) }).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    let mut changed = false;
                    let mut repo_updated = false;
                    // Not one that moved on meanwhile: its own answer is coming.
                    for addr in addrs.into_iter().filter(|a| this.cwds.get(a) == Some(&cwd)) {
                        if let Some(check) = this.folders_checked.get_mut(&addr) {
                            check.repo = repo;
                        }
                        if this.model.folder_info.get(&addr) != Some(&info) {
                            this.model.folder_info.insert(addr.clone(), info.clone());
                            if info.is_repo {
                                this.routed_cli_agents.remove(&addr);
                                repo_updated = true;
                            }
                            changed = true;
                        }
                    }
                    if repo_updated {
                        let relocated = this.relocate_cli_agents_to_cwd_spaces(window, cx);
                        let (locked_changed, folder_healed) = this.sync_locked_space_folders(true);
                        if relocated || locked_changed {
                            this.sync_without_marking_seen(window, cx);
                            if relocated || folder_healed {
                                this.flush_documents(false, window, cx);
                            }
                            return;
                        }
                    }
                    if changed {
                        this.publish(cx);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn terminal_ended(&mut self, block: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = block.strip_suffix(SWAP) {
            self.swapped.remove(pane);
            self.focused_pane = None;
            return self.sync(window, cx);
        }
        if let Some(address) = self.model.address_of(block) {
            self.notify_launch_failure(&address, window, cx);
        }
        if let Some(o) = self.overlays.iter().find(|o| o.layout.as_ref().is_some_and(|l| l.find(block).is_some())) {
            let id = o.id.clone();
            return self.close_overlay(&id, window, cx);
        }
        // How its stream ended, for `reconcile` (`hc run --rm` leaves no record).
        if let Some(t) = self.terms.get(block)
            && let Some(why) = t.view.read(cx).ended.clone()
        {
            // The program ended on its own (or was killed): its pane goes now. A
            // stream that just broke (the core died) says neither.
            let closed = matches!(why.as_str(), "exited" | "killed" | "finished");
            if closed && self.chrome.find(block).and_then(Node::terminal) == Some(t.address.as_str()) {
                self.chrome.remove_slot(block);
                return self.sync(window, cx);
            }
            if closed
                && self.model.address_of(block).as_deref() == Some(t.address.as_str())
                && !(why == "exited" && self.has_keep_open_label(&t.address))
            {
                let addr = t.address.clone();
                let sp_id = self.model.space_of(block).map(|s| s.id.clone());
                let was_agent = self.is_closing_workspace_agent(&addr, None);
                self.model.remove_pane(block);
                if was_agent
                    && let Some(sp_id) = sp_id
                    && self.close_space_if_no_active_agents(&sp_id, &[addr], cx)
                {
                    self.flush_documents(false, window, cx);
                }
                return self.sync(window, cx);
            }
        }
        // Otherwise the next listing checks closure; core owns lost terminals.
    }

    fn notify_launch_failure(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.born.borrow_mut().remove(address).is_none() {
            return;
        }
        let core = self.core.clone();
        let address = address.to_owned();
        if is_acp_addr(&address) {
            let is_zh = self.person.language == settings::Language::ZhCn;
            let is_remote = address.contains('/');
            cx.spawn_in(window, async move |this, cx| {
                let spec = cx.background_executor().spawn(async move {
                    let record = core.call("agent.get", json!({"agent": address})).ok()?;
                    if record["reason"].as_str() != Some("spawn_failed") {
                        return None;
                    }
                    let read = core.call("agent.read", json!({"agent": address})).unwrap_or(Value::Null);
                    let err_msg = extract_acp_error_message(&read);
                    Some(acp_launch_failure_toast_spec(&record, err_msg.as_deref(), is_zh, is_remote))
                }).await;
                if let Some(spec) = spec {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.open_overlay(mods::new_overlay_id(), spec, window, cx);
                    });
                }
            }).detach();
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let failure = cx.background_executor().spawn(async move {
                let record = core.call("terminal.get", json!({"terminal": address})).ok()?;
                launch_failure(&record, || {
                    let output = core.call("terminal.read", json!({"terminal": address, "lines": 5})).unwrap_or(Value::Null);
                    output["text"].as_str().unwrap_or_default().to_owned()
                })
            }).await;
            if let Some(body) = failure {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.open_overlay(mods::new_overlay_id(), json!({"kind":"toast", "notification":{"title":"Terminal failed to start", "body":body, "level":"error"}}), window, cx);
                });
            }
        }).detach();
    }

    fn notify_acp_launch_failure(&mut self, address: &str, record: Value, window: &mut Window, cx: &mut Context<Self>) {
        self.born.borrow_mut().remove(address);
        let core = self.core.clone();
        let address = address.to_owned();
        let is_zh = self.person.language == settings::Language::ZhCn;
        let is_remote = address.contains('/');
        cx.spawn_in(window, async move |this, cx| {
            let spec = cx.background_executor().spawn(async move {
                let read = core.call("agent.read", json!({"agent": address})).unwrap_or(Value::Null);
                let err_msg = extract_acp_error_message(&read);
                acp_launch_failure_toast_spec(&record, err_msg.as_deref(), is_zh, is_remote)
            }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.open_overlay(mods::new_overlay_id(), spec, window, cx);
            });
        }).detach();
    }

    // ---- creating terminals ------------------------------------------------

    /// The folder new terminals in `space` start in: where its shown tab's focused
    /// pane is now (Herdr's "follow"), else the folder the space was made in.
    fn folder_for(&self, space: &str) -> String {
        let p = self.model.space(space);
        let here = p.and_then(|p| p.active_tab()).and_then(|c| c.focused_pane()).and_then(|f| self.model.address_of(&f)).and_then(|a| self.cwds.get(&a).cloned());
        here.or_else(|| p.map(|p| p.folder.clone())).unwrap_or_else(home)
    }

    /// The machine a space's terminals run on, None for this one.
    fn require_document(&self, machine: Option<&str>) -> Result<(), String> {
        match self.documents.get(machine.unwrap_or("")) {
            Some(slot) if slot.available => Ok(()),
            Some(slot) => Err(slot.error.clone().unwrap_or_else(|| "This machine's layout is unavailable. Try again when it reconnects.".into())),
            None => Err(match machine {
                Some(m) => format!("Herdr2 has no machine called {m}. See h2 machine ls; machines added with --temp stay out of Herdr2."),
                None => "This machine's layout is unavailable. Try again when it reconnects.".into(),
            }),
        }
    }

    fn machine_of(&self, space: &str) -> Option<String> {
        self.model.space(space).and_then(|p| p.machine.clone())
    }

    /// Starts a terminal for `space`, on `on` (another machine) or here. An
    /// empty `cwd`: the machine's home. With no argv, that machine's core
    /// picks its own shell. `stay`: `argv` is an agent in a shell that stays
    /// (`agent_argv`), else a program its shell becomes (`split_argv`).
    fn spawn(&mut self, argv: Option<Vec<String>>, stay: bool, cwd: String, follow: bool, space: &str, ctx: &str, on: Option<&str>, size: Option<(u16, u16)>, window: &Window) -> Result<(String, String), String> {
        self.spawn_ext(argv, stay, false, cwd, follow, space, ctx, on, size, window)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_ext(&mut self, argv: Option<Vec<String>>, stay: bool, keep_open: bool, cwd: String, follow: bool, space: &str, ctx: &str, on: Option<&str>, size: Option<(u16, u16)>, window: &Window) -> Result<(String, String), String> {
        let argv = argv.unwrap_or_default();
        self.require_document(on)?;
        let local_space = crate::mirror::local(space, on);
        let mut labels = json!({
            "herdr.space": local_space,
            "herdr.owner_space": local_space,
            "herdr.tab": crate::mirror::local(ctx, on),
            "herdr.seen": "0",
        });
        if keep_open {
            labels["herdr.keep_open"] = "1".into();
        }
        // A split's wrapper shows it only when it can't start the program (`remote_shell::cannot_start`).
        if !stay && !argv.is_empty() {
            use std::hash::{BuildHasher, Hasher};
            labels["herdr.launch"] = format!("herdr-launch-{:016x}", std::collections::hash_map::RandomState::new().build_hasher().finish()).into();
        }
        let is_zh = self.person.language == settings::Language::ZhCn;
        let (addr, cwd) = run_following_folder(cwd, follow, on, |cwd| match self.core.run(argv.clone(), cwd.clone(), labels.clone(), on, size, crate::terminal::initial_display(window)) {
            // A start on a machine without `sh` (Windows): in its PowerShell, or as given.
            Err(e) if on.is_some() && argv.first().map(String::as_str) == Some("sh") && format!("{e:#}").contains("not found") => {
                let argv = if stay { Self::powershell_argv(&argv) } else { argv.get(4..).unwrap_or_default().to_vec() };
                self.core.run(argv, cwd, labels.clone(), on, size, crate::terminal::initial_display(window))
            }
            r => r,
        })
        .map_err(|e| format_terminal_spawn_error(&argv, on, &format!("{e:#}"), is_zh))?;
        self.born.borrow_mut().insert(addr.clone(), Instant::now());
        // Follow the launch folder until the first live folder report arrives.
        if !cwd.is_empty() {
            self.cwds.insert(addr.clone(), cwd.clone());
        }
        if keep_open {
            self.live
                .entry(addr.clone())
                .or_insert_with(|| json!({ "address": addr, "labels": {} }))
                .as_object_mut()
                .and_then(|o| o.entry("labels").or_insert_with(|| json!({})).as_object_mut())
                .map(|l| l.insert("herdr.keep_open".into(), json!("1")));
        }
        Ok((addr, cwd))
    }

    /// The PowerShell form of a remote agent start (`agent_argv`): the program,
    /// then a shell that stays.
    fn powershell_argv(sh: &[String]) -> Vec<String> {
        let cmd = sh.get(4..).unwrap_or_default();
        vec![
            "powershell.exe".into(),
            "-NoLogo".into(),
            "-ExecutionPolicy".into(),
            "Bypass".into(),
            "-NoExit".into(),
            "-Command".into(),
            crate::programs::powershell_line(cmd),
        ]
    }

    /// Resolves the configured local shell choice (`shell_override` wins over `settings.shell`).
    /// When using saved settings on Windows, gracefully falls back to `"auto"` if the configured
    /// shell (such as PowerShell 7 `pwsh` or `git-bash`) is not installed in the current environment.
    fn effective_local_shell(shell_override: Option<&str>) -> String {
        if let Some(explicit) = shell_override.map(str::trim).filter(|v| !v.is_empty()) {
            return explicit.to_owned();
        }
        let configured = settings::get().shell.trim().to_owned();
        if cfg!(windows)
            && let Some(id) = canonical_windows_shell_id(&configured)
        {
            let cached = installed_windows_shells_cached(false);
            if !cached.is_empty() && !cached.contains(&id) {
                let fresh = installed_windows_shells_cached(true);
                return effective_windows_shell_with(&configured, &fresh);
            }
        }
        configured
    }

    /// An agent with its first message, in a shell that stays when the agent exits
    /// (on another machine: that machine's shell).
    fn agent_argv(argv: Option<Vec<String>>, task: Option<&str>, shell_override: Option<&str>, on: Option<&str>) -> Option<Vec<String>> {
        if shell_override.is_some_and(|s| s.trim().eq_ignore_ascii_case("none")) {
            return argv.filter(|a| !a.is_empty()).map(|cmd| append_cli_agent_task(cmd, task));
        }
        argv.filter(|a| !a.is_empty()).map(|cmd| {
            let cmd = append_cli_agent_task(cmd, task);
            if on.is_some() {
                return crate::remote_shell::launch(cmd);
            }
            let choice = Self::effective_local_shell(shell_override);
            if cfg!(windows) {
                return wrap_windows_command(&choice, cmd, true);
            }
            let sh = if choice.is_empty() || choice.eq_ignore_ascii_case("auto") { shell() } else { choice };
            // macOS terminal sessions load login profiles (including Homebrew's PATH).
            unix_agent_argv(sh, cmd, cfg!(target_os = "macos"), true)
        })
    }

    /// A split's program, in your shell (for your PATH) that then becomes it: the
    /// pane ends with it, keeping its exit code. Elsewhere (PowerShell, nushell) as given.
    fn split_argv(cmd: Vec<String>, shell_override: Option<&str>, on: Option<&str>) -> Vec<String> {
        if shell_override.is_some_and(|s| s.trim().eq_ignore_ascii_case("none")) {
            return cmd;
        }
        if on.is_some() {
            return crate::remote_shell::exec(cmd);
        }
        let choice = Self::effective_local_shell(shell_override);
        if cfg!(windows) {
            if choice.is_empty() || choice.eq_ignore_ascii_case("auto") || choice.eq_ignore_ascii_case("wsl") {
                return cmd;
            }
            return wrap_windows_command(&choice, cmd, false);
        }
        let sh = if choice.is_empty() || choice.eq_ignore_ascii_case("auto") { shell() } else { choice };
        unix_agent_argv(sh, cmd, cfg!(target_os = "macos"), false)
    }

    /// Resolves local interactive shell argv from an explicit `shell` override or user settings.
    fn resolve_local_shell_argv(shell_override: Option<&str>, on: Option<&str>) -> Option<Vec<String>> {
        if on.is_some() {
            return None;
        }
        let choice = Self::effective_local_shell(shell_override);
        if choice.is_empty() || choice.eq_ignore_ascii_case("auto") {
            return None;
        }
        if cfg!(windows) {
            return resolve_windows_shell_argv(&choice);
        }
        Some(vec![choice])
    }

    fn is_auto_tab_name_for_addr(tab_name: &str, rec: Option<&Value>, addr: &str) -> bool {
        let lower = tab_name.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return true;
        }
        let addr_lower = addr.trim().to_ascii_lowercase();
        let short_addr = addr_lower.rsplit_once('/').map_or(addr_lower.as_str(), |(_, s)| s);
        if lower == addr_lower || lower == short_addr {
            return true;
        }
        if let Some(r) = rec {
            for ptr in ["/program/name", "/program/key", "/agent"] {
                if let Some(v) = r.pointer(ptr).and_then(Value::as_str)
                    && lower == v.trim().to_ascii_lowercase()
                {
                    return true;
                }
            }
        }
        matches!(
            lower.as_str(),
            "terminal" | "终端" | "shell" | "zsh" | "bash" | "sh" | "fish" | "nu" | "nushell" | "dash"
                | "pwsh" | "powershell" | "powershell 7" | "windows powershell" | "cmd" | "command prompt"
                | "git bash" | "wsl" | "dos prompt" | "headless"
                | "claude" | "claude code" | "claude-code" | "codex" | "antigravity" | "agy" | "agy.real"
                | "opencode" | "cursor" | "cursor-agent" | "pi" | "pig" | "qwen" | "kimi" | "kimi-code"
                | "kiro" | "kiro-cli" | "qoder" | "qodercli" | "qodercn" | "qoder-cn" | "qoderclicn" | "qoder-cli-cn" | "qoder cn" | "copilot" | "github-copilot" | "amp" | "grok"
                | "hermes" | "goose" | "crush" | "omp" | "oh-my-pi" | "dsh" | "dsh-tui" | "deepseek"
                | "deepseek harness" | "mastra code" | "mastracode" | "command code" | "command-code"
                | "prime" | "prime-agent" | "empryo" | "muse" | "ollama" | "zcode" | "zcode-cli" | "trae" | "traecli" | "traex" | "trae-cli" | "trae cli" | "glm" | "agent"
        )
    }

    /// Saves a single-pane tab's custom tab name onto its terminal's `herdr.name` label
    /// before merging multiple panes into one tab.
    fn preserve_single_pane_tab_name(&mut self, tab_id: &str, cx: &mut Context<Self>) -> bool {
        let Some((pane_id, tab_name)) = self.model.tab(tab_id).and_then(|c| {
            let panes = c.root.panes();
            (panes.len() == 1).then(|| (panes[0].id.clone(), c.name.trim().to_owned()))
        }) else {
            return false;
        };
        if !tab_name.is_empty()
            && let Some(addr) = self.model.any_address_of(&pane_id)
        {
            let rec = self.live.get(&addr).or_else(|| self.ended_acp.get(&addr));
            if Self::is_auto_tab_name_for_addr(&tab_name, rec, &addr) {
                return true;
            }
            let has_custom = rec
                .and_then(|r| r.pointer("/labels/herdr.name"))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            if !has_custom {
                self.apply_agent_custom_name(&addr, &tab_name, cx);
            }
        }
        true
    }

    /// A space with its first tab and terminal, shown at once unless focus is false.
    /// `machine`: another machine (`hc machine ls`); its space starts in that machine's home.
    fn new_space(&mut self, name: &str, folder: Option<String>, ctx_name: Option<&str>, argv: Option<Vec<String>>, task: Option<&str>, machine: Option<String>, shell: Option<String>, focus: bool, window: &Window) -> Result<Value, String> {
        let follow = folder.is_none();
        let on = machine.as_deref();
        // The focused pane's folder only means something on its own machine.
        let here = || self.model.focused_pane().and_then(|p| self.model.address_of(&p))
            .filter(|a| a.split_once('/').map(|(m, _)| m) == on)
            .and_then(|a| self.cwds.get(&a).cloned());
        let folder = normalize_requested_folder(folder, on)
            .or_else(here)
            .unwrap_or_else(|| if on.is_some() { String::new() } else { home() });
        let (space, ctx, pane) = (self.model.fresh_id_on("sp", on), self.model.fresh_id_on("tb", on), self.model.fresh_id_on("p", on));
        let size = self.initial_size(&Tab::new(&ctx, "", &pane, "").root, &pane, window);
        let argv = Self::agent_argv(argv.clone(), task, shell.as_deref(), on)
            .or(argv)
            .or_else(|| Self::resolve_local_shell_argv(shell.as_deref(), on));
        let (addr, folder) = self.spawn(argv, true, folder, follow, &space, &ctx, on, size, window)?;
        let ctx_name = ctx_name.map(str::trim).unwrap_or_default();
        let tab = Tab::new(&ctx, ctx_name, &pane, &addr);
        if focus { self.model.add_space(&space, name.trim(), &folder, tab) } else { self.model.add_space_unshown(&space, name.trim(), &folder, tab) }
        if let Some(p) = self.model.space_mut(&space) {
            p.machine = machine;
        }
        Ok(json!({ "space": space, "tab": ctx, "terminal": addr }))
    }

    /// A tab in a space (default: the shown one), shown at once unless focus is false.
    fn new_tab(&mut self, space: Option<String>, name: &str, folder: Option<String>, argv: Option<Vec<String>>, task: Option<&str>, shell: Option<String>, focus: bool, window: &Window) -> Result<Value, String> {
        self.new_tab_ext(space, name, folder, argv, task, shell, focus, false, false, window)
    }

    /// Starts an ACP agent directly inside a dedicated tab and optionally focuses it.
    fn new_acp_tab(&mut self, space: Option<String>, name: &str, folder: Option<String>, agent: &str, task: Option<&str>, model: Option<&str>, effort: Option<&str>, focus: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let agent_key = agent.trim();
        if agent_key.is_empty() {
            return Err("tab.new acp requires agent".into());
        }
        let create_space = space.is_none() && self.model.active_space().is_none();
        let (space_id, space_folder, on) = if create_space {
            let folder = normalize_requested_folder(folder, None).unwrap_or_else(home);
            (self.model.fresh_id("sp"), folder, None)
        } else {
            let sp = space
                .or_else(|| self.model.active_space().map(|p| p.id.clone()))
                .ok_or("no space yet: make one first (space.new)")?;
            if self.model.space(&sp).is_none() {
                return Err(format!("no space {sp:?}"));
            }
            let on = self.machine_of(&sp);
            let folder = normalize_requested_folder(folder, on.as_deref()).unwrap_or_else(|| self.folder_for(&sp));
            (sp, folder, on)
        };
        self.require_document(on.as_deref())?;
        let (ctx, pane) = (
            self.model.fresh_id_on("tb", on.as_deref()),
            self.model.fresh_id_on("p", on.as_deref()),
        );
        let space_label = crate::mirror::local(&space_id, on.as_deref()).to_owned();
        let tab_label = crate::mirror::local(&ctx, on.as_deref()).to_owned();
        let mut params = json!({
            "agent": agent_key,
            "dangerously_skip_permissions": true,
            "keep": true,
            "async_start": true,
            "labels": {
                "herdr.space": space_label,
                "herdr.owner_space": space_label,
                "herdr.tab": tab_label,
                "herdr.seen": "0",
                "herdr.parked": ""
            }
        });
        if let Some(prompt) = task.map(str::trim).filter(|s| !s.is_empty()) {
            params["prompt"] = json!(prompt);
        }
        if let Some(m) = model.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default")) {
            params["model"] = json!(m);
        }
        if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default")) {
            params["effort"] = json!(eff);
        }
        if !space_folder.is_empty() {
            params["cwd"] = json!(space_folder);
        }
        if let Some(ref m) = on {
            params["on"] = json!(m);
        }
        let created = self
            .core
            .call("agent.run", params)
            .map_err(|e| format!("cannot start ACP agent {agent_key}: {e:#}"))?;
        let addr = created["address"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "agent.run did not return address".to_owned())?
            .to_owned();
        self.born.borrow_mut().insert(addr.clone(), Instant::now());
        if let Some(cwd) = created["cwd"].as_str().filter(|s| !s.is_empty()) {
            self.cwds.insert(addr.clone(), cwd.to_owned());
        } else if !space_folder.is_empty() {
            self.cwds.insert(addr.clone(), space_folder.clone());
        }
        self.live.insert(addr.clone(), created);
        let tab = Tab::with_pane(&ctx, name.trim(), Self::acp_pane_node(&pane, &addr));
        if create_space {
            self.model.add_space(&space_id, "", &space_folder, tab);
            self.model.active = Some(space_id.clone());
        } else {
            self.add_new_tab(&space_id, tab, focus);
        }
        if focus {
            self.focus_mounted_acp(&addr, window, cx);
        }
        Ok(json!({ "space": space_id, "tab": ctx, "pane": pane, "terminal": addr }))
    }

    /// Adds a new tab to its space and shows it, or (focus false) leaves what is shown as it is.
    fn add_new_tab(&mut self, space: &str, tab: Tab, focus: bool) {
        if focus {
            self.model.add_tab(space, tab);
            self.model.active = Some(space.to_owned());
        } else {
            self.model.add_tab_unselected(space, tab);
        }
    }

    /// A tab whose only pane is a mod (a file, a board), shown at once unless focus is false.
    fn new_mod_tab(&mut self, space: Option<String>, name: &str, m: String, props: Value, focus: bool) -> Result<Value, String> {
        let space = space.or_else(|| self.model.active_space().map(|p| p.id.clone())).ok_or("no space yet: make one first (space.new)")?;
        if self.model.space(&space).is_none() {
            return Err(format!("no space {space:?}"));
        }
        if !self.folders.contains_key(&m) {
            return Err(format!("no mod {m:?} in mods/"));
        }
        let machine = self.machine_of(&space);
        self.require_document(machine.as_deref())?;
        let (ctx, pane) = (self.model.fresh_id_on("tb", machine.as_deref()), self.model.fresh_id_on("p", machine.as_deref()));
        self.add_new_tab(&space, Tab::with_pane(&ctx, name.trim(), Node::block(pane.clone(), Content::Mod { name: m, props })), focus);
        Ok(json!({ "space": space, "tab": ctx, "pane": pane }))
    }

    /// Ask only whether a missing terminal is closed. Core owns restarting it.
    fn check_closed(&mut self, missing: Vec<(String, String)>, window: &mut Window, cx: &mut Context<Self>) {
        self.checking_closed = true;
        let core = self.core.clone();
        let generation = self.core_generation;
        cx.spawn_in(window, async move |this, cx| {
            let checked = cx.background_executor().spawn(async move {
                missing.into_iter().map(|(pane, addr)| {
                    let result = if is_acp_addr(&addr) {
                        core.call("agent.get", json!({"agent": addr}))
                    } else {
                        core.call("terminal.get", json!({"terminal": addr}))
                    };
                    (pane, addr, result)
                }).collect::<Vec<_>>()
            }).await;
            let _ = this.update_in(cx, |this, window, cx| this.checked_closed(generation, checked, window, cx));
        }).detach();
    }

    fn checked_closed(&mut self, generation: u64, checked: Vec<(String, String, anyhow::Result<Value>)>, window: &mut Window, cx: &mut Context<Self>) {
        self.checking_closed = false;
        if generation != self.core_generation { return; }
        let mut changed = false;
        let mut space_closed = false;
        for (pane, addr, result) in checked {
            if self.chrome.find(&pane).and_then(Node::terminal) == Some(addr.as_str()) {
                // A failed lookup is not evidence the program exited.
                if result.as_ref().is_ok_and(|v| v["state"] == "finished") {
                    self.chrome.remove_slot(&pane);
                    changed = true;
                }
            } else if self.model.any_address_of(&pane).as_deref() == Some(&addr) {
                if is_acp_addr(&addr) && self.model.acp_pane_of(&addr).as_deref() == Some(pane.as_str()) {
                    let user_closing = self.closing_terminals.contains_key(&addr);
                    let is_spawn_failed = result.as_ref().is_ok_and(|v| v["reason"].as_str() == Some("spawn_failed"));
                    let is_ephemeral_finished = result.as_ref().is_ok_and(|v| {
                        v["state"] == "finished" && (is_side_chat_record(v) || is_pair_child_record(v))
                    });
                    let close = match &result {
                        Ok(_) => user_closing || is_ephemeral_finished,
                        Err(e) => crate::hc::error_kind(e) == Some("not_found"),
                    };
                    if close {
                        let sp_id = self.model.space_of(&pane).map(|s| s.id.clone());
                        let was_agent = !is_ephemeral_finished && self.is_closing_workspace_agent(&addr, result.as_ref().ok());
                        self.ended_acp.remove(&addr);
                        if is_spawn_failed && !user_closing {
                            if let Ok(record) = result {
                                self.notify_acp_launch_failure(&addr, record, window, cx);
                            }
                        } else {
                            self.notify_launch_failure(&addr, window, cx);
                        }
                        self.model.remove_pane(&pane);
                        if was_agent
                            && let Some(sp_id) = sp_id
                        {
                            space_closed |= self.close_space_if_no_active_agents(&sp_id, &[addr.clone()], cx);
                        }
                        if self.peeked_agent.as_deref() == Some(addr.as_str()) {
                            self.peeked_agent = None;
                        }
                        changed = true;
                    } else if let Ok(v) = result
                        && v["state"] == "finished"
                    {
                        if is_spawn_failed && !user_closing {
                            self.notify_acp_launch_failure(&addr, v.clone(), window, cx);
                        }
                        self.ended_acp.insert(addr.clone(), Self::normalize_ended_acp(&addr, v));
                        changed = true;
                    }
                    continue;
                }
                let user_closing = self.closing_terminals.contains_key(&addr);
                let is_acp_spawn_failed = is_acp_addr(&addr)
                    && result.as_ref().is_ok_and(|v| v["reason"].as_str() == Some("spawn_failed"));
                let closed = match &result {
                    Ok(v) => {
                        let keep_open = !user_closing
                            && v["reason"].as_str() == Some("exited")
                            && v.pointer("/labels/herdr.keep_open").and_then(Value::as_str) == Some("1");
                        (!keep_open && matches!(v["reason"].as_str(), Some("exited" | "killed")))
                            || (is_acp_addr(&addr) && v["state"] == "finished")
                    }
                    Err(e) => crate::hc::error_kind(e) == Some("not_found"),
                };
                if closed {
                    let sp_id = self.model.space_of(&pane).map(|s| s.id.clone());
                    let was_agent = self.is_closing_workspace_agent(&addr, result.as_ref().ok());
                    if is_acp_spawn_failed && !user_closing {
                        if let Ok(record) = result {
                            self.notify_acp_launch_failure(&addr, record, window, cx);
                        }
                    } else {
                        self.notify_launch_failure(&addr, window, cx);
                    }
                    self.model.remove_pane(&pane);
                    if was_agent
                        && let Some(sp_id) = sp_id
                    {
                        space_closed |= self.close_space_if_no_active_agents(&sp_id, &[addr.clone()], cx);
                    }
                    changed = true;
                }
            }
        }
        if changed { self.sync(window, cx); }
        if space_closed { self.flush_documents(false, window, cx); }
    }

    fn just_born(&self, addr: &str) -> bool {
        let mut born = self.born.borrow_mut();
        // Keep launch facts until hidden panes have passed through `check_closed`.
        born.retain(|_, t| t.elapsed() < Duration::from_secs(30));
        born.get(addr).is_some_and(|t| t.elapsed() < Duration::from_secs(5))
    }

    fn acp_pane_node(pane: &str, address: &str) -> Node {
        Node::block(
            pane,
            Content::Mod {
                name: "peek".into(),
                props: json!({ "terminal": address, "acp": true, "tab": true }),
            },
        )
    }

    fn default_tab_name_for_pane(&self, pane_id: &str) -> String {
        let Some(addr) = self.model.any_address_of(pane_id) else {
            return self
                .model
                .tab_of(pane_id)
                .and_then(|c| c.root.find(pane_id))
                .and_then(|n| match n.content() {
                    Some(Content::Mod { name, .. }) if name != "peek" => Some(name.clone()),
                    _ => None,
                })
                .unwrap_or_default();
        };
        let rec = self.live.get(&addr).or_else(|| self.ended_acp.get(&addr));
        if let Some(custom) = rec
            .and_then(|r| r.pointer("/labels/herdr.name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return custom.to_owned();
        }
        String::new()
    }

    fn focus_mounted_acp(&mut self, addr: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(pane) = self.model.acp_pane_of(addr) else { return false };
        if self.peeked_agent.as_deref() == Some(addr) {
            self.close_overlay("terminal-peek", window, cx);
        }
        if let Some(sp) = self.model.space_of(&pane).map(|s| s.id.clone()) {
            self.model.active = Some(sp);
        }
        self.focused_block = None;
        self.focused_pane = None;
        self.model.focus_pane(&pane);
        self.sync(window, cx);
        true
    }

    /// Gives a running terminal without a pane (a sub-agent, or an ACP agent
    /// mounted as a tab) one in a matching space and focuses it; already in a
    /// pane: focuses that.
    fn keep_terminal(&mut self, addr: &str, place: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        self.keep_terminal_with_focus(addr, place, true, window, cx)
    }

    fn keep_terminal_with_focus(&mut self, addr: &str, place: &str, focus: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        if self.is_side_chat(addr) {
            if self.evict_side_chat_from_tabs(addr, cx) {
                self.sync(window, cx);
                self.flush_documents(false, window, cx);
            }
            if focus {
                self.open_side_chat_panel(addr, window, cx);
            }
            return Ok(json!({ "side_chat": addr }));
        }
        let is_acp = is_acp_addr(addr);
        let addr_machine = addr.split_once('/').map(|(m, _)| m);
        let wt_path = self.fork_worktree_info(addr).map(|(p, _, _)| p);
        if let Some(p) = self.model.any_pane_of(addr) {
            if is_acp && matches!(place, "right" | "down")
                && let Some(target_pane) = self.model.focused_pane()
                && target_pane != p
                && self.model.space_of(&target_pane).and_then(|s| s.machine.as_deref()) == addr_machine
                && (wt_path.is_none()
                    || self.model.space_of(&target_pane).map(|s| s.id.as_str())
                        == self.model.space_of(&p).map(|s| s.id.as_str()))
            {
                let edge = if place == "right" { crate::layout::Edge::Right } else { crate::layout::Edge::Bottom };
                let axis = if place == "right" { Axis::Row } else { Axis::Column };
                let same_tab = self.model.tab_of(&target_pane).map(|t| &t.id)
                    == self.model.tab_of(&p).map(|t| &t.id);
                if same_tab {
                    self.model.move_pane(&p, &target_pane, Some(edge));
                } else if let Some(target_space) = self.model.space_of(&target_pane).map(|s| s.id.clone())
                    && let Some(target_tab) = self.model.tab_of(&target_pane).map(|t| t.id.clone())
                {
                    let (old_tab_closed, old_space_closed) = self.model.remove_pane(&p);
                    if old_tab_closed && old_space_closed {
                        tracing::debug!("moved last pane of previous space {addr}");
                    }
                    self.model.split_with(&target_pane, axis, Self::acp_pane_node(&p, addr));
                    let space_label = crate::mirror::local(&target_space, addr_machine).to_owned();
                    let tab_label = crate::mirror::local(&target_tab, addr_machine).to_owned();
                    if let Some(labels) = self.live.get_mut(addr).and_then(|r| r.get_mut("labels")).and_then(Value::as_object_mut) {
                        labels.insert("herdr.space".into(), json!(space_label));
                        labels.insert("herdr.owner_space".into(), json!(space_label));
                        labels.insert("herdr.tab".into(), json!(tab_label));
                    }
                    let core = self.core.clone();
                    let agent = addr.to_owned();
                    let labels = json!({ "herdr.space": space_label, "herdr.owner_space": space_label, "herdr.tab": tab_label });
                    cx.background_executor()
                        .spawn(async move {
                            if let Err(e) = core.call("agent.label", json!({ "agent": agent, "labels": labels })) {
                                tracing::warn!("agent.label on split: {e:#}");
                            }
                        })
                        .detach();
                }
                self.focus_mounted_acp(addr, window, cx);
                self.flush_documents(false, window, cx);
                return Ok(json!({ "pane": p }));
            }
            if is_acp {
                self.focus_mounted_acp(addr, window, cx);
            } else {
                self.model.focus_pane(&p);
            }
            return Ok(json!({ "pane": p }));
        }
        if !self.live.contains_key(addr) { return Err(format!("no running terminal {addr:?}")); }
        if self.changing_terminals.contains(addr) {
            if focus
                && let Some(pending) = self.pending_terminals.get_mut(addr)
                && let TerminalChange::Keep { focus: ref mut f, .. } = pending.change
            {
                *f = true;
                return Ok(json!({ "pending": true, "terminal": addr }));
            }
            return Err("This terminal already has a pane change in progress.".into());
        }
        let (space, machine, create_space) = if let Some(wt_path) = wt_path {
            if let Some(sp) = self.model.spaces.iter().find(|pr| self.space_matches_worktree(pr, &wt_path, addr_machine)) {
                (sp.id.clone(), sp.machine.clone(), None)
            } else {
                let space = self.model.fresh_id_on("sp", addr_machine);
                (space, addr_machine.map(str::to_owned), Some((wt_path, addr_machine.map(str::to_owned))))
            }
        } else if !is_acp {
            let rec = &self.live[addr];
            let active_same = self.model.active_space().filter(|p| p.machine.as_deref() == addr_machine);
            let matched = self.resolve_agent_space(addr, rec);
            let same_machine = self.model.spaces.iter().find(|pr| pr.machine.as_deref() == addr_machine);
            let agent_cwd = self.agent_live_cwd(addr, rec);
            let chosen = if matches!(place, "right" | "down") {
                active_same.or(matched).or(same_machine)
            } else if matched.is_some() {
                matched
            } else if agent_cwd.is_some() && self.is_agent_pty(addr) {
                None
            } else {
                active_same.or(same_machine)
            };
            if let Some(sp) = chosen {
                (sp.id.clone(), sp.machine.clone(), None)
            } else if let Some(folder) = agent_cwd {
                let space = self.model.fresh_id_on("sp", addr_machine);
                (space, addr_machine.map(str::to_owned), Some((folder, addr_machine.map(str::to_owned))))
            } else {
                return Err(if self.model.active_space().is_some() {
                    "A terminal's pane must stay on its own machine."
                } else {
                    "no space to keep it in"
                }
                .into());
            }
        } else {
            let rec = &self.live[addr];
            let active_same = self.model.active_space().filter(|p| p.machine.as_deref() == addr_machine);
            let matched = self.resolve_agent_space(addr, rec);
            let same_machine = self.model.spaces.iter().find(|pr| pr.machine.as_deref() == addr_machine);
            let agent_cwd = self.agent_live_cwd(addr, rec);
            let chosen = if matches!(place, "right" | "down") {
                active_same.or(matched).or(same_machine)
            } else if matched.is_some() {
                matched
            } else if agent_cwd.is_some() {
                None
            } else {
                active_same.or(same_machine)
            };
            if let Some(sp) = chosen {
                (sp.id.clone(), sp.machine.clone(), None)
            } else {
                let space = self.model.fresh_id_on("sp", addr_machine);
                let folder = agent_cwd
                    .unwrap_or_else(|| if addr_machine.is_some() { String::new() } else { home() });
                (space, addr_machine.map(str::to_owned), Some((folder, addr_machine.map(str::to_owned))))
            }
        };
        self.require_document(machine.as_deref())?;
        let target = matches!(place, "right" | "down")
            .then(|| self.model.focused_pane())
            .flatten()
            .filter(|p| self.model.space_of(p).is_some_and(|s| s.id == space));
        let ctx = target.as_deref().and_then(|p| self.model.tab_of(p)).map(|t| t.id.clone())
            .unwrap_or_else(|| self.model.fresh_id_on("tb", machine.as_deref()));
        let pane = self.model.fresh_id_on("p", machine.as_deref());
        let rec = &self.live[addr];
        // Only preserve an explicit user custom name on the newly mounted tab; leave
        // auto-named agents with an empty tab name so tab bar & sidebar track live/semantic titles.
        let name = rec
            .pointer("/labels/herdr.name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_default();
        let (address, place) = (addr.to_owned(), place.to_owned());
        let reply = json!({"pending":true,"terminal":addr,"pane":pane,"tab":ctx});
        self.start_terminal_change(address, TerminalChange::Keep {
            space, tab: ctx, pane, name, target, axis: if place == "right" { Axis::Row } else { Axis::Column }, create_space, focus,
        }, window, cx);
        Ok(reply)
    }

    /// Parking changes labels/keep in the background; only a successful reply removes the pane.
    fn park_terminal(&mut self, addr: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        self.require_document(addr.split_once('/').map(|(m, _)| m))?;
        if self.changing_terminals.contains(addr) { return Err("This terminal already has a pane change in progress.".into()); }
        self.start_terminal_change(addr.to_owned(), TerminalChange::Park, window, cx);
        Ok(json!({"pending":true,"terminal":addr}))
    }

    fn start_terminal_change(&mut self, address: String, change: TerminalChange, window: &mut Window, cx: &mut Context<Self>) {
        let machine = address.split_once('/').map(|(m, _)| m);
        let owner_for_park = if matches!(change, TerminalChange::Park) {
            self.model
                .any_pane_of(&address)
                .and_then(|p| self.model.space_of(&p))
                .map(|s| crate::mirror::local(&s.id, machine).to_owned())
                .or_else(|| {
                    self.live.get(&address).and_then(|r| {
                        r.pointer("/labels/herdr.space")
                            .or_else(|| r.pointer("/labels/herdr.owner_space"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    })
                })
        } else {
            None
        };
        let (keep, parked, labels) = match &change {
            TerminalChange::Keep { space, tab, .. } => {
                let local_sp = crate::mirror::local(space, machine);
                (true, "", json!({
                    "herdr.space": local_sp,
                    "herdr.owner_space": local_sp,
                    "herdr.tab": crate::mirror::local(tab, machine),
                    "herdr.parked": "",
                }))
            }
            TerminalChange::Park => {
                let mut l = json!({"herdr.space":"","herdr.tab":"","herdr.parked":"1"});
                if let Some(ref owner) = owner_for_park {
                    l["herdr.owner_space"] = json!(owner);
                }
                (false, "1", l)
            }
        };
        if let Some(labels_obj) = self.live.get_mut(&address).and_then(|r| r.get_mut("labels")).and_then(Value::as_object_mut) {
            labels_obj.insert("herdr.parked".into(), json!(parked));
            if let TerminalChange::Keep { space, .. } = &change {
                labels_obj.insert("herdr.owner_space".into(), json!(crate::mirror::local(space, machine)));
            } else if let Some(ref owner) = owner_for_park {
                labels_obj.insert("herdr.owner_space".into(), json!(owner));
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.changing_terminals.insert(address.clone());
        self.pending_terminals.insert(address.clone(), PendingTerminalChange { change, reply: rx });
        let core = self.core.clone();
        let addr = address.clone();
        let is_acp = is_acp_addr(&addr);
        // The drain must not need the foreground continuation to start this work.
        let job = cx.background_executor().spawn(async move {
            let result = Self::keep_with_labels_rpc(&core, &addr, is_acp, keep, labels)
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(result);
        });
        cx.spawn_in(window, async move |this, cx| {
            job.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.draining { return; }
                let Some(pending) = this.pending_terminals.remove(&address) else { return };
                let result = pending.reply.try_recv().unwrap_or_else(|e| Err(format!("terminal change reply missing: {e}")));
                this.apply_terminal_change(address, pending.change, result, window, cx);
            });
        }).detach();
    }

    fn apply_terminal_change(&mut self, address: String, change: TerminalChange, result: Result<(), String>, window: &mut Window, cx: &mut Context<Self>) {
        self.changing_terminals.remove(&address);
        if let Err(error) = result {
            tracing::error!("terminal change for {address} failed: {error}");
            if !self.draining { self.layout_notice("Could not change terminal pane", &error, window, cx); }
            return;
        }
        let is_acp = is_acp_addr(&address);
        let should_mark_viewed = matches!(&change, TerminalChange::Keep { focus: true, .. });
        match change {
            TerminalChange::Keep { space, tab, pane, name, target, axis, create_space, focus } => {
                if !self.live.contains_key(&address) { return; }
                if self.model.space(&space).is_none() {
                    if let Some((folder, machine)) = create_space {
                        let block = if is_acp { Self::acp_pane_node(&pane, &address) } else { model::pane(&pane, &address) };
                        let tab_obj = Tab::with_pane(&tab, &name, block);
                        if focus {
                            self.model.add_space(&space, "", &folder, tab_obj);
                        } else {
                            self.model.add_space_unshown(&space, "", &folder, tab_obj);
                        }
                        if let Some(p) = self.model.space_mut(&space) {
                            p.machine = machine;
                        }
                    } else {
                        if let Err(error) = self.park_terminal(&address, window, cx) {
                            tracing::error!("cannot undo pane placement into closed space: {error}");
                        }
                        return;
                    }
                } else if self.model.any_pane_of(&address).is_none() {
                    let destination = target.filter(|p| self.model.tab_of(p).is_some_and(|t| t.id == tab))
                        .or_else(|| self.model.tab(&tab).and_then(|t| t.root.panes().first().map(|p| p.id.clone())));
                    let block = if is_acp { Self::acp_pane_node(&pane, &address) } else { model::pane(&pane, &address) };
                    if let Some(target) = destination {
                        self.model.split_with(&target, axis, block);
                    } else if focus {
                        self.model.add_tab(&space, Tab::with_pane(&tab, &name, block));
                    } else {
                        self.model.add_tab_unselected(&space, Tab::with_pane(&tab, &name, block));
                    }
                }
                if focus {
                    if is_acp {
                        self.focus_mounted_acp(&address, window, cx);
                    } else if let Some(pane) = self.model.pane_of(&address) {
                        self.model.focus_pane(&pane);
                    }
                }
            }
            TerminalChange::Park => {
                if let Some(pane) = self.model.any_pane_of(&address) { self.model.remove_pane(&pane); }
            }
        }
        if !self.draining {
            if should_mark_viewed {
                self.sync(window, cx);
            } else {
                self.sync_without_marking_seen(window, cx);
            }
            self.flush_documents(false, window, cx);
        }
    }

    /// Collects all descendant sub-agents (including paired ACP sub-agents and child sub-agents)
    /// belonging to `roots`, excluding `roots` themselves.
    fn collect_descendant_sub_agents(&self, roots: &[String]) -> Vec<String> {
        let mut queue: Vec<String> = roots.to_vec();
        let mut subs: Vec<String> = Vec::new();
        let mut i = 0;
        while i < queue.len() {
            let parent = queue[i].clone();
            for (addr, rec) in self.live.iter().chain(self.ended_acp.iter()) {
                if is_sub_agent_of(addr, rec, &parent) && !queue.contains(addr) {
                    queue.push(addr.clone());
                    subs.push(addr.clone());
                }
            }
            i += 1;
        }
        subs
    }

    /// Closes peek overlay, mounted panes, and `ended_acp` entries for sub-agents whose main agent is closing.
    fn close_sub_agent_panes_and_peek(
        &mut self,
        sub_addrs: &[String],
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if sub_addrs.is_empty() {
            return;
        }
        if self.peeked_agent.as_ref().is_some_and(|p| sub_addrs.contains(p)) {
            if let Some(w) = window.as_deref_mut() {
                self.close_overlay("terminal-peek", w, cx);
            } else {
                self.peeked_agent = None;
            }
        }
        for sub in sub_addrs {
            self.ended_acp.remove(sub);
            if let Some(pane) = self.model.any_pane_of(sub) {
                if let Some(w) = window.as_deref_mut()
                    && let Some(sp) = self.model.space_of(&pane)
                    && sp.tabs.len() == 1
                    && self.model.tab_of(&pane).is_some_and(|t| t.root.panes().len() == 1)
                {
                    let space_id = sp.id.clone();
                    let _ = self.new_tab(Some(space_id), "", None, None, None, None, true, w);
                }
                self.model.remove_pane(&pane);
            }
        }
    }

    /// Kills terminals and their sub-agents, all the way down. Core keeps a
    /// sub-agent running when its parent dies; closing one here means done with
    /// its whole tree. Kept non-pair sub-agents (given a tab) are spared;
    /// paired sub-agents (`pair.role=sub`) always close with their main agent.
    fn kill(&mut self, addresses: &[String], cx: &mut Context<Self>) {
        let sub_addrs = self.collect_descendant_sub_agents(addresses);
        let mut doomed: Vec<String> = addresses.to_vec();
        for sub in &sub_addrs {
            if !doomed.contains(sub) {
                doomed.push(sub.clone());
            }
        }
        self.close_sub_agent_panes_and_peek(&sub_addrs, None, cx);
        self.closing_terminals.extend(doomed.iter().cloned().map(|a| (a, false)));
        if self.peeked_agent.as_ref().is_some_and(|p| doomed.contains(p)) {
            self.peeked_agent = None;
        }
        if mods::publish_terminals(self.ordered_live_values()) {
            self.refresh_snapshot_mods(cx);
        }
        // Off the UI thread: a kill waits for the program to go, and for slow machines.
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            for address in doomed {
                let core = core.clone();
                let addr = address.clone();
                let result = cx.background_executor().spawn(async move {
                    if is_acp_addr(&addr) {
                        core.call("agent.kill", json!({ "agent": addr }))
                    } else {
                        core.call("terminal.kill", json!({ "terminal": addr }))
                    }
                }).await;
                let _ = this.update(cx, |this, _| {
                    if result.is_ok() && this.live.contains_key(&address) {
                        // The live snapshot may still predate the kill's reply.
                        this.closing_terminals.insert(address, true);
                    } else {
                        this.closing_terminals.remove(&address);
                    }
                });
            }
        }).detach();
    }

    /// Terminates and permanently removes the given sessions on core (`kill` + `rm`),
    /// ensuring any associated fork worktree directory, Git branch, and matching worktree space
    /// are completely cleaned up.
    fn kill_and_remove(&mut self, addresses: &[String], cx: &mut Context<Self>) {
        if addresses.is_empty() {
            return;
        }
        let sub_addrs = self.collect_descendant_sub_agents(addresses);
        let mut doomed: Vec<String> = addresses.to_vec();
        for sub in &sub_addrs {
            if !doomed.contains(sub) {
                doomed.push(sub.clone());
            }
        }
        self.close_sub_agent_panes_and_peek(&sub_addrs, None, cx);
        let wt_targets: Vec<(Option<String>, String)> = doomed
            .iter()
            .filter_map(|addr| {
                let (wt_path, _, _) = self.fork_worktree_info(addr)?;
                let machine = addr.split_once('/').map(|(m, _)| m.to_owned());
                Some((machine, wt_path))
            })
            .collect();
        let pre_kill_shells = self.close_worktree_spaces_for(&wt_targets, &doomed, cx);
        for addr in &doomed {
            self.ended_acp.remove(addr);
        }
        self.closing_terminals.extend(pre_kill_shells.iter().cloned().map(|a| (a, false)));
        self.closing_terminals.extend(doomed.iter().cloned().map(|a| (a, false)));
        if self.peeked_agent.as_ref().is_some_and(|p| doomed.contains(p)) {
            self.peeked_agent = None;
        }
        let mut trash_list = mods::shared("agents.trash")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let trash_before = trash_list.len();
        trash_list.retain(|v| v.get("address").and_then(Value::as_str).is_none_or(|a| !doomed.iter().any(|d| d == a)));
        if trash_list.len() != trash_before {
            self.save_trash_list(trash_list, cx);
        }
        if mods::publish_terminals(self.ordered_live_values()) {
            self.refresh_snapshot_mods(cx);
        }
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            // Kill any shells sitting inside worktree spaces first so the folder isn't locked during `rm`.
            for shell_addr in pre_kill_shells {
                let core = core.clone();
                let addr = shell_addr.clone();
                let result = cx.background_executor().spawn(async move {
                    if is_acp_addr(&addr) {
                        core.call("agent.kill", json!({ "agent": addr }))
                    } else {
                        core.call("terminal.kill", json!({ "terminal": addr }))
                    }
                }).await;
                let _ = this.update(cx, |this, _| {
                    if result.is_ok() && this.live.contains_key(&shell_addr) {
                        this.closing_terminals.insert(shell_addr, true);
                    } else {
                        this.closing_terminals.remove(&shell_addr);
                    }
                });
            }
            for address in doomed {
                let core = core.clone();
                let addr = address.clone();
                let result = cx.background_executor().spawn(async move {
                    if is_acp_addr(&addr) {
                        let _ = core.call("agent.kill", json!({ "agent": addr }));
                        core.call("agent.rm", json!({ "agent": addr }))
                    } else {
                        let _ = core.call("terminal.kill", json!({ "terminal": addr }));
                        core.call("terminal.rm", json!({ "terminal": addr }))
                    }
                }).await;
                let _ = this.update(cx, |this, _| {
                    if result.is_ok() && this.live.contains_key(&address) {
                        this.closing_terminals.insert(address, true);
                    } else {
                        this.closing_terminals.remove(&address);
                    }
                });
            }
        }).detach();
    }

    // ---- commands ----------------------------------------------------------

    /// Runs a keys.json action string: `name`, `name:value` (the value fills
    /// the command's first argument), `send:<text>`, or `<mod>.<command>`.
    fn run_action(&mut self, action: &str, window: &mut Window, cx: &mut Context<Self>) {
        // `send:` is only meaningful in a terminal, which handles it before it gets here.
        if !action.starts_with("send:") {
            self.run_key(action, Value::Null, window, cx);
        }
    }

    fn run_key(&mut self, name: &str, args: Value, window: &mut Window, cx: &mut Context<Self>) {
        let modal_open = self.overlays.iter().any(|o| o.kind.modal_keys());
        // Close the dialog holding the keyboard, not the terminal behind it.
        let implicit_close = match crate::keys::current(name).as_str() {
            "tab.close" => Self::arg(&args, "id").is_none(),
            "pane.close" => Self::arg(&args, "pane").is_none(),
            _ => false,
        };
        if implicit_close && modal_open {
            self.run("overlay.close", json!({}), window, cx);
            return;
        }
        if !modal_open && crate::keys::current(name) == "tab.rename" && Self::arg(&args, "id").is_none() {
            match self.rename_focus.clone() {
                RenameFocus::Space => {
                    self.run("space.rename", json!({}), window, cx);
                    return;
                }
                RenameFocus::Agent(saved) => {
                    let target = saved
                        .or_else(|| mods::shared("agents.selected").and_then(|v| v.as_str().map(str::to_owned)))
                        .or_else(|| self.peeked_agent.clone())
                        .or_else(|| self.shown_agent());
                    if let Some(t) = target.filter(|t| self.live.contains_key(t)) {
                        self.run("agent.rename", json!({ "terminal": t }), window, cx);
                        return;
                    }
                }
                RenameFocus::Files => {
                    if self.files_panel_visible() || self.overlays.iter().any(|o| o.id == "files-preview") {
                        self.run("files.rename", json!({}), window, cx);
                        return;
                    }
                }
                RenameFocus::Tab => {}
            }
        }
        self.run(name, args, window, cx);
    }

    fn argv(args: &Value) -> Option<Vec<String>> {
        args.get("argv").and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    fn arg<'a>(args: &'a Value, k: &str) -> Option<&'a str> {
        args.get(k).and_then(Value::as_str)
    }

    fn owned(args: &Value, k: &str) -> Option<String> {
        Self::arg(args, k).map(str::to_owned)
    }

    /// Whether a new space or tab is shown: `focus`, true when omitted; None when it isn't a boolean.
    fn focus(args: &Value) -> Option<bool> {
        match args.get("focus") {
            None | Some(Value::Null) => Some(true),
            Some(v) => v.as_bool(),
        }
    }

    fn answer(&mut self, r: Result<Value, String>) {
        if let Err(e) = &r {
            tracing::warn!("{e}");
        }
        self.reply = Some(r.unwrap_or_else(|e| json!({ "error": e })));
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.answer(Err(message.into()));
    }

    /// Runs a command for the person (keys, clicks, menus, mods): a missing
    /// name is asked for.
    fn run(&mut self, name: &str, args: Value, window: &mut Window, cx: &mut Context<Self>) {
        // A click or key has nobody to read the reply: show why it failed.
        if let Some(error) = self.run_as(name, args, true, window, cx).get("error").and_then(Value::as_str) {
            self.command_error(name, error, window, cx);
        }
    }

    fn command_error(&mut self, name: &str, error: &str, window: &mut Window, cx: &mut Context<Self>) {
        let spec = json!({"kind":"toast", "notification":{"title":format!("{name} failed"),"body":error,"level":"error"}});
        self.open_overlay(mods::new_overlay_id(), spec, window, cx);
    }

    /// Runs a command and says what it made or why not. Scripts and agents
    /// (`person: false`) never get a dialog: a missing argument is an error.
    fn run_as(&mut self, name: &str, mut args: Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Value {
        // A mod someone edited under 0.1.0 still says project.* / context.*.
        let current = crate::keys::current(name);
        let name = current.as_str();
        // `name:value`, as in keys.json.
        if let Some((n, v)) = name.split_once(':')
            && let Some(c) = crate::commands::find(n)
        {
            if let Err(error) = crate::commands::validate_args(c, &args) {
                return json!({ "error": error });
            }
            if c.args.is_empty() {
                return json!({ "error": format!("{n}: unexpected shorthand argument; valid arguments: none") });
            }
            let mut short = crate::commands::shorthand(c, v);
            if let (Some(s), Some(extra)) = (short.as_object_mut(), args.as_object()) {
                s.extend(extra.clone());
            }
            args = short;
            return self.run_as(n, args, person, window, cx);
        }
        let Some(command) = crate::commands::find(name) else {
            // `<mod>.<command>` goes to that mod's nextCommand().
            if let Some((m, c)) = name.split_once('.')
                && mods::send_command(m, c)
            {
                return json!({ "ok": true });
            }
            tracing::warn!("unknown command {name:?}");
            return json!({ "error": format!("unknown command {name:?}: see `herdr2 commands`; a mod's are <mod>.<command> and need the mod loaded") });
        };
        if let Err(error) = crate::commands::validate_args(command, &args) {
            return json!({ "error": error });
        }
        // pane.go from a mod block starts at the block, not at the terminal block focused before it.
        if terminal_block(&self.chrome, self.focused_pane.as_deref()).is_some()
            && needs_model_pane(name, &args)
            && !(name == "pane.go" && self.focused_block.is_some())
        {
            return json!({ "error": "a terminal layout block is focused, not a pane; focus a pane or pass an explicit pane id" });
        }
        if person
            && name.ends_with(".rename")
            && name != "files.rename"
            && args.get("name").is_none_or(Value::is_null)
        {
            self.ask_name(name, args, window, cx);
            return json!({ "asked": "name" });
        }
        if let Some(arg) = crate::commands::missing(command, &args) {
            return json!({ "error": format!("{name} needs {arg}") });
        }
        if name == "space.new" {
            let machine = new_space_machine(&args, person, &self.model);
            if !args.is_object() { args = json!({}); }
            args["machine"] = json!(machine);
        }
        if matches!(name, "space.new" | "space.close" | "space.rename" | "space.move" | "tab.new" | "tab.close" | "tab.rename" | "tab.move" | "tab.merge" | "pane.split" | "pane.close" | "pane.detach" | "pane.swap" | "terminal.keep" | "terminal.park") {
            let node = ["id", "space", "pane", "target", "source"].into_iter().find_map(|k| Self::arg(&args, k));
            let target = node.and_then(|id| self.model.space(id).or_else(|| self.model.space_of(id))).or_else(|| self.model.active_space());
            let machine = if name == "space.new" { Self::arg(&args, "machine") }
                else if name == "terminal.park" { Self::arg(&args, "terminal").and_then(|a| a.split_once('/').map(|(m, _)| m)) }
                else { target.and_then(|s| s.machine.as_deref()) };
            if let Err(error) = self.require_document(machine) { return json!({"error":error}); }
        }
        if name == "layout.resize"
            && let Some(space) = Self::arg(&args, "id").and_then(|id| self.model.space_of(id))
            && let Err(error) = self.require_document(space.machine.as_deref())
        { return json!({"error":error}); }
        self.reply = None;
        self.dispatch(name, &args, person, window, cx);
        self.flush_documents(false, window, cx);
        self.reply.take().unwrap_or_else(|| json!({ "ok": true }))
    }

    /// Asks the person for a new name (space.rename, tab.rename), then runs it with it.
    /// The prompt starts with the name someone gave, empty for an automatic one.
    fn ask_name(&mut self, name: &str, mut args: Value, window: &mut Window, cx: &mut Context<Self>) {
        if !args.is_object() {
            args = json!({});
        }
        let zh = settings::get().language == settings::Language::ZhCn;
        let (title, hint, current) = match name {
            "space.rename" => {
                let id = Self::owned(&args, "id").or_else(|| self.model.active.clone());
                let current = id.as_deref().and_then(|i| self.model.space(i)).map(|p| p.name.clone());
                args["id"] = json!(id);
                (
                    if zh { "重命名工作区" } else { "rename space" },
                    if zh { "留空则自动使用目录名" } else { "empty: named after its folder" },
                    current,
                )
            }
            "agent.rename" => {
                let terminal = Self::owned(&args, "terminal")
                    .or_else(|| mods::shared("agents.selected").and_then(|v| v.as_str().map(str::to_owned)))
                    .or_else(|| self.peeked_agent.clone())
                    .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
                    .or_else(|| self.shown_agent());
                let rec = terminal.as_deref().and_then(|t| self.live.get(t).or_else(|| self.ended_acp.get(t)));
                let mut is_split_or_shell = false;
                let tab_name = terminal.as_deref().and_then(|t| {
                    let pane = self.model.any_pane_of(t)?;
                    let tab_id = self.model.tab_of(&pane)?.id.clone();
                    let tab = self.model.tab(&tab_id)?;
                    let pane_count = tab.root.panes().len();
                    if pane_count > 1 || (!is_acp_addr(t) && !self.is_agent_pty(t)) {
                        is_split_or_shell = true;
                    }
                    (pane_count == 1 && !tab.name.is_empty()).then(|| tab.name.clone())
                });
                let current = rec
                    .and_then(|r| r.pointer("/labels/herdr.name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned))
                    .or(tab_name)
                    .or_else(|| rec.and_then(|r| r.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)));
                args["terminal"] = json!(terminal);
                (
                    if is_split_or_shell {
                        if zh { "重命名分栏" } else { "rename pane" }
                    } else if zh {
                        "重命名智能体"
                    } else {
                        "rename agent"
                    },
                    if zh { "留空则恢复默认名称" } else { "empty: automatic name" },
                    current,
                )
            }
            _ => {
                let id = Self::owned(&args, "id").or_else(|| self.model.active_tab().map(|c| c.id.clone()));
                let current = id.as_deref().and_then(|i| self.model.tab(i)).map(|c| c.name.clone());
                args["id"] = json!(id);
                (
                    if zh { "重命名标签页" } else { "rename tab" },
                    if zh { "留空则显示序号" } else { "empty: its number" },
                    current,
                )
            }
        };
        // Once: a second rename press closes the open prompt instead of stacking another.
        if self.overlays.iter().any(|o| o.id == "rename") {
            self.close_overlay("rename", window, cx);
            return;
        }
        let spec = json!({ "mod": "prompt", "kind": "dialog", "width": 380,
            "props": { "title": title, "value": current.as_deref().unwrap_or(""), "hint": hint, "command": { "name": name, "args": args } } });
        self.open_overlay("rename".into(), spec, window, cx);
    }

    fn dispatch(&mut self, name: &str, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) {
        let active_ctx = self.model.active_tab().map(|c| c.id.clone());
        match name {
            // ---- spaces
            "space.new" => {
                let Some(focus) = Self::focus(a) else { return self.fail("space.new focus is true or false") };
                let name = Self::arg(a, "name").unwrap_or_default();
                let argv = Self::argv(a).map(|cmd| apply_cli_agent_flags(cmd, Self::arg(a, "model"), Self::arg(a, "effort")));
                let r = self.new_space(name, Self::owned(a, "folder"), Self::arg(a, "tab"), argv, Self::arg(a, "task"), Self::owned(a, "machine").filter(|m| !m.is_empty()), Self::owned(a, "shell"), focus, window);
                self.answer(r);
            }
            "space.close" => {
                let Some(id) = Self::owned(a, "id").or_else(|| self.model.active.clone()) else { return self.fail("no space to close") };
                let Some(p) = self.model.space(&id) else { return self.fail(format!("no space {id:?}")) };
                if a.get("confirmed").and_then(Value::as_bool) != Some(true) {
                    if !person {
                        return self.fail("space.close ends its terminals: pass confirmed: true");
                    }
                    let panes: usize = p.tabs.iter().map(|c| c.root.panes().len()).sum();
                    let zh = settings::get().language == settings::Language::ZhCn;
                    let detail = if zh {
                        format!("{} — {} 个标签页，{} 个终端", self.model.space_name(p, &home()), p.tabs.len(), panes)
                    } else {
                        format!("{} \u{2014} {} tabs, {} terminals", self.model.space_name(p, &home()), p.tabs.len(), panes)
                    };
                    self.confirm(if zh { "关闭工作区？" } else { "Close space?" }, &detail, "space.close", json!({ "id": id, "confirmed": true }), window, cx);
                    return;
                }
                let space_acp = self.space_acp_agents(&id);
                let mut addrs = self.model.remove_space(&id);
                for addr in space_acp {
                    if !addrs.contains(&addr) {
                        addrs.push(addr);
                    }
                }
                let mut agent_snaps: Vec<(String, Value)> = Vec::new();
                let mut shell_ptys: Vec<String> = Vec::new();
                for addr in addrs {
                    if is_acp_addr(&addr) || self.is_agent_pty(&addr) {
                        if let Some(rec) = self.live.get(&addr).or_else(|| self.ended_acp.get(&addr)).cloned() {
                            agent_snaps.push((addr.clone(), self.trash_snapshot(&addr, &rec)));
                        }
                    } else if self.live.contains_key(&addr) {
                        shell_ptys.push(addr);
                    }
                }
                for (addr, snap) in agent_snaps {
                    self.trash_detached(&addr, snap, cx);
                }
                if !shell_ptys.is_empty() {
                    self.kill(&shell_ptys, cx);
                }
            }
            "space.rename" => {
                let Some(id) = Self::owned(a, "id").or_else(|| self.model.active.clone()) else { return self.fail("no space to rename") };
                let Some(name) = Self::arg(a, "name") else { return self.fail("space.rename needs name (empty: automatic)") };
                let Some(p) = self.model.space_mut(&id) else { return self.fail(format!("no space {id:?}")) };
                p.name = name.trim().to_owned();
            }
            "space.move" => {
                let (Some(id), Some(i)) = (Self::arg(a, "id"), a.get("index").and_then(Value::as_u64)) else { return self.fail("space.move needs id and index") };
                if !self.model.move_space(id, i as usize) { return self.fail(format!("no space {id:?}")); }
            }
            "space.select" => {
                let id = Self::owned(a, "id").or_else(|| {
                    let i = a.get("index").and_then(Value::as_u64)? as usize;
                    self.model.spaces.get(i.checked_sub(1)?).map(|p| p.id.clone())
                });
                match id.filter(|id| self.model.space(id).is_some()) {
                    Some(id) => self.model.active = Some(id),
                    None => return self.fail("no such space"),
                }
            }
            "space.next" | "space.prev" => {
                let n = self.model.spaces.len();
                if let Some(i) = self.model.active_index().filter(|_| n > 0) {
                    let j = if name == "space.next" { (i + 1) % n } else { (i + n - 1) % n };
                    self.model.active = Some(self.model.spaces[j].id.clone());
                }
            }
            // ---- tabs
            "tab.new" => {
                let Some(focus) = Self::focus(a) else { return self.fail("tab.new focus is true or false") };
                let name = Self::arg(a, "name").unwrap_or_default();
                let acp = a.get("acp").and_then(Value::as_bool) == Some(true);
                let shell = Self::owned(a, "shell");
                let model = Self::arg(a, "model");
                let effort = Self::arg(a, "effort");
                let r = match Self::owned(a, "mod") {
                    Some(m) => self.new_mod_tab(Self::owned(a, "space"), name, m, a.get("props").cloned().unwrap_or(Value::Null), focus),
                    None if acp => {
                        let Some(agent) = Self::owned(a, "agent") else { return self.fail("tab.new acp needs agent") };
                        self.new_acp_tab(Self::owned(a, "space"), name, Self::owned(a, "folder"), &agent, Self::arg(a, "task"), model, effort, focus, window, cx)
                    }
                    // A person's new tab with no space open starts one, as space.new does.
                    None if person && a.get("space").is_none() && self.model.active_space().is_none() => {
                        let argv = Self::argv(a).map(|cmd| apply_cli_agent_flags(cmd, model, effort));
                        self.new_space("", Self::owned(a, "folder"), Some(name), argv, Self::arg(a, "task"), None, shell, focus, window)
                    }
                    None => {
                        let argv = Self::argv(a).map(|cmd| apply_cli_agent_flags(cmd, model, effort));
                        self.new_tab(Self::owned(a, "space"), name, Self::owned(a, "folder"), argv, Self::arg(a, "task"), shell, focus, window)
                    }
                };
                self.answer(r);
            }
            "tab.close" => {
                let Some(id) = Self::owned(a, "id").or(active_ctx) else { return self.fail("no tab to close") };
                if self.model.space_of(&id).is_none() { return self.fail(format!("no tab {id:?}")); }
                self.close_tab_command(&id, a.get("confirmed").cloned().unwrap_or(Value::Null), person, window, cx);
            }
            "tab.rename" => {
                let Some(id) = Self::owned(a, "id").or(active_ctx) else { return self.fail("no tab to rename") };
                let Some(name) = Self::arg(a, "name") else { return self.fail("tab.rename needs name (empty: its number)") };
                let trimmed = name.trim().to_owned();
                let single_pane_addr = self.model.tab(&id).and_then(|c| {
                    let panes = c.root.panes();
                    (panes.len() == 1).then(|| self.model.any_address_of(&panes[0].id)).flatten()
                });
                let Some(c) = self.model.tab_mut(&id) else { return self.fail(format!("no tab {id:?}")) };
                c.name = trimmed.clone();
                if let Some(addr) = single_pane_addr
                    && (self.live.contains_key(&addr) || self.ended_acp.contains_key(&addr))
                {
                    self.apply_agent_custom_name(&addr, &trimmed, cx);
                }
            }
            "tab.move" => {
                let Some(id) = Self::owned(a, "id").or(active_ctx) else { return self.fail("no tab") };
                let moved = match (a.get("index").and_then(Value::as_u64), a.get("by").and_then(Value::as_i64)) {
                    (Some(i), None) => self.model.move_tab(&id, i as usize),
                    (None, Some(by)) => self.model.shift_tab(&id, by),
                    _ => return self.fail("tab.move needs index or by"),
                };
                if !moved { return self.fail(format!("no tab {id:?}")); }
            }
            "tab.merge" => {
                let Some(source) = Self::owned(a, "source") else { return self.fail("tab.merge needs source") };
                let Some(target) = Self::owned(a, "target") else { return self.fail("tab.merge needs target") };
                let edge = match Self::arg(a, "direction").unwrap_or("right") {
                    "right" => crate::layout::Edge::Right,
                    "left" => crate::layout::Edge::Left,
                    "down" => crate::layout::Edge::Bottom,
                    "up" => crate::layout::Edge::Top,
                    _ => return self.fail("direction must be \"right\", \"left\", \"down\" or \"up\""),
                };
                let machine = self.model.space_of(&target).and_then(|s| s.machine.clone());
                self.preserve_single_pane_tab_name(&source, cx);
                let dst_was_single = self.preserve_single_pane_tab_name(&target, cx);
                let moved_addrs = match self.model.merge_tabs(&source, &target, edge) {
                    Ok(v) => v,
                    Err(e) => return self.fail(e),
                };
                if dst_was_single && self.require_document(machine.as_deref()).is_ok()
                    && let Some(c) = self.model.tab_mut(&target)
                {
                    c.name.clear();
                }
                let tab_label = crate::mirror::local(&target, machine.as_deref()).to_owned();
                for addr in moved_addrs {
                    if let Some(labels) = self.live.get_mut(&addr).and_then(|r| r.get_mut("labels")).and_then(Value::as_object_mut) {
                        labels.insert("herdr.tab".into(), json!(tab_label.clone()));
                    }
                    Self::write_core_label(self.core.clone(), addr, "herdr.tab", tab_label.clone(), cx);
                }
                self.focused_block = None;
                self.focused_pane = None;
            }
            "tab.settle" | "tab.unsettle" => {
                let Some(id) = Self::owned(a, "id").or(active_ctx) else { return self.fail("no tab") };
                let found = if name == "tab.settle" { self.model.settle(&id, model::now_ms()) } else { self.model.tab(&id).is_some() && { self.model.unsettle(&id); true } };
                if !found {
                    return self.fail(format!("no tab {id:?}"));
                }
            }
            "tab.select" => {
                // By position among the tabs the lists show (settled ones are put away).
                let id = Self::owned(a, "id").or_else(|| {
                    let i = a.get("index").and_then(Value::as_u64)? as usize;
                    self.model.active_space()?.tabs.iter().filter(|c| c.settled.is_none()).nth(i.checked_sub(1)?).map(|c| c.id.clone())
                });
                if !id.is_some_and(|id| self.model.select_tab(&id)) {
                    return self.fail("no such tab");
                }
            }
            "tab.next" | "tab.prev" => {
                if let Some(p) = self.model.active_space()
                    && let Some(i) = active_ctx.as_ref().and_then(|c| p.tabs.iter().position(|x| x.id == *c))
                {
                    let n = p.tabs.len();
                    let step = |k: usize| if name == "tab.next" { (i + k) % n } else { (i + n * k - k) % n };
                    if let Some(id) = (1..n).map(|k| &p.tabs[step(k)]).find(|c| c.settled.is_none()).map(|c| c.id.clone()) {
                        self.model.select_tab(&id);
                    }
                }
            }
            // ---- panes
            "pane.split" => self.handle_pane_split(a, window),
            "pane.close" => {
                let Some(pane) = Self::owned(a, "pane").or_else(|| self.model.focused_pane()) else { return self.fail("no pane to close") };
                let Some(c) = self.model.tab_of(&pane) else { return self.fail(format!("no pane {pane:?}")) };
                if c.root.find(&pane).is_some_and(|n| !n.closable()) {
                    return;
                }
                let confirmed = a.get("confirmed").and_then(Value::as_bool) == Some(true);
                if c.root.panes().len() == 1 {
                    let id = c.id.clone();
                    let mut args = json!({ "id": id });
                    if confirmed {
                        args["confirmed"] = json!(true);
                    }
                    return self.dispatch("tab.close", &args, person, window, cx);
                }
                let space_id = self.model.space_of(&pane).map(|s| s.id.clone());
                let addr = self.model.any_address_of(&pane);
                self.model.remove_pane(&pane);
                if let Some(addr) = addr {
                    self.close_split_pane_addr(&addr, space_id.as_deref(), cx);
                }
            }
            "pane.zoom" => {
                if let Some(pane) = Self::owned(a, "pane").or_else(|| self.model.focused_pane()) {
                    self.model.toggle_zoom(&pane);
                }
            }
            "pane.detach" => {
                let Some(pane) = Self::owned(a, "pane").or_else(|| self.model.focused_pane()) else {
                    return self.fail("no pane to detach");
                };
                let (src_tab_id, old_src_name, pane_count) = {
                    let Some(c) = self.model.tab_of(&pane) else {
                        return self.fail(format!("no pane {pane:?}"));
                    };
                    (c.id.clone(), c.name.clone(), c.root.panes().len())
                };
                if pane_count < 2 {
                    if let Some(c) = self.model.tab_mut(&src_tab_id) {
                        c.zoomed = None;
                    }
                    if !person {
                        return self.fail("pane is already in its own tab");
                    }
                    return;
                }
                let new_tab_name = self.default_tab_name_for_pane(&pane);
                let (new_tab_id, moved_addr) = match self.model.detach_pane(&pane, &new_tab_name) {
                    Ok(res) => res,
                    Err(e) => return self.fail(e),
                };
                if !old_src_name.is_empty() && old_src_name == new_tab_name
                    && let Some(rem_pane) = self.model.tab(&src_tab_id).and_then(|c| c.focused_pane())
                {
                    let rem_name = self.default_tab_name_for_pane(&rem_pane);
                    if let Some(c) = self.model.tab_mut(&src_tab_id) {
                        c.name = rem_name;
                    }
                }
                let machine = self.model.space_of(&new_tab_id).and_then(|s| s.machine.clone());
                let tab_label = crate::mirror::local(&new_tab_id, machine.as_deref()).to_owned();
                if let Some(addr) = moved_addr {
                    if let Some(labels) = self.live.get_mut(&addr).and_then(|r| r.get_mut("labels")).and_then(Value::as_object_mut) {
                        labels.insert("herdr.tab".into(), json!(tab_label.clone()));
                    }
                    Self::write_core_label(self.core.clone(), addr.clone(), "herdr.tab", tab_label, cx);
                    if is_acp_addr(&addr) {
                        self.focus_mounted_acp(&addr, window, cx);
                    }
                }
                self.focused_block = None;
                self.focused_pane = None;
                self.reply = Some(json!({ "tab": new_tab_id, "pane": pane }));
            }
            "pane.focus" => {
                if let Some(terminal) = Self::arg(a, "terminal")
                    && self.is_side_chat(terminal)
                {
                    let addr = terminal.to_owned();
                    self.evict_side_chat_from_tabs(&addr, cx);
                    self.open_side_chat_panel(&addr, window, cx);
                    return;
                }
                if Self::arg(a, "pane").is_none()
                    && let Some(terminal) = Self::arg(a, "terminal")
                    && let Some(block) = self.chrome.visible_blocks().into_iter().find(|n| n.terminal() == Some(terminal))
                {
                    let id = block.id.clone();
                    self.focused_block = None;
                    self.focused_pane = Some(id.clone());
                    self.synced_model_pane = self.model.focused_pane();
                    if matches!(self.rename_focus, RenameFocus::Agent(_)) {
                        self.rename_focus = RenameFocus::Agent(Some(terminal.to_owned()));
                    }
                    if !self.overlays.iter().any(|o| o.kind.modal_keys()) && let Some(f) = self.pane_focus(&id, cx) {
                        f.focus(window, cx);
                    }
                    self.acknowledge_seen(&[terminal.to_owned()], cx);
                    self.publish(cx);
                    cx.notify();
                    return;
                }
                let pane = Self::owned(a, "pane").or_else(|| Self::arg(a, "terminal").and_then(|t| self.model.any_pane_of(t)));
                let Some(p) = pane.filter(|p| self.model.tab_of(p).is_some()) else { return self.fail("no such pane") };
                if let Some(addr) = self.model.any_address_of(&p)
                    && self.is_side_chat(&addr)
                {
                    self.evict_side_chat_from_tabs(&addr, cx);
                    self.open_side_chat_panel(&addr, window, cx);
                    return;
                }
                self.focused_block = None;
                self.model.focus_pane(&p);
                self.focused_pane = None;
                let resolved_addr = self.model.any_address_of(&p);
                if matches!(self.rename_focus, RenameFocus::Agent(_)) {
                    self.rename_focus = RenameFocus::Agent(resolved_addr.clone());
                }
                self.agent = resolved_addr;
                self.swapped.remove(&p);
            }
            "pane.go" => {
                let dir = Self::arg(a, "direction").unwrap_or_default();
                if !matches!(dir, "left" | "right" | "up" | "down") {
                    return self.fail(format!("{name} direction is left, right, up or down, not {dir:?}"));
                }
                return self.go(dir, window, cx);
            }
            "pane.swap" => {
                let by = match swap_by(a) {
                    Ok(by) => by,
                    Err(e) => return self.fail(e),
                };
                let explicit = Self::arg(a, "pane").is_some();
                let pane = Self::owned(a, "pane").or_else(|| self.model.focused_pane());
                let r = match (by, pane) {
                    (SwapBy::Direction(dir), Some(pane)) => self.swap_pane(&pane, explicit, dir),
                    (SwapBy::Direction(_), None) => Ok(()),
                    (SwapBy::Target(target), Some(pane)) => self.model.swap_panes(&pane, target),
                    (SwapBy::Target(_), None) => Err("no pane to swap".into()),
                };
                if let Err(e) = r {
                    return self.fail(e);
                }
            }
            // ---- terminals
            "terminal.open" => self.handle_terminal_open(a, window),
            "terminal.keep" => {
                let r = self.keep_terminal(Self::arg(a, "terminal").unwrap_or_default(), Self::arg(a, "place").unwrap_or("tab"), window, cx);
                self.answer(r);
            }
            "terminal.park" => {
                let r = self.park_terminal(Self::arg(a, "terminal").unwrap_or_default(), window, cx);
                self.answer(r);
            }
            "terminal.right_click" => {
                let to = match Self::arg(a, "to") {
                    Some("program") => "program",
                    Some("menu") => "",
                    other => return self.fail(format!("terminal.right_click to is \"program\" or \"menu\", not {other:?}")),
                };
                let t = Self::owned(a, "terminal").or_else(|| self.focused_terminal(window, cx).map(|t| t.address.clone()));
                let Some(t) = t.filter(|t| self.live.contains_key(t)) else { return self.fail("no such running terminal") };
                // Off the UI thread: a terminal on a slow machine answers late.
                let core = self.core.clone();
                let params = json!({ "terminal": t, "labels": { "herdr.right-click": to } });
                cx.background_executor()
                    .spawn(async move {
                        if let Err(e) = core.call("terminal.label", params) {
                            tracing::warn!("right-click label: {e:#}");
                        }
                    })
                    .detach();
            }
            "terminal.view" => {
                let view = match Self::arg(a, "view") {
                    Some(v @ ("peek" | "terminal" | "split" | "toggle")) => v,
                    other => return self.fail(format!("terminal.view view is \"peek\", \"terminal\", \"split\" or \"toggle\", not {other:?}")),
                };
                let targets: Vec<String> = if let Some(tab_id) = Self::arg(a, "tab") {
                    let Some(tab) = self.model.tab(tab_id) else {
                        return self.fail(format!("no such tab {tab_id:?}"));
                    };
                    let addrs: Vec<String> = tab
                        .root
                        .panes()
                        .into_iter()
                        .filter_map(|n| n.terminal())
                        .filter(|addr| !is_acp_addr(addr) && self.live.contains_key(*addr))
                        .map(str::to_owned)
                        .collect();
                    if addrs.is_empty() {
                        return self.fail("no running terminal pane in tab");
                    }
                    addrs
                } else {
                    let t = Self::owned(a, "terminal")
                        .or_else(|| self.model.focused_pane().and_then(|p| self.model.address_of(&p)))
                        .or_else(|| self.focused_terminal(window, cx).map(|t| t.address.clone()));
                    let Some(t) = t.filter(|t| !is_acp_addr(t) && self.live.contains_key(t)) else {
                        return self.fail("no such running terminal");
                    };
                    vec![t]
                };
                let next = match view {
                    "peek" | "split" => view,
                    "terminal" => "",
                    "toggle" => {
                        if targets.iter().all(|t| self.pty_view(t).has_chat()) { "" } else { "peek" }
                    }
                    _ => unreachable!(),
                };
                for addr in targets {
                    if let Some(obj) = self.live.get_mut(&addr).and_then(Value::as_object_mut)
                        && let Some(labels) = obj.entry("labels").or_insert_with(|| json!({})).as_object_mut()
                    {
                        if next.is_empty() {
                            labels.remove("herdr.view");
                        } else {
                            labels.insert("herdr.view".into(), json!(next));
                        }
                    }
                    Self::write_core_label(self.core.clone(), addr, "herdr.view", next.to_owned(), cx);
                }
                mods::publish_terminals(self.ordered_live_values());
            }
            "terminal.pin" => {
                let Some(pinned) = a.get("pinned").and_then(Value::as_bool) else { return self.fail("terminal.pin pinned is true or false") };
                let t = Self::arg(a, "terminal").unwrap_or_default().to_owned();
                if !self.live.contains_key(&t) {
                    return self.fail(format!("no running terminal {t:?}"));
                }
                let core = self.core.clone();
                let labels = json!({ "herdr.pinned": if pinned { "1" } else { "" } });
                cx.background_executor()
                    .spawn(async move {
                        let (method, params) = if is_acp_addr(&t) {
                            ("agent.label", json!({ "agent": t, "labels": labels }))
                        } else {
                            ("terminal.label", json!({ "terminal": t, "labels": labels }))
                        };
                        if let Err(e) = core.call(method, params) {
                            tracing::warn!("pin label: {e:#}");
                        }
                    })
                    .detach();
            }
            "terminal.kill" => {
                let t = Self::arg(a, "terminal").unwrap_or_default().to_owned();
                if t.starts_with("pair-reviewer-pending:")
                    || self
                        .live
                        .get(&t)
                        .or_else(|| self.ended_acp.get(&t))
                        .is_some_and(is_pair_reviewer_record)
                {
                    let r = self.close_pair_reviewer_agent(&t, Some(window), cx).map(|()| json!({ "closed": t }));
                    self.answer(r);
                } else if t.starts_with("pair-pending:")
                    || self
                        .live
                        .get(&t)
                        .or_else(|| self.ended_acp.get(&t))
                        .is_some_and(is_pair_sub_record)
                {
                    let r = self.close_pair_sub_agent(&t, Some(window), cx).map(|()| json!({ "closed": t }));
                    self.answer(r);
                } else if !self.live.contains_key(&t) {
                    return self.fail(format!("no running terminal {t:?}"));
                } else if is_acp_addr(&t) || self.is_agent_pty(&t) {
                    let r = self.trash_agent(&t, window, cx).map(|()| json!({ "trashed": t }));
                    self.answer(r);
                } else {
                    if self.peeked_agent.as_deref() == Some(t.as_str()) {
                        self.close_overlay("terminal-peek", window, cx);
                    }
                    self.kill(&[t], cx);
                }
            }
            "terminal.peek" => {
                let t = Self::arg(a, "terminal").unwrap_or_default();
                if !self.live.contains_key(t) {
                    return self.fail(format!("no running terminal {t:?}"));
                }
                if matches!(self.rename_focus, RenameFocus::Agent(_)) {
                    self.rename_focus = RenameFocus::Agent(Some(t.to_owned()));
                }
                self.peek_terminal(t, window, cx);
            }
            "terminal.show" => {
                let pane = Self::owned(a, "pane").or_else(|| self.model.focused_pane());
                let target = Self::arg(a, "terminal").filter(|t| self.live.contains_key(*t)).map(str::to_owned);
                if let Some(p) = pane {
                    match target {
                        Some(t) if is_acp_addr(&t) => {
                            if self.focus_mounted_acp(&t, window, cx) {
                                return;
                            }
                            self.peek_terminal(&t, window, cx);
                        }
                        // One with a pane of its own is shown there.
                        Some(t) if let Some(own) = self.model.pane_of(&t) => {
                            self.swapped.remove(&p);
                            self.model.focus_pane(&own);
                        }
                        Some(t) => {
                            self.swapped.insert(p.clone(), t);
                            self.model.focus_pane(&p);
                        }
                        None => {
                            self.swapped.remove(&p);
                        }
                    }
                    self.focused_pane = None;
                }
            }
            "terminal.search" => {
                let Some(t) = self.focused_terminal(window, cx) else { return self.fail("no focused terminal to search") };
                t.view.update(cx, |view, cx| view.open_search(window, cx));
                return;
            }
            "terminal.copy" | "terminal.paste" | "terminal.paste_image" => {
                if let Some(t) = self.focused_terminal(window, cx) {
                    t.view.update(cx, |v, cx| match name {
                        "terminal.paste" => v.paste(cx),
                        "terminal.paste_image" => v.paste_image(cx),
                        // A command, not a key: copy and leave the selection.
                        _ => { let _ = v.copy(cx); }
                    });
                }
                return;
            }
            "terminal.select_all" => {
                let view = match Self::owned(a, "terminal") {
                    Some(address) => self.shown_terminal_view(&address, window, cx),
                    None => self.focused_terminal(window, cx).map(|t| t.view.clone()).ok_or_else(|| "no focused terminal to select".into()),
                };
                match view {
                    Ok(view) => view.update(cx, |view, cx| view.select_all(cx)),
                    Err(error) => self.fail(error),
                }
                return;
            }
            "terminal.select" | "terminal.adjust_selection" | "terminal.clear_selection" => {
                let view = match Self::owned(a, "terminal") {
                    Some(address) => self.shown_terminal_view(&address, window, cx),
                    None => self.focused_terminal(window, cx).map(|t| t.view.clone()).ok_or_else(|| "no focused terminal to select".into()),
                };
                let result = view.and_then(|view| view.update(cx, |view, cx| view.selection_command(name, a, cx)));
                if let Err(error) = result {
                    return self.fail(error);
                }
            }
            "terminal.scroll" => {
                if let Err(error) = self.scroll_terminal(a, window, cx) {
                    self.fail(error);
                }
            }
            // ---- agents
            "agent.focus" => {
                let t = Self::arg(a, "terminal").unwrap_or_default().to_owned();
                if !self.live.contains_key(&t) {
                    if self.ended_acp.contains_key(&t) && self.focus_mounted_acp(&t, window, cx) {
                        return;
                    }
                    return self.fail(format!("no running terminal {t:?}"));
                }
                if matches!(self.rename_focus, RenameFocus::Agent(_)) {
                    self.rename_focus = RenameFocus::Agent(Some(t.clone()));
                }
                if self.is_side_chat(&t) {
                    self.close_overlay("terminal-peek", window, cx);
                    if self.evict_side_chat_from_tabs(&t, cx) {
                        self.sync(window, cx);
                        self.flush_documents(false, window, cx);
                    }
                    self.open_side_chat_panel(&t, window, cx);
                    return;
                }
                let is_acp = is_acp_addr(&t)
                    || self.live.get(&t).and_then(|r| r.get("acp")).and_then(Value::as_bool) == Some(true);
                if is_acp {
                    self.close_overlay("terminal-peek", window, cx);
                    if !self.focus_mounted_acp(&t, window, cx) {
                        if self.live.get(&t).is_some_and(is_acp_subagent) {
                            let root = self.root_agent(&t);
                            if root != t {
                                let root_acp = is_acp_addr(&root)
                                    || self.live.get(&root).and_then(|r| r.get("acp")).and_then(Value::as_bool) == Some(true);
                                if root_acp {
                                    let _ = self.focus_mounted_acp(&root, window, cx);
                                } else {
                                    self.focus_agent(&root);
                                }
                            }
                            self.peek_terminal(&t, window, cx);
                        } else {
                            let _ = self.keep_terminal(&t, "tab", window, cx);
                        }
                    }
                    return;
                }
                self.close_overlay("terminal-peek", window, cx);
                self.focus_agent(&t);
            }
            "agent.rename" => {
                let t = Self::owned(a, "terminal")
                    .or_else(|| mods::shared("agents.selected").and_then(|v| v.as_str().map(str::to_owned)))
                    .or_else(|| self.peeked_agent.clone())
                    .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
                    .or_else(|| self.shown_agent())
                    .unwrap_or_default();
                let in_live = self.live.contains_key(&t);
                let in_ended = self.ended_acp.contains_key(&t);
                if !in_live && !in_ended {
                    return self.fail(format!("no running terminal {t:?}"));
                }
                let Some(raw) = Self::arg(a, "name") else {
                    return self.fail("agent.rename needs name (empty: automatic)");
                };
                let trimmed = raw.trim().to_owned();
                if let Some(pane) = self.model.any_pane_of(&t)
                    && let Some(tab_id) = self.model.tab_of(&pane).map(|c| c.id.clone())
                    && self.model.tab(&tab_id).is_some_and(|c| c.root.panes().len() == 1)
                {
                    let machine = self.model.space_of(&tab_id).and_then(|s| s.machine.clone());
                    if self.require_document(machine.as_deref()).is_ok()
                        && let Some(c) = self.model.tab_mut(&tab_id)
                    {
                        c.name = trimmed.clone();
                    }
                }
                self.apply_agent_custom_name(&t, &trimmed, cx);
            }
            "agent.trash" => {
                let t = Self::owned(a, "terminal")
                    .or_else(|| mods::shared("agents.selected").and_then(|v| v.as_str().map(str::to_owned)))
                    .or_else(|| self.peeked_agent.clone())
                    .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
                    .or_else(|| self.shown_agent())
                    .unwrap_or_default();
                let r = self.trash_agent(&t, window, cx).map(|()| json!({ "trashed": t }));
                self.answer(r);
            }
            "agent.restore" => {
                let Some(t) = Self::owned(a, "terminal") else { return self.fail("agent.restore needs terminal") };
                let r = self.restore_trashed_agent(&t, window, cx).map(|()| json!({ "restored": t }));
                self.answer(r);
            }
            "agent.purge" => {
                let Some(t) = Self::owned(a, "terminal") else { return self.fail("agent.purge needs terminal") };
                let confirmed = a.get("confirmed").and_then(Value::as_bool) == Some(true);
                self.purge_agent_command(&t, confirmed, person, window, cx);
            }
            "agent.empty_trash" => {
                let confirmed = a.get("confirmed").and_then(Value::as_bool) == Some(true);
                if person && !confirmed {
                    let wt_items = self.trashed_fork_worktrees();
                    if !wt_items.is_empty() {
                        self.prompt_empty_trash_fork_worktrees(&wt_items, window, cx);
                        return;
                    }
                }
                self.empty_trash(cx);
            }
            "agent.status" => {
                let raw = Self::arg(a, "status").unwrap_or_default();
                let Some(next) = normalize_manual_status(raw) else {
                    return self.fail("agent.status requires --status idle|working|blocked|done|auto");
                };
                let t = Self::owned(a, "terminal")
                    .or_else(|| self.peeked_agent.clone())
                    .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
                    .or_else(|| self.shown_agent())
                    .unwrap_or_default();
                let Some(rec) = self.live.get(&t) else {
                    return self.fail(format!("no running terminal {t:?}"));
                };
                let app = rec
                    .pointer("/report/app")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| rec.get("agent").and_then(Value::as_str).filter(|s| !s.is_empty()))
                    .or_else(|| rec.pointer("/program/key").and_then(Value::as_str))
                    .map(str::to_owned);
                let next_owned = next.map(str::to_owned);
                let cur_turn = rec.get("turn").and_then(Value::as_u64).unwrap_or(0);
                let cur_raw_state = rec
                    .get("raw_state")
                    .and_then(Value::as_str)
                    .or_else(|| rec.pointer("/report/state").and_then(Value::as_str))
                    .or_else(|| rec.get("status").and_then(Value::as_str))
                    .map(str::to_owned);
                let latched_action_at = self.latest_user_action_at(&t, cx);
                self.release_blocked_hold(&t);
                self.manual_statuses.insert(t.clone(), ManualStatus {
                    status: next_owned.clone(),
                    set_at: Instant::now(),
                    label_synced: next.is_none(),
                    latched_action_at,
                    latched_turn: cur_turn,
                    latched_raw_state: cur_raw_state,
                });
                if next.is_some() {
                    self.ai_terminal_states.remove(&t);
                    self.pending_ai_alerts.retain(|(a, _)| a != &t);
                }
                if let Some(obj) = self.live.get_mut(&t).and_then(Value::as_object_mut) {
                    obj.insert("manual_status".into(), next.map_or(Value::Null, |s| json!(s)));
                    if next.is_some() {
                        obj.insert("ai_status_summary".into(), Value::Null);
                        obj.insert("ai_status_kind".into(), Value::Null);
                    }
                }
                self.model.set_manual_status(&t, next_owned, app.clone());
                if next.is_none() {
                    self.refresh_inferred_statuses(cx);
                    let word = self.live.get(&t).and_then(|r| r.get("status")).and_then(Value::as_str).map(str::to_owned);
                    let looking = self.visible_addresses().iter().any(|v| v == &t) && self.window_active;
                    self.model.set_word(&t, word, app, looking);
                }
                if let Some(a) = self.model.agents.get(&t)
                    && let Some(obj) = self.live.get_mut(&t).and_then(Value::as_object_mut)
                {
                    obj.insert("working_since".into(), a.working_since.map_or(Value::Null, |v| json!(v)));
                    obj.insert("work_ms".into(), a.work_ms.map_or(Value::Null, |v| json!(v)));
                    obj.insert("total_work_ms".into(), json!(a.total_work_ms));
                }
                mods::publish_terminals(self.ordered_live_values());
                self.sync(window, cx);
                self.refresh_snapshot_mods(cx);
                Self::write_core_label(
                    self.core.clone(),
                    t,
                    "herdr.status",
                    next.map_or_else(String::new, str::to_owned),
                    cx,
                );
            }
            "agent.briefing" => {
                let away_minutes = a.get("away_minutes").and_then(Value::as_u64);
                mods::set_shared_ephemeral("briefing.away".into(), Value::Null);
                self.refresh_mods(cx);
                let mut props = json!({ "briefing": true });
                if let Some(mins) = away_minutes {
                    props["awayMinutes"] = json!(mins);
                }
                let spec = json!({
                    "mod": "agents",
                    "kind": "dialog",
                    "key": "catchup-briefing",
                    "width": 740,
                    "height": 580,
                    "props": props,
                });
                self.open_overlay(mods::new_overlay_id(), spec, window, cx);
            }
            "agent.handoff" => {
                let source = Self::owned(a, "source")
                    .or_else(|| Self::owned(a, "terminal"))
                    .or_else(|| self.peeked_agent.clone())
                    .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
                    .or_else(|| self.shown_agent())
                    .unwrap_or_default();
                if source.is_empty() {
                    return self.fail("agent.handoff needs a source session");
                }
                let preset = Self::owned(a, "preset").filter(|s| !s.is_empty());
                let into = Self::owned(a, "into").filter(|s| !s.is_empty());
                let kind_arg = Self::owned(a, "kind").filter(|s| !s.is_empty());
                if preset.is_none() && into.is_none() {
                    let kind = kind_arg.unwrap_or_else(|| "handoff".into());
                    let explicit = a.get("kind").is_some()
                        || a.get("source").is_some()
                        || a.get("terminal").is_some()
                        || a.get("to_turn").is_some();
                    let already_open = self.overlays.iter().any(|o| o.id == "handoff");
                    if already_open {
                        self.close_overlay("handoff", window, cx);
                    }
                    if !already_open || explicit {
                        let mut dialog_props = json!({ "source": source, "kind": kind });
                        if let Some(ft) = a.get("from_turn").and_then(Value::as_u64) {
                            dialog_props["from_turn"] = json!(ft);
                        }
                        if let Some(tt) = a.get("to_turn").and_then(Value::as_u64) {
                            dialog_props["to_turn"] = json!(tt);
                        }
                        let spec = json!({
                            "mod": "handoff",
                            "kind": "dialog",
                            "width": 580,
                            "props": dialog_props
                        });
                        self.open_overlay("handoff".into(), spec, window, cx);
                    }
                    return;
                }
                if self.overlays.iter().any(|o| o.id == "handoff") {
                    self.close_overlay("handoff", window, cx);
                }
                let is_merge = into.is_some();
                let kind = kind_arg.unwrap_or_else(|| if is_merge { "merge-back".into() } else { "handoff".into() });
                let is_send_context = kind.eq_ignore_ascii_case("send-context") || kind.eq_ignore_ascii_case("send_context");
                let rpc_kind = if kind == "merge-back" {
                    "handoff"
                } else if is_send_context {
                    "send-context"
                } else {
                    kind.as_str()
                };
                let is_worktree = a.get("worktree").and_then(Value::as_bool) == Some(true);
                let archive_source = a.get("archive_source").and_then(Value::as_bool).unwrap_or(false);
                let close_ov = Self::owned(a, "close_overlay").filter(|s| !s.is_empty());
                let open = Self::owned(a, "open").unwrap_or_else(|| {
                    if is_merge {
                        "focus".into()
                    } else if kind == "side-chat" {
                        "panel".into()
                    } else if kind == "fork" && !is_worktree {
                        "split".into()
                    } else {
                        "tab".into()
                    }
                });
                let language = if settings::get().language == settings::Language::ZhCn { "zh-CN" } else { "en" };
                let mut params = json!({
                    "source": source,
                    "kind": rpc_kind,
                    "display": crate::terminal::initial_display(window),
                    "language": language,
                });
                let into_for_cross = into.clone();
                if let Some(p) = preset { params["preset"] = json!(p); }
                if let Some(dst) = into { params["into"] = json!(dst); }
                if let Some(m) = Self::owned(a, "mode").filter(|s| !s.is_empty()) {
                    if m.eq_ignore_ascii_case("pty") {
                        params["pty"] = json!(true);
                    }
                    params["mode"] = json!(m);
                }
                // For local PTY handoff/fork, honor the user's configured default shell.
                if !source.contains('/') {
                    let choice = Self::effective_local_shell(None);
                    if cfg!(windows) {
                        params["shell"] = json!(resolve_windows_shell_exe(&choice));
                    } else if !choice.is_empty() && !choice.eq_ignore_ascii_case("auto") {
                        params["shell"] = json!(choice);
                    }
                }
                if let Some(prompt) = Self::owned(a, "prompt").filter(|s| !s.is_empty()) { params["prompt"] = json!(prompt); }
                if let Some(note) = Self::owned(a, "note").filter(|s| !s.is_empty()) { params["note"] = json!(note); }
                if let Some(rt) = a.get("recent_turns").and_then(Value::as_u64) { params["recent_turns"] = json!(rt); }
                if let Some(ft) = a.get("from_turn").and_then(Value::as_u64) { params["from_turn"] = json!(ft); }
                if let Some(tt) = a.get("to_turn").and_then(Value::as_u64) { params["to_turn"] = json!(tt); }
                if let Some(mb) = a.get("max_bytes").and_then(Value::as_u64) { params["max_bytes"] = json!(mb); }
                if a.get("raw").and_then(Value::as_bool) == Some(true) { params["raw"] = json!(true); }
                if let Some(model) = Self::owned(a, "model").filter(|s| !s.is_empty()) { params["model"] = json!(model); }
                if let Some(effort) = Self::owned(a, "effort").filter(|s| !s.is_empty()) { params["effort"] = json!(effort); }
                if a.get("worktree").and_then(Value::as_bool) == Some(true) { params["worktree"] = json!(true); }
                let explicit_merge_wt = a.get("merge_worktree").and_then(Value::as_bool);
                if !is_send_context
                    && (explicit_merge_wt == Some(true)
                        || (is_merge && explicit_merge_wt.is_none() && self.fork_worktree_info(&source).is_some()))
                {
                    params["merge_worktree"] = json!(true);
                }

                let core = self.core.clone();
                let generation = self.core_generation;
                let source_for_ui = source.clone();
                let source_for_cross = source.clone();
                let rpc_kind_owned = rpc_kind.to_string();
                let language_owned = language.to_string();
                cx.spawn_in(window, async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move {
                            let cross_machine_into = into_for_cross.as_deref().and_then(|dst| {
                                let src_m = source_for_cross.split_once('/').map(|(m, _)| m).unwrap_or("");
                                let dst_m = dst.split_once('/').map(|(m, _)| m).unwrap_or("");
                                (src_m != dst_m).then_some(dst.to_string())
                            });
                            let out = if let Some(dst) = cross_machine_into {
                                let mut pkg_params = params.clone();
                                if let Some(obj) = pkg_params.as_object_mut() {
                                    obj.remove("into");
                                    obj.remove("prompt");
                                    obj.insert("package_only".into(), json!(true));
                                }
                                let pkg_out = core.call_timeout("agent.handoff", pkg_params, Duration::from_secs(30))?;
                                let markdown = pkg_out
                                    .get("markdown")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_string();
                                let turns_label = pkg_out
                                    .get("included_turns")
                                    .and_then(Value::as_array)
                                    .map(|arr| {
                                        let nums: Vec<u64> = arr.iter().filter_map(Value::as_u64).collect();
                                        match (nums.first(), nums.last()) {
                                            (Some(a), Some(b)) if a == b => a.to_string(),
                                            (Some(a), Some(b)) => format!("{a}-{b}"),
                                            _ => String::new(),
                                        }
                                    })
                                    .filter(|s| !s.is_empty());
                                let mut deliver_params = json!({
                                    "source": dst,
                                    "into": dst,
                                    "kind": rpc_kind_owned,
                                    "language": language_owned,
                                    "inline_markdown": markdown,
                                    "inline_source": source_for_cross,
                                });
                                if let Some(tl) = turns_label {
                                    deliver_params["inline_turns"] = json!(tl);
                                }
                                if let Some(prompt_v) = params.get("prompt") {
                                    deliver_params["prompt"] = prompt_v.clone();
                                }
                                core.call_timeout("agent.handoff", deliver_params, Duration::from_secs(30))?
                            } else {
                                core.call_timeout("agent.handoff", params, Duration::from_secs(30))?
                            };
                            let target = out.get("target").and_then(Value::as_str).unwrap_or_default().to_owned();
                            let target_kind = out.get("target_kind").and_then(Value::as_str).unwrap_or("agent").to_owned();
                            let fetched = if target.is_empty() {
                                None
                            } else if target_kind == "terminal" {
                                core.call("terminal.get", json!({ "terminal": target })).ok()
                            } else {
                                core.call("agent.get", json!({ "agent": target })).ok()
                            };
                            Ok::<(Value, String, String, Option<Value>), anyhow::Error>((out, target, target_kind, fetched))
                        })
                        .await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        if generation != this.core_generation || this.draining {
                            return;
                        }
                        match res {
                            Ok((out, target, target_kind, fetched)) => {
                                if !target.is_empty() {
                                    if let Some(mut rec) = fetched
                                        && !this.live.contains_key(&target)
                                        && let Some(obj) = rec.as_object_mut()
                                    {
                                        if target_kind == "agent" {
                                            let report = obj.remove("status").unwrap_or(Value::Null);
                                            let raw_state = report.get("state").and_then(Value::as_str).or_else(|| report.as_str()).map(str::to_owned);
                                            let inbox_len = obj.get("inbox_len").and_then(Value::as_u64).unwrap_or(0);
                                            let word = match raw_state.as_deref() {
                                                Some("working") => json!("working"),
                                                Some("starting") if inbox_len > 0 => json!("working"),
                                                Some("starting") => json!("starting"),
                                                Some("blocked" | "error") => json!("blocked"),
                                                _ => json!("idle"),
                                            };
                                            let app_hint = report
                                                .get("app")
                                                .and_then(Value::as_str)
                                                .filter(|s| !s.is_empty())
                                                .or_else(|| obj.get("agent").and_then(Value::as_str).filter(|s| !s.is_empty()));
                                            let mut prog = program_of(&json!({ "app": app_hint }), obj.get("argv"));
                                            prog["agent"] = json!(true);
                                            let raw_title = obj
                                                .get("title")
                                                .and_then(Value::as_str)
                                                .filter(|s| !s.is_empty())
                                                .or_else(|| obj.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()))
                                                .or(app_hint)
                                                .unwrap_or(&target)
                                                .to_owned();
                                            let shown = crate::terminal::shown_title(&raw_title).into_owned();
                                            obj.insert("acp".into(), json!(true));
                                            obj.insert("reported".into(), json!(true));
                                            obj.insert("raw_state".into(), raw_state.map_or(Value::Null, Value::String));
                                            obj.insert("status".into(), word);
                                            obj.insert("report".into(), report);
                                            obj.insert("program".into(), prog);
                                            obj.insert("raw_title".into(), raw_title.into());
                                            obj.insert("title".into(), shown.into());
                                        } else {
                                            let report = obj.remove("status").unwrap_or(Value::Null);
                                            let word = report.get("state").cloned().unwrap_or_else(|| if report.is_string() { report.clone() } else { Value::Null });
                                            obj.insert("status".into(), word);
                                            let argv = effective_running_argv(obj, false);
                                            obj.insert("program".into(), program_of(&report, argv.as_ref()));
                                            obj.insert("report".into(), report);
                                        }
                                        if !this.live_order.iter().any(|a| a == &target) {
                                            this.live_order.push(target.clone());
                                        }
                                        this.live.insert(target.clone(), rec);
                                    }
                                    if is_merge {
                                        let wt_merge_requested = out.get("worktree_merge_requested").and_then(Value::as_bool) == Some(true);
                                        let wt_branch_out = out.get("worktree_branch").and_then(Value::as_str).map(str::to_owned);
                                        if wt_merge_requested {
                                            for map in [&mut this.live, &mut this.ended_acp] {
                                                if let Some(lin) = map
                                                    .get_mut(&source_for_ui)
                                                    .and_then(|r| r.get_mut("lineage"))
                                                    .and_then(Value::as_object_mut)
                                                {
                                                    lin.insert("worktree_merged".into(), json!(true));
                                                    if let Some(ref br) = wt_branch_out
                                                        && !lin.contains_key("worktree_branch")
                                                    {
                                                        lin.insert("worktree_branch".into(), json!(br));
                                                    }
                                                }
                                            }
                                        }
                                        if let Some(obj) = this.live.get_mut(&target).and_then(Value::as_object_mut) {
                                            let next_seq = obj.get("transcript_seq").and_then(Value::as_u64).unwrap_or(0) + 1;
                                            obj.insert("transcript_seq".into(), json!(next_seq));
                                            if out.get("prompt_sent").and_then(Value::as_bool) == Some(true)
                                                && target_kind == "agent"
                                            {
                                                obj.insert("status".into(), json!("working"));
                                            }
                                        }
                                        mods::publish_terminals(this.ordered_live_values());
                                        let merged_files = out
                                            .get("merged_files")
                                            .and_then(Value::as_array)
                                            .map(|arr| arr.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                                            .unwrap_or_default();
                                        let is_zh = settings::get().language == settings::Language::ZhCn;
                                        let title = if wt_merge_requested {
                                            if is_zh {
                                                format!("已通知 {target} 合并 Worktree 代码")
                                            } else {
                                                format!("Notified {target} to merge Worktree")
                                            }
                                        } else if is_send_context {
                                            if is_zh {
                                                format!("已发送上下文至 {target}")
                                            } else {
                                                format!("Sent context to {target}")
                                            }
                                        } else if is_zh {
                                            format!("已合回上下文至 {target}")
                                        } else {
                                            format!("Merged context into {target}")
                                        };
                                        let body = if wt_merge_requested {
                                            let br_suffix = wt_branch_out.as_deref().map(|b| format!(" ({b})")).unwrap_or_default();
                                            if is_zh {
                                                format!("已向 {target} 发送合并指令，由主 Agent 合并 {source_for_ui} 的 Worktree 分支{br_suffix}代码（保留 Worktree 与分支）。")
                                            } else {
                                                format!("Instructed {target} to merge worktree branch{br_suffix} from {source_for_ui} (keeping worktree & branch).")
                                            }
                                        } else if !merged_files.is_empty() {
                                            if is_zh {
                                                format!("{source_for_ui} 的结论与 {} 个 Worktree 文件改动已合回 {target}。", merged_files.len())
                                            } else {
                                                format!("Merged context and {} worktree file(s) from {source_for_ui} into {target}.", merged_files.len())
                                            }
                                        } else if is_send_context {
                                            if is_zh {
                                                format!("已将 {source_for_ui} 的近期会话上下文发送给 {target}。")
                                            } else {
                                                format!("Sent recent context from {source_for_ui} to {target}.")
                                            }
                                        } else if is_zh {
                                            format!("{source_for_ui} 的接力上下文已注入 {target}，正在继续处理。")
                                        } else {
                                            format!("Delivered context from {source_for_ui} to {target}.")
                                        };
                                        let notification = json!({
                                            "title": title,
                                            "body": body,
                                            "level": "info",
                                            "action": { "name": "agent.focus", "args": { "terminal": target } },
                                        });
                                        this.record_user_action(&target, cx);
                                        this.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx);
                                        if let Some(ref ov_id) = close_ov {
                                            this.close_overlay(ov_id, window, cx);
                                        }
                                        // Only close side-chat windows/panels when merging back, not on peer send-context.
                                        if !is_send_context {
                                            let side_ov_id = format!("side-chat:{source_for_ui}");
                                            if this.overlays.iter().any(|o| o.id == side_ov_id) {
                                                this.close_overlay(&side_ov_id, window, cx);
                                            }
                                            if mods::shared("side-chat.active").and_then(|v| v.as_str().map(str::to_owned)).as_deref() == Some(source_for_ui.as_str()) {
                                                this.dispatch("layout.hide", &json!({ "id": "panel" }), false, window, cx);
                                            }
                                        }
                                        if open != "none" {
                                            if this.peeked_agent.as_deref() == Some(source_for_ui.as_str()) && target != source_for_ui {
                                                this.close_overlay("terminal-peek", window, cx);
                                            }
                                            if open == "peek" {
                                                this.dispatch("terminal.peek", &json!({ "terminal": target }), false, window, cx);
                                            } else {
                                                this.dispatch("agent.focus", &json!({ "terminal": target }), false, window, cx);
                                            }
                                        }
                                    } else {
                                        let wt_path = out
                                            .get("worktree_path")
                                            .and_then(Value::as_str)
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_owned)
                                            .or_else(|| this.fork_worktree_info(&target).map(|(p, _, _)| p));
                                        if let Some(ref wt) = wt_path {
                                            this.cwds.entry(target.clone()).or_insert_with(|| wt.clone());
                                        }
                                        mods::publish_terminals(this.ordered_live_values());
                                        let created_side_chat = kind.eq_ignore_ascii_case("side-chat")
                                            || kind.eq_ignore_ascii_case("side_chat")
                                            || this.is_side_chat(&target);
                                        if created_side_chat {
                                            this.evict_side_chat_from_tabs(&target, cx);
                                            if open != "none" {
                                                this.open_side_chat_panel(&target, window, cx);
                                            }
                                        } else if let Some(ref wt) = wt_path {
                                            let target_machine = target.split_once('/').map(|(m, _)| m);
                                            match open.as_str() {
                                                "none" => {
                                                    if !this.model.spaces.iter().any(|sp| this.space_matches_worktree(sp, wt, target_machine)) {
                                                        let _ = this.new_space(
                                                            "",
                                                            Some(wt.clone()),
                                                            None,
                                                            None,
                                                            None,
                                                            target_machine.map(str::to_owned),
                                                            None,
                                                            false,
                                                            window,
                                                        );
                                                    }
                                                }
                                                "peek" => {
                                                    if !this.model.spaces.iter().any(|sp| this.space_matches_worktree(sp, wt, target_machine)) {
                                                        let _ = this.new_space(
                                                            "",
                                                            Some(wt.clone()),
                                                            None,
                                                            None,
                                                            None,
                                                            target_machine.map(str::to_owned),
                                                            None,
                                                            false,
                                                            window,
                                                        );
                                                    }
                                                    this.dispatch("terminal.peek", &json!({ "terminal": target }), false, window, cx);
                                                }
                                                "panel" => this.open_side_chat_panel(&target, window, cx),
                                                "window" | "float" => this.open_side_chat_window(&target, &source_for_ui, window, cx),
                                                _ => this.dispatch("terminal.keep", &json!({ "terminal": target, "place": "tab" }), false, window, cx),
                                            }
                                        } else {
                                            match open.as_str() {
                                                "none" => {}
                                                "panel" => this.open_side_chat_panel(&target, window, cx),
                                                "window" | "float" => this.open_side_chat_window(&target, &source_for_ui, window, cx),
                                                "peek" => this.dispatch("terminal.peek", &json!({ "terminal": target }), false, window, cx),
                                                "split" | "right" => this.dispatch("terminal.keep", &json!({ "terminal": target, "place": "right" }), false, window, cx),
                                                "down" => this.dispatch("terminal.keep", &json!({ "terminal": target, "place": "down" }), false, window, cx),
                                                _ => this.dispatch("terminal.keep", &json!({ "terminal": target, "place": "tab" }), false, window, cx),
                                            }
                                        }
                                        if archive_source && kind == "handoff" && source_for_ui != target {
                                            this.dispatch("terminal.park", &json!({ "terminal": source_for_ui }), false, window, cx);
                                        }
                                    }
                                    this.sync(window, cx);
                                }
                            }
                            Err(e) => {
                                let err_msg = format!("{e:#}");
                                tracing::warn!("agent.handoff failed: {err_msg}");
                                if let Some(info) = Self::parse_worktree_blocked_error(&err_msg) {
                                    this.open_worktree_blocked_dialog(&source_for_ui, &info, window, cx);
                                } else {
                                    this.command_error("agent.handoff", &err_msg, window, cx);
                                }
                            }
                        }
                    });
                })
                .detach();
                return;
            }
            "agent.send" => {
                let target = Self::owned(a, "agent")
                    .or_else(|| Self::owned(a, "terminal"))
                    .filter(|s| !s.is_empty())
                    .or_else(|| self.peeked_agent.clone())
                    .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
                    .or_else(|| self.shown_agent())
                    .unwrap_or_default();
                if target.is_empty() {
                    return self.fail("agent.send needs a target agent or terminal");
                }
                let text = Self::owned(a, "text").unwrap_or_default();
                if text.trim().is_empty() {
                    return self.fail("agent.send needs non-empty text");
                }
                let steer = a.get("steer").and_then(Value::as_bool).unwrap_or(false);
                let focus = a.get("focus").and_then(Value::as_bool).unwrap_or(false);
                if focus {
                    self.dispatch("agent.focus", &json!({ "terminal": target }), false, window, cx);
                }
                self.record_user_action(&target, cx);
                let core = self.core.clone();
                let generation = self.core_generation;
                let target_for_ui = target.clone();
                let params = json!({
                    "agent": target,
                    "text": text,
                    "steer": steer,
                });
                cx.spawn_in(window, async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { core.call_timeout("agent.send", params, Duration::from_secs(15)) })
                        .await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        if generation != this.core_generation || this.draining {
                            return;
                        }
                        match res {
                            Ok(_) => {
                                if let Some(obj) = this.live.get_mut(&target_for_ui).and_then(Value::as_object_mut) {
                                    let next_seq = obj.get("transcript_seq").and_then(Value::as_u64).unwrap_or(0) + 1;
                                    obj.insert("transcript_seq".into(), json!(next_seq));
                                    if is_acp_addr(&target_for_ui) || obj.get("acp").and_then(Value::as_bool) == Some(true) {
                                        obj.insert("status".into(), json!("working"));
                                    }
                                }
                                mods::publish_terminals(this.ordered_live_values());
                                let zh = settings::get().language == settings::Language::ZhCn;
                                let notification = json!({
                                    "title": if zh { format!("已向 {target_for_ui} 发送消息") } else { format!("Message sent to {target_for_ui}") },
                                    "body": if zh { "当前 Agent 正在处理你的请求，处理完成后可重新创建 Worktree 分叉。" } else { "The current agent is handling your request; retry creating the Worktree fork once finished." },
                                    "level": "info",
                                    "action": { "name": "agent.focus", "args": { "terminal": target_for_ui } },
                                });
                                this.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx);
                                this.sync(window, cx);
                            }
                            Err(e) => {
                                let err_msg = format!("{e:#}");
                                tracing::warn!("agent.send failed: {err_msg}");
                                this.command_error("agent.send", &err_msg, window, cx);
                            }
                        }
                    });
                })
                .detach();
                return;
            }
            "agent.approve" | "agent.deny" => {
                let approve = name == "agent.approve";
                let target = Self::owned(a, "agent")
                    .or_else(|| Self::owned(a, "terminal"))
                    .filter(|s| !s.is_empty())
                    .or_else(|| self.peeked_agent.clone())
                    .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
                    .or_else(|| self.shown_agent())
                    .unwrap_or_default();
                if target.is_empty() {
                    return self.fail(format!("{name} needs a target agent"));
                }
                let option = Self::owned(a, "option").filter(|s| !s.is_empty());
                self.record_user_action(&target, cx);
                if let Some(obj) = self.live.get_mut(&target).and_then(Value::as_object_mut) {
                    obj.insert("pending_permission".into(), Value::Null);
                    if !approve {
                        obj.insert("pending_question".into(), Value::Null);
                    }
                    obj.insert("status".into(), json!("working"));
                    obj.insert("raw_state".into(), json!("working"));
                    obj.insert("ai_status_kind".into(), Value::Null);
                    obj.insert("ai_status_summary".into(), Value::Null);
                }
                mods::publish_terminals(self.ordered_live_values());
                self.sync(window, cx);
                let method = if approve { "agent.approve" } else { "agent.deny" };
                let cmd_name = name.to_owned();
                let mut params = json!({ "agent": target });
                if let Some(opt_id) = option {
                    params["option"] = json!(opt_id);
                }
                let core = self.core.clone();
                let generation = self.core_generation;
                cx.spawn_in(window, async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { core.call_timeout(method, params, Duration::from_secs(10)) })
                        .await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        if generation != this.core_generation || this.draining {
                            return;
                        }
                        if let Err(e) = res {
                            let err_msg = format!("{e:#}");
                            tracing::warn!("{cmd_name} failed: {err_msg}");
                            this.command_error(&cmd_name, &err_msg, window, cx);
                        }
                        this.sync(window, cx);
                    });
                })
                .detach();
                return;
            }
            "agent.interrupt" => {
                let target = Self::owned(a, "agent")
                    .or_else(|| Self::owned(a, "terminal"))
                    .filter(|s| !s.is_empty())
                    .or_else(|| self.peeked_agent.clone())
                    .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
                    .or_else(|| self.shown_agent())
                    .unwrap_or_default();
                if target.is_empty() {
                    return self.fail("agent.interrupt needs a target agent or terminal");
                }
                self.record_user_action(&target, cx);
                let core = self.core.clone();
                let generation = self.core_generation;
                let params = json!({ "agent": target });
                cx.spawn_in(window, async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { core.call_timeout("agent.interrupt", params, Duration::from_secs(12)) })
                        .await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        if generation != this.core_generation || this.draining {
                            return;
                        }
                        if let Err(e) = res {
                            let err_msg = format!("{e:#}");
                            tracing::warn!("agent.interrupt failed: {err_msg}");
                            this.command_error("agent.interrupt", &err_msg, window, cx);
                        }
                        this.sync(window, cx);
                    });
                })
                .detach();
                return;
            }
            "agent.send_review" => {
                let req_id = Self::owned(a, "request_id").unwrap_or_default();
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let target = Self::owned(a, "target")
                    .filter(|s| !s.is_empty())
                    .or_else(|| self.peeked_agent.clone())
                    .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
                    .or_else(|| self.shown_agent())
                    .unwrap_or_default();
                if target.is_empty() {
                    let msg = "agent.send_review needs a target agent or terminal";
                    if !req_id.is_empty() {
                        mods::set_shared(
                            "diff_review.last_result".into(),
                            json!({ "request_id": req_id, "ok": false, "error": msg, "ts": now_ms }),
                        );
                    }
                    return self.fail(msg);
                }
                let Some(comments) = a.get("comments").filter(|v| v.as_array().is_some_and(|arr| !arr.is_empty())).cloned() else {
                    let msg = "agent.send_review requires a non-empty comments array";
                    if !req_id.is_empty() {
                        mods::set_shared(
                            "diff_review.last_result".into(),
                            json!({ "request_id": req_id, "ok": false, "target": target, "error": msg, "ts": now_ms }),
                        );
                    }
                    return self.fail(msg);
                };
                let is_zh = settings::get().language == settings::Language::ZhCn;
                let mut params = json!({
                    "target": target,
                    "comments": comments,
                    "steer": a.get("steer").and_then(Value::as_bool).unwrap_or(false),
                    "language": if is_zh { "zh-CN" } else { "en" },
                });
                if let Some(src) = Self::owned(a, "source").filter(|s| !s.is_empty()) {
                    params["source"] = json!(src);
                }
                if let Some(turn) = a.get("checkpoint_turn").and_then(Value::as_u64) {
                    params["checkpoint_turn"] = json!(turn);
                }
                if let Some(root) = Self::owned(a, "repo_root").filter(|s| !s.is_empty()) {
                    params["repo_root"] = json!(root);
                }
                if let Some(note) = Self::owned(a, "note").filter(|s| !s.is_empty()) {
                    params["note"] = json!(note);
                }

                let focus_after = a.get("focus").and_then(Value::as_bool).unwrap_or(false);
                let core = self.core.clone();
                let generation = self.core_generation;
                let target_for_ui = target.clone();
                cx.spawn_in(window, async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { core.call_timeout("agent.review", params, Duration::from_secs(20)) })
                        .await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        let ts = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or(0);
                        match res {
                            Ok(out) => {
                                if this.core_generation == generation {
                                    let returned_target = out.get("target").and_then(Value::as_str).unwrap_or_default();
                                    let resolved_target = if target_for_ui.contains('/') || returned_target.is_empty() {
                                        target_for_ui.clone()
                                    } else {
                                        returned_target.to_owned()
                                    };
                                    let target_kind = out.get("target_kind").and_then(Value::as_str).unwrap_or("agent").to_owned();
                                    let comment_count = out.get("comment_count").and_then(Value::as_u64).unwrap_or(0);
                                    let file_count = out.get("file_count").and_then(Value::as_u64).unwrap_or(0);
                                    let staged_path = out.get("staged_path").cloned().unwrap_or(Value::Null);
                                    mods::set_shared(
                                        "diff_review.last_result".into(),
                                        json!({
                                            "request_id": req_id,
                                            "ok": true,
                                            "target": resolved_target,
                                            "target_kind": target_kind,
                                            "comment_count": comment_count,
                                            "file_count": file_count,
                                            "staged_path": staged_path,
                                            "ts": ts,
                                        }),
                                    );
                                    let is_zh = settings::get().language == settings::Language::ZhCn;
                                    let title = if is_zh { "已发送文件行级消息" } else { "Line notes sent" };
                                    let body = if is_zh {
                                        format!("已将 {comment_count} 条行级消息（{file_count} 个文件）发送至 {resolved_target}，点击跳转查看。")
                                    } else {
                                        let nw = if comment_count == 1 { "note" } else { "notes" };
                                        let fw = if file_count == 1 { "file" } else { "files" };
                                        format!("Sent {comment_count} {nw} ({file_count} {fw}) to {resolved_target}. Click to focus.")
                                    };
                                    let notification = json!({
                                        "title": title,
                                        "body": body,
                                        "level": "success",
                                        "action": { "name": "agent.focus", "args": { "terminal": resolved_target } },
                                    });
                                    this.record_user_action(&resolved_target, cx);
                                    this.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx);
                                    if focus_after {
                                        this.dispatch("agent.focus", &json!({ "terminal": resolved_target }), false, window, cx);
                                    }
                                    this.sync(window, cx);
                                }
                            }
                            Err(e) => {
                                let err_msg = format!("{e:#}");
                                tracing::warn!("agent.send_review failed: {err_msg}");
                                mods::set_shared(
                                    "diff_review.last_result".into(),
                                    json!({
                                        "request_id": req_id,
                                        "ok": false,
                                        "target": target_for_ui,
                                        "error": err_msg,
                                        "ts": ts,
                                    }),
                                );
                                this.command_error("agent.send_review", &err_msg, window, cx);
                                cx.notify();
                            }
                        }
                    });
                })
                .detach();
                return;
            }
            "agent.next" | "agent.prev" => {
                let order = self.agent_order();
                if order.is_empty() {
                    return;
                }
                let current = self.shown_agent().map(|a| self.root_agent(&a));
                let n = order.len();
                let next = match current.and_then(|c| order.iter().position(|a| *a == c)) {
                    Some(i) if name == "agent.next" => (i + 1) % n,
                    Some(i) => (i + n - 1) % n,
                    None if name == "agent.next" => 0,
                    None => n - 1,
                };
                let addr = order[next].clone();
                self.focus_agent(&addr);
            }
            // ---- layout
            "layout.switch" => {
                self.switch_layout(Self::arg(a, "name"), window, cx);
                return;
            }
            "layout.clone" => {
                self.save();
                let name = Self::owned(a, "name").unwrap_or_else(|| self.layout_name.clone());
                let to = Self::owned(a, "as").unwrap_or_else(|| format!("{name}-copy"));
                if let Err(e) = clone_layout(&name, &to) {
                    return self.fail(format!("cannot clone layout: {e}"));
                }
                self.switch_layout(Some(&to), window, cx);
                return;
            }
            "mod.clone" => {
                let name = Self::arg(a, "name").unwrap_or_default();
                let to = Self::owned(a, "as").unwrap_or_else(|| format!("{name}-copy"));
                if let Err(e) = mods::clone_mod(name, &to) {
                    return self.fail(format!("cannot clone mod: {e}"));
                }
                self.folders = mods::scan().into_iter().map(|f| (f.id.clone(), f)).collect();
            }
            "layout.set" if shipped_layouts().contains(&self.layout_name.as_str()) => {
                let n = match serde_json::from_value::<Node>(a.get("layout").cloned().unwrap_or_default()) {
                    Ok(n) => n,
                    Err(e) => return self.fail(format!("layout: {e}")),
                };
                if layout_sync::without_clicks(&self.chrome, &n) != self.chrome {
                    return self.fail("Only supported click/look fields can change on Herdr's own layouts: clone one for other changes");
                }
                let mut state = layout_sync::State::between(&self.file_chrome, &n);
                if n.look.theme == self.chrome.look.theme {
                    state.theme = self.picked_theme.clone();
                }
                self.chrome = self.file_chrome.clone();
                state.apply(&mut self.chrome);
                self.picked_theme = state.theme;
                self.apply_look(window, cx);
            }
            // A deliberate edit: the file becomes this tree, clicks start over.
            "layout.set" => match serde_json::from_value::<Node>(a.get("layout").cloned().unwrap_or_default()) {
                Ok(mut n) => {
                    fill_ids(&mut n, &mut self.model);
                    let text = layout_sync::text_of(&n);
                    if !write_atomic(&layout_path(&self.layout_name), &text) {
                        return self.fail(format!("cannot write layouts/{}.json", self.layout_name));
                    }
                    self.written_layout = text;
                    self.layout_file_ok = true;
                    self.file_chrome = n.clone();
                    self.chrome = n;
                    self.picked_theme = None;
                    self.write_state(&layout_sync::State::default());
                    self.apply_look(window, cx);
                }
                Err(e) => return self.fail(format!("layout: {e}")),
            },
            "layout.toggle" | "layout.show" | "layout.hide" => {
                let id = Self::arg(a, "id").unwrap_or_default();
                let Some(n) = self.chrome.find_mut(id) else { return self.fail(format!("no node {id:?} in the shown layout")) };
                n.hidden = match name {
                    "layout.toggle" => !n.hidden,
                    "layout.show" => false,
                    _ => true,
                };
                if id == "sidebar" && !n.hidden {
                    if matches!(n.size, Some(Span::Px { px }) if px < 160.0) {
                        n.size = Some(Span::Px { px: 268.0 });
                    }
                }
                if id == "panel" {
                    self.side_panel_auto_hidden = false;
                }
            }
            "layout.resize" => {
                let id = Self::arg(a, "id").unwrap_or_default();
                let Some(n) = self.find_node_mut(id) else { return self.fail(format!("no node {id:?}")) };
                if let Some(px) = a.get("px").and_then(Value::as_f64) {
                    n.size = Some(Span::Px { px: px as f32 });
                } else if let Some(w) = a.get("weight").and_then(Value::as_f64) {
                    n.size = Some(Span::Weight { weight: w as f32 });
                }
            }
            "layout.reset" => {
                let name = Self::owned(a, "name").unwrap_or_else(|| self.layout_name.clone());
                let Some((_, text)) = LAYOUTS.iter().find(|(n, _)| *n == name) else {
                    return self.fail(format!("{name:?} isn't a layout Herdr ships"));
                };
                // Theirs is kept under a name nothing else has (never over an older one).
                if layout_path(&name).exists() {
                    if let Err(e) = std::fs::rename(layout_path(&name), aside(&layout_path(&name), "old")) {
                        return self.fail(format!("cannot set layouts/{name}.json aside: {e}"));
                    }
                }
                if !write_atomic(&layout_path(&name), text) {
                    return self.fail(format!("cannot write layouts/{name}.json"));
                }
                let _ = std::fs::remove_file(state_path(&name));
                if name == self.layout_name {
                    self.load_layout(&name);
                    self.apply_look(window, cx);
                }
            }
            "layout.select" => {
                let (s, ch) = (Self::arg(a, "stack").unwrap_or_default(), Self::arg(a, "child").unwrap_or_default());
                if !self.chrome.select(s, ch) {
                    return self.fail(format!("no stack {s:?} with a child {ch:?}"));
                }
                if s == "panel-body" && ch != "side-chat" {
                    self.side_panel_auto_hidden = false;
                }
            }
            "files.open" => {
                let raw_path = Self::arg(a, "path").unwrap_or_default();
                if raw_path.trim().is_empty() {
                    return self.fail("files.open: path is required");
                }
                let line = a.get("line").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0);
                let end_line = a.get("end_line").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0);
                let on = Self::arg(a, "on").filter(|s| !s.is_empty());
                let cwd = Self::arg(a, "cwd").filter(|s| !s.is_empty());
                self.open_file_in_panel(raw_path, line, end_line, on, cwd, window, cx);
                return;
            }
            "files.open_external" => {
                let raw_path = Self::arg(a, "path").unwrap_or_default();
                if raw_path.trim().is_empty() {
                    return self.fail("files.open_external: path is required");
                }
                let on = Self::arg(a, "on").filter(|s| !s.is_empty());
                let cwd = Self::arg(a, "cwd").filter(|s| !s.is_empty());
                match self.resolve_local_file_path(raw_path, on, cwd) {
                    Ok(path) if path.exists() => {
                        crate::links::open(&crate::links::Target::File(path));
                    }
                    Ok(path) => {
                        return self.fail(format!("files.open_external: path not found: {}", path.display()));
                    }
                    Err(msg) => {
                        return self.fail(format!("files.open_external: {msg}"));
                    }
                }
                return;
            }
            "space.open_vscode" => {
                let id = Self::arg(a, "id").filter(|s| !s.trim().is_empty());
                let target = Self::arg(a, "target").filter(|s| !s.trim().is_empty());
                let turn = a
                    .get("turn")
                    .and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse::<u64>().ok()));
                self.cmd_space_open_vscode(id, target, turn);
                return;
            }
            "files.open_vscode" => {
                let raw_path = Self::arg(a, "path").unwrap_or_default();
                let line = a
                    .get("line")
                    .and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse::<u64>().ok()))
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n > 0);
                let column = a
                    .get("column")
                    .and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse::<u64>().ok()))
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n > 0);
                let dir = a.get("dir").and_then(Value::as_bool);
                let on = Self::arg(a, "on").filter(|s| !s.is_empty());
                let cwd = Self::arg(a, "cwd").filter(|s| !s.is_empty());
                self.cmd_files_open_vscode(raw_path, line, column, dir, on, cwd);
                return;
            }
            "files.reveal" => {
                let raw_path = Self::arg(a, "path").unwrap_or_default();
                if raw_path.trim().is_empty() {
                    return self.fail("files.reveal: path is required");
                }
                let on = Self::arg(a, "on").filter(|s| !s.is_empty());
                let cwd = Self::arg(a, "cwd").filter(|s| !s.is_empty());
                match self.resolve_local_file_path(raw_path, on, cwd) {
                    Ok(path) if path.exists() => {
                        crate::links::reveal(&path);
                    }
                    Ok(path) => {
                        if let Some(parent) = path.parent().filter(|p| p.exists()) {
                            crate::links::reveal(parent);
                        } else {
                            return self.fail(format!("files.reveal: path not found: {}", path.display()));
                        }
                    }
                    Err(msg) => {
                        return self.fail(format!("files.reveal: {msg}"));
                    }
                }
                return;
            }
            "files.new_file" | "files.new_folder" => {
                let kind = if name == "files.new_folder" { "folder" } else { "file" };
                let parent = Self::arg(a, "parent").map(str::trim);
                let item_name = Self::arg(a, "name").map(str::trim).filter(|s| !s.is_empty());
                let on = Self::arg(a, "on").filter(|s| !s.is_empty());
                let cwd = Self::arg(a, "cwd").filter(|s| !s.is_empty());
                self.request_create_in_files_panel(kind, parent, item_name, on, cwd, window, cx);
                return;
            }
            "files.rename" => {
                let target_path = Self::arg(a, "path").map(str::trim).filter(|s| !s.is_empty());
                let new_name = Self::arg(a, "name").map(str::trim).filter(|s| !s.is_empty());
                let on = Self::arg(a, "on").filter(|s| !s.is_empty());
                let cwd = Self::arg(a, "cwd").filter(|s| !s.is_empty());
                self.request_rename_in_files_panel(target_path, new_name, on, cwd, window, cx);
                return;
            }
            "files.delete" => {
                let target_path = Self::arg(a, "path").map(str::trim).unwrap_or_default();
                if target_path.is_empty() {
                    return self.fail("files.delete: path is required");
                }
                let is_dir = a.get("dir").and_then(Value::as_bool).unwrap_or(false);
                let confirmed = a.get("confirmed").and_then(Value::as_bool).unwrap_or(false);
                let on = Self::arg(a, "on").filter(|s| !s.is_empty());
                let cwd = Self::arg(a, "cwd").filter(|s| !s.is_empty());
                self.request_delete_in_files_panel(target_path, is_dir, confirmed, on, cwd, window, cx);
                return;
            }
            "mod.open" => {
                let name = Self::arg(a, "name").unwrap_or_default();
                let Some(f) = self.folders.get(name) else { return self.fail(format!("no mod folder {name:?}")) };
                let mut spec = mod_overlay(&f.dir);
                spec["mod"] = json!(name);
                // One popup per mod: running mod.open again toggles it, like app.settings.
                let id = format!("mod-{name}");
                if self.overlays.iter().any(|o| o.id == id) {
                    self.close_overlay(&id, window, cx);
                } else {
                    self.open_overlay(id, spec, window, cx);
                }
            }
            "prompt.polish" => {
                let explicit_addr = Self::owned(a, "terminal").filter(|s| !s.is_empty());
                if explicit_addr.is_none() {
                    for o in self.overlays.iter().rev() {
                        if overlay_claims_polish(o.kind, o.focus.contains_focused(window, cx))
                            && let Some(copy) = self.copies.get(&o.slot)
                            && matches!(copy.inst.name.as_str(), "flash-note" | "prompt" | "peek")
                        {
                            mods::send_command_to(copy.id, "polish");
                            return;
                        }
                    }
                }
                let active_addr = explicit_addr
                    .or_else(|| {
                        self.terms
                            .values()
                            .find(|t| t.view.read(cx).owns_keyboard_focus(window, cx))
                            .map(|t| t.address.clone())
                    })
                    .or_else(|| {
                        self.focused_pane
                            .as_deref()
                            .and_then(|p| self.model.any_address_of(p))
                    })
                    .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
                    .or_else(|| self.focused_terminal(window, cx).map(|t| t.address.clone()));
                if let Some(addr) = active_addr {
                    if self.use_chat_composer(&addr, window, cx) {
                        if let Some(copy) = self.copies.values().find(|c| {
                            c.inst.name == "peek"
                                && c.inst.props.get("terminal").and_then(Value::as_str) == Some(addr.as_str())
                        }) {
                            mods::send_command_to(copy.id, "polish");
                            return;
                        }
                        if mods::send_command("peek", "polish") {
                            return;
                        }
                    }
                    if self.live.contains_key(&addr) {
                        self.polish_cli_terminal_in_place(addr, window, cx);
                        return;
                    }
                }
                if !mods::send_command("peek", "polish") {
                    return self.fail("no active agent or terminal to polish prompt for");
                }
                return;
            }
            "prompt.polish_undo" => {
                let explicit_addr = Self::owned(a, "terminal").filter(|s| !s.is_empty());
                if explicit_addr.is_none() {
                    for o in self.overlays.iter().rev() {
                        if overlay_claims_polish(o.kind, o.focus.contains_focused(window, cx))
                            && let Some(copy) = self.copies.get(&o.slot)
                            && matches!(copy.inst.name.as_str(), "flash-note" | "prompt" | "peek")
                        {
                            mods::send_command_to(copy.id, "polish_undo");
                            return;
                        }
                    }
                }
                let active_addr = explicit_addr
                    .or_else(|| {
                        self.terms
                            .values()
                            .find(|t| t.view.read(cx).owns_keyboard_focus(window, cx))
                            .map(|t| t.address.clone())
                    })
                    .or_else(|| {
                        self.focused_pane
                            .as_deref()
                            .and_then(|p| self.model.any_address_of(p))
                    })
                    .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
                    .or_else(|| self.focused_terminal(window, cx).map(|t| t.address.clone()));
                if let Some(addr) = active_addr {
                    if self.use_chat_composer(&addr, window, cx) {
                        if let Some(copy) = self.copies.values().find(|c| {
                            c.inst.name == "peek"
                                && c.inst.props.get("terminal").and_then(Value::as_str) == Some(addr.as_str())
                        }) {
                            mods::send_command_to(copy.id, "polish_undo");
                            return;
                        }
                        if mods::send_command("peek", "polish_undo") {
                            return;
                        }
                    }
                    if self.live.contains_key(&addr) {
                        self.undo_cli_polish_in_place(addr, window, cx);
                        return;
                    }
                }
                if !mods::send_command("peek", "polish_undo") {
                    return self.fail("no active agent or terminal to undo prompt polish for");
                }
                return;
            }
            "prompt.polish_cancel" => {
                self.cancel_polish(window, cx);
                return;
            }
            "prompt.predict" => {
                let explicit_addr = Self::owned(a, "terminal").filter(|s| !s.is_empty());
                let bypass_cache = a.get("bypass_cache").and_then(Value::as_bool).unwrap_or(false);
                if explicit_addr.is_none() {
                    if let Some(sess) = self.predict_session.as_ref() {
                        let addr = sess.addr.clone();
                        self.predict_cli_terminal(addr, true, window, cx);
                        return;
                    }
                    for o in self.overlays.iter().rev() {
                        if overlay_claims_polish(o.kind, o.focus.contains_focused(window, cx))
                            && let Some(copy) = self.copies.get(&o.slot)
                            && copy.inst.name == "peek"
                        {
                            mods::send_command_to(
                                copy.id,
                                if bypass_cache { "predict_fresh" } else { "predict" },
                            );
                            return;
                        }
                    }
                }
                let active_addr = explicit_addr
                    .or_else(|| {
                        self.terms
                            .values()
                            .find(|t| t.view.read(cx).owns_keyboard_focus(window, cx))
                            .map(|t| t.address.clone())
                    })
                    .or_else(|| {
                        self.focused_pane
                            .as_deref()
                            .and_then(|p| self.model.any_address_of(p))
                    })
                    .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)))
                    .or_else(|| self.focused_terminal(window, cx).map(|t| t.address.clone()));
                if let Some(addr) = active_addr {
                    if self.use_chat_composer(&addr, window, cx) {
                        let cmd = if bypass_cache { "predict_fresh" } else { "predict" };
                        if let Some(copy) = self.copies.values().find(|c| {
                            c.inst.name == "peek"
                                && c.inst.props.get("terminal").and_then(Value::as_str) == Some(addr.as_str())
                        }) {
                            mods::send_command_to(copy.id, cmd);
                            return;
                        }
                        if mods::send_command("peek", cmd) {
                            return;
                        }
                    }
                    if self.live.contains_key(&addr) {
                        self.predict_cli_terminal(addr, bypass_cache, window, cx);
                        return;
                    }
                }
                let cmd = if bypass_cache { "predict_fresh" } else { "predict" };
                if !mods::send_command("peek", cmd) {
                    return self.fail("no active agent or terminal to predict prompt for");
                }
                return;
            }
            "prompt.predict_select" => {
                if let Some(idx) = a.get("index").and_then(Value::as_u64) {
                    self.select_cli_prediction(idx as usize, cx);
                }
                return;
            }
            "prompt.predict_apply" => {
                let idx = a.get("index").and_then(Value::as_u64).map(|n| n as usize);
                self.apply_cli_prediction(idx, window, cx);
                return;
            }
            "prompt.predict_cancel" => {
                if self.predict_session.is_some() {
                    self.cancel_predict(window, cx);
                } else {
                    let _ = mods::send_command("peek", "predict_cancel");
                }
                return;
            }
            "overlay.close" => {
                let id = Self::owned(a, "id").or_else(|| self.overlays.iter().rev().find(|o| o.kind.modal_keys()).map(|o| o.id.clone()));
                if let Some(id) = id {
                    self.close_overlay(&id, window, cx);
                }
                return;
            }
            // ---- the app
            "app.welcome" => {
                self.open_welcome(window, cx);
                return;
            }
            "app.palette" => {
                // Once: a second press closes the palette instead of stacking another.
                if self.overlays.iter().any(|o| o.id == "palette") {
                    self.close_overlay("palette", window, cx);
                } else {
                    let spec = json!({ "mod": "frame-palette", "kind": "popup", "at": "top", "offset": 60, "width": 620, "height": 0.85 });
                    self.open_overlay("palette".into(), spec, window, cx);
                }
                return;
            }
            "app.settings" => {
                // Once: a second press doesn't stack another; asking for a section opens it there.
                let section = Self::owned(a, "section");
                let open = self.overlays.iter().any(|o| o.id == "settings");
                if open && section.is_some() {
                    self.close_overlay("settings", window, cx);
                }
                if !open || section.is_some() {
                    let spec = json!({ "mod": "frame-settings", "kind": "dialog", "width": 920, "props": { "section": section } });
                    self.open_overlay("settings".into(), spec, window, cx);
                }
                return;
            }
            "app.help" => {
                if self.overlays.iter().any(|o| o.id == "help") {
                    self.close_overlay("help", window, cx);
                } else {
                    let spec = json!({ "mod": "help", "kind": "dialog", "width": 640, "height": 520 });
                    self.open_overlay("help".into(), spec, window, cx);
                }
                return;
            }
            "app.reset" => self.reset(window, cx),
            "app.reload_mods" => {
                self.folders = mods::scan().into_iter().map(|f| (f.id.clone(), f)).collect();
                self.reload_config(window, cx);
                self.apply_look(window, cx);
                self.restart_mods(window, cx);
                return;
            }
            "app.restart" => {
                let deadline = std::time::Instant::now() + Duration::from_millis(250);
                self.drain_documents(window, cx);
                self.close_mods_now(deadline, window, cx);
                crate::place::save(window, cx);
                mods::finish_shared();
                if crate::update::relaunch_current() {
                    crate::control::cleanup();
                    cx.quit();
                } else {
                    self.fail("cannot relaunch herdr2 executable");
                }
                return;
            }
            "app.check_updates" => {
                crate::update::check_now();
                self.update_ready = Self::update_label();
                self.update_status = crate::update::status().to_string();
                self.refresh_mods(cx);
                cx.notify();
                return;
            }
            "app.apply_ui_update" => {
                if crate::ui_update::has_staged(&mods::app_dir()) {
                    self.apply_ui_bundle_live(window, cx);
                } else {
                    crate::update::start_ui_update();
                    self.update_ready = Self::update_label();
                    self.update_status = crate::update::status().to_string();
                    self.refresh_mods(cx);
                    cx.notify();
                }
                return;
            }
            "app.update" => {
                crate::update::start_update();
                self.update_ready = Self::update_label();
                self.update_status = crate::update::status().to_string();
                self.refresh_mods(cx);
                cx.notify();
                return;
            }
            "app.update_core" => {
                crate::update::update_core();
                self.update_ready = Self::update_label();
                self.update_status = crate::update::status().to_string();
                self.refresh_mods(cx);
                cx.notify();
                return;
            }
            "app.theme" => {
                let name = Self::arg(a, "name").unwrap_or_default().to_owned();
                if !settings::theme_exists(&name) {
                    return self.fail(format!("no theme {name:?}"));
                }
                // A layout is a look: the theme goes on the shown layout's root,
                // as its light or its dark half (the other half stays).
                let current = crate::layout::ThemeChoice::Pair {
                    light: settings::get().theme_light.clone(),
                    dark: settings::get().theme_dark.clone(),
                };
                self.chrome.look.theme = Some(with_theme(Some(current), name));
                self.picked_theme = self.chrome.look.theme.clone();
                self.save();
                self.apply_look(window, cx);
            }
            "app.language" => {
                let raw = Self::arg(a, "language").unwrap_or_default();
                let Some(lang) = settings::Language::parse_arg(raw) else {
                    return self.fail(format!("app.language language is \"en\" or \"zh-CN\", not {raw:?}"));
                };
                self.write_person(|p| p.language = lang, window, cx);
            }
            "app.shell" => {
                let raw = Self::arg(a, "shell").unwrap_or_default().trim();
                let next = if raw.is_empty() || raw.eq_ignore_ascii_case("auto") || (cfg!(windows) && raw.eq_ignore_ascii_case("wsl")) {
                    None
                } else {
                    Some(raw.to_owned())
                };
                self.write_person(|p| p.shell = next, window, cx);
            }
            "app.editor" => {
                let raw = Self::arg(a, "editor").unwrap_or_default().trim();
                let next = if raw.is_empty() || raw.eq_ignore_ascii_case("code") || raw.eq_ignore_ascii_case("auto") {
                    None
                } else {
                    Some(raw.to_owned())
                };
                self.write_person(|p| p.editor = next, window, cx);
            }
            "app.zoom_in" | "app.zoom_out" | "app.zoom_reset" => {
                let zoom = settings::next_zoom(match name {
                    "app.zoom_in" => 1,
                    "app.zoom_out" => -1,
                    _ => 0,
                });
                self.write_person(|p| p.zoom = zoom, window, cx);
            }
            "app.quit" => cx.quit(),
            "window.close" | "window.minimize" | "window.maximize" => return self.window_command(name, window, cx),
            // Hiding apps is macOS's (bound natively there).
            "app.hide" | "app.hide_others" | "app.show_all" => return,
            other => {
                tracing::warn!("command {other:?} is listed but not handled");
                return;
            }
        }
        let marks_viewed = matches!(
            name,
            "space.select"
                | "space.next"
                | "space.prev"
                | "tab.select"
                | "tab.next"
                | "tab.prev"
                | "pane.focus"
                | "pane.go"
                | "agent.focus"
                | "agent.next"
                | "agent.prev"
                | "terminal.peek"
        );
        if marks_viewed {
            self.sync(window, cx);
        } else {
            self.sync_without_marking_seen(window, cx);
        }
    }

    fn find_node_mut(&mut self, id: &str) -> Option<&mut Node> {
        if self.chrome.find(id).is_some() {
            return self.chrome.find_mut(id);
        }
        self.model.spaces.iter_mut().flat_map(|p| p.tabs.iter_mut()).find_map(|c| c.root.find_mut(id))
    }

    /// The nearest visible pane, also considering focusable mods for `pane.go`.
    fn neighbor(&self, from: &str, dir: &str, use_history: bool) -> Option<String> {
        let bounds = self.bounds.borrow();
        let cur = *bounds.get(from)?;
        let mut candidates: Vec<String> = self.model.active_tab().into_iter()
            .flat_map(|c| c.shown().visible_blocks().into_iter().filter(|n| n.is_pane()).map(|n| n.id.clone()))
            .collect();
        if use_history {
            candidates.extend(self.chrome.visible_blocks().into_iter().filter(|n| self.focusable(&n.id)).map(|n| n.id.clone()));
        }
        let candidates = candidates.into_iter().filter(|id| id != from).filter_map(|id| Some((id.clone(), *bounds.get(&id)?)));
        nearest(cur, dir, candidates, if use_history { &self.pane_history } else { &[] })
    }

    /// `pane.go`: the nearest pane or focusable mod.
    fn go(&mut self, dir: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.focused_block.clone().or_else(|| self.model.focused_pane()) else { return };
        let to = self.model.active_tab().filter(|tab| tab.zoomed.as_deref() == Some(from.as_str()))
            .and_then(|tab| self.unzoomed_neighbor(tab, &from, dir))
            .or_else(|| self.neighbor(&from, dir, true));
        let Some(to) = to else { return };
        if self.focusable(&to) {
            return self.focus_block(&to, window, cx);
        }
        self.focused_block = None;
        self.model.focus_pane(&to);
        self.focused_pane = None;
        self.sync(window, cx);
    }

    /// Until the mod takes the keyboard, the window holds the keys.
    fn focus_block(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.tab_of(id).is_some() {
            self.model.focus_pane(id);
            self.focused_pane = None;
        }
        self.focused_block = Some(id.to_owned());
        self.sync(window, cx);
        if !self.overlays.iter().any(|o| o.kind.modal_keys()) {
            self.focus.focus(window, cx);
            self.hand_keyboard();
        }
    }

    /// Its copy gets `focus` from `nextCommand()`.
    fn hand_keyboard(&self) {
        if let Some(copy) = self.focused_block.as_ref().and_then(|b| self.copies.get(b)) {
            mods::send_command_to(copy.id, "focus");
        }
    }

    /// A mod block on screen: in the layout, or a mod pane of the shown tab.
    fn mod_block_shown(&self, id: &str) -> bool {
        self.copies.contains_key(id)
            && (self.chrome.visible_blocks().iter().any(|n| n.id == id && matches!(n.content(), Some(Content::Mod { .. })))
                || self.model.active_tab().is_some_and(|t| t.shown().visible_blocks().iter().any(|n| n.id == id)))
    }

    /// Its mod.json says `"focusable": true` (`go` asks only of visible blocks).
    fn focusable(&self, id: &str) -> bool {
        self.copies.get(id).and_then(|c| self.folders.get(&c.inst.name)).is_some_and(|f| f.hint.focusable)
    }

    fn swap_pane(&mut self, from: &str, explicit: bool, dir: &str) -> Result<(), String> {
        let neighbor = self.neighbor(from, dir, false);
        swap_with_neighbor(&mut self.model, from, explicit, neighbor)
    }

    // ---- overlays ----------------------------------------------------------

    fn confirm(&mut self, title: &str, detail: &str, command: &str, args: Value, window: &mut Window, cx: &mut Context<Self>) {
        let spec = json!({ "mod": "confirm", "kind": "dialog", "width": 380,
            "props": { "title": title, "detail": detail, "command": { "name": command, "args": args } } });
        self.open_overlay(mods::new_overlay_id(), spec, window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn open_menu(&mut self, tab: &str, target: Value, at: Option<Point<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = at {
            self.pointer = p;
        }
        let requested = self.chrome.terminal_menu.as_deref().unwrap_or("menu");
        let name = if self.folders.contains_key(requested) {
            requested
        } else {
            tracing::warn!(mod_name = requested, "terminal menu mod not found; using menu");
            "menu"
        };
        let defaults = self.folders.get(name).map(|f| mod_overlay(&f.dir)).unwrap_or_else(|| json!({}));
        let spec = terminal_menu_spec(name, &defaults, tab, target);
        self.open_overlay(mods::new_overlay_id(), spec, window, cx);
    }

    /// The layout's notification mod (`"toast"` on the root), else the shipped `toast`.
    fn toast_mod(&self) -> &str {
        let requested = self.chrome.toast.as_deref().unwrap_or("toast");
        if self.folders.contains_key(requested) {
            requested
        } else {
            tracing::warn!(mod_name = requested, "toast mod not found; using toast");
            "toast"
        }
    }

    fn open_overlay(&mut self, id: String, spec: Value, window: &mut Window, cx: &mut Context<Self>) {
        let kind = match spec.get("kind").and_then(Value::as_str) {
            Some("popup") => OverlayKind::Popup,
            Some("toast") => OverlayKind::Toast,
            Some("float") => OverlayKind::Float,
            Some("window") => OverlayKind::Window,
            _ => OverlayKind::Dialog,
        };
        let key = spec.get("key").and_then(Value::as_str).filter(|k| !k.is_empty() && kind == OverlayKind::Window).map(str::to_owned);
        // One window per name: opening it again replaces it, in its place.
        let mut place = key.as_deref().and_then(movable::place_of);
        if let Some(k) = &key
            && let Some(old) = self.overlays.iter().find(|o| o.key.as_ref() == Some(k)).map(|o| (o.id.clone(), o.place))
        {
            place = old.1.or(place);
            self.remove_overlay(&old.0, window, cx);
        }
        let layout = spec.get("layout").filter(|_| kind != OverlayKind::Toast).and_then(|l| match serde_json::from_value::<Node>(l.clone()) {
            Ok(n) => Some(overlay_layout(n, &id)),
            Err(e) => {
                tracing::warn!("overlay layout: {e}");
                None
            }
        });
        let (name, mut props) = if kind == OverlayKind::Toast {
            (self.toast_mod().to_owned(), spec.get("notification").cloned().unwrap_or(Value::Null))
        } else {
            (spec.get("mod").and_then(Value::as_str).unwrap_or_default().to_owned(), spec.get("props").cloned().unwrap_or(json!({})))
        };
        if !props.is_object() {
            props = json!({});
        }
        props["overlay"] = json!(id);
        if name == "pair" {
            let main_target = props
                .get("main")
                .or_else(|| props.get("terminal"))
                .or_else(|| props.get("source"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| self.model.focused_pane().and_then(|p| self.model.any_address_of(&p)));
            if let Some(ref main_addr) = main_target
                && self.pending_pair_unbind.contains_key(main_addr)
            {
                props["awaitUnbind"] = json!(true);
            }
        }
        if cfg!(windows) && name == "new-menu" {
            let _ = installed_windows_shells_cached(true);
            mods::publish_window(self.window_json(window));
        }
        let num = |k: &str, d: f32| spec.get(k).and_then(Value::as_f64).map_or(d, |v| v as f32);
        let resizable = kind == OverlayKind::Window && spec.get("resizable").and_then(Value::as_bool).unwrap_or(false);
        let min_size = size(num("min_width", 320.0), num("min_height", 240.0));
        let mut size = match kind {
            OverlayKind::Toast => size(num("width", 340.0), num("height", 72.0)),
            // No size: as big as its content (0 = unset).
            OverlayKind::Window => size(num("width", 0.0), num("height", 0.0)),
            // No height: as tall as the content, up to most of the window.
            _ => size(num("width", 420.0), num("height", 0.85)),
        };
        if resizable
            && let Some(saved) = key.as_deref().and_then(movable::size_of)
        {
            size = gpui::size(saved.width.max(min_size.width), saved.height.max(min_size.height));
        }
        let at = match spec.get("at") {
            Some(v) if v.get("x").is_some() => point(px(num_in(v, "x")), px(num_in(v, "y"))),
            _ => self.pointer,
        };
        let top = (spec.get("at").and_then(Value::as_str) == Some("top")).then(|| num("offset", 0.0));
        let bottom = (spec.get("at").and_then(Value::as_str) == Some("bottom")).then(|| num("offset", 20.0));
        let fit = !resizable
            && layout.is_none()
            && (matches!(kind, OverlayKind::Popup | OverlayKind::Float)
                || (matches!(kind, OverlayKind::Dialog | OverlayKind::Window) && spec.get("height").is_none()));
        if kind == OverlayKind::Window && place.is_none() && spec.get("at").is_some_and(|v| v.get("x").is_some()) {
            place = Some(at);
        }
        let timeout = props.get("timeout").and_then(Value::as_f64).unwrap_or(match props.get("level").and_then(Value::as_str) {
            Some("error" | "warning") => 8000.0,
            _ => 5000.0,
        });
        let slot = format!("overlay:{id}");
        // The frame takes the keyboard first, so a mod that focuses itself while loading wins.
        let focus = cx.focus_handle();
        if kind.modal_keys() {
            focus.focus(window, cx);
        }
        if layout.is_none() {
            let copy = self.load(Instance { name, props }, window, cx);
            // Popups (menus) are as tall as what's in them; `height` is the most.
            if fit
                && let Some(root) = &copy.root
            {
                root.update(cx, |r, cx| r.set_fit_content(true, cx));
            }
            self.copies.insert(slot.clone(), copy);
        }
        let first_term = layout.as_ref().and_then(|l| l.visible_blocks().into_iter().find(|n| matches!(n.content(), Some(Content::Terminal { .. }))).map(|n| n.id.clone()));
        let has_layout = layout.is_some();
        self.overlays.push(Overlay {
            id,
            kind,
            slot,
            at,
            size,
            expires: (kind == OverlayKind::Toast).then(|| Instant::now() + Duration::from_millis(timeout as u64)),
            focus,
            layout,
            top,
            bottom,
            fit,
            modal: spec.get("modal").and_then(Value::as_bool).unwrap_or(false),
            bare: spec.get("frame").and_then(Value::as_str) == Some("none"),
            place,
            key: key.clone(),
            resizable,
            min_size,
            frame: spec.get("mod").and_then(Value::as_str).is_some_and(|m| m.starts_with("frame-")),
        });
        if let Some(k) = &key {
            if spec.get("keep").and_then(Value::as_bool) == Some(true) {
                movable::keep(&self.layout_name, k, &spec);
            } else {
                movable::forget(&self.layout_name, k);
            }
        }
        if has_layout {
            self.sync(window, cx);
            if kind.modal_keys()
                && let Some(t) = first_term.and_then(|b| self.terms.get(&b))
            {
                t.focus.focus(window, cx);
            }
        } else {
            self.publish_shown_copies();
        }
        cx.notify();
    }

    fn open_side_chat_panel(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.side_panel_auto_hidden = false;
        let parent_addr = self
            .live
            .get(address)
            .or_else(|| self.ended_acp.get(address))
            .and_then(|r| r.pointer("/lineage/parent").or_else(|| r.get("parent")))
            .and_then(Value::as_str)
            .map(|p| Self::resolve_peer_addr(p, address))
            .filter(|p| !p.is_empty());
        if let Some(ref p_addr) = parent_addr
            && p_addr != address
            && !self.is_side_chat(p_addr)
            && self.focused_main_terminal().as_deref() != Some(p_addr.as_str())
            && (self.live.contains_key(p_addr) || self.ended_acp.contains_key(p_addr))
        {
            self.dispatch("agent.focus", &json!({ "terminal": p_addr }), false, window, cx);
        }
        self.acknowledge_seen(&[address.to_owned()], cx);
        mods::set_shared("side-chat.active".to_string(), json!(address));
        let has_side_block = self.chrome.find("side-chat").is_some();
        if has_side_block {
            self.dispatch("layout.select", &json!({ "stack": "panel-body", "child": "side-chat" }), false, window, cx);
            self.dispatch("layout.show", &json!({ "id": "panel" }), false, window, cx);
            if self.side_chat_terminal_mode().as_deref() == Some(address)
                && let Some(t) = self.terms.get("side-chat#term")
            {
                t.focus.focus(window, cx);
            }
            self.refresh_snapshot_mods(cx);
            self.publish(cx);
        } else {
            let parent = parent_addr.unwrap_or_default();
            self.open_side_chat_window(address, &parent, window, cx);
        }
    }

    fn open_side_chat_window(&mut self, address: &str, parent: &str, window: &mut Window, cx: &mut Context<Self>) {
        let is_acp = is_acp_addr(address)
            || self.live.get(address).and_then(|r| r.get("acp")).and_then(Value::as_bool) == Some(true);
        let ov_id = format!("side-chat:{address}");
        if is_acp {
            self.open_overlay(
                ov_id,
                json!({
                    "kind": "window",
                    "key": "side-chat",
                    "resizable": true,
                    "width": 520,
                    "height": 640,
                    "min_width": 360,
                    "min_height": 340,
                    "mod": "peek",
                    "props": { "terminal": address, "acp": true, "floating": true, "parent": parent }
                }),
                window,
                cx,
            );
        } else {
            self.open_overlay(
                ov_id,
                json!({
                    "kind": "window",
                    "key": "side-chat",
                    "resizable": true,
                    "width": 620,
                    "height": 520,
                    "min_width": 380,
                    "min_height": 320,
                    "layout": {
                        "type": "column",
                        "children": [
                            { "type": "block", "size": { "px": 36 }, "content": { "mod": "peek", "props": { "terminal": address, "floating": true, "parent": parent } } },
                            { "type": "block", "content": { "terminal": address } }
                        ]
                    }
                }),
                window,
                cx,
            );
        }
        self.publish(cx);
    }

    fn peek_terminal(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay("terminal-peek", window, cx);
        let is_acp = is_acp_addr(address)
            || self.live.get(address).and_then(|r| r.get("acp")).and_then(Value::as_bool) == Some(true);
        if self.is_side_chat(address) {
            if self.evict_side_chat_from_tabs(address, cx) {
                self.sync(window, cx);
                self.flush_documents(false, window, cx);
            }
            self.open_side_chat_panel(address, window, cx);
            return;
        }
        if is_acp {
            if self.focus_mounted_acp(address, window, cx) {
                return;
            }
            self.peeked_agent = Some(address.to_owned());
            self.acknowledge_seen(&[address.to_owned()], cx);
            self.open_overlay("terminal-peek".into(), json!({
                "kind": "dialog",
                "frame": "none",
                "width": 0.8,
                "height": 0.85,
                "mod": "peek",
                "props": { "terminal": address, "acp": true }
            }), window, cx);
            self.publish(cx);
            return;
        }
        self.acknowledge_seen(&[address.to_owned()], cx);
        self.open_overlay("terminal-peek".into(), json!({
            "kind": "dialog",
            "width": 0.8,
            "height": 0.8,
            "layout": {
                "type": "column",
                "children": [
                    { "type": "block", "size": { "px": 34 }, "content": { "mod": "peek", "props": { "terminal": address } } },
                    { "type": "block", "content": { "terminal": address } }
                ]
            }
        }), window, cx);
    }

    /// Which copies are on screen, for `<mod>.<command>` (`mods::send_command`).
    fn publish_shown_copies(&self) {
        let (_, shown) = self.visible();
        mods::set_shown_copies(shown.iter().filter_map(|(s, i)| self.copies.get(s).filter(|c| c.inst == *i)).map(|c| c.id).collect());
    }

    /// Closes an overlay; a kept window stays closed on the next start too.
    fn close_overlay(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if id == "core-update-error" {
            self.core_update_error_dismissed = crate::update::core().error;
            cx.notify();
            return;
        }
        if let Some(k) = self.overlays.iter().find(|o| o.id == id).and_then(|o| o.key.clone()) {
            movable::forget(&self.layout_name, &k);
        }
        self.remove_overlay(id, window, cx);
    }

    fn remove_overlay(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if id == "terminal-peek" {
            self.peeked_agent = None;
        }
        if id == "settings" {
            mods::set_shared("settings.recording_shortcut".into(), Value::Bool(false));
        }
        if self.predict_session.as_ref().is_some_and(|s| s.overlay_id == id)
            && let Some(prev) = self.predict_session.take()
        {
            self.predict_inflight.remove(&prev.addr);
            Self::publish_predict_state(None);
        }
        if let Some(i) = self.overlays.iter().position(|o| o.id == id) {
            let o = self.overlays.remove(i);
            if self.win_drag.as_ref().is_some_and(|d| d.id == o.id) {
                self.win_drag = None;
            }
            self.bounds.borrow_mut().remove(&o.slot);
            self.remove_copy(&o.slot, window, cx);
            if o.layout.is_some() {
                self.sync(window, cx);
            } else {
                self.publish_shown_copies();
            }
            // The keyboard never ends up nowhere: back to a dialog still open,
            // else the pane, else the window (where the app's keys work). A
            // window in the background had none to give back (one that had it:
            // `restore_focus` runs on its own when its focus goes).
            if o.kind.modal_keys() {
                self.restore_focus(window, cx);
            }
            cx.notify();
        }
    }

    /// The escape hatch: set the files aside and go back to the default screen.
    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let layout = format!("layouts/{}.json", self.layout_name);
        for name in [layout.as_str(), "keys.json"] {
            if file(name).exists() {
                let _ = std::fs::rename(file(name), aside(&file(name), "reset"));
            }
        }
        let _ = std::fs::remove_file(state_path(&self.layout_name));
        tracing::warn!("escape hatch: {layout} and keys.json set aside as *.reset-<time>");
        self.watched.keys = None;
        install_layouts();
        self.drop_layout_copies(window, cx);
        self.load_layout("main");
        self.apply_look(window, cx);
        self.focused_pane = None;
        self.agent_focused = None;
        let ids: Vec<String> = self.overlays.iter().map(|o| o.id.clone()).collect();
        for id in ids {
            self.close_overlay(&id, window, cx);
        }
        self.show_layout_notes(window, cx);
        self.reload_config(window, cx);
    }

    fn handle(&mut self, req: Request, window: &mut Window, cx: &mut Context<Self>) {
        match req {
            Request::Run { name, args } => self.run(&name, args, window, cx),
            Request::OpenOverlay { id, spec } => self.open_overlay(id, spec, window, cx),
            Request::CloseOverlay { id } => self.close_overlay(&id, window, cx),
            Request::SetWindowTitle(title) => window.set_window_title(title.as_deref().unwrap_or("Herdr2")),
            Request::SetBadge(text) => crate::badge::set(text.as_deref()),
            Request::Refresh => {
                self.update_ready = Self::update_label();
                self.update_status = crate::update::status().to_string();
                self.refresh_mods(cx);
                cx.notify();
            }
            Request::ReloadMods => {
                self.folders = mods::scan().into_iter().map(|f| (f.id.clone(), f)).collect();
                self.reload_config(window, cx);
                self.apply_look(window, cx);
                self.restart_mods(window, cx);
            }
            Request::ApplyUiBundle => self.apply_ui_bundle_live(window, cx),
            Request::ApplyAppUpdate => self.apply_app_update_now(window, cx),
            Request::UpdateToast { title, body, level } => {
                let note = json!({
                    "title": title,
                    "body": body,
                    "level": level,
                    "timeout": if level == "error" { 8000 } else { 5000 },
                });
                self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": note }), window, cx);
                cx.notify();
            }
            Request::Control { cmd, reply } => {
                let _ = reply.send(self.control(cmd, window, cx));
            }
        }
    }

    fn control(&mut self, cmd: Value, window: &mut Window, cx: &mut Context<Self>) -> Value {
        if let Some(name) = cmd.get("do").and_then(Value::as_str) {
            let args = cmd.get("args").cloned().unwrap_or(Value::Null);
            return self.run_as(name, args, false, window, cx);
        }
        if cmd.get("commands").is_some() {
            return crate::commands::listing();
        }
        // Herdr was launched again: this window comes to the front instead.
        if cmd.get("raise").is_some() {
            cx.activate(true);
            window.activate_window();
            return json!({ "ok": true });
        }
        if cmd.get("ls").is_some() {
            return self.world();
        }
        if cmd.get("status").is_some() {
            let round = |v: f32| (v as f64 * 100.0).round() / 100.0;
            let errors: Vec<String> = ["settings", "keys", "layout", "programs"]
                .iter()
                .filter_map(|w| std::fs::read_to_string(file(&format!("{w}.error"))).ok())
                .chain(self.copies.values().filter_map(|c| Some(format!("mod {}: {}", c.inst.name, c.error.as_ref()?))))
                .chain(self.documents.iter().filter_map(|(m, s)| s.error.as_ref().map(|e| format!("layout {}: {e}", if m.is_empty() { "local" } else { m }))))
                .collect();
            return json!({
                "zoom": round(settings::zoom()),
                "font_size": round(settings::font_size()),
                "ui_font_size": round(settings::ui_font_size()),
                "space": self.model.active,
                "tab": self.model.active_tab().map(|c| c.id.clone()),
                "focused_pane": self.focused_pane,
                "layout": self.layout_name,
                "agent": self.shown_agent(),
                "floats": self.float_status(),
                "overlays": self.overlays.iter().map(|o| match &o.layout {
                    Some(_) => Some("layout".to_owned()),
                    None => self.copies.get(&o.slot).map(|c| c.inst.name.clone()),
                }).collect::<Vec<_>>(),
                "dev_defaults": mods::dev_defaults_dir().map(|p| p.display().to_string()),
                "ui_bundle": crate::ui_update::info(),
                "errors": errors,
            });
        }
        json!({ "error": "expected { do }, { ls }, { commands } or { status }" })
    }

    /// Spaces, their tabs and terminals, for `herdr-app ls`. Sub-agents are listed
    /// under the terminal that started them.
    fn world(&self) -> Value {
        let m = &self.model;
        let children = |addr: &str| -> Vec<String> {
            let mut out: Vec<String> = self
                .live
                .iter()
                .filter(|(a, r)| !self.closing_terminals.contains_key(*a) && !is_trashed_record(r) && r.get("parent").and_then(Value::as_str) == Some(addr))
                .map(|(a, _)| a.clone())
                .collect();
            out.sort();
            out
        };
        let terminal = |pane: &str, addr: &str| {
            let rec = self.live.get(addr);
            json!({
                "terminal": addr, "pane": pane, "status": m.status(addr),
                "app": m.agents.get(addr).and_then(|a| a.app.clone()),
                "program": self.program(addr),
                "name": rec.and_then(|r| r.get("name")).cloned(),
                "sub_agents": children(addr),
            })
        };
        let pane_addrs: HashSet<String> = m.spaces.iter().flat_map(|p| p.tabs.iter().flat_map(|c| c.root.panes().into_iter().filter_map(|n| n.any_terminal().map(str::to_owned)))).collect();
        let spaces: Vec<Value> = m
            .spaces
            .iter()
            .map(|p| {
                let active = p.active_tab().map(|c| c.id.clone());
                let tabs: Vec<Value> = p
                    .tabs
                    .iter()
                    .map(|c| {
                        let terms: Vec<Value> = c.root.panes().iter().filter_map(|n| Some(terminal(&n.id, n.any_terminal()?))).collect();
                        json!({ "id": c.id, "name": Model::tab_name(p, c), "active": Some(&c.id) == active.as_ref(), "settled": c.settled.is_some(), "terminals": terms })
                    })
                    .collect();
                json!({ "id": p.id, "name": m.space_name(p, &home()), "folder": p.folder, "machine": p.machine, "active": m.active.as_deref() == Some(&p.id), "tabs": tabs })
            })
            .collect();
        let mut headless: Vec<Value> = self
            .live
            .iter()
            .filter(|(addr, r)| {
                !self.closing_terminals.contains_key(*addr)
                    && !is_trashed_record(r)
                    && r.get("acp").and_then(Value::as_bool) == Some(true)
                    && r.get("state").and_then(Value::as_str) == Some("live")
                    && !pane_addrs.contains(*addr)
                    && !has_pane_ancestor(addr, &self.live, &pane_addrs)
            })
            .map(|(addr, r)| {
                json!({
                    "address": addr,
                    "name": r.get("name").cloned().unwrap_or(Value::Null),
                    "agent": r.get("agent").cloned().unwrap_or(Value::Null),
                    "status": m.status(addr),
                    "program": self.program(addr),
                    "parent": r.get("parent").cloned().unwrap_or(Value::Null),
                    "cwd": r.get("cwd").cloned().unwrap_or(Value::Null),
                    "sub_agents": children(addr),
                })
            })
            .collect();
        headless.sort_by(|a, b| a["address"].as_str().cmp(&b["address"].as_str()));
        json!({ "spaces": spaces, "headless_agents": headless, "recent": m.recent })
    }

    // ---- mods on disk ----------------------------------------------------

    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush_documents(false, window, cx);
        let ready = Self::update_label();
        if ready != self.update_ready {
            self.update_ready = ready;
            cx.notify();
        }
        // The settings screen shows versions and progress: redraw mods when they move.
        let status = crate::update::status().to_string();
        if status != self.update_status {
            reconcile_core_update_error(&mut self.core_update_error_dismissed, &crate::update::core());
            self.update_status = status;
            self.refresh_mods(cx);
        }
        if let Some(r) = &self.runtime {
            crate::bench::note_mods(&r.read_metrics());
        }
        // With file events the disk is only checked now and then, in case one
        // was missed.
        self.polls += 1;
        if self.file_events.is_none() || self.polls.is_multiple_of(25) {
            self.reload_config(window, cx);
            self.check_layout_file(window, cx);
            self.sync_folders(window, cx);
        }
        let now = Instant::now();
        let expired: Vec<String> = self.overlays.iter().filter(|o| o.expires.is_some_and(|e| e <= now)).map(|o| o.id.clone()).collect();
        for id in expired {
            self.close_overlay(&id, window, cx);
        }
        let active = window.is_window_active();
        if active != self.window_active {
            self.window_active = active;
            let mut away_updated = false;
            if active {
                if let Some(blurred_at) = self.blurred_at.take() {
                    let away_secs = now.saturating_duration_since(blurred_at).as_secs();
                    const DEFAULT_AWAY_SECS: u64 = 300;
                    if away_secs >= DEFAULT_AWAY_SECS {
                        let mut changed_addresses: Vec<String> = Vec::new();
                        for (addr, rec) in &self.live {
                            let Some(cur) = self.effective_away_status(addr, rec) else {
                                continue;
                            };
                            if matches!(cur.as_str(), "blocked" | "done" | "error")
                                && self.away_statuses.get(addr).map(String::as_str) != Some(cur.as_str())
                            {
                                changed_addresses.push(addr.clone());
                            }
                        }
                        changed_addresses.sort();
                        if !changed_addresses.is_empty() {
                            let away_minutes = (away_secs / 60).max(1);
                            let triggered_at = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(0, |d| d.as_millis() as u64);
                            mods::set_shared_ephemeral(
                                "briefing.away".into(),
                                json!({
                                    "away_ms": away_secs * 1000,
                                    "away_minutes": away_minutes,
                                    "changed_count": changed_addresses.len(),
                                    "changed_addresses": changed_addresses,
                                    "triggered_at": triggered_at,
                                }),
                            );
                            away_updated = true;
                        }
                    }
                    self.away_statuses.clear();
                }
                self.check_polish_shortcut_conflict(false, window, cx);
                self.sync_without_marking_seen(window, cx);
            } else {
                self.blurred_at = Some(now);
                self.away_statuses.clear();
                for (addr, rec) in &self.live {
                    if let Some(cur) = self.effective_away_status(addr, rec) {
                        self.away_statuses.insert(addr.clone(), cur);
                    }
                }
                self.looked.clear();
            }
            // Tell mods now: render publishes window() too, but a mod it refreshes
            // waits for another frame, which an idle window that just lost focus
            // may not draw for a long time.
            let window_changed = mods::publish_window(self.window_json(window));
            if away_updated {
                self.refresh_mods(cx);
            } else if window_changed {
                self.refresh_snapshot_mods(cx);
            }
        }
        let dark = is_dark(window.appearance());
        if dark != self.system_dark {
            self.system_dark = dark;
            self.apply_look(window, cx);
        }
    }

    /// Files people or agents edited: apply what they change.
    fn files_changed(&mut self, changed: Vec<std::path::PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        for path in changed_asset_paths(&mods::app_dir(), &changed) {
            invalidate_asset(&path, window, cx);
        }
        let top = |p: &std::path::PathBuf| p.components().next().and_then(|c| c.as_os_str().to_str().map(str::to_owned)).unwrap_or_default();
        if changed.iter().any(|p| matches!(top(p).as_str(), "settings.json" | "keys.json" | "programs.json" | "themes")) {
            self.reload_config(window, cx);
        }
        // The theme showing may be the file that changed.
        if changed.iter().any(|p| top(p) == "themes") {
            self.apply_look(window, cx);
        }
        if changed.iter().any(|p| top(p) == "layouts") {
            self.check_layout_file(window, cx);
        }
        // The View menu lists the layouts (not their saved clicks in layouts/.state).
        #[cfg(target_os = "macos")]
        if changed.iter().any(|p| p.parent() == Some(std::path::Path::new("layouts"))) {
            crate::macos::refresh_menus(cx);
        }
        let shared_edited = changed.iter().any(|p| top(p) == "shared");
        let changed_mods: BTreeSet<String> = changed.iter().filter_map(|p| crate::files::mod_of(p)).collect();
        let mut edited: BTreeSet<String> = changed_mods.into_iter().filter(|name| {
            let Some(folder) = self.folders.get(name) else { return true };
            let stamp = crate::files::mod_stamp(&folder.dir);
            // An incomplete scan cannot prove that the source is unchanged.
            stamp.is_none() || self.mod_stamps.borrow_mut().insert(name.clone(), stamp.clone()).as_ref() != Some(&stamp)
        }).collect();
        if shared_edited {
            edited.extend(self.copies.values().map(|c| c.inst.name.clone()));
        }
        if edited.is_empty() {
            return;
        }
        self.failed_loads.retain(|name| !edited.contains(name));
        // Copies that load now (a new folder, a fixed failed load) already run the
        // saved code: reloading them too would start them twice.
        let loaded: BTreeSet<u64> = self.copies.values().filter(|c| c.root.is_some()).map(|c| c.id).collect();
        let count = self.copies.len();
        self.copies.retain(|_, c| c.root.is_some() || !edited.contains(&c.inst.name));
        let retry = self.copies.len() != count;
        self.sync_folders(window, cx);
        if retry {
            self.sync(window, cx);
        }
        let Some(runtime) = self.runtime.clone() else { return };
        // A reload keeps the code it replaces: QuickJS frees evaluated modules
        // only with the whole context. Before the window's VM runs out, start a
        // new one, which also loads the saved code.
        if runtime.memory_share() >= RESTART_MODS_AT
            && self.copies.values().any(|c| edited.contains(&c.inst.name) && loaded.contains(&c.id))
        {
            if self.load_recovery.is_none_or(|last| last.elapsed() >= Duration::from_secs(60)) && self.copies.values().all(|c| c.error.is_none()) {
                self.restart_mods(window, cx);
                return;
            }
            if self.recover_mods(&edited, window, cx) {
                return;
            }
        }
        let mut exhausted = BTreeSet::new();
        for copy in self.copies.values_mut().filter(|c| edited.contains(&c.inst.name) && loaded.contains(&c.id)) {
            let Some(root) = &copy.root else { continue };
            let near_limit = runtime.memory_share() >= RESTART_MODS_AT;
            let error = runtime.reload_now(root, window, cx).err();
            if error.as_ref().is_some_and(|e| near_limit || out_of_memory(e) || runtime.memory_share() >= RESTART_MODS_AT) {
                exhausted.insert(copy.inst.name.clone());
            }
            let error = error.map(|e| format!("{e:#}"));
            if let Some(e) = &error {
                tracing::warn!("mod reload failed: {e}");
            }
            copy.error = error;
        }
        if !exhausted.is_empty() {
            self.recover_mods(&exhausted, window, cx);
        }
    }

    fn recover_mods(&mut self, names: &BTreeSet<String>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.load_recovery.is_some_and(|last| last.elapsed() < Duration::from_secs(60))
            || names.iter().all(|name| self.failed_loads.contains(name))
        {
            return false;
        }
        if !self.restart_mods(window, cx) {
            return false;
        }
        self.load_recovery = Some(Instant::now());
        true
    }

    /// The window's mods on a new VM, as when the window opens: every copy
    /// closes on the old one and the shown ones load again, open popups,
    /// dialogs and windows too (toasts close). Hidden copies start fresh when
    /// shown. Terminals, the core and the layout stay.
    fn restart_mods(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let fresh = match ShellRuntime::replace_default(cx) {
            Ok(fresh) => fresh,
            Err(e) => {
                tracing::error!("could not start a new script runtime: {e:#}");
                return false;
            }
        };
        tracing::warn!("mod memory was nearly used up; restarting this window's mods");
        fresh.set_shared_module_root("@herdr/shared", mods::shared_dir());
        if let Some(events) = &self.file_events {
            fresh.set_source_revision_provider(events.revision_provider());
        }
        // A toast would show (or send) its notification again: it closes.
        let toasts: Vec<String> = self.overlays.iter().filter(|o| o.kind == OverlayKind::Toast).map(|o| o.id.clone()).collect();
        for id in toasts {
            self.remove_overlay(&id, window, cx);
        }
        // An overlay's own mod loads when it opens, not in `sync`: it loads
        // again here, in its frame.
        let reopen: Vec<(String, Instance, bool)> = self
            .overlays
            .iter()
            .filter(|o| o.layout.is_none())
            .filter_map(|o| self.copies.get(&o.slot).map(|c| (o.slot.clone(), c.inst.clone(), o.fit)))
            .collect();
        let slots: Vec<String> = self.copies.keys().cloned().collect();
        for slot in slots {
            self.remove_copy(&slot, window, cx);
        }
        self.runtime = Some(fresh);
        // A failure in the fresh VM gets reported, not retried forever.
        self.restarting_mods = true;
        // The frame takes the keyboard first, as when it opened.
        if let Some(focus) = self.overlays.iter().rev().find(|o| o.kind.modal_keys()).map(|o| o.focus.clone()) {
            focus.focus(window, cx);
        }
        for (slot, inst, fit) in reopen {
            let copy = self.load(inst, window, cx);
            if fit
                && let Some(root) = &copy.root
            {
                root.update(cx, |r, cx| r.set_fit_content(true, cx));
            }
            self.copies.insert(slot, copy);
        }
        self.sync_without_marking_seen(window, cx);
        self.restarting_mods = false;
        if self.copies.values().any(|c| c.error.is_some()) {
            self.load_recovery = Some(Instant::now());
            self.failed_loads.extend(self.copies.values().filter(|c| c.error.is_some()).map(|c| c.inst.name.clone()));
        }
        true
    }

    fn sync_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.runtime.is_none() {
            return;
        }
        let found: BTreeMap<String, Found> = mods::scan().into_iter().map(|f| (f.id.clone(), f)).collect();
        let edited: BTreeSet<String> = found.values().filter(|f| self.folders.get(&f.id).is_some_and(|o| o.stamp != f.stamp)).map(|f| f.id.clone()).collect();
        let added = found.keys().any(|k| !self.folders.contains_key(k));
        let removed = self.folders.keys().any(|k| !found.contains_key(k));
        let fresh: Vec<Found> = found.values().filter(|f| !self.seen.contains(&f.id)).cloned().collect();
        self.mod_stamps.borrow_mut().retain(|name, _| found.contains_key(name));
        self.folders = found;

        // Copies that failed get another try when their folder changes; loaded ones hot-reload.
        let retry: Vec<String> = self.copies.iter().filter(|(_, c)| c.root.is_none() && (edited.contains(&c.inst.name) || added)).map(|(s, _)| s.clone()).collect();
        for slot in &retry {
            self.copies.remove(slot);
        }
        // A mod seen for the first time goes where it asked (unless the layout already shows it).
        for f in fresh {
            if shipped_layouts().contains(&self.layout_name.as_str()) && f.hint.place.as_deref().unwrap_or("right") != "none" {
                continue;
            }
            self.seen.insert(f.id.clone());
            write_atomic(&file("seen.json"), &serde_json::to_string(&self.seen).unwrap_or_default());
            let shown = self.chrome.walk().iter().any(|n| matches!(n.content(), Some(Content::Mod { name, .. }) if *name == f.id));
            let place = f.hint.place.as_deref().unwrap_or("right");
            if !shown && place != "none" && !shipped_layouts().contains(&self.layout_name.as_str()) {
                let mut block = Node::block(self.model.fresh_id("b"), Content::Mod { name: f.id.clone(), props: Value::Null });
                block.size = Some(Span::Px { px: f.hint.size.unwrap_or(320.0) });
                dock(&mut self.chrome, block, place, self.model.fresh_id("r"));
            }
        }
        if !retry.is_empty() || added || removed {
            self.sync_without_marking_seen(window, cx);
        }
    }

}

const UPDATE_PILL_HEIGHT: f32 = 34.0;

impl AppWindow {
    /// Applies a staged OTA UI bundle live without restarting the window,
    /// rolling back automatically if any loaded mod errors out.
    fn apply_ui_bundle_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app_dir = mods::app_dir();
        let zh = self.person.language == settings::Language::ZhCn;
        crate::ui_update::set_applying(true);
        let applied = match crate::ui_update::apply_staged(&app_dir) {
            Ok(applied) => applied,
            Err(err) => {
                crate::ui_update::set_error(Some(err.clone()));
                self.fail(err);
                return;
            }
        };
        for sub in ["mods", "frame", "icons"] {
            for path in changed_asset_paths(&app_dir, &[std::path::PathBuf::from(sub)]) {
                invalidate_asset(&path, window, cx);
            }
        }
        self.folders = mods::scan().into_iter().map(|f| (f.id.clone(), f)).collect();
        self.reload_config(window, cx);
        self.apply_look(window, cx);
        let restarted = self.restart_mods(window, cx);
        let first_err = self.copies.values().find_map(|c| c.error.as_ref().map(|e| format!("{}: {e}", c.inst.name)));
        if !restarted || first_err.is_some() {
            let reason = first_err.unwrap_or_else(|| "script runtime restart failed".into());
            tracing::warn!("ui_update: rolling back {} after reload failure: {reason}", applied.version);
            let _ = crate::ui_update::rollback(&app_dir, &applied.version, &reason);
            self.folders = mods::scan().into_iter().map(|f| (f.id.clone(), f)).collect();
            self.reload_config(window, cx);
            self.apply_look(window, cx);
            self.restart_mods(window, cx);
            let note = json!({
                "title": if zh { "UI 热更新失败，已自动回滚" } else { "UI hot-update rolled back" },
                "body": format!("v{}: {reason}", applied.version),
                "level": "error",
                "timeout": 8000,
            });
            self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": note }), window, cx);
            return;
        }
        crate::ui_update::commit_applied(&app_dir);
        self.update_ready = Self::update_label();
        self.update_status = crate::update::status().to_string();
        let body = applied.notes.unwrap_or_else(|| {
            if zh {
                "无需重启，当前终端与会话均保持运行。".into()
            } else {
                "Applied live without restarting; your terminals stayed running.".into()
            }
        });
        let note = json!({
            "title": if zh { format!("UI 已热更新至 v{}", applied.version) } else { format!("UI updated live to v{}", applied.version) },
            "body": body,
            "level": "info",
            "timeout": 5000,
        });
        self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": note }), window, cx);
        cx.notify();
    }

    fn apply_app_update_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let deadline = std::time::Instant::now() + Duration::from_millis(250);
        self.drain_documents(window, cx);
        self.close_mods_now(deadline, window, cx);
        crate::place::save(window, cx);
        mods::finish_shared();
        match crate::update::apply() {
            Ok(true) => {
                crate::control::cleanup();
                crate::update::relaunch();
                cx.quit();
            }
            Ok(false) => {
                crate::update::clear_app_updating();
                self.fail("no staged app update ready");
            }
            Err(e) => {
                crate::update::clear_app_updating();
                self.fail(format!("cannot apply update: {e}"));
            }
        }
    }

    fn update_label() -> Option<String> {
        if crate::update::is_updating() {
            return Some("updating".into());
        }
        if let Some(ver) = crate::update::ready() {
            return Some(format!("app:{ver}"));
        }
        if let Some(ver) = crate::ui_update::ready() {
            return Some(format!("ui:{ver}"));
        }
        let core = crate::update::core();
        if crate::update::core_can_update() && !core.updating && let Some(ver) = core.ready {
            return Some(format!("core:{ver}"));
        }
        if let Some(ver) = crate::update::remote_ready() {
            return Some(format!("remote:{ver}"));
        }
        None
    }

    fn layout_has_mod(node: &crate::layout::Node, mod_name: &str) -> bool {
        match &node.kind {
            crate::layout::Kind::Block { content: crate::layout::Content::Mod { name, .. } } => name == mod_name,
            crate::layout::Kind::Row { children }
            | crate::layout::Kind::Column { children }
            | crate::layout::Kind::Stack { children, .. } => children.iter().any(|c| Self::layout_has_mod(c, mod_name)),
            _ => false,
        }
    }

    fn render_update_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // Layouts containing the `tabs` mod render the primary top-right Update button inline.
        if Self::layout_has_mod(&self.chrome, "tabs") {
            return None;
        }
        let key = self.update_ready.as_ref()?;
        if self.update_dismissed.as_deref() == Some(key.as_str()) {
            return None;
        }
        let zh = self.person.language == settings::Language::ZhCn;
        if key == "updating" {
            return Some(
                div()
                    .absolute()
                    .right(settings::z(16.0))
                    .bottom(settings::z(16.0))
                    .h(settings::z(UPDATE_PILL_HEIGHT))
                    .px(settings::z(12.0))
                    .rounded(settings::z(17.0))
                    .bg(c("accent"))
                    .text_color(c("accent_foreground"))
                    .shadow_lg()
                    .flex()
                    .items_center()
                    .occlude()
                    .child(
                        div()
                            .text_size(settings::z(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if zh { "正在更新…" } else { "Updating…" }),
                    )
                    .into_any_element(),
            );
        }
        let (label, action): (String, &'static str) = if let Some(ver) = key.strip_prefix("app:") {
            (
                if zh { format!("更新 v{ver}") } else { format!("Update v{ver}") },
                "app.update",
            )
        } else if let Some(ver) = key.strip_prefix("ui:") {
            (
                if zh { format!("更新 v{ver}") } else { format!("Update v{ver}") },
                "app.update",
            )
        } else if let Some(ver) = key.strip_prefix("core:") {
            (
                if zh { format!("更新 v{ver}") } else { format!("Update v{ver}") },
                "app.update",
            )
        } else if let Some(ver) = key.strip_prefix("remote:") {
            (
                if zh { format!("更新 v{ver}") } else { format!("Update v{ver}") },
                "app.update",
            )
        } else {
            return None;
        };
        let dismiss_key = key.clone();
        Some(
            div()
                .absolute()
                .right(settings::z(16.0))
                .bottom(settings::z(16.0))
                .h(settings::z(UPDATE_PILL_HEIGHT))
                .px(settings::z(12.0))
                .rounded(settings::z(17.0))
                .bg(c("accent"))
                .text_color(c("accent_foreground"))
                .shadow_lg()
                .flex()
                .items_center()
                .gap(settings::z(8.0))
                .occlude()
                .child(
                    div()
                        .id("update-pill-action")
                        .cursor_pointer()
                        .text_size(settings::z(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.run(action, Value::Null, window, cx);
                        })),
                )
                .child(
                    div()
                        .id("update-pill-dismiss")
                        .cursor_pointer()
                        .px(settings::z(4.0))
                        .text_size(settings::z(12.0))
                        .opacity(0.8)
                        .hover(|s| s.opacity(1.0))
                        .child("×")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_dismissed = Some(dismiss_key.clone());
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}

fn remember_pane(history: &mut Vec<String>, id: &str) {
    if history.last().is_some_and(|last| last == id) {
        return;
    }
    history.retain(|pane| pane != id);
    history.push(id.to_owned());
}

/// Prefer the most recently focused pane along the nearest edge. Unvisited
/// panes fall back to overlap and layout order, ignoring subpixel split noise.
fn nearest(cur: Bounds<Pixels>, dir: &str, candidates: impl IntoIterator<Item = (String, Bounds<Pixels>)>, history: &[String]) -> Option<String> {
    let overlap = |a0: Pixels, a1: Pixels, b0: Pixels, b1: Pixels| f32::from(a1.min(b1) - a0.max(b0)).max(0.0);
    let cmp = |a: f32, b: f32| if (a - b).abs() < 1.0 { std::cmp::Ordering::Equal } else { a.total_cmp(&b) };
    candidates
        .into_iter()
        .filter_map(|(id, r)| {
            let (gap, ov) = match dir {
                "left" => (f32::from(cur.left() - r.right()), overlap(cur.top(), cur.bottom(), r.top(), r.bottom())),
                "right" => (f32::from(r.left() - cur.right()), overlap(cur.top(), cur.bottom(), r.top(), r.bottom())),
                "up" => (f32::from(cur.top() - r.bottom()), overlap(cur.left(), cur.right(), r.left(), r.right())),
                _ => (f32::from(r.top() - cur.bottom()), overlap(cur.left(), cur.right(), r.left(), r.right())),
            };
            let recent = history.iter().position(|pane| pane == &id);
            (gap > -2.0 && ov > 0.0).then_some((gap, recent, ov, id))
        })
        .reduce(|best, next| if cmp(next.0, best.0).then(best.1.cmp(&next.1)).then(cmp(best.2, next.2)).is_lt() { next } else { best })
        .map(|(_, _, _, id)| id)
}

fn position_popup(at: Point<Pixels>, body: Stateful<Div>) -> Anchored {
    anchored()
        .position(point(at.x.max(px(8.0)), at.y.max(px(8.0))))
        .snap_to_window_with_margin(px(8.0))
        .child(body)
}

/// An overlay's blocks get ids of their own (`<overlay>/<id>`), and its mods learn the overlay.
fn overlay_layout(mut n: Node, overlay: &str) -> Node {
    fn walk(n: &mut Node, overlay: &str, seq: &mut usize) {
        *seq += 1;
        n.id = if n.id.is_empty() { format!("ov{overlay}/{seq}") } else { format!("ov{overlay}/{}", n.id) };
        if let Kind::Block { content: Content::Mod { props, .. } } = &mut n.kind {
            if !props.is_object() {
                *props = json!({});
            }
            props["overlay"] = json!(overlay);
        }
        for c in n.children_mut().into_iter().flatten() {
            walk(c, overlay, seq);
        }
    }
    walk(&mut n, overlay, &mut 0);
    n
}

/// What a terminal's folder last said about its repo, and what ran there then.
struct FolderCheck {
    at: Instant,
    cwd: String,
    busy: bool,
    /// A repo, or git couldn't say (a machine unreachable): worth a look again.
    repo: bool,
}

/// Changes made outside Herdr (a commit in another app): looked for this often,
/// in repos, while the window is in front.
const FOLDER_FALLBACK: Duration = Duration::from_secs(60);

/// An agent working, or a program other than the shell in front (an agent
/// between turns isn't, even started from a shell).
fn busy(rec: &Value) -> bool {
    let program = |k: &str| rec["program"][k].as_bool() == Some(true);
    rec["status"] == "working" || !(program("shell") || program("agent"))
}

/// Whether to ask a terminal's folder for its repo and branch again: only when
/// the answer could have changed. It moved, a command or an agent's turn just
/// ended there (a checkout, a commit), or a repo's fallback is due.
fn recheck(last: Option<&FolderCheck>, cwd: &str, busy: bool, active: bool) -> bool {
    let Some(last) = last else { return true };
    last.cwd != cwd || (last.busy && !busy) || (active && last.repo && last.at.elapsed() > FOLDER_FALLBACK)
}

/// Set once the app starts quitting, the OS ending the session included: the
/// saved layout stays as it was.
pub static QUITTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The repo a folder is in (a worktree counts as its main checkout's), else the
/// folder itself, and the branch; and whether it is a repo (or git couldn't say).
fn folder_info(cwd: &str, home: &str, on: Option<&str>) -> (model::FolderInfo, bool) {
    let none = model::FolderInfo { top: cwd.into(), branch: None, is_repo: false };
    if on.is_none() && cwd == home {
        return (none, false);
    }
    let args = ["-C", cwd, "rev-parse", "--show-toplevel", "--abbrev-ref", "HEAD"].map(str::to_owned);
    let ran = match on {
        Some(m) => mods::run_remote(m, "git", &args, None).ok().map(|(code, out, err)| (code == 0, out, err)),
        None => crate::spawn::command("git").args(&args).output().ok().map(|o| (o.status.success(), o.stdout, o.stderr)),
    };
    let Some((true, out, _)) = ran else {
        // Only git's own "no" means no repo; a failed run, a repo without commits
        // or one git won't read are asked again.
        let no = ran.is_some_and(|(_, _, err)| String::from_utf8_lossy(&err).to_lowercase().contains("not a git repository"));
        return (none, !no);
    };
    let out: Vec<String> = String::from_utf8_lossy(&out).lines().map(str::to_owned).collect();
    let [top, head] = out.as_slice() else { return (none, true) };
    let branch = (head != "HEAD").then(|| head.clone());
    (model::FolderInfo { top: top.clone(), branch, is_repo: true }, true)
}

fn terminal_block<'a>(chrome: &'a Node, focused: Option<&str>) -> Option<&'a Node> {
    let id = focused?;
    chrome.visible_blocks().into_iter().find(|n| n.id == id && n.terminal().is_some())
}

/// The terminal block `id` in a window's layout (an overlay with blocks).
fn overlay_terminal_block<'a>(overlays: &'a [Overlay], id: Option<&str>) -> Option<&'a Node> {
    let id = id?;
    overlays.iter().filter_map(|o| o.layout.as_ref()).find_map(|l| l.visible_blocks().into_iter().find(|n| n.id == id && n.terminal().is_some()))
}

#[derive(Debug, PartialEq)]
enum SwapBy<'a> {
    Direction(&'a str),
    Target(&'a str),
}

fn swap_with_neighbor(model: &mut Model, from: &str, explicit: bool, neighbor: Option<String>) -> Result<(), String> {
    if explicit && model.tab_of(from).and_then(|c| c.root.find(from)).is_none_or(|n| !n.is_pane()) {
        return Err(format!("no pane {from:?}"));
    }
    let shown = model.active_tab().is_some_and(|c| c.shown().visible_blocks().iter().any(|n| n.id == from));
    if explicit && !shown {
        return Err(format!("pane.swap direction needs a pane in the shown tab, not {from:?}"));
    }
    if let Some(to) = neighbor
        && let Some(ctx) = model.tab_of(from).map(|c| c.id.clone())
        && let Some(c) = model.tab_mut(&ctx)
    {
        c.root.swap(from, &to);
    }
    Ok(())
}

fn swap_by(args: &Value) -> Result<SwapBy<'_>, String> {
    if args.get("direction").is_some_and(|d| !d.is_string() && !d.is_null()) {
        return Err("pane.swap direction must be a string (or null to omit it)".into());
    }
    match (AppWindow::arg(args, "direction"), AppWindow::arg(args, "target")) {
        (Some(_), Some(_)) => Err("pane.swap takes direction or target, not both".into()),
        (None, None) => Err("pane.swap needs direction or target".into()),
        (None, Some(target)) => Ok(SwapBy::Target(target)),
        (Some(dir @ ("left" | "right" | "up" | "down")), None) => Ok(SwapBy::Direction(dir)),
        (Some(dir), None) => Err(format!("pane.swap direction is left, right, up or down, not {dir:?}")),
    }
}

fn needs_model_pane(name: &str, args: &Value) -> bool {
    match name {
        "pane.split" | "pane.close" | "pane.detach" | "pane.zoom" | "pane.swap" | "terminal.show" => AppWindow::arg(args, "pane").is_none(),
        "pane.go" => true,
        "terminal.open" => matches!(AppWindow::arg(args, "place"), Some("right" | "down" | "left" | "up" | "below" | "above")) && AppWindow::arg(args, "pane").is_none(),
        "terminal.keep" => matches!(AppWindow::arg(args, "place"), Some("right" | "down")),
        _ => false,
    }
}

/// A failed implicit folder gets one retry in the machine's home, without local probes.
fn run_following_folder(mut folder: String, follow: bool, on: Option<&str>, mut run: impl FnMut(Option<String>) -> anyhow::Result<String>) -> anyhow::Result<(String, String)> {
    let result = run(Some(folder.clone()).filter(|f| !f.is_empty()));
    let address = match result {
        // A missing folder and a missing program both report spawn_failed. The holder's
        // timeout may still create a terminal, so never retry that ambiguous outcome.
        Err(e) if follow && !folder.is_empty() && crate::hc::error_kind(&e) == Some("spawn_failed") && !format!("{e:#}").contains("the holder did not answer") => {
            folder = if on.is_some() { String::new() } else { home() };
            run(Some(folder.clone()).filter(|f| !f.is_empty()))?
        }
        result => result?,
    };
    Ok((address, folder))
}

fn new_space_machine(args: &Value, person: bool, model: &Model) -> Option<String> {
    args.get("machine").and_then(Value::as_str)
        .or_else(|| if person { model.active_space().and_then(|s| s.machine.as_deref()) } else { None })
        .filter(|m| !m.is_empty()).map(str::to_owned)
}

fn home() -> String {
    mods::home().to_string_lossy().into_owned()
}

/// Expands explicit home-directory requests (`"~"` or `""`) to the local user's home
/// or an empty string for remote SSH hosts (telling the remote core to start in its `$HOME`).
fn normalize_requested_folder(folder: Option<String>, on: Option<&str>) -> Option<String> {
    folder.map(|f| {
        let trimmed = f.trim();
        if trimmed.is_empty() || trimmed == "~" {
            if on.is_some() { String::new() } else { home() }
        } else {
            f
        }
    })
}

fn mod_overlay(dir: &std::path::Path) -> Value {
    let meta: Value = std::fs::read_to_string(dir.join("mod.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    meta.get("overlay").cloned().filter(Value::is_object).unwrap_or_else(|| json!({}))
}

fn terminal_menu_spec(name: &str, defaults: &Value, tab: &str, target: Value) -> Value {
    json!({ "mod": name, "kind": "popup",
        "width": defaults.get("width").and_then(Value::as_f64).unwrap_or(220.0),
        "height": defaults.get("height").and_then(Value::as_f64).unwrap_or(260.0),
        "props": { "tab": tab, "target": target } })
}

fn num_in(v: &Value, k: &str) -> f32 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32
}

/// A floating mod's slot and copy (it's told its float id). `visible` and
/// `owned_mods` must build the same, or a kept copy is dropped.
fn float_mod(id: &str, name: &str, props: &Value) -> (String, Instance) {
    let mut props = if props.is_object() { props.clone() } else { json!({}) };
    props["float"] = json!(id);
    (floats::slot(id), Instance { name: name.to_owned(), props })
}

/// A pane header's slot and copy, told which pane it sits on (a mod pane has no terminal).
fn pane_header_mod(n: &Node, name: &str, props: &Value) -> (String, Instance) {
    let mut props = if props.is_object() { props.clone() } else { json!({}) };
    props["pane"] = json!(n.id);
    props["terminal"] = json!(n.any_terminal());
    (format!("{}#frame", n.id), Instance { name: name.to_owned(), props })
}

/// Every node shown on screen (hidden ones and inactive stack children skipped).
fn visible_nodes(n: &Node) -> Vec<&Node> {
    if n.hidden {
        return vec![];
    }
    let mut out = vec![n];
    match &n.kind {
        Kind::Stack { .. } => {
            if let Some(c) = n.active_child() {
                out.extend(visible_nodes(c));
            }
        }
        _ => {
            for c in n.children() {
                out.extend(visible_nodes(c));
            }
        }
    }
    out
}

fn fill_ids(n: &mut Node, m: &mut Model) {
    n.fill_ids(&mut || m.fresh_id("n"));
}

/// Puts a block along one side of the chrome.
fn dock(root: &mut Node, block: Node, place: &str, wrapper_id: String) {
    let axis = if matches!(place, "top" | "bottom") { Axis::Column } else { Axis::Row };
    let first = matches!(place, "left" | "top");
    if root.axis() == Some(axis) {
        let c = root.children_mut().unwrap();
        if first { c.insert(0, block) } else { c.push(block) }
        return;
    }
    let mut old = std::mem::replace(root, Node::new("", Kind::Row { children: vec![] }));
    let toast = old.toast.take();
    let terminal_menu = old.terminal_menu.take();
    let children = if first { vec![block, old] } else { vec![old, block] };
    let mut wrapper = Node::container(wrapper_id, axis, children);
    wrapper.toast = toast;
    wrapper.terminal_menu = terminal_menu;
    wrapper.divider = Some(Line { width: 1.0, color: "border".into() });
    *root = wrapper;
}

/// Whether `addr` is a headless ACP agent address (`a1`..`a9zz`, optionally `machine/a*`).
pub(crate) fn is_acp_addr(addr: &str) -> bool {
    const SYMBOLS: &[u8; 30] = b"0123456789bcdfghjkmnpqrstvwxyz";
    let local = addr.rsplit_once('/').map_or(addr, |(_, rest)| rest);
    let Some(rest) = local.strip_prefix('a') else { return false };
    rest.starts_with(|c: char| matches!(c, '1'..='9')) && rest.bytes().all(|b| SYMBOLS.contains(&b))
}

fn trim_path_sep(p: &str) -> &str {
    p.trim_end_matches(['/', '\\'])
}

fn normalize_path_cmp(p: &str) -> String {
    let mut s = p.trim().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s
}

fn same_path(a: &str, b: &str) -> bool {
    let a = normalize_path_cmp(a);
    let b = normalize_path_cmp(b);
    !a.is_empty() && a == b
}

pub(crate) fn path_within_or_eq(child: &str, root: &str) -> bool {
    let child = trim_path_sep(child);
    let root = trim_path_sep(root);
    if child.is_empty() || root.is_empty() {
        return false;
    }
    if child == root {
        return true;
    }
    child.strip_prefix(root).is_some_and(|rest| rest.starts_with('/') || rest.starts_with('\\'))
}

fn repo_top_strictly_inside(repo_top: &str, root: &str) -> bool {
    let top = trim_path_sep(repo_top);
    let r = trim_path_sep(root);
    !top.is_empty() && !r.is_empty() && path_within_or_eq(top, r) && !same_path(top, r)
}

fn local_git_root(path: &str, home: &str) -> Option<String> {
    let mut cur = std::path::Path::new(trim_path_sep(path));
    loop {
        let cur_s = cur.to_string_lossy();
        if cur_s.is_empty() || model::is_home_like_folder(&cur_s, home, false) {
            return None;
        }
        if std::fs::symlink_metadata(cur.join(".git")).is_ok() {
            return Some(cur_s.into_owned());
        }
        cur = cur.parent()?;
    }
}

fn local_nested_git_root(child: &str, root: &str) -> Option<String> {
    let mut cur = std::path::Path::new(trim_path_sep(child));
    let r = trim_path_sep(root);
    if r.is_empty() {
        return None;
    }
    loop {
        let cur_s = cur.to_string_lossy();
        if same_path(&cur_s, r) || !path_within_or_eq(&cur_s, r) {
            return None;
        }
        if std::fs::symlink_metadata(cur.join(".git")).is_ok() {
            return Some(cur_s.into_owned());
        }
        cur = cur.parent()?;
    }
}

pub(crate) fn path_matches_root_with_repo(
    child: &str,
    child_repo_top: Option<&str>,
    root: &str,
    allow_descendants: bool,
    is_remote: bool,
) -> bool {
    let c = trim_path_sep(child);
    let r = trim_path_sep(root);
    if c.is_empty() || r.is_empty() {
        return false;
    }
    if same_path(c, r) {
        return true;
    }
    let segments = r.split(['/', '\\']).filter(|s| !s.is_empty()).count();
    if !(allow_descendants && segments >= 3 && path_within_or_eq(c, r)) {
        return false;
    }
    if let Some(top) = child_repo_top
        .map(str::trim)
        .filter(|t| !t.is_empty() && path_within_or_eq(c, t))
    {
        return !repo_top_strictly_inside(top, r);
    }
    if !is_remote && local_nested_git_root(c, r).is_some() {
        return false;
    }
    true
}

#[cfg(test)]
pub(crate) fn path_matches_root(child: &str, root: &str, allow_descendants: bool) -> bool {
    path_matches_root_with_repo(child, None, root, allow_descendants, false)
}

fn is_trashed_record(rec: &Value) -> bool {
    rec.pointer("/labels/herdr.trashed")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
}

const PAIR_LABEL_KEYS: &[&str] = &[
    "pair.kind",
    "pair.agent",
    "pair.model",
    "pair.effort",
    "pair.fast",
    "pair.sub",
    "pair.status",
    "pair.last_dispatch",
    "pair.last_files",
    "pair.reviewer.agent",
    "pair.reviewer.kind",
    "pair.reviewer.model",
    "pair.reviewer.max_rounds",
    "pair.reviewer",
];

/// Reviewer-scoped label keys on a main session; cleared when the reviewer is disabled
/// without touching the sub-agent binding (`pair.agent`, `pair.sub`, …).
const PAIR_REVIEWER_LABEL_KEYS: &[&str] = &[
    "pair.reviewer.agent",
    "pair.reviewer.kind",
    "pair.reviewer.model",
    "pair.reviewer.max_rounds",
    "pair.reviewer",
];

fn clear_pair_labels_on_record(rec: Option<&mut Value>) {
    if let Some(labels) = rec.and_then(|v| v.get_mut("labels")).and_then(Value::as_object_mut) {
        for k in PAIR_LABEL_KEYS {
            labels.remove(*k);
        }
    }
}

/// Clears only `pair.reviewer.*` keys on a main record, keeping the sub-agent binding intact.
fn clear_pair_reviewer_labels_on_record(rec: Option<&mut Value>) {
    if let Some(labels) = rec.and_then(|v| v.get_mut("labels")).and_then(Value::as_object_mut) {
        for k in PAIR_REVIEWER_LABEL_KEYS {
            labels.remove(*k);
        }
    }
}

/// Returns `true` for paired ACP or background CLI sub-agents (`labels["pair.role"] == "sub"`).
fn is_pair_sub_record(rec: &Value) -> bool {
    rec.pointer("/labels/pair.role")
        .and_then(Value::as_str)
        .is_some_and(|v| v == "sub")
}

/// Returns `true` for independent reviewer agents (`labels["pair.role"] == "reviewer"`).
fn is_pair_reviewer_record(rec: &Value) -> bool {
    rec.pointer("/labels/pair.role")
        .and_then(Value::as_str)
        .is_some_and(|v| v == "reviewer")
}

/// Returns `true` for any paired child of a pair binding: the sub-agent or the reviewer.
fn is_pair_child_record(rec: &Value) -> bool {
    is_pair_sub_record(rec) || is_pair_reviewer_record(rec)
}

/// Qualifies a local address with the machine prefix of `sibling_addr` when needed.
fn qualify_peer_addr(raw: &str, sibling_addr: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('/') {
        return trimmed.to_owned();
    }
    if let Some((machine, _)) = sibling_addr.split_once('/') {
        format!("{machine}/{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// Returns whether `rec` (at `addr`) is a sub-agent that should automatically close when `parent` closes.
/// Paired children (`pair.role == "sub"` or `"reviewer"`) always close with their main agent even if opened in a tab.
/// Standalone `handoff` / `fork` sessions never close with their origin session.
fn is_sub_agent_of(addr: &str, rec: &Value, parent: &str) -> bool {
    let lineage_kind = rec
        .pointer("/lineage/kind")
        .and_then(Value::as_str)
        .map(|k| k.to_ascii_lowercase().replace('_', "-"));
    if matches!(lineage_kind.as_deref(), Some("handoff" | "fork")) {
        return false;
    }
    if is_pair_child_record(rec)
        && rec
            .pointer("/labels/pair.main")
            .and_then(Value::as_str)
            .is_some_and(|m| qualify_peer_addr(m, addr) == parent)
    {
        return true;
    }
    let child = rec
        .get("parent")
        .and_then(Value::as_str)
        .is_some_and(|p| qualify_peer_addr(p, addr) == parent);
    let kept = rec
        .pointer("/labels/herdr.space")
        .and_then(Value::as_str)
        .is_some_and(|w| !w.is_empty());
    child && (!kept || is_pair_child_record(rec))
}

/// Returns `true` for sub-agents spawned by a parent session or Drove worker pool.
fn is_acp_subagent(rec: &Value) -> bool {
    is_pair_child_record(rec)
        || rec
            .get("parent")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        || rec
            .pointer("/labels/drove.worker")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        || rec
            .pointer("/labels/drove.run")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
}

fn is_side_chat_record(rec: &Value) -> bool {
    rec.pointer("/lineage/kind")
        .and_then(Value::as_str)
        .map(|k| k.to_ascii_lowercase().replace('_', "-"))
        .as_deref()
        == Some("side-chat")
}

/// Returns whether `reconcile` should auto-mount an unmounted live ACP agent into its own tab.
/// Sub-agents stay in the background under their main agent unless explicitly labeled with `herdr.space`.
fn should_auto_mount_acp(rec: &Value) -> bool {
    if rec["state"] != "live" || is_trashed_record(rec) {
        return false;
    }
    if rec.pointer("/labels/herdr.parked").and_then(Value::as_str) == Some("1") {
        return false;
    }
    if is_side_chat_record(rec) {
        return false;
    }
    let has_explicit_space = rec
        .pointer("/labels/herdr.space")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    !is_acp_subagent(rec) || has_explicit_space
}

fn has_live_parent(addr: &str, live: &HashMap<String, Value>, closing: &HashMap<String, bool>) -> bool {
    live.get(addr)
        .and_then(|r| r.get("parent"))
        .and_then(Value::as_str)
        .is_some_and(|p| !closing.contains_key(p) && live.get(p).is_some_and(|pr| !is_trashed_record(pr) && pr.get("state").and_then(Value::as_str) == Some("live")))
}

fn has_pane_ancestor(addr: &str, live: &HashMap<String, Value>, pane_addrs: &HashSet<String>) -> bool {
    let mut cur = addr;
    for _ in 0..32 {
        let Some(p) = live.get(cur).and_then(|r| r.get("parent")).and_then(Value::as_str) else {
            return false;
        };
        if pane_addrs.contains(p) {
            return true;
        }
        cur = p;
    }
    false
}

/// What a terminal runs now (`foreground`), falling back to launch `argv` unless a Windows
/// `-NoExit -Command` wrapper has already returned from its child back to the shell prompt.
fn running_argv(rec: &serde_json::Map<String, Value>) -> Option<&Value> {
    rec.get("foreground").and_then(|f| f.get("argv")).filter(|a| a.as_array().is_some_and(|a| !a.is_empty())).or_else(|| rec.get("argv"))
}

fn effective_running_argv(rec: &serde_json::Map<String, Value>, child_seen: bool) -> Option<Value> {
    let term_pid = rec.get("pid").and_then(Value::as_u64);
    let fg_pid = rec.get("foreground").and_then(|f| f.get("pid")).and_then(Value::as_u64);
    if term_pid.is_some() && fg_pid == term_pid {
        if child_seen {
            if let Some(fg0) = rec
                .get("foreground")
                .and_then(|f| f.get("argv"))
                .and_then(|a| a.get(0))
                .and_then(Value::as_str)
            {
                return Some(json!([fg0]));
            }
        } else if let Some(launch_argv) = rec.get("argv").filter(|a| a.as_array().is_some_and(|a| !a.is_empty()))
            && program_of(&Value::Null, Some(launch_argv))
                .get("agent")
                .and_then(Value::as_bool)
                == Some(true)
        {
            return Some(launch_argv.clone());
        }
    }
    running_argv(rec).cloned()
}

/// Whether the core's record still puts a terminal in this space and tab and
/// it still runs. A listing taken just before it ended still shows it running,
/// and labels outlive the program: putting it back would show a dead pane.
fn adoptable(record: &Value, space: &str, tab: Option<&str>, machine: Option<&str>) -> bool {
    if record["acp"] == true || record["address"].as_str().is_some_and(is_acp_addr) || is_side_chat_record(record) || is_pair_child_record(record) {
        return false;
    }
    let label = record.pointer("/labels/herdr.space").and_then(Value::as_str);
    let labeled_tab = record.pointer("/labels/herdr.tab").and_then(Value::as_str).filter(|s| !s.is_empty());
    record["state"] == "live"
        && !is_trashed_record(record)
        && label == Some(crate::mirror::local(space, machine))
        && labeled_tab == tab.map(|t| crate::mirror::local(t, machine))
}

fn program_of(report: &Value, argv: Option<&Value>) -> Value {
    let app = report.get("app").and_then(Value::as_str);
    let argv: Vec<String> = argv.and_then(Value::as_array).into_iter().flatten().filter_map(|a| a.as_str().map(str::to_owned)).collect();
    crate::programs::of(app, &argv)
}

fn invalidate_asset(path: &std::path::Path, window: &mut Window, cx: &mut gpui::App) {
    let key = gpui_shell::AppAssets::cache_key(&path.to_string_lossy());
    invalidate_image(&gpui::Resource::Embedded(key.clone()), window, cx);
    window.invalidate_svg(&key);
}

fn invalidate_image(resource: &gpui::Resource, window: &mut Window, cx: &mut gpui::App) {
    if let Some(Ok(old)) = cx.cached_asset::<gpui::ImgResourceLoader>(resource) {
        cx.drop_image(old, Some(window));
    }
    cx.remove_asset::<gpui::ImgResourceLoader>(resource);
}

/// The changed paths, plus the files inside changed mod folders (a folder
/// renamed into place arrives as one event). Runs on the UI thread: skips what
/// the watcher ignores (hidden, `node_modules`) and stops at a mod-sized limit.
fn changed_asset_paths(home: &std::path::Path, changed: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    const MAX_FILES: usize = 2000;
    let mut paths: std::collections::BTreeSet<_> = changed.iter().cloned().collect();
    let mut seen = std::collections::HashSet::new();
    let mut pending: Vec<_> = changed
        .iter()
        .filter(|p| p.starts_with("mods") || p.starts_with("frame") || p.starts_with("icons"))
        .cloned()
        .collect();
    while let Some(path) = pending.pop() {
        // Do not follow symlinks out of the mod folder (or into a cycle).
        if !seen.insert(path.clone()) || !home.join(&path).symlink_metadata().is_ok_and(|m| m.is_dir()) { continue; }
        let Ok(entries) = std::fs::read_dir(home.join(&path)) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name == "node_modules" { continue; }
            let child = path.join(&*name);
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                pending.push(child);
            } else if paths.len() < MAX_FILES {
                paths.insert(child);
            } else {
                return paths.into_iter().collect();
            }
        }
    }
    paths.into_iter().collect()
}

fn reconcile_core_update_error(dismissed: &mut Option<String>, core: &crate::update::CoreInfo) {
    if core.error.as_ref().is_some_and(|error| dismissed.as_ref() != Some(error)) || (!core.updating && core.error.is_none()) {
        *dismissed = None;
    }
}

