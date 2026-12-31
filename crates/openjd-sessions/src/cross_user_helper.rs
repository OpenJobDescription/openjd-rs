// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Persistent cross-user helper process for subprocess execution.
//!
//! On POSIX, the helper is launched via `sudo -u <user> -i <helper_path>`.
//! On Windows, the helper is launched via `CreateProcessAsUserW` / `CreateProcessWithLogonW`.
//!
//! In both cases the helper communicates over newline-delimited JSON on stdin/stdout,
//! avoiding per-action login costs and enabling reliable cancellation from the
//! target user's context.

use std::io::Read;
use std::path::Path;

use crate::action::{ActionMessage, ActionState};
use crate::error::SessionError;
use crate::helper_request_line::MAX_REQUEST_LINE_LENGTH;
use crate::logging::LogContent;

/// Maximum bytes for a single JSON response line from the helper's stdout.
/// Matches the helper's own `framer::MAX_RESPONSE_LINE_LENGTH` (128 KiB),
/// which keeps every response it sends under this.
pub(crate) const MAX_RESPONSE_LINE_LENGTH: usize = 128 * 1024;
use crate::session_log;
use crate::session_user::SessionUser;

/// Length of the shared auth token in characters.
///
/// Matches the helper's `AUTH_TOKEN_LEN` constant. The helper rejects
/// `--auth-token` values of any other length.
pub(crate) const AUTH_TOKEN_LEN: usize = 22;

/// 64-character URL-safe alphabet used to render the auth token.
///
/// Chosen so that `byte & 0x3F` is a uniform index with no rejection
/// sampling. The character set avoids `+` / `/` / `=` / whitespace so the
/// token is safe in argv, JSON, filenames, and log lines without quoting.
const AUTH_TOKEN_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Generate a fresh per-helper auth token: [`AUTH_TOKEN_LEN`] ASCII characters
/// drawn from [`AUTH_TOKEN_ALPHABET`]. Uses the OS CSPRNG via `getrandom::fill`.
///
/// Each character contributes 6 bits of entropy (64-char alphabet), so
/// 22 characters ≥ 128 bits of entropy.
pub(crate) fn generate_auth_token() -> Result<String, SessionError> {
    let mut raw = [0u8; AUTH_TOKEN_LEN];
    getrandom::fill(&mut raw).map_err(|e| {
        SessionError::HelperCommunication(format!("Failed to generate auth token: {e}"))
    })?;
    let mut out = String::with_capacity(AUTH_TOKEN_LEN);
    for b in raw {
        out.push(AUTH_TOKEN_ALPHABET[(b & 0x3F) as usize] as char);
    }
    Ok(out)
}

/// Return `cmd` extended with `"token": <auth_token>`.
///
/// `cmd` must be a JSON object, since every helper command is an object.
/// If the caller's map already contains a `"token"` entry, it is overwritten
/// — `augment_with_token` is the sole owner of that field in outgoing
/// commands.
fn augment_with_token(
    cmd: &serde_json::Value,
    auth_token: &str,
) -> Result<serde_json::Value, SessionError> {
    let serde_json::Value::Object(map) = cmd else {
        return Err(SessionError::HelperCommunication(format!(
            "helper command must be a JSON object, got: {cmd}"
        )));
    };
    let mut with_token = map.clone();
    with_token.insert(
        "token".to_string(),
        serde_json::Value::String(auth_token.to_string()),
    );
    Ok(serde_json::Value::Object(with_token))
}

/// The line [`CrossUserHelper::send_command`] (and its Windows twin) writes
/// for `cmd`: `cmd` with the auth token added, as JSON, and a newline.
///
/// Fails if the line is over [`MAX_REQUEST_LINE_LENGTH`], the limit the
/// helper reads a request line with, so the helper never sees a request it
/// would reject for its size. For a Run (an object with `"command"`), the
/// error is a [`SessionError::SubprocessStart`] that gives the size of the
/// command and its arguments and the size of its environment, the parts of
/// a Run that can be large (the rest is its `cwd`, the token and the field
/// names); for any other command it is a
/// [`SessionError::HelperCommunication`].
fn encode_request_line(cmd: &serde_json::Value, auth_token: &str) -> Result<Vec<u8>, SessionError> {
    let payload = augment_with_token(cmd, auth_token)?;
    let mut line = serde_json::to_vec(&payload).map_err(|e| {
        SessionError::HelperCommunication(format!("Failed to encode helper command: {e}"))
    })?;
    line.push(b'\n');
    if line.len() <= MAX_REQUEST_LINE_LENGTH {
        return Ok(line);
    }
    let json_len = |v: Option<&serde_json::Value>| {
        v.map_or(0, |v| serde_json::to_vec(v).map_or(0, |bytes| bytes.len()))
    };
    let Some(command) = cmd.get("command") else {
        return Err(SessionError::HelperCommunication(format!(
            "the request to the cross-user helper is {} bytes, over its limit of {MAX_REQUEST_LINE_LENGTH} bytes",
            line.len()
        )));
    };
    let env = cmd.get("env");
    let env_count = env.and_then(|e| e.as_object()).map_or(0, |e| e.len());
    let message = format!(
        "the request to the cross-user helper is {} bytes, over its limit of \
         {MAX_REQUEST_LINE_LENGTH} bytes: the command and its arguments take {} bytes, \
         and its environment of {env_count} {} takes {} bytes",
        line.len(),
        json_len(Some(command)) + json_len(cmd.get("args")),
        if env_count == 1 {
            "variable"
        } else {
            "variables"
        },
        json_len(env),
    );
    Err(SessionError::SubprocessStart {
        command: command.as_str().unwrap_or_default().to_string(),
        source: std::io::Error::other(message),
    })
}

// ── Async helper reader ──

/// Future type returned by `AsyncHelperReader::next_response`.
type NextResponseFuture<'a> = std::pin::Pin<
    Box<
        dyn std::future::Future<Output = Option<Result<serde_json::Value, SessionError>>>
            + Send
            + 'a,
    >,
>;

/// Async stream of JSON responses from the helper's stdout.
/// Both platforms use a reader thread + async channel.
pub(crate) trait AsyncHelperReader: Send {
    /// Receive the next JSON response. Returns None when the helper exits.
    fn next_response(&mut self) -> NextResponseFuture<'_>;
    /// How many responses the reader thread has queued, ready without
    /// waiting.
    fn queued_responses(&self) -> usize;
    /// The next queued response, without waiting.
    fn try_next_response(&mut self) -> QueuedResponse;
}

/// What [`AsyncHelperReader::try_next_response`] found.
pub(crate) enum QueuedResponse {
    /// A response the reader thread had queued.
    Ready(Result<serde_json::Value, SessionError>),
    /// Nothing is queued, and the helper's stdout is still open.
    Empty,
    /// Nothing is queued, and the helper's stdout has closed: what
    /// [`AsyncHelperReader::next_response`] reports as `None`.
    Closed,
}

/// The reader thread's channel, shared by both platforms.
type ResponseReceiver =
    tokio::sync::mpsc::UnboundedReceiver<Result<serde_json::Value, SessionError>>;
/// The sending side of [`ResponseReceiver`].
type ResponseSender = tokio::sync::mpsc::UnboundedSender<Result<serde_json::Value, SessionError>>;

/// A reader thread's channel.
fn response_channel() -> (ResponseSender, ResponseReceiver) {
    tokio::sync::mpsc::unbounded_channel()
}

/// The most responses [`HelperResponses::handle_queued`] handles before
/// [`run_via_helper`] writes a timeout or token cancel.
const PRE_CANCEL_RESPONSE_LIMIT: usize = 1024;

/// [`AsyncHelperReader::queued_responses`] for the reader thread's channel,
/// shared by both platforms.
fn queued_response_count(rx: &ResponseReceiver) -> usize {
    rx.len()
}

/// [`AsyncHelperReader::try_next_response`] for the reader thread's channel,
/// shared by both platforms.
fn try_recv_response(rx: &mut ResponseReceiver) -> QueuedResponse {
    match rx.try_recv() {
        Ok(resp) => QueuedResponse::Ready(resp),
        Err(tokio::sync::mpsc::error::TryRecvError::Empty) => QueuedResponse::Empty,
        Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => QueuedResponse::Closed,
    }
}

