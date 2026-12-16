// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Resolved-value checks at job creation on an attached Environment
//! Template's Environment: the carried-forward checks a Job Environment
//! gets (see `test_job_creation_resolved_values.rs` and the
//! "Resolved-value checks on carried-forward fields" section of
//! `specs/model/job-creation.md`), each under its own document's profile
//! and the caller's limits, reported at the attachment's paths.
//!
//! Template Schemas §7.4 lists every document of the submission and the
//! Job Parameter values as known at job creation, so a check on an
//! attached Environment's `timeout`, `variables` or `args` that reads
//! only those values is made there (§7.6 rule 6), not on the worker.

use openjd_model::CallerLimits;

use crate::env_params_common::{
    assert_errors, at, attached as submission, env, env_ok, job_ok, template_ctx, Attached,
};

/// A Job Template with no extensions and one Step: nothing in it fails.
const PLAIN_JOB: &str = r#"
specificationVersion: jobtemplate-2023-09
name: Plain
steps:
  - name: Render
    script:
      actions:
        onRun:
          command: python3
          args: ["-c", "print('run')"]
"#;

/// The rfc-services X12 repro: an Environment Template that lists
/// `FEATURE_BUNDLE_1`, whose `onEnter` `timeout` is a Job Parameter that
/// defaults to `0`. The Job Template lists no extension.
const TIMEOUT_ENV: &str = r#"
specificationVersion: environment-2023-09
extensions: [FEATURE_BUNDLE_1]
parameterDefinitions:
  - name: Wait
    type: INT
    default: 0
environment:
  name: Slow
  script:
    actions:
      onEnter:
        command: python3
        args: ["-c", "print('enter')"]
        timeout: "{{ Param.Wait }}"
"#;

/// An Environment Template that lists no extension, whose variable is a
/// Job Parameter.
const VARIABLE_ENV: &str = r#"
specificationVersion: environment-2023-09
parameterDefinitions:
  - name: Big
    type: STRING
environment:
  name: Big
  variables:
    BIG: "{{ Param.Big }}"
"#;

/// An Environment Template whose `onEnter` argument is a Job Parameter.
const ARG_ENV: &str = r#"
specificationVersion: environment-2023-09
parameterDefinitions:
  - name: Arg
    type: STRING
environment:
  name: Args
  script:
    actions:
      onEnter:
        command: echo
        args: ["{{ Param.Arg }}"]
"#;

const TIMEOUT_AT: &str = "env.yaml -> environment -> script -> actions -> onEnter -> timeout";

#[test]
fn an_attached_timeout_that_resolves_to_zero_fails_at_job_creation() {
    // Without the check the Job is created and its Session fails to
    // enter the Environment ("timeout must be a positive integer").
    let s = submission(PLAIN_JOB, &[TIMEOUT_ENV], &[]);
    let err = submission(PLAIN_JOB, &[TIMEOUT_ENV], &[])
        .labelled(&[Some("env.yaml")])
        .create()
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        format!(
            "Model validation error: 1 validation error for Submission\n{}",
            at(TIMEOUT_AT, "timeout must be > 0.")
        )
    );
    // Without a label the attachment is named by its index.
    assert_errors(
        &s.create().unwrap_err().to_string(),
        "Submission",
        &[&at(
            "EnvironmentTemplate[0] -> environment -> script -> actions -> onEnter -> timeout",
            "timeout must be > 0.",
        )],
    );
}

#[test]
fn an_attached_variable_over_2048_characters_fails_at_job_creation() {
    let long = "x".repeat(2049);
    let s = submission(PLAIN_JOB, &[VARIABLE_ENV], &[("Big", &long)]);
    assert_errors(
        &s.create().unwrap_err().to_string(),
        "Submission",
        &[&at(
            "EnvironmentTemplate[0] -> environment -> variables -> BIG",
            "resolves to at least 2049 characters, exceeding the maximum of 2048.",
        )],
    );
}

