// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

// Integration tests for the helper subprocess on both POSIX and Windows.
//
// The helper binary is a standalone child process that the session uses to
// run commands as a different user. These tests drive the binary directly
// (without cross-user elevation) to exercise the protocol and cancellation
// paths on both platforms.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// A constant token for these tests. Must be exactly [`AUTH_TOKEN_LEN`]
/// characters from the URL-safe alphabet (the helper enforces the length
/// before reading any stdin). The actual contents don't matter.
const TEST_TOKEN: &str = "AbCdEfGhIjKlMnOpQrStUv";

// ────────────────────────────────────────────────────────────────────
// Platform helpers: the helper binary, long-running commands, shells.
// ────────────────────────────────────────────────────────────────────

fn helper_path() -> PathBuf {
    let p = PathBuf::from(env!("OPENJD_HELPER_BINARY_PATH"));
    if !p.exists() {
        panic!(
            "Helper binary not found at {}. Build openjd-sessions first (its build.rs \
             compiles the helper).",
            p.display()
        );
    }
    p
}

/// Temp dir for the helper's `cwd`. Both platforms accept their native temp dir.
fn tmp_cwd() -> String {
    std::env::temp_dir().to_string_lossy().into_owned()
}

/// A process that just sleeps for a long time and can be cancelled.
///
/// On POSIX: `sleep 30`.
/// On Windows: `ping -n 31 127.0.0.1` (pings once per second, prints to stdout
/// so CTRL_BREAK can actually interrupt; `timeout` would need a tty).
fn long_running_cmd() -> (&'static str, Vec<&'static str>) {
    if cfg!(windows) {
        ("ping", vec!["-n", "31", "127.0.0.1"])
    } else {
        ("sleep", vec!["30"])
    }
}

/// A command that prints a fixed string and exits.
fn echo_cmd(what: &str) -> String {
    if cfg!(windows) {
        format!(
            r#"{{"token": "{TEST_TOKEN}", "command": "cmd", "args": ["/c", "echo {}"], "env": {{}}, "cwd": "{}"}}"#,
            what,
            tmp_cwd().replace('\\', "\\\\")
        )
    } else {
        format!(
            r#"{{"token": "{TEST_TOKEN}", "command": "echo", "args": ["{}"], "env": {{}}, "cwd": "{}"}}"#,
            what,
            tmp_cwd()
        )
    }
}

/// A shell command that exits with the given code.
fn exit_with_code_cmd(code: i32) -> String {
    if cfg!(windows) {
        format!(
            r#"{{"token": "{TEST_TOKEN}", "command": "cmd", "args": ["/c", "exit {}"], "env": {{}}, "cwd": "{}"}}"#,
            code,
            tmp_cwd().replace('\\', "\\\\")
        )
    } else {
        format!(
            r#"{{"token": "{TEST_TOKEN}", "command": "sh", "args": ["-c", "exit {}"], "env": {{}}, "cwd": "{}"}}"#,
            code,
            tmp_cwd()
        )
    }
}

/// A shell command that echoes an env var value.
fn echo_env_var_cmd(var_name: &str, var_value: &str) -> String {
    if cfg!(windows) {
        // cmd echoes the literal %VAR% when the env isn't set at the cmd level,
        // but Command::envs is applied to the child process env, which cmd inherits.
        format!(
            r#"{{"token": "{TEST_TOKEN}", "command": "cmd", "args": ["/c", "echo %{}%"], "env": {{"{}": "{}"}}, "cwd": "{}"}}"#,
            var_name,
            var_name,
            var_value,
            tmp_cwd().replace('\\', "\\\\")
        )
    } else {
        format!(
            r#"{{"token": "{TEST_TOKEN}", "command": "sh", "args": ["-c", "echo ${}"], "env": {{"{}": "{}"}}, "cwd": "{}"}}"#,
            var_name,
            var_name,
            var_value,
            tmp_cwd()
        )
    }
}

/// A command that exits with `exit_code` after starting a background process which
/// inherits its output and keeps the pipe open for about 30 seconds. `command_done` is
/// written last by the direct command; it ends without a newline when `newline` is
/// false. When `descendant_tail` is true the descendant writes `descendant_tail` about a
/// second after the command exits.
///
/// On POSIX the descendant's pid is written to `pid_file` so a test can check whether
/// it survived and clean it up. On Windows the descendant is a `cmd` running `ping`, which
/// ends on its own.
fn background_inheriting_output_cmd(
    pid_file: &std::path::Path,
    exit_code: i32,
    newline: bool,
    descendant_tail: bool,
) -> String {
    if cfg!(windows) {
        // Write command files instead of nesting `cmd /c` strings. Nested quoting is
        // interpreted differently by cmd.exe once `start` and another `cmd /c` are
        // involved, while command files also make the no-newline output exact.
        let descendant_script = pid_file.with_extension("descendant.cmd");
        let direct_script = pid_file.with_extension("direct.cmd");
        let descendant_body = if descendant_tail {
            "@echo off\r\nping -n 2 127.0.0.1 >nul\r\necho descendant_tail\r\nping -n 31 127.0.0.1 >nul\r\n"
        } else {
            "@echo off\r\nping -n 31 127.0.0.1 >nul\r\n"
        };
        std::fs::write(&descendant_script, descendant_body)
            .expect("write background descendant command file");

        let tail = if newline {
            "echo command_done"
        } else {
            r#"<nul set /p "=command_done""#
        };
        std::fs::write(
            &direct_script,
            format!(
                "@echo off\r\nstart \"\" /b cmd.exe /d /c call \"{}\"\r\n{tail}\r\nexit /b {exit_code}\r\n",
                descendant_script.display()
            ),
        )
        .expect("write direct command file");

        serde_json::json!({
            "token": TEST_TOKEN,
            "command": "cmd",
            // `call` and the path are separate arguments. A single `call "<path>"`
            // argument would reach cmd.exe with its quotes escaped as `\"`, which
            // cmd.exe does not understand.
            "args": ["/d", "/c", "call", direct_script.to_string_lossy()],
            "env": {},
            "cwd": tmp_cwd(),
        })
        .to_string()
    } else {
        let tail = if newline {
            "echo command_done"
        } else {
            "printf command_done"
        };
        let descendant = if descendant_tail {
            "(sleep 1; echo descendant_tail; sleep 30) &"
        } else {
            "sleep 30 &"
        };
        format!(
            r#"{{"token": "{TEST_TOKEN}", "command": "sh", "args": ["-c", "{descendant} echo $! > '{}'; {tail}; exit {exit_code}"], "env": {{}}, "cwd": "{}"}}"#,
            pid_file.display(),
            tmp_cwd()
        )
    }
}

