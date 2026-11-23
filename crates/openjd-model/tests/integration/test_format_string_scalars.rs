// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! A Format String (Template Schemas §7.3) is a string. A field whose schema
//! is a format string, such as `<JobName>` (§1.1.1), `<ArgString>` (§5.2) or
//! `<EnvironmentVariableValueString>` (§4.4.2), refuses a JSON or YAML number
//! or boolean instead of converting it to its text. A field whose schema is
//! a number or a numeric format string, such as an action `timeout` (§5),
//! `notifyPeriodInSeconds` (§5.3.2) or an amount's `min` and `max` (§3.3.1),
//! accepts both.

use openjd_model::job::{Action, CancelationMode, EmbeddedFile, Environment};
use openjd_model::template::parse::{document_string_to_object, DocumentType};
use openjd_model::template::JobTemplate;
use openjd_model::{decode_environment_template, decode_job_template};
use openjd_model::{CallerLimits, FormatString};

const EXTENSIONS: &[&str] = &["EXPR", "FEATURE_BUNDLE_1", "TASK_CHUNKING"];

/// Decode `template`, which must fail with exactly `expected`.
fn assert_job_err(template: serde_json::Value, expected: &str) {
    let err = decode_job_template(template.clone(), Some(EXTENSIONS), &CallerLimits::default())
        .expect_err(&format!("expected a decode error for {template}"));
    assert_eq!(err.to_string(), expected, "for {template}");
}

/// A job template whose one step runs `on_run`, with `extra` merged into
/// the top level.
fn job(on_run: serde_json::Value, extra: serde_json::Value) -> serde_json::Value {
    let mut t = serde_json::json!({
        "specificationVersion": "jobtemplate-2023-09",
        "name": "J",
        "steps": [{"name": "S", "script": {"actions": {"onRun": on_run}}}]
    });
    for (k, v) in extra.as_object().unwrap() {
        t[k] = v.clone();
    }
    t
}

/// A job template whose one step is `step`.
fn job_with_step(step: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "specificationVersion": "jobtemplate-2023-09",
        "name": "J",
        "extensions": ["FEATURE_BUNDLE_1"],
        "steps": [step]
    })
}

fn echo() -> serde_json::Value {
    serde_json::json!({"command": "echo"})
}

/// The decode error for a format-string field at `path` given `got`
/// (serde's description of the value, such as "integer `5`").
fn not_a_string(path: &str, got: &str) -> String {
    format!(
        "Validation error: 'jobtemplate-2023-09' failed checks: {path}: invalid type: {got}, expected a string"
    )
}

/// Each JSON scalar that is not a string, with serde's description of it.
fn non_strings() -> Vec<(serde_json::Value, &'static str)> {
    vec![
        (serde_json::json!(123), "integer `123`"),
        (serde_json::json!(-1), "integer `-1`"),
        (serde_json::json!(1.5), "floating point `1.5`"),
        (serde_json::json!(true), "boolean `true`"),
    ]
}

#[test]
fn job_name_must_be_a_string() {
    for (value, got) in non_strings() {
        assert_job_err(
            job(echo(), serde_json::json!({"name": value})),
            &not_a_string("name", got),
        );
    }
}

#[test]
fn action_command_and_args_must_be_strings() {
    for (value, got) in non_strings() {
        assert_job_err(
            job(serde_json::json!({"command": value}), serde_json::json!({})),
            &not_a_string("steps[0] -> script -> actions -> onRun -> command", got),
        );
        assert_job_err(
            job(
                serde_json::json!({"command": "echo", "args": ["ok", value]}),
                serde_json::json!({}),
            ),
            &not_a_string("steps[0] -> script -> actions -> onRun -> args[1]", got),
        );
    }
}

