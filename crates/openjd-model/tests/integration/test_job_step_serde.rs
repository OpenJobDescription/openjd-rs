// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Wire-format tests for the job-side `StepScript` and `EnvironmentScript`
//! `let` bindings (see `specs/model/job-types.md`).
//!
//! The OpenJD wire key is `"let"` (matching the template side). These tests
//! pin that the job-side deserializer accepts the `"let"` wire key, keeps the
//! legacy `"letBindings"` spelling working as an alias, emits `"let"` on
//! serialization, and rejects unknown fields instead of silently dropping
//! them. `EnvironmentScript` is exercised through a full `job::Step` document
//! because that is how the worker reaches it via `deserialize_step`.

use openjd_expr::FormatString;
use openjd_model::job::{
    Action, EnvironmentActions, EnvironmentScript, Step, StepActions, StepScript,
};

/// Asserts that a serialized script object uses the `let` wire key and does
/// not emit the legacy `letBindings` spelling.
fn assert_emits_let_wire_key(value: &serde_json::Value) {
    let obj = value.as_object().expect("script serializes to an object");
    assert!(
        obj.contains_key("let"),
        "expected the `let` wire key, got: {value}",
    );
    assert!(
        !obj.contains_key("letBindings"),
        "must not emit the legacy `letBindings` key, got: {value}",
    );
}

/// Asserts that `err` is an unknown-field error naming the offending key.
fn assert_unknown_field_error(err: &serde_json::Error, key: &str) {
    let msg = err.to_string();
    assert!(
        msg.contains(&format!("unknown field `{key}`")),
        "expected an unknown-field error naming `{key}`, got: {msg}",
    );
}

// ---------------------------------------------------------------------------
// Group A — accept/serialize the `let` wire key
// ---------------------------------------------------------------------------

#[test]
fn step_script_accepts_let_wire_key() {
    let step: Step = serde_json::from_str(
        r#"{"name":"S","resolvedSymTab":[],"script":{"let":["greeting = 'hello'"],"actions":{"onRun":{"command":"echo hello"}}}}"#,
    )
    .expect("step with the `let` wire key must deserialize");
    assert_eq!(
        step.script.let_bindings,
        Some(vec!["greeting = 'hello'".to_string()]),
    );
}

#[test]
fn step_script_accepts_legacy_letbindings_alias() {
    let step: Step = serde_json::from_str(
        r#"{"name":"S","resolvedSymTab":[],"script":{"letBindings":["greeting = 'hello'"],"actions":{"onRun":{"command":"echo hello"}}}}"#,
    )
    .expect("step with the legacy `letBindings` key must deserialize");
    assert_eq!(
        step.script.let_bindings,
        Some(vec!["greeting = 'hello'".to_string()]),
    );
}

#[test]
fn step_script_serializes_let_key() {
    let script = StepScript {
        let_bindings: Some(vec!["greeting = 'hello'".to_string()]),
        actions: StepActions {
            on_run: Action {
                command: FormatString::new("echo hello").unwrap(),
                args: None,
                timeout: None,
                cancelation: None,
            },
        },
        embedded_files: None,
    };
    let value = serde_json::to_value(&script).unwrap();
    assert_emits_let_wire_key(&value);
}

#[test]
fn step_script_rejects_duplicate_let_keys() {
    let err = serde_json::from_str::<Step>(
        r#"{"name":"S","resolvedSymTab":[],"script":{"let":["a = '1'"],"letBindings":["b = '2'"],"actions":{"onRun":{"command":"echo hello"}}}}"#,
    )
    .expect_err("supplying both `let` and `letBindings` must be a duplicate-field error");
    assert!(
        err.to_string().contains("duplicate field `let`"),
        "expected a duplicate-field error naming `let`, got: {err}",
    );
}

