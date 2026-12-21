// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` (RFC 0010) end to end through the
//! `openjd` binary: `run`, `check --environment`, `summary`, and context
//! help.
//!
//! The fixtures in `templates/env_params/` are copies of the RFC's samples
//! (`conda-env-params.yaml`, `docker-env-params.yaml`,
//! `video-sfm-composite.yaml` in openjd-specifications) whose application
//! commands are replaced with Python stubs that print the values they
//! receive, plus small fixtures for exiting and re-entering Environments
//! between Steps and for submission errors.

use super::*;

fn fixture(name: &str) -> String {
    templates_dir()
        .join("env_params")
        .join(name)
        .to_str()
        .unwrap()
        .to_string()
}

/// Assert that `needles` occur in `haystack` in this order, each after the
/// end of the previous one.
fn assert_in_order(haystack: &str, needles: &[&str]) {
    let mut rest = haystack;
    for needle in needles {
        match rest.find(needle) {
            Some(at) => rest = &rest[at + needle.len()..],
            None => panic!("expected {needle:?} (in order {needles:?}) in:\n{haystack}"),
        }
    }
}

fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

/// Run `test` on every `(name, case)` row, and fail naming every row that
/// failed, with its panic message.
fn table<T>(rows: &[(&str, T)], test: impl Fn(&T)) {
    let failed: Vec<String> = rows
        .iter()
        .filter_map(|(name, case)| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(case)))
                .err()
                .map(|p| {
                    let msg = p
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default();
                    format!("case '{name}' failed: {msg}")
                })
        })
        .collect();
    assert!(
        failed.is_empty(),
        "{} of {} cases failed:\n{}",
        failed.len(),
        rows.len(),
        failed.join("\n")
    );
}

/// The start of a Job Template with ENV_PARAMS and EXPR named `J`, followed
/// by `rest`.
fn jt(rest: &str) -> String {
    format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR]\nname: J\n{rest}"
    )
}

/// The start of an Environment Template with ENV_PARAMS and EXPR, followed
/// by `rest`.
fn et(rest: &str) -> String {
    format!("specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR]\n{rest}")
}

/// Run `openjd` with `args`, assert that it exits with 0, and return its
/// stdout and stderr.
fn run_ok(args: &[&str]) -> (String, String) {
    let (code, stdout, stderr) = run_cli(args);
    assert_eq!(code, 0, "{args:?}\nstdout:\n{stdout}\nstderr:\n{stderr}");
    (stdout, stderr)
}

/// Run `openjd` with `args`, assert that it fails, and return its stdout
/// and stderr.
fn run_fails(args: &[&str]) -> (String, String) {
    let (code, stdout, stderr) = run_cli(args);
    assert_ne!(code, 0, "{args:?}\nstdout:\n{stdout}\nstderr:\n{stderr}");
    (stdout, stderr)
}

/// Run `openjd` with `args`, assert that it exits with 0, and return its
/// stdout parsed as JSON.
fn run_json(args: &[&str]) -> serde_json::Value {
    let (stdout, _stderr) = run_ok(args);
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"))
}

fn assert_contains(haystack: &str, needle: &str) {
    assert!(
        haystack.contains(needle),
        "expected:\n{needle}\nin:\n{haystack}"
    );
}

fn assert_lacks(haystack: &str, needle: &str) {
    assert!(
        !haystack.contains(needle),
        "did not expect:\n{needle}\nin:\n{haystack}"
    );
}

/// Assert that one Session ran the whole run.
fn assert_one_session(stdout: &str) {
    assert_eq!(count(stdout, "\tSession start"), 1, "{stdout}");
}

/// A Job Template action that prints `what` with Python (YAML flow form).
fn py_print(what: &str) -> String {
    format!("{{command: python, args: [\"-c\", \"print('{what}')\"]}}")
}

/// `--path-mapping-rules` JSON with one rule.
fn path_mapping_rules(source_format: &str, source: &str, destination: &str) -> String {
    serde_json::json!({
        "version": "pathmapping-1.0",
        "path_mapping_rules": [{
            "source_path_format": source_format,
            "source_path": source,
            "destination_path": destination,
        }]
    })
    .to_string()
}

/// Run the video sample with few Composite Tasks, so the runs stay short,
/// assert that it succeeds, and return its stdout and stderr.
fn run_video(extra: &[&str]) -> (String, String) {
    let video = fixture("video-sfm-composite.yaml");
    let mut args = vec!["run", video.as_str(), "-p", "FrameCount=20"];
    args.extend_from_slice(extra);
    run_ok(&args)
}

const LICENSES_MISSING: &str = "JobTemplate -> steps[0] -> dependencies[0] -> environment:\n\t\
    names Environment 'Licenses', which is not a jobEnvironments entry of the Job Template, and \
    none of the attached Environment Templates ({conda}) defines it. The entry is required; set \
    'required: false' if the Step can run without the Environment (Template Schemas §3.2.1 item \
    2).";

const BOGUS_KEY: &str = "JobTemplate -> steps[0] -> dependencies[1] -> parameters -> Bogus:\n\t\
    Step 'Render' supplies parameter 'Bogus' to Environment 'Conda' ({conda}), which declares no \
    such parameter. Declared: Packages, Channels.";

fn expected_submission_errors(conda: &str, errors: &[&str]) -> String {
    let n = errors.len();
    let body: Vec<String> = errors.iter().map(|e| e.replace("{conda}", conda)).collect();
    format!(
        "Model validation error: {n} validation error{} for Submission\n{}",
        if n == 1 { "" } else { "s" },
        body.join("\n")
    )
}

/// Write `contents` to `name` in `dir` and return the path.
fn write_file(dir: &tempfile::TempDir, name: &str, contents: &str) -> String {
    let path = dir.path().join(name);
    std::fs::write(&path, contents).unwrap();
    path.to_str().unwrap().to_string()
}

/// A Job Template whose Job Environment `Own` wraps, with one Step that
/// has `dependencies` (YAML, indented for the Step).
fn wrapping_job(dir: &tempfile::TempDir, dependencies: &str) -> String {
    write_file(
        dir,
        "wrap-job.yaml",
        &format!(
            "specificationVersion: jobtemplate-2023-09\n\
             extensions: [ENV_PARAMS, EXPR, WRAP_ACTIONS]\nname: J\njobEnvironments:\n\
             - name: Own\n  script:\n    actions:\n      onWrapEnvEnter: {{command: x}}\n      \
             onWrapTaskRun: {{command: x}}\n      onWrapEnvExit: {{command: x}}\n\
             steps:\n- name: S\n{dependencies}  script: {{actions: {{onRun: {{command: x}}}}}}\n"
        ),
    )
}

/// A Job Template whose Environments use `enableIf` in every form: `Off`
/// (BY_DEFAULT, scalar false), `Unasked` (ON_REQUEST, scalar false, never
/// requested), `Later` (an expression, decided at job creation), and a
/// Step Environment `Scratch` with the scalar false.
const ENABLE_IF_JOB: &str = "specificationVersion: jobtemplate-2023-09\n\
     extensions: [ENV_PARAMS, EXPR]\nname: J\n\
     parameterDefinitions: [{name: Use, type: STRING, default: 'no'}]\n\
     jobEnvironments:\n\
     - {name: Off, enableIf: false, script: {actions: {onEnter: {command: echo, args: [ENTER, Off]}}}}\n\
     - {name: Unasked, activation: ON_REQUEST, enableIf: false, variables: {V: x}}\n\
     - {name: Later, enableIf: \"Param.Use == 'yes'\", script: {actions: {onEnter: {command: echo, args: [ENTER, Later]}}}}\n\
     steps:\n- name: S\n  stepEnvironments:\n  \
     - {name: Scratch, enableIf: false, script: {actions: {onEnter: {command: echo, args: [ENTER, Scratch]}}}}\n  \
     script: {actions: {onRun: {command: echo, args: [TASK]}}}\n\
     - name: T\n  script: {actions: {onRun: {command: echo, args: [TASK]}}}\n";

/// A Job Template with ENV_PARAMS whose one Step enters its one Job
/// Environment.
fn plain_job(dir: &tempfile::TempDir) -> String {
    write_file(
        dir,
        "plain.yaml",
        &jt("jobEnvironments:\n- {name: E, variables: {V: x}}\n\
         steps:\n- name: S\n  script: {actions: {onRun: {command: x}}}\n"),
    )
}

/// The `ENTER ...`, `EXIT ...`, `TASK ...`, and `Running step ...` lines of
/// a run's output, from the marker on, in order.
fn lifecycle_markers(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter_map(|line| {
            ["ENTER ", "EXIT ", "TASK ", "Running step "]
                .iter()
                .find_map(|m| line.find(m).map(|at| &line[at..]))
        })
        .collect()
}

/// A Job Template with Job Environments `First`, `Seats` (INT `Count`,
/// default 1), and `Third`, each of whose actions print a marker, and Steps
/// A (`Count: 2`) and B (the default). `seats_on_enter` is the Python body of
/// Seats' `onEnter`, with `sys.argv[1]` its Count.
fn three_environment_job(dir: &tempfile::TempDir, seats_on_enter: &str) -> String {
    write_file(
        dir,
        "job.yaml",
        &jt(&format!("jobEnvironments:\n\
             - name: First\n  script: {{actions: {{onEnter: {fe}, onExit: {fx}}}}}\n\
             - name: Seats\n  envParameterDefinitions: [{{name: Count, type: INT, default: 1}}]\n  \
             script: {{actions: {{onEnter: {{command: python, args: [\"-c\", \"import sys; \
             {seats_on_enter}\", \"{{{{Env.Param.Count}}}}\"]}}, \
             onExit: {{command: python, args: [\"-c\", \"import sys; print('EXIT Seats ' + \
             sys.argv[1])\", \"{{{{Env.Param.Count}}}}\"]}}}}}}\n\
             - name: Third\n  script: {{actions: {{onEnter: {te}, onExit: {tx}}}}}\n\
             steps:\n\
             - name: A\n  dependencies: [{{environment: Seats, parameters: {{Count: 2}}}}]\n  \
             script: {{actions: {{onRun: {ta}}}}}\n\
             - name: B\n  dependencies: [{{dependsOn: A}}]\n  script: {{actions: {{onRun: {tb}}}}}\n",
            fe = py_print("ENTER First"),
            fx = py_print("EXIT First"),
            te = py_print("ENTER Third"),
            tx = py_print("EXIT Third"),
            ta = py_print("TASK A"),
            tb = py_print("TASK B"),
        )),
    )
}

/// An Environment with parameter values is entered with its own symbol table as
/// well: its actions read `Job.Name`, a Job Parameter and an attached
/// Environment's own `Param.*` next to its `Env.Param.*`. Each row is a
/// Job Environment or an attached Environment Template.
#[test]
fn an_environment_with_values_keeps_the_rest_of_its_symbol_table() {
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "job.yaml",
        &jt(&format!(
            "parameterDefinitions: [{{name: Seats, type: INT, default: 4}}]\n\
             jobEnvironments:\n\
             - name: Own\n  envParameterDefinitions: [{{name: Count, type: INT, default: 2}}]\n  \
             script: {{actions: {{onEnter: {{command: python, args: [\"-c\", \
             \"import sys; print('OWN ' + ' '.join(sys.argv[1:]))\", \"{{{{Job.Name}}}}\", \
             \"{{{{Param.Seats}}}}\", \"{{{{Env.Param.Count}}}}\"]}}}}}}\n\
             steps:\n- name: S\n  script: {{actions: {{onRun: {ta}}}}}\n",
            ta = py_print("TASK S"),
        )),
    );
    let attached = write_file(
        &dir,
        "attached.yaml",
        &et(
            "parameterDefinitions: [{name: Queue, type: STRING, default: q1}]\n\
             environment:\n  name: Att\n  \
             envParameterDefinitions: [{name: Mode, type: STRING, default: m}]\n  \
             script: {actions: {onEnter: {command: python, args: [\"-c\", \
             \"import sys; print('ATT ' + ' '.join(sys.argv[1:]))\", \"{{Param.Queue}}\", \
             \"{{Env.Param.Mode}}\"]}}}\n",
        ),
    );
    let (stdout, _) = run_ok(&["run", &job, "--environment", &attached]);
    for expected in ["ATT q1 m", "OWN J 4 2", "TASK S"] {
        assert_contains(&stdout, expected);
    }
}

// ── openjd run with the RFC samples ──────────────────────────────────

#[test]
fn each_step_enters_conda_with_its_own_values() {
    let conda = fixture("conda-env-params.yaml");
    let (stdout, stderr) = run_video(&["--environment", &conda]);
    // One Session runs every Step. Consecutive Steps all differ
    // (DecodeFrames and EncodeVideo are equal but not adjacent), so the
    // Session exits Conda after each Step and enters it again with the next
    // Step's values.
    assert_one_session(&stdout);
    assert_eq!(count(&stdout, "Entering Environment: Conda"), 4, "{stdout}");
    assert_eq!(count(&stdout, "Exiting Environment: Conda"), 4, "{stdout}");
    assert_in_order(
        &stdout,
        &[
            "\tSession start",
            "Entering Environment: Conda",
            "\tPackages(STRING) = ffmpeg=7",
            "Conda onEnter: Packages='ffmpeg=7' Channels='conda-forge'",
            "Running step 'DecodeFrames'",
            "DecodeFrames task: conda='ffmpeg=7' docker=None",
            "Exiting Environment: Conda",
            "Conda onExit: Packages='ffmpeg=7'",
            "Entering Environment: Conda",
            "Conda onEnter: Packages='colmap=3.11' Channels='conda-forge'",
            "Running step 'SolveSfM'",
            "SolveSfM task: conda='colmap=3.11' docker=None",
            "Conda onExit: Packages='colmap=3.11'",
            "\tChannels(STRING) = studio-internal conda-forge",
            "\tPackages(STRING) = maya=2025 mtoa",
            "Conda onEnter: Packages='maya=2025 mtoa' Channels='studio-internal conda-forge'",
            "Composite task: frames 1-10",
            "Composite task: conda='maya=2025 mtoa' docker=None",
            "Composite task: frames 11-20",
            "Composite task: conda='maya=2025 mtoa' docker=None",
            "Conda onExit: Packages='maya=2025 mtoa'",
            "Conda onEnter: Packages='ffmpeg=7' Channels='conda-forge'",
            "EncodeVideo task: conda='ffmpeg=7' docker=None",
            "Conda onExit: Packages='ffmpeg=7'",
            "All actions completed successfully!",
        ],
    );
    // Job creation reports no warnings; `openjd check` with the same
    // Environment Templates shows them.
    assert_eq!(stderr, "");
}

