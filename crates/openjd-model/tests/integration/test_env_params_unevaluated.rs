// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: template validation of an Environment parameter value that
//! job creation may never evaluate, or whose failure it does not report.
//!
//! Such a value is an `environment:` entry's value where the entry is
//! disabled, its `enableIf` is not known, it names an external Environment,
//! or the Environment may be disabled for the Step (Template Schemas §3.2,
//! §3.2.2 item 3), and a non-literal `default` that no Step is known to take
//! (§4.5 item 2). A check before job creation reports an error only when it
//! holds whatever the unknown values are (§7.6 rule 5). Such a value is
//! checked as the Expression Language checks a part of an expression that a
//! run may skip ("Names that Resolve Nowhere"): with the parameter's type as
//! its target type where that is known, reporting only a name that resolves
//! nowhere and an exceeded budget. A value that is certainly evaluated keeps
//! the full check.

use openjd_model::{decode_environment_template, decode_job_template, CallerLimits};

use crate::env_params_common::{
    assert_errors, doc_expect, table, yaml, ALLOW, ENV_HEAD, HEAD, RUN,
};

/// A row: its name, a template, and the errors its template validation gives.
type Case = (String, String, Vec<String>);

/// The error at `path`, an INT parameter's value, for an expression that
/// fails at `[0, end]` with `message`: pass 8's wording for a name that
/// resolves nowhere, which only template validation reports, and job
/// creation's for any other failure, which both stages report.
fn fs_err(path: &str, end: usize, message: &str) -> String {
    let nowhere = [
        "Undefined variable",
        "Unknown function",
        "Cannot access attribute",
    ];
    if nowhere.iter().any(|n| message.starts_with(n)) {
        format!("{path}:\n\tFailed to parse interpolation expression at [0, {end}]. {message}")
    } else {
        format!("{path}:\n\tcould not be resolved as a value of type INT: {message}")
    }
}

/// The path of Step 0's first entry's value `N`.
const ENTRY_N: &str = "steps[0] -> dependencies[0] -> parameters -> N";

/// A Job Template with the STRING Job Parameter `Mode`, a Job Environment
/// `Lic` with `env_lines` (for example `activation: BY_DEFAULT`) and the
/// INT parameter `N` with `default: 1`, and one Step whose entry for
/// `entry_env` has `entry_lines` and supplies `N: "<value>"`.
fn entry_jt(env_lines: &str, entry_env: &str, entry_lines: &str, value: &str) -> String {
    format!(
        "{HEAD}parameterDefinitions:\n- {{name: Mode, type: STRING, allowedValues: [\"on\", \"off\"]}}\n\
         jobEnvironments:\n- name: Lic\n  {env_lines}\n  \
         envParameterDefinitions: [{{name: N, type: INT, default: 1}}]\n  variables: {{V: x}}\n\
         steps:\n- name: S\n  dependencies:\n  - environment: {entry_env}\n    {entry_lines}\n    \
         parameters: {{N: \"{value}\"}}\n  {RUN}\n"
    )
}

/// The ways an entry's value can be reached: (case, env lines, entry
/// environment, entry lines, whether the value is certainly evaluated).
const ENTRIES: &[(&str, &str, &str, &str, bool)] = &[
    (
        "no enableIf",
        "activation: BY_DEFAULT",
        "Lic",
        "required: true",
        true,
    ),
    (
        "enableIf known true",
        "activation: BY_DEFAULT",
        "Lic",
        "enableIf: \"Param.Mode == 'on' or true\"",
        true,
    ),
    // EP-2.
    (
        "enableIf not known",
        "activation: BY_DEFAULT",
        "Lic",
        "enableIf: \"Param.Mode == 'on'\"",
        false,
    ),
    // EP-4.
    (
        "enableIf false",
        "activation: BY_DEFAULT",
        "Lic",
        "enableIf: false",
        false,
    ),
    (
        "the Environment's enableIf not known",
        "enableIf: \"Param.Mode == 'on'\"",
        "Lic",
        "required: true",
        false,
    ),
    (
        "the Environment in an exclusiveGroup",
        "exclusiveGroup: g",
        "Lic",
        "required: true",
        false,
    ),
    (
        "an external Environment",
        "activation: BY_DEFAULT",
        "Ext",
        "required: true",
        false,
    ),
    // The Environment's own enableIf reads N, so job creation resolves N
    // to evaluate it whatever Mode is (§3.2.2 item 2).
    (
        "the Environment's enableIf not known, reading N",
        "enableIf: \"Env.Param.N > 0 and Param.Mode == 'on'\"",
        "Lic",
        "required: true",
        true,
    ),
];

