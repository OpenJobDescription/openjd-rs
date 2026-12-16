// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Tests for CallerLimits — caller-imposed limits on job templates.

use openjd_model::{
    create_job, decode_job_template, preprocess_job_parameters, CallerLimits, PathParameterOptions,
};

use crate::env_params_common::{self, table, template_ctx};

fn yaml_val(s: &str) -> serde_json::Value {
    serde_saphyr::from_str(s).unwrap()
}

fn test_tmp_dir() -> &'static str {
    if cfg!(windows) {
        "C:\\tmp"
    } else {
        "/tmp"
    }
}

fn minimal_template(steps: usize) -> String {
    let steps_json: Vec<String> = (0..steps)
        .map(|i| {
            format!(
                r#"{{"name": "step{i}", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}"#
            )
        })
        .collect();
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{}]
    }}"#,
        steps_json.join(", ")
    )
}

fn template_with_envs(job_envs: usize, step_envs: usize) -> String {
    let job_env_list: Vec<String> = (0..job_envs)
        .map(|i| {
            format!(
                r#"{{"name": "JobEnv{i}", "script": {{"actions": {{"onEnter": {{"command": "echo"}}}}}}}}"#
            )
        })
        .collect();
    let step_env_list: Vec<String> = (0..step_envs)
        .map(|i| {
            format!(
                r#"{{"name": "StepEnv{i}", "script": {{"actions": {{"onEnter": {{"command": "echo"}}}}}}}}"#
            )
        })
        .collect();
    let step_envs_field = if step_envs > 0 {
        format!(r#", "stepEnvironments": [{}]"#, step_env_list.join(", "))
    } else {
        String::new()
    };
    let job_envs_field = if job_envs > 0 {
        format!(r#", "jobEnvironments": [{}]"#, job_env_list.join(", "))
    } else {
        String::new()
    };
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}{step_envs_field}}}]
        {job_envs_field}
    }}"#
    )
}

fn template_with_param_space(range_size: usize) -> String {
    let range: Vec<String> = (0..range_size).map(|i| i.to_string()).collect();
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{{
            "name": "S",
            "parameterSpace": {{
                "taskParameterDefinitions": [
                    {{"name": "Frame", "type": "INT", "range": [{}]}}
                ]
            }},
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#,
        range.join(", ")
    )
}

fn template_with_two_steps_param_spaces(range1: usize, range2: usize) -> String {
    let r1: Vec<String> = (0..range1).map(|i| i.to_string()).collect();
    let r2: Vec<String> = (0..range2).map(|i| i.to_string()).collect();
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [
            {{
                "name": "S1",
                "parameterSpace": {{
                    "taskParameterDefinitions": [
                        {{"name": "Frame", "type": "INT", "range": [{}]}}
                    ]
                }},
                "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
            }},
            {{
                "name": "S2",
                "parameterSpace": {{
                    "taskParameterDefinitions": [
                        {{"name": "Frame", "type": "INT", "range": [{}]}}
                    ]
                }},
                "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
            }}
        ]
    }}"#,
        r1.join(", "),
        r2.join(", ")
    )
}

// ══════════════════════════════════════════════════════════════
// max_step_count
// ══════════════════════════════════════════════════════════════

#[test]
fn max_step_count_within_limit() {
    let limits = CallerLimits {
        max_step_count: Some(3),
        ..Default::default()
    };
    let v = yaml_val(&minimal_template(3));
    let result = decode_job_template(v, None, &limits);
    assert!(
        result.is_ok(),
        "3 steps within limit of 3: {:?}",
        result.err()
    );
}

#[test]
fn max_step_count_exceeded() {
    let limits = CallerLimits {
        max_step_count: Some(2),
        ..Default::default()
    };
    let v = yaml_val(&minimal_template(3));
    let err = decode_job_template(v, None, &limits).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("exceeds caller limit of 2 steps"),
        "Expected step count error, got: {msg}"
    );
}