/// The reader thread's body on both platforms: parse each line of the
/// helper's stdout as one JSON response and send it to `tx`, until EOF, a
/// read error, or `tx` closing.
///
/// A line of [`MAX_RESPONSE_LINE_LENGTH`] bytes or more, not counting its
/// newline, is sent as an error and skipped. A final line with no newline is
/// a helper that exited while it wrote a response (the helper's
/// `protocol::send` writes the JSON, then the newline). It is sent if it
/// parses as a whole response. Otherwise it is dropped and the stream ends
/// as at EOF, so [`run_via_helper`] classifies the exit from its cancel and
/// timeout state rather than from a parse error.
fn relay_helper_responses<R: Read>(stdout: R, tx: &ResponseSender) {
    use std::io::BufRead;
    let mut reader = std::io::BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        match Read::take(&mut reader, MAX_RESPONSE_LINE_LENGTH as u64).read_line(&mut line) {
            Ok(0) => break,
            Ok(n) => {
                if !line.ends_with('\n') {
                    if n < MAX_RESPONSE_LINE_LENGTH {
                        if let Ok(resp) = serde_json::from_str(&line) {
                            // The stream ends next either way, so a closed
                            // receiver changes nothing.
                            let _ = tx.send(Ok(resp));
                        }
                        break;
                    }
                    // Line exceeded limit — discard remainder and report error
                    let mut discard = Vec::new();
                    let _ = reader.read_until(b'\n', &mut discard);
                    let result = Err(SessionError::HelperCommunication(format!(
                        "response line exceeds {MAX_RESPONSE_LINE_LENGTH} byte limit"
                    )));
                    if tx.send(result).is_err() {
                        break;
                    }
                    continue;
                }
                let result = serde_json::from_str(line.trim_end())
                    .map_err(|e| SessionError::HelperCommunication(format!("parse error: {e}")));
                if tx.send(result).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

/// Unix: async reads using a reader thread + channel (same pattern as Windows).
/// While AsyncFd could theoretically provide zero-thread async reads on Unix,
/// it doesn't implement AsyncRead directly. The reader thread approach is
/// simple, uniform across platforms, and has negligible overhead.
#[cfg(unix)]
pub(crate) struct UnixAsyncHelperReader {
    rx: ResponseReceiver,
    _thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl UnixAsyncHelperReader {
    pub fn new(stdout: std::process::ChildStdout) -> Result<Self, SessionError> {
        let (tx, rx) = response_channel();
        let thread = std::thread::spawn(move || relay_helper_responses(stdout, &tx));
        Ok(Self {
            rx,
            _thread: Some(thread),
        })
    }
}

#[cfg(unix)]
impl AsyncHelperReader for UnixAsyncHelperReader {
    fn next_response(&mut self) -> NextResponseFuture<'_> {
        Box::pin(async { self.rx.recv().await })
    }
    fn queued_responses(&self) -> usize {
        queued_response_count(&self.rx)
    }
    fn try_next_response(&mut self) -> QueuedResponse {
        try_recv_response(&mut self.rx)
    }
}

/// Windows: reader thread relays lines from the sync pipe to an async channel.
#[cfg(windows)]
pub(crate) struct WindowsAsyncHelperReader {
    rx: ResponseReceiver,
    _thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(windows)]
impl WindowsAsyncHelperReader {
    pub fn new(stdout: std::fs::File) -> Self {
        let (tx, rx) = response_channel();
        let thread = std::thread::spawn(move || relay_helper_responses(stdout, &tx));
        Self {
            rx,
            _thread: Some(thread),
        }
    }
}

#[cfg(windows)]
impl AsyncHelperReader for WindowsAsyncHelperReader {
    fn next_response(&mut self) -> NextResponseFuture<'_> {
        Box::pin(async { self.rx.recv().await })
    }
    fn queued_responses(&self) -> usize {
        queued_response_count(&self.rx)
    }
    fn try_next_response(&mut self) -> QueuedResponse {
        try_recv_response(&mut self.rx)
    }
}

/// Manages a long-lived helper process for cross-user command execution (POSIX).
///
/// On POSIX: launched via `sudo -u <user> -i <helper_path> --auth-token <TOKEN>`.
/// Communicates over newline-delimited JSON on stdin/stdout. Every request
/// carries the shared `auth_token` string; the helper rejects anything else.
#[cfg(unix)]
pub(crate) struct CrossUserHelper {
    child: std::process::Child,
    stdin: std::io::BufWriter<std::process::ChildStdin>,
    pub(crate) async_reader: UnixAsyncHelperReader,
    /// 22-char auth token shared with the helper. Included in every command
    /// sent over `stdin` and over the dup'd `cancel_writer`.
    auth_token: String,
}

/// Windows variant: the child is a raw process handle from `CreateProcessAsUserW`,
/// not a `std::process::Child`. We wrap stdin/stdout from the pipe handles.
#[cfg(windows)]
pub(crate) struct CrossUserHelperWin {
    process_handle: windows::Win32::Foundation::HANDLE,
    stdin: std::io::BufWriter<std::fs::File>,
    pub(crate) async_reader: WindowsAsyncHelperReader,
    /// 22-char auth token shared with the helper. Included in every command
    /// sent over `stdin` and over the dup'd `cancel_writer`.
    auth_token: String,
}

// SAFETY: `CrossUserHelperWin` is Send because all of its fields can be
// sent across threads:
// - `process_handle: HANDLE` is a Windows kernel object handle (pointer-
//   sized integer). Kernel handles are process-wide and safe to use from
//   any thread. `HANDLE` is `!Send` in `windows-rs` out of caution, but the
//   process handle here is only used for wait/terminate operations that
//   accept any thread's handle.
// - `stdin: BufWriter<File>` is already Send.
// - `async_reader: WindowsAsyncHelperReader` owns an `UnboundedReceiver`
//   and a `JoinHandle`, both of which are Send.
#[cfg(windows)]
unsafe impl Send for CrossUserHelperWin {}

#[cfg(unix)]
impl CrossUserHelper {
    /// Spawn the helper binary as the given user via sudo (POSIX).
    ///
    /// Generates a fresh per-helper auth token, passes it to the helper as
    /// `--auth-token <TOKEN>`, and stores it on the returned struct so every
    /// subsequent command can echo it back.
    ///
    /// Returns `(helper, cancel_writer)` where `cancel_writer` is a dup'd copy
    /// of the helper's stdin fd. This allows sending cancel commands even while
    /// the helper struct is moved to a runner during action execution.
    #[cfg(unix)]
    pub fn spawn(
        helper_path: &Path,
        user: &dyn SessionUser,
    ) -> Result<(Self, std::fs::File), SessionError> {
        let auth_token = generate_auth_token()?;
        let mut child = std::process::Command::new("sudo")
            .args([
                "-u",
                user.user(),
                "-i",
                &helper_path.to_string_lossy(),
                "--auth-token",
                &auth_token,
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|source| SessionError::SubprocessStart {
                // Don't include the token in error messages.
                command: format!(
                    "sudo -u {} -i {} --auth-token <redacted>",
                    user.user(),
                    helper_path.display()
                ),
                source,
            })?;

        let child_stdin = child.stdin.take().expect("stdin was piped");

        // Dup the stdin fd so we can write cancel commands from Session::cancel_action
        // while the helper is owned by a runner.
        use std::os::unix::io::{AsFd, FromRawFd, IntoRawFd};
        let dup_fd = nix::unistd::dup(child_stdin.as_fd()).map_err(|e| {
            SessionError::HelperCommunication(format!("Failed to dup helper stdin fd: {e}"))
        })?;
        let cancel_writer = unsafe { FromRawFd::from_raw_fd(dup_fd.into_raw_fd()) };

        let stdin = std::io::BufWriter::new(child_stdin);
        let async_reader =
            UnixAsyncHelperReader::new(child.stdout.take().expect("stdout was piped"))?;

        Ok((
            Self {
                child,
                stdin,
                async_reader,
                auth_token,
            },
            cancel_writer,
        ))
    }

    /// The shared auth token. Callers that write directly to the helper's
    /// stdin (like the cancel_writer path) must include this in every request.
    pub fn auth_token(&self) -> &str {
        &self.auth_token
    }

    /// Send a JSON command to the helper, injecting the shared auth token.
    ///
    /// `cmd` must be a JSON object; the helper's protocol requires every
    /// command to be an object. The token is inserted as `"token"` before
    /// the line is written. A line over the helper's request limit is not
    /// written; see [`encode_request_line`].
    pub fn send_command(&mut self, cmd: &serde_json::Value) -> Result<(), SessionError> {
        use std::io::Write;
        let line = encode_request_line(cmd, &self.auth_token)?;
        self.stdin.write_all(&line).map_err(|e| {
            SessionError::HelperCommunication(format!("Failed to write to helper stdin: {e}"))
        })?;
        self.stdin.flush().map_err(|e| {
            SessionError::HelperCommunication(format!("Failed to flush helper stdin: {e}"))
        })?;
        Ok(())
    }

    /// Send a tokenized shutdown command and wait for the child to exit.
    pub fn shutdown(&mut self) {
        let _ = self.send_command(&serde_json::json!({"shutdown": true}));
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
impl Drop for CrossUserHelper {
    fn drop(&mut self) {
        // Safety net: kill the child if shutdown() wasn't called.
        if let Ok(None) = self.child.try_wait() {
            log::warn!(target: "openjd.sessions", "CrossUserHelper dropped without shutdown(), killing child process");
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(windows)]
impl CrossUserHelperWin {
    /// Spawn the helper binary as the given user via `CreateProcessAsUserW` (Windows).
    ///
    /// Generates a fresh per-helper auth token, passes it to the helper as
    /// `--auth-token <TOKEN>`, and stores it on the returned struct so every
    /// subsequent command can echo it back.
    ///
    /// Returns `(helper, cancel_writer)` where `cancel_writer` is a `DuplicateHandle`'d
    /// copy of the helper's stdin pipe. This allows sending cancel commands even while
    /// the helper struct is moved to a runner during action execution.
    pub fn spawn(
        helper_path: &Path,
        user: &dyn SessionUser,
    ) -> Result<(Self, std::fs::File), SessionError> {
        use crate::session_user::WindowsSessionUser;
        use std::collections::HashMap;
        use std::os::windows::io::FromRawHandle;
        use windows::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS};
        use windows::Win32::System::Threading::GetCurrentProcess;

        let wu = user
            .as_any()
            .downcast_ref::<WindowsSessionUser>()
            .ok_or_else(|| {
                SessionError::Runtime("Cross-user on Windows requires WindowsSessionUser".into())
            })?;

        let auth_token = generate_auth_token()?;

        let spawned = crate::win32::spawn_as_user_with_stdin(
            &[
                helper_path.to_string_lossy().to_string(),
                "--auth-token".to_string(),
                auth_token.clone(),
            ],
            &HashMap::new(),
            None, // working_dir — helper doesn't need one
            wu.password(),
            wu.user(),
            wu.logon_token(),
        )
        .map_err(|e| SessionError::SubprocessStart {
            // Don't include the token in error messages.
            command: format!(
                "spawn_as_user_with_stdin {} --auth-token <redacted>",
                helper_path.display()
            ),
            source: std::io::Error::other(e),
        })?;

        let stdin_write = spawned.stdin_write.ok_or_else(|| {
            SessionError::HelperCommunication(
                "spawn_as_user_with_stdin did not return stdin pipe".into(),
            )
        })?;

        // Convert OwnedHandle → File for stdin
        let stdin_file: std::fs::File = stdin_write.into();

        // DuplicateHandle to create a cancel_writer (like dup() on POSIX)
        let cancel_writer = unsafe {
            use std::os::windows::io::AsRawHandle;
            let current_process = GetCurrentProcess();
            let src_handle = windows::Win32::Foundation::HANDLE(stdin_file.as_raw_handle());
            let mut dup_handle = windows::Win32::Foundation::HANDLE::default();
            DuplicateHandle(
                current_process,
                src_handle,
                current_process,
                &mut dup_handle,
                0,
                false,
                DUPLICATE_SAME_ACCESS,
            )
            .map_err(|e| {
                SessionError::HelperCommunication(format!(
                    "DuplicateHandle for cancel_writer failed: {e}"
                ))
            })?;
            std::fs::File::from_raw_handle(dup_handle.0 as std::os::windows::io::RawHandle)
        };

        // Convert stdout OwnedHandle → File
        let stdout_file: std::fs::File = spawned.stdout_read.into();

        let stdin = std::io::BufWriter::new(stdin_file);
        let async_reader = WindowsAsyncHelperReader::new(stdout_file);

        Ok((
            Self {
                process_handle: spawned.process_handle,
                stdin,
                async_reader,
                auth_token,
            },
            cancel_writer,
        ))
    }

    /// The shared auth token. Callers that write directly to the helper's
    /// stdin (like the cancel_writer path) must include this in every request.
    pub fn auth_token(&self) -> &str {
        &self.auth_token
    }

    /// Send a JSON command to the helper, injecting the shared auth token.
    /// A line over the helper's request limit is not written; see
    /// [`encode_request_line`].
    pub fn send_command(&mut self, cmd: &serde_json::Value) -> Result<(), SessionError> {
        use std::io::Write;
        let line = encode_request_line(cmd, &self.auth_token)?;
        self.stdin.write_all(&line).map_err(|e| {
            SessionError::HelperCommunication(format!("Failed to write to helper stdin: {e}"))
        })?;
        self.stdin.flush().map_err(|e| {
            SessionError::HelperCommunication(format!("Failed to flush helper stdin: {e}"))
        })?;
        Ok(())
    }

    /// Send a tokenized shutdown command and wait for the process to exit.
    pub fn shutdown(&mut self) {
        let _ = self.send_command(&serde_json::json!({"shutdown": true}));
        unsafe {
            let _ =
                windows::Win32::System::Threading::WaitForSingleObject(self.process_handle, 5000);
            let _ = windows::Win32::Foundation::CloseHandle(self.process_handle);
            self.process_handle = windows::Win32::Foundation::INVALID_HANDLE_VALUE;
        }
    }
}

#[cfg(windows)]
impl Drop for CrossUserHelperWin {
    fn drop(&mut self) {
        // Safety net: terminate the process if shutdown() wasn't called.
        if !self.process_handle.is_invalid() {
            log::warn!(target: "openjd.sessions", "CrossUserHelperWin dropped without shutdown(), terminating child process");
            unsafe {
                let _ = windows::Win32::System::Threading::TerminateProcess(self.process_handle, 1);
                let _ = windows::Win32::Foundation::CloseHandle(self.process_handle);
            }
        }
    }
}

/// Trait for helpers that provide both async reading and sync command sending.
pub(crate) trait AsyncHelper: Send {
    fn async_reader(&mut self) -> &mut dyn AsyncHelperReader;
    fn send_command(&mut self, cmd: &serde_json::Value) -> Result<(), SessionError>;
}

#[cfg(unix)]
impl AsyncHelper for CrossUserHelper {
    fn async_reader(&mut self) -> &mut dyn AsyncHelperReader {
        &mut self.async_reader
    }
    fn send_command(&mut self, cmd: &serde_json::Value) -> Result<(), SessionError> {
        CrossUserHelper::send_command(self, cmd)
    }
}

#[cfg(windows)]
impl AsyncHelper for CrossUserHelperWin {
    fn async_reader(&mut self) -> &mut dyn AsyncHelperReader {
        &mut self.async_reader
    }
    fn send_command(&mut self, cmd: &serde_json::Value) -> Result<(), SessionError> {
        CrossUserHelperWin::send_command(self, cmd)
    }
}

/// Execute a subprocess via a CrossUserHelper, returning the result.
///
/// This is async — the helper stdout is read via `AsyncHelperReader`, allowing
/// `drive_action`'s select loop to process `ActionMessage`s (progress, status,
/// env vars) concurrently while the helper runs.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_via_helper(
    helper: &mut dyn AsyncHelper,
    config: &crate::subprocess::SubprocessConfig,
    filter: &mut crate::action_filter::ActionFilter,
    session_id: &str,
    message_tx: tokio::sync::mpsc::UnboundedSender<ActionMessage>,
    run_gate: Option<&HelperRunGate>,
    cancel_token: &tokio_util::sync::CancellationToken,
) -> Result<crate::subprocess::SubprocessResult, SessionError> {
    // Windows note: executable resolution happens inside the helper
    // (helper/src/runner_win.rs::locate_executable), which runs as the
    // target user — it can resolve executables in directories only that
    // user can read, and its PATH fallback is the target user's own
    // environment (matching what the workload actually runs under).
    // Resolution failures come back over the protocol as an error response
    // and are mapped to SessionError::SubprocessStart below.
    let args = &config.args;

    // Build the env map (only set values; unsets are excluded).
    let env: serde_json::Map<String, serde_json::Value> = config
        .env_vars
        .iter()
        .filter_map(|(k, v)| {
            v.as_ref()
                .map(|val| (k.clone(), serde_json::Value::String(val.clone())))
        })
        .collect();

    let cmd = serde_json::json!({
        "command": args[0],
        "args": &args[1..],
        "env": env,
        "cwd": config.working_dir,
    });

    // Write Run through the action's gate, so a `cancel_action` /
    // `SessionCancelHandle` cancel that arrived before it is written to the
    // helper right after it. See [`HelperRunGate`]. Every cancel command
    // this function writes (the held one here, and the timeout and
    // bare-token ones below) goes through `send_command`, the helper's own
    // stdin, so none depends on a dup of the cancel pipe.
    // `pending_cancel_sent` records that the held one was written.
    let mut pending_cancel_sent = false;
    match run_gate {
        Some(gate) => gate.start_run(
            helper,
            |helper| helper.send_command(&cmd),
            |helper, time_limit| {
                // Run is already written, so a failure here doesn't fail the
                // action: the run loop goes on reading the helper's
                // responses, and a broken pipe surfaces there.
                if send_cancel_command(helper, &config.cancel_method, time_limit, session_id) {
                    pending_cancel_sent = true;
                }
                Ok(())
            },
        )?,
        None => helper.send_command(&cmd)?,
    }

    // Log the actual command (not the helper protocol)
    session_log!(
        info,
        session_id,
        LogContent::FILE_PATH | LogContent::PROCESS_CONTROL,
        "Running command {}",
        crate::subprocess::format_command_for_log(args)
    );

    // Timeout as async future instead of OS thread
    let timeout_fut = match config.timeout {
        Some(d) => {
            use futures_util::FutureExt;
            tokio::time::sleep(d).boxed()
        }
        None => {
            use futures_util::FutureExt;
            futures_util::future::pending::<()>().boxed()
        }
    };
    tokio::pin!(timeout_fut);
    let mut timed_out = false;
    // Latches so each one-shot cancel source fires once. `CancellationToken`'s
    // `cancelled()` future stays ready forever after the token is canceled, so
    // without `token_seen` its `select!` branch would spin.
    let mut token_seen = false;
    // Whether a cancel command has already reached the helper over the pipe —
    // from the timeout branch, the external-token branch, the pending cancel
    // written after Run above, or `cancel_action` / `SessionCancelHandle`
    // (which write it directly once Run is written). Prevents a second,
    // possibly conflicting, cancel command.
    let mut cancel_delivered = pending_cancel_sent;

    let mut responses = HelperResponses {
        command: &args[0],
        config,
        filter,
        session_id,
        message_tx: &message_tx,
        stdout_collected: String::new(),
        saw_fail: false,
    };

    // A cancel reaches a cross-user action over either the watch channel
    // (`cancel_action` / `SessionCancelHandle`) or the session-wide/per-action
    // `CancellationToken` (an external `SessionConfig.cancel_token.cancel()`).
    // Mirror the same-user loop and count either. `pending_cancel_sent` makes
    // a held cancel count on its own. The canceller sends the watch value
    // before its gate call, so this is a guard for a canceller that doesn't,
    // not a case the session's cancellers produce.
    let cancel_requested = || {
        pending_cancel_sent
            || config
                .cancel_request_rx
                .as_ref()
                .is_some_and(|rx| rx.has_changed().unwrap_or(false))
            || cancel_token.is_cancelled()
    };

    loop {
        tokio::select! {
            // Cancel and timeout come before the helper's responses, as in
            // the same-user loop. While the command writes output faster
            // than this loop handles it, a response is ready on every poll
            // (`timeout_fires_while_output_floods`), and a branch polled
            // after the responses would not run until the output stopped.
            biased;
            _ = cancel_token.cancelled(), if !token_seen => {
                token_seen = true;
                // `cancel_action` / `SessionCancelHandle` fire the watch
                // channel (and write the pipe command themselves) before
                // canceling the token, so a watch that has already changed
                // means the command is on its way — don't send a second,
                // possibly conflicting, one. A bare external
                // `SessionConfig.cancel_token.cancel()` fires only the token:
                // this is the branch that signals the helper for it.
                let watch_fired = config
                    .cancel_request_rx
                    .as_ref()
                    .is_some_and(|rx| rx.has_changed().unwrap_or(false));
                if !cancel_delivered && !watch_fired {
                    let stop = crate::subprocess::stop_requested_state(timed_out, cancel_requested());
                    if let Some(result) = responses.handle_queued(helper.async_reader(), stop)? {
                        return Ok(result);
                    }
                    send_cancel_command(helper, &config.cancel_method, None, session_id);
                }
                cancel_delivered = true;
            }
            // After a cancel has been delivered the timeout can't fire, as in
            // the same-user loop (`if !cancel_requested && !timed_out`), so a
            // cancel whose grace period outlasts the timeout stays Canceled
            // and the helper's escalation deadline isn't reset.
            _ = &mut timeout_fut, if !timed_out && !cancel_delivered => {
                timed_out = true;
                cancel_delivered = true;
                let stop = crate::subprocess::stop_requested_state(timed_out, cancel_requested());
                if let Some(result) = responses.handle_queued(helper.async_reader(), stop)? {
                    return Ok(result);
                }
                send_cancel_command(helper, &config.cancel_method, None, session_id);
            }
            resp = helper.async_reader().next_response() => {
                let stop = crate::subprocess::stop_requested_state(timed_out, cancel_requested());
                if let Some(result) = responses.handle(resp, stop)? {
                    return Ok(result);
                }
            }
        }
    }
}

/// The part of [`run_via_helper`] that handles the helper's responses.
struct HelperResponses<'a> {
    /// The command the helper runs, for a start error.
    command: &'a str,
    config: &'a crate::subprocess::SubprocessConfig,
    filter: &'a mut crate::action_filter::ActionFilter,
    session_id: &'a str,
    message_tx: &'a tokio::sync::mpsc::UnboundedSender<ActionMessage>,
    stdout_collected: String,
    saw_fail: bool,
}

impl HelperResponses<'_> {
    /// Handles one response, or `None` for the helper's closed stdout.
    /// Returns the action's result once the action has ended. `stop` is the
    /// state a timeout or cancel gives it, if one was asked for
    /// ([`crate::subprocess::stop_requested_state`]).
    fn handle(
        &mut self,
        resp: Option<Result<serde_json::Value, SessionError>>,
        stop: Option<ActionState>,
    ) -> Result<Option<crate::subprocess::SubprocessResult>, SessionError> {
        let session_id = self.session_id;
        let resp = match resp {
            // The helper exited without reporting the command's exit.
            // After a timeout or a cancel, that is classified as an
            // `exited` response would be, since the stop was asked
            // for. Otherwise the helper failed. Whether the command
            // itself has exited differs by platform; see
            // specs/sessions/embedded-cross-user-helper.md § Helper
            // exit during an action.
            None => {
                let Some(state) = stop else {
                    return Err(SessionError::HelperCommunication(
                        "Helper process closed stdout unexpectedly".into(),
                    ));
                };
                session_log!(
                    warn,
                    session_id,
                    LogContent::PROCESS_CONTROL,
                    "Cross-user helper exited during the {} without reporting the command's exit code",
                    if state == ActionState::Timeout {
                        "timeout"
                    } else {
                        "cancel"
                    }
                );
                return Ok(Some(crate::subprocess::SubprocessResult {
                    state,
                    exit_code: None,
                    stdout: std::mem::take(&mut self.stdout_collected),
                }));
            }
            Some(r) => r?,
        };

        if let Some(pid) = resp.get("pid").and_then(|v| v.as_i64()) {
            session_log!(
                info,
                session_id,
                LogContent::PROCESS_CONTROL,
                "Command started as pid: {}",
                pid
            );
            return Ok(None);
        }

        if let Some(line) = resp.get("out").and_then(|v| v.as_str()) {
            let line = crate::subprocess::truncate_line(line);
            let (display, pass_through) = crate::subprocess::process_line(
                line,
                self.filter,
                session_id,
                self.message_tx,
                &mut self.saw_fail,
            );
            if pass_through && self.filter.min_log_level() <= 20 {
                session_log!(info, session_id, LogContent::COMMAND_OUTPUT, "{}", display);
            }
            if self.config.debug_collect_stdout {
                self.stdout_collected.push_str(&display);
                self.stdout_collected.push('\n');
            }
            return Ok(None);
        }

        if let Some(code) = resp.get("exited").and_then(|v| v.as_i64()) {
            let exit_code = code as i32;
            session_log!(
                info,
                session_id,
                LogContent::PROCESS_CONTROL,
                "Process exit code: {}",
                exit_code
            );

            let state = if let Some(state) = stop {
                state
            } else if self.saw_fail {
                ActionState::Failed
            } else if exit_code == 0 {
                ActionState::Success
            } else {
                ActionState::Failed
            };
            return Ok(Some(crate::subprocess::SubprocessResult {
                state,
                exit_code: Some(exit_code),
                stdout: std::mem::take(&mut self.stdout_collected),
            }));
        }

        if let Some(msg) = resp.get("error").and_then(|v| v.as_str()) {
            return Err(SessionError::SubprocessStart {
                command: self.command.to_string(),
                source: std::io::Error::other(msg.to_string()),
            });
        }

        Err(SessionError::HelperCommunication(format!(
            "Unexpected helper response: {}",
            resp
        )))
    }

    /// Handles the responses the reader has already queued: as many as are
    /// queued when it is called, plus one more, which is a response that
    /// arrived since or the helper's closed stdout. Returns the action's
    /// result if they end the action.
    ///
    /// [`run_via_helper`] calls this before it writes a timeout or bare
    /// token cancel. After a queued `exited` the helper runs no command, so
    /// a cancel written now would reach an idle helper, which the Windows
    /// helper applies to its next Run. After a closed stdout the helper has
    /// exited and can't take a cancel. It handles at most
    /// [`PRE_CANCEL_RESPONSE_LIMIT`] responses, so a cancel is delayed by at
    /// most that much output however long the queue has grown; an `exited`
    /// behind more than that is not seen, and the cancel is written.
    fn handle_queued(
        &mut self,
        reader: &mut dyn AsyncHelperReader,
        stop: Option<ActionState>,
    ) -> Result<Option<crate::subprocess::SubprocessResult>, SessionError> {
        // One more than the count, so a closed stdout behind the queued
        // responses is seen too. Nothing is queued after a close, so the
        // extra pass can also take only a response that arrived since.
        let max = reader
            .queued_responses()
            .saturating_add(1)
            .min(PRE_CANCEL_RESPONSE_LIMIT);
        for _ in 0..max {
            let resp = match reader.try_next_response() {
                QueuedResponse::Ready(resp) => Some(resp),
                QueuedResponse::Closed => None,
                QueuedResponse::Empty => break,
            };
            if let Some(result) = self.handle(resp, stop)? {
                return Ok(Some(result));
            }
        }
        Ok(None)
    }
}

/// Build one cancel command for the cross-user helper, as a single JSON
/// object without the trailing newline.
///
/// This is the only place the session side writes a helper cancel command.
/// [`run_via_helper`]'s timeout and bare-token branches and its write of a
/// cancel [`HelperRunGate`] held until Run (all through
/// [`send_cancel_command`]), and `Session::cancel_action` /
/// `SessionCancelHandle::cancel`
/// (through `session.rs`'s `send_helper_cancel_command`) all call it, so one
/// action gets one answer for the same `time_limit` whichever way the cancel
/// arrives.
///
/// The wire method is chosen as the same-user loop chooses its signal
/// (`subprocess.rs`):
///
/// - `Terminate` gives `TERMINATE`, whatever the `time_limit`.
/// - `NotifyThenTerminate { terminate_delay }` uses the grace
///   `time_limit.map_or(terminate_delay, |l| l.min(terminate_delay))`.
///   The wire carries whole seconds (`notifyPeriodInSeconds` is a `u64`),
///   so the grace is truncated to whole seconds, never rounded up past the
///   caller's bound. A grace under one second, including `Some(0)`, gives
///   `TERMINATE`; otherwise it gives `NOTIFY_THEN_TERMINATE` with that many
///   seconds. The same-user loop keeps the sub-second grace (it sends the
///   notify signal and kills after the exact `Duration`), which the wire
///   can't express.
///
/// `token: None` omits the `"token"` field. [`send_cancel_command`] passes
/// `None` because `send_command` adds the token; otherwise only the
/// test-only injection path in `session.rs` (a cancel writer with no
/// helper) has no token. The token alphabet excludes `"` and `\`, so it is
/// embedded without escaping.
pub(crate) fn helper_cancel_line(
    token: Option<&str>,
    method: &crate::runner::CancelMethod,
    time_limit: Option<std::time::Duration>,
) -> String {
    let notify_period_secs = match method {
        crate::runner::CancelMethod::Terminate => 0,
        crate::runner::CancelMethod::NotifyThenTerminate { terminate_delay } => time_limit
            .map_or(*terminate_delay, |limit| limit.min(*terminate_delay))
            .as_secs(),
    };
    let token_field = match token {
        Some(t) => format!(r#""token":"{t}","#),
        None => String::new(),
    };
    if notify_period_secs == 0 {
        format!(r#"{{{token_field}"cancel":"TERMINATE"}}"#)
    } else {
        format!(
            r#"{{{token_field}"cancel":"NOTIFY_THEN_TERMINATE","notifyPeriodInSeconds":{notify_period_secs}}}"#
        )
    }
}

/// Send one cancel command, built by [`helper_cancel_line`] from the
/// action's `cancel_method` and `time_limit`, through the helper's own
/// stdin (`send_command`, which adds the auth token). [`run_via_helper`]
/// uses it for the cancel [`HelperRunGate`] held until Run and for its
/// timeout and bare-token branches. Returns whether the command was
/// written.
///
/// A failed write is logged and doesn't fail the action: Run is already
/// written, so the run loop goes on reading the helper's responses, and a
/// helper that has gone away shows there as closed stdout, which
/// [`run_via_helper`] classifies from its timeout and cancel state (see
/// [`crate::subprocess::stop_requested_state`]).
///
/// A bare token cancel and a timeout carry no `time_limit` (the same-user
/// loop reads `None` from the watch channel too), so they get the action's
/// own method. The same-user loop kills at once on a timeout instead; that
/// difference is known and not changed here.
fn send_cancel_command(
    helper: &mut dyn AsyncHelper,
    cancel_method: &crate::runner::CancelMethod,
    time_limit: Option<std::time::Duration>,
    session_id: &str,
) -> bool {
    let line = helper_cancel_line(None, cancel_method, time_limit);
    let sent = serde_json::from_str::<serde_json::Value>(&line)
        .map_err(|e| SessionError::HelperCommunication(e.to_string()))
        .and_then(|cancel| helper.send_command(&cancel));
    match sent {
        Ok(()) => true,
        Err(e) => {
            session_log!(
                warn,
                session_id,
                LogContent::PROCESS_CONTROL,
                "Failed to send a cancel command to the cross-user helper: {e}"
            );
            false
        }
    }
}

/// Orders a session-side cancel against one action's Run command on the
/// cross-user helper.
///
/// The helper applies a cancel only while it runs a command. With none
/// running, the Unix helper reads and drops it (`helper/src/main.rs`,
/// `Command::Cancel { .. } => {}`); the Windows helper queues it for the
/// next Run.
/// `Session::cancel_action` and `SessionCancelHandle::cancel` find an action
/// as soon as it is registered (`CancelFields::set_action`), which is before
/// [`run_via_helper`] writes its Run command. Without this gate, a cancel
/// written in that window would be dropped on Unix, while
/// [`run_via_helper`]'s token branch would see the watch channel had fired
/// and send nothing, so the action would run to completion.
///
/// Each action gets a new gate when it is registered. Both sides take its
/// lock:
///
/// - The session side calls [`deliver_cancel`](Self::deliver_cancel). Once
///   Run is written, it writes the cancel command at once. Before that, it
///   holds the cancel's `time_limit` in the gate and writes nothing. A later
///   cancel before Run replaces it, as the same-user loop reads only the
///   watch channel's latest value.
/// - [`run_via_helper`] calls [`start_run`](Self::start_run), which writes
///   Run and then the held cancel, if any, before releasing the lock.
///
/// So in pipe order every session-side cancel follows Run, and it is written
/// once: by the canceller or by [`run_via_helper`], never both. As on the
/// same-user path, which spawns the process and then applies the cancel, the
/// action starts and is then cancelled by its own method. The lock also
/// stops a cancel line being written in the middle of a Run line longer
/// than the pipe's atomic write size.
///
/// The gate is never closed after Run: a cancel that lands after the action
/// exits is written to a helper with no command running, as before.
pub(crate) struct HelperRunGate {
    state: std::sync::Mutex<RunGateState>,
    /// Test-only: called by [`start_run`](Self::start_run) before it takes
    /// the lock, so a test can cancel deterministically in the window
    /// between registration and Run.
    #[cfg(any(test, feature = "test-utils"))]
    before_run: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

enum RunGateState {
    /// Run is not written yet. `Some(time_limit)` is a cancel held for it.
    BeforeRun(Option<Option<std::time::Duration>>),
    /// Run is written; cancels go to the helper at once.
    RunWritten,
}

impl HelperRunGate {
    /// A gate for a newly registered action, before its Run command.
    pub(crate) fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(RunGateState::BeforeRun(None)),
            #[cfg(any(test, feature = "test-utils"))]
            before_run: None,
        }
    }

    /// Like [`new`](Self::new), with a hook that
    /// [`start_run`](Self::start_run) calls before it takes the lock.
    #[cfg(any(test, feature = "test-utils"))]
    pub(crate) fn with_before_run_hook(
        hook: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self {
            before_run: hook,
            ..Self::new()
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RunGateState> {
        // Plain data with no invariant a panic could break mid-update.
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Session side: deliver a cancel with `time_limit`. `write` writes the
    /// cancel command; it runs under the lock, and only if Run is written.
    /// Otherwise the cancel is held for [`start_run`](Self::start_run).
    pub(crate) fn deliver_cancel(
        &self,
        time_limit: Option<std::time::Duration>,
        write: impl FnOnce(),
    ) {
        let mut state = self.lock();
        match &mut *state {
            RunGateState::BeforeRun(held) => *held = Some(time_limit),
            RunGateState::RunWritten => write(),
        }
    }

    /// [`run_via_helper`] side: write the Run command with `write_run`, then,
    /// if a cancel was held, write it with `write_cancel(time_limit)`, both
    /// under the lock and both given `ctx` (the helper). If `write_run`
    /// fails, the gate stays before Run and any held cancel is kept.
    pub(crate) fn start_run<C: ?Sized, E>(
        &self,
        ctx: &mut C,
        write_run: impl FnOnce(&mut C) -> Result<(), E>,
        write_cancel: impl FnOnce(&mut C, Option<std::time::Duration>) -> Result<(), E>,
    ) -> Result<(), E> {
        #[cfg(any(test, feature = "test-utils"))]
        if let Some(hook) = &self.before_run {
            hook();
        }
        let mut state = self.lock();
        write_run(ctx)?;
        let held = match std::mem::replace(&mut *state, RunGateState::RunWritten) {
            RunGateState::BeforeRun(held) => held,
            RunGateState::RunWritten => None,
        };
        match held {
            Some(time_limit) => write_cancel(ctx, time_limit),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod run_gate_tests {
    use super::HelperRunGate;
    use std::cell::RefCell;
    use std::time::Duration;

    /// Records the order of writes the gate makes.
    fn run(gate: &HelperRunGate, log: &RefCell<Vec<String>>) {
        gate.start_run::<(), ()>(
            &mut (),
            |_| {
                log.borrow_mut().push("run".into());
                Ok(())
            },
            |_, limit| {
                log.borrow_mut().push(format!("held cancel {limit:?}"));
                Ok(())
            },
        )
        .unwrap();
    }

    fn cancel(gate: &HelperRunGate, limit: Option<Duration>, log: &RefCell<Vec<String>>) {
        gate.deliver_cancel(limit, || log.borrow_mut().push(format!("cancel {limit:?}")));
    }

    #[test]
    fn cancel_before_run_is_written_once_right_after_run() {
        let log = RefCell::new(Vec::new());
        let gate = HelperRunGate::new();
        cancel(&gate, Some(Duration::from_secs(3)), &log);
        assert!(log.borrow().is_empty(), "nothing is written before Run");
        run(&gate, &log);
        assert_eq!(*log.borrow(), ["run", "held cancel Some(3s)"]);
    }

    #[test]
    fn latest_cancel_before_run_wins() {
        let log = RefCell::new(Vec::new());
        let gate = HelperRunGate::new();
        cancel(&gate, Some(Duration::from_secs(3)), &log);
        cancel(&gate, None, &log);
        run(&gate, &log);
        assert_eq!(*log.borrow(), ["run", "held cancel None"]);
    }

    #[test]
    fn cancel_after_run_is_written_by_the_canceller() {
        let log = RefCell::new(Vec::new());
        let gate = HelperRunGate::new();
        run(&gate, &log);
        cancel(&gate, Some(Duration::ZERO), &log);
        assert_eq!(*log.borrow(), ["run", "cancel Some(0ns)"]);
    }

    #[test]
    fn no_cancel_writes_only_run() {
        let log = RefCell::new(Vec::new());
        let gate = HelperRunGate::new();
        run(&gate, &log);
        assert_eq!(*log.borrow(), ["run"]);
    }

    #[test]
    fn failed_run_write_keeps_the_held_cancel() {
        let log = RefCell::new(Vec::new());
        let gate = HelperRunGate::new();
        cancel(&gate, None, &log);
        assert_eq!(
            gate.start_run(
                &mut (),
                |_| Err("broken pipe"),
                |_, _| panic!("no cancel without Run")
            ),
            Err("broken pipe")
        );
        run(&gate, &log);
        assert_eq!(*log.borrow(), ["run", "held cancel None"]);
    }

    /// The lock is held across the held-cancel write, so a cancel that
    /// arrives after Run is written after the held one, not before it
    /// (which would leave the older time limit last).
    #[test]
    fn a_cancel_during_the_held_write_waits_for_it() {
        use std::sync::mpsc;
        use std::sync::{Arc, Mutex};
        let gate = Arc::new(HelperRunGate::new());
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        gate.deliver_cancel(Some(Duration::from_secs(3)), || panic!("before Run"));
        // A channel with timeouts rather than a barrier, so a gate that never
        // writes the held cancel fails the test instead of hanging it.
        let (in_write_tx, in_write_rx) = mpsc::channel::<()>();
        let canceller = {
            let (gate, log) = (gate.clone(), log.clone());
            std::thread::spawn(move || {
                if in_write_rx.recv_timeout(Duration::from_secs(10)).is_ok() {
                    gate.deliver_cancel(None, || log.lock().unwrap().push("later cancel".into()));
                }
            })
        };
        gate.start_run::<(), ()>(
            &mut (),
            |_| Ok(()),
            |_, _| {
                in_write_tx.send(()).unwrap();
                // Give the canceller time to try; it must block on the lock.
                std::thread::sleep(Duration::from_millis(100));
                log.lock().unwrap().push("held cancel".into());
                Ok(())
            },
        )
        .unwrap();
        drop(in_write_tx);
        canceller.join().unwrap();
        assert_eq!(*log.lock().unwrap(), ["held cancel", "later cancel"]);
    }

    #[test]
    fn hook_runs_before_run_without_the_lock() {
        let gate = std::sync::Arc::new(std::sync::OnceLock::<HelperRunGate>::new());
        let in_hook = gate.clone();
        let hook: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || {
            let gate = in_hook.get().unwrap();
            // try_lock, so a start_run that held the lock here fails the
            // test instead of deadlocking it.
            assert!(
                gate.state.try_lock().is_ok(),
                "the hook must run without the gate's lock"
            );
            gate.deliver_cancel(None, || panic!("Run is not written yet"));
        });
        let _ = gate.set(HelperRunGate::with_before_run_hook(Some(hook)));
        let log = RefCell::new(Vec::new());
        run(gate.get().unwrap(), &log);
        assert_eq!(*log.borrow(), ["run", "held cancel None"]);
    }
}

#[cfg(all(test, unix))]
mod send_command_concurrency_tests {
    //! The run loop's cancel commands go through the real
    //! [`CrossUserHelper::send_command`] (a `BufWriter` over the helper's
    //! stdin) while `cancel_action` and handles write theirs over the
    //! session's raw dup of the same pipe. This checks the two never tear
    //! each other's lines, with `cat` standing in for the helper.
    use super::*;
    use crate::runner::CancelMethod;
    use std::os::unix::io::AsFd;
    use std::time::Duration;

    const TOKEN: &str = "AbCdEfGhIjKlMnOpQrStUv";

    /// A `CrossUserHelper` over `cat`, and a raw dup of its stdin, as
    /// `spawn` makes for the session.
    fn helper_over_cat() -> (CrossUserHelper, std::sync::Arc<std::fs::File>) {
        let mut child = std::process::Command::new("cat")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let child_stdin = child.stdin.take().unwrap();
        let raw = std::fs::File::from(nix::unistd::dup(child_stdin.as_fd()).unwrap());
        let async_reader = UnixAsyncHelperReader::new(child.stdout.take().unwrap()).unwrap();
        let helper = CrossUserHelper {
            child,
            stdin: std::io::BufWriter::new(child_stdin),
            async_reader,
            auth_token: TOKEN.into(),
        };
        (helper, std::sync::Arc::new(raw))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn send_command_and_raw_cancel_lines_stay_whole() {
        const N: usize = 5000;
        let (mut helper, raw) = helper_over_cat();
        let handles: Vec<_> = (0..2u64)
            .map(|i| {
                let raw = raw.clone();
                std::thread::spawn(move || {
                    let method = CancelMethod::NotifyThenTerminate {
                        terminate_delay: Duration::from_secs(30 + i),
                    };
                    for _ in 0..N {
                        crate::session::send_helper_cancel_command(
                            &raw,
                            Some(TOKEN),
                            Some(Duration::from_secs(7)),
                            Some(&method),
                        );
                    }
                })
            })
            .collect();
        let run_loop = std::thread::spawn(move || {
            let method = CancelMethod::NotifyThenTerminate {
                terminate_delay: Duration::from_secs(99),
            };
            for _ in 0..N {
                assert!(send_cancel_command(&mut helper, &method, None, "s"));
            }
            helper
        });
        for h in handles {
            h.join().unwrap();
        }
        let mut helper = run_loop.join().unwrap();
        let mut lines = 0;
        while lines < 3 * N {
            let line = tokio::time::timeout(
                Duration::from_secs(30),
                helper.async_reader().next_response(),
            )
            .await
            .expect("cat must echo every line")
            .expect("cat must not close stdout early")
            .unwrap_or_else(|e| panic!("torn cancel line: {e}"));
            serde_json::from_value::<crate::helper_protocol::Command>(line.clone())
                .unwrap_or_else(|e| panic!("mixed cancel line {line}: {e}"));
            lines += 1;
        }
        // Dropping the helper kills `cat`.
    }
}

#[cfg(test)]
mod run_via_helper_gate_tests {
    //! [`run_via_helper`] with a fake helper whose commands go to a file,
    //! so the file shows the order the helper would read them in.
    use super::*;
    use crate::runner::CancelMethod;
    use std::io::Write;
    use std::time::Duration;

    const TOKEN: &str = "AbCdEfGhIjKlMnOpQrStUv";

    struct FakeReader {
        rx: tokio::sync::mpsc::UnboundedReceiver<serde_json::Value>,
        mode: ReaderMode,
        /// `Some(code)`: once a cancel is sent, the next response is the
        /// command's exit with `code`.
        exit_after_cancel: Option<i64>,
        /// Set by [`FakeHelper::send_command`] when it sends a cancel.
        cancel_sent: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    /// How a [`FakeReader`] answers before a cancel is sent.
    enum ReaderMode {
        /// Responses come from `rx`.
        Channel,
        /// Until a cancel is sent, `next_response` never answers, so the
        /// loop sees what is queued in `rx` only through
        /// `try_next_response`; then responses come from `rx`.
        Hold,
        /// Every response is an `out` line that is ready at once, and
        /// [`FLOOD_QUEUED`] are always queued.
        Flood,
        /// The first `next_response` cancels the token and moves the paused
        /// clock on by the duration, so the token and the timeout are both
        /// ready on the next poll; then it never answers.
        CancelTokenAndAdvance(tokio_util::sync::CancellationToken, Duration),
    }

    /// How many `out` responses a [`ReaderMode::Flood`] reader has queued.
    const FLOOD_QUEUED: usize = 1000;

    impl FakeReader {
        fn cancel_sent(&self) -> bool {
            self.cancel_sent.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl AsyncHelperReader for FakeReader {
        fn next_response(&mut self) -> NextResponseFuture<'_> {
            Box::pin(async move {
                if self.cancel_sent() {
                    if let Some(code) = self.exit_after_cancel.take() {
                        return Some(Ok(serde_json::json!({"exited": code})));
                    }
                }
                match &self.mode {
                    ReaderMode::Channel => self.rx.recv().await.map(Ok),
                    ReaderMode::Hold if self.cancel_sent() => self.rx.recv().await.map(Ok),
                    ReaderMode::Hold => std::future::pending().await,
                    ReaderMode::Flood => {
                        // A ready response charges the task's cooperative
                        // budget, as a receive from the real readers'
                        // channel does.
                        tokio::task::consume_budget().await;
                        Some(Ok(serde_json::json!({"out": "y"})))
                    }
                    ReaderMode::CancelTokenAndAdvance(token, by) => {
                        let (token, by) = (token.clone(), *by);
                        self.mode = ReaderMode::Hold;
                        token.cancel();
                        tokio::time::advance(by).await;
                        std::future::pending().await
                    }
                }
            })
        }
        fn queued_responses(&self) -> usize {
            match self.mode {
                ReaderMode::Flood if !self.cancel_sent() => FLOOD_QUEUED,
                _ => self.rx.len(),
            }
        }
        fn try_next_response(&mut self) -> QueuedResponse {
            if matches!(self.mode, ReaderMode::Flood) && !self.cancel_sent() {
                return QueuedResponse::Ready(Ok(serde_json::json!({"out": "y"})));
            }
            match self.rx.try_recv() {
                Ok(resp) => QueuedResponse::Ready(Ok(resp)),
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => QueuedResponse::Empty,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => QueuedResponse::Closed,
            }
        }
    }

    struct FakeHelper {
        reader: FakeReader,
        pipe: std::fs::File,
        /// Fail every command after the Run command.
        fail_after_run: bool,
    }

    impl AsyncHelper for FakeHelper {
        fn async_reader(&mut self) -> &mut dyn AsyncHelperReader {
            &mut self.reader
        }
        /// A Run command is logged as `RUN <command>`; anything else (a
        /// cancel) as its JSON with the token added, as the real
        /// `send_command` sends it.
        fn send_command(&mut self, cmd: &serde_json::Value) -> Result<(), SessionError> {
            if cmd.get("command").is_none() {
                self.reader
                    .cancel_sent
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            if self.fail_after_run && cmd.get("command").is_none() {
                return Err(SessionError::HelperCommunication("broken pipe".into()));
            }
            match cmd.get("command").and_then(|c| c.as_str()) {
                Some(command) => writeln!(self.pipe, "RUN {command}").unwrap(),
                None => writeln!(self.pipe, "{}", augment_with_token(cmd, TOKEN)?).unwrap(),
            }
            Ok(())
        }
    }

    struct Setup {
        _tmp: tempfile::TempDir,
        path: std::path::PathBuf,
        helper: FakeHelper,
        responses: tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
        config: crate::subprocess::SubprocessConfig,
        cancel_tx: tokio::sync::watch::Sender<Option<Duration>>,
    }

    fn setup(method: CancelMethod, timeout: Option<Duration>) -> Setup {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("pipe.log");
        let pipe = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        let (responses, rx) = tokio::sync::mpsc::unbounded_channel();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None);
        Setup {
            helper: FakeHelper {
                reader: FakeReader {
                    rx,
                    mode: ReaderMode::Channel,
                    exit_after_cancel: None,
                    cancel_sent: Default::default(),
                },
                pipe,
                fail_after_run: false,
            },
            config: crate::subprocess::SubprocessConfig {
                args: vec!["work".into()],
                env_vars: Default::default(),
                working_dir: None,
                timeout,
                user: None,
                cancel_method: method,
                cancel_request_rx: Some(cancel_rx),
                debug_collect_stdout: false,
            },
            path,
            _tmp: tmp,
            responses,
            cancel_tx,
        }
    }

    async fn run(
        s: &mut Setup,
        gate: Option<&HelperRunGate>,
        token: &tokio_util::sync::CancellationToken,
    ) -> crate::subprocess::SubprocessResult {
        let mut filter = crate::action_filter::ActionFilter::new("s", true, false);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        run_via_helper(&mut s.helper, &s.config, &mut filter, "s", tx, gate, token)
            .await
            .unwrap()
    }

    /// The pipe's lines, with each cancel command parsed so key order
    /// doesn't matter.
    fn pipe(s: &Setup) -> Vec<Line> {
        std::fs::read_to_string(&s.path)
            .unwrap()
            .lines()
            .map(|l| match l.strip_prefix("RUN ") {
                Some(command) => Line::Run(command.to_string()),
                None => Line::Cancel(serde_json::from_str(l).unwrap()),
            })
            .collect()
    }

    #[derive(Debug, PartialEq)]
    enum Line {
        Run(String),
        Cancel(serde_json::Value),
    }

    fn cancel(method: &CancelMethod, limit: Option<Duration>) -> Line {
        Line::Cancel(serde_json::from_str(&helper_cancel_line(Some(TOKEN), method, limit)).unwrap())
    }

    fn run_line() -> Line {
        Line::Run("work".into())
    }

    fn ntt(secs: u64) -> CancelMethod {
        CancelMethod::NotifyThenTerminate {
            terminate_delay: Duration::from_secs(secs),
        }
    }

    /// A cancel held before Run is written right after Run, once, from the
    /// runner's method and the cancel's time limit, and the exit counts as
    /// Canceled from the held cancel alone (here neither the watch nor the
    /// token fires).
    #[tokio::test]
    async fn held_cancel_follows_run_with_the_runner_method_and_time_limit() {
        let mut s = setup(ntt(8), None);
        let gate = HelperRunGate::new();
        gate.deliver_cancel(Some(Duration::from_secs(2)), || panic!("before Run"));
        s.responses.send(serde_json::json!({"pid": 7})).unwrap();
        s.responses
            .send(serde_json::json!({"exited": 143}))
            .unwrap();
        let r = run(&mut s, Some(&gate), &Default::default()).await;
        assert_eq!(
            pipe(&s),
            [run_line(), cancel(&ntt(8), Some(Duration::from_secs(2)))]
        );
        assert_eq!(r.state, ActionState::Canceled);
    }

    /// The canceller's watch send and token cancel that follow a held
    /// cancel don't make the token branch send a second command.
    #[tokio::test]
    async fn held_cancel_then_token_sends_one_command() {
        let mut s = setup(CancelMethod::Terminate, None);
        let gate = HelperRunGate::new();
        let token = tokio_util::sync::CancellationToken::new();
        gate.deliver_cancel(None, || panic!("before Run"));
        s.cancel_tx.send(None).unwrap();
        token.cancel();
        let responses = s.responses.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            responses.send(serde_json::json!({"exited": 137})).unwrap();
        });
        let r = run(&mut s, Some(&gate), &token).await;
        assert_eq!(
            pipe(&s),
            [run_line(), cancel(&CancelMethod::Terminate, None)]
        );
        assert_eq!(r.state, ActionState::Canceled);
    }

    /// After a held cancel is written, the action's timeout can't fire a
    /// second command or relabel the action Timeout, as after any other
    /// delivered cancel.
    #[tokio::test]
    async fn held_cancel_disarms_the_timeout() {
        let mut s = setup(ntt(8), Some(Duration::from_millis(10)));
        let gate = HelperRunGate::new();
        gate.deliver_cancel(None, || panic!("before Run"));
        let responses = s.responses.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            responses.send(serde_json::json!({"exited": 143})).unwrap();
        });
        let r = run(&mut s, Some(&gate), &Default::default()).await;
        assert_eq!(pipe(&s), [run_line(), cancel(&ntt(8), None)]);
        assert_eq!(r.state, ActionState::Canceled);
    }

    /// A bare token cancel (the watch channel hasn't fired) sends one
    /// command, from the action's method, through the helper's own stdin,
    /// so it doesn't depend on a dup of the cancel pipe.
    #[tokio::test]
    async fn bare_token_cancel_goes_through_the_helper() {
        let mut s = setup(ntt(8), None);
        let gate = HelperRunGate::new();
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let responses = s.responses.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            responses.send(serde_json::json!({"exited": 143})).unwrap();
        });
        let r = run(&mut s, Some(&gate), &token).await;
        assert_eq!(pipe(&s), [run_line(), cancel(&ntt(8), None)]);
        assert_eq!(r.state, ActionState::Canceled);
    }

    /// A timeout sends one command, from the action's method, through the
    /// helper's own stdin, and a token cancel after it sends none.
    #[tokio::test]
    async fn timeout_goes_through_the_helper() {
        let mut s = setup(CancelMethod::Terminate, Some(Duration::from_millis(10)));
        let token = tokio_util::sync::CancellationToken::new();
        let responses = s.responses.clone();
        let late_token = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            late_token.cancel();
            tokio::time::sleep(Duration::from_millis(100)).await;
            responses.send(serde_json::json!({"exited": 137})).unwrap();
        });
        let r = run(&mut s, Some(&HelperRunGate::new()), &token).await;
        assert_eq!(
            pipe(&s),
            [run_line(), cancel(&CancelMethod::Terminate, None)]
        );
        assert_eq!(r.state, ActionState::Timeout);
    }

    /// The bound on how long a flood test waits for `run_via_helper`: much
    /// longer than its timeout or cancel delay, so reaching it means the
    /// timeout or cancel never fired.
    const FLOOD_TEST_LIMIT: Duration = Duration::from_secs(20);

    /// A timeout fires while the helper's responses never stop arriving:
    /// one cancel command, and the action is Timeout.
    #[tokio::test]
    async fn timeout_fires_while_output_floods() {
        let mut s = setup(CancelMethod::Terminate, Some(Duration::from_millis(200)));
        s.helper.reader.mode = ReaderMode::Flood;
        s.helper.reader.exit_after_cancel = Some(137);
        let token = tokio_util::sync::CancellationToken::new();
        let r = tokio::time::timeout(
            FLOOD_TEST_LIMIT,
            run(&mut s, Some(&HelperRunGate::new()), &token),
        )
        .await
        .expect("the 200 ms timeout must fire while the output floods");
        assert_eq!(
            pipe(&s),
            [run_line(), cancel(&CancelMethod::Terminate, None)]
        );
        assert_eq!(r.state, ActionState::Timeout);
    }

    /// A bare token cancel fires while the helper's responses never stop
    /// arriving: one cancel command, and the action is Canceled.
    #[tokio::test]
    async fn bare_token_cancel_fires_while_output_floods() {
        let mut s = setup(ntt(8), None);
        s.helper.reader.mode = ReaderMode::Flood;
        s.helper.reader.exit_after_cancel = Some(143);
        let token = tokio_util::sync::CancellationToken::new();
        let late_token = token.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            late_token.cancel();
        });
        let r = tokio::time::timeout(
            FLOOD_TEST_LIMIT,
            run(&mut s, Some(&HelperRunGate::new()), &token),
        )
        .await
        .expect("the token cancel must reach the helper while the output floods");
        canceller.join().unwrap();
        assert_eq!(pipe(&s), [run_line(), cancel(&ntt(8), None)]);
        assert_eq!(r.state, ActionState::Canceled);
    }

    /// A timeout that fires when the command's exit is already queued
    /// writes no cancel, since no command is running for it to stop: the
    /// queued output is handled, and the action is Timeout with the
    /// command's exit code, as in the same-user loop.
    #[tokio::test]
    async fn timeout_with_a_queued_exit_writes_no_cancel() {
        let mut s = setup(CancelMethod::Terminate, Some(Duration::from_millis(50)));
        s.helper.reader.mode = ReaderMode::Hold;
        s.config.debug_collect_stdout = true;
        s.responses
            .send(serde_json::json!({"out": "last"}))
            .unwrap();
        s.responses.send(serde_json::json!({"exited": 0})).unwrap();
        let r = run(&mut s, Some(&HelperRunGate::new()), &Default::default()).await;
        assert_eq!(pipe(&s), [run_line()]);
        assert_eq!(r.state, ActionState::Timeout);
        assert_eq!(r.exit_code, Some(0));
        assert_eq!(r.stdout, "last\n");
    }

    /// A bare token cancel that fires when the command's exit is already
    /// queued writes no cancel, and the action is Canceled.
    #[tokio::test]
    async fn bare_token_cancel_with_a_queued_exit_writes_no_cancel() {
        let mut s = setup(ntt(8), None);
        s.helper.reader.mode = ReaderMode::Hold;
        s.responses.send(serde_json::json!({"exited": 1})).unwrap();
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let r = run(&mut s, Some(&HelperRunGate::new()), &token).await;
        assert_eq!(pipe(&s), [run_line()]);
        assert_eq!(r.state, ActionState::Canceled);
        assert_eq!(r.exit_code, Some(1));
    }

    /// A timeout that fires when the helper's stdout has closed behind its
    /// queued responses writes no cancel, and the action is Timeout with no
    /// exit code, as for a helper that exits during a timeout.
    #[tokio::test]
    async fn timeout_with_a_queued_close_writes_no_cancel() {
        let mut s = setup(CancelMethod::Terminate, Some(Duration::from_millis(50)));
        s.helper.reader.mode = ReaderMode::Hold;
        s.responses.send(serde_json::json!({"pid": 7})).unwrap();
        drop(std::mem::replace(
            &mut s.responses,
            tokio::sync::mpsc::unbounded_channel().0,
        ));
        let r = run(&mut s, Some(&HelperRunGate::new()), &Default::default()).await;
        assert_eq!(pipe(&s), [run_line()]);
        assert_eq!(r.state, ActionState::Timeout);
        assert_eq!(r.exit_code, None);
    }

    /// The drain before a cancel stops at [`PRE_CANCEL_RESPONSE_LIMIT`]
    /// responses: an `exited` queued behind more output than that is not
    /// reached, and the cancel is written.
    #[tokio::test]
    async fn the_pre_cancel_drain_stops_at_its_limit() {
        let mut s = setup(CancelMethod::Terminate, Some(Duration::from_millis(50)));
        s.helper.reader.mode = ReaderMode::Hold;
        for _ in 0..PRE_CANCEL_RESPONSE_LIMIT {
            s.responses.send(serde_json::json!({"out": "y"})).unwrap();
        }
        s.responses.send(serde_json::json!({"exited": 0})).unwrap();
        let r = run(&mut s, Some(&HelperRunGate::new()), &Default::default()).await;
        assert_eq!(
            pipe(&s),
            [run_line(), cancel(&CancelMethod::Terminate, None)]
        );
        assert_eq!(r.state, ActionState::Timeout);
        assert_eq!(r.exit_code, Some(0));
    }

    /// A timeout that fires with output queued but no exit writes its
    /// cancel after that output.
    #[tokio::test]
    async fn timeout_with_queued_output_and_no_exit_writes_a_cancel() {
        let mut s = setup(CancelMethod::Terminate, Some(Duration::from_millis(50)));
        s.helper.reader.mode = ReaderMode::Hold;
        s.helper.reader.exit_after_cancel = Some(137);
        s.config.debug_collect_stdout = true;
        s.responses.send(serde_json::json!({"out": "a"})).unwrap();
        s.responses.send(serde_json::json!({"out": "b"})).unwrap();
        let r = run(&mut s, Some(&HelperRunGate::new()), &Default::default()).await;
        assert_eq!(
            pipe(&s),
            [run_line(), cancel(&CancelMethod::Terminate, None)]
        );
        assert_eq!(r.state, ActionState::Timeout);
        assert_eq!(r.exit_code, Some(137));
        assert_eq!(r.stdout, "a\nb\n");
    }

    /// When a bare token cancel and the timeout are ready on the same poll,
    /// the token cancel is handled first: its command is written and the
    /// action is Canceled.
    ///
    /// Run 100 times, because without `biased` the `select!` picks its first
    /// branch at random and the token still wins in some runs.
    #[tokio::test(start_paused = true)]
    async fn token_cancel_comes_before_a_timeout_due_at_the_same_poll() {
        for run_index in 0..100 {
            let mut s = setup(ntt(8), Some(Duration::from_millis(50)));
            let token = tokio_util::sync::CancellationToken::new();
            s.helper.reader.mode =
                ReaderMode::CancelTokenAndAdvance(token.clone(), Duration::from_millis(60));
            s.helper.reader.exit_after_cancel = Some(143);
            let r = run(&mut s, Some(&HelperRunGate::new()), &token).await;
            assert_eq!(
                pipe(&s),
                [run_line(), cancel(&ntt(8), None)],
                "run {run_index}"
            );
            assert_eq!(r.state, ActionState::Canceled, "run {run_index}");
        }
    }

    /// A bare token cancel disarms the timeout: one command, and the action
    /// stays Canceled.
    #[tokio::test]
    async fn token_cancel_disarms_the_timeout() {
        let mut s = setup(ntt(8), Some(Duration::from_millis(100)));
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let responses = s.responses.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            responses.send(serde_json::json!({"exited": 143})).unwrap();
        });
        let r = run(&mut s, Some(&HelperRunGate::new()), &token).await;
        assert_eq!(pipe(&s), [run_line(), cancel(&ntt(8), None)]);
        assert_eq!(r.state, ActionState::Canceled);
    }

    /// When the canceller has fired the watch channel it writes the command
    /// itself, so the token branch sends none.
    #[tokio::test]
    async fn token_after_the_watch_sends_nothing() {
        let mut s = setup(CancelMethod::Terminate, None);
        let token = tokio_util::sync::CancellationToken::new();
        s.cancel_tx.send(None).unwrap();
        token.cancel();
        let responses = s.responses.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            responses.send(serde_json::json!({"exited": 137})).unwrap();
        });
        let r = run(&mut s, Some(&HelperRunGate::new()), &token).await;
        assert_eq!(pipe(&s), [run_line()]);
        assert_eq!(r.state, ActionState::Canceled);
    }

    /// A failed timeout or token cancel send doesn't fail the action: the
    /// run loop goes on reading the helper's responses to the end.
    #[tokio::test]
    async fn failed_cancel_send_does_not_fail_the_action() {
        for via_timeout in [false, true] {
            let mut s = setup(
                CancelMethod::Terminate,
                via_timeout.then_some(Duration::from_millis(10)),
            );
            s.helper.fail_after_run = true;
            let token = tokio_util::sync::CancellationToken::new();
            if !via_timeout {
                token.cancel();
            }
            let responses = s.responses.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                responses.send(serde_json::json!({"exited": 0})).unwrap();
            });
            let r = run(&mut s, Some(&HelperRunGate::new()), &token).await;
            assert_eq!(pipe(&s), [run_line()], "via_timeout={via_timeout}");
            assert_eq!(r.exit_code, Some(0), "via_timeout={via_timeout}");
            let expected = if via_timeout {
                ActionState::Timeout
            } else {
                ActionState::Canceled
            };
            assert_eq!(r.state, expected, "via_timeout={via_timeout}");
        }
    }

    /// Run is written before the held cancel, so a failed held-cancel send
    /// doesn't fail the action: the run loop goes on reading the helper's
    /// responses to the end, and the helper's own stdin is where a broken
    /// pipe would show.
    #[tokio::test]
    async fn failed_held_cancel_send_does_not_fail_the_action() {
        let mut s = setup(CancelMethod::Terminate, None);
        s.helper.fail_after_run = true;
        let gate = HelperRunGate::new();
        gate.deliver_cancel(None, || panic!("before Run"));
        s.responses.send(serde_json::json!({"pid": 7})).unwrap();
        s.responses.send(serde_json::json!({"exited": 0})).unwrap();
        let r = run(&mut s, Some(&gate), &Default::default()).await;
        assert_eq!(pipe(&s), [run_line()]);
        assert_eq!(r.exit_code, Some(0));
    }

    /// With no cancel, only Run is written and the gate passes cancels
    /// straight to the pipe from then on.
    #[tokio::test]
    async fn without_a_cancel_only_run_is_written() {
        let mut s = setup(CancelMethod::Terminate, None);
        let gate = HelperRunGate::new();
        s.responses.send(serde_json::json!({"exited": 0})).unwrap();
        let r = run(&mut s, Some(&gate), &Default::default()).await;
        assert_eq!(pipe(&s), [run_line()]);
        assert_eq!(r.state, ActionState::Success);
        let mut written = false;
        gate.deliver_cancel(None, || written = true);
        assert!(written, "after Run the canceller writes the command itself");
    }

    /// Send `responses`, then close the fake helper's stdout after `delay`,
    /// as a helper process that exits without an `exited` response does.
    fn helper_exits_after(s: &mut Setup, responses: &[serde_json::Value], delay: Duration) {
        for resp in responses {
            s.responses.send(resp.clone()).unwrap();
        }
        // Swap in a sender of another channel, so the task below holds the
        // reader's last sender and dropping it closes the stream.
        let (other, _) = tokio::sync::mpsc::unbounded_channel();
        let last_sender = std::mem::replace(&mut s.responses, other);
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            drop(last_sender);
        });
    }

    async fn try_run(
        s: &mut Setup,
        gate: Option<&HelperRunGate>,
        token: &tokio_util::sync::CancellationToken,
    ) -> Result<crate::subprocess::SubprocessResult, SessionError> {
        let mut filter = crate::action_filter::ActionFilter::new("s", true, false);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        run_via_helper(&mut s.helper, &s.config, &mut filter, "s", tx, gate, token).await
    }

    /// The warnings `testing_logger` captured on this thread since
    /// `testing_logger::setup()`. A `#[tokio::test]` runs `run_via_helper`
    /// on the test's own thread, so these are that test's warnings alone.
    fn captured_warnings() -> Vec<String> {
        let warnings = std::cell::RefCell::new(Vec::new());
        testing_logger::validate(|logs| {
            *warnings.borrow_mut() = logs
                .iter()
                .filter(|l| l.level == log::Level::Warn)
                .map(|l| l.body.clone())
                .collect();
        });
        warnings.into_inner()
    }

    /// A helper that exits after `cancel_action` / `SessionCancelHandle`
    /// fired the watch channel ends the action Canceled, with no exit code
    /// and the output read before it exited, and logs one warning.
    #[tokio::test]
    async fn helper_exit_after_a_cancel_request_is_canceled() {
        let mut s = setup(ntt(8), None);
        s.config.debug_collect_stdout = true;
        s.cancel_tx.send(Some(Duration::from_secs(2))).unwrap();
        helper_exits_after(
            &mut s,
            &[
                serde_json::json!({"pid": 7}),
                serde_json::json!({"out": "partial"}),
            ],
            Duration::from_millis(50),
        );
        testing_logger::setup();
        let r = try_run(&mut s, Some(&HelperRunGate::new()), &Default::default())
            .await
            .unwrap();
        assert_eq!(r.state, ActionState::Canceled);
        assert_eq!(r.exit_code, None);
        assert_eq!(r.stdout, "partial\n");
        assert_eq!(
            captured_warnings(),
            ["Cross-user helper exited during the cancel without reporting the command's exit code"]
        );
    }

    /// A helper that exits after a bare token cancel ends the action
    /// Canceled; the token branch has sent its one command.
    #[tokio::test]
    async fn helper_exit_after_a_bare_token_cancel_is_canceled() {
        let mut s = setup(ntt(8), None);
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        helper_exits_after(&mut s, &[], Duration::from_millis(100));
        let r = try_run(&mut s, Some(&HelperRunGate::new()), &token)
            .await
            .unwrap();
        assert_eq!(pipe(&s), [run_line(), cancel(&ntt(8), None)]);
        assert_eq!(r.state, ActionState::Canceled);
        assert_eq!(r.exit_code, None);
    }

    /// A helper that exits after a cancel held before Run ends the action
    /// Canceled from the held cancel alone.
    #[tokio::test]
    async fn helper_exit_after_a_held_cancel_is_canceled() {
        let mut s = setup(CancelMethod::Terminate, None);
        let gate = HelperRunGate::new();
        gate.deliver_cancel(None, || panic!("before Run"));
        helper_exits_after(&mut s, &[], Duration::from_millis(50));
        let r = try_run(&mut s, Some(&gate), &Default::default())
            .await
            .unwrap();
        assert_eq!(
            pipe(&s),
            [run_line(), cancel(&CancelMethod::Terminate, None)]
        );
        assert_eq!(r.state, ActionState::Canceled);
    }

    /// A helper that exits after the action's timeout fired ends the action
    /// Timeout, as an `exited` response would, and logs one warning.
    #[tokio::test]
    async fn helper_exit_after_a_timeout_is_timeout() {
        let mut s = setup(CancelMethod::Terminate, Some(Duration::from_millis(10)));
        helper_exits_after(&mut s, &[], Duration::from_millis(100));
        testing_logger::setup();
        let r = try_run(&mut s, Some(&HelperRunGate::new()), &Default::default())
            .await
            .unwrap();
        assert_eq!(
            pipe(&s),
            [run_line(), cancel(&CancelMethod::Terminate, None)]
        );
        assert_eq!(r.state, ActionState::Timeout);
        assert_eq!(r.exit_code, None);
        assert_eq!(
            captured_warnings(),
            ["Cross-user helper exited during the timeout without reporting the command's exit code"]
        );
    }

    /// A helper that exits after both the timeout and a cancel ends the
    /// action Timeout: Timeout comes first, as for an `exited` response.
    #[tokio::test]
    async fn helper_exit_after_a_timeout_and_a_cancel_is_timeout() {
        let mut s = setup(CancelMethod::Terminate, Some(Duration::from_millis(10)));
        let cancel_tx = s.cancel_tx.clone();
        helper_exits_after(&mut s, &[], Duration::from_millis(150));
        tokio::spawn(async move {
            // After the timeout has fired, as a cancel during its grace.
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_tx.send(None).unwrap();
        });
        testing_logger::setup();
        let r = try_run(&mut s, Some(&HelperRunGate::new()), &Default::default())
            .await
            .unwrap();
        assert_eq!(
            pipe(&s),
            [run_line(), cancel(&CancelMethod::Terminate, None)]
        );
        assert_eq!(r.state, ActionState::Timeout);
        assert_eq!(
            captured_warnings(),
            ["Cross-user helper exited during the timeout without reporting the command's exit code"]
        );
    }

    /// A cancel held before Run counts only once it is written: if that
    /// write fails and the helper then exits, with no other cancel source,
    /// closed stdout is a helper failure.
    #[tokio::test]
    async fn helper_exit_after_a_failed_held_cancel_write_is_a_helper_error() {
        let mut s = setup(CancelMethod::Terminate, None);
        s.helper.fail_after_run = true;
        let gate = HelperRunGate::new();
        gate.deliver_cancel(None, || panic!("before Run"));
        helper_exits_after(&mut s, &[], Duration::from_millis(50));
        let err = try_run(&mut s, Some(&gate), &Default::default())
            .await
            .unwrap_err();
        assert_eq!(pipe(&s), [run_line()]);
        assert_eq!(
            err.to_string(),
            "Cross-user helper error: Helper process closed stdout unexpectedly"
        );
    }

    /// A helper that exits with no cancel requested is a helper failure, and
    /// logs no warning of its own: the error goes to the caller.
    #[tokio::test]
    async fn helper_exit_without_a_cancel_is_a_helper_error() {
        let mut s = setup(CancelMethod::Terminate, None);
        helper_exits_after(
            &mut s,
            &[serde_json::json!({"pid": 7})],
            Duration::from_millis(10),
        );
        testing_logger::setup();
        let err = try_run(&mut s, Some(&HelperRunGate::new()), &Default::default())
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Cross-user helper error: Helper process closed stdout unexpectedly"
        );
        assert_eq!(captured_warnings(), Vec::<String>::new());
    }
}

