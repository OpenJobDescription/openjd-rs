// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Win32 API helpers for Windows session management.
//!
//! Mirrors Python `_win32/_helpers.py` and `_win32/_api.py`.

use std::collections::HashMap;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameSamCompatible};
use windows::Win32::Security::{LogonUserW, LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::GetCurrentProcessId;

/// Returns the current process user in SAM-compatible format (DOMAIN\user).
pub fn get_process_user() -> Result<String, windows::core::Error> {
    let mut size = 0u32;
    // First call to get required buffer size
    unsafe {
        let _ = GetUserNameExW(NameSamCompatible, None, &mut size);
    }
    if size == 0 {
        return Err(windows::core::Error::from_thread());
    }
    let mut buf = vec![0u16; size as usize];
    unsafe {
        // GetUserNameExW returns a Win32 BOOLEAN (u8): 0 on failure.
        if GetUserNameExW(NameSamCompatible, Some(PWSTR(buf.as_mut_ptr())), &mut size) == 0 {
            return Err(windows::core::Error::from_thread());
        }
    }
    Ok(String::from_utf16_lossy(&buf[..size as usize]))
}

/// Returns the Windows Session ID of the current process.
pub fn get_current_process_session_id() -> u32 {
    let mut session_id = 0u32;
    unsafe {
        let pid = GetCurrentProcessId();
        let _ = ProcessIdToSessionId(pid, &mut session_id);
    }
    session_id
}

/// Returns true if the current process is running in Windows Session 0
/// (i.e. as a service or via SSH).
pub fn is_session_zero() -> bool {
    get_current_process_session_id() == 0
}

/// Logon token wrapper that closes the handle on drop.
#[derive(Debug)]
pub struct LogonToken {
    handle: HANDLE,
}

impl LogonToken {
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn as_handle(&self) -> HANDLE {
        self.handle
    }
}

impl Drop for LogonToken {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// Parse a DDL (Down-Level Logon) format username into (user, domain) components.
///
/// - DDL format `DOMAIN\user` → `("user", Some("DOMAIN"))`
/// - UPN format `user@domain.com` or local `user` → unchanged, `(username, None)`
///   Windows resolves UPN and local names automatically when domain is NULL.
fn parse_ddl_domain_user(username: &str) -> (&str, Option<&str>) {
    if let Some((domain, user)) = username.split_once('\\') {
        (user, Some(domain))
    } else {
        (username, None)
    }
}

/// Attempt to log on as the given user with a password.
///
/// Returns a `LogonToken` that closes the handle on drop.
/// Supports DDL (`DOMAIN\user`), UPN (`user@domain.com`), and local usernames.
pub fn logon_user(username: &str, password: &str) -> Result<LogonToken, windows::core::Error> {
    let (user, domain) = parse_ddl_domain_user(username);
    let user_w: Vec<u16> = user.encode_utf16().chain(std::iter::once(0)).collect();
    let domain_w: Option<Vec<u16>> =
        domain.map(|d| d.encode_utf16().chain(std::iter::once(0)).collect());
    let domain_ptr = domain_w
        .as_ref()
        .map(|d| PCWSTR(d.as_ptr()))
        .unwrap_or(PCWSTR::null());
    let password_w: Vec<u16> = password.encode_utf16().chain(std::iter::once(0)).collect();
    let mut token = HANDLE::default();

    unsafe {
        LogonUserW(
            PCWSTR(user_w.as_ptr()),
            domain_ptr,
            PCWSTR(password_w.as_ptr()),
            LOGON32_LOGON_INTERACTIVE,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        )?;
    }

    Ok(LogonToken { handle: token })
}

/// Create an environment block for a logon token and return it as a HashMap.
///
/// Retries transient profile-unload-race errors. `CreateEnvironmentBlock`
/// reads from the user's registry hive (`HKEY_USERS\<SID>`); Windows unloads
/// that hive asynchronously when the profile's refcount drops to zero. When
/// a new logon for the same user races with a not-yet-complete unload of the
/// previous session, `CreateEnvironmentBlock` can fail with:
///
/// - `0x800703FA` `ERROR_KEY_DELETED` — "Illegal operation attempted on a
///   registry key that has been marked for deletion." This is the canonical
///   symptom observed in our cross-user test suite when tests run back-to-back
///   against the same Windows test user.
/// - `0x80070005` `E_ACCESSDENIED` — documented by Microsoft as a related
///   symptom of the same race.
///
/// Both are transient: the hive finishes unloading (and reloading under the
/// new logon) within milliseconds. The upstream Python implementation has a
/// first-hand comment describing this same error in
/// `_win32/_locate_executable.py`.
///
/// Retries are bounded: 5 attempts with geometric backoff (~20/40/80/160 ms,
/// worst-case ~300 ms total) so a real failure still surfaces promptly.
pub fn environment_for_user(
    token: HANDLE,
) -> Result<HashMap<String, String>, windows::core::Error> {
    /// `ERROR_KEY_DELETED` as an HRESULT (`HRESULT_FROM_WIN32(1018)`).
    const ERROR_KEY_DELETED_HRESULT: u32 = 0x800703FA;
    /// `E_ACCESSDENIED` — documented transient symptom of the profile-unload race.
    const E_ACCESSDENIED_HRESULT: u32 = 0x80070005;
    const MAX_ATTEMPTS: u32 = 5;

    let mut attempt: u32 = 0;
    loop {
        let mut block_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let result = unsafe { CreateEnvironmentBlock(&mut block_ptr, Some(token), false) };

        match result {
            Ok(()) => {
                // `CreateEnvironmentBlock` writes a pointer to the environment
                // block into `block_ptr` on success. An `Ok(())` with a null
                // pointer would indicate a Windows API misbehavior; guard
                // defensively rather than dereferencing or passing to
                // `DestroyEnvironmentBlock`.
                if block_ptr.is_null() {
                    return Ok(HashMap::new());
                }
                let env = parse_environment_block(block_ptr);
                unsafe {
                    let _ = DestroyEnvironmentBlock(block_ptr);
                }
                return Ok(env);
            }
            Err(e) => {
                let code = e.code().0 as u32;
                let transient = code == ERROR_KEY_DELETED_HRESULT || code == E_ACCESSDENIED_HRESULT;
                attempt += 1;
                if !transient || attempt >= MAX_ATTEMPTS {
                    return Err(e);
                }
                // Geometric backoff: 20, 40, 80, 160 ms.
                let backoff_ms = 20u64 << (attempt - 1);
                std::thread::sleep(std::time::Duration::from_millis(backoff_ms));
            }
        }
    }
}

/// Parse a Win32 environment block (null-delimited, double-null terminated).
///
/// Returns an empty map if `block` is null.
fn parse_environment_block(block: *mut std::ffi::c_void) -> HashMap<String, String> {
    let mut env = HashMap::new();
    if block.is_null() {
        return env;
    }
    let mut ptr = block as *const u16;

    unsafe {
        loop {
            let start = ptr;
            let mut len = 0usize;
            while *ptr != 0 {
                ptr = ptr.add(1);
                len += 1;
            }
            if len == 0 {
                break;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(start, len));
            if let Some((key, val)) = s.split_once('=') {
                env.insert(key.to_string(), val.to_string());
            }
            ptr = ptr.add(1);
        }
    }

    env
}

/// Build a null-delimited, double-null-terminated environment block from a HashMap.
///
/// Suitable for `CreateProcessAsUserW` / `CreateProcessWithLogonW`
/// with `CREATE_UNICODE_ENVIRONMENT`.
pub fn environment_block_from_map(env: &HashMap<String, String>) -> Vec<u16> {
    let mut block = Vec::new();
    for (key, val) in env {
        let entry: Vec<u16> = format!("{key}={val}").encode_utf16().collect();
        block.extend_from_slice(&entry);
        block.push(0);
    }
    block.push(0);
    block
}

// ---------------------------------------------------------------------------
// Cross-user process spawning
// ---------------------------------------------------------------------------

use windows::Win32::Foundation::{SetHandleInformation, HANDLE_FLAGS, HANDLE_FLAG_INHERIT};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, CreateProcessWithLogonW, CREATE_NEW_PROCESS_GROUP,
    CREATE_UNICODE_ENVIRONMENT, LOGON_WITH_PROFILE, PROCESS_INFORMATION, STARTUPINFOW,
    STARTUPINFOW_FLAGS,
};

/// Result of spawning a cross-user process.
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct SpawnedProcess {
    pub process_handle: HANDLE,
    pub pid: u32,
    /// Read end of the stdout pipe. Caller owns this handle.
    pub stdout_read: std::os::windows::io::OwnedHandle,
    /// Write end of the stdin pipe. Caller owns this handle.
    /// None if stdin was not requested.
    pub stdin_write: Option<std::os::windows::io::OwnedHandle>,
}

/// Merge the user's environment block with additional env vars.
///
/// All keys are uppercased for Windows case-insensitivity.
/// Entries with `None` values are removed.
fn merge_environment(
    token: HANDLE,
    extra: &HashMap<String, Option<String>>,
) -> Result<Vec<u16>, String> {
    let user_env =
        environment_for_user(token).map_err(|e| format!("CreateEnvironmentBlock failed: {e}"))?;

    let mut merged: HashMap<String, String> = user_env
        .into_iter()
        .map(|(k, v)| (k.to_uppercase(), v))
        .collect();

    for (k, v) in extra {
        match v {
            Some(val) => {
                merged.insert(k.to_uppercase(), val.clone());
            }
            None => {
                merged.remove(&k.to_uppercase());
            }
        }
    }

    Ok(environment_block_from_map(&merged))
}

/// Create an inheritable pipe, returning (read_handle, write_handle).
/// The read end is inheritable (for the child), the write end is not.
fn create_stdout_pipe() -> Result<(HANDLE, HANDLE), String> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: true.into(),
    };
    let mut read_handle = HANDLE::default();
    let mut write_handle = HANDLE::default();

    unsafe {
        CreatePipe(&mut read_handle, &mut write_handle, Some(&sa), 0)
            .map_err(|e| format!("CreatePipe failed: {e}"))?;
        // The read end should NOT be inherited by the child
        SetHandleInformation(read_handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0))
            .map_err(|e| format!("SetHandleInformation failed: {e}"))?;
    }

    Ok((read_handle, write_handle))
}

