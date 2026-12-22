//! Windows sandbox wrapper: hidden subcommand argv and restricted-token / job-object launch.

use super::{WINDOWS_RESTRICTED_TOKEN_FLAG, WINDOWS_SANDBOX_SUBCOMMAND};
use std::ffi::OsString;
use std::path::Path;

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(super) fn build_windows_sandbox_argv(
    exe: &Path,
    argv: &[String],
    use_restricted_token: bool,
) -> Option<Vec<String>> {
    if argv.is_empty() {
        return None;
    }
    let exe_str = exe.to_str()?;
    if exe_str.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(argv.len() + if use_restricted_token { 4 } else { 3 });
    out.push(exe_str.to_string());
    out.push(WINDOWS_SANDBOX_SUBCOMMAND.to_string());
    if use_restricted_token {
        out.push(WINDOWS_RESTRICTED_TOKEN_FLAG.to_string());
    }
    out.push("--".to_string());
    out.extend(argv.iter().cloned());
    Some(out)
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[cfg(windows)]
mod win_sandbox {
    use crate::sandbox::SandboxPaths;
    use std::collections::BTreeMap;
    use std::ffi::{OsString, c_void};
    use std::io;
    use std::mem::{size_of, zeroed};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::Authorization::*;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Console::*;
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Threading::*;

    const PROBE_CHILD_ARG: &str = "--probe-child";

    // Standard Win32 constants from winnt.h (kept inline to avoid pulling Win32_System_SystemServices).
    const ACCESS_DENIED_ACE_TYPE: u8 = 1;
    const SE_GROUP_ENABLED: u32 = 0x0000_0004;
    const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 0x0000_0010;
    const SE_GROUP_INTEGRITY: u32 = 0x0000_0020;
    const SE_GROUP_INTEGRITY_ENABLED: u32 = 0x0000_0040;

    /// Strictly write/mutation bits — intentionally excludes `SYNCHRONIZE` and `READ_CONTROL`
    /// (which are included in `FILE_GENERIC_WRITE` and also required by `FILE_GENERIC_READ` /
    /// `FILE_GENERIC_EXECUTE`).
    const WRITE_DENY_MASK: u32 = FILE_WRITE_DATA
        | FILE_APPEND_DATA
        | FILE_WRITE_EA
        | FILE_DELETE_CHILD
        | FILE_WRITE_ATTRIBUTES
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER;

    const SECRET_DENY_MASK: u32 = FILE_ALL_ACCESS;

    fn restricted_code_sid() -> io::Result<Vec<u8>> {
        let mut size = SECURITY_MAX_SID_SIZE;
        let mut buf = vec![0u8; size as usize];
        let ok = unsafe { CreateWellKnownSid(WinRestrictedCodeSid, null_mut(), buf.as_mut_ptr().cast(), &mut size) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        buf.truncate(size as usize);
        Ok(buf)
    }

    fn query_token_info(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<usize>> {
        let mut needed = 0u32;
        unsafe {
            GetTokenInformation(token, class, null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
        let ok = unsafe { GetTokenInformation(token, class, buf.as_mut_ptr().cast(), needed, &mut needed) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(buf)
    }

    /// Creates a privilege-stripped primary token (`DISABLE_MAX_PRIVILEGE`, no `SidsToRestrict`)
    /// so Windows Schannel TLS (`AcquireCredentialsHandle`) remains fully functional for cloud
    /// ACP agents, `curl.exe`, `.NET`, and `git`, while removing dangerous privileges and pairing
    /// with a `KILL_ON_JOB_CLOSE` Job Object.
    fn create_worker_job_token() -> io::Result<OwnedHandle> {
        unsafe {
            let mut raw_token: HANDLE = null_mut();
            if OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY,
                &mut raw_token,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let token = OwnedHandle::from_raw_handle(raw_token as RawHandle);
            let h_token = token.as_raw_handle() as HANDLE;

            let mut new_token: HANDLE = null_mut();
            let ok =
                CreateRestrictedToken(h_token, DISABLE_MAX_PRIVILEGE, 0, null(), 0, null(), 0, null(), &mut new_token);
            if ok == 0 || new_token.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(OwnedHandle::from_raw_handle(new_token as RawHandle))
        }
    }

    /// Creates a restricted primary token derived from the current process token (opt-in via
    /// `H2_DROVE_SANDBOX=restricted-token`):
    /// - Strips privileges via `DISABLE_MAX_PRIVILEGE` (keeps `SeChangeNotifyPrivilege`).
    /// - Sets `SidsToRestrict` to `[TokenUser, ...enabled non-deny/non-integrity groups..., S-1-5-12]`.
    ///   Note: Win32 Schannel `AcquireCredentialsHandle` fails with `SEC_E_NO_CREDENTIALS`
    ///   (`0x8009030E`) under any `SidsToRestrict` token, so this mode is opt-in only.
    fn create_worker_restricted_token() -> io::Result<OwnedHandle> {
        unsafe {
            let mut raw_token: HANDLE = null_mut();
            if OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY,
                &mut raw_token,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let token = OwnedHandle::from_raw_handle(raw_token as RawHandle);
            let h_token = token.as_raw_handle() as HANDLE;

            let user_buf = query_token_info(h_token, TokenUser)?;
            let user_sid = (*user_buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;

            let groups_buf = query_token_info(h_token, TokenGroups)?;
            let groups_ptr = groups_buf.as_ptr().cast::<TOKEN_GROUPS>();
            let group_count = (*groups_ptr).GroupCount as usize;
            let groups_slice = std::slice::from_raw_parts((*groups_ptr).Groups.as_ptr(), group_count);

            let mut restricted_sid_buf = restricted_code_sid()?;
            let restricted_sid: PSID = restricted_sid_buf.as_mut_ptr().cast();

            let mut sids_to_restrict: Vec<SID_AND_ATTRIBUTES> = Vec::with_capacity(group_count + 2);
            let push_unique = |list: &mut Vec<SID_AND_ATTRIBUTES>, sid: PSID| {
                if sid.is_null() {
                    return;
                }
                if list.iter().any(|existing| EqualSid(existing.Sid, sid) != 0) {
                    return;
                }
                // CreateRestrictedToken requires Attributes == 0 on all SidsToRestrict entries.
                list.push(SID_AND_ATTRIBUTES { Sid: sid, Attributes: 0 });
            };

            push_unique(&mut sids_to_restrict, user_sid);
            for g in groups_slice {
                let attrs = g.Attributes;
                let enabled = (attrs & SE_GROUP_ENABLED) != 0;
                let deny_only = (attrs & SE_GROUP_USE_FOR_DENY_ONLY) != 0;
                let integrity = (attrs & (SE_GROUP_INTEGRITY | SE_GROUP_INTEGRITY_ENABLED)) != 0;
                if enabled && !deny_only && !integrity {
                    push_unique(&mut sids_to_restrict, g.Sid);
                }
            }
            push_unique(&mut sids_to_restrict, restricted_sid);

            let mut new_token: HANDLE = null_mut();
            let ok = CreateRestrictedToken(
                h_token,
                DISABLE_MAX_PRIVILEGE,
                0,
                null(),
                0,
                null(),
                sids_to_restrict.len() as u32,
                sids_to_restrict.as_ptr(),
                &mut new_token,
            );
            // Keep buffers alive until after CreateRestrictedToken returns.
            drop(user_buf);
            drop(groups_buf);
            drop(restricted_sid_buf);
            if ok == 0 || new_token.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(OwnedHandle::from_raw_handle(new_token as RawHandle))
        }
    }

    unsafe fn dacl_has_deny_for_sid(
        dacl: *const ACL,
        sid: PSID,
        required_mask: u32,
        required_inherit: u32,
        explicit_only: bool,
    ) -> bool {
        if dacl.is_null() {
            return false;
        }
        unsafe {
            let mut info: ACL_SIZE_INFORMATION = zeroed();
            if GetAclInformation(
                dacl,
                (&raw mut info).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            ) == 0
            {
                return false;
            }
            for idx in 0..info.AceCount {
                let mut ace_ptr: *mut c_void = null_mut();
                if GetAce(dacl, idx, &mut ace_ptr) == 0 || ace_ptr.is_null() {
                    continue;
                }
                let header = *(ace_ptr as *const ACE_HEADER);
                if header.AceType != ACCESS_DENIED_ACE_TYPE {
                    continue;
                }
                if explicit_only && (header.AceFlags as u32 & INHERITED_ACE) != 0 {
                    continue;
                }
                let ace = &*(ace_ptr as *const ACCESS_DENIED_ACE);
                let ace_sid = (&raw const ace.SidStart) as PSID;
                if EqualSid(ace_sid, sid) != 0
                    && (ace.Mask & required_mask) == required_mask
                    && (header.AceFlags as u32 & required_inherit) == required_inherit
                {
                    return true;
                }
            }
            false
        }
    }

    /// Marks `<state>/drove/worktrees` with a protected DACL copying all non-`S-1-5-12`-deny ACEs
    /// as explicit entries so worktrees stay writable and never inherit the parent `<state>/drove`
    /// write-deny ACE.
    fn protect_worktrees_dacl(path: &Path, restricted_sid: PSID) -> io::Result<()> {
        let wide = crate::platform::wide(path.as_os_str());
        unsafe {
            let mut old_dacl: *mut ACL = null_mut();
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            let err = GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut old_dacl,
                null_mut(),
                &mut sd,
            );
            if err != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            let _sd_guard = LocalFreeGuard(sd);
            if old_dacl.is_null() {
                return Err(io::Error::other("filesystem does not support NTFS DACLs"));
            }

            let mut control: u16 = 0;
            let mut rev: u32 = 0;
            if GetSecurityDescriptorControl(sd, &mut control, &mut rev) != 0
                && (control & SE_DACL_PROTECTED) != 0
                && !dacl_has_deny_for_sid(old_dacl, restricted_sid, 0, 0, false)
            {
                return Ok(());
            }

            let mut info: ACL_SIZE_INFORMATION = zeroed();
            if GetAclInformation(
                old_dacl,
                (&raw mut info).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }

            let acl_bytes = (info.AclBytesInUse as usize).max(size_of::<ACL>()) + 64;
            let mut new_acl_words = vec![0u64; acl_bytes.div_ceil(size_of::<u64>())];
            let new_acl_ptr = new_acl_words.as_mut_ptr().cast::<ACL>();
            if InitializeAcl(new_acl_ptr, (new_acl_words.len() * size_of::<u64>()) as u32, ACL_REVISION) == 0 {
                return Err(io::Error::last_os_error());
            }

            for idx in 0..info.AceCount {
                let mut ace_ptr: *mut c_void = null_mut();
                if GetAce(old_dacl, idx, &mut ace_ptr) == 0 || ace_ptr.is_null() {
                    continue;
                }
                let header = *(ace_ptr as *const ACE_HEADER);
                let ace_size = header.AceSize as usize;
                if ace_size < size_of::<ACE_HEADER>() {
                    continue;
                }
                if header.AceType == ACCESS_DENIED_ACE_TYPE {
                    let ace = &*(ace_ptr as *const ACCESS_DENIED_ACE);
                    let ace_sid = (&raw const ace.SidStart) as PSID;
                    if EqualSid(ace_sid, restricted_sid) != 0 {
                        continue;
                    }
                }
                let mut ace_copy = vec![0u8; ace_size];
                std::ptr::copy_nonoverlapping(ace_ptr.cast::<u8>(), ace_copy.as_mut_ptr(), ace_size);
                // Convert inherited ACEs to explicit ACEs since we protect the DACL from parent inheritance.
                let copy_hdr = &mut *(ace_copy.as_mut_ptr().cast::<ACE_HEADER>());
                copy_hdr.AceFlags &= !(INHERITED_ACE as u8);
                if AddAce(new_acl_ptr, ACL_REVISION, u32::MAX, ace_copy.as_ptr().cast(), ace_size as u32) == 0 {
                    return Err(io::Error::last_os_error());
                }
            }

            let set_err = SetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                new_acl_ptr,
                null(),
            );
            if set_err != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(set_err as i32));
            }
            Ok(())
        }
    }

    fn ensure_deny_ace(path: &Path, restricted_sid: PSID, deny_mask: u32, inheritance: u32) -> io::Result<()> {
        let wide = crate::platform::wide(path.as_os_str());
        unsafe {
            let mut old_dacl: *mut ACL = null_mut();
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            let err = GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut old_dacl,
                null_mut(),
                &mut sd,
            );
            if err != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            let _sd_guard = LocalFreeGuard(sd);
            if old_dacl.is_null() {
                return Err(io::Error::other("filesystem does not support NTFS DACLs"));
            }

            if dacl_has_deny_for_sid(old_dacl, restricted_sid, deny_mask, inheritance, true) {
                return Ok(());
            }

            let ea = EXPLICIT_ACCESS_W {
                grfAccessPermissions: deny_mask,
                grfAccessMode: DENY_ACCESS,
                grfInheritance: inheritance,
                Trustee: TRUSTEE_W {
                    pMultipleTrustee: null_mut(),
                    MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                    TrusteeForm: TRUSTEE_IS_SID,
                    TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
                    ptstrName: restricted_sid.cast(),
                },
            };
            let mut new_dacl: *mut ACL = null_mut();
            let acl_err = SetEntriesInAclW(1, &ea, old_dacl, &mut new_dacl);
            if acl_err != ERROR_SUCCESS || new_dacl.is_null() {
                return Err(io::Error::from_raw_os_error(acl_err as i32));
            }
            let _acl_guard = LocalFreeGuard(new_dacl.cast());

            let set_err = SetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                new_dacl,
                null(),
            );
            if set_err != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(set_err as i32));
            }
            Ok(())
        }
    }

    struct LocalFreeGuard(*mut c_void);

    impl Drop for LocalFreeGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }

    pub(super) fn ensure_sandbox_acls(paths: &crate::sandbox::SandboxPaths) -> io::Result<()> {
        let mut sid_buf = restricted_code_sid()?;
        let restricted_sid: PSID = sid_buf.as_mut_ptr().cast();
        let inherit_all = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;

        // Protect worktrees BEFORE applying write-deny to state_dir so inheritance stops here.
        let worktrees_dir = paths.state_dir.join("worktrees");
        std::fs::create_dir_all(&worktrees_dir)?;
        protect_worktrees_dacl(&worktrees_dir, restricted_sid)?;

        // State dir: read/execute ok (for bin/h2.exe & state inspection), writes denied.
        ensure_deny_ace(&paths.state_dir, restricted_sid, WRITE_DENY_MASK, inherit_all)?;

        // Secrets dir: all read/write access denied.
        ensure_deny_ace(&paths.secrets_dir, restricted_sid, SECRET_DENY_MASK, inherit_all)?;

        // Core AI secrets dir (<state>/secrets): all read/write access denied if present.
        if let Some(core_secrets) = paths.state_dir.parent().map(|p| p.join("secrets"))
            && core_secrets.is_dir()
        {
            let _ = ensure_deny_ace(&core_secrets, restricted_sid, SECRET_DENY_MASK, inherit_all);
        }

        // Config files (drove.json, ai.json): read ok, writes denied if present.
        if paths.config_file.is_file() {
            let _ = ensure_deny_ace(&paths.config_file, restricted_sid, WRITE_DENY_MASK, NO_INHERITANCE);
        }
        if let Some(ai_cfg) = paths.config_file.parent().map(|p| p.join("ai.json"))
            && ai_cfg.is_file()
        {
            let _ = ensure_deny_ace(&ai_cfg, restricted_sid, WRITE_DENY_MASK, NO_INHERITANCE);
        }

        Ok(())
    }

    pub(super) fn probe_available() -> bool {
        let Some(exe) = crate::client::exe_path().or_else(|| std::env::current_exe().ok()) else {
            return false;
        };
        let Ok(token) = create_worker_job_token() else {
            return false;
        };
        let line_str = format!(
            "{} {} {}",
            crate::platform::quote(&exe.display().to_string()),
            crate::sandbox::WINDOWS_SANDBOX_SUBCOMMAND,
            PROBE_CHILD_ARG
        );
        let mut cmd_line = crate::platform::wide(line_str.as_ref());
        unsafe {
            let mut si: STARTUPINFOW = zeroed();
            si.cb = size_of::<STARTUPINFOW>() as u32;
            si.dwFlags = STARTF_USESTDHANDLES;
            si.hStdInput = INVALID_HANDLE_VALUE;
            si.hStdOutput = INVALID_HANDLE_VALUE;
            si.hStdError = INVALID_HANDLE_VALUE;
            let mut pi: PROCESS_INFORMATION = zeroed();
            let ok = CreateProcessAsUserW(
                token.as_raw_handle() as HANDLE,
                null(),
                cmd_line.as_mut_ptr(),
                null(),
                null(),
                0,
                CREATE_NO_WINDOW,
                null(),
                null(),
                &si,
                &mut pi,
            );
            if ok == 0 {
                return false;
            }
            let proc_handle = OwnedHandle::from_raw_handle(pi.hProcess as RawHandle);
            CloseHandle(pi.hThread);
            let waited = WaitForSingleObject(proc_handle.as_raw_handle() as HANDLE, 5_000);
            if waited != WAIT_OBJECT_0 {
                let _ = TerminateProcess(proc_handle.as_raw_handle() as HANDLE, 1);
                return false;
            }
            let mut code = 1u32;
            GetExitCodeProcess(proc_handle.as_raw_handle() as HANDLE, &mut code) != 0 && code == 0
        }
    }

    pub(super) fn run_entry(args: &[OsString]) -> i32 {
        if args.first().and_then(|a| a.to_str()) == Some(PROBE_CHILD_ARG) {
            return 0;
        }
        let mut use_restricted_token = false;
        let mut rest = args;
        while let Some(first) = rest.first().and_then(|a| a.to_str()) {
            if first == crate::sandbox::WINDOWS_RESTRICTED_TOKEN_FLAG {
                use_restricted_token = true;
                rest = &rest[1..];
            } else {
                break;
            }
        }
        let inner_os = match rest.iter().position(|a| a == "--") {
            Some(sep) => &rest[sep + 1..],
            None => rest,
        };
        if inner_os.is_empty() {
            eprintln!("error: missing command after --");
            return 1;
        }
        let inner_argv: Vec<String> = inner_os.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        match spawn_sandboxed_and_wait(&inner_argv, use_restricted_token) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: windows drove sandbox launch failed: {err}");
                1
            }
        }
    }

    fn spawn_sandboxed_and_wait(inner_argv: &[String], use_restricted_token: bool) -> io::Result<i32> {
        let env: BTreeMap<String, String> = crate::platform::utf8_vars().collect();
        let mut cmd_line = crate::platform::command_line(inner_argv, &env)?;
        let token = if use_restricted_token { create_worker_restricted_token()? } else { create_worker_job_token()? };

        unsafe {
            let h_in = GetStdHandle(STD_INPUT_HANDLE);
            let h_out = GetStdHandle(STD_OUTPUT_HANDLE);
            let h_err = GetStdHandle(STD_ERROR_HANDLE);

            let mut handles: Vec<HANDLE> = Vec::with_capacity(3);
            for h in [h_in, h_out, h_err] {
                if !h.is_null() && h != INVALID_HANDLE_VALUE && !handles.contains(&h) {
                    let _ = SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
                    handles.push(h);
                }
            }

            let mut pi: PROCESS_INFORMATION = zeroed();
            let started = if !handles.is_empty() {
                let mut attr_size = 0usize;
                InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut attr_size);
                let mut attr_buf = vec![0u8; attr_size];
                let attr_list = attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
                if InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let updated = UpdateProcThreadAttribute(
                    attr_list,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    handles.as_ptr().cast(),
                    handles.len() * size_of::<HANDLE>(),
                    null_mut(),
                    null(),
                );
                let mut si: STARTUPINFOEXW = zeroed();
                si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
                si.lpAttributeList = attr_list;
                si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
                si.StartupInfo.hStdInput = h_in;
                si.StartupInfo.hStdOutput = h_out;
                si.StartupInfo.hStdError = h_err;
                let ok = updated != 0
                    && CreateProcessAsUserW(
                        token.as_raw_handle() as HANDLE,
                        null(),
                        cmd_line.as_mut_ptr(),
                        null(),
                        null(),
                        1,
                        EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_SUSPENDED,
                        null(),
                        null(),
                        &si.StartupInfo,
                        &mut pi,
                    ) != 0;
                let err = io::Error::last_os_error();
                DeleteProcThreadAttributeList(attr_list);
                if !ok {
                    return Err(err);
                }
                true
            } else {
                let mut si: STARTUPINFOW = zeroed();
                si.cb = size_of::<STARTUPINFOW>() as u32;
                CreateProcessAsUserW(
                    token.as_raw_handle() as HANDLE,
                    null(),
                    cmd_line.as_mut_ptr(),
                    null(),
                    null(),
                    0,
                    CREATE_NO_WINDOW | CREATE_SUSPENDED,
                    null(),
                    null(),
                    &si,
                    &mut pi,
                ) != 0
            };

            if !started {
                return Err(io::Error::last_os_error());
            }

            let proc_handle = OwnedHandle::from_raw_handle(pi.hProcess as RawHandle);
            let thread_handle = OwnedHandle::from_raw_handle(pi.hThread as RawHandle);

            // Best-effort local KILL_ON_JOB_CLOSE job so the child dies if this wrapper dies.
            let _job = attach_kill_on_close_job(proc_handle.as_raw_handle() as HANDLE);

            ResumeThread(thread_handle.as_raw_handle() as HANDLE);
            drop(thread_handle);

            WaitForSingleObject(proc_handle.as_raw_handle() as HANDLE, INFINITE);
            let mut exit_code = 0u32;
            if GetExitCodeProcess(proc_handle.as_raw_handle() as HANDLE, &mut exit_code) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(exit_code as i32)
        }
    }

    unsafe fn attach_kill_on_close_job(process: HANDLE) -> Option<OwnedHandle> {
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return None;
            }
            let job = OwnedHandle::from_raw_handle(job as RawHandle);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            limits.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            let set = SetInformationJobObject(
                job.as_raw_handle() as HANDLE,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            (set != 0 && AssignProcessToJobObject(job.as_raw_handle() as HANDLE, process) != 0).then_some(job)
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn ensure_sandbox_acls(paths: &crate::sandbox::SandboxPaths) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        win_sandbox::ensure_sandbox_acls(paths)
    }
    #[cfg(not(windows))]
    {
        let _ = paths;
        Ok(())
    }
}

pub(super) fn probe_available() -> bool {
    #[cfg(windows)]
    {
        win_sandbox::probe_available()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub(super) fn run_entry(args: &[OsString]) -> i32 {
    #[cfg(windows)]
    {
        win_sandbox::run_entry(args)
    }
    #[cfg(not(windows))]
    {
        let _ = args;
        eprintln!("error: {WINDOWS_SANDBOX_SUBCOMMAND} is only supported on Windows");
        1
    }
}
