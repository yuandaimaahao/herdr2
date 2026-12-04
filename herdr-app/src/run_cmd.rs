//! `herdr2 run [options] [--] <command> [args...]`: launch a command in a visible
//! split pane or tab (with optional `--ratio`, `--focus false`, `--keep-open`),
//! and with `--wait` block until the command finishes and exit with its exact status.

use serde_json::{Value, json};
use std::io::Write as _;

const RUN_HELP: &str = "\
herdr2 run: start a command in a visible split pane or tab, optionally waiting for its exit code.

Usage:
  herdr2 run [options] [--] <command> [args...]

Options:
  --place <tab|right|down|left|up>   Where to place the terminal (default: tab)
  --split <right|down|left|up|below|above>
                                     Place beside an existing pane (alias for --place)
  -b, --pane <pane_id>               Anchor pane ID for splits (default: focused pane)
  --ratio <5..95>                    Percentage of the split given to the new pane (default: 50)
  -c, --cwd, --folder <dir>          Working directory for the command
  --name, --label <text>             Display name for the tab/terminal
  --shell <shell|none>               Shell to run through (\"none\" runs command directly)
  --focus [true|false] / --no-focus  Focus the new pane/tab (default: true)
  --keep-open                        Keep the pane open on screen after the command exits
  --wait                             Wait for the command to exit and return its exit status
  --json                             Format creation result as compact/pretty JSON
  -h, --help                         Show this help
";

#[derive(Clone, Debug, PartialEq)]
pub struct RunParsed {
    pub place: String,
    pub pane: Option<String>,
    pub ratio: Option<f64>,
    pub folder: Option<String>,
    pub name: Option<String>,
    pub shell: Option<String>,
    pub focus: bool,
    pub keep_open: bool,
    pub wait: bool,
    pub json_flag: bool,
    pub argv: Vec<String>,
}

fn normalize_place(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "tab" => Ok("tab".into()),
        "right" => Ok("right".into()),
        "left" => Ok("left".into()),
        "down" | "below" => Ok("down".into()),
        "up" | "above" => Ok("up".into()),
        other => Err(format!(
            "invalid place/split direction {other:?} (expected \"right\", \"down\"/\"below\", \"left\", \"up\"/\"above\", or \"tab\")"
        )),
    }
}

fn parse_ratio(raw: &str) -> Result<f64, String> {
    let val: f64 = raw
        .trim()
        .parse()
        .map_err(|_| format!("--ratio must be a number between 5 and 95, got {raw:?}"))?;
    if !val.is_finite() || !(5.0..=95.0).contains(&val) {
        return Err(format!("--ratio must be between 5 and 95, got {raw}"));
    }
    Ok(val)
}

fn parse_bool(flag: &str, raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(format!("{flag} expects true or false, got {raw:?}")),
    }
}

pub fn parse_run_args(args: &[String]) -> Result<Option<RunParsed>, String> {
    if args.is_empty() {
        return Err("missing command (usage: herdr2 run [options] -- <command> [args...])".into());
    }
    let mut place = String::from("tab");
    let mut pane = None;
    let mut ratio = None;
    let mut folder = None;
    let mut name = None;
    let mut shell = None;
    let mut focus = true;
    let mut keep_open = false;
    let mut wait = false;
    let mut json_flag = false;
    let mut cmd_start: Option<usize> = None;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            cmd_start = Some(i + 1);
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            cmd_start = Some(i);
            break;
        }
        if matches!(arg, "-h" | "--help") {
            return Ok(None);
        }
        let (flag, inline_val) = match arg.split_once('=') {
            Some((f, v)) if arg.starts_with("--") => (f, Some(v)),
            _ => (arg, None),
        };
        let mut take_val = |flag_name: &str| -> Result<String, String> {
            if let Some(v) = inline_val {
                Ok(v.to_owned())
            } else {
                i += 1;
                args.get(i)
                    .cloned()
                    .ok_or_else(|| format!("{flag_name} requires a value"))
            }
        };

        match flag {
            "--place" => place = normalize_place(&take_val("--place")?)?,
            "--split" => {
                let raw = take_val("--split")?;
                let norm = normalize_place(&raw)?;
                if norm == "tab" {
                    return Err("--split requires a direction (\"right\", \"down\"/\"below\", \"left\", or \"up\"/\"above\")".into());
                }
                place = norm;
            }
            "-b" | "--pane" | "--block" => pane = Some(take_val(flag)?),
            "--ratio" => ratio = Some(parse_ratio(&take_val("--ratio")?)?),
            "-c" | "--cwd" | "--folder" => folder = Some(take_val(flag)?),
            "--name" | "--label" => name = Some(take_val(flag)?),
            "--shell" => shell = Some(take_val("--shell")?),
            "--no-focus" => {
                if inline_val.is_some() {
                    return Err("--no-focus takes no value".into());
                }
                focus = false;
            }
            "--focus" => {
                if let Some(v) = inline_val {
                    focus = parse_bool("--focus", v)?;
                } else if let Some(next) = args.get(i + 1)
                    && matches!(
                        next.to_ascii_lowercase().as_str(),
                        "true" | "false" | "1" | "0"
                    )
                {
                    i += 1;
                    focus = parse_bool("--focus", next)?;
                } else {
                    focus = true;
                }
            }
            "--keep-open" => {
                keep_open = match inline_val {
                    Some(v) => parse_bool("--keep-open", v)?,
                    None => true,
                };
            }
            "--wait" => {
                wait = match inline_val {
                    Some(v) => parse_bool("--wait", v)?,
                    None => true,
                };
            }
            "--json" => {
                json_flag = match inline_val {
                    Some(v) => parse_bool("--json", v)?,
                    None => true,
                };
            }
            other => {
                return Err(format!(
                    "unknown option {other:?} (see `herdr2 run --help`)"
                ));
            }
        }
        i += 1;
    }

    let argv: Vec<String> = cmd_start
        .map(|idx| args[idx..].to_vec())
        .unwrap_or_default();
    if argv.is_empty() || argv[0].is_empty() {
        return Err(
            "missing command after options (usage: herdr2 run [options] -- <command> [args...])"
                .into(),
        );
    }
    if ratio.is_some() && place == "tab" {
        return Err(
            "--ratio requires a split placement (--place right|down|left|up or --split <dir>)"
                .into(),
        );
    }

    Ok(Some(RunParsed {
        place,
        pane,
        ratio,
        folder,
        name,
        shell,
        focus,
        keep_open,
        wait,
        json_flag,
        argv,
    }))
}