/// A command that closes its stdout and stderr, records that in `closed_marker(marker)`,
/// works for `work_seconds`, writes `finished` to `marker`, and exits with `exit_code`.
///
/// On POSIX `sh` redirects both streams to `/dev/null`, which closes the pipe. On
/// Windows a PowerShell script closes the process's two standard handles and records
/// what each `CloseHandle` returned: `True True` when both pipes were closed. A failure
/// in the script stops it with a different exit code. `OUTPUT_CLOSED` is the text each
/// platform records.
fn closes_output_then_finishes_cmd(
    marker: &std::path::Path,
    exit_code: i32,
    work_seconds: u64,
) -> String {
    if cfg!(windows) {
        let script = marker.with_extension("closes-output.ps1");
        std::fs::write(
            &script,
            format!(
                r#"param([string]$Marker)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class OpenJdTestStdHandles {{
    [DllImport("kernel32.dll")] public static extern IntPtr GetStdHandle(int id);
    [DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr handle);
}}
'@
$closedOut = [OpenJdTestStdHandles]::CloseHandle([OpenJdTestStdHandles]::GetStdHandle(-11))
$closedErr = [OpenJdTestStdHandles]::CloseHandle([OpenJdTestStdHandles]::GetStdHandle(-12))
[IO.File]::WriteAllText($Marker + '.closed', "$closedOut $closedErr")
Start-Sleep -Seconds {work_seconds}
[IO.File]::WriteAllText($Marker, 'finished')
exit {exit_code}
"#,
            ),
        )
        .expect("write PowerShell command that closes output");
        serde_json::json!({
            "token": TEST_TOKEN,
            "command": "powershell.exe",
            "args": [
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                script.to_string_lossy(),
                marker.to_string_lossy(),
            ],
            "env": {},
            "cwd": tmp_cwd(),
        })
        .to_string()
    } else {
        serde_json::json!({
            "token": TEST_TOKEN,
            "command": "sh",
            "args": [
                "-c",
                format!(
                    r#"exec >/dev/null 2>&1; printf closed > "$OPENJD_TEST_MARKER.closed"; sleep {work_seconds}; printf finished > "$OPENJD_TEST_MARKER"; exit {exit_code}"#
                ),
            ],
            "env": {"OPENJD_TEST_MARKER": marker.to_string_lossy()},
            "cwd": tmp_cwd(),
        })
        .to_string()
    }
}

/// What the command of `closes_output_then_finishes_cmd` records once it has closed its
/// output.
const OUTPUT_CLOSED: &str = if cfg!(windows) { "True True" } else { "closed" };

/// The file in which the command of `closes_output_then_finishes_cmd` records that it
/// closed its output.
fn closed_marker(marker: &std::path::Path) -> PathBuf {
    marker.with_extension("closed")
}

/// Wait until the command of `closes_output_then_finishes_cmd` has recorded that it
/// closed its output.
fn wait_until_output_closed(marker: &std::path::Path) {
    let closed = closed_marker(marker);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let recorded = std::fs::read_to_string(&closed);
        if recorded.as_ref().is_ok_and(|text| text == OUTPUT_CLOSED) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the command did not record closing its output: {recorded:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// Wait until `path` exists, for at most a minute.
#[cfg(unix)]
fn wait_until_exists(path: &std::path::Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !path.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "{} was not created",
            path.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// The pid recorded by `background_inheriting_output_cmd` on POSIX.
#[cfg(unix)]
fn recorded_pid(pid_file: &std::path::Path) -> i32 {
    std::fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap()
}

/// A command that starts a background `python3` which installs handlers for the shell's
/// SIGHUP and cancellation's SIGTERM, signals that it is ready, then holds the command's
/// inherited output open for about 30 seconds. The command records that descendant's pid
/// in `pid_file`, waits for the handlers, then runs `rest` as the remainder of its script.
/// `rest` is embedded in a JSON string and must not contain double quotes or backslashes.
#[cfg(unix)]
fn sigterm_ignoring_descendant_cmd(pid_file: &std::path::Path, rest: &str) -> String {
    let ready_file = pid_file.with_extension("ready");
    let script = format!(
        "python3 -c 'import pathlib, signal, sys, time; signal.signal(signal.SIGHUP, signal.SIG_IGN); signal.signal(signal.SIGTERM, signal.SIG_IGN); pathlib.Path(sys.argv[1]).touch(); time.sleep(30)' '{}' & echo $! > '{}'; while [ ! -e '{}' ]; do sleep 0.01; done; {rest}",
        ready_file.display(),
        pid_file.display(),
        ready_file.display(),
    );
    format!(
        r#"{{"token": "{TEST_TOKEN}", "command": "sh", "args": ["-c", "{script}"], "env": {{}}, "cwd": "{}"}}"#,
        tmp_cwd()
    )
}

/// A notify-then-terminate cancel message with the given notify period.
#[cfg(unix)]
fn notify_cancel_msg(notify_period_in_seconds: u64) -> String {
    format!(
        r#"{{"token": "{TEST_TOKEN}", "cancel": "NOTIFY_THEN_TERMINATE", "notifyPeriodInSeconds": {notify_period_in_seconds}}}"#
    )
}

/// Read the state field from `/proc/<pid>/stat` on Linux.
#[cfg(target_os = "linux")]
fn linux_process_state(pid: u32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // "pid (comm) S ...": comm may contain spaces, so read past the last ')'.
    stat.rsplit(')')
        .next()
        .and_then(|rest| rest.trim_start().chars().next())
}

/// Wait until `pid` is a zombie: it has exited but its parent has not reaped it yet.
#[cfg(target_os = "linux")]
fn wait_until_zombie(pid: u32) {
    for _ in 0..200 {
        if linux_process_state(pid) == Some('Z') {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    panic!("command {pid} did not exit while its parent was stopped");
}

/// Whether `pid` is running at this moment. A container's PID 1 may leave a killed
/// orphan as a zombie, so Linux treats `Z` as exited instead of waiting for the pid to
/// disappear.
#[cfg(unix)]
fn process_is_running(pid: i32) -> bool {
    let running = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok();
    #[cfg(target_os = "linux")]
    let running = running && linux_process_state(pid as u32) != Some('Z');
    running
}

/// Wait for `pid` to exit, for at most five seconds, and return whether it did. The
/// bound is a deadline rather than a count of sleeps, so a runner that oversleeps does
/// not stretch it into a later step of the test.
#[cfg(unix)]
fn process_exits(pid: i32) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if !process_is_running(pid) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

#[cfg(unix)]
fn terminate(pid: i32) {
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGTERM,
    );
}

fn out_lines(resp: &[serde_json::Value]) -> Vec<&str> {
    resp.iter()
        .filter_map(|v| v.get("out").and_then(|o| o.as_str()))
        .collect()
}

fn long_running_run_json() -> String {
    let (cmd, args) = long_running_cmd();
    let args_json = args
        .iter()
        .map(|a| format!("\"{a}\""))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"{{"token": "{TEST_TOKEN}", "command": "{}", "args": [{}], "env": {{}}, "cwd": "{}"}}"#,
        cmd,
        args_json,
        tmp_cwd().replace('\\', "\\\\")
    )
}

// ────────────────────────────────────────────────────────────────────
// Helper driver: wraps the subprocess so tests can send/receive JSON.
// ────────────────────────────────────────────────────────────────────

struct Helper {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    reader: BufReader<std::process::ChildStdout>,
}

impl Helper {
    fn spawn() -> Self {
        let mut child = Command::new(helper_path())
            .args(["--auth-token", TEST_TOKEN])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn helper");
        let stdin = child.stdin.take().unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            reader,
        }
    }

    fn send(&mut self, msg: &str) {
        writeln!(self.stdin, "{msg}").expect("write to helper stdin");
        self.stdin.flush().expect("flush helper stdin");
    }

    fn read_line(&mut self) -> serde_json::Value {
        let mut line = String::new();
        self.reader
            .read_line(&mut line)
            .expect("read from helper stdout");
        serde_json::from_str(line.trim()).expect("parse helper response JSON")
    }

    /// Read responses until we get an "exited" or "error" response.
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

    /// Read responses until an `out` line equal to `line`, returning the command pid
    /// reported before it. Fails if the command ends first.
    #[cfg(unix)]
    fn read_until_out(&mut self, line: &str) -> Option<u32> {
        let mut pid = None;
        loop {
            let v = self.read_line();
            if let Some(reported) = v.get("pid").and_then(|p| p.as_u64()) {
                pid = Some(reported as u32);
            }
            if v.get("out").and_then(|o| o.as_str()) == Some(line) {
                return pid;
            }
            assert!(
                v.get("exited").is_none() && v.get("error").is_none(),
                "command ended before printing {line:?}: {v:?}"
            );
        }
    }

    fn shutdown(mut self) -> std::process::ExitStatus {
        self.send(&format!(r#"{{"token": "{TEST_TOKEN}", "shutdown": true}}"#));
        self.child.wait().expect("wait for helper")
    }
}

// ════════════════════════════════════════════════════════════════════
// Cross-platform tests (run on POSIX and Windows).
// ════════════════════════════════════════════════════════════════════

#[test]
fn test_helper_startup_and_shutdown() {
    let helper = Helper::spawn();
    let status = helper.shutdown();
    assert!(status.success(), "helper should exit cleanly: {status:?}");
}

/// The command exits while a descendant holds its output open: the action ends after
/// the grace period with the command's own exit code, and the descendant is left running.
#[test]
fn test_helper_action_ends_when_command_exits_with_output_still_open() {
    let mut h = Helper::spawn();
    let tempdir = tempfile::tempdir().unwrap();
    let pid_file = tempdir.path().join("background.pid");

    let start = std::time::Instant::now();
    h.send(&background_inheriting_output_cmd(&pid_file, 7, true, true));
    let resp = h.read_until_done();
    let elapsed = start.elapsed();

    assert_eq!(
        out_lines(&resp),
        vec!["command_done", "descendant_tail"],
        "the descendant's output during the drain is forwarded: {resp:?}"
    );
    assert_eq!(
        resp.last().unwrap()["exited"],
        7,
        "the command's own exit code is reported: {resp:?}"
    );
    // The command exits as soon as it starts; the helper observes that within its poll
    // interval and ends the action five seconds later. On Windows the command is a
    // `cmd` script whose start adds to the time, so the upper bound is wider there.
    let upper = std::time::Duration::from_secs(if cfg!(windows) { 10 } else { 6 });
    assert!(
        elapsed >= std::time::Duration::from_secs(5) && elapsed < upper,
        "expected the five-second output drain, took {elapsed:?}"
    );

    assert!(h.shutdown().success());

    #[cfg(unix)]
    {
        let pid = recorded_pid(&pid_file);
        assert!(
            process_is_running(pid),
            "a descendant that outlives the command is left running"
        );
        terminate(pid);
    }
}

/// The command's final line has no newline when it exits while a descendant holds the
/// pipe: the line is flushed when the drain deadline ends the action.
#[test]
fn test_helper_flushes_trailing_output_when_command_exits_with_output_still_open() {
    let mut h = Helper::spawn();
    let tempdir = tempfile::tempdir().unwrap();
    let pid_file = tempdir.path().join("background.pid");

    h.send(&background_inheriting_output_cmd(
        &pid_file, 0, false, false,
    ));
    let resp = h.read_until_done();

    assert_eq!(
        out_lines(&resp),
        vec!["command_done"],
        "the newline-less final line is flushed: {resp:?}"
    );
    assert_eq!(resp.last().unwrap()["exited"], 0, "responses: {resp:?}");

    assert!(h.shutdown().success());

    #[cfg(unix)]
    terminate(recorded_pid(&pid_file));
}

/// A cancel that arrives during the post-exit output drain is acted on at once and
/// terminates the descendant holding the pipe.
#[test]
fn test_helper_cancel_during_output_drain_kills_descendant() {
    let mut h = Helper::spawn();
    let tempdir = tempfile::tempdir().unwrap();
    let pid_file = tempdir.path().join("background.pid");

    h.send(&background_inheriting_output_cmd(&pid_file, 0, true, false));
    // Wait for the direct command's output, which precedes its exit.
    loop {
        let v = h.read_line();
        if v.get("out").is_some() {
            break;
        }
        assert!(
            v.get("exited").is_none(),
            "command ended before cancel: {v:?}"
        );
    }
    std::thread::sleep(std::time::Duration::from_millis(500));

    let start = std::time::Instant::now();
    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "cancel": "TERMINATE"}}"#
    ));
    let resp = h.read_until_done();
    let elapsed = start.elapsed();

    assert!(
        resp.last().unwrap().get("exited").is_some(),
        "responses: {resp:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(3),
        "cancel during the drain took {elapsed:?}"
    );

    assert!(h.shutdown().success());

    #[cfg(unix)]
    assert!(
        process_exits(recorded_pid(&pid_file)),
        "TERMINATE kills the descendant's process group"
    );
}

