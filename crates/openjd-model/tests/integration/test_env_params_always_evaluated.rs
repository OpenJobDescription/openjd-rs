// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: job creation always evaluates an Environment's own
//! `enableIf` and resolves its `hostRequirements` (Template Schemas §4
//! items 5–7, §7.4.1 steps 6 and 8).
//!
//! - For a Step for which the Environment is superseded, the `enableIf` is
//!   evaluated with the Step's effective values, and a value that fails to
//!   resolve or does not convert is `unresolved[T]`; a missing value is
//!   still a constraint 7 error (`test_env_params_exclusive_group.rs`).
//!   Unless the `enableIf` is `false` for the Step, the `hostRequirements`
//!   are resolved the same way, and not combined with the Step's.
//! - An `enableIf` that no Step evaluates, and `hostRequirements` that no
//!   Step resolves, whatever the reason, are evaluated once for the Job,
//!   with every `Env.Param.*` and `Env.RawParam.*` unresolved (defaults
//!   unused), and for a Step Environment its Step's `let` bindings too. An
//!   error is reported only where it holds whatever those values are,
//!   except a budget error: the operations of every branch the evaluator
//!   takes with a value unresolved count against the caller's budget.

use openjd_model::job::HostRequirements;
use openjd_model::CallerLimits;

