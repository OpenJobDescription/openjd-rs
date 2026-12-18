// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: a Step's `environment:` entry whose `enableIf` is `false`
//! supplies no values, and declines a `BY_DEFAULT` Environment (Template
//! Schemas §3.2 item 3.2): at template validation, where it is known to be
//! `false`, constraint 7 does not list the parameters the Environment would
//! need, and its values are not checked; and at job creation the Step's
//! Sessions do not enter it, so neither the value checks nor the
//! single-layer rule count it.

use openjd_model::job::Document;

use crate::env_params_common::{
    at, check_attached, check_attached_err_same_as_create, create_attached_ok, job_err, job_ok,
    missing_entry, missing_parameters_message, not_allowed, table, two_wrap_layers, undeclared,
    wrap_env, wrap_job, wrap_layers_for_steps, Created, Expect, Stages, ValidationThenCreation,
    HEAD, RUN, WRAP_HEAD,
};

/// The rest of a Job Template with one Job Environment `Lic` of
/// `activation` `ACTIVATION` declaring `Product` (STRING, `allowedValues:
/// [maya, nuke]`, no `default`), and Steps A (whose entry for Lic has
/// `enableIf` `ENABLE`) and B (which supplies `maya`).
const LIC: &str = r#"parameterDefinitions: [{name: Mode, type: STRING, default: "off"}]
jobEnvironments:
- name: Lic
  activation: ACTIVATION
  envParameterDefinitions:
  - {name: Product, type: STRING, allowedValues: [maya, nuke]}
  variables: {P: "{{Env.Param.Product}}"}
steps:
- name: A
  dependencies:
  - environment: Lic
    enableIf: ENABLE
    parameters: {Product: VALUE}
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies: [{environment: Lic, parameters: {Product: maya}}]
  script: {actions: {onRun: {command: x}}}
"#;

fn lic(activation: &str, enable_if: &str, value: &str) -> String {
    [HEAD, LIC]
        .concat()
        .replace("ACTIVATION", activation)
        .replace("ENABLE", enable_if)
        .replace("VALUE", value)
}

/// [`lic`] (`BY_DEFAULT`) with an INT `Product`, which A's entry supplies
/// as `"{{ 'x' }}"`.
fn typed(enable_if: &str) -> String {
    lic("BY_DEFAULT", enable_if, "\"{{ 'x' }}\"")
        .replace(
            "{name: Product, type: STRING, allowedValues: [maya, nuke]}",
            "{name: Product, type: INT}",
        )
        .replace("{Product: maya}", "{Product: 1}")
}

const MODE_ON: &str = r#""Param.Mode == 'on'""#;

/// Job creation's error for `"{{ 'x' }}"` supplied to an INT parameter.
const TYPED_AT_CREATION: &str = "steps[0] -> dependencies[0] -> parameters -> Product:\n\tcould \
                                 not be resolved as a value of type INT: Cannot convert 'x' to \
                                 int: invalid digit found in string";

/// Pass 8's error for `"{{ 'x' }}"` supplied to an INT parameter, in job
/// creation's wording.
const TYPED_ERROR: &str = "steps[0] -> dependencies[0] -> parameters -> Product:\n\tcould not \
                           be resolved as a value of type INT: Cannot convert 'x' to int: \
                           invalid digit found in string";

// ── §3.2 item 3.2: a disabled entry declines a BY_DEFAULT Environment ───

#[test]
fn a_declined_environments_parameters_are_not_listed_as_missing() {
    // A declines Lic and enters Other, whose parameter it does not supply.
    // The constraint 7 error names only Other's parameter.
    let src = lic("BY_DEFAULT", "false", "maya").replace(
        "steps:\n",
        "- name: Other\n  envParameterDefinitions: [{name: Seat, type: STRING}]\n  \
         variables: {S: \"{{Env.Param.Seat}}\"}\nsteps:\n",
    );
    let src = src.replace(
        "  dependencies: [{environment: Lic, parameters: {Product: maya}}]",
        "  dependencies:\n  - {environment: Lic, parameters: {Product: maya}}\n  \
         - {environment: Other, parameters: {Seat: s}}",
    );
    job_err(
        &src,
        &[&at(
            "steps[0]",
            &missing_parameters_message("A", "'Seat' of Environment 'Other'"),
        )],
    );
}