#[test]
fn environment_action_args_must_be_strings() {
    assert_job_err(
        job(
            echo(),
            serde_json::json!({"jobEnvironments": [{
                "name": "E",
                "script": {"actions": {"onEnter": {"command": "echo", "args": [5]}}}
            }]}),
        ),
        &not_a_string(
            "jobEnvironments[0] -> script -> actions -> onEnter -> args[0]",
            "integer `5`",
        ),
    );
}

#[test]
fn environment_variable_values_must_be_strings() {
    for (value, got) in non_strings() {
        // A job environment.
        assert_job_err(
            job(
                echo(),
                serde_json::json!({"jobEnvironments": [{"name": "E", "variables": {"A": value}}]}),
            ),
            &not_a_string("jobEnvironments[0] -> variables -> A", got),
        );
        // A step environment.
        assert_job_err(
            job_with_step(serde_json::json!({
                "name": "S",
                "stepEnvironments": [{"name": "E", "variables": {"A": value}}],
                "script": {"actions": {"onRun": echo()}}
            })),
            &not_a_string("steps[0] -> stepEnvironments[0] -> variables -> A", got),
        );
        // An environment template.
        let template = serde_json::json!({
            "specificationVersion": "environment-2023-09",
            "environment": {"name": "E", "variables": {"A": value}}
        });
        let err = decode_environment_template(
            template.clone(),
            Some(EXTENSIONS),
            &CallerLimits::default(),
        )
        .expect_err(&format!("expected a decode error for {template}"));
        assert_eq!(
            err.to_string(),
            format!(
                "Validation error: 'environment-2023-09' failed checks: \
                 environment -> variables -> A: invalid type: {got}, expected a string"
            ),
        );
    }
}

#[test]
fn embedded_file_data_must_be_a_string() {
    // In a step script.
    assert_job_err(
        job_with_step(serde_json::json!({
            "name": "S",
            "script": {
                "actions": {"onRun": echo()},
                "embeddedFiles": [{"name": "F", "type": "TEXT", "data": 5}]
            }
        })),
        &not_a_string(
            "steps[0] -> script -> embeddedFiles[0] -> data",
            "integer `5`",
        ),
    );
    // In an environment script.
    assert_job_err(
        job(
            echo(),
            serde_json::json!({"jobEnvironments": [{
                "name": "E",
                "script": {
                    "actions": {"onEnter": echo()},
                    "embeddedFiles": [{"name": "F", "type": "TEXT", "data": true}]
                }
            }]}),
        ),
        &not_a_string(
            "jobEnvironments[0] -> script -> embeddedFiles[0] -> data",
            "boolean `true`",
        ),
    );
}

#[test]
fn simple_action_script_and_args_must_be_strings() {
    assert_job_err(
        job_with_step(serde_json::json!({"name": "S", "bash": {"script": 5}})),
        &not_a_string("steps[0] -> bash -> script", "integer `5`"),
    );
    assert_job_err(
        job_with_step(serde_json::json!({"name": "S", "bash": {"script": "echo", "args": [1.5]}})),
        &not_a_string("steps[0] -> bash -> args[0]", "floating point `1.5`"),
    );
}

#[test]
fn host_requirement_names_and_values_must_be_strings() {
    let with_requirements = |requirements: serde_json::Value| {
        job_with_step(serde_json::json!({
            "name": "S",
            "hostRequirements": requirements,
            "script": {"actions": {"onRun": echo()}}
        }))
    };
    assert_job_err(
        with_requirements(serde_json::json!({"attributes": [{"name": 5, "anyOf": ["a"]}]})),
        &not_a_string(
            "steps[0] -> hostRequirements -> attributes[0] -> name",
            "integer `5`",
        ),
    );
    assert_job_err(
        with_requirements(serde_json::json!({
            "attributes": [{"name": "attr.worker.os.family", "anyOf": [5]}]
        })),
        &not_a_string(
            "steps[0] -> hostRequirements -> attributes[0] -> anyOf[0]",
            "integer `5`",
        ),
    );
    assert_job_err(
        with_requirements(serde_json::json!({
            "attributes": [{"name": "attr.worker.os.family", "allOf": [true]}]
        })),
        &not_a_string(
            "steps[0] -> hostRequirements -> attributes[0] -> allOf[0]",
            "boolean `true`",
        ),
    );
    assert_job_err(
        with_requirements(serde_json::json!({"amounts": [{"name": 5, "min": 1}]})),
        &not_a_string(
            "steps[0] -> hostRequirements -> amounts[0] -> name",
            "integer `5`",
        ),
    );
}

