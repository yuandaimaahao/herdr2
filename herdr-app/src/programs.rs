//! What runs in a terminal, as people see it: a name, an icon and a tile.
//! One table for every mod: `defaults/programs.json` (built in), with the
//! person's `programs.json` in the home folder on top (entry by entry). The
//! shipped icons are written to `icons/` in the home folder (the app's;
//! rewritten when they change). Mods read the result as `program` on
//! panes, agents and terminals.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;

const BUILT_IN: &str = include_str!("../defaults/programs.json");
include!(concat!(env!("OUT_DIR"), "/default_icons.rs"));

#[derive(Deserialize, Default)]
struct Table {
    #[serde(default)]
    shells: Vec<String>,
    #[serde(default)]
    interpreters: Vec<String>,
    #[serde(default)]
    programs: BTreeMap<String, Entry>,
}

#[derive(Deserialize, Serialize, Default, Clone)]
struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// A path in the home folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
    /// A one-color glyph, drawn in `color` (or the text color); else a picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<String>,
    /// Other process names (or agents' 7501 app names) for this entry.
    #[serde(default, rename = "match", skip_serializing_if = "Vec::is_empty")]
    also: Vec<String>,
    /// How to start it, for an agent people can start from a menu (`knownAgents()`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    run: Vec<String>,
    /// Whether this CLI supports pre-turn Pair Mode context injection hooks as a main agent.
    #[serde(default, rename = "pairCapable", skip_serializing_if = "Option::is_none")]
    pair_capable: Option<bool>,
}

impl Entry {
    fn over(&mut self, mine: Entry) {
        self.name = mine.name.or(self.name.take());
        self.icon = mine.icon.or(self.icon.take());
        self.tint = mine.tint.or(self.tint);
        self.tile = mine.tile.or(self.tile.take());
        self.color = mine.color.or(self.color.take());
        self.pair_capable = mine.pair_capable.or(self.pair_capable);
        if !mine.also.is_empty() {
            self.also = mine.also;
        }
        if !mine.run.is_empty() {
            self.run = mine.run;
        }
    }
}

/// The agents people pick most, first in menus; the rest follow by name.
const AGENTS_FIRST: &[&str] = &["claude", "codex", "antigravity", "cursor", "grok", "pi", "opencode", "copilot", "amp", "kimi", "qwen", "hermes", "glm", "zcode", "trae", "qodercn", "codebuddy"];

/// Every agent the table can start (entries with `run`), most picked first:
/// `{ key, name, icon, tint, tile, color, run }`.
pub fn startable() -> Vec<Value> {
    TABLE.with(|t| {
        let t = t.borrow();
        let mut keys: Vec<&String> = t.programs.iter().filter(|(_, e)| !e.run.is_empty()).map(|(k, _)| k).collect();
        keys.sort_by_key(|k| (AGENTS_FIRST.iter().position(|f| f == k).unwrap_or(AGENTS_FIRST.len()), k.to_string()));
        keys.into_iter()
            .map(|k| {
                let e = &t.programs[k];
                let mut v = shown(k, e, None, false, true);
                v["run"] = json!(e.run);
                v
            })
            .collect()
    })
}

/// Which of `commands` this machine can start, asked of the shell agents start
/// in (so an app opened from the Dock finds what the person's terminal finds).
/// On another machine (`on`): its login/interactive shell, as remote agents start.
pub fn installed(commands: &[String], on: Option<&str>) -> Result<Vec<String>, String> {
    if commands.is_empty() {
        return Ok(Vec::new());
    }
    // Each found one as a marked line: an interactive shell may print its own
    // things (a prompt's escapes, a greeting) around the answer.
    let result = match on {
        Some(m) => {
            let argv = crate::remote_shell::check(commands);
            let result = match crate::mods::run_remote(m, &argv[0], &argv[1..], None) {
                Err(e) if e.contains("cannot start sh: program not found") => {
                    crate::mods::run_remote(m, "powershell.exe", &installed_powershell(commands), None)
                }
                r => r,
            };
            result.map(|(code, out, err)| (code, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned()))
        }
        None if cfg!(windows) => return Ok(installed_windows_path(commands)),
        None => return installed_here(&crate::window::shell(), commands),
    };
    installed_result(commands, result)
}