#[test]
fn environment_script_in_step_environments_accepts_let() {
    let step: Step = serde_json::from_str(
        r#"{"name":"S","resolvedSymTab":[],"script":{"actions":{"onRun":{"command":"echo hello"}}},"stepEnvironments":[{"name":"E","resolvedSymTab":[],"script":{"let":["x = '1'"],"actions":{"onEnter":{"command":"echo hello"}}}}]}"#,
    )
    .expect("step whose environment script uses the `let` wire key must deserialize");
    let env = &step
        .step_environments
        .as_ref()
        .expect("stepEnvironments present")[0];
    let env_script = env.script.as_ref().expect("environment script present");
    assert_eq!(env_script.let_bindings, Some(vec!["x = '1'".to_string()]));
}

#[test]
fn environment_script_serializes_let_key() {
    let script = EnvironmentScript {
        let_bindings: Some(vec!["x = '1'".to_string()]),
        actions: EnvironmentActions {
            on_enter: None,
            on_wrap_env_enter: None,
            on_wrap_task_run: None,
            on_wrap_env_exit: None,
            on_exit: None,
        },
        embedded_files: None,
    };
    let value = serde_json::to_value(&script).unwrap();
    assert_emits_let_wire_key(&value);
}

// ---------------------------------------------------------------------------
// Group B — reject unknown fields (deny_unknown_fields)
// ---------------------------------------------------------------------------

#[test]
fn step_script_rejects_unknown_field() {
    let err = serde_json::from_str::<Step>(
        r#"{"name":"S","resolvedSymTab":[],"script":{"letBindingz":[],"actions":{"onRun":{"command":"echo hello"}}}}"#,
    )
    .expect_err("an unknown script field must be rejected, not silently dropped");
    assert_unknown_field_error(&err, "letBindingz");
}

#[test]
fn step_script_alias_works_with_deny_unknown_fields() {
    // serde historically had a bug where `deny_unknown_fields` caused field
    // aliases to be ignored; this pins that the legacy `letBindings` alias
    // still deserializes once unknown fields are rejected.
    let step: Step = serde_json::from_str(
        r#"{"name":"S","resolvedSymTab":[],"script":{"letBindings":["greeting = 'hello'"],"actions":{"onRun":{"command":"echo hello"}}}}"#,
    )
    .expect("the `letBindings` alias must still deserialize under deny_unknown_fields");
    assert_eq!(
        step.script.let_bindings,
        Some(vec!["greeting = 'hello'".to_string()]),
    );
}

#[test]
fn environment_script_rejects_unknown_field() {
    let err = serde_json::from_str::<Step>(
        r#"{"name":"S","resolvedSymTab":[],"script":{"actions":{"onRun":{"command":"echo hello"}}},"stepEnvironments":[{"name":"E","resolvedSymTab":[],"script":{"letBindingz":[],"actions":{"onEnter":{"command":"echo hello"}}}}]}"#,
    )
    .expect_err("an unknown environment-script field must be rejected");
    assert_unknown_field_error(&err, "letBindingz");
}

// ---------------------------------------------------------------------------
// Group C — the symbol table is required
// ---------------------------------------------------------------------------

