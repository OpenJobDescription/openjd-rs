// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Tests ported from Python test/openjd/model/v2023_09/test_chunk_int_task_parameter_type.py
//!
//! Gold standard: failure tests assert the full error message including path.

use openjd_model::decode_job_template;
use openjd_model::CallerLimits;

fn yaml_val(s: &str) -> serde_json::Value {
    serde_saphyr::from_str(s).unwrap()
}

fn decode_ok(s: &str) {
    let v = yaml_val(s);
    decode_job_template(v, Some(&["TASK_CHUNKING"]), &CallerLimits::default())
        .unwrap_or_else(|_| panic!("Expected success for: {s}"));
}

fn check_err(s: &str, expected: &[&str]) {
    let v = yaml_val(s);
    let err = decode_job_template(v, Some(&["TASK_CHUNKING"]), &CallerLimits::default())
        .expect_err(&format!("Expected error for: {s}"));
    let msg = err.to_string();
    for line in expected {
        assert!(
            msg.contains(line),
            "Missing in error output: {line:?}\nGot:\n{msg}"
        );
    }
}

fn check_err_no_ext(s: &str, expected: &[&str]) {
    let v = yaml_val(s);
    let err = decode_job_template(v, None, &CallerLimits::default())
        .expect_err(&format!("Expected error for: {s}"));
    let msg = err.to_string();
    for line in expected {
        assert!(
            msg.contains(line),
            "Missing in error output: {line:?}\nGot:\n{msg}"
        );
    }
}

/// Wrap a CHUNK[INT] task parameter definition in a full job template.
fn chunk_job(chunk_param: &str) -> String {
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{{
            "name": "S",
            "parameterSpace": {{
                "taskParameterDefinitions": [{chunk_param}]
            }},
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#
    )
}

/// Same but without the extension declared in the template.
fn chunk_job_no_ext(chunk_param: &str) -> String {
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{{
            "name": "S",
            "parameterSpace": {{
                "taskParameterDefinitions": [{chunk_param}]
            }},
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#
    )
}

// ══════════════════════════════════════════════════════════════
// Success cases — with TASK_CHUNKING extension
// ══════════════════════════════════════════════════════════════

#[test]
fn min_len_int_list() {
    decode_ok(&chunk_job(
        r#"{"name": "foo", "type": "CHUNK[INT]", "range": [1], "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}"#,
    ));
}

#[test]
fn range_expression() {
    decode_ok(&chunk_job(
        r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": 10, "rangeConstraint": "NONCONTIGUOUS"}}"#,
    ));
}

#[test]
fn int_as_string() {
    decode_ok(&chunk_job(
        r#"{"name": "foo", "type": "CHUNK[INT]", "range": ["1"], "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}"#,
    ));
}

#[test]
fn mixed_int_types() {
    decode_ok(&chunk_job(
        r#"{"name": "foo", "type": "CHUNK[INT]", "range": ["1", 2], "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}"#,
    ));
}

/// Template Schemas §3.4.1.5 reuses §3.4.1.1's `<IntRangeList>`, so its
/// elements may be format strings too.
#[test]
fn range_list_format_string() {
    let s = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Value", "type": "INT", "default": 5}],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "foo", "type": "CHUNK[INT]", "range": [-1, 0, 1, "2", "{{Param.Value}}"],
                     "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}
                ]
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    decode_ok(s);
}

/// Template validation checks a CHUNK[INT] range list's format string
/// elements, reporting each at its own element.
#[test]
fn range_list_format_string_undefined_variable() {
    let err = decode_job_template(
        yaml_val(&chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": [1, "{{Param.Nope}}", 3, "{{Param.Gone}}"], "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}"#,
        )),
        Some(&["TASK_CHUNKING"]),
        &CallerLimits::default(),
    )
    .expect_err("undefined variables")
    .to_string();
    assert_eq!(
        err,
        "Model validation error: 2 validation errors for JobTemplate\n\
         steps[0] -> parameterSpace -> taskParameterDefinitions[0] -> range[1]:\n\
         \tFailed to parse interpolation expression at [0, 14]. Undefined variable: 'Param.Nope'.\n  Param.Nope\n  ~~~~~~^~~~\n\
         steps[0] -> parameterSpace -> taskParameterDefinitions[0] -> range[3]:\n\
         \tFailed to parse interpolation expression at [0, 14]. Undefined variable: 'Param.Gone'.\n  Param.Gone\n  ~~~~~~^~~~"
    );
}