/// §3.2 item 3.2 and §7.6 rule 5: a disabled entry's parameters are not
/// checked, so each row's undeclared key, literal or format-string value
/// outside `allowedValues`, or mistyped format string is no error at
/// template validation for an entry that is `false` or may be, nor at job
/// creation where it is disabled; enabled, each is.
#[test]
fn a_disabled_entrys_values_are_checked_only_if_enabled() {
    let houdini = not_allowed(
        "steps[0] -> dependencies[0] -> parameters -> Product",
        "Product",
        "houdini",
    );
    table(
        &[
            (
                "literal outside allowedValues: false",
                ValidationThenCreation::of(lic("BY_DEFAULT", "false", "houdini"))
                    .valid()
                    .creates(&[], Created::Ok),
            ),
            // A format-string value is resolved only when the Job is
            // created.
            (
                "format string outside allowedValues: expression",
                ValidationThenCreation::of(lic("BY_DEFAULT", MODE_ON, "\"{{ 'hou' + 'dini' }}\""))
                    .valid()
                    .creates(&[], Created::Ok)
                    .creates(&[("Mode", "on")], Created::Err(&[&houdini])),
            ),
            (
                "undeclared key and literal outside allowedValues: expression",
                ValidationThenCreation::of(lic("BY_DEFAULT", MODE_ON, "houdini").replace(
                    "parameters: {Product: houdini}",
                    "parameters: {Product: houdini, Bogus: x}",
                ))
                .valid()
                .creates(&[], Created::Ok)
                .creates(
                    &[("Mode", "on")],
                    Created::Err(&[
                        &undeclared(
                            "steps[0] -> dependencies[0]",
                            "A",
                            "Bogus",
                            "'Lic'",
                            "Product",
                        ),
                        &houdini,
                    ]),
                ),
            ),
            // Pass 8 types a format-string value only for an enabled entry.
            (
                "mistyped format string: false",
                ValidationThenCreation::of(typed("false"))
                    .valid()
                    .creates(&[], Created::Ok),
            ),
            (
                "mistyped format string: true",
                ValidationThenCreation::of(typed("true")).rejects(&[TYPED_ERROR]),
            ),
            (
                "mistyped format string: expression",
                ValidationThenCreation::of(typed(MODE_ON))
                    .valid()
                    .creates(&[], Created::Ok)
                    .creates(&[("Mode", "on")], Created::Err(&[TYPED_AT_CREATION])),
            ),
        ],
        ValidationThenCreation::run,
    );
}

// ── RFC 0008: a declined wrapper is not a layer ──────────────────────

