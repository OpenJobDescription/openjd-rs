// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Gold standard error message tests.
//!
//! Every failure test asserts the full error output including:
//! - Error count and model name
//! - Field path (matching Python Pydantic format)
//! - Error message
//!
//! This ensures error messages are stable and match the Python implementation.

use openjd_model::CallerLimits;
use openjd_model::{decode_environment_template, decode_job_template};

fn yaml_val(s: &str) -> serde_json::Value {
    serde_saphyr::from_str(s).unwrap()
}

fn check_err(s: &str, expected: &[&str]) {
    let v = yaml_val(s);
    let err = decode_job_template(
        v,
        Some(&["EXPR", "FEATURE_BUNDLE_1", "TASK_CHUNKING"]),
        &CallerLimits::default(),
    )
    .expect_err("Expected validation error");
    let msg = err.to_string();
    for line in expected {
        assert!(
            msg.contains(line),
            "Missing in error output: {line:?}\nGot:\n{msg}"
        );
    }
}

fn check_env_err(s: &str, expected: &[&str]) {
    let v = yaml_val(s);
    let err = decode_environment_template(
        v,
        Some(&["EXPR", "FEATURE_BUNDLE_1"]),
        &CallerLimits::default(),
    )
    .expect_err("Expected validation error");
    let msg = err.to_string();
    for line in expected {
        assert!(
            msg.contains(line),
            "Missing in error output: {line:?}\nGot:\n{msg}"
        );
    }
}

/// Decode `yaml`, which must fail with exactly `expected`; `extensions`
/// are the ones the caller supports besides EXPR, FEATURE_BUNDLE_1 and
/// TASK_CHUNKING.
fn assert_message(extensions: &[&str], yaml: &str, expected: &str) {
    let mut supported = vec!["EXPR", "FEATURE_BUNDLE_1", "TASK_CHUNKING"];
    supported.extend(extensions);
    let err = decode_job_template(yaml_val(yaml), Some(&supported), &CallerLimits::default())
        .expect_err("Expected validation error");
    assert_eq!(err.to_string(), expected);
}

// ══════════════════════════════════════════════════════════════
// Template-level errors
// ══════════════════════════════════════════════════════════════

#[test]
fn empty_steps() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": []
    }"#,
        &[
            "1 validation error for JobTemplate\n",
            "JobTemplate: must have at least one step.",
        ],
    );
}

#[test]
fn empty_name() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "",
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &["name:\n\tmust not be empty."],
    );
}

#[test]
fn empty_parameter_definitions() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &["parameterDefinitions:\n\tif provided, must contain at least one element."],
    );
}

// ══════════════════════════════════════════════════════════════
// Parameter definition errors (with path)
// ══════════════════════════════════════════════════════════════

#[test]
fn duplicate_parameter_name() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [
            {"name": "Foo", "type": "STRING"},
            {"name": "Foo", "type": "STRING"}
        ],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &["parameterDefinitions[1]:\n\tduplicate parameter name: 'Foo'"],
    );
}

/// Every rule of `parameterDefinitions` is checked in pass 6, by
/// `validate_parameter_definitions`, so its errors follow pass 5's (a Step
/// name's length), and each definition's come together: its duplicate name,
/// then its name's length.
#[test]
fn parameter_definition_errors_come_together_after_pass_5() {
    let long = "N".repeat(65);
    assert_message(
        &[],
        &format!(
            r#"
specificationVersion: jobtemplate-2023-09
name: Test
parameterDefinitions: [{{name: {long}, type: STRING}}, {{name: {long}, type: STRING}}]
steps:
- {{name: {}, script: {{actions: {{onRun: {{command: x}}}}}}}}
"#,
            "S".repeat(65)
        ),
        &format!(
            "Model validation error: 4 validation errors for JobTemplate\n\
             steps[0] -> name:\n\texceeds 64 characters.\n\
             parameterDefinitions[0]:\n\tname exceeds 64 characters.\n\
             parameterDefinitions[1]:\n\tduplicate parameter name: '{long}'\n\
             parameterDefinitions[1]:\n\tname exceeds 64 characters."
        ),
    );
}

/// A duplicated Job Parameter name is reported, and pass 8 types the name
/// by its last definition.
#[test]
fn a_duplicated_parameter_name_is_typed_by_its_last_definition() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: Test
parameterDefinitions: [{name: X, type: INT}, {name: X, type: STRING}]
steps:
- name: S
  script: {actions: {onRun: {command: "{{ Param.X + 1 }}"}}}
"#,
        "Model validation error: 2 validation errors for JobTemplate\n\
         parameterDefinitions[1]:\n\tduplicate parameter name: 'X'\n\
         steps[0] -> script -> actions -> onRun -> command:\n\tFailed to parse interpolation \
         expression at [0, 17]. Cannot use '+' operator with string and int\n  Param.X + 1\n  \
         ~~~~~~~~^~~",
    );
}

#[test]
fn int_default_above_max() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [
            {"name": "X", "type": "INT", "default": 100, "maxValue": 50}
        ],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &["parameterDefinitions[0]:\n\t"],
    );
}

// ══════════════════════════════════════════════════════════════
// Step errors (with indexed path)
// ══════════════════════════════════════════════════════════════

#[test]
fn missing_script() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{"name": "S"}]
    }"#,
        &["steps[0]:\n\tmust have 'script' or a simple action field."],
    );
}

#[test]
fn duplicate_step_name() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [
            {"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}},
            {"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}}
        ]
    }"#,
        &["steps[1] -> name:\n\tduplicate step name: 'S'"],
    );
}

#[test]
fn empty_command() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": ""}}}}]
    }"#,
        &["steps[0] -> script -> actions -> onRun -> command:\n\tmust not be empty."],
    );
}

// ══════════════════════════════════════════════════════════════
// Host requirements errors (deeply nested path)
// ══════════════════════════════════════════════════════════════

#[test]
fn host_req_os_family_invalid() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{"name": "S",
            "hostRequirements": {"attributes": [{"name": "attr.worker.os.family", "anyOf": ["ubuntu"]}]},
            "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &[
            "steps[0] -> hostRequirements -> attributes[0] -> anyOf:\n\t",
            "not valid for attr.worker.os.family",
        ],
    );
}

// ══════════════════════════════════════════════════════════════
// Combination expression errors
// ══════════════════════════════════════════════════════════════

#[test]
fn combination_double_operator() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "A", "type": "INT", "range": [1]},
                    {"name": "B", "type": "INT", "range": [1]}
                ],
                "combination": "A ** B"
            },
            "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &["steps[0] -> parameterSpace -> combination:\n\t"],
    );
}

