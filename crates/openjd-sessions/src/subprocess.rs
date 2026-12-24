// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Async subprocess execution with real-time message streaming.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::action::ActionMessage;
use crate::action::ActionState;
use crate::action_filter::{ActionFilter, ActionMessageKind, ActionMessageValue};
use crate::bounded_line::{BoundedLine, MAX_LINE_BYTES};
use crate::error::SessionError;
use crate::logging::LogContent;
use crate::runner::CancelMethod;
use crate::session_log;
use crate::session_user::SessionUser;
use std::sync::Arc;

/// Grace time to drain the command's output after the command exits.
///
/// A descendant may inherit the stream and keep it open, so command exit starts a
/// bounded output drain. Output reaching EOF first does not start a command-exit timer:
/// the command keeps running until it exits, times out, or is canceled.
///
/// The same value bounds the final wait for the command when the read loop ended without
/// its exit status and without a terminate having been sent: at the drain deadline of a
/// `NotifyThenTerminate` cancel, or on an error waiting for the command. The command is
/// terminated after that wait.
///
/// Mirrors `helper/src/runner_common.rs::OUTPUT_DRAIN_AFTER_COMMAND_EXIT`; the
/// `helper_output_drain_grace_matches_subprocess` test pins the crate-local copies together.
const STDOUT_GRACE_TIME: Duration = Duration::from_secs(5);

/// Grace time to wait for `c.wait()` to reap the child after we have
/// already issued `send_terminate` from inside the stdout-read loop
/// (timeout fired, urgent cancel with `time_limit=0`, or
/// `CancelMethod::Terminate`).
///
/// `send_terminate` resolves to SIGKILL on Unix and `TerminateProcess`
/// (via `kill_process_tree`) on Windows. In these cases the process
/// tree was killed at least `STDOUT_DRAIN_AFTER_KILL` (1s) ago — by
/// the time the drain deadline fires and we get here, `c.wait()`
/// should reap the already-dead child almost immediately. Two seconds
/// is a generous bound for runtime scheduling delay (especially on
/// loaded Windows CI) while still being much tighter than the 5s we
/// allow on graceful-exit paths.
///
/// A shorter bound here means the three "timeout should have fired
/// quickly" integration tests in `tests/test_session.rs` don't pick up
/// 3-4s of dead time on every run, which in turn means their 10s
/// assertion holds with comfortable margin on slow CI.
const STDOUT_GRACE_TIME_POST_TERMINATE: Duration = Duration::from_secs(2);

/// Grace time to drain stdout after sending a kill signal.
const STDOUT_DRAIN_AFTER_KILL: Duration = Duration::from_secs(1);

/// Maximum line length for stdout reading: the cap of the [`BoundedLine`]
/// that [`read_line_capped`] keeps a line in, shared with the cross-user
/// helper's line framer.
pub(crate) const LOG_LINE_MAX_LENGTH: usize = MAX_LINE_BYTES;

/// A line's kept bytes, ready to decode.
///
/// `line` is a line [`read_line_capped`] read. Its [`BoundedLine`] holds at
/// most `LOG_LINE_MAX_LENGTH` bytes of it, by the cap rule the cross-user
/// helper's `LineFramer` also applies; this is where the two readers differ.
/// A line that was not cut loses a trailing `\r` (a Windows line ending). A
/// line cut at `LOG_LINE_MAX_LENGTH` keeps a `\r` at the cut, which is not its
/// end, and loses a UTF-8 character the cut split, so a line of valid UTF-8
/// decodes to the text [`truncate_line`] gives for the whole line, without a
/// `\xNN` escape for the part kept. `LineFramer` does neither.
fn kept_bytes(line: &BoundedLine) -> &[u8] {
    let bytes = line.bytes();
    if line.is_cut() {
        &bytes[..utf8_complete_prefix_len(bytes)]
    } else {
        bytes.strip_suffix(b"\r").unwrap_or(bytes)
    }
}

/// A line's text: its [kept bytes](kept_bytes) decoded with
/// [`decode_backslashreplace`] and cut by [`truncate_line`]. Leaves `line`
/// empty for the next one, reusing its buffer.
fn take_text(line: &mut BoundedLine) -> String {
    let text = truncate_line(&decode_backslashreplace(kept_bytes(line))).to_string();
    line.clear();
    text
}

/// The length of `bytes` without a UTF-8 character it ends partway through:
/// a lead byte at most three bytes from the end, followed only by
/// continuation bytes and fewer of them than it needs. Bytes that are not
/// valid UTF-8 for any other reason are kept, for `decode_backslashreplace`
/// to escape.
fn utf8_complete_prefix_len(bytes: &[u8]) -> usize {
    let len = bytes.len();
    for back in 1..=len.min(3) {
        let byte = bytes[len - back];
        if byte & 0xC0 == 0x80 {
            continue; // a continuation byte: keep looking for its lead byte
        }
        let needed = match byte {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => return len,
        };
        return if back < needed { len - back } else { len };
    }
    len
}

/// Read the next line of `reader` into `line`, keeping at most
/// `LOG_LINE_MAX_LENGTH` bytes of it and dropping the rest as it is read
/// (see [`BoundedLine`], which the cross-user helper's line framer also keeps
/// a line in). So a subprocess that writes a long run of output without a
/// newline holds at most that much memory here. `line` is kept between calls
/// so that a call dropped by `select!` loses nothing.
///
/// Returns `Ok(true)` when `line` holds a line: one that ended with a newline
/// (not kept), or the last one at EOF. Returns `Ok(false)` at EOF with no line
/// started. Cancel-safe: the only await is `fill_buf`, and the bytes it
/// returns are moved into `line` and consumed before the next await, so a
/// call dropped by `select!` loses nothing and the next call continues the
/// line.
async fn read_line_capped<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    line: &mut BoundedLine,
) -> std::io::Result<bool> {
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(line.is_started());
        }
        match memchr::memchr(b'\n', available) {
            Some(newline) => {
                line.append(&available[..newline]);
                reader.consume(newline + 1);
                return Ok(true);
            }
            None => {
                let len = available.len();
                line.append(available);
                reader.consume(len);
            }
        }
    }
}

/// Truncate a line to at most `LOG_LINE_MAX_LENGTH` bytes on a valid UTF-8 char boundary.
pub(crate) fn truncate_line(line: &str) -> &str {
    if line.len() > LOG_LINE_MAX_LENGTH {
        &line[..line.floor_char_boundary(LOG_LINE_MAX_LENGTH)]
    } else {
        line
    }
}

/// Lowercase hex digits, indexed by nibble value.
const HEX_DIGITS: [u8; 16] = *b"0123456789abcdef";

/// Decode subprocess output as UTF-8, escaping every byte that is not valid
/// UTF-8 as `\xNN` with lowercase hex.
///
/// This mirrors CPython's `bytes.decode("utf-8", errors="backslashreplace")`,
/// which `openjd-sessions-for-python` uses when reading subprocess output. A
/// subprocess can emit bytes that are not valid UTF-8, for example a Windows
/// DCC application writing its output in the system code page, such as Unreal
/// Engine emitting the cp1252 em dash `0x97`. Escaping those bytes rather than
/// replacing them with U+FFFD preserves the original byte values in the session
/// log, which helps identify the code page the subprocess is emitting.
///
/// Valid UTF-8, including multi-byte sequences, passes through unmodified, and a
/// borrowed string is returned without allocating when the whole input is
/// already valid.
pub(crate) fn decode_backslashreplace(bytes: &[u8]) -> Cow<'_, str> {
    // Fast path: the overwhelmingly common case is fully valid UTF-8, which
    // needs no allocation.
    if let Ok(valid) = std::str::from_utf8(bytes) {
        return Cow::Borrowed(valid);
    }

    // `utf8_chunks` splits the input into (valid UTF-8 prefix, invalid byte
    // sequence) pairs, so the valid parts need no re-validation and the invalid
    // sequences are delimited exactly as UTF-8 validation defines them.
    // CPython escapes every byte of an undecodable sequence individually, so a
    // 3-byte invalid sequence becomes three `\xNN` escapes.
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        out.push_str(chunk.valid());
        for &byte in chunk.invalid() {
            out.push('\\');
            out.push('x');
            // Both indices are nibbles, so they are always < 16.
            out.push(HEX_DIGITS[(byte >> 4) as usize] as char);
            out.push(HEX_DIGITS[(byte & 0x0f) as usize] as char);
        }
    }
    Cow::Owned(out)
}

/// Result of running a subprocess action.
#[derive(Debug)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct SubprocessResult {
    pub state: ActionState,
    pub exit_code: Option<i32>,
    pub stdout: String,
}

/// The state of an action that ended after its timeout fired or a cancel
/// was requested, or `None` when neither happened.
///
/// The same-user loop ([`run_subprocess`]) and the cross-user loop
/// (`cross_user_helper::run_via_helper`, for an `exited` response and for a
/// helper that exits without one) both classify through it. Timeout comes
/// before Canceled: a cancel that lands while a timed-out action is still
/// exiting doesn't relabel it.
pub(crate) fn stop_requested_state(timed_out: bool, cancel_requested: bool) -> Option<ActionState> {
    if timed_out {
        Some(ActionState::Timeout)
    } else if cancel_requested {
        Some(ActionState::Canceled)
    } else {
        None
    }
}

/// Configuration for running a subprocess.
pub struct SubprocessConfig {
    pub args: Vec<String>,
    pub env_vars: HashMap<String, Option<String>>,
    pub working_dir: Option<PathBuf>,
    pub timeout: Option<Duration>,
    pub user: Option<Arc<dyn SessionUser>>,
    pub cancel_method: CancelMethod,
    pub cancel_request_rx: Option<tokio::sync::watch::Receiver<Option<Duration>>>,
    /// Whether to accumulate all stdout into `SubprocessResult.stdout`.
    /// Intended for debugging only — production callers should leave this
    /// `false` and observe output through the real-time callback.
    /// Default is `false` — lines are still streamed through the filter and
    /// callback in real time, but the collected string stays empty.
    pub debug_collect_stdout: bool,
}

// ---------------------------------------------------------------------------
// Platform-specific signal / process-group helpers
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod platform {
    use super::*;

    /// Send SIGTERM to the process group.
    pub fn notify_process_group(pgid: i32) -> Result<(), std::io::Error> {
        nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pgid),
            nix::sys::signal::Signal::SIGTERM,
        )
        .map_err(std::io::Error::other)
    }

    /// Send SIGKILL to the process group.
    pub fn terminate_process_group(pgid: i32) -> Result<(), std::io::Error> {
        nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pgid),
            nix::sys::signal::Signal::SIGKILL,
        )
        .map_err(std::io::Error::other)
    }

    /// The pinned identity of the command process. POSIX kills address the process
    /// group, which `setsid` gave the command, so there is nothing to pin.
    #[derive(Clone, Copy)]
    pub struct RootIdentity;

    /// Pin the command's identity right after spawn. A no-op on POSIX.
    pub fn pin_root_identity(_pid: i32) -> RootIdentity {
        RootIdentity
    }

    /// Send SIGKILL to the process group.
    pub fn send_terminate(pid: i32, _root_identity: RootIdentity) {
        let _ = terminate_process_group(pid);
    }

    /// Send SIGTERM to the process group.
    pub fn send_notify(pid: i32, _root_identity: RootIdentity) {
        let _ = notify_process_group(pid);
    }

    /// Spawn a delayed SIGKILL after a grace period.
    pub fn spawn_delayed_terminate(pid: i32, delay: Duration, _root_identity: RootIdentity) {
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = terminate_process_group(pid);
        });
    }

    /// Configure the Command for POSIX: setsid + dup2 stderr→stdout via pre_exec.
    ///
    /// Returns `None` — on POSIX the merge happens in the child via dup2,
    /// so the caller reads from `child.stdout` as normal.
    ///
    /// # Safety
    /// Calls `pre_exec` which runs in the forked child before exec.
    pub unsafe fn configure_command(
        cmd: &mut Command,
        use_setsid: bool,
    ) -> Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>> {
        cmd.pre_exec(move || {
            // Redirect stderr to stdout so output ordering is preserved
            if nix::libc::dup2(1, 2) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if use_setsid {
                nix::libc::setsid();
            }
            Ok(())
        });
        None
    }
}

#[cfg(windows)]
mod platform {
    use super::*;

    use windows::Win32::Foundation::{CloseHandle, HANDLE, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, CREATE_NEW_PROCESS_GROUP, PROCESS_QUERY_INFORMATION,
    };

