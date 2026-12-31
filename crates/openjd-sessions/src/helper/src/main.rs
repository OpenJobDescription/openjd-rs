// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

// The line both the framer and openjd-sessions' same-user reader keep.
mod bounded_line;
// Cross-platform: both runners frame child output through it.
mod framer;
#[cfg(windows)]
mod job_object;
// The PID-reuse-safe tree walk, shared with openjd-sessions' subprocess.rs.
// Under `test` it also compiles on Unix for its unit tests.
#[cfg(any(windows, test))]
mod process_tree;
// Its Windows calls, also shared with subprocess.rs.
#[cfg(windows)]
mod process_tree_win;
mod protocol;
// The request size limits, shared with openjd-sessions' request encoder.
mod request_line;
#[cfg(unix)]
mod runner;
mod runner_common;
#[cfg(windows)]
mod runner_win;
#[cfg(windows)]
mod win32_which;

use protocol::{constant_time_eq, send, Command, Response, AUTH_TOKEN_LEN};
use request_line::{read_request_line, RequestLine, MAX_REQUEST_LINE_LENGTH};
use std::io::BufRead;

/// Read the next request between commands, capped at
/// [`MAX_REQUEST_LINE_LENGTH`], and parse it.
///
/// Returns `None` at end of input. A line that is too long, not UTF-8, or
/// not a command gets an error response through `reply` and is skipped. A
/// read error also gets an error response, and the next read goes on from
/// where the error left the stream. A blank line is skipped with no
/// response.
fn next_command(reader: &mut impl BufRead, reply: &mut impl FnMut(Response)) -> Option<Command> {
    loop {
        // A new buffer for each line, so a large Run's buffer isn't held
        // while the command runs.
        let mut line = Vec::new();
        let error = match read_request_line(reader, &mut line, MAX_REQUEST_LINE_LENGTH) {
            Ok(RequestLine::Eof) => return None,
            Ok(RequestLine::TooLong) => format!(
                "stdin read error: request line is over the {MAX_REQUEST_LINE_LENGTH}-byte limit"
            ),
            Err(e) => format!("stdin read error: {e}"),
            Ok(RequestLine::Line) => match std::str::from_utf8(&line) {
                Err(_) => "stdin read error: stream did not contain valid UTF-8".to_string(),
                Ok(text) => {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    match serde_json::from_str(trimmed) {
                        Ok(cmd) => return Some(cmd),
                        Err(e) => format!("parse error: {e}"),
                    }
                }
            },
        };
        reply(Response::Error { error });
    }
}

/// [`send`] as a `reply` for [`next_command`].
fn send_reply(response: Response) {
    send(&response);
}

/// Parse the `--auth-token <TOKEN>` argument from the helper's argv.
///
/// Exits the process with status 2 and a one-line stderr diagnostic if the
/// option is missing or has no value, an argument is unknown, or the value
/// isn't valid Unicode or isn't exactly [`AUTH_TOKEN_LEN`] bytes long. No
/// JSON is emitted in any of these cases. The arguments are read as the
/// operating system holds them, so one that isn't valid Unicode, such as the
/// helper's own path, doesn't panic.
fn parse_auth_token_or_exit() -> String {
    // Expect: <helper_path> --auth-token <VALUE>; any other argument is refused.
    let mut args = std::env::args_os().skip(1);
    let mut token: Option<std::ffi::OsString> = None;
    while let Some(arg) = args.next() {
        if arg == "--auth-token" {
            let Some(value) = args.next() else {
                eprintln!("openjd_helper: --auth-token requires a value");
                std::process::exit(2);
            };
            token = Some(value);
        } else {
            eprintln!("openjd_helper: unknown argument: {}", arg.to_string_lossy());
            std::process::exit(2);
        }
    }
    let Some(t) = token else {
        eprintln!("openjd_helper: missing required --auth-token <TOKEN> argument");
        std::process::exit(2);
    };
    let Ok(t) = t.into_string() else {
        eprintln!(
            "openjd_helper: --auth-token must be exactly {AUTH_TOKEN_LEN} characters \
             (got a value that isn't valid Unicode)"
        );
        std::process::exit(2);
    };
    if t.len() != AUTH_TOKEN_LEN {
        eprintln!(
            "openjd_helper: --auth-token must be exactly {AUTH_TOKEN_LEN} characters (got {})",
            t.len()
        );
        std::process::exit(2);
    }
    t
}

