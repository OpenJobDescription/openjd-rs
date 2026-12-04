// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: a Step's `environment:` entry whose `enableIf` is `false`
//! declines a `BY_DEFAULT` Environment (Template Schemas §3.2 item 3.2): at
//! template validation, where it is known to be `false`, constraint 7 does
//! not list the parameters the Environment would need; and at job creation
//! the Step's Sessions do not enter it, so the single-layer rule does not
//! count it.

use crate::env_params_common::{
    at, job_err, missing_entry, missing_parameters_message, table, two_wrap_layers, wrap_env,
    wrap_job, wrap_layers_for_steps, Expect, Stages, HEAD, RUN, WRAP_HEAD,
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

// ── RFC 0008: a declined wrapper is not a layer ──────────────────────

/// RFC 0008: a Step that declines a wrapping Environment does not count it
/// as a layer. Every Step declining one leaves one layer each; a Step that
/// declines none has two, reported at the Step, and Steps over the limit
/// with the same layers get one error naming them, at the first,
/// while different layers get one each. An expression entry may decline
/// it, so the rule is left to job creation, which checks the final set and
/// groups the Steps with the same final layers too. A Step stopped by a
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