/// An entry's value, in each of [`ENTRIES`], that is checked in full or
/// only for names and budgets.
fn entry_value_cases() -> Vec<Case> {
    // (value, the error of a value that is certainly evaluated, whether a
    // value that may not be evaluated reports it too).
    let values: &[(&str, Option<String>, bool)] = &[
        // abs('5') has the INT target's int argument (Expression Language
        // §1.3.1), so it is valid where it is checked in full. Where it is
        // not, its "No matching signature" without that target is not
        // reported either.
        ("{{ abs('5') }}", None, false),
        ("{{ abs(-5) }}", None, false),
        (
            "{{ 'abc' }}",
            Some(fs_err(
                ENTRY_N,
                11,
                "Cannot convert 'abc' to int: invalid digit found in string",
            )),
            false,
        ),
        (
            "{{ 1 // 0 }}",
            Some(fs_err(ENTRY_N, 12, "Division by zero")),
            false,
        ),
        (
            "{{ int('x') }}",
            Some(fs_err(ENTRY_N, 14, "Cannot convert 'x' to int")),
            false,
        ),
        (
            "{{ nosuchfn(1) }}",
            Some(fs_err(ENTRY_N, 17, "Unknown function: 'nosuchfn'")),
            true,
        ),
        (
            "{{ Param.Typo }}",
            Some(fs_err(
                ENTRY_N,
                16,
                "Undefined variable: 'Param.Typo'. Did you mean: Param.Mode",
            )),
            true,
        ),
        (
            "{{ 'a'.uper() }}",
            Some(fs_err(ENTRY_N, 16, "Unknown function: 'uper'")),
            true,
        ),
        (
            "{{ Param.Mode.nosuchprop }}",
            Some(fs_err(
                ENTRY_N,
                27,
                "Cannot access attribute 'nosuchprop' on string",
            )),
            true,
        ),
        (
            "{{ len('a' * 200000000) }}",
            Some(fs_err(
                ENTRY_N,
                26,
                "Expression memory usage (200000136 bytes) exceeded limit (100000000 bytes)",
            )),
            true,
        ),
    ];
    let mut cases = Vec::new();
    for (case, env_lines, entry_env, entry_lines, evaluated) in ENTRIES {
        for (value, error, always) in values {
            // An entry for an Environment that is not a Job Environment
            // has no known type, so its error keeps pass 8's wording.
            let external = *entry_env != "Lic";
            let expected = error
                .iter()
                .filter(|_| *evaluated || *always)
                .map(|e| {
                    let (path, message) = e.split_once(":\n\tcould not be resolved as a value of type INT: ").unwrap_or((e, ""));
                    if external && !message.is_empty() {
                        let end = value.len();
                        format!("{path}:\n\tFailed to parse interpolation expression at [0, {end}]. {message}")
                    } else {
                        e.clone()
                    }
                })
                .collect();
            cases.push((
                format!("entry value, {case}: {value}"),
                entry_jt(env_lines, entry_env, entry_lines, value),
                expected,
            ));
        }
    }
    cases
}

/// An Environment Template with the INT parameter `N` and `default: "<value>"`.
fn et_default(value: &str) -> String {
    format!(
        "{ENV_HEAD}environment:\n  name: Lic\n  activation: ON_REQUEST\n  \
         envParameterDefinitions: [{{name: N, type: INT, default: \"{value}\"}}]\n  \
         variables: {{V: x}}\n"
    )
}

