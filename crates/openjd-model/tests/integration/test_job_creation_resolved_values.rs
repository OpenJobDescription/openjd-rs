// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Resolved-value checks at job creation (`create_job`) — the
//! carried-forward session/task-scope format strings: action
//! `command`/`args`, environment `variables` values, and embedded-file
//! `data`; the template-scope action fields that also resolve on the
//! worker (`timeout`, `cancelation`); and the `let` bindings feeding
//! them. See the Resolved-Value Checks on Carried-Forward Fields
//! section of `specs/model/job-creation.md`.
//!
//! Every violation here depends only on job parameter values, so it is
//! not statically knowable at template validation (which sees an
//! unresolved `Param.*` and a lower bound of 0) but is fully decidable
//! at job creation, when the parameters are bound — before any worker
//! runs a task. All of them across the template are reported together.
//!
//! Failure tests assert the full field path + message per the repo's
//! error-message test standard. Passing controls keep partially
//! unresolved strings (contributing 0 to the bound) accepted.

use openjd_expr::path_mapping::PathFormat;
use openjd_model::{create_job, decode_job_template, job, preprocess_job_parameters, CallerLimits};

fn yaml_val(s: &str) -> serde_json::Value {
    serde_saphyr::from_str(s).unwrap()
}

/// Decode with the *default* (uncapped) caller limits — so template
/// validation passes — then run `create_job` with `limits`, mirroring a service
/// that enforces stricter caller limits at submission than at check.
fn create_with_limits(
    template_json: &str,
    params: &[(&str, &str)],
    limits: CallerLimits,
) -> Result<job::Job, String> {
    let root = tempfile::TempDir::new().unwrap();
    let dir = root.path().to_str().unwrap();
    let v = yaml_val(template_json);
    let jt = decode_job_template(
        v,
        Some(&["EXPR", "FEATURE_BUNDLE_1", "WRAP_ACTIONS"]),
        &CallerLimits::default(),
    )
    .expect("template must pass validation under default limits");
    let input: std::collections::HashMap<String, openjd_expr::ExprValue> = params
        .iter()
        .map(|(k, v)| (k.to_string(), openjd_expr::ExprValue::String(v.to_string())))
        .collect();
    let processed = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: dir,
            current_working_dir: dir,
            allow_template_dir_walk_up: true,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .map_err(|e| e.to_string())?;
    let mut ctx = jt.default_validation_context();
    ctx.caller_limits = limits;
    create_job(&jt, &[], &processed, &ctx).map_err(|e| e.to_string())
}

fn create_default(template_json: &str, params: &[(&str, &str)]) -> Result<job::Job, String> {
    create_with_limits(template_json, params, CallerLimits::default())
}

fn assert_err_contains(result: Result<job::Job, String>, expected: &[&str]) {
    let msg = result.expect_err("expected create_job to fail");
    for line in expected {
        assert!(
            msg.contains(line),
            "Missing in error output: {line:?}\nGot:\n{msg}"
        );
    }
}

// ══════════════════════════════════════════════════════════════
// §4.4.2 environment variable values — ≤ 2048 resolved characters
// (spec-mandated, always on)
// ══════════════════════════════════════════════════════════════

fn job_env_var_template(value: &str) -> String {
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "jobEnvironments": [{{"name": "Env", "variables": {{"FOO": "{value}"}}}}],
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
    }}"#
    )
}

#[test]
fn job_env_variable_over_2048_from_param_fails_at_create_job() {
    // Template validation sees an unresolved Param.X (lower bound 0)
    // and passes; the bound value makes the violation decidable at job
    // creation.
    assert_err_contains(
        create_default(
            &job_env_var_template("{{Param.X}}"),
            &[("X", &"A".repeat(3000))],
        ),
        &[
            "jobEnvironments[0] -> variables -> FOO:",
            "resolves to at least 3000 characters, exceeding the maximum of 2048.",
        ],
    );
}

#[test]
fn job_env_variable_under_limit_passes() {
    create_default(&job_env_var_template("{{Param.X}}"), &[("X", "short")])
        .expect("under-limit value must pass");
}

#[test]
fn job_env_variable_with_unresolved_session_part_passes() {
    // Session.WorkingDirectory is only known on the worker: it
    // contributes 0 to the bound, and the concrete part is under 2048.
    create_default(
        &job_env_var_template("{{Session.WorkingDirectory}}/{{Param.X}}"),
        &[("X", "short")],
    )
    .expect("partially unresolved under-limit value must pass");
}

#[test]
fn job_env_variable_bound_over_limit_fails_despite_unresolved_part() {
    // The unresolved segment cannot shrink the resolved value below the
    // concrete segment's contribution.
    assert_err_contains(
        create_default(
            &job_env_var_template("{{Session.WorkingDirectory}}/{{Param.X}}"),
            &[("X", &"A".repeat(3000))],
        ),
        &[
            "jobEnvironments[0] -> variables -> FOO:",
            "resolves to at least 3001 characters, exceeding the maximum of 2048.",
        ],
    );
}

#[test]
fn step_env_variable_over_2048_from_param_fails_at_create_job() {
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "steps": [{{
            "name": "S",
            "stepEnvironments": [{{"name": "Env", "variables": {{"FOO": "{}"}}}}],
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#,
        "{{Param.X}}"
    );
    assert_err_contains(
        create_default(&template, &[("X", &"A".repeat(3000))]),
        &[
            "steps[0] -> stepEnvironments[0] -> variables -> FOO:",
            "resolves to at least 3000 characters, exceeding the maximum of 2048.",
        ],
    );
}

#[test]
fn env_let_binding_value_flows_into_variable_check() {
    // The environment's `let` binding is evaluated into the check
    // symbol table, so a variable interpolating it is fully static once
    // parameters are bound.
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "jobEnvironments": [{{
            "name": "Env",
            "variables": {{"FOO": "{}"}},
            "script": {{
                "let": ["doubled = Param.X + Param.X"],
                "actions": {{"onEnter": {{"command": "echo"}}}}
            }}
        }}],
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
    }}"#,
        "{{doubled}}"
    );
    assert_err_contains(
        create_default(&template, &[("X", &"A".repeat(1500))]),
        &[
            "jobEnvironments[0] -> variables -> FOO:",
            "resolves to at least 3000 characters, exceeding the maximum of 2048.",
        ],
    );
}

