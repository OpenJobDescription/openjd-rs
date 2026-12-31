// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Tests ported from Python test_create_job.py and test_merge_job_parameters.py

use openjd_expr::path_mapping::PathFormat;
use openjd_model::CallerLimits;
use openjd_model::JobParameterInputValues;
use openjd_model::{
    build_symbol_table, decode_environment_template, decode_job_template,
    merge_job_parameter_definitions, preprocess_job_parameters,
};

fn yaml_val(s: &str) -> serde_json::Value {
    serde_saphyr::from_str(s).unwrap()
}

fn minimal_job_template(params: &str) -> serde_json::Value {
    yaml_val(&format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "test",
        "parameterDefinitions": [{params}],
        "steps": [{{"name": "step", "script": {{"actions": {{"onRun": {{"command": "do thing"}}}}}}}}]
    }}"#
    ))
}

fn minimal_env_template(params: &str) -> serde_json::Value {
    yaml_val(&format!(
        r#"{{
        "specificationVersion": "environment-2023-09",
        "parameterDefinitions": [{params}],
        "environment": {{"name": "env", "script": {{"actions": {{"onEnter": {{"command": "do thing"}}}}}}}}
    }}"#
    ))
}

/// Provides platform-appropriate temporary directories for tests that call
/// preprocess_job_parameters (which requires absolute paths).
struct TestDirs {
    _root: tempfile::TempDir,
    template_dir: std::path::PathBuf,
    cwd: std::path::PathBuf,
}

impl TestDirs {
    fn new() -> Self {
        let root = tempfile::TempDir::new().unwrap();
        let template_dir = root.path().join("template");
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&template_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        Self {
            _root: root,
            template_dir,
            cwd,
        }
    }
    fn template(&self) -> &str {
        self.template_dir.to_str().unwrap()
    }
    fn cwd(&self) -> &str {
        self.cwd.to_str().unwrap()
    }
    /// Join a relative path and normalize separators to match the model's behavior.
    fn join_normalized(base: &str, relative: &str) -> String {
        let joined = std::path::Path::new(base).join(relative);
        // The model normalizes all separators to the OS native
        joined
            .to_string_lossy()
            .replace('/', std::path::MAIN_SEPARATOR_STR)
    }
}

// === preprocess_job_parameters ===

#[test]
fn test_preprocess_string_param() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "STRING"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("hello".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(result["Foo"].value, openjd_expr::ExprValue::String(ref s) if s == "hello"));
}

#[test]
fn test_preprocess_int_param() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "INT"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("42".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::Int(42)
    ));
}

#[test]
fn test_preprocess_float_param() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "FLOAT"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("3.14".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::Float(_)
    ));
}

#[test]
fn test_preprocess_uses_default() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "STRING", "default": "bar"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let input = JobParameterInputValues::new();
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(result["Foo"].value, openjd_expr::ExprValue::String(ref s) if s == "bar"));
}

#[test]
fn test_preprocess_missing_required_param() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "STRING"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let input = JobParameterInputValues::new();
    assert!(preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .is_err());
}

#[test]
fn test_preprocess_extra_param() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "STRING", "default": "x"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Bar".into(), openjd_expr::ExprValue::String("extra".into()));
    assert!(preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .is_err());
}

#[test]
fn test_preprocess_int_constraint_violation() {
    let td = TestDirs::new();
    let jt_val =
        minimal_job_template(r#"{"name": "Foo", "type": "INT", "minValue": 10, "maxValue": 20}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("5".into()));
    assert!(preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .is_err());
}

#[test]
fn test_preprocess_string_allowed_values_violation() {
    let td = TestDirs::new();
    let jt_val =
        minimal_job_template(r#"{"name": "Foo", "type": "STRING", "allowedValues": ["a", "b"]}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("c".into()));
    assert!(preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .is_err());
}

// === PATH parameter resolution ===

#[test]
fn test_path_default_joined_to_template_dir() {
    let td = TestDirs::new();
    let jt_val =
        minimal_job_template(r#"{"name": "DataDir", "type": "PATH", "default": "data/input.csv"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let input = JobParameterInputValues::new();
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    if let openjd_expr::ExprValue::String(ref s) = result["DataDir"].value {
        let exp = TestDirs::join_normalized(td.template(), "data/input.csv");
        assert_eq!(s, &exp);
    } else {
        panic!("Expected String");
    }
}

#[test]
fn test_path_user_value_joined_to_cwd() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "DataDir", "type": "PATH"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "DataDir".into(),
        openjd_expr::ExprValue::String("my/output".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    if let openjd_expr::ExprValue::String(ref s) = result["DataDir"].value {
        // Joined and lexically normalized (§2.2), so separators are native.
        let exp = std::path::Path::new(td.cwd())
            .join("my")
            .join("output")
            .to_string_lossy()
            .to_string();
        assert_eq!(s, &exp);
    } else {
        panic!("Expected String");
    }
}

#[test]
fn test_path_absolute_user_value_unchanged() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "DataDir", "type": "PATH"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    let abs_path = std::path::Path::new(td.cwd())
        .join("absolute_test")
        .to_string_lossy()
        .to_string();
    input.insert(
        "DataDir".into(),
        openjd_expr::ExprValue::String(abs_path.clone()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    if let openjd_expr::ExprValue::String(ref s) = result["DataDir"].value {
        assert_eq!(s, &abs_path);
    } else {
        panic!("Expected String");
    }
}

#[test]
fn test_path_absolute_default_rejected() {
    let td = TestDirs::new();
    let abs_default = if cfg!(windows) {
        r#"C:\\absolute\\path"#
    } else {
        "/absolute/path"
    };
    let jt_val = minimal_job_template(&format!(
        r#"{{"name": "DataDir", "type": "PATH", "default": "{}"}}"#,
        abs_default
    ));
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let input = JobParameterInputValues::new();
    let err = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("absolute path"),
        "Expected absolute path error, got: {err}"
    );
}

#[test]
fn test_path_default_walkup_rejected() {
    let td = TestDirs::new();
    let jt_val =
        minimal_job_template(r#"{"name": "DataDir", "type": "PATH", "default": "../escape/path"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let input = JobParameterInputValues::new();
    let err = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("outside of the template directory"),
        "Expected walkup error, got: {err}"
    );
}

#[test]
fn test_path_empty_default_not_joined() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "DataDir", "type": "PATH", "default": ""}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let input = JobParameterInputValues::new();
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(
        matches!(result["DataDir"].value, openjd_expr::ExprValue::String(ref s) if s.is_empty())
    );
}

#[test]
fn test_path_empty_user_value_not_joined() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "DataDir", "type": "PATH"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("DataDir".into(), openjd_expr::ExprValue::String("".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(
        matches!(result["DataDir"].value, openjd_expr::ExprValue::String(ref s) if s.is_empty())
    );
}

// === build_symbol_table ===

#[test]
fn test_build_symbol_table_int() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "Frame", "type": "INT"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Frame".into(), openjd_expr::ExprValue::String("42".into()));
    let params = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    let symtab = build_symbol_table(&params).unwrap();
    let val = symtab.get_value("Param.Frame").unwrap();
    assert_eq!(val.to_display_string(), "42");
}

#[test]
fn test_build_symbol_table_string() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "Name", "type": "STRING"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Name".into(),
        openjd_expr::ExprValue::String("hello".into()),
    );
    let params = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    let symtab = build_symbol_table(&params).unwrap();
    let val = symtab.get_value("Param.Name").unwrap();
    assert_eq!(val.to_display_string(), "hello");
}

// === merge_job_parameter_definitions ===

#[test]
fn test_merge_no_env_templates() {
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "STRING"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let merged = merge_job_parameter_definitions(&jt, &[]).unwrap();
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].name, "Foo");
}

#[test]
fn test_merge_env_and_job_same_param() {
    let jt_val =
        minimal_job_template(r#"{"name": "Foo", "type": "STRING", "default": "job_default"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let et_val =
        minimal_env_template(r#"{"name": "Foo", "type": "STRING", "default": "env_default"}"#);
    let et = decode_environment_template(et_val, None, &CallerLimits::default()).unwrap();
    let merged = merge_job_parameter_definitions(&jt, &[(&et).into()]).unwrap();
    assert_eq!(merged.len(), 1);
    // Job template is processed last, so its default wins
    assert_eq!(merged[0].default.as_deref(), Some("job_default"));
}

#[test]
fn test_merge_type_conflict() {
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "STRING"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let et_val = minimal_env_template(r#"{"name": "Foo", "type": "INT"}"#);
    let et = decode_environment_template(et_val, None, &CallerLimits::default()).unwrap();
    assert!(merge_job_parameter_definitions(&jt, &[(&et).into()]).is_err());
}

#[test]
fn test_merge_env_only_param() {
    let jt_val = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "test",
        "steps": [{"name": "step", "script": {"actions": {"onRun": {"command": "do thing"}}}}]
    }"#,
    );
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let et_val = minimal_env_template(r#"{"name": "EnvParam", "type": "INT", "default": "5"}"#);
    let et = decode_environment_template(et_val, None, &CallerLimits::default()).unwrap();
    let merged = merge_job_parameter_definitions(&jt, &[(&et).into()]).unwrap();
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].name, "EnvParam");
}

// === URI path handling ===

fn expr_job_template_with_path_param(param_name: &str, default: Option<&str>) -> serde_json::Value {
    let default_str = match default {
        Some(d) => format!(r#", "default": "{d}""#),
        None => String::new(),
    };
    yaml_val(&format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "test",
        "parameterDefinitions": [{{"name": "{param_name}", "type": "PATH"{default_str}}}],
        "steps": [{{"name": "step", "script": {{"actions": {{"onRun": {{"command": "do thing"}}}}}}}}]
    }}"#
    ))
}

