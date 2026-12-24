// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

use super::protocol::{constant_time_eq, send, Command as HelperCommand, Response, RunCommand};
use super::runner_common::OUTPUT_DRAIN_AFTER_COMMAND_EXIT;
use crate::framer::{fit_out_payload, LineFramer};
use crate::request_line::{read_request_line, RequestLine, MAX_RUN_TIME_LINE_LENGTH};
use nix::poll::{poll, PollFd, PollFlags, PollTimeout};
use nix::sys::signal::{killpg, Signal};
use nix::unistd::Pid;
use std::io::BufRead;
use std::os::unix::io::{AsRawFd, BorrowedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus, Stdio};

/// Run a command, reading cancel commands from the provided stdin reader.
/// The stdin reader must be the same one used by main() to avoid buffering conflicts.
///
/// `expected_token` is the raw byte string the main loop verified at startup.
/// Every cancel command read from stdin during the run is verified against it
/// the same way a run command would be; cancels with the wrong token are
/// reported as `{"error":"invalid token"}` and do not affect the running child.
pub fn run_command(
    cmd: &RunCommand,
    stdin_buf: &mut std::io::BufReader<std::io::StdinLock<'_>>,
    expected_token: &str,
) -> Result<i32, String> {
    let mut child = unsafe {
        Command::new(&cmd.command)
            .args(&cmd.args)
            .envs(&cmd.env)
            .current_dir(&cmd.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .pre_exec(|| {
                nix::libc::dup2(1, 2);
                Ok(())
            })
            .process_group(0)
            .spawn()
            .map_err(|e| e.to_string())?
    };

    let child_pid = Pid::from_raw(child.id() as i32);
    send(&Response::Pid { pid: child.id() });

    let child_stdout = child.stdout.take().unwrap();
    let stdin_raw = stdin_buf.get_ref().as_raw_fd();
    let child_raw = child_stdout.as_raw_fd();

    let mut child_buf = std::io::BufReader::new(child_stdout);
    let mut child_killed = false;
    let mut escalation_deadline: Option<std::time::Instant> = None;
    let mut command_exit_status: Option<ExitStatus> = None;
    let mut command_exit_deadline: Option<std::time::Instant> = None;
    // Set once child stdout reached EOF or hung up. The loop then polls only stdin, so a
    // cancel still reaches a command that closed its output and kept running. Output EOF
    // alone does not terminate the command: it runs until it exits or a cancel arrives.
    // The parent sends a cancel when the action times out.
    let mut stdout_done = false;

    // A bounded framer rather than read_line: non-UTF-8 does not abort the run,
    // per-line memory is bounded, and cancel is not starved by a blocking read.
    let mut framer = LineFramer::new();
    // Single emit path for all read sites: trim_end drops trailing whitespace;
    // fit_out_payload holds Response::Out within the 128 KiB response limit.
    let mut emit_out = |line: String| {
        let trimmed = line.trim_end();
        send(&Response::Out {
            out: fit_out_payload(trimmed).to_string(),
        });
    };

    loop {
        if let Some(status) = command_exit_status {
            // The action ends once the command's output settled: EOF, or the drain
            // deadline while a descendant still holds stdout. A notify period still
            // pending at that point continues as a detached escalation, as the
            // same-user path's delayed terminate does.
            let drain_over =
                command_exit_deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline);
            if stdout_done || drain_over {
                if let Some(deadline) = escalation_deadline {
                    spawn_detached_escalation(child_pid, deadline);
                }
                framer.finish(&mut emit_out);
                return Ok(status.code().unwrap_or(-1));
            }
        }
        if let Some(deadline) = escalation_deadline {
            if std::time::Instant::now() >= deadline {
                // Notify period over — escalate now.
                let _ = killpg(child_pid, Signal::SIGKILL);
                child_killed = true;
                escalation_deadline = None;
            }
        }

        // The direct command's exit produces no fd event while a descendant holds
        // stdout, or once stdout is done, so the loop must wake periodically to poll it
        // with try_wait.
        let timeout = PollTimeout::from(poll_timeout_ms(
            child_killed,
            [escalation_deadline, command_exit_deadline],
            std::time::Instant::now(),
        ));

        // Check if the BufReader already has buffered data from a previous
        // read in the main loop. If so, skip poll() — the data is in userspace
        // and poll() on the raw fd won't see it.
        let stdin_has_buffered = !stdin_buf.buffer().is_empty();

        let pollfds = if stdin_has_buffered {
            // Don't poll — we already know stdin has data
            None
        } else {
            // Once child output is finished, only stdin is polled, so cancel commands
            // still reach a command that closed its output and kept running.
            Some(unsafe {
                let mut fds = vec![PollFd::new(
                    BorrowedFd::borrow_raw(stdin_raw),
                    PollFlags::POLLIN,
                )];
                if !stdout_done {
                    fds.push(PollFd::new(
                        BorrowedFd::borrow_raw(child_raw),
                        PollFlags::POLLIN,
                    ));
                }
                let _ = poll(&mut fds, timeout);
                fds
            })
        };

        // Check for cancel on stdin
        let stdin_ready = stdin_has_buffered
            || pollfds.as_ref().is_some_and(|fds| {
                fds[0]
                    .revents()
                    .is_some_and(|r| r.contains(PollFlags::POLLIN))
            });
        if stdin_ready {
            // Capped at MAX_RUN_TIME_LINE_LENGTH, since only a Cancel is
            // acted on here. A line that is too long, unreadable or not a
            // command is dropped without a response: the session ends the
            // action at any `error` response, and the command is still
            // running.
            let mut line = Vec::new();
            if let Ok(RequestLine::Line) =
                read_request_line(stdin_buf, &mut line, MAX_RUN_TIME_LINE_LENGTH)
            {
                if let Ok(parsed_cmd) = serde_json::from_slice::<HelperCommand>(&line) {
                    // Every cancel command must carry the shared token.
                    // Cancels with a wrong/missing token are rejected with an
                    // error response and must not affect the running child.
                    if !constant_time_eq(parsed_cmd.token().as_bytes(), expected_token.as_bytes()) {
                        send(&Response::Error {
                            error: "invalid token".into(),
                        });
                    } else if let HelperCommand::Cancel { method, .. } = parsed_cmd {
                        match method {
                            super::protocol::CancelMethod::Terminate => {
                                let _ = killpg(child_pid, Signal::SIGKILL);
                                child_killed = true;
                            }
                            super::protocol::CancelMethod::NotifyThenTerminate {
                                notify_period_in_seconds,
                            } => {
                                let _ = killpg(child_pid, Signal::SIGTERM);
                                escalation_deadline = Some(
                                    std::time::Instant::now()
                                        + std::time::Duration::from_secs(notify_period_in_seconds),
                                );
                            }
                        }
                    }
                    // Run/Shutdown lines received mid-run are ignored here —
                    // only Cancel is meaningful inside the runner.
                }
            }
        }

        // Check for child output (only if we actually polled)
        if !stdout_done
            && pollfds.as_ref().is_some_and(|fds| {
                fds[1]
                    .revents()
                    .is_some_and(|r| r.contains(PollFlags::POLLIN))
            })
        {
            // Non-blocking: one fill_buf per POLLIN, framed, then back to
            // poll() so cancel is never starved by a partial line.
            let data = match child_buf.fill_buf() {
                Ok(d) => d,
                // EINTR: retry via the poll loop, matching read_line's old behavior.
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            };
            if data.is_empty() {
                // EOF: flush the partial line. The direct command's exit, not EOF,
                // ends the action; the loop keeps polling it and servicing cancel.
                framer.finish(&mut emit_out);
                stdout_done = true;
                continue;
            }
            let n = data.len();
            framer.push(data, &mut emit_out);
            child_buf.consume(n);
        }

        // Check for child stdout closed (only if we actually polled)
        if !stdout_done
            && pollfds.as_ref().is_some_and(|fds| {
                fds[1]
                    .revents()
                    .is_some_and(|r| r.intersects(PollFlags::POLLHUP | PollFlags::POLLERR))
            })
        {
            // Drain buffered output through the framer, then flush the partial
            // line. POLLHUP fires only after all writers closed, so EOF is
            // guaranteed and this loop terminates.
            // POLLERR can also enter this path and does not imply all writers
            // closed; the drain stops on EOF or a read error either way.
            drain_child_output(&mut child_buf, &mut framer, &mut emit_out);
            framer.finish(&mut emit_out);
            stdout_done = true;
            continue;
        }

        // After a hard kill (Terminate or the escalation), poll for the child's exit
        // even without fd events, then drain and return. An exit after a notify is
        // recorded below like any other exit: the remaining group keeps its notify
        // period, the loop head ends the action at EOF or the drain deadline, and the
        // escalation fires at its deadline, in the loop or detached, as in the same-user
        // path and the Windows runner.
        if command_exit_status.is_none() && child_killed {
            if let Ok(Some(status)) = child.try_wait() {
                // Kill the child's process group first so write ends held by
                // group members close and the drain below normally reaches EOF
                // quickly. A grandchild that left the group (setsid) can still
                // hold the pipe open and stall this drain — a pre-existing
                // limitation, unchanged here. Buffered data survives, so
                // nothing written is lost.
                let _ = killpg(child_pid, Signal::SIGKILL);
                // Drain buffered output through the framer, then flush the
                // trailing partial line.
                if !stdout_done {
                    drain_child_output(&mut child_buf, &mut framer, &mut emit_out);
                }
                framer.finish(&mut emit_out);
                return Ok(status.code().unwrap_or(-1));
            }
        } else if command_exit_status.is_none() {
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
    }
}

/// How long one pass of the runner's loop may block in `poll(2)`, in milliseconds: 100
/// after a hard kill; otherwise 50, or the time left until the nearest of `deadlines`
/// when that is shorter, and never less than 1.
fn poll_timeout_ms(
    child_killed: bool,
    deadlines: [Option<std::time::Instant>; 2],
    now: std::time::Instant,
) -> u16 {
    if child_killed {
        return 100;
    }
    let nearest = deadlines
        .into_iter()
        .flatten()
        .map(|deadline| deadline.saturating_duration_since(now))
        .min();
    nearest
        .map_or(50, |remaining| remaining.as_millis().min(50) as u16)
        .max(1)
}

/// SIGKILL the command's process group at `deadline` from a detached thread.
///
/// Used when an action ends while a notify period is still pending: the remaining
/// group keeps its notify period, and the helper delivers the escalation without
/// holding the action open, provided it is still running at the deadline. A
/// helper shutdown before then ends this thread with the process and leaves the
/// group alone, as the same-user `spawn_delayed_terminate` task does when its
/// runtime is dropped.
fn spawn_detached_escalation(child_pid: Pid, deadline: std::time::Instant) {
    std::thread::spawn(move || {
        std::thread::sleep(deadline.saturating_duration_since(std::time::Instant::now()));
        let _ = killpg(child_pid, Signal::SIGKILL);
    });
}

/// Drain all currently-available buffered child output through the framer,
/// stopping at EOF (an empty read) or a read error. `EINTR` is retried rather
/// than surfaced, matching the behavior `read_line` provided before it was
/// replaced by `fill_buf`. Does not flush the trailing partial line — the
/// caller does that via [`LineFramer::finish`].
fn drain_child_output(
    reader: &mut impl BufRead,
    framer: &mut LineFramer,
    emit: &mut impl FnMut(String),
) {
    loop {
        let data = match reader.fill_buf() {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue, // EINTR: retry
            Err(_) => break,
        };
        if data.is_empty() {
            break;
        }
        let n = data.len();
        framer.push(data, emit);
        reader.consume(n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    /// Reader that returns `EINTR` on its first read, one line on its second,
    /// then EOF — proving the drain retries an interrupted read instead of
    /// aborting or dropping the line.
    struct InterruptThenData {
        step: usize,
    }

    impl std::io::Read for InterruptThenData {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.step += 1;
            match self.step {
                1 => Err(std::io::Error::from(std::io::ErrorKind::Interrupted)),
                2 => {
                    buf[..6].copy_from_slice(b"hello\n");
                    Ok(6)
                }
                _ => Ok(0),
            }
        }
    }

    /// The timeout passed to `poll(2)` is normally 50 ms, 100 ms after a hard
    /// kill, and shorter when a pending deadline is nearer.
    #[test]
    fn poll_timeout_is_50_ms_capped_by_the_nearest_deadline() {
        let now = std::time::Instant::now();
        let after = |ms: u64| Some(now + std::time::Duration::from_millis(ms));

        assert_eq!(poll_timeout_ms(false, [None, None], now), 50);
        assert_eq!(poll_timeout_ms(false, [after(10_000), None], now), 50);
        assert_eq!(poll_timeout_ms(false, [after(10_000), after(20)], now), 20);
        assert_eq!(poll_timeout_ms(false, [after(7), after(20)], now), 7);
        // A deadline that is due still polls for a millisecond.
        assert_eq!(poll_timeout_ms(false, [Some(now), None], now), 1);
        assert_eq!(poll_timeout_ms(true, [None, None], now), 100);
        assert_eq!(poll_timeout_ms(true, [after(7), None], now), 100);
    }

    #[test]
    fn drain_survives_interrupted_read() {
        let mut reader = BufReader::new(InterruptThenData { step: 0 });
        let mut framer = LineFramer::new();
        let mut lines: Vec<String> = Vec::new();
        drain_child_output(&mut reader, &mut framer, &mut |line| lines.push(line));
        framer.finish(&mut |line| lines.push(line));
        assert_eq!(lines, vec!["hello".to_string()]);
    }
}