/// A notify cancel that arrives after the command exited gives the remaining process
/// group its notify period before the hard kill. Here the period ends inside the output
/// drain window, so the kill closes the descendant's pipe and ends the action at the
/// notify deadline.
#[cfg(unix)]
#[test]
fn test_helper_notify_cancel_during_output_drain_waits_for_notify_period() {
    let mut h = Helper::spawn();
    let tempdir = tempfile::tempdir().unwrap();
    let pid_file = tempdir.path().join("background.pid");

    // The readiness handshake ensures the descendant installed its signal handlers
    // before the direct command exits, even under a heavily loaded macOS runner.
    h.send(&sigterm_ignoring_descendant_cmd(
        &pid_file,
        "echo command_done",
    ));
    h.read_until_out("command_done");
    std::thread::sleep(std::time::Duration::from_millis(500));
    let pid = recorded_pid(&pid_file);
    assert!(
        process_is_running(pid),
        "the descendant is alive before the cancel"
    );

    let start = std::time::Instant::now();
    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "cancel": "NOTIFY_THEN_TERMINATE", "notifyPeriodInSeconds": 2}}"#
    ));
    let resp = h.read_until_done();
    let elapsed = start.elapsed();

    assert!(
        resp.last().unwrap().get("exited").is_some(),
        "responses: {resp:?}"
    );
    assert!(
        elapsed >= std::time::Duration::from_secs(2) && elapsed < std::time::Duration::from_secs(5),
        "the action should end at the notify deadline, took {elapsed:?}"
    );
    assert!(
        process_exits(pid),
        "the escalation kills the descendant that ignored SIGTERM"
    );

    assert!(h.shutdown().success());
}

/// A notify period that outlasts the output drain does not hold the action open: the
/// action ends at the drain deadline with the command's exit code while the descendant
/// is still alive, and the helper kills the descendant when the notify period ends.
#[cfg(unix)]
#[test]
fn test_helper_notify_cancel_outlasting_output_drain_escalates_after_action_ends() {
    let mut h = Helper::spawn();
    let tempdir = tempfile::tempdir().unwrap();
    let pid_file = tempdir.path().join("background.pid");

    h.send(&sigterm_ignoring_descendant_cmd(
        &pid_file,
        "echo command_done",
    ));
    h.read_until_out("command_done");
    std::thread::sleep(std::time::Duration::from_millis(500));
    let pid = recorded_pid(&pid_file);

    let cancel_sent = std::time::Instant::now();
    h.send(&notify_cancel_msg(8));
    let resp = h.read_until_done();
    let elapsed = cancel_sent.elapsed();

    assert_eq!(resp.last().unwrap()["exited"], 0, "responses: {resp:?}");
    assert!(
        elapsed >= std::time::Duration::from_secs(4) && elapsed < std::time::Duration::from_secs(7),
        "the action should end at the output drain deadline, took {elapsed:?}"
    );
    assert!(
        process_is_running(pid),
        "the descendant keeps its notify period after the action ended"
    );

    // The detached escalation fires eight seconds after the cancel.
    std::thread::sleep(
        (cancel_sent + std::time::Duration::from_millis(8500))
            .saturating_duration_since(std::time::Instant::now()),
    );
    assert!(
        process_exits(pid),
        "the helper kills the descendant when the notify period ends"
    );

    assert!(h.shutdown().success());
}

