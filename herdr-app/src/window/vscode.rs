//! Jumping from a Herdr2 space or file directly into VS Code (or a configured
//! VS Code-compatible external editor such as `code-insiders`, `cursor`,
//! `windsurf`, or `trae`) across Local, WSL, and Remote-SSH endpoints.

use super::*;
use herdr_proto::endpoints::{EndpointEntry, EndpointKind, EndpointsConfig};
use std::process::Stdio;

#[cfg(test)]
thread_local! {
    pub(super) static TEST_EDITOR_LAUNCHES: RefCell<Option<Vec<(String, Vec<String>)>>> = const { RefCell::new(None) };
}

pub(super) fn editor_url_scheme(editor_cmd: &str) -> &'static str {
    let base = editor_cmd
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(editor_cmd)
        .trim();
    let stem = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".cmd"))
        .or_else(|| base.strip_suffix(".bat"))
        .unwrap_or(base)
        .to_ascii_lowercase();
    match stem.as_str() {
        "code-insiders" => "vscode-insiders",
        "cursor" => "cursor",
        "windsurf" => "windsurf",
        "trae" => "trae",
        "codium" | "vscodium" => "vscodium",
        _ => "vscode",
    }
}

fn ensure_leading_slash(raw: &str) -> String {
    let norm = raw.trim().replace('\\', "/");
    if norm.starts_with('/') {
        norm
    } else {
        format!("/{norm}")
    }
}

/// Percent-encodes a POSIX path for `vscode-remote://<authority>/<path>` while preserving `/`.
pub(super) fn encode_remote_uri_path(raw: &str) -> String {
    let path = ensure_leading_slash(raw);
    let mut out = String::with_capacity(path.len() + 8);
    for &b in path.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':' | b'@');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Converts an endpoint's SSH `target` (`user@host:22`, `devbox`, `ssh://user@host`)
/// into a `vscode-remote://ssh-remote+<authority>` authority component.
pub(super) fn parse_ssh_authority(target: &str, via: bool) -> Result<String, String> {
    if via {
        return Err(
            "cannot open a custom `via` proxy machine directly in VS Code Remote-SSH; configure an ~/.ssh/config Host alias first"
                .to_string(),
        );
    }
    let mut s = target.trim();
    if let Some(rest) = s.strip_prefix("ssh://") {
        s = rest;
    }
    s = s.trim_end_matches('/');
    if s.is_empty() {
        return Err("SSH endpoint has no target host".to_string());
    }
    // Strip standard `:22` port while preserving bare IPv6 or non-standard ports.
    let stripped = if let Some( without_22 ) = s.strip_suffix(":22") {
        if without_22.ends_with(']') || !without_22.contains(':') {
            without_22
        } else {
            s
        }
    } else {
        s
    };
    Ok(stripped.to_string())
}

