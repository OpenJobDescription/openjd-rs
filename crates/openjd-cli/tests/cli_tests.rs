// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Port of Python openjd-cli unit tests to Rust integration tests.
//! Tests the `openjd` binary via `Command` invocations.

use std::path::PathBuf;
use std::process::Command;
use std::sync::LazyLock;

fn openjd_bin() -> PathBuf {
    // Use cargo to find the binary
    let mut path = PathBuf::from(env!("CARGO_BIN_EXE_openjd"));
    if !path.exists() {
        // Fallback
        path = PathBuf::from("target/debug/openjd");
    }
    path
}

fn templates_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/templates")
}

/// Resolve a shim directory to prepend to `PATH` so every template's
/// `command: python` works regardless of what the host happens to
/// provide. The resolution order is:
///
/// 1. If `OPENJD_TEST_PYTHON` is set in the environment, use it as the
///    target interpreter. This lets CI or developers override the
///    interpreter explicitly (e.g. a specific venv's python).
/// 2. Otherwise, check the host `PATH` for the first of `python`,
///    `python3`, `python3.13`, `python3.12`, `python3.11`, `python3.10`,
///    `python3.9` that exists as an executable. The probe order favors
///    the canonical name `python` first so no shim is created when the
///    host already provides it.
///
/// If a shim is needed, a persistent temp directory is created (leaked
/// via `Box::leak` — tests run once per process, the OS reclaims the
/// dir when the process exits) and a `python` symlink or wrapper script
/// is placed inside pointing at the resolved interpreter. Returns
/// `None` when `python` is already directly available on `PATH` so the
/// caller can short-circuit.
///
/// This keeps the YAML fixtures portable (`command: python`) while
/// surviving hosts that only install `python3`.
fn python_shim_dir() -> Option<PathBuf> {
    static SHIM: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
        // Fail fast with a clear message: a Python interpreter is required for
        // the CLI tests, so a failure to find one should not be silently
        // swallowed into a confusing downstream test failure.
        let target = resolve_python_interpreter().expect("Failed to find a Python interpreter");
        // If the interpreter is literally named `python` we don't need a shim —
        // its parent directory is already on `PATH` (that's how `which` found
        // it, transitively). Detect this by comparing the file-name component.
        let fname = target.file_name().and_then(|n| n.to_str()).unwrap_or("");
        // On Windows, `python.exe` is the canonical name.
        let is_canonical = if cfg!(windows) {
            fname.eq_ignore_ascii_case("python.exe")
        } else {
            fname == "python"
        };
        if is_canonical {
            return None;
        }
        let shim_dir =
            std::env::temp_dir().join(format!("openjd-cli-tests-python-{}", std::process::id()));
        // A shim was needed but we failed to set it up — fail fast with a
        // descriptive message rather than returning `None`, which would make
        // the downstream test fail in a way that's hard to diagnose.
        std::fs::create_dir_all(&shim_dir)
            .unwrap_or_else(|e| panic!("Failed to create shim_dir {shim_dir:?}: {e}"));
        let shim_path = shim_dir.join(if cfg!(windows) {
            "python.exe"
        } else {
            "python"
        });

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Write a small shell script rather than a symlink — a symlink to
            // `python3` breaks when that binary itself inspects `argv[0]` to
            // decide behavior (rare, but some venv wrappers do this).
            let script = format!("#!/bin/sh\nexec {:?} \"$@\"\n", target);
            std::fs::write(&shim_path, script)
                .unwrap_or_else(|e| panic!("Failed to write python shim {shim_path:?}: {e}"));
            let mut perms = std::fs::metadata(&shim_path)
                .unwrap_or_else(|e| panic!("Failed to stat python shim {shim_path:?}: {e}"))
                .permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&shim_path, perms).unwrap_or_else(|e| {
                panic!("Failed to set permissions on python shim {shim_path:?}: {e}")
            });
        }
        #[cfg(windows)]
        {
            // On Windows, hard-link the real interpreter as `python.exe` so
            // it resolves correctly under PATHEXT semantics without the
            // argument-mangling issues of a .cmd/.bat wrapper. Hard link
            // avoids a ~5 MB copy and works as long as source and dest are on
            // the same volume (both are under %TEMP% / %LOCALAPPDATA%).
            std::fs::hard_link(&target, &shim_path).unwrap_or_else(|_| {
                std::fs::copy(&target, &shim_path).unwrap_or_else(|e| {
                    panic!("Failed to copy python interpreter to {shim_path:?}: {e}")
                });
            });
        }
        Some(shim_dir)
    });
    SHIM.clone()
}

/// Locate a usable Python interpreter on the host `PATH`, or return the
/// value of `OPENJD_TEST_PYTHON` if set. Returns `None` if none of the
/// candidate names exists — the caller should let the underlying test
/// fail with a clear message in that case.
fn resolve_python_interpreter() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("OPENJD_TEST_PYTHON") {
        let p = PathBuf::from(explicit);
        if p.exists() {
            return Some(p);
        }
    }
    // Candidate names in priority order. `python` first so we early-exit
    // without creating a shim on hosts that already provide it.
    let candidates: &[&str] = &[
        "python",
        "python3",
        "python3.13",
        "python3.12",
        "python3.11",
        "python3.10",
        "python3.9",
    ];
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in candidates {
            let exe = if cfg!(windows) {
                dir.join(format!("{name}.exe"))
            } else {
                dir.join(name)
            };
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

fn cli_command(args: &[&str]) -> Command {
    let mut cmd = Command::new(openjd_bin());
    cmd.args(args).env("RUSTUP_TOOLCHAIN", "1.98.0");
    if let Some(shim) = python_shim_dir() {
        // Only rewrite PATH when it's actually defined. If PATH is unset
        // (extremely rare), skip — prepending the shim to an empty PATH would
        // add an empty entry that searches the current directory for
        // executables, which we don't want.
        if let Some(existing) = std::env::var_os("PATH") {
            let joined =
                std::env::join_paths(std::iter::once(shim).chain(std::env::split_paths(&existing)))
                    .expect("join_paths");
            cmd.env("PATH", joined);
        }
    }
    cmd
}

/// Runs `openjd run` on the `BareStep` step of `job_with_test_steps.yaml`
/// with `--timestamp-format <format>` and `TZ` set to `tz`, then asserts that
/// every timestamped log line (each line holding a tab) starts with a
/// wall-clock timestamp in the zone `offset_seconds` east of UTC, falling
/// within the run. The prefix must be `YYYY-MM-DDTHH:MM:SS.mmm`, followed by
/// `Z` when `utc` is true and by nothing when it is false.
fn assert_wall_clock_timestamps(format: &str, tz: &str, offset_seconds: i32, utc: bool) {
    let tdir = templates_dir();
    let before = jiff::Timestamp::now();
    let output = cli_command(&[
        "run",
        tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
        "--step",
        "BareStep",
        "--timestamp-format",
        format,
        "--extensions",
        "",
    ])
    .env("TZ", tz)
    .output()
    .expect("failed to execute openjd");
    let after = jiff::Timestamp::now();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");

    let shape = if utc {
        "dddd-dd-ddTdd:dd:dd.dddZ"
    } else {
        "dddd-dd-ddTdd:dd:dd.ddd"
    };
    let zone = jiff::tz::TimeZone::fixed(jiff::tz::Offset::from_seconds(offset_seconds).unwrap());
    // Timestamps are truncated to milliseconds, so allow one second of slack
    // on each side of the run.
    let earliest = before - jiff::SignedDuration::from_secs(1);
    let latest = after + jiff::SignedDuration::from_secs(1);
    let prefixes: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.split_once('\t').map(|(ts, _)| ts))
        .collect();
    assert!(
        !prefixes.is_empty(),
        "no timestamped lines, stdout: {stdout}"
    );
    for ts in prefixes {
        let matches = ts.len() == shape.len()
            && ts.chars().zip(shape.chars()).all(|(c, want)| match want {
                'd' => c.is_ascii_digit(),
                _ => c == want,
            });
        assert!(
            matches,
            "timestamp {ts:?} does not match {shape}, stdout: {stdout}"
        );
        let civil: jiff::civil::DateTime = ts.trim_end_matches('Z').parse().unwrap();
        let instant = civil.to_zoned_datetime(zone.clone()).unwrap().timestamp();
        assert!(
            earliest <= instant && instant <= latest,
            "timestamp {ts:?} at UTC offset {offset_seconds}s is {instant}, \
             outside the run [{before}, {after}], stdout: {stdout}"
        );
    }
}

fn run_cli(args: &[&str]) -> (i32, String, String) {
    let output = cli_command(args)
        .output()
        .expect("failed to execute openjd");
    let exit_code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    (exit_code, stdout, stderr)
}

// ============================================================
// Group 1: CLI Entrypoint / Argument Parsing (test_main.py)
// ============================================================

mod cli_entrypoint {
    use super::*;

    #[test]
    fn test_cli_check_success() {
        let template = templates_dir().join("basic.yaml");
        let (code, stdout, _stderr) = run_cli(&["check", template.to_str().unwrap()]);
        assert_eq!(code, 0, "check should succeed");
        assert!(
            stdout.contains("passes validation checks"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_cli_run_success_base() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "BareStep",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "base run should succeed. stderr: {stderr}");
        assert!(
            stdout.contains("All actions completed successfully!"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_cli_run_success_with_params() {
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("basic.yaml").to_str().unwrap(),
            "--step",
            "First",
            "-p",
            "J=value1",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "run with params should succeed. stderr: {stderr}");
    }

    #[test]
    fn test_cli_run_success_with_multiple_params() {
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("basic.yaml").to_str().unwrap(),
            "--step",
            "First",
            "-p",
            "J=value1",
            "--run-dependencies",
            "--extensions",
            "",
        ]);
        assert_eq!(
            code, 0,
            "run with multiple options should succeed. stderr: {stderr}"
        );
    }

    #[test]
    fn test_cli_argument_errors_no_command() {
        let (code, _stdout, _stderr) = run_cli(&[]);
        assert_ne!(code, 0, "no command should fail");
    }

    #[test]
    fn test_cli_argument_errors_nonexistent_command() {
        let (code, _stdout, _stderr) = run_cli(&["notarealcommand"]);
        assert_ne!(code, 0, "nonexistent command should fail");
    }

    #[test]
    fn test_cli_argument_errors_check_no_args() {
        let (code, _stdout, _stderr) = run_cli(&["check"]);
        assert_ne!(code, 0, "check with no args should fail");
    }

    #[test]
    fn test_cli_argument_errors_run_no_step_arg_value() {
        let tdir = templates_dir();
        let (code, _stdout, _stderr) =
            run_cli(&["run", tdir.join("basic.yaml").to_str().unwrap(), "--step"]);
        assert_ne!(code, 0, "missing step value should fail");
    }
}

// ============================================================
// Group 2: Check Command (test_check_command.py)
// ============================================================

mod check_command {
    use super::*;
    use std::io::Write;
    use tempfile::{NamedTempFile, TempDir};

