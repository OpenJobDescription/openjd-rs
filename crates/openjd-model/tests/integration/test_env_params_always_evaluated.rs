// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: job creation always evaluates an Environment's own
//! `enableIf` (Template Schemas §4 items 6 and 7, §7.4.1 step 6).
//!
//! - For a Step for which the Environment is superseded, the `enableIf` is
//!   evaluated with the Step's effective values, and a value that fails to
//!   resolve or does not convert is `unresolved[T]`; a missing value is
//!   still a constraint 7 error (`test_env_params_exclusive_group.rs`).
//! - An `enableIf` that no Step evaluates, whatever the reason, is
//!   evaluated once for the Job, with every `Env.Param.*` and
//!   `Env.RawParam.*` unresolved (defaults unused), and for a Step
//!   Environment its Step's `let` bindings too. An error is reported only
//!   where it holds whatever those values are.

use openjd_model::CallerLimits;

use crate::env_params_common::{
    assert_errors, assert_message, at, create, create_err, create_ok, job_ok, limits,
    missing_parameters_message, Submission, HEAD, RUN, STEP,
};

/// The note on an error of an Environment's `enableIf` evaluated for the Job.
const ENABLE_IF_NOTE: &str = "Evaluated once for the Job, since no Step evaluated it, with every \
                              Env.Param.* and Env.RawParam.* unresolved.";

/// The note on an error of a Step Environment's `enableIf` evaluated for the Job.
const STEP_ENABLE_IF_NOTE: &str = "Evaluated once for the Job, since the Step has an earlier \
                                   error, with the Step's let bindings unresolved.";

/// The error at `path -> enableIf` of a division by zero, with `note`.
fn division_error(path: &str, note: &str) -> String {
    format!("{path} -> enableIf:\n\tcould not be evaluated: Division by zero. {note}")
}

/// The required entry at `steps[s] -> dependencies[0]` that names `Missing`.
fn missing_entry(s: usize) -> String {
    format!(
        "steps[{s}] -> dependencies[0] -> environment:\n\tnames Environment 'Missing', which is \
         not a jobEnvironments entry of the Job Template, and no Environment Template is \
         attached. The entry is required; set 'required: false' if the Step can run without \
         the Environment (Template Schemas §3.2.1 item 2)."
    )
}

/// An `enableIf` that no Step evaluates is evaluated once for the Job, with
/// the Job Parameters concrete and every Environment parameter unresolved,
/// its default unused: an `ON_REQUEST` one no Step requests, a `BY_DEFAULT`
/// one every Step declines, and one whose value it reads is missing. Where
/// some Step evaluates it, it is not evaluated again. Template validation
/// does not know the Job Parameters, so it reports none of these.
#[test]
fn an_enable_if_no_step_evaluates_is_evaluated_for_the_job() {
    let job = |activation: &str, enable_if: &str, step: &str| {
        format!(
            "{HEAD}parameterDefinitions:\n- {{name: X, type: INT, default: 10}}\n\
             - {{name: Y, type: INT, default: 1}}\njobEnvironments:\n\
             - {{name: L, {activation}enableIf: \"{enable_if}\", envParameterDefinitions: \
             [{{name: N, type: INT, default: 0}}], variables: {{V: l}}}}\n{step}"
        )
    };
    let declined = "steps:\n- name: S\n  dependencies: [{environment: L, enableIf: false}]\n  \
                    script: {actions: {onRun: {command: x}}}\n";
    let for_the_job = division_error("jobEnvironments[0]", ENABLE_IF_NOTE);
    // Not requested, and declined.
    for src in [
        job("activation: ON_REQUEST, ", "Param.X // Param.Y > 0", STEP),
        job("", "Param.X // Param.Y > 0", declined),
    ] {
        job_ok(&src);
        create_err(&src, &[("Y", "0")], &[&for_the_job]);
        create_ok(&src, &[]);
        // The default 0 is unused, so N is unresolved.
        create_ok(
            &src.replace("Param.X // Param.Y > 0", "10 // Env.Param.N > 0"),
            &[],
        );
    }
    // Entered by S, so evaluated for S only.
    let entered = job("", "Param.X // Param.Y > 0", STEP);
    create_err(
        &entered,
        &[("Y", "0")],
        &[&division_error(
            "jobEnvironments[0]",
            "Evaluated for Step 'S'.",
        )],
    );
    // N has no default and S supplies none, so it is not evaluated for S.
    // S's entry reads Job.Name, so template validation leaves N to job
    // creation.
    let missing = entered
        .replace("Param.X // Param.Y > 0", "Param.X // Param.Y > Env.Param.N")
        .replace(", default: 0}", "}")
        .replace(
            "- name: S\n",
            "- name: S\n  dependencies: [{environment: L, enableIf: \"Job.Name == 'J'\"}]\n",
        );
    create_err(
        &missing,
        &[("Y", "0")],
        &[
            &at(
                "steps[0]",
                &missing_parameters_message("S", "'N' of Environment 'L'"),
            ),
            &for_the_job,
        ],
    );
    // A literal enableIf has nothing to evaluate.
    create_ok(
        &job("activation: ON_REQUEST, ", "false", STEP).replace("\"false\"", "false"),
        &[],
    );
}