#[test]
fn combination_duplicate_param() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "A", "type": "INT", "range": [1]}
                ],
                "combination": "A * A"
            },
            "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &["steps[0] -> parameterSpace -> combination:\n\tparameter 'A' appears more than once"],
    );
}

// ══════════════════════════════════════════════════════════════
// Limit errors
// ══════════════════════════════════════════════════════════════

#[test]
fn job_name_too_long() {
    let long_name = "A".repeat(129);
    let s = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "{long_name}",
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "cmd"}}}}}}}}]
    }}"#
    );
    check_err(&s, &["name:\n\texceeds 128 characters."]);
}

// ══════════════════════════════════════════════════════════════
// Environment template errors
// ══════════════════════════════════════════════════════════════

#[test]
fn env_name_too_long() {
    let long_name = "A".repeat(65);
    let s = format!(
        r#"{{
        "specificationVersion": "environment-2023-09",
        "environment": {{
            "name": "{long_name}",
            "variables": {{"X": "1"}}
        }}
    }}"#
    );
    check_env_err(
        &s,
        &[
            "1 validation error for EnvironmentTemplate\n",
            "environment -> name:\n\texceeds 64 characters.",
        ],
    );
}

/// Decode the Environment Template `yaml` with FEATURE_BUNDLE_1 supported,
/// which must fail with exactly `expected`.
fn assert_env_message(yaml: &str, expected: &str) {
    let err = decode_environment_template(
        yaml_val(yaml),
        Some(&["FEATURE_BUNDLE_1"]),
        &CallerLimits::default(),
    )
    .expect_err("Expected validation error");
    assert_eq!(err.to_string(), expected);
}

/// An over-long Environment name is reported once, for a Job Environment,
/// a Step Environment and the Environment of an Environment Template.
#[test]
fn env_name_too_long_is_reported_once() {
    let long_name = "E".repeat(65);
    assert_message(
        &[],
        &format!(
            r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "J",
        "jobEnvironments": [{{"name": "{long_name}", "variables": {{"X": "1"}}}}],
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "c"}}}}}}}}]
    }}"#
        ),
        "Model validation error: 1 validation error for JobTemplate\n\
         jobEnvironments[0] -> name:\n\texceeds 64 characters.",
    );
    assert_message(
        &[],
        &format!(
            r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "J",
        "steps": [{{"name": "S",
            "stepEnvironments": [{{"name": "{long_name}", "variables": {{"X": "1"}}}}],
            "script": {{"actions": {{"onRun": {{"command": "c"}}}}}}}}]
    }}"#
        ),
        "Model validation error: 1 validation error for JobTemplate\n\
         steps[0] -> stepEnvironments[0] -> name:\n\texceeds 64 characters.",
    );
    assert_env_message(
        &format!(
            r#"{{
        "specificationVersion": "environment-2023-09",
        "environment": {{"name": "{long_name}", "variables": {{"X": "1"}}}}
    }}"#
        ),
        "Model validation error: 1 validation error for EnvironmentTemplate\n\
         environment -> name:\n\texceeds 64 characters.",
    );
}

/// An Environment Template lists its parameter-definition errors before its
/// Environment's errors, as the Python reference does.
#[test]
fn env_template_parameter_errors_precede_environment_errors() {
    let long_name = "E".repeat(65);
    let long_param = "Q".repeat(65);
    assert_env_message(
        &format!(
            r#"{{
        "specificationVersion": "environment-2023-09",
        "parameterDefinitions": [{{"name": "P", "type": "INT"}}, {{"name": "P", "type": "INT"}},
            {{"name": "{long_param}", "type": "INT"}}],
        "environment": {{"name": "{long_name}", "variables": {{"X": "1"}}}}
    }}"#
        ),
        "Model validation error: 3 validation errors for EnvironmentTemplate\n\
         parameterDefinitions[1]:\n\tduplicate parameter name: 'P'\n\
         parameterDefinitions[2]:\n\tname exceeds 64 characters.\n\
         environment -> name:\n\texceeds 64 characters.",
    );
}

/// An Environment's name errors come before its embedded files' errors, as
/// the Python reference lists them, for a Job Environment, a Step
/// Environment and the Environment of an Environment Template.
#[test]
fn env_name_errors_precede_embedded_file_errors() {
    let env = |name: &str| {
        format!(
            r#"{{"name": "{name}", "script": {{
                "actions": {{"onEnter": {{"command": "c"}}}},
                "embeddedFiles": [{{"name": "{file}", "type": "TEXT", "data": "d"}}]
            }}}}"#,
            file = "N".repeat(65)
        )
    };
    for (name, message) in [
        ("E".repeat(65), "exceeds 64 characters."),
        (String::new(), "must not be empty."),
        ("E\\u0001".to_string(), "contains control characters."),
    ] {
        let env = env(&name);
        let file_error = "embeddedFiles[0] -> name:\n\texceeds 64 characters.";
        for (envs, path) in [
            (
                format!(r#""jobEnvironments": [{env}], "steps": [{{"name": "S","#),
                "jobEnvironments[0]",
            ),
            (
                format!(r#""steps": [{{"name": "S", "stepEnvironments": [{env}],"#),
                "steps[0] -> stepEnvironments[0]",
            ),
        ] {
            assert_message(
                &[],
                &format!(
                    r#"{{"specificationVersion": "jobtemplate-2023-09", "name": "J", {envs}
                        "script": {{"actions": {{"onRun": {{"command": "c"}}}}}}}}]}}"#
                ),
                &format!(
                    "Model validation error: 2 validation errors for JobTemplate\n\
                     {path} -> name:\n\t{message}\n\
                     {path} -> script -> {file_error}"
                ),
            );
        }
        assert_env_message(
            &format!(r#"{{"specificationVersion": "environment-2023-09", "environment": {env}}}"#),
            &format!(
                "Model validation error: 2 validation errors for EnvironmentTemplate\n\
                 environment -> name:\n\t{message}\n\
                 environment -> script -> {file_error}"
            ),
        );
    }
}