fn main() {
    let expected_token = parse_auth_token_or_exit();

    #[cfg(unix)]
    run_unix(&expected_token);
    #[cfg(windows)]
    run_windows(&expected_token);
}

/// Verify that `cmd`'s embedded token matches `expected`. On mismatch, sends
/// `{"error":"invalid token"}` and returns `false`.
fn verify_token(cmd: &Command, expected: &str) -> bool {
    if constant_time_eq(cmd.token().as_bytes(), expected.as_bytes()) {
        true
    } else {
        send(&Response::Error {
            error: "invalid token".into(),
        });
        false
    }
}

/// POSIX: single-threaded stdin reading. The runner uses poll() to multiplex
/// stdin (cancel) and child stdout internally.
#[cfg(unix)]
fn run_unix(expected_token: &str) {
    let stdin = std::io::stdin();
    let mut reader = std::io::BufReader::new(stdin.lock());

    while let Some(cmd) = next_command(&mut reader, &mut send_reply) {
        if !verify_token(&cmd, expected_token) {
            continue;
        }
        match cmd {
            Command::Run { run, .. } => {
                match runner::run_command(&run, &mut reader, expected_token) {
                    Ok(code) => send(&Response::Exited { exited: code }),
                    Err(e) => send(&Response::Error { error: e }),
                }
            }
            Command::Shutdown { .. } => break,
            Command::Cancel { .. } => {}
        }
    }
}