#[test]
fn docker_wraps_each_step_with_its_own_image_and_mapped_mounts() {
    let docker = fixture("docker-env-params.yaml");
    // The CLI resolves the Job Template's directory with `canonicalize`
    // (and strips Windows' `\\?\` prefix), so the expected paths do too.
    let source = std::fs::canonicalize(templates_dir().join("env_params")).unwrap();
    let source = std::path::PathBuf::from(
        source
            .to_str()
            .unwrap()
            .strip_prefix(r"\\?\")
            .unwrap_or(source.to_str().unwrap()),
    );
    let (source_format, destination) = if cfg!(windows) {
        ("WINDOWS", r"C:\mapped")
    } else {
        ("POSIX", "/mapped")
    };
    let rules = path_mapping_rules(source_format, source.to_str().unwrap(), destination);
    let (stdout, stderr) = run_video(&["--environment", &docker, "--path-mapping-rules", &rules]);
    assert_one_session(&stdout);

    let mapped = |rel: &[&str]| {
        let mut p = std::path::PathBuf::from(destination);
        p.extend(rel);
        p.to_str().unwrap().to_string()
    };
    let raw = |rel: &[&str]| {
        let mut p = source.clone();
        p.extend(rel);
        p.to_str().unwrap().to_string()
    };
    let list = |paths: [String; 4]| {
        let quoted: Vec<String> = paths
            .iter()
            .map(|p| format!("{p:?}").replace('"', "'"))
            .collect();
        format!("[{}]", quoted.join(", "))
    };
    let mapped_mounts = list([
        mapped(&["input", "plate.mp4"]),
        mapped(&["input", "objects.ma"]),
        mapped(&["work"]),
        mapped(&["output", "composite.mp4"]),
    ]);
    let raw_mounts = list([
        raw(&["input", "plate.mp4"]),
        raw(&["input", "objects.ma"]),
        raw(&["work"]),
        raw(&["output", "composite.mp4"]),
    ]);
    assert_in_order(
        &stdout,
        &[
            "Docker onEnter: Image='docker.io/linuxserver/ffmpeg:latest' Gpus=''",
            // Env.Param.Mounts is path-mapped; Env.RawParam.Mounts is not.
            &format!("Docker onEnter: Mounts={mapped_mounts}"),
            &format!("Docker onEnter: RawMounts={raw_mounts}"),
            "Docker wrap in docker.io/linuxserver/ffmpeg:latest: python",
            "DecodeFrames task: conda=None docker='docker.io/linuxserver/ffmpeg:latest'",
            "Docker onExit: stopping docker.io/linuxserver/ffmpeg:latest",
            "Docker onEnter: Image='docker.io/colmap/colmap:latest' Gpus='all'",
            "SolveSfM task: conda=None docker='docker.io/colmap/colmap:latest'",
            "Docker onExit: stopping docker.io/colmap/colmap:latest",
            "Docker onEnter: Image='registry.example.com/studio/maya:2025' Gpus=''",
            "Composite task: conda=None docker='registry.example.com/studio/maya:2025'",
            "Docker onExit: stopping registry.example.com/studio/maya:2025",
            "Docker onEnter: Image='docker.io/linuxserver/ffmpeg:latest' Gpus=''",
            "EncodeVideo task: conda=None docker='docker.io/linuxserver/ffmpeg:latest'",
            "Docker onExit: stopping docker.io/linuxserver/ffmpeg:latest",
            "All actions completed successfully!",
        ],
    );
    // Job creation reports no warnings; `openjd check` with the same
    // Environment Templates shows them.
    assert_eq!(stderr, "");
}

#[test]
fn with_both_environments_attached_a_step_enters_the_first_attached() {
    // The Conda and Docker samples share `exclusiveGroup: SoftwareProvider`,
    // so a Step's Sessions enter only the first one attached that is
    // enabled for the Step; the other is superseded (Template Schemas §4
    // item 7, §7.4.1 step 6). Every Step supplies Conda packages, so Conda's
    // own enableIf is true for each. One Step is enough to show the order:
    // `each_step_enters_conda_with_its_own_values` shows every Step's.
    let conda = fixture("conda-env-params.yaml");
    let docker = fixture("docker-env-params.yaml");
    for (first, second, entered, superseded, lines) in [
        (
            &conda,
            &docker,
            "Conda",
            "Docker",
            vec![
                "Entering Environment: Conda",
                "\tPackages(STRING) = colmap=3.11",
                "Conda onEnter: Packages='colmap=3.11' Channels='conda-forge'",
                "SolveSfM task: conda='colmap=3.11' docker=None",
                "Conda onExit: Packages='colmap=3.11'",
                "All actions completed successfully!",
            ],
        ),
        (
            &docker,
            &conda,
            "Docker",
            "Conda",
            vec![
                "Entering Environment: Docker",
                "\tGpus(STRING) = all",
                "\tImage(STRING) = docker.io/colmap/colmap:latest",
                "Docker onEnter: Image='docker.io/colmap/colmap:latest' Gpus='all'",
                "SolveSfM task: conda=None docker='docker.io/colmap/colmap:latest'",
                "Docker onExit: stopping docker.io/colmap/colmap:latest",
                "All actions completed successfully!",
            ],
        ),
    ] {
        let (stdout, stderr) = run_video(&[
            "--environment",
            first,
            "--environment",
            second,
            "--step",
            "SolveSfM",
        ]);
        assert_eq!(
            count(&stdout, &format!("Entering Environment: {entered}")),
            1,
            "{stdout}"
        );
        assert_in_order(&stdout, &lines);
        assert_lacks(&stdout, &format!("Entering Environment: {superseded}"));
        assert_lacks(&stdout, &format!("{superseded} onEnter"));
        assert_lacks(&stdout, &format!("{superseded} onExit"));
        assert!(stderr.is_empty(), "{stderr}");
    }
}

#[test]
fn optional_entries_are_satisfied_without_any_environment() {
    let (stdout, stderr) = run_video(&[]);
    // No Environment declares parameters, so every Step has equal (no)
    // values and the Job runs in one Session, as a Job without ENV_PARAMS does.
    assert_one_session(&stdout);
    assert_lacks(&stdout, "Entering Environment");
    assert_lacks(&stdout, "Starting a new Session");
    assert_in_order(
        &stdout,
        &[
            "DecodeFrames task: conda=None docker=None",
            "SolveSfM task: conda=None docker=None",
            "Composite task: frames 1-10",
            "EncodeVideo task: conda=None docker=None",
            "All actions completed successfully!",
        ],
    );
    // Job creation reports no warnings; `openjd check` with the same
    // Environment Templates shows them.
    assert_eq!(stderr, "");
}

#[test]
fn a_job_template_without_env_params_takes_the_defaults() {
    // Backward compatibility (RFC 0010): the Job Template does not list
    // ENV_PARAMS, and the Conda Environment's defaults read its own Job
    // Parameters.
    let conda = fixture("conda-env-params.yaml");
    let job = templates_dir().join("wrap_simple_job.yaml");
    let (stdout, stderr) = run_ok(&[
        "run",
        job.to_str().unwrap(),
        "--environment",
        &conda,
        "-p",
        "CondaPackages=numpy scipy",
    ]);
    assert_one_session(&stdout);
    assert_in_order(
        &stdout,
        &[
            "\tEnvironment parameter values:",
            "\tChannels(STRING) = conda-forge",
            "\tPackages(STRING) = numpy scipy",
            "Conda onEnter: Packages='numpy scipy' Channels='conda-forge'",
            "TaskBody Ran",
            "Conda onExit: Packages='numpy scipy'",
        ],
    );
    assert!(stderr.is_empty(), "{stderr}");
}

#[test]
fn an_attached_environment_named_like_a_job_environment_keeps_its_own_values() {
    // §3.2.1 item 4: the entries name the Job Environment, and the
    // attachment of the same name is entered with its default. Values are
    // picked by (document, name).
    let seats = fixture("seats-env.yaml");
    let (stdout, stderr) = run_ok(&[
        "run",
        &fixture("grouping.yaml"),
        "--environment",
        &seats,
        "--step",
        "A",
    ]);
    assert_in_order(
        &stdout,
        &[
            "Entering Environment: Seats",
            "\tCount(INT) = 99",
            "Attached Seats onEnter Count=99",
            "Entering Environment: Seats",
            "\tCount(INT) = 2",
            "Seats onEnter Count=2",
            "Step A ran",
        ],
    );
    // Job creation reports no warnings; `openjd check` with the same
    // Environment Templates shows them.
    assert_eq!(stderr, "");
}

/// `openjd run` maps `Env.Param.<name>` with the Session's rules and leaves
/// `Env.RawParam.<name>` as given (§4.5 item 3). A value
/// written as a single `{{ }}` expression is the string as written, so the
/// rule for `/src` maps it; a relative value and a Windows drive path match
/// no POSIX rule and pass through unchanged in both.
#[cfg(not(windows))]
#[test]
fn run_maps_env_param_and_leaves_env_raw_param_as_given() {
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "paths.yaml",
        r#"specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: J
parameterDefinitions: [{name: Dir, type: PATH}]
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: D, type: PATH}
  - {name: Rel, type: PATH, default: rel/dir}
  - {name: Win, type: PATH, default: 'C:\x'}
  - {name: L, type: "LIST[PATH]"}
  script:
    actions:
      onEnter:
        command: python
        args:
        - -c
        - "print(r'D={{Env.Param.D}} RawD={{Env.RawParam.D}} Rel={{Env.Param.Rel}} RawRel={{Env.RawParam.Rel}} Win={{Env.Param.Win}}'); print('L=', {{repr_py(Env.Param.L)}}, 'RawL=', {{repr_py(Env.RawParam.L)}})"
steps:
- name: S
  dependencies:
  - environment: E
    parameters: {D: "{{RawParam.Dir}}", L: "{{ [RawParam.Dir, 'rel/l'] }}"}
  script: {actions: {onRun: {command: python, args: ["-c", "print('task')"]}}}
"#,
    );
    let rules = path_mapping_rules("POSIX", "/src", "/dst");
    let (stdout, _) = run_ok(&[
        "run",
        &job,
        "-p",
        "Dir=/src/proj",
        "--path-mapping-rules",
        &rules,
    ]);
    assert_in_order(
        &stdout,
        &[
            r"D=/dst/proj RawD=/src/proj Rel=rel/dir RawRel=rel/dir Win=C:\x",
            "L= ['/dst/proj', 'rel/l'] RawL= ['/src/proj', 'rel/l']",
            "task",
            "All actions completed successfully!",
        ],
    );
}

// ── openjd run: exiting and entering Environments again between Steps (§3.2.2 equality) ───

#[test]
fn a_step_with_other_values_reenters_the_environment_in_the_same_session() {
    let (stdout, _) = run_ok(&["run", &fixture("grouping.yaml")]);
    assert_one_session(&stdout);
    assert_eq!(count(&stdout, "\tRunning job 'Grouping'"), 1, "{stdout}");
    assert_eq!(count(&stdout, "Seats onEnter"), 2, "{stdout}");
    assert_eq!(count(&stdout, "Seats onExit"), 2, "{stdout}");
    // The Session runs every Step once.
    for step in ["A", "B", "C", "D"] {
        assert_eq!(count(&stdout, &format!("Step {step} ran")), 1, "{stdout}");
    }
    assert_in_order(
        &stdout,
        &[
            "\tSession start",
            "\tCount(INT) = 2",
            "Seats onEnter Count=2",
            "Step A ran",
            // INT 2 written as 2 and as "2" are equal (§3.2.2).
            "Step B ran",
            // C takes the default, so the Session exits Seats and enters
            // it again with C's value before C runs (How Jobs Are Run,
            // Environment Parameters).
            "Exiting Environment: Seats",
            "Seats onExit Count=2",
            "Entering Environment: Seats",
            "\tCount(INT) = 1",
            "Seats onEnter Count=1",
            "Running step 'C'",
            "Step C ran",
            "Step D ran",
            "Seats onExit Count=1",
            "All actions completed successfully!",
        ],
    );
    assert_lacks(&stdout, "Starting a new Session");
}

#[test]
fn a_step_that_does_not_request_an_environment_runs_after_it_is_exited() {
    // `activation: ON_REQUEST` (Template Schemas §4 item 4): only the
    // requesting Steps' Tasks run with the Environment entered or its
    // variables set (How Jobs Are Run, Environment Parameters). The Session exits it before
    // C and keeps Always, which every Step enters, entered throughout.
    let (stdout, _) = run_ok(&["run", &fixture("activation_grouping.yaml")]);
    assert_one_session(&stdout);
    assert_eq!(count(&stdout, "Always onEnter"), 1, "{stdout}");
    assert_eq!(count(&stdout, "OnRequest onEnter"), 1, "{stdout}");
    assert_eq!(count(&stdout, "Exiting Environment: Always"), 1, "{stdout}");
    assert_in_order(
        &stdout,
        &[
            "\tSession start",
            "Always onEnter",
            "OnRequest onEnter",
            "Step A ran ON_REQUEST=set",
            "Step B ran",
            "Exiting Environment: OnRequest",
            "OnRequest onExit",
            "Running step 'C'",
            "Step C ran ON_REQUEST=unset",
            "Exiting Environment: Always",
            "All actions completed successfully!",
        ],
    );
}

#[test]
fn a_selected_step_with_its_dependencies_reenters_environments_the_same_way() {
    let (stdout, _) = run_ok(&[
        "run",
        &fixture("grouping.yaml"),
        "--step",
        "C",
        "--run-dependencies",
    ]);
    assert_one_session(&stdout);
    assert_in_order(
        &stdout,
        &[
            "Step A ran",
            "Step B ran",
            "Seats onExit Count=2",
            "Seats onEnter Count=1",
            "Step C ran",
        ],
    );
    assert_lacks(&stdout, "Step D ran");
}

#[test]
fn only_the_environments_above_the_first_difference_are_exited() {
    // Job Environments First, Middle, and Last, entered in that order. A
    // requests the ON_REQUEST Middle and B does not, so between them the
    // Session exits Last and Middle (the reverse of entry order) and enters
    // Last again; First, the longest entered prefix B also needs, stays
    // entered. Between B and C only Last's value differs, so only Last is
    // exited and entered again (How Jobs Are Run, Environment Parameters).
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "job.yaml",
        &jt(&format!("jobEnvironments:\n\
             - name: First\n  script: {{actions: {{onEnter: {fe}, onExit: {fx}}}}}\n\
             - name: Middle\n  activation: ON_REQUEST\n  \
             script: {{actions: {{onEnter: {me}, onExit: {mx}}}}}\n\
             - name: Last\n  envParameterDefinitions: [{{name: V, type: INT, default: 1}}]\n  \
             script: {{actions: {{onEnter: {{command: python, args: [\"-c\", \"import sys; \
             print('ENTER Last ' + sys.argv[1])\", \"{{{{Env.Param.V}}}}\"]}}, \
             onExit: {{command: python, args: [\"-c\", \"import sys; print('EXIT Last ' + \
             sys.argv[1])\", \"{{{{Env.Param.V}}}}\"]}}}}}}\n\
             steps:\n\
             - name: A\n  dependencies: [{{environment: Middle}}]\n  \
             script: {{actions: {{onRun: {ta}}}}}\n\
             - name: B\n  dependencies: [{{dependsOn: A}}]\n  script: {{actions: {{onRun: {tb}}}}}\n\
             - name: C\n  dependencies: [{{dependsOn: B}}, {{environment: Last, parameters: \
             {{V: 2}}}}]\n  script: {{actions: {{onRun: {tc}}}}}\n",
            fe = py_print("ENTER First"),
            fx = py_print("EXIT First"),
            me = py_print("ENTER Middle"),
            mx = py_print("EXIT Middle"),
            ta = py_print("TASK A"),
            tb = py_print("TASK B"),
            tc = py_print("TASK C"),
        )),
    );
    let (stdout, _) = run_ok(&["run", &job]);
    assert_one_session(&stdout);
    let markers: Vec<&str> = lifecycle_markers(&stdout)
        .into_iter()
        .filter(|m| !m.starts_with("Running step "))
        .collect();
    assert_eq!(
        markers,
        [
            "ENTER First",
            "ENTER Middle",
            "ENTER Last 1",
            "TASK A",
            "EXIT Last 1",
            "EXIT Middle",
            "ENTER Last 1",
            "TASK B",
            "EXIT Last 1",
            "ENTER Last 2",
            "TASK C",
            "EXIT Last 2",
            "EXIT First",
        ],
        "{stdout}"
    );
}