#[cfg(test)]
mod relay_helper_responses_tests {
    //! [`relay_helper_responses`], the reader thread's body on both
    //! platforms, over in-memory helper output.
    use super::*;

    /// What the reader sends for `output`, until the stream ends.
    fn relay(output: &[u8]) -> Vec<Result<serde_json::Value, String>> {
        let (tx, mut rx) = response_channel();
        relay_helper_responses(output, &tx);
        drop(tx);
        let mut sent = Vec::new();
        while let Ok(r) = rx.try_recv() {
            sent.push(r.map_err(|e| e.to_string()));
        }
        sent
    }

    #[test]
    fn whole_lines_are_parsed_responses() {
        assert_eq!(
            relay(b"{\"pid\":7}\n{\"exited\":0}\n"),
            [
                Ok(serde_json::json!({"pid": 7})),
                Ok(serde_json::json!({"exited": 0}))
            ]
        );
    }

    /// A helper that exits partway through a line ends the stream there, as
    /// EOF does, instead of sending a parse error.
    #[test]
    fn a_final_line_with_no_newline_ends_the_stream() {
        assert_eq!(
            relay(b"{\"pid\":7}\n{\"out\":\"par"),
            [Ok(serde_json::json!({"pid": 7}))]
        );
    }

    /// A torn line one byte under the limit, the longest a real helper's
    /// `out` response can be torn to (its `fit_out_payload` keeps the whole
    /// line, newline included, within the limit), also ends the stream
    /// rather than counting as an over-long line.
    #[test]
    fn a_torn_line_just_under_the_limit_ends_the_stream() {
        let mut output = b"{\"out\":\"".to_vec();
        output.resize(MAX_RESPONSE_LINE_LENGTH - 1, b'x');
        assert_eq!(relay(&output), []);
    }

