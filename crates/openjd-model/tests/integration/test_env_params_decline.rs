// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` at template validation: a Step's `environment:` entry whose
//! `enableIf` is known to be `false` declines a `BY_DEFAULT` Environment, so
//! constraint 7 does not list the parameters it would need (Template Schemas
//! §3.2 item 3.2, constraint 7).

use crate::env_params_common::{at, job_err, missing_parameters_message, HEAD};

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