/// A Job Template with a Job Environment `Lic` with `activation`, the INT
/// parameter `N` with `default: "<value>"`, and one Step with the
/// `dependencies` entries `deps` (a YAML flow list), or none when `deps`
/// is empty.
fn jt_default(activation: &str, value: &str, deps: &str) -> String {
    format!(
        "{HEAD}parameterDefinitions:\n- {{name: Mode, type: STRING, allowedValues: [\"on\", \"off\"]}}\n\
         jobEnvironments:\n- name: Lic\n  activation: {activation}\n  \
         envParameterDefinitions: [{{name: N, type: INT, default: \"{value}\"}}]\n  \
         variables: {{V: x}}\n\
         steps:\n- name: S\n  {deps}{RUN}\n",
        deps = if deps.is_empty() { String::new() } else { format!("dependencies: {deps}\n  ") }
    )
}

/// A non-literal `default`, in an Environment Template and in Job
/// Environments that a Step is or is not known to take.
fn default_cases() -> Vec<Case> {
    const ET_N: &str = "environment -> envParameterDefinitions[0] -> default";
    const JT_N: &str = "jobEnvironments[0] -> envParameterDefinitions[0] -> default";
    // (case, template with `VALUE` for the default, error path, whether a
    // Step is known to take the default).
    let docs = [
        // EP-3: no Step is known when the Environment Template is
        // validated alone.
        ("an Environment Template", et_default("VALUE"), ET_N, false),
        (
            "a BY_DEFAULT Job Environment the Step takes by having no entry",
            jt_default("BY_DEFAULT", "VALUE", ""),
            JT_N,
            true,
        ),
        (
            "an ON_REQUEST Job Environment the Step requests without N",
            jt_default("ON_REQUEST", "VALUE", "[{environment: Lic}]"),
            JT_N,
            true,
        ),
        (
            "a Job Environment whose own enableIf, not known, reads N",
            jt_default(
                "BY_DEFAULT\n  enableIf: \"Env.Param.N > 0 and Param.Mode == 'on'\"",
                "VALUE",
                "",
            ),
            JT_N,
            true,
        ),
        (
            "a Job Environment whose own enableIf, not known, does not read N",
            jt_default(
                "BY_DEFAULT\n  enableIf: \"Param.Mode == 'on'\"",
                "VALUE",
                "",
            ),
            JT_N,
            false,
        ),
        (
            "a Job Environment whose every Step supplies N",
            jt_default(
                "BY_DEFAULT",
                "VALUE",
                "[{environment: Lic, parameters: {N: 3}}]",
            ),
            JT_N,
            false,
        ),
        (
            "an ON_REQUEST Job Environment no Step requests",
            jt_default("ON_REQUEST", "VALUE", ""),
            JT_N,
            false,
        ),
        (
            "a Job Environment the Step's entry, not known, may decline",
            jt_default(
                "BY_DEFAULT",
                "VALUE",
                "[{environment: Lic, enableIf: \"Param.Mode == 'on'\"}]",
            ),
            JT_N,
            false,
        ),
        (
            "a Job Environment the Step declines",
            jt_default(
                "BY_DEFAULT",
                "VALUE",
                "[{environment: Lic, enableIf: false}]",
            ),
            JT_N,
            false,
        ),
    ];
    // (value, its error where a Step takes it, whether it is reported
    // where none is known to).
    let values: &[(&str, usize, Option<&str>, bool)] = &[
        ("{{ abs('5') }}", 14, None, false),
        (
            "{{ 'abc' }}",
            11,
            Some("Cannot convert 'abc' to int: invalid digit found in string"),
            false,
        ),
        ("{{ 1 // 0 }}", 12, Some("Division by zero"), false),
        (
            "{{ int('x') }}",
            14,
            Some("Cannot convert 'x' to int"),
            false,
        ),
        (
            "{{ nosuchfn(1) }}",
            17,
            Some("Unknown function: 'nosuchfn'"),
            true,
        ),
        (
            "{{ Param.Qqqqqqq }}",
            19,
            Some("Undefined variable: 'Param.Qqqqqqq'."),
            true,
        ),
        (
            "{{ Job.Name.nosuchprop }}",
            25,
            Some("Cannot access attribute 'nosuchprop' on string"),
            true,
        ),
    ];
    let mut cases = Vec::new();
    for (case, doc, path, taken) in &docs {
        for (value, end, error, always) in values {
            let expected = error
                .iter()
                .filter(|_| *taken || *always)
                .map(|m| fs_err(path, *end, m))
                .collect();
            cases.push((
                format!("default, {case}: {value}"),
                doc.replace("VALUE", value),
                expected,
            ));
        }
    }
    cases
}