// ══════════════════════════════════════════════════════════════
// §5.1/§5.2 command and args — opt-in CallerLimits::max_resolved_arg_len
// ══════════════════════════════════════════════════════════════

fn arg_template(arg: &str) -> String {
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [
            {{"name": "X", "type": "STRING"}},
            {{"name": "N", "type": "INT"}}
        ],
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo", "args": ["{arg}"]}}}}}}}}]
    }}"#
    )
}

fn arg_cap(n: usize) -> CallerLimits {
    CallerLimits {
        max_resolved_arg_len: Some(n),
        ..Default::default()
    }
}

#[test]
fn arg_over_cap_from_param_fails_at_create_job() {
    assert_err_contains(
        create_with_limits(
            &arg_template("{{Param.X}}"),
            &[("X", &"A".repeat(200)), ("N", "1")],
            arg_cap(100),
        ),
        &[
            "steps[0] -> script -> actions -> onRun -> args[0]:",
            "resolves to at least 200 characters, exceeding the maximum of 100.",
        ],
    );
}

#[test]
fn arg_expression_blowup_from_int_param_fails_at_create_job() {
    // `'A' * Param.N` is unbounded at template validation and
    // decidable the moment N is bound.
    assert_err_contains(
        create_with_limits(
            &arg_template("{{ 'A' * Param.N }}"),
            &[("X", "x"), ("N", "100000")],
            arg_cap(1024),
        ),
        &[
            "steps[0] -> script -> actions -> onRun -> args[0]:",
            "resolves to at least 100000 characters, exceeding the maximum of 1024.",
        ],
    );
}

#[test]
fn arg_under_cap_passes() {
    create_with_limits(
        &arg_template("{{Param.X}}"),
        &[("X", "short"), ("N", "1")],
        arg_cap(100),
    )
    .expect("under-cap arg must pass");
}

#[test]
fn arg_with_unresolved_task_part_contributes_zero() {
    // Task.Param values are unknown until a session runs a task; only
    // the concrete parts count toward the bound.
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "steps": [{{
            "name": "S",
            "parameterSpace": {{"taskParameterDefinitions": [{{"name": "Frame", "type": "INT", "range": "1-10"}}]}},
            "script": {{"actions": {{"onRun": {{"command": "echo", "args": ["--frame={}-{}"]}}}}}}
        }}]
    }}"#,
        "{{Task.Param.Frame}}", "{{Param.X}}"
    );
    create_with_limits(&template, &[("X", "short")], arg_cap(100))
        .expect("bound counts only concrete segments");
}

#[test]
fn arg_without_cap_passes_whatever_the_length() {
    // Group B: §5.2 sets no maximum — the default posture stays uncapped.
    create_default(
        &arg_template("{{Param.X}}"),
        &[("X", &"A".repeat(5000)), ("N", "1")],
    )
    .expect("no cap, no limit beyond the spec");
}

#[test]
fn command_over_cap_from_param_fails_at_create_job() {
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "{}"}}}}}}}}]
    }}"#,
        "{{Param.X}}"
    );
    assert_err_contains(
        create_with_limits(&template, &[("X", &"A".repeat(200))], arg_cap(100)),
        &[
            "steps[0] -> script -> actions -> onRun -> command:",
            "resolves to at least 200 characters, exceeding the maximum of 100.",
        ],
    );
}

#[test]
fn env_action_arg_over_cap_fails_at_create_job() {
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "jobEnvironments": [{{
            "name": "Env",
            "script": {{"actions": {{"onEnter": {{"command": "echo", "args": ["{}"]}}}}}}
        }}],
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
    }}"#,
        "{{Param.X}}"
    );
    assert_err_contains(
        create_with_limits(&template, &[("X", &"A".repeat(200))], arg_cap(100)),
        &[
            "jobEnvironments[0] -> script -> actions -> onEnter -> args[0]:",
            "resolves to at least 200 characters, exceeding the maximum of 100.",
        ],
    );
}

// ══════════════════════════════════════════════════════════════
// §6.1.2 embedded file data — opt-in CallerLimits::max_resolved_data_len
// ══════════════════════════════════════════════════════════════

fn data_cap(n: usize) -> CallerLimits {
    CallerLimits {
        max_resolved_data_len: Some(n),
        ..Default::default()
    }
}

fn step_data_template() -> String {
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "steps": [{{
            "name": "S",
            "script": {{
                "embeddedFiles": [{{"name": "F", "type": "TEXT", "data": "{}"}}],
                "actions": {{"onRun": {{"command": "echo"}}}}
            }}
        }}]
    }}"#,
        "{{Param.X}}"
    )
}

#[test]
fn embedded_file_data_over_cap_from_param_fails_at_create_job() {
    assert_err_contains(
        create_with_limits(
            &step_data_template(),
            &[("X", &"A".repeat(200))],
            data_cap(100),
        ),
        &[
            "steps[0] -> script -> embeddedFiles[0] -> data:",
            "resolves to at least 200 characters, exceeding the maximum of 100.",
        ],
    );
}

#[test]
fn embedded_file_data_under_cap_passes() {
    create_with_limits(&step_data_template(), &[("X", "short")], data_cap(100))
        .expect("under-cap data must pass");
}

#[test]
fn env_embedded_file_data_over_cap_fails_at_create_job() {
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "jobEnvironments": [{{
            "name": "Env",
            "script": {{
                "embeddedFiles": [{{"name": "F", "type": "TEXT", "data": "{}"}}],
                "actions": {{"onEnter": {{"command": "echo"}}}}
            }}
        }}],
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
    }}"#,
        "{{Param.X}}"
    );
    assert_err_contains(
        create_with_limits(&template, &[("X", &"A".repeat(200))], data_cap(100)),
        &[
            "jobEnvironments[0] -> script -> embeddedFiles[0] -> data:",
            "resolves to at least 200 characters, exceeding the maximum of 100.",
        ],
    );
}

// ══════════════════════════════════════════════════════════════
// Environment action coverage: onExit and the RFC 0008 wrap hooks
// ══════════════════════════════════════════════════════════════

