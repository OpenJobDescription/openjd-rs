// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: an Environment's `exclusiveGroup` (Template Schemas §4 item
//! 7) at job creation, §7.4.1 step 6, and what template validation knows of
//! it (§4, after item 10).
//!
//! For each Step, of the Job Environments its Sessions would enter that
//! share a group and whose `enableIf` is not `false` for it, only the first
//! in the Job's Environment order is entered. The later ones are
//! superseded, which disables them for the Step (§3.2.2): the Step's values
//! for them are not checked, though an entry's keys still are, and each
//! still applies to the Step, so it is held to §3.2 constraint 7. A
//! superseded Environment's `enableIf` is still evaluated for the Step, only
//! to report its errors, with a value that fails to resolve or does not
//! convert read as `unresolved[T]`. Each superseded row of the Step's
//! statuses names the member that took the group. Template validation is
//! not given the Environment Templates to be attached, one of which may
//! take the group first, so it never counts a grouped Job Environment as
//! entered.

use openjd_model::job::{
    Document, EnvironmentScope, EnvironmentStatus, Job, Step, StepEnvironmentStatus,
    SupersedingEnvironment,
};

use crate::env_params_common::{
    at, below_minimum, create_err, create_ok, entered_own, job_err, job_ok,
    missing_parameters_message, rendered_values, table, two_wrap_layers, undeclared, HEAD, RUN,
    STEP, WRAP, WRAP_HEAD,
};

/// An `enableIf` that fails to evaluate: `int('abc')`.
const FAILING: &str = "envParameterDefinitions: [{name: S, type: STRING, default: abc}], \
                       enableIf: \"int(Env.Param.S) > 0\"";

/// The error of [`FAILING`] at `path`, evaluated for `steps`.
fn failing(path: &str, steps: &str) -> String {
    format!(
        "{path} -> enableIf:\n\tcould not be evaluated: Cannot convert 'abc' to int. Evaluated \
         for {steps}.\n  int(Env.Param.S) > 0\n  ^~~~~~~~~~~~~~~~"
    )
}

/// The constraint 7 error at `steps[step]` for Step `name` missing `names`
/// (`'P', 'Q'`) of Job Environment `label`.
fn missing(step: usize, name: &str, label: &str, names: &str) -> String {
    at(
        &format!("steps[{step}]"),
        &missing_parameters_message(name, &format!("'{names}' of Environment {label}")),
    )
}

/// Each Job-scope row of Step `step`'s statuses, as `name STATUS`, with
/// ` group=G` and ` by=W` when it has them.
fn rows(job: &Job, step: usize) -> Vec<String> {
    job.steps[step]
        .environment_statuses
        .iter()
        .flat_map(|s| &s.environments)
        .filter(|r| r.scope == EnvironmentScope::Job)
        .map(|r| {
            let mut row = format!("{} {}", r.environment, status_name(r.status));
            if let Some(g) = &r.exclusive_group {
                row.push_str(&format!(" group={g}"));
            }
            if let Some(w) = &r.superseded_by {
                assert_eq!(w.document, Document::JobTemplate, "{r:?}");
                assert_eq!(w.scope, EnvironmentScope::Job, "{r:?}");
                row.push_str(&format!(" by={}", w.environment));
            }
            row
        })
        .collect()
}

fn status_name(status: EnvironmentStatus) -> &'static str {
    match status {
        EnvironmentStatus::Entered => "ENTERED",
        EnvironmentStatus::Declined => "DECLINED",
        EnvironmentStatus::Disabled => "DISABLED",
        EnvironmentStatus::Superseded => "SUPERSEDED",
        _ => "OTHER",
    }
}

