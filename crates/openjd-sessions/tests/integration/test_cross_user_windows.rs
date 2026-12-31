// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Cross-user Windows helper tests for openjd-sessions.
//!
//! All tests are `#[ignore]` — they require a Windows test user with:
//!   OPENJD_TEST_WIN_USER_NAME / OPENJD_TEST_WIN_USER_PASSWORD
//!
//! Run with: cargo test -p openjd-sessions --features test-utils --test test_cross_user_windows -- --include-ignored --test-threads=1
//!
//! These tests mirror the Linux cross-user tests in `test_cross_user.rs` and
//! the Python `TestLoggingSubprocessWindowsCrossUser` tests.
//!
//! IMPORTANT: These tests MUST run with --test-threads=1 because
//! CreateProcessWithLogonW fails with ERROR_SERVICE_ALREADY_RUNNING (0x80070420)
//! when multiple concurrent logons for the same user are attempted.
#![cfg(windows)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use openjd_sessions::action::ActionState;
use openjd_sessions::session::{Session, SessionCancelHandle, SessionConfig};
use openjd_sessions::session_user::{BadCredentialsError, WindowsSessionUser};
use openjd_sessions::SessionUser;

// ---------------------------------------------------------------------------
// DACL inspection helpers (mirror Python utils/windows_acl_helper.py).
//
// Duplicated here (and in tests/test_windows_permissions.rs) because Rust
// integration tests are each their own crate — there is no convenient
// cross-file shared module without a `tests/support/` mod that every test
// file must `mod support;` into. The helpers are small and stable.
// ---------------------------------------------------------------------------

/// FILE_ALL_ACCESS = 0x1F01FF — Full Control.
const FULL_CONTROL_MASK: u32 = 0x001F01FF;
/// Modify access: FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE | FILE_DELETE_CHILD.
const MODIFY_READ_WRITE_MASK: u32 = 0x001301FF;

/// Return all ACEs on a path: `Vec<(principal_name, allowed_masks, denied_masks)>`.
///
/// Mirrors Python `windows_acl_helper.get_aces_for_object`.
fn get_aces_for_object(path: &str) -> Vec<(String, Vec<u32>, Vec<u32>)> {
    use windows::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        GetAce, LookupAccountSidW, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, PSID, SID_NAME_USE,
    };

    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
    const ACCESS_DENIED_ACE_TYPE: u8 = 1;

    let path_w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut dacl_ptr = std::ptr::null_mut::<ACL>();
    let mut sd = windows::Win32::Security::PSECURITY_DESCRIPTOR::default();

    unsafe {
        let result = GetNamedSecurityInfoW(
            windows::core::PCWSTR(path_w.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl_ptr),
            None,
            &mut sd,
        );
        assert!(result.is_ok(), "GetNamedSecurityInfoW failed: {result:?}");
    }

    let acl_ref = unsafe { &*dacl_ptr };
    let ace_count = acl_ref.AceCount as u32;
    let mut results: Vec<(String, Vec<u32>, Vec<u32>)> = Vec::new();

    for i in 0..ace_count {
        let mut ace_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let ok = unsafe { GetAce(dacl_ptr as *const ACL, i, &mut ace_ptr) };
        assert!(ok.is_ok(), "GetAce failed for index {i}");

        let header = unsafe { &*(ace_ptr as *const ACE_HEADER) };
        let ace_type = header.AceType;
        let access_mask = unsafe { *((ace_ptr as *const u8).add(4) as *const u32) };
        let sid_ptr = unsafe { (ace_ptr as *const u8).add(8) };

        let mut name_size: u32 = 0;
        let mut domain_size: u32 = 0;
        let mut sid_type = SID_NAME_USE::default();
        unsafe {
            let _ = LookupAccountSidW(
                None,
                PSID(sid_ptr as *mut _),
                Some(windows::core::PWSTR(std::ptr::null_mut())),
                &mut name_size,
                Some(windows::core::PWSTR(std::ptr::null_mut())),
                &mut domain_size,
                &mut sid_type,
            );
        }
        let mut name_buf = vec![0u16; name_size as usize];
        let mut domain_buf = vec![0u16; domain_size as usize];
        unsafe {
            let _ = LookupAccountSidW(
                None,
                PSID(sid_ptr as *mut _),
                Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                &mut name_size,
                Some(windows::core::PWSTR(domain_buf.as_mut_ptr())),
                &mut domain_size,
                &mut sid_type,
            );
        }
        let account_name = String::from_utf16_lossy(&name_buf[..name_size as usize]);

        let existing = results
            .iter_mut()
            .find(|(n, _, _)| n.eq_ignore_ascii_case(&account_name));
        match existing {
            Some((_, allowed, denied)) => {
                if ace_type == ACCESS_ALLOWED_ACE_TYPE {
                    allowed.push(access_mask);
                } else if ace_type == ACCESS_DENIED_ACE_TYPE {
                    denied.push(access_mask);
                }
            }
            None => {
                let (mut allowed, mut denied) = (Vec::new(), Vec::new());
                if ace_type == ACCESS_ALLOWED_ACE_TYPE {
                    allowed.push(access_mask);
                } else if ace_type == ACCESS_DENIED_ACE_TYPE {
                    denied.push(access_mask);
                }
                results.push((account_name, allowed, denied));
            }
        }
    }

    if !sd.0.is_null() {
        unsafe {
            windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(sd.0)));
        }
    }

    results
}

/// Mirrors Python `windows_acl_helper.principal_has_access_to_object`: true iff
/// the principal has exactly one allowed ACE with `expected_mask` and no denied ACEs.
fn principal_has_access(path: &str, principal: &str, expected_mask: u32) -> bool {
    let aces = get_aces_for_object(path);
    aces.iter().any(|(name, allowed, denied)| {
        name.eq_ignore_ascii_case(principal) && allowed == &[expected_mask] && denied.is_empty()
    })
}

/// Return the process user's bare username (without DOMAIN\ or @domain).
fn process_user_bare() -> String {
    let process_user = openjd_sessions::win32::get_process_user().unwrap();
    if process_user.contains('\\') {
        process_user.split('\\').next_back().unwrap().to_string()
    } else if process_user.contains('@') {
        process_user.split('@').next().unwrap().to_string()
    } else {
        process_user
    }
}

fn require_windows_user() -> Arc<WindowsSessionUser> {
    let user =
        std::env::var("OPENJD_TEST_WIN_USER_NAME").expect("OPENJD_TEST_WIN_USER_NAME must be set");
    let password = std::env::var("OPENJD_TEST_WIN_USER_PASSWORD")
        .expect("OPENJD_TEST_WIN_USER_PASSWORD must be set");
    Arc::new(
        WindowsSessionUser::with_password(&user, &password)
            .expect("Failed to create WindowsSessionUser — check credentials"),
    )
}

fn windows_user_name() -> String {
    std::env::var("OPENJD_TEST_WIN_USER_NAME").expect("OPENJD_TEST_WIN_USER_NAME must be set")
}