/// An Environment Template's parameter names get the `<Identifier>` length
/// limit (Template Schemas §7.1, 64 characters, 512 with FEATURE_BUNDLE_1)
/// that a Job Template's get.
#[test]
fn env_template_parameter_name_length() {
    let env_template = |extensions: &str, name: &str| {
        format!(
            r#"{{
        "specificationVersion": "environment-2023-09",
        {extensions}
        "parameterDefinitions": [{{"name": "{name}", "type": "INT"}}],
        "environment": {{"name": "E", "variables": {{"X": "1"}}}}
    }}"#
        )
    };
    let fb1 = r#""extensions": ["FEATURE_BUNDLE_1"],"#;
    assert_env_message(
        &env_template("", &"P".repeat(65)),
        "Model validation error: 1 validation error for EnvironmentTemplate\n\
         parameterDefinitions[0]:\n\tname exceeds 64 characters.",
    );
    for (extensions, len) in [("", 64), (fb1, 512)] {
        decode_environment_template(
            yaml_val(&env_template(extensions, &"P".repeat(len))),
            Some(&["FEATURE_BUNDLE_1"]),
            &CallerLimits::default(),
        )
        .unwrap_or_else(|e| panic!("{len} must be accepted: {e}"));
    }
}

/// FEATURE_BUNDLE_1 raises the Environment name limit to 512 characters,
/// and a longer name is still reported once.
#[test]
fn env_name_too_long_with_feature_bundle_1_is_reported_once() {
    let long_name = "E".repeat(513);
    assert_message(
        &[],
        &format!(
            r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["FEATURE_BUNDLE_1"],
        "name": "J",
        "steps": [{{"name": "S",
            "stepEnvironments": [{{"name": "{long_name}", "variables": {{"X": "1"}}}}],
            "script": {{"actions": {{"onRun": {{"command": "c"}}}}}}}}]
    }}"#
        ),
        "Model validation error: 1 validation error for JobTemplate\n\
         steps[0] -> stepEnvironments[0] -> name:\n\texceeds 512 characters.",
    );
    assert_env_message(
        &format!(
            r#"{{
        "specificationVersion": "environment-2023-09",
        "extensions": ["FEATURE_BUNDLE_1"],
        "environment": {{"name": "{long_name}", "variables": {{"X": "1"}}}}
    }}"#
        ),
        "Model validation error: 1 validation error for EnvironmentTemplate\n\
         environment -> name:\n\texceeds 512 characters.",
    );
}

/// An Environment Template's embedded files get the `<Identifier>` and
/// `<Filename>` length limits (Template Schemas §6.1, §6.1.1) that a Job
/// Environment's embedded files get.
#[test]
fn env_template_embedded_file_lengths() {
    let env_template = |extensions: &str, name: &str, filename: &str| {
        format!(
            r#"{{
        "specificationVersion": "environment-2023-09",
        {extensions}
        "environment": {{"name": "E", "script": {{
            "actions": {{"onEnter": {{"command": "c"}}}},
            "embeddedFiles": [{{"name": "{name}", "type": "TEXT", "filename": "{filename}", "data": "d"}}]
        }}}}
    }}"#
        )
    };
    assert_env_message(
        &env_template("", &"N".repeat(65), &"f".repeat(65)),
        "Model validation error: 2 validation errors for EnvironmentTemplate\n\
         environment -> script -> embeddedFiles[0] -> name:\n\texceeds 64 characters.\n\
         environment -> script -> embeddedFiles[0] -> filename:\n\texceeds 64 characters.",
    );
    let fb1 = r#""extensions": ["FEATURE_BUNDLE_1"],"#;
    assert_env_message(
        &env_template(fb1, &"N".repeat(513), &"f".repeat(257)),
        "Model validation error: 2 validation errors for EnvironmentTemplate\n\
         environment -> script -> embeddedFiles[0] -> name:\n\texceeds 512 characters.\n\
         environment -> script -> embeddedFiles[0] -> filename:\n\texceeds 256 characters.",
    );
    for (extensions, name_len, filename_len) in [("", 64, 64), (fb1, 512, 256)] {
        let yaml = env_template(extensions, &"N".repeat(name_len), &"f".repeat(filename_len));
        decode_environment_template(
            yaml_val(&yaml),
            Some(&["FEATURE_BUNDLE_1"]),
            &CallerLimits::default(),
        )
        .unwrap_or_else(|e| panic!("{name_len}/{filename_len} must be accepted: {e}"));
    }
}

// ══════════════════════════════════════════════════════════════
// EXPR extension errors
// ══════════════════════════════════════════════════════════════

#[test]
fn let_without_expr() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{"name": "S",
            "let": ["x = 1"],
            "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &["steps[0] -> let:\n\t'let' requires the EXPR extension."],
    );
}

#[test]
fn job_and_step_names_need_expr() {
    // An Environment action's `timeout` (FEATURE_BUNDLE_1) is in the job
    // scope, which has `Job.Name` only with EXPR.
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [FEATURE_BUNDLE_1]
name: Test
jobEnvironments:
- name: E
  script: {actions: {onEnter: {command: foo, timeout: "{{Job.Name}}"}}}
steps:
- name: S
  script: {actions: {onRun: {command: foo}}}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         jobEnvironments[0] -> script -> actions -> onEnter -> timeout:\n\tFailed to parse \
         interpolation expression at [0, 12]. Undefined variable: 'Job.Name'.\n  Job.Name\n  \
         ~~~~^~~~",
    );
    // A Step's template scope has `Step.Name` only with EXPR.
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
name: Test
steps:
- name: S
  parameterSpace: {taskParameterDefinitions: [{name: F, type: STRING, range: ["{{Step.Name}}"]}]}
  script: {actions: {onRun: {command: foo}}}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         steps[0] -> parameterSpace -> taskParameterDefinitions[0] -> range[0]:\n\tFailed to \
         parse interpolation expression at [0, 13]. Undefined variable: 'Step.Name'.\n  \
         Step.Name\n  ~~~~~^~~~",
    );
}

#[test]
fn complex_expr_in_environment_embedded_file_without_expr() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
name: Test
parameterDefinitions: [{name: X, type: INT}]
jobEnvironments:
- name: E
  script:
    embeddedFiles: [{name: f, type: TEXT, data: "{{ Param.X + 1 }}"}]
    actions: {onEnter: {command: foo}}
steps:
- name: S
  script: {actions: {onRun: {command: foo}}}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         jobEnvironments[0] -> script -> embeddedFiles[0] -> data:\n\t\
         complex expressions require the EXPR extension.",
    );
}