/// Create an inheritable pipe for stdin, returning (read_handle, write_handle).
/// The write end is inheritable (for the caller), the read end is inheritable (for the child).
fn create_stdin_pipe() -> Result<(HANDLE, HANDLE), String> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: true.into(),
    };
    let mut read_handle = HANDLE::default();
    let mut write_handle = HANDLE::default();

    unsafe {
        CreatePipe(&mut read_handle, &mut write_handle, Some(&sa), 0)
            .map_err(|e| format!("CreatePipe (stdin) failed: {e}"))?;
        // The write end should NOT be inherited by the child
        SetHandleInformation(write_handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0))
            .map_err(|e| format!("SetHandleInformation (stdin) failed: {e}"))?;
    }

    Ok((read_handle, write_handle))
}

/// Spawn a process as another user.
///
/// Uses `CreateProcessWithLogonW` when a password is provided, or
/// `CreateProcessAsUserW` when a logon token is provided.
pub fn spawn_as_user(
    args: &[String],
    env_vars: &HashMap<String, Option<String>>,
    working_dir: Option<&std::path::Path>,
    password: Option<&str>,
    username: &str,
    logon_token: Option<HANDLE>,
) -> Result<SpawnedProcess, String> {
    spawn_as_user_impl(
        args,
        env_vars,
        working_dir,
        password,
        username,
        logon_token,
        false,
    )
}

