// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! The order of job creation's errors, for every Job Template, with or
//! without `ENV_PARAMS`.
//!
//! Template Schemas §7.4.1 says which errors an implementation reports, and
//! in what order, is not specified. These tests pin this implementation's
//! order, which `create_job` documents
//! (`src/job/create_job/mod.rs`), so a change to it is deliberate.
//!
//! Job creation takes §7.4.1's steps 2–4 for each Step, then the
//! single-layer rule of step 7, and reports every error in one
//! `ModelValidation` for `JobTemplate`: the template-validation-style checks
//! first, then by §7.4.1 step, then by Step, then by the entry's place in
//! the Step's `dependencies`. A Step with an error from steps 1–4 gets no
//! later check; the other Steps do.
//!
//! [`create`], which most tests here use, also creates every failing Job
//! Template that lists `ENV_PARAMS` again with `ENV_PARAMS` removed in
//! code, and checks that the error is the same (except when it has a
//! disabled entry for an `ALWAYS` Environment, which has no effect without
//! `ENV_PARAMS`), so each of these tests also
//! pins the order for a Job Template without `ENV_PARAMS`. (When the
//! template has entries or Environment parameters, that twin is one
//! template validation would reject, a template built or edited in code.)

use openjd_model::job::Job;
use openjd_model::template::JobTemplate;
use openjd_model::{CallerLimits, ModelError};

use crate::env_params_common::{
    assert_message, job_ok, job_params, missing_entry, submission, table, template_ctx, Submission,
    HEAD, WRAP,
};

/// Create the Job from `jt_src` with Job Parameter values `params`.
fn create(jt_src: &str, params: &[(&str, &str)]) -> Result<Job, ModelError> {
    let sub = submission(jt_src, params);
    let result = sub.create();
    // Every error order test is also a test of a Job Template without
    // ENV_PARAMS: the one-pass order applies to every Job Template, so with
    // ENV_PARAMS removed in code the template's errors are the same.
    // A disabled entry for an ALWAYS Environment is a step 4 error only with
    // ENV_PARAMS: without it the entry has no effect (§4 item 4). So for a
    // template with one, the twin reports every other error, in the same
    // order, and no step 4 error; the Step the entry is in may then report
    // later checks that its step 4 error stopped.
    if let Err(e) = &result {
        if lists_env_params(&sub.jt) {
            let mut plain = sub.jt.clone();
            plain
                .extensions
                .as_mut()
                .unwrap()
                .retain(|x| x.as_str() != "ENV_PARAMS");
            let twin = Submission {
                jt: plain,
                params: sub.params,
            }
            .create()
            .err()
            .map(|e| e.to_string());
            let declines = |b: &String| b.contains("would decline Environment");
            if e.to_string().contains("would decline Environment") {
                let twin = blocks(twin.as_deref().unwrap_or(""));
                assert!(
                    !twin.iter().any(declines),
                    "the same Job Template without ENV_PARAMS reports a step 4 error: {twin:?}"
                );
                let others: Vec<String> = blocks(&e.to_string())
                    .into_iter()
                    .filter(|b| !declines(b))
                    .collect();
                let kept: Vec<&String> = twin.iter().filter(|b| others.contains(b)).collect();
                assert_eq!(
                    kept,
                    others.iter().collect::<Vec<_>>(),
                    "the same Job Template without ENV_PARAMS reports the other errors, in order"
                );
            } else {
                assert_eq!(
                    twin,
                    Some(e.to_string()),
                    "the same Job Template without ENV_PARAMS"
                );
            }
        }
    }
    result
}

/// The errors of the message `msg`, after its header line: each starts on
/// a line that does not begin with whitespace, as in
/// [`crate::env_params_common::assert_errors`].
fn blocks(msg: &str) -> Vec<String> {
    let mut blocks: Vec<String> = Vec::new();
    for line in msg.split('\n').skip(1) {
        match blocks.last_mut() {
            Some(b) if line.starts_with(char::is_whitespace) => {
                b.push('\n');
                b.push_str(line);
            }
            _ => blocks.push(line.to_string()),
        }
    }
    blocks
}

