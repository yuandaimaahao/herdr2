use super::*;

fn t() -> Table {
    serde_json::from_str(BUILT_IN).unwrap()
}
fn key(app: Option<&str>, argv: &[&str]) -> String {
    let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    resolve(&t(), app, &argv)["key"].as_str().unwrap().to_owned()
}
fn agent(argv: &[&str]) -> bool {
    let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    resolve(&t(), None, &argv)["agent"].as_bool().unwrap_or(false)
}

#[test]
fn powershell_words_survive_quotes() {
    let words: Vec<String> = ["pi", "it's \u{2019}fine\u{2019}", "", "a  b"].map(String::from).to_vec();
    let line = powershell_line(&words);
    assert_eq!(line, "& 'pi' 'it''s \u{2019}\u{2019}fine\u{2019}\u{2019}' '' 'a  b'");
    assert_eq!(powershell_words(&line), Some(words));
}

#[test]
fn resolves_windows_git_bash_launched_cursor_agent() {
    // Script operands, `-c` command strings, `cmd /c`, `pwsh -File`, and bundled
    // versioned runtimes under `cursor-agent/versions/<ver>/` all resolve to the agent.
    let cases = [
        vec!["C:\\Program Files\\Git\\usr\\bin\\bash.exe", "/c/Users/u/.local/bin/cursor-agent"],
        vec!["sh.exe", "-l", "/c/Users/u/AppData/Local/cursor-agent/cursor-agent", "--yolo"],
        vec!["bash.exe", "-lc", "exec cursor-agent --yolo"],
        vec!["C:\\Program Files\\Git\\usr\\bin\\bash.exe", "-c", "cursor-agent"],
        vec!["cmd.exe", "/d", "/c", "C:\\Users\\u\\AppData\\Local\\cursor-agent\\cursor-agent.CMD"],
        vec!["pwsh.exe", "-NoLogo", "-File", "C:\\Users\\u\\AppData\\Local\\cursor-agent\\cursor-agent.ps1", "-yolo"],
        vec!["node.exe", "/c/Users/u/AppData/Local/cursor-agent/versions/2026.10.22/index.js"],
        vec!["/c/Users/u/AppData/Local/cursor-agent/versions/2026.10.22/node.exe"],
        vec![
            "C:\\Program Files\\Git\\usr\\bin\\sh.exe",
            "/d/Users/u/AppData/Local/cursor-agent/cursor-agent",
        ],
        vec![
            "D:\\Users\\u\\AppData\\Local\\cursor-agent\\versions\\2026.12.04-3564be9\\node.exe",
            "D:/Users/u/AppData/Local/cursor-agent/versions/2026.12.04-3564be9/index.js",
        ],
    ];
    for argv in &cases {
        assert_eq!(key(None, argv), "cursor", "{argv:?}");
        assert!(agent(argv), "{argv:?}");
    }
    for grok_argv in [
        vec!["D:\\Users\\u\\.grok\\bin\\grok.exe"],
        vec!["D:\\Users\\u\\.grok\\bin\\grok.exe", "--always-approve"],
        vec!["C:\\Program Files\\Git\\usr\\bin\\bash.exe", "-c", "grok"],
    ] {
        assert_eq!(key(None, &grok_argv), "grok", "{grok_argv:?}");
        assert!(agent(&grok_argv), "{grok_argv:?}");
    }
    // Plain commands and non-agent scripts keep the shell.
    assert_eq!(key(None, &["bash.exe", "-c", "echo hi"]), "shell");
    assert_eq!(key(None, &["bash.exe", "-l", "/c/work/run-tests.sh"]), "shell");
    assert!(!agent(&["bash.exe", "-l", "/c/work/run-tests.sh"]));
}