#[test]
fn an_unchanged_environment_above_a_changed_one_is_exited_and_entered_again() {
    // Seats' value differs between A and B, and Third, entered after it, is
    // unchanged. Exits follow the reverse of entry order (How Jobs Are Run,
    // Environment Parameters), so the Session exits Third to reach Seats, and enters both
    // again in Job order; First, below the difference, stays entered.
    let dir = tempfile::tempdir().unwrap();
    let job = three_environment_job(&dir, "print('ENTER Seats ' + sys.argv[1])");
    let (stdout, _) = run_ok(&["run", &job]);
    assert_one_session(&stdout);
    assert_eq!(
        lifecycle_markers(&stdout),
        [
            "ENTER First",
            "ENTER Seats 2",
            "ENTER Third",
            "Running step 'A'",
            "TASK A",
            "EXIT Third",
            "EXIT Seats 2",
            "ENTER Seats 1",
            "ENTER Third",
            "Running step 'B'",
            "TASK B",
            "EXIT Third",
            "EXIT Seats 1",
            "EXIT First",
        ],
        "{stdout}"
    );
}

#[test]
fn an_environment_is_kept_by_its_identity_not_its_position_in_the_step() {
    // No Environment has parameters, so only identity can tell the entries
    // apart. A enters First, the ON_REQUEST Middle, and Last; B enters First
    // and Last. Last is at position 2 of A's set and 1 of B's, and Middle is
    // at B's position 1, so the Session must exit Last and Middle and enter
    // Last again, and B must run without Middle's variables.
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "job.yaml",
        &jt(&format!(
            "jobEnvironments:\n\
             - name: First\n  script: {{actions: {{onEnter: {fe}, onExit: {fx}}}}}\n\
             - name: Middle\n  activation: ON_REQUEST\n  variables: {{MIDDLE: set}}\n  \
             script: {{actions: {{onEnter: {me}, onExit: {mx}}}}}\n\
             - name: Last\n  script: {{actions: {{onEnter: {le}, onExit: {lx}}}}}\n\
             steps:\n\
             - name: A\n  dependencies: [{{environment: Middle}}]\n  \
             script: {{actions: {{onRun: {ta}}}}}\n\
             - name: B\n  dependencies: [{{dependsOn: A}}]\n  script: {{actions: {{onRun: \
             {{command: python, args: [\"-c\", \"import os; print('TASK B MIDDLE=' + \
             os.environ.get('MIDDLE', 'unset'))\"]}}}}}}\n",
            fe = py_print("ENTER First"),
            fx = py_print("EXIT First"),
            me = py_print("ENTER Middle"),
            mx = py_print("EXIT Middle"),
            le = py_print("ENTER Last"),
            lx = py_print("EXIT Last"),
            ta = py_print("TASK A"),
        )),
    );
    let (stdout, _) = run_ok(&["run", &job]);
    assert_eq!(
        lifecycle_markers(&stdout),
        [
            "ENTER First",
            "ENTER Middle",
            "ENTER Last",
            "Running step 'A'",
            "TASK A",
            "EXIT Last",
            "EXIT Middle",
            "ENTER Last",
            "Running step 'B'",
            "TASK B MIDDLE=unset",
            "EXIT Last",
            "EXIT First",
        ],
        "{stdout}"
    );
}

#[test]
fn an_environment_reentered_under_a_wrapper_exits_through_the_wrap_hooks() {
    // RFC 0008: Wrap wraps the actions of every Environment entered after
    // it. The Session keeps Wrap entered and exits and enters Seats again
    // between B and C, each time through Wrap's onWrapEnvExit and
    // onWrapEnvEnter. The hooks run the wrapped action, so Seats' own
    // onEnter and onExit show the values each entry used.
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "job.yaml",
        r#"specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR, WRAP_ACTIONS]
name: WrapReenter
jobEnvironments:
- name: Wrap
  script:
    actions:
      onEnter: {command: python, args: ["-c", "print('Wrap own onEnter')"]}
      onWrapEnvEnter:
        command: python
        args: ["-c", "import subprocess, sys; print('WrapEnvEnter ' + sys.argv[1], flush=True); sys.exit(subprocess.run(sys.argv[2:]).returncode)", "{{WrappedEnv.Name}}", "{{WrappedAction.Command}}", "{{WrappedAction.Args}}"]
      onWrapTaskRun: {command: python, args: ["-c", "print('WrapTaskRun')"]}
      onWrapEnvExit:
        command: python
        args: ["-c", "import subprocess, sys; print('WrapEnvExit ' + sys.argv[1], flush=True); sys.exit(subprocess.run(sys.argv[2:]).returncode)", "{{WrappedEnv.Name}}", "{{WrappedAction.Command}}", "{{WrappedAction.Args}}"]
      onExit: {command: python, args: ["-c", "print('Wrap own onExit')"]}
- name: Seats
  envParameterDefinitions: [{name: Count, type: INT, default: 1}]
  script:
    actions:
      onEnter: {command: python, args: ["-c", "import sys; print('Seats onEnter Count=' + sys.argv[1])", "{{Env.Param.Count}}"]}
      onExit: {command: python, args: ["-c", "import sys; print('Seats onExit Count=' + sys.argv[1])", "{{Env.Param.Count}}"]}
steps:
- name: B
  dependencies: [{environment: Seats, parameters: {Count: 2}}]
  script: {actions: {onRun: {command: python, args: ["-c", "print('Step B ran')"]}}}
- name: C
  dependencies: [{dependsOn: B}]
  script: {actions: {onRun: {command: python, args: ["-c", "print('Step C ran')"]}}}
"#,
    );
    let (stdout, _) = run_ok(&["run", &job]);
    assert_one_session(&stdout);
    assert_eq!(count(&stdout, "Wrap own onEnter"), 1, "{stdout}");
    assert_eq!(count(&stdout, "WrapEnvEnter Seats"), 2, "{stdout}");
    assert_eq!(count(&stdout, "WrapEnvExit Seats"), 2, "{stdout}");
    assert_in_order(
        &stdout,
        &[
            "Wrap own onEnter",
            "Entering Environment: Seats",
            "\tCount(INT) = 2",
            "WrapEnvEnter Seats",
            "Seats onEnter Count=2",
            "Running step 'B'",
            "WrapTaskRun",
            "Exiting Environment: Seats",
            "WrapEnvExit Seats",
            "Seats onExit Count=2",
            "Entering Environment: Seats",
            "\tCount(INT) = 1",
            "WrapEnvEnter Seats",
            "Seats onEnter Count=1",
            "Running step 'C'",
            "WrapTaskRun",
            "Exiting Environment: Seats",
            "WrapEnvExit Seats",
            "Seats onExit Count=1",
            "Exiting Environment: Wrap",
            "Wrap own onExit",
            "All actions completed successfully!",
        ],
    );
}

#[test]
fn range_expr_values_that_denote_the_same_integers_keep_the_environment_entered() {
    // §3.2.2: two RANGE_EXPR values are equal when they have the same
    // canonical form, so A and B (`1-3`), C (`1,2,3`), and E (` 1-3 `) run
    // with Cache entered once, and D, which takes the default `1-10`, only
    // after the Session exits Cache and enters it again. Each value is its
    // canonical form in the Session, in `run`, and in `summary`.
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "job.yaml",
        &jt("jobEnvironments:\n- name: Cache\n  envParameterDefinitions: [{name: F, type: RANGE_EXPR, \
         default: '1-10'}]\n  script: {actions: {onEnter: {command: echo, args: [ENTER, \
         \"{{ len(Env.Param.F) }}\", \"{{ Env.Param.F }}\"]}}}\n\
         steps:\n\
         - name: A\n  dependencies: [{environment: Cache, parameters: {F: '1-3'}}]\n  \
         script: {actions: {onRun: {command: echo, args: [TASK, A]}}}\n\
         - name: B\n  dependencies: [{environment: Cache, parameters: {F: '1-3'}}]\n  \
         script: {actions: {onRun: {command: echo, args: [TASK, B]}}}\n\
         - name: C\n  dependencies: [{environment: Cache, parameters: {F: '1,2,3'}}]\n  \
         script: {actions: {onRun: {command: echo, args: [TASK, C]}}}\n\
         - name: E\n  dependencies: [{environment: Cache, parameters: {F: ' 1-3 '}}]\n  \
         script: {actions: {onRun: {command: echo, args: [TASK, E]}}}\n\
         - name: D\n  script: {actions: {onRun: {command: echo, args: [TASK, D]}}}\n"),
    );
    let (stdout, _) = run_ok(&["run", &job]);
    assert_one_session(&stdout);
    assert_eq!(count(&stdout, "Entering Environment: Cache"), 2, "{stdout}");
    assert_in_order(
        &stdout,
        &[
            "F(RANGE_EXPR) = 1-3",
            "ENTER 3 1-3",
            "TASK A",
            "TASK B",
            "TASK C",
            "TASK E",
            "Exiting Environment: Cache",
            "F(RANGE_EXPR) = 1-10",
            "ENTER 10 1-10",
            "TASK D",
        ],
    );
    let (stdout, _) = run_ok(&["summary", &job]);
    assert_eq!(count(&stdout, "F (RANGE_EXPR): 1-3\n"), 4, "{stdout}");
    let json = run_json(&["summary", &job, "--output", "json"]);
    let value = |step: usize| json["steps"][step]["environment_parameters"][0]["values"][0].clone();
    for step in 0..4 {
        assert_eq!(
            value(step),
            serde_json::json!({"name": "F", "type": "RANGE_EXPR", "value": "1-3"}),
            "step {step}"
        );
    }
}

#[test]
fn float_values_written_differently_reenter_the_environment() {
    // §3.2.2: a FLOAT keeps the text it was written with, so A's "3.10"
    // and B's "3.1" are not equal although they are the same number, and
    // the Session exits Py and enters it again with B's value. B's Task
    // sees 3.1 through the Environment's variables. C's " 3.1 " is equal
    // to B's "3.1" (white space is not part of the text), so the Session
    // keeps Py entered. Lists compare element by element, and each FLOAT
    // element keeps its text, so D's ["1.5", "2"] is not equal to the
    // earlier ["1.50", "2"], and the Session enters Scale, and Py inside
    // it, again for D.
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "job.yaml",
        r#"specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: J
jobEnvironments:
- name: Scale
  envParameterDefinitions: [{name: L, type: "LIST[FLOAT]"}]
  script:
    actions:
      onEnter: {command: python, args: ["-c", "import sys; print('ENTER Scale ' + sys.argv[1])", "{{Env.Param.L[0]}}"]}
      onExit: {command: python, args: ["-c", "import sys; print('EXIT Scale ' + sys.argv[1])", "{{Env.Param.L[0]}}"]}
- name: Py
  envParameterDefinitions: [{name: V, type: FLOAT}]
  variables: {PY_V: "{{Env.Param.V}}"}
  script:
    actions:
      onEnter: {command: python, args: ["-c", "import sys; print('ENTER Py ' + sys.argv[1])", "{{Env.Param.V}}"]}
      onExit: {command: python, args: ["-c", "import sys; print('EXIT Py ' + sys.argv[1])", "{{Env.Param.V}}"]}
steps:
- name: A
  dependencies: [{environment: Scale, parameters: {L: ["1.50", "2"]}}, {environment: Py, parameters: {V: "3.10"}}]
  script: {actions: {onRun: {command: python, args: ["-c", "import os; print('TASK A ' + os.environ['PY_V'])"]}}}
- name: B
  dependencies: [{dependsOn: A}, {environment: Scale, parameters: {L: ["1.50", "2"]}}, {environment: Py, parameters: {V: "3.1"}}]
  script: {actions: {onRun: {command: python, args: ["-c", "import os; print('TASK B ' + os.environ['PY_V'])"]}}}
- name: C
  dependencies: [{dependsOn: B}, {environment: Scale, parameters: {L: ["1.50", "2"]}}, {environment: Py, parameters: {V: " 3.1 "}}]
  script: {actions: {onRun: {command: python, args: ["-c", "import os; print('TASK C ' + os.environ['PY_V'])"]}}}
- name: D
  dependencies: [{dependsOn: C}, {environment: Scale, parameters: {L: ["1.5", "2"]}}, {environment: Py, parameters: {V: " 3.1 "}}]
  script: {actions: {onRun: {command: python, args: ["-c", "import os; print('TASK D ' + os.environ['PY_V'])"]}}}
"#,
    );
    let (stdout, _) = run_ok(&["run", &job]);
    assert_eq!(
        lifecycle_markers(&stdout),
        [
            "ENTER Scale 1.50",
            "ENTER Py 3.10",
            "Running step 'A'",
            "TASK A 3.10",
            "EXIT Py 3.10",
            "ENTER Py 3.1",
            "Running step 'B'",
            "TASK B 3.1",
            "Running step 'C'",
            "TASK C 3.1",
            "EXIT Py 3.1",
            "EXIT Scale 1.50",
            "ENTER Scale 1.5",
            "ENTER Py 3.1",
            "Running step 'D'",
            "TASK D 3.1",
            "EXIT Py 3.1",
            "EXIT Scale 1.5",
        ],
        "{stdout}"
    );
}

#[test]
fn a_failure_stops_the_run_before_the_next_step_reenters_environments() {
    let (code, stdout, stderr) = run_cli(&["run", &fixture("fail_first_group.yaml")]);
    assert_eq!(code, 1, "stdout:\n{stdout}\nstderr:\n{stderr}");
    assert_one_session(&stdout);
    assert_eq!(count(&stdout, "Seats onEnter"), 1, "{stdout}");
    assert_lacks(&stdout, "Step B ran");
    assert_in_order(
        &stdout,
        &[
            "Seats onEnter Count=2",
            "Step A failing",
            "Process exited with code: 3",
            "Seats onExit Count=2",
            "Session ended with errors.",
        ],
    );
}

#[test]
fn a_failed_reentry_stops_the_run_and_exits_every_environment() {
    // Seats' onEnter fails for B's value. The Session does not enter Third
    // or run B, exits Seats (whose enter was attempted) and First, and the
    // run fails.
    let dir = tempfile::tempdir().unwrap();
    let job = three_environment_job(
        &dir,
        "print('ENTER Seats ' + sys.argv[1]); sys.exit(0 if sys.argv[1] == '2' else 5)",
    );
    let (code, stdout, stderr) = run_cli(&["run", &job]);
    assert_eq!(code, 1, "stdout:\n{stdout}\nstderr:\n{stderr}");
    assert_one_session(&stdout);
    assert_eq!(
        lifecycle_markers(&stdout),
        [
            "ENTER First",
            "ENTER Seats 2",
            "ENTER Third",
            "Running step 'A'",
            "TASK A",
            "EXIT Third",
            "EXIT Seats 2",
            "ENTER Seats 1",
            "EXIT Seats 1",
            "EXIT First",
        ],
        "{stdout}"
    );
    assert_eq!(count(&stdout, "Entering Environment: Third"), 1, "{stdout}");
    assert_contains(&stdout, "Process exited with code: 5");
    assert_contains(&stderr, "ERROR: Environment setup failed: ");
    assert_contains(&stdout, "Session ended with errors.");
}