pub fn build_terminal_open_args(parsed: &RunParsed) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("place".into(), json!(parsed.place));
    map.insert("argv".into(), json!(parsed.argv));
    map.insert("focus".into(), json!(parsed.focus));
    map.insert("one_shot".into(), json!(true));
    if parsed.keep_open {
        map.insert("keep_open".into(), json!(true));
    }
    if let Some(ref p) = parsed.pane {
        map.insert("pane".into(), json!(p));
    }
    if let Some(r) = parsed.ratio {
        map.insert("ratio".into(), json!(r));
    }
    if let Some(ref f) = parsed.folder {
        map.insert("folder".into(), json!(f));
    }
    if let Some(ref n) = parsed.name {
        map.insert("name".into(), json!(n));
    }
    if let Some(ref s) = parsed.shell {
        map.insert("shell".into(), json!(s));
    }
    Value::Object(map)
}

pub fn exit_status_from_terminal(wait_res: Option<&Value>, term_rec: Option<&Value>) -> i32 {
    let code = wait_res
        .and_then(|v| v.get("exit_code"))
        .and_then(Value::as_i64)
        .or_else(|| {
            term_rec
                .and_then(|v| v.get("exit_code"))
                .and_then(Value::as_i64)
        });
    if let Some(c) = code {
        return c.clamp(0, 255) as i32;
    }
    let sig = wait_res
        .and_then(|v| v.get("signal"))
        .and_then(Value::as_i64)
        .or_else(|| {
            term_rec
                .and_then(|v| v.get("signal"))
                .and_then(Value::as_i64)
        });
    if let Some(s) = sig {
        return (128 + s).clamp(1, 255) as i32;
    }
    1
}

pub fn client(args: &[String]) -> i32 {
    let parsed = match parse_run_args(args) {
        Ok(Some(p)) => p,
        Ok(None) => {
            print!("{RUN_HELP}");
            return 0;
        }
        Err(msg) => {
            eprintln!("herdr2 run: {msg}");
            return 2;
        }
    };

    let open_args = build_terminal_open_args(&parsed);
    let reply =
        match crate::control::send_window_cmd(&json!({ "do": "terminal.open", "args": open_args }))
        {
            Ok(r) => r,
            Err(msg) => {
                eprintln!("herdr2 run: {msg}");
                return 2;
            }
        };
    if let Some(err) = reply.get("error") {
        println!(
            "{}",
            serde_json::to_string_pretty(&reply).unwrap_or_default()
        );
        let _ = err;
        return 1;
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&reply).unwrap_or_default()
    );
    let _ = std::io::stdout().flush();

    if !parsed.wait {
        return 0;
    }

    let Some(terminal) = reply
        .get("terminal")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
    else {
        eprintln!("herdr2 run: window did not return a terminal address");
        return 1;
    };

    wait_for_terminal_exit(&terminal)
}

fn connect_core() -> Result<std::sync::Arc<crate::hc::Core>, String> {
    let configured = crate::settings::load_person().ok().and_then(|p| p.core);
    let bin = crate::core_bin::find(configured.as_deref())
        .ok_or_else(|| "cannot find h2 core binary".to_owned())?;
    crate::core_bin::use_core(bin);
    crate::hc::Core::connect().map_err(|e| format!("cannot connect to h2 core: {e:#}"))
}