#[test]
fn env_on_exit_arg_over_cap_fails_at_create_job() {
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "jobEnvironments": [{{
            "name": "Env",
            "script": {{"actions": {{
                "onEnter": {{"command": "echo"}},
                "onExit": {{"command": "echo", "args": ["{}"]}}
            }}}}
        }}],
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
    }}"#,
        "{{Param.X}}"
    );
    assert_err_contains(
        create_with_limits(&template, &[("X", &"A".repeat(200))], arg_cap(100)),
        &[
            "jobEnvironments[0] -> script -> actions -> onExit -> args[0]:",
            "resolves to at least 200 characters, exceeding the maximum of 100.",
        ],
    );
}

#[test]
fn wrap_hook_arg_over_cap_fails_at_create_job() {
    // The wrap hooks see their WrappedAction.* scope (unresolved,
    // contributing 0) alongside the concrete parameters.
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["WRAP_ACTIONS", "EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "jobEnvironments": [{{
            "name": "Wrapper",
            "script": {{"actions": {{
                "onWrapEnvEnter": {{"command": "echo"}},
                "onWrapTaskRun": {{"command": "{}", "args": ["{}"]}},
                "onWrapEnvExit": {{"command": "echo"}}
            }}}}
        }}],
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
    }}"#,
        "{{WrappedAction.Command}}", "--tag={{Param.X}}"
    );
    assert_err_contains(
        create_with_limits(&template, &[("X", &"A".repeat(200))], arg_cap(100)),
        &[
            "jobEnvironments[0] -> script -> actions -> onWrapTaskRun -> args[0]:",
            "resolves to at least 206 characters, exceeding the maximum of 100.",
        ],
    );
}

// ══════════════════════════════════════════════════════════════
// Evaluation budgets — CallerLimits::max_eval_memory_bytes applies to
// job creation's evaluations, as it does to template validation and
// the session runtime
// ══════════════════════════════════════════════════════════════

#[test]
fn lowered_memory_budget_fails_carried_forward_expression_at_create_job() {
    // `'A' * Param.N` with a large bound N exceeds a lowered memory
    // budget during the job-creation evaluation — the spec's own lever
    // against expression blowups, applied at this stage too.
    assert_err_contains(
        create_with_limits(
            &arg_template("{{ 'A' * Param.N }}"),
            &[("X", "x"), ("N", "10000000")],
            CallerLimits {
                max_eval_memory_bytes: Some(1024 * 1024),
                ..Default::default()
            },
        ),
        &[
            "steps[0] -> script -> actions -> onRun -> args[0]:",
            "Expression memory usage (10000136 bytes) exceeded limit (1048576 bytes)",
        ],
    );
}

/// A format string element of an INT task parameter's range list resolves
/// under the caller's evaluation budgets too.
#[test]
fn lowered_memory_budget_fails_int_range_list_element() {
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "N", "type": "INT"}],
        "steps": [{
            "name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "F", "type": "INT", "range": [1, "{{ len('A' * Param.N) }}"]}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    let err = create_with_limits(
        template,
        &[("N", "10000000")],
        CallerLimits {
            max_eval_memory_bytes: Some(1024 * 1024),
            ..Default::default()
        },
    )
    .expect_err("expected the range element to exceed the memory budget");
    assert_eq!(
        err,
        "Expression error: Task parameter 'F' range[1]: Expression memory usage (10000136 bytes) exceeded limit (1048576 bytes)\n  len('A' * Param.N)\n      ~~~~^~~~~~~~~"
    );
}

/// Without EXPR a range list element resolves to a string, under the same
/// budgets.
#[test]
fn lowered_budgets_apply_to_range_list_elements_without_expr() {
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "S", "type": "STRING"}],
        "steps": [{
            "name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "F", "type": "INT", "range": [1, "{{Param.S}}"]}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    let err = create_with_limits(
        template,
        &[("S", "5")],
        CallerLimits {
            max_eval_operations: Some(0),
            ..Default::default()
        },
    )
    .expect_err("expected the range element to exceed the operation budget");
    assert_eq!(
        err,
        "Expression error: Task parameter 'F' range[1]: Expression operation count (1) exceeded limit (0)\n  Param.S\n  ~~~~~~^"
    );
}

/// The operation budget applies to a range list element as well.
#[test]
fn lowered_operation_budget_fails_int_range_list_element() {
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "N", "type": "INT"}],
        "steps": [{
            "name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "F", "type": "INT", "range": [1, "{{ sum([1] * Param.N) }}"]}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    let err = create_with_limits(
        template,
        &[("N", "1000")],
        CallerLimits {
            max_eval_operations: Some(50),
            ..Default::default()
        },
    )
    .expect_err("expected the range element to exceed the operation budget");
    assert_eq!(
        err,
        "Expression error: Task parameter 'F' range[1]: Expression operation count (1003) exceeded limit (50)\n  sum([1] * Param.N)\n      ~~~~^~~~~~~~~"
    );
}

#[test]
fn lowered_memory_budget_fails_job_name_resolution() {
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "{}",
        "parameterDefinitions": [{{"name": "N", "type": "INT"}}],
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
    }}"#,
        "{{ 'A' * Param.N }}"
    );
    let err = create_with_limits(
        &template,
        &[("N", "10000000")],
        CallerLimits {
            max_eval_memory_bytes: Some(1024 * 1024),
            ..Default::default()
        },
    )
    .expect_err("expected job name resolution to exceed the memory budget");
    assert!(err.contains("Failed to resolve job name"), "Got:\n{err}");
}

// ══════════════════════════════════════════════════════════════
// Evaluation-error reporting — `create_job` requires a context
// enabling the template's declared extensions, so every evaluation
// error at this stage is a template defect or a deterministic
// value-dependent failure, and all of them are reported.
// ══════════════════════════════════════════════════════════════