#[test]
fn a_chunked_task_parameter_is_a_range_expr() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR, TASK_CHUNKING]
name: Test
steps:
- name: S
  parameterSpace: {taskParameterDefinitions: [{name: F, type: "CHUNK[INT]", range: "1-4", chunks: {defaultTaskCount: 2, rangeConstraint: CONTIGUOUS}}]}
  script: {actions: {onRun: {command: "{{ Task.Param.F + 1 }}"}}}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         steps[0] -> script -> actions -> onRun -> command:\n\tFailed to parse interpolation \
         expression at [0, 22]. Cannot use '+' operator with range_expr and int\n  \
         Task.Param.F + 1\n  ~~~~~~~~~~~~~^~~",
    );
}

/// A list comprehension variable must not shadow a `let` binding of its
/// own script or, in a step script, of its Step.
#[test]
fn a_comprehension_variable_shadowing_a_let_binding() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: Test
steps:
- name: S
  let: ["x = 1"]
  script: {actions: {onRun: {command: "{{ [x for x in [1, 2]] }}"}}}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         steps[0] -> script -> actions -> onRun -> command:\n\t\
         List comprehension variable 'x' shadows a let binding",
    );
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: Test
steps:
- name: S
  stepEnvironments:
  - name: E
    script:
      let: ["x = 1"]
      actions: {onEnter: {command: "{{ [x for x in [1, 2]] }}"}}
  script: {actions: {onRun: {command: foo}}}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         JobTemplate: List comprehension variable 'x' shadows a let binding",
    );
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: Test
jobEnvironments:
- name: J
  script:
    let: ["x = 1"]
    actions: {onEnter: {command: "{{ [x for x in [1, 2]] }}"}}
steps:
- name: S
  script: {actions: {onRun: {command: foo}}}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         JobTemplate: List comprehension variable 'x' shadows a let binding",
    );
}

/// The comprehension-variable rules are `EXPR`'s: a template without it
/// gets only the errors that `let` and the expression require `EXPR`, none
/// for the comprehension variable shadowing the binding.
#[test]
fn comprehension_shadowing_without_expr_is_not_checked() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
name: Test
jobEnvironments:
- name: J
  script:
    let: ["x = 1"]
    actions: {onEnter: {command: echo, args: ["{{ [x for x in [1]] }}"]}}
steps:
- name: S
  script: {actions: {onRun: {command: foo}}}
"#,
        "Model validation error: 2 validation errors for JobTemplate\n\
         jobEnvironments[0] -> script -> let:\n\t'let' requires the EXPR extension.\n\
         jobEnvironments[0] -> script -> actions -> onEnter -> args[0]:\n\t\
         complex expressions require the EXPR extension.",
    );
}

#[test]
fn complex_expr_without_expr() {
    check_err(r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "X", "type": "INT", "default": 1}],
        "steps": [{"name": "S",
            "script": {"actions": {"onRun": {"command": "echo", "args": ["{{Param.X + 1}}"]}}}}]
    }"#, &[
        "steps[0] -> script -> actions -> onRun -> args[0]:\n\tcomplex expressions require the EXPR extension.",
    ]);
}

// ══════════════════════════════════════════════════════════════
// Multiple errors in one template
// ══════════════════════════════════════════════════════════════

#[test]
fn multiple_errors() {
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "",
        "steps": []
    }"#,
        &[
            "2 validation errors for JobTemplate\n",
            "name:\n\tmust not be empty.",
            "JobTemplate: must have at least one step.",
        ],
    );
}

// ══════════════════════════════════════════════════════════════
// Extension list errors (Gold standard: full count + path + message)
//
// These tests pin the exact error output produced by the
// extensions-list validation pass in `parse.rs`. Matches the Python
// Pydantic wording for duplicates and unsupported names.
// ══════════════════════════════════════════════════════════════

#[test]
fn extensions_empty_list() {
    // An explicit empty `extensions: []` is rejected with a
    // single error at the `extensions` path.
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": [],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &[
            "1 validation error for JobTemplate\n",
            "extensions:\n\tif provided, must be a non-empty list.",
        ],
    );
}

#[test]
fn extensions_single_unsupported() {
    // One unsupported extension produces one error with an
    // aggregated (single-value) "Unsupported extension names" message.
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": ["NOT_A_REAL_EXTENSION"],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &[
            "1 validation error for JobTemplate\n",
            "extensions:\n\tUnsupported extension names: NOT_A_REAL_EXTENSION",
        ],
    );
}

#[test]
fn extensions_multiple_unsupported_sorted() {
    // Multiple unsupported extensions are reported in a single
    // message with names sorted alphabetically for stable output.
    // The input order here is deliberately reversed to verify
    // sort behavior.
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": ["ZZZ_LAST", "AAA_FIRST", "MMM_MIDDLE"],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &[
            "1 validation error for JobTemplate\n",
            "extensions:\n\tUnsupported extension names: AAA_FIRST, MMM_MIDDLE, ZZZ_LAST",
        ],
    );
}

#[test]
fn extensions_known_but_not_enabled_by_caller() {
    // A *recognized* ModelExtension (EXPR) still counts as
    // unsupported when the caller's allowlist excludes it — the
    // helper collapses both cases into one message, matching the
    // Python implementation. This test uses a restricted allowlist
    // (only FEATURE_BUNDLE_1) so that EXPR, though a known variant,
    // is not permitted here.
    let v = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": ["EXPR"],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
    );
    let err = decode_job_template(v, Some(&["FEATURE_BUNDLE_1"]), &CallerLimits::default())
        .expect_err("Expected validation error");
    let msg = err.to_string();
    for line in &[
        "1 validation error for JobTemplate\n",
        "extensions:\n\tUnsupported extension names: EXPR",
    ] {
        assert!(
            msg.contains(line),
            "Missing in error output: {line:?}\nGot:\n{msg}"
        );
    }
}

#[test]
fn extensions_single_duplicate() {
    // A single duplicate name is reported via a dedicated
    // "Duplicate values for extension name" message. The duplicate
    // name (EXPR) is also listed in the (empty here) "Unsupported"
    // pass set because EXPR *is* in the caller allowlist — so only
    // one error is produced.
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": ["EXPR", "EXPR"],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &[
            "1 validation error for JobTemplate\n",
            "extensions:\n\tDuplicate values for extension name are not allowed. Duplicate values: EXPR",
        ],
    );
}

#[test]
fn extensions_multiple_duplicates_sorted() {
    // Multiple duplicate names are listed comma-separated, sorted
    // alphabetically. Each duplicate is named at most once in the
    // output regardless of how many times it recurs in the input.
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": ["TASK_CHUNKING", "EXPR", "TASK_CHUNKING", "EXPR", "FEATURE_BUNDLE_1"],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &[
            "1 validation error for JobTemplate\n",
            "extensions:\n\tDuplicate values for extension name are not allowed. Duplicate values: EXPR,TASK_CHUNKING",
        ],
    );
}