#[test]
fn a_failed_exit_before_reentry_stops_the_run_and_exits_the_rest() {
    // Attached `Base`, then attached `Seats`, whose onExit fails. Step B
    // asks for other Seats values, so the Session exits Seats after A; that
    // exit fails, so the Session does not enter Seats again or run B, still
    // exits Base, and the run fails.
    let dir = tempfile::tempdir().unwrap();
    let base = write_file(
        &dir,
        "base.yaml",
        &et(&format!(
            "environment:\n  name: Base\n  script: {{actions: {{onEnter: {be}, onExit: {bx}}}}}\n",
            be = py_print("ENTER Base"),
            bx = py_print("EXIT Base"),
        )),
    );
    let seats = write_file(
        &dir,
        "seats.yaml",
        &et("environment:\n  name: Seats\n  activation: ON_REQUEST\n  \
             envParameterDefinitions: [{name: Count, type: INT}]\n  \
             script: {actions: {onEnter: {command: python, args: [\"-c\", \"import sys; \
             print('ENTER Seats ' + sys.argv[1])\", \"{{Env.Param.Count}}\"]}, \
             onExit: {command: python, args: [\"-c\", \"import sys; \
             print('EXIT Seats ' + sys.argv[1]); sys.exit(4)\", \"{{Env.Param.Count}}\"]}}}\n"),
    );
    let job = write_file(
        &dir,
        "job.yaml",
        &jt(&format!(
            "steps:\n\
             - name: A\n  dependencies: [{{environment: Seats, parameters: {{Count: 2}}}}]\n  \
             script: {{actions: {{onRun: {ta}}}}}\n\
             - name: B\n  dependencies: [{{dependsOn: A}}, {{environment: Seats, parameters: \
             {{Count: 3}}}}]\n  script: {{actions: {{onRun: {tb}}}}}\n",
            ta = py_print("TASK A"),
            tb = py_print("TASK B"),
        )),
    );
    let (code, stdout, stderr) =
        run_cli(&["run", &job, "--environment", &base, "--environment", &seats]);
    assert_eq!(code, 1, "stdout:\n{stdout}\nstderr:\n{stderr}");
    assert_one_session(&stdout);
    assert_eq!(
        lifecycle_markers(&stdout),
        [
            "ENTER Base",
            "ENTER Seats 2",
            "Running step 'A'",
            "TASK A",
            "EXIT Seats 2",
            "EXIT Base",
        ],
        "{stdout}"
    );
    assert_contains(&stderr, "ERROR: Environment teardown failed: ");
    assert_contains(&stdout, "Session ended with errors.");
}