fn lists_env_params(jt: &JobTemplate) -> bool {
    jt.extensions
        .iter()
        .flatten()
        .any(|x| x.as_str() == "ENV_PARAMS")
}

/// Job creation fails with exactly `expected`, the whole message, in order.
fn create_err(jt_src: &str, params: &[(&str, &str)], expected: &str) {
    assert_message(create(jt_src, params), expected);
}

/// A Job Template without Job Parameter values, and the whole message
/// [`create_err`] expects for it.
struct Case {
    jt: String,
    expected: String,
}

fn case(jt: &str, expected: &str) -> Case {
    Case {
        jt: jt.to_string(),
        expected: expected.to_string(),
    }
}

/// Run every row's [`Case`] through [`create_err`].
fn create_errs(rows: &[(&str, Case)]) {
    table(rows, |c| create_err(&c.jt, &[], &c.expected));
}

// ── The template-validation-style checks come first ──────────────────

/// Job Parameters L, Root and Base; Step S0's entry for R has an
/// `enableIf` that fails (§7.4.1 step 2), and Step S1's `let` binding is
/// evaluated once with POSIX semantics. With Job Parameter values
/// `params`.
fn validation_and_step_2(params: &[(&str, &str)]) -> Submission {
    let jt = job_ok(&format!(
        "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}, {{name: Root, \
         type: STRING, default: /a/b}}, {{name: Base, type: STRING, default: /a}}]\n\
         jobEnvironments:\n- {{name: R, activation: ON_REQUEST, envParameterDefinitions: \
         [{{name: P, type: STRING}}], variables: {{V: r}}}}\nsteps:\n\
         - name: S0\n  dependencies: [{{environment: R, enableIf: \"Param.L[4] == 1\"}}]\n  \
         script: {{actions: {{onRun: {{command: x}}}}}}\n\
         - name: S1\n  let: [\"r = string(path(Param.Root).relative_to(Param.Base))\"]\n  dependencies: \
         [{{environment: R, parameters: {{P: \"{{{{r}}}}\"}}}}]\n  script: {{actions: {{onRun: \
         {{command: x}}}}}}\n"
    ));
    Submission::of(jt, params)
}

