// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: `check_environment_templates` and
//! `known_environment_statuses`, the checks of
//! `create_job` that need no Job Parameter
//! values (Template Schemas §3.2, last paragraph), and the warnings only
//! they report.
//!
//! Each rejection is compared with what job creation reports for the same
//! submission. Every job creation in the `ENV_PARAMS` tests also checks
//! that `check_environment_templates` accepts the submission and that what
//! `known_environment_statuses` knows is what job creation decided
//! (`assert_known_statuses_agree` in `env_params_common.rs`).

use openjd_model::job::{EnvironmentScope, EnvironmentStatus, StepEnvironmentStatuses};
use openjd_model::{
    check_environment_templates, known_environment_statuses, CallerLimits, ModelError, PathElement,
    SubmissionWarning,
};

use crate::env_params_common::{
    always_disabled, amount_conflict, assert_errors, attached, attribute_conflict, table,
    template_ctx, two_wrap_layers, Attached, CONDA, DOCKER, ENV_HEAD, HEAD, PLAIN_HEAD, RUN, STEP,
    VIDEO, WRAP, WRAP_HEAD,
};

/// `check_environment_templates` of `s`, under the Job Template's own
/// context; its warnings' text.
fn check(s: &Attached) -> Result<Vec<String>, ModelError> {
    check_environment_templates(&s.jt, &s.attachments(), &template_ctx(&s.jt))
        .map(|w| w.iter().map(ToString::to_string).collect())
}

/// [`check`] of `jt_src` with `env_srcs` attached, which must succeed.
fn check_ok(jt_src: &str, env_srcs: &[&str]) -> Vec<String> {
    check(&attached(jt_src, env_srcs, &[])).unwrap_or_else(|e| panic!("check failed:\n{e}"))
}

/// The model an error is for with `attachments` attached.
fn model(attachments: usize) -> &'static str {
    if attachments == 0 {
        "JobTemplate"
    } else {
        "Submission"
    }
}

/// [`check`] of `jt_src` with `env_srcs` attached, which must fail with
/// exactly `expected`.
fn check_err(jt_src: &str, env_srcs: &[&str], expected: &[&str]) -> ModelError {
    let err = check(&attached(jt_src, env_srcs, &[])).expect_err("expected check to fail");
    assert_errors(&err.to_string(), model(env_srcs.len()), expected);
    err
}

/// [`check`] and job creation with Job Parameter values `params` fail with
/// the same text, which is exactly `expected`.
fn same_as_create(jt_src: &str, env_srcs: &[&str], params: &[(&str, &str)], expected: &[&str]) {
    let checked = check_err(jt_src, env_srcs, expected);
    let s = attached(jt_src, env_srcs, params);
    let created = s.create().expect_err("expected job creation to fail");
    assert_eq!(checked.to_string(), created.to_string());
}

/// The statuses `known_environment_statuses` gives `s`'s Steps.
fn known(s: &Attached) -> Vec<StepEnvironmentStatuses> {
    known_environment_statuses(&s.jt, &s.attachments(), &template_ctx(&s.jt))
}

/// Step `step`'s rows in `statuses` as `(environment, status)`.
fn rows(statuses: &[StepEnvironmentStatuses], step: usize) -> Vec<(String, EnvironmentStatus)> {
    statuses[step]
        .environments
        .iter()
        .map(|r| (r.environment.clone(), r.status))
        .collect()
}

/// `(name, status)` pairs, owned.
fn want(pairs: &[(&str, EnvironmentStatus)]) -> Vec<(String, EnvironmentStatus)> {
    pairs.iter().map(|(n, s)| (n.to_string(), *s)).collect()
}

use EnvironmentStatus::{Declined, Disabled, Entered, NotKnown, Superseded};

/// An Environment Template `name` of activation `activation`, with the
/// block lines `body` after its `activation`.
fn attached_env(name: &str, activation: &str, body: &str) -> String {
    format!("{ENV_HEAD}environment:\n  name: {name}\n  activation: {activation}\n{body}")
}

// ---------------------------------------------------------------------
// Job.EnvNames is the combined Job's
// ---------------------------------------------------------------------

/// A Job Template with `FEATURE_BUNDLE_1` whose `jobEnvironments` entry
/// `Own`'s `onEnter` `timeout` is `timeout`.
fn timeout_job(timeout: &str) -> String {
    format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
         FEATURE_BUNDLE_1]\nname: J\njobEnvironments:\n- name: Own\n  script:\n    actions:\n      \
         onEnter: {{command: x, timeout: \"{timeout}\"}}\n{STEP}"
    )
}

/// A plain attached Environment `A`.
fn plain_attached(name: &str) -> String {
    format!("{ENV_HEAD}environment: {{name: {name}, variables: {{V: v}}}}\n")
}

/// `check_environment_templates` gives `Job.EnvNames` the combined Job's
/// value, as job creation does (§7.4.1 step 1): an action `timeout` that
/// the list makes invalid is rejected with job creation's message, at its
/// path, and one it makes valid is accepted. Without an attachment the
/// list has one name, so the template's own validation, which does not
/// know it, passes.
#[test]
fn an_action_timeout_that_reads_job_env_names() {
    let jt = timeout_job("{{ len(Job.EnvNames) - 3 }}");
    let a = plain_attached("A");
    let error = "JobTemplate -> jobEnvironments[0] -> script -> actions -> onEnter -> timeout:\n\t\
                 timeout must be > 0.";
    same_as_create(&jt, &[&a], &[], &[error]);
    // Three Environments of the Job: 3 - 3 is 0, still invalid; four: 1.
    let b = plain_attached("B");
    same_as_create(&jt, &[&a, &b], &[], &[error]);
    let c = plain_attached("C");
    assert_eq!(check_ok(&jt, &[&a, &b, &c]), Vec::<String>::new());
    attached(&jt, &[&a, &b, &c], &[]).create_ok();
    // Without an attachment: one name.
    same_as_create(
        &jt,
        &[],
        &[],
        &["jobEnvironments[0] -> script -> actions -> onEnter -> timeout:\n\ttimeout must be > 0."],
    );
}

/// An attached Environment's own `timeout` reads the combined Job's list
/// too, under its own document's profile.
#[test]
fn an_attached_action_timeout_that_reads_job_env_names() {
    let jt = format!("{HEAD}jobEnvironments:\n- {{name: Own, variables: {{V: v}}}}\n{STEP}");
    let a = "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR, \
             FEATURE_BUNDLE_1]\nenvironment:\n  name: A\n  script:\n    actions:\n      onEnter: \
             {command: x, timeout: \"{{ len(Job.EnvNames) - 2 }}\"}\n";
    same_as_create(
        &jt,
        &[a],
        &[],
        &[
            "EnvironmentTemplate[0] -> environment -> script -> actions -> onEnter -> timeout:\n\t\
           timeout must be > 0.",
        ],
    );
    let b = plain_attached("B");
    assert_eq!(check_ok(&jt, &[a, &b]), Vec::<String>::new());
    attached(&jt, &[a, &b], &[]).create_ok();
}

/// An entry's parameter value that reads `Job.EnvNames` is resolved with
/// the combined Job's list where job creation certainly resolves it: an
/// index past its end is rejected with job creation's message.
#[test]
fn a_parameter_value_that_reads_job_env_names() {
    let jt = format!(
        "{HEAD}jobEnvironments:\n- name: Own\n  envParameterDefinitions: [{{name: N, type: \
         STRING}}]\n  variables: {{V: v}}\nsteps:\n- name: S\n  dependencies:\n  - environment: \
         Own\n    parameters: {{N: \"{{{{ Job.EnvNames[2] }}}}\"}}\n  {RUN}\n"
    );
    let a = plain_attached("A");
    let checked = check(&attached(&jt, &[&a], &[])).expect_err("expected check to fail");
    let created = attached(&jt, &[&a], &[])
        .create()
        .expect_err("expected job creation to fail");
    assert_eq!(checked.to_string(), created.to_string());
    let b = plain_attached("B");
    assert_eq!(check_ok(&jt, &[&a, &b]), Vec::<String>::new());
    let job = attached(&jt, &[&a, &b], &[]).create_ok();
    assert!(format!("{:?}", job.steps[0].environment_parameters).contains("Own"));
}