    /// A whole response whose newline the helper didn't write before it
    /// exited is still sent.
    #[test]
    fn a_whole_final_response_with_no_newline_is_sent() {
        assert_eq!(
            relay(b"{\"pid\":7}\n{\"exited\":0}"),
            [
                Ok(serde_json::json!({"pid": 7})),
                Ok(serde_json::json!({"exited": 0}))
            ]
        );
    }

    #[test]
    fn a_malformed_whole_line_is_a_parse_error() {
        assert_eq!(
            relay(b"{\"out\":\"par\n{\"exited\":0}\n"),
            [
                Err("Cross-user helper error: parse error: EOF while parsing a string at line 1 column 11".to_string()),
                Ok(serde_json::json!({"exited": 0}))
            ]
        );
    }

    #[test]
    fn a_line_over_the_limit_is_an_error_and_is_skipped() {
        let mut output = vec![b'x'; MAX_RESPONSE_LINE_LENGTH + 10];
        output.extend_from_slice(b"\n{\"exited\":0}\n");
        assert_eq!(
            relay(&output),
            [
                Err(format!(
                    "Cross-user helper error: response line exceeds {MAX_RESPONSE_LINE_LENGTH} byte limit"
                )),
                Ok(serde_json::json!({"exited": 0}))
            ]
        );
    }
}