/// §4 item 6: the Step Environments of a Step that an error of §7.4.1
/// steps 2–4 stops are evaluated for no Step, so once for the Job, with
/// `Step.Name` concrete and the Step's `let` bindings unresolved; their
/// errors come after the Job Environments' evaluated for the Job, in the
/// Step Environments' order.
#[test]
fn a_stopped_steps_step_environment_enable_if_is_evaluated_for_the_job() {
    let jt = |enable_if: &str| {
        format!(
            "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}]\n\
             steps:\n- name: S\n  let: [i = 4]\n  dependencies: [{{environment: Missing}}]\n  \
             stepEnvironments:\n  - {{name: SE, enableIf: \"{enable_if}\", variables: {{V: s}}}}\n  \
             {RUN}\n"
        )
    };
    let index = |path: &str, i: usize, note: &str| {
        format!(
            "{path} -> enableIf:\n\tcould not be evaluated: Index {i} out of bounds for list of \
             length 1. {note}"
        )
    };
    create_err(
        &jt("Param.L[4] == 1 and Step.Name == 'S'"),
        &[],
        &[
            &missing_entry(0),
            &index("steps[0] -> stepEnvironments[0]", 4, STEP_ENABLE_IF_NOTE),
        ],
    );
    let with_env = jt("Param.L[4] == 1")
        .replace(
            "steps:\n",
            "jobEnvironments:\n- {name: E, activation: ON_REQUEST, enableIf: \"Param.L[5] == \
             1\", variables: {V: e}}\nsteps:\n",
        )
        .replace(
            &format!("  {RUN}"),
            &format!(
                "  - {{name: SE2, enableIf: \"Param.L[6] == 1\", variables: {{V: t}}}}\n  {RUN}"
            ),
        );
    create_err(
        &with_env,
        &[],
        &[
            &missing_entry(0),
            &index("jobEnvironments[0]", 5, ENABLE_IF_NOTE),
            &index("steps[0] -> stepEnvironments[0]", 4, STEP_ENABLE_IF_NOTE),
            &index("steps[0] -> stepEnvironments[1]", 6, STEP_ENABLE_IF_NOTE),
        ],
    );
    // i is unresolved, and Step.Name is concrete, so `false and ...` does
    // not evaluate the index.
    create_err(
        &jt("Param.L[i] == 1 and Step.Name == 'S'"),
        &[],
        &[&missing_entry(0)],
    );
    create_err(
        &jt("Step.Name == 'other' and Param.L[4] == 1"),
        &[],
        &[&missing_entry(0)],
    );
    // A binding is unresolved of its static type, not of its computed
    // value's type, so an error that holds only for that value is not
    // reported.
    for (binding, enable_if) in [
        ("x = [1] if Param.F else []", "x[0] == 1"),
        ("x = 'a' if Param.F else null", "x + 'b' == 'ab'"),
    ] {
        let src = jt(enable_if)
            .replace("let: [i = 4]", &format!("let: [\"{binding}\"]"))
            .replace(
                "parameterDefinitions: [",
                "parameterDefinitions: [{name: F, type: BOOL, default: false}, ",
            );
        job_ok(&src);
        create_err(&src, &[], &[&missing_entry(0)]);
    }
}