    /// Send CTRL_BREAK_EVENT to a process group for graceful cancellation.
    ///
    /// Mirrors Python's `_signal_win_subprocess.py`: detach from current console,
    /// attach to the target's console, send CTRL_BREAK, then re-attach to our own.
    ///
    /// Note: When running as a Windows service (Session 0), console manipulation
    /// doesn't work reliably. In that case we return false so the caller falls
    /// back to terminate (immediate kill).
    fn send_ctrl_break(pid: u32) -> bool {
        use windows::Win32::System::Console::{
            AttachConsole, FreeConsole, GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT,
        };

        // Console APIs don't work from Session 0 (Windows services).
        // Fall back to terminate for reliable cancellation.
        if crate::win32::is_session_zero() {
            log::info!(target: "openjd.sessions", "Running in Session 0, skipping CTRL_BREAK (will fall back to terminate)");
            return false;
        }

        unsafe {
            // Detach from our console
            let _ = FreeConsole();
            // Attach to the target process's console
            if AttachConsole(pid).is_err() {
                // Re-attach to parent if we can't attach to target
                let _ = AttachConsole(u32::MAX); // ATTACH_PARENT_PROCESS
                return false;
            }
            let ok = GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid).is_ok();
            // Detach from target and re-attach to parent
            let _ = FreeConsole();
            let _ = AttachConsole(u32::MAX);
            ok
        }
    }

    /// Check if a process is still alive.
    #[allow(dead_code)]
    fn is_process_alive(pid: u32) -> bool {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_INFORMATION, false, pid);
            if let Ok(h) = handle {
                let mut code = 0u32;
                let _ = GetExitCodeProcess(h, &mut code);
                let _ = CloseHandle(h);
                code == STILL_ACTIVE.0 as u32
            } else {
                false
            }
        }
    }

    /// Kill a process tree with the shared PID-reuse-safe kill, logging each
    /// skipped kill and an empty tree. `expected_root_ct` is the pinned root
    /// identity, if any. See specs/sessions/subprocess.md § Process Tree
    /// Killing and § Logging skipped kills.
    fn kill_process_tree(root_pid: u32, expected_root_ct: Option<u64>) {
        let outcomes = super::process_tree_win::kill_process_tree(root_pid, expected_root_ct);
        if outcomes.is_empty() {
            log::info!(target: "openjd.sessions", "Not terminating tree for pid {root_pid}: root identity could not be established (process exited or protected), skipping kill");
            return;
        }
        for (pid, outcome) in outcomes {
            let reason = match outcome {
                KillOutcome::Terminated | KillOutcome::TerminateFailed => continue,
                KillOutcome::OpenFailed => "could not read creation time (open failed), PID likely reused or process exited",
                KillOutcome::Mismatch => "creation time mismatch, PID likely reused",
                KillOutcome::Unreadable => "could not read creation time",
            };
            log::info!(target: "openjd.sessions", "Not terminating pid {pid}: {reason}");
        }
    }

    /// The command's creation time, read right after spawn while the live `Child`
    /// pins its PID. Tree kills pass it as the root identity so they still find the
    /// command's descendants after the command has exited and been reaped (a reaped
    /// `tokio::process::Child` no longer holds the process handle). `None` means the
    /// query was denied, for example for a protected process. See
    /// specs/sessions/subprocess.md § Root identity.
    pub type RootIdentity = Option<u64>;

    /// Pin the command's identity right after spawn.
    pub fn pin_root_identity(pid: i32) -> RootIdentity {
        super::process_tree_win::process_creation_time(pid as u32)
    }

    /// Terminate: kill the entire process tree.
    pub fn send_terminate(pid: i32, root_identity: RootIdentity) {
        kill_process_tree(pid as u32, root_identity);
    }

    /// Notify: send CTRL_BREAK_EVENT for graceful shutdown.
    pub fn send_notify(pid: i32, root_identity: RootIdentity) {
        if !send_ctrl_break(pid as u32) {
            log::warn!(target: "openjd.sessions", "Failed to send CTRL_BREAK to pid {pid}, falling back to terminate");
            send_terminate(pid, root_identity);
        }
    }

    /// Delayed terminate: kill the process tree after a grace period, validated
    /// against the identity pinned at spawn so a PID recycled during the grace
    /// period is never walked.
    pub fn spawn_delayed_terminate(pid: i32, delay: Duration, root_identity: RootIdentity) {
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            match root_identity {
                Some(ct) => {
                    // collect_tree_validated re-reads the root and walks
                    // nothing unless it still reports `ct`, or seeds the walk
                    // with `ct` when the root has exited.
                    kill_process_tree(pid as u32, Some(ct));
                }
                None => {
                    // With nothing to pin, don't walk the tree.
                    log::warn!(target: "openjd.sessions", "Delayed terminate for pid {pid}: root creation time could not be queried at spawn (access denied?); no identity to validate against, so the tree will not be walked after the grace period");
                }
            }
        });
    }

    /// Configure the Command for Windows: CREATE_NEW_PROCESS_GROUP + merge stderr into stdout.
    ///
    /// Creates a single OS pipe and sets both stdout and stderr to the write end,
    /// mirroring POSIX `dup2(1, 2)`. Returns the read end as an async reader.
    ///
    /// # Safety
    /// This function is safe on Windows (no pre_exec).
    pub unsafe fn configure_command(
        cmd: &mut Command,
        _use_setsid: bool,
    ) -> Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows::Win32::Security::SECURITY_ATTRIBUTES;
        use windows::Win32::System::Pipes::CreatePipe;

        // CREATE_NEW_PROCESS_GROUP is required for CTRL_BREAK_EVENT to work
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP.0);

        // Create an anonymous pipe: read_handle for us, write_handle for the child
        let mut read_handle = HANDLE::default();
        let mut write_handle = HANDLE::default();
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            bInheritHandle: true.into(),
            lpSecurityDescriptor: std::ptr::null_mut(),
        };
        if CreatePipe(&mut read_handle, &mut write_handle, Some(&sa), 0).is_err() {
            // Fall back to separate pipes
            cmd.stdout(std::process::Stdio::piped());
            cmd.stderr(std::process::Stdio::piped());
            return None;
        }

        // Convert write handle to Stdio for the child process.
        // We need two copies: one for stdout, one for stderr.
        let write_owned = OwnedHandle::from_raw_handle(write_handle.0);
        let write_stdio_stdout = std::process::Stdio::from(write_owned);

        // Duplicate the write handle for stderr
        use windows::Win32::Foundation::DuplicateHandle;
        use windows::Win32::System::Threading::GetCurrentProcess;
        let mut write_handle_dup = HANDLE::default();
        let current_process = GetCurrentProcess();
        if DuplicateHandle(
            current_process,
            write_handle,
            current_process,
            &mut write_handle_dup,
            0,
            true, // bInheritHandle
            windows::Win32::Foundation::DUPLICATE_SAME_ACCESS,
        )
        .is_err()
        {
            // Fall back: just use the one handle for stdout, pipe stderr separately
            cmd.stdout(write_stdio_stdout);
            cmd.stderr(std::process::Stdio::piped());
            let read_owned = OwnedHandle::from_raw_handle(read_handle.0);
            let read_std: std::fs::File = std::fs::File::from(read_owned);
            let read_tokio = tokio::fs::File::from_std(read_std);
            return Some(Box::new(read_tokio));
        }
        let write_owned_dup = OwnedHandle::from_raw_handle(write_handle_dup.0);
        let write_stdio_stderr = std::process::Stdio::from(write_owned_dup);

        cmd.stdout(write_stdio_stdout);
        cmd.stderr(write_stdio_stderr);

        // Convert read handle to an async reader
        let read_owned = OwnedHandle::from_raw_handle(read_handle.0);
        let read_std: std::fs::File = std::fs::File::from(read_owned);
        let read_tokio = tokio::fs::File::from_std(read_std);
        Some(Box::new(read_tokio))
    }
}

use platform::*;

// The PID-reuse-safe tree walk, shared with the cross-user helper. See
// specs/sessions/subprocess.md § Shared implementation.
#[cfg(any(windows, test))]
#[path = "helper/src/process_tree.rs"]
mod process_tree;
// Its Windows calls, also shared with the helper.
#[cfg(windows)]
#[path = "helper/src/process_tree_win.rs"]
mod process_tree_win;
#[cfg(windows)]
use process_tree_win::KillOutcome;

/// Write cancel_info.json to the working directory as required by the OpenJD spec
/// for NotifyThenTerminate cancelation.
fn write_cancel_info(working_dir: &Path, terminate_delay: Duration) {
    let notify_end = std::time::SystemTime::now() + terminate_delay;
    let secs = notify_end
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    // Format as ISO 8601 UTC
    let s = secs % 60;
    let m = (secs / 60) % 60;
    let h = (secs / 3600) % 24;
    let total_days = secs / 86400;
    // Simple date calculation from days since epoch
    let (y, mo, d) = days_to_ymd(total_days);
    let timestamp = format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z");
    let info = serde_json::json!({ "NotifyEnd": timestamp });
    let path = working_dir.join("cancel_info.json");
    let _ = std::fs::write(&path, serde_json::to_string(&info).unwrap_or_default());
}

