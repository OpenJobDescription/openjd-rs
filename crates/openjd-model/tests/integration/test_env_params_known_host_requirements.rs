// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` host requirement checks over values known at template
//! validation (Template Schemas §7.6 rule 6): pass 8 compares an amount's
//! `min` and `max`, and counts the values of a list-form `anyOf` or `allOf`
//! (no values, more than 50, and more than one in the `allOf` of a
//! single-valued attribute), when what it needs is known (a bound's value;
//! an item's count, which an item of type `string` has even when its value
//! is not known) and structure has not already made the check. A bound or
//! an item whose count may vary leaves the check to job creation, and
//! without `ENV_PARAMS` job creation alone makes them.

use crate::env_params_common::{
    create_err, env_err, env_ok, job_err, job_err_with, job_ok, jt_with, ALLOW,
};

// ── Helpers ─────────────────────────────────────────────────────────

/// The extensions of the Job Templates here.
const EXTENSIONS: &str = "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1";

/// A Job Template with `extensions`, a BOOL Job Parameter `Run` (default
/// `true`), and one Step `S` with `hostRequirements: {hr}` (YAML flow
/// style).
fn step_hr_with(extensions: &str, hr: &str) -> String {
    jt_with(
        extensions,
        &format!(
            "parameterDefinitions:\n- {{name: Run, type: BOOL, default: true}}\n\
             steps:\n- name: S\n  hostRequirements: {hr}\n  \
             script: {{actions: {{onRun: {{command: x}}}}}}\n"
        ),
    )
}

/// [`step_hr_with`] with [`EXTENSIONS`].
fn step_hr(hr: &str) -> String {
    step_hr_with(EXTENSIONS, hr)
}

/// A Job Template with [`EXTENSIONS`] whose Job Environment `E`, which
/// declares STRING parameter `P` (default `p`), has `hostRequirements:
/// {hr}`, and one Step `S`.
fn job_env_hr(hr: &str) -> String {
    jt_with(
        EXTENSIONS,
        &format!(
            "jobEnvironments:\n- name: E\n  \
             envParameterDefinitions: [{{name: P, type: STRING, default: p}}]\n  \
             hostRequirements: {hr}\n  variables: {{V: v}}\n\
             steps:\n- name: S\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
        ),
    )
}

/// An Environment Template with [`EXTENSIONS`] whose Environment `E`
/// declares STRING parameter `P` (default `p`) and has `hostRequirements:
/// {hr}`.
fn env_template_hr(hr: &str) -> String {
    format!(
        "specificationVersion: environment-2023-09\nextensions: [{EXTENSIONS}]\n\
         environment:\n  name: E\n  \
         envParameterDefinitions: [{{name: P, type: STRING, default: p}}]\n  \
         hostRequirements: {hr}\n  variables: {{V: v}}\n"
    )
}