/// A Job Template named `J` with the Job Environments `envs` and the Steps
/// `steps`, both YAML block lists.
fn jt_envs_steps(envs: &str, steps: &str) -> String {
    format!("{HEAD}jobEnvironments:\n{envs}steps:\n{steps}")
}

/// Which Step takes a `default`, and which values are checked in full.
fn which_default_cases() -> Vec<Case> {
    const LIC_N_DIV0: &str = "- name: Lic\n  activation: BY_DEFAULT\n  \
         envParameterDefinitions: [{name: N, type: INT, default: \"{{ 1 // 0 }}\"}]\n  \
         variables: {V: x}\n";
    let n_default = fs_err(
        "jobEnvironments[0] -> envParameterDefinitions[0] -> default",
        12,
        "Division by zero",
    );
    let duplicate = "steps[0] -> dependencies[1] -> environment:\n\tduplicate environment \
                     dependency 'Lic'."
        .to_string();
    let not_int = |path: &str, v: &str| {
        format!("{path}:\n\tis not a valid INT value: Cannot parse '{v}' as integer")
    };
    vec![
        // A Step's first entry for the Environment is the one that counts
        // (a second is a constraint 3 error).
        (
            "the first entry takes the default".into(),
            jt_envs_steps(
                LIC_N_DIV0,
                &format!(
                    "- name: S\n  dependencies: [{{environment: Lic}}, {{environment: Lic, \
                     parameters: {{N: 3}}}}]\n  {RUN}\n"
                ),
            ),
            vec![n_default, duplicate.clone()],
        ),
        (
            "the first entry supplies N".into(),
            jt_envs_steps(
                LIC_N_DIV0,
                &format!(
                    "- name: S\n  dependencies: [{{environment: Lic, parameters: {{N: 3}}}}, \
                     {{environment: Lic}}]\n  {RUN}\n"
                ),
            ),
            vec![duplicate],
        ),
        // Each Job Environment's own defaults: the Step takes B's, not A's.
        (
            "the second Job Environment's default".into(),
            jt_envs_steps(
                &format!(
                    "- name: A\n  activation: ON_REQUEST\n  \
                     envParameterDefinitions: [{{name: N, type: INT, default: 1}}]\n  \
                     variables: {{V: x}}\n{}",
                    LIC_N_DIV0.replace("name: Lic", "name: B")
                ),
                &format!("- name: S\n  {RUN}\n"),
            ),
            vec![fs_err(
                "jobEnvironments[1] -> envParameterDefinitions[0] -> default",
                12,
                "Division by zero",
            )],
        ),
        // The second of two Job Environments named Lic is reached by no
        // entry, so no Step takes its default.
        (
            "a duplicated Job Environment name".into(),
            jt_envs_steps(
                &format!(
                    "- name: Lic\n  activation: ON_REQUEST\n  variables: {{V: x}}\n{LIC_N_DIV0}"
                ),
                &format!("- name: S\n  {RUN}\n"),
            ),
            vec!["jobEnvironments[1]:\n\tduplicate environment name: 'Lic'".into()],
        ),
        // An enableIf that reads a literal that does not convert is not
        // evaluated (§3.2.2 item 2), but an ON_REQUEST Environment that no
        // Step requests does not apply, so its N default is not taken.
        (
            "an ON_REQUEST Environment whose enableIf reads an unconvertible default".into(),
            jt_envs_steps(
                "- name: Lic\n  activation: ON_REQUEST\n  enableIf: \"Env.Param.M > 0\"\n  \
                 envParameterDefinitions:\n  - {name: M, type: INT, default: abc}\n  \
                 - {name: N, type: INT, default: \"{{ 1 // 0 }}\"}\n  variables: {V: x}\n",
                &format!("- name: S\n  {RUN}\n"),
            ),
            vec![not_int(
                "jobEnvironments[0] -> envParameterDefinitions[0] -> default",
                "abc",
            )],
        ),
        // An enableIf that reads N is evaluated with it for the Step only
        // where the entry is absent or enabled, the Environment applies,
        // and no Environment of a group can supersede it (§3.2.2 items 1
        // and 2). Otherwise N's value gets the light check.
        (
            "an ALWAYS Environment whose enableIf reads N, with an entry not known".into(),
            jt_envs_steps(
                "- name: Lic\n  activation: ALWAYS\n  enableIf: \"Env.Param.N > 0\"\n  \
                 envParameterDefinitions: [{name: N, type: INT, default: 1}]\n  \
                 variables: {V: x}\n",
                &format!(
                    "- name: S\n  dependencies: [{{environment: Lic, enableIf: \"Job.Name == \
                     'x'\", parameters: {{N: \"{{{{ 1 // 0 }}}}\"}}}}]\n  {RUN}\n"
                ),
            ),
            vec![],
        ),
        (
            "an ON_REQUEST Environment whose enableIf reads N, which no Step requests".into(),
            jt_envs_steps(
                &LIC_N_DIV0.replace(
                    "activation: BY_DEFAULT",
                    "activation: ON_REQUEST\n  enableIf: \"Env.Param.N > 0\"",
                ),
                &format!("- name: S\n  {RUN}\n"),
            ),
            vec![],
        ),
        (
            "a grouped Environment whose enableIf reads N".into(),
            jt_envs_steps(
                &LIC_N_DIV0.replace(
                    "activation: BY_DEFAULT",
                    "exclusiveGroup: g\n  enableIf: \"Env.Param.N > 0\"",
                ),
                &format!("- name: S\n  {RUN}\n"),
            ),
            vec![],
        ),
        // Constraint 6 applies to a literal value of an enabled entry for
        // an ON_REQUEST Environment, which the entry requests.
        (
            "a literal value for an ON_REQUEST Environment".into(),
            jt_envs_steps(
                "- name: Lic\n  activation: ON_REQUEST\n  \
                 envParameterDefinitions: [{name: N, type: INT, default: 1}]\n  \
                 variables: {V: x}\n",
                &format!(
                    "- name: S\n  dependencies: [{{environment: Lic, parameters: {{N: abc}}}}]\n  \
                     {RUN}\n"
                ),
            ),
            vec![not_int(
                "steps[0] -> dependencies[0] -> parameters -> N",
                "abc",
            )],
        ),
    ]
}