/// A row of [`the_template_validation_style_checks_come_first`]: a
/// submission, and the whole message its job creation fails with.
type Edited = (fn() -> Submission, &'static str);

/// The template-validation-style checks come before every §7.4.1 step's
/// errors: a Step whose `let` binding fails gives its error, and the other
/// Steps only their step 2 errors.
#[test]
fn the_template_validation_style_checks_come_first() {
    let rows: [(&str, Edited); 1] = [
        (
            // S1's binding fails, so S1 is uninstantiable, and the other
            // Steps get only §7.4.1 step 2.
            "an uninstantiable Step gives the Job Template's own checks, in Step order",
            (|| validation_and_step_2(&[("Base", "/c")]), "Model validation error: 2 validation errors for JobTemplate\nsteps[1] -> let[0]:\n\tInvalid expression in let binding 'r': relative_to failed: '/a/b' is not relative to '/c'\n  r = string(path(Param.Root).relative_to(Param.Base))\n             ~~~~~~~~~~~~~~~~~^~~~~~~~~~~~~~~~~~~~~~~\nsteps[0] -> dependencies[0] -> enableIf:\n\tcould not be evaluated: Index 4 out of bounds for list of length 1\n  Param.L[4] == 1\n  ~~~~~~~^~~"),
        ),
    ];
    table(&rows, |(submission, expected)| {
        assert_message(submission().create(), expected)
    });
}

// ── Then by §7.4.1 step, then by Step ────────────────────────────────

/// §7.4.1: the errors are reported by step, then by Step, whatever the
/// order they were found in, for a Job Template with or without
/// `ENV_PARAMS`, with the single-layer rule (RFC 0008) at step 7.
#[test]
fn errors_are_reported_by_step_then_by_step() {
    let mut rows = Vec::new();
    {
        // A step 3 error (an entry that names nothing) comes before a step 4
        // error (a disabled entry for an ALWAYS Environment).
        let src = |steps: &str| {
            format!(
                "{HEAD}parameterDefinitions: [{{name: P, type: STRING, default: a}}]\n\
                 jobEnvironments:\n- {{name: E, activation: ALWAYS, variables: {{V: v}}}}\nsteps:\n{steps}"
            )
        };
        let declines = "{environment: E, enableIf: \"Param.P == 'b'\"}";
        let script = "  script: {actions: {onRun: {command: x}}}\n";
        let missing = "\tnames Environment 'Missing', which is not a jobEnvironments entry of the Job Template, and no Environment Template is attached. The entry is required; set 'required: false' if the Step can run without the Environment (Template Schemas §3.2.1 item 2).";
        let always = "\tis false, so Step 'S0' would decline Environment 'E', whose activation is ALWAYS: no Step can leave out an ALWAYS Environment (Template Schemas §3.2 item 3.2).";
        rows.push(("a step 3 error before another Step's step 4 error", case(&src(&format!("- name: S0\n  dependencies: [{declines}]\n{script}- name: S1\n  dependencies: [{{environment: Missing}}]\n{script}")), &format!("Model validation error: 2 validation errors for JobTemplate\nsteps[1] -> dependencies[0] -> environment:\n{missing}\nsteps[0] -> dependencies[0] -> enableIf:\n{always}"))));
        rows.push(("a step 3 error before the same Step's step 4 error", case(&src(&format!("- name: S0\n  dependencies: [{declines}, {{environment: Missing}}]\n{script}")), &format!("Model validation error: 2 validation errors for JobTemplate\nsteps[0] -> dependencies[1] -> environment:\n{missing}\nsteps[0] -> dependencies[0] -> enableIf:\n{always}"))));
    }
    create_errs(&rows);
}

// ── Within a step: the entry index ───────────────────────────────────

#[test]
fn order_step_2_by_entry_index_in_an_edited_template() {
    // Entries 1 and 3 have enableIfs that fail; entry 2 duplicates entry 0
    // (possible only in a template edited after decoding).
    let mut jt = job_ok(&format!(
        "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}]\n\
         jobEnvironments:\n- {{name: E, variables: {{V: e}}}}\n- {{name: F, variables: {{V: \
         f}}}}\n- {{name: G, variables: {{V: g}}}}\nsteps:\n- name: S\n  dependencies: \
         [{{environment: E}}, {{environment: F, enableIf: \"Param.L[4] == 1\"}}, \
         {{environment: G, enableIf: \"Param.L[4] == 1\"}}]\n  script: {{actions: {{onRun: \
         {{command: x}}}}}}\n"
    ));
    let deps = jt.steps[0].dependencies.as_mut().unwrap();
    let e = deps[0].clone();
    deps.insert(2, e);
    let values = job_params(&jt, &[]);
    assert_message(openjd_model::create_job(&jt, &values, &template_ctx(&jt)), "Model validation error: 3 validation errors for JobTemplate\nsteps[0] -> dependencies[1] -> enableIf:\n\tcould not be evaluated: Index 4 out of bounds for list of length 1\n  Param.L[4] == 1\n  ~~~~~~~^~~\nsteps[0] -> dependencies[2] -> environment:\n\tduplicate environment dependency 'E'.\nsteps[0] -> dependencies[3] -> enableIf:\n\tcould not be evaluated: Index 4 out of bounds for list of length 1\n  Param.L[4] == 1\n  ~~~~~~~^~~");
}

// ── An error of steps 2 to 4 stops its Step, and only its Step ───────

/// §7.4.1: a Step with an error from steps 1–4 gets no later checks, such
/// as the single-layer rule.
#[test]
fn an_error_of_steps_2_to_4_stops_its_step() {
    let mut rows = Vec::new();
    {
        // The entry for the ALWAYS A is disabled (step 4), which stops S.
        let jt = format!(
            "{HEAD}parameterDefinitions: [{{name: B, type: BOOL, default: false}}, {{name: L, \
             type: 'LIST[INT]', default: [1]}}]\njobEnvironments:\n- {{name: A, activation: ALWAYS, \
             variables: {{V: a}}}}\nsteps:\n- name: S\n  let: [i = 4]\n  dependencies: \
             [{{environment: A, enableIf: \"Param.B\"}}]\n  stepEnvironments:\n  - {{name: SE, \
             enableIf: \"Param.L[i] == 1\", variables: {{V: s}}}}\n  \
             script: {{actions: {{onRun: {{command: x}}}}}}\n"
        );
        rows.push(("a step 4 error", case(&jt, "Model validation error: 1 validation error for JobTemplate\nsteps[0] -> dependencies[0] -> enableIf:\n\tis false, so Step 'S' would decline Environment 'A', whose activation is ALWAYS: no Step can leave out an ALWAYS Environment (Template Schemas §3.2 item 3.2).")));
    }
    {
        // S's two wrapping Step Environments are both entered (Inner's enableIf
        // is an expression, so template validation leaves the rule to job
        // creation), but S's entry naming Missing stops it after §7.4.1 step 4.
        let jt = format!(
            "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, WRAP_ACTIONS, \
             EXPR]\nname: J\nsteps:\n- name: S\n  dependencies: [{{environment: Missing}}]\n  \
             stepEnvironments:\n  - {{name: Outer, {WRAP}}}\n  - {{name: Inner, enableIf: \
             \"Job.Name == 'J'\", {WRAP}}}\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
        );
        rows.push((
            "no single-layer check of its Step Environments",
            case(
                &jt,
                &format!(
                    "Model validation error: 1 validation error for JobTemplate\n{}",
                    missing_entry("steps[0] -> dependencies[0] -> environment", "Missing")
                ),
            ),
        ));
        let fixed = jt.replace("  dependencies: [{environment: Missing}]\n", "");
        rows.push(("without the stop, the Step Environments' check", case(&fixed, "Model validation error: 1 validation error for JobTemplate\nsteps[0]:\n\tits Sessions \
             would enter 2 Environments that define wrap hooks (onWrapEnvEnter, onWrapTaskRun, \
             onWrapEnvExit): 'Outer' (stepEnvironments), 'Inner' (stepEnvironments). A Session may \
             have at most one Environment defining wrap hooks (RFC 0008).")));
    }
    create_errs(&rows);
}

// ── A Step that cannot be instantiated ───────────────────────────────

/// §7.4.1: when a Step cannot be instantiated (a `let` binding fails), the
/// other Steps get only step 2.
#[test]
fn an_uninstantiable_step_reports_the_job_templates_own_errors() {
    let mut rows = Vec::new();
    {
        // S0's let binding fails, so S1's unresolved entry (step 3) is not
        // reported, its failing entry enableIf (step 2) is.
        let src = |s1_entry: &str| {
            format!(
                "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}]\n\
                 steps:\n- name: S0\n  let: [\"z = Param.L[5]\"]\n  script: {{actions: {{onRun: \
                 {{command: x}}}}}}\n- name: S1\n  dependencies: [{s1_entry}]\n  script: {{actions: \
                 {{onRun: {{command: x}}}}}}\n"
            )
        };
        rows.push(("an unresolved entry is not reported", case(&src("{environment: Missing}"), "Model validation error: 1 validation error for JobTemplate\nsteps[0] -> let[0]:\n\tInvalid expression in let binding 'z': Index 5 out of bounds for list of length 1\n  z = Param.L[5]\n      ~~~~~~~^~~")));
        rows.push(("another Step's step 2 error is", case(&src("{environment: Missing, enableIf: \"Param.L[4] == 1\"}"), "Model validation error: 2 validation errors for JobTemplate\nsteps[0] -> let[0]:\n\tInvalid expression in let binding 'z': Index 5 out of bounds for list of length 1\n  z = Param.L[5]\n      ~~~~~~~^~~\nsteps[1] -> dependencies[0] -> enableIf:\n\tcould not be evaluated: Index 4 out of bounds for list of length 1\n  Param.L[4] == 1\n  ~~~~~~~^~~")));
    }
    {
        // S0's let binding fails, so the other Steps get only step 2: S1's
        // disabled entry for an ALWAYS Environment (step 4), S2's undeclared
        // key (step 5) and its Step Environment's failing enableIf (step 6)
        // are not reported.
        let jt = format!(
            "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}]\n\
             jobEnvironments:\n- {{name: E, activation: ALWAYS, envParameterDefinitions: \
             [{{name: X, type: STRING, default: d}}], variables: {{V: v}}}}\nsteps:\n\
             - name: S0\n  let: [\"z = Param.L[5]\"]\n  script: {{actions: {{onRun: {{command: x}}}}}}\n\
             - name: S1\n  dependencies: [{{environment: E, enableIf: \"Job.Name == 'no'\"}}]\n  \
             script: {{actions: {{onRun: {{command: x}}}}}}\n\
             - name: S2\n  dependencies: [{{environment: E, enableIf: \"Job.Name == 'J'\", \
             parameters: {{Y: 1}}}}]\n  stepEnvironments: [{{name: SE, enableIf: \"Param.L[4] == 1\", \
             variables: {{V: v}}}}]\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
        );
        rows.push(("the other Steps' steps 4 to 6 are not reported", case(&jt, "Model validation error: 1 validation error for JobTemplate\nsteps[0] -> let[0]:\n\tInvalid expression in let binding 'z': Index 5 out of bounds for list of length 1\n  z = Param.L[5]\n      ~~~~~~~^~~")));
    }
    create_errs(&rows);
}

// ── Caller limits are checked only when there is no other error ──────

/// One limits case: a Job Template, created under the caller limits
/// `limits` by `create_job`, through [`Submission::create_with`] (which
/// also checks each Step's statuses) when `statuses`, and the whole
/// message.
struct Limited {
    jt: String,
    statuses: bool,
    limits: CallerLimits,
    expected: String,
}

/// §7.4.1: the caller limits abort job creation, but only when no other
/// error was found; with an error they are not reported, and the errors
/// are, by either route.
#[test]
fn the_caller_limits_are_checked_only_when_there_is_no_other_error() {
    let tasks = |n| CallerLimits {
        max_task_count: Some(n),
        ..Default::default()
    };
    let size = CallerLimits {
        max_environment_size: Some(20),
        ..Default::default()
    };
    let row = |jt: &str, statuses: bool, limits: CallerLimits, expected: &str| Limited {
        jt: jt.to_string(),
        statuses,
        limits,
        expected: expected.to_string(),
    };
    // Here the other error is a failed entry enableIf (§7.4.1 step 2).
    let entry = |enable_if: &str| {
        format!(
            "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}]\n\
             jobEnvironments:\n- {{name: E, variables: {{V: e}}}}\nsteps:\n- name: S\n  \
             dependencies: [{{environment: E, enableIf: \"{enable_if}\"}}]\n  \
             script: {{actions: {{onRun: {{command: x}}}}}}\n"
        )
    };
    // With ENV_PARAMS the Job Environments are decided in the submission
    // stage, so the caller limits are checked after it: the ALWAYS E's
    // enableIf error, and an unresolved entry's, are reported, not the task
    // count.
    let always = |deps: &str| {
        format!(
            "{HEAD}parameterDefinitions: [{{name: N, type: INT, default: 3}}]\n\
             jobEnvironments:\n- {{name: E, activation: ALWAYS, enableIf: \"Param.N < 2\", \
             variables: {{V: e}}}}\nsteps:\n- name: S\n{deps}  parameterSpace:\n    \
             taskParameterDefinitions: [{{name: T, type: INT, range: \"1-{{{{Param.N}}}}\"}}]\n  \
             script: {{actions: {{onRun: {{command: x}}}}}}\n"
        )
    };
    let not_always =
        |deps: &str| always(deps).replace("activation: ALWAYS, enableIf: \"Param.N < 2\", ", "");
    // No ENV_PARAMS: the errors are the Job
    // Template's own, for JobTemplate, at its own paths, in the order they
    // are found (here every one is a template-validation-style check), and
    // a caller limit only when there is no other error.
    let timeouts = |t: &str| {
        format!(
            "specificationVersion: jobtemplate-2023-09\nextensions: [EXPR, FEATURE_BUNDLE_1]\nname: J\n\
             parameterDefinitions: [{{name: T, type: INT, default: {t}}}]\nsteps:\n- name: S0\n  parameterSpace:\n    \
             taskParameterDefinitions: [{{name: P, type: INT, range: \"1-3\"}}]\n  script: \
             {{actions: {{onRun: {{command: x, timeout: '{{{{Param.T}}}}'}}}}}}\n- name: S1\n  \
             script: {{actions: {{onRun: {{command: x, timeout: '{{{{Param.T}}}}'}}}}}}\n"
        )
    };
    let big_step_environment = |head: &str| {
        format!(
            "{head}steps:\n- name: S\n  stepEnvironments:\n  - {{name: SE, variables: {{V: \
             aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa}}}}\n  script: {{actions: {{onRun: \
             {{command: x}}}}}}\n"
        )
    };
    let se_size = "Model validation error: 1 validation error for Template\nTemplate: Environment 'SE' size (107 bytes) exceeds caller limit of 20 bytes.";
    table(
        &[
            (
                "an entry's failed enableIf, not the task count",
                row(&entry("Param.L[4] == 1"), false, tasks(0), "Model validation error: 1 validation error for JobTemplate\n\
                 steps[0] -> dependencies[0] -> enableIf:\n\tcould not be evaluated: Index 4 out of \
                 bounds for list of length 1\n  Param.L[4] == 1\n  ~~~~~~~^~~"),
            ),
            (
                "an unresolved entry, not the task count",
                row(&not_always("  dependencies: [{environment: Missing}]\n"), false, tasks(2), "Model validation error: 1 validation error for JobTemplate\nsteps[0] -> dependencies[0] -> environment:\n\tnames Environment 'Missing', which is not a jobEnvironments entry of the Job Template, and no Environment Template is attached. The entry is required; set 'required: false' if the Step can run without the Environment (Template Schemas §3.2.1 item 2)."),
            ),
            (
                "the task count after every other check",
                row(&not_always(""), false, tasks(2), "Model validation error: 1 validation error for Template\nTemplate: Total task count (3) exceeds caller limit of 2."),
            ),
            (
                "without ENV_PARAMS, the template's own errors",
                row(&timeouts("0"), true, tasks(2), "Model validation error: 2 validation errors for JobTemplate\nsteps[0] -> script -> actions -> onRun -> timeout:\n\ttimeout must be > 0.\nsteps[1] -> script -> actions -> onRun -> timeout:\n\ttimeout must be > 0."),
            ),
            (
                "without ENV_PARAMS, the task count",
                row(&timeouts("5"), true, tasks(2), "Model validation error: 1 validation error for Template\nTemplate: Total task count (4) exceeds caller limit of 2."),
            ),
            (
                "the Environment size limit applies to Step Environments",
                row(&big_step_environment(HEAD), false, size.clone(), se_size),
            ),
            (
                "the Environment size limit applies to Step Environments without ENV_PARAMS",
                row(&big_step_environment("specificationVersion: jobtemplate-2023-09\nname: J\n"), false, size, se_size),
            ),
        ],
        |row| {
            let jt = job_ok(&row.jt);
            let ctx = template_ctx(&jt).with_caller_limits(row.limits.clone());
            if row.statuses {
                assert_message(Submission::of(jt, &[]).create_with(&ctx), &row.expected);
            } else {
                let values = job_params(&jt, &[]);
                assert_message(openjd_model::create_job(&jt, &values, &ctx), &row.expected);
            }
        },
    );
}