#[test]
fn extensions_duplicate_and_unsupported_collected_together() {
    // Duplicates and unsupported names are independent passes —
    // when both apply, the caller sees both errors together. This
    // is the collect-all behavior: fail-fast would have reported
    // only the first. Order here is duplicate-pass before
    // unsupported-pass (they're added in that order).
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": ["EXPR", "EXPR", "NOT_A_REAL_EXTENSION"],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "cmd"}}}}]
    }"#,
        &[
            "2 validation errors for JobTemplate\n",
            "extensions:\n\tDuplicate values for extension name are not allowed. Duplicate values: EXPR",
            "extensions:\n\tUnsupported extension names: NOT_A_REAL_EXTENSION",
        ],
    );
}

#[test]
fn extensions_errors_use_environment_template_model_name() {
    // Extension-list errors on an environment template use
    // `EnvironmentTemplate` as the model name in the count header.
    check_env_err(
        r#"{
        "specificationVersion": "environment-2023-09",
        "extensions": ["NOT_REAL", "NOT_REAL", "OTHER_BOGUS"],
        "environment": {"name": "E", "script": {"actions": {"onEnter": {"command": "cmd"}}}}
    }"#,
        &[
            "2 validation errors for EnvironmentTemplate\n",
            "extensions:\n\tDuplicate values for extension name are not allowed. Duplicate values: NOT_REAL",
            "extensions:\n\tUnsupported extension names: NOT_REAL, OTHER_BOGUS",
        ],
    );
}

// === EXPR: list membership type-checks the item against the element type ===

#[test]
fn membership_item_type_mismatch_is_refused_at_validation() {
    // openjd-specifications expr2.1.3--membership-element-type-mismatch:
    // `__contains__(list: list[T], item: T)` admits no signature for a
    // string item against list[int], so the template is refused at
    // validation instead of the expression evaluating to false.
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{"name": "S", "script": {"actions": {"onRun": {
            "command": "python", "args": ["-c", "print(r'{{ \"a\" in [1, 2] }}')"]}}}}]
    }"#,
        &[
            "steps[0] -> script -> actions -> onRun -> args[1]:",
            "Cannot use 'in' operator: item of type string is not compatible with the element type int of list[int]",
        ],
    );
}

#[test]
fn membership_unresolved_parameter_of_wrong_type_is_refused_at_validation() {
    // The static check reaches parameter references: a STRING parameter
    // tested against a list[int] can never match, so it fails at check
    // rather than on the worker.
    check_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "S", "type": "STRING", "default": "a"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {
            "command": "echo", "args": ["{{ Param.S in [1, 2] }}"]}}}}]
    }"#,
        &[
            "steps[0] -> script -> actions -> onRun -> args[0]:",
            "Cannot use 'in' operator: item of type string is not compatible with the element type int of list[int]",
        ],
    );
}

/// `RawParam.*` of a PATH is the unmapped string, and of a LIST[PATH] a
/// list of strings, so a path property is not available on either.
#[test]
fn raw_param_of_a_path_or_list_of_paths_is_a_string() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: "{{ RawParam.P.name }}"
parameterDefinitions:
- {name: P, type: PATH, default: a/b}
- {name: L, type: "LIST[PATH]", default: [a/b]}
steps:
- name: S
  script: {actions: {onRun: {command: "{{ RawParam.L[0].name }}", args: ["{{ RawParam.P.upper() }}", "{{ RawParam.L[0].upper() }}"]}}}
"#,
        "Model validation error: 2 validation errors for JobTemplate\n\
         name:\n\tFailed to parse interpolation expression at [0, 21]. 'name' property is not \
         available for string. Available for: path\n  RawParam.P.name\n  ~~~~~~~~~~~^~~~\n\
         steps[0] -> script -> actions -> onRun -> command:\n\tFailed to parse interpolation \
         expression at [0, 24]. 'name' property is not available for string. Available for: \
         path\n  RawParam.L[0].name\n  ~~~~~~~~~~~~~~^~~~",
    );
}

/// A Step Environment reads the Step's `let` values from the Step's
/// template scope, so a script `let` that shadows a Step `let` is reported
/// and does not change the type the Step Environment sees.
#[test]
fn a_script_let_does_not_reach_the_step_environments() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: T
steps:
- name: S
  let: ["x = 1"]
  script: {let: ["x = 'a'"], actions: {onRun: {command: "{{ x }}"}}}
  stepEnvironments:
  - {name: E, variables: {V: "{{ x + 1 }}"}}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         steps[0] -> script -> let[0]:\n\t'x' shadows enclosing scope.",
    );
}

/// Without EXPR, a Step's `let` bindings bind nothing, so a Step `let`
/// named like a task-scope symbol does not bring that symbol into a Step
/// Environment.
#[test]
fn without_expr_a_step_let_adds_nothing_to_a_step_environment() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
name: T
steps:
- name: S
  let: ["Task.Param.T = 1"]
  parameterSpace: {taskParameterDefinitions: [{name: T, type: INT, range: "1-2"}]}
  script: {actions: {onRun: {command: "{{ Task.Param.T }}"}}}
  stepEnvironments:
  - {name: E, variables: {V: "{{ Task.Param.T }}"}}
"#,
        "Model validation error: 2 validation errors for JobTemplate\n\
         steps[0] -> let:\n\t'let' requires the EXPR extension.\n\
         steps[0] -> stepEnvironments[0] -> variables -> V:\n\tFailed to parse interpolation \
         expression at [0, 18]. Undefined variable: 'Task.Param.T'.\n  Task.Param.T\n  \
         ~~~~~~~~~~~^",
    );
}

/// A literal amount or attribute name that repeats an earlier literal one is
/// reported once, by structure, though it also repeats a static one.
#[test]
fn a_duplicate_capability_name_is_reported_once() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: T
steps:
- name: S
  hostRequirements:
    amounts:
    - {name: "{{ 'amount.custom.a' }}", min: 1}
    - {name: amount.custom.a, min: 1}
    - {name: amount.custom.a, min: 1}
    attributes:
    - {name: "{{ 'attr.custom.a' }}", anyOf: [x]}
    - {name: attr.custom.a, anyOf: [x]}
    - {name: attr.custom.a, anyOf: [x]}
  script: {actions: {onRun: {command: x}}}