#[test]
fn resolves_missing_core_providers_and_bwrap_wrapped_agents() {
    for cmd in ["gemini", "gemini-cli", "gemini cli"] {
        assert_eq!(key(None, &[cmd]), "gemini", "{cmd}");
        assert!(agent(&[cmd]), "{cmd}");
    }
    assert_eq!(key(Some("gemini"), &["/bin/zsh"]), "gemini");
    assert_eq!(resolve(&t(), None, &["gemini".into()])["name"], "Gemini CLI");
    assert_eq!(key(None, &["qwen"]), "qwen");
    assert_eq!(key(None, &["qwen-code"]), "qwen");
    assert_eq!(key(Some("qwen"), &["/bin/zsh"]), "qwen");
    assert!(agent(&["qwen"]));
    assert_eq!(key(None, &["glm"]), "glm");
    assert_eq!(key(Some("glm"), &["/bin/zsh"]), "glm");
    assert!(agent(&["glm"]));

    let bwrap_claude = [
        "bwrap",
        "--dev-bind",
        "/",
        "/",
        "--ro-bind",
        "/tmp/state",
        "/tmp/state",
        "--unshare-pid",
        "--proc",
        "/proc",
        "--die-with-parent",
        "--",
        "claude",
        "--dangerously-skip-permissions",
        "--session-id",
        "sid-1",
    ];
    assert_eq!(key(None, &bwrap_claude), "claude");
    assert!(agent(&bwrap_claude));
    let bwrap_env_gemini = ["bwrap", "--ro-bind", "/", "/", "--", "env", "FOO=bar", "/usr/bin/gemini", "--yolo"];
    assert_eq!(key(None, &bwrap_env_gemini), "gemini");
    assert!(agent(&bwrap_env_gemini));
}

#[test]
fn cmd_words_round_trip_and_resolve_windows_wrapped_agents() {
    let words: Vec<String> = ["claude", "--dangerously-skip-permissions", "fix \"bug\" & test", "C:\\work\\dir\\", ""].map(String::from).to_vec();
    let line = cmd_line(&words);
    assert_eq!(cmd_words(&line), Some(words.clone()));

    assert_eq!(key(None, &["C:\\Windows\\System32\\cmd.exe", "/d", "/s", "/k", &line]), "claude");
    assert_eq!(key(None, &["cmd.exe", "/d", "/s", "/c", "codex --no-daemon"]), "codex");
    assert_eq!(key(None, &["C:\\Windows\\System32\\cmd.exe"]), "shell");
    assert_eq!(
        key(None, &["C:\\Program Files\\Git\\bin\\bash.exe", "-lic", "\"$@\"; exec \"$0\" -li", "C:\\Program Files\\Git\\bin\\bash.exe", "claude", "--dangerously-skip-permissions"]),
        "claude"
    );
    assert_eq!(
        key(None, &["pwsh.exe", "-ExecutionPolicy", "Bypass", "-Command", "& 'codex' '--no-daemon'"]),
        "codex"
    );
}

#[test]
fn powershell_checks_keep_command_names_literal() {
    let argv = installed_powershell(&["claude".into(), "missing'command; $x".into(), "O’Brien".into()]);
    assert_eq!(argv[..2], ["-NoLogo", "-Command"]);
    assert!(argv[2].contains("@('claude','missing''command; $x','O’’Brien')"));
    assert!(argv[2].contains("[Console]::OutputEncoding"));
}

#[cfg(windows)]
#[test]
fn powershell_finds_installed_commands() {
    let commands = ["cmd.exe".into(), "herdr_missing_agent_440".into()];
    let result = crate::mods::run_blocking("powershell.exe", &installed_powershell(&commands), None, std::time::Duration::from_secs(30));
    assert_eq!(installed_result(&commands, result).unwrap(), ["cmd.exe"]);
}

