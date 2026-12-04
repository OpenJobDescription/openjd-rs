// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Windows implementation of the helper runner.
//!
//! Spawns a child process with CREATE_NEW_PROCESS_GROUP, reads raw chunks of
//! its stdout and stderr on background threads, frames them into lines on the
//! runner thread, and handles cancel commands via a channel from main.
//!
//! When the helper is configured with a [`JobObject`], every workload is
//! also assigned to the job. This is technically redundant — Windows
//! already associates new child processes with every Job Object their
//! parent belongs to — but keeping the explicit `assign_process` call
//! gives us a clear failure signal if the workload was launched with
//! `CREATE_BREAKAWAY_FROM_JOB` for any reason in the future.

use super::job_object::JobObject;
use super::protocol::{send, CancelMethod, Response, RunCommand};
use super::runner_common::OUTPUT_DRAIN_AFTER_COMMAND_EXIT;
use crate::framer::{fit_out_payload, LineFramer};
// The helper can't log, so it ignores the returned kill outcomes. See
// specs/sessions/subprocess.md § Logging skipped kills.
use crate::process_tree_win::{kill_process_tree, process_creation_time};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;

/// Queue slots shared by the stdout and stderr reader threads. Bounds the
/// worst-case aggregate queue at 256 chunks of at most 8 KiB each, 2 MiB,
/// while staying far above what the 50 ms consumer poll drains per tick in
/// normal operation.
const OUT_QUEUE_CHUNKS: usize = 256;