/// RFC 0008: a Step that declines a wrapping Environment does not count it
/// as a layer. Every Step declining one leaves one layer each; a Step that
/// declines none has two, reported at the Step, and Steps over the limit
/// with the same layers get one error naming them, at the first,
/// while different layers get one each. An expression entry may decline
/// it, so the rule is left to job creation, which checks each Step's set as
/// it decides it and groups the Steps with the same layers too. A Step stopped by a
/// §7.4.1 step 1–4 error enters no Environment for the rule, so it is
/// neither named in nor first of a group, and the other Steps' error is
/// still reported. A declined Job Environment wrapper leaves an
/// attached one the only layer, at check and at job creation.
#[test]
fn a_declined_wrapper_is_not_a_layer() {
    let envs = [
        wrap_env("W1", "activation: BY_DEFAULT"),
        wrap_env("W2", "activation: BY_DEFAULT"),
    ];
    let declines = |step: &str, env: &str| {
        format!(
            "- name: {step}\n  dependencies: [{{environment: {env}, enableIf: false}}]\n  {RUN}\n"
        )
    };
    let plain = |step: &str| format!("- name: {step}\n  {RUN}\n");
    let three = [
        envs[0].clone(),
        envs[1].clone(),
        wrap_env("W3", "activation: BY_DEFAULT"),
    ];
    let w1_w2 = |path: &str| two_wrap_layers(path, &["'W1'", "'W2'"]);
    let expression = wrap_job(
        &envs,
        &format!("- name: A\n  dependencies: [{{environment: W1, enableIf: \"Job.Name == 'J'\"}}]\n  {RUN}\n"),
    );
    // No layer is certainly entered, so template validation leaves the
    // rule to job creation. With name K every Step enters all three; with
    // J, A and C enter W1 and W2, and B W2 and W3.
    let step = |name: &str, conditions: [&str; 3]| {
        let entries: Vec<String> = ["W1", "W2", "W3"]
            .iter()
            .zip(conditions)
            .map(|(env, c)| format!("{{environment: {env}, enableIf: \"Job.Name {c}\"}}"))
            .collect();
        format!(
            "- name: {name}\n  dependencies: [{}]\n  {RUN}\n",
            entries.join(", ")
        )
    };
    let a = ["!= 'Q'", "!= 'Q'", "== 'K'"];
    let grouped = wrap_job(
        &three,
        &[
            step("A", a),
            step("B", ["== 'K'", "!= 'Q'", "!= 'Q'"]),
            step("C", a),
        ]
        .concat(),
    );
    let a_and_c_then_b = [
        wrap_layers_for_steps("steps[0]", "'A' and 'C'", &["'W1'", "'W2'"]),
        two_wrap_layers("steps[1]", &["'W2'", "'W3'"]),
    ];
    // Both Step Environments may be disabled, so only job creation counts
    // them; the Job's name enables them.
    let wrapper = |name: &str| {
        wrap_env(name, "enableIf: \"Job.Name == 'J'\"").replacen("- name", "  - name", 1)
    };
    let step_envs = |name: &str, deps: &str| {
        format!(
            "- name: {name}\n{deps}  stepEnvironments:\n{}{}  {RUN}\n",
            wrapper("W1").replace("\n  ", "\n    "),
            wrapper("W2").replace("\n  ", "\n    "),
        )
    };
    let stopped = step_envs("A", "  dependencies: [{environment: Missing}]\n");
    let missing = |i: usize| {
        missing_entry(
            &format!("steps[{i}] -> dependencies[0] -> environment"),
            "Missing",
        )
    };
    let step_layers = ["'W1' (stepEnvironments)", "'W2' (stepEnvironments)"];
    table(
        &[
            (
                "every Step declines one",
                Stages::of(wrap_job(
                    &envs,
                    &format!("{}{}", declines("A", "W1"), declines("B", "W2")),
                ))
                .valid()
                .creates(
                    &[],
                    vec![
                        Expect::Enters(0, "W1", false),
                        Expect::Enters(0, "W2", true),
                    ],
                ),
            ),
            (
                "only one Step declines",
                Stages::of(wrap_job(
                    &envs,
                    &format!("{}{}", declines("A", "W1"), plain("B")),
                ))
                .rejects(&[&w1_w2("steps[1]")]),
            ),
            (
                "the same layers",
                Stages::of(wrap_job(&envs, &format!("{}{}", plain("A"), plain("B")))).rejects(&[
                    &wrap_layers_for_steps("steps[0]", "'A' and 'B'", &["'W1'", "'W2'"]),
                ]),
            ),
            (
                "different layers",
                Stages::of(wrap_job(
                    &three,
                    &format!(
                        "{}{}{}",
                        declines("A", "W3"),
                        declines("B", "W1"),
                        declines("C", "W3")
                    ),
                ))
                .rejects(&[&a_and_c_then_b[0], &a_and_c_then_b[1]]),
            ),
            (
                "an expression entry, enabled",
                Stages::of(expression.clone())
                    .valid()
                    .fails(&[], &[&w1_w2("steps[0]")]),
            ),
            (
                "an expression entry, disabled",
                Stages::of(expression.replace("name: J\n", "name: K\n")).creates(&[], vec![]),
            ),
            (
                "grouped at job creation",
                Stages::of(grouped.clone())
                    .valid()
                    .fails(&[], &[&a_and_c_then_b[0], &a_and_c_then_b[1]]),
            ),
            (
                "grouped at job creation, all three",
                Stages::of(grouped.replace("name: J\n", "name: K\n")).fails(
                    &[],
                    &[&wrap_layers_for_steps(
                        "steps[0]",
                        "'A', 'B', 'C'",
                        &["'W1'", "'W2'", "'W3'"],
                    )],
                ),
            ),
            (
                "a stopped Step first",
                Stages::of(format!(
                    "{WRAP_HEAD}steps:\n{}",
                    [stopped.clone(), step_envs("B", "")].concat()
                ))
                .valid()
                .fails(
                    &[],
                    &[&missing(0), &two_wrap_layers("steps[1]", &step_layers)],
                ),
            ),
            (
                "a stopped Step second",
                Stages::of(format!(
                    "{WRAP_HEAD}steps:\n{}",
                    [step_envs("B", ""), stopped].concat()
                ))
                .valid()
                .fails(
                    &[],
                    &[&missing(1), &two_wrap_layers("steps[0]", &step_layers)],
                ),
            ),
        ],
        Stages::run,
    );
}