fn wait_for_terminal_exit(terminal: &str) -> i32 {
    let core = match connect_core() {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("herdr2 run: {msg}");
            return 1;
        }
    };

    loop {
        if let Ok(rec) = core.call("terminal.get", json!({ "terminal": terminal }))
            && rec.get("state").and_then(Value::as_str) == Some("finished")
        {
            return exit_status_from_terminal(None, Some(&rec));
        }

        match core.call(
            "terminal.wait",
            json!({ "terminal": terminal, "timeout": 60.0 }),
        ) {
            Ok(wait_res) => {
                if wait_res.get("reason").and_then(Value::as_str) == Some("exit") {
                    let rec = core
                        .call("terminal.get", json!({ "terminal": terminal }))
                        .ok();
                    return exit_status_from_terminal(Some(&wait_res), rec.as_ref());
                }
            }
            Err(e) => {
                if crate::hc::error_kind(&e) == Some("not_found") {
                    return 0;
                }
                // Transient core reconnect while core restarts: retry briefly.
                std::thread::sleep(std::time::Duration::from_millis(250));
                if let Ok(reconnected) = connect_core() {
                    return wait_for_terminal_exit_with(&reconnected, terminal);
                }
                eprintln!("herdr2 run: wait failed for {terminal}: {e:#}");
                return 1;
            }
        }
    }
}

fn wait_for_terminal_exit_with(core: &crate::hc::Core, terminal: &str) -> i32 {
    loop {
        if let Ok(rec) = core.call("terminal.get", json!({ "terminal": terminal }))
            && rec.get("state").and_then(Value::as_str) == Some("finished")
        {
            return exit_status_from_terminal(None, Some(&rec));
        }
        match core.call(
            "terminal.wait",
            json!({ "terminal": terminal, "timeout": 60.0 }),
        ) {
            Ok(wait_res) => {
                if wait_res.get("reason").and_then(Value::as_str) == Some("exit") {
                    let rec = core
                        .call("terminal.get", json!({ "terminal": terminal }))
                        .ok();
                    return exit_status_from_terminal(Some(&wait_res), rec.as_ref());
                }
            }
            Err(e) => {
                if crate::hc::error_kind(&e) == Some("not_found") {
                    return 0;
                }
                eprintln!("herdr2 run: wait failed for {terminal}: {e:#}");
                return 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_split_ratio_focus_keep_open_and_wait_flags() {
        let parsed = parse_run_args(&vec_s(&[
            "--place",
            "down",
            "--ratio",
            "25",
            "--focus",
            "false",
            "--keep-open",
            "--wait",
            "--",
            "cargo",
            "test",
            "--all",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(parsed.place, "down");
        assert_eq!(parsed.ratio, Some(25.0));
        assert!(!parsed.focus);
        assert!(parsed.keep_open);
        assert!(parsed.wait);
        assert_eq!(parsed.argv, vec_s(&["cargo", "test", "--all"]));

        // Also accepts `--split=below`, `--ratio=30`, `--no-focus`, and command without `--`.
        let rex_style = parse_run_args(&vec_s(&[
            "--split=below",
            "--ratio=30",
            "-b",
            "p12",
            "--no-focus",
            "--shell=none",
            "make",
            "test",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(rex_style.place, "down");
        assert_eq!(rex_style.pane.as_deref(), Some("p12"));
        assert_eq!(rex_style.ratio, Some(30.0));
        assert!(!rex_style.focus);
        assert_eq!(rex_style.shell.as_deref(), Some("none"));
        assert_eq!(rex_style.argv, vec_s(&["make", "test"]));
    }

    #[test]
    fn rejects_invalid_ratio_or_ratio_on_tab_or_missing_command() {
        assert!(parse_run_args(&vec_s(&["--ratio", "3", "--place", "right", "--", "ls"])).is_err());
        assert!(
            parse_run_args(&vec_s(&["--ratio", "99", "--place", "right", "--", "ls"])).is_err()
        );
        assert!(parse_run_args(&vec_s(&["--ratio", "30", "--", "ls"])).is_err());
        assert!(parse_run_args(&vec_s(&["--wait"])).is_err());
        assert!(parse_run_args(&vec_s(&["--wait", "--"])).is_err());
    }

    #[test]
    fn maps_exit_codes_and_signals_accurately() {
        assert_eq!(
            exit_status_from_terminal(Some(&json!({"exit_code": 0})), None),
            0
        );
        assert_eq!(
            exit_status_from_terminal(Some(&json!({"exit_code": 2})), None),
            2
        );
        assert_eq!(
            exit_status_from_terminal(Some(&json!({"exit_code": null, "signal": 2})), None),
            130
        );
        assert_eq!(
            exit_status_from_terminal(
                Some(&json!({"exit_code": null})),
                Some(&json!({"exit_code": 42}))
            ),
            42
        );
    }
}