#[test]
fn test_uri_user_value_preserved() {
    let td = TestDirs::new();
    // URI PATH values should not be joined with current_working_dir
    let jt_val = expr_job_template_with_path_param("S3File", None);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "S3File".into(),
        openjd_expr::ExprValue::String("s3://my-bucket/assets/teapot.obj".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    // URI should be preserved as-is, not joined with /tmp/cwd
    match &result["S3File"].value {
        openjd_expr::ExprValue::String(s) => assert_eq!(s, "s3://my-bucket/assets/teapot.obj"),
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_uri_default_preserved() {
    let td = TestDirs::new();
    // URI PATH defaults should not be joined with job_template_dir
    let jt_val = expr_job_template_with_path_param("S3File", Some("s3://my-bucket/default.obj"));
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let result = preprocess_job_parameters(
        &jt,
        &JobParameterInputValues::new(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    match &result["S3File"].value {
        openjd_expr::ExprValue::String(s) => assert_eq!(s, "s3://my-bucket/default.obj"),
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_https_uri_user_value_preserved() {
    let td = TestDirs::new();
    let jt_val = expr_job_template_with_path_param("HttpFile", None);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "HttpFile".into(),
        openjd_expr::ExprValue::String("https://cdn.example.com/models/scene.obj".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    match &result["HttpFile"].value {
        openjd_expr::ExprValue::String(s) => {
            assert_eq!(s, "https://cdn.example.com/models/scene.obj")
        }
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_uri_joined_without_expr_extension() {
    let td = TestDirs::new();
    // Without EXPR, URIs are not recognized — treated as opaque relative strings
    // and joined with cwd, matching Python's Path("s3://bucket/key") behavior.
    let jt_val = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "test",
        "parameterDefinitions": [{"name": "S3File", "type": "PATH"}],
        "steps": [{"name": "step", "script": {"actions": {"onRun": {"command": "do thing"}}}}]
    }"#,
    );
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "S3File".into(),
        openjd_expr::ExprValue::String("s3://my-bucket/file.obj".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true, // doesn't matter without EXPR
        },
    )
    .unwrap();
    match &result["S3File"].value {
        openjd_expr::ExprValue::String(s) => {
            // Should be joined with cwd since URI is not recognized without EXPR
            assert!(
                s.contains("s3:") && s != "s3://my-bucket/file.obj",
                "URI should be joined with cwd, got: {s}"
            );
        }
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_uri_rejected_when_not_allowed() {
    let td = TestDirs::new();
    // With EXPR + allow_uri_path_values=false, URIs are rejected
    let jt_val = expr_job_template_with_path_param("S3File", None);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "S3File".into(),
        openjd_expr::ExprValue::String("s3://my-bucket/file.obj".into()),
    );
    let err = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: false,
        },
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("URI path values are not permitted"),
        "Expected URI rejection error, got: {err}"
    );
}

#[test]
fn test_uri_default_rejected_when_not_allowed() {
    let td = TestDirs::new();
    // With EXPR + allow_uri_path_values=false, URI defaults are rejected
    let jt_val = expr_job_template_with_path_param("S3File", Some("s3://my-bucket/default.obj"));
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let err = preprocess_job_parameters(
        &jt,
        &JobParameterInputValues::new(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: false,
        },
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("URI path values are not permitted"),
        "Expected URI rejection error, got: {err}"
    );
}

#[test]
fn test_drive_letter_double_slash_is_not_a_uri_under_expr() {
    // `C://data/file.txt` is a Windows absolute path with a doubled separator, not a URI
    // with scheme `c`. With EXPR and allow_uri_path_values=false it must NOT be rejected
    // as a URI. Under Windows format it is absolute, so like any absolute submitted
    // value it is kept as given (host-format separator conversion happens when the
    // session sets `Param.*`).
    let jt_val = expr_job_template_with_path_param("Scene", None);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Scene".into(),
        openjd_expr::ExprValue::String("C://data/file.txt".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: r"C:\tmpl",
            current_working_dir: r"C:\work",
            allow_template_dir_walk_up: false,
            path_format: PathFormat::Windows,
            allow_uri_path_values: false,
        },
    )
    .unwrap();
    match &result["Scene"].value {
        openjd_expr::ExprValue::String(s) => {
            assert_eq!(s, "C://data/file.txt");
        }
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_drive_letter_double_slash_is_relative_under_posix_format() {
    // Under POSIX format `C://data/file.txt` is a relative path (`C:` is an ordinary
    // component), so with EXPR it is joined with cwd and normalized like any other
    // relative value — not passed through untouched as a URI would be.
    let jt_val = expr_job_template_with_path_param("Scene", None);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Scene".into(),
        openjd_expr::ExprValue::String("C://data/file.txt".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/tmpl",
            current_working_dir: "/work",
            allow_template_dir_walk_up: false,
            path_format: PathFormat::Posix,
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    match &result["Scene"].value {
        openjd_expr::ExprValue::String(s) => {
            assert_eq!(s, "/work/C:/data/file.txt");
        }
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_posix_absolute_path_recognized_with_posix_format() {
    // /foo/bar is absolute under PathFormat::Posix — should not be joined with cwd
    let jt_val = minimal_job_template(r#"{"name": "Dir", "type": "PATH"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Dir".into(),
        openjd_expr::ExprValue::String("/foo/bar".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/template",
            current_working_dir: "/cwd",
            allow_template_dir_walk_up: true,
            path_format: PathFormat::Posix,
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    match &result["Dir"].value {
        openjd_expr::ExprValue::String(s) => assert_eq!(s, "/foo/bar"),
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_posix_path_is_relative_under_windows_format() {
    // /foo/bar under PathFormat::Windows is root-relative: keeps drive from cwd
    let jt_val = minimal_job_template(r#"{"name": "Dir", "type": "PATH"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Dir".into(),
        openjd_expr::ExprValue::String("/foo/bar".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "C:\\template",
            current_working_dir: "C:\\cwd",
            allow_template_dir_walk_up: true,
            path_format: PathFormat::Windows,
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    match &result["Dir"].value {
        openjd_expr::ExprValue::String(s) => {
            // Root-relative: drive from cwd + the /foo/bar path, then normalized (§2.2)
            assert_eq!(s, "C:\\foo\\bar");
        }
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_windows_absolute_path_recognized_with_windows_format() {
    // C:\foo is absolute under PathFormat::Windows — should not be joined
    let jt_val = minimal_job_template(r#"{"name": "Dir", "type": "PATH"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Dir".into(),
        openjd_expr::ExprValue::String("C:\\foo\\bar".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "C:\\template",
            current_working_dir: "C:\\cwd",
            allow_template_dir_walk_up: true,
            path_format: PathFormat::Windows,
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    match &result["Dir"].value {
        openjd_expr::ExprValue::String(s) => assert_eq!(s, "C:\\foo\\bar"),
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_windows_path_is_relative_under_posix_format() {
    // C:\foo is NOT absolute under PathFormat::Posix — should be joined with cwd
    let jt_val = minimal_job_template(r#"{"name": "Dir", "type": "PATH"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Dir".into(),
        openjd_expr::ExprValue::String("C:\\foo\\bar".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/template",
            current_working_dir: "/cwd",
            allow_template_dir_walk_up: true,
            path_format: PathFormat::Posix,
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    match &result["Dir"].value {
        openjd_expr::ExprValue::String(s) => {
            assert_eq!(
                s, "/cwd/C:\\foo\\bar",
                "Should be joined with cwd using POSIX separator"
            );
        }
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_unc_path_recognized_as_absolute() {
    // \\server\share is absolute under both formats
    let jt_val = minimal_job_template(r#"{"name": "Dir", "type": "PATH"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Dir".into(),
        openjd_expr::ExprValue::String("\\\\server\\share".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "C:\\template",
            current_working_dir: "C:\\cwd",
            allow_template_dir_walk_up: true,
            path_format: PathFormat::Windows,
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    match &result["Dir"].value {
        openjd_expr::ExprValue::String(s) => assert_eq!(s, "\\\\server\\share"),
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_relative_path_still_joined_with_expr() {
    let td = TestDirs::new();
    // Regular relative paths should still be joined even with EXPR extension
    let jt_val = expr_job_template_with_path_param("LocalFile", None);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "LocalFile".into(),
        openjd_expr::ExprValue::String("subdir/file.txt".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    match &result["LocalFile"].value {
        openjd_expr::ExprValue::String(s) => {
            let exp = std::path::Path::new(td.cwd())
                .join("subdir")
                .join("file.txt")
                .to_string_lossy()
                .to_string();
            assert_eq!(s, &exp);
        }
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_uri_in_build_symbol_table() {
    let td = TestDirs::new();
    // PATH params: Param.X is Unresolved(PATH) at create_job time (resolved at session time).
    // RawParam.X is the original string value.
    let jt_val = expr_job_template_with_path_param("S3File", None);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "S3File".into(),
        openjd_expr::ExprValue::String("s3://my-bucket/assets/teapot.obj".into()),
    );
    let params = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    let symtab = build_symbol_table(&params).unwrap();
    // RawParam should be the original string
    assert_eq!(
        symtab.get_string("RawParam.S3File").unwrap(),
        "s3://my-bucket/assets/teapot.obj"
    );
    // Param.S3File should NOT be in the template-scope symtab (PATH types are host-context only)
    assert!(
        symtab.get_value("Param.S3File").is_none(),
        "Param.S3File should not be in template-scope symtab"
    );
}

// === create_job ===

use openjd_model::create_job;
use openjd_model::job;

fn parse_and_create(template_json: &str, params: &[(&str, &str)]) -> job::Job {
    let td = TestDirs::new();
    let v: serde_json::Value = serde_saphyr::from_str(template_json).unwrap();
    let supported = ["EXPR", "FEATURE_BUNDLE_1", "TASK_CHUNKING"];
    let supported_refs: Vec<&str> = supported.to_vec();
    let jt = decode_job_template(v, Some(&supported_refs), &CallerLimits::default()).unwrap();
    let input: std::collections::HashMap<String, openjd_expr::ExprValue> = params
        .iter()
        .map(|(k, v)| (k.to_string(), openjd_expr::ExprValue::String(v.to_string())))
        .collect();
    let processed = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: true,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    create_job(&jt, &[], &processed, &jt.default_validation_context()).unwrap()
}

fn parse_and_create_err(template_json: &str, params: &[(&str, &str)]) -> String {
    let input = params
        .iter()
        .map(|(k, v)| (k.to_string(), openjd_expr::ExprValue::String(v.to_string())))
        .collect();
    create_job_err_from_values(template_json, &input)
}

/// Like `parse_and_create_err`, with the job parameter values given as
/// `ExprValue`s, as an API caller passes them.
fn create_job_err_from_values(
    template_json: &str,
    input: &std::collections::HashMap<String, openjd_expr::ExprValue>,
) -> String {
    let td = TestDirs::new();
    let v: serde_json::Value = serde_saphyr::from_str(template_json).unwrap();
    let supported = ["EXPR", "FEATURE_BUNDLE_1", "TASK_CHUNKING"];
    let supported_refs: Vec<&str> = supported.to_vec();
    let jt = decode_job_template(v, Some(&supported_refs), &CallerLimits::default()).unwrap();
    let processed = match preprocess_job_parameters(
        &jt,
        input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: true,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    ) {
        Err(e) => return e.to_string(),
        Ok(p) => p,
    };
    create_job(&jt, &[], &processed, &jt.default_validation_context())
        .unwrap_err()
        .to_string()
}

#[test]
fn test_create_job_basic_minimal_template() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "MyJob",
        "steps": [{"name": "Step1", "script": {"actions": {"onRun": {"command": "echo", "args": ["hello"]}}}}]
    }"#,
        &[],
    );
    assert_eq!(job.name, "MyJob");
    assert_eq!(job.steps.len(), 1);
    assert_eq!(job.steps[0].name, "Step1");
    assert_eq!(job.steps[0].script.actions.on_run.command.raw(), "echo");
    let args = job.steps[0].script.actions.on_run.args.as_ref().unwrap();
    assert_eq!(args[0].raw(), "hello");
}

#[test]
fn test_create_job_parameter_binding_in_job_name() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Render-{{Param.Scene}}",
        "parameterDefinitions": [{"name": "Scene", "type": "STRING"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "run"}}}}]
    }"#,
        &[("Scene", "forest")],
    );
    assert_eq!(job.name, "Render-forest");
}

#[test]
fn test_create_job_host_requirements_resolved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR", "FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{"name": "MinCpu", "type": "INT"}],
        "steps": [{
            "name": "S",
            "hostRequirements": {
                "amounts": [{"name": "amount.worker.vcpu", "min": "{{Param.MinCpu}}", "max": "16"}]
            },
            "script": {"actions": {"onRun": {"command": "run"}}}
        }]
    }"#,
        &[("MinCpu", "4")],
    );
    let hr = job.steps[0].host_requirements.as_ref().unwrap();
    let amt = &hr.amounts.as_ref().unwrap()[0];
    assert_eq!(amt.name, "amount.worker.vcpu");
    assert_eq!(amt.min, Some(4.0));
    assert_eq!(amt.max, Some(16.0));
}

/// An amount whose resolved `min` equals its `max` is valid (§3.3.1: `min`
/// must not exceed `max`).
#[test]
fn test_create_job_host_requirements_min_equal_to_max() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR", "FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Cpu", "type": "INT"}],
        "steps": [{
            "name": "S",
            "hostRequirements": {
                "amounts": [{"name": "amount.worker.vcpu", "min": "{{Param.Cpu}}", "max": "{{Param.Cpu}}"}]
            },
            "script": {"actions": {"onRun": {"command": "run"}}}
        }]
    }"#,
        &[("Cpu", "4")],
    );
    let amt = &job.steps[0]
        .host_requirements
        .as_ref()
        .unwrap()
        .amounts
        .as_ref()
        .unwrap()[0];
    assert_eq!((amt.min, amt.max), (Some(4.0), Some(4.0)));
}

#[test]
fn test_create_job_parameter_space_int_list() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Frame", "type": "INT", "range": [1, 2, 3]}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let frame = &ps.task_parameter_definitions["Frame"];
    match frame {
        job::TaskParameter::Int { range, .. } => match range {
            job::TaskParamRange::List(v) => assert_eq!(v, &[1, 2, 3]),
            other => panic!("Expected List, got {:?}", other),
        },
        other => panic!("Expected Int, got {:?}", other),
    }
}

/// Template for the INT range-list format string tests: one step whose task
/// parameter `Frame` has type `param_type` and range `range_json`, under a
/// job with an INT parameter `Value`, STRING parameters `Text` and `Empty`,
/// and a FLOAT parameter `Ratio`.
fn int_range_list_template(param_type: &str, range_json: &str) -> String {
    let (extensions, chunks) = if param_type == "CHUNK[INT]" {
        (
            r#""extensions": ["TASK_CHUNKING"],"#,
            r#", "chunks": {"defaultTaskCount": 1, "rangeConstraint": "NONCONTIGUOUS"}"#,
        )
    } else {
        ("", "")
    };
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        {extensions}
        "name": "Test",
        "parameterDefinitions": [
            {{"name": "Value", "type": "INT", "default": 10}},
            {{"name": "Text", "type": "STRING", "default": "abc"}},
            {{"name": "Empty", "type": "STRING", "default": ""}},
            {{"name": "Ratio", "type": "FLOAT", "default": 2.5}}
        ],
        "steps": [{{
            "name": "S",
            "parameterSpace": {{
                "taskParameterDefinitions": [{{"name": "Frame", "type": "{param_type}", "range": {range_json}{chunks}}}]
            }},
            "script": {{"actions": {{"onRun": {{"command": "render"}}}}}}
        }}]
    }}"#
    )
}

/// The resolved list of an INT or CHUNK[INT] task parameter `Frame`.
fn frame_int_list(job: &job::Job) -> Vec<i64> {
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let range = match &ps.task_parameter_definitions["Frame"] {
        job::TaskParameter::Int { range, .. } | job::TaskParameter::ChunkInt { range, .. } => range,
        other => panic!("Expected Int or ChunkInt, got {other:?}"),
    };
    match range {
        job::TaskParamRange::List(v) => v.clone(),
        other => panic!("Expected List, got {other:?}"),
    }
}

/// An `<integer>` element may be an integer-valued float, and an
/// `<intstring>` may have surrounding white space.
#[test]
fn test_create_job_int_range_list_literal_forms() {
    for param_type in ["INT", "CHUNK[INT]"] {
        let job = parse_and_create(
            &int_range_list_template(param_type, r#"[4.0, " 5 ", "6"]"#),
            &[],
        );
        assert_eq!(frame_int_list(&job), vec![4, 5, 6], "{param_type}");
    }
}

/// Template Schemas §3.4.1.1: an `<IntRangeList>` element may be a
/// `<TaskParameterStringValue>` that resolves to an integer.
#[test]
fn test_create_job_int_range_list_format_string() {
    for param_type in ["INT", "CHUNK[INT]"] {
        let job = parse_and_create(
            &int_range_list_template(param_type, r#"[1, "2", "{{Param.Value}}"]"#),
            &[],
        );
        assert_eq!(frame_int_list(&job), vec![1, 2, 10], "{param_type}");
        let job = parse_and_create(
            &int_range_list_template(param_type, r#"[1, "{{Param.Value}}"]"#),
            &[("Value", "42")],
        );
        assert_eq!(frame_int_list(&job), vec![1, 42], "{param_type}");
    }
}

/// Surrounding whitespace in the resolved string is ignored, as for an
/// `<intstring>`, and text around the expression is part of the integer.
#[test]
fn test_create_job_int_range_list_format_string_whitespace_and_text() {
    let job = parse_and_create(
        &int_range_list_template(
            "INT",
            r#"[" {{Param.Value}} ", "{{ Param.Value }}", "1{{Param.Value}}", "-{{Param.Value}}"]"#,
        ),
        &[],
    );
    assert_eq!(frame_int_list(&job), vec![10, 10, 110, -10]);
}

/// A format string element with text around its expression resolves to a
/// string, which must parse as a base-10 integer. Otherwise job creation
/// fails, naming the parameter, the element, and the resolved text.
#[test]
fn test_create_job_int_range_list_format_string_not_an_integer() {
    for param_type in ["INT", "CHUNK[INT]"] {
        for (element, resolved) in [
            ("x{{Param.Text}}", "xabc"),
            // The message quotes the resolved text before it is trimmed.
            (" {{Param.Text}} ", " abc "),
            // Resolving to nothing is not an integer, not out of range.
            (" {{Param.Empty}} ", "  "),
            ("{{Param.Ratio}} ", "2.5 "),
            ("1_{{Param.Value}}", "1_10"),
        ] {
            let err = parse_and_create_err(
                &int_range_list_template(param_type, &format!(r#"[1, 2, "{element}"]"#)),
                &[],
            );
            assert_eq!(
                err,
                format!(
                    "Expression error: Task parameter 'Frame' range[2]: value '{resolved}' is not an integer"
                ),
                "{param_type} {element}"
            );
        }
    }
}

/// Without EXPR a format string element is the base 2023-09
/// `<TaskParameterStringValue>`: it resolves to a string, which parses as an
/// `<intstring>` or `<floatstring>` with surrounding whitespace tolerated.
#[test]
fn test_create_job_numeric_range_list_without_expr_resolves_to_string() {
    let template = |param_type: &str, range_json: &str| {
        int_range_list_template(param_type, range_json).replacen(
            r#"{"name": "Text", "type": "STRING", "default": "abc"},"#,
            r#"{"name": "Text", "type": "STRING", "default": "abc"},
            {"name": "Padded", "type": "STRING", "default": " 7 "},"#,
            1,
        )
    };
    for param_type in ["INT", "CHUNK[INT]"] {
        let job = parse_and_create(&template(param_type, r#"["{{Param.Padded}}"]"#), &[]);
        assert_eq!(frame_int_list(&job), vec![7], "{param_type}");
        for (element, resolved) in [("{{Param.Text}}", "abc"), ("{{Param.Ratio}}", "2.5")] {
            let err =
                parse_and_create_err(&template(param_type, &format!(r#"["{element}"]"#)), &[]);
            assert_eq!(
                err,
                format!(
                    "Expression error: Task parameter 'Frame' range[0]: value '{resolved}' is not an integer"
                ),
                "{param_type} {element}"
            );
        }
    }
    let job = parse_and_create(
        &template(
            "FLOAT",
            r#"["{{Param.Padded}}", "{{Param.Value}}", "{{Param.Ratio}}"]"#,
        ),
        &[],
    );
    // A <floatstring> keeps its spelling, even one `format_float` would give.
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    assert_eq!(
        serde_json::to_string(&ps.task_parameter_definitions["Frame"]).unwrap(),
        r#"{"float":{"range":["7","10","2.5"]}}"#
    );
    let job = parse_and_create(
        &template("FLOAT", r#"["{{Param.Ratio}}"]"#),
        &[("Ratio", "2.50")],
    );
    assert_eq!(frame_float_renderings(&job), ["2.50"]);
    // An element that resolves to nothing is an error, never a dropped
    // element: a base format string cannot produce `null`.
    for (param_type, problem) in [
        ("INT", "is not an integer"),
        ("CHUNK[INT]", "is not an integer"),
        ("FLOAT", "is not a number"),
    ] {
        let err = parse_and_create_err(&template(param_type, r#"[1, "{{Param.Empty}}"]"#), &[]);
        assert_eq!(
            err,
            format!("Expression error: Task parameter 'Frame' range[1]: value '' {problem}"),
            "{param_type}"
        );
    }
    // The message quotes the resolved text before it is trimmed.
    for (element, resolved) in [("{{Param.Text}}", "abc"), (" x{{Param.Empty}} ", " x ")] {
        let err = parse_and_create_err(&template("FLOAT", &format!(r#"["{element}"]"#)), &[]);
        assert_eq!(
            err,
            format!(
                "Expression error: Task parameter 'Frame' range[0]: value '{resolved}' is not a number"
            )
        );
    }
}

/// `create_job` accepts a context that enables more extensions than the
/// template declares. Range list elements still resolve the way the template
/// was validated, without EXPR.
#[test]
fn test_create_job_numeric_range_list_follows_template_expr_not_context() {
    let td = TestDirs::new();
    let template = int_range_list_template("INT", r#"["{{Param.Padded}}"]"#).replacen(
        r#"{"name": "Text", "type": "STRING", "default": "abc"},"#,
        r#"{"name": "Text", "type": "STRING", "default": "abc"},
            {"name": "Padded", "type": "STRING", "default": " 8 "},"#,
        1,
    );
    let jt = decode_job_template(
        serde_saphyr::from_str(&template).unwrap(),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let processed = preprocess_job_parameters(
        &jt,
        &std::collections::HashMap::new(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: true,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    let ctx = openjd_model::ValidationContext::from_profile(openjd_model::ModelProfile::latest());
    let job = create_job(&jt, &[], &processed, &ctx).unwrap();
    assert_eq!(frame_int_list(&job), vec![8]);
}

/// With EXPR a whole-field element is typed `int? | list[int]` (Expression
/// Language §1.3.2), so a value that does not coerce to an integer fails with
/// the coercion error and its caret, named by parameter and element. Without
/// EXPR the same element resolves to a string and fails to parse, as tested
/// above.
#[test]
fn test_create_job_int_range_list_whole_field_does_not_coerce() {
    for param_type in ["INT", "CHUNK[INT]"] {
        for (expr, source_type, caret) in [
            ("Param.Text", "string", "~~~~~~^~~~"),
            ("Param.Empty", "string", "~~~~~~^~~~~"),
            ("Param.Ratio", "float", "~~~~~~^~~~~"),
        ] {
            let err = parse_and_create_err(
                &expr_range_list_template(param_type, &format!(r#"[1, 2, "{{{{{expr}}}}}"]"#)),
                &[],
            );
            assert_eq!(
                err,
                format!(
                    "Expression error: Task parameter 'Frame' range[2]: Cannot coerce {source_type} to int | list[int] | nulltype\n  {expr}\n  {caret}"
                ),
                "{param_type} {expr}"
            );
        }
    }
}

/// The resolved values of a FLOAT task parameter `Frame`, each as it renders.
fn frame_float_renderings(job: &job::Job) -> Vec<String> {
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["Frame"] {
        job::TaskParameter::Float { range } => range.iter().map(|f| f.to_string()).collect(),
        other => panic!("Expected Float, got {other:?}"),
    }
}

/// Like `int_range_list_template`, with the EXPR extension and the list job
/// parameters `Ints` (LIST[INT]), `Floats` (LIST[FLOAT]) and `Strs`
/// (LIST[STRING]).
fn expr_range_list_template(param_type: &str, range_json: &str) -> String {
    int_range_list_template(param_type, range_json)
        .replacen(
            r#""specificationVersion": "jobtemplate-2023-09","#,
            r#""specificationVersion": "jobtemplate-2023-09", "extensions": ["EXPR"],"#,
            1,
        )
        .replacen(
            r#""extensions": ["EXPR"],
        "extensions": ["TASK_CHUNKING"],"#,
            r#""extensions": ["EXPR", "TASK_CHUNKING"],"#,
            1,
        )
        .replacen(
            r#"{"name": "Value", "type": "INT", "default": 10},"#,
            r#"{"name": "Value", "type": "INT", "default": 10},
            {"name": "Ints", "type": "LIST[INT]", "default": [3, 4]},
            {"name": "Floats", "type": "LIST[FLOAT]", "default": [2.5, 3.75]},
            {"name": "Strs", "type": "LIST[STRING]", "default": ["a", "b"]},"#,
            1,
        )
}

/// Expression Language §1.3.2: a range list element is a list item. A
/// whole-field `null` drops the element, and a list (or a range expression,
/// which coerces to `list[int]`) flattens into one element per member.
#[test]
fn test_create_job_int_range_list_null_drops_and_list_flattens() {
    for param_type in ["INT", "CHUNK[INT]"] {
        let job = parse_and_create(
            &expr_range_list_template(
                param_type,
                r#"[1, "{{ null }}", "{{ Param.Ints }}", "{{ range_expr('7-8') }}", "{{ 3.0 * 3 }}"]"#,
            ),
            &[],
        );
        assert_eq!(frame_int_list(&job), vec![1, 3, 4, 7, 8, 9], "{param_type}");
    }
}

#[test]
fn test_create_job_float_range_list_null_drops_and_list_flattens() {
    let job = parse_and_create(
        &expr_range_list_template(
            "FLOAT",
            r#"[1.5, "{{ null }}", "{{ Param.Floats }}", "{{ Param.Ints }}", "{{ Param.Value }}", "{{ Param.Ratio }}"]"#,
        ),
        &[("Ratio", "2.50")],
    );
    // An integer renders as written, a float keeps the spelling it was given,
    // and the integer members of a list, converted to float, have none.
    assert_eq!(
        frame_float_renderings(&job),
        ["1.5", "2.5", "3.75", "3.0", "4.0", "10", "2.50"]
    );
    // Rendering cannot tell `2.5` with the spelling "2.5" from `2.5` with no
    // spelling; the serialized job can (a spelling serializes as a string).
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    assert_eq!(
        serde_json::to_string(&ps.task_parameter_definitions["Frame"]).unwrap(),
        r#"{"float":{"range":[1.5,2.5,3.75,3.0,4.0,"10","2.50"]}}"#
    );
    // A float the expression computed has no spelling of its own.
    let job = parse_and_create(
        &expr_range_list_template("FLOAT", r#"["{{ Param.Ratio * 2 }}", "{{ Param.Ratio }}"]"#),
        &[("Ratio", "2.5")],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    assert_eq!(
        serde_json::to_string(&ps.task_parameter_definitions["Frame"]).unwrap(),
        r#"{"float":{"range":[5.0,2.5]}}"#
    );
    // A spelling is kept whenever it differs from what `format_float` gives,
    // including one of the same length.
    let job = parse_and_create(
        &expr_range_list_template("FLOAT", r#"["{{ Param.Ratio }}"]"#),
        &[("Ratio", "1.0e2")],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    assert_eq!(
        serde_json::to_string(&ps.task_parameter_definitions["Frame"]).unwrap(),
        r#"{"float":{"range":["1.0e2"]}}"#
    );
}

/// Expression Language §1.3.4: a float copied unchanged keeps its spelling, so
/// a whole-field range expression keeps each float member's spelling, as the
/// same value does as a range list element (§1.3.12). The members of a
/// `list[int]` are converted to float and computed floats have no spelling, as
/// in a list item.
#[test]
fn test_create_job_float_range_expression_keeps_spelling() {
    let renderings = |range_json: &str, params: &[(&str, &str)]| {
        frame_float_renderings(&parse_and_create(
            &expr_range_list_template("FLOAT", range_json),
            params,
        ))
    };
    let floats = [("Floats", r#"[" 1.00 ", "2.50"]"#)];
    assert_eq!(
        renderings(r#""{{ Param.Floats }}""#, &floats),
        ["1.00", "2.50"]
    );
    assert_eq!(
        renderings(r#""{{ Param.Floats }}""#, &floats),
        renderings(r#"["{{ Param.Floats }}"]"#, &floats),
        "the whole-field and list-element forms agree"
    );
    // The members of a `list[int]` are converted to float, in both forms.
    for range_json in [r#""{{ Param.Ints }}""#, r#""{{ range(3, 5) }}""#] {
        assert_eq!(renderings(range_json, &[]), ["3.0", "4.0"], "{range_json}");
    }
    assert_eq!(
        renderings(r#""{{ Param.Ints }}""#, &[]),
        renderings(r#"["{{ Param.Ints }}"]"#, &[])
    );
    let job = parse_and_create(
        &expr_range_list_template(
            "FLOAT",
            r#""{{ [Param.Ratio, Param.Floats[1], 1.50, 1e3, 2.5, Param.Value, Param.Ratio * 2] }}""#,
        ),
        &[("Ratio", " 2.50 "), ("Floats", r#"[1, "07.250"]"#)],
    );
    // `Param.Value` is an int in a list with floats, so the list is a
    // `list[float]` and its member a float with no spelling.
    assert_eq!(
        frame_float_renderings(&job),
        ["2.50", "7.250", "1.50", "1e3", "2.5", "10.0", "5.0"]
    );
    // A spelling equal to what `format_float` gives is not stored, as for a
    // range list element.
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    assert_eq!(
        serde_json::to_string(&ps.task_parameter_definitions["Frame"]).unwrap(),
        r#"{"float":{"range":["2.50","7.250","1.50","1e3",2.5,10.0,5.0]}}"#
    );
}

/// A whole-field range expression keeps a float member's spelling up to
/// `max_task_param_string_len` characters, and only its value past that, as a
/// range list element does.
#[test]
fn test_create_job_float_range_expression_spelling_length_cap() {
    let at_cap = format!("1.{}", "0".repeat(1022));
    let over_cap = format!("1.{}", "0".repeat(1023));
    let job = parse_and_create(
        &expr_range_list_template("FLOAT", r#""{{ Param.Floats }}""#),
        &[("Floats", &format!(r#"["{at_cap}", "{over_cap}"]"#))],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    assert_eq!(
        serde_json::to_string(&ps.task_parameter_definitions["Frame"]).unwrap(),
        format!(r#"{{"float":{{"range":["{at_cap}",1.0]}}}}"#)
    );
}

/// An API caller can pass a float whose spelling is not a number. A
/// whole-field range expression rejects it as a range list element does, and
/// the error names the member's index in the evaluated list.
#[test]
fn test_create_job_float_range_expression_rejects_a_spelling_that_is_not_a_number() {
    use openjd_expr::{value::Float64, ExprValue};
    let bad = || Float64::with_str(2.5, "abc".into()).unwrap();
    let ok = || Float64::new(1.5).unwrap();
    let input = std::collections::HashMap::from([
        (
            "Floats".to_string(),
            ExprValue::ListFloat(vec![ok(), bad()]),
        ),
        ("Ratio".to_string(), ExprValue::Float(bad())),
    ]);
    let err = |range_json: &str| {
        create_job_err_from_values(&expr_range_list_template("FLOAT", range_json), &input)
    };
    assert_eq!(
        err(r#""{{ Param.Floats }}""#),
        "Expression error: Task parameter 'Frame' range expression element 1: value 'abc' is not a number"
    );
    assert_eq!(
        err(r#""{{ [1.0, Param.Ratio] }}""#),
        "Expression error: Task parameter 'Frame' range expression element 1: value 'abc' is not a number"
    );
    assert_eq!(
        err(r#"["{{ Param.Floats }}"]"#),
        "Expression error: Task parameter 'Frame' range[0]: value 'abc' is not a number"
    );
}

/// A `<floatstring>` keeps its spelling up to `max_task_param_string_len`
/// characters, and only its value past that.
#[test]
fn test_create_job_float_range_list_spelling_length_cap() {
    let at_cap = format!("1.{}", "0".repeat(1022));
    let over_cap = format!("1.{}", "0".repeat(1023));
    let job = parse_and_create(
        &int_range_list_template("FLOAT", &format!(r#"["{at_cap}", "{over_cap}"]"#)),
        &[],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    assert_eq!(
        serde_json::to_string(&ps.task_parameter_definitions["Frame"]).unwrap(),
        format!(r#"{{"float":{{"range":["{at_cap}",1.0]}}}}"#)
    );
}

/// STRING and PATH range list elements are list items, with or without EXPR.
#[test]
fn test_create_job_string_and_path_range_list_null_drops_and_list_flattens() {
    for (param_type, key) in [("STRING", "string"), ("PATH", "path")] {
        let job = parse_and_create(
            &expr_range_list_template(param_type, r#"["/c", "{{ null }}", "{{ Param.Strs }}"]"#),
            &[],
        );
        let ps = job.steps[0].parameter_space.as_ref().unwrap();
        assert_eq!(
            serde_json::to_string(&ps.task_parameter_definitions["Frame"]).unwrap(),
            format!(r#"{{"{key}":{{"range":["/c","a","b"]}}}}"#),
            "{param_type}"
        );
    }
}

/// A list whose members do not coerce to the element type is rejected.
#[test]
fn test_create_job_range_list_element_list_of_wrong_type() {
    for (param_type, target) in [
        ("INT", "int | list[int] | nulltype"),
        ("CHUNK[INT]", "int | list[int] | nulltype"),
        ("FLOAT", "float | int | list[float] | nulltype"),
    ] {
        let err = parse_and_create_err(
            &expr_range_list_template(param_type, r#"[1, "{{ Param.Strs }}"]"#),
            &[],
        );
        assert_eq!(
            err,
            format!(
                "Expression error: Task parameter 'Frame' range[1]: Cannot coerce list[string] to {target}\n  Param.Strs\n  ~~~~~~^~~~"
            ),
            "{param_type}"
        );
    }
}

/// The ≥1-element rule is checked at decode on the list as written, so a list
/// whose every element drops is rejected at job creation.
#[test]
fn test_create_job_numeric_range_list_emptied_by_nulls() {
    for param_type in ["INT", "CHUNK[INT]", "FLOAT"] {
        let err = parse_and_create_err(
            &expr_range_list_template(
                param_type,
                r#"["{{ null }}", "{{ null if Param.Value > 0 else 1 }}"]"#,
            ),
            &[],
        );
        assert_eq!(
            err, "Validation error: Task parameter 'Frame' range has no elements after resolution",
            "{param_type}"
        );
    }
}

/// An integer that does not fit in an i64 is reported as out of range, not
/// as "not an integer".
#[test]
fn test_create_job_int_range_list_format_string_out_of_range() {
    for (value, resolved) in [
        (
            "9{{Param.Value}}000000000000000000",
            "910000000000000000000",
        ),
        (
            "-9{{Param.Value}}000000000000000000",
            "-910000000000000000000",
        ),
    ] {
        let err = parse_and_create_err(
            &int_range_list_template("INT", &format!(r#"["{value}"]"#)),
            &[],
        );
        assert_eq!(
            err,
            format!(
                "Expression error: Task parameter 'Frame' range[0]: value '{resolved}' is out of range for a 64-bit integer"
            ),
        );
    }
}

/// An evaluation error in an element is reported with the parameter and the
/// element, followed by the expression error and its caret.
#[test]
fn test_create_job_int_range_list_format_string_evaluation_error() {
    let template = int_range_list_template("INT", r#"[1, "{{ 5 // (Param.Value - 10) }}"]"#)
        .replacen(
            r#""specificationVersion": "jobtemplate-2023-09","#,
            r#""specificationVersion": "jobtemplate-2023-09", "extensions": ["EXPR"],"#,
            1,
        );
    let err = parse_and_create_err(&template, &[]);
    assert_eq!(
        err,
        "Expression error: Task parameter 'Frame' range[1]: Division by zero\n  5 // (Param.Value - 10)\n  ~~^~~~~~~~~~~~~~~~~~~~~"
    );
}

/// The resolved value goes through the same CHUNK[INT] value bound as a
/// literal element.
#[test]
fn test_create_job_chunk_int_range_list_format_string_beyond_bound() {
    let err = parse_and_create_err(
        &int_range_list_template("CHUNK[INT]", r#"[1, "{{Param.Value}}"]"#),
        &[("Value", "4611686018427387904")],
    );
    assert_eq!(
        err,
        "Validation error: Task parameter 'Frame': value 4611686018427387904 exceeds the CHUNK[INT] range value bound (magnitude must be below 2^62)"
    );
    // The error names the parameter it is about.
    let err = parse_and_create_err(
        &int_range_list_template("CHUNK[INT]", r#"[1, "{{Param.Value}}"]"#).replacen(
            r#""name": "Frame""#,
            r#""name": "Shot""#,
            1,
        ),
        &[("Value", "-4611686018427387904")],
    );
    assert_eq!(
        err,
        "Validation error: Task parameter 'Shot': value -4611686018427387904 exceeds the CHUNK[INT] range value bound (magnitude must be below 2^62)"
    );
}

/// The 1024-element limit (Template Schemas §3.4) is checked at decode on the
/// list as written, and again on the resolved list, which flattening can make
/// longer.
#[test]
fn test_create_job_range_list_flattened_past_element_limit() {
    // Each case: the type, the expression member, and the same value as a
    // literal element.
    for (param_type, member, literal) in [
        ("INT", "1", "1"),
        ("CHUNK[INT]", "1", "1"),
        ("FLOAT", "1.5", "1.5"),
        ("STRING", "'a'", r#""a""#),
        ("PATH", "'a'", r#""a""#),
    ] {
        let flattened = format!(r#""{{{{ [{member}] * 1024 }}}}""#);
        let job = parse_and_create(
            &expr_range_list_template(param_type, &format!("[{flattened}]")),
            &[],
        );
        let ps = job.steps[0].parameter_space.as_ref().unwrap();
        let len = match &ps.task_parameter_definitions["Frame"] {
            job::TaskParameter::Int { range, .. } | job::TaskParameter::ChunkInt { range, .. } => {
                match range {
                    job::TaskParamRange::List(v) => v.len(),
                    other => panic!("Expected List, got {other:?}"),
                }
            }
            job::TaskParameter::Float { range } => range.len(),
            job::TaskParameter::String { range } | job::TaskParameter::Path { range } => {
                range.len()
            }
        };
        assert_eq!(len, 1024, "{param_type}");
        let err = parse_and_create_err(
            &expr_range_list_template(param_type, &format!("[{literal}, {flattened}]")),
            &[],
        );
        assert_eq!(
            err,
            "Validation error: Task parameter 'Frame' range exceeds 1024 elements (1025 elements)",
            "{param_type}"
        );
    }
}

/// Resolution stops at the first element that takes the list past the
/// element limit, so a template cannot make job creation build an
/// arbitrarily long list before rejecting it. The count in the message is the
/// elements resolved up to and including that element, not the whole list's.
#[test]
fn test_create_job_range_list_stops_at_element_limit() {
    // Each case: the type, a flattened element, and a scalar element.
    for (param_type, flattened, scalar) in [
        ("INT", "{{ range_expr('1-1024') }}", "7"),
        ("CHUNK[INT]", "{{ range_expr('1-1024') }}", "7"),
        ("FLOAT", "{{ [1.5] * 1024 }}", "2.5"),
        ("STRING", "{{ ['a'] * 1024 }}", r#""b""#),
        ("PATH", "{{ ['a'] * 1024 }}", r#""b""#),
    ] {
        for (range, count) in [
            // The second list goes over, and the third is never resolved.
            (
                format!(r#"["{flattened}", "{flattened}", "{flattened}"]"#),
                2048,
            ),
            // A scalar element after a full list goes over.
            (format!(r#"["{flattened}", {scalar}, "{flattened}"]"#), 1025),
        ] {
            let err = parse_and_create_err(&expr_range_list_template(param_type, &range), &[]);
            assert_eq!(
                err,
                format!(
                    "Validation error: Task parameter 'Frame' range exceeds 1024 elements ({count} elements)"
                ),
                "{param_type} {range}"
            );
        }
    }
}

/// A whole-field range expression is held to the same element limit.
#[test]
fn test_create_job_range_expression_past_element_limit() {
    for (param_type, range) in [
        ("INT", r#""{{ [1] * 1025 }}""#),
        ("CHUNK[INT]", r#""{{ [1] * 1025 }}""#),
        ("FLOAT", r#""{{ [1.5] * 1025 }}""#),
        ("STRING", r#""{{ ['a'] * 1025 }}""#),
        ("PATH", r#""{{ ['a'] * 1025 }}""#),
    ] {
        let err = parse_and_create_err(&expr_range_list_template(param_type, range), &[]);
        assert_eq!(
            err,
            "Validation error: Task parameter 'Frame' range exceeds 1024 elements (1025 elements)",
            "{param_type}"
        );
    }
}

/// A whole-field range expression is held to the same ≥1-element rule as a
/// range list, whether it gives an empty list or an empty `range_expr`.
#[test]
fn test_create_job_range_expression_with_no_elements() {
    for (param_type, range) in [
        ("INT", r#""{{ Param.Ints[2:] }}""#),
        ("INT", r#""{{ [x for x in Param.Ints if x > 5] }}""#),
        ("INT", r#""{{ range_expr('1-3')[5:9] }}""#),
        ("CHUNK[INT]", r#""{{ Param.Ints[2:] }}""#),
        ("CHUNK[INT]", r#""{{ range_expr('1-3')[5:9] }}""#),
        ("FLOAT", r#""{{ Param.Floats[2:] }}""#),
        ("STRING", r#""{{ Param.Strs[2:] }}""#),
        ("PATH", r#""{{ Param.Strs[2:] }}""#),
    ] {
        let err = parse_and_create_err(&expr_range_list_template(param_type, range), &[]);
        assert_eq!(
            err, "Validation error: Task parameter 'Frame' range has no elements after resolution",
            "{param_type} {range}"
        );
    }
}

/// The element limit is on lists only: a `range_expr` stays symbolic, so a
/// whole-field one may hold more values than a range list can.
#[test]
fn test_create_job_range_expression_range_expr_has_no_element_limit() {
    for param_type in ["INT", "CHUNK[INT]"] {
        let job = parse_and_create(
            &expr_range_list_template(param_type, r#""{{ range_expr('1-5000') }}""#),
            &[],
        );
        let space = job.steps[0].parameter_space.as_ref().unwrap();
        match &space.task_parameter_definitions["Frame"] {
            job::TaskParameter::Int { range } | job::TaskParameter::ChunkInt { range, .. } => {
                assert_eq!(
                    range,
                    &job::TaskParamRange::RangeExpr("1-5000".parse().unwrap()),
                    "{param_type}"
                );
            }
            other => panic!("{param_type}: unexpected {other:?}"),
        }
    }
}

/// An evaluation error in a STRING or PATH range list element fails job
/// creation with the expression error and its caret.
#[test]
fn test_create_job_string_and_path_range_list_element_evaluation_error() {
    for param_type in ["STRING", "PATH"] {
        let err = parse_and_create_err(
            &expr_range_list_template(param_type, r#"["a", "{{ 1 // (Param.Value - 10) }}"]"#),
            &[],
        );
        assert_eq!(
            err,
            "Expression error: Division by zero\n  1 // (Param.Value - 10)\n  ~~^~~~~~~~~~~~~~~~~~~~~",
            "{param_type}"
        );
    }
}

#[test]
fn test_create_job_parameter_space_range_expr() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Frames", "type": "STRING"}],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Frame", "type": "INT", "range": "{{Param.Frames}}"}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[("Frames", "1-10")],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    let frame = &ps.task_parameter_definitions["Frame"];
    match frame {
        job::TaskParameter::Int { range, .. } => match range {
            job::TaskParamRange::RangeExpr(r) => assert_eq!(r.to_string(), "1-10"),
            other => panic!("Expected RangeExpr, got {:?}", other),
        },
        other => panic!("Expected Int, got {:?}", other),
    }
}

#[test]
fn test_create_job_environment_carry_forward() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "jobEnvironments": [{
            "name": "MyEnv",
            "variables": {"FOO": "{{Param.Bar}}"},
            "script": {"actions": {"onEnter": {"command": "setup"}}}
        }],
        "parameterDefinitions": [{"name": "Bar", "type": "STRING", "default": "baz"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "run"}}}}]
    }"#,
        &[],
    );
    let envs = job.job_environments.as_ref().unwrap();
    assert_eq!(envs.len(), 1);
    assert_eq!(envs[0].name, "MyEnv");
    // Variables should carry FormatString through (not resolved at TEMPLATE scope)
    let vars = envs[0].variables.as_ref().unwrap();
    assert_eq!(vars["FOO"].raw(), "{{Param.Bar}}");
}

#[test]
fn test_create_job_step_environment_carry_forward() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Val", "type": "STRING", "default": "x"}],
        "steps": [{
            "name": "S",
            "stepEnvironments": [{
                "name": "StepEnv",
                "variables": {"KEY": "{{Param.Val}}"}
            }],
            "script": {"actions": {"onRun": {"command": "run"}}}
        }]
    }"#,
        &[],
    );
    let step_envs = job.steps[0].step_environments.as_ref().unwrap();
    assert_eq!(step_envs.len(), 1);
    assert_eq!(step_envs[0].name, "StepEnv");
    let vars = step_envs[0].variables.as_ref().unwrap();
    assert_eq!(vars["KEY"].raw(), "{{Param.Val}}");
}

#[test]
fn test_create_job_missing_required_parameter() {
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Required", "type": "STRING"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "run"}}}}]
    }"#,
        &[],
    );
    assert!(
        err.contains("Values missing for required job parameters: Required"),
        "Expected missing parameter error, got: {err}"
    );
}

#[test]
fn test_create_job_syntax_sugar_bash() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["FEATURE_BUNDLE_1"],
        "name": "Test",
        "steps": [{
            "name": "MyStep",
            "bash": {"script": "echo hello"}
        }]
    }"#,
        &[],
    );
    assert_eq!(job.steps[0].name, "MyStep");
    assert_eq!(job.steps[0].script.actions.on_run.command.raw(), "bash");
    let files = job.steps[0].script.embedded_files.as_ref().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].file_type, openjd_model::types::FileType::Text);
    assert_eq!(files[0].data.as_ref().unwrap().raw(), "echo hello");
    assert_eq!(files[0].runnable, Some(true));
}

#[test]
fn test_create_job_dependencies_preserved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [
            {"name": "Build", "script": {"actions": {"onRun": {"command": "build"}}}},
            {
                "name": "Test",
                "dependencies": [{"dependsOn": "Build"}],
                "script": {"actions": {"onRun": {"command": "test"}}}
            }
        ]
    }"#,
        &[],
    );
    assert_eq!(job.steps.len(), 2);
    let deps = job.steps[1].dependencies.as_ref().unwrap();
    assert_eq!(deps.len(), 1);
    assert_eq!(deps[0].depends_on, "Build");
}

#[test]
fn test_create_job_extensions_carried_forward() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "run"}}}}]
    }"#,
        &[],
    );
    assert_eq!(
        job.extensions,
        Some(vec![openjd_model::ModelExtension::Expr])
    );
}

#[test]
fn test_create_job_job_name_in_step_let_binding() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR", "FEATURE_BUNDLE_1"],
        "name": "MyJob",
        "parameterDefinitions": [{"name": "X", "type": "INT", "default": 1}],
        "steps": [{
            "name": "S",
            "let": ["nameLen = len(Job.Name)"],
            "script": {"actions": {"onRun": {"command": "echo", "args": ["{{nameLen}}"]}}}
        }]
    }"#,
        &[],
    );
    assert_eq!(job.steps[0].name, "S");
}

#[test]
fn test_create_job_step_name_in_let_binding() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "MyJob",
        "parameterDefinitions": [{"name": "X", "type": "INT", "default": 1}],
        "steps": [{
            "name": "RenderStep",
            "let": ["stepLen = len(Step.Name)"],
            "script": {"actions": {"onRun": {"command": "echo", "args": ["{{stepLen}}"]}}}
        }]
    }"#,
        &[],
    );
    assert_eq!(job.steps[0].name, "RenderStep");
}

#[test]
fn test_create_job_step_let_binding_in_host_requirements() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR", "FEATURE_BUNDLE_1"],
        "name": "MyJob",
        "parameterDefinitions": [{"name": "CpuCount", "type": "INT", "default": 4}],
        "steps": [{
            "name": "S",
            "let": ["cpus = Param.CpuCount"],
            "hostRequirements": {
                "amounts": [{"name": "amount.worker.vcpu", "min": "{{cpus}}"}]
            },
            "script": {"actions": {"onRun": {"command": "work"}}}
        }]
    }"#,
        &[],
    );
    let hr = job.steps[0].host_requirements.as_ref().unwrap();
    let amt = &hr.amounts.as_ref().unwrap()[0];
    assert_eq!(amt.name, "amount.worker.vcpu");
    assert_eq!(amt.min, Some(4.0));
}

#[test]
fn test_create_job_resolved_symtab_populated() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "MyJob",
        "parameterDefinitions": [{"name": "Count", "type": "INT", "default": 42}],
        "steps": [{
            "name": "S",
            "let": ["doubled = Param.Count * 2", "label = 'hello'"],
            "script": {"actions": {"onRun": {"command": "echo", "args": ["{{doubled}}"]}}}
        }]
    }"#,
        &[],
    );
    let symtab = job.steps[0]
        .resolved_symtab
        .to_symtab(openjd_expr::PathFormat::Posix)
        .unwrap();
    assert_eq!(
        symtab.get_value("doubled"),
        Some(&openjd_expr::ExprValue::Int(84))
    );
    // "label" is not referenced by any format string, so it's filtered out
    assert_eq!(symtab.get_value("label"), None);
    // Param.Count is referenced by the let binding "doubled = Param.Count * 2"
    assert_eq!(
        symtab.get_value("Param.Count"),
        Some(&openjd_expr::ExprValue::Int(42))
    );
    // Job.Name and Step.Name are not referenced by any format string or let binding
    assert_eq!(symtab.get_value("Job.Name"), None);
    assert_eq!(symtab.get_value("Step.Name"), None);
}

#[test]
fn env_resolved_symtab_includes_notify_period_refs() {
    // notifyPeriodInSeconds on an environment action is resolved on the
    // worker; the symbols it references must survive symtab filtering.
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Period", "type": "INT", "default": 10}],
        "jobEnvironments": [{"name": "E", "script": {"actions": {"onEnter": {
            "command": "echo",
            "cancelation": {"mode": "NOTIFY_THEN_TERMINATE", "notifyPeriodInSeconds": "{{Param.Period}}"}
        }}}}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
    }"#,
        &[],
    );
    let symtab = job.job_environments.as_ref().unwrap()[0]
        .resolved_symtab
        .to_symtab(openjd_expr::PathFormat::Posix)
        .unwrap();
    assert_eq!(
        symtab.get_value("Param.Period"),
        Some(&openjd_expr::ExprValue::Int(10)),
        "Param.Period is referenced by the env action's notifyPeriodInSeconds"
    );
}

#[test]
fn step_env_resolved_symtab_includes_notify_period_refs() {
    // Same rule for step environments, whose references flow into the
    // step's resolved_symtab.
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Period", "type": "INT", "default": 10}],
        "steps": [{
            "name": "S",
            "stepEnvironments": [{"name": "E", "script": {"actions": {"onEnter": {
                "command": "echo",
                "cancelation": {"mode": "NOTIFY_THEN_TERMINATE", "notifyPeriodInSeconds": "{{Param.Period}}"}
            }}}}],
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[],
    );
    let symtab = job.steps[0]
        .resolved_symtab
        .to_symtab(openjd_expr::PathFormat::Posix)
        .unwrap();
    assert_eq!(
        symtab.get_value("Param.Period"),
        Some(&openjd_expr::ExprValue::Int(10)),
        "Param.Period is referenced by the step env action's notifyPeriodInSeconds"
    );
}

/// Every Step Environment gets its own symbol table, from its Step's scope:
/// exactly the symbols it references, the Step's `let` values and
/// `Step.Name` included, and `RawParam.X` for a PATH `Param.X`. The Step's
/// own symbol table also carries them.
#[test]
fn step_env_has_its_own_resolved_symtab_from_the_step_scope() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [
            {"name": "N", "type": "INT", "default": 2},
            {"name": "Dir", "type": "PATH", "default": "d"},
            {"name": "Unused", "type": "STRING", "default": "u"}
        ],
        "steps": [{
            "name": "S",
            "let": ["twice = Param.N * 2"],
            "stepEnvironments": [
                {"name": "E", "variables": {"V": "{{twice}} {{Step.Name}} {{Param.Dir}}"}},
                {"name": "F", "variables": {"W": "plain"}}
            ],
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[],
    );
    let step = &job.steps[0];
    let envs = step.step_environments.as_ref().unwrap();
    // The PATH default resolves against the host's template directory, so
    // its value is compared with the Step's own entry.
    let entries = |t: &openjd_expr::SerializedSymbolTable| t.as_value().as_array().unwrap().clone();
    let env_entries = entries(&envs[0].resolved_symtab);
    let names: Vec<&str> = env_entries
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["RawParam.Dir", "Step.Name", "twice"]);
    let step_entries = entries(&step.resolved_symtab);
    for entry in &env_entries {
        assert!(step_entries.contains(entry), "{entry}");
    }
    assert_eq!(env_entries[0]["type"], "string");
    assert_eq!(
        &env_entries[1..],
        &[
            serde_json::json!({"name": "Step.Name", "type": "string", "value": "S"}),
            serde_json::json!({"name": "twice", "type": "int", "value": "4"}),
        ]
    );
    assert_eq!(envs[1].resolved_symtab.as_value(), &serde_json::json!([]));
    let step_symtab = step
        .resolved_symtab
        .to_symtab(openjd_expr::PathFormat::Posix)
        .unwrap();
    assert_eq!(
        step_symtab.get_value("twice"),
        Some(&openjd_expr::ExprValue::Int(4))
    );
}

#[test]
fn env_resolved_symtab_includes_timeout_refs() {
    // timeout on an environment action follows the same worker-resolution
    // path as notifyPeriodInSeconds.
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{"name": "T", "type": "INT", "default": 30}],
        "jobEnvironments": [{"name": "E", "script": {"actions": {"onEnter": {
            "command": "echo", "timeout": "{{Param.T}}"
        }}}}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
    }"#,
        &[],
    );
    let symtab = job.job_environments.as_ref().unwrap()[0]
        .resolved_symtab
        .to_symtab(openjd_expr::PathFormat::Posix)
        .unwrap();
    assert_eq!(
        symtab.get_value("Param.T"),
        Some(&openjd_expr::ExprValue::Int(30)),
        "Param.T is referenced by the env action's timeout"
    );
}

#[test]
fn test_create_job_resolved_symtab_always_present() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "foo"}}}}]
    }"#,
        &[],
    );
    let symtab = job.steps[0]
        .resolved_symtab
        .to_symtab(openjd_expr::PathFormat::Posix)
        .unwrap();
    assert_eq!(symtab.get_value("Step.Name"), None); // No EXPR extension, so no Step.Name
}

// === Scope boundary tests: SESSION/TASK-scope FormatStrings must NOT be resolved ===
//
// These tests verify that every FormatString field that belongs to SESSION or TASK
// scope is carried through create_job as an unresolved FormatString (checked via .raw()).
// Only TEMPLATE-scope fields (job name, step name, host requirements, parameter space
// ranges) should be resolved.

/// Build a job from a template that puts {{Param.Val}} into every FormatString field,
/// then verify which fields got resolved (TEMPLATE scope) vs carried through (SESSION/TASK).
#[test]
fn test_scope_boundary_action_command_not_resolved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Val", "type": "STRING", "default": "RESOLVED"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "{{Param.Val}}"}}}}]
    }"#,
        &[],
    );
    assert_eq!(
        job.steps[0].script.actions.on_run.command.raw(),
        "{{Param.Val}}",
        "Action command is SESSION/TASK scope — must NOT be resolved during create_job"
    );
}

#[test]
fn test_scope_boundary_action_args_not_resolved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Val", "type": "STRING", "default": "RESOLVED"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo", "args": ["{{Param.Val}}"]}}}}]
    }"#,
        &[],
    );
    let args = job.steps[0].script.actions.on_run.args.as_ref().unwrap();
    assert_eq!(
        args[0].raw(),
        "{{Param.Val}}",
        "Action args are SESSION/TASK scope — must NOT be resolved during create_job"
    );
}

#[test]
fn test_scope_boundary_action_timeout_not_resolved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Val", "type": "INT", "default": 30}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "run", "timeout": "{{Param.Val}}"}}}}]
    }"#,
        &[],
    );
    let timeout = job.steps[0].script.actions.on_run.timeout.as_ref().unwrap();
    assert_eq!(
        timeout.raw(),
        "{{Param.Val}}",
        "Action timeout is SESSION/TASK scope — must NOT be resolved during create_job"
    );
}

#[test]
fn test_scope_boundary_cancelation_notify_period_not_resolved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Val", "type": "INT", "default": 10}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {
            "command": "run",
            "cancelation": {"mode": "NOTIFY_THEN_TERMINATE", "notifyPeriodInSeconds": "{{Param.Val}}"}
        }}}}]
    }"#,
        &[],
    );
    let cancel = job.steps[0]
        .script
        .actions
        .on_run
        .cancelation
        .as_ref()
        .unwrap();
    match cancel {
        openjd_model::job::CancelationMode::NotifyThenTerminate {
            notify_period_in_seconds,
        } => {
            let notify = notify_period_in_seconds.as_ref().unwrap();
            assert_eq!(notify.raw(), "{{Param.Val}}",
                "Cancelation notifyPeriodInSeconds is SESSION/TASK scope — must NOT be resolved during create_job");
        }
        _ => panic!("Expected NotifyThenTerminate"),
    }
}

#[test]
fn test_scope_boundary_embedded_file_filename_not_resolved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Val", "type": "STRING", "default": "script.sh"}],
        "steps": [{"name": "S", "script": {
            "embeddedFiles": [{"name": "myfile", "type": "TEXT", "filename": "{{Param.Val}}", "data": "echo hi"}],
            "actions": {"onRun": {"command": "bash", "args": ["{{Task.File.myfile}}"]}}
        }}]
    }"#,
        &[],
    );
    let files = job.steps[0].script.embedded_files.as_ref().unwrap();
    assert_eq!(
        files[0].filename.as_deref(),
        Some("{{Param.Val}}"),
        "EmbeddedFile filename is a plain string (not @fmtstring) — braces are literal text, never resolved"
    );
}

#[test]
fn test_scope_boundary_embedded_file_data_not_resolved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Val", "type": "STRING", "default": "hello"}],
        "steps": [{"name": "S", "script": {
            "embeddedFiles": [{"name": "myfile", "type": "TEXT", "data": "echo {{Param.Val}}"}],
            "actions": {"onRun": {"command": "bash", "args": ["{{Task.File.myfile}}"]}}
        }}]
    }"#,
        &[],
    );
    let files = job.steps[0].script.embedded_files.as_ref().unwrap();
    assert_eq!(
        files[0].data.as_ref().unwrap().raw(),
        "echo {{Param.Val}}",
        "EmbeddedFile data is SESSION/TASK scope — must NOT be resolved during create_job"
    );
}

#[test]
fn test_scope_boundary_env_action_command_not_resolved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Val", "type": "STRING", "default": "setup"}],
        "jobEnvironments": [{
            "name": "E",
            "script": {"actions": {
                "onEnter": {"command": "{{Param.Val}}", "args": ["{{Param.Val}}"]},
                "onExit": {"command": "{{Param.Val}}", "args": ["{{Param.Val}}"]}
            }}
        }],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "run"}}}}]
    }"#,
        &[],
    );
    let env = &job.job_environments.as_ref().unwrap()[0];
    let script = env.script.as_ref().unwrap();
    let on_enter = script.actions.on_enter.as_ref().unwrap();
    assert_eq!(
        on_enter.command.raw(),
        "{{Param.Val}}",
        "Environment onEnter command is SESSION scope — must NOT be resolved during create_job"
    );
    assert_eq!(
        on_enter.args.as_ref().unwrap()[0].raw(),
        "{{Param.Val}}",
        "Environment onEnter args are SESSION scope — must NOT be resolved during create_job"
    );
    let on_exit = script.actions.on_exit.as_ref().unwrap();
    assert_eq!(
        on_exit.command.raw(),
        "{{Param.Val}}",
        "Environment onExit command is SESSION scope — must NOT be resolved during create_job"
    );
    assert_eq!(
        on_exit.args.as_ref().unwrap()[0].raw(),
        "{{Param.Val}}",
        "Environment onExit args are SESSION scope — must NOT be resolved during create_job"
    );
}