/// Spawn a process as another user with bidirectional pipes (stdin + stdout).
pub fn spawn_as_user_with_stdin(
    args: &[String],
    env_vars: &HashMap<String, Option<String>>,
    working_dir: Option<&std::path::Path>,
    password: Option<&str>,
    username: &str,
    logon_token: Option<HANDLE>,
) -> Result<SpawnedProcess, String> {
    spawn_as_user_impl(
        args,
        env_vars,
        working_dir,
        password,
        username,
        logon_token,
        true,
    )
}

fn spawn_as_user_impl(
    args: &[String],
    env_vars: &HashMap<String, Option<String>>,
    working_dir: Option<&std::path::Path>,
    password: Option<&str>,
    username: &str,
    logon_token: Option<HANDLE>,
    with_stdin: bool,
) -> Result<SpawnedProcess, String> {
    use std::os::windows::io::FromRawHandle;

    let (stdout_read, stdout_write) = create_stdout_pipe()?;
    let stdin_pipe = if with_stdin {
        Some(create_stdin_pipe()?)
    } else {
        None
    };
    let stdin_read = stdin_pipe.map(|(r, _)| r).unwrap_or(HANDLE::default());
    let stdin_write_handle = stdin_pipe.map(|(_, w)| w);

    // Build command line
    let cmdline_str = args_to_cmdline(args);
    let mut cmdline: Vec<u16> = cmdline_str
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let cwd = working_dir.map(|d| {
        let s: Vec<u16> = d
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        s
    });
    let cwd_ptr = cwd
        .as_ref()
        .map(|s| PCWSTR(s.as_ptr()))
        .unwrap_or(PCWSTR::null());

    // STARTUPINFOW: redirect stdout+stderr to our pipe
    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTUPINFOW_FLAGS(0x00000100 | 0x00000001), // STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW
        wShowWindow: 0,                                       // SW_HIDE
        hStdOutput: stdout_write,
        hStdError: stdout_write, // merge stderr into stdout
        hStdInput: stdin_read,
        ..Default::default()
    };

    let mut pi = PROCESS_INFORMATION::default();
    let creation_flags = CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT;

    let result = if let Some(pw) = password {
        let (user_part, domain_part) = parse_ddl_domain_user(username);
        let user_w: Vec<u16> = user_part.encode_utf16().chain(std::iter::once(0)).collect();
        let domain_w: Option<Vec<u16>> =
            domain_part.map(|d| d.encode_utf16().chain(std::iter::once(0)).collect());
        let domain_ptr = domain_w
            .as_ref()
            .map(|d| PCWSTR(d.as_ptr()))
            .unwrap_or(PCWSTR::null());
        let pw_w: Vec<u16> = pw.encode_utf16().chain(std::iter::once(0)).collect();

        // For password path, logon to get env block, then call CreateProcessWithLogonW
        let token = logon_user(username, pw).map_err(|e| format!("LogonUser failed: {e}"))?;
        let mut env_block = merge_environment(token.as_handle(), env_vars)?;

        unsafe {
            CreateProcessWithLogonW(
                PCWSTR(user_w.as_ptr()),
                domain_ptr,
                PCWSTR(pw_w.as_ptr()),
                LOGON_WITH_PROFILE,
                PCWSTR::null(), // application name
                Some(PWSTR(cmdline.as_mut_ptr())),
                creation_flags,
                Some(env_block.as_mut_ptr() as *const std::ffi::c_void),
                cwd_ptr,
                &si,
                &mut pi,
            )
        }
    } else if let Some(token) = logon_token {
        let mut env_block = merge_environment(token, env_vars)?;

        unsafe {
            CreateProcessAsUserW(
                Some(token),
                PCWSTR::null(),
                Some(PWSTR(cmdline.as_mut_ptr())),
                None, // process security attributes
                None, // thread security attributes
                true, // inherit handles
                creation_flags,
                Some(env_block.as_mut_ptr() as *const std::ffi::c_void),
                cwd_ptr,
                &si,
                &mut pi,
            )
        }
    } else {
        return Err("Must provide either password or logon_token".into());
    };

    // Close the write end of the stdout pipe (child has it now)
    unsafe {
        let _ = CloseHandle(stdout_write);
    }
    // Close the read end of the stdin pipe (child has it now)
    if stdin_pipe.is_some() {
        unsafe {
            let _ = CloseHandle(stdin_read);
        }
    }

    result.map_err(|e| format!("CreateProcess failed: {e}"))?;

    // Close the thread handle (we only need the process handle)
    unsafe {
        let _ = CloseHandle(pi.hThread);
    }

    let stdout_owned = unsafe {
        std::os::windows::io::OwnedHandle::from_raw_handle(
            stdout_read.0 as std::os::windows::io::RawHandle,
        )
    };

    let stdin_owned = stdin_write_handle.map(|h| unsafe {
        std::os::windows::io::OwnedHandle::from_raw_handle(h.0 as std::os::windows::io::RawHandle)
    });

    Ok(SpawnedProcess {
        process_handle: pi.hProcess,
        pid: pi.dwProcessId,
        stdout_read: stdout_owned,
        stdin_write: stdin_owned,
    })
}

