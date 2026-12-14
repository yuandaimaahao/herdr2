//! Pluggable transports for one `h2 connect` line, and the default
//! process dialer: local child, `wsl.exe -d <distro> sh -lc ...`, direct
//! ssh, or a `via` command run through a shell. Every spawned process hides
//! its console window on Windows and has Herdr2's terminal/agent identity
//! variables stripped.

use crate::endpoints::{EndpointEntry, EndpointKind};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

/// One dialed line's transport: a reader, a writer, and a way to make it die.
/// No `Drop`: [`crate::mux::Line::connect`] takes it apart and wires `kill`
/// into the line's teardown, so a `FramedIo` that never reaches a `Line`
/// must have its `kill` run (or the process stopped) by its creator.
pub struct FramedIo {
    pub reader: Box<dyn std::io::Read + Send>,
    pub writer: Box<dyn std::io::Write + Send>,
    pub kill: Box<dyn FnMut() + Send>,
}

/// Knows how to open a framed `h2 connect` line to one endpoint.
pub trait EndpointDialer: Send + Sync + 'static {
    fn dial(&self, entry: &EndpointEntry) -> Result<FramedIo, String>;
}

/// The default dialer: everything is a child process speaking the framed
/// protocol over its pipes.
pub struct ProcessDialer {
    /// The local `h2` binary, for `EndpointKind::Local`.
    pub local_h2_bin: PathBuf,
    /// The ssh binary, for direct `EndpointKind::Ssh` lines.
    pub ssh_bin: PathBuf,
}

/// Identity variables a dialed child must never inherit.
const IDENTITY_VARS: &[&str] = &[
    "H2_TERMINAL_ID",
    "H2_TERMINAL_SOCKET",
    "H2_AGENT_ID",
    "H2_AGENT_SOCKET",
];

impl EndpointDialer for ProcessDialer {
    fn dial(&self, entry: &EndpointEntry) -> Result<FramedIo, String> {
        let mut cmd = match entry.kind {
            EndpointKind::Local => {
                let mut cmd = Command::new(&self.local_h2_bin);
                cmd.arg("connect");
                if let Some(s) = entry.session.as_deref() {
                    cmd.args(["--session", s]);
                }
                cmd
            }
            EndpointKind::Wsl => {
                let mut cmd = Command::new("wsl.exe");
                if let Some(distro) = entry.distro.as_deref() {
                    cmd.args(["-d", distro]);
                }
                // `-e sh -c` passes the script argv element straight to execvp
                // without wsl.exe's `--` shell re-quoting or login-shell banners.
                cmd.args([
                    "-e",
                    "sh",
                    "-c",
                    &remote_connect_cmd(entry.session.as_deref()),
                ]);
                cmd
            }
            EndpointKind::Ssh => {
                let remote_cmd = format!(
                    r#"sh -c '{}'"#,
                    remote_connect_cmd(entry.session.as_deref())
                );
                if entry.via {
                    // The via command gets the remote line as its last argument.
                    #[cfg(windows)]
                    {
                        let mut cmd = Command::new("cmd");
                        cmd.args([
                            "/C",
                            &format!(
                                "{} {}",
                                entry.target.as_deref().unwrap_or_default(),
                                remote_cmd
                            ),
                        ]);
                        cmd
                    }
                    #[cfg(not(windows))]
                    {
                        let mut cmd = Command::new("sh");
                        cmd.arg("-c").arg(format!(
                            "{} \"$@\"",
                            entry.target.as_deref().unwrap_or_default()
                        ));
                        cmd.arg("sh").arg(&remote_cmd);
                        cmd
                    }
                } else {
                    let target = normalize_ssh_target(
                        entry
                            .target
                            .as_deref()
                            .ok_or("ssh endpoint without a target")?,
                    );
                    let mut cmd = Command::new(&self.ssh_bin);
                    cmd.args([
                        "-T",
                        "-o",
                        "BatchMode=yes",
                        "-o",
                        "StrictHostKeyChecking=accept-new",
                        "-o",
                        "ConnectTimeout=10",
                        "-o",
                        "ServerAliveInterval=15",
                        "-o",
                        "ServerAliveCountMax=3",
                        &target,
                        &remote_cmd,
                    ]);
                    cmd
                }
            }
        };
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for var in IDENTITY_VARS {
            cmd.env_remove(var);
        }
        hide_window(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("cannot dial {}: {e}", entry.name))?;
        let reader = child.stdout.take().ok_or("child stdout missing")?;
        let writer = child.stdin.take().ok_or("child stdin missing")?;
        let held = Arc::new(Mutex::new(Some(child)));
        let kill_held = held.clone();
        Ok(FramedIo {
            reader: Box::new(reader),
            writer: Box::new(writer),
            kill: Box::new(move || {
                if let Ok(mut slot) = kill_held.lock() {
                    if let Some(mut child) = slot.take() {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                }
            }),
        })
    }
}

/// Keeps a spawned child alive but windowless where windows exist.
fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// `can@rohan:2222`, as people write a port, into the form ssh itself takes
/// (`ssh://can@rohan:2222`); a plain `rohan:2222` would read as a host name.
fn normalize_ssh_target(target: &str) -> String {
    if target.contains("://") {
        return target.to_string();
    }
    match target.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => {
            format!("ssh://{host}:{port}")
        }
        _ => target.to_string(),
    }
}

/// The remote `connect` line a WSL or ssh line runs: resolve the local
/// install the way `herdr-core` does (PATH first, then `~/.local/bin`,
/// `herdr2-core` bundle before the plain launcher), without a login shell's
/// stdout banners. `--session '...'` is appended when `session` is set.
fn remote_connect_cmd(session: Option<&str>) -> String {
    let mut cmd = String::from(
        "export PATH=$HOME/.local/bin:$PATH; p=$(command -v h2 || command -v herdr2-core || command -v herdr2); exec $p connect",
    );
    if let Some(s) = session {
        cmd.push_str(&format!(" --session {}", sh_quote(s)));
    }
    cmd
}

/// Wraps one argument in single quotes the way a POSIX shell reads it.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}