#[test]
fn an_error_after_reentering_an_environment_still_prints_the_preserved_directory() {
    // Step B takes Seats' default, so the Session enters Seats again for it,
    // and its explicit Task value is outside its parameter space, which is
    // an error only when B runs.
    let dir = tempfile::tempdir().unwrap();
    let job = dir.path().join("late_error.yaml");
    std::fs::write(
        &job,
        r#"specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: LateError
jobEnvironments:
- name: Seats
  envParameterDefinitions: [{name: Count, type: INT, default: 1}]
  variables: {C: "{{Env.Param.Count}}"}
steps:
- name: A
  dependencies: [{environment: Seats, parameters: {Count: 2}}]
  script: {actions: {onRun: {command: python, args: ["-c", "print('Step A ran')"]}}}
- name: B
  dependencies: [{dependsOn: A}]
  parameterSpace:
    taskParameterDefinitions: [{name: T, type: INT, range: "1-2"}]
  script: {actions: {onRun: {command: python, args: ["-c", "print('Step B ran')"]}}}
"#,
    )
    .unwrap();
    let (code, stdout, stderr) = run_cli(&[
        "run",
        job.to_str().unwrap(),
        "--step",
        "B",
        "--run-dependencies",
        "--task-param",
        "T=9",
        "--preserve",
    ]);
    assert_eq!(code, 1, "stdout:\n{stdout}\nstderr:\n{stderr}");
    assert_one_session(&stdout);
    assert_contains(&stdout, "Step A ran");
    // The error still exits every entered Environment.
    assert_eq!(count(&stdout, "Entering Environment: Seats"), 2, "{stdout}");
    assert_eq!(count(&stdout, "Exiting Environment: Seats"), 2, "{stdout}");
    assert_contains(
        &stderr,
        "ERROR: Task parameter set 0: Parameter 'T' value '9' is not in the parameter space \
             range.",
    );
    // One Session, so one working directory, although the run exits and
    // enters Seats again between Steps.
    let dirs: Vec<&str> = stdout
        .lines()
        .filter_map(|l| l.strip_prefix("Working directory preserved at: "))
        .collect();
    assert_eq!(dirs.len(), 1, "{stdout}");
    for dir in dirs {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// ── openjd run: errors before any Session ────────────────────────────

#[test]
fn an_invalid_environment_file_is_named_in_the_error() {
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("bad.yaml");
    std::fs::write(
        &bad,
        "specificationVersion: environment-2023-09\nenvironment: {name: E}\n",
    )
    .unwrap();
    let conda = fixture("conda-env-params.yaml");
    let job = fixture("grouping.yaml");
    let bad = bad.to_str().unwrap();
    for command in ["check", "run", "summary"] {
        let (_, stderr) =
            run_fails(&[command, &job, "--environment", &conda, "--environment", bad]);
        assert!(
            stderr.contains(&format!(
                "ERROR: Environment Template '{bad}': Model validation error: "
            )),
            "{command}: {stderr}"
        );
        assert!(
            stderr.contains("environment:\n\tmust have at least one of 'script' or 'variables'."),
            "{command}: {stderr}"
        );
    }
    // A file that does not parse is named too.
    let unparsable = dir.path().join("unparsable.yaml");
    std::fs::write(&unparsable, "environment: [\n").unwrap();
    let unparsable = unparsable.to_str().unwrap();
    let (_, stderr) = run_fails(&["check", &job, "--environment", unparsable]);
    assert_contains(
        &stderr,
        &format!(
            "ERROR: Environment Template '{unparsable}': Validation error: The document is not a \
             valid YAML document consisting of key-value pairs. error: line 1 column 14: unclosed \
             bracket '['"
        ),
    );
}

#[test]
fn a_missing_required_environment_fails_the_run_before_its_steps_values() {
    // The Step's entry for Licenses resolves to nothing (Template Schemas
    // §7.4.1 step 3), so its set of Environments is not fixed, and job
    // creation takes no later step for it: the undeclared key of its Conda
    // entry (step 5) is reported once Licenses resolves. `check` reports
    // both (see check_with_environments_reports_every_error_it_is_certain_of).
    let conda = fixture("conda-env-params.yaml");
    let (stdout, stderr) = run_fails(&[
        "run",
        &fixture("requires_licenses.yaml"),
        "--environment",
        &conda,
    ]);
    assert_lacks(&stdout, "Session start");
    let expected = expected_submission_errors(&conda, &[LICENSES_MISSING]);
    // Like every job-creation error, the Submission errors are followed by
    // the Job Template's help text.
    let expected = format!(
        "{expected}\n\nusage: openjd run {} [arguments]\n\nJob: RequiresLicenses\n",
        fixture("requires_licenses.yaml")
    );
    assert_contains(&stderr, &expected);
}

#[test]
fn an_always_environment_disabled_for_a_step_is_rejected() {
    // Template Schemas §4 item 4 and §3.2.2 item 6: an Environment with
    // `activation: ALWAYS` cannot be disabled. `check` rejects a literal
    // `enableIf: false`; an expression that is false for a Step passes
    // `check` and is rejected when `run` and `summary` create the Job.
    let dir = tempfile::tempdir().unwrap();
    let template = |activation: &str, enable_if: &str| {
        jt(&format!(
            "jobEnvironments:\n- name: Lic\n  activation: {activation}\n  \
             envParameterDefinitions: [{{name: Product, type: STRING, default: none}}]\n  \
             enableIf: {enable_if}\n  \
             script: {{actions: {{onEnter: {{command: echo, args: [Lic onEnter]}}}}}}\n\
             steps:\n\
             - name: A\n  dependencies: [{{environment: Lic, parameters: {{Product: arnold}}}}]\n  \
             script: {{actions: {{onRun: {{command: echo, args: [Step A ran]}}}}}}\n\
             - name: B\n  dependencies: [{{step: A}}]\n  \
             script: {{actions: {{onRun: {{command: echo, args: [Step B ran]}}}}}}\n"
        ))
    };
    let literal = write_file(&dir, "literal.yaml", &template("ALWAYS", "false"));
    let (_, stderr) = run_fails(&["check", &literal]);
    assert_eq!(
        stderr,
        "ERROR: Model validation error: 1 validation error for JobTemplate\n\
         jobEnvironments[0] -> enableIf:\n\tEnvironment 'Lic' has activation ALWAYS, so it \
         cannot be disabled, but its enableIf is false for every Step (Template Schemas §4 item \
         4).\n"
    );
    let expr = write_file(
        &dir,
        "expr.yaml",
        &template("ALWAYS", "\"Env.Param.Product != 'none'\""),
    );
    let (stdout, _) = run_ok(&["check", &expr]);
    assert_contains(&stdout, "passes validation checks");
    let rejected = "ERROR: Model validation error: 1 validation error for JobTemplate\n\
                    jobEnvironments[0] -> enableIf:\n\tEnvironment 'Lic' has activation \
                    ALWAYS, so it cannot be disabled, but its enableIf is false for Step 'B' \
                    (Template Schemas §4 item 4).\n";
    // `run` follows the error with its usage text.
    for command in ["run", "summary"] {
        let (_, stderr) = run_fails(&[command, &expr]);
        assert!(stderr.starts_with(rejected), "{command}: {stderr}");
    }
    // BY_DEFAULT leaves B out, so the Job runs, and B's Session does not
    // enter Lic.
    let by_default = write_file(
        &dir,
        "by_default.yaml",
        &template("BY_DEFAULT", "\"Env.Param.Product != 'none'\""),
    );
    let (stdout, _) = run_ok(&["run", &by_default]);
    assert_eq!(count(&stdout, "Lic onEnter"), 1, "{stdout}");
    assert_in_order(
        &stdout,
        &[
            "Lic onEnter",
            "Step A ran",
            "Exiting Environment: Lic",
            "Step B ran",
            "All actions completed successfully!",
        ],
    );
}

#[test]
fn a_disabled_environment_is_held_to_constraint_7_but_its_values_are_not_checked() {
    // Template Schemas §3.2.2: the values of an Environment disabled for a
    // Step are not checked. It still applies to the Step, so the Step must
    // supply its parameters without a default whatever its enableIf (§3.2
    // constraint 7). Lic's Product has no default; S supplies an
    // out-of-range Seats, and Product only in the second template.
    let dir = tempfile::tempdir().unwrap();
    let template = |params: &str| {
        jt(&format!(
            "parameterDefinitions: [{{name: Use, type: STRING, default: 'no'}}]\n\
             jobEnvironments:\n- name: Lic\n  enableIf: \"Param.Use == 'yes'\"\n  \
             envParameterDefinitions:\n  - {{name: Product, type: STRING}}\n  \
             - {{name: Seats, type: INT, minValue: 1, default: 1}}\n  \
             script: {{actions: {{onEnter: {{command: echo, args: [ENTER, Lic]}}}}}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: Lic, parameters: {params}}}]\n  \
             script: {{actions: {{onRun: {{command: echo, args: [TASK]}}}}}}\n"
        ))
    };
    let missing = "steps[0]:\n\tStep 'S' does not supply required parameter 'Product' of \
                   Environment 'Lic'. In an 'environment:' dependency, a Step must supply every \
                   parameter without a default of each Environment that applies to it (every \
                   jobEnvironments entry with activation ALWAYS, each one with activation \
                   BY_DEFAULT that the Step does not decline, and each one with activation \
                   ON_REQUEST that the Step requests; Template Schemas §3.2 constraint 7), \
                   whatever that Environment's own enableIf is.\n";
    // Without Product: rejected by check, though Lic is disabled for S.
    let unsupplied = write_file(&dir, "unsupplied.yaml", &template("{Seats: 0}"));
    let (_, stderr) = run_fails(&["check", &unsupplied]);
    assert_contains(
        &stderr,
        "Model validation error: 1 validation error for JobTemplate\n",
    );
    assert_contains(&stderr, missing);
    // With Product: valid, and Lic, disabled, is not entered and its Seats
    // not checked.
    let job = write_file(&dir, "job.yaml", &template("{Seats: 0, Product: p}"));
    let (stdout, _) = run_ok(&["check", &job]);
    assert_eq!(
        stdout,
        format!("Template at '{job}' passes validation checks.\n")
    );
    let (stdout, _) = run_ok(&["run", &job]);
    assert_contains(&stdout, "TASK");
    assert_lacks(&stdout, "ENTER Lic");
    let (stdout, _) = run_ok(&["summary", &job, "--step", "S"]);
    assert_contains(
        &stdout,
        "Session environments:\n  (none)\nDisabled environments:\n  - Lic (JobTemplate): \
             disabled\n",
    );
    // Enabled, the value check applies too.
    let (_, stderr) = run_fails(&["run", &job, "-p", "Use=yes"]);
    assert_contains(
        &stderr,
        "Model validation error: 1 validation error for JobTemplate\n",
    );
    assert_contains(&stderr, "steps[0] -> dependencies[0] -> parameters -> Seats:\n\tParameter 'Seats': value 0 is less than minimum 1");
}

#[test]
fn run_and_summary_report_a_job_template_without_env_params_with_its_attachments_errors() {
    // A Job Template without ENV_PARAMS: its Step's timeout resolves to 0,
    // and its Job Environment W1 and the attached W2 both wrap. Job creation
    // takes one pass for every Job Template, so with `--environment` both
    // errors are reported, in §7.4.1 order, for Submission; without it, the
    // timeout alone, for JobTemplate.
    let wrap = "script: {actions: {onWrapEnvEnter: {command: x}, onWrapTaskRun: {command: x}, \
                onWrapEnvExit: {command: x}}}";
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "job.yaml",
        &format!(
            "specificationVersion: jobtemplate-2023-09\nextensions: [WRAP_ACTIONS, EXPR, \
             FEATURE_BUNDLE_1]\nname: J\nparameterDefinitions: [{{name: T, type: INT, default: \
             0}}]\njobEnvironments:\n- {{name: W1, {wrap}}}\nsteps:\n- name: S\n  script: \
             {{actions: {{onRun: {{command: x, timeout: '{{{{Param.T}}}}'}}}}}}\n"
        ),
    );
    let w2 = write_file(
        &dir,
        "w2.yaml",
        &format!(
            "specificationVersion: environment-2023-09\nextensions: [WRAP_ACTIONS, EXPR]\n\
             environment: {{name: W2, {wrap}}}\n"
        ),
    );
    for command in ["run", "summary"] {
        let (_, stderr) = run_fails(&[command, &job, "--environment", &w2]);
        assert!(
            stderr.starts_with(&format!(
                "ERROR: Model validation error: 2 validation errors for Submission\n\
                 JobTemplate -> steps[0] -> script -> actions -> onRun -> timeout:\n\ttimeout \
                 must be > 0.\nJobTemplate -> steps[0]:\n\tits Sessions would enter 2 \
                 Environments that define wrap hooks (onWrapEnvEnter, onWrapTaskRun, \
                 onWrapEnvExit): 'W2' ({w2}), 'W1'. A Session may have at most one Environment \
                 defining wrap hooks (RFC 0008).\n"
            )),
            "{command}: {stderr}"
        );
        let (_, stderr) = run_fails(&[command, &job]);
        assert!(
            stderr.starts_with(
                "ERROR: Model validation error: 1 validation error for JobTemplate\n\
                 steps[0] -> script -> actions -> onRun -> timeout:\n\ttimeout must be > 0.\n"
            ),
            "{command}: {stderr}"
        );
    }
}

// ── openjd check --environment ───────────────────────────────────────

#[test]
fn check_with_environments_stops_a_step_as_job_creation_does() {
    let job = fixture("requires_licenses.yaml");
    let conda = fixture("conda-env-params.yaml");
    let licenses = fixture("licenses-env.yaml");

    // Without Environment Templates, check cannot know which Environments
    // the queue attaches, so the template passes.
    let (stdout, _) = run_ok(&["check", &job]);
    assert_contains(&stdout, "passes validation checks");

    // The missing Licenses (§7.4.1 step 3) stops the Step, as at job
    // creation, so its undeclared key is reported only once Licenses is
    // attached.
    let (_, stderr) = run_fails(&["check", &job, "--environment", &conda]);
    let expected = expected_submission_errors(&conda, &[LICENSES_MISSING]);
    assert_contains(&stderr, &format!("{expected}\n"));

    let (_, stderr) = run_fails(&[
        "check",
        &job,
        "--environment",
        &conda,
        "--environment",
        &licenses,
    ]);
    let expected = expected_submission_errors(&conda, &[BOGUS_KEY]);
    assert_contains(&stderr, &expected);
}

/// `check --environment` passes a Job Template whose entries it can
/// resolve, and warns of each optional entry that names an Environment
/// neither the Job Template nor an attachment defines. Each row runs
/// `check` with its arguments; when its `check_passes` is set, it expects
/// stdout to say the template passes (when not, stdout is not checked);
/// and it expects either the number of warnings and one of them, or no
/// output on stderr.
#[test]
fn check_with_environments_and_run_agree_on_a_value_job_env_names_makes_invalid() {
    // The value reads the second name of `Job.EnvNames`, which the attached
    // Environment Templates decide: with one attached it is out of range, and
    // `check --environment` reports what `openjd run` reports; with two, both
    // accept it. Without `--environment`, `check` does not evaluate it.
    let dir = tempfile::tempdir().unwrap();
    let env = |name: &str| {
        write_file(
            &dir,
            &format!("{name}.yaml"),
            &et(&format!(
                "environment:\n  name: {name}\n  activation: ON_REQUEST\n  \
                 envParameterDefinitions: [{{name: V, type: STRING}}]\n  \
                 variables: {{X: '{{{{Env.Param.V}}}}'}}\n"
            )),
        )
    };
    let (e, f) = (env("E"), env("F"));
    let job = write_file(
        &dir,
        "job.yaml",
        &jt(&format!(
            "steps:\n- name: A\n  dependencies: [{{environment: E, parameters: {{V: \
             '{{{{ Job.EnvNames[1] }}}}'}}}}]\n  script: {{actions: {{onRun: {ta}}}}}\n",
            ta = py_print("TASK A"),
        )),
    );
    let error = "Model validation error: 1 validation error for Submission\n\
                 JobTemplate -> steps[0] -> dependencies[0] -> parameters -> V:\n\t\
                 could not be resolved as a value of type STRING: Index 1 out of bounds for list \
                 of length 1";
    for command in ["check", "run"] {
        let (_, stderr) = run_fails(&[command, &job, "--environment", &e]);
        assert_contains(&stderr, error);
    }
    let (stdout, stderr) = run_ok(&["check", &job, "--environment", &e, "--environment", &f]);
    assert_contains(&stdout, "passes validation checks.");
    assert_eq!(stderr, "");
    let (stdout, _) = run_ok(&["run", &job, "--environment", &e, "--environment", &f]);
    assert_contains(&stdout, "TASK A");
    run_ok(&["check", &job]);
}

#[test]
fn check_with_environments_rejects_merged_constraints_no_value_meets() {
    // §1.2.1: the merged definition of a Job Parameter takes the tightest
    // of each constraint, so `check --environment` rejects a merge whose
    // range is empty or whose STRING default is outside the common
    // `allowedValues`, as `openjd run` does. These templates do not list
    // ENV_PARAMS.
    let dir = tempfile::tempdir().unwrap();
    let job = |name: &str, def: &str| {
        write_file(
            &dir,
            name,
            &format!(
                "specificationVersion: jobtemplate-2023-09\nname: J\nparameterDefinitions: \
                 [{def}]\nsteps:\n- name: S\n  script: {{actions: {{onRun: {ta}}}}}\n",
                ta = py_print("TASK"),
            ),
        )
    };
    let env = |name: &str, def: &str| {
        write_file(
            &dir,
            name,
            &format!(
                "specificationVersion: environment-2023-09\nparameterDefinitions: [{def}]\n\
                 environment: {{name: E, variables: {{V: v}}}}\n"
            ),
        )
    };
    let rows = [
        (
            job(
                "range.yaml",
                "{name: Count, type: INT, default: 5, minValue: 0, maxValue: 10}",
            ),
            env(
                "range-env.yaml",
                "{name: Count, type: INT, minValue: 20, maxValue: 30}",
            ),
            "Parameter 'Count': merged INT constraints have no valid range (min 20 > max 10)",
        ),
        (
            job(
                "allowed.yaml",
                "{name: Q, type: STRING, default: ultra, allowedValues: [low, ultra]}",
            ),
            env(
                "allowed-env.yaml",
                "{name: Q, type: STRING, allowedValues: [low, high]}",
            ),
            "Parameter 'Q': default 'ultra' not in merged allowedValues",
        ),
        (
            job(
                "both.yaml",
                "{name: Count, type: INT, default: 5, minValue: 0, maxValue: 10}, \
                 {name: Q, type: STRING, default: ultra, allowedValues: [low, ultra]}",
            ),
            env(
                "both-env.yaml",
                "{name: Count, type: INT, minValue: 20, maxValue: 30}, \
                 {name: Q, type: STRING, allowedValues: [low, high]}",
            ),
            "Parameter 'Count': merged INT constraints have no valid range (min 20 > max 10)\n\
             Parameter 'Q': default 'ultra' not in merged allowedValues",
        ),
    ];
    for (job, env, message) in &rows {
        run_ok(&["check", job]);
        // `check` prints the merge's errors alone, one line each; `run`
        // prints the same lines first, then what it finds checking each
        // default as a value.
        let (_, check) = run_fails(&["check", job, "--environment", env]);
        assert_eq!(check, format!("ERROR: Validation error: {message}\n"));
        let (_, run) = run_fails(&["run", job, "--environment", env]);
        assert!(run.starts_with(&check), "{run}");
        assert!(run.len() > check.len(), "{run}");
    }
}

#[test]
fn an_environment_path_that_is_not_a_valid_label_is_named_by_position() {
    // A path job creation cannot take as a label, or a repeat of an earlier
    // path, names its document by position. So `run` accepts a path in a
    // directory whose name the label check rejects, and the same path twice,
    // for a Job Template with or without ENV_PARAMS; `summary` and `check`
    // accept a path that starts with a space (below); and an error about such
    // a document names it `EnvironmentTemplate[i]`.
    // Windows file names cannot contain '>', so there the directory name
    // holds U+00A0 NO-BREAK SPACE, a separator character, in place of ' -> '.
    let label_rejected_dir = if cfg!(windows) { "x\u{a0}y" } else { "x -> y" };
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(label_rejected_dir)).unwrap();
    let env = |name: &str, var: &str| {
        write_file(
            &dir,
            name,
            &format!(
                "specificationVersion: environment-2023-09\nenvironment:\n  name: E{var}\n  \
                 script: {{actions: {{onEnter: {}}}}}\n",
                py_print(&format!("ENTER E{var}"))
            ),
        )
    };
    let label_rejected = env(&format!("{label_rejected_dir}/a.yaml"), "1");
    let lead = env(" lead.yaml", "2");
    let plain = format!(
        "specificationVersion: jobtemplate-2023-09\nname: J\nsteps:\n- name: S\n  script: \
         {{actions: {{onRun: {}}}}}\n",
        py_print("TASK S")
    );
    let jobs = [
        write_file(&dir, "plain.yaml", &plain),
        write_file(
            &dir,
            "envp.yaml",
            &jt(&plain.replace("specificationVersion: jobtemplate-2023-09\nname: J\n", "")),
        ),
    ];
    for job in &jobs {
        let (stdout, _) = run_ok(&[
            "run",
            job,
            "--environment",
            &label_rejected,
            "--environment",
            &lead,
            "--environment",
            &label_rejected,
        ]);
        assert_eq!(
            lifecycle_markers(&stdout),
            [
                "ENTER E1",
                "ENTER E2",
                "ENTER E1",
                "Running step 'S'",
                "TASK S"
            ],
            "{stdout}"
        );
    }
    // A valid path given twice, and a path spelled as a positional name,
    // are named by position too, so `summary` and `check` accept them.
    // The positional spelling is given relative to the directory the CLI
    // runs in, so the path is exactly `EnvironmentTemplate[1]`.
    let valid = env("valid.yaml", "3");
    env("EnvironmentTemplate[1]", "4");
    for command in ["summary", "check"] {
        run_ok(&[
            command,
            &jobs[1],
            "--environment",
            &valid,
            "--environment",
            &valid,
        ]);
        let output = cli_command(&[
            command,
            &jobs[1],
            "--environment",
            "EnvironmentTemplate[1]",
            "--environment",
            " lead.yaml",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    // An error from job creation names an unlabelled document by position.
    let wrap = |name: &str| {
        write_file(
            &dir,
            &format!("{label_rejected_dir}/{name}.yaml"),
            &format!(
                "specificationVersion: environment-2023-09\nextensions: [WRAP_ACTIONS, EXPR]\n\
                 environment: {{name: {name}, script: {{actions: {{onWrapEnvEnter: {{command: x}}, \
                 onWrapTaskRun: {{command: x}}, onWrapEnvExit: {{command: x}}}}}}}}\n"
            ),
        )
    };
    let (w1, w2) = (wrap("W1"), wrap("W2"));
    let (_, stderr) = run_fails(&["run", &jobs[0], "--environment", &w1, "--environment", &w2]);
    assert_contains(
        &stderr,
        "'W1' (EnvironmentTemplate[0]), 'W2' (EnvironmentTemplate[1])",
    );
}

#[test]
fn check_with_environments_warns_of_each_entry_it_cannot_resolve() {
    let conda = fixture("conda-env-params.yaml");
    let docker = fixture("docker-env-params.yaml");
    let video = fixture("video-sfm-composite.yaml");
    let grouping = fixture("grouping.yaml");
    let docker_warning = format!(
        "WARNING: JobTemplate -> steps[0] -> dependencies[1] -> environment: names \
         Environment 'Docker', which is not a jobEnvironments entry of the Job Template, and \
         none of the attached Environment Templates ({conda}) defines it. The entry has \
         'required: false', so it has no effect (Template Schemas §3.2.1 item 2).\n"
    );
    type Row<'a> = (Vec<&'a str>, bool, Option<(usize, String)>);
    let rows: Vec<(&str, Row)> = vec![
        (
            "the sample with Conda",
            (
                vec!["check", &video, "--environment", &conda],
                true,
                Some((4, docker_warning)),
            ),
        ),
        (
            "the sample with Conda and Docker",
            (
                vec![
                    "check",
                    &video,
                    "--environment",
                    &conda,
                    "--environment",
                    &docker,
                ],
                false,
                None,
            ),
        ),
        // grouping.yaml's entries name its own Job Environment, which
        // template validation checked; attaching an unrelated Environment
        // changes nothing.
        (
            "entries naming a Job Environment are not resolved externally",
            (
                vec!["check", &grouping, "--environment", &conda],
                true,
                None,
            ),
        ),
    ];
    table(&rows, |(args, check_passes, warnings)| {
        let (stdout, stderr) = run_ok(args);
        if *check_passes {
            assert_contains(&stdout, "passes validation checks");
        }
        match warnings {
            Some((n, warning)) => {
                assert_eq!(count(&stderr, "WARNING: "), *n, "{stderr}");
                assert_contains(&stderr, warning);
            }
            None => assert!(stderr.is_empty(), "{stderr}"),
        }
    });
}

/// `check --environment` rejects an attachment it cannot use, with its
/// message.
///
/// - `check_with_environments_reports_a_job_parameter_conflict`: the Job
///   Parameter merge (Template Schemas §1.2.1) needs no values, so check
///   reports a conflict that `openjd run` would.
/// - `check_rejects_environment_with_an_environment_template`: the checked
///   template is an Environment Template.
#[test]
fn check_with_environments_rejects_an_attachment_it_cannot_use() {
    let dir = tempfile::tempdir().unwrap();
    let conflict = write_file(
        &dir,
        "conflict.yaml",
        "specificationVersion: environment-2023-09\n\
         parameterDefinitions: [{name: J, type: INT}]\n\
         environment: {name: Z, variables: {A: a}}\n",
    );
    let basic = templates_dir().join("basic.yaml");
    let conda = fixture("conda-env-params.yaml");
    // The conflict names the attachment by its label, the path as given.
    let conflict_message = format!(
        "ERROR: Compatibility error: Parameter 'J' has conflicting types: 'INT' in {conflict} and \
         'STRING' in JobTemplate"
    );
    for (name, template, env, expected) in [
        (
            "check_with_environments_reports_a_job_parameter_conflict",
            basic.to_str().unwrap(),
            conflict.as_str(),
            conflict_message.as_str(),
        ),
        (
            "check_rejects_environment_with_an_environment_template",
            conda.as_str(),
            conda.as_str(),
            "--environment applies only when checking a Job Template; this is an Environment \
             Template.",
        ),
    ] {
        let (_, stderr) = run_fails(&["check", template, "--environment", env]);
        assert!(
            stderr.contains(expected),
            "{name}: expected:\n{expected}\nin:\n{stderr}"
        );
    }
}

#[test]
fn check_with_environments_applies_the_single_layer_rule_to_attached_environments() {
    // The Docker sample wraps and is ON_REQUEST: a Step that requests
    // it, in a Job Template whose own Job Environment wraps, would enter
    // two wrapping Environments (RFC 0008).
    let docker = fixture("docker-env-params.yaml");
    let dir = tempfile::tempdir().unwrap();
    let unrequested = wrapping_job(&dir, "");
    run_ok(&["check", &unrequested, "--environment", &docker]);

    let requested = wrapping_job(
        &dir,
        "  dependencies:\n  - environment: Docker\n    parameters: {Image: i}\n",
    );
    let expected = format!(
        "Model validation error: 1 validation error for Submission\nJobTemplate -> steps[0]:\n\t\
         its Sessions would enter 2 Environments that define wrap hooks (onWrapEnvEnter, \
         onWrapTaskRun, onWrapEnvExit): 'Docker' ({docker}), 'Own'. A Session may have at most \
         one Environment defining wrap hooks (RFC 0008)."
    );
    for command in ["check", "run"] {
        let (_, stderr) = run_fails(&[command, &requested, "--environment", &docker]);
        assert!(
            stderr.contains(&expected),
            "{command}: expected:\n{expected}\nin:\n{stderr}"
        );
    }
}

#[test]
fn check_with_environments_reports_a_literal_host_requirements_conflict() {
    // The Docker sample requires a Linux host, a literal; a Step that
    // requests it and requires Windows cannot be satisfied (§3.3.3).
    let docker = fixture("docker-env-params.yaml");
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "windows.yaml",
        &jt("steps:\n- name: S\n  hostRequirements:\n    \
         attributes: [{name: attr.worker.os.family, anyOf: [windows]}]\n  \
         dependencies:\n  - environment: Docker\n    parameters: {Image: i}\n  \
         script: {actions: {onRun: {command: x}}}\n"),
    );
    let expected = format!(
        "Model validation error: 1 validation error for Submission\nJobTemplate -> steps[0]:\n\t\
         Step 'S': no host can satisfy the combined host requirements for attribute \
         'attr.worker.os.family', of which a host has exactly one value: the anyOf and allOf \
         values of JobTemplate -> steps[0] -> \
         hostRequirements and {docker} -> environment -> hostRequirements (Environment \
         'Docker') have no value in common. Template Schemas §3.3.3."
    );
    for command in ["check", "summary"] {
        let (_, stderr) = run_fails(&[command, &job, "--environment", &docker]);
        assert!(
            stderr.contains(&expected),
            "{command}: expected:\n{expected}\nin:\n{stderr}"
        );
    }
}

#[test]
fn check_and_run_stop_a_step_at_a_disabled_entry_for_an_always_environment() {
    let dir = tempfile::tempdir().unwrap();
    let env = write_file(
        &dir,
        "req.yaml",
        &et("environment:\n  name: Req\n  activation: ALWAYS\n  envParameterDefinitions: [{name: N, \
         type: STRING}]\n  variables: {V: v}\n"),
    );
    let job = write_file(
        &dir,
        "job.yaml",
        &jt(
            "steps:\n- name: S\n  dependencies:\n  - environment: Req\n    enableIf: false\n    \
         parameters: {N: x}\n  script: {actions: {onRun: {command: x}}}\n",
        ),
    );
    // Req is ALWAYS, so the disabled entry is an error (a BY_DEFAULT one
    // would be declined, Template Schemas §3.2 item 3.2). It stops the Step
    // (§7.4.1 step 4), so Req's missing N is not reported: check and run
    // give the whole report, exactly one error.
    let expected = format!(
        "ERROR: Model validation error: 1 validation error for Submission\n\
         JobTemplate -> steps[0] -> dependencies[0] -> enableIf:\n\tis false, so Step 'S' \
         would decline Environment 'Req' ({env}), whose activation is ALWAYS: no Step can leave \
         out an ALWAYS Environment (Template Schemas §3.2 item 3.2).\n"
    );
    for command in ["check", "run"] {
        let (_, stderr) = run_fails(&[command, &job, "--environment", &env]);
        assert!(
            stderr.starts_with(&expected),
            "{command}: expected:\n{expected}\nat the start of:\n{stderr}"
        );
    }
}

#[test]
fn check_and_run_use_a_uri_path_value_as_given() {
    // A URI is one more form of PATH value (Template Schemas §4.5 item 3).
    let docker = fixture("docker-env-params.yaml");
    let dir = tempfile::tempdir().unwrap();
    let job = dir.path().join("uri.yaml");
    std::fs::write(
        &job,
        jt(
            "steps:\n- name: S\n  dependencies:\n  - environment: Docker\n    \
         parameters: {Mounts: [\"s3://bucket/plate.mp4\"]}\n  \
         script: {actions: {onRun: {command: python, args: [\"-c\", \"print(1)\"]}}}\n",
        ),
    )
    .unwrap();
    let job = job.to_str().unwrap();
    let (stdout, stderr) = run_ok(&["check", job, "--environment", &docker]);
    assert_contains(&stdout, "passes validation checks");
    assert!(stderr.is_empty(), "{stderr}");
    let (stdout, _) = run_ok(&["run", job, "--environment", &docker]);
    assert_contains(
        &stdout,
        "Docker onEnter: RawMounts=['s3://bucket/plate.mp4']",
    );
}

// ── openjd check and summary: the Environments a Step does not enter (§4 items 4, 6 and 7) ───

/// `check` lists, per Step, the Environments an `enableIf` known to be
/// `false` before the Job is created (Template Schemas §7.6 rule 5)
/// disables for its Sessions, and only those. Each row writes its Job
/// Template as `job.yaml` and its Environment Templates as `env0.yaml`, ...
/// (attached in that order), runs `check`, and expects exactly the row's
/// stdout, with `{job}`, `{env0}`, ... standing for those paths.
///
/// - `..._by_a_scalar_false`: `Unasked` is not listed, since no Step would
///   enter it; `Later` is decided when the Job is created. An attached
///   Environment with the scalar false is listed with its path.
/// - `..._in_session_order`: attached Environments first, then
///   jobEnvironments, then the Step's own stepEnvironments.
/// - `..._requested_on_request_...`: a requested ON_REQUEST Job Environment
///   or attachment with the scalar false is listed; an attachment a Job
///   Environment of the same name shadows is not, since the entry names the
///   Job Environment (§3.2.1 item 4).
/// - `..._whose_enable_if_is_an_expression_known_to_be_false`: an ON_REQUEST Job Environment
///   requested only by an entry whose enableIf is not known is decided when
///   the Job is created; an attached Environment and a Step Environment
///   whose enableIf is the expression "false", known to be false, are
///   listed.
/// - `..._a_disabled_entry_names`: an entry with enableIf: false requests
///   nothing, so the Step would not enter Req, and its enableIf: false
///   disables nothing for it.
/// - `..._ambiguous_attachments_it_declines`: two attached `BY_DEFAULT`
///   Environments named Conda, each with `enableIf: false`. A's disabled
///   entry for Conda declines both (Template Schemas §3.2.1 item 3), so check
///   does not say their `enableIf` disables them for A; B has no entry, so it
///   does.
/// - `..._an_environment_it_may_decline`: Maybe's entry for Docker is an
///   expression, so Maybe may decline Docker: check does not say Docker's
///   enableIf disables it for Maybe.
#[test]
fn check_lists_the_environments_an_enable_if_known_to_be_false_disables() {
    let att = et("environment: {name: Att, enableIf: false, variables: {V: x}}\n");
    let on_request_att = et(
        "environment: {name: Att, activation: ON_REQUEST, enableIf: false, variables: {V: x}}\n",
    );
    let expression_att = et("environment: {name: A, enableIf: \"false\", variables: {V: x}}\n");
    let conda_off = et("environment: {name: Conda, enableIf: false, variables: {V: x}}\n");
    let rows: Vec<(&str, String, Vec<&str>, &str)> = vec![
        (
            "check_lists_environments_disabled_by_a_scalar_false",
            ENABLE_IF_JOB.to_string(),
            vec![],
            "Step 'S': enableIf: false disables Environments 'Off' (jobEnvironments), 'Scratch' \
             (stepEnvironments) for its Sessions.\n\
             Step 'T': enableIf: false disables Environment 'Off' (jobEnvironments) for its \
             Sessions.\n\
             Template at '{job}' passes validation checks.\n",
        ),
        (
            "check_lists_environments_disabled_by_a_scalar_false (attached)",
            jt("steps:\n- name: T\n  script: {actions: {onRun: {command: x}}}\n"),
            vec![&att],
            "Step 'T': enableIf: false disables Environment 'Att' ({env0}) for its Sessions.\n\
             Template at '{job}' passes validation checks.\n",
        ),
        (
            "check_lists_disabled_environments_in_session_order",
            jt("jobEnvironments:\n- {name: Off, enableIf: false, variables: {V: x}}\n\
                steps:\n- name: S\n  stepEnvironments:\n  - {name: Mine, enableIf: false, variables: {V: x}}\n  \
                script: {actions: {onRun: {command: x}}}\n"),
            vec![&att],
            "Step 'S': enableIf: false disables Environments 'Att' ({env0}), 'Off' \
             (jobEnvironments), 'Mine' (stepEnvironments) for its Sessions.\n\
             Template at '{job}' passes validation checks.\n",
        ),
        (
            "check_lists_requested_on_request_environments_and_skips_shadowed_attachments (job)",
            jt("jobEnvironments:\n- {name: Req, activation: ON_REQUEST, enableIf: false, variables: {V: x}}\n\
                steps:\n- name: S\n  dependencies: [{environment: Req}]\n  \
                script: {actions: {onRun: {command: x}}}\n"),
            vec![],
            "Step 'S': enableIf: false disables Environment 'Req' (jobEnvironments) for its \
             Sessions.\nTemplate at '{job}' passes validation checks.\n",
        ),
        (
            "check_lists_requested_on_request_environments_and_skips_shadowed_attachments \
             (attached)",
            jt("steps:\n- name: S\n  dependencies: [{environment: Att}]\n  \
                script: {actions: {onRun: {command: x}}}\n"),
            vec![&on_request_att],
            "Step 'S': enableIf: false disables Environment 'Att' ({env0}) for its Sessions.\n\
             Template at '{job}' passes validation checks.\n",
        ),
        (
            "check_lists_requested_on_request_environments_and_skips_shadowed_attachments \
             (shadowed)",
            jt("jobEnvironments:\n- {name: Att, variables: {V: x}}\n\
                steps:\n- name: S\n  dependencies: [{environment: Att}]\n  \
                script: {actions: {onRun: {command: x}}}\n"),
            vec![&on_request_att],
            "Template at '{job}' passes validation checks.\n",
        ),
        (
            "check_lists_environments_whose_enable_if_is_an_expression_known_to_be_false",
            jt("jobEnvironments:\n- {name: E, activation: ON_REQUEST, enableIf: false, variables: {V: x}}\n\
                steps:\n- name: S\n  dependencies: [{environment: E, enableIf: \"Job.Name == 'J'\"}]\n  \
                stepEnvironments:\n  - {name: M, enableIf: \"false\", variables: {V: x}}\n  \
                script: {actions: {onRun: {command: x}}}\n"),
            vec![&expression_att],
            "Step 'S': enableIf: false disables Environments 'A' ({env0}), 'M' \
             (stepEnvironments) for its Sessions.\n\
             Template at '{job}' passes validation checks.\n",
        ),
        (
            "check_does_not_list_an_on_request_environment_a_disabled_entry_names",
            jt("jobEnvironments:\n- {name: Req, activation: ON_REQUEST, enableIf: false, variables: {V: x}}\n\
                steps:\n- name: S\n  dependencies: [{environment: Req, enableIf: false}]\n  \
                script: {actions: {onRun: {command: x}}}\n"),
            vec![],
            "Template at '{job}' passes validation checks.\n",
        ),
        (
            "check_does_not_say_a_disabled_entry_disables_ambiguous_attachments_it_declines",
            jt("steps:\n- name: A\n  dependencies:\n  - {environment: Conda, enableIf: false}\n  \
                script: {actions: {onRun: {command: x}}}\n\
                - name: B\n  script: {actions: {onRun: {command: x}}}\n"),
            vec![&conda_off, &conda_off],
            "Step 'B': enableIf: false disables Environments 'Conda' ({env0}), 'Conda' ({env1}) for \
             its Sessions.\n\
             Template at '{job}' passes validation checks.\n",
        ),
        (
            "check_does_not_say_an_expression_entry_disables_an_environment_it_may_decline",
            jt("parameterDefinitions: [{name: Mode, type: STRING, default: \"off\"}]\n\
                jobEnvironments:\n- {name: Docker, enableIf: false, variables: {V: x}}\n\
                steps:\n- name: Maybe\n  dependencies:\n  \
                - {environment: Docker, enableIf: \"Param.Mode == 'on'\"}\n  \
                script: {actions: {onRun: {command: x}}}\n"),
            vec![],
            "Template at '{job}' passes validation checks.\n",
        ),
    ];
    for (name, job, envs, expected) in rows {
        let dir = tempfile::tempdir().unwrap();
        let job = write_file(&dir, "job.yaml", &job);
        let mut expected = expected.replace("{job}", &job);
        let mut args = vec!["check".to_string(), job];
        for (i, env) in envs.iter().enumerate() {
            let env = write_file(&dir, &format!("env{i}.yaml"), env);
            expected = expected.replace(&format!("{{env{i}}}"), &env);
            args.extend(["--environment".to_string(), env]);
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let (code, stdout, stderr) = run_cli(&args);
        assert_eq!(code, 0, "{name}: stderr: {stderr}");
        assert_eq!(stdout, expected, "{name}");
    }
}

#[test]
fn check_says_a_shadowed_attachment_is_disabled_for_a_step_that_declines_the_job_environment() {
    // Declines declines the Job Environment X. The attached X is shadowed
    // by it (§3.2.1 item 4), not declined, so its own enableIf: false
    // disables it for Declines.
    let dir = tempfile::tempdir().unwrap();
    let env = write_file(
        &dir,
        "attx.yaml",
        &et("environment: {name: X, enableIf: false, variables: {V: x}}\n"),
    );
    let job = write_file(
        &dir,
        "job.yaml",
        &jt("jobEnvironments:\n- {name: X, variables: {V: x}}\n\
         steps:\n- name: Declines\n  dependencies:\n  - {environment: X, enableIf: false}\n  \
         script: {actions: {onRun: {command: x}}}\n"),
    );
    let (stdout, _) = run_ok(&["check", &job, "--environment", &env]);
    assert_eq!(
        stdout,
        format!(
            "Step 'Declines': enableIf: false disables Environment 'X' ({env}) for its Sessions.\n\
             Template at '{job}' passes validation checks.\n"
        )
    );
    let (stdout, _) = run_ok(&["summary", &job, "--environment", &env]);
    assert_contains(
        &stdout,
        &format!("Disabled environments:\n    - X ({env}): disabled\n"),
    );
}

/// A Step that declines a `BY_DEFAULT` Environment with `enableIf: false`
/// on its entry (Template Schemas §3.2 item 3.2) does not have the
/// Environment's own `enableIf` evaluated, so neither `check` nor `summary`
/// says the Environment is disabled for it.
#[test]
fn check_and_summary_agree_that_a_declined_environment_is_not_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "job.yaml",
        &jt(
            "jobEnvironments:\n- {name: Docker, enableIf: false, variables: {V: x}}\n\
         steps:\n- name: Declines\n  dependencies:\n  - {environment: Docker, enableIf: false}\n  \
         script: {actions: {onRun: {command: echo, args: [TASK]}}}\n\
         - name: Plain\n  script: {actions: {onRun: {command: echo, args: [TASK]}}}\n",
        ),
    );
    let (stdout, _) = run_ok(&["check", &job]);
    assert_eq!(
        stdout,
        format!(
            "Step 'Plain': enableIf: false disables Environment 'Docker' (jobEnvironments) for its \
             Sessions.\n\
             Template at '{job}' passes validation checks.\n"
        )
    );
    let (stdout, _) = run_ok(&["summary", &job]);
    let (declines, plain) = stdout.split_once("2. 'Plain'").expect(&stdout);
    assert!(declines.contains("1. 'Declines'"), "{stdout}");
    assert!(!declines.contains("Disabled environments"), "{stdout}");
    // It is listed as declined instead (§3.2 item 3.2).
    assert!(
        declines.contains("Declined environments:\n    - Docker (JobTemplate)\n"),
        "{stdout}"
    );
    assert!(
        plain.contains("Disabled environments:\n    - Docker (JobTemplate): disabled\n"),
        "{stdout}"
    );
    assert!(!plain.contains("Declined environments"), "{stdout}");

    // The same for an attached `BY_DEFAULT` Environment.
    let env = write_file(
        &dir,
        "env.yaml",
        &et("environment: {name: Att, enableIf: false, variables: {V: x}}\n"),
    );
    let attached = write_file(
        &dir,
        "attached.yaml",
        &jt("steps:\n- name: Declines\n  dependencies:\n  - {environment: Att, enableIf: false}\n  \
         script: {actions: {onRun: {command: x}}}\n\
         - name: Plain\n  script: {actions: {onRun: {command: x}}}\n"),
    );
    let (stdout, _) = run_ok(&["check", &attached, "--environment", &env]);
    assert_eq!(
        stdout,
        format!(
            "Step 'Plain': enableIf: false disables Environment 'Att' ({env}) for its Sessions.\n\
             Template at '{attached}' passes validation checks.\n"
        )
    );
}