/// Create a session root for cross-user tests.
///
/// Deliberately NOT under `%TEMP%`: on GitHub runners `%TEMP%` is the
/// process user's profile Temp with an 8.3 short component
/// (`C:\Users\RUNNER~1\...`). Windows PowerShell normalizes its startup
/// working directory by enumerating each parent directory, and other users
/// lack List Folder access on the profile directory — so powershell running
/// as the session user fails with `UnauthorizedAccessException` before
/// executing any command (cmd.exe performs no such normalization and is
/// unaffected). See https://github.com/PowerShell/PowerShell/issues/7760
/// and https://github.com/actions/runner-images/issues/712.
///
/// `%PUBLIC%` is listable by all local users, mirroring production session
/// roots under `C:\ProgramData`.
fn test_session_root() -> PathBuf {
    let public = std::env::var("PUBLIC").unwrap_or_else(|_| r"C:\Users\Public".to_string());
    let tmp = tempfile::Builder::new()
        .prefix("openjd-cross-user-")
        .tempdir_in(public)
        .unwrap();
    let root = tmp.path().to_path_buf();
    std::mem::forget(tmp);
    root
}

fn make_session(user: Arc<WindowsSessionUser>) -> Session {
    let root = test_session_root();
    let config = SessionConfig {
        limits: Default::default(),
        session_id: "cross-user-win-test".into(),
        job_parameter_values: HashMap::new(),
        path_mapping_rules: None,
        retain_working_dir: false,
        callback: None,
        os_env_vars: None,
        session_root_directory: Some(root),
        user: Some(user),
        profile: None,
        cancel_token: None,
        debug_collect_stdout: true,
        echo_openjd_directives: true,
        sticky_bit_policy: openjd_sessions::StickyBitPolicy::Disabled,
    };
    Session::with_config(config).unwrap()
}

// ── Helper-level tests ──
// These spawn CrossUserHelperWin directly via the helper binary protocol,
// driving it the same way the Linux tests drive CrossUserHelper via sudo.

fn helper_path() -> PathBuf {
    let p = PathBuf::from(env!("OPENJD_HELPER_BINARY_PATH"));
    if !p.exists() {
        panic!(
            "Helper binary not found at {}. Build openjd-sessions first.",
            p.display()
        );
    }
    p
}

/// Spawn the helper as the test user via `runas`-style CreateProcessWithLogonW.
/// We reuse the session's `spawn_as_user_with_stdin` to launch the helper binary
/// as the target user, then communicate over stdin/stdout JSON protocol.
struct CrossUserTestHelper {
    process_handle: windows::Win32::Foundation::HANDLE,
    stdin: std::io::BufWriter<std::fs::File>,
    reader: BufReader<std::fs::File>,
    /// Every response read so far, reported if reading from the helper fails.
    responses: Vec<serde_json::Value>,
}

impl CrossUserTestHelper {
    /// Test token. See `TEST_TOKEN` in `test_helper.rs` for why the length
    /// matters; the contents are irrelevant as long as they're 22 ASCII chars.
    const TEST_TOKEN: &'static str = "AbCdEfGhIjKlMnOpQrStUv";

    fn spawn(user: &WindowsSessionUser) -> Self {
        let spawned = openjd_sessions::win32::spawn_as_user_with_stdin(
            &[
                helper_path().to_string_lossy().to_string(),
                "--auth-token".to_string(),
                Self::TEST_TOKEN.to_string(),
            ],
            &HashMap::new(),
            None,
            user.password(),
            user.user(),
            user.logon_token(),
        )
        .expect("Failed to spawn helper as test user");

        let stdin_file: std::fs::File = spawned.stdin_write.expect("stdin pipe").into();
        let stdout_file: std::fs::File = spawned.stdout_read.into();

        Self {
            process_handle: spawned.process_handle,
            stdin: std::io::BufWriter::new(stdin_file),
            reader: BufReader::new(stdout_file),
            responses: Vec::new(),
        }
    }

    fn send(&mut self, msg: &str) {
        writeln!(self.stdin, "{msg}").expect("write to helper stdin");
        self.stdin.flush().expect("flush helper stdin");
    }

    fn send_run(&mut self, command: &str, args: &[&str], env: &serde_json::Value) {
        let cmd = serde_json::json!({
            "token": Self::TEST_TOKEN,
            "command": command,
            "args": args,
            "env": env,
            "cwd": cwd(),
        });
        let msg = serde_json::to_string(&cmd).unwrap();
        self.send(&msg);
    }

    fn send_cancel_terminate(&mut self) {
        self.send(&format!(
            r#"{{"token":"{}","cancel":"TERMINATE"}}"#,
            Self::TEST_TOKEN
        ));
    }

    fn send_cancel_notify_then_terminate(&mut self, notify_period_in_seconds: u64) {
        self.send(&format!(
            r#"{{"token":"{}","cancel":"NOTIFY_THEN_TERMINATE","notifyPeriodInSeconds":{}}}"#,
            Self::TEST_TOKEN,
            notify_period_in_seconds,
        ));
    }

    /// Read one JSON response from the helper.
    ///
    /// Panics with a description of the helper's state if its stdout ends or
    /// can't be read, and with the raw line if the line isn't JSON, rather
    /// than handing an empty string to the JSON parser.
    fn read_line(&mut self) -> serde_json::Value {
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            // EOF: every write handle to the helper's stdout pipe is closed.
            // (std reports ERROR_BROKEN_PIPE on a pipe read as Ok(0).)
            Ok(0) => panic!(
                "helper stdout reached EOF before the expected response; {}",
                self.helper_state()
            ),
            Ok(_) => {}
            Err(e) => panic!("read from helper stdout: {e}; {}", self.helper_state()),
        }
        let v: serde_json::Value = serde_json::from_str(line.trim())
            .unwrap_or_else(|e| panic!("parse helper response JSON: {e}; line: {line:?}"));
        self.responses.push(v.clone());
        v
    }

    /// Describe how the helper process ended, for a failed read.
    ///
    /// Waits up to 5 s for the helper to exit, then reports its exit code
    /// and every response read before the failure. Exit code 1 is what the
    /// helper's own `kill_process` passes to `TerminateProcess`, and an
    /// `0xC000xxxx` NTSTATUS is usually a crash. If the wait times out, the
    /// helper is still running and only its stdout ended.
    fn helper_state(&self) -> String {
        use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
        let mut code = 0u32;
        // SAFETY: `process_handle` is the `hProcess` that
        // `CreateProcessWithLogonW` returned through
        // `spawn_as_user_with_stdin`; `subprocess.rs` waits on and reads the
        // exit code of the same kind of handle. Only `shutdown` closes it,
        // and `shutdown` takes `self` by value, so it is still open while
        // `&self` exists. `code` is a live local the call writes through.
        // The wait is bounded, so this can't hang.
        let (wait, got_code) = unsafe {
            let wait = WaitForSingleObject(self.process_handle, 5000);
            (wait, GetExitCodeProcess(self.process_handle, &mut code))
        };
        let exit = if wait == WAIT_OBJECT_0 {
            match got_code {
                Ok(()) => format!("helper exited with code {code:#010x}"),
                Err(e) => format!("helper exited, exit code unavailable ({e})"),
            }
        } else if wait == WAIT_TIMEOUT {
            "helper still running after 5 s".to_string()
        } else {
            format!("waiting for the helper failed ({wait:?})")
        };
        format!("{exit}; responses before this: {:?}", self.responses)
    }

    fn read_until_done(&mut self) -> Vec<serde_json::Value> {
        let mut responses = Vec::new();
        loop {
            let v = self.read_line();
            let done = v.get("exited").is_some() || v.get("error").is_some();
            responses.push(v);
            if done {
                break;
            }
        }
        responses
    }

    fn shutdown(mut self) {
        self.send(&format!(
            r#"{{"token":"{}","shutdown":true}}"#,
            Self::TEST_TOKEN
        ));
        unsafe {
            let _ =
                windows::Win32::System::Threading::WaitForSingleObject(self.process_handle, 5000);
            let _ = windows::Win32::Foundation::CloseHandle(self.process_handle);
        }
    }
}