#[test]
fn an_attached_argument_over_the_caller_limit_fails_at_job_creation() {
    let s = submission(PLAIN_JOB, &[ARG_ENV], &[("Arg", &"A".repeat(200))]);
    let ctx = template_ctx(&s.jt).with_caller_limits(CallerLimits {
        max_resolved_arg_len: Some(100),
        ..Default::default()
    });
    assert_errors(
        &s.create_with(&ctx).unwrap_err().to_string(),
        "Submission",
        &[&at(
            "EnvironmentTemplate[0] -> environment -> script -> actions -> onEnter -> args[0]",
            "resolves to at least 200 characters, exceeding the maximum of 100.",
        )],
    );
    // Without the limit the same value is accepted.
    s.create().unwrap();
}

#[test]
fn attachments_whose_values_pass_the_checks_create_the_job() {
    let s = submission(
        PLAIN_JOB,
        &[TIMEOUT_ENV, VARIABLE_ENV, ARG_ENV],
        &[("Wait", "30"), ("Big", "small"), ("Arg", "a")],
    );
    let ctx = template_ctx(&s.jt).with_caller_limits(CallerLimits {
        max_resolved_arg_len: Some(100),
        ..Default::default()
    });
    let job = s.create_with(&ctx).unwrap();
    let names: Vec<&str> = job
        .job_environments
        .iter()
        .flatten()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(names, ["Slow", "Big", "Args"]);
}

/// An attached Environment's `let` bindings are evaluated when its own
/// document lists `EXPR`, which the Job Template does not, and a binding
/// that fails with the Job Parameter values is reported at its path.
#[test]
fn an_attached_let_binding_is_evaluated_under_its_own_profile() {
    const LET_ENV: &str = r#"
specificationVersion: environment-2023-09
extensions: [EXPR]
parameterDefinitions:
  - name: Divisor
    type: INT
environment:
  name: Share
  script:
    let: ["share = 100 // Param.Divisor"]
    actions:
      onEnter: { command: echo, args: ["{{ share }}"] }
"#;
    let s = submission(PLAIN_JOB, &[LET_ENV], &[("Divisor", "0")]);
    assert_errors(
        &s.create().unwrap_err().to_string(),
        "Submission",
        &[&at(
            "EnvironmentTemplate[0] -> environment -> script -> let[0]",
            "Invalid expression in let binding 'share': Division by zero",
        )],
    );
    submission(PLAIN_JOB, &[LET_ENV], &[("Divisor", "4")])
        .create()
        .unwrap();
}

/// An attached Environment whose checked fields read `Job.EnvNames` is
/// checked with it bound, to the names of every Environment of the Job.
#[test]
fn an_attached_environment_that_reads_job_env_names_is_checked_with_it() {
    const NAMES_ENV: &str = r#"
specificationVersion: environment-2023-09
extensions: [ENV_PARAMS, EXPR]
environment:
  name: Names
  script:
    let: ["count = len(Job.EnvNames)"]
    actions:
      onEnter: { command: echo, args: ["{{ 'A' * (count * 100) }}"] }
"#;
    let s = submission(PLAIN_JOB, &[NAMES_ENV, VARIABLE_ENV], &[("Big", "small")]);
    let limit = |n| {
        template_ctx(&s.jt).with_caller_limits(CallerLimits {
            max_resolved_arg_len: Some(n),
            ..Default::default()
        })
    };
    // Two Environments: the argument is 200 characters.
    assert_errors(
        &s.create_with(&limit(150)).unwrap_err().to_string(),
        "Submission",
        &[&at(
            "EnvironmentTemplate[0] -> environment -> script -> actions -> onEnter -> args[0]",
            "resolves to at least 200 characters, exceeding the maximum of 150.",
        )],
    );
    s.create_with(&limit(200)).unwrap();
}