#[test]
fn string_and_path_range_elements_must_be_strings() {
    for kind in ["STRING", "PATH"] {
        assert_job_err(
            job_with_step(serde_json::json!({
                "name": "S",
                "parameterSpace": {"taskParameterDefinitions": [
                    {"name": "P", "type": kind, "range": ["a", 1]}
                ]},
                "script": {"actions": {"onRun": echo()}}
            })),
            &not_a_string(
                "steps[0] -> parameterSpace -> taskParameterDefinitions[0]",
                "integer `1`",
            ),
        );
    }
}

/// The numeric fields take a number or a string: their schema is a number
/// or a numeric string, such as `<posinteger> | <posintstring>` for
/// `timeout`, `<nonnegativefloat> | <nonnegativefloatstring>` for `min`, and
/// `<positivefloat> | <positivefloatstring>` for `max`, not a format string
/// alone.
#[test]
fn numeric_fields_accept_numbers_and_strings() {
    for (timeout, notify, min, max) in [
        (
            serde_json::json!(5),
            serde_json::json!(10),
            serde_json::json!(1),
            serde_json::json!(2.5),
        ),
        (
            serde_json::json!("5"),
            serde_json::json!("10"),
            serde_json::json!("1"),
            serde_json::json!("2.5"),
        ),
        (
            serde_json::json!(2.0),
            serde_json::json!(30.0),
            serde_json::json!(1.0),
            serde_json::json!(4.0),
        ),
    ] {
        let template = serde_json::json!({
            "specificationVersion": "jobtemplate-2023-09",
            "name": "J",
            "extensions": ["FEATURE_BUNDLE_1"],
            "steps": [
                {
                    "name": "A",
                    "hostRequirements": {"amounts": [
                        {"name": "amount.worker.vcpu", "min": min, "max": max}
                    ]},
                    "script": {"actions": {"onRun": {
                        "command": "echo",
                        "timeout": timeout,
                        "cancelation": {
                            "mode": "NOTIFY_THEN_TERMINATE",
                            "notifyPeriodInSeconds": notify
                        }
                    }}}
                },
                {"name": "B", "bash": {"script": "echo", "timeout": timeout}},
                {
                    "name": "C",
                    "script": {"actions": {"onRun": {
                        "command": "echo",
                        "cancelation": {
                            "mode": "{{Param.M}}",
                            "notifyPeriodInSeconds": notify
                        }
                    }}}
                }
            ],
            "parameterDefinitions": [{"name": "M", "type": "STRING", "default": "TERMINATE"}]
        });
        let jt = decode_job_template(template.clone(), Some(EXTENSIONS), &CallerLimits::default())
            .unwrap_or_else(|e| panic!("{template} must decode: {e}"));
        // A number becomes its `Display` text, so an integral float reads as an integer.
        let text = |v: &serde_json::Value| match v {
            serde_json::Value::String(s) => s.clone(),
            other => other.as_f64().unwrap().to_string(),
        };
        let on_run = &jt.steps[0].script.as_ref().unwrap().actions.on_run;
        assert_eq!(on_run.timeout.as_ref().unwrap().to_string(), text(&timeout));
        let amount = &jt.steps[0]
            .host_requirements
            .as_ref()
            .unwrap()
            .amounts
            .as_ref()
            .unwrap()[0];
        assert_eq!(amount.min.as_ref().unwrap().to_string(), text(&min));
        assert_eq!(amount.max.as_ref().unwrap().to_string(), text(&max));
    }
}