/// Use C:\Windows\Temp as the cwd for helper commands — it's universally
/// accessible, unlike the current user's temp dir which the test user may
/// not have permission to access.
fn cwd() -> String {
    r"C:\Windows\Temp".to_string()
}

// === Cross-user helper: identity ===

/// Run `whoami` as the target user — verify stdout contains the target username.
/// Mirrors: Linux test_cross_user_subprocess_basic, Python test_basic_operation_success
#[test]
#[ignore]
fn test_cross_user_helper_whoami() {
    let user = require_windows_user();
    let user_name = windows_user_name();
    let mut h = CrossUserTestHelper::spawn(&user);

    h.send_run("whoami", &[], &serde_json::json!({}));
    let resp = h.read_until_done();

    assert!(
        resp.iter().any(|v| v
            .get("out")
            .and_then(|o| o.as_str())
            .is_some_and(|s| s.to_lowercase().contains(&user_name.to_lowercase()))),
        "Expected '{}' in output, got: {resp:?}",
        user_name
    );
    assert_eq!(resp.last().unwrap()["exited"], 0, "whoami should exit 0");

    h.shutdown();
}

// === Cross-user helper: exit code ===

/// Verify non-zero exit codes propagate through the helper.
/// Mirrors: Python test_basic_operation_failure
#[test]
#[ignore]
fn test_cross_user_helper_exit_code() {
    let user = require_windows_user();
    let mut h = CrossUserTestHelper::spawn(&user);

    h.send_run("cmd", &["/c", "exit 42"], &serde_json::json!({}));
    let resp = h.read_until_done();
    assert_eq!(
        resp.last().unwrap()["exited"],
        42,
        "should get exit code 42, got: {resp:?}"
    );

    h.shutdown();
}

// === Cross-user helper: env vars ===

/// Verify env vars are propagated to the cross-user subprocess.
/// Mirrors: Linux test_cross_user_runner_env_vars
#[test]
#[ignore]
fn test_cross_user_helper_env_vars() {
    let user = require_windows_user();
    let mut h = CrossUserTestHelper::spawn(&user);

    h.send_run(
        "cmd",
        &["/c", "echo %OPENJD_TEST_VAR%"],
        &serde_json::json!({"OPENJD_TEST_VAR": "test_value_123"}),
    );
    let resp = h.read_until_done();
    assert!(
        resp.iter().any(|v| v
            .get("out")
            .and_then(|o| o.as_str())
            .is_some_and(|s| s.contains("test_value_123"))),
        "Env var not found in output: {resp:?}"
    );
    assert_eq!(resp.last().unwrap()["exited"], 0);

    h.shutdown();
}

// === Cross-user helper: no env inheritance ===

/// Verify host-process env vars do NOT leak into the cross-user subprocess.
/// Mirrors: Linux test_cross_user_no_env_inheritance, Python test_does_not_inherit_env_vars_windows
#[test]
#[ignore]
fn test_cross_user_helper_no_env_inheritance() {
    let unique_var = format!("OPENJD_UNIQUE_{}", std::process::id());
    unsafe { std::env::set_var(&unique_var, "should_not_appear") };

    let user = require_windows_user();
    let mut h = CrossUserTestHelper::spawn(&user);

    h.send_run("cmd", &["/c", "set"], &serde_json::json!({}));
    let resp = h.read_until_done();
    assert!(
        !resp.iter().any(|v| v
            .get("out")
            .and_then(|o| o.as_str())
            .is_some_and(|s| s.contains(&unique_var))),
        "Host env var leaked: {}",
        unique_var
    );

    unsafe { std::env::remove_var(&unique_var) };
    h.shutdown();
}

// === Cross-user helper: TERMINATE cancellation ===

/// Send TERMINATE cancel — process should die quickly.
/// Mirrors: Linux test_cross_user_subprocess_terminate, Python test_terminate_ends_process
#[test]
#[ignore]
fn test_cross_user_helper_terminate() {
    let user = require_windows_user();
    let mut h = CrossUserTestHelper::spawn(&user);

    h.send_run("ping", &["-n", "31", "127.0.0.1"], &serde_json::json!({}));
    let pid_resp = h.read_line();
    assert!(
        pid_resp.get("pid").is_some(),
        "should get pid, got: {pid_resp:?}"
    );

    std::thread::sleep(Duration::from_millis(500));

    let start = std::time::Instant::now();
    h.send_cancel_terminate();
    let resp = h.read_until_done();
    let elapsed = start.elapsed();

    let last = resp.last().unwrap();
    assert!(last.get("exited").is_some(), "got: {resp:?}");
    assert!(
        elapsed < Duration::from_secs(10),
        "TERMINATE should kill quickly, took {elapsed:?}"
    );

    h.shutdown();
}

// === Cross-user helper: NOTIFY_THEN_TERMINATE cancellation ===

/// Send NOTIFY_THEN_TERMINATE — process should exit within grace period.
/// Mirrors: Linux test_cross_user_subprocess_notify, Python test_notify_ends_process
#[test]
#[ignore]
fn test_cross_user_helper_notify_then_terminate() {
    let user = require_windows_user();
    let mut h = CrossUserTestHelper::spawn(&user);

    h.send_run("ping", &["-n", "31", "127.0.0.1"], &serde_json::json!({}));
    let pid_resp = h.read_line();
    assert!(
        pid_resp.get("pid").is_some(),
        "should get pid, got: {pid_resp:?}"
    );

    std::thread::sleep(Duration::from_millis(500));

    let start = std::time::Instant::now();
    h.send_cancel_notify_then_terminate(5);
    let resp = h.read_until_done();
    let elapsed = start.elapsed();

    let last = resp.last().unwrap();
    assert!(last.get("exited").is_some(), "got: {resp:?}");
    assert!(
        elapsed < Duration::from_secs(10),
        "cancel should finish within the grace window, took {elapsed:?}"
    );

    h.shutdown();
}

// === Cross-user helper: command not found ===

/// Nonexistent command should return an error response.
/// Mirrors: Python test_failed_run_as_windows_user
#[test]
#[ignore]
fn test_cross_user_helper_command_not_found() {
    let user = require_windows_user();
    let mut h = CrossUserTestHelper::spawn(&user);

    h.send_run("nonexistent_binary_xyz_12345", &[], &serde_json::json!({}));
    let resp = h.read_until_done();
    assert!(
        resp.last().unwrap().get("error").is_some(),
        "should get error for nonexistent binary, got: {resp:?}"
    );

    h.shutdown();
}

// === Session-level: run_subprocess as Windows user ===