/// `n` literal attribute values, `v0, v1, ...`, joined for a YAML flow list.
fn literals(n: usize) -> String {
    (0..n)
        .map(|i| format!("v{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The message for a list whose items are all known to add no values.
const NO_VALUES: &str = "resolves to no values: every item resolves to null or an empty list. An \
                         empty list is not allowed (Template Schemas §3.3.2); to have no \
                         requirement, write the field as one expression that resolves to null.";

/// The message for an `allOf` of a single-valued attribute with more than
/// one value.
const SINGLE_VALUED: &str = "single-valued attribute cannot have more than 1 element.";

/// The message for a list known to add `n` values, more than 50.
fn too_many(n: usize) -> String {
    format!(
        "resolves to at least {n} values, exceeding the maximum of 50 (Template Schemas §3.3.2)."
    )
}

/// Each requirement (YAML flow style), the field it is reported at under
/// `hostRequirements`, and the error, for values known at template
/// validation.
fn known_cases() -> Vec<(String, &'static str, String)> {
    vec![
        (
            "{amounts: [{name: amount.worker.vcpu, min: '{{5}}', max: '{{2}}'}]}".into(),
            "amounts[0]",
            "min (5) > max (2).".into(),
        ),
        (
            "{amounts: [{name: amount.worker.vcpu, min: '{{5}}', max: 2}]}".into(),
            "amounts[0]",
            "min (5) > max (2).".into(),
        ),
        (
            "{amounts: [{name: amount.worker.vcpu, min: 5, max: '{{2.5}}'}]}".into(),
            "amounts[0]",
            "min (5) > max (2.5).".into(),
        ),
        // Text with interpolations is known by its text, as job creation
        // reads it.
        (
            "{amounts: [{name: amount.worker.vcpu, min: '{{5}}.5', max: 2}]}".into(),
            "amounts[0]",
            "min (5.5) > max (2).".into(),
        ),
        (
            "{amounts: [{name: amount.worker.vcpu, min: ' {{3}}{{0}} ', max: '{{2}}'}]}".into(),
            "amounts[0]",
            "min (30) > max (2).".into(),
        ),
        (
            "{attributes: [{name: attr.worker.os.family, allOf: [\"{{'linux'}}\", \
             \"{{'windows'}}\"]}]}"
                .into(),
            "attributes[0] -> allOf",
            SINGLE_VALUED.into(),
        ),
        (
            "{attributes: [{name: attr.worker.os.family, allOf: [\"{{['linux', 'windows']}}\"]}]}"
                .into(),
            "attributes[0] -> allOf",
            SINGLE_VALUED.into(),
        ),
        // A literal and a known value each add a value.
        (
            "{attributes: [{name: attr.worker.os.family, allOf: [linux, \"{{'windows'}}\"]}]}"
                .into(),
            "attributes[0] -> allOf",
            SINGLE_VALUED.into(),
        ),
        (
            "{attributes: [{name: custom:attr.a, anyOf: [\"{{null}}\"]}]}".into(),
            "attributes[0] -> anyOf",
            NO_VALUES.into(),
        ),
        (
            "{attributes: [{name: custom:attr.a, allOf: [\"{{null}}\", \"{{[]}}\"]}]}".into(),
            "attributes[0] -> allOf",
            NO_VALUES.into(),
        ),
        (
            "{attributes: [{name: custom:attr.a, anyOf: [\"{{['v' + string(x) for x in \
             range(30)]}}\", \"{{['w' + string(x) for x in range(30)]}}\", z]}]}"
                .into(),
            "attributes[0] -> anyOf",
            too_many(61),
        ),
        // 49 literals and a known list of two: 50 items as written that add
        // 51 values.
        (
            format!(
                "{{attributes: [{{name: custom:attr.a, anyOf: [{}, \"{{{{['a', 'b']}}}}\"]}}]}}",
                literals(49)
            ),
            "attributes[0] -> anyOf",
            too_many(51),
        ),
    ]
}

/// Requirements whose values are known and break no rule (YAML flow style).
const VALID_KNOWN: &[&str] = &[
    "{amounts: [{name: amount.worker.vcpu, min: '{{2}}', max: '{{2}}'}]}",
    "{amounts: [{name: amount.worker.vcpu, min: '{{1}}', max: 2}]}",
    "{attributes: [{name: attr.worker.os.family, allOf: [\"{{'linux'}}\", \"{{null}}\"]}]}",
    "{attributes: [{name: custom:attr.a, anyOf: [\"{{null}}\", z]}]}",
    "{attributes: [{name: custom:attr.a, anyOf: [\"{{['v' + string(x) for x in range(49)]}}\", \
     z]}]}",
];

// ── A Step's requirements ───────────────────────────────────────────

/// Template Schemas §7.6 rule 6: a check of a Step's `hostRequirements`
/// whose inputs are all known before job creation is made at template
/// validation, as job creation would make it.
#[test]
fn a_steps_host_requirement_values_known_at_validation_are_checked() {
    for (hr, field, message) in known_cases() {
        job_err(
            &step_hr(&hr),
            &[&format!(
                "steps[0] -> hostRequirements -> {field}:\n\t{message}"
            )],
        );
    }
}

/// A rule that structure checks is reported once, by structure: one broken
/// by literals alone, a list of more than 50 items as written, and a list
/// written as `[]`. A bound that is not a finite number is not compared.
#[test]
fn a_rule_that_literals_break_is_reported_by_structure_alone() {
    for (hr, field, message) in [
        (
            "{amounts: [{name: amount.worker.vcpu, min: 5, max: 2}]}".to_string(),
            "amounts[0]",
            "min (5) > max (2).",
        ),
        (
            "{attributes: [{name: attr.worker.os.family, allOf: [linux, windows]}]}".to_string(),
            "attributes[0] -> allOf",
            SINGLE_VALUED,
        ),
        // 51 items as written, the fewest structure reports.
        (
            format!(
                "{{attributes: [{{name: custom:attr.a, anyOf: [{}, \"{{{{['a', 'b']}}}}\"]}}]}}",
                literals(50)
            ),
            "attributes[0] -> anyOf",
            "exceeds 50 elements.",
        ),
        (
            "{attributes: [{name: custom:attr.a, anyOf: []}]}".to_string(),
            "attributes[0] -> anyOf",
            "must not be empty.",
        ),
        // A bound that is not a finite number is not compared.
        (
            "{amounts: [{name: amount.worker.vcpu, min: '1e999', max: '{{2}}'}]}".to_string(),
            "amounts[0] -> min",
            "must be a finite number.",
        ),
    ] {
        job_err(
            &step_hr(&hr),
            &[&format!(
                "steps[0] -> hostRequirements -> {field}:\n\t{message}"
            )],
        );
    }
}

/// Equal known bounds, a known `null` beside a value, and at most 50
/// known values are valid.
#[test]
fn known_host_requirement_values_that_break_no_rule_are_valid() {
    for hr in VALID_KNOWN {
        job_ok(&step_hr(hr));
    }
}

/// A value that may resolve otherwise leaves the check to job creation,
/// which reports it for the values that break the rule.
#[test]
fn a_value_not_known_at_validation_leaves_the_check_to_job_creation() {
    create_err(
        &step_hr(
            "{amounts: [{name: amount.worker.vcpu, min: '{{5 if Param.Run else 1}}', max: '{{2}}'}]}",
        ),
        &[],
        &["steps[0] -> hostRequirements -> amounts[0]:\n\tmin (5) > max (2)."],
    );
    for hr in [
        "{amounts: [{name: amount.worker.vcpu, min: '{{5 if Param.Run else 1}}', max: '{{2}}'}]}",
        "{attributes: [{name: attr.worker.os.family, allOf: [linux, \"{{'windows' if Param.Run \
         else null}}\"]}]}",
        "{attributes: [{name: custom:attr.a, anyOf: [\"{{null}}\", \"{{'a' if Param.Run else \
         null}}\"]}]}",
        "{attributes: [{name: custom:attr.a, anyOf: [\"{{['v' + string(x) for x in range(50)]}}\", \
         \"{{'a' if Param.Run else null}}\"]}]}",
    ] {
        job_ok(&step_hr(hr));
    }
}

/// Without `ENV_PARAMS` template validation makes none of these checks;
/// job creation reports a Step's requirements that break them.
#[test]
fn without_env_params_known_values_are_not_checked_at_validation() {
    let allow: Vec<&str> = ALLOW
        .iter()
        .copied()
        .filter(|e| *e != "ENV_PARAMS")
        .collect();
    for (hr, _, _) in known_cases() {
        // `{{null}}` and `{{[]}}` are list items only with ENV_PARAMS.
        if hr.contains("{{null}}") || hr.contains("{{[]}}") {
            continue;
        }
        let src = step_hr_with("EXPR, FEATURE_BUNDLE_1", &hr);
        openjd_model::decode_job_template(
            crate::env_params_common::yaml(&src),
            Some(&allow),
            &openjd_model::CallerLimits::default(),
        )
        .unwrap_or_else(|e| panic!("expected a valid Job Template, got:\n{e}\n\n{src}"));
    }
    create_err(
        &step_hr_with(
            "EXPR, FEATURE_BUNDLE_1",
            "{amounts: [{name: amount.worker.vcpu, min: '{{5}}', max: '{{2}}'}]}",
        ),
        &[],
        &["steps[0] -> hostRequirements -> amounts[0]:\n\tmin (5) > max (2)."],
    );
    // Structure's checks of literals are unchanged.
    job_err_with(
        &step_hr_with(
            "EXPR, FEATURE_BUNDLE_1",
            "{amounts: [{name: amount.worker.vcpu, min: 5, max: 2}]}",
        ),
        &allow,
        &["steps[0] -> hostRequirements -> amounts[0]:\n\tmin (5) > max (2)."],
    );
}

// ── An Environment's requirements ───────────────────────────────────

/// The same checks on a Job Environment's `hostRequirements`, which
/// resolve in the Environment's scope (Template Schemas §7.3.2).
#[test]
fn a_job_environments_host_requirement_values_known_at_validation_are_checked() {
    for (hr, field, message) in known_cases() {
        job_err(
            &job_env_hr(&hr),
            &[&format!(
                "jobEnvironments[0] -> hostRequirements -> {field}:\n\t{message}"
            )],
        );
    }
    for hr in VALID_KNOWN {
        job_ok(&job_env_hr(hr));
    }
}

/// The same checks on an Environment Template's `hostRequirements`.
#[test]
fn an_environment_templates_host_requirement_values_known_at_validation_are_checked() {
    for (hr, field, message) in known_cases() {
        env_err(
            &env_template_hr(&hr),
            &[&format!(
                "environment -> hostRequirements -> {field}:\n\t{message}"
            )],
        );
    }
    for hr in VALID_KNOWN {
        env_ok(&env_template_hr(hr));
    }
}

/// An item or bound that reads an Environment parameter is not known at
/// template validation, so a check that depends on its value is left to
/// job creation. Text with interpolations adds one value whatever they
/// resolve to, and so does an item whose type is `string`, as job creation
/// counts it.
#[test]
fn a_count_that_depends_on_an_environment_parameter_is_left_to_job_creation() {
    for hr in [
        "{attributes: [{name: custom:attr.a, anyOf: [\"{{null}}\", \"{{Env.Param.P}}\"]}]}",
        "{amounts: [{name: amount.worker.vcpu, min: '{{5}}', max: '{{float(len(Env.Param.P))}}'}]}",
        "{attributes: [{name: attr.worker.os.family, allOf: [\"{{'linux'}}\", \
         \"{{Env.Param.P if Env.Param.P != 'x' else null}}\"]}]}",
    ] {
        job_ok(&job_env_hr(hr));
        env_ok(&env_template_hr(hr));
    }
    // A STRING parameter is one value whatever it is, so two items of a
    // single-valued allOf are two values.
    let hr = "{attributes: [{name: attr.worker.os.family, allOf: [\"{{'linux'}}\", \
              \"{{Env.Param.P}}\"]}]}";
    job_err(
        &job_env_hr(hr),
        &[
            "jobEnvironments[0] -> hostRequirements -> attributes[0] -> allOf:\n\tsingle-valued \
           attribute cannot have more than 1 element.",
        ],
    );
    // 48 literals, a known list of two, and text with interpolations: 50
    // items as written that add 51 values whatever `P` is.
    let hr = format!(
        "{{attributes: [{{name: custom:attr.a, anyOf: [{}, \"{{{{['a', 'b']}}}}\", \
         \"x{{{{Env.Param.P}}}}\"]}}]}}",
        literals(48)
    );
    job_err(
        &job_env_hr(&hr),
        &[&format!(
            "jobEnvironments[0] -> hostRequirements -> attributes[0] -> anyOf:\n\t{}",
            too_many(51)
        )],
    );
}