fn encode_remote_authority(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'+' | b'@' | b':') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(any(windows, test))]
fn decode_wsl_cli_output(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    // `wsl.exe` emits un-BOM'd UTF-16LE on Windows unless `WSL_UTF8=1` is honored.
    if bytes.len() >= 2 && bytes.len() % 2 == 0 && bytes.contains(&0) {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let trimmed = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(trimmed).into_owned()
}

/// Parses `wsl.exe --list --quiet` output; Microsoft WSL guarantees the default
/// distribution is listed on the first non-empty line without localized labels.
#[cfg(any(windows, test))]
pub(super) fn parse_default_wsl_distro_output(bytes: &[u8]) -> Option<String> {
    let text = decode_wsl_cli_output(bytes);
    text.lines()
        .map(|line| line.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}' || c == '\0'))
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

#[cfg(all(windows, not(test)))]
fn detect_default_wsl_distro() -> Option<String> {
    let output = crate::spawn::command("wsl.exe")
        .env("WSL_UTF8", "1")
        .args(["--list", "--quiet"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_default_wsl_distro_output(&output.stdout)
}

#[cfg(any(not(windows), test))]
fn detect_default_wsl_distro() -> Option<String> {
    None
}

/// Resolves the WSL distribution name for a `wsl+<distro>` VS Code remote authority.
///
/// Order:
/// 1. Explicit `entry.distro` from `endpoints.json`
/// 2. Live Windows default distribution via `wsl.exe --list --quiet` (so VS Code
///    matches an already-open `wsl+<distro>` window cleanly)
/// 3. Remote-WSL's built-in `"default"` authority alias (never a hardcoded `"Ubuntu"`,
///    which breaks on `Ubuntu2404`, `Ubuntu-24.04`, `Debian`, etc.)
fn resolve_wsl_distro(entry: &EndpointEntry) -> String {
    if let Some(explicit) = entry
        .distro
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return explicit.to_string();
    }
    detect_default_wsl_distro().unwrap_or_else(|| "default".to_string())
}

pub(super) fn build_vscode_folder_args(
    entry: &EndpointEntry,
    folder: &str,
) -> Result<Vec<String>, String> {
    let trimmed = folder.trim();
    if trimmed.is_empty() {
        return Err("workspace folder path is empty".to_string());
    }
    match entry.kind {
        EndpointKind::Local => Ok(vec![trimmed.to_string()]),
        EndpointKind::Wsl => {
            let distro = encode_remote_authority(&resolve_wsl_distro(entry));
            let uri = format!(
                "vscode-remote://wsl+{distro}{}",
                encode_remote_uri_path(trimmed)
            );
            Ok(vec!["--folder-uri".to_string(), uri])
        }
        EndpointKind::Ssh => {
            let auth = parse_ssh_authority(entry.target.as_deref().unwrap_or(""), entry.via)?;
            let uri = format!(
                "vscode-remote://ssh-remote+{auth}{}",
                encode_remote_uri_path(trimmed)
            );
            Ok(vec!["--folder-uri".to_string(), uri])
        }
    }
}

pub(super) fn build_vscode_file_args(
    entry: &EndpointEntry,
    path: &str,
    is_dir: bool,
    line: Option<u32>,
    column: Option<u32>,
) -> Result<Vec<String>, String> {
    if is_dir {
        return build_vscode_folder_args(entry, path);
    }
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("file path is required".to_string());
    }
    let col = column.unwrap_or(1).max(1);
    match entry.kind {
        EndpointKind::Local => {
            if let Some(ln) = line.filter(|n| *n > 0) {
                Ok(vec!["--goto".to_string(), format!("{trimmed}:{ln}:{col}")])
            } else {
                Ok(vec![trimmed.to_string()])
            }
        }
        EndpointKind::Wsl => {
            let distro = resolve_wsl_distro(entry);
            if let Some(ln) = line.filter(|n| *n > 0) {
                Ok(vec![
                    "--remote".to_string(),
                    format!("wsl+{distro}"),
                    "--goto".to_string(),
                    format!("{}:{ln}:{col}", ensure_leading_slash(trimmed)),
                ])
            } else {
                let encoded_distro = encode_remote_authority(&distro);
                let uri = format!(
                    "vscode-remote://wsl+{encoded_distro}{}",
                    encode_remote_uri_path(trimmed)
                );
                Ok(vec!["--file-uri".to_string(), uri])
            }
        }
        EndpointKind::Ssh => {
            let auth = parse_ssh_authority(entry.target.as_deref().unwrap_or(""), entry.via)?;
            if let Some(ln) = line.filter(|n| *n > 0) {
                Ok(vec![
                    "--remote".to_string(),
                    format!("ssh-remote+{auth}"),
                    "--goto".to_string(),
                    format!("{}:{ln}:{col}", ensure_leading_slash(trimmed)),
                ])
            } else {
                let uri = format!(
                    "vscode-remote://ssh-remote+{auth}{}",
                    encode_remote_uri_path(trimmed)
                );
                Ok(vec!["--file-uri".to_string(), uri])
            }
        }
    }
}

pub(super) fn build_deeplink_uri(
    editor_cmd: &str,
    target: Option<&str>,
    turn: Option<u64>,
    folder: Option<&str>,
) -> Option<String> {
    let target = target
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|t| t.rsplit('/').next().unwrap_or(t));
    if target.is_none() && turn.is_none() {
        return None;
    }
    let scheme = editor_url_scheme(editor_cmd);
    let mut params = Vec::new();
    if let Some(t) = target {
        params.push(format!("target={}", encode_query_component(t)));
    }
    if let Some(n) = turn {
        params.push(format!("turn={n}"));
    }
    if let Some(f) = folder.map(str::trim).filter(|s| !s.is_empty()) {
        params.push(format!("cwd={}", encode_query_component(f)));
    }
    Some(format!(
        "{scheme}://herdr2.herdr2-vscode/open?{}",
        params.join("&")
    ))
}

fn resolve_remote_posix_path(raw_path: &str, base_cwd: Option<&str>) -> String {
    let norm = raw_path.trim().replace('\\', "/");
    if norm.starts_with('/') || norm.starts_with("~/") || norm == "~" {
        return norm;
    }
    if let Some(base) = base_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        let b = base.replace('\\', "/");
        let b = b.trim_end_matches('/');
        return format!("{b}/{}", norm.trim_start_matches("./"));
    }
    norm
}