/// Verify Session::run_subprocess runs as the configured target user.
/// Mirrors: Linux test_cross_user_session_run_subprocess
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_run_subprocess() {
    let user = require_windows_user();
    let user_name = windows_user_name();
    let mut session = make_session(user);
    let r = session
        .run_subprocess("whoami", None, None, None, true, None)
        .await
        .unwrap();
    assert_eq!(r.state, ActionState::Success);
    assert!(
        r.stdout.to_lowercase().contains(&user_name.to_lowercase()),
        "Expected '{}' in stdout: {}",
        user_name,
        r.stdout
    );
    session.cleanup();
}

/// A command whose Run request is over the helper's request limit fails to
/// start with an error that says what is too big, and the helper still runs
/// the session's next action: the environment's onExit.
/// Mirrors: Linux test_cross_user_request_over_the_limit_fails_to_start
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_request_over_the_limit_fails_to_start() {
    use openjd_expr::format_string::FormatString;
    use openjd_model::job::{Action, Environment, EnvironmentActions, EnvironmentScript};

    let env = Environment {
        name: "Env".into(),
        description: None,
        variables: None,
        resolved_symtab: crate::symbol_tables::empty_symbol_table(),
        script: Some(EnvironmentScript {
            let_bindings: None,
            embedded_files: None,
            actions: EnvironmentActions {
                on_enter: None,
                on_wrap_env_enter: None,
                on_wrap_task_run: None,
                on_wrap_env_exit: None,
                on_exit: Some(Action {
                    command: FormatString::new("cmd").unwrap(),
                    args: Some(vec![
                        FormatString::new("/c").unwrap(),
                        FormatString::new("echo onExit_after_the_long_request").unwrap(),
                    ]),
                    timeout: None,
                    cancelation: None,
                }),
            },
        }),
    };
    let mut session = make_session(require_windows_user());
    let id = session
        .enter_environment(&env, &env.resolved_symtab, None, None)
        .await
        .unwrap();

    // 9 arguments of 1 MiB: 9 MiB of arguments, over the 8 MiB limit.
    let args: Vec<String> = (0..9).map(|_| "a".repeat(1024 * 1024)).collect();
    let err = session
        .run_subprocess("cmd", Some(&args), None, None, true, None)
        .await
        .unwrap_err();
    let message = err.to_string();
    assert!(
        message.starts_with(
            "Failed to start subprocess 'cmd': the request to the cross-user helper is "
        ) && message.contains(" bytes, over its limit of 8388608 bytes: the command and its arguments take 9437217 bytes, and its environment of ")
            && message.ends_with(" bytes"),
        "{message}"
    );

    let stdout = session
        .exit_environment(&id, None, false, None)
        .await
        .unwrap();
    assert_eq!(
        session.action_status().map(|a| a.state),
        Some(ActionState::Success),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("onExit_after_the_long_request"),
        "stdout: {stdout}"
    );
    session.cleanup();
}

// === Session-level: executable resolution through the helper ===

/// A `.bat` materialized into the session working directory is runnable by
/// bare name through the cross-user helper — the helper searches the cwd
/// first, then the action's PATH (see runner_win.rs::locate_executable).
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_bat_in_working_dir_resolves() {
    let user = require_windows_user();
    let mut session = make_session(user);
    std::fs::write(
        session.working_directory().join("wdtool.bat"),
        "@echo off\r\necho CROSS-USER-WD-BAT\r\n",
    )
    .unwrap();

    let r = session
        .run_subprocess("wdtool", None, None, None, true, None)
        .await
        .unwrap();
    assert_eq!(r.state, ActionState::Success);
    assert!(
        r.stdout.contains("CROSS-USER-WD-BAT"),
        "expected the working-directory .bat to resolve via the helper; stdout: {}",
        r.stdout
    );
    session.cleanup();
}

/// A command that is not on the action's PATH fails with the Python-parity
/// error, surfaced from the helper over the protocol — no fallback to the
/// helper's own PATH or CreateProcessW's legacy search.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_absent_command_fails() {
    let user = require_windows_user();
    let mut session = make_session(user);
    let empty = session.working_directory().join("empty");
    std::fs::create_dir_all(&empty).unwrap();

    let env = HashMap::from([("PATH".to_string(), empty.to_string_lossy().into_owned())]);
    let err = session
        .run_subprocess("whoami", None, None, Some(&env), false, None)
        .await
        .expect_err("whoami is not on the action's PATH and must not resolve via fallback");
    assert!(
        err.to_string()
            .contains("Could not find executable file: whoami"),
        "expected Python-parity not-found error; got: {err}"
    );
    session.cleanup();
}

/// Resolution runs as the target user: an executable in a directory the
/// target user can read resolves even when that directory's DACL is
/// protected (no inherited ACEs). Host-side resolution as the service user
/// would be the wrong vantage point; helper-side resolution is what makes
/// this correct by construction.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_resolves_in_user_readable_dir() {
    let user = require_windows_user();
    let user_name = windows_user_name();
    let proc_user = process_user_bare();
    let mut session = make_session(user);

    // A tool directory outside the working dir, readable by the target
    // user (and the process user, so the test can create/clean it).
    let tool_dir = test_session_root().join("tools");
    std::fs::create_dir_all(&tool_dir).unwrap();
    openjd_sessions::win32_permissions::set_permissions(
        tool_dir.to_str().unwrap(),
        &[&proc_user],
        &[],
        &[&user_name],
    )
    .unwrap();
    std::fs::write(
        tool_dir.join("usertool.bat"),
        "@echo off\r\necho USER-DIR-TOOL\r\n",
    )
    .unwrap();

    let env = HashMap::from([("PATH".to_string(), tool_dir.to_string_lossy().into_owned())]);
    let r = session
        .run_subprocess("usertool", None, None, Some(&env), false, None)
        .await
        .unwrap();
    assert_eq!(r.state, ActionState::Success);
    assert!(
        r.stdout.contains("USER-DIR-TOOL"),
        "expected the tool in the user-readable dir to resolve; stdout: {}",
        r.stdout
    );
    session.cleanup();
    let _ = std::fs::remove_dir_all(&tool_dir);
}

// === Session-level: SessionCancelHandle cancels a helper-routed subprocess ===

/// The session working directory must carry an explicit DACL granting the
/// session user Modify and the process user Full Control — the session user
/// otherwise cannot use its own working directory (the session root commonly
/// lives under the process user's profile, which grants nothing to others).
///
/// This pins the directory ACL itself; the embedded-file tests only cover
/// ACLs of files placed inside it.
#[test]
#[ignore]
fn test_cross_user_session_working_dir_permissions() {
    let user = require_windows_user();
    let user_name = windows_user_name();
    let proc_user = process_user_bare();
    let mut session = make_session(user);
    let working_dir = session.working_directory().to_string_lossy().to_string();

    let aces = get_aces_for_object(&working_dir);
    assert!(
        principal_has_access(&working_dir, &proc_user, FULL_CONTROL_MASK),
        "Process user should have Full Control on the session working dir, got aces: {aces:?}"
    );
    assert!(
        principal_has_access(&working_dir, &user_name, MODIFY_READ_WRITE_MASK),
        "Session user should have Modify access on the session working dir, got aces: {aces:?}"
    );

    session.cleanup();
}