/// A `Step` or an `Environment` without `resolvedSymTab` does not
/// deserialize, and the error names the field.
#[test]
fn step_and_environment_without_resolved_symtab_do_not_deserialize() {
    let err = serde_json::from_str::<Step>(
        r#"{"name":"S","script":{"actions":{"onRun":{"command":"echo hello"}}}}"#,
    )
    .expect_err("a Step with no resolvedSymTab must not deserialize");
    assert_eq!(
        err.to_string(),
        "missing field `resolvedSymTab` at line 1 column 68"
    );
    let err = serde_json::from_str::<openjd_model::job::Environment>(r#"{"name":"E"}"#)
        .expect_err("an Environment with no resolvedSymTab must not deserialize");
    assert_eq!(
        err.to_string(),
        "missing field `resolvedSymTab` at line 1 column 12"
    );
}

/// `resolvedSymTab` must be a JSON array: `null` or another value on a Step,
/// a Job Environment or a Step Environment nested in a Step fails to
/// deserialize, naming the field and where it is.
#[test]
fn resolved_symtab_that_is_not_an_array_does_not_deserialize() {
    let expected = "a JSON array of symbol table entries for `resolvedSymTab`";
    for (value, got) in [
        ("null", "null"),
        ("\"x\"", "string \"x\""),
        ("{}", "map"),
        ("3", "a number"),
        ("true", "boolean `true`"),
        ("false", "boolean `false`"),
    ] {
        let err = serde_json::from_str::<Step>(&format!(
            r#"{{"name":"S","resolvedSymTab":{value},"script":{{"actions":{{"onRun":{{"command":"echo"}}}}}}}}"#
        ))
        .expect_err("a Step");
        assert_eq!(
            err.to_string(),
            format!(
                "invalid type: {got}, expected {expected} at line 1 column {}",
                29 + value.len()
            )
        );
        let err = serde_json::from_str::<openjd_model::job::Environment>(&format!(
            r#"{{"name":"E","resolvedSymTab":{value}}}"#
        ))
        .expect_err("an Environment");
        assert_eq!(
            err.to_string(),
            format!(
                "invalid type: {got}, expected {expected} at line 1 column {}",
                30 + value.len()
            )
        );
        let err = serde_json::from_str::<Step>(&format!(
            r#"{{"name":"S","resolvedSymTab":[],"script":{{"actions":{{"onRun":{{"command":"echo"}}}}}},"stepEnvironments":[{{"name":"E","resolvedSymTab":{value}}}]}}"#
        ))
        .expect_err("a Step Environment");
        assert!(
            err.to_string().starts_with(&format!(
                "invalid type: {got}, expected {expected} at line 1 column "
            )),
            "{err}"
        );
    }
}

/// A created Step and its Job and Step Environments read back from their
/// JSON equal, `resolvedSymTab` entries included.
#[test]
fn created_steps_and_environments_round_trip_with_their_symbol_tables() {
    use openjd_model::{
        create_job, decode_job_template, preprocess_job_parameters, CallerLimits,
        PathParameterOptions,
    };
    let template: serde_json::Value = serde_json::from_str(
        r#"{"specificationVersion":"jobtemplate-2023-09","name":"J",
        "parameterDefinitions":[{"name":"P","type":"PATH","default":"a/b"},
                                {"name":"S","type":"STRING","default":"s"},
                                {"name":"I","type":"INT","default":3}],
        "jobEnvironments":[{"name":"JE","variables":{"V":"{{Param.P}} {{Param.S}} {{Param.I}}"}}],
        "steps":[{"name":"St","stepEnvironments":[{"name":"SE","variables":{"V":"{{Param.P}} {{Param.S}}"}}],
          "script":{"actions":{"onRun":{"command":"echo {{Param.P}} {{Param.I}}"}}}}]}"#,
    )
    .unwrap();
    let jt = decode_job_template(template, None, &CallerLimits::default()).unwrap();
    // POSIX paths, so the options hold on every host.
    let mut options = PathParameterOptions::new("/templates", "/work");
    options.path_format = openjd_expr::PathFormat::Posix;
    let params = preprocess_job_parameters(&jt, &Default::default(), &[], &options).unwrap();
    let job = create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap();
    let step = &job.steps[0];
    let back: Step = serde_json::from_str(&serde_json::to_string(step).unwrap()).unwrap();
    assert_eq!(&back, step);
    for env in job
        .job_environments
        .iter()
        .flatten()
        .chain(step.step_environments.iter().flatten())
    {
        assert!(
            env.resolved_symtab
                .as_value()
                .as_array()
                .is_some_and(|a| !a.is_empty()),
            "{}",
            env.name
        );
        let back: openjd_model::job::Environment =
            serde_json::from_str(&serde_json::to_string(env).unwrap()).unwrap();
        assert_eq!(&back, env);
    }
}