/// A notify cancel that arrives after the command exited, but before the helper polled
/// for that exit, is handled as a post-exit cancel: the remaining group gets its notify
/// period instead of an immediate kill.
#[cfg(target_os = "linux")]
#[test]
fn test_helper_notify_cancel_after_unobserved_command_exit_keeps_notify_period() {
    let mut h = Helper::spawn();
    let tempdir = tempfile::tempdir().unwrap();

    let (resumed, descendant) = cancel_after_unobserved_command_exit(&mut h, tempdir.path(), 2);

    let resp = h.read_until_done();
    let elapsed = resumed.elapsed();

    assert_eq!(resp.last().unwrap()["exited"], 0, "responses: {resp:?}");
    assert!(
        elapsed >= std::time::Duration::from_secs(2) && elapsed < std::time::Duration::from_secs(5),
        "the remaining group should keep its notify period, took {elapsed:?}"
    );
    assert!(
        process_exits(descendant),
        "the escalation kills the descendant that ignored SIGTERM"
    );

    assert!(h.shutdown().success());
}

/// The same unobserved exit with a notify period longer than the output drain: the
/// drain deadline armed when the cancel recorded the exit still ends the action, with
/// the descendant alive, and the detached escalation kills it when the period ends.
#[cfg(target_os = "linux")]
#[test]
fn test_helper_notify_cancel_after_unobserved_command_exit_ends_at_drain_deadline() {
    let mut h = Helper::spawn();
    let tempdir = tempfile::tempdir().unwrap();

    let (resumed, descendant) = cancel_after_unobserved_command_exit(&mut h, tempdir.path(), 8);

    let resp = h.read_until_done();
    let elapsed = resumed.elapsed();

    assert_eq!(resp.last().unwrap()["exited"], 0, "responses: {resp:?}");
    assert!(
        elapsed >= std::time::Duration::from_millis(4500)
            && elapsed < std::time::Duration::from_secs(7),
        "the action should end at the output drain deadline, took {elapsed:?}"
    );
    assert!(
        process_is_running(descendant),
        "the descendant keeps its notify period after the action ended"
    );

    // The detached escalation fires eight seconds after the cancel.
    std::thread::sleep(
        (resumed + std::time::Duration::from_millis(8500))
            .saturating_duration_since(std::time::Instant::now()),
    );
    assert!(
        process_exits(descendant),
        "the helper kills the descendant when the notify period ends"
    );

    assert!(h.shutdown().success());
}

/// Start a command whose SIGTERM-ignoring descendant holds its output open, stop the
/// helper with SIGSTOP, make the command exit so that it is a zombie the helper has not
/// observed (checked in /proc), write a notify cancel with the given period, then resume
/// the helper, which finds the exit and the cancel on the same wakeup. Returns the resume
/// instant and the descendant's pid.
#[cfg(target_os = "linux")]
fn cancel_after_unobserved_command_exit(
    h: &mut Helper,
    tempdir: &std::path::Path,
    notify_period_in_seconds: u64,
) -> (std::time::Instant, i32) {
    let pid_file = tempdir.join("background.pid");
    let flag_file = tempdir.join("exit-now");

    let rest = format!(
        "echo ready; while [ ! -e '{}' ]; do sleep 0.01; done; exit 0",
        flag_file.display()
    );
    h.send(&sigterm_ignoring_descendant_cmd(&pid_file, &rest));
    let command_pid = h
        .read_until_out("ready")
        .expect("the helper reports the command pid");
    // Let the helper settle into its poll before stopping it.
    std::thread::sleep(std::time::Duration::from_millis(200));
    let descendant = recorded_pid(&pid_file);

    let helper_pid = nix::unistd::Pid::from_raw(h.child.id() as i32);
    nix::sys::signal::kill(helper_pid, nix::sys::signal::Signal::SIGSTOP).unwrap();
    std::fs::write(&flag_file, b"").unwrap();
    wait_until_zombie(command_pid);
    h.send(&notify_cancel_msg(notify_period_in_seconds));
    let resumed = std::time::Instant::now();
    nix::sys::signal::kill(helper_pid, nix::sys::signal::Signal::SIGCONT).unwrap();
    (resumed, descendant)
}

/// A notify cancel after output EOF still gives a signal-ignoring command its whole
/// notify period before the helper escalates.
#[cfg(unix)]
#[test]
fn test_helper_notify_after_output_eof_keeps_notify_period() {
    let mut h = Helper::spawn();
    let tempdir = tempfile::tempdir().unwrap();
    let ready = tempdir.path().join("ready");

    // The command closes its output, then ignores SIGTERM, creates the ready file, and
    // keeps running. The cancel waits for that file, however long `python3` takes to
    // start.
    h.send(
        &serde_json::json!({
            "token": TEST_TOKEN,
            "command": "sh",
            "args": [
                "-c",
                r#"exec >/dev/null 2>&1; exec python3 -c 'import os, pathlib, signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); pathlib.Path(os.environ["OPENJD_TEST_READY"]).touch(); time.sleep(30)'"#,
            ],
            "env": {"OPENJD_TEST_READY": ready.to_string_lossy()},
            "cwd": tmp_cwd(),
        })
        .to_string(),
    );
    let pid_resp = h.read_line();
    assert!(pid_resp.get("pid").is_some(), "got: {pid_resp:?}");
    wait_until_exists(&ready);

    let start = std::time::Instant::now();
    h.send(&notify_cancel_msg(7));
    let resp = h.read_until_done();
    let elapsed = start.elapsed();

    assert!(
        resp.last().unwrap().get("exited").is_some(),
        "responses: {resp:?}"
    );
    assert!(
        elapsed >= std::time::Duration::from_millis(6500)
            && elapsed < std::time::Duration::from_secs(10),
        "the helper must keep the notify period after output EOF, took {elapsed:?}"
    );

    assert!(h.shutdown().success());
}

/// A notified command that exits in response while a descendant holds its output: the
/// exit is observed within the poll bound and the action ends at the drain deadline, not
/// at the notify deadline; the remaining group keeps its notify period and is killed when
/// that ends.
#[cfg(unix)]
#[test]
fn test_helper_notify_cancel_observes_command_exit_with_output_still_open() {
    let mut h = Helper::spawn();
    let tempdir = tempfile::tempdir().unwrap();
    let pid_file = tempdir.path().join("background.pid");

    // The command exits on SIGTERM; its descendant ignores SIGTERM and holds the pipe.
    h.send(&sigterm_ignoring_descendant_cmd(
        &pid_file,
        "echo command_started; trap 'exit 3' TERM; while :; do sleep 0.1; done",
    ));
    h.read_until_out("command_started");
    std::thread::sleep(std::time::Duration::from_millis(500));
    let pid = recorded_pid(&pid_file);

    let cancel_sent = std::time::Instant::now();
    h.send(&notify_cancel_msg(9));
    let resp = h.read_until_done();
    let elapsed = cancel_sent.elapsed();

    assert_eq!(resp.last().unwrap()["exited"], 3, "responses: {resp:?}");
    assert!(
        elapsed >= std::time::Duration::from_millis(4500)
            && elapsed < std::time::Duration::from_secs(8),
        "the action should end at the output drain deadline after the command's exit, took {elapsed:?}"
    );
    assert!(
        process_is_running(pid),
        "the rest of the notified group keeps its notify period after the command exits"
    );

    // The detached escalation fires nine seconds after the cancel.
    std::thread::sleep(
        (cancel_sent + std::time::Duration::from_millis(9500))
            .saturating_duration_since(std::time::Instant::now()),
    );
    assert!(
        process_exits(pid),
        "the helper kills the rest of the group when the notify period ends"
    );

    assert!(h.shutdown().success());
}