/// PowerShell must be able to run successfully as the session user with the
/// session working directory as its CWD. PowerShell's provider initialization
/// enumerates the current directory, so it detects working-dir ACL problems
/// that `cmd`/`whoami` (which never list their CWD) sail past — this is the
/// positive-path coverage the cancel tests were implicitly relying on.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_powershell_runs_successfully() {
    let user = require_windows_user();
    let mut session = make_session(user);

    let result = session
        .run_subprocess(
            "powershell",
            Some(&[
                "-Command".to_string(),
                "Get-ChildItem . | Out-Null; Write-Output 'ps-ok'".to_string(),
            ]),
            None,
            None,
            true,
            None,
        )
        .await
        .expect("powershell must run as the session user");

    assert_eq!(
        result.state,
        ActionState::Success,
        "powershell as the session user must succeed; exit_code: {:?}, stdout: {}",
        result.exit_code,
        result.stdout
    );
    assert!(
        result.stdout.contains("ps-ok"),
        "expected 'ps-ok' in stdout: {}",
        result.stdout
    );
    session.cleanup();
}

/// Repeatedly attempt to deliver a cancel through `handle` until it finds a
/// running action, starting after a short delay so the cancel lands
/// mid-action in the healthy case. Resolves to whether delivery succeeded.
///
/// A single fixed-delay cancel is racy in both directions: a slowly starting
/// subprocess may not be registered yet (the cancel finds nothing), and a
/// subprocess that exits early ends the run before the delay elapses,
/// leaving the cancel result unrecorded when the assertions execute.
fn spawn_cancel_with_retry(
    handle: SessionCancelHandle,
    mark_action_failed: bool,
) -> tokio::task::JoinHandle<bool> {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if handle.cancel(None, mark_action_failed) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
}

/// A `SessionCancelHandle` must be able to cancel a subprocess that runs via
/// the cross-user helper: the helper path registers per-action cancel state,
/// and the handle delivers the cancel command over the helper pipe. This is
/// the cross-user counterpart of the same-user handle tests in
/// `test_session.rs` (which cannot exercise helper routing).
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_cancel_handle_cancels_helper_subprocess() {
    let user = require_windows_user();
    let mut session = make_session(user);
    let canceller = spawn_cancel_with_retry(session.cancel_handle(), false);

    let started = std::time::Instant::now();
    let result = session
        .run_subprocess(
            "powershell",
            Some(&[
                "-Command".to_string(),
                "Start-Sleep -Seconds 60".to_string(),
            ]),
            None,
            None,
            true,
            None,
        )
        .await;
    let elapsed = started.elapsed();

    let delivered = canceller.await.expect("canceller task must not panic");
    match result {
        // With the cancel-request channel wired into the helper config, the
        // exit must classify as Canceled rather than Failed.
        Ok(r) => assert_eq!(
            r.state,
            ActionState::Canceled,
            "canceled helper subprocess must classify as Canceled; exit_code: {:?}, stdout: {}",
            r.exit_code,
            r.stdout
        ),
        // A canceled helper subprocess may surface as an error result — but
        // only when the cancel was actually delivered. Otherwise the
        // subprocess failed on its own: fail with the underlying error.
        Err(e) => assert!(
            delivered,
            "subprocess failed before any cancel was delivered: {e}"
        ),
    }
    assert!(
        delivered,
        "handle must find the in-flight helper action and deliver the cancel"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(30),
        "cancel must interrupt the 60s sleep, took {elapsed:?}"
    );
    session.cleanup();
}

/// Cancel stays prompt and classifies as Canceled while the framer holds a
/// buffered partial line (newline-less write, then a long sleep). Unlike the
/// Unix runner, Windows reader threads never gated cancel handling, so this is
/// a forward guard on the new framing path rather than a before/after
/// regression test; trailing partial-line delivery itself is covered by
/// `test_cross_user_session_trailing_partial_line_delivered_on_clean_exit`.
/// Mirrors the Unix `test_cross_user_cancel_during_partial_line`.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_cancel_during_partial_line() {
    let user = require_windows_user();
    let mut session = make_session(user);
    let canceller = spawn_cancel_with_retry(session.cancel_handle(), false);

    let started = std::time::Instant::now();
    let result = session
        .run_subprocess(
            "powershell",
            Some(&[
                "-Command".to_string(),
                "[Console]::Out.Write('x'); Start-Sleep -Seconds 60".to_string(),
            ]),
            None,
            None,
            true,
            None,
        )
        .await;
    let elapsed = started.elapsed();

    let delivered = canceller.await.expect("canceller task must not panic");
    match result {
        // The partial-line write must not delay cancel classification.
        Ok(r) => assert_eq!(
            r.state,
            ActionState::Canceled,
            "cancel during a partial line must end the action as Canceled; exit_code: {:?}, stdout: {}",
            r.exit_code,
            r.stdout
        ),
        // A canceled helper subprocess may surface as an error result, but
        // only when the cancel was actually delivered.
        Err(e) => assert!(
            delivered,
            "subprocess failed before any cancel was delivered: {e}"
        ),
    }
    assert!(
        delivered,
        "handle must find the in-flight helper action and deliver the cancel"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(30),
        "cancel must interrupt the partial-line sleep, took {elapsed:?}"
    );
    session.cleanup();
}

/// Guards trailing-partial-line delivery on clean exit: a child that writes a
/// newline-less final line then exits must still have that line captured. The
/// reader's `framer.finish()` flush can land after the first drain pass, so it
/// must be drained again once the reader threads have joined.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_trailing_partial_line_delivered_on_clean_exit() {
    let user = require_windows_user();
    let mut session = make_session(user);

    let result = session
        .run_subprocess(
            "powershell",
            Some(&[
                "-Command".to_string(),
                "[Console]::Out.Write('x')".to_string(),
            ]),
            None,
            None,
            true,
            None,
        )
        .await
        .expect("powershell writing a partial line must run as the session user");

    assert_eq!(
        result.state,
        ActionState::Success,
        "clean-exit partial-line write must succeed; exit_code: {:?}, stdout: {}",
        result.exit_code,
        result.stdout
    );
    assert!(
        result.stdout.contains('x'),
        "trailing newline-less 'x' must be delivered post-join; stdout: {}",
        result.stdout
    );
    session.cleanup();
}

/// `mark_action_failed=true` must convert a canceled helper subprocess to
/// Failed, matching drive_action's conversion and the
/// `SessionCancelHandle::cancel` contract.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_cancel_handle_mark_failed_helper_subprocess() {
    let user = require_windows_user();
    let mut session = make_session(user);
    let canceller = spawn_cancel_with_retry(session.cancel_handle(), true);

    let result = session
        .run_subprocess(
            "powershell",
            Some(&[
                "-Command".to_string(),
                "Start-Sleep -Seconds 60".to_string(),
            ]),
            None,
            None,
            true,
            None,
        )
        .await;

    let delivered = canceller.await.expect("canceller task must not panic");
    match result {
        Ok(r) => assert_eq!(
            r.state,
            ActionState::Failed,
            "mark_action_failed must report the canceled helper subprocess as Failed; exit_code: {:?}, stdout: {}",
            r.exit_code,
            r.stdout
        ),
        // Tolerated only when the cancel was actually delivered — otherwise
        // the subprocess failed on its own: fail with the underlying error.
        Err(e) => assert!(
            delivered,
            "subprocess failed before any cancel was delivered: {e}"
        ),
    }
    // Without this, a subprocess that fails on its own also yields Failed
    // and the test passes without exercising cancellation at all.
    assert!(
        delivered,
        "cancel must be delivered for this test to exercise mark_action_failed"
    );
    session.cleanup();
}

