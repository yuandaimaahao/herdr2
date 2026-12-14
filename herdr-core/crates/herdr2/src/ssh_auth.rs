//! Non-interactive SSH password login and one-time SSH public key bootstrap.
//!
//! Passwords are never placed in argv, never sent over RPC, and never persisted:
//! they live only in an ephemeral mode-0600 temp file read by our internal
//! `SSH_ASKPASS` entrypoint and wiped on drop. Once authenticated, the local
//! SSH public key is installed into the remote `~/.ssh/authorized_keys` so all
//! future daemon reconnects work passwordlessly across Linux, macOS, and Windows.

use crate::machines::Reach;
use crate::paths::Paths;
use crate::rpc::RpcError;
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub const ASKPASS_ENV: &str = "H2_INTERNAL_ASKPASS_FILE";

/// Internal `SSH_ASKPASS` entrypoint invoked by OpenSSH when `ASKPASS_ENV` is set.
pub fn run_askpass(path: &OsStr) -> i32 {
    let prompt = std::env::args().nth(1).unwrap_or_default();
    if is_host_key_prompt(&prompt) {
        return 1;
    }
    let Ok(secret) = std::fs::read_to_string(path) else {
        return 1;
    };
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{secret}").is_err() {
        return 1;
    }
    0
}

/// Never feed a password to a host-key verification prompt.
fn is_host_key_prompt(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    lower.contains("yes/no")
        || lower.contains("fingerprint")
        || lower.contains("authenticity of host")
        || lower.contains("are you sure you want to continue connecting")
}

/// Reads a password from `path` (trimming a single trailing newline) and deletes
/// the file immediately when `consume` is true.
pub fn read_password_file(path: &Path, consume: bool) -> Result<String, RpcError> {
    let raw = std::fs::read_to_string(path);
    if consume {
        let _ = std::fs::remove_file(path);
    }
    let mut text = raw.map_err(|e| RpcError::invalid_params(format!("cannot read password file: {e}")))?;
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    if text.is_empty() {
        return Err(RpcError::invalid_params("SSH password is empty"));
    }
    Ok(text)
}

/// Ephemeral private temp file wiped and removed on drop.
struct TempSecret {
    path: PathBuf,
    len: usize,
}

impl TempSecret {
    fn create(paths: &Paths, secret: &str) -> Result<Self, RpcError> {
        paths.create_dirs().map_err(|e| RpcError::internal(e.to_string()))?;
        let dir = paths.socket.parent().unwrap_or(&paths.state);
        let name = format!("askpass-{}-{}.tmp", std::process::id(), crate::platform::random_hex());
        let path = dir.join(name);
        let mut file = crate::platform::private_file(&path)
            .map_err(|e| RpcError::internal(format!("cannot create askpass file: {e}")))?;
        file.write_all(secret.as_bytes()).and_then(|_| file.flush()).map_err(|e| {
            let _ = std::fs::remove_file(&path);
            RpcError::internal(format!("cannot write askpass file: {e}"))
        })?;
        Ok(Self { path, len: secret.len() })
    }
}

impl Drop for TempSecret {
    fn drop(&mut self) {
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&self.path) {
            let _ = f.write_all(&vec![0u8; self.len.max(1)]);
            let _ = f.flush();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn user_home() -> Option<PathBuf> {
    let keys = if cfg!(windows) { ["USERPROFILE", "HOME"] } else { ["HOME", "USERPROFILE"] };
    keys.into_iter().find_map(std::env::var_os).map(PathBuf::from)
}

/// Extracts `<key_type> <base64_blob>` from a `.pub` line so it is strictly safe
/// to embed in a remote shell script without quoting issues.
fn sanitize_pubkey(raw: &str) -> Option<(String, String)> {
    let mut parts = raw.split_whitespace();
    let kind = parts.next()?;
    let blob = parts.next()?;
    let valid_kind = !kind.is_empty() && kind.bytes().all(|b| b.is_ascii_alphanumeric() || b"@._+-".contains(&b));
    let valid_blob = !blob.is_empty() && blob.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b));
    (valid_kind && valid_blob).then(|| (kind.to_string(), blob.to_string()))
}