fn macos_editor_fallbacks(cmd: &str) -> &'static [&'static str] {
    match cmd {
        "code" => &[
            "/usr/local/bin/code",
            "/opt/homebrew/bin/code",
            "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
        ],
        "code-insiders" => &[
            "/usr/local/bin/code-insiders",
            "/opt/homebrew/bin/code-insiders",
            "/Applications/Visual Studio Code - Insiders.app/Contents/Resources/app/bin/code",
        ],
        "cursor" => &[
            "/usr/local/bin/cursor",
            "/opt/homebrew/bin/cursor",
            "/Applications/Cursor.app/Contents/Resources/app/bin/cursor",
        ],
        "windsurf" => &[
            "/usr/local/bin/windsurf",
            "/opt/homebrew/bin/windsurf",
            "/Applications/Windsurf.app/Contents/Resources/app/bin/windsurf",
        ],
        _ => &[],
    }
}

fn windows_editor_fallbacks(cmd: &str) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
    let program_files = std::env::var_os("ProgramFiles").map(std::path::PathBuf::from);
    let rel_paths: &[&str] = match cmd.to_ascii_lowercase().as_str() {
        "code" => &["Microsoft VS Code\\bin\\code.cmd"],
        "code-insiders" => &["Microsoft VS Code Insiders\\bin\\code-insiders.cmd"],
        "cursor" => &["cursor\\resources\\app\\bin\\cursor.cmd"],
        "windsurf" => &["Windsurf\\bin\\windsurf.cmd"],
        "trae" => &["Trae\\bin\\trae.cmd"],
        _ => &[],
    };
    for rel in rel_paths {
        if let Some(base) = &local_app_data {
            out.push(base.join("Programs").join(rel));
        }
        if let Some(base) = &program_files {
            out.push(base.join(rel));
        }
    }
    out
}

fn spawn_editor_process(editor_cmd: &str, args: &[String]) -> Result<(), String> {
    let trimmed = editor_cmd.trim();
    let program = if trimmed.is_empty() { "code" } else { trimmed };

    #[cfg(test)]
    {
        let captured = TEST_EDITOR_LAUNCHES.with(|slot| {
            if let Some(list) = slot.borrow_mut().as_mut() {
                list.push((program.to_string(), args.to_vec()));
                true
            } else {
                false
            }
        });
        if captured {
            return Ok(());
        }
    }

    let try_direct = |prog: &str| {
        crate::spawn::command(prog)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    };

    match try_direct(program) {
        Ok(_) => return Ok(()),
        Err(err)
            if err.kind() == std::io::ErrorKind::NotFound
                || (cfg!(windows) && err.raw_os_error() == Some(193)) =>
        {
            if cfg!(target_os = "macos") {
                for cand in macos_editor_fallbacks(program) {
                    if std::path::Path::new(cand).is_file() && try_direct(cand).is_ok() {
                        return Ok(());
                    }
                }
            }
            if cfg!(windows) && !program.contains(['/', '\\']) {
                for ext in [".cmd", ".exe", ".bat"] {
                    let with_ext = format!("{program}{ext}");
                    if try_direct(&with_ext).is_ok() {
                        return Ok(());
                    }
                }
                for cand in windows_editor_fallbacks(program) {
                    if cand.is_file()
                        && let Some(s) = cand.to_str()
                        && try_direct(s).is_ok()
                    {
                        return Ok(());
                    }
                }
            }
            return Err(format!(
                "editor command {program:?} was not found in PATH (configure it in Settings -> External code editor or via `app.editor`)"
            ));
        }
        Err(err) => return Err(format!("failed to launch {program:?}: {err}")),
    }
}