/// Every attachment's failures are reported with the Job Template's, in
/// one error, in the Job's Environment order: the attachments' carried-forward
/// checks first, in the scheduler's order, then the Job Environments'
/// (`specs/model/job-creation.md`, "Error order").
#[test]
fn attached_failures_follow_the_job_environments_in_attachment_order() {
    const JOB: &str = r#"
specificationVersion: jobtemplate-2023-09
extensions: [FEATURE_BUNDLE_1]
name: J
parameterDefinitions:
  - { name: JobWait, type: INT, default: 0 }
jobEnvironments:
  - name: Own
    script:
      actions:
        onEnter: { command: x, timeout: "{{ Param.JobWait }}" }
steps:
  - name: S
    script: { actions: { onRun: { command: x } } }
"#;
    let long = "x".repeat(3000);
    let s = submission(JOB, &[VARIABLE_ENV, TIMEOUT_ENV], &[("Big", &long)]);
    assert_errors(
        &s.create().unwrap_err().to_string(),
        "Submission",
        &[
            &at(
                "EnvironmentTemplate[0] -> environment -> variables -> BIG",
                "resolves to at least 3000 characters, exceeding the maximum of 2048.",
            ),
            &at(
                "EnvironmentTemplate[1] -> environment -> script -> actions -> onEnter -> timeout",
                "timeout must be > 0.",
            ),
            &at(
                "JobTemplate -> jobEnvironments[0] -> script -> actions -> onEnter -> timeout",
                "timeout must be > 0.",
            ),
        ],
    );
}

/// Every Environment's carried-forward failures come before every literal
/// `default` failure, whatever their documents' order (the Validation key
/// of `specs/model/job-creation.md`, "Error order").
#[test]
fn attached_failures_follow_every_attachments_literal_defaults() {
    // Template validation rejects a literal `default` below its
    // `minValue`, so the second attachment's is edited after decoding.
    let mut below = env_ok(&env(
        "name: Low, envParameterDefinitions: [{name: N, type: INT, minValue: 5, default: 5}]",
    ));
    let one = env_ok(&env(
        "name: One, envParameterDefinitions: [{name: N, type: INT, default: 1}]",
    ))
    .environment
    .env_parameter_definitions
    .unwrap()[0]
        .default
        .clone();
    below
        .environment
        .env_parameter_definitions
        .as_mut()
        .unwrap()[0]
        .default = one;
    let s = Attached::of(job_ok(PLAIN_JOB), vec![below, env_ok(TIMEOUT_ENV)], &[]);
    assert_errors(
        &s.create().unwrap_err().to_string(),
        "Submission",
        &[
            &at(
                "EnvironmentTemplate[1] -> environment -> script -> actions -> onEnter -> timeout",
                "timeout must be > 0.",
            ),
            &at(
                "EnvironmentTemplate[0] -> environment -> envParameterDefinitions[0] -> default",
                "Parameter 'N': value 1 is less than minimum 5",
            ),
        ],
    );
}

/// A Step whose `let` binding fails cannot be instantiated, so only the
/// Validation errors and §7.4.1 step 2's are reported: the attachments'
/// carried-forward checks, made before any Step, and the binding's
/// (`specs/model/job-creation.md`, "Error order").
#[test]
fn a_failing_step_let_binding_keeps_the_attached_checks() {
    const JOB: &str = r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: J
parameterDefinitions:
  - { name: Z, type: INT }
steps:
  - name: S
    let: ["r = 1 // Param.Z"]
    script: { actions: { onRun: { command: x, args: ["{{ r }}"] } } }
"#;
    let s = submission(JOB, &[TIMEOUT_ENV], &[("Z", "0")]);
    assert_errors(
        &s.create().unwrap_err().to_string(),
        "Submission",
        &[
            &at(
                "EnvironmentTemplate[0] -> environment -> script -> actions -> onEnter -> timeout",
                "timeout must be > 0.",
            ),
            &at(
                "JobTemplate -> steps[0] -> let[0]",
                "Invalid expression in let binding 'r': Division by zero",
            ),
        ],
    );
}