"#,
        "Model validation error: 4 validation errors for JobTemplate\n\
         steps[0] -> hostRequirements -> amounts[2]:\n\tduplicate amount name 'amount.custom.a'.\n\
         steps[0] -> hostRequirements -> attributes[2]:\n\tduplicate attribute name \
         'attr.custom.a'.\n\
         steps[0] -> hostRequirements -> amounts[1]:\n\tduplicate amount name 'amount.custom.a'.\n\
         steps[0] -> hostRequirements -> attributes[1]:\n\tduplicate attribute name \
         'attr.custom.a'.",
    );
}

/// Without EXPR, a Step Environment's `variables`, action `args` and
/// embedded-file `data` may use only bare references.
#[test]
fn without_expr_a_step_environment_rejects_complex_expressions() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
name: T
parameterDefinitions: [{name: S, type: STRING, default: a}]
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
  stepEnvironments:
  - name: E
    variables: {V: "{{ Param.S + 'x' }}"}
    script:
      actions: {onEnter: {command: x, args: ["{{ Param.S + 'x' }}"]}}
      embeddedFiles: [{name: f, type: TEXT, data: "{{ Param.S + 'x' }}"}]
"#,
        "Model validation error: 3 validation errors for JobTemplate\n\
         steps[0] -> stepEnvironments[0] -> variables -> V:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[0] -> stepEnvironments[0] -> script -> actions -> onEnter -> args[0]:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[0] -> stepEnvironments[0] -> script -> embeddedFiles[0] -> data:\n\t\
         complex expressions require the EXPR extension.",
    );
}

/// Without EXPR, a STRING, PATH or FLOAT `range` is a list (Template
/// Schemas §3.4.1). The whole-field format string form is an EXPR form
/// (Expression Language §1.3.12), whatever it holds.
#[test]
fn without_expr_a_whole_field_string_path_or_float_range_is_rejected() {
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "J",
        "parameterDefinitions": [{"name": "P", "type": "STRING", "default": "s"}],
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "N", "type": "TYPE", "range": "RANGE"}]},
            "script": {"actions": {"onRun": {"command": "echo"}}}}]
    }"#;
    for ty in ["STRING", "PATH", "FLOAT"] {
        for range in [
            "{{ [Param.P + '_a', Param.P + '_b'] }}",
            "{{ Param.P }}",
            "a",
        ] {
            assert_message(
                &[],
                &template.replace("TYPE", ty).replace("RANGE", range),
                "Model validation error: 1 validation error for JobTemplate\n\
                 steps[0] -> parameterSpace -> taskParameterDefinitions[0] -> range:\n\t\
                 A range expression (format string) requires the EXPR extension.",
            );
        }
    }
}

/// Without EXPR, every format string may use only bare references
/// (Template Schemas §7.3): a whole-field interpolation, one inside a
/// longer string, and a list element alike, in the template-scope fields
/// as well as the host-resolved ones.
#[test]
fn without_expr_every_format_string_rejects_complex_expressions() {
    for name in [
        "J{{ Param.P + 'x' }}",
        "{{ Param.P.upper() }}",
        "J{{ Param.P[0] }}",
        "J{{ (Param.P) }}",
        "J{{ 1 }}",
        "J{{ 'x' }}",
    ] {
        let template = r#"
specificationVersion: jobtemplate-2023-09
name: "NAME"
parameterDefinitions: [{name: P, type: STRING, default: s}]
steps:
- {name: S, script: {actions: {onRun: {command: x}}}}
"#
        .replace("NAME", name);
        assert_message(
            &[],
            &template,
            "Model validation error: 1 validation error for JobTemplate\n\
             name:\n\tcomplex expressions require the EXPR extension.",
        );
    }
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [TASK_CHUNKING]
name: J
parameterDefinitions:
- {name: P, type: STRING, default: s}
- {name: I, type: INT, default: 2}
- {name: F, type: FLOAT, default: 1.5}
steps:
- name: S
  parameterSpace:
    taskParameterDefinitions:
    - {name: A, type: INT, range: ["{{ Param.I + 1 }}"]}
    - {name: B, type: INT, range: "1-{{ Param.I + 1 }}"}
    - {name: C, type: FLOAT, range: [1.0, "{{ Param.F * 2 }}"]}
    - {name: D, type: STRING, range: ["{{ Param.P + 'x' }}"]}
    - {name: E, type: PATH, range: ["a{{ Param.P + 'x' }}"]}
  script:
    actions: {onRun: {command: x}}
    embeddedFiles: [{name: f, type: TEXT, data: "{{ Param.P + 'x' }}"}]
- name: T
  parameterSpace:
    taskParameterDefinitions:
    - name: G
      type: "CHUNK[INT]"
      range: ["{{ Param.I + 1 }}"]
      chunks: {defaultTaskCount: "{{ Param.I + 1 }}", rangeConstraint: CONTIGUOUS}
  script: {actions: {onRun: {command: x}}}
"#,
        "Model validation error: 8 validation errors for JobTemplate\n\
         steps[0] -> parameterSpace -> taskParameterDefinitions[0] -> range[0]:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[0] -> parameterSpace -> taskParameterDefinitions[1] -> range:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[0] -> parameterSpace -> taskParameterDefinitions[2] -> range[1]:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[0] -> parameterSpace -> taskParameterDefinitions[3] -> range[0]:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[0] -> parameterSpace -> taskParameterDefinitions[4] -> range[0]:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[0] -> script -> embeddedFiles[0] -> data:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[1] -> parameterSpace -> taskParameterDefinitions[0] -> range[0]:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[1] -> parameterSpace -> taskParameterDefinitions[0] -> chunks -> defaultTaskCount:\n\t\
         complex expressions require the EXPR extension.",
    );
    // The FEATURE_BUNDLE_1 format string fields: host requirement amounts
    // and attribute values, action timing, a Job Environment's action
    // timing, and a SimpleAction's `script`.
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [FEATURE_BUNDLE_1]
name: J
parameterDefinitions:
- {name: P, type: STRING, default: s}
- {name: I, type: INT, default: 2}
jobEnvironments:
- name: E
  script:
    actions: {onEnter: {command: x, timeout: "{{ Param.I + 1 }}"}}
steps:
- name: S
  hostRequirements:
    amounts: [{name: amount.worker.vcpu, min: "{{ Param.I + 1 }}"}]
    attributes: [{name: attr.worker.os.family, anyOf: ["{{ Param.P + 'x' }}"]}]
  script:
    actions:
      onRun:
        command: x
        timeout: "{{ Param.I + 1 }}"
        cancelation: {mode: NOTIFY_THEN_TERMINATE, notifyPeriodInSeconds: "{{ Param.I + 1 }}"}