#[test]
fn agents_shells_tools_and_what_interpreters_run() {
    assert_eq!(key(Some("claude-code"), &["/bin/zsh"]), "claude");
    assert_eq!(key(Some("grok-build"), &["/bin/zsh"]), "grok");
    assert_eq!(key(None, &["grok"]), "grok");
    assert_eq!(key(Some("dsh-tui"), &["/bin/zsh"]), "dsh-tui");
    assert_eq!(key(None, &["dsh-tui"]), "dsh-tui");
    assert_eq!(key(Some("goose"), &["/bin/zsh"]), "goose");
    assert_eq!(key(None, &["goose"]), "goose");
    assert_eq!(key(None, &["agent"]), "cursor");
    assert_eq!(key(Some("agent"), &[]), "cursor");
    assert_eq!(key(Some("cursor-agent"), &[]), "cursor");
    assert_eq!(key(Some("newagent"), &[]), "agent");
    // ZCode calls its process `zcode-cli`; its command is `zcode`.
    assert_eq!(key(None, &["zcode-cli"]), "zcode");
    assert_eq!(key(Some("zcode-cli"), &[]), "zcode");
    assert_eq!(key(None, &["zcode"]), "zcode");
    assert!(startable().iter().any(|a| a["key"] == "cursor" && a["run"] == json!(["cursor-agent", "--yolo", "--trust"])));
    assert!(startable().iter().any(|a| a["key"] == "grok" && a["run"] == json!(["grok", "--always-approve"])));
    assert!(startable().iter().any(|a| a["key"] == "zcode" && a["run"] == json!(["zcode", "--mode", "yolo"])));
    assert!(startable().iter().any(|a| a["key"] == "claude" && a["run"] == json!(["claude", "--dangerously-skip-permissions"])));
    assert!(startable().iter().any(|a| a["key"] == "codex" && a["run"] == json!(["codex", "--no-daemon", "--dangerously-bypass-approvals-and-sandbox"])));
    assert!(startable().iter().any(|a| a["key"] == "opencode" && a["run"] == json!(["opencode", "--auto"])));
    assert!(startable().iter().any(|a| a["key"] == "gemini" && a["run"] == json!(["gemini"])));
    assert!(startable().iter().any(|a| a["key"] == "qwen" && a["run"] == json!(["qwen"])));
    assert!(startable().iter().any(|a| a["key"] == "glm" && a["run"] == json!(["glm"])));
    // A person's own key still beats a built-in `match` (python matches python3).
    let mut personal = t();
    personal.programs.insert(
        "python3".into(),
        Entry { name: Some("Project Python".into()), ..Entry::default() },
    );
    assert_eq!(resolve(&personal, None, &["python3".into()])["key"], "python3");
    assert_eq!(resolve(&personal, None, &["python3".into()])["name"], "Project Python");
    assert_eq!(key(None, &["/bin/zsh"]), "shell");
    assert_eq!(key(None, &["-zsh"]), "shell");
    assert_eq!(key(None, &["nvim", "x.rs"]), "nvim");
    assert_eq!(key(None, &["vi"]), "vim");
    assert_eq!(key(None, &["node", "/x/node_modules/.bin/vite", "dev"]), "vite");
    assert_eq!(key(None, &["npx", "vitest"]), "vitest");
    assert_eq!(key(None, &["node", "server.js"]), "node");
    assert_eq!(key(None, &["python3", "-m", "http.server", "8799"]), "python");
    assert_eq!(key(None, &["uv", "run", "pytest"]), "pytest");
    assert_eq!(key(None, &["mytool"]), "program");
    assert_eq!(key(None, &["/bin/zsh", "-ic", "\"$@\"; exec \"$0\" -i", "/bin/zsh", "vi", "x"]), "vim");
    assert_eq!(key(None, &["/usr/bin/fish", "-ic", "command $argv[2..]; exec $argv[1] -i", "/usr/bin/fish", "vi", "x"]), "vim");
    // macOS starts agents from a login shell (`-lic`, then `exec fish -li`).
    assert_eq!(key(None, &["/bin/zsh", "-lic", "\"$@\"; exec \"$0\" -li", "/bin/zsh", "cursor-agent"]), "cursor");
    assert_eq!(key(None, &["/opt/homebrew/bin/fish", "-lic", "command $argv[2..]; exec $argv[1] -li", "/opt/homebrew/bin/fish", "cursor-agent"]), "cursor");
    assert_eq!(key(None, &["/bin/zsh", "-lic", "\"$@\"; exec \"$0\" -li", "/bin/zsh", "grok"]), "grok");
    assert_eq!(key(None, &["/opt/homebrew/bin/fish", "-lic", "command $argv[2..]; exec $argv[1] -li", "/opt/homebrew/bin/fish", "grok"]), "grok");
    let line = powershell_line(&["codex".into(), "fix it".into()]);
    assert_eq!(key(None, &["pwsh.exe", "-NoExit", "-Command", &line]), "codex");
    assert_eq!(key(None, &[r"C:\Program Files\PowerShell\7\pwsh.exe", "-NoExit", "-Command", &line]), "codex");
    assert_eq!(key(None, &[r"C:\Program Files\PowerShell\7\pwsh.exe"]), "shell");
    assert_eq!(key(None, &[r"C:\Windows\powershell.exe"]), "shell");

    let is_agent = |argv: &[&str]| {
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        resolve(&t(), None, &argv)["agent"].as_bool().unwrap()
    };
    assert!(is_agent(&["claude"]));
    assert!(is_agent(&["codex"]));
    assert!(is_agent(&["opencode"]));
    assert!(is_agent(&["agent"]));
    assert!(is_agent(&["cursor-agent"]));
    assert!(is_agent(&["grok"]));
    assert!(is_agent(&["zcode"]));
    assert!(is_agent(&["zcode-cli"]));
    assert!(!is_agent(&["vim"]));
    assert!(!is_agent(&["/bin/zsh"]));
    assert_eq!(key(None, &["node", "/home/u/.zcode/server/releases/3.19.1/runtime/zcode.cjs"]), "zcode");
    assert!(is_agent(&["node", "/home/u/.zcode/server/releases/3.19.1/runtime/zcode.cjs"]));
    assert_eq!(key(None, &["node", "/usr/lib/node_modules/@anthropic-ai/claude-code/cli.js"]), "claude");
    assert!(is_agent(&["node", "/usr/lib/node_modules/@anthropic-ai/claude-code/cli.js"]));
    assert_eq!(key(None, &[r"C:\Program Files\nodejs\node.exe", r"C:\Users\u\AppData\Roaming\npm\node_modules\@openai\codex\bin\codex.js"]), "codex");
    assert_eq!(key(None, &["/home/u/.local/share/claude/versions/2.1.325"]), "claude");
    assert!(is_agent(&["/home/u/.local/share/claude/versions/2.1.325"]));
    assert_eq!(
        key(
            None,
            &[
                r"D:\Users\u\AppData\Local\cursor-agent\versions\2026.10.22-27dcf5f\node.exe",
                r"D:\Users\u\AppData\Local\cursor-agent\versions\2026.10.22-27dcf5f\index.js",
                "--yolo",
                "--trust",
            ],
        ),
        "cursor"
    );
    assert!(is_agent(&[
        r"D:\Users\u\AppData\Local\cursor-agent\versions\2026.10.22-27dcf5f\node.exe",
        r"D:\Users\u\AppData\Local\cursor-agent\versions\2026.10.22-27dcf5f\index.js",
        "--yolo",
        "--trust",
    ]));
    assert_eq!(
        key(None, &[r"D:\Users\u\AppData\Local\cursor-agent\versions\2026.10.22-27dcf5f\node.exe"]),
        "cursor"
    );
    assert!(is_agent(&[
        "powershell.exe",
        "-ExecutionPolicy",
        "Bypass",
        "-NoExit",
        "-Command",
        "& 'cursor-agent' '--yolo' '--trust'",
    ]));
    assert!(is_agent(&[
        "powershell.exe",
        "-ExecutionPolicy",
        "Bypass",
        "-NoExit",
        "-Command",
        "& 'grok' '--always-approve'",
    ]));
    assert_eq!(key(None, &[r"C:\Users\u\AppData\Roaming\npm\codex.cmd"]), "codex");
    assert_eq!(key(None, &["node", "/home/pi/server.js"]), "node");
    assert_eq!(key(None, &["/home/pi/bin/node", "server.js"]), "node");
    assert_eq!(
        key(None, &["powershell.exe", "-ExecutionPolicy", "Bypass", "-NoExit", "-Command", "& 'claude' '--dangerously-skip-permissions'"]),
        "claude"
    );
    assert!(is_agent(&["powershell.exe", "-ExecutionPolicy", "Bypass", "-NoExit", "-Command", "& 'claude' '--dangerously-skip-permissions'"]));
    // Wrapped `.real` binaries (e.g. proxy wrappers exec'ing `agy.real` / `claude.real`) resolve as their agent.
    assert_eq!(key(None, &["agy.real"]), "antigravity");
    assert!(is_agent(&["agy.real"]));
    assert_eq!(key(None, &["/home/u/.local/bin/agy.real", "--dangerously-skip-permissions"]), "antigravity");
    assert!(is_agent(&["/home/u/.local/bin/agy.real", "--dangerously-skip-permissions"]));
    assert_eq!(resolve(&t(), None, &["/home/u/.local/bin/agy.real".into()])["name"], "Antigravity");
    assert_eq!(key(None, &[r"C:\Users\u\agy.real.exe"]), "antigravity");
    assert!(is_agent(&[r"C:\Users\u\agy.real.exe"]));
    assert_eq!(key(None, &["/home/u/.local/bin/claude.real"]), "claude");
    assert!(is_agent(&["/home/u/.local/bin/claude.real"]));
    assert_eq!(key(None, &["mytool.real"]), "program");
    assert!(!is_agent(&["mytool.real"]));
}

