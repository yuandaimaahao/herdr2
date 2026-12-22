#![allow(dead_code)]
//! Safe working-tree file metadata and permission handling for explicit round reverts.
use std::fs::Metadata;
use std::io;
use std::path::Path;

/// Hard-link count of a metadata entry (one on platforms without link counts).
pub(crate) fn file_nlink(m: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        m.nlink()
    }
    #[cfg(not(unix))]
    {
        let _ = m;
        1
    }
}

/// Full permission bits (including executable and special bits) of a metadata entry.
pub(crate) fn file_permission_bits(m: &Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o7777
    }
    #[cfg(not(unix))]
    {
        if m.permissions().readonly() { 0o444 } else { 0o644 }
    }
}

/// Whether permission bits carry any executable bit.
pub(crate) fn permission_bits_executable(mode: u32) -> bool {
    #[cfg(unix)]
    {
        mode & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        false
    }
}

#[cfg(unix)]
fn round_file_mode(existing_mode: Option<u32>, executable: bool) -> u32 {
    match existing_mode {
        Some(mode) => {
            let rw = mode & 0o666;
            if !executable {
                // Round start is non-executable: clear any execution bit added during
                // the mistaken round instead of preserving it (0700 + false -> 0600).
                rw
            } else {
                let existing_exec = mode & 0o111;
                if existing_exec != 0 {
                    // Start is executable and the file already has exec bits: preserve
                    // them exactly (e.g. 0700 stays 0700).
                    rw | existing_exec
                } else {
                    // Enabling execution only mirrors existing read bits; never grant
                    // group/other execute when those classes cannot read the file.
                    rw | ((mode & 0o444) >> 2)
                }
            }
        }
        None => {
            if executable {
                0o755
            } else {
                0o644
            }
        }
    }
}

/// Set the temp-file mode before replacing a target: preserve existing read/write bits
/// without widening them and keep existing executable bits; when enabling execution on a
/// non-executable file derive execute bits only from its existing read bits.
pub(crate) fn set_round_file_permissions(path: &Path, existing_mode: Option<u32>, executable: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = round_file_mode(existing_mode, executable);
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = executable;
        if existing_mode.is_some_and(|mode| mode & 0o222 == 0) {
            let mut perms = std::fs::metadata(path)?.permissions();
            perms.set_readonly(true);
            std::fs::set_permissions(path, perms)?;
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::round_file_mode;

    #[test]
    fn honors_round_start_exec_bit_and_never_widens_permissions() {
        assert_eq!(round_file_mode(Some(0o700), true), 0o700);
        assert_eq!(round_file_mode(Some(0o755), true), 0o755);
        assert_eq!(round_file_mode(Some(0o600), true), 0o700);
        assert_eq!(round_file_mode(Some(0o640), true), 0o750);
        assert_eq!(round_file_mode(Some(0o644), true), 0o755);
        assert_eq!(round_file_mode(Some(0o700), false), 0o600);
        assert_eq!(round_file_mode(Some(0o755), false), 0o644);
        assert_eq!(round_file_mode(Some(0o640), false), 0o640);
        assert_eq!(round_file_mode(Some(0o600), false), 0o600);
        assert_eq!(round_file_mode(None, true), 0o755);
        assert_eq!(round_file_mode(None, false), 0o644);
    }
}