#[test]
fn job_action_args_must_be_strings_and_timeout_may_be_a_number() {
    let err = serde_json::from_value::<Action>(serde_json::json!({
        "command": "echo",
        "args": [5]
    }))
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid type: integer `5`, expected a string"
    );
    let err = serde_json::from_value::<Action>(serde_json::json!({"command": 5})).unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid type: integer `5`, expected a string"
    );

    let action: Action = serde_json::from_value(serde_json::json!({
        "command": "echo",
        "timeout": 5,
        "cancelation": {"mode": "NOTIFY_THEN_TERMINATE", "notifyPeriodInSeconds": 10}
    }))
    .unwrap();
    assert_eq!(action.timeout.unwrap().to_string(), "5");
    match action.cancelation.unwrap() {
        CancelationMode::NotifyThenTerminate {
            notify_period_in_seconds,
        } => assert_eq!(notify_period_in_seconds.unwrap().to_string(), "10"),
        other => panic!("unexpected cancelation {other:?}"),
    }

    // A boolean is kept as its text; the job types run no validation on it.
    let with_bool: Action =
        serde_json::from_value(serde_json::json!({"command": "echo", "timeout": false})).unwrap();
    assert_eq!(with_bool.timeout.unwrap().to_string(), "false");
}

#[test]
fn job_embedded_file_data_must_be_a_string() {
    let err = serde_json::from_value::<EmbeddedFile>(serde_json::json!({
        "name": "F",
        "type": "TEXT",
        "data": 5
    }))
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid type: integer `5`, expected a string"
    );
}

#[test]
fn job_environment_variable_values_must_be_strings() {
    let err = serde_json::from_value::<Environment>(serde_json::json!({
        "name": "E",
        "variables": {"A": true}
    }))
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid type: boolean `true`, expected a string"
    );
}

/// A number or boolean in a numeric field becomes its text, so the field's
/// own numeric validation reports it with a located message.
#[test]
fn numeric_fields_report_a_non_number_scalar_with_a_located_message() {
    for (timeout, message) in [
        (
            serde_json::json!(true),
            "timeout must be a positive integer.",
        ),
        (
            serde_json::json!(u64::MAX),
            "timeout must be a positive integer.",
        ),
        (serde_json::json!(-3), "timeout must be > 0."),
    ] {
        assert_job_err(
            job(
                serde_json::json!({"command": "echo", "timeout": timeout}),
                serde_json::json!({}),
            ),
            &format!(
                "Model validation error: 1 validation error for JobTemplate\n\
                 steps[0] -> script -> actions -> onRun:\n\t{message}"
            ),
        );
    }
    assert_job_err(
        job_with_step(serde_json::json!({
            "name": "S",
            "hostRequirements": {"amounts": [{"name": "amount.worker.vcpu", "min": false}]},
            "script": {"actions": {"onRun": echo()}}
        })),
        "Model validation error: 1 validation error for JobTemplate\n\
         steps[0] -> hostRequirements -> amounts[0] -> min:\n\tmust be a number.",
    );
}

/// A `null` numeric field is the same as an absent one.
#[test]
fn numeric_fields_read_null_as_unset() {
    let template = serde_json::json!({
        "specificationVersion": "jobtemplate-2023-09",
        "name": "J",
        "extensions": ["FEATURE_BUNDLE_1"],
        "steps": [
            {
                "name": "A",
                "hostRequirements": {"amounts": [
                    {"name": "amount.worker.vcpu", "min": 1, "max": null}
                ]},
                "script": {"actions": {"onRun": {"command": "echo", "timeout": null}}}
            },
            {"name": "B", "bash": {"script": "echo", "timeout": null}}
        ]
    });
    let jt = decode_job_template(template, Some(EXTENSIONS), &CallerLimits::default()).unwrap();
    let a = &jt.steps[0];
    assert!(a.script.as_ref().unwrap().actions.on_run.timeout.is_none());
    let amount = &a
        .host_requirements
        .as_ref()
        .unwrap()
        .amounts
        .as_ref()
        .unwrap()[0];
    assert_eq!(amount.min.as_ref().unwrap().to_string(), "1");
    assert!(amount.max.is_none());
    assert!(jt.steps[1].bash.as_ref().unwrap().timeout.is_none());

    let action: Action =
        serde_json::from_value(serde_json::json!({"command": "echo", "timeout": null})).unwrap();
    assert!(action.timeout.is_none());
}