/// A stopped Step's Step Environment `enableIf`, evaluated for the Job,
/// over each kind of `let` binding a Job Parameter can shape (bool, int,
/// string, list, a list whose length depends on a Job Parameter, a value
/// that may be null, and a constant), read in each way an expression can
/// read it (bare, negated, compared, indexed, combined): wherever template
/// validation accepts the template, job creation reports only the Step's
/// own error, so the evaluation for the Job reports nothing that depends on
/// a binding's value, and an error that holds whatever the bindings are is
/// still reported.
#[test]
fn a_stopped_steps_bindings_are_unresolved_of_their_types() {
    let jt = |binding: &str, enable_if: &str| {
        format!(
            "{HEAD}parameterDefinitions:\n- {{name: F, type: BOOL, default: false}}\n\
             - {{name: N, type: INT, default: 0}}\n- {{name: S, type: STRING, default: s}}\n\
             steps:\n- name: S\n  let: [\"{binding}\"]\n  dependencies: [{{environment: Missing}}]\n  \
             stepEnvironments:\n  - {{name: SE, enableIf: \"{enable_if}\", variables: {{V: s}}}}\n  \
             {RUN}\n"
        )
    };
    let rows: &[(&str, &[&str])] = &[
        (
            "x = Param.F",
            &[
                "x",
                "not x",
                "x or false",
                "x and true",
                "[x][0]",
                "x if true else false",
            ],
        ),
        ("x = true", &["x", "not x", "x == true"]),
        ("x = Param.N", &["x > 3", "x == 0", "10 // (x + 1) > 0"]),
        (
            "x = Param.S",
            &["x == 's'", "len(x) > 0", "x + 'b' == 'sb'"],
        ),
        ("x = [1] if Param.F else []", &["x[0] == 1", "len(x) == 0"]),
        (
            "x = 'a' if Param.F else null",
            &["x + 'b' == 'ab'", "x == null"],
        ),
        ("x = [Param.N, 2]", &["x[1] == 2", "x[0] > 0"]),
    ];
    for (binding, enable_ifs) in rows {
        for enable_if in *enable_ifs {
            let src = jt(binding, enable_if);
            job_ok(&src);
            let err = create(&src, &[]).expect_err("the Step is stopped");
            assert_errors(&err.to_string(), "JobTemplate", &[&missing_entry(0)]);
        }
    }
    // An error that holds whatever the binding is, is reported, also under
    // a caller budget lower than the one the template was validated with
    // that still lets every binding be typed.
    let src = jt("x = Param.N", "x > 10 // Param.N");
    let division = format!(
        "steps[0] -> stepEnvironments[0] -> enableIf:\n\tcould not be evaluated: Division by \
         zero. {STEP_ENABLE_IF_NOTE}\n  x > 10 // Param.N\n      ~~~^~~~~~~~~~"
    );
    let sub = Submission::of(job_ok(&src), &[]);
    for limits in [CallerLimits::default(), budget(Some(50), None)] {
        let ctx = sub
            .jt
            .default_validation_context()
            .with_caller_limits(limits);
        let err = sub.create_with(&ctx).expect_err("the Step is stopped");
        assert_errors(
            &err.to_string(),
            "JobTemplate",
            &[&missing_entry(0), &division],
        );
    }
    // Where a binding cannot be typed, no Step Environment enableIf of the
    // stopped Step is evaluated for the Job, so only the Step's own error is
    // reported, not one about how the binding was typed: under a lower
    // operations budget, under a lower memory budget, and for a binding
    // named like a scope root (an edited template; pass 8 reports it).
    let costly = jt(
        "x = Param.F and len([1, 2, 3, 4, 5, 6, 7, 8] + [1, 2, 3, 4, 5, 6, 7, 8]) > 0",
        "x",
    );
    let sub = Submission::of(job_ok(&costly), &[]);
    for limits in [budget(Some(20), None), budget(None, Some(600))] {
        let ctx = sub
            .jt
            .default_validation_context()
            .with_caller_limits(limits);
        let err = sub.create_with(&ctx).expect_err("the Step is stopped");
        assert_errors(&err.to_string(), "JobTemplate", &[&missing_entry(0)]);
    }
    let mut edited = job_ok(&jt("x = 1", "x == 1 and 1 // Param.N > 0"));
    edited.steps[0].let_bindings = Some(vec!["Step = 1".to_string()]);
    let err = Submission::of(edited, &[]).create().unwrap_err();
    assert_errors(&err.to_string(), "JobTemplate", &[&missing_entry(0)]);
}

/// The test limits with `operations` and `memory` evaluation budgets.
fn budget(operations: Option<usize>, memory: Option<usize>) -> CallerLimits {
    CallerLimits {
        max_eval_operations: operations,
        max_eval_memory_bytes: memory,
        ..limits()
    }
}

/// Two stopped Steps' Step Environment `enableIf` errors evaluated for the
/// Job are reported in template order: every error of the first Step, in
/// its entries' order, then the second's.
#[test]
fn stopped_steps_step_environment_errors_follow_the_template_order() {
    let step = |name: &str, a: usize, b: usize| {
        format!(
            "- name: {name}\n  dependencies: [{{environment: Missing}}]\n  stepEnvironments:\n  \
             - {{name: SE1, enableIf: \"Param.L[{a}] == 1\", variables: {{V: s}}}}\n  \
             - {{name: SE2, enableIf: \"Param.L[{b}] == 1\", variables: {{V: t}}}}\n  {RUN}\n"
        )
    };
    let jt = format!(
        "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}]\nsteps:\n{}{}",
        step("S0", 4, 5),
        step("S1", 6, 7)
    );
    let error = |s: usize, e: usize, index: usize| {
        format!(
            "steps[{s}] -> stepEnvironments[{e}] -> enableIf:\n\tcould not be evaluated: Index \
             {index} out of bounds for list of length 1. {STEP_ENABLE_IF_NOTE}\n  Param.L[{index}] \
             == 1\n  ~~~~~~~^~~"
        )
    };
    assert_message(
        create(&jt, &[]),
        &[
            "Model validation error: 6 validation errors for JobTemplate".to_string(),
            missing_entry(0),
            missing_entry(1),
            error(0, 0, 4),
            error(0, 1, 5),
            error(1, 0, 6),
            error(1, 1, 7),
        ]
        .join("\n"),
    );
}