#[test]
fn value_dependent_evaluation_error_fails_at_create_job() {
    // Pass 8 sees Param.X unresolved and cannot evaluate; with X bound
    // to "0" the division fails deterministically — the same failure
    // every session would hit at resolution. Reported here instead.
    assert_err_contains(
        create_default(
            &arg_template("{{ 1 / int(Param.X) }}"),
            &[("X", "0"), ("N", "1")],
        ),
        &[
            "steps[0] -> script -> actions -> onRun -> args[0]:",
            "Division by zero\n",
            "  1 / int(Param.X)\n",
            "  ~~^~~~~~~~~~~~~~",
        ],
    );
    // Control: a non-zero value evaluates cleanly.
    create_default(
        &arg_template("{{ 1 / int(Param.X) }}"),
        &[("X", "2"), ("N", "1")],
    )
    .expect("non-zero divisor must pass");
}

#[test]
fn budget_error_inside_unresolved_conditional_is_reported() {
    // With an unresolved test (Session.*), the evaluator runs both
    // branches; a budget exceedance in either propagates even when the
    // other branch succeeds, because the memory was spent in this
    // evaluation no matter which branch run time takes (see IfExp in
    // specs/expr/evaluator.md). This pins that a caller who lowers
    // max_eval_memory_bytes is protected inside conditionals — the
    // idiomatic construction, since Session.* tests are unresolved at
    // job creation.
    let err = create_with_limits(
        &arg_template("{{ 'A' * Param.N if Session.HasPathMappingRules else 'B' }}"),
        &[("X", "x"), ("N", "10000000")],
        CallerLimits {
            max_eval_memory_bytes: Some(1024 * 1024),
            ..Default::default()
        },
    )
    .expect_err("expected the branch's budget exceedance to be reported");
    assert!(
        err.contains("steps[0] -> script -> actions -> onRun -> args[0]:"),
        "Got:\n{err}"
    );
    assert!(
        err.contains("Expression memory usage (10000136 bytes) exceeded limit (1048576 bytes)"),
        "Got:\n{err}"
    );
}

/// The job-creation checks evaluate under the POSIX path format —
/// matching every other evaluation `create_job` performs, including
/// the `let` bindings seeded into the check symbol tables. A
/// host-format evaluation would reject the Posix-format path values in
/// the symtab with a "Path format mismatch" error on Windows (the
/// formats coincide elsewhere), so this pins the format agreement
/// between the checks and the symtabs they read.
#[test]
fn path_valued_let_binding_in_arg_passes_job_creation_checks() {
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [
            {"name": "X", "type": "STRING"},
            {"name": "N", "type": "INT"}
        ],
        "steps": [{"name": "S", "script": {
            "let": ["out = path('/tmp/render/output.exr')"],
            "actions": {"onRun": {"command": "echo", "args": ["{{ out.name }}"]}}
        }}]
    }"#;
    create_default(template, &[("X", "x"), ("N", "1")])
        .expect("Posix path values in the check symtab must evaluate cleanly");
}

// ══════════════════════════════════════════════════════════════
// Partial resolution must not reject templates that validate and run
// ══════════════════════════════════════════════════════════════

/// Job creation evaluates under a symbol-table state that exists at no
/// other stage: `Param.*` concrete, `Task.*`/`Session.*` unresolved. A
/// comprehension over a now-concrete iterable whose filter references a
/// task parameter is undecidable per element here — but validates at
/// template validation (iterable unresolved) and resolves cleanly in
/// every session (everything bound). It must pass job creation as an
/// unresolved value, not fail it. Regression test: the concrete-
/// iterable path in `eval_listcomp` must not hard-error on an
/// unresolved filter condition, which would reject this template at
/// submission.
#[test]
fn listcomp_with_task_param_filter_over_bound_param_passes_create_job() {
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "LcFilter",
        "parameterDefinitions": [
            {"name": "Files", "type": "STRING"},
            {"name": "X", "type": "STRING"},
            {"name": "N", "type": "INT"}
        ],
        "steps": [{
            "name": "Render",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "Skip", "type": "STRING", "range": ["b"]}
                ]
            },
            "script": {"actions": {"onRun": {
                "command": "echo",
                "args": ["{{ [f for f in Param.Files.split(',') if f != Task.Param.Skip] }}"]
            }}}
        }]
    }"#;
    create_default(template, &[("Files", "a,b,c"), ("X", "x"), ("N", "1")])
        .expect("an unresolved comprehension filter must not fail job creation");
}

/// A list literal or comprehension mixing a concrete `Param.*`-derived
/// element with an unresolved `Task.*` one joins element types exactly as
/// the concrete list does: an empty concrete list (`list[nulltype]`, here
/// a comprehension over `range(Param.N)` that filters to nothing) yields
/// to the unresolved `list[int]` sibling. Regression test
/// (resolved-value-limits item 24): `openjd check` passed this template
/// while `create_job` rejected both args with "List literal contains
/// incompatible types: list[nulltype], list[int]" (and `list[int],
/// list[nulltype]`), though every session evaluates them cleanly.
#[test]
fn list_join_empty_concrete_list_beside_task_param_list_passes_create_job() {
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "ListJoin",
        "parameterDefinitions": [
            {"name": "X", "type": "STRING"},
            {"name": "N", "type": "INT"}
        ],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "Frame", "type": "INT", "range": "1-2"}
                ]
            },
            "script": {"actions": {"onRun": {
                "command": "echo",
                "args": [
                    "{{ repr_json([[x for x in range(Param.N) if x > 100], [Task.Param.Frame]]) }}",
                    "{{ repr_json([[] if x > 1 else [Task.Param.Frame] for x in range(Param.N)]) }}"
                ]
            }}}
        }]
    }"#;
    let job = create_default(template, &[("X", "x"), ("N", "3")])
        .expect("a concrete empty list beside an unresolved list must not fail job creation");
    assert_eq!(job.steps.len(), 1);
    // The task-scope args are carried forward unresolved, for the worker
    // to evaluate per task.
    let args = job.steps[0].script.actions.on_run.args.as_ref().unwrap();
    let raws: Vec<&str> = args.iter().map(|a| a.raw()).collect();
    assert_eq!(
        raws,
        [
            "{{ repr_json([[x for x in range(Param.N) if x > 100], [Task.Param.Frame]]) }}",
            "{{ repr_json([[] if x > 1 else [Task.Param.Frame] for x in range(Param.N)]) }}",
        ]
    );
}