/// Job Environments `A` and `B` of group `G`, `A` with `a` (its own fields,
/// such as an `enableIf`) and `B` with a STRING parameter `P` without a
/// `default`, and one Step whose `dependencies` are `deps`.
fn a_and_b(a: &str, deps: &str) -> String {
    let deps = if deps.is_empty() {
        String::new()
    } else {
        format!("  dependencies: [{deps}]\n")
    };
    format!(
        "{HEAD}jobEnvironments:\n- {{name: A, exclusiveGroup: G, {a}variables: {{V: a}}}}\n\
         - {{name: B, exclusiveGroup: G, envParameterDefinitions: [{{name: P, type: STRING}}], \
         variables: {{V: b}}}}\nsteps:\n- name: S\n{deps}  {RUN}\n"
    )
}

/// What one row of [`only_the_first_job_environment_of_a_group_is_entered`]
/// checks.
enum Expect {
    /// Template validation rejects the Job Template with exactly these errors.
    Invalid(Vec<String>),
    /// Template validation accepts it and job creation fails with exactly
    /// these errors.
    Fails(Vec<String>),
    /// Template validation accepts it, and job creation gives Step 0
    /// exactly these [`rows`] and effective values ([`rendered_values`]).
    Steps0(Vec<&'static str>, Vec<&'static str>),
}

fn run(src: &str, expect: &Expect) {
    match expect {
        Expect::Invalid(errors) => {
            job_err(src, &errors.iter().map(String::as_str).collect::<Vec<_>>())
        }
        Expect::Fails(errors) => {
            job_ok(src);
            create_err(
                src,
                &[],
                &errors.iter().map(String::as_str).collect::<Vec<_>>(),
            );
        }
        Expect::Steps0(expected_rows, values) => {
            job_ok(src);
            let job = create_ok(src, &[]);
            assert_eq!(rows(&job, 0), *expected_rows);
            assert_eq!(rendered_values(&job.steps[0]), *values);
        }
    }
}