#[test]
fn test_scope_boundary_env_variables_not_resolved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Val", "type": "STRING", "default": "x"}],
        "jobEnvironments": [{"name": "E", "variables": {"KEY": "{{Param.Val}}"}}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "run"}}}}]
    }"#,
        &[],
    );
    let env = &job.job_environments.as_ref().unwrap()[0];
    let vars = env.variables.as_ref().unwrap();
    assert_eq!(
        vars["KEY"].raw(),
        "{{Param.Val}}",
        "Environment variables are SESSION scope — must NOT be resolved during create_job"
    );
}

#[test]
fn test_scope_boundary_env_embedded_files_not_resolved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Val", "type": "STRING", "default": "x"}],
        "jobEnvironments": [{
            "name": "E",
            "script": {
                "embeddedFiles": [{"name": "envfile", "type": "TEXT", "filename": "{{Param.Val}}", "data": "echo {{Param.Val}}"}],
                "actions": {"onEnter": {"command": "bash"}}
            }
        }],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "run"}}}}]
    }"#,
        &[],
    );
    let env = &job.job_environments.as_ref().unwrap()[0];
    let files = env
        .script
        .as_ref()
        .unwrap()
        .embedded_files
        .as_ref()
        .unwrap();
    assert_eq!(files[0].filename.as_deref(), Some("{{Param.Val}}"),
        "Environment embedded file filename is a plain string (not @fmtstring) — braces are literal text, never resolved");
    assert_eq!(
        files[0].data.as_ref().unwrap().raw(),
        "echo {{Param.Val}}",
        "Environment embedded file data is SESSION scope — must NOT be resolved during create_job"
    );
}

#[test]
fn test_scope_boundary_step_env_action_not_resolved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Val", "type": "STRING", "default": "x"}],
        "steps": [{
            "name": "S",
            "stepEnvironments": [{
                "name": "SE",
                "script": {"actions": {
                    "onEnter": {"command": "{{Param.Val}}"},
                    "onExit": {"command": "{{Param.Val}}"}
                }}
            }],
            "script": {"actions": {"onRun": {"command": "run"}}}
        }]
    }"#,
        &[],
    );
    let step_env = &job.steps[0].step_environments.as_ref().unwrap()[0];
    let script = step_env.script.as_ref().unwrap();
    assert_eq!(
        script.actions.on_enter.as_ref().unwrap().command.raw(),
        "{{Param.Val}}",
        "Step environment onEnter is SESSION scope — must NOT be resolved during create_job"
    );
    assert_eq!(
        script.actions.on_exit.as_ref().unwrap().command.raw(),
        "{{Param.Val}}",
        "Step environment onExit is SESSION scope — must NOT be resolved during create_job"
    );
}

#[test]
fn test_scope_boundary_script_let_bindings_carried_through() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Val", "type": "STRING", "default": "x"}],
        "steps": [{
            "name": "S",
            "script": {
                "let": ["myvar = Param.Val"],
                "actions": {"onRun": {"command": "echo", "args": ["{{myvar}}"]}}
            }
        }]
    }"#,
        &[],
    );
    let let_bindings = job.steps[0].script.let_bindings.as_ref().unwrap();
    assert_eq!(
        let_bindings[0], "myvar = Param.Val",
        "Script-level let bindings are SESSION/TASK scope — must be carried through as strings"
    );
}

// Verify TEMPLATE-scope fields ARE resolved (positive control)
#[test]
fn test_scope_boundary_template_scope_fields_are_resolved() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "{{Param.JobName}}",
        "parameterDefinitions": [
            {"name": "JobName", "type": "STRING", "default": "MyJob"}
        ],
        "steps": [{"name": "MyStep", "script": {"actions": {"onRun": {"command": "run"}}}}]
    }"#,
        &[],
    );
    assert_eq!(
        job.name, "MyJob",
        "Job name is TEMPLATE scope — must be resolved"
    );
    assert_eq!(
        job.steps[0].name, "MyStep",
        "Step name is a plain string — passed through as-is"
    );
}

// === Task parameter value validation (§3.4.2) ===

#[test]
fn test_string_task_param_value_too_long() {
    let long_val = "x".repeat(1025);
    let err = parse_and_create_err(
        &format!(
            r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{{
            "name": "S",
            "parameterSpace": {{
                "taskParameterDefinitions": [{{"name": "Val", "type": "STRING", "range": ["{long_val}"]}}]
            }},
            "script": {{"actions": {{"onRun": {{"command": "run"}}}}}}
        }}]
    }}"#
        ),
        &[],
    );
    assert!(
        err.contains("exceeds 1024 characters"),
        "Expected length error, got: {err}"
    );
}

#[test]
fn test_path_task_param_empty_value() {
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "E", "type": "STRING", "default": ""}],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Val", "type": "PATH", "range": ["{{Param.E}}"]}]
            },
            "script": {"actions": {"onRun": {"command": "run"}}}
        }]
    }"#,
        &[],
    );
    assert_eq!(
        err,
        "Validation error: Task parameter 'Val' range[0]: value must not resolve to an empty string"
    );
}

#[test]
fn test_string_task_param_empty_value_accepted() {
    // §3.4.2 sets a minimum length of 1 on <TaskParameterStringValue>, but
    // the reference implementation enforces it only for PATH — a STRING
    // range may contain empty elements, literal or resolved, and the job
    // is created successfully.
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "E", "type": "STRING", "default": ""}],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Val", "type": "STRING", "range": ["", "{{Param.E}}", "x"]}]
            },
            "script": {"actions": {"onRun": {"command": "run"}}}
        }]
    }"#,
        &[],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["Val"] {
        job::TaskParameter::String { range } => {
            assert_eq!(range, &["".to_string(), "".to_string(), "x".to_string()]);
        }
        other => panic!("Expected STRING task parameter, got {other:?}"),
    }
}

#[test]
fn test_path_task_param_value_too_long() {
    let long_val = "x".repeat(1025);
    let err = parse_and_create_err(
        &format!(
            r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{{
            "name": "S",
            "parameterSpace": {{
                "taskParameterDefinitions": [{{"name": "Val", "type": "PATH", "range": ["{long_val}"]}}]
            }},
            "script": {{"actions": {{"onRun": {{"command": "run"}}}}}}
        }}]
    }}"#
        ),
        &[],
    );
    assert!(
        err.contains("exceeds 1024 characters"),
        "Expected length error, got: {err}"
    );
}

#[test]
fn test_string_task_param_1024_chars_ok() {
    let val_1024 = "x".repeat(1024);
    let job = parse_and_create(
        &format!(
            r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{{
            "name": "S",
            "parameterSpace": {{
                "taskParameterDefinitions": [{{"name": "Val", "type": "STRING", "range": ["{val_1024}"]}}]
            }},
            "script": {{"actions": {{"onRun": {{"command": "run"}}}}}}
        }}]
    }}"#
        ),
        &[],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["Val"] {
        job::TaskParameter::String { range } => assert_eq!(range[0].len(), 1024),
        other => panic!("Expected String, got {:?}", other),
    }
}

// === Tests ported from Python v2023_09/test_create.py ===

#[test]
fn test_create_job_v2023_09_comprehensive() {
    // Comprehensive end-to-end test from Python test_create.py::TestCreateJob::test_v2023_09
    // Key: every format string has a job parameter reference, only job name & task parameter
    // range values should be evaluated at TEMPLATE scope.
    // Note: Rust validates INT/FLOAT list range values at parse time, so we use literal values
    // in list ranges and format strings only in range expressions and STRING ranges.
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "{{ Param.StringParam }}",
        "description": "job description",
        "jobEnvironments": [{
            "name": "JobEnv",
            "description": "desc",
            "script": {
                "embeddedFiles": [{"name": "File", "type": "TEXT", "data": "some data {{ Param.IntParam }}", "filename": "filename.txt", "runnable": false}],
                "actions": {
                    "onEnter": {"command": "{{ Param.IntParam }}", "args": ["{{ Param.FloatParam }}"], "timeout": 10},
                    "onExit": {"command": "{{ Param.IntParam }}", "args": ["{{ Param.FloatParam }}"], "timeout": 10}
                }
            }
        }],
        "parameterDefinitions": [
            {"name": "StringParam", "type": "STRING", "default": "TheOtherJobName"},
            {"name": "RangeExpressionParam", "type": "INT", "default": 75},
            {"name": "IntParam", "type": "INT", "default": 20},
            {"name": "FloatParam", "type": "FLOAT", "default": 20}
        ],
        "steps": [{
            "name": "StepName",
            "description": "desc",
            "stepEnvironments": [{
                "name": "StepEnv",
                "description": "desc",
                "script": {
                    "embeddedFiles": [{"name": "File", "type": "TEXT", "data": "some data {{ Param.IntParam }}", "filename": "filename.txt", "runnable": false}],
                    "actions": {
                        "onEnter": {"command": "{{ Param.IntParam }}", "args": ["{{ Param.FloatParam }}"], "timeout": 10},
                        "onExit": {"command": "{{ Param.IntParam }}", "args": ["{{ Param.FloatParam }}"], "timeout": 10}
                    }
                }
            }],
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "ParamE", "type": "INT", "range": "2 - {{ Param.RangeExpressionParam }}"},
                    {"name": "ParamI", "type": "INT", "range": [0, 10]},
                    {"name": "ParamF", "type": "FLOAT", "range": [1.1, 10.0]},
                    {"name": "ParamS", "type": "STRING", "range": ["foo", "{{ Param.StringParam }}"]}
                ],
                "combination": "ParamS * ParamF * ParamI * ParamE"
            },
            "script": {
                "embeddedFiles": [{"name": "File", "type": "TEXT", "data": "some data {{ Param.IntParam }}", "filename": "filename.txt", "runnable": false}],
                "actions": {"onRun": {"command": "{{ Param.IntParam }}", "args": ["{{ Param.FloatParam }}"], "timeout": 10}}
            }
        }]
    }"#,
        &[
            ("IntParam", "10"),
            ("FloatParam", "10"),
            ("RangeExpressionParam", "3"),
        ],
    );

    // Job name should be resolved (TEMPLATE scope)
    assert_eq!(job.name, "TheOtherJobName");
    assert_eq!(job.description.as_deref(), Some("job description"));

    // Job environments should carry through unresolved format strings
    let envs = job.job_environments.as_ref().unwrap();
    assert_eq!(envs.len(), 1);
    assert_eq!(envs[0].name, "JobEnv");

    // Step
    assert_eq!(job.steps.len(), 1);
    assert_eq!(job.steps[0].name, "StepName");

    // Parameter space ranges should be resolved
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["ParamE"] {
        job::TaskParameter::Int { range, .. } => match range {
            job::TaskParamRange::RangeExpr(r) => {
                // "2 - 3" resolves to values [2, 3]
                let vals: Vec<i64> = r.iter().collect();
                assert_eq!(vals, vec![2, 3]);
            }
            other => panic!("Expected RangeExpr, got {:?}", other),
        },
        other => panic!("Expected Int, got {:?}", other),
    }
    match &ps.task_parameter_definitions["ParamI"] {
        job::TaskParameter::Int { range, .. } => match range {
            job::TaskParamRange::List(v) => assert_eq!(v, &[0, 10]),
            other => panic!("Expected List, got {:?}", other),
        },
        other => panic!("Expected Int, got {:?}", other),
    }
    match &ps.task_parameter_definitions["ParamS"] {
        job::TaskParameter::String { range } => {
            assert_eq!(range, &["foo", "TheOtherJobName"]);
        }
        other => panic!("Expected String, got {:?}", other),
    }

    // Parameters should be populated
    assert_eq!(job.parameters.len(), 4);
    assert!(
        matches!(&job.parameters["StringParam"].value, openjd_expr::ExprValue::String(s) if s == "TheOtherJobName")
    );
    // INT/FLOAT params are stored as typed values
    assert!(matches!(
        &job.parameters["IntParam"].value,
        openjd_expr::ExprValue::Int(10)
    ));
    assert!(matches!(
        &job.parameters["FloatParam"].value,
        openjd_expr::ExprValue::Float(_)
    ));
    assert!(matches!(
        &job.parameters["RangeExpressionParam"].value,
        openjd_expr::ExprValue::Int(3)
    ));
}

#[test]
fn test_create_job_v2023_09_task_chunking() {
    // End-to-end test for TASK_CHUNKING extension from Python test_create.py
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Job {{ Param.IntParam }}",
        "parameterDefinitions": [
            {"name": "RangeExpressionParam", "type": "INT", "default": 75},
            {"name": "IntParam", "type": "INT", "default": 20}
        ],
        "steps": [{
            "name": "StepName",
            "parameterSpace": {
                "taskParameterDefinitions": [{
                    "name": "ParamE",
                    "type": "CHUNK[INT]",
                    "range": "2 - {{ Param.RangeExpressionParam }}",
                    "chunks": {
                        "defaultTaskCount": "{{Param.RangeExpressionParam}}",
                        "targetRuntimeSeconds": "{{Param.IntParam}}",
                        "rangeConstraint": "CONTIGUOUS"
                    }
                }],
                "combination": "ParamE"
            },
            "script": {"actions": {"onRun": {"command": "{{ Param.IntParam }}"}}}
        }]
    }"#,
        &[("IntParam", "10"), ("RangeExpressionParam", "3")],
    );

    assert_eq!(job.name, "Job 10");
    assert_eq!(
        job.extensions,
        Some(vec![openjd_model::ModelExtension::TaskChunking])
    );

    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["ParamE"] {
        job::TaskParameter::ChunkInt { range, chunks, .. } => {
            match range {
                job::TaskParamRange::RangeExpr(r) => {
                    // Range expression "2 - 3" resolves to values 2,3
                    let vals: Vec<i64> = r.iter().collect();
                    assert_eq!(vals, vec![2, 3]);
                }
                other => panic!("Expected RangeExpr, got {:?}", other),
            }
            assert_eq!(chunks.default_task_count, 3);
            assert_eq!(chunks.target_runtime_seconds, Some(10));
        }
        other => panic!("Expected ChunkInt, got {:?}", other),
    }
}

// ══════════════════════════════════════════════════════════════
// Resolved chunks.defaultTaskCount / .targetRuntimeSeconds bounds
//
// Both fields may be format strings, so their §3.4.1.5 minimums
// have an unknown value at decode (`validate_v2023_09::
// task_chunking` reads `as_i64()`, which is `None` for a format
// string) and are applied on the resolved value at job creation.
//
// A resolved out-of-range value is REJECTED, not clamped: the
// clamp silently ran the job with a chunk shape the author never
// asked for.
// ══════════════════════════════════════════════════════════════

/// A TASK_CHUNKING job template with one `CHUNK[INT]` task parameter whose
/// `chunks` block is `chunks_json`, and two unconstrained STRING parameters,
/// `Count` and `Seconds`, for use as resolved format strings.
fn chunk_bounds_job(chunks_json: &str) -> String {
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "parameterDefinitions": [
            {{"name": "Count", "type": "STRING"}},
            {{"name": "Seconds", "type": "STRING"}}
        ],
        "steps": [{{
            "name": "S",
            "parameterSpace": {{
                "taskParameterDefinitions": [{{
                    "name": "P",
                    "type": "CHUNK[INT]",
                    "range": "1-10",
                    "chunks": {chunks_json}
                }}],
                "combination": "P"
            }},
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#
    )
}

/// The resolved `chunks` block of the job's only chunked task parameter.
fn chunks_of(job: &job::Job) -> &job::ResolvedChunks {
    match &job.steps[0]
        .parameter_space
        .as_ref()
        .unwrap()
        .task_parameter_definitions["P"]
    {
        job::TaskParameter::ChunkInt { chunks, .. } => chunks,
        other => panic!("Expected ChunkInt, got {other:?}"),
    }
}

/// `defaultTaskCount` has a minimum of 1, so a resolved `0` must be rejected,
/// not clamped with `.max(1)` into a 1-task chunk.
#[test]
fn test_resolved_chunk_default_task_count_zero_rejected() {
    let msg = parse_and_create_err(
        &chunk_bounds_job(
            r#"{"defaultTaskCount": "{{Param.Count}}", "rangeConstraint": "CONTIGUOUS"}"#,
        ),
        &[("Count", "0"), ("Seconds", "1")],
    );
    assert!(
        msg.contains("chunks.defaultTaskCount: resolved to 0, but must be >= 1"),
        "Missing bound rejection in error output:\nGot:\n{msg}"
    );
}

/// The boundary value is accepted, and it is carried through as 1 rather than
/// coming out of a clamp that would produce 1 for any value <= 1.
#[test]
fn test_resolved_chunk_default_task_count_one_accepted() {
    let job = parse_and_create(
        &chunk_bounds_job(
            r#"{"defaultTaskCount": "{{Param.Count}}", "rangeConstraint": "CONTIGUOUS"}"#,
        ),
        &[("Count", "1"), ("Seconds", "1")],
    );
    assert_eq!(chunks_of(&job).default_task_count, 1);
}

#[test]
fn test_resolved_chunk_target_runtime_seconds_negative_rejected() {
    let msg = parse_and_create_err(
        &chunk_bounds_job(
            r#"{"defaultTaskCount": 2, "targetRuntimeSeconds": "{{Param.Seconds}}", "rangeConstraint": "CONTIGUOUS"}"#,
        ),
        &[("Count", "2"), ("Seconds", "-1")],
    );
    assert!(
        msg.contains("chunks.targetRuntimeSeconds: resolved to -1, but must be >= 0"),
        "Missing bound rejection in error output:\nGot:\n{msg}"
    );
}

/// `targetRuntimeSeconds` bottoms out at 0, not 1, so `0` is in range and must
/// survive as 0.
#[test]
fn test_resolved_chunk_target_runtime_seconds_zero_accepted() {
    let job = parse_and_create(
        &chunk_bounds_job(
            r#"{"defaultTaskCount": 2, "targetRuntimeSeconds": "{{Param.Seconds}}", "rangeConstraint": "CONTIGUOUS"}"#,
        ),
        &[("Count", "2"), ("Seconds", "0")],
    );
    assert_eq!(chunks_of(&job).target_runtime_seconds, Some(0));
}

// === Tests ported from Python test_create_job.py ===

#[test]
fn test_create_job_rejects_mismatched_association_lengths() {
    // create_job must catch mismatched association lengths, not defer to iterator
    let err = parse_and_create_err(
        r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Job",
            "steps": [{
                "name": "Step",
                "parameterSpace": {
                    "taskParameterDefinitions": [
                        {"name": "A", "type": "INT", "range": "1-10"},
                        {"name": "B", "type": "INT", "range": [1, 2]}
                    ],
                    "combination": "(A,B)"
                },
                "script": {"actions": {"onRun": {"command": "do something"}}}
            }]
        }"#,
        &[],
    );
    assert!(
        err.contains("same number of values"),
        "Expected association length mismatch error from create_job, got: {err}"
    );
}

#[test]
fn test_uneven_parameter_space_association() {
    let td = TestDirs::new();
    // Association with mismatched lengths should fail during create_job or iteration
    let v: serde_json::Value = serde_saphyr::from_str(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Job",
        "steps": [{
            "name": "Step",
            "parameterSpace": {
                "taskParameterDefinitions": [
                    {"name": "A", "type": "INT", "range": "1-10"},
                    {"name": "B", "type": "INT", "range": [1, 2]}
                ],
                "combination": "(A,B)"
            },
            "script": {"actions": {"onRun": {"command": "do something"}}}
        }]
    }"#,
    )
    .unwrap();
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();
    let processed = preprocess_job_parameters(
        &jt,
        &JobParameterInputValues::new(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: true,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    let result = create_job(&jt, &[], &processed, &jt.default_validation_context());
    // The error may occur at create_job or at iteration time
    match result {
        Err(e) => {
            let msg = e.to_string();
            assert!(
                msg.contains("same number of values")
                    || msg.contains("same length")
                    || msg.contains("identical ranges")
                    || msg.contains("argument lengths"),
                "Expected association length mismatch error, got: {msg}"
            );
        }
        Ok(job) => {
            // If create_job succeeds, the error should occur during iteration
            let ps = job.steps[0].parameter_space.as_ref().unwrap();
            let err = openjd_model::StepParameterSpaceIterator::new(ps);
            match err {
                Err(e) => {
                    let msg = e.to_string();
                    assert!(
                        msg.contains("same number of values")
                            || msg.contains("same length")
                            || msg.contains("identical ranges")
                            || msg.contains("argument lengths"),
                        "Expected association length mismatch error, got: {msg}"
                    );
                }
                Ok(_) => panic!("Expected error from StepParameterSpaceIterator::new"),
            }
        }
    }
}

#[test]
fn test_create_job_fails_to_instantiate_name_too_long() {
    // In Python, job name exceeding 128 chars fails at create_job.
    // In Rust, the name length is validated at decode time, not create_job time.
    // This test verifies that a 256-char name in the template itself is rejected.
    let long_name = "a".repeat(256);
    let template = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "{long_name}",
        "steps": [{{"name": "Step", "script": {{"actions": {{"onRun": {{"command": "do something"}}}}}}}}]
    }}"#
    );
    let v: serde_json::Value = serde_saphyr::from_str(&template).unwrap();
    let err = decode_job_template(v, None, &CallerLimits::default()).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("128")
            || msg.contains("too long")
            || msg.contains("at most")
            || msg.contains("characters"),
        "Expected name too long error, got: {msg}"
    );
}

#[test]
fn test_create_job_resolved_name_with_control_chars_rejected() {
    // §1.1.1 forbids control (Cc) characters in the *resolved* job name.
    // Template validation checks this only when the name is fully static;
    // an interpolated name is only known at job creation.
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "render-{{ Param.Suffix }}",
        "parameterDefinitions": [{"name": "Suffix", "type": "STRING"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
    }"#;
    let err = parse_and_create_err(template, &[("Suffix", "a\nb")]);
    assert_eq!(
        err,
        "Validation error: Job name must not contain control characters"
    );
}

#[test]
fn test_create_job_resolved_name_without_control_chars_ok() {
    // Passing control for the job-creation control-character check.
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "render-{{ Param.Suffix }}",
        "parameterDefinitions": [{"name": "Suffix", "type": "STRING"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
    }"#;
    let job = parse_and_create(template, &[("Suffix", "final")]);
    assert_eq!(job.name, "render-final");
}

// === Tests ported from Python _internal/test_create_job.py ===
// The _internal tests test instantiate_model internals. Most are Python-specific
// (Pydantic model construction). The key behavioral tests are already covered above.
// The following tests cover the remaining behavioral gaps.

#[test]
fn test_preprocess_reports_extra_with_environments() {
    let td = TestDirs::new();
    let jt_val = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "test",
        "steps": [{"name": "step", "script": {"actions": {"onRun": {"command": "do thing"}}}}]
    }"#,
    );
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let et_val = yaml_val(
        r#"{
        "specificationVersion": "environment-2023-09",
        "parameterDefinitions": [{"name": "ThisIsKnown", "type": "STRING"}],
        "environment": {"name": "env", "script": {"actions": {"onEnter": {"command": "do thing"}}}}
    }"#,
    );
    let et = decode_environment_template(et_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "ThisIsUnknown".into(),
        openjd_expr::ExprValue::String("value".into()),
    );
    input.insert(
        "ThisIsKnown".into(),
        openjd_expr::ExprValue::String("value".into()),
    );
    let err = preprocess_job_parameters(
        &jt,
        &input,
        &[(&et).into()],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("ThisIsUnknown"),
        "Expected extra param error, got: {err}"
    );
}

#[test]
fn test_preprocess_reports_missing_with_environments() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "ThisIsNotDefined", "type": "STRING"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let et_val = yaml_val(
        r#"{
        "specificationVersion": "environment-2023-09",
        "parameterDefinitions": [{"name": "ThisIsAlsoMissing", "type": "STRING"}],
        "environment": {"name": "env", "script": {"actions": {"onEnter": {"command": "do thing"}}}}
    }"#,
    );
    let et = decode_environment_template(et_val, None, &CallerLimits::default()).unwrap();
    let input = JobParameterInputValues::new();
    let err = preprocess_job_parameters(
        &jt,
        &input,
        &[(&et).into()],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("ThisIsNotDefined"),
        "Expected missing param error, got: {msg}"
    );
    assert!(
        msg.contains("ThisIsAlsoMissing"),
        "Expected missing env param error, got: {msg}"
    );
}

#[test]
fn test_preprocess_collects_defaults_with_environments() {
    let td = TestDirs::new();
    let jt_val =
        minimal_job_template(r#"{"name": "Foo", "type": "STRING", "default": "defaultValue"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let et_val = yaml_val(
        r#"{
        "specificationVersion": "environment-2023-09",
        "parameterDefinitions": [{"name": "Bar", "type": "STRING", "default": "alsoDefaultValue"}],
        "environment": {"name": "env", "script": {"actions": {"onEnter": {"command": "do thing"}}}}
    }"#,
    );
    let et = decode_environment_template(et_val, None, &CallerLimits::default()).unwrap();
    let input = JobParameterInputValues::new();
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[(&et).into()],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(
        matches!(result["Foo"].value, openjd_expr::ExprValue::String(ref s) if s == "defaultValue")
    );
    assert!(
        matches!(result["Bar"].value, openjd_expr::ExprValue::String(ref s) if s == "alsoDefaultValue")
    );
}

#[test]
fn test_preprocess_checks_constraints_with_environments() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "STRING", "maxLength": 1}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let et_val = yaml_val(
        r#"{
        "specificationVersion": "environment-2023-09",
        "parameterDefinitions": [{"name": "Bar", "type": "STRING", "minLength": 5}],
        "environment": {"name": "env", "script": {"actions": {"onEnter": {"command": "do thing"}}}}
    }"#,
    );
    let et = decode_environment_template(et_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("two".into()));
    input.insert("Bar".into(), openjd_expr::ExprValue::String("one".into()));
    let err = preprocess_job_parameters(
        &jt,
        &input,
        &[(&et).into()],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap_err();
    // Both parameter-level constraint violations must surface in the same
    // result — the function accumulates errors instead of failing on the
    // first one. Asserting on the full message (including the
    // `Validation error:` Display prefix and the exact ordering produced
    // by `merge_job_parameter_definitions`, which processes environment
    // templates before the job template) guards against (a) silent extra
    // errors slipping in and (b) regression to fail-fast behaviour, which
    // would shorten the message.
    assert_eq!(
        err.to_string(),
        "Validation error: \
         Parameter 'Bar': value length 3 is less than minimum 5\n\
         Parameter 'Foo': value length 3 exceeds maximum 1",
    );
}

#[test]
fn test_preprocess_collects_multiple_errors() {
    let td = TestDirs::new();
    // Extra param, missing param, and constraint violation — at least one should be reported
    let jt_val = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "test",
        "parameterDefinitions": [
            {"name": "Foo", "type": "STRING", "maxLength": 1},
            {"name": "Buz", "type": "STRING"}
        ],
        "steps": [{"name": "step", "script": {"actions": {"onRun": {"command": "do thing"}}}}]
    }"#,
    );
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("two".into()));
    input.insert("Bar".into(), openjd_expr::ExprValue::String("three".into()));
    let err = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap_err();
    // All three error categories must surface together, in the documented
    // order (per-parameter input violations → extras → missing required).
    // Asserting the full message content prevents regressions that would
    // (a) reorder these categories, (b) drop one silently, or (c) revert
    // to fail-fast where only the first would appear.
    assert_eq!(
        err.to_string(),
        "Validation error: \
         Parameter 'Foo': value length 3 exceeds maximum 1\n\
         Job parameter values provided for parameters that are not defined in the template: Bar\n\
         Values missing for required job parameters: Buz",
    );
}

#[test]
fn test_preprocess_ignores_defaults_when_value_provided() {
    let td = TestDirs::new();
    let jt_val =
        minimal_job_template(r#"{"name": "Foo", "type": "STRING", "default": "defaultValue"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Foo".into(),
        openjd_expr::ExprValue::String("FooValue".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(
        matches!(result["Foo"].value, openjd_expr::ExprValue::String(ref s) if s == "FooValue")
    );
}

#[test]
fn test_preprocess_string_constraint_violation_message() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "STRING", "maxLength": 1}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("two".into()));
    let err = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("Foo")
            && (msg.contains("1") || msg.contains("maximum") || msg.contains("exceed")),
        "Expected constraint message mentioning Foo and length limit, got: {msg}"
    );
}

// ══════════════════════════════════════════════════════════════
// Category B: Type coercion in preprocess_job_parameters
// ══════════════════════════════════════════════════════════════

fn expr_job_template_with_param(param_json: &str) -> serde_json::Value {
    yaml_val(&format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "test",
        "parameterDefinitions": [{param_json}],
        "steps": [{{"name": "step", "script": {{"actions": {{"onRun": {{"command": "do thing"}}}}}}}}]
    }}"#
    ))
}

#[test]
fn test_preprocess_int_to_float_coercion() {
    let td = TestDirs::new();
    // Providing an Int value for a FLOAT param should coerce Int→Float
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "FLOAT"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::Int(42));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    match &result["Foo"].value {
        openjd_expr::ExprValue::Float(f) => assert_eq!(f.value(), 42.0),
        other => panic!("Expected Float, got {:?}", other),
    }
}

#[test]
fn test_preprocess_float_to_int_coercion_whole() {
    let td = TestDirs::new();
    // Float(5.0) for INT param → coerces to Int(5)
    // Use env-only param to avoid check_constraints on raw value
    let jt_val = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "test",
        "steps": [{"name": "step", "script": {"actions": {"onRun": {"command": "do thing"}}}}]
    }"#,
    );
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let et_val = minimal_env_template(r#"{"name": "Foo", "type": "INT"}"#);
    let et = decode_environment_template(et_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Foo".into(),
        openjd_expr::ExprValue::Float(openjd_expr::value::Float64::new(5.0).unwrap()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[(&et).into()],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::Int(5)
    ));
}

#[test]
fn test_preprocess_float_to_int_coercion_fractional_falls_through() {
    let td = TestDirs::new();
    // Float(5.5) for INT param → can't coerce losslessly, returns error
    let jt_val = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "test",
        "steps": [{"name": "step", "script": {"actions": {"onRun": {"command": "do thing"}}}}]
    }"#,
    );
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let et_val = minimal_env_template(r#"{"name": "Foo", "type": "INT"}"#);
    let et = decode_environment_template(et_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Foo".into(),
        openjd_expr::ExprValue::Float(openjd_expr::value::Float64::new(5.5).unwrap()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[(&et).into()],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    );
    assert!(result.is_err());
    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("not a valid integer"),
        "Expected integer coercion error, got: {msg}"
    );
}

#[test]
fn test_preprocess_bool_coercion_true() {
    let td = TestDirs::new();
    // String "true" for BOOL param → Bool(true)
    let jt_val = expr_job_template_with_param(r#"{"name": "Foo", "type": "BOOL"}"#);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("true".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::Bool(true)
    ));
}

#[test]
fn test_preprocess_bool_coercion_false() {
    let td = TestDirs::new();
    let jt_val = expr_job_template_with_param(r#"{"name": "Foo", "type": "BOOL"}"#);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("false".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::Bool(false)
    ));
}

#[test]
fn test_preprocess_bool_coercion_yes() {
    let td = TestDirs::new();
    let jt_val = expr_job_template_with_param(r#"{"name": "Foo", "type": "BOOL"}"#);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("yes".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::Bool(true)
    ));
}

#[test]
fn test_preprocess_bool_coercion_0() {
    let td = TestDirs::new();
    let jt_val = expr_job_template_with_param(r#"{"name": "Foo", "type": "BOOL"}"#);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("0".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::Bool(false)
    ));
}

#[test]
fn test_preprocess_bool_invalid_string() {
    let td = TestDirs::new();
    // check_constraints catches invalid bool before coercion
    let jt_val = expr_job_template_with_param(r#"{"name": "Foo", "type": "BOOL"}"#);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("maybe".into()));
    let err = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("not a valid bool"), "got: {err}");
}

#[test]
fn test_preprocess_bool_from_bool_value() {
    let td = TestDirs::new();
    // Bool(true) for BOOL param → passes through (already correct type)
    let jt_val = expr_job_template_with_param(r#"{"name": "Foo", "type": "BOOL"}"#);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::Bool(true));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::Bool(true)
    ));
}

#[test]
fn test_preprocess_range_expr_coercion() {
    let td = TestDirs::new();
    // String "1-10" for RANGE_EXPR param → RangeExpr
    let jt_val = expr_job_template_with_param(r#"{"name": "Foo", "type": "RANGE_EXPR"}"#);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("1-10".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::RangeExpr(_)
    ));
}

#[test]
fn test_preprocess_range_expr_invalid_stays_string() {
    let td = TestDirs::new();
    // Invalid range expr string is caught by check_constraints
    let jt_val = expr_job_template_with_param(r#"{"name": "Foo", "type": "RANGE_EXPR"}"#);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Foo".into(),
        openjd_expr::ExprValue::String("not-a-range".into()),
    );
    let err = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("not a valid range"), "got: {err}");
}

/// The extensions of a document whose RANGE_EXPR Job Parameter's length
/// is not checked (§2.10).
const EXPR_ONLY: &[&str] = &["EXPR"];
/// The extensions of a document whose RANGE_EXPR Job Parameter's length
/// is checked as written and in canonical form (§2.10).
const WITH_ENV_PARAMS: &[&str] = &["ENV_PARAMS", "EXPR"];

/// A Job Template listing `exts` with the one parameter definition `def`.
fn range_expr_job_template(exts: &[&str], def: &str) -> openjd_model::template::JobTemplate {
    let v = yaml_val(&format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": {exts:?},
        "name": "test",
        "parameterDefinitions": [{def}],
        "steps": [{{"name": "step", "script": {{"actions": {{"onRun": {{"command": "do thing"}}}}}}}}]
    }}"#
    ));
    decode_job_template(v, Some(WITH_ENV_PARAMS), &CallerLimits::default()).unwrap()
}