/// Run a command, receiving cancel signals from the provided channel.
///
/// Architecture:
/// - Background threads read child stdout + stderr and send raw chunks via channel
/// - Main thread frames the chunks into lines and sends them as `Out` responses
/// - Cancel signals arrive via `cancel_rx` from the stdin reader in main.rs
///
/// If `job` is `Some`, the spawned workload is explicitly assigned to it.
/// In practice the workload would already inherit the helper's job, but
/// the explicit assignment makes the invariant testable.
pub fn run_command(
    cmd: &RunCommand,
    cancel_rx: &mpsc::Receiver<CancelMethod>,
    job: Option<&JobObject>,
) -> Result<i32, String> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use windows::Win32::Foundation::HANDLE;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;

    let command = locate_executable(&cmd.command, &cmd.env, &cmd.cwd)?;

    let mut child = Command::new(&command)
        .args(&cmd.args)
        .envs(&cmd.env)
        .current_dir(&cmd.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map_err(|e| e.to_string())?;

    let child_pid = child.id();

    // Defence in depth: ensure the workload is in the helper's job
    // object. New processes inherit job membership from their parent on
    // Windows 8+, so this is normally already true. We re-assert it to
    // surface a clear error if anything ever flips that default (e.g. a
    // future `CREATE_BREAKAWAY_FROM_JOB` flag) and to make the test
    // `test_helper_crash_during_execution_windows` deterministic.
    if let Some(job) = job {
        let raw: HANDLE = HANDLE(child.as_raw_handle() as *mut _);
        if let Err(e) = job.assign_process(raw) {
            // Don't fail the run on this — log and continue. The workload
            // is still functional; we just lose the cleanup guarantee.
            eprintln!("openjd_helper: {e}");
        }
    }

    send(&Response::Pid { pid: child_pid });

    let child_stdout = child.stdout.take().unwrap();
    let child_stderr = child.stderr.take().unwrap();

    // Background threads read raw chunks of child output and send them over a
    // bounded channel; this thread frames them into lines. Framing here, rather
    // than in the reader threads, lets a trailing newline-less line be flushed
    // when the action ends while a descendant still holds the pipe open. The
    // bound restores the backpressure the Unix runner gets for free (frame +
    // emit in one loop): when the parent drains our stdout slowly, the queue
    // fills, the reader threads park in `send`, and the child blocks on its
    // full pipe instead of growing host memory.
    let (out_tx, out_rx) = mpsc::sync_channel::<(Stream, Vec<u8>)>(OUT_QUEUE_CHUNKS);

    let tx1 = out_tx.clone();
    let stdout_thread =
        std::thread::spawn(move || forward_child_output(child_stdout, Stream::Stdout, tx1));

    let tx2 = out_tx.clone();
    let stderr_thread =
        std::thread::spawn(move || forward_child_output(child_stderr, Stream::Stderr, tx2));

    drop(out_tx);

    let mut framers = [LineFramer::new(), LineFramer::new()];
    let emit_chunk = |framers: &mut [LineFramer; 2], stream: Stream, chunk: &[u8]| {
        framers[stream as usize].push(chunk, &mut |line| {
            send(&Response::Out {
                out: to_payload(&line),
            })
        });
    };
    let finish_framers = |framers: &mut [LineFramer; 2]| {
        for framer in framers.iter_mut() {
            framer.finish(&mut |line| {
                send(&Response::Out {
                    out: to_payload(&line),
                })
            });
        }
    };

    // The command and its output can finish in either order, each followed by a
    // bounded wait for the other. Cancel requests are serviced throughout:
    // - output EOF first: `eof_deadline` bounds the wait for the command to exit,
    //   then its tree is terminated;
    // - command exit first: `command_exit_deadline` bounds how long output is
    //   drained from descendants that inherited a pipe. A notify period still
    //   pending when the action ends continues as a detached escalation.
    //
    // Kills pass the creation time read at spawn as the root identity, so they
    // still find the command's descendants after the command itself has exited.
    let root_identity = process_creation_time(child_pid);
    let mut escalation_deadline: Option<std::time::Instant> = None;
    let mut tree_killed = false;
    let mut command_exit_status = None;
    let mut command_exit_deadline: Option<std::time::Instant> = None;
    let mut readers_finished = false;
    let mut eof_deadline: Option<std::time::Instant> = None;
    loop {
        // Check for cancel (non-blocking)
        if let Ok(method) = cancel_rx.try_recv() {
            match handle_cancel(child_pid, root_identity, &method) {
                Some(deadline) => escalation_deadline = Some(deadline),
                None => tree_killed = true,
            }
        }

        // If a soft signal was sent and the grace window expired, escalate.
        if escalation_deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
            kill_process_tree(child_pid, root_identity);
            escalation_deadline = None;
            tree_killed = true;
        }

        // Command exit, not pipe closure, ends the action. A background descendant can
        // inherit either pipe and keep the reader threads blocked after this process exits.
        if command_exit_status.is_none() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    command_exit_status = Some(status);
                    command_exit_deadline =
                        Some(std::time::Instant::now() + OUTPUT_DRAIN_AFTER_COMMAND_EXIT);
                }
                Ok(None) => {}
                Err(e) => return Err(e.to_string()),
            }
        }

        if command_exit_status.is_some() {
            // The action ends once the command's output settled: both pipes at EOF, or
            // the drain deadline while a descendant still holds one. A notify period
            // still pending at that point continues as a detached escalation, as the
            // same-user path's delayed terminate does. Past the drain deadline the
            // reader threads stay blocked and are detached below; they exit when that
            // descendant closes the pipe or next tries to send.
            let drain_over =
                command_exit_deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline);
            if readers_finished || drain_over {
                if let Some(deadline) = escalation_deadline {
                    spawn_detached_escalation(child_pid, root_identity, deadline);
                }
                break;
            }
        }

        if !tree_killed
            && escalation_deadline.is_none()
            && eof_deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline)
        {
            // The command closed its output but is still running past the grace
            // period, with no notify period pending. Terminate its tree rather than
            // wait for it indefinitely.
            kill_process_tree(child_pid, root_identity);
            tree_killed = true;
        }

        if readers_finished {
            // Nothing left to read; wait for the command exit with cancel polling.
            std::thread::sleep(std::time::Duration::from_millis(50));
            continue;
        }

        // Read output with a short timeout so cancel and command exit remain responsive.
        match out_rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok((stream, chunk)) => emit_chunk(&mut framers, stream, &chunk),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                readers_finished = true;
                if command_exit_status.is_none() {
                    eof_deadline =
                        Some(std::time::Instant::now() + OUTPUT_DRAIN_AFTER_COMMAND_EXIT);
                }
            }
        }
    }

    finish_framers(&mut framers);

    let status = match command_exit_status {
        Some(status) => status,
        None => child.wait().map_err(|e| e.to_string())?,
    };
    let exit_code = status.code().unwrap_or(-1);

    if readers_finished {
        let _ = stdout_thread.join();
        let _ = stderr_thread.join();
    }

    Ok(exit_code)
}

/// Which child pipe a chunk came from; indexes the runner's per-stream framers.
#[derive(Clone, Copy)]
enum Stream {
    Stdout = 0,
    Stderr = 1,
}