/// §4 item 7 and §7.4.1 step 6 for Job Environments: the first member of a
/// group whose `enableIf` does not disable it is entered, and the later
/// ones are superseded, naming it. A superseded member's values are not
/// checked or kept, but its entry's keys are checked, and it is held to
/// §3.2 constraint 7. Only a `false` `enableIf` lets the next member in: a
/// failed one, or one that reads a missing value, takes the group.
#[test]
fn only_the_first_job_environment_of_a_group_is_entered() {
    let b_supplied = "{environment: B, parameters: {P: p}}";
    // B's N has a minimum that the Step's value breaks.
    let b_low = |a: &str| {
        format!(
            "{HEAD}jobEnvironments:\n- {{name: A, exclusiveGroup: G, {a}variables: {{V: a}}}}\n\
             - {{name: B, exclusiveGroup: G, envParameterDefinitions: [{{name: P, type: STRING}}, \
             {{name: N, type: INT, minValue: 5, default: 5}}], variables: {{V: b}}}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: B, parameters: {{P: p, N: 1}}}}]\n  \
             {RUN}\n"
        )
    };
    let n_low = below_minimum("steps[0] -> dependencies[0] -> parameters -> N", "N", 1, 5);
    let expression_false = "enableIf: \"Job.Name == 'other'\", ";
    let rows_ab = vec!["A ENTERED group=G", "B SUPERSEDED group=G by=A"];
    let rows_ba = vec!["A DISABLED group=G", "B ENTERED group=G"];
    let table_rows: Vec<(&str, (String, Expect))> = vec![
        (
            "the first is entered and the second superseded, its values not kept",
            (a_and_b("", b_supplied), Expect::Steps0(rows_ab.clone(), vec![])),
        ),
        (
            "a superseded member's missing value",
            (
                a_and_b("", ""),
                Expect::Invalid(vec![missing(0, "S", "'B'", "P")]),
            ),
        ),
        (
            "a member of another group is entered",
            (
                a_and_b("", b_supplied).replace("name: B, exclusiveGroup: G", "name: B, exclusiveGroup: H"),
                Expect::Steps0(
                    vec!["A ENTERED group=G", "B ENTERED group=H"],
                    vec!["JobTemplate/B: P=string:p"],
                ),
            ),
        ),
        (
            "a member disabled by false does not supersede",
            (
                a_and_b("enableIf: false, ", b_supplied),
                Expect::Steps0(rows_ba.clone(), vec!["JobTemplate/B: P=string:p"]),
            ),
        ),
        (
            "a member disabled by an expression does not supersede",
            (
                a_and_b(expression_false, b_supplied),
                Expect::Steps0(rows_ba.clone(), vec!["JobTemplate/B: P=string:p"]),
            ),
        ),
        (
            "after a member disabled by an expression, the next one's missing value",
            (
                a_and_b(expression_false, ""),
                Expect::Invalid(vec![missing(0, "S", "'B'", "P")]),
            ),
        ),
        (
            "a superseded member's value is not checked",
            (b_low(""), Expect::Steps0(rows_ab.clone(), vec![])),
        ),
        (
            "an entered member's value is checked",
            (b_low(expression_false), Expect::Fails(vec![n_low.clone()])),
        ),
        (
            "a superseded member's entry keys are checked",
            (
                a_and_b("", "{environment: B, parameters: {Q: 1}}"),
                Expect::Invalid(vec![
                    undeclared("steps[0] -> dependencies[0]", "S", "Q", "'B'", "P"),
                    missing(0, "S", "'B'", "P"),
                ]),
            ),
        ),
        (
            "a failed enableIf takes the group",
            (
                b_low(&format!("{FAILING}, ")),
                Expect::Fails(vec![failing("jobEnvironments[0]", "Step 'S'")]),
            ),
        ),
        (
            // A's enableIf reads its Q, which has no value, so it is not
            // evaluated, and A takes the group. The entry for A has an
            // enableIf that reads Job.Name, so template validation leaves A
            // to job creation.
            "an enableIf that reads a missing value takes the group",
            (
                format!(
                    "{HEAD}jobEnvironments:\n\
                     - {{name: A, exclusiveGroup: G, envParameterDefinitions: [{{name: Q, type: \
                     STRING}}], enableIf: \"Env.Param.Q != ''\", variables: {{V: a}}}}\n\
                     - {{name: B, exclusiveGroup: G, envParameterDefinitions: [{{name: N, type: INT, \
                     minValue: 5, default: 5}}], variables: {{V: b}}}}\n\
                     steps:\n- name: S\n  dependencies: [{{environment: B, parameters: {{N: 1}}}}, \
                     {{environment: A, enableIf: \"Job.Name == 'J'\"}}]\n  {RUN}\n"
                ),
                Expect::Fails(vec![missing(0, "S", "'A'", "Q")]),
            ),
        ),
        (
            // A is entered; B, disabled, comes between it and C, which stays
            // superseded by A.
            "a later disabled member does not clear an entered one",
            (
                format!(
                    "{HEAD}jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
                     - {{name: B, exclusiveGroup: G, enableIf: false, variables: {{V: b}}}}\n\
                     - {{name: C, exclusiveGroup: G, variables: {{V: c}}}}\n{STEP}"
                ),
                Expect::Steps0(
                    vec![
                        "A ENTERED group=G",
                        "B SUPERSEDED group=G by=A",
                        "C SUPERSEDED group=G by=A",
                    ],
                    vec![],
                ),
            ),
        ),
        (
            // A, B and C of G; D of H between them. A is disabled, so B takes
            // G and C is superseded by B; D is entered.
            "two groups interleaved",
            (
                format!(
                    "{HEAD}jobEnvironments:\n\
                     - {{name: A, exclusiveGroup: G, enableIf: false, variables: {{V: a}}}}\n\
                     - {{name: D, exclusiveGroup: H, variables: {{V: d}}}}\n\
                     - {{name: B, exclusiveGroup: G, variables: {{V: b}}}}\n\
                     - {{name: E, exclusiveGroup: H, variables: {{V: e}}}}\n\
                     - {{name: C, exclusiveGroup: G, variables: {{V: c}}}}\n\
                     - {{name: F, variables: {{V: f}}}}\n{STEP}"
                ),
                Expect::Steps0(
                    vec![
                        "A DISABLED group=G",
                        "D ENTERED group=H",
                        "B ENTERED group=G",
                        "E SUPERSEDED group=H by=D",
                        "C SUPERSEDED group=G by=B",
                        "F ENTERED",
                    ],
                    vec![],
                ),
            ),
        ),
        (
            // An ON_REQUEST member the Step does not request is not
            // considered, so it neither takes the group nor is superseded.
            "a member the Step does not request",
            (
                format!(
                    "{HEAD}jobEnvironments:\n\
                     - {{name: A, activation: ON_REQUEST, exclusiveGroup: G, variables: {{V: a}}}}\n\
                     - {{name: B, exclusiveGroup: G, variables: {{V: b}}}}\n{STEP}"
                ),
                Expect::Steps0(vec!["B ENTERED group=G"], vec![]),
            ),
        ),
        (
            // A BY_DEFAULT member the Step declines does not take the group.
            "a declined member does not take the group",
            (
                format!(
                    "{HEAD}jobEnvironments:\n\
                     - {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
                     - {{name: B, exclusiveGroup: G, variables: {{V: b}}}}\n\
                     steps:\n- name: S\n  dependencies: [{{environment: A, enableIf: false}}]\n  \
                     {RUN}\n"
                ),
                Expect::Steps0(vec!["A DECLINED group=G", "B ENTERED group=G"], vec![]),
            ),
        ),
    ];
    table(&table_rows, |(src, expect)| run(src, expect));
}