/// An Environment Template listing `exts` with the one parameter
/// definition `def`.
fn range_expr_env_template(
    exts: &[&str],
    def: &str,
) -> openjd_model::template::EnvironmentTemplate {
    let v = yaml_val(&format!(
        r#"{{
        "specificationVersion": "environment-2023-09",
        "extensions": {exts:?},
        "parameterDefinitions": [{def}],
        "environment": {{"name": "env", "script": {{"actions": {{"onEnter": {{"command": "bar"}}}}}}}}
    }}"#
    ));
    decode_environment_template(v, Some(WITH_ENV_PARAMS), &CallerLimits::default()).unwrap()
}

/// The path options the RANGE_EXPR length tests preprocess with.
fn range_expr_path_options(td: &TestDirs) -> openjd_model::PathParameterOptions<'_> {
    openjd_model::PathParameterOptions {
        job_template_dir: td.cwd(),
        current_working_dir: td.cwd(),
        allow_template_dir_walk_up: false,
        path_format: PathFormat::host(),
        allow_uri_path_values: true,
    }
}

/// Preprocess one RANGE_EXPR Job Parameter `Foo` declared by a Job
/// Template listing `exts` with definition `def`, and by the Environment
/// Templates `envs`, submitting `submitted` when given, else taking the
/// `default`. Returns the value `Foo` is given.
fn preprocess_range_expr_with(
    exts: &[&str],
    def: &str,
    envs: &[openjd_model::AttachedEnvironmentTemplate<'_>],
    submitted: Option<openjd_expr::ExprValue>,
) -> Result<openjd_expr::ExprValue, String> {
    let td = TestDirs::new();
    let jt = range_expr_job_template(exts, def);
    let mut input = JobParameterInputValues::new();
    if let Some(v) = submitted {
        input.insert("Foo".into(), v);
    }
    preprocess_job_parameters(&jt, &input, envs, &range_expr_path_options(&td))
        .map(|r| r["Foo"].value.clone())
        .map_err(|e| e.to_string())
}

/// The value submitted for `Foo` in a RANGE_EXPR length row.
enum Submit {
    /// Nothing: `Foo` takes its `default`.
    Nothing,
    /// A string.
    Str(&'static str),
    /// A range_expr, parsed from this text.
    Range(&'static str),
    /// An integer.
    Int(i64),
    /// A float with this spelling.
    Float(&'static str),
}

/// What preprocessing `Foo` must give in a RANGE_EXPR length row.
enum Outcome {
    /// A value.
    Accepted,
    /// A range_expr whose text is this.
    Stored(&'static str),
    /// The error `Validation error: <this>`.
    ErrorMessage(&'static str),
    /// This whole error.
    Error(&'static str),
}

/// §2.10 and §1.2.1: a RANGE_EXPR Job Parameter's value meets the
/// minLength and maxLength of the definitions whose document lists
/// ENV_PARAMS, as written and in canonical form, with the tightest such
/// bound when several documents declare it. A definition in a document
/// without ENV_PARAMS constrains no length. A
/// submitted range_expr has only its canonical form. Each row is the Job
/// Template's extensions and definition, the Environment Template's, if
/// any, the value submitted, and the outcome.
#[test]
fn range_expr_job_parameter_length() {
    const MAX3: &str = r#"{"name": "Foo", "type": "RANGE_EXPR", "maxLength": 3}"#;
    const MIN3: &str = r#"{"name": "Foo", "type": "RANGE_EXPR", "minLength": 3}"#;
    const MIN4: &str = r#"{"name": "Foo", "type": "RANGE_EXPR", "minLength": 4}"#;
    const MIN5: &str = r#"{"name": "Foo", "type": "RANGE_EXPR", "minLength": 5}"#;
    const MIN4_DEFAULT: &str =
        r#"{"name": "Foo", "type": "RANGE_EXPR", "minLength": 4, "default": "1-3:2"}"#;
    const PLAIN: &str = r#"{"name": "Foo", "type": "RANGE_EXPR"}"#;
    const PLAIN_DEFAULT: &str = r#"{"name": "Foo", "type": "RANGE_EXPR", "default": "1-3:2"}"#;
    const MIN2: &str = r#"{"name": "Foo", "type": "RANGE_EXPR", "minLength": 2}"#;
    const MAX12: &str = r#"{"name": "Foo", "type": "RANGE_EXPR", "maxLength": 12}"#;
    const MAX20: &str = r#"{"name": "Foo", "type": "RANGE_EXPR", "maxLength": 20}"#;
    const TOO_LONG: &str = "Parameter 'Foo': value '1,2,3' length 5 exceeds maximum 3";
    const CANONICAL_SHORT: &str =
        "Parameter 'Foo': canonical form '1,3' length 3 is less than minimum 4";
    type Env = Option<(&'static [&'static str], &'static str)>;
    use Outcome::*;
    use Submit::*;
    type Row = (&'static [&'static str], &'static str, Env, Submit, Outcome);
    let rows: [(&str, Row); 32] = [
        // Without ENV_PARAMS, no length is checked.
        (
            "no ENV_PARAMS: 1,2,3 is accepted under maxLength 3 and stored as 1-3",
            (EXPR_ONLY, MAX3, None, Str("1,2,3"), Stored("1-3")),
        ),
        (
            "no ENV_PARAMS: 1-3:2 is accepted under minLength 4 and stored as 1,3",
            (EXPR_ONLY, MIN4, None, Str("1-3:2"), Stored("1,3")),
        ),
        (
            "no ENV_PARAMS: an integer 12345 is accepted under maxLength 3",
            (EXPR_ONLY, MAX3, None, Int(12345), Stored("12345")),
        ),
        (
            "no ENV_PARAMS: a submitted range_expr 1-1000 is accepted under maxLength 3",
            (EXPR_ONLY, MAX3, None, Range("1-1000"), Stored("1-1000")),
        ),
        (
            "no ENV_PARAMS: a default 1-3:2 is accepted under minLength 4",
            (EXPR_ONLY, MIN4_DEFAULT, None, Nothing, Stored("1,3")),
        ),
        (
            "no ENV_PARAMS: an invalid string is invalid, whatever its length",
            (
                EXPR_ONLY,
                MAX3,
                None,
                Str("abcdef"),
                ErrorMessage(
                    "Parameter 'Foo': Value 'abcdef' is not a valid range expression: Expected \
                     integer in 'abcdef'",
                ),
            ),
        ),
        // With ENV_PARAMS, a submitted string must satisfy minLength and
        // maxLength both as written and in canonical form.
        (
            "as written: 1,2,3 is too long, although its canonical form 1-3 fits",
            (WITH_ENV_PARAMS, MAX3, None, Str("1,2,3"), ErrorMessage(TOO_LONG)),
        ),
        (
            "as written: 1-3 fits and is stored as its range_expr",
            (WITH_ENV_PARAMS, MAX3, None, Str("1-3"), Stored("1-3")),
        ),
        // An integer is written as its decimal string, as it is coerced.
        (
            "as written: an integer 12345 is '12345', over maxLength 3",
            (
                WITH_ENV_PARAMS,
                MAX3,
                None,
                Int(12345),
                ErrorMessage("Parameter 'Foo': value '12345' length 5 exceeds maximum 3"),
            ),
        ),
        (
            "as written: an integer 5 is '5', under minLength 3",
            (
                WITH_ENV_PARAMS,
                MIN3,
                None,
                Int(5),
                ErrorMessage("Parameter 'Foo': value '5' length 1 is less than minimum 3"),
            ),
        ),
        (
            "as written: an integer 123 fits maxLength 3",
            (WITH_ENV_PARAMS, MAX3, None, Int(123), Stored("123")),
        ),
        // A float is written in its spelling, as it is coerced.
        (
            "as written: a float spelled 12345 is over maxLength 3",
            (
                WITH_ENV_PARAMS,
                MAX3,
                None,
                Float("12345"),
                ErrorMessage("Parameter 'Foo': value '12345' length 5 exceeds maximum 3"),
            ),
        ),
        (
            "as written: a float spelled 5 is under minLength 3",
            (
                WITH_ENV_PARAMS,
                MIN3,
                None,
                Float("5"),
                ErrorMessage("Parameter 'Foo': value '5' length 1 is less than minimum 3"),
            ),
        ),
        (
            "as written: minLength is inclusive",
            (WITH_ENV_PARAMS, MIN3, None, Str("1-3"), Accepted),
        ),
        (
            // A submitted range_expr has no spelling but its canonical
            // form, so that is checked.
            "canonical: a submitted range_expr 1,2,3 is 1-3, which fits",
            (WITH_ENV_PARAMS, MAX3, None, Range("1,2,3"), Accepted),
        ),
        (
            "canonical: a submitted range_expr 1-1000 is too long",
            (
                WITH_ENV_PARAMS,
                MAX3,
                None,
                Range("1-1000"),
                ErrorMessage("Parameter 'Foo': canonical form '1-1000' length 6 exceeds maximum 3"),
            ),
        ),
        (
            "canonical: 1-3:2 fits minLength 4 as written, its canonical form 1,3 does not",
            (WITH_ENV_PARAMS, MIN4, None, Str("1-3:2"), ErrorMessage(CANONICAL_SHORT)),
        ),
        (
            "canonical: a submitted range_expr 1-3:2 is 1,3, below minLength 4",
            (WITH_ENV_PARAMS, MIN4, None, Range("1-3:2"), ErrorMessage(CANONICAL_SHORT)),
        ),
        // §1.2.1: a RANGE_EXPR `default` that an Environment Template
        // supplies, constrained by the Job Template's maxLength or
        // minLength, is checked when the Job is created, when the Job
        // Template lists ENV_PARAMS.
        (
            "merged default: 1,2,3 is too long as written for an ENV_PARAMS maxLength 3",
            (
                WITH_ENV_PARAMS,
                MAX3,
                Some((EXPR_ONLY, r#"{"name": "Foo", "type": "RANGE_EXPR", "default": "1,2,3"}"#)),
                Nothing,
                ErrorMessage(TOO_LONG),
            ),
        ),
        (
            "merged default: 1,2,3 is accepted for an EXPR-only maxLength 3",
            (
                EXPR_ONLY,
                MAX3,
                Some((EXPR_ONLY, r#"{"name": "Foo", "type": "RANGE_EXPR", "default": "1,2,3"}"#)),
                Nothing,
                Stored("1-3"),
            ),
        ),
        (
            // Satisfiability uses every definition's lengths, whatever its
            // document lists, so an EXPR-only maxLength 3 and an EXPR-only
            // minLength 5 still conflict.
            "merged: EXPR-only minLength 5 and maxLength 3 have no valid length",
            (
                EXPR_ONLY,
                MAX3,
                Some((EXPR_ONLY, MIN5)),
                Str("1-3"),
                Error(
                    "Validation error: Parameter 'Foo': merged RANGE_EXPR constraints have no \
                     valid length (minLength 5 > maxLength 3)",
                ),
            ),
        ),
        (
            "merged default: 1-3 fits an ENV_PARAMS maxLength 3",
            (
                WITH_ENV_PARAMS,
                MAX3,
                Some((EXPR_ONLY, r#"{"name": "Foo", "type": "RANGE_EXPR", "default": "1-3"}"#)),
                Nothing,
                Accepted,
            ),
        ),
        // Each definition's minLength and maxLength keep the rule of the
        // document that contains it (conformance ENV_PARAMS JB-155,
        // JB-156), so a merged value is checked, as written and in
        // canonical form, against the definitions whose document lists
        // ENV_PARAMS only. "1-3:2" is 5 characters, and its canonical form
        // "1,3" is 3.
        (
            "each document: the Job Template's ENV_PARAMS minLength, the Environment's default",
            (
                WITH_ENV_PARAMS,
                MIN4,
                Some((EXPR_ONLY, PLAIN_DEFAULT)),
                Nothing,
                ErrorMessage(CANONICAL_SHORT),
            ),
        ),
        (
            "each document: the Environment's ENV_PARAMS minLength, the Job Template's default",
            (
                EXPR_ONLY,
                PLAIN_DEFAULT,
                Some((WITH_ENV_PARAMS, MIN4)),
                Nothing,
                ErrorMessage(CANONICAL_SHORT),
            ),
        ),
        (
            "each document: the Environment's ENV_PARAMS minLength, a submitted value",
            (
                EXPR_ONLY,
                PLAIN,
                Some((WITH_ENV_PARAMS, MIN4)),
                Str("1-3:2"),
                ErrorMessage(CANONICAL_SHORT),
            ),
        ),
        (
            // The constraint is declared only in an EXPR-only document, so
            // it is not checked, although the other document, which
            // supplies the `default`, lists ENV_PARAMS.
            "each document: an EXPR-only Job Template's minLength",
            (EXPR_ONLY, MIN4, Some((WITH_ENV_PARAMS, PLAIN_DEFAULT)), Nothing, Accepted),
        ),
        (
            "each document: an EXPR-only Environment's minLength",
            (WITH_ENV_PARAMS, PLAIN, Some((EXPR_ONLY, MIN4_DEFAULT)), Nothing, Accepted),
        ),
        (
            "each document: an EXPR-only Environment's maxLength, a submitted value",
            (WITH_ENV_PARAMS, PLAIN, Some((EXPR_ONLY, MAX3)), Str("1,2,3"), Stored("1-3")),
        ),
        // Merging tightens constraints, so across the definitions whose
        // document lists ENV_PARAMS the canonical form is bounded by the
        // largest minLength and the smallest maxLength, whichever document
        // declares it. "1-3:2" (5 characters) meets minLength 2 and 4 as
        // written; its canonical form "1,3" (3) meets 2 but not 4.
        // "14,12,16-18" (11 characters) meets maxLength 12 and 20 as
        // written; its canonical form "12-16:2,17,18" (13) meets 20 but
        // not 12.
        (
            "tightest: minLength 4 in the Environment",
            (
                WITH_ENV_PARAMS,
                MIN2,
                Some((WITH_ENV_PARAMS, MIN4)),
                Str("1-3:2"),
                Error("Validation error: Parameter 'Foo': canonical form '1,3' length 3 is less than minimum 4"),
            ),
        ),
        (
            "tightest: minLength 4 in the Job Template",
            (
                WITH_ENV_PARAMS,
                MIN4,
                Some((WITH_ENV_PARAMS, MIN2)),
                Str("1-3:2"),
                Error("Validation error: Parameter 'Foo': canonical form '1,3' length 3 is less than minimum 4"),
            ),
        ),
        (
            "tightest: maxLength 12 in the Environment",
            (
                WITH_ENV_PARAMS,
                MAX20,
                Some((WITH_ENV_PARAMS, MAX12)),
                Str("14,12,16-18"),
                Error("Validation error: Parameter 'Foo': canonical form '12-16:2,17,18' length 13 exceeds maximum 12"),
            ),
        ),
        (
            "tightest: maxLength 12 in the Job Template",
            (
                WITH_ENV_PARAMS,
                MAX12,
                Some((WITH_ENV_PARAMS, MAX20)),
                Str("14,12,16-18"),
                Error("Validation error: Parameter 'Foo': canonical form '12-16:2,17,18' length 13 exceeds maximum 12"),
            ),
        ),
    ];
    crate::env_params_common::table(&rows, |(job_exts, job_def, env, submit, outcome)| {
        let envs: Vec<_> = env
            .iter()
            .map(|(exts, def)| range_expr_env_template(exts, def))
            .collect();
        let submitted = match submit {
            Nothing => None,
            Str(v) => Some(openjd_expr::ExprValue::String((*v).into())),
            Int(v) => Some(openjd_expr::ExprValue::Int(*v)),
            Float(v) => Some(openjd_expr::ExprValue::Float(
                openjd_expr::value::Float64::with_str(v.parse().unwrap(), (*v).into()).unwrap(),
            )),
            Range(v) => Some(openjd_expr::ExprValue::RangeExpr(
                v.parse::<openjd_expr::RangeExpr>().unwrap(),
            )),
        };
        let attached: Vec<_> = envs
            .iter()
            .map(openjd_model::AttachedEnvironmentTemplate::new)
            .collect();
        let result = preprocess_range_expr_with(job_exts, job_def, &attached, submitted);
        match outcome {
            Accepted => assert!(result.is_ok(), "got: {result:?}"),
            Stored(text) => {
                let v = result.unwrap();
                assert!(
                    matches!(&v, openjd_expr::ExprValue::RangeExpr(r) if r.to_string() == *text),
                    "got: {v:?}"
                );
            }
            ErrorMessage(text) => {
                let err = result.unwrap_err();
                assert_eq!(err, format!("Validation error: {text}"));
            }
            Error(whole) => assert_eq!(result.unwrap_err(), *whole),
        }
    });
}

#[test]
fn test_create_job_range_expr_length_without_env_params_ignores_canonical_form() {
    // `create_job` re-checks the Job Template's own parameters against the
    // value `preprocess_job_parameters` returns, a range_expr. Without
    // ENV_PARAMS that re-check must not apply minLength to its canonical
    // form: "1,3", the canonical form of "1-3:2", is shorter than minLength
    // 4 (§2.10).
    let td = TestDirs::new();
    let jt = range_expr_job_template(
        EXPR_ONLY,
        r#"{"name": "Foo", "type": "RANGE_EXPR", "minLength": 4}"#,
    );
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("1-3:2".into()));
    let processed =
        preprocess_job_parameters(&jt, &input, &[], &range_expr_path_options(&td)).unwrap();
    create_job(&jt, &[], &processed, &jt.default_validation_context()).unwrap();
}

#[test]
fn test_create_job_range_expr_length_with_env_params_checks_canonical_form() {
    // `create_job` re-checks a range_expr value through
    // `MergedParameterDefinition::check_constraints`. With ENV_PARAMS its
    // canonical form must satisfy maxLength (§2.10), whatever produced the
    // value: here one built by hand, which `preprocess_job_parameters`
    // never saw.
    let jt = range_expr_job_template(
        WITH_ENV_PARAMS,
        r#"{"name": "Foo", "type": "RANGE_EXPR", "maxLength": 2}"#,
    );
    let processed: openjd_model::types::JobParameterValues = [(
        "Foo".to_string(),
        JobParameterValue {
            param_type: JobParameterType::RangeExpr,
            value: openjd_expr::ExprValue::RangeExpr("1-3".parse().unwrap()),
        },
    )]
    .into_iter()
    .collect();
    let err = create_job(&jt, &[], &processed, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': canonical form '1-3' length 3 exceeds maximum 2"
    );
}

fn expr_env_template(params: &str) -> serde_json::Value {
    yaml_val(&format!(
        r#"{{
        "specificationVersion": "environment-2023-09",
        "parameterDefinitions": [{params}],
        "environment": {{"name": "env", "script": {{"actions": {{"onEnter": {{"command": "bar"}}}}}}}}
    }}"#
    ))
}

fn expr_job_no_params() -> serde_json::Value {
    yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "test",
        "steps": [{"name": "step", "script": {"actions": {"onRun": {"command": "do thing"}}}}]
    }"#,
    )
}

#[test]
fn test_preprocess_list_int_json_coercion() {
    let td = TestDirs::new();
    // JSON string "[1,2,3]" for LIST[INT] param → ListInt
    // Use env-only param to bypass check_constraints on raw String
    let jt_val = expr_job_no_params();
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let et = decode_environment_template(
        expr_env_template(r#"{"name": "Foo", "type": "LIST[INT]"}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Foo".into(),
        openjd_expr::ExprValue::String("[1,2,3]".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[(&et).into()],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::ListInt(_)
    ));
}

#[test]
fn test_preprocess_list_string_json_coercion() {
    let td = TestDirs::new();
    let jt_val = expr_job_no_params();
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let et = decode_environment_template(
        expr_env_template(r#"{"name": "Foo", "type": "LIST[STRING]"}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Foo".into(),
        openjd_expr::ExprValue::String(r#"["a","b"]"#.into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[(&et).into()],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::ListString(_, _)
    ));
}

#[test]
fn test_preprocess_list_bool_json_coercion() {
    let td = TestDirs::new();
    let jt_val = expr_job_no_params();
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let et = decode_environment_template(
        expr_env_template(r#"{"name": "Foo", "type": "LIST[BOOL]"}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Foo".into(),
        openjd_expr::ExprValue::String("[true,false]".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[(&et).into()],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::ListBool(_)
    ));
}

#[test]
fn test_preprocess_list_invalid_json_stays_string() {
    let td = TestDirs::new();
    // Non-JSON string for LIST[INT] → returns error
    let jt_val = expr_job_no_params();
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let et = decode_environment_template(
        expr_env_template(r#"{"name": "Foo", "type": "LIST[INT]"}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Foo".into(),
        openjd_expr::ExprValue::String("not json".into()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[(&et).into()],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    );
    assert!(result.is_err());
    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("not valid JSON"),
        "Expected JSON parse error, got: {msg}"
    );
}

// ── Fix 1: coerce_from_str errors on invalid values ──

#[test]
fn test_coerce_string_to_int_errors_on_non_numeric() {
    let td = TestDirs::new();
    // "abc" for INT param → error, not silent fallback to String
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "INT"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("abc".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    );
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("not a valid integer"));
}

#[test]
fn test_coerce_string_to_float_errors_on_non_numeric() {
    let td = TestDirs::new();
    // "xyz" for FLOAT param → error, not silent fallback to String
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "FLOAT"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("xyz".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    );
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("not a valid float"));
}

#[test]
fn test_coerce_valid_int_string_succeeds() {
    let td = TestDirs::new();
    // "42" for INT param → Int(42)
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "INT"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("42".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::Int(42)
    ));
}

#[test]
fn test_coerce_valid_float_string_succeeds() {
    let td = TestDirs::new();
    // "3.14" for FLOAT param → Float(3.14)
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "FLOAT"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::String("3.14".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(
        result["Foo"].value,
        openjd_expr::ExprValue::Float(_)
    ));
}

// ── Fix 2: relative template dir guard ──

#[test]
fn test_relative_template_dir_with_walkup_false_errors() {
    let td = TestDirs::new();
    // Relative job_template_dir + allow_job_template_dir_walk_up=false → error
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "STRING", "default": "bar"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let result = preprocess_job_parameters(
        &jt,
        &JobParameterInputValues::new(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "relative/dir",
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    );
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("is not an absolute path"));
}

#[test]
fn test_relative_template_dir_with_walkup_true_succeeds() {
    let td = TestDirs::new();
    // Relative job_template_dir + allow_job_template_dir_walk_up=true → OK
    let jt_val =
        minimal_job_template(r#"{"name": "Foo", "type": "PATH", "default": "data/input.csv"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let result = preprocess_job_parameters(
        &jt,
        &JobParameterInputValues::new(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "relative/dir",
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: true,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    );
    assert!(result.is_ok());
}

// ── Fix 3: MergedParameter re-export ──

#[test]
fn test_merged_parameter_is_accessible() {
    // Verify MergedParameter is usable from the public API
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "STRING"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let merged: Vec<openjd_model::MergedParameterDefinition> =
        merge_job_parameter_definitions(&jt, &[]).unwrap();
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].name, "Foo");
    assert_eq!(merged[0].param_type, openjd_model::JobParameterType::String);
}

// Coercion from non-string ExprValue types
#[test]
fn test_preprocess_int_coerced_to_string_repr() {
    let td = TestDirs::new();
    // Int(42) for STRING param → coerce_from_str("42", String) → String("42")
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "STRING"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::Int(42));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(result["Foo"].value, openjd_expr::ExprValue::String(ref s) if s == "42"));
}

#[test]
fn test_preprocess_bool_coerced_to_string_repr() {
    let td = TestDirs::new();
    // Bool(true) for STRING param → coerce_from_str("true", String) → String("true")
    let jt_val = minimal_job_template(r#"{"name": "Foo", "type": "STRING"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("Foo".into(), openjd_expr::ExprValue::Bool(true));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    assert!(matches!(result["Foo"].value, openjd_expr::ExprValue::String(ref s) if s == "true"));
}

// ══════════════════════════════════════════════════════════════
// Category C: PATH default edge cases
// ══════════════════════════════════════════════════════════════

#[test]
fn test_path_absolute_default_allowed_with_walkup() {
    let td = TestDirs::new();
    // Absolute PATH default is allowed when allow_job_template_dir_walk_up=true
    let (json_default, expected) = if cfg!(windows) {
        (r#"C:\\\\absolute\\\\path"#, r"C:\\absolute\\path")
    } else {
        ("/absolute/path", "/absolute/path")
    };
    let jt_val = minimal_job_template(&format!(
        r#"{{"name": "DataDir", "type": "PATH", "default": "{}"}}"#,
        json_default
    ));
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let input = JobParameterInputValues::new();
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: true,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    if let openjd_expr::ExprValue::String(ref s) = result["DataDir"].value {
        assert_eq!(s, expected);
    } else {
        panic!("Expected String");
    }
}

#[test]
fn test_path_default_relative_template_dir() {
    let td = TestDirs::new();
    // When template dir is relative and walk-up is disallowed, error is raised
    let jt_val =
        minimal_job_template(r#"{"name": "DataDir", "type": "PATH", "default": "data/input.csv"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let input = JobParameterInputValues::new();
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "relative/template",
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    );
    assert!(result.is_err());
    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("is not an absolute path"),
        "Expected absolute path error, got: {msg}"
    );
}

// ══════════════════════════════════════════════════════════════
// Phase 2: Expression-based range resolution and host requirement attributes
// ══════════════════════════════════════════════════════════════

#[test]
fn test_create_job_int_range_expr_list() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Frame", "type": "INT", "range": "{{ [1, 2, 3] }}"}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["Frame"] {
        openjd_model::job::TaskParameter::Int { range, .. } => match range {
            openjd_model::job::TaskParamRange::List(v) => assert_eq!(v, &[1, 2, 3]),
            other => panic!("Expected List, got {:?}", other),
        },
        other => panic!("Expected Int, got {:?}", other),
    }
}

#[test]
fn test_create_job_int_range_expr_range_expr() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Frames", "type": "RANGE_EXPR"}],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Frame", "type": "INT", "range": "{{Param.Frames}}"}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[("Frames", "1-5")],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["Frame"] {
        openjd_model::job::TaskParameter::Int { range, .. } => match range {
            openjd_model::job::TaskParamRange::RangeExpr(r) => assert_eq!(r.len(), 5),
            other => panic!("Expected RangeExpr, got {:?}", other),
        },
        other => panic!("Expected Int, got {:?}", other),
    }
}

#[test]
fn test_create_job_int_range_expr_non_int_elements() {
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Frame", "type": "INT", "range": "{{ ['a', 'b'] }}"}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[],
    );
    assert!(err.contains("Expected int in range"), "got: {err}");
}

#[test]
fn test_create_job_int_range_string_fallback() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Frames", "type": "STRING"}],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Frame", "type": "INT", "range": "{{Param.Frames}}"}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[("Frames", "1-5")],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["Frame"] {
        openjd_model::job::TaskParameter::Int { range, .. } => match range {
            openjd_model::job::TaskParamRange::RangeExpr(r) => assert_eq!(r.len(), 5),
            other => panic!("Expected RangeExpr, got {:?}", other),
        },
        other => panic!("Expected Int, got {:?}", other),
    }
}

#[test]
fn test_create_job_float_range_expr_list() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Weight", "type": "FLOAT", "range": "{{ [1.0, 2.5, 3.7] }}"}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["Weight"] {
        openjd_model::job::TaskParameter::Float { range } => {
            assert_eq!(range.len(), 3);
            assert!((range[0].value() - 1.0).abs() < f64::EPSILON);
        }
        other => panic!("Expected Float, got {:?}", other),
    }
}

#[test]
fn test_create_job_float_range_expr_int_promotion() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Weight", "type": "FLOAT", "range": "{{ [1, 2, 3] }}"}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["Weight"] {
        openjd_model::job::TaskParameter::Float { range } => {
            assert_eq!(range.len(), 3);
            assert!((range[0].value() - 1.0).abs() < f64::EPSILON);
        }
        other => panic!("Expected Float, got {:?}", other),
    }
}

#[test]
fn test_create_job_float_range_string_non_finite() {
    for value in ["nan", "NaN", "inf", "infinity", "-inf"] {
        let template = format!(
            r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "steps": [{{
                "name": "S",
                "parameterSpace": {{
                    "taskParameterDefinitions": [{{"name": "Weight", "type": "FLOAT", "range": ["{value}"]}}]
                }},
                "script": {{"actions": {{"onRun": {{"command": "render"}}}}}}
            }}]
        }}"#
        );
        let err = parse_and_create_err(&template, &[]);
        assert_eq!(
            err,
            format!(
                "Expression error: Task parameter 'Weight' range[0]: value '{value}' is not finite"
            )
        );
    }
}

#[test]
fn test_create_job_float_range_resolved_string_non_finite() {
    let template = |element: &str| {
        format!(
            r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "parameterDefinitions": [{{"name": "Value", "type": "STRING"}}],
            "steps": [{{
                "name": "S",
                "parameterSpace": {{
                    "taskParameterDefinitions": [{{"name": "Weight", "type": "FLOAT", "range": ["{element}"]}}]
                }},
                "script": {{"actions": {{"onRun": {{"command": "render"}}}}}}
            }}]
        }}"#
        )
    };
    let with_expr = |element: &str| {
        template(element).replacen(
            r#""name": "Test","#,
            r#""name": "Test", "extensions": ["EXPR"],"#,
            1,
        )
    };
    for value in ["nan", "NaN", "inf", "infinity", "-inf"] {
        // Without EXPR the element resolves to a string, which must be a
        // finite <floatstring>. So does an element with text around its
        // expression, with or without EXPR.
        for (template, element) in [
            (template("{{Param.Value}}"), value.to_string()),
            (template(" {{Param.Value}}"), format!(" {value}")),
            (with_expr(" {{Param.Value}}"), format!(" {value}")),
        ] {
            let err = parse_and_create_err(&template, &[("Value", value)]);
            assert_eq!(
                err,
                format!(
                    "Expression error: Task parameter 'Weight' range[0]: value '{element}' is not finite"
                )
            );
        }
        // With EXPR a whole-field element is typed `float? | int |
        // list[float]` (Expression Language §1.3.2), and a non-finite string
        // does not coerce.
        let err = parse_and_create_err(&with_expr("{{Param.Value}}"), &[("Value", value)]);
        assert_eq!(
            err,
            "Expression error: Task parameter 'Weight' range[0]: Cannot coerce string to float | int | list[float] | nulltype\n  Param.Value\n  ~~~~~~^~~~~"
        );
    }
}

#[test]
fn test_create_job_float_range_string_trims_whitespace() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Weight", "type": "FLOAT", "range": [" 2.5 "]}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[],
    );
    let range = match &job.steps[0]
        .parameter_space
        .as_ref()
        .unwrap()
        .task_parameter_definitions["Weight"]
    {
        openjd_model::job::TaskParameter::Float { range } => range,
        other => panic!("Expected Float, got {other:?}"),
    };
    // The surrounding whitespace is trimmed off the preserved rendering too, so
    // it cannot reach a command line.
    assert_eq!(
        range,
        &[openjd_expr::value::Float64::with_str(2.5, "2.5".into()).unwrap()]
    );
}

#[test]
fn test_create_job_float_range_expr_not_list() {
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Weight", "type": "FLOAT", "range": "{{ 42 }}"}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[],
    );
    assert!(err.contains("must evaluate to a list"), "got: {err}");
}

#[test]
fn test_create_job_string_range_expr_list() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Scene", "type": "STRING", "range": "{{ ['a', 'b', 'c'] }}"}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["Scene"] {
        openjd_model::job::TaskParameter::String { range } => assert_eq!(range, &["a", "b", "c"]),
        other => panic!("Expected String, got {:?}", other),
    }
}

#[test]
fn test_create_job_string_range_expr_not_list() {
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "Scene", "type": "STRING", "range": "{{ 'hello' }}"}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[],
    );
    assert!(err.contains("must evaluate to a list"), "got: {err}");
}

#[test]
fn test_create_job_path_range_expr_list() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{"name": "File", "type": "PATH", "range": "{{ ['/tmp/a', '/tmp/b'] }}"}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[],
    );
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["File"] {
        openjd_model::job::TaskParameter::Path { range } => {
            assert_eq!(range, &["/tmp/a", "/tmp/b"])
        }
        other => panic!("Expected Path, got {:?}", other),
    }
}

#[test]
fn test_create_job_host_req_attributes_any_of() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "OS", "type": "STRING"}],
        "steps": [{
            "name": "S",
            "hostRequirements": {
                "attributes": [{"name": "attr.worker.os.family", "anyOf": ["{{Param.OS}}"]}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[("OS", "linux")],
    );
    let hr = job.steps[0].host_requirements.as_ref().unwrap();
    let attrs = hr.attributes.as_ref().unwrap();
    assert_eq!(attrs[0].name, "attr.worker.os.family");
    assert_eq!(attrs[0].any_of.as_ref().unwrap(), &["linux"]);
}

#[test]
fn test_create_job_host_req_attributes_all_of() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{
            "name": "S",
            "hostRequirements": {
                "attributes": [{"name": "attr.worker.os.family", "allOf": ["linux"]}]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[],
    );
    let hr = job.steps[0].host_requirements.as_ref().unwrap();
    let attrs = hr.attributes.as_ref().unwrap();
    assert_eq!(attrs[0].all_of.as_ref().unwrap(), &["linux"]);
}

#[test]
fn test_create_job_host_req_attributes_both() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{
            "name": "S",
            "hostRequirements": {
                "attributes": [
                    {"name": "attr.worker.os.family", "anyOf": ["linux", "windows"]},
                    {"name": "attr.worker.cpu.arch", "allOf": ["x86_64"]}
                ]
            },
            "script": {"actions": {"onRun": {"command": "render"}}}
        }]
    }"#,
        &[],
    );
    let hr = job.steps[0].host_requirements.as_ref().unwrap();
    let attrs = hr.attributes.as_ref().unwrap();
    assert_eq!(attrs.len(), 2);
    assert_eq!(attrs[0].any_of.as_ref().unwrap(), &["linux", "windows"]);
    assert_eq!(attrs[1].all_of.as_ref().unwrap(), &["x86_64"]);
}

// ══════════════════════════════════════════════════════════════
// Phase 3: Edge cases — build_symbol_table, evaluate_let_bindings,
//          error paths, and remaining coverage gaps
// ══════════════════════════════════════════════════════════════

use openjd_model::{evaluate_let_bindings, JobParameterType, JobParameterValue};
use std::collections::HashMap;

// --- build_symbol_table: LIST[PATH] param ---