/// Forward raw chunks of `reader` to `tx` until EOF or a read error.
///
/// Blocking 8 KiB reads on this dedicated thread are fine. Aggregate memory is
/// bounded by the sync channel: `send` parks this thread when the queue is full,
/// so a slow consumer backpressures into the child's pipe instead of growing
/// the queue. A dropped receiver ends the thread.
fn forward_child_output<R: Read>(
    mut reader: R,
    stream: Stream,
    tx: mpsc::SyncSender<(Stream, Vec<u8>)>,
) {
    let mut buf = [0u8; 8 * 1024];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => return, // EOF
            Ok(n) => n,
            // A signal can interrupt the read mid-call; retry rather than end the stream.
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return, // a read error ends the stream like EOF
        };
        if tx.send((stream, buf[..n].to_vec())).is_err() {
            return; // receiver dropped
        }
    }
}

/// Turn one framed line into an `Out` payload. Strips only the CRLF's trailing
/// `\r` (the framer keeps it; only `\n` ends a line), not all trailing
/// whitespace like the Unix runner's `trim_end`, then caps the result at the
/// 128 KiB response limit via [`fit_out_payload`], matching Unix's bound.
fn to_payload(line: &str) -> String {
    let stripped = line.strip_suffix('\r').unwrap_or(line);
    fit_out_payload(stripped).to_string()
}

/// Kill the command's process tree at `deadline` from a detached thread.
///
/// Used when an action ends while a notify period is still pending: the remaining
/// tree keeps its notify period, and the helper delivers the escalation without
/// holding the action open, provided it is still running at the deadline. A
/// helper shutdown before then ends this thread with the process and leaves the
/// tree alone, as the same-user `spawn_delayed_terminate` task does when its
/// runtime is dropped.
///
/// By the time the thread fires, `run_command` has returned and dropped its
/// `Child`, so nothing pins the PID: without a creation time read at spawn the
/// tree is not walked at all, as in the same-user `spawn_delayed_terminate`
/// (the helper can't log the skip; see specs/sessions/subprocess.md § Root
/// identity).
fn spawn_detached_escalation(
    child_pid: u32,
    root_identity: Option<u64>,
    deadline: std::time::Instant,
) {
    let Some(root_ct) = root_identity else {
        return;
    };
    std::thread::spawn(move || {
        std::thread::sleep(deadline.saturating_duration_since(std::time::Instant::now()));
        kill_process_tree(child_pid, Some(root_ct));
    });
}

/// Handle a cancel request. Returns an escalation deadline for soft signals
/// (the caller must force-kill if the tree is still alive after this instant);
/// `None` means the tree was killed. `root_identity` is the creation time read
/// at spawn, which lets a kill find the command's descendants after the command
/// has exited.
fn handle_cancel(
    child_pid: u32,
    root_identity: Option<u64>,
    method: &CancelMethod,
) -> Option<std::time::Instant> {
    match method {
        CancelMethod::Terminate => {
            kill_process_tree(child_pid, root_identity);
            None
        }
        CancelMethod::NotifyThenTerminate {
            notify_period_in_seconds,
        } => {
            // Platform-appropriate soft signal
            if !send_ctrl_break(child_pid) {
                // Couldn't even deliver the signal; kill immediately.
                kill_process_tree(child_pid, root_identity);
                None
            } else {
                // Signal delivered — give the child the notify period to exit.
                Some(
                    std::time::Instant::now()
                        + std::time::Duration::from_secs(*notify_period_in_seconds),
                )
            }
        }
    }
}