fn is_ide_shim_str(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.contains(".windsurf") || lower.contains(".codeium") {
        return true;
    }
    lower.split(['/', '\\']).any(|seg| seg == "copilot-shim")
}

fn is_ide_shim_candidate(path: &std::path::Path) -> bool {
    if is_ide_shim_str(&path.to_string_lossy()) {
        return true;
    }
    if let Ok(link) = std::fs::read_link(path)
        && is_ide_shim_str(&link.to_string_lossy())
    {
        return true;
    }
    path.canonicalize().ok().is_some_and(|resolved| is_ide_shim_str(&resolved.to_string_lossy()))
}

fn installed_windows_path(commands: &[String]) -> Vec<String> {
    let path_env = std::env::var_os("PATH").unwrap_or_default();
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|e| !e.is_empty())
        .map(str::to_owned)
        .collect();
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&path_env).collect();
    let is_real_file = |p: &std::path::Path| p.is_file() && !is_ide_shim_candidate(p);
    commands
        .iter()
        .filter(|cmd| {
            let p = std::path::Path::new(cmd.as_str());
            if p.components().count() > 1 || p.is_absolute() {
                if p.extension().is_some() && is_real_file(p) {
                    return true;
                }
                return exts
                    .iter()
                    .any(|ext| is_real_file(&std::path::PathBuf::from(format!("{}{ext}", p.display()))));
            }
            dirs.iter().any(|dir| {
                let candidate = dir.join(cmd.as_str());
                if candidate.extension().is_some() && is_real_file(&candidate) {
                    return true;
                }
                exts.iter()
                    .any(|ext| is_real_file(&std::path::PathBuf::from(format!("{}{ext}", candidate.display()))))
            })
        })
        .cloned()
        .collect()
}

fn installed_here(shell: &str, commands: &[String]) -> Result<Vec<String>, String> {
    let limit = std::time::Duration::from_secs(30);
    let mode = if cfg!(target_os = "macos") { "-lic" } else { "-ic" };
    let line = installed_line(commands, base(shell) == "fish");
    installed_result(commands, crate::mods::run_blocking(shell, &[mode.into(), line], None, limit)).or_else(|err| {
        // A shell that can't run the check (nushell): sh searches the app's PATH,
        // which is where agents for such shells start (`window::unix_agent_argv`).
        let sh = crate::mods::run_blocking("/bin/sh", &["-c".into(), installed_line(commands, false)], None, limit);
        installed_result(commands, sh).map_err(|_| err)
    })
}

#[allow(dead_code)]
fn installed_result(commands: &[String], result: Result<(i32, String, String), String>) -> Result<Vec<String>, String> {
    let (code, out, err) = result?;
    if code != 0 || !out.lines().any(|line| line == "herdr-check-complete") {
        return Err(format!("could not check installed agents (exit {code}): {}", err.trim()));
    }
    let found: std::collections::HashSet<&str> = out.split("herdr-has:").skip(1).filter_map(|s| s.split_whitespace().next()).collect();
    Ok(commands.iter().filter(|c| found.contains(c.as_str())).cloned().collect())
}

#[allow(dead_code)]
fn installed_powershell(commands: &[String]) -> Vec<String> {
    let list = commands.iter().map(|c| powershell_quote(c)).collect::<Vec<_>>().join(",");
    let script = format!(
        "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); foreach($c in @({list})){{ $hits = @(Get-Command $c -All -ErrorAction SilentlyContinue | Where-Object {{ $s = \"$($_.Source) $($_.Target)\"; $s -notmatch '(?i)((^|[\\\\/])copilot-shim([\\\\/]|$)|\\.windsurf|\\.codeium)' }}); if($hits.Count -gt 0){{ \"herdr-has:$c\" }} }}; \"herdr-check-complete\""
    );
    vec!["-NoLogo".into(), "-Command".into(), script]
}