/// An Environment that an earlier one of its `exclusiveGroup` supersedes
/// for a Step (Template Schemas §4 item 7) has its own `enableIf` evaluated
/// only for its errors, so its result does not change the Step's set:
/// `check` says it is superseded, naming the winner, as `summary` does, and
/// not that its `enableIf: false` disables it.
#[test]
fn check_says_an_environment_its_exclusive_group_supersedes_is_superseded() {
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "job.yaml",
        &jt(
            "jobEnvironments:\n- {name: A, exclusiveGroup: G, variables: {V: x}}\n\
             - {name: B, exclusiveGroup: G, enableIf: false, variables: {V: x}}\n\
             steps:\n- name: S\n  script: {actions: {onRun: {command: x}}}\n",
        ),
    );
    let (stdout, _) = run_ok(&["check", &job]);
    assert_eq!(
        stdout,
        format!(
            "Step 'S': exclusiveGroup 'G' supersedes Environment 'B' (jobEnvironments) with 'A' \
             (jobEnvironments) for its Sessions.\n\
             Template at '{job}' passes validation checks.\n"
        )
    );
    let (stdout, _) = run_ok(&["summary", &job]);
    assert_contains(
        &stdout,
        "Disabled environments:\n    - B (JobTemplate): superseded by A (JobTemplate)\n",
    );

    // Which of A and B takes G depends on A's enableIf, so C is superseded
    // by one of them, not named. K1 may take K, so whether K2 is disabled
    // or superseded is not known, and it is not listed.
    let job = write_file(
        &dir,
        "unknown.yaml",
        &jt("parameterDefinitions: [{name: X, type: BOOL, default: true}]\n\
             jobEnvironments:\n- {name: A, exclusiveGroup: G, enableIf: Param.X, variables: {V: x}}\n\
             - {name: B, exclusiveGroup: G, variables: {V: x}}\n\
             - {name: C, exclusiveGroup: G, variables: {V: x}}\n\
             - {name: K1, exclusiveGroup: K, enableIf: Param.X, variables: {V: x}}\n\
             - {name: K2, exclusiveGroup: K, enableIf: false, variables: {V: x}}\n\
             steps:\n- name: S\n  script: {actions: {onRun: {command: x}}}\n"),
    );
    let (stdout, _) = run_ok(&["check", &job]);
    assert_eq!(
        stdout,
        format!(
            "Step 'S': exclusiveGroup 'G' supersedes Environment 'C' (jobEnvironments) for its \
             Sessions.\n\
             Template at '{job}' passes validation checks.\n"
        )
    );

    // The same for attachments.
    let a = write_file(
        &dir,
        "a.yaml",
        &et("environment: {name: A, exclusiveGroup: G, variables: {V: x}}\n"),
    );
    let b = write_file(
        &dir,
        "b.yaml",
        &et("environment: {name: B, exclusiveGroup: G, enableIf: false, variables: {V: x}}\n"),
    );
    let job = write_file(
        &dir,
        "attached.yaml",
        &jt("steps:\n- name: S\n  script: {actions: {onRun: {command: x}}}\n"),
    );
    let (stdout, _) = run_ok(&["check", &job, "--environment", &a, "--environment", &b]);
    assert_eq!(
        stdout,
        format!(
            "Step 'S': exclusiveGroup 'G' supersedes Environment 'B' ({b}) with 'A' ({a}) for its \
             Sessions.\n\
             Template at '{job}' passes validation checks.\n"
        )
    );
}