/// Resolve `command` to an absolute path with canonical Windows search
/// semantics (PATHEXT-aware, earliest PATH directory wins), searching the
/// working directory first: `{cwd};{PATH}`.
///
/// Runs in the helper — i.e. **as the target user** — so it can resolve
/// executables in directories only the target user can read.
///
/// PATH and PATHEXT are each taken from exactly one source, chosen before
/// searching: a key in the action's env vars (case-insensitive) is used
/// exclusively — the helper's own value is never consulted then, even if
/// the search finds nothing. Only when the env map defines no such key at
/// all is the helper's own environment used (the target user's
/// environment block, inherited from `CreateEnvironmentBlock` at spawn).
/// This matches the `.envs()` merge at spawn — an action-supplied value
/// overwrites the inherited one — so resolution always searches with the
/// values the workload actually sees, never a union of the two.
///
/// Absolute paths pass through unchanged (the OS resolves the extension).
/// A not-found result is a hard error with the same message the Python
/// implementation raises — resolving here, before `Command::new`, prevents
/// `CreateProcessW`'s legacy fallback search (application directory, system
/// directories, the helper's own PATH lookup for `.exe` only).
fn locate_executable(
    command: &str,
    env: &std::collections::HashMap<String, String>,
    cwd: &str,
) -> Result<String, String> {
    if std::path::Path::new(command).is_absolute() {
        return Ok(command.to_string());
    }
    let env_var = |name: &str| -> Option<String> {
        env.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    let path_var = env_var("PATH").unwrap_or_else(|| std::env::var("PATH").unwrap_or_default());
    let pathext =
        env_var("PATHEXT").unwrap_or_else(|| std::env::var("PATHEXT").unwrap_or_default());
    let search_path = format!("{cwd};{path_var}");
    match crate::win32_which::locate_in(command, &search_path, &pathext, std::path::Path::new(cwd))
    {
        Some(found) => Ok(found.to_string_lossy().into_owned()),
        None => Err(format!("Could not find executable file: {command}")),
    }
}

/// Send CTRL_BREAK_EVENT to a process.
fn send_ctrl_break(pid: u32) -> bool {
    use windows::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT};
    unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid).is_ok() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framer::MAX_LINE_BYTES;
    use crate::process_tree_win::KillOutcome;

    /// Mirror the runner's per-line transform: frame `chunks` through a fresh
    /// `LineFramer` and apply `to_payload` to every emitted line, flushing the
    /// trailing partial at EOF.
    fn payloads(chunks: &[&[u8]]) -> Vec<String> {
        let mut framer = LineFramer::new();
        let mut out = Vec::new();
        for chunk in chunks {
            framer.push(chunk, &mut |line| out.push(to_payload(&line)));
        }
        framer.finish(&mut |line| out.push(to_payload(&line)));
        out
    }

    /// Drive the real `forward_child_output` over `input` (a `&[u8]` is a
    /// `Read`) and frame its chunks the way the runner does, returning the
    /// payloads the runner would send. Both the stdout and stderr threads call
    /// this one function, so exercising it once covers the framing both
    /// channels receive. Runs single-threaded, so the capacity must exceed the
    /// chunks any one test emits (all emit < 256).
    fn frame_reader(input: &[u8]) -> Vec<String> {
        let (tx, rx) = mpsc::sync_channel::<(Stream, Vec<u8>)>(OUT_QUEUE_CHUNKS);
        forward_child_output(input, Stream::Stdout, tx);
        let mut framer = LineFramer::new();
        let mut out = Vec::new();
        for (_, chunk) in rx.into_iter() {
            framer.push(&chunk, &mut |line| out.push(to_payload(&line)));
        }
        framer.finish(&mut |line| out.push(to_payload(&line)));
        out
    }

    /// Guards CRLF stripping: the framer keeps the `\r` (only `\n` ends a
    /// line), so the runner must drop the single trailing `\r` of each line.
    #[test]
    fn crlf_stripped_from_payload() {
        assert_eq!(
            payloads(&[b"a\r\nb\r\n"]),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    /// Guards that a lone `\r` not at the line end (progress-bar carriage
    /// return) is preserved; only a single trailing `\r` is stripped.
    #[test]
    fn lone_cr_preserved_in_payload() {
        assert_eq!(
            payloads(&[b"p 10%\rp 20%\n"]),
            vec!["p 10%\rp 20%".to_string()]
        );
    }

    /// Guards a `\r` landing exactly on a chunk boundary (chunk ends `\r`,
    /// next chunk starts `\n`): it still frames as one `\r\n` line and strips
    /// to no CR.
    #[test]
    fn cr_on_chunk_boundary_stripped() {
        assert_eq!(payloads(&[b"x\r", b"\n"]), vec!["x".to_string()]);
    }

    /// Guards an empty line via `\r\n`: the framer emits `"\r"`, the runner
    /// strips it to an empty payload.
    #[test]
    fn empty_crlf_line_yields_empty_payload() {
        assert_eq!(payloads(&[b"\r\n"]), vec![String::new()]);
    }

    /// Guards invalid UTF-8 through the reader path: bytes are backslash-
    /// escaped, not errored, and the thread keeps emitting.
    #[test]
    fn invalid_utf8_escaped_not_errored() {
        assert_eq!(frame_reader(b"a\x97b\n"), vec![r"a\x97b".to_string()]);
    }

    /// Guards bounded output: a line over `MAX_LINE_BYTES` yields a single
    /// truncated payload (<= `MAX_LINE_BYTES`) through the Windows reader path.
    #[test]
    fn over_cap_line_truncated_through_reader() {
        let mut input = vec![b'a'; 1024 * 1024];
        input.push(b'\n');
        let out = frame_reader(&input);
        assert_eq!(out.len(), 1, "over-cap line must emit exactly one Out");
        assert!(out[0].len() <= MAX_LINE_BYTES);
    }

    /// Guards that the root itself is killed. `ping` run directly is the
    /// root with no children; it exits 0 if it runs to completion, so exit
    /// code 1 shows `TerminateProcess` reached it. (In the cmd -> ping test
    /// below, cmd would also exit 1 if only ping were killed.)
    #[test]
    fn kill_process_tree_kills_root() {
        let mut child = Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn ping");
        let pid = child.id();
        let outcomes = kill_process_tree(pid, None);
        let status = child.wait().expect("wait ping");
        // The root is killed last; a console host child, if any, comes first.
        assert_eq!(outcomes.last(), Some(&(pid, KillOutcome::Terminated)));
        assert_eq!(status.code(), Some(1), "ping must be terminated");
    }

    /// The PIDs of `parent`'s children in a fresh snapshot whose image name is
    /// `exe` (case-insensitive).
    fn children_named(parent: u32, exe: &str) -> Vec<u32> {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        };
        let mut found = Vec::new();
        // SAFETY: the snapshot handle is ours and closed below; `entry` is a
        // correctly sized PROCESSENTRY32W on this frame.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).expect("snapshot");
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut more = Process32FirstW(snap, &mut entry).is_ok();
            while more {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(260);
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if entry.th32ParentProcessID == parent && name.eq_ignore_ascii_case(exe) {
                    found.push(entry.th32ProcessID);
                }
                more = Process32NextW(snap, &mut entry).is_ok();
            }
            let _ = CloseHandle(snap);
        }
        found
    }

    /// Guards the real tree kill after the PID-reuse validation: the creation
    /// times, the snapshot stamp and the walk must agree on a genuine child
    /// and grandchild, or the validation would prune them and leak the tree.
    /// `cmd /c ping` gives cmd.exe as the child and PING.EXE as the
    /// grandchild; both must end with `TerminateProcess`'s exit code 1.
    #[test]
    fn kill_process_tree_kills_child_and_grandchild() {
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, WaitForSingleObject,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        };
        let mut child = Command::new("cmd")
            .args(["/c", "ping -n 60 127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cmd");
        let root = child.id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let grandchild = loop {
            if let Some(&pid) = children_named(root, "PING.EXE").first() {
                break pid;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                panic!("ping never started under cmd (pid {root})");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        // Holding this handle keeps the grandchild's PID from being reused
        // before its exit code is read.
        // SAFETY: the handle is ours and closed below.
        let gc = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                grandchild,
            )
        }
        .expect("open ping");

        let outcomes = kill_process_tree(root, None);

        let status = child.wait().expect("wait cmd");
        // SAFETY: `gc` is a live handle with SYNCHRONIZE and query rights.
        let (waited, gc_code) = unsafe {
            let waited = WaitForSingleObject(gc, 10_000);
            let mut code = 0u32;
            let _ = GetExitCodeProcess(gc, &mut code);
            let _ = CloseHandle(gc);
            (waited, code)
        };
        assert_eq!(status.code(), Some(1), "cmd must end with exit code 1");
        assert_eq!(waited, WAIT_OBJECT_0, "ping must have exited");
        assert_eq!(gc_code, 1, "ping must be terminated");
        // Leaves are killed first, so the root is last. cmd exits on its own
        // once ping dies, so its terminate may find it already gone.
        assert!(
            outcomes.contains(&(grandchild, KillOutcome::Terminated)),
            "ping must be reported terminated: {outcomes:?}"
        );
        assert!(
            matches!(
                outcomes.last(),
                Some(&(pid, KillOutcome::Terminated | KillOutcome::TerminateFailed)) if pid == root
            ),
            "cmd must be killed last: {outcomes:?}"
        );
    }

    /// Guards stdout/stderr symmetry: both threads route through this one
    /// `forward_child_output` and one per-stream `LineFramer`, so this
    /// shared-path check (lines split on `\n`, CRLF stripped, EOF partial
    /// flushed) is the framing both channels get.
    #[test]
    fn forward_child_output_shared_by_both_channels() {
        assert_eq!(
            frame_reader(b"one\r\ntwo\nthree"),
            vec!["one".to_string(), "two".to_string(), "three".to_string()]
        );
    }
}