/// An `or` whose first operand is a task parameter always returns that
/// parameter at run time — an `INT` is never null or false — so a later
/// `Param.*` operand that would fail (here `Param.Z = 0` as a divisor) is
/// never used. Regression test (resolved-value-limits item 25):
/// `openjd check` passed this template while `create_job` rejected it with
/// "Division by zero", because `eval_boolop` returned the concrete
/// `Param.Z` after the unresolved `Task.Param.Frame`.
#[test]
fn boolop_or_task_param_before_failing_param_operand_passes_create_job() {
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "BoolOp",
        "parameterDefinitions": [
            {"name": "Z", "type": "INT"}
        ],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "Frame", "type": "INT", "range": "1-2"}
                ]
            },
            "script": {"actions": {"onRun": {
                "command": "echo",
                "args": ["{{ 10 // (Task.Param.Frame or Param.Z) }}"]
            }}}
        }]
    }"#;
    let job = create_default(template, &[("Z", "0")])
        .expect("a later and/or operand the run time never returns must not fail job creation");
    let args = job.steps[0].script.actions.on_run.args.as_ref().unwrap();
    let raws: Vec<&str> = args.iter().map(|a| a.raw()).collect();
    assert_eq!(raws, ["{{ 10 // (Task.Param.Frame or Param.Z) }}"]);
}

/// The `cond and A or B` idiom: the inner `and` returns its condition
/// only as `false`, which passes the outer `or` on, so the result is
/// `A`'s or `B`'s type — never `bool`. Regression test for the item-25
/// fix: merging the inner `and` to `unresolved[bool | float]` made
/// `openjd check` (template decode) reject both args ("Cannot use '*'
/// operator with bool | float and int", "Index must be an integer"),
/// though every run succeeds.
#[test]
fn boolop_cond_and_value_or_fallback_idiom_passes_check_and_create_job() {
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "BoolOp",
        "parameterDefinitions": [
            {"name": "Scale", "type": "FLOAT"},
            {"name": "Name", "type": "STRING"}
        ],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "Frame", "type": "INT", "range": "1-3"}
                ]
            },
            "script": {"actions": {"onRun": {
                "command": "echo",
                "args": [
                    "{{ (Task.Param.Frame > 1 and Param.Scale or 1.0) * 2 }}",
                    "{{ Param.Name[Task.Param.Frame > 1 and 1 or 0] }}"
                ]
            }}}
        }]
    }"#;
    let job = create_default(template, &[("Scale", "2.5"), ("Name", "ab")])
        .expect("`cond and A or B` must pass template validation and job creation");
    let args = job.steps[0].script.actions.on_run.args.as_ref().unwrap();
    let raws: Vec<&str> = args.iter().map(|a| a.raw()).collect();
    assert_eq!(
        raws,
        [
            "{{ (Task.Param.Frame > 1 and Param.Scale or 1.0) * 2 }}",
            "{{ Param.Name[Task.Param.Frame > 1 and 1 or 0] }}"
        ]
    );
}

// ══════════════════════════════════════════════════════════════
// Step-script and environment `let` bindings share one check path
// ══════════════════════════════════════════════════════════════

/// Every `let` scope job creation evaluates — step-level, step script,
/// step environment, job environment — goes through pass 8's own
/// evaluation helper: parsed under the caller's profile (as pass 8
/// parsed them — never the latest profile, which would accept syntax
/// pass 8 refused or vice versa after a crate upgrade), evaluated under
/// POSIX with the caller's budgets. A value-dependent failure is
/// reported at the binding's field path with pass 8's message, the
/// caret aligned to the full `name = expr` binding string.
fn let_template(script_let: &str, step_let: &str, step_env_let: &str, job_env_let: &str) -> String {
    let opt = |l: &str| {
        if l.is_empty() {
            String::new()
        } else {
            format!(r#""let": ["{l}"],"#)
        }
    };
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "jobEnvironments": [{{"name": "JobEnv", "script": {{
            {}
            "actions": {{"onEnter": {{"command": "echo"}}}}
        }}}}],
        "steps": [{{
            "name": "S",
            {}
            "stepEnvironments": [{{"name": "StepEnv", "script": {{
                {}
                "actions": {{"onEnter": {{"command": "echo"}}}}
            }}}}],
            "script": {{
                {}
                "actions": {{"onRun": {{"command": "echo"}}}}
            }}
        }}]
    }}"#,
        opt(job_env_let),
        opt(step_let),
        opt(step_env_let),
        opt(script_let),
    )
}

const DIV_LET: &str = "q = 1 / int(Param.X)";

/// The full diagnostic pass 8 and job creation report for a failing
/// `q = 1 / int(Param.X)` binding at `path`.
fn div_let_error(path: &str) -> String {
    named_div_let_error(path, 'q')
}

/// [`div_let_error`] for the same binding under a one-letter `name`
/// (same caret columns).
fn named_div_let_error(path: &str, name: char) -> String {
    format!(
        "{path}:\n\tInvalid expression in let binding '{name}': Division by zero\n  \
         {name} = 1 / int(Param.X)\n      ~~^~~~~~~~~~~~~~"
    )
}

#[test]
fn script_let_failure_reported_at_its_path_at_create_job() {
    assert_err_contains(
        create_default(&let_template(DIV_LET, "", "", ""), &[("X", "0")]),
        &[&div_let_error("steps[0] -> script -> let[0]")],
    );
}

#[test]
fn step_env_let_failure_reported_at_its_path_at_create_job() {
    assert_err_contains(
        create_default(&let_template("", "", DIV_LET, ""), &[("X", "0")]),
        &[&div_let_error(
            "steps[0] -> stepEnvironments[0] -> script -> let[0]",
        )],
    );
}

#[test]
fn job_env_let_failure_reported_at_its_path_at_create_job() {
    assert_err_contains(
        create_default(&let_template("", "", "", DIV_LET), &[("X", "0")]),
        &[&div_let_error("jobEnvironments[0] -> script -> let[0]")],
    );
}

#[test]
fn step_level_let_failure_reported_at_its_path_at_create_job() {
    assert_err_contains(
        create_default(&let_template("", DIV_LET, "", ""), &[("X", "0")]),
        &[&div_let_error("steps[0] -> let[0]")],
    );
}