use crate::env_params_common::{
    assert_errors, assert_message, at, create, create_err, create_ok, job_err, job_ok, limits,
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
/// every concrete value would fit; one that fits creates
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

// ── hostRequirements (§4 items 5 and 7, §7.4.1 step 8) ──────────────

/// The note on an error of an Environment's `hostRequirements` resolved for the Job.
const REQUIREMENTS_NOTE: &str = "Resolved once for the Job, since no Step resolved them, with \
                                 every Env.Param.* and Env.RawParam.* unresolved.";

/// The constraint 7 error at `steps[0]` for Job Environment `label`'s
/// parameter `name`.
fn missing_named(label: &str, name: &str) -> String {
    at(
        "steps[0]",
        &missing_parameters_message("S", &format!("'{name}' of Environment {label}")),
    )
}

/// A Job Template with the Job Parameters `X` (INT, default 10), `Y` (INT,
/// default 1), `I` (INT, default 0) and `Many` (STRING, default `many`),
/// the Job Environments `A` and `B` of group `G`, `B` with `b` (its own
/// fields) and the INT parameter `N` with `n_def` (for example `minValue:
/// 5`), and one Step `S` whose entry for `B` supplies `N: <n>`, or none
/// when `n` is empty, and then has an `enableIf` that reads `Job.Name`, so
/// that template validation leaves `N` to job creation. `A` is entered and
/// `B` superseded.
fn grouped(b: &str, n_def: &str, n: &str) -> String {
    let params = if n.is_empty() {
        ", enableIf: \"Job.Name == 'J'\"".to_string()
    } else {
        format!(", parameters: {{N: {n}}}")
    };
    format!(
        "{HEAD}parameterDefinitions:\n\
         - {{name: X, type: INT, default: 10}}\n- {{name: Y, type: INT, default: 1}}\n\
         - {{name: I, type: INT, default: 0}}\n- {{name: Many, type: STRING, default: many}}\n\
         jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
         - {{name: B, exclusiveGroup: G, {b}envParameterDefinitions: [{{name: N, type: INT{n_def}}}], \
         variables: {{V: b}}}}\n\
         steps:\n- name: S\n  dependencies: [{{environment: B{params}}}]\n  \
         script: {{actions: {{onRun: {{command: x}}}}}}\n"
    )
}

/// The `hostRequirements` field of an Environment requiring
/// `custom:attr.f` with `anyOf: ["<value>"]`.
fn requires(value: &str) -> String {
    format!("hostRequirements: {{attributes: [{{name: custom:attr.f, anyOf: [\"{value}\"]}}]}}, ")
}

/// The error at `path` of an index `5` out of bounds for `['a']` in a
/// resolved format string, with `note`.
fn index_error(path: &str, note: &str) -> String {
    format!("{path}:\n\tFormat string error: Index 5 out of bounds for list of length 1. {note}")
}

/// The error at `path` of an index `5` out of bounds for `['a']` that
/// template validation's checks find, at a list element's path, with
/// `note`: worded as a full resolution words it ([`index_error`]).
fn checked_index_error(path: &str, note: &str) -> String {
    index_error(path, note)
}

/// JB-218 to JB-221: a superseded Environment's `hostRequirements` are
/// resolved for the Step unless its `enableIf` is `false` for it, and are
/// not combined with the Step's, nor their discards recorded. With a value
/// that does not convert they are checked as at template validation: an
/// error that depends on it is not reported, and one that holds whatever
/// it is, is.
#[test]
fn a_superseded_environments_requirements_are_resolved_for_the_step() {
    let reqs = requires("{{ ['a'][Env.Param.N] }}");
    create_err(
        &grouped(&reqs, "", "5"),
        &[],
        &[&index_error(
            "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf",
            "Resolved for Step 'S'.",
        )],
    );
    // false for the Step: not resolved.
    let job = create_ok(
        &grouped(&format!("enableIf: \"Env.Param.N < 1\", {reqs}"), "", "5"),
        &[],
    );
    assert_eq!(job.steps[0].host_requirements, None);
    // An enableIf that is unresolved, since N does not convert, is not
    // false: the requirements are checked, and only the error that holds
    // whatever N is, is reported.
    let both =
        "hostRequirements: {attributes: [{name: custom:attr.f, anyOf: [\"{{ ['a'][Env.Param.N] \
                }}\"]}, {name: custom:attr.g, anyOf: [\"{{ ['a'][Param.X // 2] }}\"]}]}, \
                enableIf: \"Env.Param.N < 1\", ";
    create_err(
        &grouped(both, "", "\"{{Param.Many}}\""),
        &[],
        &[&checked_index_error(
            "jobEnvironments[1] -> hostRequirements -> attributes[1] -> anyOf[0]",
            "Resolved for Step 'S'.",
        )],
    );
    let job = create_ok(&grouped(&reqs, "", "\"{{Param.Many}}\""), &[]);
    assert_eq!(job.steps[0].host_requirements, None);
    // A missing value: only the constraint 7 error.
    create_err(&grouped(&reqs, "", ""), &[], &[&missing_named("'B'", "N")]);
    // Not combined, and nothing discarded is recorded.
    let own = "  hostRequirements: {amounts: [{name: amount.custom, max: 1}]}\n";
    let b = "hostRequirements: {amounts: [{name: amount.custom, min: 2}], attributes: [{name: \
             custom:attr.c, anyOf: \"{{ None }}\"}]}, ";
    let jt = grouped(b, "", "5").replace("  script:", &format!("{own}  script:"));
    let job = create_ok(&jt, &[]);
    let hr: &Option<HostRequirements> = &job.steps[0].host_requirements;
    let amounts = hr
        .as_ref()
        .and_then(|h| h.amounts.as_ref())
        .expect("amounts");
    assert_eq!(amounts.len(), 1);
    assert_eq!((amounts[0].min, amounts[0].max), (None, Some(1.0)));
    assert!(job.steps[0].discarded_host_requirements.is_empty());
}

/// The whole messages of the same evaluation error in an Environment's
/// `hostRequirements` resolved for a Step it is superseded for and once
/// for the Job: the same wording as a full resolution, `Format string
/// error:` and the field, with only the note differing; and an `enableIf`
/// error's note says it was evaluated, not resolved.
#[test]
fn errors_evaluated_for_a_step_or_the_job_read_alike() {
    let head = HEAD.replace("EXPR]", "EXPR, FEATURE_BUNDLE_1]");
    let jt = format!(
        "{head}parameterDefinitions:\n- {{name: Two, type: INT, default: 2}}\n\
         jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
         - name: E\n  exclusiveGroup: G\n  enableIf: \"1 // (Param.Two - 2) > Env.Param.N\"\n  \
         envParameterDefinitions: [{{name: N, type: INT}}]\n  \
         hostRequirements: {{amounts: [{{name: amount.worker.vcpu, min: \"{{{{ 1 // (Param.Two - 2) \
         }}}}\"}}]}}\n  variables: {{V: e}}\n\
         - name: F\n  enableIf: false\n  \
         hostRequirements: {{amounts: [{{name: amount.worker.vcpu, min: \"{{{{ 1 // (Param.Two - 2) \
         }}}}\"}}]}}\n  variables: {{V: f}}\n\
         steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {{N: 1}}}}]\n  \
         script: {{actions: {{onRun: {{command: x}}}}}}\n"
    );
    let min = |env: usize, note: &str| {
        format!(
            "jobEnvironments[{env}] -> hostRequirements -> amounts[0] -> min:\n\tFormat string \
             error: hostRequirements amount min: Division by zero. {note}\n  1 // (Param.Two - \
             2)\n  ~~^~~~~~~~~~~~~~~~~~"
        )
    };
    assert_message(
        create(&jt, &[]),
        &format!(
            "Model validation error: 3 validation errors for JobTemplate\n\
             jobEnvironments[1] -> enableIf:\n\tcould not be evaluated: Division by zero. \
             Evaluated for Step 'S'.\n  1 // (Param.Two - 2) > Env.Param.N\n  \
             ~~^~~~~~~~~~~~~~~~~~\n{}\n{}",
            min(1, "Resolved for Step 'S'."),
            min(2, REQUIREMENTS_NOTE)
        ),
    );
    // A capability name's evaluation error, for the Job, names the field.
    for (kind, field, other) in [
        ("amount", "amounts", ", min: 1"),
        ("attribute", "attributes", ", anyOf: [x]"),
    ] {
        let jt = format!(
            "{head}parameterDefinitions:\n- {{name: Two, type: INT, default: 2}}\n\
             jobEnvironments:\n- name: F\n  enableIf: false\n  hostRequirements: \
             {{{field}: [{{name: \"{kind}.worker.{{{{ ['a'][Param.Two] }}}}\"{other}}}]}}\n  \
             variables: {{V: f}}\n\
             steps:\n- name: S\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
        );
        assert_message(
            create(&jt, &[]),
            &format!(
                "Model validation error: 1 validation error for JobTemplate\n\
                 jobEnvironments[0] -> hostRequirements -> {field}[0] -> name:\n\tFormat string \
                 error: hostRequirements {kind} name: Index 2 out of bounds for list of length 1. \
                 {REQUIREMENTS_NOTE}\n  ['a'][Param.Two]\n  ~~~~~^~~~~~~~~~~"
            ),
        );
    }
}

/// JB-222 to JB-225: `hostRequirements` that no Step resolves, whatever
/// the reason, are checked once for the Job, with the Job Parameters
/// concrete and every Environment parameter unresolved.
#[test]
fn requirements_no_step_resolves_are_resolved_for_the_job() {
    let job = |activation: &str, value: &str| {
        format!(
            "{HEAD}parameterDefinitions: [{{name: I, type: INT, default: 0}}]\njobEnvironments:\n\
             - {{name: L, {activation}{}envParameterDefinitions: [{{name: N, type: INT, default: 5, \
             minValue: 5}}], variables: {{V: l}}}}\n{STEP}",
            requires(value)
        )
    };
    let path = "jobEnvironments[0] -> hostRequirements -> attributes[0] -> anyOf[0]";
    let on_request = job("activation: ON_REQUEST, ", "{{ ['a'][Param.I] }}");
    create_err(
        &on_request,
        &[("I", "5")],
        &[&checked_index_error(path, REQUIREMENTS_NOTE)],
    );
    create_ok(&on_request, &[]);
    create_ok(
        &job("activation: ON_REQUEST, ", "{{ ['a'][Env.Param.N] }}"),
        &[],
    );
    // Resolved for S, which enters L: not again for the Job.
    create_err(
        &job("", "{{ ['a'][Param.I] }}"),
        &[("I", "5")],
        &[&index_error(
            "jobEnvironments[0] -> hostRequirements -> attributes[0] -> anyOf",
            "Resolved for Step 'S'.",
        )],
    );
    // S's value for N breaks its minimum, so they are resolved for no Step.
    let bad_value = job("", "{{ ['a'][Param.I] }}").replace(
        "- name: S\n",
        "- name: S\n  dependencies: [{environment: L, parameters: {N: \"{{Param.I - 4}}\"}}]\n",
    );
    create_err(
        &bad_value,
        &[("I", "5")],
        &[
            "steps[0] -> dependencies[0] -> parameters -> N:\n\tParameter 'N': value 1 is less \
             than minimum 5",
            &checked_index_error(path, REQUIREMENTS_NOTE),
        ],
    );
}

/// A superseded Environment whose literal `enableIf` is `false` for the
/// Step has its `hostRequirements` resolved for no Step, so they are
/// checked once for the Job, where an error that depends on `N` is not
/// reported.
#[test]
fn a_superseded_environments_literal_false_enable_if_skips_its_requirements() {
    let reqs = requires("{{ ['a'][Env.Param.N] }}");
    let job = create_ok(&grouped(&format!("enableIf: false, {reqs}"), "", "5"), &[]);
    assert_eq!(job.steps[0].host_requirements, None);
}

/// A missing value stops a superseded Environment's `enableIf` and
/// `hostRequirements` for the Step, so neither is evaluated for it, and
/// each is evaluated once for the Job.
#[test]
fn a_missing_value_stops_a_superseded_environments_fields_for_the_step() {
    let b = format!(
        "enableIf: \"Param.X // Param.Y > Env.Param.N\", {}",
        requires("{{ ['a'][Param.X - 5] }}")
    );
    create_err(
        &grouped(&b, "", ""),
        &[("Y", "0")],
        &[
            &missing_named("'B'", "N"),
            &division_error("jobEnvironments[1]", ENABLE_IF_NOTE),
            &checked_index_error(
                "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf[0]",
                REQUIREMENTS_NOTE,
            ),
        ],
    );
}

/// `hostRequirements` checked for the Job come after every Step's step 8
/// errors, and an amount's bounds are compared there and where a value is
/// unresolved, as when they are resolved for a Step.
#[test]
fn requirements_checked_for_the_job_order_and_bounds() {
    let head = "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
                FEATURE_BUNDLE_1]\nname: J\n";
    // Step S1 enters E, whose requirements fail for it; L, which no Step
    // enters, is checked for the Job, after S1's error.
    let jt = format!(
        "{head}parameterDefinitions: [{{name: I, type: INT, default: 0}}, {{name: X, type: INT, \
         default: 10}}]\njobEnvironments:\n\
         - {{name: L, activation: ON_REQUEST, {}variables: {{V: l}}}}\n\
         - {{name: E, activation: ON_REQUEST, {}variables: {{V: e}}}}\n\
         steps:\n- name: S0\n  script: {{actions: {{onRun: {{command: x}}}}}}\n\
         - name: S1\n  dependencies: [{{environment: E}}]\n  \
         script: {{actions: {{onRun: {{command: x}}}}}}\n",
        requires("{{ ['a'][Param.I] }}"),
        requires("{{ ['a'][Param.I // 1] }}"),
    );
    create_err(
        &jt,
        &[("I", "5")],
        &[
            &index_error(
                "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf",
                "Resolved for Step 'S1'.",
            ),
            &checked_index_error(
                "jobEnvironments[0] -> hostRequirements -> attributes[0] -> anyOf[0]",
                REQUIREMENTS_NOTE,
            ),
        ],
    );
    let bounds =
        "hostRequirements: {amounts: [{name: amount.custom, min: \"{{Param.X}}\", max: 1}]}, ";
    let bounds_error = |note: &str| {
        format!(
            "jobEnvironments[1] -> hostRequirements -> amounts[0]:\n\tmin (10) > max (1). {note}"
        )
    };
    let with_head = |s: String| s.replacen(HEAD, head, 1);
    create_err(
        &with_head(grouped(bounds, "", "1")),
        &[],
        &[&bounds_error("Resolved for Step 'S'.")],
    );
    create_err(
        &with_head(grouped(bounds, "", "\"{{Param.Many}}\"")),
        &[],
        &[&bounds_error("Resolved for Step 'S'.")],
    );
    create_err(
        &with_head(grouped(&format!("enableIf: false, {bounds}"), "", "1")),
        &[],
        &[&bounds_error(REQUIREMENTS_NOTE)],
    );
    // Equal bounds are within the rule, on both paths.
    for b in [bounds.to_string(), format!("enableIf: false, {bounds}")] {
        create_ok(
            &with_head(grouped(&b, "", "\"{{Param.Many}}\"")),
            &[("X", "1")],
        );
    }
}