impl AppWindow {
    pub(super) fn resolve_endpoint_for_machine(&self, machine: Option<&str>) -> EndpointEntry {
        let Some(name) = machine.map(str::trim).filter(|s| !s.is_empty() && *s != "local") else {
            return EndpointEntry::local();
        };
        let ep_path = herdr_proto::endpoints::default_endpoints_path();
        let lg_path = herdr_proto::endpoints::default_legacy_machines_path();
        let cfg = match (ep_path.as_deref(), lg_path.as_deref()) {
            (Some(ep), lg) if ep.exists() || lg.is_some_and(std::path::Path::exists) => {
                herdr_proto::endpoints::load_or_migrate(ep, lg)
                    .unwrap_or_else(|_| EndpointsConfig::with_local_default())
            }
            _ => EndpointsConfig::with_local_default(),
        };
        if let Some(found) = cfg.get(name) {
            return found.clone();
        }
        // Fallback if machine name matches an ad-hoc SSH alias not yet synced to endpoints.json
        EndpointEntry {
            name: name.to_string(),
            kind: EndpointKind::Ssh,
            enabled: true,
            distro: None,
            target: Some(name.to_string()),
            via: false,
            session: None,
            core_id: None,
            host: None,
        }
    }

    /// Resolves `(machine, live_folder, active_terminal_or_agent)` for a space (defaults to active space).
    pub(super) fn resolve_space_vscode_context(
        &self,
        space_id: Option<&str>,
    ) -> Result<(Option<String>, String, Option<String>), String> {
        let space = match space_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(want) => self
                .model
                .spaces
                .iter()
                .find(|s| s.id == want || crate::mirror::local(&s.id, s.machine.as_deref()) == want)
                .ok_or_else(|| format!("space {want:?} not found"))?,
            None => self
                .model
                .active_space()
                .ok_or_else(|| "no active space to open".to_string())?,
        };

        let machine = space.machine.clone();
        let active_tab = space
            .active
            .as_deref()
            .and_then(|tid| space.tabs.iter().find(|t| t.id == tid))
            .or_else(|| space.tabs.first());

        let pane_cwd = |pane_id: &str, addr: Option<&str>| -> Option<String> {
            self.model
                .pane_folders
                .get(pane_id)
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .or_else(|| {
                    addr.and_then(|a| {
                        self.cwds
                            .get(a)
                            .filter(|s| !s.trim().is_empty())
                            .cloned()
                            .or_else(|| self.live.get(a).and_then(|r| self.agent_live_cwd(a, r)))
                    })
                })
        };

        let mut active_target: Option<String> = None;
        let mut live_cwd: Option<String> = None;

        if let Some(tab) = active_tab {
            let panes = tab.root.panes();
            if let Some(fp_id) = self.focused_pane.as_deref()
                && let Some(fp) = panes.iter().find(|p| p.id == fp_id)
            {
                let addr = self
                    .swapped
                    .get(&fp.id)
                    .map(String::as_str)
                    .or_else(|| fp.any_terminal());
                active_target = addr.map(str::to_owned);
                live_cwd = pane_cwd(&fp.id, addr);
            }
            if active_target.is_none() || live_cwd.is_none() {
                for p in &panes {
                    let addr = self
                        .swapped
                        .get(&p.id)
                        .map(String::as_str)
                        .or_else(|| p.any_terminal());
                    if active_target.is_none() {
                        active_target = addr.map(str::to_owned);
                    }
                    if live_cwd.is_none() {
                        live_cwd = pane_cwd(&p.id, addr);
                    }
                    if active_target.is_some() && live_cwd.is_some() {
                        break;
                    }
                }
            }
        }