#[test]
fn let_failures_in_every_scope_report_together_in_template_order() {
    // One failing binding per scope (distinct names: script and
    // step-environment bindings may not shadow the step's); all four
    // are reported in a single error, jobEnvironments first (pass 8's
    // order), then the step's `let`, script, and step environments.
    let template = let_template(
        "b = 1 / int(Param.X)",
        "a = 1 / int(Param.X)",
        "c = 1 / int(Param.X)",
        DIV_LET,
    );
    let msg =
        create_default(&template, &[("X", "0")]).expect_err("expected the let bindings to fail");
    let expected = [
        "Model validation error: 4 validation errors for JobTemplate".to_string(),
        div_let_error("jobEnvironments[0] -> script -> let[0]"),
        named_div_let_error("steps[0] -> let[0]", 'a'),
        named_div_let_error("steps[0] -> script -> let[0]", 'b'),
        named_div_let_error("steps[0] -> stepEnvironments[0] -> script -> let[0]", 'c'),
    ]
    .join("\n");
    assert_eq!(msg, expected);

    // Control: a non-zero divisor passes every scope.
    create_default(&template, &[("X", "2")]).expect("non-zero divisor must pass");
}

#[test]
fn failed_let_does_not_cascade_and_the_scope_keeps_checking() {
    // The failed binding is bound unresolved, as at pass 8: a later
    // binding using it evaluates (no "Undefined variable" cascade), and
    // the scope's other checks still run — the over-limit variable in
    // the same environment is reported alongside the let failure.
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "jobEnvironments": [{{
            "name": "Env",
            "variables": {{"FOO": "{}", "BAR": "{}"}},
            "script": {{
                "let": ["q = 1 / int(Param.X)", "r = q + 1"],
                "actions": {{"onEnter": {{"command": "echo"}}}}
            }}
        }}],
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
    }}"#,
        "{{ r }}", "{{ Param.X * 3000 }}"
    );
    let msg = create_default(&template, &[("X", "0")]).expect_err("expected failures");
    let expected = [
        "Model validation error: 2 validation errors for JobTemplate".to_string(),
        div_let_error("jobEnvironments[0] -> script -> let[0]"),
        "jobEnvironments[0] -> variables -> BAR:\n\tresolves to at least 3000 characters, \
         exceeding the maximum of 2048."
            .to_string(),
    ]
    .join("\n");
    assert_eq!(msg, expected);
}

#[test]
fn failed_step_level_let_still_checks_later_steps() {
    // A failed step-level binding leaves that step's host requirements
    // and parameter space unresolvable (skipped), but the step's own
    // carried-forward checks and every later step's still run.
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "steps": [
            {{
                "name": "A",
                "let": ["q = 1 / int(Param.X)"],
                "parameterSpace": {{"taskParameterDefinitions": [
                    {{"name": "F", "type": "INT", "range": "{}"}}
                ]}},
                "stepEnvironments": [{{"name": "E", "variables": {{"V": "{}"}}}}],
                "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
            }},
            {{
                "name": "B",
                "stepEnvironments": [{{"name": "E", "variables": {{"V": "{}"}}}}],
                "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
            }}
        ]
    }}"#,
        "1-{{ q }}", "{{ Param.X * 3000 }}", "{{ Param.X * 3000 }}"
    );
    let msg = create_default(&template, &[("X", "0")]).expect_err("expected failures");
    let over_var = "resolves to at least 3000 characters, exceeding the maximum of 2048.";
    let expected = [
        "Model validation error: 3 validation errors for JobTemplate".to_string(),
        div_let_error("steps[0] -> let[0]"),
        format!("steps[0] -> stepEnvironments[0] -> variables -> V:\n\t{over_var}"),
        format!("steps[1] -> stepEnvironments[0] -> variables -> V:\n\t{over_var}"),
    ]
    .join("\n");
    assert_eq!(msg, expected);
}

// ══════════════════════════════════════════════════════════════
// Whole-template aggregation — every carried-forward check failure
// across job environments, steps, and step environments is reported
// together, in pass 8's order
// ══════════════════════════════════════════════════════════════

#[test]
fn violations_across_steps_and_environments_are_reported_together() {
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "jobEnvironments": [
            {{"name": "J0", "variables": {{"V": "{x}"}}}},
            {{"name": "J1", "script": {{"actions": {{"onEnter": {{"command": "echo", "args": ["{x}"]}}}}}}}}
        ],
        "steps": [
            {{
                "name": "S0",
                "stepEnvironments": [{{"name": "E", "variables": {{"V": "{x}"}}}}],
                "script": {{"actions": {{"onRun": {{"command": "echo", "args": ["{x}", "ok", "{x}"]}}}}}}
            }},
            {{"name": "S1", "script": {{"actions": {{"onRun": {{"command": "{x}"}}}}}}}}
        ]
    }}"#,
        x = "{{ Param.X * 3000 }}"
    );
    let msg = create_with_limits(&template, &[("X", "A")], arg_cap(100))
        .expect_err("expected every violation to be reported");
    let over_arg = "resolves to at least 3000 characters, exceeding the maximum of 100.";
    let over_var = "resolves to at least 3000 characters, exceeding the maximum of 2048.";
    let expected = [
        "Model validation error: 6 validation errors for JobTemplate".to_string(),
        format!("jobEnvironments[0] -> variables -> V:\n\t{over_var}"),
        format!("jobEnvironments[1] -> script -> actions -> onEnter -> args[0]:\n\t{over_arg}"),
        format!("steps[0] -> script -> actions -> onRun -> args[0]:\n\t{over_arg}"),
        format!("steps[0] -> script -> actions -> onRun -> args[2]:\n\t{over_arg}"),
        format!("steps[0] -> stepEnvironments[0] -> variables -> V:\n\t{over_var}"),
        format!("steps[1] -> script -> actions -> onRun -> command:\n\t{over_arg}"),
    ]
    .join("\n");
    assert_eq!(msg, expected);
}