/// Windows: stdin is read on a background thread because we can't poll()
/// pipes. Commands are dispatched via channels — Run/Shutdown to the main
/// loop, Cancel to the runner.
///
/// Before processing any commands, the helper places itself inside a
/// Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Any
/// workload the runner subsequently spawns is automatically a member of
/// the job (Windows propagates job membership to children), so when the
/// helper exits — even via `TerminateProcess` from the parent — the kernel
/// closes the job and terminates every workload. This prevents orphaned
/// grandchildren from holding inherited handles open and stalling the
/// session (or, in CI, the test runner).
#[cfg(windows)]
fn run_windows(expected_token: &str) {
    use std::sync::mpsc;

    // Best-effort: if the job object can't be created, log a warning and
    // continue. The helper still functions; it just loses the descendant-
    // cleanup guarantee on crash.
    let job = job_object::JobObject::setup_for_current_process();

    enum MainCmd {
        Run(protocol::RunCommand),
        Shutdown,
    }

    let (main_tx, main_rx) = mpsc::channel::<MainCmd>();
    let (cancel_tx, cancel_rx) = mpsc::channel::<protocol::CancelMethod>();

    // The reader thread owns its own copy of the expected token so the
    // stdin parsing path stays fully self-contained.
    let token_owned = expected_token.to_string();

    // Stdin reader thread
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = std::io::BufReader::new(stdin.lock());

        while let Some(cmd) = next_command(&mut reader, &mut send_reply) {
            if !verify_token(&cmd, &token_owned) {
                continue;
            }
            match cmd {
                Command::Run { run, .. } => {
                    if main_tx.send(MainCmd::Run(run)).is_err() {
                        break;
                    }
                }
                Command::Shutdown { .. } => {
                    let _ = main_tx.send(MainCmd::Shutdown);
                    break;
                }
                Command::Cancel { method, .. } => {
                    let _ = cancel_tx.send(method);
                }
            }
        }
    });

    // Main loop: wait for Run or Shutdown commands
    for cmd in main_rx {
        match cmd {
            MainCmd::Run(run) => match runner_win::run_command(&run, &cancel_rx, job.as_ref()) {
                Ok(code) => send(&Response::Exited { exited: code }),
                Err(e) => send(&Response::Error { error: e }),
            },
            MainCmd::Shutdown => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::io::{BufReader, ErrorKind, Read};

    /// A reader that hands out `steps` in order: `Ok(bytes)` as reads,
    /// `Err(kind)` as an error of that kind, then end of input. It panics
    /// at the tenth read past the end, so a loop that doesn't stop at end
    /// of input fails rather than hangs.
    struct Scripted(VecDeque<Result<Vec<u8>, ErrorKind>>, usize);

    impl Read for Scripted {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            match self.0.pop_front() {
                None => {
                    self.1 += 1;
                    assert!(self.1 < 10, "read past end of input {} times", self.1);
                    Ok(0)
                }
                Some(Err(kind)) => Err(kind.into()),
                Some(Ok(mut bytes)) => {
                    // A step longer than the reader's buffer goes out over
                    // several reads.
                    let n = bytes.len().min(out.len());
                    out[..n].copy_from_slice(&bytes[..n]);
                    if n < bytes.len() {
                        self.0.push_front(Ok(bytes.split_off(n)));
                    }
                    Ok(n)
                }
            }
        }
    }

    const SHUTDOWN: &str = r#"{"token":"t","shutdown":true}"#;

    /// Calls `next_command` until it returns `None` (at most 10 times), and
    /// records each command's kind and each error response in order.
    fn drive(steps: Vec<Result<Vec<u8>, ErrorKind>>) -> Vec<String> {
        let mut reader = BufReader::new(Scripted(steps.into(), 0));
        let mut events = Vec::new();
        for _ in 0..10 {
            let mut errors = Vec::new();
            let cmd = next_command(&mut reader, &mut |r| match r {
                Response::Error { error } => errors.push(format!("error: {error}")),
                other => panic!("unexpected response {other:?}"),
            });
            events.extend(errors);
            match cmd {
                None => {
                    events.push("eof".into());
                    return events;
                }
                Some(Command::Shutdown { .. }) => events.push("shutdown".into()),
                Some(other) => events.push(format!("{other:?}")),
            }
        }
        panic!("next_command did not reach end of input: {events:?}");
    }

    /// End of input ends the loop, with nothing read or after a command.
    #[test]
    fn end_of_input_is_none() {
        assert_eq!(drive(vec![]), ["eof"]);
        assert_eq!(
            drive(vec![Ok(format!("{SHUTDOWN}\n").into_bytes())]),
            ["shutdown", "eof"]
        );
    }

    /// A read error gets one error response and the loop goes on reading.
    #[test]
    fn a_read_error_is_reported_and_reading_goes_on() {
        assert_eq!(
            drive(vec![
                Err(ErrorKind::BrokenPipe),
                Ok(format!("{SHUTDOWN}\n").into_bytes()),
            ]),
            ["error: stdin read error: broken pipe", "shutdown", "eof"]
        );
    }

    /// Each kind of unusable line gets its own error response, a blank line
    /// gets none, and the command after them is returned.
    #[test]
    fn unusable_lines_are_reported_and_skipped() {
        let mut long = vec![b'x'; MAX_REQUEST_LINE_LENGTH];
        long.push(b'\n');
        assert_eq!(
            drive(vec![
                Ok(b" \t\r\n".to_vec()),
                Ok(b"\xff\n".to_vec()),
                Ok(b"not json\n".to_vec()),
                Ok(long),
                Ok(format!("{SHUTDOWN}\n").into_bytes()),
            ]),
            [
                "error: stdin read error: stream did not contain valid UTF-8",
                "error: parse error: expected ident at line 1 column 2",
                "error: stdin read error: request line is over the 8388608-byte limit",
                "shutdown",
                "eof"
            ]
        );
    }
}