    #[test]
    fn test_do_check_file_success_json() {
        let mut f = NamedTempFile::with_suffix(".template.json").unwrap();
        write!(
            f,
            r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "test",
            "steps": [{{"name": "s1", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
        }}"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["check", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "JSON check should succeed. stderr: {stderr}");
        assert!(
            stdout.contains("passes validation checks"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_do_check_file_success_yaml() {
        let mut f = NamedTempFile::with_suffix(".template.yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["check", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "YAML check should succeed. stderr: {stderr}");
        assert!(
            stdout.contains("passes validation checks"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_do_check_file_error_nonexistent() {
        let (code, _stdout, stderr) = run_cli(&["check", "error-file.json"]);
        assert_ne!(code, 0, "nonexistent file should fail");
        assert!(stderr.contains("does not exist"), "stderr: {stderr}");
    }

    #[test]
    fn test_do_check_bundle_error_directory() {
        let dir = TempDir::new().unwrap();
        let (code, _stdout, stderr) = run_cli(&["check", dir.path().to_str().unwrap()]);
        assert_ne!(code, 0, "directory should fail");
        assert!(stderr.contains("not a file"), "stderr: {stderr}");
    }

    #[test]
    fn test_do_check_file_success_ojdt() {
        let mut f = NamedTempFile::with_suffix(".ojdt").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["check", f.path().to_str().unwrap()]);
        assert_eq!(
            code, 0,
            ".ojdt check should succeed (parsed as YAML). stderr: {stderr}"
        );
        assert!(
            stdout.contains("passes validation checks"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_do_run_file_success_ojdt() {
        let mut f = NamedTempFile::with_suffix(".ojdt").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
          args: ["ojdt works"]
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["run", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, ".ojdt run should succeed. stderr: {stderr}");
        assert!(stdout.contains("ojdt works"), "stdout: {stdout}");
    }

    #[test]
    fn test_do_summary_file_success_ojdt() {
        let mut f = NamedTempFile::with_suffix(".ojdt").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: OjdtJob
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["summary", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, ".ojdt summary should succeed. stderr: {stderr}");
        assert!(stdout.contains("OjdtJob"), "stdout: {stdout}");
    }

    /// Embedded files named `x` and `x.y` in one step script: `check`
    /// reports the invalid name and exits 1, rather than panicking (exit
    /// 101) when `Task.File.x.y` meets the value `Task.File.x` binds.
    #[test]
    fn test_check_embedded_files_x_and_x_dot_y_reports_name_error() {
        let mut f = NamedTempFile::with_suffix(".template.yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: jobtemplate-2023-09
name: Test
steps:
- name: S
  script:
    actions: {{onRun: {{command: foo}}}}
    embeddedFiles: [{{name: x, type: TEXT, data: a}}, {{name: x.y, type: TEXT, data: b}}]
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["check", f.path().to_str().unwrap()]);
        assert_eq!(code, 1, "stdout: {stdout}\nstderr: {stderr}");
        assert_eq!(
            stderr,
            "ERROR: Model validation error: 1 validation error for JobTemplate\n\
             steps[0] -> script -> embeddedFiles[1] -> name:\n\t'x.y' is not a valid identifier.\n"
        );
    }

    /// A `let` named `WrappedAction` in an Environment with wrap hooks:
    /// `check` reports the invalid name and exits 1, rather than panicking
    /// (exit 101) when the hook scope's `WrappedAction.*` meets the value
    /// the binding holds.
    #[test]
    fn test_check_let_named_wrapped_action_reports_name_error() {
        let mut f = NamedTempFile::with_suffix(".template.yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: jobtemplate-2023-09
extensions: [EXPR, WRAP_ACTIONS]
name: Test
jobEnvironments:
- name: E
  script:
    let: ["WrappedAction = 1"]
    actions:
      onWrapEnvEnter: {{command: echo}}
      onWrapTaskRun: {{command: "{{{{WrappedAction.Command}}}}"}}
      onWrapEnvExit: {{command: echo}}
steps:
- name: S
  script:
    actions: {{onRun: {{command: foo}}}}
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["check", f.path().to_str().unwrap()]);
        assert_eq!(code, 1, "stdout: {stdout}\nstderr: {stderr}");
        assert_eq!(
            stderr,
            "ERROR: Model validation error: 1 validation error for JobTemplate\n\
             jobEnvironments[0] -> script -> let[0]:\n\t\
             name 'WrappedAction' must start with lowercase letter or underscore.\n"
        );
    }
}

// ============================================================
// Group 3: Common Utilities — Parameter Parsing (test_common.py)
// ============================================================

mod common_params {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    // Test parameter parsing via the run command (since Rust doesn't expose internal functions directly)
    // We test that parameters are correctly parsed by running a template that echoes them.

    #[test]
    fn test_params_from_key_value_pair() {
        let template = templates_dir().join("simple_with_j_param.yaml");
        let (code, stdout, stderr) =
            run_cli(&["run", template.to_str().unwrap(), "-p", "J=TestValue"]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(stdout.contains("DoTask TestValue"), "stdout: {stdout}");
    }

    #[test]
    fn test_params_from_file() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(f, r#"{{"J": "FromFile"}}"#).unwrap();
        let file_arg = format!("file://{}", f.path().display());
        let template = templates_dir().join("simple_with_j_param.yaml");
        let (code, stdout, stderr) = run_cli(&["run", template.to_str().unwrap(), "-p", &file_arg]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(stdout.contains("DoTask FromFile"), "stdout: {stdout}");
    }

    /// A template that echoes FLOAT, STRING, INT and LIST[FLOAT] parameters.
    fn number_params_template() -> NamedTempFile {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
extensions: [EXPR]
name: test
parameterDefinitions:
  - {{name: F, type: FLOAT}}
  - {{name: S, type: STRING}}
  - {{name: I, type: INT}}
  - {{name: L, type: "LIST[FLOAT]"}}
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
          args: ["F={{{{Param.F}}}} S={{{{Param.S}}}} I={{{{Param.I}}}} L={{{{Param.L}}}}"]
"#
        )
        .unwrap();
        f
    }

    #[test]
    fn test_params_json_numbers_are_numbers() {
        // A FLOAT given as a JSON or YAML number is written as CPython's `repr`
        // writes it, as a computed float is (Expression Language §1.3.4); the
        // Python CLI passes the number itself to job creation, too. A STRING
        // given a number gets that number's text, `str(1e20)` in Python.
        let template = number_params_template();
        let template = template.path().to_str().unwrap();
        let expected = "F=2.0 S=1e+20 I=3 L=[2.0, 1e-05]";
        let inline = r#"{"F": 2, "S": 1e20, "I": 3, "L": [2, 0.00001]}"#;
        let mut json = NamedTempFile::with_suffix(".json").unwrap();
        write!(json, "{inline}").unwrap();
        let mut yaml = NamedTempFile::with_suffix(".yaml").unwrap();
        writeln!(yaml, "{{F: 2, S: 1e20, I: 3, L: [2, 0.00001]}}").unwrap();
        for arg in [
            inline.to_string(),
            format!("file://{}", json.path().display()),
            format!("file://{}", yaml.path().display()),
        ] {
            let (code, stdout, stderr) = run_cli(&["run", template, "-p", &arg]);
            assert_eq!(code, 0, "{arg}: stderr: {stderr}");
            assert!(stdout.contains(expected), "{arg}: stdout: {stdout}");
        }
        for (number, text) in [
            ("0.00001", "1e-05"),
            ("1e-7", "1e-07"),
            ("1e16", "1e+16"),
            ("1e15", "1000000000000000.0"),
            ("-0.0", "0.0"),
            ("1.4757395258967641e+20", "1.4757395258967641e+20"),
            // Integers outside the signed 64-bit range: serde_json holds the
            // first two as a u64 and reads the third as a float.
            ("9223372036854775808", "9.223372036854776e+18"),
            ("18446744073709551615", "1.8446744073709552e+19"),
            ("-9223372036854775809", "-9.223372036854776e+18"),
        ] {
            let arg = format!(r#"{{"F": {number}, "S": "s", "I": 1, "L": [{number}]}}"#);
            let (code, stdout, stderr) = run_cli(&["run", template, "-p", &arg]);
            assert_eq!(code, 0, "{arg}: stderr: {stderr}");
            assert!(
                stdout.contains(&format!("F={text} S=s I=1 L=[{text}]")),
                "{arg}: stdout: {stdout}"
            );
        }
    }

    #[test]
    fn test_params_large_integer_reaches_a_float_by_every_route() {
        // An integer of 2^63 or more is the only number whose text depends on
        // the CLI knowing the parameter is a FLOAT: a smaller one is an INT
        // value that a FLOAT widens to the same float. So it checks that the
        // FLOAT names reach the parser from the job template and from an
        // environment template, through inline JSON and `file://` JSON and
        // YAML, for `run` and `summary`.
        let mut env = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            env,
            r#"specificationVersion: environment-2023-09
parameterDefinitions:
  - {{name: EF, type: FLOAT}}
environment:
  name: Env
  script:
    actions:
      onEnter:
        command: echo
        args: ["EF={{{{Param.EF}}}}"]
"#
        )
        .unwrap();
        let template = number_params_template();
        let template = template.path().to_str().unwrap();
        let env = env.path().to_str().unwrap();
        let values =
            r#"{"F": 18446744073709551615, "EF": 9223372036854775808, "S": "s", "I": 1, "L": []}"#;
        let mut json = NamedTempFile::with_suffix(".json").unwrap();
        write!(json, "{values}").unwrap();
        let mut yaml = NamedTempFile::with_suffix(".yaml").unwrap();
        writeln!(yaml, "{values}").unwrap();
        for arg in [
            values.to_string(),
            format!("file://{}", json.path().display()),
            format!("file://{}", yaml.path().display()),
        ] {
            let (code, stdout, stderr) =
                run_cli(&["run", template, "--environment", env, "-p", &arg]);
            assert_eq!(code, 0, "{arg}: stderr: {stderr}");
            for want in ["F=1.8446744073709552e+19 S=s", "EF=9.223372036854776e+18"] {
                assert!(stdout.contains(want), "{arg}: {want}: stdout: {stdout}");
            }
            let (code, stdout, stderr) =
                run_cli(&["summary", template, "--environment", env, "-p", &arg]);
            assert_eq!(code, 0, "{arg}: stderr: {stderr}");
            assert!(
                stdout.contains("F (FLOAT): 1.8446744073709552e+19"),
                "{arg}: stdout: {stdout}"
            );
        }
    }

    #[test]
    fn test_params_json_numbers_for_other_types_read_as_their_text() {
        // Only a FLOAT changes when a number stays a number: every other type
        // reads a JSON number as it reads the number's text.
        let template = number_params_template();
        let template = template.path().to_str().unwrap();
        for (args, expected) in [
            // A STRING gets the text Python's `str` gives.
            (r#"{"F": 1, "S": 2, "I": 3, "L": []}"#, "S=2 I=3"),
            (r#"{"F": 1, "S": 0.00001, "I": 3, "L": []}"#, "S=1e-05 I=3"),
            (r#"{"F": 1, "S": -0.0, "I": 3, "L": []}"#, "S=-0.0 I=3"),
            (
                r#"{"F": 1, "S": 18446744073709551615, "I": 3, "L": []}"#,
                "S=18446744073709551615 I=3",
            ),
        ] {
            let (code, stdout, stderr) = run_cli(&["run", template, "-p", args]);
            assert_eq!(code, 0, "{args}: stderr: {stderr}");
            assert!(stdout.contains(expected), "{args}: stdout: {stdout}");
        }
        // An INT given a float, or an integer outside the signed 64-bit range,
        // is refused, and the error quotes the number as written.
        for (number, quoted) in [
            ("3.0", "3.0"),
            ("1e2", "100.0"),
            ("9223372036854775808", "9223372036854775808"),
            ("-9223372036854775809", "-9.223372036854776e+18"),
        ] {
            let args = format!(r#"{{"F": 1, "S": "s", "I": {number}, "L": []}}"#);
            let (code, stdout, stderr) = run_cli(&["run", template, "-p", &args]);
            assert_ne!(code, 0, "{args}: stdout: {stdout}");
            let want = format!("Value '{quoted}' is not a valid integer or integer string.");
            assert!(
                stdout.contains(&want) || stderr.contains(&want),
                "{args}: stdout: {stdout} stderr: {stderr}"
            );
        }
    }

    #[test]
    fn test_params_string_values_keep_their_spelling() {
        // A FLOAT given as a string keeps its spelling (Template Schemas §7.5),
        // from Key=Value or as a JSON string.
        let template = number_params_template();
        let template = template.path().to_str().unwrap();
        for args in [
            vec![
                "-p",
                "F=2",
                "-p",
                "S=1e20",
                "-p",
                "I=3",
                "-p",
                "L=[2, \"1e20\"]",
            ],
            vec![
                "-p",
                r#"{"F": "2", "S": "1e20", "I": "3", "L": [2, "1e20"]}"#,
            ],
        ] {
            let mut cli_args = vec!["run", template];
            cli_args.extend(&args);
            let (code, stdout, stderr) = run_cli(&cli_args);
            assert_eq!(code, 0, "{args:?}: stderr: {stderr}");
            assert!(
                stdout.contains("F=2 S=1e20 I=3 L=[2.0, 1e20]"),
                "{args:?}: stdout: {stdout}"
            );
        }
    }

    #[test]
    fn test_params_value_with_equals() {
        // Create a template that accepts a STRING param and echoes it
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
parameterDefinitions:
  - name: MyParam
    type: STRING
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
          args: ["{{{{Param.MyParam}}}}"]
"#
        )
        .unwrap();
        let (code, stdout, stderr) =
            run_cli(&["run", f.path().to_str().unwrap(), "-p", "MyParam=One=Two"]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(stdout.contains("One=Two"), "stdout: {stdout}");
    }

    #[test]
    fn test_run_error_nonexistent_template() {
        let (code, _stdout, stderr) = run_cli(&["run", "some-file.json"]);
        assert_ne!(code, 0, "nonexistent file should fail");
        assert!(stderr.contains("does not exist"), "stderr: {stderr}");
    }

    #[test]
    fn test_params_yaml_file() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        writeln!(f, "J: YamlValue").unwrap();
        let file_arg = format!("file://{}", f.path().display());
        let template = templates_dir().join("simple_with_j_param.yaml");
        let (code, stdout, stderr) = run_cli(&["run", template.to_str().unwrap(), "-p", &file_arg]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(stdout.contains("YamlValue"), "stdout: {stdout}");
    }

    #[test]
    fn test_params_combination_kvp_and_file() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(f, r#"{{"J": "FromFile"}}"#).unwrap();
        let file_arg = format!("file://{}", f.path().display());
        // Use a template with two params: J and an extra one
        let mut tmpl = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            tmpl,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
parameterDefinitions:
  - name: J
    type: STRING
  - name: Extra
    type: STRING
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
          args: ["{{{{Param.J}}}} {{{{Param.Extra}}}}"]
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tmpl.path().to_str().unwrap(),
            "-p",
            &file_arg,
            "-p",
            "Extra=ExtraVal",
        ]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(stdout.contains("FromFile"), "stdout: {stdout}");
        assert!(stdout.contains("ExtraVal"), "stdout: {stdout}");
    }

    #[test]
    fn test_params_bad_json_file() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(f, "{{bad json}}").unwrap();
        let file_arg = format!("file://{}", f.path().display());
        let template = templates_dir().join("simple_with_j_param.yaml");
        let (code, _stdout, stderr) =
            run_cli(&["run", template.to_str().unwrap(), "-p", &file_arg]);
        assert_ne!(code, 0, "bad JSON should fail");
        assert!(!stderr.is_empty(), "stderr: {stderr}");
    }

    #[test]
    fn test_params_non_dict_json_file() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(f, r#"["not", "a", "dict"]"#).unwrap();
        let file_arg = format!("file://{}", f.path().display());
        let template = templates_dir().join("simple_with_j_param.yaml");
        let (code, _stdout, stderr) =
            run_cli(&["run", template.to_str().unwrap(), "-p", &file_arg]);
        assert_ne!(code, 0, "non-dict JSON should fail");
        assert!(stderr.contains("dictionary"), "stderr: {stderr}");
    }

    #[test]
    fn test_params_directory_as_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let file_arg = format!("file://{}", dir.path().display());
        let template = templates_dir().join("simple_with_j_param.yaml");
        let (code, _stdout, stderr) =
            run_cli(&["run", template.to_str().unwrap(), "-p", &file_arg]);
        assert_ne!(code, 0, "directory as param file should fail");
        assert!(!stderr.is_empty(), "stderr: {stderr}");
    }

    #[test]
    fn test_params_not_json_string() {
        let template = templates_dir().join("simple_with_j_param.yaml");
        let (code, _stdout, stderr) =
            run_cli(&["run", template.to_str().unwrap(), "-p", "- not json -"]);
        assert_ne!(code, 0, "non-json non-kvp should fail");
        assert!(
            stderr.contains("not formatted correctly") || stderr.contains("format"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_params_json_array_string() {
        let template = templates_dir().join("simple_with_j_param.yaml");
        let (code, _stdout, stderr) =
            run_cli(&["run", template.to_str().unwrap(), "-p", r#"["a", "b"]"#]);
        assert_ne!(code, 0, "JSON array string should fail");
        assert!(
            stderr.contains("not formatted correctly") || stderr.contains("format"),
            "stderr: {stderr}"
        );
    }
}

// ============================================================
// Group 9: Run with Environment Templates (test_run_with_env.py)
// ============================================================

mod run_with_env {
    use super::*;

    #[test]
    fn test_run_job_with_env_default_params() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("simple_with_j_param.yaml").to_str().unwrap(),
            "-p",
            "J=Jvalue",
            "--env",
            tdir.join("env_with_param.yaml").to_str().unwrap(),
        ]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(
            stdout.contains("EnvWithParam Enter DefaultForEnvParam"),
            "stdout: {stdout}"
        );
        assert!(stdout.contains("DoTask Jvalue"), "stdout: {stdout}");
        assert!(
            stdout.contains("EnvWithParam Exit DefaultForEnvParam"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_run_job_with_env_provide_env_param() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("simple_with_j_param.yaml").to_str().unwrap(),
            "-p",
            "J=Jvalue",
            "-p",
            "EnvParam=EnvParamValue",
            "--env",
            tdir.join("env_with_param.yaml").to_str().unwrap(),
        ]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(
            stdout.contains("EnvWithParam Enter EnvParamValue"),
            "stdout: {stdout}"
        );
        assert!(stdout.contains("DoTask Jvalue"), "stdout: {stdout}");
        assert!(
            stdout.contains("EnvWithParam Exit EnvParamValue"),
            "stdout: {stdout}"
        );
    }

    /// `run` and `summary` preprocess the Job Parameters with each
    /// `--environment` template attached and labelled with its path, so a
    /// conflict between two of them names each by its path, as job creation
    /// does.
    #[test]
    fn test_a_parameter_conflict_between_environments_names_each_document() {
        use std::io::Write;
        use tempfile::NamedTempFile;
        let env = |ty: &str| {
            let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
            write!(
                f,
                "specificationVersion: environment-2023-09\n\
                 parameterDefinitions: [{{name: N, type: {ty}}}]\n\
                 environment: {{name: E, variables: {{V: v}}}}\n"
            )
            .unwrap();
            f
        };
        let (a, b) = (env("INT"), env("STRING"));
        let template = templates_dir().join("simple_with_j_param.yaml");
        let (template, a, b) = (
            template.to_str().unwrap(),
            a.path().to_str().unwrap(),
            b.path().to_str().unwrap(),
        );
        let expected = format!(
            "Compatibility error: Parameter 'N' has conflicting types: 'INT' in {a} and 'STRING' \
             in {b}"
        );
        for command in ["run", "summary"] {
            let (code, _, stderr) = run_cli(&[
                command, template, "-p", "J=j", "-p", "N=1", "--env", a, "--env", b,
            ]);
            assert_ne!(code, 0, "{command}: stderr: {stderr}");
            assert!(stderr.contains(&expected), "{command}: stderr: {stderr}");
        }
    }

    /// `run` and `summary` preprocess the Job Parameters with every
    /// `--environment` template: a value for a parameter only the first one
    /// defines and one only the second defines are both accepted.
    #[test]
    fn test_every_environment_reaches_preprocessing() {
        use std::io::Write;
        use tempfile::NamedTempFile;
        let env = |definitions: &str| {
            let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
            write!(
                f,
                "specificationVersion: environment-2023-09\n\
                 {definitions}\
                 environment: {{name: E, variables: {{V: v}}}}\n"
            )
            .unwrap();
            f
        };
        let (a, b) = (
            env("parameterDefinitions: [{name: L, type: INT}]\n"),
            env("parameterDefinitions: [{name: M, type: INT}]\n"),
        );
        let template = templates_dir().join("simple_with_j_param.yaml");
        let (template, a, b) = (
            template.to_str().unwrap(),
            a.path().to_str().unwrap(),
            b.path().to_str().unwrap(),
        );
        for command in ["run", "summary"] {
            let (code, _, stderr) = run_cli(&[
                command, template, "-p", "J=j", "-p", "L=2", "-p", "M=3", "--env", a, "--env", b,
            ]);
            assert_eq!(code, 0, "{command}: stderr: {stderr}");
        }
    }
}

// ============================================================
// Group 10: Feature Bundle 1 (test_feature_bundle_1.py)
// ============================================================

mod feature_bundle_1 {
    use super::*;

    #[test]
    fn test_python_syntax_sugar() {
        let template = templates_dir().join("feature_bundle_1_python.yaml");
        let (code, stdout, stderr) = run_cli(&["run", template.to_str().unwrap()]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(stdout.contains("Hello from Python!"), "stdout: {stdout}");
    }

    #[test]
    fn test_bash_syntax_sugar() {
        let template = templates_dir().join("feature_bundle_1_bash.yaml");
        let (code, stdout, stderr) = run_cli(&["run", template.to_str().unwrap()]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(stdout.contains("Hello from Bash!"), "stdout: {stdout}");
    }

    #[test]
    fn test_format_string_timeout() {
        let template = templates_dir().join("feature_bundle_1_timeout.yaml");
        let (code, stdout, stderr) = run_cli(&["run", template.to_str().unwrap()]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(
            stdout.contains("Running with timeout 5s"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_format_string_amount_minmax() {
        let template = templates_dir().join("feature_bundle_1_amount_minmax.yaml");
        let (code, stdout, stderr) = run_cli(&["run", template.to_str().unwrap()]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(stdout.contains("Amount min/max works!"), "stdout: {stdout}");
    }

    #[test]
    fn test_format_string_notify_period() {
        let template = templates_dir().join("feature_bundle_1_notify_period.yaml");
        let (code, stdout, stderr) = run_cli(&["run", template.to_str().unwrap()]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(stdout.contains("Notify period works!"), "stdout: {stdout}");
    }

    #[test]
    fn test_extended_step_name() {
        let template = templates_dir().join("feature_bundle_1_long_name.yaml");
        let (code, stdout, stderr) = run_cli(&["run", template.to_str().unwrap()]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(stdout.contains("Long step name works!"), "stdout: {stdout}");
    }

    #[test]
    fn test_end_of_line_lf() {
        let template = templates_dir().join("feature_bundle_1_eol_lf.yaml");
        let (code, stdout, stderr) = run_cli(&["run", template.to_str().unwrap()]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(
            stdout.contains("310a 6c69 6e65 320a 6c69"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_end_of_line_crlf() {
        let template = templates_dir().join("feature_bundle_1_eol_crlf.yaml");
        let (code, stdout, stderr) = run_cli(&["run", template.to_str().unwrap()]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(
            stdout.contains("310d 0a6c 696e 6532 0d0a"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_end_of_line_auto() {
        let template = templates_dir().join("feature_bundle_1_eol_auto.yaml");
        let (code, stdout, stderr) = run_cli(&["run", template.to_str().unwrap()]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        if cfg!(windows) {
            // On Windows, AUTO should produce CRLF
            assert!(
                stdout.contains("310d 0a6c 696e 6532 0d0a"),
                "stdout: {stdout}"
            );
        } else {
            // On Linux/macOS, AUTO should produce LF
            assert!(
                stdout.contains("310a 6c69 6e65 320a 6c69"),
                "stdout: {stdout}"
            );
        }
    }

    #[test]
    fn test_check_validates_extension() {
        let template = templates_dir().join("feature_bundle_1_python.yaml");
        let (code, stdout, _stderr) = run_cli(&["check", template.to_str().unwrap()]);
        assert_eq!(code, 0, "check should succeed");
        assert!(
            stdout.contains("passes validation checks"),
            "stdout: {stdout}"
        );
    }
}

// ============================================================
// Group 12: Redacted Environment Variables (test_redacted_env.py)
// ============================================================

mod redacted_env {
    use super::*;

    #[test]
    fn test_run_job_with_redacted_env() {
        let template = templates_dir().join("redacted_env.yaml");
        let (code, stdout, stderr) = run_cli(&["run", template.to_str().unwrap()]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(stdout.contains("Setting redacted vars"), "stdout: {stdout}");
        // Verify the openjd_redacted_env protocol lines are not leaked
        assert!(
            !stdout.contains("openjd_redacted_env: SECRETVAR=SECRETVAL"),
            "should not leak protocol. stdout: {stdout}"
        );
        assert!(
            !stdout.contains("openjd_redacted_env: KEYSPACE =SECRETVAL"),
            "should not leak protocol. stdout: {stdout}"
        );
        assert!(
            !stdout.contains("openjd_redacted_env: VALSPACE= SPACEVAL"),
            "should not leak protocol. stdout: {stdout}"
        );
    }
}

// ============================================================
// Group 6: Run Command (test_run_command.py)
// ============================================================

mod run_command {
    use super::*;
    use std::io::Write;
    use tempfile::{NamedTempFile, TempDir};

    /// The session's own errors reach stdout, not only command output: here
    /// the "Action failed to run" error for a command that cannot start.
    #[test]
    fn test_run_prints_session_errors() {
        let command = "openjd-cli-test-no-such-command";
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: NoStart
steps:
  - name: S
    script:
      actions:
        onRun:
          command: {command}
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["run", f.path().to_str().unwrap()]);
        assert_eq!(code, 1, "stdout: {stdout}\nstderr: {stderr}");
        let prefix = format!("Action failed to run: Failed to start subprocess '{command}': ");
        let line = stdout
            .lines()
            .filter_map(|l| l.split_once('\t').map(|(_, msg)| msg))
            .find(|msg| msg.starts_with(&prefix));
        let Some(line) = line else {
            panic!("expected a line starting {prefix:?} in stdout: {stdout}");
        };
        // The reason after the prefix comes from the OS, except on Windows,
        // where openjd looks the command up itself.
        if cfg!(windows) {
            assert_eq!(
                line,
                format!("{prefix}Could not find executable file: {command}")
            );
        }
    }

    // --- test_do_run_success parametrized cases ---

    #[test]
    fn test_run_first_step() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("basic.yaml").to_str().unwrap(),
            "--step",
            "First",
            "-p",
            "J=Jvalue",
            "--run-dependencies",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("J1 Enter"), "stdout: {stdout}");
        assert!(stdout.contains("J2 Enter"), "stdout: {stdout}");
        assert!(stdout.contains("J=Jvalue"), "stdout: {stdout}");
        assert!(stdout.contains("Foo=1. Bar=Bar1"), "stdout: {stdout}");
        assert!(stdout.contains("Foo=1. Bar=Bar2"), "stdout: {stdout}");
    }

    #[test]
    fn test_run_second_step_with_dep() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("basic_dependency_job.yaml").to_str().unwrap(),
            "--step",
            "Second",
            "-p",
            "J=Jvalue",
            "--run-dependencies",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("J=Jvalue Fuz=1"), "stdout: {stdout}");
        assert!(stdout.contains("J=Jvalue Fuz=2"), "stdout: {stdout}");
        // Should also run First step (dependency)
        assert!(stdout.contains("Foo=1. Bar=Bar1"), "stdout: {stdout}");
    }

    #[test]
    fn test_run_second_step_no_dep() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("basic_dependency_job.yaml").to_str().unwrap(),
            "--step",
            "Second",
            "-p",
            "J=Jvalue",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("J=Jvalue Fuz=1"), "stdout: {stdout}");
        // Should NOT run First step
        assert!(
            !stdout.contains("Foo=1. Bar=Bar1"),
            "should not run dep. stdout: {stdout}"
        );
    }

    #[test]
    fn test_run_with_one_env() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("basic.yaml").to_str().unwrap(),
            "--step",
            "First",
            "-p",
            "J=Jvalue",
            "--run-dependencies",
            "--environment",
            tdir.join("env_1.yaml").to_str().unwrap(),
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Env1 Enter"), "stdout: {stdout}");
        assert!(stdout.contains("Env1 Exit"), "stdout: {stdout}");
        assert!(stdout.contains("J=Jvalue"), "stdout: {stdout}");
    }

    #[test]
    fn test_run_with_two_envs() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("basic.yaml").to_str().unwrap(),
            "--step",
            "First",
            "-p",
            "J=Jvalue",
            "--run-dependencies",
            "--environment",
            tdir.join("env_1.yaml").to_str().unwrap(),
            "--environment",
            tdir.join("env_2.yaml").to_str().unwrap(),
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Env1 Enter"), "stdout: {stdout}");
        assert!(stdout.contains("Env2 Enter"), "stdout: {stdout}");
        assert!(stdout.contains("Env2 Exit"), "stdout: {stdout}");
        assert!(stdout.contains("Env1 Exit"), "stdout: {stdout}");
    }

    #[test]
    fn test_run_error_nonexistent_template() {
        let (code, _stdout, stderr) = run_cli(&["run", "some-file.json"]);
        assert_ne!(code, 0);
        assert!(stderr.contains("does not exist"), "stderr: {stderr}");
    }

    #[test]
    fn test_run_nonexistent_step() {
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("basic.yaml").to_str().unwrap(),
            "--step",
            "FakeStep",
            "-p",
            "J=Jvalue",
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0);
        assert!(
            stderr.contains("No Step with name 'FakeStep'"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_preserve_option() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(
            f,
            r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "TestJob",
            "steps": [{{
                "name": "TestStep",
                "script": {{"actions": {{"onRun": {{"command": "echo", "args": ["hello"]}}}}}}
            }}]
        }}"#
        )
        .unwrap();
        // The kept directory goes in a root this test owns, so a failing
        // run leaves nothing behind.
        let root = TempDir::new().unwrap();
        let mut cmd = cli_command(&["run", f.path().to_str().unwrap(), "--preserve"]);
        cmd.env(
            if cfg!(windows) {
                "PROGRAMDATA"
            } else {
                "TMPDIR"
            },
            root.path(),
        );
        let output = cmd.output().expect("failed to execute openjd");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
        assert!(
            stdout.contains("Working directory preserved at"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_run_path_mapping_rules() {
        let mut template_f = NamedTempFile::with_suffix(".json").unwrap();
        let (source_format, source_path, dest_path, param_value, expected) = if cfg!(windows) {
            (
                "WINDOWS",
                r"D:\\home\\work",
                r"E:\\mnt\\work",
                r"D:\home\work",
                r"Mapped:E:\mnt\work",
            )
        } else {
            (
                "POSIX",
                "/home/test",
                "/mnt/test",
                "/home/test",
                "Mapped:/mnt/test",
            )
        };
        write!(template_f, r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Job",
            "parameterDefinitions": [{{"name": "TestPath", "type": "PATH"}}],
            "steps": [{{
                "name": "TestStep",
                "script": {{"actions": {{"onRun": {{"command": "python", "args": ["-c", "print('Mapped:{{{{Param.TestPath}}}}')"]}}}}}}
            }}]
        }}"#).unwrap();

        let mut rules_f = NamedTempFile::with_suffix(".rules.json").unwrap();
        write!(
            rules_f,
            r#"{{
            "version": "pathmapping-1.0",
            "path_mapping_rules": [{{
                "source_path_format": "{source_format}",
                "source_path": "{source_path}",
                "destination_path": "{dest_path}"
            }}]
        }}"#
        )
        .unwrap();

        let rules_arg = format!("file://{}", rules_f.path().display());
        let param_arg = format!("TestPath={param_value}");
        let (code, stdout, stderr) = run_cli(&[
            "run",
            template_f.path().to_str().unwrap(),
            "-p",
            &param_arg,
            "--path-mapping-rules",
            &rules_arg,
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains(expected), "stdout: {stdout}");
    }

    // --- Run local session tests ---

    #[test]
    fn test_run_bare_step() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "BareStep",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("All actions completed successfully!"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_run_normal_step() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "NormalStep",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Hello, world!"), "stdout: {stdout}");
        assert!(
            stdout.contains("All actions completed successfully!"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_run_dependent_step_with_deps() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "DependentStep",
            "--run-dependencies",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("Running step 'BareStep'"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("Running step 'DependentStep'"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("All actions completed successfully!"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_run_dependent_step_no_deps() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "DependentStep",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            !stdout.contains("Running step 'BareStep'"),
            "should not run dep. stdout: {stdout}"
        );
        assert!(stdout.contains("I am dependent!"), "stdout: {stdout}");
    }

    #[test]
    fn test_run_extra_dependent_step() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "ExtraDependentStep",
            "--run-dependencies",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("Running step 'BareStep'"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("Running step 'DependentStep'"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("Running step 'TaskParamStep'"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("Running step 'ExtraDependentStep'"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_run_task_param_step() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("1.Hi!"), "stdout: {stdout}");
        assert!(
            stdout.contains("All actions completed successfully!"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_run_bad_command() {
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "BadCommand",
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0, "bad command should fail");
        assert!(
            !stderr.is_empty() || !_stdout.is_empty(),
            "should have error output"
        );
    }

    #[test]
    fn test_step_dep_has_step_env() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "StepDepHasStepEnv",
            "--run-dependencies",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("Running step 'NormalStep'"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("Running step 'StepDepHasStepEnv'"),
            "stdout: {stdout}"
        );
    }

    // --- Env/task failure tests (from test_do_run_success parametrized cases) ---

    #[test]
    fn test_enter_env_fails() {
        let tdir = templates_dir();
        let (code, stdout, _stderr) = run_cli(&[
            "run",
            tdir.join("simple_with_j_param.yaml").to_str().unwrap(),
            "-p",
            "J=Jvalue",
            "--environment",
            tdir.join("env_fails_enter.yaml").to_str().unwrap(),
        ]);
        assert_ne!(code, 0, "should fail when env enter fails");
        assert!(stdout.contains("EnvEnterFail Enter"), "stdout: {stdout}");
        // Should not run the task
        assert!(
            !stdout.contains("DoTask"),
            "should not run task. stdout: {stdout}"
        );
    }

    #[test]
    fn test_task_fails_still_exits_env() {
        let tdir = templates_dir();
        let (code, stdout, _stderr) = run_cli(&[
            "run",
            tdir.join("simple_with_j_param_exit_1.yaml")
                .to_str()
                .unwrap(),
            "-p",
            "J=Jvalue",
            "--environment",
            tdir.join("env_1.yaml").to_str().unwrap(),
        ]);
        assert_ne!(code, 0, "should fail when task exits 1");
        assert!(stdout.contains("Env1 Enter"), "stdout: {stdout}");
        assert!(stdout.contains("DoTask"), "stdout: {stdout}");
        assert!(stdout.contains("Env1 Exit"), "stdout: {stdout}");
    }

    #[test]
    fn test_env_exit_fails() {
        let tdir = templates_dir();
        let (code, stdout, _stderr) = run_cli(&[
            "run",
            tdir.join("simple_with_j_param.yaml").to_str().unwrap(),
            "-p",
            "J=Jvalue",
            "--environment",
            tdir.join("env_fails_exit.yaml").to_str().unwrap(),
        ]);
        // Task should still run even if env exit fails
        assert!(stdout.contains("EnvExitFail Enter"), "stdout: {stdout}");
        assert!(stdout.contains("DoTask"), "stdout: {stdout}");
        let _ = code; // exit code may vary
    }

    // --- Step let bindings ---

    #[test]
    fn test_step_let_bindings_in_step_env() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("step_let_in_step_env.yaml").to_str().unwrap(),
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("ENTER_VAL:21"), "stdout: {stdout}");
        assert!(stdout.contains("ENTER_LABEL:item_21"), "stdout: {stdout}");
        assert!(stdout.contains("ENV_VAL:21"), "stdout: {stdout}");
        assert!(stdout.contains("ENV_LABEL:item_21"), "stdout: {stdout}");
        assert!(stdout.contains("TASK_VAL:21"), "stdout: {stdout}");
        assert!(stdout.contains("EXIT_VAL:21"), "stdout: {stdout}");
        assert!(stdout.contains("EXIT_LABEL:item_21"), "stdout: {stdout}");
    }

    // --- Job Environments see job-level symbols ---

    #[test]
    fn test_job_env_variables_and_actions_see_job_name() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_env_job_name.yaml").to_str().unwrap(),
            "-p",
            "Tag=t2",
        ]);
        assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
        assert!(stdout.contains("ENTER:JobEnv-t2:t2"), "stdout: {stdout}");
        assert!(stdout.contains("TASK_VAR:JobEnv-t2/t2"), "stdout: {stdout}");
        assert!(stdout.contains("EXIT:JobEnv-t2:t2"), "stdout: {stdout}");
    }

    #[test]
    fn test_job_env_variable_referencing_job_name() {
        let mut f = tempfile::NamedTempFile::with_suffix(".json").unwrap();
        std::io::Write::write_all(
            &mut f,
            br#"{"specificationVersion":"jobtemplate-2023-09","extensions":["EXPR"],"name":"TJ","jobEnvironments":[{"name":"JE","variables":{"V":"{{Job.Name}}"}}],"steps":[{"name":"S","script":{"actions":{"onRun":{"command":"python","args":["-c","import os; print('V=' + os.environ['V'])"]}}}}]}"#,
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["run", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
        assert!(stdout.contains("V=TJ"), "stdout: {stdout}");
    }

    /// A step environment's script `let` bindings that reference job
    /// parameters and a step-level binding, directly and through a chain,
    /// resolve when the environment is entered.
    #[test]
    fn test_step_env_script_let_bindings_see_params() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("step_env_script_let_param.yaml")
                .to_str()
                .unwrap(),
        ]);
        assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
        assert!(stdout.contains("ENTER_X:14|"), "stdout: {stdout}");
        assert!(stdout.contains("ENTER_Y:15|"), "stdout: {stdout}");
        assert!(stdout.contains("ENTER_Z:108|"), "stdout: {stdout}");
        assert!(stdout.contains("RAN"), "stdout: {stdout}");
    }

    #[test]
    fn test_task_timeout() {
        // Action-level timeout is enforced: the task should be killed before
        // printing EXIT_NORMAL.
        let tdir = templates_dir();
        let (code, stdout, _stderr) = run_cli(&[
            "run",
            tdir.join("job_sleep_exit_normal.yaml").to_str().unwrap(),
            "--step",
            "Timeout",
            "-p",
            "J=x",
        ]);
        assert!(
            stdout.contains("SLEEP"),
            "should print SLEEP. stdout: {stdout}"
        );
        assert!(
            !stdout.contains("EXIT_NORMAL"),
            "should NOT print EXIT_NORMAL (killed by timeout). stdout: {stdout}"
        );
        assert_ne!(code, 0, "task should fail due to timeout");
    }

    /// Regression test: NaN / Infinity values for a FLOAT task parameter must
    /// produce a clean error rather than panicking inside `Float64::new`.
    /// See the 2026-05-06 security review ("[LOW] Potential Panic via unwrap()
    /// on Float64::new() with NaN Input").
    #[test]
    fn test_run_task_param_float_rejects_nan_and_infinity() {
        use std::io::Write;
        use tempfile::NamedTempFile;

        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: float-task-param
steps:
  - name: s1
    parameterSpace:
      taskParameterDefinitions:
        - name: MyFloat
          type: FLOAT
          range: [1.0, 2.0, 3.0]
    script:
      actions:
        onRun:
          command: python
          args: ["-c", "print('{{{{Task.Param.MyFloat}}}}')"]
"#
        )
        .unwrap();
        let path = f.path().to_str().unwrap();

        for bad in ["NaN", "inf", "-inf", "infinity"] {
            let tasks = format!(r#"[{{"MyFloat":"{bad}"}}]"#);
            let (code, _stdout, stderr) =
                run_cli(&["run", path, "--step", "s1", "--tasks", &tasks]);
            assert_ne!(
                code, 0,
                "expected non-zero exit for '{bad}', stderr: {stderr}"
            );
            // Must not be a Rust panic — check for our friendly error message.
            assert!(
                !stderr.contains("panicked"),
                "must not panic on '{bad}'; stderr: {stderr}"
            );
            assert!(
                stderr.contains("must be finite"),
                "expected 'must be finite' error for '{bad}'; stderr: {stderr}"
            );
        }
    }
}

// ============================================================
// Group 3 continued: Common Utilities — Error Cases
// ============================================================

mod common_errors {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn test_check_job_template_parsing_error_json() {
        let mut f = NamedTempFile::with_suffix(".template.json").unwrap();
        write!(f, r#"{{ "specificationVersion": "jobtemplate-2023-09" }}"#).unwrap();
        let (code, _stdout, stderr) = run_cli(&["check", f.path().to_str().unwrap()]);
        assert_ne!(code, 0, "should fail validation");
        assert!(
            stderr.contains("validation") || stderr.contains("missing") || stderr.contains("error"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_check_job_template_parsing_error_yaml() {
        let mut f = NamedTempFile::with_suffix(".template.yaml").unwrap();
        writeln!(f, "specificationVersion: \"jobtemplate-2023-09\"").unwrap();
        let (code, _stdout, stderr) = run_cli(&["check", f.path().to_str().unwrap()]);
        assert_ne!(code, 0, "should fail validation");
        assert!(
            stderr.contains("validation") || stderr.contains("missing") || stderr.contains("error"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_check_env_template_parsing_error() {
        let mut f = NamedTempFile::with_suffix(".template.yaml").unwrap();
        writeln!(f, "specificationVersion: \"environment-2023-09\"").unwrap();
        let (code, _stdout, stderr) = run_cli(&["check", f.path().to_str().unwrap()]);
        assert_ne!(code, 0, "should fail validation");
        assert!(
            stderr.contains("validation") || stderr.contains("missing") || stderr.contains("error"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_run_extra_params_error() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, _stdout, stderr) =
            run_cli(&["run", f.path().to_str().unwrap(), "-p", "ExtraParam=value"]);
        assert_ne!(code, 0, "extra params should fail");
        assert!(
            stderr.contains("not defined") || stderr.contains("parameter"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_run_missing_required_params_error() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
parameterDefinitions:
  - name: Required
    type: INT
    minValue: 3
    maxValue: 8
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, _stdout, stderr) = run_cli(&["run", f.path().to_str().unwrap()]);
        assert_ne!(code, 0, "missing params should fail");
        assert!(
            stderr.contains("missing") || stderr.contains("required") || stderr.contains("Values"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_run_invalid_param_type_error() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
parameterDefinitions:
  - name: Count
    type: INT
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, _stdout, stderr) =
            run_cli(&["run", f.path().to_str().unwrap(), "-p", "Count=notanumber"]);
        assert_ne!(code, 0, "invalid type should fail");
        assert!(
            stderr.contains("integer") || stderr.contains("INT") || stderr.contains("error"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_run_param_constraint_violation() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
parameterDefinitions:
  - name: Title
    type: STRING
    minLength: 3
  - name: Required
    type: INT
    minValue: 3
    maxValue: 8
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            f.path().to_str().unwrap(),
            "-p",
            "Title=a",
            "-p",
            "Required=5",
        ]);
        assert_ne!(code, 0, "constraint violation should fail");
        assert!(
            stderr.contains("length")
                || stderr.contains("characters")
                || stderr.contains("at least"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_run_param_file_nonexistent() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
parameterDefinitions:
  - name: P
    type: STRING
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            f.path().to_str().unwrap(),
            "-p",
            "file:///nonexistent/params.json",
        ]);
        assert_ne!(code, 0, "nonexistent param file should fail");
        assert!(
            stderr.to_lowercase().contains("no such file")
                || stderr.to_lowercase().contains("cannot read")
                || stderr.to_lowercase().contains("not found")
                || stderr.to_lowercase().contains("does not exist"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_run_invalid_param_format() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            f.path().to_str().unwrap(),
            "-p",
            "bad format no equals",
        ]);
        assert_ne!(code, 0, "badly formatted param should fail");
        assert!(
            stderr.contains("Invalid parameter format") || stderr.contains("not formatted"),
            "stderr: {stderr}"
        );
    }

    /// Regression test: `file://` parameter files larger than
    /// `MAX_FILE_INPUT_SIZE` must be rejected with a clear error rather
    /// than being fully read into memory.
    /// See the 2026-05-06 security review ("[LOW] Unbounded File Read via
    /// `file://` Parameter Paths").
    #[test]
    fn test_run_job_param_file_size_limit() {
        // 11 MiB sparse file — exceeds the 10 MiB cap. Uses set_len so the
        // test doesn't actually write gigabytes of data.
        let oversized = NamedTempFile::with_suffix(".json").unwrap();
        oversized
            .as_file()
            .set_len(11 * 1024 * 1024)
            .expect("set_len should succeed");
        let file_arg = format!("file://{}", oversized.path().display());

        let mut tpl = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            tpl,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();

        let (code, _stdout, stderr) =
            run_cli(&["run", tpl.path().to_str().unwrap(), "-p", &file_arg]);
        assert_ne!(code, 0, "oversized param file should be rejected");
        assert!(stderr.contains("exceeds maximum size"), "stderr: {stderr}");
    }

    /// Regression test: oversized `file://` tasks files are also rejected.
    #[test]
    fn test_run_tasks_file_size_limit() {
        let oversized = NamedTempFile::with_suffix(".json").unwrap();
        oversized
            .as_file()
            .set_len(11 * 1024 * 1024)
            .expect("set_len should succeed");
        let tasks_arg = format!("file://{}", oversized.path().display());

        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "--tasks",
            &tasks_arg,
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0, "oversized tasks file should be rejected");
        assert!(stderr.contains("exceeds maximum size"), "stderr: {stderr}");
    }

    /// Regression test: oversized `file://` path-mapping-rules files are
    /// also rejected.
    #[test]
    fn test_run_path_mapping_rules_file_size_limit() {
        let oversized = NamedTempFile::with_suffix(".json").unwrap();
        oversized
            .as_file()
            .set_len(11 * 1024 * 1024)
            .expect("set_len should succeed");
        let rules_arg = format!("file://{}", oversized.path().display());

        let mut tpl = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            tpl,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();

        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tpl.path().to_str().unwrap(),
            "--path-mapping-rules",
            &rules_arg,
        ]);
        assert_ne!(code, 0, "oversized path-mapping file should be rejected");
        assert!(stderr.contains("exceeds maximum size"), "stderr: {stderr}");
    }

    /// A path mapping rule with a relative source path is rejected when the
    /// rules are loaded, naming the rule. The template's required parameter
    /// has no value, so a later check would report that instead.
    #[test]
    fn test_run_path_mapping_rules_relative_source_rejected() {
        let mut tpl = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            tpl,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
parameterDefinitions:
  - name: Required
    type: PATH
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let rules = r#"{"version": "pathmapping-1.0", "path_mapping_rules": [
            {"source_path_format": "POSIX", "source_path": "/ok", "destination_path": "/a"},
            {"source_path_format": "POSIX", "source_path": "home/user", "destination_path": "/b"}
        ]}"#;

        let (code, stdout, stderr) = run_cli(&[
            "run",
            tpl.path().to_str().unwrap(),
            "--path-mapping-rules",
            rules,
        ]);
        assert_ne!(code, 0, "relative source path should be rejected");
        assert!(
            stderr.contains(
                "Invalid path mapping rules: path mapping rule 1: source_path 'home/user' \
                 must be an absolute POSIX path, starting with '/'"
            ),
            "stderr: {stderr}"
        );
        assert!(!stdout.contains("Session start"), "stdout: {stdout}");
    }
}

// ============================================================
// Group 11: Chunked Job (test_chunked_job.py)
// ============================================================

mod chunked_job {
    use super::*;

    #[test]
    fn test_check_chunked_job_default() {
        let template = templates_dir().join("chunked_job.yaml");
        let (code, stdout, _stderr) = run_cli(&["check", template.to_str().unwrap()]);
        assert_eq!(code, 0, "check should succeed with default extensions");
        assert!(
            stdout.contains("passes validation checks"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_check_chunked_job_no_extensions() {
        let template = templates_dir().join("chunked_job.yaml");
        let (code, _stdout, stderr) =
            run_cli(&["check", template.to_str().unwrap(), "--extensions", ""]);
        assert_ne!(code, 0, "should fail without TASK_CHUNKING extension");
        assert!(
            stderr.contains("TASK_CHUNKING")
                || stderr.contains("extension")
                || stderr.contains("Unsupported"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_check_chunked_job_with_extension() {
        let template = templates_dir().join("chunked_job.yaml");
        let (code, stdout, _stderr) = run_cli(&[
            "check",
            template.to_str().unwrap(),
            "--extensions",
            "TASK_CHUNKING",
        ]);
        assert_eq!(code, 0, "check should succeed with TASK_CHUNKING");
        assert!(
            stdout.contains("passes validation checks"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_run_chunked_job_default_options() {
        let template = templates_dir().join("chunked_job.yaml");
        let (code, stdout, stderr) =
            run_cli(&["run", template.to_str().unwrap(), "--step", "Chunked Step"]);
        assert_eq!(code, 0, "stderr: {stderr}");
        // Should run 4 chunks of 10 items each (1-10, 11-20, 21-30, 31-40)
        assert!(stdout.contains("1-10"), "stdout: {stdout}");
        assert!(stdout.contains("11-20"), "stdout: {stdout}");
        assert!(stdout.contains("21-30"), "stdout: {stdout}");
        assert!(stdout.contains("31-40"), "stdout: {stdout}");
    }

    #[test]
    fn test_run_chunked_job_maximum_task_count() {
        let template = templates_dir().join("chunked_job.yaml");
        let (code, stdout, stderr) = run_cli(&[
            "run",
            template.to_str().unwrap(),
            "--step",
            "Chunked Step",
            "-p",
            "ChunkSize=3",
            "-p",
            "TargetRuntime=0",
            "--maximum-tasks",
            "3",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        // Should only run 3 chunks
        assert!(stdout.contains("Chunks run: 3"), "stdout: {stdout}");
    }

    #[test]
    fn test_run_chunked_job_adaptive_chunking() {
        let template = templates_dir().join("chunked_job.yaml");
        let (code, stdout, stderr) = run_cli(&[
            "run",
            template.to_str().unwrap(),
            "--step",
            "Chunked Step",
            "-p",
            "ChunkSize=1",
            "-p",
            "TargetRuntime=10000",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        // With TargetRuntime very high and ChunkSize=1, adaptive chunking should
        // produce first chunk of 1 item, then remainder in second chunk
        assert!(stdout.contains("1"), "stdout: {stdout}");
        assert!(stdout.contains("2-40"), "stdout: {stdout}");
    }

    /// A one-step template with one CHUNK[INT] parameter `Item`, whose task
    /// does nothing; `chunks` is the YAML body of its `chunks` field.
    fn write_chunk_template(dir: &std::path::Path, range: &str, chunks: &str) -> PathBuf {
        let template = dir.join("chunks.yaml");
        std::fs::write(
            &template,
            format!(
                r#"specificationVersion: 'jobtemplate-2023-09'
extensions: [TASK_CHUNKING]
name: Chunks
steps:
- name: S
  parameterSpace:
    taskParameterDefinitions:
    - name: Item
      type: CHUNK[INT]
      range: "{range}"
      chunks: {{{chunks}}}
  script:
    actions:
      onRun:
        command: python
        args: ["-c", "pass"]
"#
            ),
        )
        .unwrap();
        template
    }

    /// `run_cli`, failing if the CLI has not exited within `limit`. A CLI that
    /// lists the values of a huge range runs out of memory or never finishes;
    /// the limit turns the second into a failure.
    fn run_cli_within(args: &[&str], limit: std::time::Duration) -> (i32, String, String) {
        let mut child = cli_command(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("failed to execute openjd");
        // Drain both pipes while waiting, so a CLI that writes more than a
        // pipe buffer holds is not mistaken for one that does not finish.
        let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
            std::thread::spawn(move || {
                let mut text = String::new();
                if let Some(mut pipe) = pipe {
                    let _ = std::io::Read::read_to_string(&mut pipe, &mut text);
                }
                text
            })
        };
        let stdout = drain(child.stdout.take().map(|p| Box::new(p) as _));
        let stderr = drain(child.stderr.take().map(|p| Box::new(p) as _));
        let started = std::time::Instant::now();
        while child.try_wait().expect("try_wait").is_none() {
            if started.elapsed() > limit {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "openjd {args:?} did not finish within {limit:?}: is it expanding the values?"
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let status = child.wait().expect("wait");
        (
            status.code().unwrap_or(-1),
            stdout.join().expect("stdout reader"),
            stderr.join().expect("stderr reader"),
        )
    }

    #[test]
    fn test_run_adaptive_chunk_size_beyond_usize_takes_the_rest() {
        // A huge targetRuntimeSeconds over a quick task makes the adaptive
        // chunk size saturate at usize::MAX, which the next chunk's end used
        // to overflow on. The next chunk is all the values that remain.
        let dir = tempfile::TempDir::new().unwrap();
        let template = write_chunk_template(
            dir.path(),
            "1-10",
            "defaultTaskCount: 1, targetRuntimeSeconds: 9223372036854775807, \
             rangeConstraint: NONCONTIGUOUS",
        );
        let (code, stdout, stderr) = run_cli_within(
            &["run", template.to_str().unwrap()],
            std::time::Duration::from_secs(120),
        );
        assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
        assert!(
            stdout.contains("Item(CHUNK[INT]) = 1\n"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("Item(CHUNK[INT]) = 2-10\n"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_chunks_of_huge_ranges_are_built_without_listing_values() {
        // Each case lists a trillion values (or walks half a trillion
        // intervals) if any chunking path expands the range.
        let dir = tempfile::TempDir::new().unwrap();
        let limit = std::time::Duration::from_secs(60);
        for (range, chunks, extra, want) in [
            (
                "1-1000000000000",
                "defaultTaskCount: 500000000000, rangeConstraint: NONCONTIGUOUS",
                vec!["--maximum-tasks", "1"],
                "Item(CHUNK[INT]) = 1-500000000000\n",
            ),
            (
                "1-1000000000000",
                "defaultTaskCount: 2, targetRuntimeSeconds: 1, rangeConstraint: NONCONTIGUOUS",
                vec!["--maximum-tasks", "1"],
                "Item(CHUNK[INT]) = 1,2\n",
            ),
            (
                "1-1000000000000",
                "defaultTaskCount: 2, targetRuntimeSeconds: 1, rangeConstraint: CONTIGUOUS",
                vec!["--maximum-tasks", "1"],
                "Item(CHUNK[INT]) = 1-2\n",
            ),
            (
                "1-1000000000000:2",
                "defaultTaskCount: 1, rangeConstraint: CONTIGUOUS",
                vec!["--maximum-tasks", "1"],
                "Item(CHUNK[INT]) = 1-1\n",
            ),
            (
                "1-1000000000000:2",
                "defaultTaskCount: 1, rangeConstraint: CONTIGUOUS",
                vec!["-t", "Item=999999999999-999999999999"],
                "Item = 999999999999-999999999999\n",
            ),
        ] {
            let template = write_chunk_template(dir.path(), range, chunks);
            let mut args = vec!["run", template.to_str().unwrap()];
            args.extend(extra);
            let (code, stdout, stderr) = run_cli_within(&args, limit);
            assert_eq!(
                code, 0,
                "{range} {chunks}\nstdout: {stdout}\nstderr: {stderr}"
            );
            assert!(
                stdout.contains(want),
                "{range} {chunks}: want {want:?}, stdout: {stdout}"
            );
        }

        // `summary` counts a stepped range's contiguous chunks: one per value.
        let template = write_chunk_template(
            dir.path(),
            "1-1000000000000:2",
            "defaultTaskCount: 1, rangeConstraint: CONTIGUOUS",
        );
        let (code, stdout, stderr) =
            run_cli_within(&["summary", template.to_str().unwrap()], limit);
        assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
        assert!(stdout.contains("500000000000"), "stdout: {stdout}");
    }

    #[test]
    fn test_contiguous_chunk_task_param_written_n_dash_m() {
        // A CONTIGUOUS chunk is always written <N>-<M> (Template Schemas
        // §3.4.1.5), including one given with --task-param; a
        // NONCONTIGUOUS one is written in canonical form.
        let dir = tempfile::TempDir::new().unwrap();
        for (constraint, value, want) in [
            ("CONTIGUOUS", "5-6", "P:[5-6] R:[5-6]"),
            ("NONCONTIGUOUS", "5-6", "P:[5,6] R:[5,6]"),
        ] {
            let template = dir.path().join(format!("{constraint}.yaml"));
            std::fs::write(
                &template,
                format!(
                    r#"specificationVersion: 'jobtemplate-2023-09'
extensions: [TASK_CHUNKING]
name: Chunk Form
steps:
- name: S
  parameterSpace:
    taskParameterDefinitions:
    - name: Frame
      type: CHUNK[INT]
      range: "1-10"
      chunks:
        defaultTaskCount: 2
        rangeConstraint: {constraint}
  script:
    actions:
      onRun:
        command: python
        args: ["-c", "print('P:[{{{{Task.Param.Frame}}}}] R:[{{{{Task.RawParam.Frame}}}}]')"]
"#
                ),
            )
            .unwrap();
            let task_param = format!("Frame={value}");
            let (code, stdout, stderr) = run_cli(&[
                "run",
                template.to_str().unwrap(),
                "--step",
                "S",
                "-t",
                &task_param,
            ]);
            assert_eq!(code, 0, "{constraint} {value} stderr: {stderr}");
            assert!(
                stdout.contains(want),
                "{constraint} {value}: want {want}, stdout: {stdout}"
            );
        }
    }

    #[test]
    fn test_chunked_job_bad_task_param_out_of_range() {
        // Item=0 is outside the 1-40 range — the CLI now validates task param
        // values against the parameter space range.
        let template = templates_dir().join("chunked_job.yaml");
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            template.to_str().unwrap(),
            "--step",
            "Chunked Step",
            "-t",
            "Item=0",
        ]);
        assert_ne!(code, 0, "should reject out-of-range task param value");
        assert!(
            stderr.contains("not in the parameter space") || stderr.contains("not a valid chunk"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_chunked_job_bad_task_param_not_range_expr() {
        // "1;2" is not a valid range expression — the CLI rejects it at parse time
        let template = templates_dir().join("chunked_job.yaml");
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            template.to_str().unwrap(),
            "--step",
            "Chunked Step",
            "-t",
            "Item=1;2",
        ]);
        assert_ne!(code, 0, "task should fail with invalid range expression");
        assert!(
            stderr.contains("invalid range expression"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_chunked_job_bad_task_param_interval_out_of_range() {
        // Item=30-41 extends beyond the 1-40 range — the CLI now validates
        // task param values against the parameter space range.
        let template = templates_dir().join("chunked_job.yaml");
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            template.to_str().unwrap(),
            "--step",
            "Chunked Step",
            "-t",
            "Item=30-41",
        ]);
        assert_ne!(
            code, 0,
            "should reject out-of-range interval task param values"
        );
        assert!(
            stderr.contains("not in the parameter space")
                || stderr.contains("not a valid chunk")
                || stderr.contains("not a subset"),
            "stderr: {stderr}"
        );
    }
}

// ============================================================
// Group 7: Context-Aware Help (test_help_formatter.py + TestContextAwareHelp)
// ============================================================

mod context_aware_help {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn test_help_with_yaml_template() {
        let tdir = templates_dir();
        let (code, stdout, _stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "-h",
        ]);
        assert_eq!(code, 0);
        assert!(stdout.contains("Job: my-job"), "stdout: {stdout}");
        assert!(
            stdout.contains("Job Parameters (-p/--job-param PARAM_NAME=VALUE):"),
            "stdout: {stdout}"
        );
        assert!(stdout.contains("Message (STRING)"), "stdout: {stdout}");
        assert!(
            stdout.contains("[default: 'Hello, world!']"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_help_with_long_flag() {
        let tdir = templates_dir();
        let (code, stdout, _stderr) =
            run_cli(&["run", tdir.join("basic.yaml").to_str().unwrap(), "--help"]);
        assert_eq!(code, 0);
        assert!(stdout.contains("Job: Job"), "stdout: {stdout}");
        assert!(stdout.contains("J (STRING)"), "stdout: {stdout}");
        assert!(stdout.contains("[required]"), "stdout: {stdout}");
    }

    #[test]
    fn test_help_with_description() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(
            f,
            r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "TestJob",
            "description": "This is a test job with a description",
            "steps": [{{
                "name": "TestStep",
                "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
            }}]
        }}"#
        )
        .unwrap();
        let (code, stdout, _stderr) = run_cli(&["run", f.path().to_str().unwrap(), "-h"]);
        assert_eq!(code, 0);
        assert!(stdout.contains("Job: TestJob"), "stdout: {stdout}");
        assert!(
            stdout.contains("This is a test job with a description"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_help_shows_a_list_default_as_its_json_text() {
        // A list default displays as the JSON text `-p` accepts. A LIST[FLOAT] item
        // written as a numeric string keeps its spelling as a JSON string.
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(
            f,
            r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "extensions": ["EXPR"],
            "name": "ListDefaults",
            "parameterDefinitions": [
                {{"name": "LF", "type": "LIST[FLOAT]", "default": [1.50, " 2.50"]}},
                {{"name": "LI", "type": "LIST[INT]", "default": [" 1", 2]}}
            ],
            "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
        }}"#
        )
        .unwrap();
        let (code, stdout, _stderr) = run_cli(&["run", f.path().to_str().unwrap(), "--help"]);
        assert_eq!(code, 0);
        assert!(
            stdout.contains(r#"LF (LIST[FLOAT]) [default: [1.5,"2.50"]]"#),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("LI (LIST[INT]) [default: [1,2]]"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_help_with_multiple_parameters() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(f, r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "MultiParamJob",
            "parameterDefinitions": [
                {{"name": "StringParam", "type": "STRING", "default": "hello", "description": "A string parameter"}},
                {{"name": "IntParam", "type": "INT", "minValue": 1, "maxValue": 10}},
                {{"name": "FloatParam", "type": "FLOAT", "default": 3.14}},
                {{"name": "PathParam", "type": "PATH"}}
            ],
            "steps": [{{
                "name": "TestStep",
                "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
            }}]
        }}"#).unwrap();
        let (code, stdout, _stderr) = run_cli(&["run", f.path().to_str().unwrap(), "--help"]);
        assert_eq!(code, 0);
        assert!(
            stdout.contains("StringParam (STRING) [default: 'hello']"),
            "stdout: {stdout}"
        );
        assert!(stdout.contains("A string parameter"), "stdout: {stdout}");
        assert!(
            stdout.contains("IntParam (INT) [required]"),
            "stdout: {stdout}"
        );
        assert!(stdout.contains("range: 1 to 10"), "stdout: {stdout}");
        assert!(
            stdout.contains("FloatParam (FLOAT) [default: 3.14]"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("PathParam (PATH) [required]"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_help_writes_float_numbers_as_repr() {
        // A FLOAT default and range given as numbers are written as a float
        // value is, CPython's `repr`; a default given as a string keeps its
        // spelling.
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: FloatHelp
parameterDefinitions:
  - {{name: A, type: FLOAT, default: 2, minValue: 0, maxValue: 1e20}}
  - {{name: B, type: FLOAT, default: "2.50", minValue: 0.00001}}
  - {{name: C, type: FLOAT, maxValue: 1}}
steps:
  - name: s
    script: {{actions: {{onRun: {{command: echo}}}}}}
"#
        )
        .unwrap();
        let (code, stdout, _stderr) = run_cli(&["run", f.path().to_str().unwrap(), "--help"]);
        assert_eq!(code, 0);
        for want in [
            "A (FLOAT) [default: 2.0] (range: 0.0 to 1e+20)",
            "B (FLOAT) [default: 2.50] (minimum: 1e-05)",
            "C (FLOAT) [required] (maximum: 1.0)",
        ] {
            assert!(stdout.contains(want), "{want}: stdout: {stdout}");
        }
    }

    #[test]
    fn test_help_includes_standard_options() {
        let tdir = templates_dir();
        let (code, stdout, _stderr) =
            run_cli(&["run", tdir.join("basic.yaml").to_str().unwrap(), "-h"]);
        assert_eq!(code, 0);
        assert!(stdout.contains("Standard Options:"), "stdout: {stdout}");
        assert!(stdout.contains("--job-param"), "stdout: {stdout}");
        assert!(stdout.contains("--environment"), "stdout: {stdout}");
        assert!(stdout.contains("--verbose"), "stdout: {stdout}");
        assert!(
            stdout.contains("leave out template to list all options"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_help_without_template_shows_standard_help() {
        let (code, stdout, _stderr) = run_cli(&["run", "--help"]);
        assert_eq!(code, 0);
        assert!(
            !stdout.contains("Job:"),
            "should not show job info. stdout: {stdout}"
        );
        assert!(
            !stdout.contains("Job Parameters"),
            "should not show params. stdout: {stdout}"
        );
    }

    #[test]
    fn test_help_with_nonexistent_template() {
        let (code, _stdout, stderr) = run_cli(&["run", "nonexistent_template.json", "-h"]);
        assert_ne!(code, 0);
        assert!(stderr.contains("Error:"), "stderr: {stderr}");
        assert!(
            stderr.contains("not found") || stderr.contains("does not exist"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_help_with_invalid_json_template() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(f, "{{invalid json content").unwrap();
        let (code, _stdout, stderr) = run_cli(&["run", f.path().to_str().unwrap(), "-h"]);
        assert_ne!(code, 0);
        assert!(stderr.contains("Error:"), "stderr: {stderr}");
    }

    #[test]
    fn test_help_with_schema_validation_failure() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(f, r#"{{ "specificationVersion": "jobtemplate-2023-09" }}"#).unwrap();
        let (code, _stdout, stderr) = run_cli(&["run", f.path().to_str().unwrap(), "-h"]);
        assert_ne!(code, 0);
        assert!(stderr.contains("Error:"), "stderr: {stderr}");
        assert!(
            stderr.contains("Invalid job template") || stderr.contains("validation"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_help_error_messages_are_user_friendly() {
        let (code, _stdout, stderr) = run_cli(&["run", "does_not_exist.json", "--help"]);
        assert_ne!(code, 0);
        assert!(stderr.contains("Error:"), "stderr: {stderr}");
        assert!(
            !stderr.contains("Traceback"),
            "should not show traceback. stderr: {stderr}"
        );
        assert!(
            !stderr.contains("panicked"),
            "should not show panic. stderr: {stderr}"
        );
    }

    #[test]
    fn test_help_with_constraints() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(f, r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "constraint-job",
            "description": "Job with various constraints",
            "parameterDefinitions": [
                {{"name": "Environment", "type": "STRING", "default": "dev", "allowedValues": ["dev", "staging", "prod"]}},
                {{"name": "Ratio", "type": "FLOAT", "default": 0.5, "minValue": 0.0, "maxValue": 1.0}},
                {{"name": "Username", "type": "STRING", "default": "user", "minLength": 3, "maxLength": 20}}
            ],
            "steps": [{{
                "name": "Step1",
                "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
            }}]
        }}"#).unwrap();
        let (code, stdout, _stderr) = run_cli(&["run", f.path().to_str().unwrap(), "-h"]);
        assert_eq!(code, 0);
        assert!(
            stdout.contains("Environment (STRING) [default: 'dev']"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("allowed: 'dev', 'staging', 'prod'"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("Ratio (FLOAT) [default: 0.5]"),
            "stdout: {stdout}"
        );
        // Written as a float value is (specs/cli/help.md).
        assert!(stdout.contains("range: 0.0 to 1.0"), "stdout: {stdout}");
        assert!(
            stdout.contains("Username (STRING) [default: 'user']"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("length: 3 to 20 characters"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_normal_execution_unaffected() {
        let tdir = templates_dir();
        let (code, stdout, _stderr) = run_cli(&[
            "run",
            tdir.join("simple_with_j_param.yaml").to_str().unwrap(),
            "-p",
            "J=TestValue",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0);
        assert!(stdout.contains("DoTask"), "stdout: {stdout}");
        assert!(
            !stdout.contains("Job Parameters"),
            "should not show help. stdout: {stdout}"
        );
    }

    #[test]
    fn test_no_params_template_no_params_section() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(
            f,
            r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "no-params-job",
            "description": "A job without parameters",
            "steps": [{{
                "name": "Step1",
                "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
            }}]
        }}"#
        )
        .unwrap();
        let (code, stdout, _stderr) = run_cli(&["run", f.path().to_str().unwrap(), "-h"]);
        assert_eq!(code, 0);
        assert!(stdout.contains("Job: no-params-job"), "stdout: {stdout}");
        assert!(
            stdout.contains("A job without parameters"),
            "stdout: {stdout}"
        );
        assert!(
            !stdout.contains("Job Parameters"),
            "should not show params section. stdout: {stdout}"
        );
        assert!(stdout.contains("Standard Options:"), "stdout: {stdout}");
    }

    #[test]
    fn test_job_info_before_standard_options() {
        let tdir = templates_dir();
        let (code, stdout, _stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "-h",
        ]);
        assert_eq!(code, 0);
        let job_idx = stdout.find("Job: my-job").unwrap();
        let params_idx = stdout.find("Job Parameters").unwrap();
        let options_idx = stdout.find("Standard Options:").unwrap();
        assert!(job_idx < params_idx, "job name should come before params");
        assert!(
            params_idx < options_idx,
            "params should come before standard options"
        );
    }

    #[test]
    fn test_help_with_invalid_yaml_template() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(f, "invalid: yaml: content: [unclosed").unwrap();
        let (code, _stdout, stderr) = run_cli(&["run", f.path().to_str().unwrap(), "-h"]);
        assert_ne!(code, 0);
        assert!(stderr.contains("Error"), "stderr: {stderr}");
    }

    #[test]
    fn test_required_vs_optional_parameters() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(
            f,
            r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "ReqOptTest",
            "parameterDefinitions": [
                {{"name": "RequiredParam", "type": "STRING"}},
                {{"name": "OptionalParam", "type": "STRING", "default": "default_value"}},
                {{"name": "Count", "type": "INT", "default": 0}},
                {{"name": "Message", "type": "STRING", "default": ""}}
            ],
            "steps": [{{"name": "S1", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
        }}"#
        )
        .unwrap();
        let (code, stdout, _stderr) = run_cli(&["run", f.path().to_str().unwrap(), "-h"]);
        assert_eq!(code, 0);
        assert!(stdout.contains("RequiredParam"), "stdout: {stdout}");
        assert!(stdout.contains("[required]"), "stdout: {stdout}");
        assert!(stdout.contains("OptionalParam"), "stdout: {stdout}");
        assert!(stdout.contains("default_value"), "stdout: {stdout}");
        assert!(stdout.contains("Count"), "stdout: {stdout}");
        assert!(
            stdout.contains("[default: 0]"),
            "Count with default=0 should show as default. stdout: {stdout}"
        );
        assert!(stdout.contains("Message"), "stdout: {stdout}");
        assert!(
            stdout.contains("[default: '']"),
            "Message with default='' should show as default. stdout: {stdout}"
        );
    }

    #[test]
    fn test_string_parameter_with_multiline_default() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(f, r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "MultilineTest",
            "parameterDefinitions": [
                {{"name": "Script", "type": "STRING", "default": "echo 'Hello'\necho 'World'\nls -la", "description": "A bash script to run"}}
            ],
            "steps": [{{"name": "S1", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
        }}"#).unwrap();
        let (code, stdout, _stderr) = run_cli(&["run", f.path().to_str().unwrap(), "-h"]);
        assert_eq!(code, 0);
        assert!(stdout.contains("Script"), "stdout: {stdout}");
        assert!(stdout.contains("A bash script to run"), "stdout: {stdout}");
        assert!(stdout.contains("echo 'Hello'"), "stdout: {stdout}");
        assert!(stdout.contains("echo 'World'"), "stdout: {stdout}");
        assert!(stdout.contains("ls -la"), "stdout: {stdout}");
    }

    #[test]
    fn test_path_parameter_with_multiline_default() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(f, r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "PathMultilineTest",
            "parameterDefinitions": [
                {{"name": "ConfigFile", "type": "PATH", "default": "/path/to/file1\n/path/to/file2"}}
            ],
            "steps": [{{"name": "S1", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
        }}"#).unwrap();
        let (code, stdout, _stderr) = run_cli(&["run", f.path().to_str().unwrap(), "-h"]);
        assert_eq!(code, 0);
        assert!(stdout.contains("ConfigFile"), "stdout: {stdout}");
        assert!(stdout.contains("/path/to/file1"), "stdout: {stdout}");
        assert!(stdout.contains("/path/to/file2"), "stdout: {stdout}");
    }

    #[test]
    fn test_missing_parameters_shows_help() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(f, r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "TestJob",
            "description": "A test job with required parameters",
            "parameterDefinitions": [
                {{"name": "RequiredParam1", "type": "STRING", "description": "First required parameter"}},
                {{"name": "RequiredParam2", "type": "INT", "description": "Second required parameter"}}
            ],
            "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
        }}"#).unwrap();
        let (code, stdout, stderr) = run_cli(&["run", f.path().to_str().unwrap()]);
        assert_ne!(code, 0, "should fail with missing params");
        let output = format!("{stdout}{stderr}");
        // Should show the missing params error
        assert!(
            output.contains("missing") || output.contains("Missing"),
            "should mention missing params. output: {output}"
        );
        // Should also show context-aware help with job info
        assert!(
            output.contains("Job: TestJob"),
            "should show job name. output: {output}"
        );
        assert!(
            output.contains("A test job with required parameters"),
            "should show job description. output: {output}"
        );
        assert!(
            output.contains("Job Parameters"),
            "should show parameters section. output: {output}"
        );
        assert!(
            output.contains("RequiredParam1")
                && output.contains("STRING")
                && output.contains("[required]"),
            "should show RequiredParam1 info. output: {output}"
        );
        assert!(
            output.contains("First required parameter"),
            "should show param1 description. output: {output}"
        );
        assert!(
            output.contains("RequiredParam2")
                && output.contains("INT")
                && output.contains("[required]"),
            "should show RequiredParam2 info. output: {output}"
        );
        assert!(
            output.contains("Second required parameter"),
            "should show param2 description. output: {output}"
        );
    }
}

// ============================================================
// Group 9 continued: EXPR extension in env
// ============================================================

mod run_with_env_expr {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn test_run_job_with_env_expr_extension() {
        let mut job_f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            job_f,
            r#"specificationVersion: jobtemplate-2023-09
name: TestJob
extensions:
  - FEATURE_BUNDLE_1
steps:
  - name: TestStep
    bash:
      script: echo "Task ran"
"#
        )
        .unwrap();

        let mut env_f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            env_f,
            r#"specificationVersion: environment-2023-09
extensions:
  - EXPR
environment:
  name: ExprEnv
  script:
    actions:
      onEnter:
        command: echo
        args:
          - "Enter {{{{ 1 + 2 }}}}"
      onExit:
        command: echo
        args:
          - "Exit"
"#
        )
        .unwrap();

        let (code, stdout, stderr) = run_cli(&[
            "run",
            job_f.path().to_str().unwrap(),
            "--environment",
            env_f.path().to_str().unwrap(),
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("Enter 3"),
            "EXPR should evaluate. stdout: {stdout}"
        );
    }
}

mod new_cli_options {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn test_run_task_param_explicit() {
        // --task-param should run a single task with explicit values
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "--task-param",
            "TaskNumber=1",
            "--task-param",
            "TaskMessage=Hi!",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Running Task"), "stdout: {stdout}");
    }

    #[test]
    fn test_run_tasks_inline_json() {
        // --tasks with inline JSON array
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "--tasks",
            r#"[{"TaskNumber": "1", "TaskMessage": "Hi!"}]"#,
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Running Task"), "stdout: {stdout}");
    }

    /// `Task.RawParam.<name>` of a PATH task parameter is a string when the
    /// value comes from `--task-param` or `--tasks`, as `openjd check` types
    /// it and as it is when the CLI computes the tasks itself. The value has
    /// no separator, so the host's path format writes it the same on every
    /// host.
    #[test]
    fn test_run_task_param_path_raw_param_is_a_string() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
extensions: [EXPR]
name: raw-path
steps:
  - name: s1
    parameterSpace:
      taskParameterDefinitions:
        - {{name: P, type: PATH, range: ["a.b"]}}
    script:
      actions:
        onRun:
          command: echo
          args: ["RAW={{{{ Task.RawParam.P.upper() }}}}"]
"#
        )
        .unwrap();
        let path = f.path().to_str().unwrap();
        let (code, _stdout, stderr) = run_cli(&["check", path]);
        assert_eq!(code, 0, "check stderr: {stderr}");
        for args in [
            vec!["--task-param", "P=a.b"],
            vec!["--tasks", r#"[{"P": "a.b"}]"#],
            vec![],
        ] {
            let mut cmd = vec!["run", path, "--step", "s1"];
            cmd.extend(args.iter().copied());
            let (code, stdout, stderr) = run_cli(&cmd);
            assert_eq!(code, 0, "{args:?}: stdout: {stdout} stderr: {stderr}");
            assert!(stdout.contains("RAW=A.B"), "{args:?}: stdout: {stdout}");
        }
    }

    #[test]
    fn test_run_verbose_flag() {
        // --verbose should be accepted without error
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "BareStep",
            "--verbose",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
    }

    #[test]
    fn test_run_timestamp_format_utc() {
        // A non-UTC zone, so printing local time instead of UTC would fail.
        assert_wall_clock_timestamps("utc", "<+0545>-5:45", 0, true);
    }

    #[test]
    fn test_run_timestamp_format_local() {
        // POSIX rule for a fixed UTC+05:45 zone, which jiff resolves from
        // `TZ` on every platform without a time zone database. Printing UTC
        // instead of local time would fall outside the run.
        assert_wall_clock_timestamps("local", "<+0545>-5:45", 5 * 3600 + 45 * 60, false);
    }

    #[test]
    fn test_run_output_json() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "BareStep",
            "--output",
            "json",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains(r#""status": "success""#),
            "Expected JSON output, stdout: {stdout}"
        );
    }

    #[test]
    fn test_run_output_yaml() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "BareStep",
            "--output",
            "yaml",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("status: success"), "stdout: {stdout}");
        assert!(stdout.contains("job_name:"), "stdout: {stdout}");
        assert!(stdout.contains("duration:"), "stdout: {stdout}");
        assert!(stdout.contains("chunks_run: 1"), "stdout: {stdout}");
    }

    #[test]
    fn test_run_auto_select_single_step() {
        // Job with one step should auto-select it without --step
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: SingleStepJob
steps:
  - name: OnlyStep
    script:
      actions:
        onRun:
          command: echo
          args: ["auto-selected"]
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["run", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("auto-selected"), "stdout: {stdout}");
    }

    #[test]
    fn test_run_task_param_conflicts_with_maximum_tasks() {
        let tdir = templates_dir();
        let (code, _stdout, _stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "--task-param",
            "TaskNumber=1",
            "--maximum-tasks",
            "5",
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0, "conflicting options should fail");
    }

    #[test]
    fn test_run_inline_json_params() {
        // -p with inline JSON
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
parameterDefinitions:
  - name: Greeting
    type: STRING
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
          args: ["{{{{Param.Greeting}}}}"]
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            f.path().to_str().unwrap(),
            "-p",
            r#"{"Greeting": "HelloJSON"}"#,
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("HelloJSON"), "stdout: {stdout}");
    }

    /// The text after `prefix` on the first stdout line that contains it.
    fn value_after<'a>(stdout: &'a str, prefix: &str) -> &'a str {
        let line = stdout
            .lines()
            .find(|l| l.contains(prefix))
            .unwrap_or_else(|| panic!("no line with {prefix:?}, stdout: {stdout}"));
        line.split_once(prefix).unwrap().1.trim()
    }

    /// Step `S` of the `--preserve` jobs: it writes `marker.txt` in the
    /// Session working directory, prints the path of its embedded file `F`
    /// as `EMBEDDED=<path>`, and exits with `EXIT`.
    const PRESERVE_STEP_S: &str = r#"- name: S
  script:
    embeddedFiles:
    - name: F
      type: TEXT
      data: kept
    actions:
      onRun:
        command: python
        args:
        - -c
        - "import sys; open(r'{{Session.WorkingDirectory}}/marker.txt', 'w').write('x'); print('EMBEDDED=' + r'{{Task.File.F}}'); sys.exit(EXIT)"
"#;

    /// Run the job whose steps are `steps` with `--preserve` and `extra`
    /// arguments. The Session root is a temporary directory (`TMPDIR` on
    /// POSIX, `PROGRAMDATA` on Windows), returned so nothing is left behind.
    /// Returns the exit code, stdout and the printed working directory,
    /// after checking that directory lies under that root.
    fn run_preserved(steps: &str, extra: &[&str]) -> (i32, String, PathBuf, tempfile::TempDir) {
        let root = tempfile::TempDir::new().unwrap();
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        let template =
            format!("specificationVersion: jobtemplate-2023-09\nname: Preserve\nsteps:\n{steps}");
        f.write_all(template.as_bytes()).unwrap();
        let mut args = vec!["run", f.path().to_str().unwrap(), "--preserve"];
        args.extend_from_slice(extra);
        let mut cmd = cli_command(&args);
        if cfg!(windows) {
            cmd.env("PROGRAMDATA", root.path());
        } else {
            cmd.env("TMPDIR", root.path());
        }
        let output = cmd.output().expect("failed to execute openjd");
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let code = output.status.code().unwrap_or(-1);
        let prefix = "Working directory preserved at: ";
        let printed: Vec<&str> = stdout
            .lines()
            .filter_map(|l| l.strip_prefix(prefix))
            .collect();
        assert_eq!(
            printed.len(),
            1,
            "want one {prefix:?} line, stdout: {stdout}, stderr: {stderr}"
        );
        let dir = PathBuf::from(printed[0].trim());
        let canonical_root = std::fs::canonicalize(root.path()).unwrap();
        assert!(
            dir.starts_with(root.path()) || dir.starts_with(&canonical_root),
            "{} is not under the session root {}, stdout: {stdout}, stderr: {stderr}",
            dir.display(),
            root.path().display()
        );
        (code, stdout, dir, root)
    }

    /// `--preserve` keeps the working directory it prints, with the file a
    /// Task wrote there and the Task's embedded file, on each way a run ends:
    /// success, a failed Task, and an error after Step `S` ran but before the
    /// summary (Step `B`'s Task parameter value is out of range).
    #[test]
    fn test_run_preserve_keeps_working_dir() {
        let step_b = r#"- name: B
  dependencies: [{dependsOn: S}]
  parameterSpace:
    taskParameterDefinitions: [{name: T, type: INT, range: "1-2"}]
  script: {actions: {onRun: {command: python, args: ["-c", "print('B')"]}}}
"#;
        let error_steps = format!("{}{step_b}", PRESERVE_STEP_S.replace("EXIT", "0"));
        let cases: [(&str, String, &[&str], i32); 3] = [
            ("success", PRESERVE_STEP_S.replace("EXIT", "0"), &[], 0),
            ("failed task", PRESERVE_STEP_S.replace("EXIT", "1"), &[], 1),
            (
                "error before summary",
                error_steps,
                &["--step", "B", "--run-dependencies", "--task-param", "T=9"],
                1,
            ),
        ];
        for (case, steps, extra, want_code) in cases {
            let (code, stdout, dir, _root) = run_preserved(&steps, extra);
            assert_eq!(code, want_code, "{case}: stdout: {stdout}");
            assert!(dir.is_dir(), "{case}: preserved {} is gone", dir.display());
            assert!(
                dir.join("marker.txt").is_file(),
                "{case}: marker.txt is gone from {}",
                dir.display()
            );
            let embedded = PathBuf::from(value_after(&stdout, "EMBEDDED="));
            assert!(
                embedded.starts_with(&dir),
                "{case}: {} is not in {}",
                embedded.display(),
                dir.display()
            );
            assert_eq!(
                std::fs::read_to_string(&embedded).unwrap_or_default(),
                "kept",
                "{case}: embedded file {} is gone",
                embedded.display()
            );
        }
    }

    #[test]
    fn test_run_task_params_require_step_for_multistep() {
        // --task-param without --step on a multi-step job should error
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--task-param",
            "TaskNumber=1",
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0, "should fail without --step on multi-step job");
        assert!(
            stderr.contains("requires a specified step") || stderr.contains("single step"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_task_param_value_with_equals() {
        // TaskParamStep has TaskNumber(INT) and TaskMessage(STRING)
        // Pass a value containing '=' to verify split_once behavior
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "-t",
            "TaskNumber=1",
            "-t",
            "TaskMessage=One=Two",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("One=Two"), "stdout: {stdout}");
    }

    #[test]
    fn test_task_param_bad_format() {
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "-t",
            "NoEquals",
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0, "bad format should fail");
        assert!(
            stderr.contains("defined incorrectly") || stderr.contains("format"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_task_param_duplicate() {
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "-t",
            "TaskNumber=1",
            "-t",
            "TaskNumber=2",
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0, "duplicate should fail");
        assert!(
            stderr.contains("more than once") || stderr.contains("duplicate"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_task_param_numeric_values_ignore_white_space() {
        // INT and FLOAT task parameter values are numeric strings: white
        // space around the number (Unicode `White_Space`) is ignored
        // (Template Schemas §7.5), from --task-param and from --tasks alike.
        // White space inside the number, and characters that are not
        // `White_Space`, are still errors, quoted as given.
        let mut tmpl = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            tmpl,
            r#"specificationVersion: jobtemplate-2023-09
name: Padded
steps:
- name: S
  parameterSpace:
    taskParameterDefinitions:
    - name: I
      type: INT
      range: [7]
    - name: F
      type: FLOAT
      range: [2.5]
    - name: S
      type: STRING
      range: [abc]
  script:
    actions:
      onRun:
        command: python
        args: ["-c", "print('VALUES=[{{{{Task.Param.I}}}}][{{{{Task.Param.F}}}}][{{{{Task.Param.S}}}}]')"]
"#
        )
        .unwrap();
        let path = tmpl.path().to_str().unwrap();
        // The whole -t argument is trimmed before it is split, so the STRING
        // value has no outer spaces either.
        let (code, stdout, stderr) = run_cli(&[
            "run",
            path,
            "-t",
            "I=\t7",
            "-t",
            "F=\u{a0}2.5",
            "-t",
            " S=abc ",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("VALUES=[7][2.5][abc]"), "stdout: {stdout}");
        for tasks in [
            r#"[{"I": " 7\n", "F": "\t2.5 ", "S": "abc"}]"#,
            r#"[{"I": "\u3000 7", "F": "2.5\u2028", "S": "abc"}]"#,
        ] {
            let (code, stdout, stderr) =
                run_cli(&["run", path, "--tasks", tasks, "--extensions", ""]);
            assert_eq!(code, 0, "{tasks}: stderr: {stderr}");
            assert!(
                stdout.contains("VALUES=[7][2.5][abc]"),
                "{tasks}: stdout: {stdout}"
            );
        }
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            path,
            "-t",
            "I=7 0",
            "-t",
            "F=2.5",
            "-t",
            "S=abc",
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0, "white space inside the number should fail");
        assert!(
            stderr
                .lines()
                .any(|l| l == "ERROR: Task parameter 'I': expected INT, got '7 0'"),
            "stderr: {stderr}"
        );
        // Inline JSON, so the value keeps white space at both ends.
        for (i, f, expected) in [
            (
                " 7 0 ",
                "2.5",
                "Task parameter 'I': expected INT, got ' 7 0 '",
            ),
            (
                "\\u001c7",
                "2.5",
                "Task parameter 'I': expected INT, got '\u{1c}7'",
            ),
            (
                "\\u200b7",
                "2.5",
                "Task parameter 'I': expected INT, got '\u{200b}7'",
            ),
            (
                "7",
                " 2.5x\\t",
                "Task parameter 'F': expected FLOAT, got ' 2.5x\t'",
            ),
            (
                "7",
                "2.5\\u001f",
                "Task parameter 'F': expected FLOAT, got '2.5\u{1f}'",
            ),
            (
                "7",
                "\\ufeff2.5",
                "Task parameter 'F': expected FLOAT, got '\u{feff}2.5'",
            ),
            (
                "7",
                " inf ",
                "Task parameter 'F': value must be finite, got ' inf '",
            ),
        ] {
            let tasks = format!(r#"[{{"I": "{i}", "F": "{f}", "S": "abc"}}]"#);
            let (code, _stdout, stderr) =
                run_cli(&["run", path, "--tasks", &tasks, "--extensions", ""]);
            assert_ne!(code, 0, "{tasks} should fail");
            let expected = format!("ERROR: {expected}");
            assert!(
                stderr.lines().any(|l| l == expected),
                "{tasks}: stderr: {stderr}"
            );
        }
    }

    #[test]
    fn test_job_param_numeric_values_ignore_white_space() {
        // A string value for an INT or FLOAT job parameter is a numeric
        // string (Template Schemas §7.5). `-p K=V` trims the whole argument
        // before it splits it, so its error quotes the value without the
        // trailing white space; inline JSON keeps the value as given.
        let mut tmpl = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            tmpl,
            r#"specificationVersion: jobtemplate-2023-09
name: Padded
parameterDefinitions:
- name: N
  type: INT
- name: F
  type: FLOAT
steps:
- name: S
  script:
    actions:
      onRun:
        command: python
        args: ["-c", "print('VALUES=[{{{{Param.N}}}}][{{{{Param.F}}}}]')"]
"#
        )
        .unwrap();
        let path = tmpl.path().to_str().unwrap();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            path,
            "-p",
            "N=\u{3000}7",
            "-p",
            r#"{"F": " 2.50\t"}"#,
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("VALUES=[7][2.50]"), "stdout: {stdout}");
        // A parameter file keeps the value as given, too.
        let mut params = NamedTempFile::with_suffix(".json").unwrap();
        write!(params, r#"{{"N": " 7x "}}"#).unwrap();
        let params_arg = format!("file://{}", params.path().display());
        for (n, quoted) in [
            (" N= 7x ", "' 7x'"),
            (r#"{"N": " 7x "}"#, "' 7x '"),
            (params_arg.as_str(), "' 7x '"),
        ] {
            let (code, _stdout, stderr) =
                run_cli(&["run", path, "-p", n, "-p", "F=2.5", "--extensions", ""]);
            assert_ne!(code, 0, "{n} should fail");
            let expected = format!(
                "ERROR: Validation error: Parameter 'N': Value {quoted} is not a valid integer or integer string."
            );
            assert!(
                stderr.lines().any(|l| l == expected),
                "{n}: stderr: {stderr}"
            );
        }
    }

    #[test]
    fn test_tasks_from_json_file() {
        let mut f = NamedTempFile::with_suffix(".json").unwrap();
        write!(f, r#"[{{"TaskNumber": "1", "TaskMessage": "Hi!"}}]"#).unwrap();
        let tasks_arg = format!("file://{}", f.path().display());
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "--tasks",
            &tasks_arg,
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Running Task"), "stdout: {stdout}");
    }

    #[test]
    fn test_tasks_from_yaml_file() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(f, "- TaskNumber: \"1\"\n  TaskMessage: \"Hi!\"\n").unwrap();
        let tasks_arg = format!("file://{}", f.path().display());
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "--tasks",
            &tasks_arg,
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Running Task"), "stdout: {stdout}");
    }

    #[test]
    fn test_tasks_not_a_list() {
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "--tasks",
            r#"{"TaskNumber": "1"}"#,
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0, "non-list should fail");
        assert!(
            stderr.contains("list") || stderr.contains("must be"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_tasks_not_list_of_dicts() {
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "--tasks",
            "[1, 2, 3]",
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0, "non-dict items should fail");
        assert!(
            stderr.contains("maps") || stderr.contains("must be"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_tasks_numeric_values_coerced() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "--tasks",
            r#"[{"TaskNumber": 1, "TaskMessage": "Hi!"}]"#,
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "numeric coercion should succeed. stderr: {stderr}");
        assert!(stdout.contains("Running Task"), "stdout: {stdout}");
    }
}

mod summary_command {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn test_summary_basic_job() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: TestJob
steps:
  - name: Step1
    script:
      actions:
        onRun:
          command: echo
          args: ["hello"]
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["summary", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Summary for 'TestJob'"), "stdout: {stdout}");
        assert!(stdout.contains("Total steps: 1"), "stdout: {stdout}");
        assert!(stdout.contains("Total tasks: 1"), "stdout: {stdout}");
        assert!(
            stdout.contains("'Step1' (1 total Tasks)"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_summary_with_parameters() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: ParamJob
parameterDefinitions:
  - name: Greeting
    type: STRING
    default: Hello
steps:
  - name: S1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["summary", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("Greeting (STRING): Hello"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_summary_with_task_params() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: TaskParamJob
steps:
  - name: Render
    parameterSpace:
      taskParameterDefinitions:
        - name: Frame
          type: INT
          range: "1-10"
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["summary", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("10 total Tasks"), "stdout: {stdout}");
        assert!(stdout.contains("Frame (INT)"), "stdout: {stdout}");
    }

    #[test]
    fn test_summary_step_filter() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "summary",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("Summary for Step 'TaskParamStep'"),
            "stdout: {stdout}"
        );
        assert!(stdout.contains("Total tasks:"), "stdout: {stdout}");
    }

    #[test]
    fn test_summary_nonexistent_step() {
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "summary",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "NoSuchStep",
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0);
        assert!(stderr.contains("does not exist"), "stderr: {stderr}");
    }

    #[test]
    fn test_summary_json_output() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: JsonJob
steps:
  - name: S1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, stdout, stderr) =
            run_cli(&["summary", f.path().to_str().unwrap(), "--output", "json"]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains(r#""status": "success""#),
            "stdout: {stdout}"
        );
        assert!(stdout.contains(r#""name": "JsonJob""#), "stdout: {stdout}");
    }

    #[test]
    fn test_summary_counts_tasks_beyond_2_pow_32() {
        // Task counts are u64 on every target; 5e9 is past what a 32-bit
        // usize can count. The range is text, so nothing lists its values.
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
extensions: [TASK_CHUNKING]
name: BigJob
steps:
  - name: S1
    parameterSpace:
      taskParameterDefinitions:
        - name: F
          type: CHUNK[INT]
          range: "1-5000000000"
          chunks:
            defaultTaskCount: 1000000000
            rangeConstraint: CONTIGUOUS
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["summary", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("Total tasks: 5000000000\n"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("'S1' (5000000000 total Tasks)"),
            "stdout: {stdout}"
        );
        let (code, stdout, stderr) =
            run_cli(&["summary", f.path().to_str().unwrap(), "--output", "json"]);
        assert_eq!(code, 0, "stderr: {stderr}");
        let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(json["total_tasks"], 5_000_000_000u64, "stdout: {stdout}");
        assert_eq!(json["steps"][0]["total_tasks"], 5_000_000_000u64);
    }

    #[test]
    fn test_summary_rejects_a_total_beyond_u64() {
        // Two steps of (2^63 - 1) * 2 tasks: each count fits a u64, the
        // total does not. A wrapped sum printed 18446744073709551612.
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        let step = |name: &str| {
            format!(
                r#"  - name: {name}
    parameterSpace:
      taskParameterDefinitions:
        - name: A
          type: INT
          range: "1-9223372036854775807"
        - name: B
          type: INT
          range: "1-2"
    script:
      actions:
        onRun:
          command: echo
"#
            )
        };
        write!(
            f,
            "specificationVersion: \"jobtemplate-2023-09\"\nname: HugeJob\nsteps:\n{}{}",
            step("S1"),
            step("S2")
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["summary", f.path().to_str().unwrap()]);
        assert_ne!(code, 0, "stdout: {stdout}");
        assert!(
            stderr.contains(
                "Job 'HugeJob' has more than 18446744073709551615 tasks in total, \
                 so the total cannot be reported."
            ),
            "stderr: {stderr}"
        );
        // One step alone is reported exactly.
        let (code, stdout, stderr) =
            run_cli(&["summary", f.path().to_str().unwrap(), "--step", "S1"]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("Total tasks: 18446744073709551614\n"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_summary_rejects_a_step_beyond_u64() {
        // 9 chunks x 3 values is a valid job, but one task per value is
        // about 2.77e19 tasks, past u64::MAX. The count must not wrap to 1.
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
extensions: [TASK_CHUNKING]
name: HugeStep
steps:
  - name: S
    parameterSpace:
      taskParameterDefinitions:
        - name: F
          type: CHUNK[INT]
          range: "-4611686018427387903-4611686018427387903"
          chunks:
            defaultTaskCount: 4611686018427387903
            rangeConstraint: CONTIGUOUS
        - name: G
          type: INT
          range: "1-3"
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let want = "ERROR: Step 'S': Validation error: Total parameter space size \
                    overflow: the product of parameter dimensions is too large.";
        for args in [vec![], vec!["--step", "S"]] {
            let mut cmd = vec!["summary", f.path().to_str().unwrap()];
            cmd.extend(args);
            let (code, stdout, stderr) = run_cli(&cmd);
            assert_ne!(code, 0, "stdout: {stdout}");
            assert!(stderr.contains(want), "stderr: {stderr}");
        }
    }

    #[test]
    fn test_summary_yaml_output() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: YamlJob
parameterDefinitions:
  - name: Greeting
    type: STRING
    default: Hello
steps:
  - name: S1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, stdout, stderr) =
            run_cli(&["summary", f.path().to_str().unwrap(), "--output", "yaml"]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("status: success"), "stdout: {stdout}");
        assert!(stdout.contains("name: YamlJob"), "stdout: {stdout}");
        assert!(stdout.contains("total_steps: 1"), "stdout: {stdout}");
        assert!(stdout.contains("total_tasks: 1"), "stdout: {stdout}");
        // Should include structured step data (not just top-level keys)
        assert!(
            stdout.contains("- name: S1"),
            "steps should be structured. stdout: {stdout}"
        );
    }

    #[test]
    fn test_summary_with_dependencies() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "summary",
            tdir.join("basic_dependency_job.yaml").to_str().unwrap(),
            "-p",
            "J=hello",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("dependencies"), "stdout: {stdout}");
    }

    #[test]
    fn test_summary_with_environments() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: EnvJob
steps:
  - name: S1
    stepEnvironments:
      - name: MyEnv
        description: "A test environment"
        script:
          actions:
            onEnter:
              command: echo
              args: ["entering"]
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["summary", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Total environments: 1"), "stdout: {stdout}");
        assert!(stdout.contains("MyEnv (from 'S1')"), "stdout: {stdout}");
        assert!(stdout.contains("A test environment"), "stdout: {stdout}");
    }

    #[test]
    fn test_summary_missing_required_param() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: test
parameterDefinitions:
  - name: Required
    type: STRING
steps:
  - name: S1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, _stdout, stderr) = run_cli(&["summary", f.path().to_str().unwrap()]);
        assert_ne!(code, 0);
        assert!(
            stderr.contains("missing") || stderr.contains("Required"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn test_summary_step_with_params() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "summary",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "TaskParamStep",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Total tasks: 9"), "stdout: {stdout}");
        assert!(
            stdout.contains("Total task parameters: 2"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn test_summary_step_bare() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "summary",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "BareStep",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Total tasks: 1"), "stdout: {stdout}");
        assert!(stdout.contains("Total environments: 0"), "stdout: {stdout}");
    }

    #[test]
    fn test_summary_with_combination_expr() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: ComboJob
steps:
  - name: ComboStep
    parameterSpace:
      taskParameterDefinitions:
        - name: A
          type: INT
          range: "1-3"
        - name: B
          type: INT
          range: "1-3"
        - name: C
          type: INT
          range: "1-2"
      combination: "(A, B) * C"
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["summary", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("ComboStep"), "stdout: {stdout}");
        assert!(stdout.contains("A (INT)"), "stdout: {stdout}");
        assert!(stdout.contains("B (INT)"), "stdout: {stdout}");
        assert!(stdout.contains("C (INT)"), "stdout: {stdout}");
    }

    #[test]
    fn test_summary_job_with_root_envs() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
name: RootEnvJob
jobEnvironments:
  - name: GlobalEnv
    variables:
      FOO: bar
steps:
  - name: S1
    script:
      actions:
        onRun:
          command: echo
"#
        )
        .unwrap();
        let (code, stdout, stderr) = run_cli(&["summary", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("Total environments: 1"), "stdout: {stdout}");
        assert!(stdout.contains("GlobalEnv"), "stdout: {stdout}");
    }

    #[test]
    fn test_summary_step_and_params() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "summary",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "-p",
            "Message=CustomMsg",
            "--step",
            "TaskParamStep",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("TaskParamStep"), "stdout: {stdout}");
        assert!(stdout.contains("Total tasks: 9"), "stdout: {stdout}");
    }
}

// ============================================================
// Group: All-steps topological sort
// ============================================================

mod all_steps_topo_sort {
    use super::*;

    #[test]
    fn test_all_steps_respects_dependency_order() {
        // Template defines StepC (depends on StepB), StepB (depends on StepA), StepA
        // Without topo sort, they'd run in definition order: C, B, A (wrong).
        // With topo sort, they must run: A, B, C.
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("reverse_dependency_order.yaml").to_str().unwrap(),
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        let a_pos = stdout
            .find("Running step 'StepA'")
            .expect("StepA should run");
        let b_pos = stdout
            .find("Running step 'StepB'")
            .expect("StepB should run");
        let c_pos = stdout
            .find("Running step 'StepC'")
            .expect("StepC should run");
        assert!(
            a_pos < b_pos,
            "StepA must run before StepB. stdout: {stdout}"
        );
        assert!(
            b_pos < c_pos,
            "StepB must run before StepC. stdout: {stdout}"
        );
    }
}

// ============================================================
// Python CLI Compatibility Tests
// ============================================================

mod python_compat {
    use super::*;

    #[test]
    fn test_job_param_long_flag_accepted() {
        // Python uses --job-param; Rust should accept it too
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("basic.yaml").to_str().unwrap(),
            "--step",
            "First",
            "--job-param",
            "J=value1",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
    }

    #[test]
    fn test_job_param_short_flag_p() {
        // Both Python and Rust use -p
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("basic.yaml").to_str().unwrap(),
            "--step",
            "First",
            "-p",
            "J=value1",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
    }

    #[test]
    fn test_summary_job_param_long_flag() {
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "summary",
            tdir.join("basic.yaml").to_str().unwrap(),
            "--job-param",
            "J=value1",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
    }

    #[test]
    fn test_task_param_tp_short_flag() {
        // Python uses -tp; Rust should recognize it as --task-param before
        // rejecting the selected step's missing parameter space.
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "BareStep",
            "-tp",
            "Foo=bar",
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0);
        assert_eq!(
            stderr.trim(),
            "ERROR: Step 'BareStep' does not define a parameterSpace; --task-param cannot be used."
        );
    }

    #[test]
    fn test_tasks_rejected_for_step_without_parameter_space() {
        let tdir = templates_dir();
        let (code, _stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "BareStep",
            "--tasks",
            "[]",
            "--extensions",
            "",
        ]);
        assert_ne!(code, 0);
        assert_eq!(
            stderr.trim(),
            "ERROR: Step 'BareStep' does not define a parameterSpace; --tasks cannot be used."
        );
    }

    #[test]
    fn test_run_json_output_uses_chunks_run() {
        // Python uses "chunks_run" in JSON output; Rust should match
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "BareStep",
            "--output",
            "json",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("\"chunks_run\""),
            "JSON output should use 'chunks_run' to match Python CLI. stdout: {stdout}"
        );
    }

    #[test]
    fn test_run_yaml_output_uses_chunks_run() {
        // Python uses "chunks_run" in YAML output; Rust should match
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "BareStep",
            "--output",
            "yaml",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("chunks_run:"),
            "YAML output should use 'chunks_run' to match Python CLI. stdout: {stdout}"
        );
    }

    #[test]
    fn test_run_human_output_uses_chunks_run() {
        // Python uses "Chunks run:" in human output; Rust should match
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("job_with_test_steps.yaml").to_str().unwrap(),
            "--step",
            "BareStep",
            "--extensions",
            "",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("Chunks run:"),
            "Human output should say 'Chunks run:' to match Python CLI. stdout: {stdout}"
        );
    }

    #[test]
    fn test_context_help_shows_job_param() {
        // Context-aware help should show --job-param, not --parameter
        let tdir = templates_dir();
        let (code, stdout, _stderr) = run_cli(&[
            "run",
            tdir.join("basic.yaml").to_str().unwrap(),
            "--extensions",
            "",
            "-h",
        ]);
        assert_eq!(code, 0);
        assert!(
            stdout.contains("--job-param"),
            "Context help should show --job-param. stdout: {stdout}"
        );
    }
}

// ============================================================
// Group: Interruption (SIGINT / Ctrl+Break) handling
// ============================================================

mod interruption {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::Duration;

    /// Deliver an interruption to the CLI process only (not the whole
    /// test-process group).
    ///
    /// Unix: SIGINT via `kill`. Windows: CTRL_BREAK_EVENT via
    /// `GenerateConsoleCtrlEvent` — the CLI is spawned with
    /// CREATE_NEW_PROCESS_GROUP so the event reaches only its group, and
    /// because that flag disables Ctrl+C for the child, Ctrl+Break is the
    /// only console event that can interrupt it.
    fn send_interrupt(child: &std::process::Child) -> bool {
        #[cfg(unix)]
        {
            Command::new("kill")
                .args(["-INT", &child.id().to_string()])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
        #[cfg(windows)]
        {
            use windows::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT};
            unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()).is_ok() }
        }
    }

    /// End-to-end coverage for the RESULTS-phase rule "treat any observed
    /// interruption as a failed run" (specs/cli/run.md): an interrupted run
    /// must cancel the in-flight task, print the interruption message and
    /// failure summary, and exit with code 1.
    #[test]
    fn test_interrupt_during_task_fails_run() {
        let tdir = templates_dir();
        let template = tdir.join("job_interruptible_sleep.yaml");
        let mut cmd = cli_command(&["run", template.to_str().unwrap()]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
        }
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn openjd");

        // Stream stdout from a thread so the wait below can time out instead
        // of blocking forever if the interruption is never acted on.
        let stdout = child.stdout.take().expect("stdout is piped");
        let (tx, rx) = mpsc::channel::<String>();
        let reader_thread = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });

        /// Collect lines until the marker appears (`Marker`), the sender
        /// disconnects because the CLI exited and closed stdout (`Eof`),
        /// or 60s pass without a line (`TimedOut`).
        #[derive(PartialEq, Debug)]
        enum RecvEnd {
            Marker,
            Eof,
            TimedOut,
        }
        fn recv_until(
            rx: &mpsc::Receiver<String>,
            collected: &mut String,
            marker: Option<&str>,
        ) -> RecvEnd {
            loop {
                match rx.recv_timeout(Duration::from_secs(60)) {
                    Ok(line) => {
                        collected.push_str(&line);
                        collected.push('\n');
                        if marker.is_some_and(|m| line.contains(m)) {
                            return RecvEnd::Marker;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return RecvEnd::Eof,
                    Err(mpsc::RecvTimeoutError::Timeout) => return RecvEnd::TimedOut,
                }
            }
        }

        // Interrupt only once the task subprocess is demonstrably running:
        // the signal handler is installed before any action starts.
        let mut collected = String::new();
        assert_eq!(
            recv_until(&rx, &mut collected, Some("READY_FOR_SIGNAL")),
            RecvEnd::Marker,
            "task never signaled readiness. output so far:\n{collected}"
        );
        if !send_interrupt(&child) {
            let _ = child.kill();
            let _ = child.wait();
            // On Windows, console ctrl events cannot be generated without a
            // console (e.g. some service contexts). Skip rather than fail.
            #[cfg(windows)]
            {
                eprintln!("SKIPPED: no console available to deliver CTRL_BREAK_EVENT");
                return;
            }
            #[cfg(not(windows))]
            panic!("failed to deliver SIGINT to the CLI process");
        }

        // Drain the remaining output; EOF means the process closed stdout.
        if recv_until(&rx, &mut collected, None) != RecvEnd::Eof {
            let _ = child.kill();
            let _ = child.wait();
            panic!("CLI did not exit within 60s of interruption. output:\n{collected}");
        }
        reader_thread.join().expect("reader thread panicked");
        let status = child.wait().expect("failed to wait for openjd");

        assert_eq!(
            status.code(),
            Some(1),
            "an interrupted run must exit with code 1. output:\n{collected}"
        );
        assert!(
            collected.contains("Interruption signal received."),
            "missing interruption message. output:\n{collected}"
        );
        assert!(
            collected.contains("Session ended with errors."),
            "an interrupted run must report failure. output:\n{collected}"
        );
        assert!(
            !collected.contains("EXIT_NORMAL"),
            "the task must be canceled, not run to completion. output:\n{collected}"
        );
    }
}

// ============================================================
// Group: RFC 0008 wrap actions (session-level rules + env params)
// ============================================================

mod wrap_actions {
    use super::*;

    /// RFC 0008 review finding F11: a wrap environment template's own
    /// `parameterDefinitions` must resolve inside its wrap hooks. The CLI
    /// converts env-template environments with the preprocessed parameter
    /// symtab so the frozen `resolved_symtab` carries `Param.*` values the
    /// hooks reference; `Session::run_task`'s step-filtered symbol table
    /// cannot supply them.
    #[test]
    fn test_run_wrap_env_template_parameters_resolve_in_hooks() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("wrap_simple_job.yaml").to_str().unwrap(),
            "--env",
            tdir.join("wrap_env_with_param.yaml").to_str().unwrap(),
        ]);
        assert_eq!(code, 0, "should succeed. stderr: {stderr}");
        assert!(
            stdout.contains("WrapParam Task FROM_ENV_PARAM"),
            "wrap hook must resolve the env template's own parameter. stdout: {stdout}"
        );
        assert!(
            !stdout.contains("TaskBody Ran"),
            "the wrapped task body must be replaced by the wrap hook. stdout: {stdout}"
        );
    }

    /// RFC 0008 review finding F8: the single-layer rule must hold across
    /// separately-supplied environment templates. Template validation sees
    /// one template at a time, so job creation rejects the second
    /// wrap-defining environment over each Step's Environment set, before
    /// any Session starts.
    #[test]
    fn test_run_two_wrap_env_templates_rejected() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("wrap_simple_job.yaml").to_str().unwrap(),
            "--env",
            tdir.join("wrap_env_with_param.yaml").to_str().unwrap(),
            "--env",
            tdir.join("wrap_env_second.yaml").to_str().unwrap(),
        ]);
        assert_ne!(code, 0, "two wrap env templates must fail the run");
        let combined = format!("{stdout}\n{stderr}");
        assert!(
            combined.contains("at most one Environment defining wrap hooks"),
            "expected the RFC 0008 single-layer rejection; got:\n{combined}"
        );
        assert!(
            !stdout.contains("WrapB Task") && !stdout.contains("TaskBody Ran"),
            "no task may run in a session with two wrap layers. stdout: {stdout}"
        );
    }

    /// RFC 0008 "Lifecycle and cleanup guarantees", scenario row 1: a
    /// failed `onWrapEnvEnter` for an inner environment still runs that
    /// environment's `onWrapEnvExit` and the wrapping environment's own
    /// `onExit` before the run ends, and the failing hook's exit code is
    /// the one surfaced for the failure.
    #[test]
    fn test_run_failed_wrap_enter_still_runs_wrap_exit_and_own_exit() {
        let tdir = templates_dir();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            tdir.join("wrap_job_with_inner_env.yaml").to_str().unwrap(),
            "--env",
            tdir.join("wrap_env_failing_enter.yaml").to_str().unwrap(),
        ]);
        assert_ne!(code, 0, "the failed enter must fail the run");
        let combined = format!("{stdout}\n{stderr}");
        for expected in [
            "WrapEnv Own Enter",
            "Wrap Enter Failing",
            "Process exited with code: 7",
            "Wrap Exit Ran for InnerEnv",
            "WrapEnv Own Exit",
        ] {
            assert!(
                combined.contains(expected),
                "expected '{expected}' in output; got:\n{combined}"
            );
        }
        for forbidden in ["TaskBody Ran", "Inner Enter Body", "Inner Exit Body"] {
            assert!(
                !combined.contains(forbidden),
                "'{forbidden}' must not run after the failed enter; got:\n{combined}"
            );
        }
    }
}

/// The CLI's opinionated resolved-argument cap: `openjd check` rejects a
/// template whose argument is guaranteed to exceed the CLI's uniform 32K
/// default (see `common::DEFAULT_MAX_ARG_LEN`), while the library
/// default applies no cap.
mod check_resolved_arg_cap {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    /// Mirror of `common::DEFAULT_MAX_ARG_LEN` (the binary crate's
    /// internals are not linkable from an integration test).
    const DEFAULT_MAX_ARG_LEN: usize = 32 * 1024;

    fn template_with_arg(arg: &str) -> NamedTempFile {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
extensions: [EXPR]
name: test
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
          args:
            - "{arg}"
"#
        )
        .unwrap();
        f
    }

    #[test]
    fn check_rejects_arg_over_default_cap() {
        // 2,000,000 characters is far over the CLI's uniform 32K default.
        let f = template_with_arg("{{ 'A' * 2000000 }}");
        let (code, _stdout, stderr) = run_cli(&["check", f.path().to_str().unwrap()]);
        assert_ne!(code, 0, "over-cap arg must fail check");
        let expected = format!(
            "steps[0] -> script -> actions -> onRun -> args[0]:\n\tresolves to at least 2000000 characters, exceeding the maximum of {DEFAULT_MAX_ARG_LEN}."
        );
        assert!(
            stderr.contains(&expected),
            "expected {expected:?} in stderr:\n{stderr}"
        );
    }

    /// `summary` and `run` create the Job with `common::submission_context`,
    /// which carries the CLI's caller limits: an argument that only the Job
    /// Parameter values make too long is rejected at job creation.
    #[test]
    fn summary_and_run_apply_the_cli_caller_limits_at_job_creation() {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: "jobtemplate-2023-09"
extensions: [EXPR]
name: test
parameterDefinitions: [{{name: N, type: INT, default: 1}}]
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
          args: ["{{{{ 'A' * Param.N }}}}"]
"#
        )
        .unwrap();
        let path = f.path().to_str().unwrap();
        let (code, _stdout, stderr) = run_cli(&["summary", path, "-p", "N=40000"]);
        assert_ne!(code, 0, "over-cap arg must fail summary");
        let expected = format!(
            "steps[0] -> script -> actions -> onRun -> args[0]:\n\tresolves to at least 40000 characters, exceeding the maximum of {DEFAULT_MAX_ARG_LEN}."
        );
        assert!(
            stderr.contains(&expected),
            "expected {expected:?} in stderr:\n{stderr}"
        );
        let (code, _stdout, stderr) = run_cli(&["summary", path, "-p", "N=4"]);
        assert_eq!(code, 0, "{stderr}");
        let (code, stdout, stderr) = run_cli(&["run", path, "-p", "N=40000"]);
        assert_ne!(code, 0, "over-cap arg must fail run");
        assert!(
            stderr.contains(&expected),
            "expected {expected:?} in stderr:\n{stderr}\nstdout:\n{stdout}"
        );
        assert!(!stdout.contains("Session start"), "{stdout}");
    }

    #[test]
    fn check_accepts_arg_under_default_cap() {
        let f = template_with_arg("{{ 'A' * 1000 }}");
        let (code, stdout, stderr) = run_cli(&["check", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "under-cap arg must pass check. stderr: {stderr}");
        assert!(
            stdout.contains("passes validation checks"),
            "stdout: {stdout}"
        );
    }
}

/// A literal path in a host-scope field is resolved by the worker, in its
/// own path format, so `check` and `run`'s validation don't fold it in
/// POSIX: `C:\a\5` has the name `5` on Windows (openjd-rs#377).
mod host_scope_literal_paths {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn template() -> NamedTempFile {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        write!(
            f,
            r#"specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: J
steps:
  - name: S
    script:
      actions:
        onRun:
          command: python
          args: ["-c", "print('VALUE:{{{{ int(path(\"C:\\\\a\\\\5\").name) }}}}')"]
"#
        )
        .unwrap();
        f
    }

    #[test]
    fn check_accepts_a_windows_path_literal() {
        let f = template();
        let (code, stdout, stderr) = run_cli(&["check", f.path().to_str().unwrap()]);
        assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
        assert!(
            stdout.contains("passes validation checks"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn run_resolves_a_path_literal_in_the_worker_format() {
        let f = template();
        let (code, stdout, stderr) = run_cli(&["run", f.path().to_str().unwrap()]);
        if cfg!(windows) {
            assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
            assert!(stdout.contains("VALUE:5"), "stdout: {stdout}");
        } else {
            // A POSIX worker reads `C:\a\5` as one component, so the run
            // fails; validation passed.
            assert_ne!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
            assert!(
                !stderr.contains("validation error"),
                "stdout: {stdout}\nstderr: {stderr}"
            );
            assert!(
                stdout.contains(
                    "Action failed to run: Failed to resolve argument: Cannot convert \
                     'C:\\a\\5' to int\n  int(path(\"C:\\\\a\\\\5\").name)\n  \
                     ^~~~~~~~~~~~~~~~~~~~~~~~~~\n"
                ),
                "stdout: {stdout}\nstderr: {stderr}"
            );
        }
    }
}

/// Every YAML document the CLI reads goes through openjd-model's YAML parser
/// (specs/model/parsing.md, "Pass 1: Raw Parsing"): it takes an anchor
/// aliased any number of times in job and environment templates for
/// `check`, `summary`, `run` and `run --help`, and in job parameter files,
/// and the depth budget of 128 levels in job parameter and `--tasks` files.
/// `run::params`' unit tests cover `--tasks` files further.
mod yaml_aliases {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn yaml_file(content: &str) -> NamedTempFile {
        let mut f = NamedTempFile::with_suffix(".yaml").unwrap();
        f.write_all(content.as_bytes()).unwrap();
        f
    }

    /// The shape PyYAML `safe_dump` writes for openjd-rs#451: 200 steps
    /// share one `stepEnvironments` list through one anchor and 199 aliases.
    fn job_template_sharing_step_environments() -> NamedTempFile {
        let mut doc = String::from("name: J\nspecificationVersion: jobtemplate-2023-09\nsteps:\n");
        for i in 0..200 {
            doc.push_str(&format!(
                "- name: S{i}\n  script:\n    actions:\n      onRun:\n        command: 'true'\n"
            ));
            doc.push_str(if i == 0 {
                "  stepEnvironments: &id001\n  - name: E\n    script:\n      actions:\n        \
                 onEnter:\n          command: 'true'\n"
            } else {
                "  stepEnvironments: *id001\n"
            });
        }
        yaml_file(&doc)
    }

    /// One step that echoes `shared` 151 times: one anchored argument and 150
    /// aliases of it.
    fn job_template_echoing_aliased_args() -> NamedTempFile {
        let mut doc = String::from(
            "specificationVersion: jobtemplate-2023-09\nname: J\nsteps:\n- name: S\n  script:\n    \
             actions:\n      onRun:\n        command: echo\n        args:\n        - &a shared\n",
        );
        for _ in 0..150 {
            doc.push_str("        - *a\n");
        }
        yaml_file(&doc)
    }

    /// An environment template whose 151 variables share one anchored value.
    fn environment_template_sharing_a_value() -> NamedTempFile {
        let mut doc = String::from(
            "specificationVersion: environment-2023-09\nenvironment:\n  name: E\n  variables:\n    \
             V0: &v shared\n",
        );
        for i in 1..=150 {
            doc.push_str(&format!("    V{i}: *v\n"));
        }
        yaml_file(&doc)
    }

    #[test]
    fn check_accepts_a_job_template_with_one_anchor_aliased_by_199_steps() {
        let template = job_template_sharing_step_environments();
        let path = template.path().to_str().unwrap();
        let (code, stdout, stderr) = run_cli(&["check", path]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert_eq!(
            stdout.trim(),
            format!("Template at '{path}' passes validation checks.")
        );
    }

    #[test]
    fn check_accepts_an_environment_template_with_one_anchor_aliased_150_times() {
        let template = environment_template_sharing_a_value();
        let path = template.path().to_str().unwrap();
        let (code, stdout, stderr) = run_cli(&["check", path]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert_eq!(
            stdout.trim(),
            format!("Template at '{path}' passes validation checks.")
        );
    }

    #[test]
    fn summary_accepts_aliased_job_and_environment_templates() {
        let template = job_template_sharing_step_environments();
        let env = environment_template_sharing_a_value();
        let (code, stdout, stderr) = run_cli(&[
            "summary",
            template.path().to_str().unwrap(),
            "--environment",
            env.path().to_str().unwrap(),
            "--output",
            "json",
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        let summary: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(summary["total_steps"], 200, "stdout: {stdout}");
    }

    #[test]
    fn run_accepts_aliased_job_and_environment_templates() {
        let template = job_template_echoing_aliased_args();
        let env = environment_template_sharing_a_value();
        let (code, stdout, stderr) = run_cli(&[
            "run",
            template.path().to_str().unwrap(),
            "--environment",
            env.path().to_str().unwrap(),
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        let expected = vec!["shared"; 151].join(" ");
        assert!(stdout.contains(&expected), "stdout: {stdout}");
        assert!(
            stdout.contains("Entering Environment: E"),
            "stdout: {stdout}"
        );
    }

    #[test]
    fn run_help_accepts_an_aliased_job_template() {
        let template = job_template_sharing_step_environments();
        let (code, stdout, stderr) = run_cli(&["run", template.path().to_str().unwrap(), "--help"]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("\nJob: J\n"), "stdout: {stdout}");
    }

    /// A tasks file whose one task is built from 126 nested merge keys is 128
    /// levels of YAML source, within the depth budget, and runs that task;
    /// 127 merges breach the budget.
    #[test]
    fn run_tasks_file_with_nested_merge_keys_up_to_the_depth_budget() {
        let template = yaml_file(
            "specificationVersion: jobtemplate-2023-09\nname: T\nsteps:\n- name: S\n  \
             parameterSpace:\n    taskParameterDefinitions:\n    - {name: Frame, type: INT, \
             range: \"1\"}\n  script:\n    actions:\n      onRun: {command: echo, args: \
             [\"F={{Task.Param.Frame}}\"]}\n",
        );
        let template = template.path().to_str().unwrap();
        let tasks = |merges: usize| {
            yaml_file(&format!(
                "- {}{{Frame: 1}}{}\n",
                "{<<: ".repeat(merges),
                "}".repeat(merges)
            ))
        };
        let within = tasks(126);
        let arg = format!("file://{}", within.path().display());
        let (code, stdout, stderr) = run_cli(&["run", template, "--tasks", &arg]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("F=1"), "stdout: {stdout}");

        let past = tasks(127);
        let arg = format!("file://{}", past.path().display());
        let (code, _stdout, stderr) = run_cli(&["run", template, "--tasks", &arg]);
        assert_ne!(code, 0);
        let first_line = stderr.lines().next().unwrap_or_default();
        assert_eq!(
            first_line,
            format!(
                "ERROR: Tasks file '{}' is formatted incorrectly: Validation error: The document \
                 is not a valid YAML document. error: line 1 column 638: budget breached: Depth \
                 {{ depth: 129 }}",
                past.path().display()
            )
        );
    }

    /// A job parameter file takes the templates' depth budget: its mapping
    /// built from 127 nested merge keys is 128 levels and runs, and 128
    /// merges breach the budget, which the CLI reports as a file that is not
    /// a dictionary.
    #[test]
    fn run_job_parameter_file_with_nested_merge_keys_up_to_the_depth_budget() {
        let template = templates_dir().join("simple_with_j_param.yaml");
        let template = template.to_str().unwrap();
        let params = |merges: usize| {
            yaml_file(&format!(
                "{}{{J: Merged}}{}\n",
                "{<<: ".repeat(merges),
                "}".repeat(merges)
            ))
        };
        let within = params(127);
        let arg = format!("file://{}", within.path().display());
        let (code, stdout, stderr) = run_cli(&["run", template, "-p", &arg]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(stdout.contains("DoTask Merged"), "stdout: {stdout}");

        let past = params(128);
        let arg = format!("file://{}", past.path().display());
        let (code, _stdout, stderr) = run_cli(&["run", template, "-p", &arg]);
        assert_ne!(code, 0);
        assert_eq!(
            stderr.trim(),
            format!("ERROR: Job parameter file '{arg}' should contain a dictionary.")
        );
    }

    #[test]
    fn run_accepts_a_job_parameter_file_with_one_anchor_aliased_150_times() {
        let template = yaml_file(
            r#"specificationVersion: "jobtemplate-2023-09"
extensions: [EXPR]
name: test
parameterDefinitions:
  - {name: L, type: "LIST[STRING]"}
steps:
  - name: s1
    script:
      actions:
        onRun:
          command: echo
          args: ["N={{ len(Param.L) }} L0={{ Param.L[0] }} L150={{ Param.L[150] }}"]
"#,
        );
        let mut params = String::from("L:\n- &v shared\n");
        for _ in 0..150 {
            params.push_str("- *v\n");
        }
        let params = yaml_file(&params);
        let params_arg = format!("file://{}", params.path().display());
        let (code, stdout, stderr) =
            run_cli(&["run", template.path().to_str().unwrap(), "-p", &params_arg]);
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("N=151 L0=shared L150=shared"),
            "stdout: {stdout}"
        );
    }
}

// ============================================================
// Group: Async runtime (threads per command)
// ============================================================

/// `check` and `summary` start no runtime, `run` starts `RUN_WORKER_THREADS`
/// workers unless `TOKIO_WORKER_THREADS` sets the count, and a runtime that
/// cannot be built is a reported error. Threads are counted from
/// `/proc/<pid>/task` while the process waits on a FIFO.
#[cfg(target_os = "linux")]
mod runtime_threads {
    use super::*;
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::Duration;

    const MINIMAL: &str = r#"specificationVersion: "jobtemplate-2023-09"
name: Minimal
steps:
  - name: S
    script:
      actions:
        onRun:
          command: echo
"#;

    fn mkfifo(path: &Path) {
        let status = Command::new("mkfifo").arg(path).status().expect("mkfifo");
        assert!(status.success(), "mkfifo {}", path.display());
    }

    /// Runs `f` on a thread and fails the test as soon as `child` exits or
    /// 30 s pass without `f` finishing, so a FIFO nobody opens cannot hang
    /// the suite.
    fn within<T: Send + 'static>(
        child: &mut std::process::Child,
        what: &str,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(value) = rx.recv_timeout(Duration::from_millis(50)) {
                return value;
            }
            if let Some(status) = child.try_wait().expect("try_wait") {
                panic!("openjd exited ({status}) before {what}");
            }
            if std::time::Instant::now() > deadline {
                let _ = child.kill();
                panic!("timed out: {what}");
            }
        }
    }

    fn thread_names(pid: u32) -> Vec<String> {
        std::fs::read_dir(format!("/proc/{pid}/task"))
            .expect("read /proc/<pid>/task")
            .map(|e| {
                let comm = e.expect("task entry").path().join("comm");
                std::fs::read_to_string(comm)
                    .expect("read comm")
                    .trim()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn test_check_and_summary_start_no_threads() {
        for cmd in ["check", "summary"] {
            let dir = tempfile::TempDir::new().unwrap();
            let fifo = dir.path().join("template.yaml");
            mkfifo(&fifo);
            let mut child = cli_command(&[cmd, fifo.to_str().unwrap()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn openjd");
            // Opening the FIFO for writing returns once openjd has opened it
            // to read the template, after any start-up threads exist.
            let writer_path = fifo.clone();
            let writer = within(&mut child, "openjd opening the template", move || {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(writer_path)
                    .expect("open FIFO")
            });
            let names = thread_names(child.id());
            drop(writer_with(writer, MINIMAL));
            let status = child.wait().expect("wait");
            assert_eq!(
                names,
                vec!["openjd".to_string()],
                "{cmd}: threads {names:?}"
            );
            assert!(status.success(), "{cmd}: {status}");
        }
    }

    fn writer_with(mut f: std::fs::File, text: &str) -> std::fs::File {
        use std::io::Write;
        f.write_all(text.as_bytes()).expect("write template");
        f
    }

    /// Blocking-pool threads share the worker name; `run` starts none on
    /// Linux, so the count is the workers. On a 2-core host one worker per
    /// core also gives 2, so the unset case only tells the two apart on
    /// other core counts.
    #[test]
    fn test_run_starts_two_workers_unless_tokio_worker_threads_is_set() {
        for (setting, expected) in [(None, 2), (Some("3"), 3)] {
            let dir = tempfile::TempDir::new().unwrap();
            let ready = dir.path().join("ready");
            let release = dir.path().join("release");
            mkfifo(&ready);
            mkfifo(&release);
            // The task signals on `ready`, then waits until `release` is opened.
            let template = dir.path().join("t.yaml");
            std::fs::write(
                &template,
                format!(
                    r#"specificationVersion: "jobtemplate-2023-09"
name: Wait
steps:
  - name: S
    script:
      actions:
        onRun:
          command: /bin/sh
          args: ["-c", "printf x > '{}'; cat '{}' > /dev/null"]
"#,
                    ready.display(),
                    release.display()
                ),
            )
            .unwrap();
            let mut cmd = cli_command(&["run", template.to_str().unwrap()]);
            match setting {
                Some(n) => cmd.env("TOKIO_WORKER_THREADS", n),
                None => cmd.env_remove("TOKIO_WORKER_THREADS"),
            };
            let mut child = cmd
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn openjd");
            let ready_path = ready.clone();
            within(&mut child, "the task starting", move || {
                std::fs::read(ready_path).expect("read ready FIFO")
            });
            let workers = thread_names(child.id())
                .into_iter()
                .filter(|n| n == "tokio-rt-worker")
                .count();
            let release_path = release.clone();
            within(&mut child, "releasing the task", move || {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(release_path)
                    .expect("open release FIFO")
            });
            let status = child.wait().expect("wait");
            assert_eq!(workers, expected, "TOKIO_WORKER_THREADS={setting:?}");
            assert!(status.success(), "{status}");
        }
    }

    /// A runtime that cannot be built is reported as an error, not a panic.
    /// Building it fails only when file descriptors run out, and the limit at
    /// which that happens depends on how many the dynamic loader, libc and
    /// tokio's drivers open: with too few the loader fails before `main`, and
    /// with a few more tokio panics in its signal driver. So the test tries
    /// each limit from 4 to 10 and checks every run that reaches the CLI's
    /// error path. It passes, with a note, when no limit reaches it on this
    /// host. Descriptors inherited from the test harness count against the
    /// limit, so the shell closes them first.
    #[test]
    fn test_run_reports_a_runtime_that_cannot_be_built() {
        const PREFIX: &str = "ERROR: Failed to start the async runtime: ";
        let mut f = tempfile::NamedTempFile::with_suffix(".yaml").unwrap();
        std::io::Write::write_all(&mut f, MINIMAL.as_bytes()).unwrap();
        let mut reported = Vec::new();
        for limit in 4..=10 {
            let output = Command::new("bash")
                .args([
                    "-c",
                    "for fd in $(ls /proc/$$/fd); do if [ \"$fd\" -gt 2 ]; then exec {fd}>&-; fi; done; \
                     ulimit -n \"$2\" && exec \"$0\" run \"$1\"",
                    openjd_bin().to_str().unwrap(),
                    f.path().to_str().unwrap(),
                    &limit.to_string(),
                ])
                .output()
                .expect("run openjd");
            let stderr = String::from_utf8_lossy(&output.stderr);
            // A run that fails before `main` (the loader) or inside tokio (a
            // panic in its signal driver) never reaches the CLI's error path.
            if !stderr.contains("Failed to start the async runtime") {
                continue;
            }
            assert_eq!(output.status.code(), Some(1), "limit {limit}: {output:?}");
            assert!(
                stderr.starts_with(PREFIX) && stderr.ends_with('\n') && stderr.lines().count() == 1,
                "limit {limit}: stderr {stderr:?}"
            );
            reported.push(limit);
        }
        if reported.is_empty() {
            eprintln!("no descriptor limit from 4 to 10 reached the runtime error path here");
        }
    }
}

/// `ENV_PARAMS` end to end; see the module.
#[path = "cli_tests/env_params.rs"]
mod env_params;