#[test]
fn resolution_failure_aborts_alone_ahead_of_check_failures() {
    // Host requirements are resolved for real: a step whose amount
    // cannot resolve is uninstantiable, so job creation stops there and
    // reports that failure alone — check failures accumulated so far
    // (the job environment's) are not reported with it.
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR", "FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "X", "type": "STRING"}}],
        "jobEnvironments": [{{"name": "J", "variables": {{"V": "{}"}}}}],
        "steps": [{{
            "name": "S",
            "hostRequirements": {{"amounts": [{{"name": "amount.worker.vcpu", "min": "{}"}}]}},
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#,
        "{{ Param.X * 3000 }}", "{{ Param.X }}"
    );
    let msg = create_default(&template, &[("X", "nope")]).expect_err("expected failure");
    // Exactly this one error: no `jobEnvironments` entry alongside it.
    assert_eq!(
        msg,
        "Format string error: hostRequirements amount min: Cannot coerce string to float?\n  \
         Param.X\n  ~~~~~~^"
    );
}

// ══════════════════════════════════════════════════════════════
// Template-scope numeric/enum action fields — `timeout`,
// `cancelation.notifyPeriodInSeconds`, deferred cancelation `mode`
// (FEATURE_BUNDLE_1): re-checked with the parameters bound
// ══════════════════════════════════════════════════════════════

fn timing_step_template(action_fields: &str) -> String {
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR", "FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [
            {{"name": "T", "type": "INT", "default": 10}},
            {{"name": "N", "type": "INT", "default": 30}},
            {{"name": "M", "type": "STRING", "default": "TERMINATE"}}
        ],
        "steps": [{{
            "name": "S",
            "let": ["t2 = Param.T * 2"],
            "script": {{"actions": {{"onRun": {{"command": "echo", {action_fields}}}}}}}
        }}]
    }}"#
    )
}