// === Session-level: cleanup with cross-user files ===

/// Session cleanup deletes the working directory even when files were created
/// by the target user (the DACL grants the process user Full Control).
/// Mirrors: Linux test_cross_user_session_cleanup
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_cleanup() {
    let user = require_windows_user();
    let mut session = make_session(user.clone());
    let working_dir = session.working_directory().to_path_buf();

    // Create a file as the target user via the session's helper
    let r = session
        .run_subprocess(
            "cmd",
            Some(&[
                "/c".into(),
                format!("echo test > {}", working_dir.join("testfile.txt").display()),
            ]),
            None,
            None,
            true,
            None,
        )
        .await
        .unwrap();
    assert_eq!(r.state, ActionState::Success);
    assert!(working_dir.join("testfile.txt").exists());

    session.cleanup();
    assert!(!working_dir.exists(), "Working directory should be deleted");
}

/// With `retain_working_dir`, `cleanup()` and the drop after it keep the
/// working directory and a file the target user wrote there.
/// Mirrors: Linux test_cross_user_session_cleanup_retains_working_dir
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_cleanup_retains_working_dir() {
    let user = require_windows_user();
    let config = SessionConfig {
        limits: Default::default(),
        session_id: "cross-user-win-retain".into(),
        job_parameter_values: HashMap::new(),
        path_mapping_rules: None,
        retain_working_dir: true,
        callback: None,
        os_env_vars: None,
        session_root_directory: Some(test_session_root()),
        user: Some(user),
        profile: None,
        cancel_token: None,
        debug_collect_stdout: true,
        echo_openjd_directives: true,
        sticky_bit_policy: openjd_sessions::StickyBitPolicy::Disabled,
    };
    let mut session = Session::with_config(config).unwrap();
    let working_dir = session.working_directory().to_path_buf();
    let file = working_dir.join("by_user.txt");
    let r = session
        .run_subprocess(
            "cmd",
            Some(&["/c".into(), format!("echo kept> {}", file.display())]),
            None,
            None,
            true,
            None,
        )
        .await
        .unwrap();
    assert_eq!(r.state, ActionState::Success);

    session.cleanup();
    drop(session);

    assert!(working_dir.is_dir(), "working directory was removed");
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "kept");
    let _ = std::fs::remove_dir_all(&working_dir);
}

// === Cross-user helper: process tree termination ===

/// Terminate a process that has spawned children — both parent and children should die.
/// Mirrors: Linux test_cross_user_subprocess_terminate_tree, Python test_terminate_ends_process_tree
#[test]
#[ignore]
fn test_cross_user_helper_terminate_tree() {
    let user = require_windows_user();
    let mut h = CrossUserTestHelper::spawn(&user);

    // Use cmd /c to spawn a child: "start /b ping ..." runs a background child
    h.send_run(
        "cmd",
        &[
            "/c",
            "start /b ping -n 31 127.0.0.1 >nul & ping -n 31 127.0.0.1",
        ],
        &serde_json::json!({}),
    );
    let pid_resp = h.read_line();
    assert!(
        pid_resp.get("pid").is_some(),
        "should get pid, got: {pid_resp:?}"
    );

    std::thread::sleep(Duration::from_secs(1));

    let start = std::time::Instant::now();
    h.send_cancel_terminate();
    let resp = h.read_until_done();
    let elapsed = start.elapsed();

    let last = resp.last().unwrap();
    assert!(last.get("exited").is_some(), "got: {resp:?}");
    assert!(
        elapsed < Duration::from_secs(10),
        "TERMINATE should kill tree quickly, took {elapsed:?}"
    );

    h.shutdown();
}

// === Cross-user helper: env var casing ===

/// Verify env vars passed to the cross-user subprocess are uppercased on Windows.
/// Mirrors: Python test_environment_casing
#[test]
#[ignore]
fn test_cross_user_helper_env_casing() {
    let user = require_windows_user();
    let mut h = CrossUserTestHelper::spawn(&user);

    // Pass a lowercase env var — the helper should uppercase it
    h.send_run(
        "cmd",
        &["/c", "echo %TESTLOWER%"],
        &serde_json::json!({"testlower": "lower_value"}),
    );
    let resp = h.read_until_done();
    assert!(
        resp.iter().any(|v| v
            .get("out")
            .and_then(|o| o.as_str())
            .is_some_and(|s| s.contains("lower_value"))),
        "Env var value not found in output: {resp:?}"
    );
    assert_eq!(resp.last().unwrap()["exited"], 0);

    h.shutdown();
}

// === Cross-user TempDir cleanup ===

/// TempDir cleanup works when a file inside has a DACL that excludes the process user.
///
/// Mirrors Python `TestTempDirWindows::test_cleanup` — after creating a file
/// inside the tempdir, the file's DACL is tightened so only the session user has
/// an ACE. The tempdir's parent DACL still grants the process user
/// `FILE_DELETE_CHILD`, so cleanup succeeds.
#[test]
#[ignore]
fn test_cross_user_tempdir_cleanup() {
    let user = require_windows_user();
    let user_name = windows_user_name();

    let mut td = openjd_sessions::tempdir::TempDir::new(None, None, Some(&*user)).unwrap();
    let testfile = td.path().join("testfile.txt");
    std::fs::write(&testfile, "test content").unwrap();
    assert!(testfile.exists());

    // Reset the file's DACL to only grant session_user Full Control, and
    // disable inheritance from the parent. After this, the process user has
    // no ACE on the file itself — but the parent tempdir's DACL still grants
    // the process user Full Control (including `FILE_DELETE_CHILD`), so
    // cleanup must still succeed.
    //
    // Mirrors Python:
    //   WindowsPermissionHelper.set_permissions(
    //       testfilename, principals_full_control=[windows_user.user])
    //
    // We call the library's own win32_permissions::set_permissions (exposed
    // under the `test-utils` feature) rather than shelling out to `icacls`.
    // `SetFileSecurityW` replaces the DACL literally, so any previously-
    // inherited ACEs for the process user are removed deterministically.
    // `icacls /inheritance:r /grant` has ambiguous semantics across Windows
    // builds and was observed leaving an explicit process-user ACE behind.
    openjd_sessions::win32_permissions::set_permissions(
        &testfile.to_string_lossy(),
        &[user_name.as_str()],
        &[],
        &[],
    )
    .expect("set_permissions should succeed");

    // Sanity check: session user has Full Control, process user has no ACE.
    let aces = get_aces_for_object(&testfile.to_string_lossy());
    assert!(
        principal_has_access(&testfile.to_string_lossy(), &user_name, FULL_CONTROL_MASK),
        "Session user should have Full Control after DACL tightening, got aces: {aces:?}"
    );
    assert!(
        !aces
            .iter()
            .any(|(n, _, _)| n.eq_ignore_ascii_case(&process_user_bare())),
        "Process user should not appear in the file DACL after set_permissions, got aces: {aces:?}"
    );

    // Cleanup should still succeed via the parent dir's FILE_DELETE_CHILD right.
    td.cleanup().unwrap();
    assert!(
        !td.path().exists(),
        "TempDir should be deleted after cleanup"
    );
}