/// A list or object in a numeric field names both accepted kinds.
#[test]
fn numeric_field_refuses_a_list() {
    assert_job_err(
        job(
            serde_json::json!({"command": "echo", "timeout": [1]}),
            serde_json::json!({}),
        ),
        "Validation error: 'jobtemplate-2023-09' failed checks: \
         steps[0] -> script -> actions -> onRun -> timeout: \
         invalid type: sequence, expected a string or number",
    );
}

#[test]
fn job_deferred_cancelation_notify_period_may_be_a_number() {
    let mode: CancelationMode = serde_json::from_value(serde_json::json!({
        "mode": "{{WrappedAction.Cancelation.Mode}}",
        "notifyPeriodInSeconds": 30
    }))
    .unwrap();
    match mode {
        CancelationMode::DeferredMode {
            mode,
            notify_period_in_seconds,
        } => {
            assert_eq!(mode.to_string(), "{{WrappedAction.Cancelation.Mode}}");
            assert_eq!(notify_period_in_seconds.unwrap().to_string(), "30");
        }
        other => panic!("unexpected cancelation {other:?}"),
    }
}

/// Decode a YAML job template document through the same passes as
/// `openjd check`.
fn decode_yaml(doc: &str) -> Result<JobTemplate, String> {
    let value = document_string_to_object(doc, DocumentType::Yaml, &CallerLimits::default())
        .map_err(|e| e.to_string())?;
    decode_job_template(value, Some(EXTENSIONS), &CallerLimits::default())
        .map_err(|e| e.to_string())
}

/// A YAML job template with job name `name` and step args `args`.
fn yaml_job(name: &str, args: &str) -> String {
    format!(
        "specificationVersion: jobtemplate-2023-09\n\
         name: {name}\n\
         jobEnvironments:\n\
         - name: E\n  variables:\n    PORT: '8080'\n\
         steps:\n\
         - name: S\n  script:\n    actions:\n      onRun:\n        command: echo\n        args: {args}\n"
    )
}

/// YAML scalars resolve as `specs/model/parsing.md` § Pass 1 describes, so a
/// plain scalar that Pass 1 reads as a number or boolean is refused in a
/// format-string field, and one that it reads as a string is accepted.
#[test]
fn yaml_numbers_are_refused_in_format_string_fields() {
    for (name, got) in [
        ("123", "integer `123`"),
        ("1.5", "floating point `1.5`"),
        ("1e3", "floating point `1000.0`"),
        ("1.5e3", "floating point `1500.0`"),
        ("0o17", "integer `15`"),
        ("true", "boolean `true`"),
    ] {
        assert_eq!(
            decode_yaml(&yaml_job(name, "[x]")).unwrap_err(),
            not_a_string("name", got),
            "for name: {name}"
        );
    }
    assert_eq!(
        decode_yaml(&yaml_job("J", "[x, 5]")).unwrap_err(),
        not_a_string(
            "steps[0] -> script -> actions -> onRun -> args[1]",
            "integer `5`"
        ),
    );
    assert_eq!(
        decode_yaml(&yaml_job("J", "[x]").replace("PORT: '8080'", "PORT: 8080")).unwrap_err(),
        not_a_string("jobEnvironments[0] -> variables -> PORT", "integer `8080`"),
    );
    // Strings for Pass 1, quoted or not.
    for (name, text) in [
        ("'123'", "123"),
        ("yes", "yes"),
        ("no", "no"),
        ("on", "on"),
        ("off", "off"),
        ("2001-12-14", "2001-12-14"),
        ("1:30", "1:30"),
        ("'true'", "true"),
    ] {
        let jt = decode_yaml(&yaml_job(name, "[x]")).unwrap();
        assert_eq!(jt.name.to_string(), text, "for name: {name}");
    }
}