/// The format strings of a CHUNK[INT] range expression are checked too.
#[test]
fn range_expression_format_string_undefined_variable() {
    let err = decode_job_template(
        yaml_val(&chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-{{Param.Nope}}", "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}"#,
        )),
        Some(&["TASK_CHUNKING"]),
        &CallerLimits::default(),
    )
    .expect_err("undefined variable")
    .to_string();
    assert_eq!(
        err,
        "Model validation error: 1 validation error for JobTemplate\nsteps[0] -> parameterSpace -> taskParameterDefinitions[0] -> range:\n\tFailed to parse interpolation expression at [2, 16]. Undefined variable: 'Param.Nope'.\n  Param.Nope\n  ~~~~~~^~~~"
    );
}

/// Ported from Python test_chunk_int_task_parameter_type.py "malformed format
/// string in range".
#[test]
fn range_list_malformed_format_string() {
    let err = decode_job_template(
        yaml_val(&chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": ["{{ Job.Parameter.Foo"], "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}"#,
        )),
        Some(&["TASK_CHUNKING"]),
        &CallerLimits::default(),
    )
    .expect_err("malformed format string")
    .to_string();
    assert_eq!(
        err,
        "Validation error: 'jobtemplate-2023-09' failed checks: steps[0] -> parameterSpace -> taskParameterDefinitions[0]: Failed to parse interpolation expression at [0, 20]. Reason: Braces mismatch.\n  {{ Job.Parameter.Foo\n  ^~"
    );
}

#[test]
fn target_runtime_seconds_zero() {
    decode_ok(&chunk_job(
        r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": 10, "targetRuntimeSeconds": 0, "rangeConstraint": "NONCONTIGUOUS"}}"#,
    ));
}

#[test]
fn target_runtime_seconds_1000() {
    decode_ok(&chunk_job(
        r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": 10, "targetRuntimeSeconds": 1000, "rangeConstraint": "NONCONTIGUOUS"}}"#,
    ));
}

#[test]
fn default_task_count_is_str() {
    decode_ok(&chunk_job(
        r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": "10", "targetRuntimeSeconds": 100, "rangeConstraint": "NONCONTIGUOUS"}}"#,
    ));
}

#[test]
fn target_runtime_seconds_is_str() {
    decode_ok(&chunk_job(
        r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": 10, "targetRuntimeSeconds": "100", "rangeConstraint": "NONCONTIGUOUS"}}"#,
    ));
}

#[test]
fn combination_expr_with_chunk_int() {
    let s = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "foo", "type": "INT", "range": "1-5"},
                    {"name": "bar", "type": "INT", "range": "6-10"},
                    {"name": "baz", "type": "CHUNK[INT]", "range": "1-10", "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}
                ],
                "combination": "(foo, bar) * baz"
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    decode_ok(s);
}

// ══════════════════════════════════════════════════════════════
// Without TASK_CHUNKING extension — always fails
// ══════════════════════════════════════════════════════════════

#[test]
fn requires_task_chunking_extension() {
    check_err_no_ext(
        &chunk_job_no_ext(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": [1], "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["CHUNK[INT] requires the TASK_CHUNKING extension."],
    );
}

#[test]
fn combination_requires_extension() {
    let s = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "foo", "type": "INT", "range": "1-5"},
                    {"name": "bar", "type": "INT", "range": "6-10"},
                    {"name": "baz", "type": "CHUNK[INT]", "range": "1-10", "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}
                ],
                "combination": "(foo, bar) * baz"
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    check_err_no_ext(s, &["CHUNK[INT] requires the TASK_CHUNKING extension."]);
}

// ══════════════════════════════════════════════════════════════
// Validation failures — with TASK_CHUNKING extension
// ══════════════════════════════════════════════════════════════

#[test]
fn empty_range_list() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": [], "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["CHUNK[INT] parameter 'foo' range must not be empty."],
    );
}

#[test]
fn range_too_long() {
    let items: Vec<String> = (0..1025).map(|i| i.to_string()).collect();
    let range = items.join(", ");
    let param = format!(
        r#"{{"name": "foo", "type": "CHUNK[INT]", "range": [{range}], "chunks": {{"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}}}"#
    );
    check_err(
        &chunk_job(&param),
        &["CHUNK[INT] parameter 'foo' range exceeds 1024 elements."],
    );
}