// === Cross-user embedded file permissions ===

/// Embedded file with cross-user: process user gets Full Control, session user gets Modify.
/// Mirrors: Linux test_cross_user_embedded_file_permissions, Python TestMaterializeFileWindows::test_changes_owner
#[test]
#[ignore]
fn test_cross_user_embedded_file_permissions() {
    let user = require_windows_user();
    let user_name = windows_user_name();
    let proc_user = process_user_bare();

    let tmp = tempfile::TempDir::new().unwrap();
    let path = tmp.path().join("testfile.txt");

    openjd_sessions::embedded_files::write_embedded_file_with_options(
        &path,
        "some text data",
        false,
        None,
    )
    .unwrap();
    openjd_sessions::embedded_files::chown_for_user(&path, &*user, false).unwrap();

    assert!(path.exists());
    let contents = std::fs::read_to_string(&path).unwrap();
    assert_eq!(contents, "some text data");

    // Mirrors Python's chown/DACL assertion: process user has Full Control,
    // session user has Modify, and these are the only ACEs.
    let aces = get_aces_for_object(&path.to_string_lossy());
    assert_eq!(
        aces.len(),
        2,
        "Only process user & session user should have ACEs, got {aces:?}"
    );
    assert!(
        principal_has_access(&path.to_string_lossy(), &proc_user, FULL_CONTROL_MASK),
        "Process user should have Full Control on embedded file"
    );
    assert!(
        principal_has_access(&path.to_string_lossy(), &user_name, MODIFY_READ_WRITE_MASK),
        "Session user should have Modify access on embedded file"
    );
}

/// Runnable embedded file with cross-user — DACL is identical to non-runnable
/// because Windows file-system permissions don't include an "execute" bit
/// analogous to POSIX `+x`.
///
/// This test mirrors Linux `test_cross_user_embedded_file_runnable_permissions`
/// (which checks 0o770 vs 0o660) by verifying the same DACL is applied when
/// `runnable=true`.
#[test]
#[ignore]
fn test_cross_user_embedded_file_runnable_permissions() {
    let user = require_windows_user();
    let user_name = windows_user_name();
    let proc_user = process_user_bare();

    let tmp = tempfile::TempDir::new().unwrap();
    let path = tmp.path().join("testfile.bat");

    openjd_sessions::embedded_files::write_embedded_file_with_options(
        &path,
        "@echo test",
        true, // runnable
        None,
    )
    .unwrap();
    openjd_sessions::embedded_files::chown_for_user(&path, &*user, true).unwrap();

    assert!(path.exists());

    let aces = get_aces_for_object(&path.to_string_lossy());
    assert_eq!(
        aces.len(),
        2,
        "Only process user & session user should have ACEs, got {aces:?}"
    );
    assert!(
        principal_has_access(&path.to_string_lossy(), &proc_user, FULL_CONTROL_MASK),
        "Process user should have Full Control on runnable embedded file"
    );
    assert!(
        principal_has_access(&path.to_string_lossy(), &user_name, MODIFY_READ_WRITE_MASK),
        "Session user should have Modify access on runnable embedded file"
    );
}

// === Session-level: run embedded script from session dir ===

/// Create a bat file in the session working dir and run it as the cross-user.
/// Mirrors: Python test_run_file_in_session_dir_as_windows_user
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_run_embedded_script() {
    let user = require_windows_user();
    let mut session = make_session(user);
    let working_dir = session.working_directory().to_path_buf();

    // Write a bat file into the working directory
    let bat_path = working_dir.join("test.bat");
    std::fs::write(&bat_path, "@echo Hello from bat").unwrap();

    let r = session
        .run_subprocess(&bat_path.to_string_lossy(), None, None, None, true, None)
        .await
        .unwrap();
    assert_eq!(
        r.state,
        ActionState::Success,
        "bat script should succeed, got: {:?} stdout: {}",
        r.state,
        r.stdout
    );
    assert!(
        r.stdout.contains("Hello from bat"),
        "Expected 'Hello from bat' in stdout: {}",
        r.stdout
    );
    session.cleanup();
}

// === Cross-user helper binary DACL protection ===
//
// The session's `.helpers-<uuid>/` directory and the helper binary inside
// it must be protected from tampering by the job user. Even though the
// parent session working directory's DACL grants the session user Modify
// (so actions can write files into the working dir), the helper binary
// must be read-only for the session user — otherwise a malicious job
// could overwrite the helper binary to escalate.
//
// We verify this by:
//   1. Locating the `.helpers-*` subdirectory inside the session working dir.
//   2. Asserting both the directory and the helper binary have an explicit
//      DACL with process user Full Control and session user Read & Execute
//      (mask 0x1200A9 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE).

/// Read & Execute mask: FILE_GENERIC_READ (0x120089) | FILE_GENERIC_EXECUTE (0x1200A0).
const READ_EXECUTE_MASK: u32 = 0x001200A9;

/// Find the `.helpers-<uuid>` subdirectory under `working_dir`.
///
/// Panics if exactly one isn't found — `create_helpers_dir` always creates
/// one per cross-user session.
fn find_helpers_dir(working_dir: &std::path::Path) -> std::path::PathBuf {
    let mut matches = Vec::new();
    for entry in std::fs::read_dir(working_dir).expect("read session working dir") {
        let entry = entry.expect("read dir entry");
        let name = entry.file_name();
        if let Some(s) = name.to_str() {
            if s.starts_with(".helpers-") {
                matches.push(entry.path());
            }
        }
    }
    assert_eq!(
        matches.len(),
        1,
        "Expected exactly one .helpers-<uuid> directory under {}, found: {matches:?}",
        working_dir.display()
    );
    matches.remove(0)
}

/// The helpers directory must grant the session user Read & Execute only —
/// no write, no delete. This prevents the job user from replacing the
/// helper binary or writing auxiliary files that would be picked up by
/// subsequent execution.
#[test]
#[ignore]
fn test_cross_user_helpers_dir_dacl_protects_from_session_user() {
    let user = require_windows_user();
    let user_name = windows_user_name();
    let proc_user = process_user_bare();

    let mut session = make_session(user);
    let working_dir = session.working_directory().to_path_buf();
    let helpers_dir = find_helpers_dir(&working_dir);

    let aces = get_aces_for_object(&helpers_dir.to_string_lossy());
    assert_eq!(
        aces.len(),
        2,
        "Only process user & session user should have ACEs on helpers dir, got {aces:?}"
    );
    assert!(
        principal_has_access(
            &helpers_dir.to_string_lossy(),
            &proc_user,
            FULL_CONTROL_MASK
        ),
        "Process user should have Full Control on helpers dir, got aces: {aces:?}"
    );
    assert!(
        principal_has_access(
            &helpers_dir.to_string_lossy(),
            &user_name,
            READ_EXECUTE_MASK
        ),
        "Session user should have Read & Execute only on helpers dir (mask 0x{READ_EXECUTE_MASK:X}), got aces: {aces:?}"
    );

    session.cleanup();
}