/// A variable named like a field that job creation resolves per Step
/// (`enableIf`, `hostRequirements`, `parameters`, `parameterSpace`,
/// `envParameterDefinitions`) is checked like one named `V`: a value that
/// `Job.EnvNames` alone makes invalid is rejected with job creation's text,
/// at its path, in a Job Environment, a Step Environment and an attached
/// Environment.
#[test]
fn a_variable_named_like_a_field_left_to_job_creation() {
    let value = "\"{{ Job.EnvNames[5] }}\"";
    let mut failures = Vec::new();
    for name in [
        "V",
        "enableIf",
        "hostRequirements",
        "parameters",
        "parameterSpace",
        "envParameterDefinitions",
    ] {
        let vars = format!("variables: {{{name}: {value}}}");
        let cases = [
            (
                "a Job Environment's",
                format!("{HEAD}jobEnvironments:\n- {{name: Own, {vars}}}\n{STEP}"),
                plain_attached("A"),
                format!("JobTemplate -> jobEnvironments[0] -> variables -> {name}:"),
            ),
            (
                "a Step Environment's",
                format!(
                    "{HEAD}steps:\n- name: S\n  stepEnvironments: [{{name: L, {vars}}}]\n  {RUN}\n"
                ),
                plain_attached("A"),
                format!("JobTemplate -> steps[0] -> stepEnvironments[0] -> variables -> {name}:"),
            ),
            (
                "an attached Environment's",
                format!("{HEAD}{STEP}"),
                format!("{ENV_HEAD}environment: {{name: A, {vars}}}\n"),
                format!("EnvironmentTemplate[0] -> environment -> variables -> {name}:"),
            ),
        ];
        for (site, jt, a, path) in cases {
            let checked = check(&attached(&jt, &[&a], &[])).map_err(|e| e.to_string());
            let created = attached(&jt, &[&a], &[])
                .create()
                .map(|_| ())
                .map_err(|e| e.to_string());
            let agrees =
                matches!((&checked, &created), (Err(c), Err(j)) if c == j && j.contains(&path));
            if !agrees {
                failures.push(format!(
                    "{site} variable {name}:\n  check: {checked:?}\n  create: {created:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ---------------------------------------------------------------------
// Warnings
// ---------------------------------------------------------------------

/// The RFC's video sample passes with each sample Environment and with
/// none, warning of each optional entry that names nothing: eight with
/// neither attached, four with one. Its Conda Environment's `enableIf`
/// reads only `Packages`, which every Step supplies as a literal, so it is
/// decided before the Job is created as at job creation: each Step enters
/// Conda, and Docker, of the same group after it, is superseded.
#[test]
fn the_sample_job_with_each_sample_environment() {
    for (envs, warned) in [
        (vec![], 8),
        (vec![CONDA], 4),
        (vec![DOCKER], 4),
        (vec![CONDA, DOCKER], 0),
    ] {
        let s = attached(VIDEO, &envs, &[]);
        let warnings = check(&s).unwrap();
        assert_eq!(warnings.len(), warned, "{warnings:?}");
        assert!(
            warnings.iter().all(|w| w.contains("so it has no effect")),
            "{warnings:?}"
        );
        s.create_ok();
    }
    let s = attached(VIDEO, &[CONDA, DOCKER], &[]);
    let statuses = known(&s);
    assert_eq!(statuses.len(), 4);
    for i in 0..4 {
        assert_eq!(
            rows(&statuses, i),
            want(&[("Conda", Entered), ("Docker", Superseded)])
        );
    }
}

/// §3.2.1 item 4: an attachment named like a `jobEnvironments` entry gets
/// a warning at its name, when the Job Template lists `ENV_PARAMS`; item
/// 5: one named like a `stepEnvironments` entry of some Steps, naming
/// them; item 2: an enabled optional entry that names nothing, at its
/// `environment`. Without `ENV_PARAMS` the Job Template has no entries, and
/// the submission gets no warning. Job creation reports none.
#[test]
fn the_warnings() {
    let jt = format!(
        "{HEAD}jobEnvironments:\n- {{name: Own, variables: {{V: v}}}}\nsteps:\n- name: S\n  \
         stepEnvironments: [{{name: Step, variables: {{V: v}}}}]\n  dependencies:\n  - \
         {{environment: Missing, required: false}}\n  {RUN}\n- name: T\n  stepEnvironments: \
         [{{name: Step, variables: {{V: v}}}}]\n  {RUN}\n"
    );
    let own = plain_attached("Own");
    let step = plain_attached("Step");
    assert_eq!(
        check_ok(&jt, &[&own, &step]),
        [
            "EnvironmentTemplate[0] -> environment -> name: Environment 'Own' has the same name \
             as a jobEnvironments entry of the Job Template, so no 'environment:' dependency of \
             the Job Template can reach it (Template Schemas §3.2.1 item 4).",
            "EnvironmentTemplate[1] -> environment -> name: Environment 'Step' has the same name \
             as a stepEnvironments entry of Steps 'S' and 'T', so no 'environment:' dependency of \
             those Steps can reach it (Template Schemas §3.2.1 item 5).",
            "JobTemplate -> steps[0] -> dependencies[0] -> environment: names Environment \
             'Missing', which is not a jobEnvironments entry of the Job Template, and none of the \
             attached Environment Templates (EnvironmentTemplate[0], EnvironmentTemplate[1]) \
             defines it. The entry has 'required: false', so it has no effect (Template Schemas \
             §3.2.1 item 2).",
        ]
    );
    attached(&jt, &[&own, &step], &[]).create_ok();
    // Without attachments the paths are relative to the Job Template.
    assert_eq!(
        check_ok(&jt, &[]),
        ["steps[0] -> dependencies[0] -> environment: names Environment 'Missing', which is not \
          a jobEnvironments entry of the Job Template, and no Environment Template is attached. \
          The entry has 'required: false', so it has no effect (Template Schemas §3.2.1 item \
          2)."]
    );
    // Without ENV_PARAMS in the Job Template: none.
    let plain =
        format!("{PLAIN_HEAD}jobEnvironments:\n- {{name: Own, variables: {{V: v}}}}\n{STEP}");
    assert_eq!(check_ok(&plain, &[&own]), Vec::<String>::new());
}

// ---------------------------------------------------------------------
// What check reports, against job creation
// ---------------------------------------------------------------------

/// What `check` and job creation give for a [`Case`].
enum Gives {
    /// Both fail, job creation with no Job Parameter values, with the same
    /// text, exactly these errors.
    Same(Vec<String>),
    /// `check` passes with exactly these warnings, and job creation with no
    /// Job Parameter values succeeds.
    Passes(Vec<String>),
    /// `check` passes with no warnings, and job creation with no Job
    /// Parameter values fails with exactly these errors: a violation that
    /// is not certain before the Job is created.
    Later(Vec<String>),
}

/// A table row: a Job Template, its attachments, and what they give.
type Case = (String, Vec<String>, Gives);

/// `v`, borrowed.
fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

/// `v`, owned.
fn own(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// A [`Case`].
fn case(jt: &str, envs: &[&str], gives: Gives) -> Case {
    (jt.to_string(), own(envs), gives)
}

/// Check a [`Case`].
fn gives((jt, envs, gives): &Case) {
    let envs: Vec<&str> = envs.iter().map(String::as_str).collect();
    match gives {
        Gives::Same(expected) => same_as_create(jt, &envs, &[], &strs(expected)),
        Gives::Passes(expected) => {
            assert_eq!(check_ok(jt, &envs), *expected);
            attached(jt, &envs, &[]).create_ok();
        }
        Gives::Later(expected) => {
            assert_eq!(check_ok(jt, &envs), Vec::<String>::new());
            let err = attached(jt, &envs, &[])
                .create()
                .expect_err("expected job creation to fail");
            assert_errors(&err.to_string(), model(envs.len()), &strs(expected));
        }
    }
}

/// One Step `S` whose `dependencies` are `deps` (a flow sequence's
/// contents), after [`HEAD`] and `body`.
fn one_step(body: &str, deps: &str) -> String {
    format!("{HEAD}{body}steps:\n- name: S\n  dependencies: [{deps}]\n  {RUN}\n")
}

/// The constraint 7 error at `steps[0]`, Step `S`, for the attached
/// Environments' `missing` parameters.
fn missing_attached(missing: &str) -> String {
    format!(
        "JobTemplate -> steps[0]:\n\tStep 'S' does not supply required parameter {missing}. In \
         an 'environment:' dependency, a Step must supply every parameter without a default of \
         each Environment that applies to it (every attached Environment with activation \
         ALWAYS, each one with activation BY_DEFAULT that the Step does not decline, and each \
         one with activation ON_REQUEST that the Step requests; Template Schemas §3.2.1), \
         whatever that Environment's own enableIf is."
    )
}

/// An attached Environment `name` of `activation` with the parameter
/// `N: INT` without a default.
fn needs_n(name: &str, activation: &str) -> String {
    attached_env(
        name,
        activation,
        "  envParameterDefinitions: [{name: N, type: INT, minValue: 1}]\n  variables: {V: v}\n",
    )
}

/// A Job Parameter `F` (BOOL, default true), whose value an `enableIf`
/// reads, so that `enableIf` is not known before the Job is created.
const F: &str = "parameterDefinitions: [{name: F, type: BOOL, default: true}]\n";

/// §3.2.1 resolution, constraints 5 to 7, and a disabled entry (§3.2 item
/// 3.2) at `check`: a violation that holds whatever the Job Parameter
/// values are is rejected with job creation's message; one that depends on
/// an `enableIf` not known before the Job is created (an entry's or an
/// Environment's that reads `Param.F`), or on a format-string value, is
/// left to job creation.
#[test]
fn what_check_rejects() {
    let n = "'N' of Environment 'A' (EnvironmentTemplate[0])";
    let a_on_request = needs_n("A", "ON_REQUEST");
    let a_always = needs_n("A", "ALWAYS");
    let entry = "JobTemplate -> steps[0] -> dependencies[0]";
    let entry_ambiguous = format!(
        "{entry} -> environment:\n\tnames Environment 'A', which 2 attached Environment \
         Templates define (EnvironmentTemplate[0], EnvironmentTemplate[1]); an entry must match \
         exactly one (Template Schemas §3.2.1 item 3)."
    );
    let not_found = format!(
        "{entry} -> environment:\n\tnames Environment 'Nope', which is not a jobEnvironments \
         entry of the Job Template, and none of the attached Environment Templates \
         (EnvironmentTemplate[0]) defines it. The entry is required; set 'required: false' if \
         the Step can run without the Environment (Template Schemas §3.2.1 item 2)."
    );
    let undeclared = format!(
        "{entry} -> parameters -> Bogus:\n\tStep 'S' supplies parameter 'Bogus' to Environment \
         'A' (EnvironmentTemplate[0]), which declares no such parameter. Declared: N."
    );
    let below =
        format!("{entry} -> parameters -> N:\n\tParameter 'N': value 0 is less than minimum 1");
    table(
        &[
            (
                "a required entry that names nothing",
                case(
                    &one_step("", "{environment: Nope}"),
                    &[&plain_attached("A")],
                    Gives::Same(vec![not_found.clone()]),
                ),
            ),
            (
                "a required entry that names nothing, not known to be enabled",
                case(
                    &one_step(F, "{environment: Nope, enableIf: \"Param.F\"}"),
                    &[&plain_attached("A")],
                    Gives::Later(vec![not_found]),
                ),
            ),
            (
                "an enabled entry naming two attachments",
                case(
                    &one_step("", "{environment: A}"),
                    &[&plain_attached("A"), &plain_attached("A")],
                    Gives::Same(vec![entry_ambiguous.clone()]),
                ),
            ),
            (
                "an entry naming two attachments, not known to be enabled",
                case(
                    &one_step(F, "{environment: A, enableIf: \"Param.F\"}"),
                    &[&plain_attached("A"), &plain_attached("A")],
                    Gives::Later(vec![entry_ambiguous]),
                ),
            ),
            (
                "constraint 5: an undeclared key",
                case(
                    &one_step("", "{environment: A, parameters: {N: 1, Bogus: x}}"),
                    &[&a_on_request],
                    Gives::Same(vec![undeclared.clone()]),
                ),
            ),
            (
                "constraint 5: an undeclared key, not known to be requested",
                case(
                    &one_step(
                        F,
                        "{environment: A, enableIf: \"Param.F\", parameters: {N: 1, Bogus: x}}",
                    ),
                    &[&a_on_request],
                    Gives::Later(vec![undeclared]),
                ),
            ),
            (
                "constraint 6: a literal below the minimum",
                case(
                    &one_step("", "{environment: A, parameters: {N: 0}}"),
                    &[&a_on_request],
                    Gives::Same(vec![below.clone()]),
                ),
            ),
            (
                "constraint 6: a format-string value is left to job creation",
                case(
                    &one_step(
                        "parameterDefinitions: [{name: P, type: INT, default: 0}]\n",
                        "{environment: A, parameters: {N: \"{{Param.P}}\"}}",
                    ),
                    &[&a_on_request],
                    Gives::Later(vec![below.clone()]),
                ),
            ),
            (
                "constraint 6: a value Job.EnvNames decides, below the minimum",
                case(
                    &one_step(
                        "",
                        "{environment: A, parameters: {N: \"{{ len(Job.EnvNames) - 1 }}\"}}",
                    ),
                    &[&a_on_request],
                    Gives::Same(vec![below.clone()]),
                ),
            ),
            (
                "constraint 6: a value that also reads a Job Parameter is left to job creation",
                case(
                    &one_step(
                        "parameterDefinitions: [{name: P, type: INT, default: 1}]\n",
                        "{environment: A, parameters: {N: \"{{ len(Job.EnvNames) - Param.P }}\"}}",
                    ),
                    &[&a_on_request],
                    Gives::Later(vec![below.clone()]),
                ),
            ),
            (
                "constraint 6: a value Step.Name decides",
                case(
                    &one_step("", "{environment: A, parameters: {S: \"{{ Step.Name }}\"}}"),
                    &[&attached_env(
                        "A",
                        "ON_REQUEST",
                        "  envParameterDefinitions: [{name: S, type: STRING, allowedValues: \
                         [x]}]\n  variables: {V: v}\n",
                    )],
                    Gives::Same(vec![format!(
                        "{entry} -> parameters -> S:\n\tParameter 'S': value 'S' is not in \
                         allowed values"
                    )]),
                ),
            ),
            (
                "constraint 7: a missing parameter",
                case(
                    &one_step("", "{environment: A}"),
                    &[&a_on_request],
                    Gives::Same(vec![missing_attached(n)]),
                ),
            ),
            (
                "constraint 7: an ALWAYS one, with no entry",
                case(
                    &format!("{HEAD}{STEP}"),
                    &[&a_always],
                    Gives::Same(vec![missing_attached(n)]),
                ),
            ),
            (
                "constraint 7: an entry not known to be enabled may supply the value",
                case(
                    &one_step(F, "{environment: A, enableIf: \"Param.F\"}"),
                    &[&a_always],
                    Gives::Later(vec![missing_attached(n)]),
                ),
            ),
            (
                "a disabled entry for an ALWAYS attachment",
                case(
                    &one_step("", "{environment: A, enableIf: false}"),
                    &[&plain_always("A")],
                    Gives::Same(vec![always_disabled(
                        &format!("{entry} -> enableIf"),
                        "S",
                        "'A' (EnvironmentTemplate[0])",
                    )]),
                ),
            ),
            (
                "an entry for an ALWAYS attachment, not known to be enabled",
                case(
                    &one_step(
                        "parameterDefinitions: [{name: F, type: BOOL, default: false}]\n",
                        "{environment: A, enableIf: \"Param.F\"}",
                    ),
                    &[&plain_always("A")],
                    Gives::Later(vec![always_disabled(
                        &format!("{entry} -> enableIf"),
                        "S",
                        "'A' (EnvironmentTemplate[0])",
                    )]),
                ),
            ),
        ],
        gives,
    );
}

/// A plain attached Environment `name` with `activation: ALWAYS`.
fn plain_always(name: &str) -> String {
    attached_env(name, "ALWAYS", "  variables: {V: v}\n")
}

/// §3.2.1 items 3 to 5 at `check`: attachments no entry can reach, named
/// like a `jobEnvironments` entry, like another attachment, or like a
/// `stepEnvironments` entry of a Step, are rejected with job creation's
/// message where a parameter without a default has no Step to supply it,
/// and otherwise warned about (items 4 and 5).
#[test]
fn unreachable_attachments() {
    let own_n = format!("{HEAD}jobEnvironments:\n- {{name: A, variables: {{V: v}}}}\n{STEP}");
    let unreachable = |doc: usize, why: &str| {
        format!(
            "EnvironmentTemplate[{doc}] -> environment -> envParameterDefinitions:\n\t\
             Environment 'A' {why}, and it has parameters without a default that no Step can \
             supply: N. Its activation is BY_DEFAULT, so every Session enters it, and the \
             submission is rejected (§3.2.1)."
        )
    };
    let item_4 = "has the same name as a jobEnvironments entry of the Job Template, so no \
                  'environment:' dependency can reach it (Template Schemas §3.2.1 item 4)";
    let named_like_step = format!(
        "{HEAD}steps:\n- name: S\n  stepEnvironments: [{{name: A, variables: {{V: v}}}}]\n  \
         {RUN}\n"
    );
    table(
        &[
            (
                "named like a jobEnvironments entry, with a parameter no Step can supply",
                case(
                    &own_n,
                    &[&needs_n("A", "BY_DEFAULT")],
                    Gives::Same(vec![unreachable(0, item_4)]),
                ),
            ),
            (
                "named like a jobEnvironments entry: a warning",
                case(
                    &own_n,
                    &[&plain_attached("A")],
                    Gives::Passes(own(&["EnvironmentTemplate[0] -> environment -> name: \
                                         Environment 'A' has the same name as a jobEnvironments \
                                         entry of the Job Template, so no 'environment:' \
                                         dependency of the Job Template can reach it (Template \
                                         Schemas §3.2.1 item 4)."])),
                ),
            ),
            (
                "two attachments of one name and a parameter no Step can supply",
                case(
                    &format!("{HEAD}{STEP}"),
                    &[&needs_n("A", "BY_DEFAULT"), &plain_attached("A")],
                    Gives::Same(vec![
                        "EnvironmentTemplate[0] -> environment -> envParameterDefinitions:\n\t\
                         Environment 'A' is defined by 2 attached Environment Templates \
                         (EnvironmentTemplate[0], EnvironmentTemplate[1]), so no enabled \
                         'environment:' dependency can reach it (Template Schemas §3.2.1 item \
                         3), and it has parameters without a default that no Step can supply: \
                         N. Its activation is BY_DEFAULT, so it applies to every Step that does \
                         not decline it with a disabled entry, and at least one Step does not \
                         decline it, and the submission is rejected (§3.2.1)."
                            .to_string(),
                    ]),
                ),
            ),
            (
                "two attachments of one name that no entry names",
                case(
                    &format!("{HEAD}{STEP}"),
                    &[&plain_attached("A"), &plain_attached("A")],
                    Gives::Passes(vec![]),
                ),
            ),
            (
                "named like a stepEnvironments entry, with a parameter the Step cannot supply",
                case(
                    &named_like_step,
                    &[&needs_n("A", "BY_DEFAULT")],
                    Gives::Same(vec![
                        "JobTemplate -> steps[0]:\n\tcannot supply the parameters without a \
                         default of Environment 'A' (EnvironmentTemplate[0]): N. It has the same \
                         name as a stepEnvironments entry of this Step, so no 'environment:' \
                         dependency of this Step can reach it (Template Schemas §3.2.1 item 5), \
                         and its activation is BY_DEFAULT, so it applies to this Step (§3.2 \
                         constraint 7)."
                            .to_string(),
                    ]),
                ),
            ),
            (
                "named like a stepEnvironments entry: a warning",
                case(
                    &named_like_step,
                    &[&plain_attached("A")],
                    Gives::Passes(own(&["EnvironmentTemplate[0] -> environment -> name: \
                                         Environment 'A' has the same name as a \
                                         stepEnvironments entry of Step 'S', so no \
                                         'environment:' dependency of that Step can reach it \
                                         (Template Schemas §3.2.1 item 5)."])),
                ),
            ),
        ],
        gives,
    );
}

/// §3.2 constraint 7 for an attachment no enabled entry can reach (§3.2.1
/// items 3 and 4, and an attachment to a Job Template that does not list
/// `ENV_PARAMS`, §3.2 item 3), with a parameter without a `default`: it applies to every
/// Step that does not decline it whatever its own `enableIf`, so `check`
/// rejects the submission with job creation's error whether that
/// `enableIf` is absent, a literal, or an expression `check` cannot
/// evaluate, and for each `activation` that applies without an entry.
#[test]
fn an_unreachable_attachment_is_held_to_constraint_7_whatever_its_enable_if() {
    let own_a = format!("{HEAD}jobEnvironments:\n- {{name: A, variables: {{V: v}}}}\n{STEP}");
    let plain = format!("{HEAD}{STEP}");
    let item_4 = "has the same name as a jobEnvironments entry of the Job Template, so no \
                  'environment:' dependency can reach it (Template Schemas §3.2.1 item 4)";
    let item_3 = "is defined by 2 attached Environment Templates (EnvironmentTemplate[0], \
                  EnvironmentTemplate[1]), so no enabled 'environment:' dependency can reach it \
                  (Template Schemas §3.2.1 item 3)";
    let unreachable = |doc: usize, why: &str, how: &str| {
        format!(
            "EnvironmentTemplate[{doc}] -> environment -> envParameterDefinitions:\n\t\
             Environment 'A' {why}, and it has parameters without a default that no Step can \
             supply: N. {how}, and the submission is rejected (§3.2.1)."
        )
    };
    let by_default = "Its activation is BY_DEFAULT, so it applies to every Step whatever its \
                      enableIf and exclusiveGroup (§3.2 constraint 7)";
    let declinable = "Its activation is BY_DEFAULT, so it applies to every Step that does not \
                      decline it with a disabled entry, whatever its enableIf and exclusiveGroup \
                      (§3.2 constraint 7), and at least one Step does not decline it";
    let always = "Its activation is ALWAYS, so every Session enters it";
    let no_env_params = "is attached to a Job Template that does not list ENV_PARAMS, so no \
                         'environment:' dependency can reach it (Template Schemas §3.2 item 3)";
    let expr_only =
        format!("specificationVersion: jobtemplate-2023-09\nextensions: [EXPR]\nname: J\n{STEP}");
    let no_extensions = format!("{PLAIN_HEAD}{STEP}");
    let needs_n_if = |activation: &str, enable_if: &str| {
        attached_env(
            "A",
            activation,
            &format!(
                "  enableIf: {enable_if}\n  envParameterDefinitions: [{{name: N, type: INT}}]\n  \
                 variables: {{V: v}}\n"
            ),
        )
    };
    let mut rows = Vec::new();
    // An expression that reads the Job's name, which `check` does not know,
    // and one that reads the missing N, which job creation does not
    // evaluate. An `ALWAYS` Environment's `enableIf` known to be `false` is
    // a template validation error (§4 item 4).
    for enable_if in [
        "false",
        "true",
        "\"Job.Name == 'J'\"",
        "\"Env.Param.N > 0\"",
    ] {
        let activations: &[(&str, &str)] = if enable_if == "false" {
            &[("BY_DEFAULT", by_default)]
        } else {
            &[("BY_DEFAULT", by_default), ("ALWAYS", always)]
        };
        for &(activation, how) in activations {
            let a = needs_n_if(activation, enable_if);
            rows.push((
                format!("named like a jobEnvironments entry, {activation}, enableIf {enable_if}"),
                case(
                    &own_a,
                    &[&a],
                    Gives::Same(vec![unreachable(0, item_4, how)]),
                ),
            ));
            for (template, jt) in [("EXPR only", &expr_only), ("no extensions", &no_extensions)] {
                rows.push((
                    format!("a Job Template with {template}, {activation}, enableIf {enable_if}"),
                    case(
                        jt,
                        &[&a],
                        Gives::Same(vec![unreachable(0, no_env_params, how)]),
                    ),
                ));
            }
        }
        let a = needs_n_if("BY_DEFAULT", enable_if);
        rows.push((
            format!("two attachments of one name, enableIf {enable_if}"),
            case(
                &plain,
                &[&a, &plain_attached("A")],
                Gives::Same(vec![unreachable(0, item_3, declinable)]),
            ),
        ));
    }
    let names: Vec<String> = rows.iter().map(|(n, _)| n.clone()).collect();
    let rows: Vec<(&str, Case)> = names
        .iter()
        .map(String::as_str)
        .zip(rows.into_iter().map(|(_, c)| c))
        .collect();
    table(&rows, gives);
}

/// The single-layer rule (RFC 0008) and the combined host requirements
/// (§3.3.3) at `check`, the third caller of the layer check template
/// validation and job creation share: a clash that exists only with the
/// attachments is rejected with job creation's message where every layer
/// is certainly entered, and left to job creation where one depends on an
/// `enableIf` not known before then; a conflict among literal requirements
/// likewise, and one that needs a format string is left to job creation.
#[test]
fn layers_and_host_requirements_with_the_attachments() {
    let wrapping = |name: &str, enable_if: &str| {
        format!(
            "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR, \
             WRAP_ACTIONS]\n{F}environment: {{name: {name}, {enable_if}{WRAP}}}\n"
        )
    };
    let layers = two_wrap_layers(
        "JobTemplate -> steps[0]",
        &[
            "'W1' (EnvironmentTemplate[0])",
            "'W2' (EnvironmentTemplate[1])",
        ],
    );
    let os = |value: &str| {
        format!(
            "{ENV_HEAD}parameterDefinitions: [{{name: Os, type: STRING, default: linux}}]\n\
             environment:\n  name: Linux\n  hostRequirements:\n    attributes: [{{name: \
             attr.worker.os.family, anyOf: [\"{value}\"]}}]\n  variables: {{V: v}}\n"
        )
    };
    let windows_step = format!(
        "{HEAD}steps:\n- name: S\n  hostRequirements: {{attributes: [{{name: \
         attr.worker.os.family, anyOf: [windows]}}]}}\n  {RUN}\n"
    );
    let conflict = attribute_conflict(
        "JobTemplate -> steps[0]",
        "S",
        "attr.worker.os.family",
        "JobTemplate -> steps[0] -> hostRequirements and EnvironmentTemplate[0] -> environment \
         -> hostRequirements (Environment 'Linux')",
    );
    let linux_n = |activation: &str, enable_if: &str| {
        format!(
            "{ENV_HEAD}environment:\n  name: Linux\n  activation: {activation}\n{enable_if}  \
             envParameterDefinitions: [{{name: N, type: INT, default: 1}}]\n  hostRequirements:\n    \
             attributes: [{{name: attr.worker.os.family, anyOf: [linux]}}]\n  variables: {{V: \
             v}}\n"
        )
    };
    let windows_with = |deps: &str| {
        format!(
            "{HEAD}{F}steps:\n- name: S\n  dependencies: [{deps}]\n  hostRequirements: \
             {{attributes: [{{name: attr.worker.os.family, anyOf: [windows]}}]}}\n  {RUN}\n"
        )
    };
    let linux_conflict = attribute_conflict(
        "JobTemplate -> steps[0]",
        "S",
        "attr.worker.os.family",
        "JobTemplate -> steps[0] -> hostRequirements and EnvironmentTemplate[0] -> environment \
         -> hostRequirements (Environment 'Linux')",
    );
    // Literal requirements beside ones that need a format string: only the
    // literal ones are combined.
    let mixed = format!(
        "{ENV_HEAD}parameterDefinitions:\n- {{name: Os, type: STRING, default: x86_64}}\n- {{name: \
         Amt, type: STRING, default: amount.studio.licenses}}\nenvironment:\n  name: Linux\n  \
         hostRequirements:\n    amounts:\n    - {{name: amount.worker.gpu, min: 2}}\n    - {{name: \
         \"{{{{Param.Amt}}}}\", min: 1}}\n    attributes:\n    - {{name: attr.worker.os.family, anyOf: \
         [linux]}}\n    - {{name: attr.worker.cpu.arch, anyOf: [\"{{{{Param.Os}}}}\"]}}\n  \
         variables: {{V: v}}\n"
    );
    let gpu_max_1 = format!(
        "{HEAD}steps:\n- name: S\n  hostRequirements: {{amounts: [{{name: amount.worker.gpu, \
         max: 1}}]}}\n  {RUN}\n"
    );
    let vcpu = |min: u32, extra: &str| {
        format!(
            "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR, \
             FEATURE_BUNDLE_1]\nparameterDefinitions: [{{name: M, type: INT, default: 1}}]\n\
             environment:\n  name: Big\n  hostRequirements:\n    amounts:\n    - {{name: \
             amount.worker.vcpu, min: {min}}}{extra}\n  variables: {{V: v}}\n"
        )
    };
    let vcpu_max_4 = format!(
        "{HEAD}steps:\n- name: S\n  hostRequirements: {{amounts: [{{name: amount.worker.vcpu, \
         max: 4}}]}}\n  {RUN}\n"
    );
    let vcpu_conflict = amount_conflict(
        "JobTemplate -> steps[0]",
        "S",
        "amount.worker.vcpu",
        "EnvironmentTemplate[0] -> environment -> hostRequirements (Environment 'Big') requires \
         min 8, and JobTemplate -> steps[0] -> hostRequirements requires max 4",
    );
    table(
        &[
            (
                "literal requirements beside ones with format strings are left to job creation",
                case(
                    &gpu_max_1,
                    &[&mixed],
                    Gives::Later(vec![amount_conflict(
                        "JobTemplate -> steps[0]",
                        "S",
                        "amount.worker.gpu",
                        "EnvironmentTemplate[0] -> environment -> hostRequirements (Environment \
                         'Linux') requires min 2, and JobTemplate -> steps[0] -> hostRequirements \
                         requires max 1",
                    )]),
                ),
            ),
            (
                "the requirements of an attachment with parameters the Step supplies",
                case(
                    &windows_with("{environment: Linux, parameters: {N: 1}}"),
                    &[&linux_n("ON_REQUEST", "")],
                    Gives::Same(vec![linux_conflict.clone()]),
                ),
            ),
            (
                "the requirements of attachments an entry not known to be disabled names \
                 ambiguously",
                case(
                    &windows_with("{environment: Linux, enableIf: \"Param.F\"}"),
                    &[&linux_n("ALWAYS", ""), &linux_n("ALWAYS", "")],
                    Gives::Later(vec![
                        "JobTemplate -> steps[0] -> dependencies[0] -> environment:\n\tnames \
                         Environment 'Linux', which 2 attached Environment Templates define \
                         (EnvironmentTemplate[0], EnvironmentTemplate[1]); an entry must match \
                         exactly one (Template Schemas §3.2.1 item 3)."
                            .to_string(),
                    ]),
                ),
            ),
            (
                "the requirements of an attachment whose enableIf is not evaluated",
                case(
                    &windows_with("{environment: Linux, parameters: {N: abc}}"),
                    &[&linux_n("ON_REQUEST", "  enableIf: \"Env.Param.N > 0\"\n")],
                    Gives::Same(vec![
                        "JobTemplate -> steps[0] -> dependencies[0] -> parameters -> N:\n\tis not \
                         a valid INT value: Cannot parse 'abc' as integer"
                            .to_string(),
                    ]),
                ),
            ),
            (
                "a Step's literal requirement beside a format-string minimum is left to job creation",
                case(
                    &format!(
                        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
                         FEATURE_BUNDLE_1]\nname: J\nparameterDefinitions: [{{name: M, type: INT, \
                         default: 1}}]\nsteps:\n- name: S\n  hostRequirements:\n    amounts:\n    \
                         - {{name: amount.worker.vcpu, max: 4}}\n    - {{name: \
                         amount.worker.memory, min: \"{{{{Param.M}}}}\"}}\n  {RUN}\n"
                    ),
                    &[&vcpu(8, "")],
                    Gives::Later(vec![vcpu_conflict.clone()]),
                ),
            ),
            (
                "an attachment's literal requirement beside a format-string maximum is left to job creation",
                case(
                    &vcpu_max_4,
                    &[&vcpu(
                        8,
                        "\n    - {name: amount.worker.memory, max: \"{{Param.M}}\"}",
                    )],
                    Gives::Later(vec![vcpu_conflict]),
                ),
            ),
            (
                "two attached layers",
                case(
                    &format!("{WRAP_HEAD}{STEP}"),
                    &[&wrapping("W1", ""), &wrapping("W2", "")],
                    Gives::Same(vec![layers.clone()]),
                ),
            ),
            (
                "two attached layers, one not known to be entered",
                case(
                    &format!("{WRAP_HEAD}{STEP}"),
                    &[
                        &wrapping("W1", ""),
                        &wrapping("W2", "enableIf: \"Param.F\", "),
                    ],
                    Gives::Later(vec![layers]),
                ),
            ),
            (
                "a literal requirement conflict",
                case(
                    &windows_step,
                    &[&os("linux")],
                    Gives::Same(vec![conflict.clone()]),
                ),
            ),
            (
                "a requirement conflict that needs a format string",
                case(
                    &windows_step,
                    &[&os("{{Param.Os}}")],
                    Gives::Later(vec![conflict]),
                ),
            ),
        ],
        gives,
    );
}

// ---------------------------------------------------------------------
// known_environment_statuses
// ---------------------------------------------------------------------

/// What `known_environment_statuses` knows of each Step before the Job is
/// created (§4, after item 10; §7.6 rule 5): a status where it is certain
/// and `NotKnown` where it depends on an `enableIf` that is not known, an
/// entry's or an Environment's; an `ON_REQUEST` one is listed only for a
/// Step that may request it; the earlier documents are known, so the first
/// attachment of a group certainly takes it, and supersedes a
/// `jobEnvironments` entry, naming itself. (Every job creation of these
/// submissions agrees, by `assert_known_statuses_agree`.)
#[test]
fn the_statuses_known_before_the_job_is_created() {
    let grouped_job = format!(
        "{HEAD}{F}jobEnvironments:\n- {{name: J, exclusiveGroup: G, variables: {{V: v}}}}\n\
         steps:\n- name: S\n  {RUN}\n- name: T\n  dependencies: [{{environment: A, enableIf: \
         false}}]\n  {RUN}\n"
    );
    let grouped = |enable_if: &str| {
        format!(
            "{ENV_HEAD}{F}environment:\n  name: A\n  exclusiveGroup: G\n{enable_if}  variables: \
             {{V: v}}\n"
        )
    };
    let entry = |activation: &str| {
        let jt = one_step(F, "{environment: A, enableIf: \"Param.F\"}");
        (jt, attached_env("A", activation, "  variables: {V: v}\n"))
    };
    type Row = (String, Vec<String>, Vec<Vec<(String, EnvironmentStatus)>>);
    let row = |jt: &str, envs: &[&str], steps: &[&[(&str, EnvironmentStatus)]]| -> Row {
        (
            jt.to_string(),
            own(envs),
            steps.iter().map(|s| want(s)).collect(),
        )
    };
    let (on_request, on_request_env) = entry("ON_REQUEST");
    let (by_default, by_default_env) = entry("BY_DEFAULT");
    let (always, always_env) = entry("ALWAYS");
    table(
        &[
            (
                "an ON_REQUEST attachment an entry may request",
                row(&on_request, &[&on_request_env], &[&[("A", NotKnown)]]),
            ),
            (
                "an ON_REQUEST attachment no entry requests is not listed",
                row(
                    &format!("{HEAD}{STEP}"),
                    &[&attached_env("A", "ON_REQUEST", "  variables: {V: v}\n")],
                    &[&[]],
                ),
            ),
            (
                "a BY_DEFAULT attachment an entry may decline",
                row(&by_default, &[&by_default_env], &[&[("A", NotKnown)]]),
            ),
            (
                "an ALWAYS attachment is entered whatever the entry",
                row(&always, &[&always_env], &[&[("A", Entered)]]),
            ),
            (
                "the first attachment of a group takes it",
                row(
                    &grouped_job,
                    &[&grouped("")],
                    &[
                        &[("A", Entered), ("J", Superseded)],
                        &[("A", Declined), ("J", Entered)],
                    ],
                ),
            ),
            (
                "an attachment of a group whose enableIf is not known",
                row(
                    &grouped_job,
                    &[&grouped("  enableIf: \"Param.F\"\n")],
                    &[
                        &[("A", NotKnown), ("J", NotKnown)],
                        &[("A", Declined), ("J", Entered)],
                    ],
                ),
            ),
            (
                "an attachment of a group an entry not known to be enabled may decline",
                row(
                    &format!(
                        "{HEAD}{F}jobEnvironments:\n- {{name: J, exclusiveGroup: G, variables: \
                         {{V: v}}}}\nsteps:\n- name: S\n  dependencies: [{{environment: A, \
                         enableIf: \"Param.F\"}}]\n  {RUN}\n"
                    ),
                    &[&grouped("")],
                    &[&[("A", NotKnown), ("J", NotKnown)]],
                ),
            ),
            (
                "a jobEnvironments entry whose enableIf is false, after an attachment",
                row(
                    &format!(
                        "{HEAD}jobEnvironments:\n- {{name: J, enableIf: false, variables: {{V: \
                         v}}}}\n- {{name: K, variables: {{V: v}}}}\n{STEP}"
                    ),
                    &[&plain_attached("A")],
                    &[&[("A", Entered), ("J", Disabled), ("K", Entered)]],
                ),
            ),
            (
                "a jobEnvironments entry whose enableIf is not known, superseded",
                row(
                    &format!(
                        "{HEAD}{F}jobEnvironments:\n- {{name: J, exclusiveGroup: G, enableIf: \
                         \"Param.F\", variables: {{V: v}}}}\n{STEP}"
                    ),
                    &[&grouped("")],
                    &[&[("A", Entered), ("J", Superseded)]],
                ),
            ),
            (
                "an attachment of a group whose enableIf is false",
                row(
                    &grouped_job,
                    &[&grouped("  enableIf: false\n")],
                    &[
                        &[("A", Disabled), ("J", Entered)],
                        &[("A", Declined), ("J", Entered)],
                    ],
                ),
            ),
        ],
        |(jt, envs, expected)| {
            let envs: Vec<&str> = envs.iter().map(String::as_str).collect();
            let s = attached(jt, &envs, &[]);
            let statuses = known(&s);
            let got: Vec<_> = (0..statuses.len()).map(|i| rows(&statuses, i)).collect();
            assert_eq!(&got, expected);
            // Job creation agrees with each certain status.
            s.create_ok();
        },
    );
    // The winner is named where it is certain.
    let s = attached(&grouped_job, &[&grouped("")], &[]);
    let statuses = known(&s);
    let superseded = &statuses[0].environments[1];
    assert_eq!(
        superseded
            .superseded_by
            .as_ref()
            .map(|w| (w.environment.as_str(), w.scope)),
        Some(("A", EnvironmentScope::Attached))
    );
}

/// A Step with an error from §7.4.1 steps 2–4 has no fixed set of
/// Environments, so every Environment it considers, and each of its Step
/// Environments, is `NotKnown`; another Step's statuses are still known.
#[test]
fn a_stopped_steps_statuses_are_not_known() {
    let jt = format!(
        "{HEAD}jobEnvironments:\n- {{name: J, variables: {{V: v}}}}\nsteps:\n- name: S\n  \
         stepEnvironments: [{{name: L, variables: {{V: v}}}}]\n  dependencies: [{{environment: \
         Nope}}]\n  {RUN}\n- name: T\n  {RUN}\n"
    );
    let s = attached(&jt, &[&plain_attached("A")], &[]);
    let statuses = known(&s);
    assert_eq!(
        rows(&statuses, 0),
        want(&[("A", NotKnown), ("J", NotKnown), ("L", NotKnown)])
    );
    assert_eq!(rows(&statuses, 1), want(&[("A", Entered), ("J", Entered)]));
    assert!(check(&s).is_err());
}

// ---------------------------------------------------------------------
// Labels, Job.EnvNames in enableIfs, caller limits, scale
// ---------------------------------------------------------------------

/// A label names its attachment in the errors and warnings, and a label
/// that could not name its document is rejected first, as at job creation.
#[test]
fn labels_name_the_attachments() {
    let jt = one_step("", "{environment: Nope, required: false}");
    let s = attached(&jt, &[&plain_attached("A")], &[]).labelled(&[Some("queue/a.yaml")]);
    assert_eq!(
        check(&s).unwrap(),
        [
            "JobTemplate -> steps[0] -> dependencies[0] -> environment: names Environment 'Nope', \
          which is not a jobEnvironments entry of the Job Template, and none of the attached \
          Environment Templates (queue/a.yaml) defines it. The entry has 'required: false', so \
          it has no effect (Template Schemas §3.2.1 item 2)."
        ]
    );
    let bad = attached(&jt, &[&plain_attached("A")], &[]).labelled(&[Some("JobTemplate")]);
    let checked = check(&bad).unwrap_err();
    assert!(
        matches!(checked, ModelError::DecodeValidation(_)),
        "{checked:?}"
    );
    assert_eq!(
        checked.to_string(),
        bad.create().unwrap_err().to_string(),
        "the label check is job creation's"
    );
    // `known_environment_statuses` reports nothing, and names the document
    // with its label.
    let statuses = known(&bad);
    assert_eq!(
        statuses[0].environments[0].document,
        openjd_model::job::Document::EnvironmentTemplate {
            index: 0,
            label: Some("JobTemplate".to_string())
        }
    );
}

/// An `ALWAYS` attachment's `enableIf` that the combined Job's
/// `Job.EnvNames` makes `false` is rejected as job creation rejects it, and
/// an entry's `enableIf` that reads the list is known with it.
#[test]
fn an_enable_if_that_reads_job_env_names() {
    let a = attached_env(
        "A",
        "ALWAYS",
        "  enableIf: \"len(Job.EnvNames) > 2\"\n  variables: {V: v}\n",
    );
    let jt = format!("{HEAD}{STEP}");
    same_as_create(
        &jt,
        &[&a],
        &[],
        &[
            "EnvironmentTemplate[0] -> environment -> enableIf:\n\tEnvironment 'A' \
           (EnvironmentTemplate[0]) has activation ALWAYS, so it cannot be disabled, but its \
           enableIf is false for Step 'S' (Template Schemas §4 item 4).",
        ],
    );
    let b = plain_attached("B");
    let c = plain_attached("C");
    assert_eq!(check_ok(&jt, &[&a, &b, &c]), Vec::<String>::new());
    // An entry that reads it: certainly disabled with one attachment, so
    // the BY_DEFAULT one is certainly declined.
    let jt = one_step("", "{environment: B, enableIf: \"len(Job.EnvNames) > 1\"}");
    let s = attached(&jt, &[&b], &[]);
    assert_eq!(rows(&known(&s), 0), want(&[("B", Declined)]));
    s.create_ok();
    let s = attached(&jt, &[&b, &c], &[]);
    assert_eq!(rows(&known(&s), 0), want(&[("B", Entered), ("C", Entered)]));
    s.create_ok();
}

/// The caller limits of `ctx` apply to what `check` evaluates, as at job
/// creation: an operation budget too small for a field that reads
/// `Job.EnvNames` is the same error at both.
#[test]
fn checks_run_under_the_callers_limits() {
    let jt = timeout_job("{{ len(Job.EnvNames) + len(Job.EnvNames) + 5 }}");
    let s = attached(&jt, &[&plain_attached("A")], &[]);
    let ctx = template_ctx(&s.jt).with_caller_limits(CallerLimits {
        max_eval_operations: Some(2),
        ..Default::default()
    });
    let checked = check_environment_templates(&s.jt, &s.attachments(), &ctx).unwrap_err();
    let created = s.create_with(&ctx).unwrap_err();
    assert_eq!(checked.to_string(), created.to_string());
    assert!(checked.to_string().contains("operation"), "{checked}");
    assert!(check(&s).is_ok());
}

/// Many attachments times many Steps: the warnings are one per attachment
/// and per optional entry, each with its lists capped, and `check` stays
/// linear.
#[test]
fn many_attachments_and_steps() {
    const N: usize = 300;
    let mut jt = format!("{HEAD}steps:\n");
    for i in 0..N {
        jt.push_str(&format!(
            "- name: S{i}\n  stepEnvironments: [{{name: A{i}, variables: {{V: v}}}}]\n  \
             dependencies: [{{environment: Missing, required: false}}]\n  {RUN}\n"
        ));
    }
    let envs: Vec<String> = (0..N).map(|i| plain_attached(&format!("A{i}"))).collect();
    let env_refs: Vec<&str> = envs.iter().map(String::as_str).collect();
    let s = attached(&jt, &env_refs, &[]);
    let start = std::time::Instant::now();
    let warnings = check(&s).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(warnings.len(), 2 * N);
    let longest = warnings.iter().map(String::len).max().unwrap();
    assert!(longest < 2_000, "{longest}");
    assert!(elapsed.as_secs() < 30, "{elapsed:?}");
    let statuses = known(&s);
    assert_eq!(statuses.len(), N);
    assert!(statuses.iter().all(|st| st.environments.len() == N + 1));
}

/// `SubmissionWarning`'s `Display` is `path: message`, the form of an
/// error, with no path for a condition of the whole submission.
#[test]
fn a_warning_displays_as_path_and_message() {
    let w = SubmissionWarning {
        path: vec![
            PathElement::Field("EnvironmentTemplate".to_string()),
            PathElement::Index(0),
            PathElement::Field("environment".to_string()),
        ],
        message: "m".to_string(),
    };
    assert_eq!(w.to_string(), "EnvironmentTemplate[0] -> environment: m");
}

/// An evaluation with a value unresolved counts the operations of both
/// branches of an `if`/`else` against the caller's budget (job-creation.md,
/// "Budgets on these evaluations"): with `Param.F` unresolved, `check` charges both, so a budget that
/// one branch fits and both do not rejects the submission there, while job
/// creation, with `F` concrete, charges one and accepts it.
#[test]
fn an_evaluation_with_a_value_unresolved_counts_both_branches() {
    let jt = format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
         FEATURE_BUNDLE_1]\nname: J\n{F}jobEnvironments:\n- name: Own\n  script:\n    \
         actions:\n      onEnter: {{command: x, timeout: \"{{{{ len(Job.EnvNames) + 1 if \
         Param.F else len(Job.EnvNames) + len(Job.EnvNames) + len(Job.EnvNames) + 1 }}}}\"}}\n\
         {STEP}"
    );
    let s = attached(&jt, &[&plain_attached("A")], &[]);
    let budget = |ops: usize| {
        template_ctx(&s.jt).with_caller_limits(CallerLimits {
            max_eval_operations: Some(ops),
            ..Default::default()
        })
    };
    // The smallest budget job creation, with F true, accepts.
    let fits = (1..200)
        .find(|ops| s.create_with(&budget(*ops)).is_ok())
        .expect("some budget fits");
    let checked = check_environment_templates(&s.jt, &s.attachments(), &budget(fits));
    let err = checked.expect_err("both branches do not fit the budget one fits");
    assert!(err.to_string().contains("operation"), "{err}");
    // A budget both branches fit passes both.
    let both = (fits..400)
        .find(|ops| check_environment_templates(&s.jt, &s.attachments(), &budget(*ops)).is_ok())
        .expect("some budget fits both branches");
    assert!(both > fits);
    s.create_with(&budget(both)).unwrap();
}

/// A `jobEnvironments` entry named like an earlier one (a template
/// validation error, reachable only by editing a decoded template) takes
/// the first's decision and values: its literal requirements are combined
/// at `check` exactly where job creation combines them, when the first
/// declares parameters and has values for the Step, and not where the
/// first declares none, so it has no values.
#[test]
fn a_job_environment_named_like_an_earlier_one_combines_as_at_job_creation() {
    let defs = "  envParameterDefinitions: [{name: N, type: INT, default: 1}]\n";
    for (first_defs, combined) in [(defs, true), ("", false)] {
        let jt = format!(
            "{HEAD}jobEnvironments:\n- name: E\n{first_defs}  variables: {{V: v}}\n- name: D\n\
             {defs}  hostRequirements: {{attributes: [{{name: attr.worker.os.family, anyOf: \
             [linux]}}]}}\n  variables: {{V: v}}\nsteps:\n- name: S\n  hostRequirements: \
             {{attributes: [{{name: attr.worker.os.family, anyOf: [windows]}}]}}\n  {RUN}\n"
        );
        let mut jt = crate::env_params_common::job_ok(&jt);
        jt.job_environments.as_mut().unwrap()[1].name = "E".to_string();
        let s = Attached::of(
            jt,
            vec![crate::env_params_common::env_ok(&plain_attached("A"))],
            &[],
        );
        let checked = check(&s).expect_err("expected check to fail").to_string();
        let created = s
            .create()
            .expect_err("expected job creation to fail")
            .to_string();
        assert_eq!(checked, created);
        assert_eq!(
            checked.contains("no host can satisfy"),
            combined,
            "{checked}"
        );
    }
}

/// The resolved-value checks come in job creation's order: an attached
/// Environment's, then a `jobEnvironments` entry's, then a Step's.
#[test]
fn errors_from_job_env_names_in_job_creations_order() {
    let step = "steps:\n- name: S\n  script: {actions: {onRun: {command: x, timeout: \
                \"{{ len(Job.EnvNames) - 2 }}\"}}}\n";
    let jt = timeout_job("{{ len(Job.EnvNames) - 3 }}").replace(STEP, step);
    let a = "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR, \
             FEATURE_BUNDLE_1]\nenvironment:\n  name: A\n  script:\n    actions:\n      onEnter: \
             {command: x, timeout: \"{{ len(Job.EnvNames) - 5 }}\"}\n";
    same_as_create(
        &jt,
        &[a],
        &[],
        &[
            "EnvironmentTemplate[0] -> environment -> script -> actions -> onEnter -> timeout:\n\t\
             timeout must be > 0.",
            "JobTemplate -> jobEnvironments[0] -> script -> actions -> onEnter -> timeout:\n\t\
             timeout must be > 0.",
            "JobTemplate -> steps[0] -> script -> actions -> onRun -> timeout:\n\ttimeout must be \
             > 0.",
        ],
    );
}

/// The resolved-value checks run under the caller's budgets for every
/// document, whether or not it lists `ENV_PARAMS`, as job creation's do.
#[test]
fn every_document_is_checked_under_the_callers_budgets() {
    let cost = "{{ 1 + 1 + 1 + 1 + 1 }}";
    let jt = format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [EXPR, FEATURE_BUNDLE_1]\nname: \
         J\nsteps:\n- name: S\n  script: {{actions: {{onRun: {{command: x, timeout: \
         \"{cost}\"}}}}}}\n"
    );
    let a = format!(
        "specificationVersion: environment-2023-09\nextensions: [EXPR, FEATURE_BUNDLE_1]\n\
         environment:\n  name: A\n  script:\n    actions:\n      onEnter: {{command: x, \
         timeout: \"{cost}\"}}\n"
    );
    for envs in [vec![plain_attached("B")], vec![a.clone()]] {
        let jt = if envs[0] == a {
            format!("{PLAIN_HEAD}{STEP}")
        } else {
            jt.clone()
        };
        let refs: Vec<&str> = envs.iter().map(String::as_str).collect();
        let s = attached(&jt, &refs, &[]);
        let ctx = template_ctx(&s.jt).with_caller_limits(CallerLimits {
            max_eval_operations: Some(2),
            ..Default::default()
        });
        let checked = check_environment_templates(&s.jt, &s.attachments(), &ctx).unwrap_err();
        let created = s.create_with(&ctx).unwrap_err();
        assert_eq!(checked.to_string(), created.to_string());
    }
}

/// An `enableIf` that reads only `Job.EnvNames` is evaluated before the Job
/// is created by job creation's own evaluator, under the caller's budget,
/// so one that exceeds it fails as at job creation, at each `enableIf`
/// site.
#[test]
fn an_enable_if_over_the_budget_fails_as_at_job_creation() {
    let read = "\"len(Job.EnvNames) > 1\"";
    let a = |enable_if: &str| {
        format!("{ENV_HEAD}environment:\n  name: A\n{enable_if}  variables: {{V: v}}\n")
    };
    let sites = [
        (format!("{HEAD}{STEP}"), a(&format!("  enableIf: {read}\n"))),
        (
            format!("{HEAD}jobEnvironments:\n- {{name: J, enableIf: {read}, variables: {{V: v}}}}\n{STEP}"),
            a(""),
        ),
        (one_step("", &format!("{{environment: A, enableIf: {read}}}")), a("")),
        (
            format!(
                "{HEAD}steps:\n- name: S\n  stepEnvironments: [{{name: L, enableIf: {read}, \
                 variables: {{V: v}}}}]\n  {RUN}\n"
            ),
            a(""),
        ),
    ];
    for (jt, env) in sites {
        let s = attached(&jt, &[&env], &[]);
        let ctx = template_ctx(&s.jt).with_caller_limits(CallerLimits {
            max_eval_operations: Some(1),
            ..Default::default()
        });
        let checked = check_environment_templates(&s.jt, &s.attachments(), &ctx)
            .expect_err("expected check to fail");
        let created = s
            .create_with(&ctx)
            .expect_err("expected job creation to fail");
        assert_eq!(checked.to_string(), created.to_string(), "{jt}");
    }
}

/// Job Parameter definitions that do not merge (§1.2.1) need no value, so
/// `check` rejects them with job creation's error.
#[test]
fn job_parameter_definitions_that_do_not_merge() {
    let jt = format!("{HEAD}parameterDefinitions: [{{name: X, type: INT, default: 1}}]\n{STEP}");
    let a = format!(
        "{ENV_HEAD}parameterDefinitions: [{{name: X, type: STRING}}]\nenvironment: {{name: A, \
         variables: {{V: v}}}}\n"
    );
    let s = attached(&jt, &[], &[]);
    let et = crate::env_params_common::env_ok(&a);
    let attachments = [openjd_model::AttachedEnvironmentTemplate::new(&et)];
    let checked =
        check_environment_templates(&s.jt, &attachments, &template_ctx(&s.jt)).unwrap_err();
    let created = openjd_model::create_job(
        &s.jt,
        &attachments,
        &openjd_model::JobParameterValues::new(),
        &template_ctx(&s.jt),
    )
    .unwrap_err();
    assert!(
        matches!(checked, ModelError::Compatibility(_)),
        "{checked:?}"
    );
    assert_eq!(checked.to_string(), created.to_string());
}

// ---------------------------------------------------------------------
// One rule for every field: path × value kind
// ---------------------------------------------------------------------

/// What one value kind gives a field that fails when the value is 0.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// A literal that is valid: both pass.
    Literal,
    /// A Job Parameter's value (0 by default): job creation fails, and
    /// `check` cannot know it, so passes.
    JobParameter,
    /// `Job.EnvNames` alone (0 with one attachment): both fail alike.
    EnvNames,
    /// A Step `let` binding of `Job.EnvNames` alone: both fail alike.
    StepLet,
    /// `Job.EnvNames` with a Job Parameter: the value depends on the
    /// parameter, so `check` leaves it to job creation.
    Unresolved,
}

impl Kind {
    /// The value, an INT expression.
    fn expr(self) -> &'static str {
        match self {
            Kind::Literal => "1",
            Kind::JobParameter => "Param.Z",
            Kind::EnvNames => "(len(Job.EnvNames) - 1)",
            Kind::StepLet => "z",
            Kind::Unresolved => "(len(Job.EnvNames) - 1 + Param.Z)",
        }
    }
}

/// The Job Template head every path row uses: FEATURE_BUNDLE_1 for
/// format-string amounts and timeouts, and a Job Parameter `Z` (INT,
/// default 0).
const PATH_HEAD: &str = "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, \
                         EXPR, FEATURE_BUNDLE_1]\nname: J\nparameterDefinitions: [{name: Z, type: \
                         INT, default: 0}]\n";

/// A Step `S` with `fields` (block lines at the Step's indentation), the
/// `let` binding `z` of `Job.EnvNames` alone, and a script.
fn path_step(fields: &str) -> String {
    format!(
        "steps:\n- name: S\n  let: [\"z = len(Job.EnvNames) - 1\"]\n{fields}  script: {{actions: \
         {{onRun: {{command: x}}}}}}\n"
    )
}

/// The six paths of the rule, each a Job Template and its one attachment,
/// with `e` the value that fails when it is 0. `None` where a Step `let`
/// is not in the field's scope.
fn path_case(path: usize, kind: Kind) -> Option<(String, String)> {
    let e = kind.expr();
    let plain = plain_attached("A");
    let step_only = matches!(kind, Kind::StepLet);
    let (jt, env) = match path {
        // 1. A carried-forward field: a Step action's timeout.
        0 => (
            format!(
                "{PATH_HEAD}steps:\n- name: S\n  let: [\"z = len(Job.EnvNames) - 1\"]\n  script: \
                 {{actions: {{onRun: {{command: x, timeout: \"{{{{ {e} }}}}\"}}}}}}\n"
            ),
            plain,
        ),
        // 2. A Step `let` binding.
        1 => (
            format!(
                "{PATH_HEAD}steps:\n- name: S\n  let: [\"z = len(Job.EnvNames) - 1\", \"w = 10 // \
                 {e}\"]\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
            ),
            plain,
        ),
        // 3. An entry's parameter value.
        2 => (
            format!(
                "{PATH_HEAD}{}",
                path_step(&format!(
                    "  dependencies: [{{environment: A, parameters: {{N: \"{{{{ {e} }}}}\"}}}}]\n"
                ))
            ),
            needs_n("A", "ON_REQUEST"),
        ),
        // 4. An enableIf: an entry's.
        3 => (
            format!(
                "{PATH_HEAD}{}",
                path_step(&format!(
                    "  dependencies: [{{environment: A, enableIf: \"10 // {e} > 0\"}}]\n"
                ))
            ),
            plain,
        ),
        // 4. An enableIf: an attached Environment's own.
        4 if !step_only => (
            format!("{PATH_HEAD}{}", path_step("")),
            format!(
                "{ENV_HEAD}parameterDefinitions: [{{name: Z, type: INT, default: 0}}]\n\
                 environment:\n  name: A\n  enableIf: \"10 // {} > 0\"\n  variables: {{V: v}}\n",
                e
            ),
        ),
        // 5. A Step's own hostRequirements.
        5 => (
            format!(
                "{PATH_HEAD}{}",
                path_step(&format!(
                    "  hostRequirements:\n    amounts: [{{name: amount.worker.vcpu, min: \"{{{{ {e} \
                     - 1 }}}}\"}}]\n"
                ))
            ),
            plain,
        ),
        // 5. An attached Environment's hostRequirements.
        6 if !step_only => (
            format!("{PATH_HEAD}{}", path_step("")),
            format!(
                "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR, \
                 FEATURE_BUNDLE_1]\nparameterDefinitions: [{{name: Z, type: INT, default: 0}}]\n\
                 environment:\n  name: A\n  hostRequirements:\n    amounts: [{{name: \
                 amount.worker.vcpu, min: \"{{{{ {e} - 1 }}}}\"}}]\n  variables: {{V: v}}\n"
            ),
        ),
        // 6. A parameterSpace range.
        7 => (
            format!(
                "{PATH_HEAD}{}",
                path_step(&format!(
                    "  parameterSpace:\n    taskParameterDefinitions: [{{name: T, type: INT, \
                     range: [\"{{{{ 10 // {e} }}}}\"]}}]\n"
                ))
            ),
            plain,
        ),
        _ => return None,
    };
    Some((jt, env))
}

/// Every site at which job creation evaluates a field, in the order
/// `create_job` takes them, with the cases of
/// [`path_case`] (0 to 7) and [`site_case`] (8 on) that exercise each. A
/// site added to job creation is added here, so that the table test below
/// covers it.
const SITES: &[(&str, &[usize])] = &[
    ("carried-forward fields (pass 8 with values)", &[0]),
    ("a Step's let bindings", &[1]),
    ("an entry's enableIf (step 2)", &[3]),
    ("an entry's parameter value (step 5)", &[2]),
    (
        "an Environment's own enableIf, for a Step that applies (step 6)",
        &[4],
    ),
    ("a Step Environment's enableIf (step 6)", &[8]),
    (
        "a superseded Environment's enableIf, errors only (step 6)",
        &[9],
    ),
    (
        "an Environment's enableIf no Step evaluates, once for the Job",
        &[10],
    ),
    (
        "a stopped Step's Step Environment enableIf, for the Job",
        &[11],
    ),
    ("a Step's own hostRequirements (instantiation)", &[5]),
    ("a Step's parameterSpace (instantiation)", &[7]),
    (
        "an Environment's hostRequirements, for a Step that enters (step 8)",
        &[6],
    ),
    (
        "a superseded Environment's hostRequirements, errors only (step 8)",
        &[12],
    ),
    (
        "an Environment's hostRequirements no Step resolves, once for the Job",
        &[13],
    ),
    ("a Step's combined host requirements (step 8)", &[14]),
];

/// The sites of [`SITES`] beyond [`path_case`]'s: a Job Template and its
/// attachments, with `e` the value that fails when it is 0. `None` where a
/// Step `let` is not in the field's scope.
fn site_case(case: usize, kind: Kind) -> Option<(String, Vec<String>)> {
    let e = kind.expr();
    // With the two attachments of a group, `Job.EnvNames` has two names.
    let e2 = e.replace("len(Job.EnvNames) - 1", "len(Job.EnvNames) - 2");
    let step_let = matches!(kind, Kind::StepLet);
    let grouped = |extra: &str| {
        vec![
            attached_env(
                "GA",
                "BY_DEFAULT",
                "  exclusiveGroup: G\n  variables: {V: v}\n",
            ),
            format!(
                "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR, \
                 FEATURE_BUNDLE_1]\nparameterDefinitions: [{{name: Z, type: INT, default: \
                 0}}]\nenvironment:\n  name: GB\n  exclusiveGroup: G\n{extra}  variables: \
                 {{V: v}}\n"
            ),
        ]
    };
    let unrequested = |extra: &str| {
        vec![format!(
            "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR, \
             FEATURE_BUNDLE_1]\nparameterDefinitions: [{{name: Z, type: INT, default: 0}}]\n\
             environment:\n  name: U\n  activation: ON_REQUEST\n{extra}  variables: {{V: v}}\n"
        )]
    };
    let plain = || format!("{PATH_HEAD}{}", path_step(""));
    Some(match case {
        8 => (
            format!(
                "{PATH_HEAD}{}",
                path_step(&format!(
                    "  stepEnvironments: [{{name: L, enableIf: \"10 // {e} > 0\", variables: {{V: \
                     v}}}}]\n"
                ))
            ),
            vec![plain_attached("A")],
        ),
        9 if !step_let => (plain(), grouped(&format!("  enableIf: \"10 // {e2} > 0\"\n"))),
        10 if !step_let => (plain(), unrequested(&format!("  enableIf: \"10 // {e} > 0\"\n"))),
        11 => (
            format!(
                "{PATH_HEAD}{}",
                path_step(&format!(
                    "  stepEnvironments: [{{name: L, enableIf: \"10 // {e} > 0\", variables: {{V: \
                     v}}}}]\n  dependencies: [{{environment: Nope}}]\n"
                ))
            ),
            vec![plain_attached("A")],
        ),
        12 if !step_let => (
            plain(),
            grouped(&format!(
                "  hostRequirements:\n    amounts: [{{name: amount.worker.vcpu, min: \"{{{{ {e2} - \
                 1 }}}}\"}}]\n"
            )),
        ),
        13 if !step_let => (
            plain(),
            unrequested(&format!(
                "  hostRequirements:\n    amounts: [{{name: amount.worker.vcpu, min: \"{{{{ {e} - \
                 1 }}}}\"}}]\n"
            )),
        ),
        14 => (
            format!(
                "{PATH_HEAD}{}",
                path_step(&format!(
                    "  hostRequirements:\n    amounts: [{{name: amount.worker.vcpu, min: \"{{{{ 3 - \
                     2 * {e} }}}}\"}}]\n"
                ))
            ),
            vec![format!(
                "{ENV_HEAD}environment:\n  name: A\n  hostRequirements:\n    amounts: [{{name: \
                 amount.worker.vcpu, max: 2}}]\n  variables: {{V: v}}\n"
            )],
        ),
        _ => return None,
    })
}

/// The number of errors of a `ModelValidation` message ("N validation
/// errors for ..."), and 1 for any other error.
fn error_count(e: &ModelError) -> usize {
    e.to_string()
        .split_whitespace()
        .find_map(|w| w.parse().ok())
        .filter(|_| matches!(e, ModelError::ModelValidation(_)))
        .unwrap_or(1)
}

/// Before the Job is created, every field job creation evaluates is
/// evaluated with what is known then (`Job.EnvNames`, `Step.Name`, and the
/// Step's `let` bindings of them), with job creation's own resolvers: for
/// each path, a value only those decide fails at `check` exactly as at job
/// creation; one that reads a Job Parameter is left to job creation; a
/// valid literal passes both.
#[test]
fn every_path_and_value_kind() {
    let mut failures = Vec::new();
    let cases: Vec<usize> = SITES.iter().flat_map(|(_, c)| c.iter().copied()).collect();
    assert_eq!(cases.len(), 15, "every case belongs to one site");
    for path in cases {
        for kind in [
            Kind::Literal,
            Kind::JobParameter,
            Kind::EnvNames,
            Kind::StepLet,
            Kind::Unresolved,
        ] {
            let case = match path {
                0..=7 => path_case(path, kind).map(|(jt, env)| (jt, vec![env])),
                _ => site_case(path, kind),
            };
            let Some((jt, envs)) = case else {
                continue;
            };
            let refs: Vec<&str> = envs.iter().map(String::as_str).collect();
            let s = attached(&jt, &refs, &[]);
            let checked = check(&s);
            let created =
                openjd_model::create_job(&s.jt, &s.attachments(), &s.params, &template_ctx(&s.jt));
            let site = SITES
                .iter()
                .find(|(_, c)| c.contains(&path))
                .map(|(n, _)| *n);
            let ok = match kind {
                Kind::Literal => match (&checked, &created) {
                    (Ok(_), Ok(_)) => true,
                    (Err(c), Err(j)) => c.to_string() == j.to_string(),
                    _ => false,
                },
                // Left to job creation: it reports one more error.
                Kind::JobParameter | Kind::Unresolved => match (&checked, &created) {
                    (Ok(_), Err(_)) => true,
                    (Err(c), Err(j)) => error_count(c) < error_count(j),
                    _ => false,
                },
                Kind::EnvNames | Kind::StepLet => match (&checked, &created) {
                    (Err(c), Err(j)) => c.to_string() == j.to_string(),
                    _ => false,
                },
            };
            if !ok {
                failures.push(format!(
                    "case {path} ({site:?}) {kind:?}:\n  check: {:?}\n  create: {:?}",
                    checked.as_ref().map_err(ToString::to_string),
                    created.as_ref().map(|_| ()).map_err(ToString::to_string)
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A Step `let` binding that certainly fails leaves the Step
/// uninstantiable, as at job creation, so only the Validation errors and
/// step 2's are reported: a literal value below its minimum in the same
/// Step, and a required entry naming nothing in another, are not.
#[test]
fn a_step_let_that_certainly_fails() {
    let jt = format!(
        "{HEAD}steps:\n- name: S\n  let: [\"z = 10 // (len(Job.EnvNames) - 1)\"]\n  \
         dependencies: [{{environment: A, parameters: {{N: 0}}}}]\n  {RUN}\n- name: T\n  \
         dependencies: [{{environment: Nope}}]\n  {RUN}\n"
    );
    let checked = check(&attached(&jt, &[&needs_n("A", "ON_REQUEST")], &[]))
        .expect_err("expected check to fail")
        .to_string();
    let created = attached(&jt, &[&needs_n("A", "ON_REQUEST")], &[])
        .create()
        .expect_err("expected job creation to fail")
        .to_string();
    assert_eq!(checked, created);
    assert!(checked.contains("1 validation error"), "{checked}");
    assert!(checked.contains("steps[0] -> let[0]"), "{checked}");
}

/// More shapes of the one rule, each a submission that `check` rejects with
/// exactly job creation's error text: a Step `let` that certainly fails hides
/// the Step's own entry `enableIf` error and its parameter space; a
/// superseded Environment's `enableIf` that reads only `Job.EnvNames` is
/// evaluated to report its error; an `enableIf` that reads
/// `Env.RawParam.*`; and an associative parameter space that `Job.EnvNames`
/// makes uneven.
#[test]
fn more_shapes_fail_as_at_job_creation() {
    let fails_let = "  let: [\"z = 10 // (len(Job.EnvNames) - 1)\"]\n";
    let a = plain_attached("A");
    let cases: Vec<(&str, String, Vec<String>)> =
        vec![
            (
                "a failing let hides the Step's own entry enableIf error",
                format!(
                    "{HEAD}steps:\n- name: S\n{fails_let}  dependencies: [{{environment: A, \
                 enableIf: \"Job.EnvNames[9] == 'x'\"}}]\n  {RUN}\n"
                ),
                vec![attached_env("A", "ON_REQUEST", "  variables: {V: v}\n")],
            ),
            (
                "a failing let hides the Step's parameter space",
                format!(
                    "{HEAD}steps:\n- name: S\n{fails_let}  parameterSpace:\n    \
                 taskParameterDefinitions: [{{name: T, type: INT, range: [\"{{{{ 10 // \
                 (len(Job.EnvNames) - 1) }}}}\"]}}]\n  {RUN}\n"
                ),
                vec![a.clone()],
            ),
            (
                "a superseded attachment's enableIf that reads only Job.EnvNames",
                format!("{HEAD}{STEP}"),
                vec![
                attached_env("GA", "BY_DEFAULT", "  exclusiveGroup: G\n  variables: {V: v}\n"),
                attached_env(
                    "GB",
                    "BY_DEFAULT",
                    "  exclusiveGroup: G\n  enableIf: \"10 // (len(Job.EnvNames) - 2) > 0\"\n  \
                     variables: {V: v}\n",
                ),
            ],
            ),
            (
                "an enableIf that reads Env.RawParam",
                one_step("", "{environment: A, parameters: {P: '5'}}"),
                vec![attached_env(
                    "A",
                    "ON_REQUEST",
                    "  enableIf: \"10 // (int(Env.RawParam.P) - 5) > 0\"\n  \
                 envParameterDefinitions: [{name: P, type: STRING}]\n  variables: {V: v}\n",
                )],
            ),
            (
                "an associative parameter space Job.EnvNames makes uneven",
                format!(
                "{HEAD}steps:\n- name: S\n  parameterSpace:\n    taskParameterDefinitions:\n    \
                 - {{name: T, type: INT, range: \"{{{{ range(len(Job.EnvNames)) }}}}\"}}\n    - \
                 {{name: U, type: INT, range: [1, 2, 3]}}\n    combination: \"(T, U)\"\n  {RUN}\n"
            ),
                vec![a.clone()],
            ),
        ];
    let mut failures = Vec::new();
    for (name, jt, envs) in &cases {
        let refs: Vec<&str> = envs.iter().map(String::as_str).collect();
        let s = attached(jt, &refs, &[]);
        let checked = check(&s).map_err(|e| e.to_string());
        let created =
            openjd_model::create_job(&s.jt, &s.attachments(), &s.params, &template_ctx(&s.jt))
                .map(|_| ())
                .map_err(|e| e.to_string());
        match (&checked, &created) {
            (Err(c), Err(j)) if c == j => {}
            _ => failures.push(format!(
                "{name}:\n  check: {checked:?}\n  create: {created:?}"
            )),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // A Step whose let certainly fails has no fixed set.
    let jt = format!(
        "{HEAD}steps:\n- name: S\n{fails_let}  dependencies: [{{environment: A}}]\n  {RUN}\n"
    );
    let s = attached(
        &jt,
        &[&attached_env("A", "ON_REQUEST", "  variables: {V: v}\n")],
        &[],
    );
    assert_eq!(rows(&known(&s), 0), want(&[("A", NotKnown)]));
}

/// A `hostRequirements` object is resolved before the Job is created only
/// whole, when every item reads only what is known, so that its errors,
/// their paths and which comes first are job creation's: a known item
/// beside one that reads a Job Parameter is left to job creation (a Step's
/// amounts and attributes, an attachment's amounts), and so is one after
/// an earlier item that fails for every value under a tight budget. An
/// attachment labelled `hostRequirements` gets job creation's path.
#[test]
fn host_requirements_are_resolved_whole() {
    let fb = "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
              FEATURE_BUNDLE_1]\nname: J\nparameterDefinitions: [{name: Z, type: INT, default: \
              0}]\n";
    let env_fb = "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR, \
                  FEATURE_BUNDLE_1]\nparameterDefinitions: [{name: Z, type: INT, default: 0}]\n";
    let a = plain_attached("A");
    let left: Vec<(&str, String, Vec<String>)> = vec![
        (
            "a Step's known amount after one that reads a Job Parameter",
            format!(
                "{fb}steps:\n- name: S\n  hostRequirements:\n    amounts:\n    - {{name: \
                 amount.worker.gpu, max: \"{{{{ Param.Z + 100 }}}}\"}}\n    - {{name: \
                 amount.worker.vcpu, min: \"{{{{ len(Job.EnvNames) - 2 }}}}\"}}\n  {RUN}\n"
            ),
            vec![a.clone()],
        ),
        (
            "a Step's known attribute after one that reads a Job Parameter",
            format!(
                "{fb}steps:\n- name: S\n  hostRequirements:\n    attributes:\n    - {{name: \
                 attr.worker.cpu.arch, anyOf: [\"{{{{ 'x86_64' if Param.Z == 0 else 'arm64' \
                 }}}}\"]}}\n    - {{name: attr.worker.os.family, anyOf: [\"{{{{ Job.EnvNames[0] \
                 }}}}\"]}}\n  {RUN}\n"
            ),
            vec![a.clone()],
        ),
        (
            "an attachment's known amount after one that reads a Job Parameter",
            format!("{HEAD}{STEP}"),
            vec![format!(
                "{env_fb}environment:\n  name: B\n  hostRequirements:\n    amounts:\n    - {{name: \
                 amount.worker.gpu, max: \"{{{{ Param.Z + 100 }}}}\"}}\n    - {{name: \
                 amount.worker.vcpu, min: \"{{{{ 10 // (len(Job.EnvNames) - 1) }}}}\"}}\n  \
                 variables: {{V: v}}\n"
            )],
        ),
    ];
    for (name, jt, envs) in &left {
        let refs: Vec<&str> = envs.iter().map(String::as_str).collect();
        let s = attached(jt, &refs, &[]);
        assert_eq!(check(&s).unwrap(), Vec::<String>::new(), "{name}");
        assert!(s.create().is_err(), "{name}");
    }
    // An earlier item that fails for every value under a tight budget.
    let jt = format!("{HEAD}{STEP}");
    let b = format!(
        "{env_fb}environment:\n  name: B\n  hostRequirements:\n    amounts:\n    - {{name: \
         amount.worker.gpu, max: \"{{{{ Param.Z + 100 }}}}\"}}\n    - {{name: amount.worker.vcpu, \
         min: \"{{{{ len(Job.EnvNames) + 1 }}}}\"}}\n  variables: {{V: v}}\n"
    );
    let s = attached(&jt, &[&b], &[]);
    let ctx = template_ctx(&s.jt).with_caller_limits(CallerLimits {
        max_eval_operations: Some(1),
        ..Default::default()
    });
    assert_eq!(
        check_environment_templates(&s.jt, &s.attachments(), &ctx).unwrap(),
        vec![]
    );
    let created = s.create_with(&ctx).unwrap_err().to_string();
    assert!(created.contains("amounts[0] -> max"), "{created}");
    // An attachment labelled `hostRequirements`, all of whose items are
    // known: the path is job creation's.
    let b = format!(
        "{env_fb}environment:\n  name: B\n  hostRequirements:\n    amounts:\n    - {{name: \
         amount.worker.gpu, max: 100}}\n    - {{name: amount.worker.vcpu, min: \"{{{{ 10 // \
         (len(Job.EnvNames) - 1) }}}}\"}}\n  variables: {{V: v}}\n"
    );
    let s = attached(&jt, &[&b], &[]).labelled(&[Some("hostRequirements")]);
    let checked = check(&s).unwrap_err().to_string();
    let created =
        openjd_model::create_job(&s.jt, &s.attachments(), &s.params, &template_ctx(&s.jt))
            .unwrap_err()
            .to_string();
    assert_eq!(checked, created);
    assert!(checked.contains("amounts[1] -> min"), "{checked}");
}

/// Shapes of the evaluation sites. Each of `same` is rejected by
/// `check` with exactly job creation's text; each of `later` is left to job
/// creation, which rejects it. Then a Step whose `let` certainly fails with
/// grouped attachments: no winner is recorded for it.
#[test]
fn evaluation_site_shapes() {
    let env_fb = "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR, \
                  FEATURE_BUNDLE_1]\nparameterDefinitions: [{name: Z, type: INT, default: 0}]\n";
    let fails = "10 // (len(Job.EnvNames) - 1) > 0";
    let fails2 = "{{ 10 // (len(Job.EnvNames) - 2) }}";
    let ga = attached_env(
        "GA",
        "BY_DEFAULT",
        "  exclusiveGroup: G\n  variables: {V: v}\n",
    );
    let gb = |extra: &str| {
        format!(
            "{env_fb}environment:\n  name: GB\n  exclusiveGroup: G\n{extra}  hostRequirements:\n    \
             amounts: [{{name: amount.worker.vcpu, min: \"{fails2}\"}}]\n  variables: {{V: v}}\n"
        )
    };
    let fb_jt = "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
         FEATURE_BUNDLE_1]\nname: J\nparameterDefinitions: [{name: Z, type: INT, default: \
         0}]\n"
        .to_string();
    let same: Vec<(&str, String, Vec<String>)> = vec![
        (
            "a BY_DEFAULT attachment every Step declines: its enableIf once for the Job",
            one_step("", "{environment: A, enableIf: false}"),
            vec![attached_env(
                "A",
                "BY_DEFAULT",
                &format!("  enableIf: \"{fails}\"\n  variables: {{V: v}}\n"),
            )],
        ),
        (
            "hostRequirements that read Env.RawParam",
            format!("{HEAD}{STEP}"),
            vec![format!(
                "{env_fb}environment:\n  name: A\n  envParameterDefinitions: [{{name: P, type: \
                 STRING, default: '5'}}]\n  hostRequirements:\n    amounts: [{{name: \
                 amount.worker.vcpu, min: \"{{{{ 10 // (int(Env.RawParam.P) - 5) }}}}\"}}]\n  \
                 variables: {{V: v}}\n"
            )],
        ),
        (
            "an enableIf for the Job that reads Env.RawParam",
            format!("{HEAD}{STEP}"),
            vec![attached_env(
                "A",
                "ON_REQUEST",
                "  enableIf: \"Job.EnvNames[9] == Env.RawParam.P\"\n  envParameterDefinitions: \
                 [{name: P, type: STRING, default: x}]\n  variables: {V: v}\n",
            )],
        ),
        (
            "a stopped Step and an ALWAYS attachment: its enableIf once for the Job",
            one_step("", "{environment: Nope}"),
            vec![attached_env(
                "A",
                "ALWAYS",
                &format!("  enableIf: \"{fails}\"\n  variables: {{V: v}}\n"),
            )],
        ),
        (
            "a superseded attachment with a false enableIf: its hostRequirements once for the Job",
            format!("{HEAD}{STEP}"),
            vec![ga.clone(), gb("  enableIf: false\n")],
        ),
        (
            "a superseded attachment Job.EnvNames disables: its hostRequirements once for the Job",
            format!("{HEAD}{STEP}"),
            vec![ga.clone(), gb("  enableIf: \"len(Job.EnvNames) > 5\"\n")],
        ),
        (
            "a Step let that reads only Step.Name fails, and other Steps keep step 2's errors",
            format!(
                "{HEAD}steps:\n- name: S\n  let: [\"k = 10 // (len(Step.Name) - 1)\"]\n  {RUN}\n\
                 - name: T\n  dependencies: [{{environment: A, parameters: {{N: \"{{{{ \
                 len(Job.EnvNames) - 1 }}}}\"}}}}]\n  {RUN}\n"
            ),
            vec![needs_n("A", "ON_REQUEST")],
        ),
        (
            "an action timeout that reads only Step.Name",
            format!(
                "{fb_jt}steps:\n- name: S\n  script: {{actions: {{onRun: {{command: x, timeout: \
                 \"{{{{ len(Step.Name) - 1 }}}}\"}}}}}}\n"
            ),
            vec![plain_attached("A")],
        ),
        (
            "a Step whose let certainly fails, with grouped attachments",
            format!(
                "{HEAD}steps:\n- name: S\n  let: [\"w = 10 // (len(Job.EnvNames) - 2)\"]\n  {RUN}\n"
            ),
            vec![
                ga.clone(),
                attached_env(
                    "GB",
                    "BY_DEFAULT",
                    "  exclusiveGroup: G\n  variables: {V: v}\n",
                ),
            ],
        ),
    ];
    let later: Vec<(&str, String, Vec<String>)> = vec![
        (
            "a superseded attachment whose enableIf reads a Job Parameter",
            format!("{fb_jt}{STEP}"),
            vec![ga.clone(), gb("  enableIf: \"Param.Z == 0\"\n")],
        ),
        (
            "a superseded attachment whose values read a Job Parameter",
            format!(
                "{fb_jt}steps:\n- name: S\n  dependencies: [{{environment: GB, parameters: {{N: \
                 \"{{{{ Param.Z }}}}\"}}}}]\n  {RUN}\n"
            ),
            vec![
                ga.clone(),
                gb("  envParameterDefinitions: [{name: N, type: INT}]\n"),
            ],
        ),
        (
            "an attachment an entry not known to be enabled requests",
            format!(
                "{fb_jt}steps:\n- name: S\n  dependencies: [{{environment: A, enableIf: \
                 \"Param.Z == 0\"}}]\n  {RUN}\n"
            ),
            vec![format!(
                "{env_fb}environment:\n  name: A\n  activation: ON_REQUEST\n  hostRequirements:\n    \
                 amounts: [{{name: amount.worker.vcpu, min: \"{{{{ 10 // (len(Job.EnvNames) - 1) \
                 }}}}\"}}]\n  variables: {{V: v}}\n"
            )],
        ),
    ];
    let mut failures = Vec::new();
    for (name, jt, envs) in same.iter().chain(&later) {
        let refs: Vec<&str> = envs.iter().map(String::as_str).collect();
        let s = attached(jt, &refs, &[]);
        let checked = check(&s).map_err(|e| e.to_string());
        let created =
            openjd_model::create_job(&s.jt, &s.attachments(), &s.params, &template_ctx(&s.jt))
                .map(|_| ())
                .map_err(|e| e.to_string());
        let is_later = later.iter().any(|(n, _, _)| n == name);
        let ok = match (&checked, &created) {
            (Err(c), Err(j)) => !is_later && c == j,
            (Ok(_), Err(_)) => is_later,
            _ => false,
        };
        if !ok {
            failures.push(format!(
                "{name}:\n  check: {checked:?}\n  create: {created:?}"
            ));
        }
        for statuses in known(&s) {
            assert!(
                statuses
                    .environments
                    .iter()
                    .all(|r| r.superseded_by.is_none() || r.status == Superseded),
                "{name}: {statuses:?}"
            );
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // Two ALWAYS attachments of one name, which Step S1 names with an
    // entry not known to be enabled: job creation stops S1 whatever the
    // entry is, so the attachment's enableIf error is for S2 alone.
    let jt = format!(
        "{fb_jt}steps:\n- name: S1\n  dependencies: [{{environment: U, enableIf: \"Param.Z > \
         0\"}}]\n  {RUN}\n- name: S2\n  {RUN}\n"
    );
    let u = attached_env(
        "U",
        "ALWAYS",
        "  enableIf: \"10 // (len(Job.EnvNames) - 2) > 0\"\n  variables: {V: v}\n",
    );
    let plain_u = attached_env("U", "ALWAYS", "  variables: {V: v}\n");
    let s = attached(&jt, &[&u, &plain_u], &[]);
    let checked = check(&s).unwrap_err().to_string();
    let created =
        openjd_model::create_job(&s.jt, &s.attachments(), &s.params, &template_ctx(&s.jt))
            .unwrap_err()
            .to_string();
    let enable_if = "EnvironmentTemplate[0] -> environment -> enableIf:\n\tcould not be \
                     evaluated: Division by zero. Evaluated for Step 'S2'.";
    assert!(checked.contains(enable_if), "{checked}");
    assert!(created.contains(enable_if), "{created}");
    assert!(!checked.contains("'S1'"), "{checked}");
}

/// An Environment parameter's `default` that no Step takes is not
/// evaluated at job creation, so `check` does not reject it under a tight
/// budget either.
#[test]
fn a_default_no_step_takes_under_a_tight_budget() {
    let jt = format!("{HEAD}{STEP}");
    let a = format!(
        "{ENV_HEAD}parameterDefinitions: [{{name: P, type: INT, default: 1}}]\nenvironment:\n  \
         name: A\n  activation: ON_REQUEST\n  envParameterDefinitions: [{{name: N, type: INT, \
         default: \"{{{{Param.P + 1}}}}\"}}]\n  variables: {{V: v}}\n"
    );
    let s = attached(&jt, &[&a], &[]);
    let ctx = template_ctx(&s.jt).with_caller_limits(CallerLimits {
        max_eval_operations: Some(1),
        ..Default::default()
    });
    s.create_with(&ctx).unwrap();
    assert_eq!(
        check_environment_templates(&s.jt, &s.attachments(), &ctx).unwrap(),
        vec![]
    );
}