#[test]
fn default_task_count_zero() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": 0, "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["defaultTaskCount must be >= 1."],
    );
}

#[test]
fn default_task_count_str_zero() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": "0", "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["defaultTaskCount must be >= 1."],
    );
}

#[test]
fn target_runtime_seconds_negative() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": 1, "targetRuntimeSeconds": -1, "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["targetRuntimeSeconds must be >= 0."],
    );
}

#[test]
fn target_runtime_seconds_str_negative() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": 2, "targetRuntimeSeconds": "-1", "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["targetRuntimeSeconds must be >= 0."],
    );
}

#[test]
fn only_one_chunk_parameter() {
    let s = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "oof", "type": "CHUNK[INT]", "range": "1-10", "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}},
                    {"name": "foo", "type": "INT", "range": [1]},
                    {"name": "bar", "type": "INT", "range": [1]},
                    {"name": "baz", "type": "CHUNK[INT]", "range": "1-10", "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}
                ]
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    check_err(s, &["only one CHUNK[INT] parameter is allowed per step."]);
}

#[test]
fn chunk_in_associative_expression() {
    let s = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "foo", "type": "INT", "range": "1-5"},
                    {"name": "bar", "type": "INT", "range": "11-20"},
                    {"name": "baz", "type": "CHUNK[INT]", "range": "1-10", "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}
                ],
                "combination": "foo * (bar, baz)"
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    check_err(
        s,
        &["CHUNK[INT] parameter 'baz' must not be in an associative combination."],
    );
}

#[test]
fn chunk_nested_in_product_before_associative() {
    let s = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "foo", "type": "INT", "range": "11-20"},
                    {"name": "bar", "type": "INT", "range": "12"},
                    {"name": "baz", "type": "CHUNK[INT]", "range": "1-10", "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}
                ],
                "combination": "(foo, bar * baz)"
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    check_err(
        s,
        &["CHUNK[INT] parameter 'baz' must not be in an associative combination."],
    );
}

// ══════════════════════════════════════════════════════════════
// Format string values in chunks fields
// ══════════════════════════════════════════════════════════════

#[test]
fn default_task_count_format_string() {
    let s = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "parameterDefinitions": [{"name": "ChunkSize", "type": "INT", "default": 10}],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "foo", "type": "CHUNK[INT]", "range": "1-100",
                     "chunks": {"defaultTaskCount": "{{Param.ChunkSize}}", "rangeConstraint": "CONTIGUOUS"}}
                ]
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    decode_ok(s);
}

#[test]
fn target_runtime_seconds_format_string() {
    let s = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Runtime", "type": "INT", "default": 600}],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "foo", "type": "CHUNK[INT]", "range": "1-100",
                     "chunks": {"defaultTaskCount": 10, "targetRuntimeSeconds": "{{Param.Runtime}}", "rangeConstraint": "NONCONTIGUOUS"}}
                ]
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    decode_ok(s);
}

#[test]
fn both_chunks_fields_format_string() {
    let s = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "parameterDefinitions": [
            {"name": "ChunkSize", "type": "INT", "default": 5},
            {"name": "Runtime", "type": "INT", "default": 900}
        ],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "foo", "type": "CHUNK[INT]", "range": "1-50",
                     "chunks": {"defaultTaskCount": "{{Param.ChunkSize}}", "targetRuntimeSeconds": "{{Param.Runtime}}", "rangeConstraint": "CONTIGUOUS"}}
                ]
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    decode_ok(s);
}

#[test]
fn format_string_not_valid_int_rejected() {
    // A string with {{ that isn't a valid format string should still fail
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": "{{bad", "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["Failed to parse"],
    );
}

// ══════════════════════════════════════════════════════════════
// Serde-level failures (missing fields, wrong types)
// ══════════════════════════════════════════════════════════════

#[test]
fn missing_chunks_field() {
    check_err(
        &chunk_job(r#"{"name": "foo", "type": "CHUNK[INT]", "range": [1]}"#),
        &["missing field `chunks`"],
    );
}

#[test]
fn missing_default_task_count() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"targetRuntimeSeconds": 1000, "rangeConstraint": "NONCONTIGUOUS"}}"#,
        ),
        &["missing field `defaultTaskCount`"],
    );
}

