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
//! Job creation takes §7.4.1's steps 2–7 for each Step, then the
//! single-layer rule of step 7, and reports every error in one
//! `ModelValidation` for `JobTemplate`: the template-validation-style checks
//! first, then by §7.4.1 step, then by Step, then by the Environment's
//! place in the Job's Environment order (an entry's error of steps 2–4 by
//! its place in the Step's `dependencies`). A Step with an error from steps
//! 1–4 gets no checks from steps 5–7; the other Steps do.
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
use openjd_model::template::{EnvironmentParameterValue, JobTemplate};
use openjd_model::{CallerLimits, ModelError};

use crate::env_params_common::{
    assert_message, at, attached, env, env_ok, job_ok, job_params, missing_entry,
    missing_parameters_message, submission, table, template_ctx, Submission, HEAD, WRAP,
};

/// Create the Job from `jt_src` with Job Parameter values `params`.
fn create(jt_src: &str, params: &[(&str, &str)]) -> Result<Job, ModelError> {
    let sub = submission(jt_src, params);
    let result = sub.create();
    // Every error order test is also a test of a Job Template without
    // ENV_PARAMS: the one-pass order applies to every Job Template, so with
    // ENV_PARAMS removed in code the template's errors are the same.
    // A disabled entry for an ALWAYS Environment is a step 4 error only with
    // ENV_PARAMS: without it the entry has no effect (§4 item 4). Likewise
    // an Environment's own enableIf is read only with ENV_PARAMS: without it
    // every Job Environment behaves as ALWAYS with no enableIf (§4 item 4),
    // so it gives no step 6 error, and with no hostRequirements (§4), so it
    // gives no step 8 error. So for a template with any of these, the twin
    // reports every other error, in the same order, and none of these; the
    // Step the entry is in may then report later checks that its step 4
    // error stopped.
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
            let declines = |b: &String| {
                b.contains("would decline Environment")
                    || (b.starts_with("jobEnvironments[")
                        && (b.contains("] -> enableIf:") || b.contains("] -> hostRequirements")))
                    || b.contains("no host can satisfy the combined host requirements")
            };
            if blocks(&e.to_string()).iter().any(declines) {
                let twin = blocks(twin.as_deref().unwrap_or(""));
                assert!(
                    !twin.iter().any(declines),
                    "the same Job Template without ENV_PARAMS reports a step 4, 6 or 8 error: {twin:?}"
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

/// A literal INT `default` of 1, to edit into a decoded template.
fn one() -> Option<EnvironmentParameterValue> {
    env_ok(&env(
        "name: O, envParameterDefinitions: [{name: N, type: INT, default: 1}]",
    ))
    .environment
    .env_parameter_definitions
    .unwrap()[0]
        .default
        .clone()
}

/// A Job Template with the Job Environments R (P INT, at least 5) and F
/// (Q, with a default), the Job Parameters N (1), T (true) and B
/// (false), and Steps S0 (`s0`, YAML lines) and S1 (`s1`). An entry
/// `{environment: R, parameters: {P: "{{Param.N}}"}}` fails at §7.4.1
/// step 7.
fn s0_s1(s0: &str, s1: &str) -> String {
    format!(
        "{HEAD}parameterDefinitions: [{{name: N, type: INT, default: 1}}, {{name: T, type: BOOL, \
         default: true}}, {{name: B, type: BOOL, default: false}}]\njobEnvironments:\n\
         - {{name: R, activation: ON_REQUEST, envParameterDefinitions: [{{name: P, type: INT, \
         minValue: 5}}], variables: {{V: r}}}}\n- {{name: F, activation: ON_REQUEST, \
         envParameterDefinitions: [{{name: Q, type: INT, default: 1}}], variables: {{V: f}}}}\n\
         - {{name: A, activation: ALWAYS, variables: {{V: a}}}}\nsteps:\n- name: S0\n{s0}  script: \
         {{actions: {{onRun: {{command: x}}}}}}\n- name: S1\n{s1}  script: {{actions: {{onRun: \
         {{command: x}}}}}}\n"
    )
}

const R_BAD: &str = "{environment: R, parameters: {P: \"{{Param.N}}\"}}";

// ── The template-validation-style checks come first ──────────────────

/// Job Parameters L, Root and Base; Step S0's entry for R has an
/// `enableIf` that fails (§7.4.1 step 2), and Step S1's entry value reads
/// its `let` binding, evaluated once with POSIX semantics. With Job
/// Parameter values `params`.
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
/// submission, possibly of an edited template, and the whole message its
/// job creation fails with.
type Edited = (fn() -> Submission, &'static str);

/// The template-validation-style checks come before every §7.4.1 step's
/// errors, in the order they are made: the Job Environments'
/// carried-forward checks, then their literal `default`s, then each Step's
/// carried-forward checks. A Step whose `let` binding fails gives its error,
/// and the other Steps only their step 2 errors. Decode rejects a literal
/// default that fails its definition, so the rows that need one edit
/// decoded templates.
#[test]
fn the_template_validation_style_checks_come_first() {
    let rows: [(&str, Edited); 3] = [
        (
            // J's N defaults to 1. S's entry for J has an enableIf that
            // reads Job.Name, so template validation leaves J to job
            // creation.
            "the Job Template's default, then step 5",
            (
                || {
                    let mut jt = job_ok(&format!(
                        "{HEAD}jobEnvironments:\n- {{name: J, envParameterDefinitions: [{{name: N, \
                         type: INT, minValue: 5, default: 5}}, {{name: P, type: STRING}}], \
                         variables: {{V: j}}}}\n{}",
                        "steps:\n- name: S\n  dependencies: [{environment: J, enableIf: \
                         \"Job.Name == 'J'\"}]\n  script: {actions: {onRun: {command: x}}}\n"
                    ));
                    jt.job_environments.as_mut().unwrap()[0]
                        .env_parameter_definitions
                        .as_mut()
                        .unwrap()[0]
                        .default = one();
                    Submission::of(jt, &[])
                },
                "Model validation error: 2 validation errors for JobTemplate\njobEnvironments[0] -> envParameterDefinitions[0] -> default:\n\tParameter 'N': value 1 is less than minimum 5\nsteps[0]:\n\tStep 'S' does not supply required parameter 'P' of Environment 'J'. In an 'environment:' dependency, a Step must supply every parameter without a default of each Environment that applies to it (every jobEnvironments entry with activation ALWAYS, each one with activation BY_DEFAULT that the Step does not decline, and each one with activation ON_REQUEST that the Step requests; Template Schemas §3.2 constraint 7), whatever that Environment's own enableIf is.",
            ),
        ),
        (
            // J's variable and S's command read Param.L[4]; J's N default
            // is edited to 1.
            "in the order they are made",
            (
                || {
                    let mut jt = job_ok(&format!(
                        "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: \
                         [1]}}]\njobEnvironments:\n- {{name: J, envParameterDefinitions: [{{name: \
                         N, type: INT, minValue: 5, default: 5}}], variables: {{V: \
                         \"{{{{Param.L[4]}}}}\"}}}}\nsteps:\n- name: S\n  script: {{actions: \
                         {{onRun: {{command: \"{{{{Param.L[4]}}}}\"}}}}}}\n"
                    ));
                    jt.job_environments.as_mut().unwrap()[0]
                        .env_parameter_definitions
                        .as_mut()
                        .unwrap()[0]
                        .default = one();
                    Submission::of(jt, &[])
                },
                "Model validation error: 3 validation errors for JobTemplate\njobEnvironments[0] -> variables -> V:\n\tFailed to parse interpolation expression at [0, 14]. Index 4 out of bounds for list of length 1\n  Param.L[4]\n  ~~~~~~~^~~\njobEnvironments[0] -> envParameterDefinitions[0] -> default:\n\tParameter 'N': value 1 is less than minimum 5\nsteps[0] -> script -> actions -> onRun -> command:\n\tFailed to parse interpolation expression at [0, 14]. Index 4 out of bounds for list of length 1\n  Param.L[4]\n  ~~~~~~~^~~",
            ),
        ),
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
    {
        // Step A misses Seats (§7.4.1 step 5; its entry's enableIf is an
        // expression, so template validation leaves it to job creation); Step B
        // names Missing (step 3). Both are reported, B's first: by step before
        // Step order. B misses Seats too, which is not reported: the step 3
        // error stops B after step 4.
        let jt = format!(
            "{HEAD}parameterDefinitions: [{{name: UseLic, type: BOOL, default: true}}]\n\
             jobEnvironments:\n- {{name: Lic, activation: ON_REQUEST, envParameterDefinitions: \
             [{{name: Seats, type: INT}}], variables: {{V: v}}}}\nsteps:\n\
             - name: A\n  dependencies: [{{environment: Lic, enableIf: \"Param.UseLic\"}}]\n  \
             script: {{actions: {{onRun: {{command: x}}}}}}\n\
             - name: B\n  dependencies: [{{environment: Missing}}, {{environment: Lic, enableIf: \
             \"Param.UseLic\"}}]\n  \
             script: {{actions: {{onRun: {{command: x}}}}}}\n"
        );
        rows.push((
            "a step 3 error before another Step's step 5 error",
            case(
                &jt,
                &format!(
                    "Model validation error: 2 validation errors for JobTemplate\n{}\n{}",
                    missing_entry("steps[1] -> dependencies[0] -> environment", "Missing"),
                    at(
                        "steps[0]",
                        &missing_parameters_message("A", "'Seats' of Environment 'Lic'")
                    )
                ),
            ),
        ));
    }
    {
        // In one Step: a carried-forward check of its script (template-
        // validation style), an undeclared key and a missing value (both step
        // 5, at J's place, the key found first), and a failed enableIf (step
        // 6). J's enableIf does not read the missing P, so it is evaluated.
        let jt = format!(
            "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}, {{name: B, \
             type: BOOL, default: true}}]\n\
             jobEnvironments:\n\
             - {{name: J, envParameterDefinitions: [{{name: P, type: STRING}}], enableIf: \
             \"Param.L[4] == 1\", variables: {{V: j}}}}\nsteps:\n\
             - name: S\n  dependencies: [{{environment: J, enableIf: \"Param.B\", parameters: \
             {{Z: 1}}}}]\n  script: {{actions: {{onRun: {{command: x, args: \
             ['{{{{Param.L[4]}}}}']}}}}}}\n"
        );
        rows.push(("stages within one Step", case(&jt, "Model validation error: 4 validation errors for JobTemplate\nsteps[0] -> script -> actions -> onRun -> args[0]:\n\tFailed to parse interpolation expression at [0, 14]. Index 4 out of bounds for list of length 1\n  Param.L[4]\n  ~~~~~~~^~~\nsteps[0] -> dependencies[0] -> parameters -> Z:\n\tStep 'S' supplies parameter 'Z' to Environment 'J', which declares no such parameter. Declared: P.\nsteps[0]:\n\tStep 'S' does not supply required parameter 'P' of Environment 'J'. In an 'environment:' dependency, a Step must supply every parameter without a default of each Environment that applies to it (every jobEnvironments entry with activation ALWAYS, each one with activation BY_DEFAULT that the Step does not decline, and each one with activation ON_REQUEST that the Step requests; Template Schemas §3.2 constraint 7), whatever that Environment's own enableIf is.\njobEnvironments[0] -> enableIf:\n\tcould not be evaluated: Index 4 out of bounds for list of length 1. Evaluated for Step 'S'.\n  Param.L[4] == 1\n  ~~~~~~~^~~")));
    }
    create_errs(&rows);
}

// ── Step 8: host requirements ───────────────────────────────────────

/// Step 8's errors, an Environment's `hostRequirements` that fail to
/// resolve and a combination's conflict, come after every Step's errors of
/// the earlier steps, by Step, then by the Environment's place; one shared
/// by Steps with equal values is reported once, under the first.
#[test]
fn step_8_errors_come_last_by_step_then_by_environment() {
    let mut rows: Vec<(&str, Case)> = Vec::new();
    {
        // S0 has two wrapping Step Environments (the second's enableIf is an
        // expression) and a conflict with E's requirement; S1 misses P of the
        // ON_REQUEST Q it requests, and E1's requirement fails to resolve for
        // it. By §7.4.1 step, then Step: S1's missing P (step 5), S0's single
        // layer error (step 7), then S0's conflict and S1's requirement (step
        // 8).
        let jt =
            "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, WRAP_ACTIONS, \
                  EXPR, FEATURE_BUNDLE_1]\nname: J\n\
                  parameterDefinitions: [{name: L, type: 'LIST[INT]', default: [1]}, {name: B, \
                  type: BOOL, default: true}]\n\
                  jobEnvironments:\n\
                  - {name: E, hostRequirements: {amounts: [{name: amount.custom, min: 4}]}, \
                  variables: {V: e}}\n\
                  - {name: Q, activation: ON_REQUEST, envParameterDefinitions: [{name: P, type: \
                  STRING}], variables: {V: q}}\n\
                  - {name: E1, activation: ON_REQUEST, hostRequirements: {amounts: [{name: \
                  amount.other, min: \"{{Param.L[4]}}\"}]}, variables: {V: e1}}\nsteps:\n\
                  - name: S0\n  hostRequirements: {amounts: [{name: amount.custom, max: 2}]}\n  \
                  stepEnvironments:\n  - {name: W1, script: {actions: {onWrapEnvEnter: {command: x}, \
                  onWrapTaskRun: {command: x}, onWrapEnvExit: {command: x}}}}\n  - {name: W2, \
                  enableIf: \"Job.Name == 'J'\", script: {actions: {onWrapEnvEnter: {command: x}, \
                  onWrapTaskRun: {command: x}, onWrapEnvExit: {command: x}}}}\n  script: {actions: \
                  {onRun: {command: x}}}\n\
                  - name: S1\n  dependencies: [{environment: Q, enableIf: \"Param.B\"}, \
                  {environment: E1}]\n  hostRequirements: {amounts: [{name: amount.custom, max: \
                  9}]}\n  script: {actions: {onRun: {command: x}}}\n";
        rows.push(("the single-layer and conflict errors under their Step", case(jt, "Model validation error: 4 validation errors for JobTemplate\nsteps[1]:\n\tStep 'S1' does not supply required parameter 'P' of Environment 'Q'. In an 'environment:' dependency, a Step must supply every parameter without a default of each Environment that applies to it (every jobEnvironments entry with activation ALWAYS, each one with activation BY_DEFAULT that the Step does not decline, and each one with activation ON_REQUEST that the Step requests; Template Schemas §3.2 constraint 7), whatever that Environment's own enableIf is.\nsteps[0]:\n\tits Sessions would enter 2 Environments that define wrap hooks (onWrapEnvEnter, onWrapTaskRun, onWrapEnvExit): 'W1' (stepEnvironments), 'W2' (stepEnvironments). A Session may have at most one Environment defining wrap hooks (RFC 0008).\nsteps[0]:\n\tStep 'S0': no host can satisfy the combined host requirements for amount 'amount.custom': jobEnvironments[0] -> hostRequirements (Environment 'E') requires min 4, and steps[0] -> hostRequirements requires max 2. Template Schemas §3.3.3.\njobEnvironments[2] -> hostRequirements -> amounts[0] -> min:\n\tFormat string error: hostRequirements amount min: Index 4 out of bounds for list of length 1. Resolved for Step 'S1'.\n  Param.L[4]\n  ~~~~~~~^~~")));
    }
    {
        // In Step S: J's value below its minimum (step 7, at J's place), the
        // single-layer rule over W1 and W2 (step 7, after the Environments),
        // and H's requirements failing to resolve (step 8).
        let jt = "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, WRAP_ACTIONS, \
                  EXPR, FEATURE_BUNDLE_1]\nname: J\n\
                  parameterDefinitions: [{name: L, type: 'LIST[INT]', default: [1]}]\n\
                  jobEnvironments:\n\
                  - {name: W1, script: {actions: {onWrapEnvEnter: {command: x}, onWrapTaskRun: \
                  {command: x}, onWrapEnvExit: {command: x}}}}\n\
                  - {name: W2, enableIf: \"Job.Name == 'J'\", script: {actions: {onWrapEnvEnter: \
                  {command: x}, onWrapTaskRun: {command: x}, onWrapEnvExit: {command: x}}}}\n\
                  - {name: J, envParameterDefinitions: [{name: N, type: INT, minValue: 5}], variables: \
                  {V: j}}\n\
                  - {name: H, hostRequirements: {amounts: [{name: amount.custom, min: \
                  \"{{Param.L[4]}}\"}]}, variables: {V: h}}\nsteps:\n\
                  - name: S\n  dependencies: [{environment: J, parameters: {N: \"{{Param.L[0]}}\"}}]\n  \
                  script: {actions: {onRun: {command: x}}}\n";
        rows.push(("the single-layer rule after the Step's values, before step 8", case(jt, "Model validation error: 3 validation errors for JobTemplate\nsteps[0] -> dependencies[0] -> parameters -> N:\n\tParameter 'N': value 1 is less than minimum 5\nsteps[0]:\n\tits Sessions would enter 2 Environments that define wrap hooks (onWrapEnvEnter, onWrapTaskRun, onWrapEnvExit): 'W1', 'W2'. A Session may have at most one Environment defining wrap hooks (RFC 0008).\njobEnvironments[3] -> hostRequirements -> amounts[0] -> min:\n\tFormat string error: hostRequirements amount min: Index 4 out of bounds for list of length 1. Resolved for Step 'S'.\n  Param.L[4]\n  ~~~~~~~^~~")));
    }
    {
        // E1's requirements fail to resolve, for S0 and S1 alike (one error,
        // filed under S0); E0's conflict with each Step's own. S0's errors, then
        // S1's.
        let jt = String::from(
            "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
             FEATURE_BUNDLE_1]\nname: J\n\
             parameterDefinitions: [{name: L, type: 'LIST[INT]', default: [1]}]\n\
             jobEnvironments:\n\
             - {name: E0, hostRequirements: {amounts: [{name: amount.custom, min: 4}]}, \
             variables: {V: a}}\n\
             - {name: E1, hostRequirements: {amounts: [{name: amount.other, min: \
             \"{{Param.L[4]}}\"}]}, variables: {V: b}}\nsteps:\n\
             - name: S0\n  hostRequirements: {amounts: [{name: amount.custom, max: 2}]}\n  \
             script: {actions: {onRun: {command: x}}}\n\
             - name: S1\n  hostRequirements: {amounts: [{name: amount.custom, max: 2}]}\n  \
             script: {actions: {onRun: {command: x}}}\n",
        );
        rows.push(("step 8 by Step, then Environment", case(&jt, "Model validation error: 3 validation errors for JobTemplate\njobEnvironments[1] -> hostRequirements -> amounts[0] -> min:\n\tFormat string error: hostRequirements amount min: Index 4 out of bounds for list of length 1. Resolved for Steps 'S0' and 'S1'.\n  Param.L[4]\n  ~~~~~~~^~~\nsteps[0]:\n\tStep 'S0': no host can satisfy the combined host requirements for amount 'amount.custom': jobEnvironments[0] -> hostRequirements (Environment 'E0') requires min 4, and steps[0] -> hostRequirements requires max 2. Template Schemas §3.3.3.\nsteps[1]:\n\tStep 'S1': no host can satisfy the combined host requirements for amount 'amount.custom': jobEnvironments[0] -> hostRequirements (Environment 'E0') requires min 4, and steps[1] -> hostRequirements requires max 2. Template Schemas §3.3.3.")));
    }
    create_errs(&rows);
}

/// §7.4.1 step 8 within one Step, by the Environment's place in the Job's
/// order, whichever check files the error. In exclusiveGroup `g` the Step
/// requests W, X and Z, so W, the earliest, supersedes the other two (step
/// 6). X's requirements are checked with the values the Step gives it, which
/// leave N unresolved (a superseded Environment's partial check), and Z's
/// resolve with no parameters; both fail on `1 // 0` for `Q = 1`. X's error
/// comes before Z's, as X comes before Z in the Job's order: with W and X
/// `jobEnvironments` entries, and with W and X attached in that order.
#[test]
fn step_8_errors_follow_the_environment_order_for_a_superseded_environment() {
    const FAILING: &str = "hostRequirements: {amounts: [{name: amount.worker.gpu, min: \"{{ 1 // \
                           (Param.Q - 1) }}\"}]}";
    const W: &str = "name: W, activation: ON_REQUEST, exclusiveGroup: g";
    let x = format!(
        "name: X, activation: ON_REQUEST, exclusiveGroup: g, envParameterDefinitions: [{{name: N, \
         type: INT}}], {FAILING}"
    );
    let z = format!("name: Z, activation: ON_REQUEST, exclusiveGroup: g, {FAILING}");
    let head = "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
                FEATURE_BUNDLE_1]\nname: J\nparameterDefinitions: [{name: Q, type: INT, default: \
                1}]\n";
    let entry = |body: &str| format!("- {{{body}, variables: {{V: v}}}}\n");
    let step =
        "steps:\n- name: S\n  dependencies: [{environment: W}, {environment: X, parameters: \
                {N: abc}}, {environment: Z}]\n  script: {actions: {onRun: {command: x}}}\n";
    let error = |path: &str| {
        format!(
            "{path} -> hostRequirements -> amounts[0] -> min:\n\tFormat string error: \
             hostRequirements amount min: Division by zero. Resolved for Step 'S'.\n  \
             1 // (Param.Q - 1)\n  ~~^~~~~~~~~~~~~~~~"
        )
    };
    // W, X and Z jobEnvironments entries: X at index 1, Z at 2.
    let jt = format!(
        "{head}jobEnvironments:\n{}{}{}{step}",
        entry(W),
        entry(&x),
        entry(&z)
    );
    assert_message(
        submission(&jt, &[]).create(),
        &format!(
            "Model validation error: 2 validation errors for JobTemplate\n{}\n{}",
            error("jobEnvironments[1]"),
            error("jobEnvironments[2]")
        ),
    );
    // W and X attached: X at index 1, Z at 2 (jobEnvironments[0]).
    let et = |body: &str| {
        format!(
            "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR, \
             FEATURE_BUNDLE_1]\nparameterDefinitions: [{{name: Q, type: INT}}]\nenvironment: \
             {{{body}, variables: {{V: v}}}}\n"
        )
    };
    let jt = format!("{head}jobEnvironments:\n{}{step}", entry(&z));
    assert_message(
        attached(&jt, &[&et(W), &et(&x)], &[]).create(),
        &format!(
            "Model validation error: 2 validation errors for Submission\n{}\n{}",
            error("EnvironmentTemplate[1] -> environment"),
            error("JobTemplate -> jobEnvironments[0]")
        ),
    );
}

// ── Within a step: the Job's Environment order, then the entry index ───

/// Within a §7.4.1 step, a Step's errors follow the Job's Environment
/// order (Template Schemas §1.1 item 7), whatever the order they were found
/// in, and an error naming several Environments is filed at the first. A
/// Step's entry errors (steps 2–4) follow the entries' order in its
/// `dependencies`.
#[test]
fn within_a_step_errors_follow_the_environment_order_then_the_entry_order() {
    let mut rows = Vec::new();
    {
        // R2's entry comes first, but R1 comes first in the Job's order: the
        // step 7 value errors follow the Job's order.
        let r = |name: &str| {
            format!(
                "- {{name: {name}, activation: ON_REQUEST, envParameterDefinitions: [{{name: X, type: \
                 INT, minValue: 5}}], variables: {{V: r}}}}\n"
            )
        };
        let jt = format!(
            "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}]\n\
             jobEnvironments:\n{}{}steps:\n- name: S0\n  dependencies: [{{environment: R2, \
             parameters: {{X: \"{{{{Param.L[0]}}}}\"}}}}, {{environment: R1, parameters: {{X: \
             \"{{{{Param.L[0]}}}}\"}}}}]\n  script: {{actions: {{onRun: {{command: x}}}}}}\n",
            r("R1"),
            r("R2")
        );
        rows.push(("step 7 by Environment order, not entry order", case(&jt, "Model validation error: 2 validation errors for JobTemplate\nsteps[0] -> dependencies[1] -> parameters -> X:\n\tParameter 'X': value 1 is less than minimum 5\nsteps[0] -> dependencies[0] -> parameters -> X:\n\tParameter 'X': value 1 is less than minimum 5")));
    }
    {
        // J0 misses P; J1 misses Q, has an undeclared key Z (step 5, at J1's
        // place) and R below its minimum (step 7). The constraint 7 error
        // (step 5) names J0 first, so it is filed at J0 and precedes J1's key.
        // S's entries have an enableIf that reads a Job Parameter, so
        // template validation leaves both to job creation.
        let jt = format!(
            "{HEAD}parameterDefinitions: [{{name: B, type: BOOL, default: true}}]\n\
             jobEnvironments:\n\
             - {{name: J0, envParameterDefinitions: [{{name: P, type: STRING}}], variables: {{V: \
             a}}}}\n\
             - {{name: J1, envParameterDefinitions: [{{name: Q, type: STRING}}, {{name: R, type: \
             INT, minValue: 5}}], variables: {{V: b}}}}\nsteps:\n- name: S\n  \
             dependencies: [{{environment: J1, enableIf: \"Param.B\", parameters: {{R: 1, Z: 1}}}}, \
             {{environment: J0, enableIf: \"Param.B\"}}]\n  \
             script: {{actions: {{onRun: {{command: x}}}}}}\n"
        );
        rows.push(("the Job Environments' constraint 7 at its first Environment", case(&jt, "Model validation error: 3 validation errors for JobTemplate\nsteps[0]:\n\tStep 'S' does not supply required parameters 'P' of Environment 'J0'; 'Q' of Environment 'J1'. In an 'environment:' dependency, a Step must supply every parameter without a default of each Environment that applies to it (every jobEnvironments entry with activation ALWAYS, each one with activation BY_DEFAULT that the Step does not decline, and each one with activation ON_REQUEST that the Step requests; Template Schemas §3.2 constraint 7), whatever that Environment's own enableIf is.\nsteps[0] -> dependencies[0] -> parameters -> Z:\n\tStep 'S' supplies parameter 'Z' to Environment 'J1', which declares no such parameter. Declared: Q, R.\nsteps[0] -> dependencies[0] -> parameters -> R:\n\tParameter 'R': value 1 is less than minimum 5")));
    }
    create_errs(&rows);
}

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
    assert_message(openjd_model::create_job(&jt, &[], &values, &template_ctx(&jt)), "Model validation error: 3 validation errors for JobTemplate\nsteps[0] -> dependencies[1] -> enableIf:\n\tcould not be evaluated: Index 4 out of bounds for list of length 1\n  Param.L[4] == 1\n  ~~~~~~~^~~\nsteps[0] -> dependencies[2] -> environment:\n\tduplicate environment dependency 'E'.\nsteps[0] -> dependencies[3] -> enableIf:\n\tcould not be evaluated: Index 4 out of bounds for list of length 1\n  Param.L[4] == 1\n  ~~~~~~~^~~");
}

// ── An error of steps 2 to 4 stops its Step, and only its Step ───────

/// §7.4.1: a Step with an error from steps 1–4 gets no checks from steps 5
/// and 7, such as its values and the single-layer rule, and loses the
/// step 5 errors found before the stop; the other Steps keep theirs.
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
        // S has an undeclared key Q (step 5) and names Missing (step 3);
        // the step 3 error stops S, so Q is not reported.
        let jt = format!(
            "{HEAD}parameterDefinitions: [{{name: B, type: BOOL, default: true}}]\n\
             jobEnvironments:\n- {{name: A, envParameterDefinitions: [{{name: P, type: STRING, \
             default: p}}], variables: {{V: a}}}}\nsteps:\n- name: S\n  dependencies: \
             [{{environment: A, enableIf: \"Param.B\", parameters: {{Q: 2}}}}, {{environment: \
             Missing}}]\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
        );
        rows.push(("a stopped Step's undeclared keys are not reported", case(&jt, "Model validation error: 1 validation error for JobTemplate\nsteps[0] -> dependencies[1] -> environment:\n\tnames Environment 'Missing', which is not a jobEnvironments entry of the Job Template, and no Environment Template is attached. The entry is required; set 'required: false' if the Step can run without the Environment (Template Schemas §3.2.1 item 2).")));
    }
    {
        // specs/model/job-creation.md's example: Lic's Seats has no default
        // and S supplies none (step 5), but the entry naming Missing (step 3)
        // stops S, so only that is reported; without it, the Seats error.
        let jt = format!(
            "{HEAD}parameterDefinitions: [{{name: UseLic, type: BOOL, default: true}}]\n\
             jobEnvironments:\n- {{name: Lic, envParameterDefinitions: [{{name: Seats, type: \
             INT}}], variables: {{V: v}}}}\nsteps:\n- name: S\n  dependencies: [{{environment: \
             Lic, enableIf: \"Param.UseLic\"}}, {{environment: Missing}}]\n  script: {{actions: \
             {{onRun: {{command: x}}}}}}\n"
        );
        rows.push(("the spec's example: the step 3 error alone", case(&jt, "Model validation error: 1 validation error for JobTemplate\nsteps[0] -> dependencies[1] -> environment:\n\tnames Environment 'Missing', which is not a jobEnvironments entry of the Job Template, and no Environment Template is attached. The entry is required; set 'required: false' if the Step can run without the Environment (Template Schemas §3.2.1 item 2).")));
        let fixed = jt.replace(", {environment: Missing}", "");
        rows.push(("the spec's example without the step 3 error", case(&fixed, "Model validation error: 1 validation error for JobTemplate\nsteps[0]:\n\tStep 'S' does not supply required parameter 'Seats' of Environment 'Lic'. In an 'environment:' dependency, a Step must supply every parameter without a default of each Environment that applies to it (every jobEnvironments entry with activation ALWAYS, each one with activation BY_DEFAULT that the Step does not decline, and each one with activation ON_REQUEST that the Step requests; Template Schemas §3.2 constraint 7), whatever that Environment's own enableIf is.")));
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

#[test]
fn a_later_steps_step_2_to_4_error_stops_that_step_not_the_first() {
    // S0's only error is its R value (step 7). S1 has an error from one of
    // steps 1–4 and its own R value: S1 is stopped, S0 is not.
    let s0 = format!("  dependencies: [{R_BAD}]\n");
    // Step 4: S1's entry for the ALWAYS A is disabled.
    let jt = s0_s1(
        &s0,
        &format!("  dependencies: [{{environment: A, enableIf: \"Param.B\"}}, {R_BAD}]\n"),
    );
    create_err(&jt, &[], "Model validation error: 2 validation errors for JobTemplate\nsteps[1] -> dependencies[0] -> enableIf:\n\tis false, so Step 'S1' would decline Environment 'A', whose activation is ALWAYS: no Step can leave out an ALWAYS Environment (Template Schemas §3.2 item 3.2).\nsteps[0] -> dependencies[0] -> parameters -> P:\n\tParameter 'P': value 1 is less than minimum 5");
    // Step 3: S1's enabled, required entry names no Environment.
    let jt = s0_s1(
        &s0,
        &format!("  dependencies: [{{environment: Missing}}, {R_BAD}]\n"),
    );
    create_err(&jt, &[], &format!("Model validation error: 2 validation errors for JobTemplate\n{}\nsteps[0] -> dependencies[0] -> parameters -> P:\n\tParameter 'P': value 1 is less than minimum 5", missing_entry("steps[1] -> dependencies[0] -> environment", "Missing")));
    // Step 2: S1 has a duplicate entry (a template edited after decoding).
    let mut jt = job_ok(&s0_s1(
        &s0,
        &format!("  dependencies: [{R_BAD}, {{environment: F}}]\n"),
    ));
    let deps = jt.steps[1].dependencies.as_mut().unwrap();
    let f = deps[1].clone();
    deps.push(f);
    let values = job_params(&jt, &[]);
    assert_message(openjd_model::create_job(&jt, &[], &values, &template_ctx(&jt)), "Model validation error: 2 validation errors for JobTemplate\nsteps[1] -> dependencies[2] -> environment:\n\tduplicate environment dependency 'F'.\nsteps[0] -> dependencies[0] -> parameters -> P:\n\tParameter 'P': value 1 is less than minimum 5");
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
                assert_message(openjd_model::create_job(&jt, &[], &values, &ctx), &row.expected);
            }
        },
    );
}