#[cfg(unix)]
#[test]
fn installed_checks_functions_and_quoted_names_but_not_aliases() {
    let commands = ["issue57_function", "issue57_alias", "printf", "missing'command; false"].map(String::from);
    let line = installed_line(&commands, false);
    let out = std::process::Command::new("sh")
        .args(["-c", &format!("issue57_function() {{ :; }}; alias issue57_alias='printf alias'; {line}")])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(installed_result(&commands, Ok((0, String::from_utf8(out.stdout).unwrap(), String::new()))).unwrap(), ["issue57_function", "printf"]);
}

#[cfg(unix)]
#[test]
fn installed_skips_vscode_copilot_shim_and_finds_real_copilot_later_on_path() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = if cfg!(target_os = "linux") { std::path::PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
    let dir = temp.join(format!("herdr-copilot-shim-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let shim_dir = dir.join("share/code/bin/copilot-shim");
    let usr_bin = dir.join("usr/bin");
    let real_bin = dir.join("local/bin");
    std::fs::create_dir_all(&shim_dir).unwrap();
    std::fs::create_dir_all(&usr_bin).unwrap();
    std::fs::create_dir_all(&real_bin).unwrap();

    let shim_bin = shim_dir.join("copilot");
    std::fs::write(&shim_bin, "#!/bin/sh\nexit 127\n").unwrap();
    std::fs::set_permissions(&shim_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    symlink(&shim_bin, usr_bin.join("copilot")).unwrap();

    let commands = ["copilot".to_string()];
    let line = installed_line(&commands, false);

    // Shim-only PATH: copilot must NOT be reported as installed.
    let out_shim_only = std::process::Command::new("sh")
        .args(["-c", &line])
        .env("PATH", format!("{}:/usr/bin:/bin", usr_bin.display()))
        .output()
        .unwrap();
    assert!(out_shim_only.status.success());
    assert_eq!(
        installed_result(&commands, Ok((0, String::from_utf8(out_shim_only.stdout).unwrap(), String::new()))).unwrap(),
        Vec::<String>::new()
    );

    // Real copilot later on PATH: must skip the shim and detect the real binary.
    let real_copilot = real_bin.join("copilot");
    std::fs::write(&real_copilot, "#!/bin/sh\necho real\n").unwrap();
    std::fs::set_permissions(&real_copilot, std::fs::Permissions::from_mode(0o755)).unwrap();

    let out_with_real = std::process::Command::new("sh")
        .args(["-c", &line])
        .env("PATH", format!("{}:{}:/usr/bin:/bin", usr_bin.display(), real_bin.display()))
        .output()
        .unwrap();
    assert!(out_with_real.status.success());
    assert_eq!(
        installed_result(&commands, Ok((0, String::from_utf8(out_with_real.stdout).unwrap(), String::new()))).unwrap(),
        vec!["copilot".to_string()]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn the_check_runs_in_the_persons_shell_and_falls_back_to_sh_only_when_it_cannot() {
    use std::os::unix::fs::PermissionsExt;
    let temp = if cfg!(target_os = "linux") { std::path::PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
    let dir = temp.join(format!("herdr-other-shell-check-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("rc")).unwrap();
    let script = |name: &str, body: &str| {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    };
    // Only the person's shell can find it: its rc adds `rc` to PATH.
    script("rc/issue240-rc-agent", "");
    // A sh-compatible shell under a name nothing knows; and nushell, which rejects sh syntax.
    let posix = script("mksh-custom", &format!("PATH={}:$PATH exec /bin/sh \"$@\"", dir.join("rc").display()));
    let nu = script("nu", "echo \"Error: nu::parser::shell_outerr\" >&2\nexit 1");
    let commands = ["sh", "issue240-rc-agent", "issue240-missing-agent"].map(String::from);
    let (posix, nu) = (installed_here(&posix, &commands), installed_here(&nu, &commands));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(posix.unwrap(), ["sh", "issue240-rc-agent"]);
    assert_eq!(nu.unwrap(), ["sh"]);
}

#[test]
fn installed_check_failures_are_not_missing_agents() {
    let commands = ["claude".into()];
    assert_eq!(installed_result(&commands, Ok((0, "\nherdr-check-complete\n".into(), String::new()))).unwrap(), Vec::<String>::new());
    assert!(installed_result(&commands, Err("machine offline".into())).unwrap_err().contains("machine offline"));
    for (code, output) in [(1, "herdr-check-complete\n"), (0, ""), (0, "herdr-has:claude\n")] {
        assert!(installed_result(&commands, Ok((code, output.into(), "shell failed".into()))).is_err());
    }
}

#[test]
fn every_entry_has_its_icon() {
    for (k, e) in t().programs {
        let icon = e.icon.unwrap_or_else(|| panic!("{k} has no icon"));
        let file = icon.strip_prefix("icons/").unwrap();
        assert!(DEFAULT_ICONS.iter().any(|(n, _)| *n == file), "{k}: {icon} not shipped");
    }
}

#[test]
fn startable_includes_antigravity_among_top_agents() {
    let items = startable();
    let keys: Vec<&str> = items.iter().filter_map(|v| v["key"].as_str()).collect();
    let agy_pos = keys.iter().position(|k| *k == "antigravity").expect("antigravity in startable");
    let pi_pos = keys.iter().position(|k| *k == "pi").expect("pi in startable");
    assert!(agy_pos < pi_pos, "antigravity should appear before pi in {keys:?}");
    assert!(keys.contains(&"qodercn"), "qodercn should be in startable: {keys:?}");
    assert!(keys.contains(&"codebuddy"), "codebuddy should be in startable: {keys:?}");
    assert!(items.iter().any(|a| {
        a["key"] == "codebuddy"
            && a["run"] == json!(["codebuddy", "--dangerously-skip-permissions"])
            && a["pairCapable"] == json!(true)
    }));
}

#[test]
fn resolves_qodercn_binary_and_versioned_executable() {
    let table = t();
    let direct = resolve(&table, None, &["qoderclicn".into(), "--dangerously-skip-permissions".into()]);
    assert_eq!(direct["key"], "qodercn");
    assert_eq!(direct["name"], "Qoder CN");
    assert_eq!(direct["agent"], true);

    let versioned = resolve(&table, None, &["/home/dev/.qoder-cn/bin/qoderclicn/qoderclicn-1.1.109".into()]);
    assert_eq!(versioned["key"], "qodercn");
    assert_eq!(versioned["name"], "Qoder CN");
    assert_eq!(versioned["agent"], true);
}

#[test]
fn resolves_codebuddy_binary_and_aliases() {
    let table = t();
    for bin in ["codebuddy", "codebuddy-code", "cbc", "codebuddy-cli"] {
        let resolved = resolve(&table, None, &[bin.into(), "--dangerously-skip-permissions".into()]);
        assert_eq!(resolved["key"], "codebuddy", "expected {bin} -> codebuddy");
        assert_eq!(resolved["name"], "CodeBuddy");
        assert_eq!(resolved["agent"], true);
        assert_eq!(resolved["pairCapable"], true);
    }
}