#[test]
fn test_build_symbol_table_list_path() {
    let mut params: openjd_model::JobParameterValues = HashMap::new();
    params.insert(
        "Paths".into(),
        JobParameterValue {
            param_type: JobParameterType::ListPath,
            value: openjd_expr::ExprValue::ListString(vec!["/a".into(), "/b".into()], 0),
        },
    );
    let symtab = build_symbol_table(&params).unwrap();
    // Param.Paths should NOT be in the template-scope symtab (PATH types are host-context only)
    assert!(symtab.get_value("Param.Paths").is_none());
    // RawParam.Paths should be list[string]
    let raw_val = symtab.get_value("RawParam.Paths").unwrap();
    assert!(matches!(raw_val, openjd_expr::ExprValue::ListString(_, _)));
}

// --- evaluate_let_bindings: basic success ---

#[test]
fn test_evaluate_let_bindings_basic() {
    let symtab = openjd_expr::symbol_table::SymbolTable::new();
    let bindings = vec!["x = 1 + 2".to_string()];
    let result =
        evaluate_let_bindings(&bindings, &symtab, None, PathFormat::Posix, None, None).unwrap();
    assert!(matches!(
        result.get_value("x").unwrap(),
        openjd_expr::ExprValue::Int(3)
    ));
}

#[test]
fn test_evaluate_let_bindings_respects_memory_budget() {
    // The caller's evaluation budgets bound each binding's expression —
    // a lowered budget must reject the blowup the budgets exist for.
    let symtab = openjd_expr::symbol_table::SymbolTable::new();
    let bindings = vec!["x = 'a' * 100000".to_string()];
    let err = evaluate_let_bindings(
        &bindings,
        &symtab,
        None,
        PathFormat::Posix,
        Some(1000),
        None,
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("let binding 'x'") && msg.contains("exceeded limit (1000 bytes)"),
        "got: {msg}"
    );
    // Default budgets accept the same binding.
    assert!(evaluate_let_bindings(&bindings, &symtab, None, PathFormat::Posix, None, None).is_ok());
}

#[test]
fn test_evaluate_let_bindings_chained() {
    let symtab = openjd_expr::symbol_table::SymbolTable::new();
    let bindings = vec!["x = 10".to_string(), "y = x * 2".to_string()];
    let result =
        evaluate_let_bindings(&bindings, &symtab, None, PathFormat::Posix, None, None).unwrap();
    assert!(matches!(
        result.get_value("y").unwrap(),
        openjd_expr::ExprValue::Int(20)
    ));
}

#[test]
fn test_evaluate_let_bindings_with_library() {
    let symtab = openjd_expr::symbol_table::SymbolTable::new();
    let lib = openjd_expr::FunctionLibrary::for_profile(&openjd_expr::ExprProfile::current());
    let bindings = vec!["x = len('hello')".to_string()];
    let result = evaluate_let_bindings(
        &bindings,
        &symtab,
        Some(&lib),
        PathFormat::Posix,
        None,
        None,
    )
    .unwrap();
    assert!(matches!(
        result.get_value("x").unwrap(),
        openjd_expr::ExprValue::Int(5)
    ));
}

#[test]
fn test_evaluate_let_bindings_missing_equals() {
    let symtab = openjd_expr::symbol_table::SymbolTable::new();
    let bindings = vec!["x 42".to_string()];
    let err =
        evaluate_let_bindings(&bindings, &symtab, None, PathFormat::Posix, None, None).unwrap_err();
    assert!(err.to_string().contains("Missing '='"), "got: {err}");
}

#[test]
fn test_evaluate_let_bindings_syntax_error() {
    let symtab = openjd_expr::symbol_table::SymbolTable::new();
    let bindings = vec!["x = @@@".to_string()];
    let err =
        evaluate_let_bindings(&bindings, &symtab, None, PathFormat::Posix, None, None).unwrap_err();
    assert!(
        err.to_string().contains("Error evaluating let binding"),
        "got: {err}"
    );
}

#[test]
fn test_evaluate_let_bindings_eval_error() {
    let symtab = openjd_expr::symbol_table::SymbolTable::new();
    let bindings = vec!["x = undefined_var".to_string()];
    let err =
        evaluate_let_bindings(&bindings, &symtab, None, PathFormat::Posix, None, None).unwrap_err();
    assert!(
        err.to_string().contains("Error evaluating let binding"),
        "got: {err}"
    );
}

// --- create_job: name resolution and attribute error paths ---
// Note: Job/step name resolution errors (lines 602-607, 659-663) and
// resolve_string_list errors (lines 837-841) are defensive code — template
// validation catches expression errors before create_job runs.

// --- resolve_to_f64 error: non-numeric format string ---

#[test]
fn test_create_job_host_req_amount_non_numeric() {
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Mem", "type": "STRING"}],
        "steps": [{
            "name": "S",
            "hostRequirements": {
                "amounts": [{"name": "amount.worker.memory", "min": "{{Param.Mem}}"}]
            },
            "script": {"actions": {"onRun": {"command": "foo"}}}
        }]
    }"#,
        &[("Mem", "notanumber")],
    );
    // float? target: a non-numeric string fails coercion with the
    // resolution diagnostic (union targets report the type pair).
    assert_eq!(
        err,
        "Format string error: hostRequirements amount min: \
         Cannot coerce string to float?\n  Param.Mem\n  ~~~~~~^~~"
    );
}

#[test]
fn test_create_job_host_req_amount_non_finite_string_fails_coercion() {
    // Under the float? target, whole-field expressions producing
    // "nan"/"inf" strings fail at coercion — Float64 permits only finite
    // values — so none of these reach the multi-segment parse path.
    for value in ["nan", "NaN", "inf", "infinity", "-inf"] {
        let err = parse_and_create_err(
            r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "extensions": ["FEATURE_BUNDLE_1"],
            "name": "Test",
            "parameterDefinitions": [{"name": "Mem", "type": "STRING"}],
            "steps": [{
                "name": "S",
                "hostRequirements": {
                    "amounts": [{"name": "amount.worker.memory", "min": "{{Param.Mem}}"}]
                },
                "script": {"actions": {"onRun": {"command": "foo"}}}
            }]
        }"#,
            &[("Mem", value)],
        );
        assert_eq!(
            err,
            "Format string error: hostRequirements amount min: \
             Cannot coerce string to float?\n  Param.Mem\n  ~~~~~~^~~",
            "value {value}"
        );
    }
}

#[test]
fn test_create_job_host_req_amount_multi_segment_non_finite() {
    // A multi-segment format string concatenates to text and parses
    // rather than coercing, so it is the one path that can produce a
    // non-finite f64 ("1e999" parses to inf). The error reports the
    // resolved text the author can act on, not the parsed value.
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["FEATURE_BUNDLE_1"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Exp", "type": "STRING"}],
        "steps": [{
            "name": "S",
            "hostRequirements": {
                "amounts": [{"name": "amount.worker.memory", "min": "1e{{Param.Exp}}"}]
            },
            "script": {"actions": {"onRun": {"command": "foo"}}}
        }]
    }"#,
        &[("Exp", "999")],
    );
    assert_eq!(
        err,
        "Expression error: hostRequirements amount min: '1e999' is not a finite number"
    );
}

#[test]
fn zero_dimension_parameter_space() {
    let template = yaml_val(
        r#"
        specificationVersion: "jobtemplate-2023-09"
        name: Test
        steps:
          - name: Step1
            script:
              actions:
                onRun:
                  command: echo
    "#,
    );
    let jt = decode_job_template(template, None, &CallerLimits::default()).unwrap();
    let params: HashMap<String, openjd_model::JobParameterValue> = HashMap::new();
    let job = create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap();
    let step = &job.steps[0];
    if let Some(ref space) = step.parameter_space {
        let iter = openjd_model::StepParameterSpaceIterator::new(space).unwrap();
        assert_eq!(iter.len(), 1);
    }
}

// ═══════════════════════════════════════════════════════════════════
// Script-level let binding errors should propagate from create_job
// ═══════════════════════════════════════════════════════════════════

#[test]
fn script_let_binding_division_by_zero_is_caught() {
    // A script-level let binding with a concrete division by zero should
    // be caught — either at validation or create_job time.
    let v = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": ["EXPR"],
        "steps": [{
            "name": "S",
            "script": {
                "let": ["bad = 1 / 0"],
                "actions": {"onRun": {"command": "echo"}}
            }
        }]
    }"#,
    );
    let exts: &[&str] = &["EXPR"];
    let result = decode_job_template(v, Some(exts), &CallerLimits::default());
    // Validation catches this — division by zero with concrete values is detected
    assert!(
        result.is_err(),
        "Division by zero in let binding should be caught"
    );
}

// ══════════════════════════════════════════════════════════════
// resolved_symtab includes RawParam.X for PATH params referenced as Param.X
// ══════════════════════════════════════════════════════════════

#[test]
fn resolved_symtab_includes_raw_param_for_referenced_path_param() {
    let v: serde_json::Value = serde_saphyr::from_str(r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Foo", "type": "PATH"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo {{Param.Foo}}"}}}}]
    }"#).unwrap();
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Foo".into(),
        openjd_expr::ExprValue::String("/tmp/foo".into()),
    );
    let processed = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/tmp",
            current_working_dir: "/tmp",
            allow_template_dir_walk_up: true,
            path_format: PathFormat::Posix,
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    let job = create_job(&jt, &[], &processed, &jt.default_validation_context()).unwrap();
    let symtab = job.steps[0]
        .resolved_symtab
        .to_symtab(openjd_expr::PathFormat::Posix)
        .unwrap();
    // RawParam.Foo should be included because Param.Foo is referenced in host context
    assert_eq!(
        symtab.get_value("RawParam.Foo"),
        Some(&openjd_expr::ExprValue::String("/tmp/foo".to_string())),
        "RawParam.Foo should be in resolved_symtab when Param.Foo is referenced"
    );
}

#[test]
fn script_let_binding_param_dependent_division_by_zero_is_caught() {
    // A script-level let binding that divides by a parameter whose value is 0.
    // Validation can't catch this (parameter value isn't known), but create_job should.
    // The binding uses Param.Divisor which is in template scope (concrete at create_job time).
    let v = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": ["EXPR"],
        "parameterDefinitions": [{
            "name": "Divisor",
            "type": "INT",
            "default": 1
        }],
        "steps": [{
            "name": "S",
            "script": {
                "let": ["result = 100 / Param.Divisor"],
                "actions": {"onRun": {"command": "echo", "args": ["{{result}}"]}}
            }
        }]
    }"#,
    );
    let exts: &[&str] = &["EXPR"];
    let jt = decode_job_template(v, Some(exts), &CallerLimits::default()).unwrap();

    // Provide Divisor=0 to trigger division by zero
    let mut input = JobParameterInputValues::new();
    input.insert("Divisor".into(), openjd_expr::ExprValue::Int(0));
    let params = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/tmp",
            current_working_dir: "/tmp",
            allow_template_dir_walk_up: true,
            path_format: PathFormat::Posix,
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    let result = openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context());
    assert!(
        result.is_err(),
        "Script-level let binding '100 / Param.Divisor' with Divisor=0 should error at create_job"
    );
}

#[test]
fn resolved_symtab_includes_raw_param_for_referenced_list_path_param() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Paths", "type": "LIST[PATH]", "default": ["/a", "/b"]}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo {{Param.Paths}}"}}}}]
    }"#,
        &[],
    );
    let symtab = job.steps[0]
        .resolved_symtab
        .to_symtab(openjd_expr::PathFormat::Posix)
        .unwrap();
    assert!(
        symtab.get_value("RawParam.Paths").is_some(),
        "RawParam.Paths should be in resolved_symtab when Param.Paths is referenced"
    );
}

#[test]
fn script_let_binding_syntax_error_is_caught() {
    // A script-level let binding with a syntax error should be caught.
    // (Validation should catch this first, but if it doesn't, create_job should.)
    let v = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": ["EXPR"],
        "steps": [{
            "name": "S",
            "script": {
                "let": ["bad = +++"],
                "actions": {"onRun": {"command": "echo"}}
            }
        }]
    }"#,
    );
    let exts: &[&str] = &["EXPR"];
    let result = decode_job_template(v, Some(exts), &CallerLimits::default());
    // This should be caught either at validation or create_job time
    if let Ok(jt) = result {
        let params = std::collections::HashMap::new();
        let result = openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context());
        assert!(
            result.is_err(),
            "Script-level let binding with syntax error should produce an error"
        );
    }
    // If validation caught it, that's also fine
}

#[test]
fn range_expression_evaluation_error_is_caught() {
    // A range expression format string that evaluates to a single int (not a list/range).
    // The typed evaluation returns Ok(Int(5)), which doesn't match RangeExpr or list,
    // so it falls through to string resolution which tries to parse "5" as a range expr.
    // "5" is a valid range expression (single value), so this actually succeeds.
    // This test documents the current behavior.
    let v = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "extensions": ["EXPR"],
        "parameterDefinitions": [{
            "name": "Count",
            "type": "INT",
            "default": 5
        }],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{
                    "name": "Frame",
                    "type": "INT",
                    "range": "{{Param.Count}}"
                }]
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
    );
    let exts: &[&str] = &["EXPR"];
    let jt = decode_job_template(v, Some(exts), &CallerLimits::default()).unwrap();

    let mut input = JobParameterInputValues::new();
    input.insert("Count".into(), openjd_expr::ExprValue::Int(5));
    let params = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/tmp",
            current_working_dir: "/tmp",
            allow_template_dir_walk_up: true,
            path_format: PathFormat::Posix,
            allow_uri_path_values: true,
        },
    )
    .unwrap();
    // "5" is a valid range expression (single value), so this succeeds
    let result = openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context());
    assert!(
        result.is_ok(),
        "Single int as range expression should work: {:?}",
        result.err()
    );
}

#[test]
fn resolved_symtab_excludes_raw_param_for_unreferenced_path_param() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [
            {"name": "Foo", "type": "PATH"},
            {"name": "Bar", "type": "STRING", "default": "hi"}
        ],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo {{Param.Bar}}"}}}}]
    }"#,
        &[("Foo", "/tmp/foo")],
    );
    let symtab = job.steps[0]
        .resolved_symtab
        .to_symtab(openjd_expr::PathFormat::Posix)
        .unwrap();
    // RawParam.Foo should NOT be included — Param.Foo is not referenced anywhere
    assert_eq!(
        symtab.get_value("RawParam.Foo"),
        None,
        "RawParam.Foo should not be in resolved_symtab when Param.Foo is not referenced"
    );
}

#[test]
fn resolved_symtab_does_not_add_raw_param_for_referenced_string_param() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "parameterDefinitions": [{"name": "Msg", "type": "STRING", "default": "hello"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo {{Param.Msg}}"}}}}]
    }"#,
        &[],
    );
    let symtab = job.steps[0]
        .resolved_symtab
        .to_symtab(openjd_expr::PathFormat::Posix)
        .unwrap();
    // Param.Msg IS in the template-scope symtab (STRING, not PATH), so it gets
    // copied by the normal filter. RawParam.Msg should NOT be separately added
    // by the PATH-specific logic.
    assert_eq!(
        symtab.get_value("Param.Msg"),
        Some(&openjd_expr::ExprValue::String("hello".to_string())),
    );
    assert_eq!(
        symtab.get_value("RawParam.Msg"),
        None,
        "RawParam.Msg should not be added for STRING params — only PATH/LIST[PATH]"
    );
}

// ══════════════════════════════════════════════════════════════
// Issue 1.1: Float param NaN/Inf user input must error, not panic
// ══════════════════════════════════════════════════════════════

#[test]
fn float_param_user_input_nan_rejected() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "F", "type": "FLOAT"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("F".into(), openjd_expr::ExprValue::String("NaN".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    );
    assert!(result.is_err(), "NaN user input must be rejected");
    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("not a valid float"),
        "Expected float rejection message, got: {msg}"
    );
}

#[test]
fn float_param_user_input_inf_rejected() {
    let td = TestDirs::new();
    let jt_val = minimal_job_template(r#"{"name": "F", "type": "FLOAT"}"#);
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("F".into(), openjd_expr::ExprValue::String("inf".into()));
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    );
    assert!(result.is_err(), "inf user input must be rejected");
    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("not a valid float"),
        "Expected float rejection message, got: {msg}"
    );
}

// ══════════════════════════════════════════════════════════════
// Issue 1.3: Singular "1 validation error" (not "1 validation errors")
// ══════════════════════════════════════════════════════════════

#[test]
fn single_error_uses_singular_grammar() {
    let v = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "",
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "run"}}}}]
    }"#,
    );
    let err = decode_job_template(v, None, &CallerLimits::default()).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("1 validation error for"),
        "Expected singular 'error' not 'errors', got: {msg}"
    );
}

// ══════════════════════════════════════════════════════════════
// Issue 1.4: SimpleAction with digit-starting step name must not panic
// ══════════════════════════════════════════════════════════════

#[test]
fn simple_action_digit_starting_step_name() {
    let v = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Job",
        "extensions": ["FEATURE_BUNDLE_1"],
        "steps": [{"name": "9frames", "bash": {"script": "echo hello"}}]
    }"#,
    );
    let result = decode_job_template(v, Some(&["FEATURE_BUNDLE_1"]), &CallerLimits::default());
    assert!(
        result.is_ok(),
        "Step name starting with digit should not panic: {:?}",
        result.err()
    );
}

// ══════════════════════════════════════════════════════════════
// ISSUE-5: Float→Int coercion must reject values outside i64 range
// ══════════════════════════════════════════════════════════════

#[test]
fn test_preprocess_float_to_int_overflow_rejected() {
    let td = TestDirs::new();
    let jt_val = yaml_val(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "test",
        "steps": [{"name": "step", "script": {"actions": {"onRun": {"command": "do thing"}}}}]
    }"#,
    );
    let jt = decode_job_template(jt_val, None, &CallerLimits::default()).unwrap();
    let et_val = minimal_env_template(r#"{"name": "Foo", "type": "INT"}"#);
    let et = decode_environment_template(et_val, None, &CallerLimits::default()).unwrap();
    let mut input = JobParameterInputValues::new();
    // 1e19 has fract() == 0.0 but exceeds i64::MAX
    input.insert(
        "Foo".into(),
        openjd_expr::ExprValue::Float(openjd_expr::value::Float64::new(1e19).unwrap()),
    );
    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[(&et).into()],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    );
    assert!(result.is_err(), "1e19 should not silently coerce to i64");
}

// ══════════════════════════════════════════════════════════════
// Empty cwd/template_dir should not prefix relative paths
// ══════════════════════════════════════════════════════════════

#[test]
fn path_user_value_with_empty_cwd_no_prefix() {
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "P", "type": "PATH"}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert("P".into(), openjd_expr::ExprValue::String("12".into()));
    let params = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "",
            current_working_dir: "",
            path_format: PathFormat::Posix,
            allow_template_dir_walk_up: true,
            allow_uri_path_values: false,
        },
    )
    .unwrap();
    assert_eq!(
        params["P"].value.to_display_string(),
        "12",
        "relative path with empty cwd should remain unchanged"
    );
}

#[test]
fn path_user_value_with_empty_cwd_subdir_no_prefix() {
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "P", "type": "PATH"}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let mut input = JobParameterInputValues::new();
    input.insert(
        "P".into(),
        openjd_expr::ExprValue::String("sub/file.txt".into()),
    );
    let params = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "",
            current_working_dir: "",
            path_format: PathFormat::Posix,
            allow_template_dir_walk_up: true,
            allow_uri_path_values: false,
        },
    )
    .unwrap();
    assert_eq!(
        params["P"].value.to_display_string(),
        "sub/file.txt",
        "relative path with empty cwd should remain unchanged"
    );
}

#[test]
fn path_default_with_empty_template_dir_no_prefix() {
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "P", "type": "PATH", "default": "output"}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "",
            current_working_dir: "",
            path_format: PathFormat::Posix,
            allow_template_dir_walk_up: true,
            allow_uri_path_values: false,
        },
    )
    .unwrap();
    assert_eq!(
        params["P"].value.to_display_string(),
        "output",
        "relative default with empty template_dir should remain unchanged"
    );
}

// ══════════════════════════════════════════════════════════════
// create_job: parameter constraint validation
// ══════════════════════════════════════════════════════════════

#[test]
fn create_job_rejects_int_below_min() {
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "Foo", "type": "INT", "minValue": 10}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::Int,
            value: openjd_expr::ExprValue::Int(5),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': value 5 is less than minimum 10"
    );
}

#[test]
fn create_job_rejects_int_above_max() {
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "Foo", "type": "INT", "maxValue": 100}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::Int,
            value: openjd_expr::ExprValue::Int(200),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': value 200 exceeds maximum 100"
    );
}

#[test]
fn create_job_rejects_string_exceeding_max_length() {
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "Foo", "type": "STRING", "maxLength": 5}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::String,
            value: openjd_expr::ExprValue::String("too long".into()),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': value length 8 exceeds maximum 5"
    );
}

#[test]
fn create_job_accepts_value_within_constraints() {
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "Foo", "type": "INT", "minValue": 1, "maxValue": 100}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::Int,
            value: openjd_expr::ExprValue::Int(50),
        },
    );
    let job =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap();
    assert_eq!(job.name, "test");
}

// ══════════════════════════════════════════════════════════════
// create_job: job name length validation
// ══════════════════════════════════════════════════════════════

#[test]
fn create_job_rejects_interpolated_name_exceeding_128_chars() {
    let template_json = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "{{Param.N}}",
        "parameterDefinitions": [{"name": "N", "type": "STRING"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "x"}}}}]
    }"#;
    let v: serde_json::Value = serde_saphyr::from_str(template_json).unwrap();
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();

    let long_name = "a".repeat(200);
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "N".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::String,
            value: openjd_expr::ExprValue::String(long_name),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Job name exceeds maximum length of 128 characters (got 200)"
    );
}

#[test]
fn create_job_allows_name_at_max_length() {
    let template_json = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "{{Param.N}}",
        "parameterDefinitions": [{"name": "N", "type": "STRING"}],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "x"}}}}]
    }"#;
    let v: serde_json::Value = serde_saphyr::from_str(template_json).unwrap();
    let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();

    let name_128 = "b".repeat(128);
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "N".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::String,
            value: openjd_expr::ExprValue::String(name_128.clone()),
        },
    );
    let job =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap();
    assert_eq!(job.name, name_128);
}

// ══════════════════════════════════════════════════════════════
// List parameter constraint validation in create_job
// ══════════════════════════════════════════════════════════════

/// Helper: build an EXPR-enabled job template with one list parameter definition.
fn expr_list_job_template(param_def: &str) -> serde_json::Value {
    let s = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "test",
        "extensions": ["EXPR"],
        "parameterDefinitions": [{param_def}],
        "steps": [{{"name": "step", "script": {{"actions": {{"onRun": {{"command": "do thing"}}}}}}}}]
    }}"#
    );
    serde_saphyr::from_str(&s).unwrap()
}

// ────────────────────────────────────────────────────────────────
// 1. LIST[INT] constraints
// ────────────────────────────────────────────────────────────────

#[test]
fn create_job_rejects_list_int_too_short() {
    let jt = decode_job_template(
        expr_list_job_template(r#"{"name": "Foo", "type": "LIST[INT]", "minLength": 2}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListInt,
            value: openjd_expr::ExprValue::ListInt(vec![1]),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': list length 1 is less than minimum 2"
    );
}

#[test]
fn create_job_rejects_list_int_too_long() {
    let jt = decode_job_template(
        expr_list_job_template(r#"{"name": "Foo", "type": "LIST[INT]", "maxLength": 3}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListInt,
            value: openjd_expr::ExprValue::ListInt(vec![1, 2, 3, 4, 5]),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': list length 5 exceeds maximum 3"
    );
}

#[test]
fn create_job_rejects_list_int_item_below_min() {
    let jt = decode_job_template(
        expr_list_job_template(r#"{"name": "Foo", "type": "LIST[INT]", "item": {"minValue": 0}}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListInt,
            value: openjd_expr::ExprValue::ListInt(vec![-5]),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': item[0] value -5 is less than minimum 0"
    );
}

#[test]
fn create_job_rejects_list_int_item_above_max() {
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "Foo", "type": "LIST[INT]", "item": {"maxValue": 100}}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListInt,
            value: openjd_expr::ExprValue::ListInt(vec![200]),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': item[0] value 200 exceeds maximum 100"
    );
}

#[test]
fn create_job_rejects_list_int_item_not_in_allowed() {
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "Foo", "type": "LIST[INT]", "item": {"allowedValues": [1, 2, 3]}}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListInt,
            value: openjd_expr::ExprValue::ListInt(vec![99]),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': item[0] value 99 is not in allowed values"
    );
}

#[test]
fn create_job_accepts_list_int_within_constraints() {
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "Foo", "type": "LIST[INT]", "minLength": 1, "maxLength": 5, "item": {"minValue": 0, "maxValue": 100}}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListInt,
            value: openjd_expr::ExprValue::ListInt(vec![1, 50, 100]),
        },
    );
    openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap();
}

// ────────────────────────────────────────────────────────────────
// 2. LIST[STRING] constraints
// ────────────────────────────────────────────────────────────────

#[test]
fn create_job_rejects_list_string_too_short() {
    let jt = decode_job_template(
        expr_list_job_template(r#"{"name": "Foo", "type": "LIST[STRING]", "minLength": 2}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListString,
            value: openjd_expr::ExprValue::ListString(vec!["a".into()], 0),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': list length 1 is less than minimum 2"
    );
}

#[test]
fn create_job_rejects_list_string_item_too_long() {
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "Foo", "type": "LIST[STRING]", "item": {"maxLength": 3}}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListString,
            value: openjd_expr::ExprValue::ListString(vec!["abcdef".into()], 0),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': item[0] length 6 exceeds maximum 3"
    );
}

#[test]
fn create_job_rejects_list_string_item_not_in_allowed() {
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "Foo", "type": "LIST[STRING]", "item": {"allowedValues": ["a", "b", "c"]}}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListString,
            value: openjd_expr::ExprValue::ListString(vec!["xyz".into()], 0),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': item[0] value 'xyz' is not in allowed values"
    );
}

#[test]
fn create_job_accepts_list_string_within_constraints() {
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "Foo", "type": "LIST[STRING]", "minLength": 1, "maxLength": 5, "item": {"maxLength": 10, "allowedValues": ["hello", "world"]}}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListString,
            value: openjd_expr::ExprValue::ListString(vec!["hello".into(), "world".into()], 0),
        },
    );
    openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap();
}

// ────────────────────────────────────────────────────────────────
// 3. LIST[FLOAT] constraints
// ────────────────────────────────────────────────────────────────

#[test]
fn create_job_rejects_list_float_item_below_min() {
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "Foo", "type": "LIST[FLOAT]", "item": {"minValue": 0.0}}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListFloat,
            value: openjd_expr::ExprValue::ListFloat(vec![
                openjd_expr::value::Float64::new(-5.0).unwrap()
            ]),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': item[0] value -5 is less than minimum 0"
    );
}

#[test]
fn create_job_accepts_list_float_within_constraints() {
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "Foo", "type": "LIST[FLOAT]", "minLength": 1, "maxLength": 5, "item": {"minValue": 0.0, "maxValue": 100.0}}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListFloat,
            value: openjd_expr::ExprValue::ListFloat(vec![
                openjd_expr::value::Float64::new(1.5).unwrap(),
                openjd_expr::value::Float64::new(50.0).unwrap(),
            ]),
        },
    );
    openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap();
}

// ────────────────────────────────────────────────────────────────
// 4. LIST[BOOL] constraints
// ────────────────────────────────────────────────────────────────

#[test]
fn create_job_rejects_list_bool_too_long() {
    let jt = decode_job_template(
        expr_list_job_template(r#"{"name": "Foo", "type": "LIST[BOOL]", "maxLength": 2}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListBool,
            value: openjd_expr::ExprValue::ListBool(vec![true, false, true]),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': list length 3 exceeds maximum 2"
    );
}

#[test]
fn create_job_accepts_list_bool_within_constraints() {
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "Foo", "type": "LIST[BOOL]", "minLength": 1, "maxLength": 3}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListBool,
            value: openjd_expr::ExprValue::ListBool(vec![true, false]),
        },
    );
    openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap();
}

// ────────────────────────────────────────────────────────────────
// 5. LIST[LIST[INT]] constraints
// ────────────────────────────────────────────────────────────────

#[test]
fn create_job_rejects_list_list_int_outer_too_long() {
    let jt = decode_job_template(
        expr_list_job_template(r#"{"name": "Foo", "type": "LIST[LIST[INT]]", "maxLength": 2}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListListInt,
            value: openjd_expr::ExprValue::ListList(
                vec![
                    openjd_expr::ExprValue::ListInt(vec![1]),
                    openjd_expr::ExprValue::ListInt(vec![2]),
                    openjd_expr::ExprValue::ListInt(vec![3]),
                ],
                openjd_expr::ExprType::list(openjd_expr::ExprType::INT).unwrap(),
                0,
            ),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': list length 3 exceeds maximum 2"
    );
}

#[test]
fn create_job_rejects_list_list_int_inner_too_long() {
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "Foo", "type": "LIST[LIST[INT]]", "item": {"maxLength": 3}}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListListInt,
            value: openjd_expr::ExprValue::ListList(
                vec![openjd_expr::ExprValue::ListInt(vec![1, 2, 3, 4, 5])],
                openjd_expr::ExprType::list(openjd_expr::ExprType::INT).unwrap(),
                0,
            ),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': item[0] length 5 exceeds maximum 3"
    );
}

#[test]
fn create_job_rejects_list_list_int_inner_item_below_min() {
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "Foo", "type": "LIST[LIST[INT]]", "item": {"item": {"minValue": 0}}}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListListInt,
            value: openjd_expr::ExprValue::ListList(
                vec![openjd_expr::ExprValue::ListInt(vec![-1])],
                openjd_expr::ExprType::list(openjd_expr::ExprType::INT).unwrap(),
                0,
            ),
        },
    );
    let err =
        openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Foo': item[0][0] value -1 is less than minimum 0"
    );
}

#[test]
fn create_job_accepts_list_list_int_within_constraints() {
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "Foo", "type": "LIST[LIST[INT]]", "minLength": 1, "maxLength": 3, "item": {"minLength": 1, "maxLength": 4, "item": {"minValue": 0, "maxValue": 100}}}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let mut params = openjd_model::JobParameterValues::new();
    params.insert(
        "Foo".into(),
        openjd_model::types::JobParameterValue {
            param_type: openjd_model::JobParameterType::ListListInt,
            value: openjd_expr::ExprValue::ListList(
                vec![
                    openjd_expr::ExprValue::ListInt(vec![1, 2, 3]),
                    openjd_expr::ExprValue::ListInt(vec![50, 100]),
                ],
                openjd_expr::ExprType::list(openjd_expr::ExprType::INT).unwrap(),
                0,
            ),
        },
    );
    openjd_model::create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap();
}

// ══════════════════════════════════════════════════════════════
// PATH parameter default normalization
// ══════════════════════════════════════════════════════════════

#[test]
fn path_default_dotdot_normalized_walk_up_true() {
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "P", "type": "PATH", "default": ".."}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/tmp/templates/job1",
            current_working_dir: "/tmp/cwd",
            path_format: PathFormat::Posix,
            allow_template_dir_walk_up: true,
            allow_uri_path_values: false,
        },
    )
    .unwrap();
    assert_eq!(
        params["P"].value.to_display_string(),
        "/tmp/templates",
        ".. should resolve to parent of template dir"
    );
}

#[test]
fn path_default_dot_slash_dotdot_normalized_walk_up_true() {
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "P", "type": "PATH", "default": "./.."}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/tmp/templates/job1",
            current_working_dir: "/tmp/cwd",
            path_format: PathFormat::Posix,
            allow_template_dir_walk_up: true,
            allow_uri_path_values: false,
        },
    )
    .unwrap();
    assert_eq!(
        params["P"].value.to_display_string(),
        "/tmp/templates",
        "./.. should resolve to parent of template dir"
    );
}

#[test]
fn path_default_down_up_normalized_walk_up_true() {
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "P", "type": "PATH", "default": "sub/../other"}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/tmp/templates/job1",
            current_working_dir: "/tmp/cwd",
            path_format: PathFormat::Posix,
            allow_template_dir_walk_up: true,
            allow_uri_path_values: false,
        },
    )
    .unwrap();
    assert_eq!(
        params["P"].value.to_display_string(),
        "/tmp/templates/job1/other",
        "sub/../other should normalize to just other within template dir"
    );
}

// ══════════════════════════════════════════════════════════════
// PATH default walk-up guard: component-aware containment
// ══════════════════════════════════════════════════════════════

#[test]
fn path_default_sibling_escape_rejected_walk_up_false() {
    // "../job1-sibling" from /tmp/templates/job1 resolves to the SIBLING
    // /tmp/templates/job1-sibling, which is outside the template dir. A raw
    // string-prefix check would wrongly accept it; the guard must reject it.
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "P", "type": "PATH", "default": "../job1-sibling"}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let err = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/tmp/templates/job1",
            current_working_dir: "/tmp/cwd",
            path_format: PathFormat::Posix,
            allow_template_dir_walk_up: false,
            allow_uri_path_values: false,
        },
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: The default value of PATH parameter P references a path outside of the template directory. Walking up from the template directory is not permitted."
    );
}

#[test]
fn path_default_prefix_sibling_escape_rejected_walk_up_false() {
    // "../job10" from /a/job1 resolves to /a/job10, a sibling that shares the
    // "/a/job1" string prefix but is not inside it.
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "P", "type": "PATH", "default": "../job10"}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let err = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/a/job1",
            current_working_dir: "/tmp/cwd",
            path_format: PathFormat::Posix,
            allow_template_dir_walk_up: false,
            allow_uri_path_values: false,
        },
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: The default value of PATH parameter P references a path outside of the template directory. Walking up from the template directory is not permitted."
    );
}

#[test]
fn path_default_back_to_template_dir_accepted_walk_up_false() {
    // "sub/.." resolves to exactly the template dir, which is inside it.
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "P", "type": "PATH", "default": "sub/.."}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let params = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/a/job1",
            current_working_dir: "/tmp/cwd",
            path_format: PathFormat::Posix,
            allow_template_dir_walk_up: false,
            allow_uri_path_values: false,
        },
    )
    .unwrap();
    assert_eq!(
        params["P"].value.to_display_string(),
        "/a/job1",
        "sub/.. should resolve to exactly the template dir and be accepted"
    );
}

#[test]
fn path_default_sibling_escape_rejected_windows() {
    // Same prefix-sibling escape on Windows paths.
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "P", "type": "PATH", "default": "..\\job1-sibling"}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let err = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: r"C:\templates\job1",
            current_working_dir: r"C:\cwd",
            path_format: PathFormat::Windows,
            allow_template_dir_walk_up: false,
            allow_uri_path_values: false,
        },
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: The default value of PATH parameter P references a path outside of the template directory. Walking up from the template directory is not permitted."
    );
}