/// `check` lists the Environments a Step leaves out when any one of the
/// documents it is given lists `ENV_PARAMS`, not only when all of them do.
/// Here only the attachment lists it, and its `enableIf: false` disables it.
#[test]
fn check_lists_an_attachment_disabled_when_only_the_attachment_lists_env_params() {
    let dir = tempfile::tempdir().unwrap();
    let env = write_file(
        &dir,
        "att.yaml",
        &et("environment: {name: Att, enableIf: false, variables: {V: x}}\n"),
    );
    let job = write_file(
        &dir,
        "plain_job.yaml",
        "specificationVersion: jobtemplate-2023-09\nname: J\n\
         steps:\n- name: S\n  script: {actions: {onRun: {command: x}}}\n",
    );
    let (stdout, stderr) = run_ok(&["check", &job, "--environment", &env]);
    assert_eq!(
        stdout,
        format!(
            "Step 'S': enableIf: false disables Environment 'Att' ({env}) for its Sessions.\n\
             Template at '{job}' passes validation checks.\n"
        )
    );
    assert_eq!(stderr, "");
}

/// As above, with only the Job Template listing `ENV_PARAMS`: its
/// `exclusiveGroup` supersedes B, and the attachment does not list it.
#[test]
fn check_lists_a_superseded_job_environment_when_only_the_job_template_lists_env_params() {
    let dir = tempfile::tempdir().unwrap();
    let env = write_file(
        &dir,
        "plain_env.yaml",
        "specificationVersion: environment-2023-09\n\
         environment: {name: Plain, variables: {V: x}}\n",
    );
    let job = write_file(
        &dir,
        "group_job.yaml",
        &jt(
            "jobEnvironments:\n- {name: A, exclusiveGroup: G, variables: {V: x}}\n\
             - {name: B, exclusiveGroup: G, variables: {V: x}}\n\
             steps:\n- name: S\n  script: {actions: {onRun: {command: x}}}\n",
        ),
    );
    let (stdout, stderr) = run_ok(&["check", &job, "--environment", &env]);
    assert_eq!(
        stdout,
        format!(
            "Step 'S': exclusiveGroup 'G' supersedes Environment 'B' (jobEnvironments) with 'A' \
             (jobEnvironments) for its Sessions.\n\
             Template at '{job}' passes validation checks.\n"
        )
    );
    assert_eq!(stderr, "");
}

#[test]
fn summary_lists_the_environments_enable_if_disabled_for_each_step() {
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(&dir, "job.yaml", ENABLE_IF_JOB);
    let (stdout, _) = run_ok(&["summary", &job, "--step", "S"]);
    assert_contains(
        &stdout,
        "Session environments:\n  (none)\nDisabled environments:\n  - Off (JobTemplate): \
             disabled\n  - Later (JobTemplate): disabled\n  - Scratch (stepEnvironments): \
             disabled\n",
    );
    let json = run_json(&[
        "summary", &job, "--step", "S", "-p", "Use=yes", "--output", "json",
    ]);
    assert_eq!(
        json["session_environments"],
        serde_json::json!([{"name": "Later", "source": "JobTemplate"}])
    );
    assert_eq!(
        json["disabled_environments"],
        serde_json::json!([
            {"name": "Off", "source": "JobTemplate", "status": "disabled"},
            {"name": "Scratch", "source": "stepEnvironments", "status": "disabled"},
        ])
    );
}

#[test]
fn summary_says_why_each_environment_is_not_entered() {
    // One Step with each reason: Def is declined, G2 superseded by the
    // attached Att of its group (whose enableIf is false), Off disabled by
    // its enableIf, the Step Environment L disabled, and an optional entry
    // for Gpu names nothing (job::Step::environment_statuses). Off is the
    // only member of its own group H, so its JSON item carries the group
    // but no winner.
    let dir = tempfile::tempdir().unwrap();
    let env = write_file(
        &dir,
        "att.yaml",
        &et("environment: {name: Att, exclusiveGroup: G, variables: {V: x}}\n"),
    );
    let job = write_file(
        &dir,
        "job.yaml",
        &jt("jobEnvironments:\n- {name: Def, variables: {V: x}}\n\
         - {name: G2, exclusiveGroup: G, enableIf: false, variables: {V: x}}\n\
         - {name: Off, exclusiveGroup: H, enableIf: false, variables: {V: x}}\n\
         steps:\n- name: S\n  dependencies:\n  - {environment: Def, enableIf: false}\n  \
         - {environment: Gpu, required: false}\n  \
         stepEnvironments:\n  - {name: L, enableIf: false, variables: {V: x}}\n  \
         script: {actions: {onRun: {command: x}}}\n"),
    );
    let (stdout, stderr) = run_ok(&["summary", &job, "--environment", &env, "--step", "S"]);
    let expected = format!(
        "Session environments:\n  - Att ({env})\nDisabled environments:\n  \
         - G2 (JobTemplate): superseded by Att ({env})\n  - Off (JobTemplate): disabled\n  \
         - L (stepEnvironments): disabled\nDeclined environments:\n  - Def (JobTemplate)\n\
         Optional entries not found:\n  - dependencies[1]: Gpu\n"
    );
    assert_contains(&stdout, &expected);
    // Job creation reports no warnings; `openjd check` with the same
    // Environment Templates shows them.
    assert_eq!(stderr, "");
    let json = run_json(&[
        "summary",
        &job,
        "--environment",
        &env,
        "--step",
        "S",
        "--output",
        "json",
    ]);
    assert_eq!(
        json["disabled_environments"],
        serde_json::json!([
            {"name": "G2", "source": "JobTemplate", "status": "superseded",
             "exclusive_group": "G", "superseded_by": {"name": "Att", "source": env}},
            {"name": "Off", "source": "JobTemplate", "status": "disabled",
             "exclusive_group": "H"},
            {"name": "L", "source": "stepEnvironments", "status": "disabled"},
        ])
    );
    assert_eq!(
        json["declined_environments"],
        serde_json::json!([{"name": "Def", "source": "JobTemplate"}])
    );
    assert_eq!(
        json["optional_entries_not_found"],
        serde_json::json!([{"step_template_dependency_index": 1, "environment": "Gpu"}])
    );
    // A Step with none of them has none of the keys.
    let json = run_json(&["summary", &plain_job(&dir), "--output", "json"]);
    let step = &json["steps"][0];
    assert_eq!(
        step["session_environments"],
        serde_json::json!([{"name": "E", "source": "JobTemplate"}])
    );
    for key in [
        "disabled_environments",
        "declined_environments",
        "optional_entries_not_found",
    ] {
        assert!(step.get(key).is_none(), "{key} in {step}");
    }
}

#[test]
fn job_summary_lists_each_steps_disabled_environments() {
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(&dir, "job.yaml", ENABLE_IF_JOB);
    let (stdout, _) = run_ok(&["summary", &job]);
    assert_contains(
        &stdout,
        "1. 'S' (1 total Tasks)\n  Session environments:\n    (none)\n  Disabled \
             environments:\n    - Off (JobTemplate): disabled\n    - Later (JobTemplate): \
             disabled\n    - Scratch (stepEnvironments): disabled\n",
    );
    assert_contains(
        &stdout,
        "2. 'T' (1 total Tasks)\n  Session environments:\n    (none)\n  Disabled \
             environments:\n    - Off (JobTemplate): disabled\n    - Later (JobTemplate): \
             disabled\n",
    );
}

// ── openjd summary ───────────────────────────────────────────────────

#[test]
fn summary_shows_each_steps_effective_values() {
    let conda = fixture("conda-env-params.yaml");
    let video = fixture("video-sfm-composite.yaml");
    let (stdout, stderr) = run_ok(&["summary", &video, "--environment", &conda]);
    // Each Step's Sessions enter Conda; SolveSfM's own GPU requirement is
    // its combined host requirements. Docker is not attached, so each
    // Step's optional Docker entry named nothing (Template Schemas §3.2.1
    // item 2).
    let block = |step: &str, tasks: usize, packages: &str, channels: &str, docker: usize| {
        format!(
            "'{step}' ({tasks} total Tasks)\n  Session environments:\n    - Conda ({conda})\n  \
             Optional entries not found:\n    - dependencies[{docker}]: Docker\n  \
             Environment parameters:\n    Conda ({conda}):\n      \
             - Channels (STRING): {channels}\n      - Packages (STRING): {packages}\n"
        )
    };
    for expected in [
        block("DecodeFrames", 1, "ffmpeg=7", "conda-forge", 1),
        block("SolveSfM", 1, "colmap=3.11", "conda-forge", 2)
            .replace("Tasks)\n", "Tasks)\n  1 dependencies\n")
            .replace(
                "  Environment parameters:",
                "  Host requirements:\n    - amount.worker.gpu: min 1\n  Environment parameters:",
            ),
        block(
            "Composite",
            24,
            "maya=2025 mtoa",
            "studio-internal conda-forge",
            2,
        )
        .replace(
            "Tasks)\n",
            "Tasks)\n  Task parameters:\n    - StartFrame (INT)\n  1 dependencies\n",
        ),
        block("EncodeVideo", 1, "ffmpeg=7", "conda-forge", 2)
            .replace("Tasks)\n", "Tasks)\n  1 dependencies\n"),
    ] {
        assert_contains(&stdout, &expected);
    }
    // The environment listings stay those of the Job Template.
    assert_contains(&stdout, "Total environments: 0");
    // Job creation reports no warnings; `openjd check` with the same
    // Environment Templates shows them.
    assert_eq!(stderr, "");

    let json = run_json(&[
        "summary",
        &video,
        "--environment",
        &conda,
        "--output",
        "json",
    ]);
    assert_eq!(
        json["steps"][2]["environment_parameters"],
        serde_json::json!([{
            "environment": "Conda",
            "document": conda,
            "values": [
                {"name": "Channels", "type": "STRING", "value": "studio-internal conda-forge"},
                {"name": "Packages", "type": "STRING", "value": "maya=2025 mtoa"},
            ],
        }])
    );

    let json = run_json(&[
        "summary",
        &video,
        "--environment",
        &conda,
        "--step",
        "SolveSfM",
        "--output",
        "json",
    ]);
    assert_eq!(
        json["environment_parameters"],
        serde_json::json!([{
            "environment": "Conda",
            "document": conda,
            "values": [
                {"name": "Channels", "type": "STRING", "value": "conda-forge"},
                {"name": "Packages", "type": "STRING", "value": "colmap=3.11"},
            ],
        }])
    );
    // The sample writes `step: DecodeFrames`; the summary reads the Job,
    // where it is a dependency on that Step like any other.
    assert_eq!(
        json["dependencies"],
        serde_json::json!([{"step_name": "DecodeFrames"}])
    );
}