/// Template validation of an entry's value and of a non-literal `default`
/// (§3.2, §3.2.2 item 3, §4.5 item 2, §7.6 rule 5): a value certainly
/// evaluated gets the full check, and any other reports only a name that
/// resolves nowhere and an exceeded budget.
#[test]
fn a_value_that_may_not_be_evaluated_reports_only_names_and_budgets() {
    let cases = [entry_value_cases(), default_cases(), which_default_cases()].concat();
    let rows: Vec<(&str, (&str, &[String]))> = cases
        .iter()
        .map(|(name, doc, expected)| (name.as_str(), (doc.as_str(), expected.as_slice())))
        .collect();
    table(&rows, |(doc, expected)| doc_expect(doc, expected));
}

#[test]
fn an_exceeded_operation_budget_is_reported_in_a_value_that_may_not_be_evaluated() {
    // A caller's operation limit of 5 makes `len(range(10))` exceed it.
    let limits = CallerLimits {
        max_eval_operations: Some(5),
        ..CallerLimits::default()
    };
    let message = "Expression operation count (6) exceeded limit (5)";
    let doc = entry_jt(
        "activation: BY_DEFAULT",
        "Lic",
        "enableIf: false",
        "{{ len(range(10)) }}",
    );
    let err = decode_job_template(yaml(&doc), Some(ALLOW), &limits).unwrap_err();
    assert_errors(
        &err.to_string(),
        "JobTemplate",
        &[&fs_err(ENTRY_N, 20, message)],
    );
    let err = decode_environment_template(
        yaml(&et_default("{{ len(range(10)) }}")),
        Some(ALLOW),
        &limits,
    )
    .unwrap_err();
    assert_errors(
        &err.to_string(),
        "EnvironmentTemplate",
        &[&fs_err(
            "environment -> envParameterDefinitions[0] -> default",
            20,
            message,
        )],
    );
}