#[test]
fn chunk_int_list_value_beyond_range_bound_rejected() {
    // CHUNK[INT] chunking bounds values to |v| < 2^62. A list range
    // accepts full i64, so an out-of-bound value must be a clean
    // job-creation error, not an overflow when the chunk is built during
    // iteration.
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{
                    "name": "Frame",
                    "type": "CHUNK[INT]",
                    "range": [1, 2, 4611686018427387904],
                    "chunks": {"defaultTaskCount": 2, "rangeConstraint": "NONCONTIGUOUS"}
                }]
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[],
    );
    assert_eq!(
        err,
        "Validation error: Task parameter 'Frame': value 4611686018427387904 \
         exceeds the CHUNK[INT] range value bound (magnitude must be below 2^62)"
    );
}

#[test]
fn chunk_int_range_expr_value_beyond_range_bound_rejected() {
    // A range expression accepts every i64, so the CHUNK[INT] bound
    // applies to a range-expression range too, at either end. The
    // range comes from a job parameter, so job creation (not template
    // validation, which checks literal ranges) is what rejects it.
    for (range, value) in [
        ("1-3,4611686018427387904", "4611686018427387904"),
        ("-4611686018427387904,1-3", "-4611686018427387904"),
        ("-9223372036854775808,0", "-9223372036854775808"),
    ] {
        let template = r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "extensions": ["TASK_CHUNKING"],
            "name": "Test",
            "parameterDefinitions": [{"name": "R", "type": "STRING"}],
            "steps": [{
                "name": "S",
                "parameterSpace": {
                    "taskParameterDefinitions": [{
                        "name": "Frame",
                        "type": "CHUNK[INT]",
                        "range": "{{Param.R}}",
                        "chunks": {"defaultTaskCount": 2, "rangeConstraint": "CONTIGUOUS"}
                    }]
                },
                "script": {"actions": {"onRun": {"command": "echo"}}}
            }]
        }"#;
        let err = parse_and_create_err(template, &[("R", range)]);
        assert_eq!(
            err,
            format!(
                "Validation error: Task parameter 'Frame': value {value} \
                 exceeds the CHUNK[INT] range value bound (magnitude must be below 2^62)"
            )
        );
    }
}

#[test]
fn chunk_int_range_bound_checked_before_chunks_fields() {
    // Job creation checks a resolved CHUNK[INT] range against the bound as
    // soon as it is resolved, before the chunks fields, so the bound error
    // (with the parameter's name) is reported even when a later field is
    // also invalid.
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["TASK_CHUNKING"],
        "name": "Test",
        "parameterDefinitions": [
            {"name": "R", "type": "STRING"},
            {"name": "N", "type": "INT"}
        ],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{
                    "name": "Frame",
                    "type": "CHUNK[INT]",
                    "range": "{{Param.R}}",
                    "chunks": {"defaultTaskCount": "{{Param.N}}", "rangeConstraint": "CONTIGUOUS"}
                }]
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    let err = parse_and_create_err(template, &[("R", "1-3,4611686018427387904"), ("N", "0")]);
    assert_eq!(
        err,
        "Validation error: Task parameter 'Frame': value 4611686018427387904 \
         exceeds the CHUNK[INT] range value bound (magnitude must be below 2^62)"
    );
}

#[test]
fn chunk_int_values_just_inside_range_bound_accepted() {
    // The bound is exclusive: magnitudes up to 2^62 - 1 are accepted, as a
    // list and as a range expression, and chunk normally.
    for (range, constraint, want) in [
        (
            r#"[-4611686018427387903, 1, 4611686018427387903]"#,
            "NONCONTIGUOUS",
            vec!["-4611686018427387903,1", "4611686018427387903"],
        ),
        (
            r#""-4611686018427387903,1,4611686018427387903""#,
            "NONCONTIGUOUS",
            vec!["-4611686018427387903,1", "4611686018427387903"],
        ),
        (
            r#""-4611686018427387903,4611686018427387902-4611686018427387903""#,
            "CONTIGUOUS",
            vec![
                "-4611686018427387903--4611686018427387903",
                "4611686018427387902-4611686018427387903",
            ],
        ),
    ] {
        let template = format!(
            r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "extensions": ["TASK_CHUNKING"],
            "name": "Test",
            "steps": [{{
                "name": "S",
                "parameterSpace": {{
                    "taskParameterDefinitions": [{{
                        "name": "Frame",
                        "type": "CHUNK[INT]",
                        "range": {range},
                        "chunks": {{"defaultTaskCount": 2, "rangeConstraint": "{constraint}"}}
                    }}]
                }},
                "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
            }}]
        }}"#
        );
        let job = parse_and_create(&template, &[]);
        let ps = job.steps[0].parameter_space.as_ref().unwrap();
        let chunks: Vec<String> = openjd_model::StepParameterSpaceIterator::new(ps)
            .unwrap()
            .map(|set| set["Frame"].value.to_display_string())
            .collect();
        assert_eq!(chunks, want, "{range} {constraint}");
    }
}

/// The values of the one INT task parameter `Frame` of the job that
/// `template` (with `range` in place of `@RANGE@`) and `params` create.
fn int_task_param_values(template: &str, range: &str, params: &[(&str, &str)]) -> Vec<String> {
    let job = parse_and_create(&template.replace("@RANGE@", range), params);
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    openjd_model::StepParameterSpaceIterator::new(ps)
        .unwrap()
        .map(|set| set["Frame"].value.to_display_string())
        .collect()
}

#[test]
fn int_range_expr_reaches_the_i64_edges() {
    // A plain INT range accepts every i64, i64::MIN included, in each of
    // its forms (Template Schemas §3.4.1.1, §3.4.1.1.1).
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{
                    "name": "Frame",
                    "type": "INT",
                    "range": @RANGE@
                }]
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    let min = "-9223372036854775808";
    for range in [
        r#""-9223372036854775808""#,
        r#"[-9223372036854775808]"#,
        r#"["-9223372036854775808"]"#,
    ] {
        assert_eq!(
            int_task_param_values(template, range, &[]),
            [min],
            "{range}"
        );
    }
    assert_eq!(
        int_task_param_values(
            template,
            r#""-9223372036854775808,9223372036854775807""#,
            &[]
        ),
        [min, "9223372036854775807"]
    );
    assert_eq!(
        int_task_param_values(
            template,
            r#""-9223372036854775806--9223372036854775808:-1""#,
            &[]
        ),
        [min, "-9223372036854775807", "-9223372036854775806"]
    );
}

#[test]
fn range_expr_job_parameter_holds_i64_min() {
    // A RANGE_EXPR job parameter, from its default and from a submitted
    // value, feeds an INT task parameter.
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [
            {"name": "Frames", "type": "RANGE_EXPR", "default": "-9223372036854775808"}
        ],
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{
                    "name": "Frame",
                    "type": "INT",
                    "range": @RANGE@
                }]
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    let range = r#""{{Param.Frames}}""#;
    assert_eq!(
        int_task_param_values(template, range, &[]),
        ["-9223372036854775808"]
    );
    assert_eq!(
        int_task_param_values(template, range, &[("Frames", "-9223372036854775808,0")]),
        ["-9223372036854775808", "0"]
    );
}

#[test]
fn plain_int_list_value_beyond_range_bound_still_accepted() {
    // Plain INT list ranges never build RangeExpr chunks; full-i64
    // values remain valid there.
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {
                "taskParameterDefinitions": [{
                    "name": "Frame",
                    "type": "INT",
                    "range": [1, 4611686018427387904]
                }]
            },
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[],
    );
    assert_eq!(job.steps.len(), 1);
}

// === LIST[BOOL] values that need element coercion, through to the symbol table ===
//
// Covers the conformance fixture 2023-09/EXPR/job_templates/2.15--list-bool-param, which declares
// LIST[BOOL] parameters written in the other spellings the spec's BOOL coercion admits.
//
// These drive *supplied values*, not defaults, and the distinction matters. A LIST[BOOL] default
// is deserialized through `BoolValue` at decode (template/expr_parameters.rs) and re-serialized as
// `Vec<bool>`, so by preprocess it is already "[true,false]" and never reaches the element
// coercion at all. A supplied value arrives as an `ExprValue::String` holding raw JSON and routes
// through coerce_to_job_parameter_type -> coerce_from_str -> coerce_json_to_job_parameter_type. That is the
// path a service takes, since the API carries parameter values as strings, so it is the one worth
// asserting on: a test written against defaults exercises none of this.
//
// Each element must reach build_symbol_table already at its declared type. An element left as an
// Int under a LIST[BOOL] gets "Cannot coerce int to bool" there -- the expression engine correctly
// refusing a lossy conversion -- which surfaces long after the template validated.

/// One LIST[BOOL] parameter per accepted spelling, no defaults: the value is supplied.
fn list_bool_value_params() -> &'static str {
    r#"
    {"name": "Bools", "type": "LIST[BOOL]"},
    {"name": "IntValues", "type": "LIST[BOOL]"},
    {"name": "FloatValues", "type": "LIST[BOOL]"},
    {"name": "StringTrueFalse", "type": "LIST[BOOL]"},
    {"name": "StringYesNo", "type": "LIST[BOOL]"},
    {"name": "StringOnOff", "type": "LIST[BOOL]"},
    {"name": "String10", "type": "LIST[BOOL]"},
    {"name": "MixedCase", "type": "LIST[BOOL]"},
    {"name": "MixedTypes", "type": "LIST[BOOL]"}
    "#
}

/// The raw JSON each parameter is given, paired with the truth values it must produce.
fn list_bool_value_cases() -> Vec<(&'static str, &'static str, Vec<bool>)> {
    vec![
        ("Bools", "[true, false]", vec![true, false]),
        ("IntValues", "[1, 0, 1, 0]", vec![true, false, true, false]),
        ("FloatValues", "[1.0, 0.0]", vec![true, false]),
        ("StringTrueFalse", r#"["true", "false"]"#, vec![true, false]),
        ("StringYesNo", r#"["yes", "no"]"#, vec![true, false]),
        ("StringOnOff", r#"["on", "off"]"#, vec![true, false]),
        ("String10", r#"["1", "0"]"#, vec![true, false]),
        (
            "MixedCase",
            r#"["TRUE", "False", "YES", "no", "On", "OFF"]"#,
            vec![true, false, true, false, true, false],
        ),
        (
            "MixedTypes",
            r#"[true, 1, "yes", 0.0, "off"]"#,
            vec![true, true, true, false, false],
        ),
    ]
}

fn preprocess_supplied(
    params: &str,
    values: &[(&str, &str)],
) -> Result<openjd_model::JobParameterValues, openjd_model::ModelError> {
    let td = TestDirs::new();
    let jt_val = expr_list_job_template(params);
    let jt = decode_job_template(jt_val, Some(&["EXPR"]), &CallerLimits::default())
        .expect("LIST[BOOL] template must decode");
    let mut input = JobParameterInputValues::new();
    for (name, json) in values {
        // A service hands parameter values over as strings; this is that shape.
        input.insert(
            (*name).into(),
            openjd_expr::ExprValue::String((*json).to_string()),
        );
    }
    preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
}

#[test]
fn test_supplied_list_bool_values_arrive_as_bools() {
    let values: Vec<(&str, &str)> = list_bool_value_cases()
        .iter()
        .map(|(name, json, _)| (*name, *json))
        .collect();
    let result = preprocess_supplied(list_bool_value_params(), &values)
        .expect("coercible LIST[BOOL] values must preprocess");

    // Every spelling must land as a ListBool, not as a ListInt or ListFloat that merely
    // happens to hold the right numbers.
    for (name, json, _) in list_bool_value_cases() {
        match &result[name].value {
            openjd_expr::ExprValue::ListBool(_) => {}
            other => panic!("{name} = {json} arrived as {other:?}, expected ListBool"),
        }
    }
}

#[test]
fn test_supplied_list_bool_values_keep_their_truth_values() {
    let values: Vec<(&str, &str)> = list_bool_value_cases()
        .iter()
        .map(|(name, json, _)| (*name, *json))
        .collect();
    let result = preprocess_supplied(list_bool_value_params(), &values)
        .expect("coercible LIST[BOOL] values must preprocess");

    // Coercing the type must not flatten the values.
    for (name, json, expected) in list_bool_value_cases() {
        match &result[name].value {
            openjd_expr::ExprValue::ListBool(items) => {
                assert_eq!(
                    *items, expected,
                    "{name} = {json} coerced to the wrong values"
                )
            }
            other => panic!("{name} = {json} arrived as {other:?}, expected ListBool"),
        }
    }
}

#[test]
fn test_supplied_list_bool_values_build_a_symbol_table() {
    // The failure this regression test exists for. build_symbol_table has to produce a typed
    // symbol per parameter, and it refused int-to-bool -- correctly, since the value should
    // not have been an int by then.
    let values: Vec<(&str, &str)> = list_bool_value_cases()
        .iter()
        .map(|(name, json, _)| (*name, *json))
        .collect();
    let result = preprocess_supplied(list_bool_value_params(), &values)
        .expect("coercible LIST[BOOL] values must preprocess");

    let symtab = build_symbol_table(&result)
        .expect("a symbol table must build from coercible LIST[BOOL] values");
    for (name, _, _) in list_bool_value_cases() {
        assert!(
            symtab.contains(&format!("Param.{name}")),
            "Param.{name} missing from the symbol table"
        );
    }
}

#[test]
fn test_supplied_list_bool_value_still_rejects_a_non_boolean_element() {
    // The coercion must not have become a blanket accept: an element that is not a boolean in
    // any accepted spelling is still refused, and at preprocess rather than later.
    let err = preprocess_supplied(
        r#"{"name": "Bad", "type": "LIST[BOOL]"}"#,
        &[("Bad", r#"["maybe"]"#)],
    )
    .expect_err("\"maybe\" is not a boolean and must be refused");
    // The scalar diagnostic is what the element gets, unchanged.
    let message = err.to_string();
    assert!(
        message.contains("not a valid boolean"),
        "expected the scalar boolean diagnostic, got: {message}"
    );
}

#[test]
fn test_supplied_list_int_and_list_float_values_coerce_their_elements() {
    // Element coercion is type-driven rather than bool-specific, so the other element types get the
    // same treatment: LIST[INT] accepts int strings because scalar INT does.
    let result = preprocess_supplied(
        r#"{"name": "Ints", "type": "LIST[INT]"},
           {"name": "Floats", "type": "LIST[FLOAT]"},
           {"name": "Nested", "type": "LIST[LIST[INT]]"}"#,
        &[
            ("Ints", r#"["1", "2", 3]"#),
            ("Floats", r#"[1, "2.5", 3.5]"#),
            ("Nested", r#"[["1", 2], [3]]"#),
        ],
    )
    .expect("coercible list values must preprocess");

    assert!(
        matches!(&result["Ints"].value, openjd_expr::ExprValue::ListInt(v) if *v == vec![1, 2, 3]),
        "Ints arrived as {:?}",
        result["Ints"].value
    );
    match &result["Floats"].value {
        openjd_expr::ExprValue::ListFloat(v) => {
            let got: Vec<f64> = v.iter().map(|f| f.value()).collect();
            assert_eq!(got, vec![1.0, 2.5, 3.5]);
        }
        other => panic!("Floats arrived as {other:?}, expected ListFloat"),
    }
    // LIST[LIST[INT]] recurses twice and reaches the Int arm at the leaves.
    match &result["Nested"].value {
        openjd_expr::ExprValue::ListList(rows, _, _) => {
            assert_eq!(rows.len(), 2, "expected two rows, got {rows:?}");
            assert!(
                matches!(&rows[0], openjd_expr::ExprValue::ListInt(v) if *v == vec![1, 2]),
                "row 0 arrived as {:?}",
                rows[0]
            );
            assert!(
                matches!(&rows[1], openjd_expr::ExprValue::ListInt(v) if *v == vec![3]),
                "row 1 arrived as {:?}",
                rows[1]
            );
        }
        other => panic!("Nested arrived as {other:?}, expected ListList"),
    }
}

#[test]
fn test_supplied_scalar_bool_accepts_numeric_forms() {
    // The numeric arms are in coerce_to_job_parameter_type, which scalar parameters use too, so scalar BOOL
    // widens along with LIST[BOOL]: the float 1.0 was refused before because Float64 keeps the
    // original literal and "1.0" is not in the string bool table. Int 1 already worked.
    let td = TestDirs::new();
    let jt = decode_job_template(
        expr_list_job_template(
            r#"{"name": "FromInt", "type": "BOOL"},
               {"name": "FromFloat", "type": "BOOL"}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .expect("scalar BOOL template must decode");

    let mut input = JobParameterInputValues::new();
    input.insert("FromInt".into(), openjd_expr::ExprValue::Int(1));
    input.insert(
        "FromFloat".into(),
        openjd_expr::ExprValue::Float(openjd_expr::value::Float64::new(1.0).unwrap()),
    );

    let result = preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.template(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: false,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
    .expect("numeric 1 must be accepted for a scalar BOOL in either form");

    assert_eq!(
        result["FromInt"].value,
        openjd_expr::ExprValue::Bool(true),
        "FromInt arrived as {:?}",
        result["FromInt"].value
    );
    assert_eq!(
        result["FromFloat"].value,
        openjd_expr::ExprValue::Bool(true),
        "FromFloat arrived as {:?}",
        result["FromFloat"].value
    );
}

#[test]
fn test_supplied_empty_list_value_keeps_its_declared_element_type() {
    // An empty list has no elements to infer from, so the declared element type is the only
    // thing that can type it. Getting this wrong makes LIST[BOOL] of [] a ListList.
    let result = preprocess_supplied(
        r#"{"name": "Bools", "type": "LIST[BOOL]"},
           {"name": "Ints", "type": "LIST[INT]"},
           {"name": "Floats", "type": "LIST[FLOAT]"},
           {"name": "Strings", "type": "LIST[STRING]"}"#,
        &[
            ("Bools", "[]"),
            ("Ints", "[]"),
            ("Floats", "[]"),
            ("Strings", "[]"),
        ],
    )
    .expect("an empty list must preprocess for every list type");

    assert!(
        matches!(
            &result["Bools"].value,
            openjd_expr::ExprValue::ListBool(v) if v.is_empty()
        ),
        "Bools arrived as {:?}, expected an empty ListBool",
        result["Bools"].value
    );
    assert!(
        matches!(
            &result["Ints"].value,
            openjd_expr::ExprValue::ListInt(v) if v.is_empty()
        ),
        "Ints arrived as {:?}, expected an empty ListInt",
        result["Ints"].value
    );
    assert!(
        matches!(
            &result["Floats"].value,
            openjd_expr::ExprValue::ListFloat(v) if v.is_empty()
        ),
        "Floats arrived as {:?}, expected an empty ListFloat",
        result["Floats"].value
    );
    assert!(
        matches!(
            &result["Strings"].value,
            openjd_expr::ExprValue::ListString(v, _) if v.is_empty()
        ),
        "Strings arrived as {:?}, expected an empty ListString",
        result["Strings"].value
    );
}

#[test]
fn test_create_job_range_element_limit_counts_characters_not_bytes() {
    // Spec limits are stated in characters, and the reference
    // implementation's len() counts characters. 600 two-byte characters
    // (1,200 bytes) is well under the 1,024-character element limit and
    // must be accepted; a byte-based check would falsely reject it.
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "STRING", "range": ["{{ 'é' * 600 }}"]}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[],
    );
    let step = &job.steps[0];
    let space = step.parameter_space.as_ref().expect("parameter space");
    match &space.task_parameter_definitions["P"] {
        job::TaskParameter::String { range } => {
            assert_eq!(range.len(), 1);
            assert_eq!(range[0].chars().count(), 600);
        }
        other => panic!("expected STRING task parameter, got {other:?}"),
    }
}

#[test]
fn test_create_job_amount_with_all_bounds_resolving_null_rejected() {
    // `min` is present as a field, so the decode-time "at least one of
    // min or max" check passes — but under `float?` targeting the
    // whole-field null resolves to "bound unset". Both bounds unset is a
    // shape the schema forbids; the resolved-value re-check must reject
    // it rather than emit a vacuous host requirement that matches every
    // worker.
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR", "FEATURE_BUNDLE_1"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "hostRequirements": {
                "amounts": [{"name": "amount.worker.memory", "min": "{{ null }}"}]
            },
            "script": {"actions": {"onRun": {"command": "foo"}}}
        }]
    }"#,
        &[],
    );
    assert!(
        err.contains("steps[0] -> hostRequirements -> amounts[0]:")
            && err.contains("must have at least one of min or max after resolution."),
        "got: {err}"
    );
}

#[test]
fn test_create_job_amount_with_both_bounds_resolving_null_rejected() {
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR", "FEATURE_BUNDLE_1"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "hostRequirements": {
                "amounts": [{"name": "amount.worker.memory", "min": "{{ null }}", "max": "{{ null }}"}]
            },
            "script": {"actions": {"onRun": {"command": "foo"}}}
        }]
    }"#,
        &[],
    );
    assert!(
        err.contains("must have at least one of min or max after resolution."),
        "got: {err}"
    );
}

#[test]
fn test_create_job_amount_with_one_null_and_one_concrete_bound_ok() {
    // A null min alongside a concrete max is fine: one bound remains.
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR", "FEATURE_BUNDLE_1"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "hostRequirements": {
                "amounts": [{"name": "amount.worker.memory", "min": "{{ null }}", "max": "{{ 4.0 }}"}]
            },
            "script": {"actions": {"onRun": {"command": "foo"}}}
        }]
    }"#,
        &[],
    );
    let hr = job.steps[0].host_requirements.as_ref().expect("host reqs");
    let amt = &hr.amounts.as_ref().expect("amounts")[0];
    assert_eq!(amt.min, None);
    assert_eq!(amt.max, Some(4.0));
}

#[test]
fn test_create_job_range_element_list_param_flattens() {
    // A range element is a list item (Expression Language §1.3.2, the
    // same rule as `args` items): a LIST[*] parameter reference expands
    // to one range element per list element, and literal elements can be
    // mixed with expansions.
    let td = TestDirs::new();
    let jt = decode_job_template(
        yaml_val(
            r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Paths", "type": "LIST[PATH]", "default": ["a", "b"]}],
        "steps": [{
            "name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "STRING", "range": ["first", "{{RawParam.Paths}}", "last"]}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let processed = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &openjd_model::PathParameterOptions::new(td.template(), td.cwd()),
    )
    .unwrap();
    let job = create_job(&jt, &[], &processed, &jt.default_validation_context()).unwrap();
    let joined = |n: &str| {
        std::path::Path::new(td.template())
            .join(n)
            .to_string_lossy()
            .to_string()
    };
    let space = job.steps[0].parameter_space.as_ref().expect("space");
    match &space.task_parameter_definitions["P"] {
        job::TaskParameter::String { range } => {
            // The relative defaults are joined with the template dir (§2.12).
            assert_eq!(
                range,
                &[
                    "first".to_string(),
                    joined("a"),
                    joined("b"),
                    "last".to_string()
                ]
            );
        }
        other => panic!("expected STRING task parameter, got {other:?}"),
    }
}

#[test]
fn test_create_job_range_all_elements_null_rejected() {
    // Null skips a range element; a range whose every element skips away
    // is empty, which the schema's at-least-one-element rule forbids.
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "STRING", "range": ["{{ null }}"]}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[],
    );
    assert_eq!(
        err,
        "Validation error: Task parameter 'P' range has no elements after resolution"
    );
}

#[test]
fn test_create_job_attr_all_values_null_rejected() {
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "hostRequirements": {"attributes": [{"name": "attr.custom.tag", "anyOf": ["{{ null }}"]}]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[],
    );
    assert_eq!(
        err,
        "Validation error: steps[0] -> hostRequirements -> attributes[0] -> anyOf: has no elements after resolution"
    );
}

/// An attribute value resolves through the same list-item helper as range
/// list elements; an evaluation error keeps its message and caret.
#[test]
fn test_create_job_attr_value_evaluation_error() {
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "OS", "type": "STRING", "default": "abc"}],
        "steps": [{
            "name": "S",
            "hostRequirements": {"attributes": [{"name": "attr.custom.tag", "anyOf": ["{{ string(int(Param.OS)) }}"]}]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[],
    );
    assert_eq!(
        err,
        "Format string error: Cannot convert 'abc' to int\n  string(int(Param.OS))\n         ^~~~~~~~~~~~~"
    );
}

#[test]
fn test_create_job_attr_value_list_flattens() {
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "hostRequirements": {"attributes": [{"name": "attr.custom.tag", "anyOf": ["{{ ['tag_a', 'tag_b'] }}", "tag_c"]}]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[],
    );
    let hr = job.steps[0].host_requirements.as_ref().expect("host reqs");
    let attr = &hr.attributes.as_ref().expect("attributes")[0];
    assert_eq!(
        attr.any_of.as_ref().expect("anyOf"),
        &["tag_a", "tag_b", "tag_c"]
    );
}

#[test]
fn test_create_job_range_element_too_long_reports_characters() {
    // The limit comparison and the count in the diagnostic must agree:
    // 1,200 two-byte characters is 2,400 bytes, and the message reports
    // 1200 — the character count the limit is stated in.
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "V", "type": "STRING"}],
        "steps": [{
            "name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "STRING", "range": ["{{Param.V * 2}}"]}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[("V", &"é".repeat(600))],
    );
    assert_eq!(
        err,
        "Validation error: Task parameter 'P' range[0]: resolved value exceeds 1024 characters (1200 chars)"
    );
}