#[test]
fn max_step_count_none_means_no_limit() {
    let limits = CallerLimits::default();
    let v = yaml_val(&minimal_template(5));
    let result = decode_job_template(v, None, &limits);
    assert!(result.is_ok(), "No limit set: {:?}", result.err());
}

#[test]
fn decode_job_template_without_limits_still_works() {
    let v = yaml_val(&minimal_template(5));
    let result = decode_job_template(v, None, &CallerLimits::default());
    assert!(
        result.is_ok(),
        "Original API still works: {:?}",
        result.err()
    );
}

// ══════════════════════════════════════════════════════════════
// max_env_count
// ══════════════════════════════════════════════════════════════

#[test]
fn max_env_count_within_limit() {
    let limits = CallerLimits {
        max_env_count: Some(5),
        ..Default::default()
    };
    // 2 job envs + 2 step envs = 4 total
    let v = yaml_val(&template_with_envs(2, 2));
    let result = decode_job_template(v, None, &limits);
    assert!(
        result.is_ok(),
        "4 envs within limit of 5: {:?}",
        result.err()
    );
}

#[test]
fn max_env_count_exceeded() {
    let limits = CallerLimits {
        max_env_count: Some(3),
        ..Default::default()
    };
    // 2 job envs + 2 step envs = 4 total
    let v = yaml_val(&template_with_envs(2, 2));
    let err = decode_job_template(v, None, &limits).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("total environments (4) exceeds caller limit of 3"),
        "Expected env count error, got: {msg}"
    );
}

#[test]
fn max_env_count_counts_job_and_step_envs_together() {
    let limits = CallerLimits {
        max_env_count: Some(4),
        ..Default::default()
    };
    // Exactly 4 total (2 + 2) — should pass
    let v = yaml_val(&template_with_envs(2, 2));
    let result = decode_job_template(v, None, &limits);
    assert!(result.is_ok(), "Exactly at limit: {:?}", result.err());
}

#[test]
fn max_env_count_counts_same_named_step_envs_separately() {
    let limits = CallerLimits {
        max_env_count: Some(2),
        ..Default::default()
    };
    // 1 job env + 2 steps each with a step env named "StepEnv" = 3 environments, 2 distinct names.
    // The limit is on environments, not on distinct names (issue #380).
    let v = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Foo",
        "jobEnvironments": [{"name": "JobEnv", "script": {"actions": {"onEnter": {"command": "foo"}}}}],
        "steps": [
            {"name": "A", "script": {"actions": {"onRun": {"command": "foo"}}},
             "stepEnvironments": [{"name": "StepEnv", "script": {"actions": {"onEnter": {"command": "foo"}}}}]},
            {"name": "B", "script": {"actions": {"onRun": {"command": "foo"}}},
             "stepEnvironments": [{"name": "StepEnv", "script": {"actions": {"onEnter": {"command": "foo"}}}}]}
        ]
    }"#,
    );
    let err = decode_job_template(v, None, &limits).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("total environments (3) exceeds caller limit of 2"),
        "Expected env count error, got: {msg}"
    );
}

// ══════════════════════════════════════════════════════════════
// max_task_count (checked in create_job)
// ══════════════════════════════════════════════════════════════

#[test]
fn max_task_count_within_limit() {
    let limits = CallerLimits {
        max_task_count: Some(100),
        ..Default::default()
    };
    let v = yaml_val(&template_with_param_space(50));
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let result = create_job(
        &jt,
        &[],
        &params,
        &jt.default_validation_context()
            .with_caller_limits(limits.clone()),
    );
    assert!(
        result.is_ok(),
        "50 tasks within limit of 100: {:?}",
        result.err()
    );
}

#[test]
fn max_task_count_exceeded_single_step() {
    let limits = CallerLimits {
        max_task_count: Some(10),
        ..Default::default()
    };
    let v = yaml_val(&template_with_param_space(20));
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let err = create_job(
        &jt,
        &[],
        &params,
        &jt.default_validation_context()
            .with_caller_limits(limits.clone()),
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("Total task count (20) exceeds caller limit of 10"),
        "Expected task count error, got: {msg}"
    );
}