/// Convert days since Unix epoch to (year, month, day).
fn days_to_ymd(total_days: u64) -> (u64, u64, u64) {
    // Algorithm from http://howardhinnant.github.io/date_algorithms.html
    let z = total_days + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

/// Format a command argument list for logging, applying redaction for any
/// `openjd_redacted_env:` tokens that may appear in the arguments.
pub(crate) fn format_command_for_log(args: &[String]) -> String {
    let joined =
        shlex::try_join(args.iter().map(|s| s.as_str())).unwrap_or_else(|_| args.join(" "));
    crate::action_filter::redact_openjd_redacted_env_requests(&joined)
}

/// Give `cmd` this process's environment with `env_vars` applied: a `Some`
/// value sets the variable, and `None` removes it.
///
/// The child inherits every variable `env_vars` doesn't name unchanged, as
/// the operating system holds it, including names and values that aren't
/// valid Unicode. `std::process::Command` merges the changes into the
/// inherited environment when it spawns, comparing names the way the
/// platform does (case-insensitively on Windows).
fn apply_env_vars(cmd: &mut Command, env_vars: &HashMap<String, Option<String>>) {
    for (name, value) in env_vars {
        match value {
            Some(value) => {
                cmd.env(name, value);
            }
            None => {
                cmd.env_remove(name);
            }
        }
    }
}

/// Run a subprocess asynchronously with real-time stdout streaming through an ActionFilter.
///
/// Spawns the process with `config.env_vars` applied to this process's environment
/// (see `apply_env_vars`), streams stdout line-by-line through the ActionFilter,
/// supports cancellation and timeout, and uses process groups (setsid) for proper
/// signal delivery. The command's exit decides the action's status.
/// After that exit, stdout is drained for at most `STDOUT_GRACE_TIME` before this
/// function returns the result, so a descendant that inherited stdout cannot hold the
/// action open. If stdout reaches EOF first, the command keeps running until it exits,
/// times out, or is canceled.
///
/// Parsed `ActionMessage` values are sent through `message_tx` in real-time as
/// stdout lines are processed.
pub async fn run_subprocess(
    config: SubprocessConfig,
    filter: &mut ActionFilter,
    session_id: &str,
    message_tx: mpsc::UnboundedSender<ActionMessage>,
    cancel_token: CancellationToken,
) -> Result<SubprocessResult, SessionError> {
    let args = &config.args;
    if args.is_empty() {
        return Err(SessionError::Runtime("No command specified".into()));
    }

    // Cross-user execution must go through the helper binary.
    if config.user.as_deref().is_some_and(|u| !u.is_process_user()) {
        return Err(SessionError::Runtime(
            "Cross-user subprocess execution requires the helper binary. \
             Use run_via_helper instead of run_subprocess for cross-user actions."
                .into(),
        ));
    }

    // Windows: resolve the command to an absolute path with canonical
    // search semantics (PATHEXT-aware, working_dir first, action PATH) so
    // the spawn below cannot fall back to CreateProcessW's legacy search.
    // See win32_locate.rs. Mirrors Python's locate_windows_executable call
    // in _runner_base.py.
    #[cfg(windows)]
    let args = &{
        let wd = config
            .working_dir
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        crate::win32_locate::locate_windows_executable(args, Some(&config.env_vars), &wd).map_err(
            |msg| {
                session_log!(
                    info,
                    session_id,
                    LogContent::EXCEPTION_INFO | LogContent::PROCESS_CONTROL,
                    "{}",
                    msg
                );
                SessionError::SubprocessStart {
                    command: args[0].clone(),
                    source: std::io::Error::new(std::io::ErrorKind::NotFound, msg),
                }
            },
        )?
    };

    // Log the command line (redacting any openjd_redacted_env tokens)
    session_log!(
        info,
        session_id,
        LogContent::FILE_PATH | LogContent::PROCESS_CONTROL,
        "Running command {}",
        format_command_for_log(args)
    );

    // Spawn the process via tokio::process::Command (same-user only;
    // cross-user was rejected above).
    #[cfg(windows)]
    let win32_process_handle: Option<windows::Win32::Foundation::HANDLE> = None;

    #[allow(unused_mut)]
    let (mut child, pid, stdout_for_reading): (
        Option<tokio::process::Child>,
        i32,
        Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>,
    ) = {
        let mut cmd = Command::new(&args[0]);
        cmd.args(&args[1..]);
        apply_env_vars(&mut cmd, &config.env_vars);
        if let Some(dir) = &config.working_dir {
            cmd.current_dir(dir);
        }
        let merged_reader = unsafe { configure_command(&mut cmd, true) };
        if merged_reader.is_none() {
            cmd.stdout(std::process::Stdio::piped());
        }
        let mut c = cmd.spawn().map_err(|e| {
            session_log!(
                info,
                session_id,
                LogContent::EXCEPTION_INFO | LogContent::PROCESS_CONTROL,
                "Process failed to start: '{}': {}",
                args[0],
                e
            );
            SessionError::SubprocessStart {
                command: args[0].clone(),
                source: e,
            }
        })?;
        let p = c.id().unwrap_or(0) as i32;
        let stdout = merged_reader.or_else(|| {
            c.stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)
        });
        (Some(c), p, stdout)
    };

    let root_identity = pin_root_identity(pid);

    session_log!(
        info,
        session_id,
        LogContent::PROCESS_CONTROL,
        "Command started as pid: {}",
        pid
    );
    session_log!(
        info,
        session_id,
        LogContent::BANNER | LogContent::COMMAND_OUTPUT,
        "Output:"
    );

    // Read merged stdout+stderr from the child
    let mut cancel_requested = false;
    let mut timed_out = false;
    // True once we've issued `send_terminate` on the process tree from
    // inside the stdout read loop (timeout path, urgent cancel, or
    // `CancelMethod::Terminate`). `send_terminate` is the crate's
    // platform-agnostic "kill now" — SIGKILL on Unix, `TerminateProcess`
    // via `kill_process_tree` on Windows.
    //
    // Stays false for `NotifyThenTerminate` cancel — there the terminate
    // is only scheduled (via `spawn_delayed_terminate`), so the process
    // may still be winding down gracefully in response to the notify
    // signal when the loop exits and needs the longer `STDOUT_GRACE_TIME`
    // on the final `c.wait()`.
    let mut terminate_sent = false;
    let mut stdout_collected = String::new();
    let mut saw_fail = false;
    let mut command_exit_status = None;

    if let Some(stdout) = stdout_for_reading {
        let mut reader = BufReader::new(stdout);
        let mut pending_line = BoundedLine::default();

        // Create timeout future once, pin it for reuse across loop iterations
        let timeout_fut = async {
            match config.timeout {
                Some(d) => tokio::time::sleep(d).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(timeout_fut);

        // Grace period for stdout to drain after process termination.
        // On Windows, killed processes (especially MSYS2 sh.exe) may leave
        // inherited pipe handles open in orphaned child processes, preventing
        // EOF. This deadline ensures we don't hang forever.
        let drain_deadline = tokio::time::sleep(Duration::MAX);
        tokio::pin!(drain_deadline);

        // The loop ends after the command has exited and its output is settled. If the
        // command exits first, `command_exit_drain_deadline` bounds how long output is
        // drained from descendants that inherited the stream. If stdout reaches EOF
        // first, the loop keeps waiting for command exit while cancel and timeout remain
        // selectable. `Child::wait` is cancel-safe, so the pinned future survives other
        // branches winning the select.
        let have_child = child.is_some();
        let command_wait = async {
            match child.as_mut() {
                Some(command) => command.wait().await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(command_wait);
        let command_exit_drain_deadline = tokio::time::sleep(Duration::MAX);
        tokio::pin!(command_exit_drain_deadline);
        let mut stdout_done = false;

        let mut process_buffered_line = |pending_line: &mut BoundedLine| {
            // `take_text` drops the newline or a Windows `\r` and empties the line.
            let line = take_text(pending_line);
            let (display, pass_through) =
                process_line(&line, filter, session_id, &message_tx, &mut saw_fail);
            if pass_through && filter.min_log_level() <= 20 {
                session_log!(info, session_id, LogContent::COMMAND_OUTPUT, "{}", display);
            }
            if config.debug_collect_stdout {
                stdout_collected.push_str(&display);
                stdout_collected.push('\n');
            }
        };

        loop {
            tokio::select! {
                biased;

                _ = &mut drain_deadline, if cancel_requested => {
                    // A descendant outside the process group can still hold stdout
                    // here; flush the newline-less final line like the other exits.
                    if pending_line.is_started() {
                        process_buffered_line(&mut pending_line);
                    }
                    session_log!(info, session_id, LogContent::PROCESS_CONTROL,
                        "Stdout drain grace period expired, stopping read loop");
                    break;
                }

                _ = cancel_token.cancelled(), if !cancel_requested => {
                    cancel_requested = true;
                    drain_deadline.as_mut().reset(tokio::time::Instant::now() + STDOUT_DRAIN_AFTER_KILL);
                    let time_limit = config.cancel_request_rx.as_ref()
                        .and_then(|rx| *rx.borrow());

                    match (&config.cancel_method, time_limit) {
                        (_, Some(limit)) if limit.is_zero() => {
                            session_log!(info, session_id, LogContent::PROCESS_CONTROL, "Urgent cancel (time_limit=0), sending SIGKILL to process group {}", pid);
                            send_terminate(pid, root_identity);
                            terminate_sent = true;
                        }
                        (CancelMethod::Terminate, _) => {
                            session_log!(info, session_id, LogContent::PROCESS_CONTROL, "Sending SIGKILL to process group {}", pid);
                            send_terminate(pid, root_identity);
                            terminate_sent = true;
                        }
                        (CancelMethod::NotifyThenTerminate { terminate_delay }, _) => {
                            let delay = match time_limit {
                                Some(limit) => limit.min(*terminate_delay),
                                None => *terminate_delay,
                            };
                            if let Some(dir) = &config.working_dir {
                                write_cancel_info(dir, delay);
                            }
                            session_log!(info, session_id, LogContent::PROCESS_CONTROL, "Sending SIGTERM to process group {} (grace period: {:?})", pid, delay);
                            send_notify(pid, root_identity);
                            spawn_delayed_terminate(pid, delay, root_identity);
                            // Deliberately do NOT set terminate_sent here —
                            // the terminate is only scheduled (via
                            // `spawn_delayed_terminate`), not yet delivered.
                            // The process may still be exiting gracefully in
                            // response to the notify signal, and the final
                            // `c.wait()` should get the longer
                            // `STDOUT_GRACE_TIME`.
                        }
                    }
                }

                _ = &mut timeout_fut, if !cancel_requested && !timed_out => {
                    timed_out = true;
                    cancel_requested = true;
                    drain_deadline.as_mut().reset(tokio::time::Instant::now() + STDOUT_DRAIN_AFTER_KILL);
                    session_log!(info, session_id, LogContent::PROCESS_CONTROL, "Action timed out, sending SIGKILL to process group");
                    send_terminate(pid, root_identity);
                    terminate_sent = true;
                }

                status = &mut command_wait, if command_exit_status.is_none() => {
                    match status {
                        Ok(status) => {
                            command_exit_status = Some(status);
                            if stdout_done {
                                break;
                            }
                            command_exit_drain_deadline.as_mut().reset(
                                tokio::time::Instant::now() + STDOUT_GRACE_TIME,
                            );
                        }
                        Err(_) => break,
                    }
                }

                _ = &mut command_exit_drain_deadline, if command_exit_status.is_some() => {
                    if pending_line.is_started() {
                        process_buffered_line(&mut pending_line);
                    }
                    session_log!(warn, session_id, LogContent::PROCESS_CONTROL,
                        "Command exited but stdout is still open after {:?}; ending action",
                        STDOUT_GRACE_TIME);
                    break;
                }

                n = read_line_capped(&mut reader, &mut pending_line), if !stdout_done => {
                    match n {
                        // A line: one that ended with a newline, or the final,
                        // newline-less one at EOF.
                        Ok(true) => process_buffered_line(&mut pending_line),
                        // EOF with no line started.
                        Ok(false) => stdout_done = true,
                        Err(_) => stdout_done = true,
                    }
                    if stdout_done && (command_exit_status.is_some() || !have_child) {
                        break;
                    }
                }
            }
        }
    }

    // The loop above returns the command's status unless it ended early on a wait error
    // or a cancelation drain deadline. Reap the command here in those cases.
    let exit_status = if command_exit_status.is_some() {
        command_exit_status
    } else if let Some(ref mut c) = child {
        match tokio::time::timeout(final_wait_grace(terminate_sent), c.wait()).await {
            Ok(Ok(s)) => Some(s),
            Ok(Err(_)) => {
                send_terminate(pid, root_identity);
                None
            }
            Err(_) => {
                send_terminate(pid, root_identity);
                c.wait().await.ok()
            }
        }
    } else {
        // Windows cross-user: wait on the raw process handle
        #[cfg(windows)]
        {
            win32_process_handle.map(|h| {
                use std::os::windows::process::ExitStatusExt;
                use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
                unsafe {
                    let _ = WaitForSingleObject(h, 60000);
                    let mut code = 0u32;
                    let _ = GetExitCodeProcess(h, &mut code);
                    let _ = windows::Win32::Foundation::CloseHandle(h);
                    std::process::ExitStatus::from_raw(code)
                }
            })
        }
        #[cfg(not(windows))]
        {
            None
        }
    };

    let exit_code = exit_status.and_then(|s| s.code());
    session_log!(
        info,
        session_id,
        LogContent::PROCESS_CONTROL,
        "Process exit code: {}",
        exit_code.map_or("N/A".to_string(), |c| c.to_string())
    );

    let state = if let Some(state) =
        stop_requested_state(timed_out, cancel_requested || cancel_token.is_cancelled())
    {
        state
    } else if saw_fail {
        ActionState::Failed
    } else if exit_status.is_some_and(|s| s.success()) {
        ActionState::Success
    } else {
        ActionState::Failed
    };

    Ok(SubprocessResult {
        state,
        exit_code,
        stdout: stdout_collected,
    })
}

/// How long the final wait of `run_subprocess` gives the command to exit before it is
/// terminated. If the read loop already issued `send_terminate` (timeout, urgent
/// cancel, or `Terminate` cancel), the child should be dead and only needs to be
/// reaped, so the short `STDOUT_GRACE_TIME_POST_TERMINATE` is plenty. Otherwise the
/// command gets `STDOUT_GRACE_TIME` to accommodate graceful shutdown
/// (`NotifyThenTerminate`).
fn final_wait_grace(terminate_sent: bool) -> Duration {
    if terminate_sent {
        STDOUT_GRACE_TIME_POST_TERMINATE
    } else {
        STDOUT_GRACE_TIME
    }
}

pub(crate) fn process_line(
    line: &str,
    filter: &mut ActionFilter,
    session_id: &str,
    message_tx: &mpsc::UnboundedSender<ActionMessage>,
    saw_fail: &mut bool,
) -> (String, bool) {
    let (callbacks, pass_through, display) = filter.filter_message(line, session_id);
    for cb in callbacks {
        let cancel = cb.cancel;
        let msg = match cb.kind {
            ActionMessageKind::Progress => {
                if let ActionMessageValue::Float(v) = cb.value {
                    Some(ActionMessage::Progress(v))
                } else {
                    None
                }
            }
            ActionMessageKind::Status => {
                if let ActionMessageValue::String(s) = cb.value {
                    Some(ActionMessage::Status(s))
                } else {
                    None
                }
            }
            ActionMessageKind::Fail => {
                if let ActionMessageValue::String(s) = cb.value {
                    *saw_fail = true;
                    Some(ActionMessage::Fail(s))
                } else {
                    None
                }
            }
            ActionMessageKind::Env => {
                if let ActionMessageValue::EnvVar { name, value } = cb.value {
                    Some(ActionMessage::SetEnv { name, value })
                } else {
                    None
                }
            }
            ActionMessageKind::UnsetEnv => {
                // A malformed `openjd_unset_env` arrives as a cancel callback
                // whose string is the parse error, not a variable name.
                if let (ActionMessageValue::String(name), false) = (cb.value, cancel) {
                    Some(ActionMessage::UnsetEnv { name })
                } else {
                    None
                }
            }
            ActionMessageKind::RedactedEnv => {
                if let ActionMessageValue::EnvVar { name, value } = cb.value {
                    Some(ActionMessage::RedactedEnv { name, value })
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(msg) = msg {
            let _ = message_tx.send(msg);
        }
        if cancel {
            let fail_msg = "Action canceled due to malformed command".to_string();
            let _ = message_tx.send(ActionMessage::CancelMarkFailed {
                fail_message: fail_msg,
            });
        }
    }
    (display, pass_through)
}

#[cfg(test)]
mod tests {
    #[allow(unused_imports)]
    use super::*;

    /// A malformed `openjd_unset_env` cancels the action; its parse error
    /// must not reach the session as an `UnsetEnv` of a variable named after
    /// the error message. Found by the `sessions_directives` fuzz target.
    #[test]
    fn malformed_unset_env_is_not_an_unset() {
        for line in ["openjd_unset_env: foo=bar", "openjd_unset_env: 1F"] {
            let mut filter = ActionFilter::new("s", true, false);
            let (tx, mut rx) = mpsc::unbounded_channel();
            let mut saw_fail = false;
            process_line(line, &mut filter, "s", &tx, &mut saw_fail);
            drop(tx);
            let mut messages = Vec::new();
            while let Ok(m) = rx.try_recv() {
                messages.push(m);
            }
            assert!(
                !messages
                    .iter()
                    .any(|m| matches!(m, ActionMessage::UnsetEnv { .. })),
                "{line:?} produced {messages:?}"
            );
            assert!(
                messages.iter().any(|m| matches!(
                    m,
                    ActionMessage::CancelMarkFailed { fail_message }
                        if fail_message == "Action canceled due to malformed command"
                )),
                "{line:?} produced {messages:?}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_cancel_ntt_with_zero_time_limit_is_immediate() {
        use tokio_util::sync::CancellationToken;

        let token = CancellationToken::new();
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(None);
        let (msg_tx, _msg_rx) = tokio::sync::mpsc::unbounded_channel();

        let config = SubprocessConfig {
            args: vec!["sleep".into(), "30".into()],
            env_vars: HashMap::new(),
            working_dir: None,
            timeout: None,
            user: None,
            cancel_method: CancelMethod::NotifyThenTerminate {
                terminate_delay: Duration::from_secs(60),
            },
            cancel_request_rx: Some(cancel_rx),
            debug_collect_stdout: false,
        };

        let t = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = _cancel_tx.send(Some(Duration::ZERO));
            t.cancel();
        });

        let mut filter = crate::action_filter::ActionFilter::new("test", true, false);
        let start = std::time::Instant::now();
        let result = run_subprocess(config, &mut filter, "test", msg_tx, token)
            .await
            .unwrap();
        let elapsed = start.elapsed();

        assert_eq!(result.state, ActionState::Canceled);
        assert!(
            elapsed < Duration::from_secs(5),
            "took {:?}, expected < 5s",
            elapsed
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_cancel_ntt_without_time_limit_uses_default() {
        use tokio_util::sync::CancellationToken;

        let token = CancellationToken::new();
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(None);
        let (msg_tx, _msg_rx) = tokio::sync::mpsc::unbounded_channel();

        // Use python3 to reliably ignore SIGTERM in a single process. Using
        // `sh -c 'trap "" TERM; sleep 30'` is fragile: some sh implementations
        // install a userspace handler for the trap instead of SIG_IGN, so the
        // SIG_IGN inheritance rule does not protect the child `sleep`, and
        // killpg(SIGTERM) kills `sleep` — terminating the script within ms
        // rather than waiting for the 1s SIGKILL.
        //
        // The script writes a sentinel file after installing the handler so
        // the test can wait for readiness before canceling — avoiding a race
        // where SIGTERM arrives before SIG_IGN is installed.
        let ready_dir = tempfile::tempdir().unwrap();
        let ready_path = ready_dir.path().join("ready");
        let py_script = format!(
            "import signal, time, pathlib; signal.signal(signal.SIGTERM, signal.SIG_IGN); pathlib.Path('{}').write_text('ok'); time.sleep(30)",
            ready_path.display()
        );
        let config = SubprocessConfig {
            args: vec!["python3".into(), "-c".into(), py_script],
            env_vars: HashMap::new(),
            working_dir: None,
            timeout: None,
            user: None,
            cancel_method: CancelMethod::NotifyThenTerminate {
                terminate_delay: Duration::from_secs(1),
            },
            cancel_request_rx: Some(cancel_rx),
            debug_collect_stdout: false,
        };

        let t = token.clone();
        let ready_path_clone = ready_path.clone();
        tokio::spawn(async move {
            // Wait for the python process to install its SIGTERM handler
            for _ in 0..100 {
                if ready_path_clone.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            t.cancel();
        });

        let mut filter = crate::action_filter::ActionFilter::new("test", true, false);
        let start = std::time::Instant::now();
        let result = run_subprocess(config, &mut filter, "test", msg_tx, token)
            .await
            .unwrap();
        let elapsed = start.elapsed();

        assert_eq!(result.state, ActionState::Canceled);
        // After cancel, the 1s terminate_delay must elapse before SIGKILL
        assert!(
            elapsed >= Duration::from_millis(800),
            "took {:?}, expected >= 800ms",
            elapsed
        );
        assert!(
            elapsed < Duration::from_secs(10),
            "took {:?}, expected < 10s",
            elapsed
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_cancel_terminate_ignores_time_limit() {
        use tokio_util::sync::CancellationToken;

        let token = CancellationToken::new();
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(None);
        let (msg_tx, _msg_rx) = tokio::sync::mpsc::unbounded_channel();

        let config = SubprocessConfig {
            args: vec!["sleep".into(), "30".into()],
            env_vars: HashMap::new(),
            working_dir: None,
            timeout: None,
            user: None,
            cancel_method: CancelMethod::Terminate,
            cancel_request_rx: Some(cancel_rx),
            debug_collect_stdout: false,
        };

        let t = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = _cancel_tx.send(Some(Duration::from_secs(10)));
            t.cancel();
        });

        let mut filter = crate::action_filter::ActionFilter::new("test", true, false);
        let start = std::time::Instant::now();
        let result = run_subprocess(config, &mut filter, "test", msg_tx, token)
            .await
            .unwrap();
        let elapsed = start.elapsed();

        assert_eq!(result.state, ActionState::Canceled);
        assert!(
            elapsed < Duration::from_secs(2),
            "took {:?}, expected < 2s",
            elapsed
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn test_cancel_terminate_on_windows() {
        use tokio_util::sync::CancellationToken;

        let token = CancellationToken::new();
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(None);
        let (msg_tx, _msg_rx) = tokio::sync::mpsc::unbounded_channel();

        // Use powershell sleep which is a real process (not a shell builtin)
        let config = SubprocessConfig {
            args: vec![
                "powershell".into(),
                "-Command".into(),
                "Start-Sleep 30".into(),
            ],
            env_vars: HashMap::new(),
            working_dir: None,
            timeout: None,
            user: None,
            cancel_method: CancelMethod::Terminate,
            cancel_request_rx: Some(cancel_rx),
            debug_collect_stdout: false,
        };

        let t = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            t.cancel();
        });

        let mut filter = crate::action_filter::ActionFilter::new("test", true, false);
        let start = std::time::Instant::now();
        let result = run_subprocess(config, &mut filter, "test", msg_tx, token)
            .await
            .unwrap();
        let elapsed = start.elapsed();

        assert_eq!(result.state, ActionState::Canceled);
        assert!(
            elapsed < Duration::from_secs(5),
            "Cancel took {:?}, expected < 5s — process was not killed promptly",
            elapsed
        );
    }

    #[test]
    fn test_format_command_for_log_simple() {
        let args = vec!["echo".to_string(), "hello".to_string(), "world".to_string()];
        let result = format_command_for_log(&args);
        assert_eq!(result, "echo hello world");
    }

    #[test]
    fn test_format_command_for_log_with_spaces() {
        let args = vec!["echo".to_string(), "hello world".to_string()];
        let result = format_command_for_log(&args);
        // Should be shell-quoted
        assert!(result.contains("hello world"), "got: {result}");
    }

    #[test]
    fn test_format_command_for_log_redacts_secret() {
        let args = vec![
            "python".to_string(),
            "-c".to_string(),
            "print('openjd_redacted_env: PASSWORD=secret123')".to_string(),
        ];
        let result = format_command_for_log(&args);
        assert!(!result.contains("secret123"), "secret leaked in: {result}");
        assert!(
            result.contains("openjd_redacted_env:"),
            "token missing in: {result}"
        );
        assert!(
            result.contains("********"),
            "redaction missing in: {result}"
        );
    }

    #[test]
    fn test_format_command_for_log_no_redaction_needed() {
        let args = vec![
            "python".to_string(),
            "-c".to_string(),
            "print('hello')".to_string(),
        ];
        let result = format_command_for_log(&args);
        assert!(
            result.contains("print('hello')") || result.contains("print"),
            "got: {result}"
        );
        assert!(!result.contains("********"));
    }

    // ── Tier 1: Pure function tests ──────────────────────────────────

    #[test]
    fn test_days_to_ymd_epoch() {
        assert_eq!(days_to_ymd(0), (1970, 1, 1));
    }

    #[test]
    fn test_days_to_ymd_known_date() {
        // 2024-02-29 is a leap day. Days since epoch = 19782
        assert_eq!(days_to_ymd(19782), (2024, 2, 29));
    }

    #[test]
    fn test_days_to_ymd_end_of_year() {
        // 2023-12-31 = day 19722
        assert_eq!(days_to_ymd(19722), (2023, 12, 31));
    }

    #[test]
    fn test_days_to_ymd_y2k() {
        // 2000-01-01 = day 10957
        assert_eq!(days_to_ymd(10957), (2000, 1, 1));
    }

    #[test]
    fn test_write_cancel_info_creates_file() {
        let dir = tempfile::tempdir().unwrap();
        write_cancel_info(dir.path(), Duration::from_secs(30));
        let path = dir.path().join("cancel_info.json");
        assert!(path.exists());
        let content: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let ts = content["NotifyEnd"].as_str().unwrap();
        assert!(ts.ends_with('Z'), "Expected UTC timestamp, got: {ts}");
        assert!(ts.contains('T'), "Expected ISO 8601, got: {ts}");
    }

    #[test]
    fn test_process_line_plain_text() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut filter = ActionFilter::new("test", true, false);
        let mut saw_fail = false;
        let (display, pass_through) =
            process_line("hello world", &mut filter, "test", &tx, &mut saw_fail);
        assert!(pass_through);
        assert_eq!(display, "hello world");
        assert!(!saw_fail);
    }

    #[test]
    fn test_process_line_progress() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut filter = ActionFilter::new("test", true, false);
        let mut saw_fail = false;
        let (_display, _pass_through) = process_line(
            "openjd_progress: 0.5",
            &mut filter,
            "test",
            &tx,
            &mut saw_fail,
        );
        assert!(!saw_fail);
        match rx.try_recv().unwrap() {
            ActionMessage::Progress(v) => assert!((v - 0.5).abs() < f64::EPSILON),
            other => panic!("Expected Progress, got: {other:?}"),
        }
    }

    #[test]
    fn test_process_line_status() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut filter = ActionFilter::new("test", true, false);
        let mut saw_fail = false;
        process_line(
            "openjd_status: rendering frame 42",
            &mut filter,
            "test",
            &tx,
            &mut saw_fail,
        );
        assert!(!saw_fail);
        match rx.try_recv().unwrap() {
            ActionMessage::Status(s) => assert_eq!(s, "rendering frame 42"),
            other => panic!("Expected Status, got: {other:?}"),
        }
    }

    #[test]
    fn test_process_line_fail() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut filter = ActionFilter::new("test", true, false);
        let mut saw_fail = false;
        process_line(
            "openjd_fail: out of memory",
            &mut filter,
            "test",
            &tx,
            &mut saw_fail,
        );
        assert!(saw_fail);
        match rx.try_recv().unwrap() {
            ActionMessage::Fail(s) => assert_eq!(s, "out of memory"),
            other => panic!("Expected Fail, got: {other:?}"),
        }
    }

    #[test]
    fn test_process_line_env() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut filter = ActionFilter::new("test", true, false);
        let mut saw_fail = false;
        process_line(
            "openjd_env: MY_VAR=my_value",
            &mut filter,
            "test",
            &tx,
            &mut saw_fail,
        );
        match rx.try_recv().unwrap() {
            ActionMessage::SetEnv { name, value } => {
                assert_eq!(name, "MY_VAR");
                assert_eq!(value, "my_value");
            }
            other => panic!("Expected SetEnv, got: {other:?}"),
        }
    }

    #[test]
    fn test_process_line_unset_env() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut filter = ActionFilter::new("test", true, false);
        let mut saw_fail = false;
        process_line(
            "openjd_unset_env: MY_VAR",
            &mut filter,
            "test",
            &tx,
            &mut saw_fail,
        );
        match rx.try_recv().unwrap() {
            ActionMessage::UnsetEnv { name } => assert_eq!(name, "MY_VAR"),
            other => panic!("Expected UnsetEnv, got: {other:?}"),
        }
    }

    #[test]
    fn test_process_line_redacted_env() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut filter = ActionFilter::new("test", true, false);
        let mut saw_fail = false;
        process_line(
            "openjd_redacted_env: SECRET=hunter2",
            &mut filter,
            "test",
            &tx,
            &mut saw_fail,
        );
        match rx.try_recv().unwrap() {
            ActionMessage::RedactedEnv { name, value } => {
                assert_eq!(name, "SECRET");
                assert_eq!(value, "hunter2");
            }
            other => panic!("Expected RedactedEnv, got: {other:?}"),
        }
    }

    // ── Tier 2: Same-user integration tests ──────────────────────────

    #[cfg(unix)]
    fn run_simple(args: Vec<String>) -> (SubprocessResult, Vec<ActionMessage>) {
        run_with_config(SubprocessConfig {
            args,
            env_vars: HashMap::new(),
            working_dir: None,
            timeout: None,
            user: None,
            cancel_method: CancelMethod::Terminate,
            cancel_request_rx: None,
            debug_collect_stdout: true,
        })
    }

    #[cfg(unix)]
    fn run_with_config(config: SubprocessConfig) -> (SubprocessResult, Vec<ActionMessage>) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (msg_tx, mut msg_rx) = mpsc::unbounded_channel();
            let mut filter = ActionFilter::new("test", true, false);
            let token = CancellationToken::new();
            let result = run_subprocess(config, &mut filter, "test", msg_tx, token)
                .await
                .unwrap();
            let mut msgs = Vec::new();
            while let Ok(m) = msg_rx.try_recv() {
                msgs.push(m);
            }
            (result, msgs)
        })
    }

    /// Runs `sh -c <script>` with the given timeout and a cancel hook, returning the
    /// result, the elapsed time, and the pid the script wrote to `$OPENJD_TEST_BG_PID_FILE`.
    #[cfg(unix)]
    async fn run_background_script(
        script: &str,
        timeout: Option<Duration>,
        cancel_after: Option<Duration>,
    ) -> (SubprocessResult, Duration, Option<i32>) {
        run_background_script_with(script, timeout, cancel_after, CancelMethod::Terminate).await
    }

    #[cfg(unix)]
    async fn run_background_script_with(
        script: &str,
        timeout: Option<Duration>,
        cancel_after: Option<Duration>,
        cancel_method: CancelMethod,
    ) -> (SubprocessResult, Duration, Option<i32>) {
        let run = run_background_script_canceled_at(
            script,
            timeout,
            cancel_after.map(CancelAt::After),
            cancel_method,
        )
        .await;
        (run.result, run.elapsed, run.pid)
    }

    /// Runs `sh -c <script>` and cancels it once the script has created
    /// `$OPENJD_TEST_BG_READY_FILE`, so the cancel finds the script's processes in the
    /// state the test needs however long they took to start. Returns the result, the
    /// time from the cancel to the end of the action, and the pid the script wrote to
    /// `$OPENJD_TEST_BG_PID_FILE`.
    #[cfg(unix)]
    async fn run_background_script_canceled_when_ready(
        script: &str,
        cancel_method: CancelMethod,
    ) -> (SubprocessResult, Duration, Option<i32>) {
        let run =
            run_background_script_canceled_at(script, None, Some(CancelAt::Ready), cancel_method)
                .await;
        let since_cancel = run
            .since_cancel
            .expect("the script signals that it is ready and is then canceled");
        (run.result, since_cancel, run.pid)
    }

    /// When `run_background_script_canceled_at` cancels the action.
    #[cfg(unix)]
    enum CancelAt {
        /// A fixed delay after the action starts.
        After(Duration),
        /// Once the script has created `$OPENJD_TEST_BG_READY_FILE`.
        Ready,
    }

    /// What `run_background_script_canceled_at` observed.
    #[cfg(unix)]
    struct BackgroundRun {
        result: SubprocessResult,
        /// From the start of the action to its end.
        elapsed: Duration,
        /// From the cancel to the end of the action; `None` if the action ended first.
        since_cancel: Option<Duration>,
        /// The pid the script wrote to `$OPENJD_TEST_BG_PID_FILE`.
        pid: Option<i32>,
    }

    /// Runs `sh -c <script>` with the given timeout and cancels it as `cancel_at` says.
    /// `$OPENJD_TEST_BG_PID_FILE`, `$OPENJD_TEST_BG_READY_FILE` and
    /// `$OPENJD_TEST_BG_DETACHED_FILE` name files the script can create in a temporary
    /// directory.
    #[cfg(unix)]
    async fn run_background_script_canceled_at(
        script: &str,
        timeout: Option<Duration>,
        cancel_at: Option<CancelAt>,
        cancel_method: CancelMethod,
    ) -> BackgroundRun {
        let (msg_tx, _) = mpsc::unbounded_channel();
        let mut filter = ActionFilter::new("test", true, false);
        let token = CancellationToken::new();
        let tempdir = tempfile::tempdir().unwrap();
        let pid_file = tempdir.path().join("background.pid");
        let ready_file = tempdir.path().join("ready");
        let detached_file = tempdir.path().join("detached");
        let mut env_vars = HashMap::new();
        for (name, path) in [
            ("OPENJD_TEST_BG_PID_FILE", &pid_file),
            ("OPENJD_TEST_BG_READY_FILE", &ready_file),
            ("OPENJD_TEST_BG_DETACHED_FILE", &detached_file),
        ] {
            env_vars.insert(name.into(), Some(path.to_string_lossy().into_owned()));
        }
        let config = SubprocessConfig {
            args: vec!["sh".into(), "-c".into(), script.into()],
            env_vars,
            working_dir: None,
            timeout,
            user: None,
            cancel_method,
            cancel_request_rx: None,
            debug_collect_stdout: true,
        };
        let cancel_task = cancel_at.map(|cancel_at| {
            let t = token.clone();
            tokio::spawn(async move {
                match cancel_at {
                    CancelAt::After(delay) => tokio::time::sleep(delay).await,
                    CancelAt::Ready => {
                        while !ready_file.exists() {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    }
                }
                t.cancel();
                std::time::Instant::now()
            })
        });

        let start = std::time::Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(20),
            run_subprocess(config, &mut filter, "test", msg_tx, token),
        )
        .await
        .expect("the action should finish within the test bound")
        .unwrap();
        let end = std::time::Instant::now();
        let since_cancel = match cancel_task {
            Some(task) if task.is_finished() => task
                .await
                .ok()
                .map(|canceled_at| end.saturating_duration_since(canceled_at)),
            Some(task) => {
                task.abort();
                None
            }
            None => None,
        };
        let pid = std::fs::read_to_string(pid_file)
            .ok()
            .and_then(|text| text.trim().parse::<i32>().ok());
        BackgroundRun {
            result,
            elapsed: end.duration_since(start),
            since_cancel,
            pid,
        }
    }

    /// Read the state field from `/proc/<pid>/stat` on Linux.
    #[cfg(target_os = "linux")]
    fn linux_process_state(pid: i32) -> Option<char> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // "pid (comm) S ...": read after ')' because comm can contain spaces.
        stat.rsplit(')')
            .next()
            .and_then(|rest| rest.trim_start().chars().next())
    }

    /// Whether `pid` is running. A container's PID 1 may leave a killed orphan as a
    /// zombie, so Linux treats `Z` as exited instead of waiting for the pid to disappear.
    #[cfg(unix)]
    fn process_is_alive(pid: i32) -> bool {
        let nix_pid = nix::unistd::Pid::from_raw(pid);
        for _ in 0..40 {
            if nix::sys::signal::kill(nix_pid, None).is_err() {
                return false;
            }
            #[cfg(target_os = "linux")]
            if linux_process_state(pid) == Some('Z') {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }

    /// A zombie still responds to signal 0 but is not running; this is the state a
    /// container can leave a killed orphan in when PID 1 does not reap promptly.
    #[cfg(target_os = "linux")]
    #[test]
    fn test_process_is_alive_treats_zombie_as_exited() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("spawn child");
        let pid = child.id() as i32;
        for _ in 0..100 {
            if linux_process_state(pid) == Some('Z') {
                assert!(!process_is_alive(pid));
                child.wait().expect("reap child");
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = child.wait();
        panic!("child {pid} did not become a zombie before being reaped");
    }

    #[cfg(unix)]
    fn terminate(pid: i32) {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGTERM,
        );
    }

    /// SIGKILL a descendant the action left running outside the command's process group.
    #[cfg(unix)]
    fn kill(pid: i32) {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGKILL,
        );
    }

    /// A 30-second sleep in its own session, so it survives the kill of the command's
    /// process group and keeps the inherited stdout open. It creates
    /// `$OPENJD_TEST_BG_DETACHED_FILE` once it has left the group. Uses Python's
    /// `os.setsid` because macOS has no `setsid(1)`.
    #[cfg(unix)]
    const DETACHED_SLEEP: &str = r#"python3 -c 'import os, pathlib; os.setsid(); pathlib.Path(os.environ["OPENJD_TEST_BG_DETACHED_FILE"]).touch(); os.execvp("sleep", ["sleep", "30"])'"#;

    /// Shell text that waits until `DETACHED_SLEEP` has left the command's process group.
    #[cfg(unix)]
    const WAIT_UNTIL_DETACHED: &str =
        r#"while [ ! -e "$OPENJD_TEST_BG_DETACHED_FILE" ]; do sleep 0.01; done"#;

    /// Shell text that tells `run_background_script_canceled_when_ready` to cancel.
    #[cfg(unix)]
    const SIGNAL_READY: &str = r#": > "$OPENJD_TEST_BG_READY_FILE""#;

    /// The command exits while a descendant holds stdout open: the action ends after
    /// the grace period with the command's own exit status and the descendant alive.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_ends_when_command_exits_with_stdout_still_open() {
        let (result, elapsed, pid) = run_background_script(
            r#"(sleep 1; printf descendant_tail; sleep 30) & echo $! > "$OPENJD_TEST_BG_PID_FILE"; echo command_done; exit 7"#,
            Some(Duration::from_secs(12)),
            None,
        )
        .await;
        let pid = pid.expect("the script records the descendant pid");

        assert_eq!(result.state, ActionState::Failed);
        assert_eq!(
            result.exit_code,
            Some(7),
            "the command's own status is reported"
        );
        assert_eq!(result.stdout, "command_done\ndescendant_tail\n");
        // The command exits as soon as it starts, and the output drain ends the action
        // five seconds later: sooner, or a second or more later, fails here.
        assert!(
            elapsed >= Duration::from_secs(5) && elapsed < Duration::from_secs(6),
            "took {elapsed:?}"
        );
        assert!(
            process_is_alive(pid),
            "a descendant that outlives the command is left running"
        );
        terminate(pid);
    }

    /// The command writes a newline-less line and exits while a descendant holds stdout;
    /// the line is flushed when the drain deadline ends the action.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_flushes_trailing_output_at_drain_deadline() {
        let (result, elapsed, pid) = run_background_script(
            r#"sleep 30 & echo $! > "$OPENJD_TEST_BG_PID_FILE"; printf command_done"#,
            None,
            None,
        )
        .await;
        let pid = pid.expect("the script records the descendant pid");

        assert_eq!(result.state, ActionState::Success);
        assert_eq!(result.stdout, "command_done\n");
        assert!(elapsed >= STDOUT_GRACE_TIME, "took {elapsed:?}");
        terminate(pid);
    }

    /// The same loop exit with nothing buffered: no empty line is emitted.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_drain_deadline_emits_no_empty_line() {
        let (result, elapsed, pid) = run_background_script(
            r#"sleep 30 & echo $! > "$OPENJD_TEST_BG_PID_FILE"; echo command_done"#,
            None,
            None,
        )
        .await;
        let pid = pid.expect("the script records the descendant pid");

        assert_eq!(result.state, ActionState::Success);
        assert_eq!(result.stdout, "command_done\n", "no spurious empty line");
        assert!(elapsed >= STDOUT_GRACE_TIME, "took {elapsed:?}");
        terminate(pid);
    }

    /// A cancel's drain deadline ends the loop while a descendant outside the process
    /// group still holds stdout: the newline-less line buffered before the cancel is
    /// flushed at that exit too. The cancel waits until the descendant has left the
    /// group and the command has written the line. The deadline is one second after the
    /// cancel: a loop that ends sooner, or a second or more later, fails here.
    /// `cancel_drain_and_final_wait_durations` pins the exact value.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_flushes_trailing_output_at_cancel_drain_deadline() {
        let (result, since_cancel, pid) = run_background_script_canceled_when_ready(
            &format!(
                r#"{DETACHED_SLEEP} & echo $! > "$OPENJD_TEST_BG_PID_FILE"; {WAIT_UNTIL_DETACHED}; printf partial_line; {SIGNAL_READY}; sleep 30"#
            ),
            CancelMethod::Terminate,
        )
        .await;
        let pid = pid.expect("the script records the descendant pid");

        assert_eq!(result.state, ActionState::Canceled);
        assert_eq!(
            result.stdout, "partial_line\n",
            "the buffered line is flushed when the cancel drain deadline ends the loop"
        );
        assert!(
            since_cancel >= Duration::from_secs(1) && since_cancel < Duration::from_secs(2),
            "took {since_cancel:?} after the cancel"
        );
        kill(pid);
    }

    /// An action timeout arms the same drain deadline as a cancel. The timeout kills the
    /// command's process group while a descendant outside the group still holds stdout,
    /// so the loop ends at the drain deadline one second after the timeout, with the
    /// buffered newline-less line flushed. An action that ends sooner, or a second or
    /// more later, fails here; `cancel_drain_and_final_wait_durations` pins the exact
    /// value. The three-second timeout leaves `python3` time to start: a descendant
    /// that had not left the group by then would be killed with it, and the action
    /// would end at EOF, before the lower bound.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_timeout_drain_deadline_ends_loop_after_one_second() {
        let timeout = Duration::from_secs(3);
        let (result, elapsed, pid) = run_background_script(
            &format!(
                r#"{DETACHED_SLEEP} & echo $! > "$OPENJD_TEST_BG_PID_FILE"; {WAIT_UNTIL_DETACHED}; printf partial_line; sleep 30"#
            ),
            Some(timeout),
            None,
        )
        .await;
        let pid = pid.expect("the script records the descendant pid");
        // The timeout kills the command's group, not this descendant's new group.
        kill(pid);

        assert_eq!(result.state, ActionState::Timeout);
        assert_eq!(
            result.stdout, "partial_line\n",
            "the buffered line is flushed when the timeout's drain deadline ends the loop"
        );
        assert!(
            elapsed >= timeout + Duration::from_secs(1)
                && elapsed < timeout + Duration::from_secs(2),
            "took {elapsed:?}"
        );
    }

    /// The same loop exit with nothing buffered: no empty line is emitted.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_cancel_drain_deadline_emits_no_empty_line() {
        let (result, since_cancel, pid) = run_background_script_canceled_when_ready(
            &format!(
                r#"{DETACHED_SLEEP} & echo $! > "$OPENJD_TEST_BG_PID_FILE"; {WAIT_UNTIL_DETACHED}; echo marker; {SIGNAL_READY}; sleep 30"#
            ),
            CancelMethod::Terminate,
        )
        .await;
        let pid = pid.expect("the script records the descendant pid");

        assert_eq!(result.state, ActionState::Canceled);
        assert_eq!(result.stdout, "marker\n", "no spurious empty line");
        assert!(
            since_cancel >= STDOUT_DRAIN_AFTER_KILL,
            "the cancel drain deadline ended the loop, took {since_cancel:?} after the cancel"
        );
        kill(pid);
    }

    /// The descendant closes stdout within the grace period: the newline-less line that
    /// `read_line_capped` had buffered when the command-exit branch won is handed on at
    /// EOF, and the action ends at EOF rather than at the drain deadline.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_flushes_trailing_output_at_eof_after_command_exit() {
        let (result, elapsed, _) =
            run_background_script("sleep 1 & printf command_done", None, None).await;

        assert_eq!(result.state, ActionState::Success);
        assert_eq!(result.stdout, "command_done\n");
        assert!(
            elapsed >= Duration::from_millis(900) && elapsed < STDOUT_GRACE_TIME,
            "took {elapsed:?}"
        );
    }

    /// A timeout that fires during the post-exit drain still terminates the descendant
    /// and reports Timeout.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_timeout_during_drain_kills_descendant() {
        let (result, elapsed, pid) = run_background_script(
            r#"sleep 30 & echo $! > "$OPENJD_TEST_BG_PID_FILE"; echo command_done"#,
            Some(Duration::from_secs(1)),
            None,
        )
        .await;
        let pid = pid.expect("the script records the descendant pid");

        assert_eq!(result.state, ActionState::Timeout);
        assert!(result.stdout.contains("command_done"));
        assert!(elapsed < Duration::from_secs(4), "took {elapsed:?}");
        assert!(!process_is_alive(pid), "timeout kills the process group");
    }

    /// A cancel that arrives during the post-exit drain still terminates the descendant
    /// and reports Canceled.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_cancel_during_drain_kills_descendant() {
        let (result, elapsed, pid) = run_background_script(
            r#"sleep 30 & echo $! > "$OPENJD_TEST_BG_PID_FILE"; echo command_done"#,
            None,
            Some(Duration::from_millis(500)),
        )
        .await;
        let pid = pid.expect("the script records the descendant pid");

        assert_eq!(result.state, ActionState::Canceled);
        assert!(elapsed < Duration::from_secs(4), "took {elapsed:?}");
        assert!(!process_is_alive(pid), "cancel kills the process group");
    }

    /// A notify cancel that arrives during the post-exit drain reports Canceled and the
    /// delayed terminate kills a descendant that ignored the notify signal. The cancel
    /// waits until the descendant ignores SIGTERM.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_notify_cancel_during_drain_kills_descendant_after_delay() {
        let (result, since_cancel, pid) = run_background_script_canceled_when_ready(
            r#"python3 -c 'import os, pathlib, signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); pathlib.Path(os.environ["OPENJD_TEST_BG_READY_FILE"]).touch(); time.sleep(30)' & echo $! > "$OPENJD_TEST_BG_PID_FILE"; echo command_done"#,
            CancelMethod::NotifyThenTerminate {
                terminate_delay: Duration::from_secs(2),
            },
        )
        .await;
        let pid = pid.expect("the script records the descendant pid");

        assert_eq!(result.state, ActionState::Canceled);
        assert!(
            since_cancel < Duration::from_secs(6),
            "took {since_cancel:?} after the cancel"
        );
        // The delayed terminate fires two seconds after the cancel.
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(
            !process_is_alive(pid),
            "the delayed terminate kills the descendant that ignored SIGTERM"
        );
    }

    /// The command closes stdout and keeps running: the timeout still applies while the
    /// runtime waits for it to exit.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_timeout_still_applies_after_stdout_eof() {
        let (result, elapsed, _) = run_background_script(
            "exec >/dev/null 2>&1; sleep 30",
            Some(Duration::from_secs(1)),
            None,
        )
        .await;

        assert_eq!(result.state, ActionState::Timeout);
        assert!(elapsed < Duration::from_secs(4), "took {elapsed:?}");
    }

    /// The command closes stdout and keeps running: a cancel is still acted on at once.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_cancel_still_applies_after_stdout_eof() {
        let (result, elapsed, _) = run_background_script(
            "exec >/dev/null 2>&1; sleep 30",
            None,
            Some(Duration::from_millis(500)),
        )
        .await;

        assert_eq!(result.state, ActionState::Canceled);
        assert!(elapsed < Duration::from_secs(4), "took {elapsed:?}");
    }

    /// The command closes stdout and keeps working, with no timeout or cancel: the action
    /// waits for it and ends with its own exit status. The command works for longer than
    /// `STDOUT_GRACE_TIME`, the bound that applies in the other order, and reports that
    /// it reached its end through `$OPENJD_TEST_BG_PID_FILE`. Unix only, like the other
    /// tests here that run `sh`;
    /// `test_run_subprocess_waits_for_command_that_redirected_its_output` in
    /// `tests/integration/test_session.rs` covers this case on every platform.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_waits_for_command_that_closed_stdout() {
        let work = STDOUT_GRACE_TIME + Duration::from_secs(1);
        let (result, elapsed, finished) = run_background_script(
            &format!(
                r#"exec >/dev/null 2>&1; sleep {}; echo 1 > "$OPENJD_TEST_BG_PID_FILE"; exit 7"#,
                work.as_secs()
            ),
            None,
            None,
        )
        .await;

        assert_eq!(result.state, ActionState::Failed);
        assert_eq!(
            result.exit_code,
            Some(7),
            "the command's own status is reported"
        );
        assert_eq!(finished, Some(1), "the command ran to its end");
        // The action ends when the command exits. The upper bound is below
        // `work + STDOUT_GRACE_TIME`, where an output drain started at that exit would
        // end it.
        assert!(
            elapsed >= work && elapsed < work + STDOUT_GRACE_TIME - Duration::from_secs(1),
            "took {elapsed:?}"
        );
    }

    /// A notify cancel after the command closed stdout: the command exits on its own in
    /// response to the notification and the action reports its exit code. The command
    /// takes four seconds to exit, which is past the cancel's drain deadline
    /// (`STDOUT_DRAIN_AFTER_KILL`) plus `STDOUT_GRACE_TIME_POST_TERMINATE`: the final
    /// wait gives a notified command `STDOUT_GRACE_TIME`.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_notify_cancel_after_stdout_eof_lets_command_exit() {
        let (result, elapsed, _) = run_background_script_with(
            "exec >/dev/null 2>&1; trap 'sleep 4; exit 3' TERM; while :; do sleep 0.1; done",
            None,
            Some(Duration::from_millis(500)),
            CancelMethod::NotifyThenTerminate {
                terminate_delay: Duration::from_secs(20),
            },
        )
        .await;

        assert_eq!(result.state, ActionState::Canceled);
        assert_eq!(
            result.exit_code,
            Some(3),
            "the notified command exits on its own"
        );
        assert!(
            elapsed >= Duration::from_secs(4) && elapsed < Duration::from_secs(8),
            "took {elapsed:?}"
        );
    }

    /// A command that ignores the notify signal is terminated by the final wait, before
    /// its 12-second notify period ends: the cancel's drain deadline ends the loop one
    /// second after the cancel, and the final wait terminates the command five seconds
    /// later. An action that ends more than half a second before those six seconds, or
    /// a second or more after them, fails here;
    /// `cancel_drain_and_final_wait_durations` pins the exact values. The cancel waits
    /// until the command ignores SIGTERM.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_subprocess_final_wait_terminates_command_that_ignores_notify() {
        let (result, since_cancel, _) = run_background_script_canceled_when_ready(
            r#"exec python3 -c 'import os, pathlib, signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); pathlib.Path(os.environ["OPENJD_TEST_BG_READY_FILE"]).touch(); time.sleep(30)'"#,
            CancelMethod::NotifyThenTerminate {
                terminate_delay: Duration::from_secs(12),
            },
        )
        .await;

        assert_eq!(result.state, ActionState::Canceled);
        assert_eq!(
            result.exit_code, None,
            "the command is killed; it does not exit on its own"
        );
        assert!(
            since_cancel >= Duration::from_millis(5500) && since_cancel < Duration::from_secs(7),
            "took {since_cancel:?} after the cancel"
        );
    }

    /// The exact durations that `specs/sessions/subprocess.md` gives for the drain after
    /// a cancel or timeout and for the two arms of the final wait. This checks the
    /// constant and the selector only. The tests that run a command check where they
    /// are used, with a tolerance: the drain after a cancel and after a timeout, and the
    /// final wait after a notify cancel. No test reaches the final wait after a
    /// terminate with a command that is still running.
    #[test]
    fn cancel_drain_and_final_wait_durations() {
        assert_eq!(STDOUT_DRAIN_AFTER_KILL, Duration::from_secs(1));
        assert_eq!(final_wait_grace(true), Duration::from_secs(2));
        assert_eq!(final_wait_grace(false), Duration::from_secs(5));
    }

    #[test]
    fn helper_output_drain_grace_matches_subprocess() {
        assert_eq!(
            crate::helper_runner_common::OUTPUT_DRAIN_AFTER_COMMAND_EXIT,
            STDOUT_GRACE_TIME
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_success() {
        let (r, _) = run_simple(vec!["echo".into(), "hello".into()]);
        assert_eq!(r.state, ActionState::Success);
        assert_eq!(r.exit_code, Some(0));
        assert!(r.stdout.contains("hello"), "stdout: {}", r.stdout);
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_failure_exit_code() {
        let (r, _) = run_simple(vec!["sh".into(), "-c".into(), "exit 42".into()]);
        assert_eq!(r.state, ActionState::Failed);
        assert_eq!(r.exit_code, Some(42));
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_command_not_found() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt.block_on(async {
            let (msg_tx, _) = mpsc::unbounded_channel();
            let mut filter = ActionFilter::new("test", true, false);
            let token = CancellationToken::new();
            let config = SubprocessConfig {
                args: vec!["/nonexistent/binary_xyz".into()],
                env_vars: HashMap::new(),
                working_dir: None,
                timeout: None,
                user: None,
                cancel_method: CancelMethod::Terminate,
                cancel_request_rx: None,
                debug_collect_stdout: false,
            };
            run_subprocess(config, &mut filter, "test", msg_tx, token).await
        });
        assert!(err.is_err());
        let msg = err.unwrap_err().to_string();
        assert!(msg.contains("/nonexistent/binary_xyz"), "error: {msg}");
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_empty_args() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt.block_on(async {
            let (msg_tx, _) = mpsc::unbounded_channel();
            let mut filter = ActionFilter::new("test", true, false);
            let token = CancellationToken::new();
            let config = SubprocessConfig {
                args: vec![],
                env_vars: HashMap::new(),
                working_dir: None,
                timeout: None,
                user: None,
                cancel_method: CancelMethod::Terminate,
                cancel_request_rx: None,
                debug_collect_stdout: false,
            };
            run_subprocess(config, &mut filter, "test", msg_tx, token).await
        });
        assert!(err.is_err());
        assert!(
            err.unwrap_err().to_string().contains("No command"),
            "expected empty args error"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_timeout() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (r, _) = rt.block_on(async {
            let (msg_tx, mut msg_rx) = mpsc::unbounded_channel();
            let mut filter = ActionFilter::new("test", true, false);
            let token = CancellationToken::new();
            let config = SubprocessConfig {
                args: vec!["sleep".into(), "30".into()],
                env_vars: HashMap::new(),
                working_dir: None,
                timeout: Some(Duration::from_millis(500)),
                user: None,
                cancel_method: CancelMethod::Terminate,
                cancel_request_rx: None,
                debug_collect_stdout: false,
            };
            let r = run_subprocess(config, &mut filter, "test", msg_tx, token)
                .await
                .unwrap();
            let mut msgs = Vec::new();
            while let Ok(m) = msg_rx.try_recv() {
                msgs.push(m);
            }
            (r, msgs)
        });
        assert_eq!(r.state, ActionState::Timeout);
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_timeout_drains_stdout() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (r, _) = rt.block_on(async {
            let (msg_tx, mut msg_rx) = mpsc::unbounded_channel();
            let mut filter = ActionFilter::new("test", true, false);
            let token = CancellationToken::new();
            let config = SubprocessConfig {
                args: vec![
                    "sh".into(),
                    "-c".into(),
                    "echo before_timeout; sleep 30".into(),
                ],
                env_vars: HashMap::new(),
                working_dir: None,
                timeout: Some(Duration::from_millis(500)),
                user: None,
                cancel_method: CancelMethod::Terminate,
                cancel_request_rx: None,
                debug_collect_stdout: true,
            };
            let r = run_subprocess(config, &mut filter, "test", msg_tx, token)
                .await
                .unwrap();
            let mut msgs = Vec::new();
            while let Ok(m) = msg_rx.try_recv() {
                msgs.push(m);
            }
            (r, msgs)
        });
        assert_eq!(r.state, ActionState::Timeout);
        assert!(
            r.stdout.contains("before_timeout"),
            "output before timeout should be captured: {:?}",
            r.stdout
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_env_vars() {
        let mut env = HashMap::new();
        env.insert("OPENJD_TEST_VAR".into(), Some("test_value_42".into()));
        let (r, _) = run_with_config(SubprocessConfig {
            args: vec!["sh".into(), "-c".into(), "echo $OPENJD_TEST_VAR".into()],
            env_vars: env,
            working_dir: None,
            timeout: None,
            user: None,
            cancel_method: CancelMethod::Terminate,
            cancel_request_rx: None,
            debug_collect_stdout: true,
        });
        assert_eq!(r.state, ActionState::Success);
        assert!(r.stdout.contains("test_value_42"), "stdout: {}", r.stdout);
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_env_var_unset() {
        // Set a var then unset it — should not appear in child
        std::env::set_var("OPENJD_UNSET_TEST", "should_be_gone");
        let mut env = HashMap::new();
        env.insert("OPENJD_UNSET_TEST".into(), None);
        let (r, _) = run_with_config(SubprocessConfig {
            args: vec![
                "sh".into(),
                "-c".into(),
                "echo VAL=${OPENJD_UNSET_TEST:-UNSET}".into(),
            ],
            env_vars: env,
            working_dir: None,
            timeout: None,
            user: None,
            cancel_method: CancelMethod::Terminate,
            cancel_request_rx: None,
            debug_collect_stdout: true,
        });
        assert_eq!(r.state, ActionState::Success);
        assert!(r.stdout.contains("VAL=UNSET"), "stdout: {}", r.stdout);
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_working_dir() {
        let dir = tempfile::tempdir().unwrap();
        let (r, _) = run_with_config(SubprocessConfig {
            args: vec!["pwd".into()],
            env_vars: HashMap::new(),
            working_dir: Some(dir.path().to_path_buf()),
            timeout: None,
            user: None,
            cancel_method: CancelMethod::Terminate,
            cancel_request_rx: None,
            debug_collect_stdout: true,
        });
        assert_eq!(r.state, ActionState::Success);
        // Resolve symlinks for comparison (macOS /tmp -> /private/tmp)
        let expected = dir.path().canonicalize().unwrap();
        let actual = PathBuf::from(r.stdout.trim()).canonicalize().unwrap();
        assert_eq!(actual, expected);
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_openjd_progress() {
        let (r, msgs) = run_simple(vec![
            "sh".into(),
            "-c".into(),
            "echo 'openjd_progress: 0.75'".into(),
        ]);
        assert_eq!(r.state, ActionState::Success);
        assert!(
            msgs.iter().any(
                |m| matches!(m, ActionMessage::Progress(v) if (*v - 0.75).abs() < f64::EPSILON)
            ),
            "Expected Progress(0.75), got: {msgs:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_openjd_status() {
        let (r, msgs) = run_simple(vec![
            "sh".into(),
            "-c".into(),
            "echo 'openjd_status: rendering'".into(),
        ]);
        assert_eq!(r.state, ActionState::Success);
        assert!(
            msgs.iter()
                .any(|m| matches!(m, ActionMessage::Status(s) if s == "rendering")),
            "Expected Status(rendering), got: {msgs:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_openjd_fail_sets_failed() {
        let (r, msgs) = run_simple(vec![
            "sh".into(),
            "-c".into(),
            "echo 'openjd_fail: something broke'".into(),
        ]);
        assert_eq!(
            r.state,
            ActionState::Failed,
            "openjd_fail should cause Failed state even with exit 0"
        );
        assert!(
            msgs.iter()
                .any(|m| matches!(m, ActionMessage::Fail(s) if s == "something broke")),
            "Expected Fail message, got: {msgs:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_openjd_env() {
        let (r, msgs) = run_simple(vec![
            "sh".into(),
            "-c".into(),
            "echo 'openjd_env: FOO=bar'".into(),
        ]);
        assert_eq!(r.state, ActionState::Success);
        assert!(msgs.iter().any(|m| matches!(m, ActionMessage::SetEnv { name, value } if name == "FOO" && value == "bar")),
            "Expected SetEnv, got: {msgs:?}");
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_stderr_merged() {
        // stderr should be merged into stdout
        let (r, _) = run_simple(vec![
            "sh".into(),
            "-c".into(),
            "echo stdout_line; echo stderr_line >&2".into(),
        ]);
        assert_eq!(r.state, ActionState::Success);
        assert!(r.stdout.contains("stdout_line"), "stdout: {}", r.stdout);
        assert!(
            r.stdout.contains("stderr_line"),
            "stderr should be merged into stdout: {}",
            r.stdout
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_multiline_output() {
        let (r, _) = run_simple(vec![
            "sh".into(),
            "-c".into(),
            "echo line1; echo line2; echo line3".into(),
        ]);
        assert_eq!(r.state, ActionState::Success);
        assert!(r.stdout.contains("line1\n"), "stdout: {:?}", r.stdout);
        assert!(r.stdout.contains("line2\n"), "stdout: {:?}", r.stdout);
        assert!(r.stdout.contains("line3\n"), "stdout: {:?}", r.stdout);
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_debug_collect_stdout_false_by_default() {
        let (r, _) = run_simple(vec!["echo".into(), "hello".into()]);
        // run_simple sets debug_collect_stdout: true, so stdout is captured
        assert!(r.stdout.contains("hello"));

        // With debug_collect_stdout: false (default), stdout should be empty
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let r = rt.block_on(async {
            let (msg_tx, _) = mpsc::unbounded_channel();
            let mut filter = ActionFilter::new("test", true, false);
            let token = CancellationToken::new();
            let config = SubprocessConfig {
                args: vec!["echo".into(), "hello".into()],
                env_vars: HashMap::new(),
                working_dir: None,
                timeout: None,
                user: None,
                cancel_method: CancelMethod::Terminate,
                cancel_request_rx: None,
                debug_collect_stdout: false,
            };
            run_subprocess(config, &mut filter, "test", msg_tx, token)
                .await
                .unwrap()
        });
        assert_eq!(r.state, ActionState::Success);
        assert!(
            r.stdout.is_empty(),
            "stdout should be empty when debug_collect_stdout is false: {:?}",
            r.stdout
        );
    }

    #[test]
    fn test_truncate_line_multibyte_boundary() {
        // '€' is 3 bytes in UTF-8. LOG_LINE_MAX_LENGTH (65536) % 3 == 1,
        // so the byte boundary falls inside a multi-byte character.
        let s = "€".repeat(LOG_LINE_MAX_LENGTH); // 3 * LOG_LINE_MAX_LENGTH bytes
        let truncated = truncate_line(&s);
        assert!(truncated.len() <= LOG_LINE_MAX_LENGTH);
        // Must be valid UTF-8 (the fact that we can call .chars() without panic proves it)
        assert!(truncated.chars().count() > 0);
    }

    /// `line`'s kept bytes, leaving it empty for the next line.
    fn take_bytes(line: &mut BoundedLine) -> Vec<u8> {
        let bytes = kept_bytes(line).to_vec();
        line.clear();
        bytes
    }

    /// An `AsyncRead` that yields `len` bytes of `a` with no newline, in
    /// reads of at most `chunk` bytes, then `tail`.
    struct NewlineFreeRun {
        left: usize,
        chunk: usize,
        tail: &'static [u8],
    }

    impl tokio::io::AsyncRead for NewlineFreeRun {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            if self.left > 0 {
                let n = self.left.min(self.chunk).min(buf.remaining());
                buf.put_slice(&vec![b'a'; n]);
                self.left -= n;
            } else {
                let n = self.tail.len().min(buf.remaining());
                buf.put_slice(&self.tail[..n]);
                self.tail = &self.tail[n..];
            }
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// The line is cut at `LOG_LINE_MAX_LENGTH` while it is read: after
    /// 64 MiB with no newline, the line holds 64 KiB and has allocated no
    /// more than twice that. The next line is read whole.
    #[tokio::test]
    async fn read_line_capped_caps_the_line_while_reading() {
        let mut reader = BufReader::new(NewlineFreeRun {
            left: 64 * 1024 * 1024,
            chunk: 1024,
            tail: b"\nEND\n",
        });
        let mut line = BoundedLine::default();
        assert!(read_line_capped(&mut reader, &mut line).await.unwrap());
        assert_eq!(line.bytes().len(), LOG_LINE_MAX_LENGTH);
        assert!(
            line.capacity() <= 2 * LOG_LINE_MAX_LENGTH,
            "capacity {}",
            line.capacity()
        );
        assert_eq!(take_bytes(&mut line), vec![b'a'; LOG_LINE_MAX_LENGTH]);
        assert!(read_line_capped(&mut reader, &mut line).await.unwrap());
        assert_eq!(take_bytes(&mut line), b"END");
        assert!(!read_line_capped(&mut reader, &mut line).await.unwrap());
    }

    /// `take_text` decodes the kept bytes and empties the line without
    /// freeing its buffer, so the next line reuses the allocation.
    #[tokio::test]
    async fn take_text_reuses_the_line_buffer() {
        let mut input = vec![b'a'; LOG_LINE_MAX_LENGTH + 5];
        input.extend_from_slice(b"\nb\xff\r\n");
        let mut reader = BufReader::new(&input[..]);
        let mut line = BoundedLine::default();
        assert!(read_line_capped(&mut reader, &mut line).await.unwrap());
        assert_eq!(take_text(&mut line), "a".repeat(LOG_LINE_MAX_LENGTH));
        assert!(!line.is_started());
        assert!(line.capacity() >= LOG_LINE_MAX_LENGTH);
        assert!(read_line_capped(&mut reader, &mut line).await.unwrap());
        assert_eq!(take_text(&mut line), "b\\xff");
        assert!(line.capacity() >= LOG_LINE_MAX_LENGTH);
    }

    /// `take_text` cuts the decoded text to the limit again: escaping
    /// lengthens each undecodable byte to four characters, so 64 KiB of
    /// `\xff` bytes decodes to 256 KiB of text.
    #[tokio::test]
    async fn take_text_cuts_an_escaped_line_to_the_limit() {
        let mut input = vec![0xff; LOG_LINE_MAX_LENGTH + 10];
        input.push(b'\n');
        let mut reader = BufReader::new(&input[..]);
        let mut line = BoundedLine::default();
        assert!(read_line_capped(&mut reader, &mut line).await.unwrap());
        assert_eq!(
            take_text(&mut line),
            "\\xff".repeat(LOG_LINE_MAX_LENGTH / 4)
        );
    }

    /// A last line with no newline is returned at EOF, cut to the limit if
    /// it is longer; EOF with nothing read returns `false`.
    #[tokio::test]
    async fn read_line_capped_returns_a_final_line_without_a_newline() {
        for len in [3, LOG_LINE_MAX_LENGTH + 10] {
            let mut reader = BufReader::new(NewlineFreeRun {
                left: len,
                chunk: 4096,
                tail: b"",
            });
            let mut line = BoundedLine::default();
            assert!(read_line_capped(&mut reader, &mut line).await.unwrap());
            assert_eq!(
                take_bytes(&mut line).len(),
                len.min(LOG_LINE_MAX_LENGTH),
                "len {len}"
            );
            assert!(!read_line_capped(&mut reader, &mut line).await.unwrap());
        }
        let mut empty = BufReader::new(&b""[..]);
        assert!(!read_line_capped(&mut empty, &mut BoundedLine::default())
            .await
            .unwrap());
    }

    /// A call dropped while it waits for more output loses nothing: the
    /// next call continues the same line, as `select!` relies on.
    #[tokio::test]
    async fn read_line_capped_is_cancel_safe() {
        use tokio::io::AsyncWriteExt;
        let (mut writer, read_half) = tokio::io::duplex(64);
        let mut reader = BufReader::new(read_half);
        let mut line = BoundedLine::default();
        writer.write_all(b"first ").await.unwrap();
        let waited = tokio::time::timeout(
            Duration::from_millis(50),
            read_line_capped(&mut reader, &mut line),
        )
        .await;
        assert!(waited.is_err(), "no newline yet, so the read waits");
        writer.write_all(b"half\nsecond\n").await.unwrap();
        assert!(read_line_capped(&mut reader, &mut line).await.unwrap());
        assert_eq!(take_bytes(&mut line), b"first half");
        assert!(read_line_capped(&mut reader, &mut line).await.unwrap());
        assert_eq!(take_bytes(&mut line), b"second");
    }

    /// A cut that splits a UTF-8 character drops the part kept, so the line
    /// decodes as `truncate_line` cuts the whole line; other bytes that are
    /// not valid UTF-8 stay, to be escaped.
    #[test]
    fn utf8_complete_prefix_len_drops_only_a_split_character() {
        assert_eq!(utf8_complete_prefix_len(b"ab"), 2);
        assert_eq!(utf8_complete_prefix_len(b""), 0);
        // "€" is E2 82 AC.
        assert_eq!(utf8_complete_prefix_len(b"a\xe2"), 1);
        assert_eq!(utf8_complete_prefix_len(b"a\xe2\x82"), 1);
        assert_eq!(utf8_complete_prefix_len(b"a\xe2\x82\xac"), 4);
        // "😀" is F0 9F 98 80.
        assert_eq!(utf8_complete_prefix_len(b"a\xf0\x9f\x98"), 1);
        assert_eq!(utf8_complete_prefix_len(b"a\xc3"), 1);
        assert_eq!(utf8_complete_prefix_len(b"a\xc3\xa9"), 3);
        // The edges of each lead-byte range.
        assert_eq!(utf8_complete_prefix_len(b"a\xc2"), 1);
        assert_eq!(utf8_complete_prefix_len(b"a\xdf"), 1);
        assert_eq!(utf8_complete_prefix_len(b"a\xe0"), 1);
        assert_eq!(utf8_complete_prefix_len(b"a\xef\xbf"), 1);
        assert_eq!(utf8_complete_prefix_len(b"a\xf4\x8f\xbf"), 1);
        // An overlong E0 80 and a surrogate ED A0 can never be valid, but the
        // test is on the kept bytes alone, so they are dropped too.
        assert_eq!(utf8_complete_prefix_len(b"a\xe0\x80"), 1);
        assert_eq!(utf8_complete_prefix_len(b"a\xed\xa0"), 1);
        // Not the start of a character: kept for decode_backslashreplace.
        assert_eq!(utf8_complete_prefix_len(b"a\x97"), 2);
        assert_eq!(utf8_complete_prefix_len(b"a\xff"), 2);
        assert_eq!(utf8_complete_prefix_len(b"a\xc0"), 2);
        assert_eq!(utf8_complete_prefix_len(b"a\xc1"), 2);
        assert_eq!(utf8_complete_prefix_len(b"a\xf5"), 2);
        assert_eq!(utf8_complete_prefix_len(b"a\xf7\x80"), 3);
        assert_eq!(utf8_complete_prefix_len(b"\x82\x82\x82\x82"), 4);
    }

    /// A line of multi-byte characters longer than the limit gives the same
    /// text as `truncate_line` of the whole line, with no escape for a
    /// character the byte cut split.
    #[tokio::test]
    async fn a_cut_line_of_multibyte_characters_matches_truncate_line() {
        let whole = "€".repeat(LOG_LINE_MAX_LENGTH);
        let mut input = whole.clone().into_bytes();
        input.push(b'\n');
        let mut reader = BufReader::new(&input[..]);
        let mut line = BoundedLine::default();
        assert!(read_line_capped(&mut reader, &mut line).await.unwrap());
        let kept = take_bytes(&mut line);
        let decoded = decode_backslashreplace(&kept);
        assert_eq!(truncate_line(&decoded), truncate_line(&whole));
    }

    /// What `read_line_capped` and `kept_bytes` give for `input`, read in reads of
    /// at most `chunk` bytes.
    fn capped_lines(input: &[u8], chunk: usize) -> Vec<Vec<u8>> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut reader = BufReader::with_capacity(chunk, input);
            let mut line = BoundedLine::default();
            let mut lines = Vec::new();
            while read_line_capped(&mut reader, &mut line).await.unwrap() {
                lines.push(take_bytes(&mut line));
            }
            lines
        })
    }

    /// A line that is not cut keeps an incomplete UTF-8 sequence at its end
    /// (for `decode_backslashreplace` to escape) and loses a trailing `\r`;
    /// a cut line keeps a `\r` at the cut.
    #[test]
    fn kept_bytes_drop_a_split_character_and_keep_a_cr_only_at_a_cut() {
        assert_eq!(
            capped_lines(b"abc\xe2\nde\r\nf\r", 4096),
            [b"abc\xe2".to_vec(), b"de".to_vec(), b"f".to_vec()]
        );
        let mut cr_at_cut = vec![b'a'; LOG_LINE_MAX_LENGTH - 1];
        cr_at_cut.extend_from_slice(b"\rbbbb\n");
        let mut kept = vec![b'a'; LOG_LINE_MAX_LENGTH - 1];
        kept.push(b'\r');
        assert_eq!(capped_lines(&cr_at_cut, 4096), [kept]);
        let mut crlf_at_limit = vec![b'a'; LOG_LINE_MAX_LENGTH - 1];
        crlf_at_limit.extend_from_slice(b"\r\n");
        assert_eq!(
            capped_lines(&crlf_at_limit, 4096),
            [vec![b'a'; LOG_LINE_MAX_LENGTH - 1]]
        );
    }

    /// The same-user reader and the helper's `LineFramer` keep each line in a
    /// `BoundedLine`, so they keep the same bytes of it. They differ only in
    /// what they do with them: `kept_bytes` strips a Windows `\r` from a line
    /// that was not cut and drops a UTF-8 character the cut split, and the
    /// framer does neither.
    #[test]
    fn session_lines_differ_from_the_helper_framer_only_in_cr_and_split_character() {
        let max = LOG_LINE_MAX_LENGTH;
        let framed_in_chunks_of = |input: &[u8], chunk: usize| {
            let mut framer = crate::helper_framer::LineFramer::new();
            let mut lines = Vec::new();
            for chunk in input.chunks(chunk) {
                framer.push(chunk, &mut |l| lines.push(l));
            }
            framer.finish(&mut |l| lines.push(l));
            lines
        };
        let session_in_reads_of = |input: &[u8], read: usize| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            rt.block_on(async {
                let mut reader = BufReader::with_capacity(read, input);
                let mut line = BoundedLine::default();
                let mut lines = Vec::new();
                while read_line_capped(&mut reader, &mut line).await.unwrap() {
                    lines.push(take_text(&mut line));
                }
                lines
            })
        };
        let session = |input: &[u8]| session_in_reads_of(input, 8192);
        let framed = |input: &[u8]| framed_in_chunks_of(input, 8192);

        let mut long = vec![b'x'; 3 * max];
        long.extend_from_slice(b"\nEND");
        let same = "x".repeat(max);
        for size in [1, 7, 4096, 100_000] {
            assert_eq!(session_in_reads_of(&long, size), [same.as_str(), "END"]);
            assert_eq!(framed_in_chunks_of(&long, size), [same.as_str(), "END"]);
        }

        assert_eq!(session(b"a\r\nb\r"), ["a", "b"]);
        assert_eq!(framed(b"a\r\nb\r"), ["a\r", "b\r"]);

        let mut split = vec![b'x'; max - 1];
        split.extend_from_slice("€\n".as_bytes());
        assert_eq!(session(&split), ["x".repeat(max - 1)]);
        // The framer escapes the split character's lead byte as `\xe2` and
        // then cuts the text to the limit, which keeps only the backslash.
        assert_eq!(framed(&split), [format!("{}\\", "x".repeat(max - 1))]);
    }

    /// A timeout partway through a line still hands on what was read of it:
    /// the line is kept outside the read's future, so the read's next call
    /// returns it at EOF. Unix only, as the rest of this tier.
    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_timeout_keeps_a_partial_line() {
        let (r, _) = run_with_config(SubprocessConfig {
            args: vec!["sh".into(), "-c".into(), "printf partial; sleep 5".into()],
            env_vars: HashMap::new(),
            working_dir: None,
            timeout: Some(Duration::from_millis(500)),
            user: None,
            cancel_method: CancelMethod::Terminate,
            cancel_request_rx: None,
            debug_collect_stdout: true,
        });
        assert_eq!(r.state, ActionState::Timeout);
        assert_eq!(r.stdout, "partial\n");
    }

    /// Through `run_subprocess`, a newline-free run of 1 MiB is one output
    /// line of exactly the 64 KiB prefix, and the line after it streams.
    /// Unix only, as the rest of this tier (`run_simple` runs `sh`); the
    /// read loop it covers has no platform branch.
    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_long_line_is_one_capped_line() {
        let (r, _) = run_simple(vec![
            "sh".into(),
            "-c".into(),
            "head -c 1048576 /dev/zero | tr '\\0' 'a'; printf '\\nEND\\n'".into(),
        ]);
        assert_eq!(r.state, ActionState::Success);
        let lines: Vec<&str> = r.stdout.lines().collect();
        assert_eq!(
            lines.len(),
            2,
            "lines: {:?}",
            lines.iter().map(|l| l.len()).collect::<Vec<_>>()
        );
        assert_eq!(lines[0], "a".repeat(LOG_LINE_MAX_LENGTH));
        assert_eq!(lines[1], "END");
    }

    /// Through `run_subprocess`, a line whose `\r` falls exactly at the
    /// 64 KiB cut keeps the `\r`: it is not the line's end, so only the
    /// line's newline and the bytes after the cut are dropped. Unix only, as
    /// the rest of this tier.
    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_keeps_a_cr_at_the_cut() {
        let (r, _) = run_simple(vec![
            "sh".into(),
            "-c".into(),
            "head -c 65535 /dev/zero | tr '\\0' 'a'; printf '\\rbbb\\nEND\\n'".into(),
        ]);
        assert_eq!(r.state, ActionState::Success);
        let mut first = "a".repeat(LOG_LINE_MAX_LENGTH - 1);
        first.push('\r');
        assert_eq!(r.stdout, format!("{first}\nEND\n"));
    }

    #[test]
    fn test_truncate_line_short_line_unchanged() {
        let s = "hello";
        assert_eq!(truncate_line(s), "hello");
    }

    /// Conformance table for [`decode_backslashreplace`].
    ///
    /// Every expected value was generated by CPython's
    /// `bytes.decode("utf-8", errors="backslashreplace")`, which is what
    /// `openjd-sessions-for-python` uses. These pin byte-for-byte parity with
    /// the Python implementation, including how many escapes a multi-byte
    /// invalid sequence produces (CPython escapes each byte individually).
    #[test]
    fn test_decode_backslashreplace_matches_cpython() {
        let cases: &[(&[u8], &str)] = &[
            // The customer's byte: 0x97 is the cp1252 em dash (Unreal Engine on Windows).
            (
                &[0x62, 0x61, 0x64, 0x20, 0x97, 0x20, 0x62, 0x79, 0x74, 0x65],
                r"bad \x97 byte",
            ),
            // 0xff is never valid anywhere in UTF-8.
            (
                &[0x62, 0x61, 0x64, 0x20, 0xff, 0x20, 0x62, 0x79, 0x74, 0x65],
                r"bad \xff byte",
            ),
            // Consecutive invalid bytes are escaped separately.
            (
                &[
                    0x62, 0x61, 0x64, 0x20, 0xc7, 0xff, 0x20, 0x62, 0x79, 0x74, 0x65, 0x73,
                ],
                r"bad \xc7\xff bytes",
            ),
            // A cp1252 text run ("Çé"), invalid as UTF-8.
            (
                &[
                    0x62, 0x61, 0x64, 0x20, 0xc7, 0xe9, 0x20, 0x74, 0x65, 0x78, 0x74,
                ],
                r"bad \xc7\xe9 text",
            ),
            // Truncated 3-byte sequence followed by valid ASCII.
            (
                &[
                    0x74, 0x72, 0x75, 0x6e, 0x63, 0x61, 0x74, 0x65, 0x64, 0x20, 0xe4, 0xbd, 0x20,
                    0x74, 0x68, 0x65, 0x6e, 0x20, 0x6f, 0x6b,
                ],
                r"truncated \xe4\xbd then ok",
            ),
            // Truncated sequence at end of input: `Utf8Error::error_len()` is
            // `None` here, so this pins the unterminated-sequence path.
            (
                &[0x74, 0x61, 0x69, 0x6c, 0x20, 0xe4, 0xbd],
                r"tail \xe4\xbd",
            ),
            // A lone continuation byte with no lead byte.
            (
                &[0x80, 0x20, 0x6c, 0x65, 0x61, 0x64, 0x69, 0x6e, 0x67],
                r"\x80 leading",
            ),
            // Valid 2- and 3-byte sequences pass through unmodified.
            (
                &[
                    0x68, 0xc3, 0xa9, 0x6c, 0x6c, 0x6f, 0x20, 0x77, 0xc3, 0xb6, 0x72, 0x6c, 0x64,
                    0x20, 0xc3, 0x87, 0x20, 0xe6, 0x98, 0x9f, 0xe6, 0x9c, 0x9f, 0xe4, 0xba, 0x94,
                ],
                "h\u{e9}llo w\u{f6}rld \u{c7} \u{661f}\u{671f}\u{4e94}",
            ),
            // Valid 4-byte sequence (emoji) passes through unmodified.
            (
                &[
                    0x6f, 0x6b, 0x20, 0xf0, 0x9f, 0x98, 0x80, 0x20, 0x64, 0x6f, 0x6e, 0x65,
                ],
                "ok \u{1f600} done",
            ),
            // A UTF-8-encoded surrogate half: all three bytes are escaped.
            (
                &[0x73, 0x20, 0xed, 0xa0, 0x80, 0x20, 0x65],
                r"s \xed\xa0\x80 e",
            ),
            // An overlong encoding of '/': both bytes are escaped.
            (&[0x6f, 0x20, 0xc0, 0xaf, 0x20, 0x65], r"o \xc0\xaf e"),
            // A lead byte beyond the Unicode maximum: all four bytes are escaped.
            (
                &[0x72, 0x20, 0xf5, 0x80, 0x80, 0x80, 0x20, 0x65],
                r"r \xf5\x80\x80\x80 e",
            ),
            (&[], ""),
            (
                &[
                    0x70, 0x6c, 0x61, 0x69, 0x6e, 0x20, 0x61, 0x73, 0x63, 0x69, 0x69,
                ],
                "plain ascii",
            ),
            // Invalid bytes at both edges of the input.
            (&[0xff, 0x6d, 0x69, 0x64, 0xfe], r"\xffmid\xfe"),
            // A backslash already in the output is not doubled: only
            // undecodable bytes are escaped.
            (
                &[
                    0x43, 0x3a, 0x5c, 0x70, 0x61, 0x74, 0x68, 0x5c, 0x78, 0x34, 0x31, 0x20, 0x97,
                ],
                r"C:\path\x41 \x97",
            ),
            // NUL and tab are valid UTF-8 and pass through unescaped.
            (&[0x61, 0x00, 0x62, 0x09, 0x63], "a\0b\tc"),
        ];

        for (input, expected) in cases {
            assert_eq!(
                decode_backslashreplace(input),
                *expected,
                "input bytes: {input:02x?}"
            );
        }
    }

    #[test]
    fn test_decode_backslashreplace_borrows_valid_input() {
        // Fully valid input must not allocate: the common case is a hot path
        // running once per line of subprocess output.
        assert!(matches!(
            decode_backslashreplace("valid \u{661f} text".as_bytes()),
            Cow::Borrowed(_)
        ));
        assert!(matches!(
            decode_backslashreplace(&[0x62, 0x61, 0x64, 0x20, 0x97]),
            Cow::Owned(_)
        ));
    }

    #[test]
    fn test_decode_backslashreplace_escapes_use_lowercase_hex() {
        // CPython emits lowercase hex; an uppercase escape would be a visible
        // divergence in the logs.
        assert_eq!(decode_backslashreplace(&[0xab, 0xcd]), r"\xab\xcd");
    }

    /// Pin the helper's copy of `decode_backslashreplace` byte-for-byte to this
    /// one so they cannot drift, and pin the helper's copy of the response line
    /// cap to `cross_user_helper`'s. (The line cap itself is one constant,
    /// `bounded_line::MAX_LINE_BYTES`.) Runs on every platform, because
    /// `crate::helper_framer` is included under `#[cfg(test)]` everywhere.
    #[test]
    fn helper_framer_decode_matches_subprocess_decode() {
        assert_eq!(
            crate::helper_framer::MAX_RESPONSE_LINE_LENGTH,
            crate::cross_user_helper::MAX_RESPONSE_LINE_LENGTH
        );
        // Compare both decoders byte-for-byte across exhaustive inputs.
        let mut cases: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"plain".to_vec(),
            b"a\x97b".to_vec(),
            b"\xE2\x82".to_vec(),
            b"\xE2\x82\xAC".to_vec(),
            b"\xFF\xFE\x00".to_vec(),
        ];
        // Every single byte 0x00..=0xFF on its own.
        for b in 0u8..=255 {
            cases.push(vec![b]);
        }
        // Valid and truncated 2-, 3-, and 4-byte UTF-8 sequences.
        cases.extend([
            b"\xC3\xA9".to_vec(),         // valid 2-byte: é
            b"\xC3".to_vec(),             // truncated 2-byte (1 of 2)
            b"\xE2\x82\xAC".to_vec(),     // valid 3-byte: €
            b"\xE2\x82".to_vec(),         // truncated 3-byte (2 of 3)
            b"\xE2".to_vec(),             // truncated 3-byte (1 of 3)
            b"\xF0\x9F\x98\x80".to_vec(), // valid 4-byte: 😀
            b"\xF0\x9F\x98".to_vec(),     // truncated 4-byte (3 of 4)
            b"\xF0\x9F".to_vec(),         // truncated 4-byte (2 of 4)
            b"\xF0".to_vec(),             // truncated 4-byte (1 of 4)
        ]);
        // Mixed buffer: ASCII, multibyte, invalid bytes, and a truncated tail.
        cases.push(b"ok \xE2\x82\xAC then \x97\xFF raw \xF0\x9F\x98\x80 end \xE4\xBD".to_vec());

        for c in &cases {
            assert_eq!(
                crate::helper_framer::decode_backslashreplace(c),
                decode_backslashreplace(c).as_ref(),
                "mismatch for bytes: {c:02x?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_invalid_utf8_continues() {
        // printf outputs raw bytes: valid line, then 0xFF (invalid UTF-8), then another valid line.
        // All lines including those after invalid bytes must be captured.
        let (r, _) = run_simple(vec![
            "sh".into(),
            "-c".into(),
            r#"echo before; printf '\xff\n'; echo after"#.into(),
        ]);
        assert_eq!(r.state, ActionState::Success);
        assert!(
            r.stdout.contains("before"),
            "line before invalid UTF-8 should be captured: {:?}",
            r.stdout
        );
        assert!(
            r.stdout.contains("after"),
            "line after invalid UTF-8 should be captured: {:?}",
            r.stdout
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_invalid_utf8_is_escaped() {
        // Undecodable bytes in subprocess output must be escaped as `\xNN`,
        // preserving the original byte values in the session log rather than
        // collapsing them to U+FFFD. 0x97 is the cp1252 em dash, the byte a
        // customer's Unreal Engine renderer emitted on Windows.
        let (r, _) = run_simple(vec![
            "sh".into(),
            "-c".into(),
            r#"printf 'bad \x97 byte!\n'"#.into(),
        ]);
        assert_eq!(r.state, ActionState::Success);
        assert!(
            r.stdout.contains(r"bad \x97 byte!"),
            "undecodable byte should be escaped as \\x97, preserving its value: {:?}",
            r.stdout
        );
        assert!(
            !r.stdout.contains('\u{fffd}'),
            "the replacement character must not appear; the byte value must be preserved: {:?}",
            r.stdout
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_valid_utf8_not_escaped() {
        // Valid multi-byte UTF-8 must pass through unmodified. Negative control
        // against over-escaping.
        let (r, _) = run_simple(vec![
            "sh".into(),
            "-c".into(),
            "printf 'h\u{e9}llo w\u{f6}rld \u{661f}\u{671f}\u{4e94}\\n'".into(),
        ]);
        assert_eq!(r.state, ActionState::Success);
        assert!(
            r.stdout
                .contains("h\u{e9}llo w\u{f6}rld \u{661f}\u{671f}\u{4e94}"),
            "valid UTF-8 should pass through unmodified: {:?}",
            r.stdout
        );
        assert!(
            !r.stdout.contains(r"\x"),
            "valid UTF-8 must not be escaped: {:?}",
            r.stdout
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_run_subprocess_progress_error_in_stdout() {
        let (r, _) = run_simple(vec![
            "sh".into(),
            "-c".into(),
            "echo 'openjd_progress: 200.0'".into(),
        ]);
        assert!(
            r.stdout.contains("ERROR"),
            "out-of-range progress error should appear in stdout: {:?}",
            r.stdout
        );
    }

    /// When a process exits with non-zero and the cancel token has been
    /// cancelled, the result should be `Canceled` not `Failed`.
    ///
    /// This covers the pyo3 binding's cancel path where the cross-user helper
    /// kills the process (non-zero exit) while the token is cancelled, but the
    /// select loop's cancel branch may not have fired (so `cancel_requested`
    /// could be false). The `is_cancelled()` check in state determination
    /// ensures the correct result regardless of select ordering.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_cancel_token_set_but_process_killed_externally() {
        use tokio_util::sync::CancellationToken;

        let token = CancellationToken::new();
        let (msg_tx, _msg_rx) = tokio::sync::mpsc::unbounded_channel();

        // Process that exits immediately with non-zero
        let config = SubprocessConfig {
            args: vec!["sh".into(), "-c".into(), "exit 42".into()],
            env_vars: HashMap::new(),
            working_dir: None,
            timeout: None,
            user: None,
            cancel_method: CancelMethod::Terminate,
            cancel_request_rx: None,
            debug_collect_stdout: false,
        };

        // Cancel from OS thread — simulates the pyo3 binding's cancel path
        let token_clone = token.clone();
        std::thread::spawn(move || {
            token_clone.cancel();
        });

        // Small yield to let the OS thread run
        tokio::time::sleep(Duration::from_millis(1)).await;

        let mut filter = crate::action_filter::ActionFilter::new("test", true, false);
        let result = run_subprocess(config, &mut filter, "test", msg_tx, token)
            .await
            .unwrap();

        // The token is cancelled and the process exited non-zero.
        // The result must be Canceled, not Failed.
        assert_eq!(
            result.state,
            ActionState::Canceled,
            "Non-zero exit with cancelled token should be Canceled, not {:?}",
            result.state
        );
    }
}