/// Hostile input: a group whose earlier member is `DISABLED` for some Steps
/// only. Each Step decides the group with its own values: for a Step whose
/// value disables `A`, `B` is entered and its value checked; for the others
/// `B` is superseded by `A`, and its value is not checked.
#[test]
fn a_group_is_decided_for_each_step_with_its_own_values() {
    let src = format!(
        "{HEAD}jobEnvironments:\n\
         - {{name: A, exclusiveGroup: G, envParameterDefinitions: [{{name: On, type: BOOL, \
         default: true}}], enableIf: \"Env.Param.On\", variables: {{V: a}}}}\n\
         - {{name: B, exclusiveGroup: G, envParameterDefinitions: [{{name: N, type: INT, \
         minValue: 5, default: 5}}], variables: {{V: b}}}}\n\
         steps:\n\
         - name: S0\n  dependencies: [{{environment: B, parameters: {{N: '{{{{Param.N}}}}'}}}}]\n  {RUN}\n\
         - name: S1\n  dependencies: [{{environment: A, parameters: {{On: false}}}}, \
         {{environment: B, parameters: {{N: '{{{{Param.N}}}}'}}}}]\n  {RUN}\n\
         - name: S2\n  dependencies: [{{environment: B, parameters: {{N: '{{{{Param.N}}}}'}}}}]\n  {RUN}\n"
    )
    .replace(
        "jobEnvironments:",
        "parameterDefinitions: [{name: N, type: INT, default: 7}]\njobEnvironments:",
    );
    job_ok(&src);
    let job = create_ok(&src, &[]);
    for step in [0, 2] {
        assert_eq!(
            rows(&job, step),
            ["A ENTERED group=G", "B SUPERSEDED group=G by=A"],
            "step {step}"
        );
        assert_eq!(
            rendered_values(&job.steps[step]),
            ["JobTemplate/A: On=bool:true"]
        );
        assert_eq!(entered_own(&job, step), ["A"]);
    }
    assert_eq!(rows(&job, 1), ["A DISABLED group=G", "B ENTERED group=G"]);
    assert_eq!(rendered_values(&job.steps[1]), ["JobTemplate/B: N=int:7"]);
    assert_eq!(entered_own(&job, 1), ["B"]);
    // Below B's minimum: only S1, which enters B, checks it.
    create_err(
        &src,
        &[("N", "1")],
        &[&below_minimum(
            "steps[1] -> dependencies[1] -> parameters -> N",
            "N",
            1,
            5,
        )],
    );
}