/// Pass 1 turns a YAML non-finite float into its lowercase text, because the
/// JSON value tree cannot hold one, so a format-string field reads that text.
#[test]
fn yaml_non_finite_float_reaches_a_format_string_field_as_text() {
    for (name, text) in [(".inf", ".inf"), ("-.Inf", "-.inf"), (".NaN", ".nan")] {
        let jt = decode_yaml(&yaml_job(name, "[x]")).unwrap();
        assert_eq!(jt.name.to_string(), text, "for name: {name}");
    }
}

/// A self-describing deserializer used directly, not through a
/// `serde_json::Value`, also refuses a number for a format string.
#[test]
fn format_string_refuses_a_yaml_number_from_serde_saphyr() {
    for (yaml, expected) in [
        ("123", "invalid type: integer `123`, expected a string"),
        ("true", "invalid type: boolean `true`, expected a string"),
        (
            "1.5",
            "invalid type: floating point `1.5`, expected a string",
        ),
    ] {
        let err = serde_saphyr::from_str::<FormatString>(yaml).unwrap_err();
        assert_eq!(err.to_string(), expected, "for {yaml}");
    }
    let fs: FormatString = serde_saphyr::from_str("'123'").unwrap();
    assert_eq!(fs.to_string(), "123");
    let err = serde_saphyr::from_str::<JobTemplate>(&yaml_job("123", "[x]")).unwrap_err();
    assert_eq!(
        err.to_string(),
        "error: line 2 column 1: invalid type: integer `123`, expected a string\n \
         --> <input>:2:1\n  |\n\
         1 | specificationVersion: jobtemplate-2023-09\n\
         2 | name: 123\n  | ^ invalid type: integer `123`, expected a string\n\
         3 | jobEnvironments:\n\
         4 | - name: E\n  |"
    );
}

/// A string in a numeric field is a format string, so malformed `{{ ... }}`
/// syntax fails at decode, as it does in every other format-string field.
#[test]
fn numeric_fields_refuse_a_malformed_format_string() {
    let message = |path: &str| {
        format!(
            "Validation error: 'jobtemplate-2023-09' failed checks: {path}: \
             Failed to parse interpolation expression at [0, 10]. Reason: Braces mismatch.\n  \
             {{{{ Param.X\n  ^~"
        )
    };
    assert_job_err(
        job(
            serde_json::json!({"command": "echo", "timeout": "{{ Param.X"}),
            serde_json::json!({}),
        ),
        &message("steps[0] -> script -> actions -> onRun -> timeout"),
    );
    assert_job_err(
        job_with_step(serde_json::json!({
            "name": "S",
            "bash": {"script": "echo", "timeout": "{{ Param.X"}
        })),
        &message("steps[0] -> bash -> timeout"),
    );
    assert_job_err(
        job(
            serde_json::json!({"command": "echo", "cancelation": {
                "mode": "NOTIFY_THEN_TERMINATE",
                "notifyPeriodInSeconds": "{{ Param.X"
            }}),
            serde_json::json!({}),
        ),
        // A custom deserializer reads `cancelation` whole, so the error is
        // located there.
        &message("steps[0] -> script -> actions -> onRun -> cancelation"),
    );
    assert_job_err(
        job_with_step(serde_json::json!({
            "name": "S",
            "hostRequirements": {"amounts": [{"name": "amount.worker.vcpu", "min": "{{ Param.X"}]},
            "script": {"actions": {"onRun": echo()}}
        })),
        &message("steps[0] -> hostRequirements -> amounts[0] -> min"),
    );
}