#[cfg(all(test, unix))]
mod torn_line_after_cancel_tests {
    //! [`run_via_helper`] over the real [`UnixAsyncHelperReader`], fed by a
    //! shell that stands in for a helper killed while writing a line.
    //!
    //! Unix only, because it needs `sh` and the Unix reader. The Windows
    //! reader's thread runs the same [`relay_helper_responses`], which
    //! `relay_helper_responses_tests` covers on every platform.
    use super::*;

    struct ShellHelper(UnixAsyncHelperReader);

    impl AsyncHelper for ShellHelper {
        fn async_reader(&mut self) -> &mut dyn AsyncHelperReader {
            &mut self.0
        }
        fn send_command(&mut self, _: &serde_json::Value) -> Result<(), SessionError> {
            Ok(())
        }
    }

    async fn run_over(script: &str, cancel: bool) -> Result<ActionState, String> {
        let mut child = std::process::Command::new("sh")
            .args(["-c", script])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let reader = UnixAsyncHelperReader::new(child.stdout.take().unwrap()).unwrap();
        let mut helper = ShellHelper(reader);
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None);
        if cancel {
            cancel_tx.send(None).unwrap();
        }
        let config = crate::subprocess::SubprocessConfig {
            args: vec!["work".into()],
            env_vars: Default::default(),
            working_dir: None,
            timeout: None,
            user: None,
            cancel_method: crate::runner::CancelMethod::Terminate,
            cancel_request_rx: Some(cancel_rx),
            debug_collect_stdout: false,
        };
        let mut filter = crate::action_filter::ActionFilter::new("s", true, false);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let r = run_via_helper(
            &mut helper,
            &config,
            &mut filter,
            "s",
            tx,
            None,
            &Default::default(),
        )
        .await;
        child.wait().unwrap();
        r.map(|r| r.state).map_err(|e| e.to_string())
    }

    /// The real reader counts the responses its thread has queued, and
    /// hands them out without waiting, then reports the closed stdout.
    #[tokio::test]
    async fn queued_responses_are_counted_and_taken_without_waiting() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", r#"printf '{"pid":7}\n{"out":"a"}\n{"exited":0}\n'"#])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut reader = UnixAsyncHelperReader::new(child.stdout.take().unwrap()).unwrap();
        child.wait().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while reader.queued_responses() < 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "the reader thread queued {} of 3 responses",
                reader.queued_responses()
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(reader.queued_responses(), 3);
        for expected in [
            serde_json::json!({"pid": 7}),
            serde_json::json!({"out": "a"}),
            serde_json::json!({"exited": 0}),
        ] {
            match reader.try_next_response() {
                QueuedResponse::Ready(Ok(resp)) => assert_eq!(resp, expected),
                QueuedResponse::Ready(Err(e)) => panic!("error response: {e}"),
                QueuedResponse::Empty => panic!("empty before {expected}"),
                QueuedResponse::Closed => panic!("closed before {expected}"),
            }
        }
        assert_eq!(reader.queued_responses(), 0);
        // The thread ends once it reads EOF, which closes the channel.
        loop {
            match reader.try_next_response() {
                QueuedResponse::Closed => break,
                QueuedResponse::Empty => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the channel never closed"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                QueuedResponse::Ready(r) => panic!("unexpected response: {:?}", r.ok()),
            }
        }
    }

    /// The real reader, with each response it hands out costing
    /// [`SlowReader::COST`] first, as a slow log callback makes each line
    /// cost: more than the reader thread takes to queue one.
    struct SlowReader(UnixAsyncHelperReader);

    impl SlowReader {
        const COST: std::time::Duration = std::time::Duration::from_micros(20);

        fn spend() {
            let start = std::time::Instant::now();
            while start.elapsed() < Self::COST {
                std::hint::spin_loop();
            }
        }
    }

    impl AsyncHelperReader for SlowReader {
        fn next_response(&mut self) -> NextResponseFuture<'_> {
            Box::pin(async {
                let resp = self.0.next_response().await;
                Self::spend();
                resp
            })
        }
        fn queued_responses(&self) -> usize {
            self.0.queued_responses()
        }
        fn try_next_response(&mut self) -> QueuedResponse {
            let resp = self.0.try_next_response();
            if matches!(resp, QueuedResponse::Ready(_)) {
                Self::spend();
            }
            resp
        }
    }

    /// Stands in for a helper whose command floods its output: a cancel
    /// kills the child, and records when it came and how many responses
    /// were queued then. The child `exec`s the flood, so killing it closes
    /// the pipe.
    struct FloodingShellHelper {
        reader: SlowReader,
        child: std::process::Child,
        start: std::time::Instant,
        cancel: Option<(std::time::Duration, usize)>,
    }

    impl AsyncHelper for FloodingShellHelper {
        fn async_reader(&mut self) -> &mut dyn AsyncHelperReader {
            &mut self.reader
        }
        fn send_command(&mut self, cmd: &serde_json::Value) -> Result<(), SessionError> {
            if cmd.get("command").is_none() && self.cancel.is_none() {
                self.cancel = Some((self.start.elapsed(), self.reader.queued_responses()));
                let _ = self.child.kill();
            }
            Ok(())
        }
    }

    /// Over the real reader, with each response costing more to handle
    /// than the reader thread takes to queue it, the queue grows during a
    /// flood, and the timeout's cancel is still written within 500 ms of
    /// the timeout: the drain before it handles at most
    /// [`PRE_CANCEL_RESPONSE_LIMIT`] responses.
    #[tokio::test]
    async fn real_reader_flood_writes_the_timeout_cancel_on_time() {
        let timeout = std::time::Duration::from_millis(500);
        let mut child = std::process::Command::new("sh")
            .args([
                "-c",
                r#"exec yes '{"out":"yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy"}'"#,
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let reader = UnixAsyncHelperReader::new(child.stdout.take().unwrap()).unwrap();
        let mut helper = FloodingShellHelper {
            reader: SlowReader(reader),
            child,
            start: std::time::Instant::now(),
            cancel: None,
        };
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(None);
        let config = crate::subprocess::SubprocessConfig {
            args: vec!["work".into()],
            env_vars: Default::default(),
            working_dir: None,
            timeout: Some(timeout),
            user: None,
            cancel_method: crate::runner::CancelMethod::Terminate,
            cancel_request_rx: Some(cancel_rx),
            debug_collect_stdout: false,
        };
        let mut filter = crate::action_filter::ActionFilter::new("s", true, false);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let r = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            run_via_helper(
                &mut helper,
                &config,
                &mut filter,
                "s",
                tx,
                None,
                &Default::default(),
            ),
        )
        .await;
        let _ = helper.child.kill();
        let _ = helper.child.wait();
        let r = r.expect("the action must end once its cancel kills the flood");
        assert_eq!(r.map(|r| r.state).ok(), Some(ActionState::Timeout));
        let (cancel_at, _) = helper.cancel.expect("the timeout writes a cancel");
        assert!(
            cancel_at < timeout + std::time::Duration::from_millis(500),
            "the cancel came {cancel_at:?} after the start, for a {timeout:?} timeout"
        );
    }

    const TORN: &str = r#"printf '{"pid":7}\n'; sleep 0.2; printf '{"out":"par'"#;

    #[tokio::test]
    async fn a_torn_last_line_after_a_cancel_is_canceled() {
        assert_eq!(run_over(TORN, true).await, Ok(ActionState::Canceled));
    }

    #[tokio::test]
    async fn a_torn_last_line_without_a_cancel_is_a_helper_error() {
        assert_eq!(
            run_over(TORN, false).await,
            Err("Cross-user helper error: Helper process closed stdout unexpectedly".to_string())
        );
    }
}