#[test]
fn step_timeout_from_param_fails_at_create_job() {
    // Pass 8 sees Param.T unresolved; T = 0 is only decidable here.
    let t = timing_step_template(r#""timeout": "{{ Param.T }}""#);
    assert_err_contains(
        create_default(&t, &[("T", "0")]),
        &["steps[0] -> script -> actions -> onRun -> timeout:\n\ttimeout must be > 0."],
    );
    create_default(&t, &[("T", "5")]).expect("positive timeout must pass");
}

#[test]
fn step_timeout_from_step_level_let_fails_at_create_job() {
    // `timeout` resolves in template scope, which includes the step's
    // `let` bindings — evaluated with the bound parameter here.
    let t = timing_step_template(r#""timeout": "{{ t2 - 10 }}""#);
    assert_err_contains(
        create_default(&t, &[("T", "5")]),
        &["steps[0] -> script -> actions -> onRun -> timeout:\n\ttimeout must be > 0."],
    );
    create_default(&t, &[("T", "6")]).expect("positive timeout must pass");
}

#[test]
fn step_notify_period_from_param_fails_at_create_job() {
    let t = timing_step_template(
        r#""cancelation": {"mode": "NOTIFY_THEN_TERMINATE", "notifyPeriodInSeconds": "{{ Param.N }}"}"#,
    );
    assert_err_contains(
        create_default(&t, &[("N", "601")]),
        &["steps[0] -> script -> actions -> onRun -> cancelation:\n\tnotifyPeriodInSeconds must not exceed 600."],
    );
    assert_err_contains(
        create_default(&t, &[("N", "0")]),
        &["steps[0] -> script -> actions -> onRun -> cancelation:\n\tnotifyPeriodInSeconds must be > 0."],
    );
    create_default(&t, &[("N", "600")]).expect("in-range period must pass");
}

#[test]
fn step_deferred_cancelation_mode_from_param_fails_at_create_job() {
    let t = timing_step_template(r#""cancelation": {"mode": "{{ Param.M }}"}"#);
    assert_err_contains(
        create_default(&t, &[("M", "KILL")]),
        &["steps[0] -> script -> actions -> onRun -> cancelation:\n\tmode must resolve to TERMINATE or NOTIFY_THEN_TERMINATE, got 'KILL'."],
    );
    create_default(&t, &[("M", "NOTIFY_THEN_TERMINATE")]).expect("valid mode must pass");
}

#[test]
fn env_action_timing_fields_from_param_fail_at_create_job() {
    // onEnter/onExit of a job environment (job template scope) and of a
    // step environment (step template scope, with the step's `let`),
    // all reported together.
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR", "FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [
            {"name": "T", "type": "INT"},
            {"name": "M", "type": "STRING"}
        ],
        "jobEnvironments": [{"name": "J", "script": {"actions": {
            "onEnter": {"command": "echo", "timeout": "{{ Param.T }}"},
            "onExit": {"command": "echo", "cancelation": {"mode": "{{ Param.M }}", "notifyPeriodInSeconds": "{{ Param.T }}"}}
        }}}],
        "steps": [{
            "name": "S",
            "let": ["t = Param.T - 1"],
            "stepEnvironments": [{"name": "E", "script": {"actions": {
                "onEnter": {"command": "echo", "timeout": "{{ t }}"}
            }}}],
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    let msg = create_default(template, &[("T", "0"), ("M", "KILL")])
        .expect_err("expected the timing fields to fail");
    let expected = [
        "Model validation error: 4 validation errors for JobTemplate",
        "jobEnvironments[0] -> script -> actions -> onEnter -> timeout:\n\ttimeout must be > 0.",
        "jobEnvironments[0] -> script -> actions -> onExit -> cancelation:\n\tmode must resolve to TERMINATE or NOTIFY_THEN_TERMINATE, got 'KILL'.",
        "jobEnvironments[0] -> script -> actions -> onExit -> cancelation:\n\tnotifyPeriodInSeconds must be > 0.",
        "steps[0] -> stepEnvironments[0] -> script -> actions -> onEnter -> timeout:\n\ttimeout must be > 0.",
    ]
    .join("\n");
    assert_eq!(msg, expected);
    create_default(template, &[("T", "2"), ("M", "TERMINATE")]).expect("valid values must pass");
}

#[test]
fn wrap_hook_timeout_from_param_fails_at_create_job() {
    // Wrap hooks resolve `timeout` with the WrappedAction.* scope
    // seeded (unresolved here): a forwarded `WrappedAction.Timeout`
    // passes, a parameter-dependent value is checked.
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["WRAP_ACTIONS", "EXPR", "FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{"name": "T", "type": "INT"}],
        "jobEnvironments": [{"name": "W", "script": {"actions": {
            "onWrapEnvEnter": {"command": "echo", "timeout": "{{ WrappedAction.Timeout }}"},
            "onWrapTaskRun": {"command": "echo", "timeout": "{{ Param.T }}"},
            "onWrapEnvExit": {"command": "echo"}
        }}}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
    }"#;
    assert_err_contains(
        create_default(template, &[("T", "0")]),
        &["jobEnvironments[0] -> script -> actions -> onWrapTaskRun -> timeout:\n\ttimeout must be > 0."],
    );
    create_default(template, &[("T", "3")]).expect("positive timeout must pass");
}

// ══════════════════════════════════════════════════════════════
// Resolution failures keep their ExpressionError
// ══════════════════════════════════════════════════════════════

/// Create a job from `template` with `Param.N = 0` and return the error.
fn create_with_zero_n(template: &str) -> openjd_model::ModelError {
    create_with_zero_n_supporting(template, &["EXPR", "FEATURE_BUNDLE_1"])
}

/// [`create_with_zero_n`] with `supported` as the supported extensions.
fn create_with_zero_n_supporting(template: &str, supported: &[&str]) -> openjd_model::ModelError {
    let jt = decode_job_template(
        yaml_val(template),
        Some(supported),
        &CallerLimits::default(),
    )
    .expect("template passes validation");
    let input: std::collections::HashMap<String, openjd_expr::ExprValue> =
        [("N".to_string(), openjd_expr::ExprValue::Int(0))].into();
    let root = tempfile::TempDir::new().unwrap();
    let dir = root.path().to_str().unwrap();
    let processed = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions::new(dir, dir),
    )
    .unwrap();
    create_job(&jt, &[], &processed, &jt.default_validation_context()).unwrap_err()
}

/// Assert `err` is a `FormatStringError` whose `source` field, and
/// `std::error::Error::source()`, both carry a division-by-zero
/// `ExpressionError`.
fn assert_division_by_zero_source(err: &openjd_model::ModelError) {
    let openjd_model::ModelError::FormatStringError {
        source: Some(source),
        ..
    } = err
    else {
        panic!("expected FormatStringError with a source, got {err:?}");
    };
    assert!(
        matches!(
            source.kind(),
            openjd_expr::ExpressionErrorKind::DivisionByZero { .. }
        ),
        "{source:?}"
    );
    let dyn_source = std::error::Error::source(err).expect("Error::source() is Some");
    let expr_err = dyn_source
        .downcast_ref::<openjd_expr::ExpressionError>()
        .expect("Error::source() is the ExpressionError");
    assert!(std::ptr::eq(expr_err, source));
}

/// A step template whose `hostRequirements` is `host_requirements`.
fn host_requirements_template(host_requirements: &str) -> String {
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR", "FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "N", "type": "INT"}}],
        "steps": [{{
            "name": "S",
            "hostRequirements": {host_requirements},
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#
    )
}

#[test]
fn job_name_resolution_failure_keeps_expression_error() {
    // Division by a parameter is value-dependent, so template validation
    // accepts it; create_job reports the division by zero, and the error
    // keeps the ExpressionError so callers can match on its kind.
    let err = create_with_zero_n(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "{{ 10 // Param.N }}",
        "parameterDefinitions": [{"name": "N", "type": "INT"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
    }"#,
    );
    assert_division_by_zero_source(&err);
    assert_eq!(
        err.to_string(),
        "Format string error: Failed to resolve job name: Division by zero\n  \
         10 // Param.N\n  ~~~^~~~~~~~~~"
    );
}

#[test]
fn amount_min_resolution_failure_keeps_expression_error() {
    let err = create_with_zero_n(&host_requirements_template(
        r#"{"amounts": [{"name": "amount.worker.vcpu", "min": "{{ 10 // Param.N }}"}]}"#,
    ));
    assert_division_by_zero_source(&err);
    assert!(
        err.to_string()
            .starts_with("Format string error: hostRequirements amount min: Division by zero"),
        "{err}"
    );
}

#[test]
fn amount_name_resolution_failure_keeps_expression_error() {
    let err = create_with_zero_n(&host_requirements_template(
        r#"{"amounts": [{"name": "amount.custom.n{{ 10 // Param.N }}", "min": 1}]}"#,
    ));
    assert_division_by_zero_source(&err);
    assert!(
        err.to_string()
            .starts_with("Format string error: hostRequirements amount name: Division by zero"),
        "{err}"
    );
}

#[test]
fn attribute_value_resolution_failure_keeps_expression_error() {
    let err = create_with_zero_n(&host_requirements_template(
        r#"{"attributes": [{"name": "attr.worker.os.family", "anyOf": ["v{{ 10 // Param.N }}"]}]}"#,
    ));
    assert_division_by_zero_source(&err);
    assert!(
        err.to_string()
            .starts_with("Format string error: Division by zero"),
        "{err}"
    );
}

#[test]
fn attribute_name_resolution_failure_keeps_expression_error() {
    let err = create_with_zero_n(&host_requirements_template(
        r#"{"attributes": [{"name": "attr.custom.n{{ 10 // Param.N }}", "anyOf": ["a"]}]}"#,
    ));
    assert_division_by_zero_source(&err);
    assert!(
        err.to_string()
            .starts_with("Format string error: hostRequirements attribute name: Division by zero"),
        "{err}"
    );
}

#[test]
fn attribute_values_expression_resolution_failure_keeps_expression_error() {
    // With ENV_PARAMS, `anyOf` may be one `list[string]?` expression; its
    // resolution failure keeps the ExpressionError like a list item's.
    let err = create_with_zero_n_supporting(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR", "ENV_PARAMS", "FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{"name": "N", "type": "INT"}],
        "steps": [{
            "name": "S",
            "hostRequirements": {"attributes": [
                {"name": "attr.worker.os.family", "anyOf": "{{ ['v' + string(10 // Param.N)] }}"}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &["EXPR", "ENV_PARAMS", "FEATURE_BUNDLE_1"],
    );
    assert_division_by_zero_source(&err);
    assert_eq!(
        err.to_string(),
        "Format string error: steps[0] -> hostRequirements -> attributes[0] -> anyOf: \
         Division by zero\n  ['v' + string(10 // Param.N)]\n                ~~~^~~~~~~~~~"
    );
}