/// The command closes its output and keeps running: a cancel is still acted on at once.
/// Runs on every platform: the POSIX and the Windows runner each implement this.
#[test]
fn test_helper_cancel_still_applies_after_output_eof() {
    let mut h = Helper::spawn();
    let tempdir = tempfile::tempdir().unwrap();
    let marker = tempdir.path().join("finished");

    h.send(&closes_output_then_finishes_cmd(&marker, 0, 30));
    let pid_resp = h.read_line();
    assert!(pid_resp.get("pid").is_some(), "got: {pid_resp:?}");
    wait_until_output_closed(&marker);
    // Give the helper time to read the end of the output before the cancel arrives.
    std::thread::sleep(std::time::Duration::from_millis(500));

    let start = std::time::Instant::now();
    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "cancel": "TERMINATE"}}"#
    ));
    let resp = h.read_until_done();
    let elapsed = start.elapsed();

    assert!(
        resp.last().unwrap().get("exited").is_some(),
        "responses: {resp:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "cancel after output EOF took {elapsed:?}"
    );
    assert!(
        !marker.exists(),
        "the cancel ends the command before its work is done"
    );

    assert!(h.shutdown().success());
}

/// The command closes both output streams and keeps working: the helper waits for it
/// and reports its own exit status. Closing its output starts no timer, so the command
/// works for longer than the five seconds the helper allows in the other order, for
/// output after the command's exit. Runs on every platform: the POSIX and the Windows
/// runner each implement this.
#[test]
fn test_helper_waits_for_command_that_closed_output() {
    let mut h = Helper::spawn();
    let tempdir = tempfile::tempdir().unwrap();
    let marker = tempdir.path().join("finished");
    let work = std::time::Duration::from_secs(6);

    let start = std::time::Instant::now();
    h.send(&closes_output_then_finishes_cmd(&marker, 7, work.as_secs()));
    let resp = h.read_until_done();
    let elapsed = start.elapsed();

    assert_eq!(resp.last().unwrap()["exited"], 7, "responses: {resp:?}");
    assert_eq!(
        std::fs::read_to_string(closed_marker(&marker)).expect("read output-closed marker"),
        OUTPUT_CLOSED,
        "the command closed its output before its work"
    );
    assert_eq!(
        std::fs::read_to_string(&marker).expect("read completion marker"),
        "finished",
        "the command ran to its end"
    );
    // The upper bound leaves room for PowerShell to start and compile the script's
    // helper type on a loaded Windows runner.
    assert!(
        elapsed >= work && elapsed < work + std::time::Duration::from_secs(30),
        "took {elapsed:?}"
    );

    assert!(h.shutdown().success());
}

/// The helper keeps polling a command that closed its output, so it reports the
/// command's exit soon after it happens. The command exits right after it has recorded
/// that it closed its output, and the clock starts when the test sees that record. Runs
/// on every platform: the POSIX runner polls the command at most 50 ms apart and the
/// Windows runner sleeps 50 ms between its checks.
///
/// On POSIX the fastest of eight runs must report the exit within 250 ms, which a
/// loaded machine still meets and a poll interval of 300 ms or more does not. On
/// Windows the command is a PowerShell script that takes seconds to start and whose
/// own exit takes longer, so one run is checked against 4 seconds.
#[test]
fn test_helper_reports_exit_soon_after_command_that_closed_output_exits() {
    let mut h = Helper::spawn();
    let tempdir = tempfile::tempdir().unwrap();
    let (runs, bound_ms) = if cfg!(windows) { (1, 4000) } else { (8, 250) };

    let mut fastest = std::time::Duration::MAX;
    for run in 0..runs {
        let marker = tempdir.path().join(format!("finished-{run}"));
        h.send(&closes_output_then_finishes_cmd(&marker, 9, 0));
        wait_until_output_closed(&marker);
        let closed = std::time::Instant::now();
        let resp = h.read_until_done();
        fastest = fastest.min(closed.elapsed());
        assert_eq!(resp.last().unwrap()["exited"], 9, "responses: {resp:?}");
    }
    assert!(
        fastest < std::time::Duration::from_millis(bound_ms),
        "the fastest of {runs} exits was reported {fastest:?} after the command closed its output"
    );

    assert!(h.shutdown().success());
}

#[test]
fn test_helper_sequential_commands() {
    let mut h = Helper::spawn();

    h.send(&echo_cmd("hello"));
    let resp = h.read_until_done();
    assert!(
        resp.iter().any(|v| v.get("pid").is_some()),
        "should get pid"
    );
    assert!(
        resp.iter().any(|v| v
            .get("out")
            .and_then(|o| o.as_str())
            .is_some_and(|s| s.contains("hello"))),
        "should get hello output, got: {resp:?}"
    );
    assert_eq!(
        resp.last().unwrap()["exited"],
        0,
        "first command should exit 0"
    );

    h.send(&echo_cmd("world"));
    let resp = h.read_until_done();
    assert!(
        resp.iter().any(|v| v
            .get("out")
            .and_then(|o| o.as_str())
            .is_some_and(|s| s.contains("world"))),
        "should get world output, got: {resp:?}"
    );
    assert_eq!(
        resp.last().unwrap()["exited"],
        0,
        "second command should exit 0"
    );

    assert!(h.shutdown().success());
}

#[test]
fn test_helper_child_exit_code() {
    let mut h = Helper::spawn();

    h.send(&exit_with_code_cmd(42));
    let resp = h.read_until_done();
    assert_eq!(
        resp.last().unwrap()["exited"],
        42,
        "should get exit code 42"
    );

    assert!(h.shutdown().success());
}

#[test]
fn test_helper_command_not_found() {
    let mut h = Helper::spawn();

    let cwd = tmp_cwd().replace('\\', "\\\\");
    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "command": "nonexistent_binary_xyz_12345", "args": [], "env": {{}}, "cwd": "{cwd}"}}"#
    ));
    let resp = h.read_until_done();
    assert!(
        resp.last().unwrap().get("error").is_some(),
        "should get error for nonexistent binary, got: {resp:?}"
    );

    assert!(h.shutdown().success());
}

#[test]
fn test_helper_env_vars() {
    let mut h = Helper::spawn();

    h.send(&echo_env_var_cmd("MY_VAR", "test_value"));
    let resp = h.read_until_done();
    assert!(
        resp.iter().any(|v| {
            v.get("out")
                .and_then(|o| o.as_str())
                .is_some_and(|s| s.contains("test_value"))
        }),
        "output should contain test_value, got: {resp:?}"
    );
    assert_eq!(resp.last().unwrap()["exited"], 0);

    assert!(h.shutdown().success());
}