#[test]
fn test_create_job_single_valued_attr_flatten_past_one_rejected() {
    // Decode's single-valued rule counts template elements, but a
    // flattening expression makes the resolved count unrelated to the
    // decode-time count: allOf with one template element resolving to two
    // values must be rejected after resolution.
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Arches", "type": "LIST[STRING]", "default": ["x86_64", "arm64"]}],
        "steps": [{
            "name": "S",
            "hostRequirements": {"attributes": [{"name": "attr.worker.cpu.arch", "allOf": ["{{ RawParam.Arches }}"]}]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[],
    );
    assert_eq!(
        err,
        "Validation error: steps[0] -> hostRequirements -> attributes[0] -> allOf: single-valued attribute cannot have more than 1 element after resolution"
    );
}

/// The 50-value maximum counts the values every element of `anyOf` or
/// `allOf` resolved to, and resolution stops at the element that goes over.
#[test]
fn test_create_job_attr_values_accumulate_past_50_rejected() {
    let template = |field: &str, values: &str| {
        format!(
            r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{{
            "name": "S",
            "hostRequirements": {{"attributes": [{{"name": "attr.custom.tag", "{field}": {values}}}]}},
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#
        )
    };
    for field in ["anyOf", "allOf"] {
        let job = parse_and_create(&template(field, r#"["{{ ['v'] * 49 }}", "w"]"#), &[]);
        let hr = job.steps[0].host_requirements.as_ref().expect("host reqs");
        let attr = &hr.attributes.as_ref().expect("attributes")[0];
        let values = if field == "anyOf" {
            &attr.any_of
        } else {
            &attr.all_of
        };
        assert_eq!(values.as_ref().expect(field).len(), 50, "{field}");
        for values in [
            r#"["{{ ['v'] * 50 }}", "w"]"#,
            r#"["{{ ['v'] * 50 }}", "{{ ['w'] * 100000 }}"]"#,
        ] {
            let err = parse_and_create_err(&template(field, values), &[]);
            assert_eq!(
                err,
                format!("Validation error: steps[0] -> hostRequirements -> attributes[0] -> {field}: exceeds 50 elements after resolution"),
                "{field} {values}"
            );
        }
    }
}

/// The 50-value error names the step and the attribute it is about.
#[test]
fn test_create_job_attr_values_past_50_error_location() {
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [
            {"name": "A", "script": {"actions": {"onRun": {"command": "echo"}}}},
            {
                "name": "B",
                "hostRequirements": {"attributes": [
                    {"name": "attr.custom.a", "anyOf": ["x"]},
                    {"name": "attr.custom.b", "allOf": ["{{ ['v'] * 51 }}"]}
                ]},
                "script": {"actions": {"onRun": {"command": "echo"}}}
            }
        ]
    }"#,
        &[],
    );
    assert_eq!(
        err,
        "Validation error: steps[1] -> hostRequirements -> attributes[1] -> allOf: exceeds 50 elements after resolution"
    );
}

#[test]
fn test_create_job_attr_flatten_past_50_elements_rejected() {
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "steps": [{
            "name": "S",
            "hostRequirements": {"attributes": [{"name": "attr.custom.tag", "anyOf": ["{{ ['v'] * 51 }}"]}]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[],
    );
    assert_eq!(
        err,
        "Validation error: steps[0] -> hostRequirements -> attributes[0] -> anyOf: exceeds 50 elements after resolution"
    );
}

#[test]
fn test_create_job_attr_flatten_within_counts_ok() {
    // Exactly 50 elements passes, and a single-valued anyOf may flatten
    // to several candidates (only allOf is restricted to one).
    let job = parse_and_create(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "Arches", "type": "LIST[STRING]", "default": ["x86_64", "arm64"]}],
        "steps": [{
            "name": "S",
            "hostRequirements": {"attributes": [
                {"name": "attr.custom.tag", "anyOf": ["{{ ['v'] * 50 }}"]},
                {"name": "attr.worker.cpu.arch", "anyOf": ["{{ RawParam.Arches }}"]}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[],
    );
    let hr = job.steps[0].host_requirements.as_ref().expect("host reqs");
    let attrs = hr.attributes.as_ref().expect("attributes");
    assert_eq!(attrs[0].any_of.as_ref().expect("anyOf").len(), 50);
    assert_eq!(
        attrs[1].any_of.as_ref().expect("anyOf"),
        &["x86_64", "arm64"]
    );
}

#[test]
fn test_create_job_range_conditional_elements_skip_down() {
    // The skip direction also shrinks lists: three template elements
    // where the conditionals resolve one branch to null yield two range
    // elements, selected by the parameter.
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "BoolValue", "type": "BOOL"}],
        "steps": [{
            "name": "S",
            "parameterSpace": {"taskParameterDefinitions": [
                {"name": "P", "type": "STRING", "range": [
                    "first",
                    "{{ 'second' if Param.BoolValue else null }}",
                    "{{ 'third' if not Param.BoolValue else null }}"
                ]}
            ]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    for (value, expected) in [
        ("true", vec!["first", "second"]),
        ("false", vec!["first", "third"]),
    ] {
        let job = parse_and_create(template, &[("BoolValue", value)]);
        let space = job.steps[0].parameter_space.as_ref().expect("space");
        match &space.task_parameter_definitions["P"] {
            job::TaskParameter::String { range } => {
                assert_eq!(range, &expected, "BoolValue={value}");
            }
            other => panic!("expected STRING task parameter, got {other:?}"),
        }
    }
}

#[test]
fn test_create_job_single_valued_attr_conditional_collapse_ok() {
    // Two template elements whose conditionals are complementary always
    // resolve to exactly one — decode defers the single-valued count to
    // job creation for expression-bearing lists, and the resolved count
    // here is 1.
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "B", "type": "BOOL"}],
        "steps": [{
            "name": "S",
            "hostRequirements": {"attributes": [{"name": "attr.worker.cpu.arch", "allOf": [
                "{{ 'x86_64' if Param.B else null }}",
                "{{ 'arm64' if not Param.B else null }}"
            ]}]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#;
    for (value, expected) in [("true", "x86_64"), ("false", "arm64")] {
        let job = parse_and_create(template, &[("B", value)]);
        let hr = job.steps[0].host_requirements.as_ref().expect("host reqs");
        let attr = &hr.attributes.as_ref().expect("attributes")[0];
        assert_eq!(
            attr.all_of.as_ref().expect("allOf"),
            &[expected],
            "B={value}"
        );
    }
}

#[test]
fn test_create_job_single_valued_attr_both_elements_survive_rejected() {
    // Same shape, but both conditionals resolve non-null: the resolved
    // count is 2 and the post-resolution re-check rejects it.
    let err = parse_and_create_err(
        r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{"name": "B", "type": "BOOL"}],
        "steps": [{
            "name": "S",
            "hostRequirements": {"attributes": [{"name": "attr.worker.cpu.arch", "allOf": [
                "{{ 'x86_64' if Param.B else null }}",
                "{{ 'arm64' if Param.B else null }}"
            ]}]},
            "script": {"actions": {"onRun": {"command": "echo"}}}
        }]
    }"#,
        &[("B", "true")],
    );
    assert_eq!(
        err,
        "Validation error: steps[0] -> hostRequirements -> attributes[0] -> allOf: single-valued attribute cannot have more than 1 element after resolution"
    );
}

#[test]
fn test_single_valued_attr_deferred_count_still_capped_at_50_at_decode() {
    // Deferring the single-valued "> 1" count for expression-bearing
    // lists does not unbound the template: the generic 50-element cap
    // applies to the template element count regardless of expressions.
    let elems: Vec<String> = (0..51)
        .map(|_| r#""{{ 'x86_64' if Param.B else null }}""#.to_string())
        .collect();
    let tmpl = format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [{{"name": "B", "type": "BOOL"}}],
        "steps": [{{
            "name": "S",
            "hostRequirements": {{"attributes": [{{"name": "attr.worker.cpu.arch", "allOf": [{}]}}]}},
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#,
        elems.join(", ")
    );
    let v: serde_json::Value = serde_saphyr::from_str(&tmpl).unwrap();
    let err = openjd_model::decode_job_template(
        v,
        Some(&["EXPR"]),
        &openjd_model::CallerLimits::default(),
    )
    .expect_err("expected decode rejection");
    assert!(
        err.to_string().contains(
            "steps[0] -> hostRequirements -> attributes[0] -> allOf:\n\texceeds 50 elements."
        ),
        "got: {err}"
    );
}

// === preprocess_job_parameters round trip ===
//
// This function both consumes and produces `JobParameterValues`, and both are public,
// so a caller can hand its output straight back to it. `create_job` does something
// adjacent already: it re-runs `check_constraints` over every value it is given
// (the "Validate parameter values against template constraints" loop in
// create_job/mod.rs). "Every value it emits, it accepts" is therefore a requirement,
// and LIST[PATH] is where it first failed. Scalar PATH under a constraint holds it
// too, because every pass checks the joined value; see "Scalar PATH constraints
// across passes" below and "Round trip" in specs/model/job-creation.md.

/// A minimal job template declaring EXPR, which the LIST[*] parameter types require.
fn minimal_expr_job_template(params: &str) -> serde_json::Value {
    yaml_val(&format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "test",
        "parameterDefinitions": [{params}],
        "steps": [{{"name": "step", "script": {{"actions": {{"onRun": {{"command": "do thing"}}}}}}}}]
    }}"#
    ))
}

/// The no-default parameter every round-trip template carries, and its value.
///
/// It makes the resubmission in [`preprocess_again`] load-bearing: a parameter with a
/// default is re-filled on any pass, so a second pass that ignored its input would
/// still succeed. One with no default can only come from the values carried over.
const CARRIED: &str = "Carried";
const CARRIED_VALUE: &str = "carried-through";

/// Decode a template and fill its parameter defaults, supplying the one parameter that
/// has none. Paired with [`preprocess_again`]; kept as two functions so each test body
/// shows that it runs both passes.
fn preprocess_defaults(
    template_json: &str,
    td: &TestDirs,
) -> (
    openjd_model::template::JobTemplate,
    openjd_model::JobParameterValues,
) {
    let jt = decode_job_template(
        minimal_expr_job_template(&format!(
            r#"{template_json},
               {{"name": "{CARRIED}", "type": "STRING"}}"#
        )),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .expect("template decodes");
    let mut initial = JobParameterInputValues::new();
    initial.insert(
        CARRIED.into(),
        openjd_expr::ExprValue::String(CARRIED_VALUE.into()),
    );
    let filled = preprocess_job_parameters(&jt, &initial, &[], &round_trip_options(td))
        .expect("first pass fills defaults");
    (jt, filled)
}

/// Assert the no-default parameter came back with the value the first pass carried.
/// The `.expect` on [`preprocess_again`] catches a second pass that ignores its input;
/// this adds the narrower claim that the value survived unaltered.
fn assert_carried_through(result: &openjd_model::JobParameterValues) {
    let carried = result
        .get(CARRIED)
        .expect("the no-default parameter must survive the round trip");
    assert!(
        matches!(&carried.value, openjd_expr::ExprValue::String(s) if s == CARRIED_VALUE),
        "{CARRIED} arrived as {:?}, expected the value carried from the first pass",
        carried.value
    );
}

/// Feed a previous pass's output back in as submitted input values.
fn preprocess_again(
    jt: &openjd_model::template::JobTemplate,
    values: &openjd_model::JobParameterValues,
    td: &TestDirs,
) -> Result<openjd_model::JobParameterValues, openjd_model::ModelError> {
    let mut resubmitted = JobParameterInputValues::new();
    for (name, jpv) in values {
        resubmitted.insert(name.clone(), jpv.value.clone());
    }
    preprocess_job_parameters(jt, &resubmitted, &[], &round_trip_options(td))
}

fn round_trip_options<'a>(td: &'a TestDirs) -> openjd_model::PathParameterOptions<'a> {
    openjd_model::PathParameterOptions {
        job_template_dir: td.template(),
        current_working_dir: td.cwd(),
        allow_template_dir_walk_up: false,
        path_format: PathFormat::host(),
        allow_uri_path_values: true,
    }
}

#[test]
fn preprocess_accepts_its_own_empty_list_path_output() {
    // A LIST[PATH] is a ListString at every length. An empty default must not come out a
    // ListPath, which the second pass refuses with "Cannot coerce list to LIST[PATH]".
    let td = TestDirs::new();
    let (jt, filled) = preprocess_defaults(
        r#"{"name": "Empty", "type": "LIST[PATH]", "default": []}"#,
        &td,
    );
    // Check the variant on the way out, so an empty default that comes out a ListPath fails
    // here even if the second pass accepts it.
    assert!(
        matches!(
            &filled["Empty"].value,
            openjd_expr::ExprValue::ListString(v, _) if v.is_empty()
        ),
        "the first pass emitted {:?}, expected an empty ListString",
        filled["Empty"].value
    );
    let result = preprocess_again(&jt, &filled, &td)
        .expect("an empty LIST[PATH] this function produced must be a value it accepts");
    assert_carried_through(&result);
    assert!(
        matches!(
            &result["Empty"].value,
            openjd_expr::ExprValue::ListString(v, _) if v.is_empty()
        ),
        "Empty arrived as {:?}, expected an empty ListString",
        result["Empty"].value
    );
}

#[test]
fn preprocess_accepts_its_own_non_empty_list_path_output() {
    // Control: this half already worked, since make_list promotes String elements to a
    // ListString. A fix that only moved the failure would show up here.
    //
    // The first pass joins the relative defaults with the template dir (§2.12); the
    // second pass receives them as absolute submitted values and leaves them alone.
    let td = TestDirs::new();
    let (jt, filled) = preprocess_defaults(
        r#"{"name": "Paths", "type": "LIST[PATH]", "default": ["a.exr", "b.exr"]}"#,
        &td,
    );
    let result = preprocess_again(&jt, &filled, &td).expect("a non-empty LIST[PATH] round trips");
    assert_carried_through(&result);
    let expected: Vec<String> = ["a.exr", "b.exr"]
        .iter()
        .map(|n| {
            std::path::Path::new(td.template())
                .join(n)
                .to_string_lossy()
                .to_string()
        })
        .collect();
    assert!(
        matches!(
            &result["Paths"].value,
            openjd_expr::ExprValue::ListString(v, _) if v == &expected
        ),
        "Paths arrived as {:?}, expected ListString of both paths",
        result["Paths"].value
    );
}

#[test]
fn preprocess_accepts_its_own_output_for_every_list_type() {
    // The requirement is not specific to LIST[PATH]: the function's output type is a
    // subset of its input type. Empty defaults so the variant comes from the declared
    // type rather than from elements -- except LIST[PATH], whose elements are Strings.
    let td = TestDirs::new();
    let (jt, filled) = preprocess_defaults(
        r#"{"name": "Bools", "type": "LIST[BOOL]", "default": []},
           {"name": "Ints", "type": "LIST[INT]", "default": []},
           {"name": "Floats", "type": "LIST[FLOAT]", "default": []},
           {"name": "Strings", "type": "LIST[STRING]", "default": []},
           {"name": "Paths", "type": "LIST[PATH]", "default": []},
           {"name": "IntLists", "type": "LIST[LIST[INT]]", "default": []}"#,
        &td,
    );
    let result = preprocess_again(&jt, &filled, &td)
        .expect("every empty list value this function produced must be one it accepts");
    assert_carried_through(&result);
    // Assert the variant, not the length: `list_len()` answers `Some(0)` for every
    // empty list variant, so a length-only assertion would accept a value that had
    // discarded its declared element type.
    for (name, ok) in [
        (
            "Bools",
            matches!(&result["Bools"].value, openjd_expr::ExprValue::ListBool(v) if v.is_empty()),
        ),
        (
            "Ints",
            matches!(&result["Ints"].value, openjd_expr::ExprValue::ListInt(v) if v.is_empty()),
        ),
        (
            "Floats",
            matches!(&result["Floats"].value, openjd_expr::ExprValue::ListFloat(v) if v.is_empty()),
        ),
        (
            "Strings",
            matches!(&result["Strings"].value, openjd_expr::ExprValue::ListString(v, _) if v.is_empty()),
        ),
        (
            "Paths",
            matches!(&result["Paths"].value, openjd_expr::ExprValue::ListString(v, _) if v.is_empty()),
        ),
        (
            "IntLists",
            matches!(&result["IntLists"].value, openjd_expr::ExprValue::ListList(v, _, _) if v.is_empty()),
        ),
    ] {
        assert!(
            ok,
            "{name} arrived as {:?}, which is not an empty list of its declared element type",
            result[name].value
        );
    }
}

#[test]
fn a_list_path_value_is_still_refused_for_a_list_string_parameter() {
    // A PATH-typed value must not satisfy a STRING-typed parameter, since
    // session-time path mapping treats them differently.
    let td = TestDirs::new();
    let jt = decode_job_template(
        minimal_expr_job_template(r#"{"name": "Strings", "type": "LIST[STRING]"}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .expect("template decodes");
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Strings".into(),
        openjd_expr::ExprValue::make_list(vec![], openjd_expr::ExprType::PATH)
            .expect("an empty ListPath"),
    );
    let err = preprocess_job_parameters(&jt, &input, &[], &round_trip_options(&td))
        .expect_err("a LIST[PATH] value must not satisfy a LIST[STRING] parameter");
    let msg = err.to_string();
    // The whole diagnostic, not two substrings: a degraded message naming both would
    // satisfy a substring pair.
    assert!(
        msg.contains("Parameter 'Strings': Cannot coerce list to LIST[STRING]"),
        "unexpected diagnostic: {msg}"
    );
}

#[test]
fn a_submitted_list_path_value_is_refused_at_any_length() {
    // A stored LIST[PATH] is a ListString, because a job parameter holds a path as a
    // string until there is a host context to interpret it in. ListPath carries a
    // PathFormat, so it is refused at both lengths, empty and non-empty.
    //
    // Through make_list rather than the variant directly: ListPath's third field is a
    // cached heap size make_list computes, so a hand-built 0 is a shape the crate never
    // produces. PathFormat::Windows on purpose -- it is exactly the format that has no
    // meaning at job creation, and nothing here would check it.
    let td = TestDirs::new();
    let jt = decode_job_template(
        minimal_expr_job_template(r#"{"name": "Paths", "type": "LIST[PATH]"}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .expect("template decodes");
    for (label, elements) in [
        ("empty", vec![]),
        (
            "non-empty",
            vec![
                openjd_expr::ExprValue::new_path("/a/b.exr", PathFormat::Windows),
                openjd_expr::ExprValue::new_path("/a/c.exr", PathFormat::Windows),
            ],
        ),
    ] {
        let mut input = JobParameterInputValues::new();
        input.insert(
            "Paths".into(),
            openjd_expr::ExprValue::make_list(elements, openjd_expr::ExprType::PATH)
                .expect("a ListPath"),
        );
        let err = preprocess_job_parameters(&jt, &input, &[], &round_trip_options(&td))
            .expect_err("a ListPath must not be accepted verbatim");
        let msg = err.to_string();
        assert!(
            msg.contains("Parameter 'Paths': Cannot coerce list to LIST[PATH]"),
            "unexpected diagnostic for the {label} case: {msg}"
        );
    }
}

#[test]
fn an_empty_list_path_still_meets_its_length_constraints() {
    // An empty LIST[PATH] reaches check_constraints rather than failing coercion, so the
    // diagnostic names the length rule. ListString because that is how a job parameter
    // stores a path -- an empty ListPath is refused a step earlier, by design.
    //
    // Submitted rather than defaulted: decode refuses an empty `default` under
    // `minLength: 1` outright, so submitting is the only way to reach the constraint
    // check with an empty list.
    let td = TestDirs::new();
    let jt = decode_job_template(
        minimal_expr_job_template(r#"{"name": "Paths", "type": "LIST[PATH]", "minLength": 1}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .expect("template decodes");
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Paths".into(),
        openjd_expr::ExprValue::make_list(vec![], openjd_expr::ExprType::STRING)
            .expect("an empty ListString"),
    );
    let err = preprocess_job_parameters(&jt, &input, &[], &round_trip_options(&td))
        .expect_err("an empty list cannot satisfy minLength: 1");
    let msg = err.to_string();
    assert!(
        msg.contains("Parameter 'Paths': list length 0 is less than minimum 1"),
        "expected the list-length rule rather than a coercion failure, got: {msg}"
    );
}

#[test]
fn preprocess_accepts_its_own_nested_list_output() {
    // The all-list-types test uses an empty outer list, so the inner variant is never
    // built. One empty and one non-empty inner list exercises both, and pins that they
    // come back as ListInt rather than something the outer variant merely tolerates.
    let td = TestDirs::new();
    let (jt, filled) = preprocess_defaults(
        r#"{"name": "IntLists", "type": "LIST[LIST[INT]]", "default": [[], [1, 2]]}"#,
        &td,
    );
    let result = preprocess_again(&jt, &filled, &td)
        .expect("a nested list this function produced must be one it accepts");
    assert_carried_through(&result);
    let openjd_expr::ExprValue::ListList(ref outer, _, _) = result["IntLists"].value else {
        panic!(
            "IntLists arrived as {:?}, expected a ListList",
            result["IntLists"].value
        )
    };
    assert_eq!(outer.len(), 2, "expected two inner lists");
    assert!(
        matches!(&outer[0], openjd_expr::ExprValue::ListInt(v) if v.is_empty()),
        "inner[0] arrived as {:?}, expected an empty ListInt",
        outer[0]
    );
    assert!(
        matches!(&outer[1], openjd_expr::ExprValue::ListInt(v) if v == &[1, 2]),
        "inner[1] arrived as {:?}, expected ListInt([1, 2])",
        outer[1]
    );
}

// ══════════════════════════════════════════════════════════════
// Scalar PATH constraints across passes (#388)
// ══════════════════════════════════════════════════════════════
//
// Template validation checks a PATH default as written, and job creation checks the
// joined value (Template Schemas §2.2 items 4-6). `preprocess_job_parameters` checks the
// joined default on the first pass, so a default whose joined path violates a constraint
// is refused there, with a diagnostic naming the joined path, rather than accepted and
// then refused when the output is resubmitted. A default whose joined path satisfies
// the constraint round trips, and `create_job` accepts it, because every stage after
// decode measures the same joined string.
//
// The first-pass refusals overlap `path_default_max_length_checked_after_join` and
// `env_template_path_defaults_checked_after_join` (#421), which call preprocessing once.
// The tests here add the second pass and `create_job`, so they pin the round trip.

/// The template dir joined with `relative`, as the first pass resolves a PATH default.
fn joined_default(td: &TestDirs, relative: &str) -> String {
    TestDirs::join_normalized(td.template(), relative)
}

/// The current working dir joined with `relative`, as a pass resolves a submitted value.
fn joined_submitted(td: &TestDirs, relative: &str) -> String {
    TestDirs::join_normalized(td.cwd(), relative)
}

/// Decode a round-trip template and run the first pass, which must fail. Returns the
/// full diagnostic. Decoding must succeed: each case is a template that validation
/// accepts, because the constraint holds for the default as written.
fn first_pass_error(template_json: &str, td: &TestDirs) -> String {
    let jt = decode_job_template(
        minimal_expr_job_template(&format!(
            r#"{template_json},
               {{"name": "{CARRIED}", "type": "STRING"}}"#
        )),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .expect("the default satisfies its constraint as written, so the template decodes");
    let mut initial = JobParameterInputValues::new();
    initial.insert(
        CARRIED.into(),
        openjd_expr::ExprValue::String(CARRIED_VALUE.into()),
    );
    preprocess_job_parameters(&jt, &initial, &[], &round_trip_options(td))
        .expect_err("the joined default violates its constraint")
        .to_string()
}

/// Run both passes over `template_json` and `create_job` over the second pass's output,
/// and return the value `name` held after each pass. All three stages must accept it.
fn path_round_trip(template_json: &str, name: &str, td: &TestDirs) -> (String, String) {
    let (jt, filled) = preprocess_defaults(template_json, td);
    let again = preprocess_again(&jt, &filled, td)
        .expect("a value the first pass returned must be one the second pass accepts");
    assert_carried_through(&again);
    openjd_model::create_job(&jt, &[], &again, &jt.default_validation_context())
        .expect("create_job re-checks constraints against the same joined value");
    let as_string = |values: &openjd_model::JobParameterValues| match &values[name].value {
        openjd_expr::ExprValue::String(s) => s.clone(),
        other => panic!("{name} arrived as {other:?}, expected a String"),
    };
    (as_string(&filled), as_string(&again))
}

#[test]
fn path_default_whose_joined_value_exceeds_max_length_is_refused_on_the_first_pass() {
    // The issue's repro. "out" is 3 characters, so decode accepts it; the joined path is
    // longer than 8, so the first pass must refuse it, not skip the check and leave the
    // second pass to refuse the joined path it is handed.
    let td = TestDirs::new();
    let joined = joined_default(&td, "out");
    let err = first_pass_error(
        r#"{"name": "P", "type": "PATH", "default": "out", "maxLength": 8}"#,
        &td,
    );
    assert_eq!(
        err,
        format!(
            "Validation error: Parameter 'P': value length {} exceeds maximum 8",
            joined.len()
        )
    );
}

#[test]
fn path_default_whose_joined_value_is_not_allowed_is_refused_on_the_first_pass() {
    let td = TestDirs::new();
    let joined = joined_default(&td, "out");
    let err = first_pass_error(
        r#"{"name": "P", "type": "PATH", "default": "out", "allowedValues": ["out"]}"#,
        &td,
    );
    assert_eq!(
        err,
        format!("Validation error: Parameter 'P': value '{joined}' is not in allowed values")
    );
}

#[test]
fn path_default_round_trips_when_its_joined_value_meets_max_length() {
    // maxLength set to exactly the joined length, so the default passes at decode (as
    // written, 3 characters) and at every later stage (joined) with no slack: measuring
    // anything longer than the joined path on either pass would refuse it.
    let td = TestDirs::new();
    let joined = joined_default(&td, "out");
    let (first, second) = path_round_trip(
        &format!(
            r#"{{"name": "P", "type": "PATH", "default": "out", "maxLength": {}}}"#,
            joined.len()
        ),
        "P",
        &td,
    );
    assert_eq!(first, joined, "the first pass joins the default");
    assert_eq!(
        second, joined,
        "the second pass leaves the absolute value as is"
    );
}

#[test]
fn path_default_round_trips_when_allowed_values_list_both_forms() {
    // §2.2 item 4: a relative default satisfies both checks only if allowedValues holds
    // the default as written (for decode) and its joined path (for job creation).
    let td = TestDirs::new();
    let joined = joined_default(&td, "out");
    let allowed = serde_json::to_string(&["out", joined.as_str()]).unwrap();
    let (first, second) = path_round_trip(
        &format!(
            r#"{{"name": "P", "type": "PATH", "default": "out", "allowedValues": {allowed}}}"#
        ),
        "P",
        &td,
    );
    assert_eq!(first, joined);
    assert_eq!(second, joined);
}

#[test]
fn path_default_without_a_constraint_round_trips() {
    // Control from the issue: the join alone never caused a refusal.
    let td = TestDirs::new();
    let joined = joined_default(&td, "out");
    let (first, second) = path_round_trip(
        r#"{"name": "P", "type": "PATH", "default": "out"}"#,
        "P",
        &td,
    );
    assert_eq!(first, joined);
    assert_eq!(second, joined);
}

#[test]
fn string_default_with_max_length_round_trips() {
    // Control from the issue: a STRING is never joined, so the constraint sees the
    // default as written at every stage.
    let td = TestDirs::new();
    let (first, second) = path_round_trip(
        r#"{"name": "S", "type": "STRING", "default": "out", "maxLength": 8}"#,
        "S",
        &td,
    );
    assert_eq!(first, "out");
    assert_eq!(second, "out");
}

#[test]
fn submitted_relative_path_is_checked_joined_at_every_stage() {
    // A submitted relative value is joined with the current working dir (§2.2), and
    // job creation checks the joined value. minLength and maxLength are both exactly the
    // joined length, so preprocessing, the resubmission, and create_job all measure the
    // joined path: any stage measuring something shorter (such as the value as typed)
    // or longer would refuse it.
    let td = TestDirs::new();
    let joined = joined_submitted(&td, "in");
    let jt = decode_job_template(
        minimal_expr_job_template(&format!(
            r#"{{"name": "P", "type": "PATH", "minLength": {len}, "maxLength": {len}}}"#,
            len = joined.len()
        )),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .expect("template decodes");
    let mut input = JobParameterInputValues::new();
    input.insert("P".into(), openjd_expr::ExprValue::String("in".into()));
    let filled = preprocess_job_parameters(&jt, &input, &[], &round_trip_options(&td))
        .expect("the joined submitted value meets minLength and maxLength");
    assert!(
        matches!(&filled["P"].value, openjd_expr::ExprValue::String(s) if *s == joined),
        "P arrived as {:?}, expected the joined path {joined}",
        filled["P"].value
    );
    let again = preprocess_again(&jt, &filled, &td).expect("the joined value is accepted again");
    assert!(
        matches!(&again["P"].value, openjd_expr::ExprValue::String(s) if *s == joined),
        "P arrived as {:?} on the second pass, expected {joined}",
        again["P"].value
    );
    openjd_model::create_job(&jt, &[], &again, &jt.default_validation_context())
        .expect("create_job measures the same joined value");
}

#[test]
fn submitted_relative_path_not_allowed_once_joined_is_refused_by_preprocess_and_create() {
    // allowedValues holds the value as typed, not its join. Preprocessing refuses it,
    // naming the joined path, and create_job refuses the same joined value with the same
    // diagnostic: the two stages agree on which string the constraint is about.
    let td = TestDirs::new();
    let joined = joined_submitted(&td, "in");
    let jt = decode_job_template(
        minimal_expr_job_template(r#"{"name": "P", "type": "PATH", "allowedValues": ["in"]}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .expect("template decodes");
    let expected = format!("Parameter 'P': value '{joined}' is not in allowed values");

    let mut input = JobParameterInputValues::new();
    input.insert("P".into(), openjd_expr::ExprValue::String("in".into()));
    let err = preprocess_job_parameters(&jt, &input, &[], &round_trip_options(&td))
        .expect_err("the joined submitted value is not in allowedValues");
    assert_eq!(err.to_string(), format!("Validation error: {expected}"));

    let mut joined_values = openjd_model::JobParameterValues::new();
    joined_values.insert(
        "P".into(),
        openjd_model::JobParameterValue {
            param_type: openjd_model::JobParameterType::Path,
            value: openjd_expr::ExprValue::String(joined.clone()),
        },
    );
    let err = openjd_model::create_job(&jt, &[], &joined_values, &jt.default_validation_context())
        .expect_err("create_job checks the same joined value");
    assert_eq!(err.to_string(), format!("Validation error: {expected}"));
}

// ══════════════════════════════════════════════════════════════
// LIST[PATH] elements follow the PATH value rules (§2.2, §2.12)
// ══════════════════════════════════════════════════════════════

fn posix_path_options(
    walk_up: bool,
    allow_uri: bool,
) -> openjd_model::PathParameterOptions<'static> {
    openjd_model::PathParameterOptions {
        job_template_dir: "/a/job1",
        current_working_dir: "/tmp/cwd",
        path_format: PathFormat::Posix,
        allow_template_dir_walk_up: walk_up,
        allow_uri_path_values: allow_uri,
    }
}

fn list_path_strings(v: &openjd_expr::ExprValue) -> Vec<String> {
    match v {
        openjd_expr::ExprValue::ListString(items, _) => items.clone(),
        other => panic!("expected ListString, got {other:?}"),
    }
}

fn preprocess_expr_params(
    params: &str,
    input: &JobParameterInputValues,
    options: &openjd_model::PathParameterOptions<'_>,
) -> Result<openjd_model::JobParameterValues, openjd_model::ModelError> {
    let jt = decode_job_template(
        minimal_expr_job_template(params),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .expect("template decodes");
    preprocess_job_parameters(&jt, input, &[], options)
}

#[test]
fn list_path_default_elements_joined_and_normalized() {
    let params = preprocess_expr_params(
        r#"{"name": "Paths", "type": "LIST[PATH]", "default": ["./output", "sub/dir", "sub/../other", "."]}"#,
        &Default::default(),
        &posix_path_options(false, false),
    )
    .unwrap();
    assert_eq!(
        list_path_strings(&params["Paths"].value),
        [
            "/a/job1/output",
            "/a/job1/sub/dir",
            "/a/job1/other",
            "/a/job1"
        ]
    );
}

#[test]
fn list_path_default_absolute_element_rejected() {
    // The bad element is second so a check of only the first element would miss it.
    let err = preprocess_expr_params(
        r#"{"name": "Paths", "type": "LIST[PATH]", "default": ["a.exr", "/abs/b.exr"]}"#,
        &Default::default(),
        &posix_path_options(false, false),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: The default value of LIST[PATH] parameter Paths at item[1] is an absolute path. Default paths must be relative, and are joined to the job template's directory."
    );
}

#[test]
fn list_path_default_absolute_element_rejected_windows() {
    let jt = decode_job_template(
        minimal_expr_job_template(
            r#"{"name": "Paths", "type": "LIST[PATH]", "default": ["renders\\a.exr", "D:\\renders\\b.exr"]}"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let err = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: r"C:\templates\job1",
            current_working_dir: r"C:\cwd",
            path_format: PathFormat::Windows,
            allow_template_dir_walk_up: false,
            allow_uri_path_values: false,
        },
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: The default value of LIST[PATH] parameter Paths at item[1] is an absolute path. Default paths must be relative, and are joined to the job template's directory."
    );
}

#[test]
fn list_path_default_escaping_element_rejected() {
    let err = preprocess_expr_params(
        r#"{"name": "Paths", "type": "LIST[PATH]", "default": ["inside/a.exr", "../outside/b.exr"]}"#,
        &Default::default(),
        &posix_path_options(false, false),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: The default value of LIST[PATH] parameter Paths at item[1] references a path outside of the template directory. Walking up from the template directory is not permitted."
    );
}

#[test]
fn list_path_default_reports_every_bad_element() {
    let err = preprocess_expr_params(
        r#"{"name": "Paths", "type": "LIST[PATH]", "default": ["/x", "ok", "a/../../y"]}"#,
        &Default::default(),
        &posix_path_options(false, false),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: The default value of LIST[PATH] parameter Paths at item[0] is an absolute path. Default paths must be relative, and are joined to the job template's directory.\n\
         The default value of LIST[PATH] parameter Paths at item[2] references a path outside of the template directory. Walking up from the template directory is not permitted."
    );
}

#[test]
fn list_path_default_walk_up_allowed() {
    // allow_template_dir_walk_up accepts absolute and escaping elements, as for PATH.
    let params = preprocess_expr_params(
        r#"{"name": "Paths", "type": "LIST[PATH]", "default": ["/abs/a.exr", "../up/b.exr"]}"#,
        &Default::default(),
        &posix_path_options(true, false),
    )
    .unwrap();
    assert_eq!(
        list_path_strings(&params["Paths"].value),
        ["/abs/a.exr", "/a/up/b.exr"]
    );
}

#[test]
fn list_path_default_uri_elements() {
    let def = r#"{"name": "Paths", "type": "LIST[PATH]", "default": ["a.exr", "s3://bucket/key"]}"#;
    let params =
        preprocess_expr_params(def, &Default::default(), &posix_path_options(false, true)).unwrap();
    assert_eq!(
        list_path_strings(&params["Paths"].value),
        ["/a/job1/a.exr", "s3://bucket/key"]
    );
    let err = preprocess_expr_params(def, &Default::default(), &posix_path_options(false, false))
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Paths': URI path values are not permitted in defaults. Got 's3://bucket/key' at item[1]"
    );
}

#[test]
fn list_path_submitted_elements_joined_with_cwd() {
    // Relative elements are joined with the cwd and normalized; absolute ones are kept.
    // Submitted values may walk up: only defaults are confined to the template dir.
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Paths".into(),
        openjd_expr::ExprValue::String(r#"["rel/a.exr", "./b.exr", "/abs/c.exr", "../up"]"#.into()),
    );
    let params = preprocess_expr_params(
        r#"{"name": "Paths", "type": "LIST[PATH]"}"#,
        &input,
        &posix_path_options(false, false),
    )
    .unwrap();
    assert_eq!(
        list_path_strings(&params["Paths"].value),
        [
            "/tmp/cwd/rel/a.exr",
            "/tmp/cwd/b.exr",
            "/abs/c.exr",
            "/tmp/up"
        ]
    );
}

#[test]
fn list_path_submitted_uri_element_rejected_when_not_allowed() {
    let mut input = JobParameterInputValues::new();
    input.insert(
        "Paths".into(),
        openjd_expr::ExprValue::String(r#"["a.exr", "s3://bucket/key"]"#.into()),
    );
    let err = preprocess_expr_params(
        r#"{"name": "Paths", "type": "LIST[PATH]"}"#,
        &input,
        &posix_path_options(false, false),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Paths': URI path values are not permitted. Got 's3://bucket/key' at item[1]"
    );
}

#[test]
fn path_submitted_relative_value_normalized() {
    let mut input = JobParameterInputValues::new();
    input.insert("Dot".into(), openjd_expr::ExprValue::String(".".into()));
    input.insert(
        "DotRelative".into(),
        openjd_expr::ExprValue::String("./b.exr".into()),
    );
    input.insert(
        "Interior".into(),
        openjd_expr::ExprValue::String("sub/../other".into()),
    );
    let jt = decode_job_template(
        minimal_job_template(
            r#"{"name": "Dot", "type": "PATH"},
               {"name": "DotRelative", "type": "PATH"},
               {"name": "Interior", "type": "PATH"}"#,
        ),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let params =
        preprocess_job_parameters(&jt, &input, &[], &posix_path_options(false, false)).unwrap();
    assert_eq!(params["Dot"].value.to_display_string(), "/tmp/cwd");
    assert_eq!(
        params["DotRelative"].value.to_display_string(),
        "/tmp/cwd/b.exr"
    );
    assert_eq!(
        params["Interior"].value.to_display_string(),
        "/tmp/cwd/other"
    );
}

/// Submitted relative values for a working directory of `.`, and the lexically
/// normalized result each must have (as `posixpath.normpath` / `ntpath.normpath` give
/// it): a `..` with no component left to cancel is kept, and an empty result is `.`.
fn dot_cwd_cases(fmt: PathFormat) -> Vec<(&'static str, &'static str)> {
    match fmt {
        PathFormat::Windows => vec![
            (".", "."),
            (r"sub\..", "."),
            (r"..\x", r"..\x"),
            (r"a\..\..\x", r"..\x"),
            ("a/../../x", r"..\x"),
            (r"..\..", r"..\.."),
        ],
        _ => vec![
            (".", "."),
            ("sub/..", "."),
            ("../x", "../x"),
            ("a/../../x", "../x"),
            ("./../x", "../x"),
            ("../..", "../.."),
            ("../a/../b", "../b"),
        ],
    }
}

fn dot_cwd_options(fmt: PathFormat, walk_up: bool) -> openjd_model::PathParameterOptions<'static> {
    openjd_model::PathParameterOptions {
        job_template_dir: if fmt == PathFormat::Windows {
            r"C:\a\job1"
        } else {
            "/a/job1"
        },
        current_working_dir: ".",
        path_format: fmt,
        allow_template_dir_walk_up: walk_up,
        allow_uri_path_values: false,
    }
}

#[test]
fn path_submitted_value_with_dot_cwd_keeps_unmatched_dotdot() {
    let jt = decode_job_template(
        minimal_job_template(r#"{"name": "P", "type": "PATH"}"#),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    for fmt in [PathFormat::Posix, PathFormat::Windows] {
        for walk_up in [true, false] {
            for (value, expected) in dot_cwd_cases(fmt) {
                let mut input = JobParameterInputValues::new();
                input.insert("P".into(), openjd_expr::ExprValue::String(value.into()));
                let params =
                    preprocess_job_parameters(&jt, &input, &[], &dot_cwd_options(fmt, walk_up))
                        .unwrap_or_else(|e| panic!("{fmt:?} {value:?}: {e}"));
                assert_eq!(
                    params["P"].value.to_display_string(),
                    expected,
                    "{fmt:?} walk_up={walk_up} value={value:?}"
                );
            }
        }
    }
}

#[test]
fn list_path_submitted_elements_with_dot_cwd_keep_unmatched_dotdot() {
    for fmt in [PathFormat::Posix, PathFormat::Windows] {
        let cases = dot_cwd_cases(fmt);
        let values: Vec<&str> = cases.iter().map(|(v, _)| *v).collect();
        let expected: Vec<&str> = cases.iter().map(|(_, e)| *e).collect();
        let mut input = JobParameterInputValues::new();
        input.insert(
            "Paths".into(),
            openjd_expr::ExprValue::String(serde_json::to_string(&values).unwrap()),
        );
        let params = preprocess_expr_params(
            r#"{"name": "Paths", "type": "LIST[PATH]"}"#,
            &input,
            &dot_cwd_options(fmt, true),
        )
        .unwrap_or_else(|e| panic!("{fmt:?}: {e}"));
        assert_eq!(
            list_path_strings(&params["Paths"].value),
            expected,
            "{fmt:?}"
        );
    }
}

#[test]
fn path_submitted_value_with_relative_cwd_cancels_cwd_components_first() {
    // A `..` cancels the working directory's own components; only a `..` left over
    // after those is kept.
    let options = openjd_model::PathParameterOptions {
        job_template_dir: "/a/job1",
        current_working_dir: "rel/dir",
        path_format: PathFormat::Posix,
        allow_template_dir_walk_up: true,
        allow_uri_path_values: false,
    };
    for (value, expected) in [
        ("..", "rel"),
        ("../..", "."),
        ("../../../x", "../x"),
        ("x/../../../..", ".."),
    ] {
        let mut input = JobParameterInputValues::new();
        input.insert("P".into(), openjd_expr::ExprValue::String(value.into()));
        let params = preprocess_expr_params(r#"{"name": "P", "type": "PATH"}"#, &input, &options)
            .unwrap_or_else(|e| panic!("{value:?}: {e}"));
        assert_eq!(params["P"].value.to_display_string(), expected, "{value:?}");
    }
}

#[test]
fn list_path_item_allowed_values_checked_after_join() {
    // The template is valid (the literal default is in allowedValues), but the joined
    // default is not, so job parameter preprocessing fails.
    let err = preprocess_expr_params(
        r#"{"name": "Scenes", "type": "LIST[PATH]", "default": ["assets/a.blend"],
            "item": {"allowedValues": ["assets/a.blend", "assets/b.blend"]}}"#,
        &Default::default(),
        &posix_path_options(false, false),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Scenes': item[0] value '/a/job1/assets/a.blend' is not in allowed values"
    );
}

#[test]
fn path_default_max_length_checked_after_join() {
    let err = preprocess_expr_params(
        r#"{"name": "Short", "type": "PATH", "default": "a", "maxLength": 3}"#,
        &Default::default(),
        &posix_path_options(false, false),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'Short': value length 9 exceeds maximum 3"
    );
}

#[test]
fn env_template_path_defaults_checked_after_join() {
    // create_job only re-checks job-template parameters, so preprocessing is the only
    // place an environment template's defaults are constraint-checked.
    let jt = decode_job_template(
        minimal_expr_job_template(r#"{"name": "Unused", "type": "STRING", "default": "x"}"#),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let et = decode_environment_template(
        yaml_val(
            r#"{
            "specificationVersion": "environment-2023-09",
            "extensions": ["EXPR"],
            "parameterDefinitions": [
                {"name": "EnvScalar", "type": "PATH", "default": "cfg/a", "allowedValues": ["cfg/a"]},
                {"name": "EnvPaths", "type": "LIST[PATH]", "default": ["env/a"],
                 "item": {"allowedValues": ["env/a"]}}
            ],
            "environment": {"name": "Env", "script": {"actions": {"onEnter": {"command": "echo"}}}}
        }"#,
        ),
        Some(&["EXPR"]),
        &CallerLimits::default(),
    )
    .unwrap();
    let err = preprocess_job_parameters(
        &jt,
        &Default::default(),
        &[(&et).into()],
        &posix_path_options(false, false),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'EnvScalar': value '/a/job1/cfg/a' is not in allowed values\n\
         Parameter 'EnvPaths': item[0] value '/a/job1/env/a' is not in allowed values"
    );
}

#[test]
fn path_default_walk_up_edge_cases() {
    // Mirrors the conformance walk-up cases: escapes that do not start with "../",
    // and look-alikes that must be accepted.
    let options = posix_path_options(false, false);
    for (default, expected) in [
        ("a/..", "/a/job1"),
        ("a/../b", "/a/job1/b"),
        ("./a/./../b/.", "/a/job1/b"),
        ("..name", "/a/job1/..name"),
        ("...", "/a/job1/..."),
        ("a/b/c/../../../d", "/a/job1/d"),
    ] {
        let params = preprocess_expr_params(
            &format!(r#"{{"name": "P", "type": "PATH", "default": "{default}"}}"#),
            &Default::default(),
            &options,
        )
        .unwrap_or_else(|e| panic!("{default} should be accepted: {e}"));
        assert_eq!(params["P"].value.to_display_string(), expected, "{default}");
    }
    for default in [
        "..",
        "a/../../b",
        "./../b",
        "a/../..",
        "a/b/c/../../../../d",
    ] {
        let err = preprocess_expr_params(
            &format!(r#"{{"name": "P", "type": "PATH", "default": "{default}"}}"#),
            &Default::default(),
            &options,
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Validation error: The default value of PATH parameter P references a path outside of the template directory. Walking up from the template directory is not permitted.",
            "{default}"
        );
    }
}

#[test]
fn path_default_walk_up_mixed_separators_windows() {
    let jt = decode_job_template(
        minimal_job_template(
            r#"{"name": "A", "type": "PATH", "default": "a\\..\\..\\b"},
               {"name": "B", "type": "PATH", "default": "a/..\\../b"},
               {"name": "C", "type": "PATH", "default": "a\\../b"}"#,
        ),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let options = openjd_model::PathParameterOptions {
        job_template_dir: r"C:\templates\job1",
        current_working_dir: r"C:\cwd",
        path_format: PathFormat::Windows,
        allow_template_dir_walk_up: false,
        allow_uri_path_values: false,
    };
    let err = preprocess_job_parameters(&jt, &Default::default(), &[], &options).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: The default value of PATH parameter A references a path outside of the template directory. Walking up from the template directory is not permitted.\n\
         The default value of PATH parameter B references a path outside of the template directory. Walking up from the template directory is not permitted."
    );
}

#[test]
fn list_path_default_interior_walk_up_rejected_after_valid_elements() {
    let err = preprocess_expr_params(
        r#"{"name": "Paths", "type": "LIST[PATH]", "default": ["a/..", "..name", "a/../../b"]}"#,
        &Default::default(),
        &posix_path_options(false, false),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: The default value of LIST[PATH] parameter Paths at item[2] references a path outside of the template directory. Walking up from the template directory is not permitted."
    );
}

// ══════════════════════════════════════════════════════════════
// White space around numeric strings (Template Schemas §7.5)
// ══════════════════════════════════════════════════════════════
//
// `<intstring>`, `<posintstring>`, `<floatstring>` and the amount float
// strings may have white space around the number, which is ignored: in a
// template, in what a format string resolves to, and in a string value given
// for an INT or FLOAT job parameter. With EXPR, string-to-number coercion
// ignores it too (Expression Language §1.2.3). White space is the Unicode
// `White_Space` property.

/// Numbers padded with each kind of white space these tests use: ASCII space,
/// tab and newline, and the non-ASCII U+00A0 and U+3000.
const PADDED_SEVENS: &[&str] = &[" 7 ", "\t7\n", "\u{a0}7\u{3000}"];

/// `s` as a JSON string literal, for building a template.
fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

fn preprocess_numeric(
    template_json: &str,
    values: &[(&str, &str)],
) -> Result<openjd_model::JobParameterValues, openjd_model::ModelError> {
    let values: Vec<(&str, openjd_expr::ExprValue)> = values
        .iter()
        .map(|(k, v)| (*k, openjd_expr::ExprValue::String(v.to_string())))
        .collect();
    preprocess_values(template_json, &values)
}

/// [`preprocess_numeric`] with typed input values, as an API caller (such as
/// the Python bindings) passes them.
fn preprocess_values(
    template_json: &str,
    values: &[(&str, openjd_expr::ExprValue)],
) -> Result<openjd_model::JobParameterValues, openjd_model::ModelError> {
    let td = TestDirs::new();
    let v: serde_json::Value = serde_saphyr::from_str(template_json).unwrap();
    let jt = decode_job_template(v, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let input: std::collections::HashMap<String, openjd_expr::ExprValue> = values
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect();
    preprocess_job_parameters(
        &jt,
        &input,
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: td.cwd(),
            current_working_dir: td.cwd(),
            allow_template_dir_walk_up: true,
            path_format: PathFormat::host(),
            allow_uri_path_values: true,
        },
    )
}

fn numeric_params_template(extensions: &str) -> String {
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        {extensions}
        "name": "Test",
        "parameterDefinitions": [
            {{"name": "I", "type": "INT", "minValue": 1, "maxValue": 9}},
            {{"name": "F", "type": "FLOAT", "minValue": 0.5, "maxValue": 9.5}}
        ],
        "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
    }}"#
    )
}

#[test]
fn submitted_numeric_parameter_values_ignore_white_space() {
    for extensions in ["", r#""extensions": ["EXPR"],"#] {
        let template = numeric_params_template(extensions);
        for &seven in PADDED_SEVENS {
            let float = seven.replace('7', "2.50");
            let values = preprocess_numeric(&template, &[("I", seven), ("F", &float)])
                .unwrap_or_else(|e| panic!("{extensions} {seven:?}: {e}"));
            assert!(
                matches!(values["I"].value, openjd_expr::ExprValue::Int(7)),
                "{extensions} {seven:?}: {:?}",
                values["I"].value
            );
            // A FLOAT keeps the text it was given, without the white space.
            assert_eq!(values["F"].value.to_display_string(), "2.50", "{seven:?}");
            // The values reach a job.
            let v: serde_json::Value = serde_saphyr::from_str(&template).unwrap();
            let jt = decode_job_template(v, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
            create_job(&jt, &[], &values, &jt.default_validation_context()).unwrap();
        }
    }
}

#[test]
fn submitted_numeric_parameter_values_check_constraints_after_trimming() {
    let template = numeric_params_template("");
    let err = preprocess_numeric(&template, &[("I", " 10 "), ("F", " 2.5 ")]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'I': value 10 exceeds maximum 9"
    );
    let err = preprocess_numeric(&template, &[("I", " 7 "), ("F", "\t0.25\n")]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'F': value 0.25 is less than minimum 0.5"
    );
}

#[test]
fn submitted_numeric_parameter_values_reject_other_text() {
    // Only white space around the number is ignored. White space inside it, a
    // value of only white space, and U+200B, U+001C and U+001F (not
    // `White_Space`, though Python's `str.isspace` counts the last two) are
    // errors, and the message quotes the value as given.
    let template = numeric_params_template("");
    for value in ["1 0", " ", "\u{200b}7", "\u{1c}7", "7\u{1f}", " 7x\t"] {
        let err = preprocess_numeric(&template, &[("I", value), ("F", "2.5")]).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "Validation error: Parameter 'I': Value '{value}' is not a valid integer or integer string."
            )
        );
        let err = preprocess_numeric(&template, &[("I", "7"), ("F", value)]).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("Validation error: Parameter 'F': Value '{value}' is not a valid float.")
        );
    }
}

#[test]
fn template_int_and_float_parameter_strings_ignore_white_space() {
    // A default, minValue, maxValue or allowedValues entry written as a
    // string, in the template.
    for &seven in PADDED_SEVENS {
        let float = json_str(&seven.replace('7', "2.5"));
        let seven = json_str(seven);
        let template = format!(
            r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "Test",
            "parameterDefinitions": [
                {{"name": "I", "type": "INT", "default": {seven}, "minValue": {seven}, "allowedValues": [{seven}, "8"]}},
                {{"name": "F", "type": "FLOAT", "default": {float}, "maxValue": {float}, "allowedValues": [{float}]}}
            ],
            "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
        }}"#
        );
        let values =
            preprocess_numeric(&template, &[]).unwrap_or_else(|e| panic!("{seven:?}: {e}"));
        assert!(matches!(values["I"].value, openjd_expr::ExprValue::Int(7)));
        assert_eq!(values["F"].value.to_display_string(), "2.5");
    }
}

#[test]
fn whole_field_numeric_range_list_element_ignores_white_space() {
    // With EXPR a whole-field element coerces to the element type (Expression
    // Language §1.3.12), ignoring white space around the number, so it gives
    // the value the element resolves to without EXPR.
    for &seven in PADDED_SEVENS {
        let with_padded = |template: String| {
            template.replacen(
                r#"{"name": "Text", "type": "STRING", "default": "abc"},"#,
                &format!(
                    r#"{{"name": "Text", "type": "STRING", "default": "abc"}},
                    {{"name": "Padded", "type": "STRING", "default": {}}},
                    {{"name": "PaddedFloat", "type": "STRING", "default": {}}},"#,
                    json_str(seven),
                    json_str(&seven.replace('7', "2.50"))
                ),
                1,
            )
        };
        for param_type in ["INT", "CHUNK[INT]"] {
            for template in [
                expr_range_list_template(param_type, r#"[1, "{{ Param.Padded }}"]"#),
                int_range_list_template(param_type, r#"[1, "{{Param.Padded}}"]"#),
            ] {
                let job = parse_and_create(&with_padded(template), &[]);
                assert_eq!(frame_int_list(&job), vec![1, 7], "{param_type} {seven:?}");
            }
        }
        for template in [
            expr_range_list_template(
                "FLOAT",
                r#"[0.5, "{{ Param.Padded }}", "{{ Param.PaddedFloat }}"]"#,
            ),
            int_range_list_template(
                "FLOAT",
                r#"[0.5, "{{Param.Padded}}", "{{Param.PaddedFloat}}"]"#,
            ),
        ] {
            let job = parse_and_create(&with_padded(template), &[]);
            assert_eq!(
                frame_float_renderings(&job),
                ["0.5", "7", "2.50"],
                "{seven:?}"
            );
        }
    }
}

#[test]
fn whole_field_range_list_element_rejects_non_white_space() {
    // U+200B is not `White_Space`, so the element does not coerce.
    let template = expr_range_list_template("INT", r#"[1, "{{ Param.Text }}"]"#);
    let err = parse_and_create_err(&template, &[("Text", "\u{200b}7")]);
    assert_eq!(
        err,
        "Expression error: Task parameter 'Frame' range[1]: Cannot coerce string to int | list[int] | nulltype\n  Param.Text\n  ~~~~~~^~~~"
    );
}

fn chunks_template(extensions: &str, default_task_count: &str, target_runtime: &str) -> String {
    format!(
        r#"{{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": [{extensions}],
        "name": "Test",
        "parameterDefinitions": [
            {{"name": "Count", "type": "STRING"}},
            {{"name": "Runtime", "type": "STRING"}}
        ],
        "steps": [{{
            "name": "S",
            "parameterSpace": {{"taskParameterDefinitions": [{{
                "name": "F", "type": "CHUNK[INT]", "range": "1-4",
                "chunks": {{"defaultTaskCount": "{default_task_count}", "targetRuntimeSeconds": "{target_runtime}", "rangeConstraint": "CONTIGUOUS"}}
            }}]}},
            "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
        }}]
    }}"#
    )
}

fn resolved_chunks_of(job: &job::Job) -> job::ResolvedChunks {
    let ps = job.steps[0].parameter_space.as_ref().unwrap();
    match &ps.task_parameter_definitions["F"] {
        job::TaskParameter::ChunkInt { chunks, .. } => chunks.clone(),
        other => panic!("expected CHUNK[INT], got {other:?}"),
    }
}

#[test]
fn chunks_format_strings_ignore_white_space() {
    // Whole-field (`int` and `int?` targets) and multi-segment forms, with
    // and without EXPR.
    for extensions in [r#""TASK_CHUNKING""#, r#""EXPR", "TASK_CHUNKING""#] {
        for (count, runtime) in [
            ("{{Param.Count}}", "{{Param.Runtime}}"),
            ("{{Param.Count}} ", " {{Param.Runtime}}"),
        ] {
            for &seven in PADDED_SEVENS {
                let template = chunks_template(extensions, count, runtime);
                let sixty = seven.replace('7', "60");
                let job = parse_and_create(
                    &template,
                    &[("Count", &seven.replace('7', "2")), ("Runtime", &sixty)],
                );
                let chunks = resolved_chunks_of(&job);
                assert_eq!(
                    chunks.default_task_count, 2,
                    "{extensions} {count} {seven:?}"
                );
                assert_eq!(
                    chunks.target_runtime_seconds,
                    Some(60),
                    "{extensions} {count} {seven:?}"
                );
            }
        }
    }
}

#[test]
fn amount_format_strings_ignore_white_space() {
    // Whole-field (the `float?` coercion) and multi-segment (the string
    // parse) forms, with the white space on one side or both.
    for extensions in [r#""FEATURE_BUNDLE_1""#, r#""EXPR", "FEATURE_BUNDLE_1""#] {
        let mut cases: Vec<(&str, &str, String, String)> = PADDED_SEVENS
            .iter()
            .map(|&seven| {
                (
                    "{{Param.Min}}",
                    "{{Param.Max}}",
                    seven.to_string(),
                    seven.replace('7', "7.5"),
                )
            })
            .collect();
        cases.push(("{{Param.Min}}", "{{Param.Max}}", "7 ".into(), " 7.5".into()));
        cases.push((
            " {{Param.Min}}",
            "{{Param.Max}}\t",
            "7".into(),
            "7.5".into(),
        ));
        cases.push((
            "{{Param.Min}} ",
            "\u{a0}{{Param.Max}}",
            "7".into(),
            "7.5".into(),
        ));
        for (min_field, max_field, min, max) in &cases {
            let template = format!(
                r#"{{
                "specificationVersion": "jobtemplate-2023-09",
                "extensions": [{extensions}],
                "name": "Test",
                "parameterDefinitions": [{{"name": "Min", "type": "STRING"}}, {{"name": "Max", "type": "STRING"}}],
                "steps": [{{
                    "name": "S",
                    "hostRequirements": {{"amounts": [{{"name": "amount.worker.vcpu", "min": {}, "max": {}}}]}},
                    "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}
                }}]
            }}"#,
                json_str(min_field),
                json_str(max_field)
            );
            let job = parse_and_create(&template, &[("Min", min), ("Max", max)]);
            let amounts = job.steps[0]
                .host_requirements
                .as_ref()
                .unwrap()
                .amounts
                .as_ref()
                .unwrap();
            let case = format!("{extensions} {min_field:?}={min:?} {max_field:?}={max:?}");
            assert_eq!(amounts[0].min, Some(7.0), "{case}");
            assert_eq!(amounts[0].max, Some(7.5), "{case}");
        }
    }
}

#[test]
fn action_timeout_format_string_ignores_white_space() {
    // Job creation checks a template-scope timeout with the parameters bound.
    for extensions in [r#""FEATURE_BUNDLE_1""#, r#""EXPR", "FEATURE_BUNDLE_1""#] {
        for &seven in PADDED_SEVENS {
            let template = format!(
                r#"{{
                "specificationVersion": "jobtemplate-2023-09",
                "extensions": [{extensions}],
                "name": "Test",
                "parameterDefinitions": [{{"name": "T", "type": "STRING"}}],
                "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{
                    "command": "echo", "timeout": "{{{{Param.T}}}}",
                    "cancelation": {{"mode": "NOTIFY_THEN_TERMINATE", "notifyPeriodInSeconds": "{{{{Param.T}}}}"}}
                }}}}}}}}]
            }}"#
            );
            parse_and_create(&template, &[("T", seven)]);
        }
    }
}