        let locked = self
            .model
            .locked_space_folders
            .get(&space.id)
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty());

        let mut folder = locked
            .map(str::to_owned)
            .or(live_cwd)
            .or_else(|| {
                space
                    .tabs
                    .iter()
                    .flat_map(|t| t.root.panes())
                    .find_map(|p| pane_cwd(&p.id, p.any_terminal()))
            })
            .or_else(|| {
                let sf = space.folder.trim();
                (!sf.is_empty()).then(|| sf.to_owned())
            })
            .unwrap_or_default();

        if folder.is_empty() && machine.is_none()
            && let Some(home) = std::env::home_dir()
        {
            folder = home.to_string_lossy().into_owned();
        }
        if folder.trim().is_empty() {
            return Err("space has no resolved folder yet".to_string());
        }
        if machine.is_none() {
            folder = Self::normalize_local_path(&folder, None)
                .to_string_lossy()
                .into_owned();
        }
        Ok((machine, folder, active_target))
    }

    pub(super) fn cmd_space_open_vscode(
        &mut self,
        space_id: Option<&str>,
        explicit_target: Option<&str>,
        turn: Option<u64>,
    ) {
        let (machine, folder, inferred_target) = match self.resolve_space_vscode_context(space_id) {
            Ok(v) => v,
            Err(msg) => return self.fail(format!("space.open_vscode: {msg}")),
        };
        let entry = self.resolve_endpoint_for_machine(machine.as_deref());
        let args = match build_vscode_folder_args(&entry, &folder) {
            Ok(a) => a,
            Err(msg) => return self.fail(format!("space.open_vscode: {msg}")),
        };
        let editor_cmd = settings::get().editor.clone();
        if let Err(msg) = spawn_editor_process(&editor_cmd, &args) {
            return self.fail(format!("space.open_vscode: {msg}"));
        }
        let target = explicit_target
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(inferred_target.as_deref());
        let want_deeplink = turn.is_some() || explicit_target.is_some();
        if want_deeplink
            && let Some(uri) = build_deeplink_uri(&editor_cmd, target, turn, Some(&folder))
        {
            let _ = spawn_editor_process(&editor_cmd, &["--open-url".to_string(), uri]);
        }
    }

    pub(super) fn cmd_files_open_vscode(
        &mut self,
        raw_path: &str,
        line: Option<u32>,
        column: Option<u32>,
        is_dir_hint: Option<bool>,
        on: Option<&str>,
        cwd: Option<&str>,
    ) {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return self.fail("files.open_vscode: path is required");
        }
        let (effective_on, base_cwd) = self.resolve_files_target_context(on, cwd);
        let entry = self.resolve_endpoint_for_machine(effective_on.as_deref());
        let (resolved_path, is_dir) = if entry.kind == EndpointKind::Local {
            let local = Self::normalize_local_path(trimmed, base_cwd.as_deref());
            let dir = is_dir_hint.unwrap_or_else(|| local.is_dir());
            (local.to_string_lossy().into_owned(), dir)
        } else {
            let remote = resolve_remote_posix_path(trimmed, base_cwd.as_deref());
            (remote, is_dir_hint.unwrap_or(false))
        };
        let args = match build_vscode_file_args(&entry, &resolved_path, is_dir, line, column) {
            Ok(a) => a,
            Err(msg) => return self.fail(format!("files.open_vscode: {msg}")),
        };
        let editor_cmd = settings::get().editor.clone();
        if let Err(msg) = spawn_editor_process(&editor_cmd, &args) {
            return self.fail(format!("files.open_vscode: {msg}"));
        }
    }
}

#[cfg(test)]
mod vscode_tests {
    use super::{
        EndpointEntry, EndpointKind, build_deeplink_uri, build_vscode_file_args,
        build_vscode_folder_args, editor_url_scheme, parse_default_wsl_distro_output,
    };

    fn wsl_entry(distro: Option<&str>) -> EndpointEntry {
        EndpointEntry {
            name: "ubuntu-wsl".into(),
            kind: EndpointKind::Wsl,
            enabled: true,
            distro: distro.map(str::to_owned),
            target: None,
            via: false,
            session: None,
            core_id: None,
            host: None,
        }
    }

    fn ssh_entry(target: &str, via: bool) -> EndpointEntry {
        EndpointEntry {
            name: "devbox".into(),
            kind: EndpointKind::Ssh,
            enabled: true,
            distro: None,
            target: Some(target.into()),
            via,
            session: None,
            core_id: None,
            host: None,
        }
    }

    #[test]
    fn builds_local_wsl_and_ssh_folder_args() {
        let local = EndpointEntry::local();
        assert_eq!(
            build_vscode_folder_args(&local, "/home/user/project").unwrap(),
            vec!["/home/user/project"]
        );

        let wsl = wsl_entry(Some("Ubuntu-24.04"));
        assert_eq!(
            build_vscode_folder_args(&wsl, "/home/user/my repo.v2").unwrap(),
            vec![
                "--folder-uri",
                "vscode-remote://wsl+Ubuntu-24.04/home/user/my%20repo.v2"
            ]
        );

        let ssh = ssh_entry("zzh@10.12.34.56:22", false);
        assert_eq!(
            build_vscode_folder_args(&ssh, "/work/herdr2").unwrap(),
            vec![
                "--folder-uri",
                "vscode-remote://ssh-remote+zzh@10.12.34.56/work/herdr2"
            ]
        );

        let via = ssh_entry("corp-ssh-wrapper devbox", true);
        assert!(build_vscode_folder_args(&via, "/work/herdr2").is_err());
    }