- name: T
  bash: {script: "echo {{ Param.P + 'x' }}"}
"#,
        "Model validation error: 6 validation errors for JobTemplate\n\
         steps[0] -> hostRequirements -> amounts[0] -> min:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[0] -> hostRequirements -> attributes[0] -> anyOf[0]:\n\t\
         complex expressions require the EXPR extension.\n\
         jobEnvironments[0] -> script -> actions -> onEnter -> timeout:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[0] -> script -> actions -> onRun -> timeout:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[0] -> script -> actions -> onRun -> cancelation:\n\t\
         complex expressions require the EXPR extension.\n\
         steps[1] -> bash -> script:\n\t\
         complex expressions require the EXPR extension.",
    );
}

/// Without EXPR, a complex interpolation is still evaluated against its
/// scope, so an undefined name in it is reported too.
#[test]
fn without_expr_a_complex_expression_is_still_checked_for_undefined_names() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
name: "J{{ Param.Q + 1 }}"
parameterDefinitions: [{name: P, type: INT, default: 1}]
steps:
- {name: S, script: {actions: {onRun: {command: x}}}}
"#,
        "Model validation error: 2 validation errors for JobTemplate\n\
         name:\n\tcomplex expressions require the EXPR extension.\n\
         name:\n\tFailed to parse interpolation expression at [1, 18]. \
         Undefined variable: 'Param.Q'. Did you mean: Param.P\n  \
         Param.Q + 1\n  ~~~~~~^",
    );
}

/// The fields `without_expr_every_format_string_rejects_complex_expressions`
/// checks accept bare references without EXPR.
#[test]
fn without_expr_every_format_string_accepts_bare_references() {
    let yaml = r#"
specificationVersion: jobtemplate-2023-09
extensions: [FEATURE_BUNDLE_1, TASK_CHUNKING]
name: "J{{ Param.P }}"
parameterDefinitions:
- {name: P, type: STRING, default: s}
- {name: I, type: INT, default: 2}
- {name: F, type: FLOAT, default: 1.5}
jobEnvironments:
- name: E
  script:
    actions: {onEnter: {command: x, timeout: "{{ Param.I }}"}}
steps:
- name: S
  hostRequirements:
    amounts: [{name: amount.worker.vcpu, min: "{{ Param.I }}"}]
    attributes: [{name: attr.worker.os.family, anyOf: ["{{ Param.P }}"]}]
  parameterSpace:
    taskParameterDefinitions:
    - {name: A, type: INT, range: ["{{ Param.I }}"]}
    - {name: B, type: INT, range: "1-{{ Param.I }}"}
    - {name: C, type: FLOAT, range: ["{{ Param.F }}"]}
    - {name: D, type: STRING, range: ["{{ Param.P }}x"]}
    - {name: E, type: PATH, range: ["a{{ Param.P }}"]}
  script:
    actions:
      onRun:
        command: x
        timeout: "{{ Param.I }}"
        cancelation: {mode: NOTIFY_THEN_TERMINATE, notifyPeriodInSeconds: "{{ Param.I }}"}
    embeddedFiles: [{name: f, type: TEXT, data: "{{ Param.P }}"}]
- name: T
  parameterSpace:
    taskParameterDefinitions:
    - name: G
      type: "CHUNK[INT]"
      range: ["{{ Param.I }}"]
      chunks: {defaultTaskCount: "{{ Param.I }}", rangeConstraint: CONTIGUOUS}
  bash: {script: "echo {{ Param.P }}"}
"#;
    decode_job_template(
        yaml_val(yaml),
        Some(&["FEATURE_BUNDLE_1", "TASK_CHUNKING"]),
        &CallerLimits::default(),
    )
    .expect("bare references need no extension");
}

/// A duplicated Job Parameter name is set by each definition in turn, and
/// the template scope has no PATH `Param.*`, so there an INT definition
/// followed by a PATH one types `Param.X` as an int.
#[test]
fn a_duplicated_parameter_name_keeps_its_non_path_type_in_the_template_scope() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: "{{ Param.X + 1 }}"
parameterDefinitions:
- {name: X, type: INT}
- {name: X, type: PATH}
steps:
- {name: S, script: {actions: {onRun: {command: x}}}}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         parameterDefinitions[1]:\n\tduplicate parameter name: 'X'",
    );
}

/// The comprehension-variable rules apply only with EXPR, which a
/// comprehension needs.
#[test]
fn without_expr_no_comprehension_variable_rule_is_reported() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
name: T
steps:
- name: S
  let: ["x = 1"]
  script: {actions: {onRun: {command: "{{ [x for x in [1]] }}"}}}
"#,
        "Model validation error: 2 validation errors for JobTemplate\n\
         steps[0] -> let:\n\t'let' requires the EXPR extension.\n\
         steps[0] -> script -> actions -> onRun -> command:\n\t\
         complex expressions require the EXPR extension.",
    );
}

/// Each SimpleAction field gets its own copy of the task scope, so its
/// `let` bindings do not reach the Step Environments.
#[test]
fn a_simple_action_let_does_not_reach_the_step_environments() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR, FEATURE_BUNDLE_1]
name: T
steps:
- name: S
  let: ["x = 1"]
  bash: {script: "echo {{ x }}", let: ["x = 'a'"]}
  stepEnvironments:
  - {name: E, variables: {V: "{{ x + 1 }}"}}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         steps[0] -> bash -> let[0]:\n\t'x' shadows enclosing scope.",
    );
}

/// A Step's task scope takes only the `let` bindings pass 8 evaluates, so a
/// binding with no expression named like a Job Parameter does not replace
/// the task scope's own value: with a duplicated name, the template scope's
/// INT `Param.Q` does not hide the task scope's PATH one.
#[test]
fn a_let_binding_with_no_expression_does_not_replace_a_task_scope_symbol() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: T
parameterDefinitions:
- {name: Q, type: INT}
- {name: Q, type: PATH}
steps:
- name: S
  let: ["Param.Q ="]
  script: {actions: {onRun: {command: "{{ Param.Q + 1 }}"}}}
"#,
        "Model validation error: 3 validation errors for JobTemplate\n\
         parameterDefinitions[1]:\n\tduplicate parameter name: 'Q'\n\
         steps[0] -> let[0]:\n\tbinding 'Param.Q' has no expression after '='.\n\
         steps[0] -> script -> actions -> onRun -> command:\n\tFailed to parse interpolation \
         expression at [0, 17]. Cannot use '+' operator with path and int\n  Param.Q + 1\n  \
         ~~~~~~~~^~~",
    );
}

