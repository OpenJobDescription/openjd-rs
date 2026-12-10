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
//!   where it holds whatever those values are, except a budget error: the
//!   operations of every branch the evaluator takes with a value
//!   unresolved count against the caller's budget.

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

/// An evaluation for the Job, of a superseded Environment, or of a stopped
/// Step's Step Environment, runs under the caller's budgets. With a value
/// unresolved the evaluator takes both branches of a conditional, and both
/// count, so a total over the budget is a budget error, reported though
/// every concrete value would fit (Mark, 2026-12-10); one that fits creates
/// the Job. A budget error of an expression that reads nothing unresolved
/// is reported the same way.
#[test]
fn both_branches_of_an_evaluation_with_values_unresolved_count_against_the_budget() {
    // One side of `both` fits the budget; both sides do not.
    const OPERATIONS: usize = 700;
    let q = "sum(range(Param.N)) + sum(range(Param.N))";
    let both = format!("{q} > 0 if Env.Param.B else {q} > 1");
    let head = format!(
        "{HEAD}parameterDefinitions:\n- {{name: N, type: INT, default: 100}}\n\
         - {{name: S, type: STRING, default: x}}\n"
    );
    let for_the_job = |enable_if: &str| {
        format!(
            "{head}jobEnvironments:\n- {{name: L, activation: ON_REQUEST, envParameterDefinitions: \
             [{{name: B, type: BOOL}}], enableIf: \"{enable_if}\", variables: {{V: l}}}}\n{STEP}"
        )
    };
    // L, after A in group G, gets a value that does not convert.
    let superseded = |enable_if: &str, b: &str| {
        format!(
            "{head}jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
             - {{name: L, exclusiveGroup: G, envParameterDefinitions: [{{name: B, type: BOOL}}], \
             enableIf: \"{enable_if}\", variables: {{V: l}}}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: L, parameters: {{B: {b}}}}}]\n  \
             {RUN}\n"
        )
    };
    let stopped = |binding: &str, enable_if: &str| {
        let lets = if binding.is_empty() {
            String::new()
        } else {
            format!("  let: [\"{binding}\"]\n")
        };
        format!(
            "{head}steps:\n- name: S\n{lets}  dependencies: [{{environment: Missing}}]\n  \
             stepEnvironments:\n  - {{name: SE, enableIf: \"{enable_if}\", variables: {{V: s}}}}\n  \
             {RUN}\n"
        )
    };
    let x_both = both.replace("Env.Param.B", "x");
    let costly = "len([1, 2, 3, 4, 5, 6, 7, 8] + [1, 2, 3, 4, 5, 6, 7, 8]) > 0";
    let ops = |limit: usize| budget(Some(limit), None);
    // The error at `path -> enableIf` of an operation count over `limit`.
    let over = |path: &str, count: usize, limit: usize, note: &str| {
        format!(
            "{path} -> enableIf:\n\tcould not be evaluated: Expression operation count \
             ({count}) exceeded limit ({limit}). {note}"
        )
    };
    let job_note = ENABLE_IF_NOTE;
    let step_note = "Evaluated for Step 'S'.";
    let rows: Vec<(&str, String, CallerLimits, Vec<String>)> = vec![
        (
            "for the Job, both branches over the budget",
            for_the_job(&both),
            ops(OPERATIONS),
            vec![over("jobEnvironments[0]", 701, OPERATIONS, job_note)],
        ),
        (
            "superseded, both branches over the budget",
            superseded(&both, "'{{Param.S}}'"),
            ops(OPERATIONS),
            vec![over("jobEnvironments[1]", 701, OPERATIONS, step_note)],
        ),
        (
            "stopped, both branches over the budget",
            stopped("x = Param.S == 'y'", &x_both),
            ops(OPERATIONS),
            vec![
                missing_entry(0),
                over(
                    "steps[0] -> stepEnvironments[0]",
                    701,
                    OPERATIONS,
                    STEP_ENABLE_IF_NOTE,
                ),
            ],
        ),
        (
            "for the Job, both branches fit",
            for_the_job(&both),
            ops(1500),
            vec![],
        ),
        (
            "superseded, every value concrete",
            superseded(costly, "true"),
            ops(5),
            vec![over("jobEnvironments[1]", 19, 5, step_note)],
        ),
        (
            "stopped, no bindings",
            stopped("", costly),
            ops(5),
            vec![
                missing_entry(0),
                over(
                    "steps[0] -> stepEnvironments[0]",
                    19,
                    5,
                    STEP_ENABLE_IF_NOTE,
                ),
            ],
        ),
        (
            "superseded, a memory budget",
            superseded(&format!("Env.Param.B and {costly}"), "'{{Param.S}}'"),
            budget(None, Some(600)),
            vec![format!(
                "jobEnvironments[1] -> enableIf:\n\tcould not be evaluated: Expression memory \
                 usage (640 bytes) exceeded limit (600 bytes). {step_note}"
            )],
        ),
        (
            "stopped, a memory budget",
            stopped("x = Param.S == 'y'", &format!("x and {costly}")),
            budget(None, Some(600)),
            vec![
                missing_entry(0),
                format!(
                    "steps[0] -> stepEnvironments[0] -> enableIf:\n\tcould not be evaluated: \
                     Expression memory usage (640 bytes) exceeded limit (600 bytes). \
                     {STEP_ENABLE_IF_NOTE}"
                ),
            ],
        ),
        (
            "for the Job, a memory budget",
            for_the_job(&format!("Env.Param.B and {costly}")),
            budget(None, Some(600)),
            vec![format!(
                "jobEnvironments[0] -> enableIf:\n\tcould not be evaluated: Expression memory \
                 usage (640 bytes) exceeded limit (600 bytes). {job_note}"
            )],
        ),
    ];
    for (name, src, limits, expected) in &rows {
        let sub = Submission::of(job_ok(src), &[]);
        let ctx = sub
            .jt
            .default_validation_context()
            .with_caller_limits(limits.clone());
        let result = sub.create_with(&ctx);
        match expected.as_slice() {
            [] => {
                result.unwrap_or_else(|e| panic!("{name}: {e}"));
            }
            errors => {
                let err = result.expect_err(name).to_string();
                assert_errors(
                    &err,
                    "JobTemplate",
                    &errors.iter().map(String::as_str).collect::<Vec<_>>(),
                );
            }
        }
    }
    // Each concrete value of B fits the budget on its own: a Step that
    // requests L with either is created.
    for b in ["true", "false"] {
        let requested = for_the_job(&both).replace(
            "- name: S\n",
            &format!("- name: S\n  dependencies: [{{environment: L, parameters: {{B: {b}}}}}]\n"),
        );
        let sub = Submission::of(job_ok(&requested), &[]);
        let ctx = sub
            .jt
            .default_validation_context()
            .with_caller_limits(ops(OPERATIONS));
        sub.create_with(&ctx).unwrap();
    }
    // Template validation accepts the template under the same budget: its
    // Job Parameters are unresolved too, so `range(Param.N)` costs nothing
    // there, and job creation rejects on budget what it accepted.
    let decode = |src: &str| {
        openjd_model::decode_job_template(
            crate::env_params_common::yaml(src),
            Some(crate::env_params_common::ALLOW),
            &ops(OPERATIONS),
        )
    };
    decode(&for_the_job(&both)).unwrap();
    // Template validation counts both branches too, with its values
    // unresolved: with the Job Parameter written as the literal it defaults
    // to, so that the branches cost there what they cost here, it rejects
    // the template under the same budget.
    let literal = for_the_job(&both).replace("Param.N", "100");
    let err = decode(&literal).unwrap_err().to_string();
    assert_errors(
        &err,
        "JobTemplate",
        &[
            "jobEnvironments[0] -> enableIf:\n\tInvalid expression: Expression operation count \
           (701) exceeded limit (700)",
        ],
    );
}

/// Under the default budgets: each side of the conditional costs about 8M
/// of the 10M operations, so with B unresolved the evaluation for the Job
/// exceeds the budget and the Job is rejected.
#[test]
fn both_branches_count_against_the_default_budget() {
    let q = "sum(range(Param.N)) + sum(range(Param.N)) + sum(range(Param.N)) + \
             sum(range(Param.N))";
    let src = format!(
        "{HEAD}parameterDefinitions: [{{name: N, type: INT, default: 1000000}}]\n\
         jobEnvironments:\n- {{name: L, activation: ON_REQUEST, envParameterDefinitions: \
         [{{name: B, type: BOOL}}], enableIf: \"{q} > 0 if Env.Param.B else {q} > 1\", \
         variables: {{V: l}}}}\n{STEP}"
    );
    job_ok(&src);
    let err = create(&src, &[]).unwrap_err().to_string();
    assert_errors(
        &err,
        "JobTemplate",
        &[&format!(
            "jobEnvironments[0] -> enableIf:\n\tcould not be evaluated: Expression operation \
             count (10000001) exceeded limit (10000000). {ENABLE_IF_NOTE}"
        )],
    );
}
