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
/// not a command is reported with an error response and skipped, and so is
/// a read error; the next call reads the next line. A blank line is
/// skipped.
fn next_command(reader: &mut impl BufRead) -> Option<Command> {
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
        send(&Response::Error { error });
    }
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

    while let Some(cmd) = next_command(&mut reader) {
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

        while let Some(cmd) = next_command(&mut reader) {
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