/// An Environment that does not apply to the Step takes none of its
/// values, even when its own `enableIf` reads a literal `default` that does
/// not convert: the `ON_REQUEST` `Lic`, which the Step does not request,
/// gets only the names-and-budgets check for its `default` of `N`, so the
/// division by zero is not reported (§3.2 constraint 7, §3.2.2 item 2).
/// The literal `default` of `A` is checked whatever applies (§4.5 item 2).
#[test]
fn an_environment_that_does_not_apply_takes_no_default() {
    let doc = format!(
        "{HEAD}jobEnvironments:\n- name: Lic\n  activation: ON_REQUEST\n  \
         envParameterDefinitions:\n  - {{name: A, type: INT, default: x}}\n  \
         - {{name: N, type: INT, default: \"{{{{ 1 // 0 }}}}\"}}\n  \
         enableIf: \"Env.Param.A > 0\"\n  variables: {{V: x}}\nsteps:\n- name: S\n  {RUN}\n"
    );
    doc_expect(
        &doc,
        &[
            "jobEnvironments[0] -> envParameterDefinitions[0] -> default:\n\tis not a valid INT \
           value: Cannot parse 'x' as integer"
                .to_string(),
        ],
    );
}

/// An Environment whose own `enableIf` is not known may be disabled for
/// the Step, so only the values that `enableIf` reads are certainly
/// resolved, when the Step's Sessions would enter it (§3.2.2 item 2): `A`'s
/// value is checked in full and `N`'s only for names and budgets (§7.4.2),
/// whatever `A` turns out to be; `A`'s literal is checked against its type
/// (constraint 6). A literal of `A` that does not convert means the
/// `enableIf` is not evaluated and does not disable the Environment
/// (§3.2.2 item 2), so the Step certainly enters it and `N` is checked in
/// full too.
#[test]
fn only_the_values_an_unknown_enable_if_reads_are_checked_in_full() {
    let doc = |a: &str| {
        format!(
            "{HEAD}parameterDefinitions: [{{name: F, type: BOOL, default: true}}]\n\
             jobEnvironments:\n- name: E\n  \
             envParameterDefinitions: [{{name: A, type: INT}}, {{name: N, type: INT}}]\n  \
             enableIf: \"Param.F or Env.RawParam.A == 0\"\n  variables: {{V: x}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {{A: {a}, \
             N: \"{{{{ 1 // 0 }}}}\"}}}}]\n  {RUN}\n"
        )
    };
    let rows: Vec<(&str, (String, Vec<String>))> = vec![
        ("A converts", (doc("3"), vec![])),
        (
            "A is a literal that does not convert",
            (
                doc("x"),
                vec![
                    fs_err(
                        "steps[0] -> dependencies[0] -> parameters -> N",
                        12,
                        "Division by zero",
                    ),
                    "steps[0] -> dependencies[0] -> parameters -> A:\n\tis not a valid INT value: \
                     Cannot parse 'x' as integer"
                        .to_string(),
                ],
            ),
        ),
        (
            "A is an expression that does not convert",
            (
                doc("\"{{ 'abc' }}\""),
                vec![fs_err(
                    "steps[0] -> dependencies[0] -> parameters -> A",
                    11,
                    "Cannot convert 'abc' to int: invalid digit found in string",
                )],
            ),
        ),
    ];
    table(&rows, |(doc, expected)| doc_expect(doc, expected));
}