#[cfg(all(test, windows))]
mod windows_reader_tests {
    //! [`WindowsAsyncHelperReader`] over a file standing in for the helper's
    //! stdout pipe: its thread reads to EOF, as at a closed pipe.
    use super::*;

    /// The Windows reader counts the responses its thread has queued, and
    /// hands them out without waiting, then reports the closed stdout.
    #[tokio::test]
    async fn queued_responses_are_counted_and_taken_without_waiting() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("stdout");
        std::fs::write(&path, b"{\"pid\":7}\n{\"out\":\"a\"}\n{\"exited\":0}\n").unwrap();
        let mut reader = WindowsAsyncHelperReader::new(std::fs::File::open(&path).unwrap());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while reader.queued_responses() < 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "the reader thread queued {} of 3 responses",
                reader.queued_responses()
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(reader.queued_responses(), 3);
        for expected in [
            serde_json::json!({"pid": 7}),
            serde_json::json!({"out": "a"}),
            serde_json::json!({"exited": 0}),
        ] {
            match reader.try_next_response() {
                QueuedResponse::Ready(Ok(resp)) => assert_eq!(resp, expected),
                QueuedResponse::Ready(Err(e)) => panic!("error response: {e}"),
                QueuedResponse::Empty => panic!("empty before {expected}"),
                QueuedResponse::Closed => panic!("closed before {expected}"),
            }
        }
        assert_eq!(reader.queued_responses(), 0);
        loop {
            match reader.try_next_response() {
                QueuedResponse::Closed => break,
                QueuedResponse::Empty => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the channel never closed"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                QueuedResponse::Ready(r) => panic!("unexpected response: {:?}", r.ok()),
            }
        }
    }
}