#[test]
fn test_helper_protocol_error() {
    let mut h = Helper::spawn();

    // Send malformed JSON
    h.send("this is not json");
    let resp = h.read_line();
    assert!(
        resp.get("error").is_some(),
        "should get error for malformed JSON"
    );
    let err_msg = resp["error"].as_str().unwrap();
    assert!(
        err_msg.starts_with("parse error:"),
        "error should start with 'parse error:', got: {err_msg}"
    );

    // Helper should still work after protocol error
    h.send(&echo_cmd("still_alive"));
    let resp = h.read_until_done();
    assert!(
        resp.iter().any(|v| v
            .get("out")
            .and_then(|o| o.as_str())
            .is_some_and(|s| s.contains("still_alive"))),
        "command after protocol error should produce output"
    );
    assert_eq!(
        resp.last().unwrap()["exited"],
        0,
        "command after protocol error should succeed"
    );

    assert!(h.shutdown().success());
}

/// A Run request of about 600 KB runs. Its size is in its environment (20
/// variables of 30,000 bytes), which with the inherited environment stays
/// under macOS's 1 MiB for arguments and environment together, the smallest
/// limit of the three platforms.
#[test]
fn test_helper_large_run_request() {
    let mut h = Helper::spawn();

    let mut env = serde_json::Map::new();
    for i in 0..20 {
        env.insert(format!("PAD_{i}"), "p".repeat(30_000).into());
    }
    env.insert("MARK".into(), "large_request_ok".into());
    let (command, args) = if cfg!(windows) {
        ("cmd", ["/c", "echo %MARK%"])
    } else {
        ("sh", ["-c", "echo $MARK"])
    };
    let run = serde_json::json!({
        "token": TEST_TOKEN, "command": command, "args": args, "env": env, "cwd": tmp_cwd(),
    })
    .to_string();
    assert!(run.len() > 600_000, "{}", run.len());
    h.send(&run);
    let resp = h.read_until_done();
    assert!(
        resp.iter().any(|v| v
            .get("out")
            .and_then(|o| o.as_str())
            .is_some_and(|s| s.contains("large_request_ok"))),
        "should get the marker, got: {resp:?}"
    );
    assert_eq!(resp.last().unwrap()["exited"], 0, "{resp:?}");

    assert!(h.shutdown().success());
}

/// A request line over the 8 MiB limit gets one error response, and the
/// helper reads the next request whole.
#[test]
fn test_helper_request_over_the_limit() {
    let mut h = Helper::spawn();

    let pad = "a".repeat(9 * 1024 * 1024);
    let cwd = tmp_cwd().replace('\\', "\\\\");
    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "command": "echo", "args": ["{pad}"], "env": {{}}, "cwd": "{cwd}"}}"#
    ));
    assert_eq!(
        h.read_line(),
        serde_json::json!({
            "error": "stdin read error: request line is over the 8388608-byte limit"
        })
    );

    h.send(&echo_cmd("after_the_long_line"));
    let resp = h.read_until_done();
    assert!(
        resp.iter().any(|v| v
            .get("out")
            .and_then(|o| o.as_str())
            .is_some_and(|s| s.contains("after_the_long_line"))),
        "should get the next command's output, got: {resp:?}"
    );
    assert_eq!(resp.last().unwrap()["exited"], 0, "{resp:?}");

    assert!(h.shutdown().success());
}

/// A blank line gets no response, and a line that isn't UTF-8 gets one
/// error response; either way the helper reads the next request.
#[test]
fn test_helper_blank_and_non_utf8_lines() {
    let mut h = Helper::spawn();

    writeln!(h.stdin).unwrap();
    h.stdin.write_all(b"  \t \n").unwrap();
    h.stdin.write_all(b"{\"token\": \"\xff\"}\n").unwrap();
    h.stdin.flush().unwrap();
    assert_eq!(
        h.read_line(),
        serde_json::json!({"error": "stdin read error: stream did not contain valid UTF-8"})
    );

    h.send(&echo_cmd("after_the_odd_lines"));
    let resp = h.read_until_done();
    assert!(
        resp.iter().any(|v| v
            .get("out")
            .and_then(|o| o.as_str())
            .is_some_and(|s| s.contains("after_the_odd_lines"))),
        "the blank lines must get no response and the next command must run: {resp:?}"
    );
    assert_eq!(resp.last().unwrap()["exited"], 0, "{resp:?}");

    assert!(h.shutdown().success());
}

// ════════════════════════════════════════════════════════════════════
// POSIX-only tests
// ════════════════════════════════════════════════════════════════════

/// The helper's peak memory in KiB (`VmHWM`), from `/proc`.
#[cfg(target_os = "linux")]
fn peak_rss_kib(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let line = status
        .lines()
        .find(|l| l.starts_with("VmHWM:"))
        .expect("VmHWM in /proc/<pid>/status");
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// A 64 MiB line between commands is skipped, not kept: the helper gets one
/// error response for it and its peak memory stays under 32 MiB, against the
/// 8 MiB it may keep of the line.
#[cfg(target_os = "linux")]
#[test]
fn test_helper_skips_a_long_line_between_commands_in_bounded_memory() {
    let mut h = Helper::spawn();
    h.send(&"x".repeat(64 << 20));
    assert_eq!(
        h.read_line(),
        serde_json::json!({
            "error": "stdin read error: request line is over the 8388608-byte limit"
        })
    );
    let peak = peak_rss_kib(h.child.id());
    assert!(peak < 32 * 1024, "peak memory {peak} KiB");
    assert!(h.shutdown().success());
}

/// A 64 MiB line while a command runs is skipped with no response, and the
/// Cancel after it is applied. On Linux the helper's peak memory stays
/// under 6 MiB, which keeping 8 MiB of the line would not: the runner
/// keeps at most 4 KiB of a line.
#[cfg(unix)]
#[test]
fn test_helper_skips_a_long_line_during_a_run_unix() {
    let mut h = Helper::spawn();
    h.send(&long_running_run_json());
    assert!(h.read_line().get("pid").is_some());
    h.send(&"x".repeat(64 << 20));
    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "cancel": "TERMINATE"}}"#
    ));
    let resp = h.read_until_done();
    assert!(
        resp.last().unwrap().get("exited").is_some(),
        "the Cancel after the long line must end the command: {resp:?}"
    );
    assert!(
        resp.iter().all(|v| v.get("error").is_none()),
        "the long line must get no response during the run: {resp:?}"
    );
    #[cfg(target_os = "linux")]
    {
        let peak = peak_rss_kib(h.child.id());
        assert!(peak < 6 * 1024, "peak memory {peak} KiB");
    }
    assert!(h.shutdown().success());
}

/// A Cancel padded past the runner's 4 KiB limit is dropped whole, though
/// its first 4 KiB is a valid command: the command runs to its end.
#[cfg(unix)]
#[test]
fn test_helper_drops_an_over_limit_cancel_during_a_run_unix() {
    let mut h = Helper::spawn();
    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "command": "sh", "args": ["-c", "sleep 1; echo survived"], "env": {{}}, "cwd": "{}"}}"#,
        tmp_cwd()
    ));
    assert!(h.read_line().get("pid").is_some());
    let cancel = format!(r#"{{"token": "{TEST_TOKEN}", "cancel": "TERMINATE"}}"#);
    h.send(&format!("{cancel}{}", " ".repeat(5000)));
    let resp = h.read_until_done();
    assert!(
        resp.iter()
            .any(|v| v.get("out").and_then(|o| o.as_str()) == Some("survived")),
        "the over-limit Cancel must not end the command: {resp:?}"
    );
    assert_eq!(resp.last().unwrap()["exited"], 0, "{resp:?}");
    assert!(h.shutdown().success());
}