#[test]
fn list_parameter_string_elements_ignore_white_space() {
    // A string element of a LIST[INT], LIST[FLOAT] or LIST[LIST[INT]] value
    // is coerced like a scalar INT or FLOAT value, so white space around its
    // number is ignored too, and an error quotes the element as given.
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [
            {"name": "LI", "type": "LIST[INT]"},
            {"name": "LF", "type": "LIST[FLOAT]"},
            {"name": "LL", "type": "LIST[LIST[INT]]"}
        ],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
    }"#;
    let values = preprocess_numeric(
        template,
        &[
            ("LI", r#"[1, " 2 ", "\t3\n"]"#),
            ("LF", r#"[1.5, " 2.50 "]"#),
            ("LL", r#"[[1, " 2"], ["\u00a03"]]"#),
        ],
    )
    .unwrap();
    assert_eq!(values["LI"].value.to_display_string(), "[1, 2, 3]");
    assert_eq!(values["LF"].value.to_display_string(), "[1.5, 2.50]");
    assert_eq!(values["LL"].value.to_display_string(), "[[1, 2], [3]]");
    let err = preprocess_numeric(
        template,
        &[("LI", r#"[" 2 0 "]"#), ("LF", "[1.5]"), ("LL", "[[1]]")],
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'LI': item[0]: Value ' 2 0 ' is not a valid integer or integer string."
    );
}

/// The list parameters of [`list_parameter_string_elements_ignore_white_space`], with
/// defaults so that a test can supply one of them.
const NUMERIC_LISTS_TEMPLATE: &str = r#"{
    "specificationVersion": "jobtemplate-2023-09",
    "extensions": ["EXPR"],
    "name": "Test",
    "parameterDefinitions": [
        {"name": "LI", "type": "LIST[INT]", "default": [0]},
        {"name": "LF", "type": "LIST[FLOAT]", "default": [0.5]},
        {"name": "LL", "type": "LIST[LIST[INT]]", "default": [[0]]}
    ],
    "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
}"#;

fn native_strings(items: &[&str]) -> openjd_expr::ExprValue {
    openjd_expr::ExprValue::make_list(
        items
            .iter()
            .map(|s| openjd_expr::ExprValue::String(s.to_string()))
            .collect(),
        openjd_expr::ExprType::STRING,
    )
    .unwrap()
}

fn native_float(text: &str) -> openjd_expr::ExprValue {
    openjd_expr::ExprValue::Float(
        openjd_expr::value::Float64::with_str(text.parse().unwrap(), text.to_string()).unwrap(),
    )
}

#[test]
fn native_list_parameter_values_coerce_like_json_text() {
    // A list value can arrive as JSON text (the CLI's `-p`) or as a native
    // list (an API caller such as the Python bindings). Both go through the
    // same element coercion, so they give identical results: string
    // elements are numbers with the white space around them ignored, and a
    // FLOAT string keeps its spelling.
    use openjd_expr::ExprValue;
    let ints = ExprValue::make_list(
        vec![ExprValue::Int(1), ExprValue::Int(2)],
        openjd_expr::ExprType::INT,
    )
    .unwrap();
    // A flat native list cannot mix numbers and strings (`make_list` refuses
    // it), but a LIST[LIST[INT]] can hold a list of each.
    let mixed_nested = ExprValue::ListList(
        vec![ints, native_strings(&[" 3", "4\t"])],
        openjd_expr::ExprType::list(openjd_expr::ExprType::INT).unwrap(),
        0,
    );
    let mixed_floats = ExprValue::make_list(
        vec![ExprValue::Int(1), native_float("1.50")],
        openjd_expr::ExprType::FLOAT,
    )
    .unwrap();
    for (native, json, expected) in [
        (
            ("LI", native_strings(&[" 1", "2 ", "\t3\n"])),
            ("LI", r#"[" 1", "2 ", "\t3\n"]"#),
            "[1, 2, 3]",
        ),
        (
            ("LF", native_strings(&[" 2.50 ", "\u{a0}1e3"])),
            ("LF", r#"[" 2.50 ", "\u00a01e3"]"#),
            "[2.50, 1e3]",
        ),
        (
            ("LF", mixed_floats),
            ("LF", r#"[1, "1.50"]"#),
            "[1.0, 1.50]",
        ),
        (
            (
                "LL",
                ExprValue::ListList(
                    vec![native_strings(&[" 1", "2"]), native_strings(&["3 "])],
                    openjd_expr::ExprType::list(openjd_expr::ExprType::STRING).unwrap(),
                    0,
                ),
            ),
            ("LL", r#"[[" 1", "2"], ["3 "]]"#),
            "[[1, 2], [3]]",
        ),
        (
            ("LL", mixed_nested),
            ("LL", r#"[[1, 2], [" 3", "4\t"]]"#),
            "[[1, 2], [3, 4]]",
        ),
    ] {
        let name = native.0;
        let from_native = preprocess_values(NUMERIC_LISTS_TEMPLATE, &[native])
            .unwrap_or_else(|e| panic!("{name} native: {e}"));
        let from_json = preprocess_numeric(NUMERIC_LISTS_TEMPLATE, &[json])
            .unwrap_or_else(|e| panic!("{name} JSON {}: {e}", json.1));
        // Compare the display too: value equality ignores a float's spelling.
        assert_eq!(from_native[name].value.to_display_string(), expected);
        assert_eq!(
            from_json[name].value.to_display_string(),
            expected,
            "{name}"
        );
        assert_eq!(from_native[name].value, from_json[name].value, "{name}");
    }
}

#[test]
fn a_native_path_element_is_not_read_as_a_number() {
    // A documented difference from JSON text: a path element is refused under an
    // INT or FLOAT element type, where the same text as a JSON string is a number.
    use openjd_expr::{ExprType, ExprValue};
    let paths = || {
        ExprValue::make_list(
            vec![ExprValue::new_path("1", PathFormat::Posix)],
            ExprType::PATH,
        )
        .unwrap()
    };
    for (native, expected) in [
        (
            ("LI", paths()),
            "Validation error: Parameter 'LI': item[0]: Cannot coerce path to INT",
        ),
        (
            ("LF", paths()),
            "Validation error: Parameter 'LF': item[0]: Cannot coerce path to FLOAT",
        ),
        (
            (
                "LL",
                ExprValue::ListList(vec![paths()], ExprType::list(ExprType::PATH).unwrap(), 0),
            ),
            "Validation error: Parameter 'LL': item[0][0]: Cannot coerce path to INT",
        ),
    ] {
        let err = preprocess_values(NUMERIC_LISTS_TEMPLATE, &[native]).unwrap_err();
        assert_eq!(err.to_string(), expected);
    }
    // A range expression in a hand-built list of lists names its type.
    let range = ExprValue::RangeExpr("1-3".parse().unwrap());
    let err = preprocess_values(
        NUMERIC_LISTS_TEMPLATE,
        &[(
            "LL",
            ExprValue::ListList(vec![range], ExprType::RANGE_EXPR, 0),
        )],
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Validation error: Parameter 'LL': item[0]: Value is not a list for parameter type LIST[INT]. Got range_expr."
    );
}

#[test]
fn an_empty_native_list_of_lists_becomes_a_list_of_int_lists() {
    // An empty list of lists has no inner list to check, so its element type is
    // what decides it. Whatever that type, a LIST[LIST[INT]] value comes out as
    // `list[list[int]]`, as the JSON text `[]` does, and joins with other int lists.
    use openjd_expr::{ExprType, ExprValue};
    for element_type in [
        ExprType::list(ExprType::STRING).unwrap(),
        ExprType::list(ExprType::BOOL).unwrap(),
        ExprType::list(ExprType::INT).unwrap(),
        ExprType::NULLTYPE,
    ] {
        let native = ExprValue::ListList(vec![], element_type.clone(), 0);
        let values = preprocess_values(NUMERIC_LISTS_TEMPLATE, &[("LL", native)])
            .unwrap_or_else(|e| panic!("{element_type}: {e}"));
        let json = preprocess_numeric(NUMERIC_LISTS_TEMPLATE, &[("LL", "[]")]).unwrap();
        assert_eq!(
            values["LL"].value.expr_type(),
            ExprType::list(ExprType::list(ExprType::INT).unwrap()).unwrap(),
            "{element_type}"
        );
        assert_eq!(values["LL"].value.expr_type(), json["LL"].value.expr_type());
    }
}

#[test]
fn native_list_parameter_values_reject_a_bad_element_like_json_text() {
    // An element that is not a number, a numeric string, or (for FLOAT) an
    // int is refused with the scalar type's message, naming its position.
    use openjd_expr::ExprValue;
    // (native value, the same value as JSON text, the expected error)
    type Case<'a> = ((&'a str, ExprValue), (&'a str, &'a str), &'a str);
    let cases: Vec<Case> = vec![
        (
            ("LI", native_strings(&["1", "1 000"])),
            ("LI", r#"["1", "1 000"]"#),
            "Validation error: Parameter 'LI': item[1]: Value '1 000' is not a valid integer or integer string.",
        ),
        (
            ("LF", native_strings(&["abc"])),
            ("LF", r#"["abc"]"#),
            "Validation error: Parameter 'LF': item[0]: Value 'abc' is not a valid float.",
        ),
        (
            ("LI", ExprValue::make_list(vec![ExprValue::Bool(true)], openjd_expr::ExprType::BOOL).unwrap()),
            ("LI", "[true]"),
            "Validation error: Parameter 'LI': item[0]: Value 'true' is not a valid integer or integer string.",
        ),
        (
            ("LL", ExprValue::ListList(vec![native_strings(&["1"]), native_strings(&["2", "x"])], openjd_expr::ExprType::list(openjd_expr::ExprType::STRING).unwrap(), 0)),
            ("LL", r#"[["1"], ["2", "x"]]"#),
            "Validation error: Parameter 'LL': item[1][1]: Value 'x' is not a valid integer or integer string.",
        ),
        (
            ("LL", native_strings(&["1"])),
            ("LL", r#"["1"]"#),
            "Validation error: Parameter 'LL': item[0]: Value is not a list for parameter type LIST[INT]. Got a string.",
        ),
        (
            ("LL", ExprValue::make_list(vec![ExprValue::Int(1)], openjd_expr::ExprType::INT).unwrap()),
            ("LL", "[1]"),
            "Validation error: Parameter 'LL': item[0]: Value is not a list for parameter type LIST[INT]. Got a number.",
        ),
        (
            ("LL", ExprValue::make_list(vec![native_float("1.5")], openjd_expr::ExprType::FLOAT).unwrap()),
            ("LL", "[1.5]"),
            "Validation error: Parameter 'LL': item[0]: Value is not a list for parameter type LIST[INT]. Got a number.",
        ),
        (
            (
                "LL",
                ExprValue::make_list(
                    vec![ExprValue::new_path("1", PathFormat::Posix)],
                    openjd_expr::ExprType::PATH,
                )
                .unwrap(),
            ),
            ("LL", r#"["1"]"#),
            "Validation error: Parameter 'LL': item[0]: Value is not a list for parameter type LIST[INT]. Got a string.",
        ),
        (
            ("LL", ExprValue::ListList(vec![ExprValue::Null], openjd_expr::ExprType::list(openjd_expr::ExprType::INT).unwrap(), 0)),
            ("LL", "[null]"),
            "Validation error: Parameter 'LL': item[0]: Value is not a list for parameter type LIST[INT]. Got null.",
        ),
        (
            ("LL", ExprValue::make_list(vec![ExprValue::Bool(false)], openjd_expr::ExprType::BOOL).unwrap()),
            ("LL", "[false]"),
            "Validation error: Parameter 'LL': item[0]: Value is not a list for parameter type LIST[INT]. Got a boolean.",
        ),
    ];
    for (native, json, expected) in cases {
        let from_native = preprocess_values(NUMERIC_LISTS_TEMPLATE, &[native]).unwrap_err();
        let from_json = preprocess_numeric(NUMERIC_LISTS_TEMPLATE, &[json]).unwrap_err();
        assert_eq!(from_native.to_string(), expected, "native {}", json.1);
        assert_eq!(from_json.to_string(), expected, "JSON {}", json.1);
    }
}

#[test]
fn list_parameter_defaults_and_item_constraints_take_numeric_strings() {
    // Template Schemas §2.13, §2.14 and §2.16: a list parameter's `default`
    // and item `allowedValues`, `minValue` and `maxValue` may give a number as
    // a numeric string, as a scalar INT or FLOAT default may. White space
    // around it is ignored (§7.5), and a LIST[FLOAT] default string item keeps
    // its spelling while a number item renders as the number.
    let template = r#"{
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["EXPR"],
        "name": "Test",
        "parameterDefinitions": [
            {"name": "LI", "type": "LIST[INT]", "default": [" 1", "2 ", 3],
             "item": {"minValue": "\t1", "maxValue": " 5 ", "allowedValues": [1, " 2", "3", 4]}},
            {"name": "LF", "type": "LIST[FLOAT]", "default": [1.50, "2.50", " 3.250\t"],
             "item": {"minValue": " 0.5", "maxValue": "9.5 ", "allowedValues": [1.5, " 2.5", "3.25", "4"]}},
            {"name": "LL", "type": "LIST[LIST[INT]]", "default": [[" 1", 2], ["3 "]],
             "item": {"item": {"minValue": " 0", "maxValue": "3 "}}},
            {"name": "F", "type": "FLOAT", "default": " 2.50 "}
        ],
        "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]
    }"#;
    let values = preprocess_numeric(template, &[]).unwrap();
    assert_eq!(values["LI"].value.to_display_string(), "[1, 2, 3]");
    assert_eq!(values["LF"].value.to_display_string(), "[1.5, 2.50, 3.250]");
    assert_eq!(values["LL"].value.to_display_string(), "[[1, 2], [3]]");
    // The same as a scalar FLOAT default.
    assert_eq!(values["F"].value.to_display_string(), "2.50");
    // A string item constraint still rejects a value outside it.
    for (name, value, expected) in [
        (
            "LI",
            "[6]",
            "Validation error: Parameter 'LI': item[0] value 6 exceeds maximum 5",
        ),
        (
            "LF",
            "[9.75]",
            "Validation error: Parameter 'LF': item[0] value 9.75 exceeds maximum 9.5",
        ),
        (
            "LL",
            "[[4]]",
            "Validation error: Parameter 'LL': item[0][0] value 4 exceeds maximum 3",
        ),
    ] {
        let err = preprocess_numeric(template, &[(name, value)]).unwrap_err();
        assert_eq!(err.to_string(), expected, "{name}={value}");
    }
}

#[test]
fn list_parameter_default_rejects_a_string_that_is_not_a_number() {
    for (param, expected) in [
        (
            r#"{"name": "LI", "type": "LIST[INT]", "default": ["1 000"]}"#,
            "Validation error: 'jobtemplate-2023-09' failed checks: parameterDefinitions[0]: Cannot parse '1 000' as integer",
        ),
        (
            r#"{"name": "LF", "type": "LIST[FLOAT]", "default": ["1.5x"]}"#,
            "Validation error: 'jobtemplate-2023-09' failed checks: parameterDefinitions[0]: Cannot parse '1.5x' as float",
        ),
        (
            r#"{"name": "LF", "type": "LIST[FLOAT]", "item": {"maxValue": "1 0"}}"#,
            "Validation error: 'jobtemplate-2023-09' failed checks: parameterDefinitions[0]: Cannot parse '1 0' as float",
        ),
        (
            r#"{"name": "LL", "type": "LIST[LIST[INT]]", "default": [["\u200b1"]]}"#,
            "Validation error: 'jobtemplate-2023-09' failed checks: parameterDefinitions[0]: Cannot parse '\u{200b}1' as integer",
        ),
    ] {
        let v: serde_json::Value = serde_saphyr::from_str(&format!(
            r#"{{"specificationVersion": "jobtemplate-2023-09", "extensions": ["EXPR"], "name": "T",
                "parameterDefinitions": [{param}],
                "steps": [{{"name": "S", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]}}"#
        ))
        .unwrap();
        let err = decode_job_template(v, Some(&["EXPR"]), &CallerLimits::default())
            .expect_err(param)
            .to_string();
        assert_eq!(err, expected, "{param}");
    }
}

#[test]
fn list_float_default_value_writes_a_string_item_as_a_json_string() {
    // The text job creation parses (and `MergedParameterDefinition::default` holds):
    // a numeric-string item is a JSON string with its spelling and no white space, a
    // number item a JSON number.
    let v: serde_json::Value = serde_saphyr::from_str(
        r#"{"specificationVersion": "jobtemplate-2023-09", "extensions": ["EXPR"], "name": "T",
            "parameterDefinitions": [
                {"name": "LF", "type": "LIST[FLOAT]", "default": [1.50, "2.50", " 3.250\t", 4]},
                {"name": "LI", "type": "LIST[INT]", "default": [" 1", 2]}
            ],
            "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "echo"}}}}]}"#,
    )
    .unwrap();
    let jt = decode_job_template(v, Some(&["EXPR"]), &CallerLimits::default()).unwrap();
    let params = jt.parameter_definitions.as_ref().unwrap();
    assert_eq!(
        params[0].default_value().as_deref(),
        Some(r#"[1.5,"2.50","3.250",4.0]"#)
    );
    assert_eq!(params[1].default_value().as_deref(), Some("[1,2]"));
    let merged = openjd_model::merge_job_parameter_definitions(&jt, &[]).unwrap();
    assert_eq!(merged[0].default, params[0].default_value());
}

#[test]
fn create_job_orders_parameters_by_template_definition_then_name() {
    // `Job.parameters` lists the job template's parameters in definition
    // order, then any other parameter in the values (here, those an
    // environment template contributes) in byte-wise name order. Each run builds a
    // fresh `JobParameterValues` HashMap, whose iteration order is seeded
    // per map, so an order taken from the map can differ between runs.
    let td = TestDirs::new();
    let jt = decode_job_template(
        minimal_job_template(
            r#"{"name": "Zeta", "type": "STRING", "default": "z"},
               {"name": "Alpha", "type": "INT", "default": 1},
               {"name": "Mid", "type": "STRING", "default": "m"},
               {"name": "Beta", "type": "FLOAT", "default": 2.5},
               {"name": "Omega", "type": "STRING", "default": "o"},
               {"name": "Gamma", "type": "STRING", "default": "g"}"#,
        ),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let env = decode_environment_template(
        minimal_env_template(
            r#"{"name": "EnvY", "type": "STRING", "default": "y"},
               {"name": "EnvB", "type": "STRING", "default": "b"},
               {"name": "envA", "type": "STRING", "default": "a"},
               {"name": "Mid", "type": "STRING", "default": "e"}"#,
        ),
        None,
        &CallerLimits::default(),
    )
    .unwrap();
    let expected = [
        "Zeta", "Alpha", "Mid", "Beta", "Omega", "Gamma", "EnvB", "EnvY", "envA",
    ];
    for run in 0..32 {
        let processed = preprocess_job_parameters(
            &jt,
            &JobParameterInputValues::new(),
            &[(&env).into()],
            &openjd_model::PathParameterOptions {
                job_template_dir: td.template(),
                current_working_dir: td.cwd(),
                allow_template_dir_walk_up: false,
                path_format: PathFormat::host(),
                allow_uri_path_values: true,
            },
        )
        .unwrap();
        let job = create_job(&jt, &[], &processed, &jt.default_validation_context()).unwrap();
        let names: Vec<&str> = job.parameters.keys().map(String::as_str).collect();
        assert_eq!(names, expected, "run {run}");
        for (key, param) in &job.parameters {
            assert_eq!(key, &param.name, "run {run}");
        }
    }
}