/// Two Steps for which `B`, of group `G` after `A`, is superseded, each
/// supplying `N: <n0>` and `N: <n1>` and `M` as `{{Param.Many}}`, which does
/// not convert, so `M` is unresolved for both; `b` is `B`'s own fields.
fn two_superseded(b: &str, n0: &str, n1: &str) -> String {
    format!(
        "{HEAD}parameterDefinitions: [{{name: Many, type: STRING, default: many}}]\n\
         jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
         - {{name: B, exclusiveGroup: G, {b}envParameterDefinitions: [{{name: N, type: INT}}, \
         {{name: M, type: INT}}], variables: {{V: b}}}}\nsteps:\n\
         - name: S1\n  dependencies: [{{environment: B, parameters: {{N: {n0}, M: \"{{{{Param.Many}}}}\"}}}}]\n  \
         script: {{actions: {{onRun: {{command: x}}}}}}\n\
         - name: S2\n  dependencies: [{{environment: B, parameters: {{N: {n1}, M: \"{{{{Param.Many}}}}\"}}}}]\n  \
         script: {{actions: {{onRun: {{command: x}}}}}}\n"
    )
}

/// Steps whose concrete values differ, with the same parameter unresolved,
/// get separate evaluations of a superseded Environment's `enableIf` and
/// separate checks of its `hostRequirements`: only the Step whose value
/// makes the error certain reports it.
#[test]
fn superseded_steps_with_an_unresolved_value_are_evaluated_by_their_values() {
    create_err(
        &two_superseded("enableIf: \"10 // Env.Param.N > Env.Param.M\", ", "1", "0"),
        &[],
        &[&division_error(
            "jobEnvironments[1]",
            "Evaluated for Step 'S2'.",
        )],
    );
    create_err(
        &two_superseded(&requires("{{ ['a'][Env.Param.N] }}"), "0", "5"),
        &[],
        &[&checked_index_error(
            "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf[0]",
            "Resolved for Step 'S2'.",
        )],
    );
}

/// A bound that depends on an unresolved value is not compared, whether a
/// Step's value for it is unresolved or it is checked for the Job.
#[test]
fn a_bound_that_depends_on_an_unresolved_value_is_not_compared() {
    let head = "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
                FEATURE_BUNDLE_1]\nname: J\n";
    let bounds =
        "hostRequirements: {amounts: [{name: amount.custom, min: \"{{Env.Param.N}}\", max: \
                  1}, {name: amount.other, min: 1, max: \"{{Env.Param.N}}\"}]}, ";
    for b in [bounds.to_string(), format!("enableIf: false, {bounds}")] {
        create_ok(
            &grouped(&b, "", "\"{{Param.Many}}\"").replacen(HEAD, head, 1),
            &[],
        );
    }
}

/// A superseded Environment whose `enableIf` fails for the Step still has
/// its `hostRequirements` resolved for it: a failed result is not `false`.
#[test]
fn a_superseded_environments_failed_enable_if_still_resolves_its_requirements() {
    let b = format!(
        "enableIf: \"10 // Env.Param.N > 0\", {}",
        requires("{{ ['a'][Env.Param.N + 5] }}")
    );
    create_err(
        &grouped(&b, "", "0"),
        &[],
        &[
            &division_error("jobEnvironments[1]", "Evaluated for Step 'S'."),
            &index_error(
                "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf",
                "Resolved for Step 'S'.",
            ),
        ],
    );
}

/// A Job whose Environment E, superseded for Step S by A unless `activation`
/// says otherwise, has one attribute requirement `name` with the list-form
/// `field` written as the YAML flow items `items`; S gives E's INT
/// parameter N a value that does not convert, so it is unresolved there.
fn attribute_job(name: &str, activation: &str, field: &str, items: &str) -> String {
    format!(
        "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[STRING]', default: []}}, \
         {{name: Many, type: STRING, default: many}}, {{name: A, type: STRING, default: f}}, \
         {{name: Os, type: STRING, default: custom:attr.os}}]\n\
         jobEnvironments:\n\
         - {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
         - {{name: E, {activation}hostRequirements: {{attributes: [{{name: \"{name}\", \
         {field}: [{items}]}}]}}, envParameterDefinitions: [{{name: N, type: INT}}], \
         variables: {{V: e}}}}\n\
         steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {{N: \
         \"{{{{Param.Many}}}}\"}}}}]\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
    )
}

/// A list-form `anyOf` or `allOf` whose items resolve to no values, to
/// more than 50, or, for an `allOf` of a single-valued attribute, to more
/// than one, whatever the unresolved values are, is an error where it is
/// checked with a value unresolved or for the Job, as when it is resolved
/// for a Step, and the error names the attribute by its resolved name; one
/// that depends on an unresolved value is not.
#[test]
fn an_attribute_list_that_resolves_empty_or_too_long_is_checked_everywhere() {
    let job_named = |name: &str, activation: &str, field: &str, value: &str| {
        attribute_job(name, activation, field, &format!("\"{value}\""))
    };
    // The name resolves, so the errors name the attribute 'custom:attr.f'.
    let job = |activation: &str, field: &str, value: &str| {
        job_named("custom:attr.{{Param.A}}", activation, field, value)
    };
    let empty = |field: &str, note: &str| {
        format!(
            "jobEnvironments[1] -> hostRequirements -> attributes[0] -> {field}:\n\tattribute \
             'custom:attr.f' of Environment 'E' has no {field} values after resolution. An empty \
             list is not allowed (Template Schemas §3.3.2); to have no requirement, write the \
             field as one expression that resolves to null. {note}"
        )
    };
    // Superseded for S with N unresolved, and with enableIf false (so for
    // the Job).
    for (activation, note) in [
        ("exclusiveGroup: G, ", "Resolved for Step 'S'."),
        ("exclusiveGroup: G, enableIf: false, ", REQUIREMENTS_NOTE),
    ] {
        for field in ["anyOf", "allOf"] {
            create_err(
                &job(activation, field, "{{Param.L}}"),
                &[],
                &[&empty(field, note)],
            );
            create_ok(
                &job(activation, field, "{{ [] if Env.Param.N > 0 else ['x'] }}"),
                &[],
            );
        }
        let many: Vec<String> = (0..51).map(|i| format!("v{i}")).collect();
        create_err(
            &job(activation, "anyOf", "{{Param.L}}"),
            &[("L", &serde_json::to_string(&many).unwrap())],
            &[&format!(
                "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf:\n\tattribute \
                 'custom:attr.f' of Environment 'E' has more than 50 anyOf values after \
                 resolution, exceeding the maximum of 50 (Template Schemas §3.3.2). {note}"
            )],
        );
        let os = "attr.worker.os.family";
        create_err(
            &job_named(os, activation, "allOf", "{{Param.L}}"),
            &[("L", r#"["linux", "windows"]"#)],
            &[&format!(
                "jobEnvironments[1] -> hostRequirements -> attributes[0] -> allOf:\n\t\
                 single-valued attribute cannot have more than 1 element after resolution. \
                 {note}"
            )],
        );
        create_ok(
            &job_named(
                os,
                activation,
                "allOf",
                "{{ ['linux', 'windows'] if Env.Param.N > 0 else ['linux'] }}",
            ),
            &[],
        );
    }
}

/// The count rules on a list-form `anyOf` or `allOf` checked with a value
/// unresolved or for the Job count an element whose value depends on the
/// unresolved value as any number of values, unless its type is `string`,
/// so a list is reported only when a rule holds whatever that value is. A name
/// that embeds an unresolved value is named by its template text, and the
/// single-valued rule is reported once where pass 8 already reports it. A
/// list whose count is known at template validation, an item of type
/// `string` counting one, is reported there, by pass 8, before the Job is
/// created.
#[test]
fn an_attribute_list_count_is_reported_only_where_it_holds_whatever_the_values_are() {
    let os = "attr.worker.os.family";
    let maybe = "\"{{ None if Env.Param.N > 0 else 'z' }}\"";
    let values = |n: usize| {
        let vals: Vec<String> = (0..n).map(|i| format!("'v{i}'")).collect();
        format!("\"{{{{ [{}] }}}}\"", vals.join(", "))
    };
    for (activation, note) in [
        ("exclusiveGroup: G, ", "Resolved for Step 'S'."),
        ("exclusiveGroup: G, enableIf: false, ", REQUIREMENTS_NOTE),
    ] {
        // One certain value, and one that may be null.
        create_ok(
            &attribute_job(os, activation, "allOf", &format!("linux, {maybe}")),
            &[],
        );
        // Fifty values, and one that may be null.
        create_ok(
            &attribute_job(
                "custom:attr.f",
                activation,
                "anyOf",
                &format!("{}, {maybe}", values(50)),
            ),
            &[],
        );
        // One certain value, and one that is null whatever N is.
        create_ok(
            &attribute_job(
                os,
                activation,
                "allOf",
                "linux, \"{{ None if Param.Many == 'many' else 'windows' }}\"",
            ),
            &[],
        );
        // Fifty values, and one string whatever N is: fifty-one. Template
        // validation's pass 8 counts the values known there, so it reports
        // this before the Job is created.
        job_err(
            &attribute_job(
                "custom:attr.f",
                activation,
                "anyOf",
                &format!("{}, \"x{{{{Env.Param.N}}}}\"", values(50)),
            ),
            &[
                "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf:\n\tresolves to \
               at least 51 values, exceeding the maximum of 50 (Template Schemas §3.3.2).",
            ],
        );
        // One certain value, and one string whatever N is: two values,
        // which template validation's pass 8 counts as job creation does,
        // so it reports this before the Job is created.
        for second in [
            "\"{{ 'linux' if Env.Param.N > 0 else 'windows' }}\"",
            "\"{{Env.RawParam.N}}\"",
        ] {
            job_err(
                &attribute_job(os, activation, "allOf", &format!("linux, {second}")),
                &[
                    "jobEnvironments[1] -> hostRequirements -> attributes[0] -> allOf:\n\t\
                   single-valued attribute cannot have more than 1 element.",
                ],
            );
        }
        // Fifty values, and one INT, so one string, whatever N is: pass 8
        // reports it too.
        job_err(
            &attribute_job(
                "custom:attr.f",
                activation,
                "anyOf",
                &format!("{}, \"{{{{Env.Param.N}}}}\"", values(50)),
            ),
            &[
                "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf:\n\tresolves to \
               at least 51 values, exceeding the maximum of 50 (Template Schemas §3.3.2).",
            ],
        );
        // Fifty-one values whatever the other one is, which pass 8 also
        // reports before the Job is created.
        job_err(
            &attribute_job(
                "custom:attr.f",
                activation,
                "anyOf",
                &format!("{}, {maybe}", values(51)),
            ),
            &[
                "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf:\n\tresolves to \
               at least 51 values, exceeding the maximum of 50 (Template Schemas §3.3.2).",
            ],
        );
        // A name with an unresolved part, so not known: its template text.
        create_err(
            &attribute_job(
                "custom:attr.f{{Env.Param.N}}",
                activation,
                "anyOf",
                "\"{{Param.L}}\"",
            ),
            &[],
            &[&format!(
                "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf:\n\tattribute \
                 'custom:attr.f{{{{Env.Param.N}}}}' of Environment 'E' has no anyOf values after \
                 resolution. An empty list is not allowed (Template Schemas §3.3.2); to have no \
                 requirement, write the field as one expression that resolves to null. {note}"
            )],
        );
        // A name known only with the Job's values, and two certain values:
        // pass 8 reports the single-valued rule, and only it.
        create_err(
            &attribute_job("{{Param.Os}}", activation, "allOf", "linux, windows"),
            &[("Os", os)],
            &[&format!(
                "jobEnvironments[1] -> hostRequirements -> attributes[0] -> allOf:\n\t\
                 single-valued attribute cannot have more than 1 element. {note}"
            )],
        );
    }
}

/// `hostRequirements` checked with a value unresolved, of a superseded
/// Environment or once for the Job, run under the caller's budgets as an
/// `enableIf` does: with a value unresolved both branches of a conditional
/// count, so a total over the budget is a budget error, reported though
/// every concrete value would fit (Mark, 2026-12-10), in a full
/// resolution's wording; one that fits creates the Job. The error is at
/// the field that holds the expression: a list item, a bound or a name.
#[test]
fn both_branches_of_host_requirements_with_values_unresolved_count_against_the_budget() {
    const OPERATIONS: usize = 700;
    let q = "sum(range(Param.N)) + sum(range(Param.N))";
    let both = format!("'a' if ({q} > 0 if Env.Param.B else {q} > 1) else 'b'");
    let head = format!(
        "{HEAD}parameterDefinitions:\n- {{name: N, type: INT, default: 100}}\n\
         - {{name: S, type: STRING, default: x}}\n"
    );
    let head = head.replace("EXPR]", "EXPR, FEATURE_BUNDLE_1]");
    // L's requirements, with `{{<expr>}}` in the field `field` (an anyOf
    // item, a min, or a name).
    let hr = |field: &str, expr: &str| {
        match field {
        "anyOf" => format!(
            "hostRequirements: {{attributes: [{{name: custom:attr.f, anyOf: [\"{{{{{expr}}}}}\"]}}]}}, "
        ),
        "min" => format!(
            "hostRequirements: {{amounts: [{{name: amount.custom, min: \"{{{{ 1 if ({expr}) == 'a' else 2 }}}}\"}}]}}, "
        ),
        _ => format!(
            "hostRequirements: {{amounts: [{{name: \"amount.custom.{{{{{expr}}}}}\", min: 1}}]}}, "
        ),
    }
    };
    let for_the_job = |field: &str, expr: &str| {
        format!(
            "{head}jobEnvironments:\n- {{name: L, activation: ON_REQUEST, envParameterDefinitions: \
             [{{name: B, type: BOOL}}], {}variables: {{V: l}}}}\n{STEP}",
            hr(field, expr)
        )
    };
    // L, after A in group G, gets a value that does not convert.
    let superseded = |field: &str, expr: &str| {
        format!(
            "{head}jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
             - {{name: L, exclusiveGroup: G, envParameterDefinitions: [{{name: B, type: BOOL}}], \
             {}variables: {{V: l}}}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: L, parameters: {{B: \"{{{{Param.S}}}}\"}}}}]\n  \
             {RUN}\n",
            hr(field, expr)
        )
    };
    let over = |path: &str, label: &str, count: usize, note: &str| {
        format!(
            "{path}:\n\tFormat string error: {label}Expression operation count ({count}) exceeded \
             limit ({OPERATIONS}). {note}"
        )
    };
    let step_note = "Resolved for Step 'S'.";
    let anyof = "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf[0]";
    // A row: the Job Template, the operation budget, and the errors.
    type Row = (String, usize, Vec<String>);
    let rows: Vec<(&str, Row)> = vec![
        (
            "for the Job, an anyOf item over the budget",
            (
                for_the_job("anyOf", &both),
                OPERATIONS,
                vec![over(
                    &anyof.replace("[1]", "[0]"),
                    "",
                    701,
                    REQUIREMENTS_NOTE,
                )],
            ),
        ),
        (
            "superseded, an anyOf item over the budget",
            (
                superseded("anyOf", &both),
                OPERATIONS,
                vec![over(anyof, "", 701, step_note)],
            ),
        ),
        (
            "superseded, a min over the budget",
            (
                superseded("min", &both),
                OPERATIONS,
                vec![over(
                    "jobEnvironments[1] -> hostRequirements -> amounts[0] -> min",
                    "hostRequirements amount min: ",
                    701,
                    step_note,
                )],
            ),
        ),
        (
            "for the Job, a name over the budget",
            (
                for_the_job("name", &both),
                OPERATIONS,
                vec![over(
                    "jobEnvironments[0] -> hostRequirements -> amounts[0] -> name",
                    "hostRequirements amount name: ",
                    701,
                    REQUIREMENTS_NOTE,
                )],
            ),
        ),
        (
            "for the Job, both branches fit",
            (for_the_job("anyOf", &both), 1500, vec![]),
        ),
        (
            "superseded, both branches fit",
            (superseded("anyOf", &both), 1500, vec![]),
        ),
    ];
    crate::env_params_common::table(&rows, |(jt, operations, expected)| {
        let limits = budget(Some(*operations), None);
        let s = Submission::of(job_ok(jt), &[]);
        let result = s.create_with(&s.jt.default_validation_context().with_caller_limits(limits));
        if expected.is_empty() {
            result.unwrap_or_else(|e| panic!("expected the Job, got:\n{e}"));
        } else {
            let err = result.expect_err("expected a budget error");
            let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
            assert_errors(&err.to_string(), "JobTemplate", &expected);
        }
    });
}

/// An `anyOf` written as one expression whose value breaks a count rule
/// whatever the unresolved values are reads as a full resolution words it,
/// naming the attribute and the Environment, where it is checked with a
/// value unresolved or for the Job, as where it is resolved for a Step.
#[test]
fn an_expression_list_that_breaks_a_count_rule_reads_alike_on_every_path() {
    let fifty_one: Vec<String> = (0..51).map(|i| format!("'v{i}'")).collect();
    let expr_hr = |expr: &str| {
        format!(
            "hostRequirements: {{attributes: [{{name: custom:attr.f, anyOf: \"{{{{ {expr} }}}}\"}}]}}, "
        )
    };
    let empty = |note: &str| {
        format!(
            "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf:\n\tattribute \
             'custom:attr.f' of Environment 'B' has no anyOf values after resolution. An empty \
             list is not allowed (Template Schemas §3.3.2); an expression that resolves to null \
             omits the field instead. {note}"
        )
    };
    let too_many = |note: &str| {
        format!(
            "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf:\n\tattribute \
             'custom:attr.f' of Environment 'B' has 51 anyOf values after resolution, exceeding \
             the maximum of 50 (Template Schemas §3.3.2). {note}"
        )
    };
    let step = "Resolved for Step 'S'.";
    let long = format!("[{}] if Param.X > 5 else ['a']", fifty_one.join(", "));
    // The expression, and its error for a note.
    type Row<'a> = (&'a str, &'a dyn Fn(&str) -> String);
    let rows: [Row; 2] = [("[] if Param.X > 5 else ['a']", &empty), (&long, &too_many)];
    for (expr, expected) in rows {
        let b = expr_hr(expr);
        // Superseded with a value that converts, so resolved in full.
        create_err(&grouped(&b, "", "5"), &[], &[&expected(step)]);
        // Superseded with a value that does not convert.
        create_err(
            &grouped(&b, "", "\"{{Param.Many}}\""),
            &[],
            &[&expected(step)],
        );
        // Resolved for no Step, so once for the Job.
        create_err(
            &grouped(&format!("enableIf: false, {b}"), "", "5"),
            &[],
            &[&expected(REQUIREMENTS_NOTE)],
        );
    }
}

/// A failing amount `max` checked for the Job names its field as a full
/// resolution names it.
#[test]
fn a_failing_max_checked_for_the_job_names_its_field() {
    let head = "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
                FEATURE_BUNDLE_1]\nname: J\n";
    let b = "hostRequirements: {amounts: [{name: amount.custom, max: \"{{ [1][Param.X] }}\"}]}, ";
    create_err(
        &grouped(&format!("enableIf: false, {b}"), "", "5").replacen(HEAD, head, 1),
        &[],
        &[
            "jobEnvironments[1] -> hostRequirements -> amounts[0] -> max:\n\tFormat string error: \
           hostRequirements amount max: Index 10 out of bounds for list of length 1. Resolved \
           once for the Job, since no Step resolved them, with every Env.Param.* and \
           Env.RawParam.* unresolved.",
        ],
    );
}

/// The errors of a superseded Environment checked with a value unresolved
/// are filed under the first of the Steps that share them, so they come
/// before a later Step's step 8 error.
#[test]
fn a_shared_superseded_check_is_filed_under_its_first_step() {
    let head = "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
                FEATURE_BUNDLE_1]\nname: J\n";
    let jt = format!(
        "{head}parameterDefinitions: [{{name: Many, type: STRING, default: many}}, {{name: I, \
         type: INT, default: 5}}]\n\
         jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
         - {{name: B, activation: ON_REQUEST, exclusiveGroup: G, envParameterDefinitions: \
         [{{name: N, type: INT}}], {}variables: {{V: b}}}}\n\
         - {{name: C, activation: ON_REQUEST, {}variables: {{V: c}}}}\n\
         steps:\n\
         - name: S0\n  dependencies: [{{environment: B, parameters: {{N: \"{{{{Param.Many}}}}\"}}}}]\n  \
         script: {{actions: {{onRun: {{command: x}}}}}}\n\
         - name: S1\n  dependencies: [{{environment: C}}]\n  \
         script: {{actions: {{onRun: {{command: x}}}}}}\n\
         - name: S2\n  dependencies: [{{environment: B, parameters: {{N: \"{{{{Param.Many}}}}\"}}}}]\n  \
         script: {{actions: {{onRun: {{command: x}}}}}}\n",
        requires("{{ ['a'][Param.I] }}"),
        requires("{{ ['a'][Param.I + 1] }}"),
    );
    assert_message(
        create(&jt, &[]),
        "Model validation error: 2 validation errors for JobTemplate\n\
         jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf[0]:\n\tFormat string \
         error: Index 5 out of bounds for list of length 1. Resolved for Steps 'S0' and 'S2'.\n  \
         ['a'][Param.I]\n  ~~~~~^~~~~~~~~\n\
         jobEnvironments[2] -> hostRequirements -> attributes[0] -> anyOf:\n\tFormat string \
         error: Index 6 out of bounds for list of length 1. Resolved for Step 'S1'.\n  \
         ['a'][Param.I + 1]\n  ~~~~~^~~~~~~~~~~~~",
    );
}

/// A list-form count that only the Job Parameter values decide is checked
/// with a value unresolved and for the Job, an item of type `string`
/// counting one value, as pass 8 counts it: template validation does not
/// know `Param.L`, so it accepts these, and job creation rejects them.
#[test]
fn a_count_the_job_parameters_decide_counts_a_string_item_as_one_value() {
    let fifty: Vec<String> = (0..50).map(|i| format!("v{i}")).collect();
    let job = |activation: &str, name: &str, field: &str, second: &str| {
        attribute_job(
            name,
            activation,
            field,
            &format!("\"{{{{Param.L}}}}\", {second}"),
        )
    };
    let os = "attr.worker.os.family";
    for (activation, note) in [
        ("exclusiveGroup: G, ", "Resolved for Step 'S'."),
        ("exclusiveGroup: G, enableIf: false, ", REQUIREMENTS_NOTE),
    ] {
        for second in [
            "\"{{ 'a' if Env.Param.N > 0 else 'b' }}\"",
            "\"x{{Env.Param.N}}\"",
        ] {
            create_err(
                &job(activation, "custom:attr.f", "anyOf", second),
                &[("L", &serde_json::to_string(&fifty).unwrap())],
                &[&format!(
                    "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf:\n\tattribute \
                     'custom:attr.f' of Environment 'E' has more than 50 anyOf values after \
                     resolution, exceeding the maximum of 50 (Template Schemas §3.3.2). {note}"
                )],
            );
        }
        create_err(
            &job(
                activation,
                os,
                "allOf",
                "\"{{ 'linux' if Env.Param.N > 0 else 'windows' }}\"",
            ),
            &[("L", r#"["linux"]"#)],
            &[&format!(
                "jobEnvironments[1] -> hostRequirements -> attributes[0] -> allOf:\n\t\
                 single-valued attribute cannot have more than 1 element after resolution. {note}"
            )],
        );
    }
}

/// A reworded count error names the attribute that broke the rule, by its
/// resolved name.
#[test]
fn a_reworded_count_error_names_its_own_attribute() {
    let b = "hostRequirements: {attributes: [{name: custom:attr.first, anyOf: [a]}, {name: \
             \"custom:attr.{{ 'sec' + 'ond' }}\", anyOf: \"{{ [] if Param.X > 5 else ['a'] }}\"}]}, ";
    create_err(
        &grouped(b, "", "\"{{Param.Many}}\""),
        &[],
        &[
            "jobEnvironments[1] -> hostRequirements -> attributes[1] -> anyOf:\n\tattribute \
           'custom:attr.second' of Environment 'B' has no anyOf values after resolution. An \
           empty list is not allowed (Template Schemas §3.3.2); an expression that resolves to \
           null omits the field instead. Resolved for Step 'S'.",
        ],
    );
}

/// An `anyOf` whose values are past the maximum gets the one count error,
/// not one per value, wherever job creation checks it, written as one
/// expression or as a list item that flattens: so a Job Parameter cannot
/// make the error grow with the list.
#[test]
fn a_list_past_the_maximum_gets_one_error_whatever_its_elements() {
    let head = HEAD.replace("EXPR]", "EXPR, FEATURE_BUNDLE_1]");
    let jt = |b: &str| {
        format!(
            "{head}parameterDefinitions:\n- {{name: N, type: INT, default: 60}}\n\
             - {{name: Many, type: STRING, default: many}}\n\
             jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
             - {{name: B, exclusiveGroup: G, {b}hostRequirements: {{attributes: [{{name: \
             custom:attr.f, anyOf: \"{{{{ [string(x) for x in range(Param.N)] }}}}\"}}]}}, \
             envParameterDefinitions: [{{name: P, type: INT}}], variables: {{V: b}}}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: B, parameters: {{P: \
             \"{{{{Param.Many}}}}\"}}}}]\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
        )
    };
    let error = |note: &str| {
        format!(
            "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf:\n\tattribute \
             'custom:attr.f' of Environment 'B' has 60 anyOf values after resolution, exceeding \
             the maximum of 50 (Template Schemas §3.3.2). {note}"
        )
    };
    create_err(&jt(""), &[], &[&error("Resolved for Step 'S'.")]);
    create_err(&jt("enableIf: false, "), &[], &[&error(REQUIREMENTS_NOTE)]);
    // The list form: one item that flattens to 60 values.
    let list = |b: &str| {
        jt(b).replace(
            "anyOf: \"{{ [string(x) for x in range(Param.N)] }}\"",
            "anyOf: [\"{{ [string(x) for x in range(Param.N)] }}\"]",
        )
    };
    let list_error = |note: &str| {
        format!(
            "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf:\n\tattribute \
             'custom:attr.f' of Environment 'B' has more than 50 anyOf values after \
             resolution, exceeding the maximum of 50 (Template Schemas §3.3.2). {note}"
        )
    };
    assert!(list("").contains("anyOf: [\""));
    create_err(&list(""), &[], &[&list_error("Resolved for Step 'S'.")]);
    create_err(
        &list("enableIf: false, "),
        &[],
        &[&list_error(REQUIREMENTS_NOTE)],
    );
    // A single-valued allOf of 60 valid values: the count error alone, as
    // in a full resolution, not the single-valued rule too.
    let os = |b: &str| {
        jt(b).replace(
            "name: custom:attr.f, anyOf: \"{{ [string(x) for x in range(Param.N)] }}\"",
            "name: attr.worker.os.family, allOf: \"{{ ['linux' for x in range(Param.N)] }}\"",
        )
    };
    let os_error = |note: &str| {
        format!(
            "jobEnvironments[1] -> hostRequirements -> attributes[0] -> allOf:\n\tattribute \
             'attr.worker.os.family' of Environment 'B' has 60 allOf values after resolution, \
             exceeding the maximum of 50 (Template Schemas §3.3.2). {note}"
        )
    };
    assert!(os("").contains("allOf: \"{{ ['linux'"));
    create_err(&os(""), &[], &[&os_error("Resolved for Step 'S'.")]);
    create_err(
        &os("enableIf: false, "),
        &[],
        &[&os_error(REQUIREMENTS_NOTE)],
    );
    // At template validation with the list known: the count error alone.
    let step = format!(
        "{head}steps:\n- name: S\n  hostRequirements: {{attributes: [{{name: \
         attr.worker.os.family, allOf: \"{{{{ ['linux' for x in range(60)] }}}}\"}}]}}\n  \
         script: {{actions: {{onRun: {{command: x}}}}}}\n"
    );
    job_err(
        &step,
        &[
            "steps[0] -> hostRequirements -> attributes[0] -> allOf:\n\tresolves to a list of 60 \
           elements, exceeding the maximum of 50.",
        ],
    );
}

/// A list-form field past the maximum gets its count error whatever its
/// items read, an item that fails to evaluate keeping its own error; a
/// field within the maximum keeps every value's error; and another
/// attribute's errors are kept beside a field past the maximum.
#[test]
fn only_a_list_past_the_maximum_drops_its_values_errors() {
    let head = HEAD.replace("EXPR]", "EXPR, FEATURE_BUNDLE_1]");
    let jt = |b: &str, attrs: &str| {
        format!(
            "{head}parameterDefinitions:\n- {{name: N, type: INT, default: 5000}}\n\
             - {{name: Many, type: STRING, default: many}}\n\
             - {{name: Two, type: INT, default: 2}}\n\
             - {{name: Bad, type: STRING, default: 'bad value!'}}\n\
             jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
             - {{name: B, exclusiveGroup: G, {b}hostRequirements: {{attributes: [{attrs}]}}, \
             envParameterDefinitions: [{{name: P, type: INT}}], variables: {{V: b}}}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: B, parameters: {{P: \
             \"{{{{Param.Many}}}}\"}}}}]\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
        )
    };
    let at = |path: &str, message: &str, note: &str| {
        format!("jobEnvironments[1] -> hostRequirements -> attributes[{path}:\n\t{message} {note}")
    };
    let count = |name: &str, field: &str| {
        format!(
            "attribute '{name}' of Environment 'B' has more than 50 {field} values after \
             resolution, exceeding the maximum of 50 (Template Schemas §3.3.2)."
        )
    };
    for (b, note) in [
        ("", "Resolved for Step 'S'."),
        ("enableIf: false, ", REQUIREMENTS_NOTE),
    ] {
        // An item that fails to evaluate, before one that flattens to
        // 5,000 bad values: its error and the count error.
        create_err(
            &jt(
                b,
                "{name: custom:attr.f, anyOf: [\"{{ ['a'][Param.Two] }}\", \
                 \"{{ [string(x) for x in range(Param.N)] }}\"]}",
            ),
            &[],
            &[
                &at(
                    "0] -> anyOf[0]",
                    "Format string error: Index 2 out of bounds for list of length 1.",
                    note,
                ),
                &at("0] -> anyOf", &count("custom:attr.f", "anyOf"), note),
            ],
        );
        // Another attribute's error beside a field past the maximum.
        create_err(
            &jt(
                b,
                "{name: custom:attr.g, anyOf: [\"{{ Param.Bad }}\"]}, {name: custom:attr.f, \
                 anyOf: [\"{{ ['v' + string(x) for x in range(Param.N)] }}\"]}",
            ),
            &[],
            &[
                &at(
                    "0] -> anyOf[0]",
                    "value 'bad value!' contains invalid characters.",
                    note,
                ),
                &at("1] -> anyOf", &count("custom:attr.f", "anyOf"), note),
            ],
        );
        // A single-valued allOf of exactly 50 bad values is within the
        // maximum: every value's error, then the single-valued rule.
        let mut expected: Vec<String> = (0..50)
            .map(|_| {
                at(
                    "0] -> allOf[0]",
                    "value 'bad!' is not valid for attr.worker.os.family.",
                    note,
                )
            })
            .collect();
        expected.push(at(
            "0] -> allOf",
            "single-valued attribute cannot have more than 1 element after resolution.",
            note,
        ));
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        create_err(
            &jt(
                b,
                "{name: attr.worker.os.family, allOf: [\"{{ ['bad!' for x in range(Param.N - \
                 4950)] }}\"]}",
            ),
            &[],
            &expected,
        );
    }
}