#[cfg(unix)]
#[test]
fn test_helper_cancel_during_execution_unix() {
    let mut h = Helper::spawn();

    h.send(&long_running_run_json());
    let pid_resp = h.read_line();
    assert!(pid_resp.get("pid").is_some(), "should get pid");

    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "cancel": "NOTIFY_THEN_TERMINATE", "notifyPeriodInSeconds": 5}}"#
    ));

    let resp = h.read_until_done();
    let last = resp.last().unwrap();
    assert!(last.get("exited").is_some());
    assert_ne!(
        last["exited"], 0,
        "cancelled process should have non-zero exit code"
    );

    assert!(h.shutdown().success());
}

#[cfg(unix)]
#[test]
fn test_helper_crash_during_execution_unix() {
    // If the helper itself dies mid-command, reading should return EOF/error
    // rather than hang.
    let mut h = Helper::spawn();
    let helper_pid = h.child.id();

    h.send(&long_running_run_json());
    let pid_resp = h.read_line();
    assert!(pid_resp.get("pid").is_some());

    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(helper_pid as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("kill helper");

    let mut line = String::new();
    let _ = h.reader.read_line(&mut line);
    // The key assertion: we got here without hanging.
}

// ════════════════════════════════════════════════════════════════════
// Windows-only tests
// ════════════════════════════════════════════════════════════════════

#[cfg(windows)]
#[test]
fn test_helper_terminate_during_execution_windows() {
    // TERMINATE is a hard kill — works regardless of console state, so this
    // is the reliable cancellation path to assert on.
    let mut h = Helper::spawn();

    h.send(&long_running_run_json());
    let pid_resp = h.read_line();
    assert!(pid_resp.get("pid").is_some(), "should get pid");
    let child_pid = pid_resp["pid"].as_u64().unwrap() as u32;

    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "cancel": "TERMINATE"}}"#
    ));

    let start = std::time::Instant::now();
    let resp = h.read_until_done();
    let elapsed = start.elapsed();

    let last = resp.last().unwrap();
    assert!(last.get("exited").is_some(), "got: {resp:?}");
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "TERMINATE should kill quickly, took {elapsed:?}"
    );

    // The child PID should no longer exist.
    assert!(
        !process_is_alive(child_pid),
        "child pid {child_pid} should be dead after TERMINATE"
    );

    assert!(h.shutdown().success());
}

#[cfg(windows)]
#[test]
fn test_helper_ctrl_break_falls_back_to_terminate_windows() {
    // NOTIFY_THEN_TERMINATE sends a platform-appropriate soft signal (CTRL_BREAK
    // on Windows) and, if the child doesn't exit within the notify period, the
    // helper escalates to a hard kill. Either way the child should die and the
    // helper should report `exited`.
    let mut h = Helper::spawn();

    h.send(&long_running_run_json());
    let pid_resp = h.read_line();
    let child_pid = pid_resp["pid"].as_u64().unwrap() as u32;

    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "cancel": "NOTIFY_THEN_TERMINATE", "notifyPeriodInSeconds": 5}}"#
    ));

    let start = std::time::Instant::now();
    let resp = h.read_until_done();
    let elapsed = start.elapsed();

    let last = resp.last().unwrap();
    assert!(last.get("exited").is_some(), "got: {resp:?}");
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "cancel should finish within the grace window, took {elapsed:?}"
    );
    assert!(!process_is_alive(child_pid));

    assert!(h.shutdown().success());
}

#[cfg(windows)]
#[test]
fn test_helper_crash_during_execution_windows() {
    // If the helper itself dies mid-command, reading should return EOF/error
    // rather than hang. Additionally: the workload it spawned must die too.
    //
    // The helper places itself in a Job Object with KILL_ON_JOB_CLOSE at
    // startup, so when we TerminateProcess() it here, the kernel closes the
    // job and terminates every workload that inherited the job. Without this
    // guarantee, an orphaned workload would keep inherited handles alive and
    // can stall the cargo-test runner long enough for GitHub Actions'
    // watchdog to declare the runner lost.
    let mut h = Helper::spawn();
    let helper_pid = h.child.id();

    h.send(&long_running_run_json());
    let pid_resp = h.read_line();
    let workload_pid = pid_resp["pid"].as_u64().expect("pid in response") as u32;

    terminate_process(helper_pid);

    let mut line = String::new();
    let _ = h.reader.read_line(&mut line);
    // The helper's stdout pipe should be at EOF — got here without hanging.

    // Wait briefly for the kernel to tear down the job. KILL_ON_JOB_CLOSE
    // is synchronous with the last handle close, but the helper's pending
    // cleanup (and any time it takes for `ping` to actually exit after
    // being signalled) means we should give it a small grace window.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while process_is_alive(workload_pid) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    if process_is_alive(workload_pid) {
        // Defensive cleanup so we don't leak a `ping` into the next test —
        // an orphan here would do exactly what we're trying to prevent.
        terminate_process(workload_pid);
        panic!(
            "workload pid {workload_pid} survived helper crash; \
             Job Object KILL_ON_JOB_CLOSE not enforced — \
             this indicates the helper is leaking grandchildren \
             on abnormal exit, which can stall CI."
        );
    }
}

// ────────────────────────────────────────────────────────────────────
// Windows executable resolution inside the helper (runner_win.rs::
// locate_executable). Same-user spawn of the helper binary; mirrors the
// host-side test_win32_locate.rs suite for the cross-user spawn path.
// ────────────────────────────────────────────────────────────────────

/// Build a run-command JSON with an explicit PATH env var.
#[cfg(windows)]
fn run_with_path_json(command: &str, path_value: &str, cwd: &str) -> String {
    format!(
        r#"{{"token": "{TEST_TOKEN}", "command": "{}", "args": [], "env": {{"PATH": "{}"}}, "cwd": "{}"}}"#,
        command,
        path_value.replace('\\', "\\\\"),
        cwd.replace('\\', "\\\\")
    )
}

/// Write a `.bat` that prints `marker` (CRLF line endings).
#[cfg(windows)]
fn write_bat(path: &std::path::Path, marker: &str) {
    std::fs::write(path, format!("@echo off\r\necho {marker}\r\n")).unwrap();
}

/// A `.bat` in an earlier PATH directory must beat an `.exe` in a later
/// one — the helper resolves PATHEXT-aware before spawning.
#[cfg(windows)]
#[test]
fn test_helper_windows_bat_earlier_in_path_beats_exe_later() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir_a = tmp.path().join("dirA");
    let dir_b = tmp.path().join("dirB");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    write_bat(&dir_a.join("pick.bat"), "HELPER-BAT-A");
    let system32 = PathBuf::from(std::env::var("SYSTEMROOT").unwrap()).join("System32");
    std::fs::copy(system32.join("whoami.exe"), dir_b.join("pick.exe")).unwrap();

    let path_value = format!("{};{}", dir_a.display(), dir_b.display());
    let mut h = Helper::spawn();
    h.send(&run_with_path_json(
        "pick",
        &path_value,
        &tmp.path().to_string_lossy(),
    ));
    let resp = h.read_until_done();
    assert!(
        resp.iter()
            .any(|v| v.get("out").and_then(|o| o.as_str()) == Some("HELPER-BAT-A")),
        "expected the .bat in the earlier PATH directory to win; responses: {resp:?}"
    );
    h.shutdown();
}