#[test]
fn max_task_count_exceeded_across_steps() {
    let limits = CallerLimits {
        max_task_count: Some(15),
        ..Default::default()
    };
    // 10 + 10 = 20 total tasks
    let v = yaml_val(&template_with_two_steps_param_spaces(10, 10));
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let err = create_job(
        &jt,
        &[],
        &params,
        &jt.default_validation_context()
            .with_caller_limits(limits.clone()),
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("Total task count (20) exceeds caller limit of 15"),
        "Expected task count error, got: {msg}"
    );
}

#[test]
fn max_task_count_none_means_no_limit() {
    let limits = CallerLimits::default();
    let v = yaml_val(&template_with_param_space(100));
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let result = create_job(
        &jt,
        &[],
        &params,
        &jt.default_validation_context()
            .with_caller_limits(limits.clone()),
    );
    assert!(result.is_ok(), "No limit set: {:?}", result.err());
}

#[test]
fn max_task_count_step_without_param_space_counts_as_one() {
    let limits = CallerLimits {
        max_task_count: Some(5),
        ..Default::default()
    };
    // 3 steps with no parameter space = 3 tasks total
    let v = yaml_val(&minimal_template(3));
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let result = create_job(
        &jt,
        &[],
        &params,
        &jt.default_validation_context()
            .with_caller_limits(limits.clone()),
    );
    assert!(
        result.is_ok(),
        "3 tasks within limit of 5: {:?}",
        result.err()
    );
}

// ══════════════════════════════════════════════════════════════
// max_task_count counts actual tasks, not chunks
// ══════════════════════════════════════════════════════════════