/// A Step Environment whose `enableIf` is known to be `false` is not a
/// wrap layer, nor is a Job Environment with an `exclusiveGroup`, which an
/// attached Environment of its group may supersede (§4 item 7); and an
/// `ALWAYS` Environment Template whose `enableIf` is known to be `true` is
/// valid (§7.6 rule 5).
#[test]
fn a_step_environment_known_disabled_is_not_a_layer() {
    let wrap = "script: {actions: {onWrapEnvEnter: {command: x}, onWrapTaskRun: {command: x}, \
                onWrapEnvExit: {command: x}}}";
    let doc = format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, WRAP_ACTIONS]\n\
         name: J\nsteps:\n- name: S\n  stepEnvironments:\n  - {{name: A, {wrap}}}\n  \
         - {{name: B, enableIf: false, {wrap}}}\n  {RUN}\n"
    );
    doc_expect(&doc, &[]);
    let grouped = format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, WRAP_ACTIONS]\n\
         name: J\njobEnvironments:\n- {{name: A, activation: ALWAYS, {wrap}}}\n\
         - {{name: B, exclusiveGroup: G, {wrap}}}\nsteps:\n- name: S\n  {RUN}\n"
    );
    doc_expect(&grouped, &[]);
    // A Step Environment whose `enableIf` is not known is not counted either.
    let unknown = format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, WRAP_ACTIONS]\n\
         name: J\nparameterDefinitions: [{{name: Mode, type: STRING, default: a}}]\n\
         jobEnvironments:\n- {{name: A, activation: ALWAYS, {wrap}}}\nsteps:\n- name: S\n  \
         stepEnvironments:\n  - {{name: B, enableIf: \"Param.Mode == 'x'\", {wrap}}}\n  {RUN}\n"
    );
    doc_expect(&unknown, &[]);
    doc_expect(
        &format!(
            "{ENV_HEAD}environment: {{name: E, activation: ALWAYS, enableIf: \"true\", \
             variables: {{V: x}}}}\n"
        ),
        &[],
    );
}

/// What is known of each `environment:` entry is read at its own index in
/// `dependencies`: a `dependsOn` entry before it does not shift it, and a
/// second entry does not read the first's `enableIf` (§7.6 rule 5).
#[test]
fn each_entry_reads_its_own_enable_if() {
    let lic = "- name: Lic\n  envParameterDefinitions: [{name: N, type: INT, default: 1}]\n  \
               variables: {V: x}\n- name: Lic2\n  activation: ON_REQUEST\n  variables: {V: x}\n";
    let n = "{N: \"{{ 1 // 0 }}\"}";
    let rows: Vec<(&str, (String, Vec<String>))> = vec![
        (
            "a dependsOn entry before a disabled one",
            (
                jt_envs_steps(
                    lic,
                    &format!(
                        "- name: S0\n  {RUN}\n- name: S\n  dependencies:\n  - {{dependsOn: S0}}\n  \
                         - {{environment: Lic, enableIf: false, parameters: {n}}}\n  {RUN}\n"
                    ),
                ),
                vec![],
            ),
        ),
        (
            "a second entry after a disabled one",
            (
                jt_envs_steps(
                    lic,
                    &format!(
                        "- name: S\n  dependencies:\n  - {{environment: Lic2, enableIf: false}}\n  \
                         - {{environment: Lic, parameters: {n}}}\n  {RUN}\n"
                    ),
                ),
                vec![fs_err(
                    "steps[0] -> dependencies[1] -> parameters -> N",
                    12,
                    "Division by zero",
                )],
            ),
        ),
    ];
    table(&rows, |(doc, expected)| doc_expect(doc, expected));
}

/// A Step with no entry takes a `default`, even when another Step's entry
/// for the Environment leaves it unknown (§4.5 item 2).
#[test]
fn a_step_without_an_entry_takes_the_default() {
    let doc = jt_envs_steps(
        "- name: Lic\n  envParameterDefinitions: [{name: N, type: INT, default: \"{{ 1 // 0 }}\"}]\n  \
         variables: {V: x}\n",
        &format!(
            "- name: S1\n  dependencies: [{{environment: Lic, enableIf: \"Job.Name == 'J'\"}}]\n  \
             {RUN}\n- name: S2\n  {RUN}\n"
        ),
    );
    doc_expect(
        &doc,
        &[fs_err(
            "jobEnvironments[0] -> envParameterDefinitions[0] -> default",
            12,
            "Division by zero",
        )],
    );
}