/// Check in the shell itself for functions, but not aliases (`"$@"` cannot run them),
/// and skip IDE placeholder shims such as VS Code's `copilot-shim` or Windsurf/Codeium wrappers.
fn installed_line(commands: &[String], fish: bool) -> String {
    if fish {
        let checks = commands
            .iter()
            .map(|c| {
                let word = format!("'{}'", c.replace('\'', "'\\''"));
                format!(
                    "if _herdr_has {word}; printf 'herdr-has:%s\\n' {word}; end;"
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        return format!(
            "function _herdr_shim; set -l rp (readlink -f -- $argv[1] 2>/dev/null; or readlink -- $argv[1] 2>/dev/null; or echo $argv[1]); string match -qi -r '(/copilot-shim/|\\.windsurf|\\.codeium)' -- \"/$argv[1]/|/$rp/\"; end; function _herdr_has; if functions -q -- $argv[1]; return 0; end; for p in (type -aP -- $argv[1] 2>/dev/null); if not _herdr_shim $p; return 0; end; end; return 1; end; {checks} printf '\\nherdr-check-complete\\n'"
        );
    }
    let checks = commands
        .iter()
        .map(|c| {
            let word = format!("'{}'", c.replace('\'', "'\\''"));
            format!("_herdr_has {word} && printf 'herdr-has:%s\\n' {word};")
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "_herdr_shim() {{ _rp=$(readlink -f \"$1\" 2>/dev/null || readlink \"$1\" 2>/dev/null || printf '%s' \"$1\"); case \"/$1/|/$_rp/\" in */copilot-shim/*|*/COPILOT-SHIM/*|*.windsurf*|*.codeium*) return 0 ;; esac; return 1; }}; _herdr_has() {{ unalias -- \"$1\" 2>/dev/null; _p=$(command -v -- \"$1\" 2>/dev/null) || return 1; case \"$_p\" in /*) _herdr_shim \"$_p\" || return 0 ;; *) return 0 ;; esac; _rest=$PATH:; while [ -n \"$_rest\" ]; do _d=${{_rest%%:*}}; _rest=${{_rest#*:}}; [ -n \"$_d\" ] || _d=.; if [ -f \"$_d/$1\" ] && [ -x \"$_d/$1\" ] && ! _herdr_shim \"$_d/$1\"; then return 0; fi; done; return 1; }}; {checks} printf '\\nherdr-check-complete\\n'"
    )
}

thread_local! {
    static TABLE: RefCell<Table> = RefCell::new(serde_json::from_str(BUILT_IN).expect("defaults/programs.json"));
}

pub fn path() -> std::path::PathBuf {
    crate::mods::app_dir().join("programs.json")
}

/// Writes the shipped icons into the home folder.
pub fn install_icons() {
    let dir = crate::mods::app_dir().join("icons");
    let _ = std::fs::create_dir_all(&dir);
    for (name, bytes) in DEFAULT_ICONS {
        let file = dir.join(name);
        if std::fs::read(&file).ok().as_deref() != Some(*bytes) {
            let _ = crate::persist::write_atomic(&file, bytes);
        }
    }
}

/// Reads the person's table on top of the built-in one. Err: what's wrong with their file.
pub fn load() -> Result<(), String> {
    let mut table: Table = serde_json::from_str(BUILT_IN).expect("defaults/programs.json");
    let result = match std::fs::read_to_string(path()) {
        Err(_) => Ok(()),
        Ok(text) => match serde_json::from_str::<Table>(&text) {
            Err(e) => Err(format!("programs.json: {e}")),
            Ok(mine) => {
                table.shells.extend(mine.shells);
                table.interpreters.extend(mine.interpreters);
                for (key, entry) in mine.programs {
                    table.programs.entry(key).or_default().over(entry);
                }
                Ok(())
            }
        },
    };
    TABLE.with(|t| *t.borrow_mut() = table);
    result
}

/// How a terminal shows: from the agent's own report (`app`), else the
/// program it runs (`argv`). `{ key, name, icon, tint, tile, color, shell, agent }`.
pub fn of(app: Option<&str>, argv: &[String]) -> Value {
    TABLE.with(|t| resolve(&t.borrow(), app, argv))
}

/// How the app calls an agent ("Kiro finished"), from its 7501 `app`: the
/// name `of` shows for it (the person's `programs.json` included), else the `app`.
pub fn name(app: &str) -> String {
    TABLE.with(|t| find(&t.borrow(), app).map(|(key, e)| e.name.clone().unwrap_or_else(|| key.to_owned()))).unwrap_or_else(|| app.to_owned())
}

fn base(s: &str) -> &str {
    let s = s.rsplit(['/', '\\']).next().unwrap_or(s);
    let s = s.trim_start_matches('-');
    // Windows: `pwsh.exe` is `pwsh`.
    match s.len().checked_sub(4) {
        Some(i) if s.is_char_boundary(i) && s[i..].eq_ignore_ascii_case(".exe") => &s[..i],
        _ => s,
    }
}

/// PowerShell's single quotes, which include the curly ones.
const PS_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'];

/// `& 'prog' 'arg 1'`: a command for PowerShell's `-Command`, each word quoted.
#[cfg_attr(not(test), allow(dead_code))]
pub fn powershell_line(cmd: &[String]) -> String {
    format!("& {}", cmd.iter().map(|w| powershell_quote(w)).collect::<Vec<_>>().join(" "))
}

fn powershell_quote(word: &str) -> String {
    let mut s = String::from("'");
    for ch in word.chars() {
        if PS_QUOTES.contains(&ch) {
            s.push(ch);
        }
        s.push(ch);
    }
    s + "'"
}

/// The words back from `powershell_line`.
pub(crate) fn powershell_words(line: &str) -> Option<Vec<String>> {
    let mut chars = line.strip_prefix("& ")?.chars().peekable();
    let mut words = Vec::new();
    while let Some(c) = chars.next() {
        if c == ' ' {
            continue;
        }
        if !PS_QUOTES.contains(&c) {
            return None;
        }
        let mut w = String::new();
        while let Some(ch) = chars.next() {
            if PS_QUOTES.contains(&ch) {
                if chars.peek().is_some_and(|n| PS_QUOTES.contains(n)) {
                    w.push(chars.next().unwrap_or(ch));
                    continue;
                }
                break;
            }
            w.push(ch);
        }
        words.push(w);
    }
    Some(words)
}

/// Formats `cmd` into a command line suitable for `cmd.exe /d /s /k "<line>"` or `/c "<line>"`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn cmd_line(cmd: &[String]) -> String {
    cmd.iter().map(|w| cmd_quote(w)).collect::<Vec<_>>().join(" ")
}

fn cmd_quote(word: &str) -> String {
    if word.is_empty() {
        return "\"\"".into();
    }
    let needs_quote = word.chars().any(|c| {
        c.is_whitespace() || matches!(c, '"' | '&' | '|' | '<' | '>' | '^' | '(' | ')' | '%' | '!')
    });
    if !needs_quote {
        return word.to_owned();
    }
    let mut out = String::from("\"");
    let mut slashes = 0usize;
    for ch in word.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            c => {
                out.push_str(&"\\".repeat(slashes));
                out.push(c);
                slashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

/// The words back from a `cmd.exe /k` or `/c` command string.
pub(crate) fn cmd_words(line: &str) -> Option<Vec<String>> {
    let mut raw = line.trim();
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') && raw[1..raw.len() - 1].contains('"') {
        raw = &raw[1..raw.len() - 1];
    }
    let mut chars = raw.chars().peekable();
    let mut words = Vec::new();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut word = String::new();
        let mut in_quotes = false;
        while let Some(ch) = chars.next() {
            if in_quotes {
                if ch == '\\' {
                    let mut slashes = 1usize;
                    while chars.peek() == Some(&'\\') {
                        chars.next();
                        slashes += 1;
                    }
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        word.push_str(&"\\".repeat(slashes / 2));
                        if slashes % 2 == 1 {
                            word.push('"');
                        } else {
                            in_quotes = false;
                        }
                    } else {
                        word.push_str(&"\\".repeat(slashes));
                    }
                } else if ch == '"' {
                    in_quotes = false;
                } else {
                    word.push(ch);
                }
            } else if ch == '"' {
                in_quotes = true;
            } else if ch.is_whitespace() {
                break;
            } else {
                word.push(ch);
            }
        }
        words.push(word);
    }
    (!words.is_empty()).then_some(words)
}

fn find<'a>(t: &'a Table, name: &str) -> Option<(&'a str, &'a Entry)> {
    let lower = name.to_lowercase();
    let by_key = t.programs.iter().find(|(k, _)| k.as_str() == name || k.to_lowercase() == lower);
    let by_match = t.programs.iter().find(|(_, e)| e.also.iter().any(|a| a == name || a.to_lowercase() == lower));
    // An explicit key wins — including a person's own `programs.json` entry —
    // except the generic `agent` fallback, which yields to a `match` (Cursor's
    // CLI process is named `agent`).
    match (by_key, by_match) {
        (Some((k, _)), Some((mk, me))) if k.as_str() == "agent" => Some((mk.as_str(), me)),
        (Some((k, e)), _) => Some((k.as_str(), e)),
        (None, Some((k, e))) => Some((k.as_str(), e)),
        (None, None) => None,
    }
}

fn is_agent_entry(key: &str, e: &Entry) -> bool {
    !e.run.is_empty() || key == "agent"
}

fn strip_real_suffix(s: &str) -> Option<&str> {
    let i = s.len().checked_sub(5)?;
    (s.is_char_boundary(i) && s[i..].eq_ignore_ascii_case(".real")).then_some(&s[..i])
}

fn find_with_real<'a>(t: &'a Table, name: &str) -> Option<(&'a str, &'a Entry)> {
    find(t, name).or_else(|| strip_real_suffix(name).and_then(|stem| find(t, stem)))
}