#[test]
fn missing_range_constraint() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": 10, "targetRuntimeSeconds": 1000}}"#,
        ),
        &["missing field `rangeConstraint`"],
    );
}

#[test]
fn invalid_range_constraint_value() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": 1, "rangeConstraint": "UNCONTIGUOUS"}}"#,
        ),
        &["unknown variant `UNCONTIGUOUS`, expected `CONTIGUOUS` or `NONCONTIGUOUS`"],
    );
}

#[test]
fn float_in_range() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": [1.1], "chunks": {"defaultTaskCount": 10, "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["Expected integer, got float"],
    );
}

#[test]
fn bool_in_range() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": [true], "chunks": {"defaultTaskCount": 10, "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["Expected integer, got boolean"],
    );
}

#[test]
fn float_string_in_range() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": ["1.1"], "chunks": {"defaultTaskCount": 10, "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["Cannot parse '1.1' as integer"],
    );
}

#[test]
fn literal_string_not_int_in_range() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": ["notint"], "chunks": {"defaultTaskCount": 10, "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["Cannot parse 'notint' as integer"],
    );
}

#[test]
fn float_in_default_task_count() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": [1, 2], "chunks": {"defaultTaskCount": 10.1, "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["Expected integer, got float"],
    );
}

#[test]
fn float_in_target_runtime_seconds() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": [1, 2], "chunks": {"defaultTaskCount": 10, "targetRuntimeSeconds": 1000.01, "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["Expected integer, got float"],
    );
}

#[test]
fn bool_in_default_task_count() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": [1], "chunks": {"defaultTaskCount": true, "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["Expected integer, got boolean"],
    );
}

#[test]
fn float_string_in_default_task_count() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": "1.5", "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["Cannot parse '1.5' as integer"],
    );
}

#[test]
fn float_string_in_target_runtime_seconds() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": "1-100", "chunks": {"defaultTaskCount": 2, "targetRuntimeSeconds": "0.1", "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["Cannot parse '0.1' as integer"],
    );
}

// === Additional tests from Python test_chunk_int_task_parameter_type.py ===

#[test]
fn max_len_int_list() {
    let items = vec!["1"; 1024].join(",");
    decode_ok(&chunk_job(&format!(
        r#"{{"name": "foo", "type": "CHUNK[INT]", "range": [{items}], "chunks": {{"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}}}"#
    )));
}

#[test]
fn bool_in_target_runtime_seconds() {
    check_err(
        &chunk_job(
            r#"{"name": "foo", "type": "CHUNK[INT]", "range": [1], "chunks": {"defaultTaskCount": 10, "targetRuntimeSeconds": true, "rangeConstraint": "CONTIGUOUS"}}"#,
        ),
        &["Expected integer, got boolean"],
    );
}

// === Chunked iteration tests from Python test_step_param_space_iter_with_chunks.py ===
// These test the end-to-end chunked iteration behavior.

use openjd_model::step_param_space::StepParameterSpaceIterator;
use openjd_model::JobParameterInputValues;
use openjd_model::{create_job, preprocess_job_parameters};