#[cfg(test)]
mod cancel_line_tests {
    use super::helper_cancel_line;
    use crate::helper_protocol::{CancelMethod as WireMethod, Command};
    use crate::runner::CancelMethod;
    use std::time::Duration;

    const TOKEN: &str = "AbCdEfGhIjKlMnOpQrStUv";

    /// What the helper must receive: `None` for TERMINATE, `Some(n)` for
    /// NOTIFY_THEN_TERMINATE with `n` seconds.
    type Wire = Option<u64>;

    fn ntt(d: Duration) -> CancelMethod {
        CancelMethod::NotifyThenTerminate { terminate_delay: d }
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// The full matrix: each method (Terminate, and NotifyThenTerminate with
    /// 0 s, a sub-second, and n s), without a time limit and with one that
    /// is zero, sub-second, smaller, equal and larger.
    fn matrix() -> Vec<(CancelMethod, Option<Duration>, Wire)> {
        vec![
            // Terminate ignores the time limit.
            (CancelMethod::Terminate, None, None),
            (CancelMethod::Terminate, Some(secs(0)), None),
            (CancelMethod::Terminate, Some(ms(500)), None),
            (CancelMethod::Terminate, Some(secs(5)), None),
            (CancelMethod::Terminate, Some(secs(600)), None),
            // A zero grace has nothing to notify for.
            (ntt(secs(0)), None, None),
            (ntt(secs(0)), Some(secs(0)), None),
            (ntt(secs(0)), Some(secs(5)), None),
            // A sub-second grace truncates to zero whole seconds.
            (ntt(ms(999)), None, None),
            (ntt(ms(999)), Some(ms(500)), None),
            (ntt(ms(999)), Some(ms(999)), None),
            (ntt(ms(999)), Some(secs(5)), None),
            // n s, truncated: 10.9 s goes out as 10.
            (ntt(secs(10)), None, Some(10)),
            (ntt(ms(10_900)), None, Some(10)),
            (ntt(secs(10)), Some(secs(0)), None),
            (ntt(secs(10)), Some(ms(500)), None),
            (ntt(secs(10)), Some(ms(1500)), Some(1)),
            (ntt(secs(10)), Some(secs(3)), Some(3)),
            (ntt(secs(10)), Some(secs(10)), Some(10)),
            (ntt(secs(10)), Some(secs(60)), Some(10)),
        ]
    }

    #[test]
    fn helper_cancel_line_matrix_exact_json() {
        for (method, limit, wire) in matrix() {
            let line = helper_cancel_line(Some(TOKEN), &method, limit);
            let expected = match wire {
                None => format!(r#"{{"token":"{TOKEN}","cancel":"TERMINATE"}}"#),
                Some(n) => format!(
                    r#"{{"token":"{TOKEN}","cancel":"NOTIFY_THEN_TERMINATE","notifyPeriodInSeconds":{n}}}"#
                ),
            };
            assert_eq!(line, expected, "{method} with time_limit {limit:?}");
        }
    }

    #[test]
    fn helper_cancel_line_without_token_omits_the_field() {
        assert_eq!(
            helper_cancel_line(None, &CancelMethod::Terminate, None),
            r#"{"cancel":"TERMINATE"}"#
        );
        assert_eq!(
            helper_cancel_line(None, &ntt(secs(7)), None),
            r#"{"cancel":"NOTIFY_THEN_TERMINATE","notifyPeriodInSeconds":7}"#
        );
    }

    /// Every line the builder produces parses with the helper's own
    /// deserializer (`helper/src/protocol.rs`) into the expected
    /// `Command::Cancel`, carrying the token.
    #[test]
    fn helper_cancel_line_round_trips_through_helper_protocol() {
        for (method, limit, wire) in matrix() {
            let line = helper_cancel_line(Some(TOKEN), &method, limit);
            let cmd: Command = serde_json::from_str(&line)
                .unwrap_or_else(|e| panic!("helper rejected {line}: {e}"));
            match (cmd, wire) {
                (
                    Command::Cancel {
                        token,
                        method: WireMethod::Terminate,
                    },
                    None,
                ) => assert_eq!(token, TOKEN),
                (
                    Command::Cancel {
                        token,
                        method:
                            WireMethod::NotifyThenTerminate {
                                notify_period_in_seconds,
                            },
                    },
                    Some(n),
                ) => {
                    assert_eq!(token, TOKEN);
                    assert_eq!(notify_period_in_seconds, n, "{line}");
                }
                (other, _) => panic!(
                    "{method} with time_limit {limit:?}: {line} parsed as {other:?}, \
                     expected {wire:?}"
                ),
            }
        }
        // Without a token the helper still parses it (as an empty token,
        // which its constant-time check then rejects).
        let cmd: Command =
            serde_json::from_str(&helper_cancel_line(None, &CancelMethod::Terminate, None))
                .unwrap();
        assert_eq!(cmd.token(), "");
    }
}

#[cfg(test)]
mod token_tests {
    use super::*;

    #[test]
    fn token_is_22_chars_from_url_safe_alphabet() {
        for _ in 0..100 {
            let t = generate_auth_token().unwrap();
            assert_eq!(
                t.len(),
                AUTH_TOKEN_LEN,
                "token should be {AUTH_TOKEN_LEN} chars",
            );
            assert!(t.is_ascii(), "token must be ASCII");
            for c in t.bytes() {
                assert!(
                    AUTH_TOKEN_ALPHABET.contains(&c),
                    "token contains non-alphabet byte: {c:#x}",
                );
            }
        }
    }

    #[test]
    fn generated_tokens_differ() {
        // This could technically collide, but the probability over two
        // 128-bit draws is astronomically small. If this ever flakes, the
        // CSPRNG is broken.
        let a = generate_auth_token().unwrap();
        let b = generate_auth_token().unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn augment_with_token_inserts_token() {
        let cmd = serde_json::json!({"command": "echo", "args": ["hi"]});
        let out = augment_with_token(&cmd, "T-O-K-E-N").unwrap();
        assert_eq!(out.get("token").and_then(|v| v.as_str()), Some("T-O-K-E-N"),);
        assert_eq!(out.get("command").and_then(|v| v.as_str()), Some("echo"));
    }

    #[test]
    fn augment_rejects_non_object() {
        let err = augment_with_token(&serde_json::json!("shutdown"), "tok").unwrap_err();
        assert!(err.to_string().contains("must be a JSON object"));
    }

    #[test]
    fn augment_overrides_caller_supplied_token() {
        // augment_with_token is the sole owner of the "token" field on
        // outgoing commands — a caller-supplied one must be overwritten
        // so callers can't accidentally (or intentionally) poison it.
        let cmd = serde_json::json!({"token": "bad", "command": "x"});
        let out = augment_with_token(&cmd, "good").unwrap();
        assert_eq!(
            out.get("token").and_then(|v| v.as_str()),
            Some("good"),
            "augment_with_token must not let the caller override the token",
        );
    }
}

#[cfg(test)]
mod request_line_tests {
    //! [`encode_request_line`] against the helper's own reader
    //! (`helper/src/request_line.rs`) and parser (`helper/src/protocol.rs`).
    use super::*;
    use crate::helper_request_line::{read_request_line, RequestLine};

    const TOKEN: &str = "AbCdEfGhIjKlMnOpQrStUv";

    /// A Run whose single argument is `arg_len` bytes of `a`.
    fn run(arg_len: usize) -> serde_json::Value {
        serde_json::json!({
            "command": "echo",
            "args": ["a".repeat(arg_len)],
            "env": {"K": "v"},
            "cwd": "/w",
        })
    }

    /// The argument length that makes [`run`]'s line exactly `len` bytes.
    fn arg_len_for(len: usize) -> usize {
        len - encode_request_line(&run(0), TOKEN).unwrap().len()
    }

    /// What the helper's reader makes of `line` at its request limit.
    fn helper_reads(line: &[u8]) -> RequestLine {
        let mut reader = std::io::BufReader::new(line);
        let mut buf = Vec::new();
        read_request_line(&mut reader, &mut buf, MAX_REQUEST_LINE_LENGTH).unwrap()
    }

    /// A line under the limit is the command, with the token, as one JSON
    /// line that the helper parses back into the same Run.
    #[test]
    fn a_line_is_the_command_with_its_token() {
        let line = encode_request_line(&run(3), TOKEN).unwrap();
        let mut expected =
            serde_json::to_vec(&augment_with_token(&run(3), TOKEN).unwrap()).unwrap();
        expected.push(b'\n');
        assert_eq!(line, expected);
        assert_eq!(line.last(), Some(&b'\n'));
        assert_eq!(line.iter().filter(|&&b| b == b'\n').count(), 1);
        match serde_json::from_slice::<crate::helper_protocol::Command>(&line).unwrap() {
            crate::helper_protocol::Command::Run { token, run } => {
                assert_eq!(token, TOKEN);
                assert_eq!(run.command, "echo");
                assert_eq!(run.args, vec!["aaa"]);
                assert_eq!(run.env.get("K").map(String::as_str), Some("v"));
                assert_eq!(run.cwd, "/w");
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }

    /// The session and the helper agree on the limit to the byte: a line of
    /// exactly `MAX_REQUEST_LINE_LENGTH` bytes, newline included, is
    /// encoded and read whole; one byte more is refused by both.
    #[test]
    fn the_session_and_the_helper_agree_on_the_limit() {
        let at = arg_len_for(MAX_REQUEST_LINE_LENGTH);
        let line = encode_request_line(&run(at), TOKEN).unwrap();
        assert_eq!(line.len(), MAX_REQUEST_LINE_LENGTH);
        assert_eq!(helper_reads(&line), RequestLine::Line);

        let err = encode_request_line(&run(at + 1), TOKEN).unwrap_err();
        assert!(
            matches!(err, SessionError::SubprocessStart { .. }),
            "{err:?}"
        );
        let mut over = line.clone();
        over.insert(0, b' ');
        assert_eq!(over.len(), MAX_REQUEST_LINE_LENGTH + 1);
        assert_eq!(helper_reads(&over), RequestLine::TooLong);
    }

    /// The error for a Run over the limit names the command and the sizes
    /// of its parts.
    #[test]
    fn a_run_over_the_limit_names_what_is_too_big() {
        let arg_len = arg_len_for(MAX_REQUEST_LINE_LENGTH) + 1;
        let err = encode_request_line(&run(arg_len), TOKEN).unwrap_err();
        let command_and_args = "\"echo\"".len() + format!("[\"{}\"]", "a".repeat(arg_len)).len();
        assert_eq!(
            err.to_string(),
            format!(
                "Failed to start subprocess 'echo': the request to the cross-user helper is \
                 8388609 bytes, over its limit of 8388608 bytes: the command and its arguments \
                 take {command_and_args} bytes, and its environment of 1 variable takes 9 bytes"
            )
        );
    }

    /// The environment is counted as it is sent, escapes included, so a
    /// request over the limit because of its environment says so.
    #[test]
    fn an_environment_over_the_limit_is_named() {
        let cmd = serde_json::json!({
            "command": "true",
            "args": [],
            "env": {"A": "\u{1}".repeat(MAX_REQUEST_LINE_LENGTH / 6), "B": "x"},
            "cwd": "/w",
        });
        let env_len = serde_json::to_vec(&cmd["env"]).unwrap().len();
        assert!(env_len > MAX_REQUEST_LINE_LENGTH);
        let err = encode_request_line(&cmd, TOKEN).unwrap_err();
        let message = err.to_string();
        assert!(
            message.ends_with(&format!(
                "the command and its arguments take 8 bytes, and its environment of 2 \
                 variables takes {env_len} bytes"
            )),
            "{message}"
        );
    }

    /// Any other command over the limit is a helper communication error.
    /// (The session's Cancel and Shutdown lines are under 150 bytes.)
    #[test]
    fn another_command_over_the_limit_is_a_communication_error() {
        let cmd = serde_json::json!({"shutdown": true, "pad": "a".repeat(MAX_REQUEST_LINE_LENGTH)});
        let err = encode_request_line(&cmd, TOKEN).unwrap_err();
        let SessionError::HelperCommunication(message) = err else {
            panic!("expected HelperCommunication, got {err:?}");
        };
        assert!(
            message.starts_with("the request to the cross-user helper is ")
                && message.ends_with(" bytes, over its limit of 8388608 bytes"),
            "{message}"
        );
    }

    /// The session's own Cancel lines (the raw `cancel_writer` line and the
    /// one `send_command` writes) and its Shutdown line fit the helper's
    /// run-time limit, the one the Unix runner reads a Cancel with.
    #[test]
    fn cancel_and_shutdown_lines_fit_the_run_time_limit() {
        use crate::helper_request_line::MAX_RUN_TIME_LINE_LENGTH;
        let longest = crate::runner::CancelMethod::NotifyThenTerminate {
            terminate_delay: std::time::Duration::from_secs(u64::MAX),
        };
        let raw = format!("{}\n", helper_cancel_line(Some(TOKEN), &longest, None)).into_bytes();
        let sent: serde_json::Value =
            serde_json::from_str(&helper_cancel_line(None, &longest, None)).unwrap();
        let sent = encode_request_line(&sent, TOKEN).unwrap();
        let shutdown = encode_request_line(&serde_json::json!({"shutdown": true}), TOKEN).unwrap();
        for line in [raw, sent, shutdown] {
            assert!(line.len() < 150, "{}", String::from_utf8_lossy(&line));
            assert!(line.len() <= MAX_RUN_TIME_LINE_LENGTH);
        }
    }
}