fn find_agent_segment<'a>(t: &'a Table, seg: &str) -> Option<(&'a str, &'a Entry)> {
    // Windows/MSYS wrappers end in `.CMD`, `.ps1`, `.sh`, …: strip any of them, case-insensitively.
    let lower = seg.to_ascii_lowercase();
    let seg = [".exe", ".cmd", ".bat", ".ps1", ".sh", ".js", ".mjs", ".cjs", ".ts", ".py", ".rb"]
        .iter()
        .find_map(|ext| lower.strip_suffix(ext))
        .unwrap_or(&lower);
    let seg = strip_real_suffix(seg).unwrap_or(seg);
    let trimmed = seg.strip_suffix("-cli").or_else(|| seg.strip_suffix("-ai"));
    let unversioned = seg.rfind('-').and_then(|i| {
        let tail = &seg[i + 1..];
        (!tail.is_empty() && tail.as_bytes()[0].is_ascii_digit() && tail.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
            .then_some(&seg[..i])
    });
    for candidate in std::iter::once(seg).chain(trimmed).chain(unversioned) {
        if let Some((key, e)) = find(t, candidate).filter(|(k, e)| is_agent_entry(k, e)) {
            return Some((key, e));
        }
    }
    None
}

fn find_agent_in_path<'a>(t: &'a Table, path: &str) -> Option<(&'a str, &'a Entry)> {
    let segs: Vec<&str> = path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    let last = *segs.last()?;
    if let Some(hit) = find_agent_segment(t, last) {
        return Some(hit);
    }
    if segs.len() >= 3 && segs[segs.len() - 2].eq_ignore_ascii_case("versions")
        && let Some(hit) = find_agent_segment(t, segs[segs.len() - 3])
    {
        return Some(hit);
    }
    // Bundled versioned runtimes such as `<home>\AppData\Local\cursor-agent\versions\<ver>\index.js`
    // or `...\cursor-agent\versions\<ver>\node.exe`.
    for i in (1..segs.len().saturating_sub(1)).rev() {
        if segs[i].eq_ignore_ascii_case("versions")
            && segs.len().saturating_sub(i) <= 4
            && let Some(hit) = find_agent_segment(t, segs[i - 1])
        {
            return Some(hit);
        }
    }
    let last_stem = [".js", ".mjs", ".cjs", ".ts", ".py", ".rb"].iter().find_map(|ext| last.strip_suffix(ext)).unwrap_or(last);
    let generic_entry = matches!(last_stem.to_ascii_lowercase().as_str(), "cli" | "index" | "main" | "run" | "bin");
    for (i, seg) in segs[..segs.len().saturating_sub(1)].iter().enumerate().rev() {
        if seg.starts_with('@') || matches!(seg.to_ascii_lowercase().as_str(), "bin" | "dist" | "build" | "lib" | "src" | "node_modules") {
            continue;
        }
        let in_node_modules = segs[..i].iter().any(|s| *s == "node_modules" || s.starts_with('@'));
        let near_generic_entry = generic_entry && segs.len().saturating_sub(i) <= 3;
        if (in_node_modules || near_generic_entry) && let Some(hit) = find_agent_segment(t, seg) {
            return Some(hit);
        }
    }
    None
}