#[test]
fn max_task_count_counts_tasks_not_chunks() {
    // 100 tasks chunked into 1 chunk (defaultTaskCount=100).
    // The iterator would report len()=1 with default chunking,
    // but the actual task count is 100 and should exceed a limit of 50.
    let limits = CallerLimits {
        max_task_count: Some(50),
        ..Default::default()
    };
    let range: Vec<String> = (0..100).map(|i| i.to_string()).collect();
    let tmpl = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": ["TASK_CHUNKING"],
        "steps": [{{
            "name": "S",
            "parameterSpace": {{
                "taskParameterDefinitions": [
                    {{"name": "Frame", "type": "CHUNK[INT]", "range": [{}],
                      "chunks": {{"defaultTaskCount": 100, "rangeConstraint": "CONTIGUOUS"}}}}
                ]
            }},
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#,
        range.join(", ")
    );
    let v = yaml_val(&tmpl);
    let jt = decode_job_template(v, Some(&["TASK_CHUNKING"]), &CallerLimits::default()).unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let err = create_job(
        &jt,
        &[],
        &params,
        &jt.default_validation_context()
            .with_caller_limits(limits.clone()),
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("Total task count (100) exceeds caller limit of 50"),
        "Should count 100 tasks, not 1 chunk. Got: {msg}"
    );
}

// ══════════════════════════════════════════════════════════════
// max_task_count with more tasks than a 32-bit usize can count
// ══════════════════════════════════════════════════════════════

/// `create_job` for one `CHUNK[INT]` step over the range expression
/// `range` (text, so nothing lists its values) under `max_task_count`.
fn create_chunked_job_with_limit(range: &str, max_task_count: u64) -> Result<(), String> {
    let tmpl = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": ["TASK_CHUNKING"],
        "steps": [{{
            "name": "S",
            "parameterSpace": {{
                "taskParameterDefinitions": [
                    {{"name": "Frame", "type": "CHUNK[INT]", "range": "{range}",
                      "chunks": {{"defaultTaskCount": 1000000000, "rangeConstraint": "CONTIGUOUS"}}}}
                ]
            }},
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#
    );
    let jt = decode_job_template(
        yaml_val(&tmpl),
        Some(&["TASK_CHUNKING"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let limits = CallerLimits {
        max_task_count: Some(max_task_count),
        ..Default::default()
    };
    create_job(
        &jt,
        &[],
        &params,
        &jt.default_validation_context().with_caller_limits(limits),
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[test]
fn max_task_count_counts_beyond_2_pow_32() {
    // A 32-bit usize count reported 705032704 for 5e9 tasks and 0 for
    // 2^32, which passed this limit. The count is a u64 on every target.
    assert_eq!(
        create_chunked_job_with_limit("1-5000000000", 1_000_000),
        Err(
            "Model validation error: 1 validation error for Template\nTemplate: \
             Total task count (5000000000) exceeds caller limit of 1000000."
                .to_string()
        )
    );
    assert_eq!(
        create_chunked_job_with_limit("1-4294967296", 1_000_000),
        Err(
            "Model validation error: 1 validation error for Template\nTemplate: \
             Total task count (4294967296) exceeds caller limit of 1000000."
                .to_string()
        )
    );
    // The limit is inclusive.
    assert_eq!(
        create_chunked_job_with_limit("1-5000000000", 5_000_000_000),
        Ok(())
    );
    assert_eq!(
        create_chunked_job_with_limit("1-5000000000", 4_999_999_999),
        Err(
            "Model validation error: 1 validation error for Template\nTemplate: \
             Total task count (5000000000) exceeds caller limit of 4999999999."
                .to_string()
        )
    );
}

#[test]
fn max_task_count_total_is_exact_beyond_u64() {
    // Two steps of (2^63 - 1) * 2 tasks each: the total, 2^65 - 4, is past
    // u64::MAX, so a saturating u64 total would equal a u64::MAX limit and
    // pass it.
    let step = |name: &str| {
        format!(
            r#"{{"name": "{name}",
              "parameterSpace": {{"taskParameterDefinitions": [
                {{"name": "A", "type": "INT", "range": "1-9223372036854775807"}},
                {{"name": "B", "type": "INT", "range": [1, 2]}}]}},
              "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}"#
        )
    };
    let tmpl = format!(
        r#"{{"specificationVersion": "jobtemplate-2023-09", "name": "Test",
            "steps": [{}, {}]}}"#,
        step("S1"),
        step("S2")
    );
    let jt = decode_job_template(yaml_val(&tmpl), None, &CallerLimits::default()).unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let limits = CallerLimits {
        max_task_count: Some(u64::MAX),
        ..Default::default()
    };
    let err = create_job(
        &jt,
        &[],
        &params,
        &jt.default_validation_context().with_caller_limits(limits),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Model validation error: 1 validation error for Template\nTemplate: \
         Total task count (36893488147419103228) exceeds caller limit of 18446744073709551615."
    );
}

// ══════════════════════════════════════════════════════════════
// max_template_size (checked in document_string_to_object)
// ══════════════════════════════════════════════════════════════

#[test]
fn max_template_size_within_limit() {
    use openjd_model::template::parse::{document_string_to_object, DocumentType};
    let doc = r#"{"specificationVersion": "jobtemplate-2023-09", "name": "T", "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]}"#;
    let limits = CallerLimits {
        max_template_size: Some(10000),
        ..Default::default()
    };
    let result = document_string_to_object(doc, DocumentType::Json, &limits);
    assert!(result.is_ok(), "Within limit: {:?}", result.err());
}

#[test]
fn max_template_size_exceeded() {
    use openjd_model::template::parse::{document_string_to_object, DocumentType};
    let doc = r#"{"specificationVersion": "jobtemplate-2023-09", "name": "T", "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]}"#;
    let limits = CallerLimits {
        max_template_size: Some(10),
        ..Default::default()
    };
    let err = document_string_to_object(doc, DocumentType::Json, &limits).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("exceeds caller limit of 10 bytes"),
        "Expected template size error, got: {msg}"
    );
}

// ══════════════════════════════════════════════════════════════
// max_step_script_size (checked in create_job)
// ══════════════════════════════════════════════════════════════

#[test]
fn max_step_script_size_within_limit() {
    let limits = CallerLimits {
        max_step_script_size: Some(100_000),
        ..Default::default()
    };
    let v = yaml_val(&minimal_template(1));
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let result = create_job(
        &jt,
        &[],
        &params,
        &jt.default_validation_context()
            .with_caller_limits(limits.clone()),
    );
    assert!(result.is_ok(), "Within limit: {:?}", result.err());
}

#[test]
fn max_step_script_size_exceeded() {
    let limits = CallerLimits {
        max_step_script_size: Some(1), // impossibly small
        ..Default::default()
    };
    let v = yaml_val(&minimal_template(1));
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let err = create_job(
        &jt,
        &[],
        &params,
        &jt.default_validation_context()
            .with_caller_limits(limits.clone()),
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("script size") && msg.contains("exceeds caller limit of 1 bytes"),
        "Expected step script size error, got: {msg}"
    );
}

// ══════════════════════════════════════════════════════════════
// max_environment_size (checked in create_job)
// ══════════════════════════════════════════════════════════════

#[test]
fn max_environment_size_within_limit() {
    let limits = CallerLimits {
        max_environment_size: Some(100_000),
        ..Default::default()
    };
    let v = yaml_val(&template_with_envs(1, 0));
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let result = create_job(
        &jt,
        &[],
        &params,
        &jt.default_validation_context()
            .with_caller_limits(limits.clone()),
    );
    assert!(result.is_ok(), "Within limit: {:?}", result.err());
}

#[test]
fn max_environment_size_exceeded() {
    let limits = CallerLimits {
        max_environment_size: Some(1), // impossibly small
        ..Default::default()
    };
    let v = yaml_val(&template_with_envs(1, 0));
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let err = create_job(
        &jt,
        &[],
        &params,
        &jt.default_validation_context()
            .with_caller_limits(limits.clone()),
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("Environment") && msg.contains("exceeds caller limit of 1 bytes"),
        "Expected environment size error, got: {msg}"
    );
}

/// An attached Environment is an Environment of the Job, so its size is
/// held to the limit too, and a Job Environment that fits does not hide it.
/// The message names it with its document, since an attached Environment
/// and a Job Environment can share a name.
#[test]
fn max_environment_size_counts_attached_environments() {
    let jt = "specificationVersion: jobtemplate-2023-09\nname: J\njobEnvironments:\n- {name: \
              Own, variables: {V: v}}\nsteps:\n- name: S\n  script: {actions: {onRun: \
              {command: x}}}\n";
    let big = format!(
        "specificationVersion: environment-2023-09\nenvironment: {{name: Big, variables: {{V: \
         {}}}}}\n",
        "x".repeat(500)
    );
    let s = env_params_common::attached(jt, &[&big], &[]);
    let with = |max: usize| {
        s.create_with(&template_ctx(&s.jt).with_caller_limits(CallerLimits {
            max_environment_size: Some(max),
            ..Default::default()
        }))
        .map(|_| ())
        .map_err(|e| e.to_string())
    };
    let message = with(400).unwrap_err();
    assert!(
        message.starts_with(
            "Model validation error: 1 validation error for Template\nTemplate: Environment \
             'Big' (EnvironmentTemplate[0]) size ("
        ) && message.ends_with("bytes) exceeds caller limit of 400 bytes."),
        "{message}"
    );
    assert_eq!(with(100_000), Ok(()));
}

/// The Environment size message names an attached Environment with its own
/// document, and a Job Environment, behind the attachments, with none.
#[test]
fn max_environment_size_names_each_environments_document() {
    let small = "specificationVersion: environment-2023-09\nenvironment: {name: Small, \
                 variables: {V: v}}\n";
    let big_env = format!("{{name: Big, variables: {{V: {}}}}}", "x".repeat(500));
    let big = format!("specificationVersion: environment-2023-09\nenvironment: {big_env}\n");
    let plain = "specificationVersion: jobtemplate-2023-09\nname: J\nsteps:\n- name: S\n  \
                 script: {actions: {onRun: {command: x}}}\n";
    let own = format!(
        "specificationVersion: jobtemplate-2023-09\nname: J\njobEnvironments:\n- \
         {big_env}\nsteps:\n- name: S\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
    );
    // The Job Template, the attachments, the index of `Big` among the
    // Job's Environments, and how the message names it.
    let rows: [(&str, &[&str], usize, &str); 2] = [
        (&own, &[small], 1, "'Big'"),
        (plain, &[small, &big], 1, "'Big' (EnvironmentTemplate[1])"),
    ];
    for (jt, envs, index, name) in rows {
        let s = env_params_common::attached(jt, envs, &[]);
        let job = s.create_with(&template_ctx(&s.jt)).unwrap();
        let size = serde_json::to_string(&job.job_environments.unwrap()[index])
            .unwrap()
            .len();
        let message = s
            .create_with(&template_ctx(&s.jt).with_caller_limits(CallerLimits {
                max_environment_size: Some(400),
                ..Default::default()
            }))
            .unwrap_err()
            .to_string();
        assert_eq!(
            message,
            format!(
                "Model validation error: 1 validation error for Template\nTemplate: Environment \
                 {name} size ({size} bytes) exceeds caller limit of 400 bytes."
            )
        );
    }
}

// ══════════════════════════════════════════════════════════════
// CallerLimits defaults
// ══════════════════════════════════════════════════════════════

#[test]
fn caller_limits_default_is_all_none() {
    let limits = CallerLimits::default();
    assert!(limits.max_step_count.is_none());
    assert!(limits.max_env_count.is_none());
    assert!(limits.max_step_environment_entries.is_none());
    assert!(limits.max_task_count.is_none());
    assert!(limits.max_step_script_size.is_none());
    assert!(limits.max_environment_size.is_none());
    assert!(limits.max_template_size.is_none());
}

// ══════════════════════════════════════════════════════════════
// Combined limits
// ══════════════════════════════════════════════════════════════

#[test]
fn multiple_caller_limits_all_checked() {
    let limits = CallerLimits {
        max_step_count: Some(1),
        max_env_count: Some(0),
        ..Default::default()
    };
    // 2 steps + 1 env — both limits exceeded
    let v = yaml_val(&template_with_envs(1, 0));
    // This template has 1 step and 1 job env — step count is fine (1), but env count (1) > 0
    let err = decode_job_template(v, None, &limits).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("total environments (1) exceeds caller limit of 0"),
        "Expected env count error, got: {msg}"
    );
}

// ══════════════════════════════════════════════════════════════
// max_step_environment_entries
// ══════════════════════════════════════════════════════════════

/// The extension allowlist for the `ENV_PARAMS` templates below.
const ENV_PARAMS: &[&str] = &["EXPR", "ENV_PARAMS"];

/// A template whose Steps are `steps`, each a name and its `dependencies`
/// entries (JSON objects; no `dependencies` when there are none), listing
/// the `EXPR` and `ENV_PARAMS` extensions when `env_params` is set.
fn template_with_steps(steps: &[(&str, &[&str])], env_params: bool) -> serde_json::Value {
    let steps: Vec<String> = steps
        .iter()
        .map(|(name, entries)| {
            let deps = if entries.is_empty() {
                String::new()
            } else {
                format!(r#""dependencies": [{}], "#, entries.join(", "))
            };
            format!(
                r#"{{"name": "{name}", {deps}"script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}"#
            )
        })
        .collect();
    let extensions = if env_params {
        r#""extensions": ["EXPR", "ENV_PARAMS"], "#
    } else {
        ""
    };
    yaml_val(&format!(
        r#"{{"specificationVersion": "jobtemplate-2023-09", {extensions}"name": "Test", "steps": [{}]}}"#,
        steps.join(", ")
    ))
}

/// An `ENV_PARAMS` template whose Step `B` has the given `dependencies`
/// entries (each a JSON object) and whose Step `A` has none.
fn template_with_dependencies(entries: &[&str]) -> serde_json::Value {
    template_with_steps(&[("A", &[]), ("B", entries)], true)
}

/// [`template_with_dependencies`] with `n` optional entries for `Env0`,
/// `Env1`, ...
fn with_optional_entries(n: usize) -> serde_json::Value {
    let entries: Vec<String> = (0..n)
        .map(|i| format!(r#"{{"environment": "Env{i}", "required": false}}"#))
        .collect();
    let refs: Vec<&str> = entries.iter().map(String::as_str).collect();
    template_with_dependencies(&refs)
}

fn step_env_entries_limits(max: Option<usize>) -> CallerLimits {
    CallerLimits {
        max_step_environment_entries: max,
        ..env_params_common::limits()
    }
}

/// The whole error for Step `step` with `n` entries over a `limit`.
fn over_limit(step: usize, limit: usize, n: usize) -> String {
    format!(
        "Model validation error: 1 validation error for JobTemplate\n\
         steps[{step}] -> dependencies:\n\
         \texceeds caller limit of {limit} 'environment' entries ({n} entries)."
    )
}

/// `CallerLimits::max_step_environment_entries` at template validation:
/// each Step's entries with a non-null `environment` are counted as written
/// and compared with the limit, if any. Beside the §3.2 constraint 1 and
/// ENV_PARAMS errors, an entry with `environment` and another form counts,
/// an entry without ENV_PARAMS counts, and a null or formless entry does
/// not. Each row is a template, the extension allowlist, a limit, and what
/// decoding gives: success, the whole error, or errors that must and must
/// not contain some text.
#[test]
fn max_step_environment_entries() {
    enum Expect {
        Accepted,
        Whole(String),
        Contains(&'static [&'static str], &'static [&'static str]),
    }
    use Expect::*;
    type Row = (
        serde_json::Value,
        Option<&'static [&'static str]>,
        Option<usize>,
        Expect,
    );
    let rows: Vec<(&str, Row)> = vec![
        ("at the limit", (with_optional_entries(3), Some(ENV_PARAMS), Some(3), Accepted)),
        (
            "one over, at the dependencies path",
            (
                with_optional_entries(4),
                Some(ENV_PARAMS),
                Some(3),
                Whole(over_limit(1, 3, 4)),
            ),
        ),
        (
            "None imposes no limit",
            (with_optional_entries(200), Some(ENV_PARAMS), None, Accepted),
        ),
        (
            // One `environment:` entry plus a `dependsOn` and a `step`
            // entry (naming Step A in two entries is a duplicate, so the
            // `step` entry names a third Step).
            "dependsOn and step entries are not counted",
            (
                template_with_steps(
                    &[
                        ("A", &[]),
                        ("C", &[]),
                        (
                            "B",
                            &[
                                r#"{"dependsOn": "A"}"#,
                                r#"{"step": "C"}"#,
                                r#"{"environment": "E", "required": false}"#,
                            ],
                        ),
                    ],
                    true,
                ),
                Some(ENV_PARAMS),
                Some(1),
                Accepted,
            ),
        ),
        (
            // One entry disabled by a literal `false`, one by an
            // expression that resolves to `false`: both count.
            "disabled entries count",
            (
                template_with_dependencies(&[
                    r#"{"environment": "E0", "required": false}"#,
                    r#"{"environment": "E1", "required": false, "enableIf": false}"#,
                    r#"{"environment": "E2", "required": false, "enableIf": "1 == 2"}"#,
                ]),
                Some(ENV_PARAMS),
                Some(2),
                Whole(over_limit(1, 2, 3)),
            ),
        ),
        (
            // Step A (index 0) is over the limit and Step B after it is
            // not: only A is reported.
            "a Step before a compliant one",
            (
                template_with_steps(
                    &[
                        (
                            "A",
                            &[
                                r#"{"environment": "E0", "required": false}"#,
                                r#"{"environment": "E1", "required": false}"#,
                            ],
                        ),
                        ("B", &[r#"{"environment": "E0", "required": false}"#]),
                    ],
                    true,
                ),
                Some(ENV_PARAMS),
                Some(1),
                Whole(over_limit(0, 1, 2)),
            ),
        ),
        (
            // Two Steps with 2 entries each, at a limit of 2: the limit is
            // per Step, not summed over the template.
            "each Step separately",
            (
                template_with_steps(
                    &[
                        (
                            "A",
                            &[
                                r#"{"environment": "E0", "required": false}"#,
                                r#"{"environment": "E1", "required": false}"#,
                            ],
                        ),
                        (
                            "B",
                            &[
                                r#"{"environment": "E0", "required": false}"#,
                                r#"{"environment": "E1", "required": false}"#,
                            ],
                        ),
                    ],
                    true,
                ),
                Some(ENV_PARAMS),
                Some(2),
                Accepted,
            ),
        ),
        (
            "zero rejects any entry",
            (
                with_optional_entries(1),
                Some(ENV_PARAMS),
                Some(0),
                Whole(over_limit(1, 0, 1)),
            ),
        ),
        (
            // An entry with `environment` and also `dependsOn` or `step`
            // is rejected by §3.2 constraint 1, and it still counts: every
            // entry with a non-null `environment` counts as written.
            "an entry that also has another form counts",
            (
                template_with_dependencies(&[
                    r#"{"environment": "E0", "required": false}"#,
                    r#"{"dependsOn": "A", "environment": "E1"}"#,
                    r#"{"step": "A", "environment": "E2"}"#,
                ]),
                Some(ENV_PARAMS),
                Some(1),
                Contains(&[
                    "steps[1] -> dependencies:\n\texceeds caller limit of 1 'environment' entries (3 entries).",
                    // Constraint 1 also reports the entry.
                    "steps[1] -> dependencies[1]:\n\tmust have exactly one of",
                ], &[]),
            ),
        ),
        (
            // Without ENV_PARAMS template validation rejects each
            // `environment:` entry; the limit still counts them as written.
            "entries without ENV_PARAMS count",
            (
                template_with_steps(
                    &[("B", &[r#"{"environment": "E0"}"#, r#"{"environment": "E1"}"#])],
                    false,
                ),
                None,
                Some(1),
                Contains(&[
                    "steps[0] -> dependencies:\n\texceeds caller limit of 1 'environment' entries (2 entries).",
                    // The entries are also reported.
                    "ENV_PARAMS",
                ], &[]),
            ),
        ),
        (
            // An entry with no form names no Environment and does not
            // count; §3.2 constraint 1 rejects it. (A present `null` is a
            // decode error, so it never reaches the count.)
            "a formless entry does not count",
            (
                template_with_dependencies(&[
                    r#"{"environment": "E0", "required": false}"#,
                    r#"{"required": false}"#,
                ]),
                Some(ENV_PARAMS),
                Some(1),
                Contains(&[
                    "steps[1] -> dependencies[1]:\n\tmust have exactly one of 'dependsOn', 'step', or 'environment'.",
                ], &["exceeds caller limit"]),
            ),
        ),
    ];
    table(&rows, |(doc, allow, limit, expected)| {
        let result = decode_job_template(doc.clone(), *allow, &step_env_entries_limits(*limit));
        match expected {
            Accepted => assert!(result.is_ok(), "{:?}", result.err()),
            Whole(whole) => assert_eq!(result.unwrap_err().to_string(), *whole),
            Contains(contains, not_contains) => {
                let msg = result.unwrap_err().to_string();
                for text in *not_contains {
                    assert!(!msg.contains(text), "{msg}");
                }
                for text in *contains {
                    assert!(msg.contains(text), "{text:?} in {msg}");
                }
            }
        }
    });
}

#[test]
fn max_step_environment_entries_is_not_checked_after_decoding() {
    // The limit is checked only by template validation. A template decoded
    // with no limit passes `create_job` even when its context sets it to 0.
    let jt = decode_job_template(
        with_optional_entries(2),
        Some(ENV_PARAMS),
        &env_params_common::limits(),
    )
    .unwrap();
    let ctx = jt
        .default_validation_context()
        .with_caller_limits(step_env_entries_limits(Some(0)));
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &PathParameterOptions::new(test_tmp_dir(), test_tmp_dir()),
    )
    .unwrap();
    let job = create_job(&jt, &[], &params, &ctx);
    assert!(job.is_ok(), "{:?}", job.err());
}