/// Finds an existing local SSH public key or generates `~/.ssh/id_ed25519`.
fn ensure_local_pubkey() -> Option<(String, String)> {
    let ssh_dir = user_home()?.join(".ssh");
    for name in ["id_ed25519.pub", "id_ecdsa.pub", "id_rsa.pub"] {
        if let Ok(text) = std::fs::read_to_string(ssh_dir.join(name))
            && let Some(key) = sanitize_pubkey(&text)
        {
            return Some(key);
        }
    }
    let _ = crate::platform::private_dir(&ssh_dir);
    let key_path = ssh_dir.join("id_ed25519");
    if !key_path.exists() {
        let status = crate::platform::bg_command("ssh-keygen")
            .args(["-t", "ed25519", "-N", "", "-q", "-f"])
            .arg(&key_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
    }
    let text = std::fs::read_to_string(ssh_dir.join("id_ed25519.pub")).ok()?;
    sanitize_pubkey(&text)
}

/// POSIX shell command that installs `<kind> <blob> herdr2` into `~/.ssh/authorized_keys`
/// without creating duplicate entries.
fn build_install_key_script(kind: &str, blob: &str) -> String {
    format!(
        "sh -c 'mkdir -p \"$HOME/.ssh\" && chmod 700 \"$HOME/.ssh\" && touch \"$HOME/.ssh/authorized_keys\" && chmod 600 \"$HOME/.ssh/authorized_keys\" && (grep -qF -- \"{blob}\" \"$HOME/.ssh/authorized_keys\" || printf \"%s\\n\" \"{kind} {blob} herdr2\" >> \"$HOME/.ssh/authorized_keys\")'"
    )
}

/// Authenticates to `to` using `password` via internal `SSH_ASKPASS`, installs
/// the local SSH public key for future passwordless reconnects, and on Unix also
/// opens the shared `ControlMaster` session.
pub fn login_with_password(paths: &Paths, to: Reach, password: &str) -> Result<(), RpcError> {
    crate::machines::check_target(to)?;
    let exe =
        std::env::current_exe().map_err(|e| RpcError::internal(format!("cannot locate h2 binary for askpass: {e}")))?;
    let secret = TempSecret::create(paths, password)?;
    let pubkey = ensure_local_pubkey();
    let remote_cmd = match &pubkey {
        Some((kind, blob)) => build_install_key_script(kind, blob),
        None => "exit".to_string(),
    };

    let mut cmd = if to.via {
        crate::platform::via_command(to.target, &remote_cmd)
            .map_err(|e| RpcError::new("unreachable", format!("cannot run {}: {e}", to.target), ""))?
    } else {
        let mut extra =
            vec!["BatchMode=no", "NumberOfPasswordPrompts=1", "StrictHostKeyChecking=accept-new", "ConnectTimeout=10"];
        if cfg!(unix) {
            extra.push("ControlPersist=600");
        }
        let mut c = crate::machines::ssh(paths, to.target, &extra);
        crate::platform::hide_window(&mut c);
        if std::env::var_os("H2_SSH").is_none() {
            c.arg("-T");
        }
        c.arg(to.target).arg(&remote_cmd);
        c
    };

    cmd.env("SSH_ASKPASS", &exe)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("DISPLAY", "herdr2:0")
        .env(ASKPASS_ENV, &secret.path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let out = cmd
        .output()
        .map_err(|e| RpcError::new("unreachable", format!("cannot run ssh: {e}"), "check that ssh is installed"))?;

    if out.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&out.stderr);
    let why = stderr.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("SSH login failed").trim();
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("permission denied")
        || lower.contains("authentication")
        || lower.contains("too many")
        || lower.contains("password")
    {
        return Err(RpcError::new(
            "auth_failed",
            format!("SSH authentication to {} failed: {why}", to.target),
            "check the username, password, and server SSH settings",
        ));
    }
    Err(RpcError::new(
        "unreachable",
        format!("cannot reach {}: {why}", to.target),
        "check host, port, and network connectivity",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_key_prompts_are_never_answered_with_password() {
        assert!(is_host_key_prompt("Are you sure you want to continue connecting (yes/no/[fingerprint])? "));
        assert!(is_host_key_prompt("The authenticity of host '1.2.3.4' can't be established."));
        assert!(is_host_key_prompt("ED25519 key fingerprint is SHA256:abc."));
        assert!(!is_host_key_prompt("zzh0838@139.196.19.176's password: "));
        assert!(!is_host_key_prompt("Password:"));
    }

    #[test]
    fn sanitize_pubkey_keeps_type_and_blob_and_rejects_injection() {
        assert_eq!(
            sanitize_pubkey("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey user@host'$(rm -rf /)\n"),
            Some(("ssh-ed25519".into(), "AAAAC3NzaC1lZDI1NTE5AAAAITestKey".into()))
        );
        assert_eq!(sanitize_pubkey("ssh-ed25519 bad;blob"), None);
        assert_eq!(sanitize_pubkey(""), None);
    }

    #[test]
    fn read_password_file_preserves_spaces_and_consumes() {
        let dir = crate::test_tmp().join(format!("h2-pw-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pw.txt");
        std::fs::write(&file, "  p@ss word \r\n").unwrap();
        let pw = read_password_file(&file, true).unwrap();
        assert_eq!(pw, "  p@ss word ");
        assert!(!file.exists(), "--consume must delete password file");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