/// The working directory (the session dir, in production) is searched
/// first, before PATH.
#[cfg(windows)]
#[test]
fn test_helper_windows_cwd_searched_first() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir_a = tmp.path().join("dirA");
    let cwd = tmp.path().join("cwd");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    write_bat(&dir_a.join("dup.bat"), "FROM-PATH");
    write_bat(&cwd.join("dup.bat"), "FROM-CWD");

    let mut h = Helper::spawn();
    h.send(&run_with_path_json(
        "dup",
        &dir_a.to_string_lossy(),
        &cwd.to_string_lossy(),
    ));
    let resp = h.read_until_done();
    assert!(
        resp.iter()
            .any(|v| v.get("out").and_then(|o| o.as_str()) == Some("FROM-CWD")),
        "expected the cwd match to win over PATH; responses: {resp:?}"
    );
    h.shutdown();
}

/// A command absent from the run's PATH is a protocol error with the
/// Python-parity message — the helper must not fall back to its own PATH
/// or CreateProcessW's legacy search. `whoami` exists in System32, so
/// success here would prove a fallback leak.
#[cfg(windows)]
#[test]
fn test_helper_windows_absent_command_is_error() {
    let tmp = tempfile::TempDir::new().unwrap();
    let empty = tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();

    let mut h = Helper::spawn();
    h.send(&run_with_path_json(
        "whoami",
        &empty.to_string_lossy(),
        &empty.to_string_lossy(),
    ));
    let resp = h.read_until_done();
    let err = resp
        .iter()
        .find_map(|v| v.get("error").and_then(|e| e.as_str()))
        .unwrap_or_else(|| panic!("expected an error response; responses: {resp:?}"));
    assert_eq!(err, "Could not find executable file: whoami");
    h.shutdown();
}

/// The action's PATHEXT restricts candidates in the helper too: with
/// PATHEXT=.EXE, a `.bat` earlier in PATH is not runnable and the `.exe`
/// later in PATH must win (the helper must honor the run command's
/// PATHEXT, not its own process environment's).
#[cfg(windows)]
#[test]
fn test_helper_windows_action_pathext_restricts_candidates() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir_a = tmp.path().join("dirA");
    let dir_b = tmp.path().join("dirB");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    write_bat(&dir_a.join("pickext.bat"), "SHOULD-NOT-RUN");
    let system32 = PathBuf::from(std::env::var("SYSTEMROOT").unwrap()).join("System32");
    std::fs::copy(system32.join("whoami.exe"), dir_b.join("pickext.exe")).unwrap();

    let path_value = format!("{};{}", dir_a.display(), dir_b.display());
    let mut h = Helper::spawn();
    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "command": "pickext", "args": [], "env": {{"PATH": "{}", "PATHEXT": ".EXE"}}, "cwd": "{}"}}"#,
        path_value.replace('\\', "\\\\"),
        tmp.path().to_string_lossy().replace('\\', "\\\\")
    ));
    let resp = h.read_until_done();
    assert!(
        resp.iter().any(|v| v.get("exited").is_some()),
        "expected a clean exit; responses: {resp:?}"
    );
    assert!(
        !resp
            .iter()
            .any(|v| v.get("out").and_then(|o| o.as_str()) == Some("SHOULD-NOT-RUN")),
        "PATHEXT=.EXE must exclude the earlier .bat; responses: {resp:?}"
    );
    h.shutdown();
}

/// An explicit extension outside PATHEXT is not runnable through the
/// helper either: `.ps1` with a default PATHEXT is a protocol not-found
/// error, matching shutil.which — not a later spawn failure.
#[cfg(windows)]
#[test]
fn test_helper_windows_explicit_extension_outside_pathext_not_found() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir_a = tmp.path().join("dirA");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::write(dir_a.join("script.ps1"), "Write-Output 'hi'\r\n").unwrap();

    let mut h = Helper::spawn();
    // Pin PATHEXT explicitly: some hosts add .PS1 to their machine-wide
    // PATHEXT, which would legitimately make the .ps1 runnable.
    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "command": "script.ps1", "args": [], "env": {{"PATH": "{}", "PATHEXT": ".COM;.EXE;.BAT;.CMD;.VBS;.JS;.WS;.MSC"}}, "cwd": "{}"}}"#,
        dir_a.to_string_lossy().replace('\\', "\\\\"),
        tmp.path().to_string_lossy().replace('\\', "\\\\")
    ));
    let resp = h.read_until_done();
    let err = resp
        .iter()
        .find_map(|v| v.get("error").and_then(|e| e.as_str()))
        .unwrap_or_else(|| panic!("expected an error response; responses: {resp:?}"));
    assert_eq!(err, "Could not find executable file: script.ps1");
    h.shutdown();
}

/// A `.bat` invoked through the helper with an argument containing a
/// newline must fail with a protocol error, not run with a truncated
/// argument: the helper's spawn uses std::process::Command, whose
/// BatBadBut mitigation (CVE-2024-24576) refuses arguments it cannot
/// safely escape for cmd.exe — an embedded newline has no escape and
/// cmd.exe would silently truncate the argument there.
#[cfg(windows)]
#[test]
fn test_helper_windows_bat_with_newline_arg_is_error() {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir_a = tmp.path().join("dirA");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::write(dir_a.join("nltool.bat"), "@echo off\r\necho %1\r\n").unwrap();

    let mut h = Helper::spawn();
    // args contains a JSON-escaped newline (\n) inside the argument string.
    h.send(&format!(
        r#"{{"token": "{TEST_TOKEN}", "command": "nltool", "args": ["line one\nline two"], "env": {{"PATH": "{}"}}, "cwd": "{}"}}"#,
        dir_a.to_string_lossy().replace('\\', "\\\\"),
        tmp.path().to_string_lossy().replace('\\', "\\\\")
    ));
    let resp = h.read_until_done();
    let err = resp
        .iter()
        .find_map(|v| v.get("error").and_then(|e| e.as_str()))
        .unwrap_or_else(|| panic!("expected an error response; responses: {resp:?}"));
    assert!(
        err.contains("batch file arguments are invalid"),
        "expected std's batch-argument rejection over the protocol; got: {err}"
    );
    h.shutdown();
}

/// When the run's env has no PATH, the helper falls back to its own
/// environment's PATH (the target user's PATH in production).
#[cfg(windows)]
#[test]
fn test_helper_windows_falls_back_to_helper_path() {
    // echo_cmd sends env: {} — "cmd" resolves via the helper's own PATH.
    let mut h = Helper::spawn();
    h.send(&echo_cmd("fallback-ok"));
    let resp = h.read_until_done();
    assert!(
        resp.iter()
            .any(|v| v.get("out").and_then(|o| o.as_str()) == Some("fallback-ok")),
        "expected cmd to resolve via the helper's own PATH; responses: {resp:?}"
    );
    h.shutdown();
}

// ────────────────────────────────────────────────────────────────────
// Windows helpers for the tests above.
// ────────────────────────────────────────────────────────────────────

#[cfg(windows)]
fn process_is_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                let mut code: u32 = 0;
                let alive =
                    GetExitCodeProcess(h, &mut code).is_ok() && code == STILL_ACTIVE.0 as u32;
                let _ = CloseHandle(h);
                alive
            }
            Err(_) => false,
        }
    }
}

#[cfg(windows)]
fn terminate_process(pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(h, 1);
            let _ = CloseHandle(h);
        }
    }
}