/// A superseded Environment's `enableIf` is evaluated for the Step, after
/// the group is decided, so that its error is reported, and the Steps it
/// fails for share one error (§4 item 7, §7.4.1 step 6); a value it reads
/// that fails to resolve or does not convert is `unresolved[T]`, so an
/// error that depends on it is not reported, and one that holds whatever
/// it is, is. A missing value it reads is only a constraint 7 error.
#[test]
fn a_superseded_environments_enable_if_is_evaluated_for_the_step() {
    // B, superseded by A, reads N, which the Step gives as `n`.
    let grouped = |b_enable_if: &str, n: &str| {
        format!(
            "{HEAD}parameterDefinitions: [{{name: L, type: 'LIST[INT]', default: [1]}}, {{name: Z, \
             type: INT, default: 0}}]\n\
             jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
             - {{name: B, exclusiveGroup: G, enableIf: \"{b_enable_if}\", envParameterDefinitions: \
             [{{name: N, type: INT, minValue: 5}}], variables: {{V: b}}}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: B, parameters: {{N: {n}}}}}]\n  \
             {RUN}\n"
        )
    };
    let division = |source: &str| {
        format!(
            "jobEnvironments[1] -> enableIf:\n\tcould not be evaluated: Division by zero. \
             Evaluated for Step 'S'.\n  {source}\n  ~~~^~~~~~~~~~~~~~"
        )
    };
    let rows_ab = ["A ENTERED group=G", "B SUPERSEDED group=G by=A"];
    // A value below its minimum is not checked, and is read: 10 // 0.
    create_err(
        &grouped("10 // Env.Param.N > 0", "0"),
        &[],
        &[&division("10 // Env.Param.N > 0")],
    );
    // A value that fails to resolve is `unresolved[int]`: no error that
    // depends on it.
    for n in ["\"{{Param.L[5]}}\"", "\"{{'x'}}\""] {
        let job = create_ok(&grouped("10 // Env.Param.N > 0", n), &[]);
        assert_eq!(rows(&job, 0), rows_ab, "{n}");
    }
    // One that holds whatever it is, is reported.
    let independent = "10 // Param.Z > Env.Param.N";
    create_err(
        &grouped(independent, "\"{{'x'}}\""),
        &[],
        &[&format!(
            "jobEnvironments[1] -> enableIf:\n\tcould not be evaluated: Division by zero. \
             Evaluated for Step 'S'.\n  {independent}\n  ~~~^~~~~~~~~~"
        )],
    );
    // A missing value it reads stops it: only constraint 7 is reported.
    let missing_n = format!(
        "{HEAD}jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
         - {{name: B, exclusiveGroup: G, enableIf: \"10 // Env.Param.N > 0\", \
         envParameterDefinitions: [{{name: N, type: INT}}], variables: {{V: b}}}}\n{STEP}"
    );
    job_err(&missing_n, &[&missing(0, "S", "'B'", "N")]);
    // A superseded member's `false` result changes nothing.
    let job = create_ok(&grouped("Env.Param.N > 100", "1"), &[]);
    assert_eq!(rows(&job, 0), rows_ab);
}

/// Steps for which `B` is superseded share one evaluation of its `enableIf`
/// when the values it reads are equal, including which are unresolved, so
/// one error names them all; Steps that differ get one error each.
#[test]
fn superseded_steps_share_an_evaluation_by_their_values() {
    let src = |n0: &str, n1: &str| {
        format!(
            "{HEAD}jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
             - {{name: B, exclusiveGroup: G, enableIf: \"1 // Env.Param.Z > Env.Param.N\", \
             envParameterDefinitions: [{{name: N, type: INT}}, {{name: Z, type: INT, default: 0}}], \
             variables: {{V: b}}}}\n\
             steps:\n- name: S0\n  dependencies: [{{environment: B, parameters: {{N: {n0}}}}}]\n  {RUN}\n\
             - name: S1\n  dependencies: [{{environment: B, parameters: {{N: {n1}}}}}]\n  {RUN}\n"
        )
    };
    let error = |steps: &str| {
        format!(
            "jobEnvironments[1] -> enableIf:\n\tcould not be evaluated: Division by zero. \
             Evaluated for {steps}.\n  1 // Env.Param.Z > Env.Param.N\n  ~~^~~~~~~~~~~~~~"
        )
    };
    create_err(&src("1", "1"), &[], &[&error("Steps 'S0' and 'S1'")]);
    create_err(
        &src("\"{{'x'}}\"", "\"{{'y'}}\""),
        &[],
        &[&error("Steps 'S0' and 'S1'")],
    );
    create_err(
        &src("1", "\"{{'x'}}\""),
        &[],
        &[&error("Step 'S0'"), &error("Step 'S1'")],
    );
}

/// Hostile input: two wrapping Job Environments in one group. Template
/// validation counts neither, since an attached Environment of the group
/// may take it, and job creation counts only the one entered, so both
/// accept the template. A grouped and an ungrouped wrapping one are two
/// layers at job creation, which template validation leaves to it; and
/// with the first member disabled, the second is the one layer.
#[test]
fn the_single_layer_rule_counts_only_the_entered_member_of_a_group() {
    let jt = |a: &str, b_group: &str| {
        format!(
            "{WRAP_HEAD}jobEnvironments:\n- {{name: A, exclusiveGroup: G, {a}{WRAP}}}\n\
             - {{name: B, {b_group}{WRAP}}}\n{STEP}"
        )
    };
    let both = jt("", "exclusiveGroup: G, ");
    job_ok(&both);
    let job = create_ok(&both, &[]);
    assert_eq!(
        rows(&job, 0),
        ["A ENTERED group=G", "B SUPERSEDED group=G by=A"]
    );
    let disabled = jt("enableIf: \"Job.Name == 'other'\", ", "exclusiveGroup: G, ");
    job_ok(&disabled);
    let job = create_ok(&disabled, &[]);
    assert_eq!(rows(&job, 0), ["A DISABLED group=G", "B ENTERED group=G"]);
    let ungrouped = jt("", "");
    job_ok(&ungrouped);
    create_err(
        &ungrouped,
        &[],
        &[&two_wrap_layers("steps[0]", &["'A'", "'B'"])],
    );
    // Two ungrouped ones that are certainly entered are rejected by template
    // validation.
    job_err(
        &jt("", "").replace("exclusiveGroup: G, ", ""),
        &[&two_wrap_layers("steps[0]", &["'A'", "'B'"])],
    );
}

/// Each Step's statuses record every Job Environment's `exclusiveGroup`,
/// and a superseded row names the member that took the group; the JSON
/// carries both, skipped when absent, and round-trips.
#[test]
fn a_superseded_row_names_its_group_and_the_member_that_took_it() {
    let job = create_ok(&a_and_b("", "{environment: B, parameters: {P: p}}"), &[]);
    let statuses = job.steps[0].environment_statuses.as_ref().unwrap();
    assert_eq!(
        statuses.environments,
        [
            StepEnvironmentStatus {
                document: Document::JobTemplate,
                environment: "A".to_string(),
                scope: EnvironmentScope::Job,
                status: EnvironmentStatus::Entered,
                exclusive_group: Some("G".to_string()),
                superseded_by: None,
            },
            StepEnvironmentStatus {
                document: Document::JobTemplate,
                environment: "B".to_string(),
                scope: EnvironmentScope::Job,
                status: EnvironmentStatus::Superseded,
                exclusive_group: Some("G".to_string()),
                superseded_by: Some(SupersedingEnvironment {
                    document: Document::JobTemplate,
                    environment: "A".to_string(),
                    scope: EnvironmentScope::Job,
                }),
            },
        ]
    );
    let json = serde_json::to_value(&job.steps[0]).unwrap();
    assert_eq!(
        json["environmentStatuses"]["environments"],
        serde_json::json!([
            {"document": {"kind": "JobTemplate"}, "environment": "A", "scope": "JOB",
             "status": "ENTERED", "exclusiveGroup": "G"},
            {"document": {"kind": "JobTemplate"}, "environment": "B", "scope": "JOB",
             "status": "SUPERSEDED", "exclusiveGroup": "G",
             "supersededBy": {"document": {"kind": "JobTemplate"}, "environment": "A",
                              "scope": "JOB"}},
        ])
    );
    let decoded: Step = serde_json::from_value(json).unwrap();
    assert_eq!(decoded, job.steps[0]);
    assert!(!decoded.enters_job_environment(&Document::JobTemplate, "B"));
    assert_eq!(
        job.entered_job_environments(&decoded),
        job.entered_job_environments(&job.steps[0])
    );
    // An ungrouped Environment's row has neither key.
    let plain = create_ok(
        &format!("{HEAD}jobEnvironments:\n- {{name: A, variables: {{V: a}}}}\n{STEP}"),
        &[],
    );
    let json = serde_json::to_value(&plain.steps[0]).unwrap();
    assert_eq!(
        json["environmentStatuses"]["environments"][0],
        serde_json::json!({"document": {"kind": "JobTemplate"}, "environment": "A",
                           "scope": "JOB", "status": "ENTERED"})
    );
}

/// A group on an `ALWAYS` Environment (template validation rejects it,
/// §4 item 7 constraint 1; reachable by editing a decoded template) has no
/// effect: both Environments are entered, and no row records the group.
#[test]
fn a_group_on_an_always_environment_has_no_effect() {
    let src = format!(
        "{HEAD}jobEnvironments:\n- {{name: A, activation: ALWAYS, variables: {{V: a}}}}\n\
         - {{name: B, activation: ALWAYS, variables: {{V: b}}}}\n{STEP}"
    );
    let mut jt = job_ok(&src);
    for env in jt.job_environments.as_mut().unwrap() {
        env.exclusive_group = Some("G".to_string());
    }
    let job = crate::env_params_common::Submission::of(jt, &[])
        .create()
        .unwrap();
    assert_eq!(rows(&job, 0), ["A ENTERED", "B ENTERED"]);
}

/// A `jobEnvironments` entry whose name an earlier one has (a
/// template-validation error, reachable by editing a decoded template)
/// follows the first's decision, including its group's, and its row
/// records the first's group, not its own.
#[test]
fn a_duplicate_named_job_environment_follows_the_first() {
    let src = format!(
        "{HEAD}jobEnvironments:\n- {{name: A, exclusiveGroup: G, variables: {{V: a}}}}\n\
         - {{name: B, exclusiveGroup: G, variables: {{V: b}}}}\n{STEP}"
    );
    let mut jt = job_ok(&src);
    let mut dup = jt.job_environments.as_ref().unwrap()[1].clone();
    dup.exclusive_group = Some("H".to_string());
    jt.job_environments.as_mut().unwrap().push(dup);
    let sub = crate::env_params_common::Submission::of(jt, &[]);
    let job = sub.create().unwrap();
    assert_eq!(
        rows(&job, 0),
        [
            "A ENTERED group=G",
            "B SUPERSEDED group=G by=A",
            "B SUPERSEDED group=G by=A",
        ]
    );
    assert_eq!(entered_own(&job, 0), ["A"]);
}