/// Pass 8 reports a fully static amount or attribute name that repeats an
/// earlier literal one; structure, which compares only literal names, does
/// not see it.
#[test]
fn a_static_capability_name_that_repeats_a_literal_one_is_reported() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: T
steps:
- name: S
  hostRequirements:
    amounts:
    - {name: amount.custom.a, min: 1}
    - {name: "{{ 'amount.custom.a' }}", min: 1}
    attributes:
    - {name: attr.custom.a, anyOf: [x]}
    - {name: "{{ 'attr.custom.a' }}", anyOf: [x]}
  script: {actions: {onRun: {command: x}}}
"#,
        "Model validation error: 2 validation errors for JobTemplate\n\
         steps[0] -> hostRequirements -> amounts[1]:\n\tduplicate amount name 'amount.custom.a'.\n\
         steps[0] -> hostRequirements -> attributes[1]:\n\tduplicate attribute name \
         'attr.custom.a'.",
    );
}

/// A Step `let` binding with no expression has no value, so it brings
/// nothing into a Step Environment, even when it is named like a task-scope
/// symbol.
#[test]
fn a_let_binding_with_no_expression_brings_nothing_into_a_step_environment() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: T
steps:
- name: S
  let: ["Task.Param.T ="]
  parameterSpace: {taskParameterDefinitions: [{name: T, type: INT, range: "1-2"}]}
  script: {actions: {onRun: {command: x}}}
  stepEnvironments:
  - {name: E, variables: {V: "{{ Task.Param.T }}"}}
"#,
        "Model validation error: 2 validation errors for JobTemplate\n\
         steps[0] -> let[0]:\n\tbinding 'Task.Param.T' has no expression after '='.\n\
         steps[0] -> stepEnvironments[0] -> variables -> V:\n\tFailed to parse interpolation \
         expression at [0, 18]. Undefined variable: 'Task.Param.T'.\n  Task.Param.T\n  \
         ~~~~~~~~~~~^",
    );
}

/// A list comprehension over a value whose type cannot be iterated fails
/// every run, whether the value is a Task parameter, a Job parameter, a
/// `let` binding, or an Environment Template parameter (2026-02 Expression
/// Language §1.3.7), so template validation reports the run's error.
#[test]
fn a_comprehension_over_a_value_that_cannot_be_iterated_is_rejected() {
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: Test
steps:
- name: S
  parameterSpace: {taskParameterDefinitions: [{name: I, type: INT, range: "1-3"}]}
  script: {actions: {onRun: {command: echo, args: ["{{ [x for x in Task.Param.I] }}"]}}}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         steps[0] -> script -> actions -> onRun -> args[0]:\n\tFailed to parse interpolation \
         expression at [0, 31]. Cannot iterate over int\n  \
         [x for x in Task.Param.I]\n  ^~~~~~~~~~~~~~~~~~~~~~~~~",
    );
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR, FEATURE_BUNDLE_1]
name: Test
parameterDefinitions: [{name: S, type: STRING, default: ab}]
steps:
- name: S
  let: ["n = Param.S"]
  bash: {script: "echo {{ [x for x in n] }}"}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         steps[0] -> bash -> script:\n\tFailed to parse interpolation \
         expression at [5, 25]. Cannot iterate over string\n  \
         [x for x in n]\n  ^~~~~~~~~~~~~~",
    );
    check_env_err(
        r#"
specificationVersion: environment-2023-09
extensions: [EXPR]
parameterDefinitions: [{name: F, type: FLOAT, default: 1.5}]
environment:
  name: E
  variables: {V: "{{ [x for x in Param.F] }}"}
"#,
        &[
            "1 validation error for EnvironmentTemplate\n",
            "Cannot iterate over float\n  [x for x in Param.F]\n  ^~~~~~~~~~~~~~~~~~~~",
        ],
    );
    // `null` cannot be iterated either: an iterable that is a Task
    // parameter or `null` fails every run.
    assert_message(
        &[],
        r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR]
name: Test
parameterDefinitions: [{name: C, type: BOOL, default: false}]
steps:
- name: S
  parameterSpace: {taskParameterDefinitions: [{name: I, type: INT, range: "1-3"}]}
  script: {actions: {onRun: {command: echo, args: ["{{ [x for x in (Task.Param.I if Param.C else None)] }}"]}}}
"#,
        "Model validation error: 1 validation error for JobTemplate\n\
         steps[0] -> script -> actions -> onRun -> args[0]:\n\tFailed to parse interpolation \
         expression at [0, 54]. Cannot iterate over int?\n  \
         [x for x in (Task.Param.I if Param.C else None)]\n  \
         ^~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
    );
}

/// A comprehension over a value of a type that cannot be iterated, in a
/// branch a run may skip, is accepted: a run that skips it succeeds.
/// Iterables that can be iterated are accepted too.
#[test]
fn a_comprehension_a_run_may_skip_or_over_an_iterable_is_accepted() {
    let yaml = r#"
specificationVersion: jobtemplate-2023-09
extensions: [EXPR, TASK_CHUNKING]
name: Test
parameterDefinitions:
- {name: C, type: BOOL, default: false}
- {name: L, type: "LIST[INT]", default: [1]}
- {name: R, type: RANGE_EXPR, default: "1-3"}
steps:
- name: S
  parameterSpace:
    taskParameterDefinitions:
    - {name: I, type: INT, range: "1-3"}
    - {name: F, type: "CHUNK[INT]", range: "1-4", chunks: {defaultTaskCount: 2, rangeConstraint: CONTIGUOUS}}
  script:
    actions:
      onRun:
        command: echo
        args:
        - "{{ [x for x in Task.Param.I] if Param.C else [1] }}"
        - "{{ [x for x in Param.L] + [x for x in Param.R] + [x for x in Task.Param.F] }}"
        - "{{ [x for x in (Task.Param.I if Param.C else Param.L)] }}"
        - "{{ [x for x in (Task.Param.I if Param.C else [])] }}"
        - "{{ [x for x in (Param.L if Param.C else None)] }}"
        - "{{ [x for x in (Task.Param.I if Param.C else None)] if Param.C else [] }}"
"#;
    decode_job_template(
        yaml_val(yaml),
        Some(&["EXPR", "TASK_CHUNKING"]),
        &CallerLimits::default(),
    )
    .unwrap();
}