/// §3.2 item 3.2: Lic's own `enableIf` fails for a Step that takes the
/// default Index 5; A declines Lic, so it is not evaluated for A, and B,
/// which supplies Index 0, enters it. A Step that does not decline it
/// evaluates it, and it fails.
#[test]
fn a_declined_environments_enable_if_is_not_evaluated() {
    let src = [
        HEAD,
        "jobEnvironments:\n- name: Lic\n  envParameterDefinitions: [{name: Index, type: INT, \
         default: 5}]\n  enableIf: \"[true][Env.Param.Index]\"\n  variables: {V: x}\n\
         steps:\n- name: A\n  dependencies: [{environment: Lic, enableIf: false}]\n  ",
        RUN,
        "\n- name: B\n  dependencies: [{environment: Lic, parameters: {Index: 0}}]\n  ",
        RUN,
        "\n",
    ]
    .concat();
    let job = crate::env_params_common::create_ok(&src, &[]);
    assert!(!job.steps[0].enters_job_environment(&Document::JobTemplate, "Lic"));
    assert!(job.steps[1].enters_job_environment(&Document::JobTemplate, "Lic"));
    crate::env_params_common::create_err(
        &src.replace(
            "  dependencies: [{environment: Lic, enableIf: false}]\n",
            "",
        ),
        &[],
        &[
            "jobEnvironments[0] -> enableIf:\n\tcould not be evaluated: Index 5 out of bounds for \
           list of length 1. Evaluated for Step 'A'.",
        ],
    );
}

/// An attachment that lists `WRAP_ACTIONS` but not `ENV_PARAMS` behaves as
/// `ALWAYS` (Template Schemas §4 item 4), so with the Job Environment W1
/// every Step has two layers, whatever its entry for the attachment says.
/// `check_environment_templates` knows it even for an entry whose
/// `enableIf` is an expression, which job creation also rejects. With
/// `ENV_PARAMS` listed, the attachment is `BY_DEFAULT` and an entry whose
/// `enableIf` is `false` declines it.
#[test]
fn an_attached_wrapper_from_a_document_without_env_params_is_a_layer_whatever_the_entry_says() {
    let attached = "specificationVersion: environment-2023-09\nextensions: [WRAP_ACTIONS, \
                    EXPR]\nenvironment:\n  name: Docker\n  script:\n    actions:\n      \
                    onWrapEnvEnter: {command: x}\n      onWrapTaskRun: {command: x}\n      \
                    onWrapEnvExit: {command: x}\n";
    let src = |entry: &str| {
        wrap_job(
            &[wrap_env("W1", "activation: BY_DEFAULT")],
            &format!("- name: A\n{entry}  {RUN}\n"),
        )
    };
    let two = two_wrap_layers(
        "JobTemplate -> steps[0]",
        &["'Docker' (EnvironmentTemplate[0])", "'W1'"],
    );
    for entry in [
        "",
        "  dependencies: [{environment: Docker, enableIf: false}]\n",
        "  dependencies: [{environment: Docker, required: false, enableIf: false}]\n",
        "  dependencies: [{environment: Docker, enableIf: \"Job.Name == 'J'\"}]\n",
        "  dependencies: [{environment: Docker, enableIf: \"Job.Name == 'K'\"}]\n",
        "  dependencies: [{environment: Docker}]\n",
    ] {
        let src = src(entry);
        job_ok(&src);
        check_attached_err_same_as_create(&src, &[attached], &[&two]);
    }
    let listed = attached.replace("[WRAP_ACTIONS, ", "[ENV_PARAMS, WRAP_ACTIONS, ");
    let declined = src("  dependencies: [{environment: Docker, enableIf: false}]\n");
    assert_eq!(
        check_attached(&declined, &[&listed]).unwrap(),
        Vec::<String>::new()
    );
    create_attached_ok(&declined, &[&listed], &[]);
}