fn unwrap_bwrap_argv(argv: &[String]) -> Option<Vec<String>> {
    let start = argv.iter().position(|a| base(a).eq_ignore_ascii_case("bwrap"))?;
    let rest = &argv[start + 1..];
    let sep = rest.iter().position(|a| a == "--")?;
    let mut i = sep + 1;
    while i < rest.len() {
        let token = rest[i].as_str();
        if token.is_empty() || token.starts_with('-') || token.contains('=') {
            i += 1;
            continue;
        }
        if base(token).eq_ignore_ascii_case("env") {
            i += 1;
            while i < rest.len() && (rest[i].contains('=') || rest[i].starts_with('-')) {
                i += 1;
            }
            continue;
        }
        break;
    }
    (i < rest.len()).then(|| rest[i..].to_vec())
}

fn resolve(t: &Table, app: Option<&str>, argv: &[String]) -> Value {
    if let Some(app) = app.filter(|a| !a.is_empty()) {
        return match find_with_real(t, app) {
            Some((key, e)) => shown(key, e, None, false, true),
            None => shown("agent", t.programs.get("agent").unwrap_or(&Entry::default()), Some(app), false, true),
        };
    }
    if let Some(inner) = unwrap_bwrap_argv(argv) {
        return resolve(t, None, &inner);
    }
    // The app starts commands in the person's shell: `zsh -ic '"$@"; exec "$0" -i' zsh <cmd>...`,
    // or fish's `command $argv[2..]; exec $argv[1] -i`; on macOS both as login shells (`-lic`, `-li`).
    if argv.len() > 4
        && t.shells.iter().any(|s| s == base(&argv[0]))
        && argv[1].starts_with('-')
        && argv[1].ends_with('c')
        && (argv[2].contains("\"$@\"") || argv[2] == crate::remote_shell::FISH_EXEC || matches!(argv[2].as_str(), "command $argv[2..]; exec $argv[1] -i" | "command $argv[2..]; exec $argv[1] -li"))
    {
        return resolve(t, None, &argv[4..]);
    }
    // On Windows: `pwsh [-NoLogo] [-ExecutionPolicy Bypass] [-NoExit] -Command "& 'codex' ..."`.
    if argv.len() >= 3
        && t.shells.iter().any(|s| s == base(&argv[0]))
        && matches!(base(&argv[0]), "pwsh" | "powershell")
        && argv[argv.len() - 2].eq_ignore_ascii_case("-Command")
        && let Some(words) = powershell_words(&argv[argv.len() - 1])
    {
        return resolve(t, None, &words);
    }
    // On Windows: `pwsh -File <script> [args...]` — the script is the program.
    if argv.len() >= 3
        && t.shells.iter().any(|s| s == base(&argv[0]))
        && matches!(base(&argv[0]), "pwsh" | "powershell")
        && let Some(pos) = argv[1..].iter().position(|a| a.eq_ignore_ascii_case("-File"))
    {
        return resolve(t, None, &argv[pos + 2..]);
    }
    // On Windows: `cmd.exe [/d] [/s] /k|/c "claude --dangerously-skip-permissions"`.
    if argv.len() >= 3
        && base(&argv[0]).eq_ignore_ascii_case("cmd")
        && let Some(pos) = argv[1..].iter().position(|a| a.eq_ignore_ascii_case("/k") || a.eq_ignore_ascii_case("/c"))
    {
        let rest = &argv[pos + 2..];
        let words = if rest.len() == 1 {
            cmd_words(&rest[0])
        } else if !rest.is_empty() {
            Some(rest.to_vec())
        } else {
            None
        };
        if let Some(words) = words {
            return resolve(t, None, &words);
        }
    }
    // Git Bash / MSYS: `bash /c/.../cursor-agent --yolo` (script operand) or `bash -lc 'cursor-agent'`.
    if argv.len() >= 2
        && t.shells.iter().any(|s| s == base(&argv[0]))
        && matches!(base(&argv[0]), "sh" | "bash" | "zsh" | "dash" | "ksh")
    {
        let mut i = 1;
        while i < argv.len() {
            let a = &argv[i];
            let low = a.to_ascii_lowercase();
            if low == "--" {
                i += 1;
                continue;
            }
            if let Some(long) = low.strip_prefix("--") {
                // `--login` and friends take no value; `--rcfile`/`--init-file` take one.
                i += if long == "rcfile" || long == "init-file" { 2 } else { 1 };
                continue;
            }
            if low.len() > 1 && low.starts_with('-') {
                if low == "-o" {
                    i += 2;
                    continue;
                }
                if low.contains('c') && i + 1 < argv.len() {
                    // `-c`/`-lc`/`-ic`/`-lic <cmd>`: only a known agent word claims the shell.
                    if let Some(words) = cmd_words(&argv[i + 1]) {
                        for w in words.iter().filter(|w| !w.starts_with('-')) {
                            if w.contains('/') || w.contains('\\') {
                                if let Some((key, e)) = find_agent_in_path(t, w) {
                                    return shown(key, e, None, false, true);
                                }
                            } else if let Some((key, e)) = find_agent_segment(t, base(w)) {
                                return shown(key, e, None, false, true);
                            }
                        }
                    }
                    break;
                }
                i += 1;
                continue;
            }
            // First non-flag operand: the script the shell runs.
            if a.contains('/') || a.contains('\\') {
                if let Some((key, e)) = find_agent_in_path(t, a) {
                    return shown(key, e, None, false, true);
                }
            } else if let Some((key, e)) = find_agent_segment(t, a) {
                return shown(key, e, None, false, true);
            }
            break;
        }
    }
    let Some(first) = argv.first().map(|a| base(a)) else {
        return shown("shell", t.programs.get("shell").unwrap_or(&Entry::default()), None, true, false);
    };
    // `node .../vite.js dev`, `npx vite`, `uv run pytest`: the program they run, when it's known.
    if t.interpreters.iter().any(|i| i == first) {
        for arg in argv[1..].iter().filter(|a| !a.starts_with('-')) {
            // A script's name without its extension (`vite.js`), never a module path (`http.server`).
            let name = base(arg);
            let stem = [".js", ".mjs", ".cjs", ".ts", ".py", ".rb"].iter().find_map(|x| name.strip_suffix(x)).unwrap_or(name);
            if let Some((key, e)) = find_with_real(t, stem).filter(|(k, _)| !t.interpreters.iter().any(|i| i == k)) {
                return shown(key, e, None, false, is_agent_entry(key, e));
            }
            if (arg.contains('/') || arg.contains('\\'))
                && let Some((key, e)) = find_agent_in_path(t, arg)
            {
                return shown(key, e, None, false, true);
            }
        }
        // Bundled interpreters shipped inside an agent's own version directory
        // (e.g. `...\cursor-agent\versions\<ver>\node.exe`).
        if (argv[0].contains('/') || argv[0].contains('\\'))
            && let Some((key, e)) = find_agent_in_path(t, &argv[0])
        {
            return shown(key, e, None, false, true);
        }
    }
    if let Some((key, e)) = find_with_real(t, first) {
        return shown(key, e, None, false, is_agent_entry(key, e));
    }
    if !t.shells.iter().any(|s| s == first)
        && (argv[0].contains('/') || argv[0].contains('\\'))
        && let Some((key, e)) = find_agent_in_path(t, &argv[0])
    {
        return shown(key, e, None, false, true);
    }
    if t.shells.iter().any(|s| s == first) {
        return shown("shell", t.programs.get("shell").unwrap_or(&Entry::default()), Some(first), true, false);
    }
    let mut e = t.programs.get("program").cloned().unwrap_or_default();
    e.tile = Some(hash_color(first).into());
    e.color = Some("#ffffff".into());
    shown("program", &e, Some(first), false, false)
}

fn shown(key: &str, e: &Entry, name: Option<&str>, shell: bool, agent: bool) -> Value {
    json!({
        "key": key,
        "name": name.map(str::to_owned).or_else(|| e.name.clone()).unwrap_or_else(|| key.to_owned()),
        "icon": e.icon,
        "tint": e.tint.unwrap_or(true),
        "tile": e.tile,
        "color": e.color,
        "shell": shell,
        "agent": agent,
        "pairCapable": e.pair_capable.unwrap_or(false),
    })
}

/// A color for a program nobody listed, the same every time.
fn hash_color(s: &str) -> &'static str {
    const PALETTE: [&str; 8] = ["#6d5bd0", "#2f80ed", "#0f9d8a", "#d9822b", "#c2417d", "#3a7d44", "#8a5a44", "#4e5d94"];
    let h = s.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    PALETTE[(h % PALETTE.len() as u32) as usize]
}

#[cfg(test)]
#[path = "programs_tests.rs"]
mod tests;