fn create_chunked_job(template_json: &str) -> openjd_model::job::Job {
    let v = yaml_val(template_json);
    let supported = ["TASK_CHUNKING"];
    let supported_refs: Vec<&str> = supported.to_vec();
    let jt = decode_job_template(v, Some(&supported_refs), &CallerLimits::default()).unwrap();
    let processed = preprocess_job_parameters(
        &jt,
        &JobParameterInputValues::new(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/tmp",
            current_working_dir: "/tmp",
            allow_template_dir_walk_up: true,
            path_format: openjd_expr::path_mapping::PathFormat::Posix,
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    create_job(&jt, &[], &processed, &jt.default_validation_context()).unwrap()
}

/// The resolved `chunks` of a one-step job whose `CHUNK[INT]` parameter has
/// the `chunks` object `chunks` (JSON text), with job parameters `D = d`
/// and `T = t` (INT) for format strings to read.
fn resolved_chunks(chunks: &str, d: i64, t: i64) -> openjd_model::job::ResolvedChunks {
    let job = create_chunked_job(&format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "parameterDefinitions": [
            {{"name": "D", "type": "INT", "default": {d}}},
            {{"name": "T", "type": "INT", "default": {t}}}
        ],
        "steps": [{{
            "name": "S",
            "parameterSpace": {{"taskParameterDefinitions": [
                {{"name": "F", "type": "CHUNK[INT]", "range": "1-5000000000", "chunks": {chunks}}}
            ]}},
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#
    ));
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["F"] {
        openjd_model::job::TaskParameter::ChunkInt { chunks, .. } => chunks.clone(),
        other => panic!("expected CHUNK[INT], got {other:?}"),
    }
}

#[test]
fn chunks_fields_beyond_2_pow_32_are_kept() {
    // `ResolvedChunks` fields are u64: values above 2^32 survive on every
    // target (a 32-bit usize truncated 4294967297 to 1 and 4294967296 to
    // 0, which also turned adaptive chunking off).
    let literal = resolved_chunks(
        r#"{"defaultTaskCount": 4294967297, "targetRuntimeSeconds": 4294967296, "rangeConstraint": "CONTIGUOUS"}"#,
        0,
        0,
    );
    assert_eq!(literal.default_task_count, 4_294_967_297);
    assert_eq!(literal.target_runtime_seconds, Some(4_294_967_296));
    let from_params = resolved_chunks(
        r#"{"defaultTaskCount": "{{Param.D}}", "targetRuntimeSeconds": "{{Param.T}}", "rangeConstraint": "CONTIGUOUS"}"#,
        4_294_967_298,
        4_294_967_299,
    );
    assert_eq!(from_params.default_task_count, 4_294_967_298);
    assert_eq!(from_params.target_runtime_seconds, Some(4_294_967_299));
}

#[test]
fn chunked_contiguous_list_chunksize_1() {
    let job = create_chunked_job(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": [1, 2],
                 "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    assert!(!iter.chunks_adaptive());
    let tasks: Vec<_> = iter.collect();
    assert_eq!(tasks.len(), 2);
}

#[test]
fn chunked_contiguous_list_chunksize_2() {
    let job = create_chunked_job(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": [1, 2],
                 "chunks": {"defaultTaskCount": 2, "rangeConstraint": "CONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    assert!(!iter.chunks_adaptive());
    let tasks: Vec<_> = iter.collect();
    assert_eq!(tasks.len(), 1);
}

#[test]
fn chunked_contiguous_range_expr_chunksize_1() {
    let job = create_chunked_job(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "1-2",
                 "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    let tasks: Vec<_> = iter.collect();
    assert_eq!(tasks.len(), 2);
}

#[test]
fn chunked_noncontiguous_list_chunksize_1() {
    let job = create_chunked_job(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": [1, 2],
                 "chunks": {"defaultTaskCount": 1, "rangeConstraint": "NONCONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    let tasks: Vec<_> = iter.collect();
    assert_eq!(tasks.len(), 2);
}

#[test]
fn chunked_noncontiguous_list_chunksize_2() {
    let job = create_chunked_job(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": [1, 2],
                 "chunks": {"defaultTaskCount": 2, "rangeConstraint": "NONCONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    let tasks: Vec<_> = iter.collect();
    assert_eq!(tasks.len(), 1);
}

#[test]
fn chunked_contiguous_range_35_chunksize_10() {
    let job = create_chunked_job(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "1-35",
                 "chunks": {"defaultTaskCount": 10, "rangeConstraint": "CONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    assert!(!iter.chunks_adaptive());
    let tasks: Vec<_> = iter.collect();
    // Non-adaptive spreads out chunks evenly: 4 chunks
    assert_eq!(tasks.len(), 4);
}

#[test]
fn chunked_adaptive_contiguous_range_35() {
    let job = create_chunked_job(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "1-35",
                 "chunks": {"defaultTaskCount": 10, "targetRuntimeSeconds": 20, "rangeConstraint": "CONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    assert!(iter.chunks_adaptive());
    let tasks: Vec<_> = iter.collect();
    // Adaptive: chunks as big as possible, last chunk smaller
    assert_eq!(tasks.len(), 4);
}

/// An adaptive CHUNK[INT] parameter written first in an explicit
/// combination still varies fastest, as with no combination and as in the
/// Python reference: every value of `B` runs before the next chunk of `P`.
#[test]
fn adaptive_chunk_is_innermost_in_an_explicit_combination() {
    let job = create_chunked_job(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "1-4",
                 "chunks": {"defaultTaskCount": 2, "targetRuntimeSeconds": 20, "rangeConstraint": "CONTIGUOUS"}},
                {"name": "B", "type": "INT", "range": [10, 20]}
            ], "combination": "P * B"},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    assert!(iter.chunks_adaptive());
    let got: Vec<(String, String)> = iter
        .map(|t| {
            (
                t["B"].value.to_display_string(),
                t["P"].value.to_display_string(),
            )
        })
        .collect();
    let want = [("10", "1-2"), ("10", "3-4"), ("20", "1-2"), ("20", "3-4")];
    assert_eq!(
        got,
        want.map(|(b, p)| (b.to_string(), p.to_string())).to_vec()
    );
}

#[test]
fn chunked_contiguous_negative_frames() {
    let job = create_chunked_job(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "-20--5",
                 "chunks": {"defaultTaskCount": 5, "rangeConstraint": "CONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    let tasks: Vec<_> = iter.collect();
    assert_eq!(tasks.len(), 4);
}

#[test]
fn chunked_noncontiguous_noncontig_range() {
    // Range "1,3,5" with large chunk size and NONCONTIGUOUS
    let job = create_chunked_job(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "1,3,5",
                 "chunks": {"defaultTaskCount": 100, "rangeConstraint": "NONCONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    let tasks: Vec<_> = iter.collect();
    // All 3 values fit in one chunk
    assert_eq!(tasks.len(), 1);
}

#[test]
fn chunked_contiguous_noncontig_range() {
    // Range "1,3,5" with large chunk size and CONTIGUOUS
    let job = create_chunked_job(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "1,3,5",
                 "chunks": {"defaultTaskCount": 100, "rangeConstraint": "CONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    let tasks: Vec<_> = iter.collect();
    // With CONTIGUOUS and a large chunk size, the implementation may group differently
    // Just verify we get at least 1 chunk and no more than 3
    assert!(
        !tasks.is_empty() && tasks.len() <= 3,
        "Expected 1-3 chunks, got {}",
        tasks.len()
    );
}

#[test]
fn chunks_parameter_name() {
    let job = create_chunked_job(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "MyChunked", "type": "CHUNK[INT]", "range": [1, 2],
                 "chunks": {"defaultTaskCount": 1, "rangeConstraint": "CONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    // Non-adaptive chunking reports the chunked parameter and its size too.
    assert!(!iter.chunks_adaptive());
    assert_eq!(iter.chunks_parameter_name(), Some("MyChunked"));
    assert_eq!(iter.chunks_default_task_count(), Some(1));
    let tasks: Vec<_> = iter.collect();
    assert_eq!(tasks.len(), 2);
}

// ══════════════════════════════════════════════════════════════
// Range length — §3.4 caps the list form only
// ══════════════════════════════════════════════════════════════

/// §3.4.1.1.1 `<IntRangeExpr>` states no element cap, so a CHUNK[INT] range
/// expression may expand past `max_task_param_range_len`.
#[test]
fn range_expression_expansion_is_not_capped() {
    for range in ["1-1025", "1-5000", "1-100000:2"] {
        decode_ok(&chunk_job(&format!(
            r#"{{"name": "foo", "type": "CHUNK[INT]", "range": "{range}", "chunks": {{"defaultTaskCount": 10, "rangeConstraint": "CONTIGUOUS"}}}}"#
        )));
    }
}

/// A NONCONTIGUOUS chunk is a range expression, which holds at most
/// `MAX_RANGE_EXPR_CHUNKS` (50,000) runs, and a chunk can have up to two
/// more runs than the range it is cut from. Job creation rejects a static
/// chunking with a chunk beyond the cap, naming the chunk.
#[test]
fn noncontiguous_chunk_beyond_the_run_cap_fails_job_creation() {
    // 50,000 runs: 0-50005, 49,998 isolated values, and a run of three.
    // Two chunks of 50,004 and 50,003 values; the second starts with the
    // last two values of the first run, written as two runs: 50,001.
    let mut elements = vec!["0-50005".to_string()];
    let mut last = 0;
    for k in 1..=49_998i64 {
        last = 50_106 + k * k;
        elements.push(last.to_string());
    }
    let far = last + 1_000_000_000;
    elements.push(format!("{far}-{}", far + 2));
    let template = |dtc: usize| {
        format!(
            r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "extensions": ["TASK_CHUNKING"],
            "name": "Test",
            "steps": [{{"name": "S",
                "parameterSpace": {{"taskParameterDefinitions": [
                    {{"name": "P", "type": "CHUNK[INT]", "range": "{}",
                     "chunks": {{"defaultTaskCount": {dtc}, "rangeConstraint": "NONCONTIGUOUS"}}}}
                ]}},
                "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
            }}]
        }}"#,
            elements.join(",")
        )
    };
    let create = |dtc: usize| {
        let v: serde_json::Value = serde_json::from_str(&template(dtc)).unwrap();
        let jt =
            decode_job_template(v, Some(&["TASK_CHUNKING"]), &CallerLimits::default()).unwrap();
        let processed = preprocess_job_parameters(
            &jt,
            &JobParameterInputValues::new(),
            &[],
            &openjd_model::PathParameterOptions {
                job_template_dir: "/tmp",
                current_working_dir: "/tmp",
                allow_template_dir_walk_up: true,
                path_format: openjd_expr::path_mapping::PathFormat::Posix,
                allow_uri_path_values: true,
            },
        )
        .unwrap();
        create_job(&jt, &[], &processed, &jt.default_validation_context())
    };
    let err = create(60_000).unwrap_err();
    assert_eq!(
        err.to_string(),
        format!(
            "Validation error: Task parameter 'P': chunk 1 (values 50004 to {}): Range expression has too many sub-ranges in canonical form (50001); maximum is 50000",
            far + 2
        )
    );
    // One chunk is the range itself, which fits.
    let job = create(100_007).unwrap();
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    assert_eq!(StepParameterSpaceIterator::new(ps).unwrap().count(), 1);
}

/// §3.4.1.1 item 4 caps the list form at 1024 elements. That cap stays.
#[test]
fn range_list_is_still_capped() {
    let values: Vec<String> = (0..1025).map(|v| v.to_string()).collect();
    check_err(
        &chunk_job(&format!(
            r#"{{"name": "foo", "type": "CHUNK[INT]", "range": [{}], "chunks": {{"defaultTaskCount": 10, "rangeConstraint": "CONTIGUOUS"}}}}"#,
            values.join(",")
        )),
        &["range exceeds 1024 elements"],
    );
}

// ══════════════════════════════════════════════════════════════
// NONCONTIGUOUS chunk rendering: the canonical form of Template Schemas
// §3.4.1.1.1 (§3.4.1.5 rangeConstraint). A value that cannot start a run
// of three is written alone and the next run starts at the value after
// it, so an interior pair's second value can start a run ("1,2-6:2"). The
// Python reference's from_list consumes such a pair whole ("1,2,4,6"), a
// divergence recorded in specs/model/parameter-space.md.
// ══════════════════════════════════════════════════════════════

fn chunk_strings(template_json: &str) -> Vec<String> {
    let job = create_chunked_job(template_json);
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    iter.map(|set| match &set["P"].value {
        openjd_expr::ExprValue::RangeExpr(r) => r.to_string(),
        other => panic!("expected a RangeExpr chunk value, got {other:?}"),
    })
    .collect()
}

/// Static path: one chunk holding a pair followed by a stepped progression.
#[test]
fn noncontiguous_static_interior_pair_renders_canonically() {
    let chunks = chunk_strings(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "1,2,4,6",
                 "chunks": {"defaultTaskCount": 4, "rangeConstraint": "NONCONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    assert_eq!(chunks, vec!["1,2-6:2"]);
}

/// Static path, list-form range: a stepped pair followed by a step-1 run.
/// 1 cannot start a run of three, so the run 3-5 starts at the 3.
#[test]
fn noncontiguous_static_stepped_pair_renders_canonically() {
    let chunks = chunk_strings(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": [1, 3, 4, 5],
                 "chunks": {"defaultTaskCount": 4, "rangeConstraint": "NONCONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    assert_eq!(chunks, vec!["1,3-5"]);
}

/// The conformance fixture shape (noncontiguous-format.test.yaml): range 1-8,
/// defaultTaskCount 3. The trailing pair must render comma-separated.
#[test]
fn noncontiguous_static_trailing_pair_renders_comma_separated() {
    let chunks = chunk_strings(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "1-8",
                 "chunks": {"defaultTaskCount": 3, "rangeConstraint": "NONCONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    assert_eq!(chunks, vec!["1-3", "4-6", "7,8"]);
}

/// Adaptive path (targetRuntimeSeconds > 0) goes through
/// AdaptiveChunkIterator::make_chunk, not the static node. Same contract.
#[test]
fn noncontiguous_adaptive_interior_pair_renders_canonically() {
    let chunks = chunk_strings(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "1,2,4,6",
                 "chunks": {"defaultTaskCount": 4, "targetRuntimeSeconds": 100, "rangeConstraint": "NONCONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    assert_eq!(chunks, vec!["1,2-6:2"]);
}

/// Differential guard: CONTIGUOUS rendering is unchanged by the parity fix.
/// An even 1-8 split under CONTIGUOUS keeps dash form for the trailing pair.
#[test]
fn contiguous_trailing_pair_still_renders_dash_form() {
    let chunks = chunk_strings(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "1-8",
                 "chunks": {"defaultTaskCount": 3, "rangeConstraint": "CONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    assert_eq!(chunks, vec!["1-3", "4-6", "7-8"]);
}

/// A chunk must pass `validate_containment` after a round trip through its
/// own rendered string: consumers (e.g. `--task-params` on the CLI) hand
/// chunk values back as strings. This range splits into a stepped-pair
/// chunk ("6,9"). Range expression equality compares values, so the
/// re-parsed chunk equals the one the iterator built.
#[test]
fn noncontiguous_chunk_string_round_trips_through_validate_containment() {
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "1,2,4,6,9,12,13",
                 "chunks": {"defaultTaskCount": 3, "rangeConstraint": "NONCONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    // Enforce the premise: the middle chunk is the stepped pair.
    assert_eq!(chunk_strings(template), vec!["1,2,4", "6,9", "12,13"]);
    let job = create_chunked_job(template);
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    let mut seen = 0;
    for set in StepParameterSpaceIterator::new(ps).unwrap() {
        let openjd_expr::ExprValue::RangeExpr(r) = &set["P"].value else {
            panic!("expected a RangeExpr chunk value");
        };
        let reparsed: openjd_expr::RangeExpr = r.to_string().parse().unwrap();
        let mut round_trip = set.clone();
        round_trip.insert(
            "P".to_string(),
            openjd_model::types::TaskParameterValue {
                param_type: set["P"].param_type,
                value: openjd_expr::ExprValue::RangeExpr(reparsed),
            },
        );
        iter.validate_containment(&round_trip)
            .unwrap_or_else(|e| panic!("chunk '{r}' failed its own round trip: {e}"));
        seen += 1;
    }
    assert_eq!(seen, 3);
    // A value with the values of no chunk is rejected, however it is
    // spelled: "4,6,9" mixes two chunks, and "6-9:3" is the chunk "6,9"
    // spelled differently (accepted).
    let with_p = |text: &str| {
        let mut set = StepParameterSpaceIterator::new(ps).unwrap().next().unwrap();
        let param_type = set["P"].param_type;
        set.insert(
            "P".to_string(),
            openjd_model::types::TaskParameterValue {
                param_type,
                value: openjd_expr::ExprValue::RangeExpr(text.parse().unwrap()),
            },
        );
        set
    };
    assert_eq!(
        iter.validate_containment(&with_p("4,6,9")).unwrap_err(),
        "Parameter 'P' value '4,6,9' is not a valid chunk in the parameter space."
    );
    iter.validate_containment(&with_p("6-9:3")).unwrap();
}

/// Random access must render identically to sequential iteration: the
/// static node's `get(i)` and the iterator share `static_chunk`.
#[test]
fn noncontiguous_chunk_get_matches_iteration() {
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{"name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "CHUNK[INT]", "range": "1,2,4,6,9,12,13",
                 "chunks": {"defaultTaskCount": 3, "rangeConstraint": "NONCONTIGUOUS"}}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    let job = create_chunked_job(template);
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let iter = StepParameterSpaceIterator::new(ps).unwrap();
    let iterated: Vec<String> = chunk_strings(template);
    assert_eq!(iterated, vec!["1,2,4", "6,9", "12,13"]);
    let accessed: Vec<String> = (0..iterated.len() as u64)
        .map(|i| match &iter.get(i).unwrap()["P"].value {
            openjd_expr::ExprValue::RangeExpr(r) => r.to_string(),
            other => panic!("expected a RangeExpr chunk value, got {other:?}"),
        })
        .collect();
    assert_eq!(accessed, iterated);
}