/// POSIX absolute Job Parameter paths keep the expected output short.
#[cfg(unix)]
#[test]
fn summary_of_one_step_lists_each_environment_in_session_order() {
    let conda = fixture("conda-env-params.yaml");
    let docker = fixture("docker-env-params.yaml");
    let video = fixture("video-sfm-composite.yaml");
    let (stdout, _) = run_ok(&[
        "summary",
        &video,
        "--environment",
        &docker,
        "--environment",
        &conda,
        "--step",
        "SolveSfM",
        "-p",
        "WorkDir=/w",
        "-p",
        "InputVideo=/in.mp4",
        "-p",
        "MayaScene=/s.ma",
        "-p",
        "OutputVideo=/out.mp4",
    ]);
    // Docker is attached first, and the two samples share an
    // exclusiveGroup, so the Step enters Docker and Conda is superseded,
    // which disables it for the Step (Template Schemas §4 item 7, §3.2.2):
    // it is listed as disabled, with the reason and the Environment that
    // superseded it.
    // The host requirements combine the Step's own GPU amount with
    // Docker's GPU amount (resolved with the Step's Gpus value) and its os
    // family (Template Schemas §3.3.3).
    let expected = format!(
        "\nSession environments:\n  - Docker ({docker})\nDisabled environments:\n  - \
         Conda ({conda}): superseded by Docker ({docker})\nHost requirements:\n  - \
         amount.worker.gpu: min 1\n  - \
         attr.worker.os.family: anyOf linux\n\nEnvironment parameters:\n  Docker ({docker}):\n    \
         - Gpus (STRING): all\n    - Image (STRING): docker.io/colmap/colmap:latest\n    - \
         Mounts (LIST[PATH]): [\"/in.mp4\", \"/s.ma\", \"/w\", \"/out.mp4\"]\n\n"
    );
    assert!(
        stdout.ends_with(&expected),
        "expected:\n{expected}\nat the end of:\n{stdout}"
    );

    // JSON: the same Environment set and combined requirements.
    let mut argv = vec![
        "summary",
        video.as_str(),
        "--environment",
        &docker,
        "--step",
        "SolveSfM",
        "--output",
        "json",
    ];
    for p in [
        "WorkDir=/w",
        "InputVideo=/in.mp4",
        "MayaScene=/s.ma",
        "OutputVideo=/out.mp4",
    ] {
        argv.extend(["-p", p]);
    }
    let json = run_json(&argv);
    assert_eq!(
        json["session_environments"],
        serde_json::json!([{"name": "Docker", "source": docker}])
    );
    // No Environment is disabled for it, so the key is absent.
    assert!(json.get("disabled_environments").is_none(), "{json}");
    assert_eq!(
        json["host_requirements"],
        serde_json::json!({
            "amounts": [{"name": "amount.worker.gpu", "min": 1.0}],
            "attributes": [{"name": "attr.worker.os.family", "anyOf": ["linux"]}],
        })
    );
    // Nothing was discarded for it, so the key is absent.
    assert!(json.get("discarded_host_requirements").is_none(), "{json}");
    // DecodeFrames has no requirement of its own and an empty Gpus value,
    // so Docker's GPU minimum resolves to None for it, and the amount is
    // discarded (Template Schemas §3.3).
    let at = argv.iter().position(|a| *a == "SolveSfM").unwrap();
    argv[at] = "DecodeFrames";
    let json = run_json(&argv);
    assert_eq!(
        json["host_requirements"],
        serde_json::json!({
            "attributes": [{"name": "attr.worker.os.family", "anyOf": ["linux"]}],
        })
    );
    assert_eq!(
        json["discarded_host_requirements"],
        serde_json::json!([{
            "kind": "amount",
            "name": "amount.worker.gpu",
            "environment": {"name": "Docker", "source": docker},
        }])
    );
    // The text form lists it under its own heading.
    let at = argv.iter().position(|a| *a == "--output").unwrap();
    argv.drain(at..at + 2);
    let (stdout, _) = run_ok(&argv);
    let expected = format!(
        "Host requirements:\n  - attr.worker.os.family: anyOf linux\nDiscarded host \
         requirements:\n  - amount amount.worker.gpu (Environment Docker, {docker})\n"
    );
    assert_contains(&stdout, &expected);
}

#[test]
fn summary_shows_which_steps_enter_an_on_request_environment() {
    let json = run_json(&[
        "summary",
        &fixture("activation_grouping.yaml"),
        "--output",
        "json",
    ]);
    let sets: Vec<serde_json::Value> = json["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["session_environments"].clone())
        .collect();
    let env = |name: &str| serde_json::json!({"name": name, "source": "JobTemplate"});
    assert_eq!(
        sets,
        [
            serde_json::json!([env("Always"), env("OnRequest")]),
            serde_json::json!([env("Always"), env("OnRequest")]),
            serde_json::json!([env("Always")]),
        ]
    );
    // Without host requirements the key is absent.
    assert!(
        json["steps"][0].get("host_requirements").is_none(),
        "{json}"
    );
}

#[test]
fn summary_lists_a_steps_own_discarded_requirements() {
    // Template Schemas §3.3: with no Gpus the amount's only bound resolves
    // to None and the attribute's anyOf, written as one expression, too,
    // so both are discarded and the Step has no host requirements.
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "discard.yaml",
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
         FEATURE_BUNDLE_1]\nname: D\nparameterDefinitions:\n- {name: Gpus, type: STRING, \
         default: \"\"}\nsteps:\n- name: S\n  hostRequirements:\n    amounts:\n    \
         - {name: amount.worker.gpu, min: \"{{ 1 if Param.Gpus != '' else None }}\"}\n    \
         attributes:\n    - {name: custom:attr.gpu, anyOf: \"{{ [Param.Gpus] if Param.Gpus != \
         '' else None }}\"}\n  script: {actions: {onRun: {command: x}}}\n",
    );
    let (stdout, _) = run_ok(&["summary", &job, "--step", "S"]);
    let expected = "\nSession environments:\n  (none)\nDiscarded host requirements:\n  - amount \
                    amount.worker.gpu (Step)\n  - attribute custom:attr.gpu (Step)\n\n";
    assert!(
        stdout.ends_with(expected),
        "expected:\n{expected}\nat the end of:\n{stdout}"
    );
    let json = run_json(&["summary", &job, "--step", "S", "--output", "json"]);
    assert!(json.get("host_requirements").is_none(), "{json}");
    assert_eq!(
        json["discarded_host_requirements"],
        serde_json::json!([
            {"kind": "amount", "name": "amount.worker.gpu"},
            {"kind": "attribute", "name": "custom:attr.gpu"},
        ])
    );
    // With a value both are kept, and nothing is listed as discarded.
    let (stdout, _) = run_ok(&["summary", &job, "--step", "S", "-p", "Gpus=all"]);
    assert_contains(
        &stdout,
        "Host requirements:\n  - amount.worker.gpu: min 1\n  - custom:attr.gpu: anyOf all\n",
    );
    assert_lacks(&stdout, "Discarded");
    // The job summary lists them under each Step, as the step summary does.
    let (stdout, _) = run_ok(&["summary", &job]);
    let expected = "1. 'S' (1 total Tasks)\n  Session environments:\n    (none)\n  Discarded host \
                    requirements:\n    - amount amount.worker.gpu (Step)\n    - attribute \
                    custom:attr.gpu (Step)\n";
    assert_contains(&stdout, expected);
    let json = run_json(&["summary", &job, "--output", "json"]);
    assert_eq!(
        json["steps"][0]["discarded_host_requirements"],
        serde_json::json!([
            {"kind": "amount", "name": "amount.worker.gpu"},
            {"kind": "attribute", "name": "custom:attr.gpu"},
        ])
    );
}

#[test]
fn summary_lists_step_environments_and_every_requirement_form() {
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "hr.yaml",
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR]\nname: Hr\n\
         steps:\n- name: S1\n  script: {actions: {onRun: {command: x}}}\n\
         - name: S2\n  stepEnvironments:\n  - name: Inner\n    variables: {V: v}\n  \
         hostRequirements:\n    amounts:\n    - {name: amount.worker.gpu, max: 2}\n    \
         - {name: amount.worker.vcpu, min: 2, max: 8}\n    attributes:\n    \
         - {name: attr.worker.os.family, anyOf: [linux, macos]}\n    \
         - {name: attr.custom.tags, allOf: [a, b]}\n  \
         script: {actions: {onRun: {command: x}}}\n",
    );
    let requirements = "Host requirements:\n  - amount.worker.gpu: max 2\n  - amount.worker.vcpu: \
         min 2, max 8\n  - attr.worker.os.family: anyOf linux, macos\n  - attr.custom.tags: \
         allOf a, b\n";
    let (stdout, _) = run_ok(&["summary", &job]);
    let s2 = format!(
        "2. 'S2' (1 total Tasks)\n  1 environments\n  Session environments:\n    - Inner \
         (stepEnvironments)\n  {}\n",
        requirements.trim_end().replace('\n', "\n  ")
    );
    for expected in [
        "1. 'S1' (1 total Tasks)\n  Session environments:\n    (none)\n\n",
        s2.as_str(),
    ] {
        assert_contains(&stdout, expected);
    }
    // --step selects the Step's own set, not the first Step's.
    let (stdout, _) = run_ok(&["summary", &job, "--step", "S2"]);
    // The whole output, so the blank lines between sections are pinned.
    let expected = format!(
        "\n--- Summary for Step 'S2' in Job 'Hr' ---\n\nTotal tasks: 1\nTotal task parameters: \
         0\nTotal environments: 1\n\nEnvironments:\n- Inner (from 'S2')\n\nSession \
         environments:\n  - Inner (stepEnvironments)\n{requirements}\n"
    );
    assert_eq!(stdout, expected);
    let json = run_json(&["summary", &job, "--step", "S2", "--output", "json"]);
    assert_eq!(
        json["session_environments"],
        serde_json::json!([{"name": "Inner", "source": "stepEnvironments"}])
    );
    // Absent bounds and lists are omitted, not null.
    assert_eq!(
        json["host_requirements"],
        serde_json::json!({
            "amounts": [
                {"name": "amount.worker.gpu", "max": 2.0},
                {"name": "amount.worker.vcpu", "min": 2.0, "max": 8.0},
            ],
            "attributes": [
                {"name": "attr.worker.os.family", "anyOf": ["linux", "macos"]},
                {"name": "attr.custom.tags", "allOf": ["a", "b"]},
            ],
        })
    );
}

#[test]
fn summary_shows_an_attached_environments_requirements_without_env_params_in_the_job() {
    // The Job Template lists no extension; the attached Environment does,
    // so its activation and hostRequirements apply and the summary shows them.
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "plain.yaml",
        "specificationVersion: jobtemplate-2023-09\nname: Plain\nsteps:\n- name: S\n  \
         script: {actions: {onRun: {command: x}}}\n",
    );
    let env = write_file(
        &dir,
        "gpu.yaml",
        &et("environment:\n  \
         name: G\n  hostRequirements:\n    amounts: [{name: amount.worker.gpu, min: 1}]\n  \
         variables: {V: v}\n"),
    );
    let (stdout, _) = run_ok(&["summary", &job, "--environment", &env]);
    let expected = format!(
        "1. 'S' (1 total Tasks)\n  Session environments:\n    - G ({env})\n  Host \
         requirements:\n    - amount.worker.gpu: min 1\n"
    );
    assert_contains(&stdout, &expected);
}

#[test]
fn summary_json_omits_an_empty_requirement_list() {
    // An empty `amounts` list is valid (Template Schemas §3.3 sets no
    // minimum length); the JSON lists only non-empty lists.
    let dir = tempfile::tempdir().unwrap();
    let job = write_file(
        &dir,
        "empty.yaml",
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR]\nname: E\n\
         steps:\n- name: S\n  hostRequirements:\n    amounts: []\n    \
         attributes: [{name: attr.worker.os.family, anyOf: [linux]}]\n  \
         script: {actions: {onRun: {command: x}}}\n",
    );
    let json = run_json(&["summary", &job, "--output", "json"]);
    assert_eq!(
        json["steps"][0]["host_requirements"],
        serde_json::json!({"attributes": [{"name": "attr.worker.os.family", "anyOf": ["linux"]}]})
    );
    let job = job.replace("empty.yaml", "empty-attrs.yaml");
    std::fs::write(
        &job,
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR]\nname: E\n\
         steps:\n- name: S\n  hostRequirements:\n    \
         amounts: [{name: amount.worker.gpu, min: 1}]\n    attributes: []\n  \
         script: {actions: {onRun: {command: x}}}\n",
    )
    .unwrap();
    let json = run_json(&["summary", &job, "--output", "json"]);
    assert_eq!(
        json["steps"][0]["host_requirements"],
        serde_json::json!({"amounts": [{"name": "amount.worker.gpu", "min": 1.0}]})
    );
}

#[test]
fn summary_without_env_params_is_unchanged() {
    // The template lists another extension, EXPR, but not ENV_PARAMS.
    let dir = tempfile::tempdir().unwrap();
    let basic = dir.path().join("basic.yaml");
    let src = std::fs::read_to_string(templates_dir().join("basic.yaml")).unwrap();
    std::fs::write(
        &basic,
        src.replacen("name: Job\n", "extensions: [EXPR]\nname: Job\n", 1),
    )
    .unwrap();
    let basic = basic.to_str().unwrap();
    let (stdout, _) = run_ok(&["summary", basic, "-p", "J=x", "--output", "json"]);
    assert_lacks(&stdout, "environment_parameters");
    assert_lacks(&stdout, "session_environments");
    assert_lacks(&stdout, "host_requirements");
    for extra in [&["--step", "First"][..], &[]] {
        let mut argv = vec!["summary", basic, "-p", "J=x"];
        argv.extend_from_slice(extra);
        let (stdout, _) = run_ok(&argv);
        assert_contains(&stdout, "--- Summary for");
        assert_lacks(&stdout, "Environment parameters");
        assert_lacks(&stdout, "Session environments");
    }
}

// ── Context help and the default extension list ──────────────────────

#[test]
fn context_help_and_extensions_accept_env_params() {
    // `run <template> --help` decodes with every extension in
    // `ModelExtension::ALL` by default, so a Job Template that lists
    // WRAP_ACTIONS gets its usage too.
    let dir = tempfile::tempdir().unwrap();
    let wrap = write_file(
        &dir,
        "wrap.yaml",
        "specificationVersion: jobtemplate-2023-09\nextensions: [WRAP_ACTIONS, EXPR]\nname: J\n\
         jobEnvironments:\n- name: W\n  script: {actions: {onWrapEnvEnter: {command: x}, \
         onWrapTaskRun: {command: x}, onWrapEnvExit: {command: x}}}\nsteps:\n- name: S\n  \
         script: {actions: {onRun: {command: x}}}\n",
    );
    for template in [fixture("video-sfm-composite.yaml"), wrap] {
        let (stdout, _) = run_ok(&["run", &template, "--help"]);
        assert!(stdout.starts_with("usage: openjd run "), "{stdout}");
    }

    let (stdout, _) = run_ok(&[
        "check",
        &fixture("grouping.yaml"),
        "--extensions",
        "ENV_PARAMS,EXPR",
    ]);
    assert_contains(&stdout, "passes validation checks");
    let (_, stderr) = run_fails(&["check", &fixture("grouping.yaml"), "--extensions", "EXPR"]);
    assert_contains(
        &stderr,
        "Model validation error: 1 validation error for JobTemplate\nextensions:\n\t\
             Unsupported extension names: ENV_PARAMS",
    );
}
