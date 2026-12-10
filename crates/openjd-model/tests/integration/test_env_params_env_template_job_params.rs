// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: an Environment Template's top-level `parameterDefinitions`
//! are `<JobParameterDefinition>`s (Template Schemas §1.2 item 4), so in a
//! document that lists `ENV_PARAMS` each one is checked by the rules a Job
//! Template's `parameterDefinitions` are (§2): its name's length, each
//! type's own rules, and its `default` against its constraints. Every case
//! below reports the same errors, at the same path, for an Environment
//! Template and for a Job Template with the same definitions. In an
//! Environment Template without `ENV_PARAMS` only the definitions' count,
//! their names' uniqueness and length, and their defaults' types are
//! checked.

use crate::env_params_common::{env_err, env_ok, job_err};

/// An Environment Template listing `extensions` with the Job Parameter definitions `params` (block list items).
fn env_template(extensions: &str, params: &str) -> String {
    format!(
        "specificationVersion: environment-2023-09\nextensions: [{extensions}]\n\
         parameterDefinitions:\n{params}environment: {{name: E, variables: {{V: x}}}}\n"
    )
}

/// A Job Template listing `ENV_PARAMS, EXPR` with the Job Parameter definitions `params` (block list items).
fn job_template(params: &str) -> String {
    format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR]\nname: J\n\
         parameterDefinitions:\n{params}\
         steps:\n- name: S\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
    )
}

/// `params` fail with exactly `expected` in an Environment Template that
/// lists `ENV_PARAMS` and in a Job Template, and pass in an Environment
/// Template without it.
fn same_errors(params: &str, expected: &[&str]) {
    env_err(&env_template("ENV_PARAMS, EXPR", params), expected);
    job_err(&job_template(params), expected);
    env_ok(&env_template("EXPR", params));
}

#[test]
fn min_length_greater_than_max_length_is_rejected() {
    same_errors(
        "- {name: S, type: STRING, minLength: 5, maxLength: 2}\n",
        &["parameterDefinitions[0]:\n\tParameter 'S': minLength (5) > maxLength (2)."],
    );
    same_errors(
        "- {name: P, type: PATH, minLength: 5, maxLength: 2}\n",
        &["parameterDefinitions[0]:\n\tParameter 'P': minLength (5) > maxLength (2)."],
    );
}

#[test]
fn a_default_that_breaks_a_string_constraint_is_rejected() {
    same_errors(
        "- {name: S, type: STRING, maxLength: 2, default: abcdef}\n",
        &["parameterDefinitions[0]:\n\tParameter 'S': default length 6 exceeds maxLength 2."],
    );
    same_errors(
        "- {name: S, type: STRING, minLength: 3, default: ab}\n",
        &["parameterDefinitions[0]:\n\tParameter 'S': default length 2 is less than minLength 3."],
    );
    same_errors(
        "- {name: S, type: STRING, allowedValues: [a, b], default: c}\n",
        &["parameterDefinitions[0]:\n\tParameter 'S': default 'c' is not in allowedValues."],
    );
}

#[test]
fn a_default_that_breaks_a_number_constraint_is_rejected() {
    same_errors(
        "- {name: I, type: INT, maxValue: 3, default: 10}\n",
        &["parameterDefinitions[0]:\n\tParameter 'I': value 10 exceeds maximum 3"],
    );
    same_errors(
        "- {name: F, type: FLOAT, minValue: 1.5, default: 0.5}\n",
        &["parameterDefinitions[0]:\n\tParameter 'F': value 0.5 is less than minimum 1.5"],
    );
    same_errors(
        "- {name: I, type: INT, minValue: 5, maxValue: 1}\n",
        &["parameterDefinitions[0]:\n\tParameter 'I': minValue (5) > maxValue (1)."],
    );
}

#[test]
fn a_list_definition_is_checked_by_its_type_rules() {
    same_errors(
        "- {name: L, type: 'LIST[INT]', maxLength: 1, default: [1, 2]}\n",
        &["parameterDefinitions[0]:\n\tParameter 'L': default list length 2 > maxLength 1."],
    );
}

#[test]
fn a_range_expr_default_is_checked_against_its_length_constraints() {
    same_errors(
        "- {name: R, type: RANGE_EXPR, maxLength: 3, default: '1,2,3'}\n",
        &["parameterDefinitions[0]:\n\tParameter 'R': value '1,2,3' length 5 exceeds maximum 3 (default)"],
    );
}

/// A name's length is checked with or without `ENV_PARAMS`.
#[test]
fn a_name_longer_than_an_identifier_is_rejected() {
    let name = "N".repeat(65);
    let params = format!("- {{name: {name}, type: STRING}}\n");
    let expected = ["parameterDefinitions[0]:\n\tname exceeds 64 characters."];
    env_err(&env_template("ENV_PARAMS, EXPR", &params), &expected);
    env_err(&env_template("EXPR", &params), &expected);
    job_err(&job_template(&params), &expected);
    // 64 characters is the longest name allowed.
    let name = "N".repeat(64);
    let params = format!("- {{name: {name}, type: STRING}}\n");
    env_ok(&env_template("ENV_PARAMS, EXPR", &params));
    env_ok(&env_template("EXPR", &params));
    crate::env_params_common::job_ok(&job_template(&params));
}

#[test]
fn every_definition_is_checked_in_order() {
    same_errors(
        "- {name: A, type: STRING, minLength: 5, maxLength: 2}\n\
         - {name: B, type: STRING}\n\
         - {name: C, type: INT, maxValue: 3, default: 10}\n",
        &[
            "parameterDefinitions[0]:\n\tParameter 'A': minLength (5) > maxLength (2).",
            "parameterDefinitions[2]:\n\tParameter 'C': value 10 exceeds maximum 3",
        ],
    );
}

#[test]
fn valid_definitions_are_accepted() {
    let params = "- {name: S, type: STRING, minLength: 1, maxLength: 4, default: ab}\n\
                  - {name: I, type: INT, minValue: 1, maxValue: 3, default: 2}\n\
                  - {name: L, type: 'LIST[STRING]', default: [a]}\n";
    env_ok(&env_template("ENV_PARAMS, EXPR", params));
}

#[test]
fn without_env_params_a_range_expr_definition_without_expr_is_accepted() {
    // A Job Template rejects a RANGE_EXPR parameter without EXPR (§2.10).
    // An Environment Template without ENV_PARAMS does not check a
    // definition's type, and one with ENV_PARAMS always lists EXPR (§1.2
    // item 3), so this case is never rejected here.
    env_ok(
        "specificationVersion: environment-2023-09\n\
         parameterDefinitions:\n- {name: R, type: RANGE_EXPR, default: '1-3'}\n\
         environment: {name: E, variables: {V: x}}\n",
    );
}