/// A `jobEnvironments` entry whose name an earlier one has (a
/// template-validation error, reachable by editing a decoded template) is
/// reached by no Step, so its `enableIf` is evaluated once for the Job.
#[test]
fn a_duplicate_named_job_environments_enable_if_is_evaluated_for_the_job() {
    let src = format!(
        "{HEAD}parameterDefinitions: [{{name: Y, type: INT, default: 0}}]\n\
         jobEnvironments:\n- {{name: A, variables: {{V: a}}}}\n\
         - {{name: B, enableIf: \"1 // Param.Y > 0\", variables: {{V: b}}}}\n{STEP}"
    );
    let mut jt = job_ok(&src);
    let envs = jt.job_environments.as_mut().unwrap();
    envs[1].name = "A".to_string();
    let err = Submission::of(jt, &[]).create().unwrap_err();
    assert_errors(
        &err.to_string(),
        "JobTemplate",
        &[&division_error("jobEnvironments[1]", ENABLE_IF_NOTE)],
    );
}

/// Without `ENV_PARAMS` no Environment has an `enableIf` (§4 item 4), so
/// one that a template edited in code carries is not evaluated for the Job.
#[test]
fn without_env_params_no_enable_if_is_evaluated_for_the_job() {
    let src = format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [EXPR]\nname: J\n\
         parameterDefinitions: [{{name: Y, type: INT, default: 0}}]\n\
         jobEnvironments:\n- {{name: A, variables: {{V: a}}}}\n\
         steps:\n- name: S\n  stepEnvironments:\n  - {{name: L, variables: {{V: l}}}}\n  {RUN}\n"
    );
    let mut jt = job_ok(&src);
    let field: openjd_model::template::ExprField =
        serde_json::from_value(serde_json::json!("1 // Param.Y > 0")).unwrap();
    jt.job_environments.as_mut().unwrap()[0].enable_if = Some(field.clone());
    jt.steps[0].step_environments.as_mut().unwrap()[0].enable_if = Some(field);
    Submission::of(jt.clone(), &[]).create().unwrap();
    // A Step stopped by an edited `environment:` entry: only the entry's
    // error, not its Step Environment's enableIf evaluated for the Job.
    jt.steps[0].dependencies = Some(vec![serde_json::from_value(
        serde_json::json!({"environment": "Missing"}),
    )
    .unwrap()]);
    let err = Submission::of(jt, &[]).create().unwrap_err();
    assert_errors(&err.to_string(), "JobTemplate", &[&missing_entry(0)]);
}

/// An evaluation for the Job runs under the caller's budgets. With its
/// values unresolved an expression can cost more than any concrete
/// evaluation of it (`B and ...` evaluates both sides when `B` is
/// unresolved), so under a budget lower than the one the template was
/// validated with it reports a budget error, as template validation
/// does under that budget.
#[test]
fn an_evaluation_for_the_job_runs_under_the_callers_budgets() {
    let src = format!(
        "{HEAD}jobEnvironments:\n- {{name: L, activation: ON_REQUEST, envParameterDefinitions: \
         [{{name: B, type: BOOL, default: false}}], enableIf: \"Env.Param.B and len([1, 2, 3, 4, \
         5, 6, 7, 8] + [1, 2, 3, 4, 5, 6, 7, 8]) > 0\", variables: {{V: l}}}}\n{STEP}"
    );
    let sub = Submission::of(job_ok(&src), &[]);
    sub.create().unwrap();
    let ctx = sub
        .jt
        .default_validation_context()
        .with_caller_limits(budget(Some(20), None));
    let err = sub.create_with(&ctx).unwrap_err().to_string();
    assert_errors(
        &err,
        "JobTemplate",
        &[&format!(
            "jobEnvironments[0] -> enableIf:\n\tcould not be evaluated: Expression operation \
             count (21) exceeded limit (20). {ENABLE_IF_NOTE}"
        )],
    );
}