    #[test]
    fn builds_file_and_line_jump_args_across_endpoints() {
        let local = EndpointEntry::local();
        assert_eq!(
            build_vscode_file_args(&local, "/repo/src/main.rs", false, Some(42), Some(5)).unwrap(),
            vec!["--goto", "/repo/src/main.rs:42:5"]
        );

        let wsl = wsl_entry(Some("Ubuntu"));
        assert_eq!(
            build_vscode_file_args(&wsl, "/repo/src/main.rs", false, None, None).unwrap(),
            vec!["--file-uri", "vscode-remote://wsl+Ubuntu/repo/src/main.rs"]
        );
        assert_eq!(
            build_vscode_file_args(&wsl, "/repo/src/main.rs", false, Some(18), None).unwrap(),
            vec!["--remote", "wsl+Ubuntu", "--goto", "/repo/src/main.rs:18:1"]
        );

        let ssh = ssh_entry("devbox", false);
        assert_eq!(
            build_vscode_file_args(&ssh, "/repo/README.md", false, Some(7), Some(2)).unwrap(),
            vec!["--remote", "ssh-remote+devbox", "--goto", "/repo/README.md:7:2"]
        );
        let wsl_default = wsl_entry(None);
        assert_eq!(
            build_vscode_folder_args(&wsl_default, "/home/zzh0838/Work/herdr2").unwrap(),
            vec![
                "--folder-uri",
                "vscode-remote://wsl+default/home/zzh0838/Work/herdr2"
            ]
        );
        assert_eq!(
            build_vscode_file_args(&wsl_default, "/repo/src/main.rs", false, None, None).unwrap(),
            vec!["--file-uri", "vscode-remote://wsl+default/repo/src/main.rs"]
        );
        assert_eq!(
            build_vscode_file_args(&wsl_default, "/repo/src/main.rs", false, Some(12), None).unwrap(),
            vec!["--remote", "wsl+default", "--goto", "/repo/src/main.rs:12:1"]
        );
    }

    #[test]
    fn parses_wsl_list_quiet_utf8_and_utf16le_outputs() {
        // UTF-8 (WSL_UTF8=1)
        assert_eq!(
            parse_default_wsl_distro_output(b"\r\nUbuntu2404\r\ndocker-desktop\r\n").as_deref(),
            Some("Ubuntu2404")
        );
        // UTF-8 with BOM
        assert_eq!(
            parse_default_wsl_distro_output(b"\xEF\xBB\xBFUbuntu-24.04\nDebian\n").as_deref(),
            Some("Ubuntu-24.04")
        );
        // Un-BOM'd UTF-16LE (default wsl.exe output on Windows)
        let mut utf16: Vec<u8> = Vec::new();
        for ch in "Ubuntu2404\r\ndocker-desktop\r\n".encode_utf16() {
            utf16.extend_from_slice(&ch.to_le_bytes());
        }
        assert_eq!(
            parse_default_wsl_distro_output(&utf16).as_deref(),
            Some("Ubuntu2404")
        );
        // UTF-16LE with BOM
        let mut utf16_bom = vec![0xFF, 0xFE];
        utf16_bom.extend_from_slice(&utf16);
        assert_eq!(
            parse_default_wsl_distro_output(&utf16_bom).as_deref(),
            Some("Ubuntu2404")
        );
        assert_eq!(parse_default_wsl_distro_output(b"\r\n   \r\n"), None);
    }

    #[test]
    fn builds_editor_scheme_and_deeplink_uri() {
        assert_eq!(editor_url_scheme("code"), "vscode");
        assert_eq!(editor_url_scheme("C:\\bin\\code-insiders.cmd"), "vscode-insiders");
        assert_eq!(editor_url_scheme("/usr/local/bin/cursor"), "cursor");

        let uri = build_deeplink_uri("cursor", Some("devbox/t3b"), Some(4), Some("/work/app")).unwrap();
        assert_eq!(
            uri,
            "cursor://herdr2.herdr2-vscode/open?target=t3b&turn=4&cwd=%2Fwork%2Fapp"
        );
        assert!(build_deeplink_uri("code", None, None, Some("/work/app")).is_none());
    }
}