/// Convert args to a Windows command line string.
fn args_to_cmdline(args: &[String]) -> String {
    // Use the same algorithm as Rust's std::process::Command on Windows
    let mut cmdline = String::new();
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            cmdline.push(' ');
        }
        append_arg(&mut cmdline, arg);
    }
    cmdline
}

/// Append a single argument to a command line, quoting as needed.
/// Follows the Windows command-line escaping convention.
fn append_arg(cmdline: &mut String, arg: &str) {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        cmdline.push_str(arg);
        return;
    }
    cmdline.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
        } else {
            if c == '"' {
                for _ in 0..=backslashes {
                    cmdline.push('\\');
                }
            }
            backslashes = 0;
        }
        cmdline.push(c);
    }
    for _ in 0..backslashes {
        cmdline.push('\\');
    }
    cmdline.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ddl_domain_user_ddl_format() {
        let (user, domain) = parse_ddl_domain_user("MYDOMAIN\\jsmith");
        assert_eq!(user, "jsmith");
        assert_eq!(domain, Some("MYDOMAIN"));
    }

    #[test]
    fn parse_ddl_domain_user_upn_format() {
        let (user, domain) = parse_ddl_domain_user("jsmith@domain.com");
        assert_eq!(user, "jsmith@domain.com");
        assert_eq!(domain, None);
    }

    #[test]
    fn parse_ddl_domain_user_local_user() {
        let (user, domain) = parse_ddl_domain_user("localuser");
        assert_eq!(user, "localuser");
        assert_eq!(domain, None);
    }

    #[test]
    fn get_process_user_returns_sam_compatible_name() {
        let name = get_process_user().expect("GetUserNameExW succeeds for the current process");
        let (user, domain) = parse_ddl_domain_user(&name);
        assert!(
            domain.is_some_and(|d| !d.is_empty()),
            "expected DOMAIN\\user, got {name:?}"
        );
        assert!(!user.is_empty(), "expected DOMAIN\\user, got {name:?}");
        assert!(
            !name.contains('\0'),
            "name includes the NUL terminator: {name:?}"
        );
        if let Ok(env_user) = std::env::var("USERNAME") {
            assert!(
                user.eq_ignore_ascii_case(&env_user),
                "user part {user:?} of {name:?} does not match USERNAME {env_user:?}"
            );
        }
    }
}