/// The helper binary itself must grant the session user Read & Execute
/// only — even if the parent dir's DACL is ever weakened, the binary
/// cannot be overwritten.
#[test]
#[ignore]
fn test_cross_user_helper_binary_dacl_protects_from_session_user() {
    let user = require_windows_user();
    let user_name = windows_user_name();
    let proc_user = process_user_bare();

    let mut session = make_session(user);
    let working_dir = session.working_directory().to_path_buf();
    let helpers_dir = find_helpers_dir(&working_dir);

    // The helper binary is the sole `.exe` in the helpers dir.
    let helper_exe = std::fs::read_dir(&helpers_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| {
            p.extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        })
        .expect("helper .exe in helpers dir");

    let aces = get_aces_for_object(&helper_exe.to_string_lossy());
    assert_eq!(
        aces.len(),
        2,
        "Only process user & session user should have ACEs on helper binary, got {aces:?}"
    );
    assert!(
        principal_has_access(&helper_exe.to_string_lossy(), &proc_user, FULL_CONTROL_MASK),
        "Process user should have Full Control on helper binary, got aces: {aces:?}"
    );
    assert!(
        principal_has_access(
            &helper_exe.to_string_lossy(),
            &user_name,
            READ_EXECUTE_MASK
        ),
        "Session user should have Read & Execute only on helper binary (mask 0x{READ_EXECUTE_MASK:X}), got aces: {aces:?}"
    );

    session.cleanup();
}

/// End-to-end functional check: attempting to overwrite the helper binary
/// as the session user must fail with access-denied, even though the
/// session user has Modify on the session working directory.
///
/// This drives the helper — already running as the session user — to try
/// to open the helper binary with write access. `OpenFile`/`Write-File`
/// in PowerShell returns a `UnauthorizedAccessException` if the DACL
/// denies write, which we detect by the non-zero exit code.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_cross_user_session_user_cannot_overwrite_helper_binary() {
    let user = require_windows_user();
    let mut session = make_session(user);
    let working_dir = session.working_directory().to_path_buf();
    let helpers_dir = find_helpers_dir(&working_dir);
    let helper_exe = std::fs::read_dir(&helpers_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| {
            p.extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        })
        .expect("helper .exe in helpers dir");

    // Run as the session user: open the helper binary for write. PowerShell's
    // `Set-Content` surfaces access-denied as a non-zero exit code when
    // invoked with `-ErrorAction Stop`.
    let ps_cmd = format!(
        "Set-Content -Path '{}' -Value 'tampered' -ErrorAction Stop",
        helper_exe.display()
    );
    let r = session
        .run_subprocess(
            "powershell",
            Some(&["-NoProfile".into(), "-Command".into(), ps_cmd]),
            None,
            None,
            true,
            None,
        )
        .await
        .unwrap();
    assert_ne!(
        r.state,
        ActionState::Success,
        "Session user must NOT be able to overwrite the helper binary. \
         state={:?} stdout={} stderr hint in stdout (merged)",
        r.state,
        r.stdout
    );

    // Helper binary must still be intact — same size as originally written.
    // Compare against the authoritative source's file size.
    let host_reference = std::path::PathBuf::from(env!("OPENJD_HELPER_BINARY_PATH"));
    let host_size = std::fs::metadata(&host_reference).unwrap().len();
    let disk_size = std::fs::metadata(&helper_exe).unwrap().len();
    assert_eq!(
        host_size, disk_size,
        "Helper binary on disk has been tampered with! (expected {host_size} bytes, got {disk_size})"
    );

    session.cleanup();
}

// === Credential validation: error-mapping ===
//
// These tests exercise `WindowsSessionUser::with_password`'s mapping from
// `LogonUserW` failure codes to `BadCredentialsError` variants. The mapping
// is observable downstream — the Python binding layer surfaces
// `BadCredentialsError::LogonFailure` as the user-facing
// `BadCredentialsException` (typed authentication-failed signal) and
// `BadCredentialsError::Other` as a generic `RuntimeError`. Tests asserting
// on the variant rather than just `is_err()` lock that contract in.
//
// `with_password` calls `LogonUserW` and is therefore Windows-only; both
// tests use the same `OPENJD_TEST_WIN_USER_NAME` / `..._PASSWORD` env vars
// the rest of this file relies on.

/// A valid local user with a deliberately wrong password must produce
/// `BadCredentialsError::LogonFailure` — the typed
/// "credentials-don't-match-an-account" signal — not the catch-all `Other`
/// variant.
#[test]
#[ignore]
fn test_with_password_wrong_password_returns_logon_failure() {
    // GIVEN the configured test username (a real, valid Windows account)
    let user =
        std::env::var("OPENJD_TEST_WIN_USER_NAME").expect("OPENJD_TEST_WIN_USER_NAME must be set");

    // WHEN with_password is called with a deliberately wrong password
    let result = WindowsSessionUser::with_password(&user, "definitely_not_the_right_password_x9q3");

    // THEN we get the LogonFailure variant — the user-facing
    // BadCredentialsException-equivalent signal — not Other.
    match result {
        Err(BadCredentialsError::LogonFailure) => {
            // Pass: variant is the typed "credentials are wrong" signal.
        }
        Err(BadCredentialsError::Other(msg)) => panic!(
            "wrong-password rejection should map to LogonFailure (typed \
             credentials-mismatch signal), not Other (generic runtime error). \
             got Other({msg:?}). \
             Check `WindowsSessionUser::validate_credentials` — the \
             ERROR_LOGON_FAILURE (0x8007052E) branch must remain reachable."
        ),
        Ok(_) => panic!(
            "with_password({user:?}, wrong_password) must reject. \
             Did the test password accidentally match?"
        ),
    }
}

/// A non-existent user must also map to `LogonFailure`, not `Other`.
/// `LogonUserW` returns `ERROR_LOGON_FAILURE` (0x8007052E) for both
/// "no such account" and "wrong password" cases — the API does not
/// distinguish between them, deliberately, to avoid leaking account
/// existence to attackers. Lock this in so a future change to the
/// mapping (e.g. a check that branches on `ERROR_NO_SUCH_USER`) doesn't
/// silently re-route this case to `Other`.
///
/// Unlike the wrong-password test above this one does not require a real
/// test user account, so it runs unconditionally on Windows CI rather than
/// gated behind `#[ignore]`.
#[test]
fn test_with_password_nonexistent_user_returns_logon_failure() {
    // GIVEN a username that almost certainly does not exist on the host
    let nonexistent_user = "openjd_nonexistent_user_4f1c2a8e";

    // WHEN with_password is called for that user
    let result = WindowsSessionUser::with_password(nonexistent_user, "irrelevant");

    // THEN we get LogonFailure (LogonUserW returns ERROR_LOGON_FAILURE
    // for non-existent users — same code as wrong-password)
    match result {
        Err(BadCredentialsError::LogonFailure) => {
            // Pass.
        }
        Err(BadCredentialsError::Other(msg)) => panic!(
            "non-existent-user rejection should map to LogonFailure \
             (LogonUserW returns ERROR_LOGON_FAILURE for unknown accounts \
             to avoid leaking account existence). got Other({msg:?})."
        ),
        Ok(_) => panic!(
            "with_password({nonexistent_user:?}, ...) must reject — \
             did the test pick a username that happens to exist?"
        ),
    }
}
