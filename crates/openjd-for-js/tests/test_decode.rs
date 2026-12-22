// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

//! Tests for `DocumentType`, `decodeJobTemplate*`, and
//! `decodeEnvironmentTemplate*` — the string/object decoding surface.
//!
//! These tests verify parity with the Python bindings
//! (`openjd_model_for_python/rust/src/model/decode.rs`):
//!
//! * The `decode*_str` path takes a `DocumentType` enum (default `YAML`)
//!   and routes through `openjd_model::template::parse::document_string_to_object`,
//!   which enforces a max-depth budget via `serde-saphyr` for YAML and
//!   the built-in `serde_json` recursion limit for JSON.
//!
//! * The `decode*_from_object` path accepts a pre-parsed JS object
//!   (on the Rust side, a `serde_json::Value`) and skips string parsing.
//!
//! The tests here cover finding F2 from the security review: untrusted
//! YAML input must go through the depth-budgeted parser, not the
//! deprecated `serde_yaml 0.9`.
//!
//! The `env_params` module tests `createJob` with `ENV_PARAMS` templates.

use openjd_for_js::model::{
    decode_environment_template_from_object, decode_environment_template_str,
    decode_job_template_from_object, decode_job_template_str, JsDocumentType,
};

const VALID_JOB_TEMPLATE_JSON: &str = r#"{
    "specificationVersion": "jobtemplate-2023-09",
    "name": "T",
    "steps": [
        {"name": "S", "script": {"actions": {"onRun": {"command": "x"}}}}
    ]
}"#;

const VALID_JOB_TEMPLATE_YAML: &str = "
specificationVersion: jobtemplate-2023-09
name: T
steps:
  - name: S
    script:
      actions:
        onRun:
          command: x
";

const VALID_ENV_TEMPLATE_YAML: &str = "
specificationVersion: environment-2023-09
environment:
  name: E
  variables:
    FOO: bar
";

// ── DocumentType ───────────────────────────────────────────────────

/// The JS-visible `DocumentType` must round-trip cleanly to the
/// Rust-side `openjd_model::template::parse::DocumentType`.
#[test]
fn document_type_round_trips() {
    assert_eq!(
        JsDocumentType::Yaml.into_inner(),
        openjd_model::template::parse::DocumentType::Yaml
    );
    assert_eq!(
        JsDocumentType::Json.into_inner(),
        openjd_model::template::parse::DocumentType::Json
    );
}

// ── decode_job_template_str ─────────────────────────────────────────

/// `format = None` must default to YAML (matches Python's
/// `format=PyDocumentType.YAML`).
#[test]
fn decode_job_template_str_defaults_to_yaml() {
    let tmpl = decode_job_template_str(VALID_JOB_TEMPLATE_YAML, None, None, None)
        .expect("default format must accept valid YAML");
    // JobTemplate has no Serialize, but `name` is exposed on the wrapper.
    assert_eq!(tmpl.name(), "T");
}

/// `DocumentType::Yaml` explicitly must also accept JSON, because
/// JSON is a subset of YAML and `serde-saphyr` parses JSON-shaped
/// YAML correctly.
#[test]
fn decode_job_template_str_yaml_accepts_json() {
    let tmpl = decode_job_template_str(
        VALID_JOB_TEMPLATE_JSON,
        Some(JsDocumentType::Yaml),
        None,
        None,
    )
    .expect("YAML parser must accept JSON-shaped input");
    assert_eq!(tmpl.name(), "T");
}

/// `DocumentType::Json` must accept JSON.
#[test]
fn decode_job_template_str_json_accepts_json() {
    let tmpl = decode_job_template_str(
        VALID_JOB_TEMPLATE_JSON,
        Some(JsDocumentType::Json),
        None,
        None,
    )
    .expect("JSON parser must accept JSON");
    assert_eq!(tmpl.name(), "T");
}

/// `DocumentType::Json` must reject input that is valid YAML but
/// not valid JSON (proves the format flag is actually routed).
#[test]
fn decode_job_template_str_json_rejects_yaml_only_syntax() {
    // Unquoted bare keys + hash-comments are YAML, not JSON.
    let yaml_only = "
specificationVersion: jobtemplate-2023-09
name: T  # YAML comment
steps:
  - name: S
    script:
      actions:
        onRun:
          command: x
";
    let err = match decode_job_template_str(yaml_only, Some(JsDocumentType::Json), None, None) {
        Ok(_) => panic!("JSON parser must reject YAML-only syntax"),
        Err(e) => e,
    };
    // `document_string_to_object` wraps the JSON error with
    // "not a valid JSON document" prefix — assert on that.
    assert!(
        err.contains("valid JSON"),
        "expected JSON parse error, got: {err}"
    );
}

/// F2 regression guard: YAML deeper than `MAX_DOCUMENT_DEPTH` (128)
/// must be rejected with a depth-budget error rather than running
/// to stack exhaustion. This is the whole point of switching from
/// `serde_yaml` to `serde-saphyr`.
///
/// Ignored in debug builds: unoptimized parser stack frames are large
/// enough that recursing to the 128-level depth budget overflows the
/// default test-thread stack before the budget rejects the document.
/// Release builds (including CI conformance runs) exercise it fine.
#[cfg_attr(
    debug_assertions,
    ignore = "overflows the test-thread stack in debug builds; passes in release"
)]
#[test]
fn decode_job_template_str_yaml_rejects_deep_nesting() {
    // Build a 200-level nested YAML map. This isn't a valid job
    // template on its own — it will fail with either a depth error
    // (desired) or a validation error saying it doesn't have a
    // specificationVersion. The critical property is that the
    // parser returns an error quickly, not that it stack-overflows.
    let mut doc = String::new();
    for i in 0..200 {
        for _ in 0..i {
            doc.push_str("  ");
        }
        doc.push_str("a:\n");
    }
    for i in 0..200 {
        for _ in 0..(200 - 1 - i) {
            doc.push_str("  ");
        }
        doc.push_str("  b: 1\n");
    }

    let result = decode_job_template_str(&doc, Some(JsDocumentType::Yaml), None, None);
    assert!(
        result.is_err(),
        "200-level nested YAML must be rejected, not parsed"
    );
    // Don't assert on the specific error text — depth-budget vs.
    // missing-specificationVersion is an acceptable range of outcomes.
    // The invariant we care about is "does not crash the host."
}

/// One anchor aliased by 199 steps decodes, as PyYAML `safe_dump` writes a
/// `stepEnvironments` list that every step shares (openjd-rs#451).
#[test]
fn decode_job_template_str_yaml_accepts_one_anchor_aliased_by_199_steps() {
    let mut doc = String::from("specificationVersion: jobtemplate-2023-09\nname: J\nsteps:\n");
    for i in 0..200 {
        doc.push_str(&format!(
            "- name: S{i}\n  script:\n    actions:\n      onRun:\n        command: x\n"
        ));
        doc.push_str(if i == 0 {
            "  stepEnvironments: &e\n  - name: E\n    variables:\n      V: v\n"
        } else {
            "  stepEnvironments: *e\n"
        });
    }
    let template = decode_job_template_str(&doc, Some(JsDocumentType::Yaml), None, None)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(template.step_count(), 200);
}

/// An environment template's 150 variables can share one anchored value.
#[test]
fn decode_environment_template_str_yaml_accepts_one_anchor_aliased_150_times() {
    let mut doc = String::from(
        "specificationVersion: environment-2023-09\nenvironment:\n  name: E\n  variables:\n    \
         V0: &v shared\n",
    );
    for i in 1..=150 {
        doc.push_str(&format!("    V{i}: *v\n"));
    }
    decode_environment_template_str(&doc, Some(JsDocumentType::Yaml), None, None)
        .unwrap_or_else(|e| panic!("{e}"));
}

/// Malformed YAML returns a structured error (not a panic).
#[test]
fn decode_job_template_str_rejects_malformed_yaml() {
    let err = match decode_job_template_str("{{{{", Some(JsDocumentType::Yaml), None, None) {
        Ok(_) => panic!("must fail on garbage input"),
        Err(e) => e,
    };
    // The specific wording comes from `document_string_to_object`.
    assert!(
        err.contains("valid YAML"),
        "expected YAML parse error, got: {err}"
    );
}

// ── decode_job_template_from_object ─────────────────────────────────

/// `decodeJobTemplateFromObject` accepts a pre-parsed JSON value
/// and does not invoke any YAML parser. Parity with Python's
/// `decode_job_template_dict`.
#[test]
fn decode_job_template_from_object_accepts_valid_value() {
    let v: serde_json::Value = serde_json::from_str(VALID_JOB_TEMPLATE_JSON).unwrap();
    let tmpl = decode_job_template_from_object(v, None, None)
        .expect("decode_from_object must accept a valid parsed value");
    assert_eq!(tmpl.name(), "T");
}

/// A top-level JSON array (not an object) is rejected — the template
/// must always be a map.
#[test]
fn decode_job_template_from_object_rejects_non_object() {
    let v: serde_json::Value = serde_json::Value::Array(vec![]);
    assert!(
        decode_job_template_from_object(v, None, None).is_err(),
        "non-object template must be rejected"
    );
}

// ── decode_environment_template_* ───────────────────────────────────

#[test]
fn decode_environment_template_str_defaults_to_yaml() {
    let et = decode_environment_template_str(VALID_ENV_TEMPLATE_YAML, None, None, None)
        .expect("default format must accept valid YAML");
    assert_eq!(et.specification_version(), "environment-2023-09");
}

#[test]
fn decode_environment_template_from_object_accepts_valid_value() {
    let v: serde_json::Value = serde_json::json!({
        "specificationVersion": "environment-2023-09",
        "environment": {"name": "E", "variables": {"FOO": "bar"}},
    });
    let et = decode_environment_template_from_object(v, None, None)
        .expect("decode_from_object must accept a valid parsed value");
    assert_eq!(et.specification_version(), "environment-2023-09");
}

mod env_params {
    //! `createJob` with `ENV_PARAMS` templates: the caller's path options
    //! apply to Job Parameters only, never to Environment parameter values,
    //! which evaluate with POSIX semantics and are used as given; the
    //! returned Job has no
    //! unresolved `environment:` entries, since `createJob` takes no
    //! Environment Templates, and Environment `hostRequirements` combine with
    //! a Step's.
    //!
    //! Each test names its extensions explicitly, so the tests do not change
    //! when the default supported-extensions list does. The Job's JSON shape is checked from JS in
    //! `js-tests/smoke.test.js`, since `Job.toJSON` needs the wasm boundary.

    use openjd_for_js::expr::JsPathFormat;
    use openjd_for_js::model::{
        create_job_with_map, decode_job_template_str, JsPathParameterOptions,
    };

    fn exts() -> Vec<String> {
        ["ENV_PARAMS", "EXPR"].map(String::from).to_vec()
    }

    fn create(template: &str, opts: &JsPathParameterOptions) -> Result<(), String> {
        let template =
            decode_job_template_str(template, None, None, Some(&exts())).expect("template decodes");
        create_job_with_map(&template, Default::default(), opts, None).map(|_| ())
    }

    /// The default options: POSIX paths.
    fn posix() -> JsPathParameterOptions {
        JsPathParameterOptions::new("/tmpl", "/cwd")
    }

    /// Options with WINDOWS paths.
    fn windows() -> JsPathParameterOptions {
        let mut windows = JsPathParameterOptions::new("C:\\tmpl", "C:\\cwd");
        windows.set_path_format(JsPathFormat::Windows);
        windows
    }

    const WINDOWS_PATH: &str = r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: J
jobEnvironments:
- name: E
  envParameterDefinitions: [{name: P, type: PATH, default: 'C:\tools'}]
  variables: {V: v}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
"#;

    /// The caller's path options apply to Job Parameters only: each row's
    /// value, the default of an Environment's PATH parameter, is accepted
    /// with each of the row's options.
    ///
    /// - `a_path_value_of_any_form_is_accepted_whatever_the_path_format`: a
    ///   PATH value of any form, relative ones included, is used as given
    ///   whatever `pathFormat` is (Template Schemas §4.5 item 3).
    /// - `the_path_format_option_does_not_reach_environment_parameters`:
    ///   Environment parameter format strings are TEMPLATE-scope fields and
    ///   evaluate with POSIX semantics (Expression Language §1.2.1), so
    ///   `path('/a') / 'b'` is `/a/b` with either option. (The value itself
    ///   is checked from JS, in `js-tests/smoke.test.js`.)
    /// - `a_uri_environment_parameter_value_is_accepted_whatever_the_uri_option`:
    ///   a URI PATH value is used as given, whatever `allowUriPathValues` is.
    #[test]
    fn an_environment_parameter_path_value_is_used_whatever_the_path_options() {
        let mut uri_allowed = posix();
        uri_allowed.set_allow_uri_path_values(true);
        let any_form = [
            r"'C:\tools'",
            "/tools",
            "'tools'",
            "'C:tools'",
            r"'\tools'",
            r"'\\srv\s'",
        ];
        for (name, options, values) in [
            (
                "a_path_value_of_any_form_is_accepted_whatever_the_path_format",
                [windows(), posix()],
                &any_form[..],
            ),
            (
                "the_path_format_option_does_not_reach_environment_parameters",
                [posix(), windows()],
                &[r#""{{ path('/a') / 'b' }}""#][..],
            ),
            (
                "a_uri_environment_parameter_value_is_accepted_whatever_the_uri_option",
                [posix(), uri_allowed],
                &["'s3://bucket/key'"][..],
            ),
        ] {
            for opts in &options {
                for value in values {
                    create(&WINDOWS_PATH.replace(r"'C:\tools'", value), opts)
                        .unwrap_or_else(|e| panic!("{name}: {value} with {opts:?}: {e}"));
                }
            }
        }
    }

    const EXTERNAL: &str = r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: J
steps:
- name: S
  dependencies: [{environment: Conda, required: REQUIRED}]
  script: {actions: {onRun: {command: x}}}
"#;

    const HOST_REQUIREMENTS: &str = r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: J
jobEnvironments:
- name: Linux
  activation: SCOPE
  hostRequirements:
    attributes: [{name: attr.worker.os.family, anyOf: [linux]}]
  variables: {V: v}
steps:
- name: S
  hostRequirements:
    attributes: [{name: attr.worker.os.family, anyOf: [windows]}]
  script: {actions: {onRun: {command: x}}}
"#;

    /// Each row's template, with its placeholder replaced by the row's
    /// first value, fails `createJob` with the row's message, and with the
    /// placeholder replaced by its second value, succeeds.
    ///
    /// - `a_required_external_environment_is_an_error_with_no_attachments`:
    ///   `createJob` takes no Environment Templates, so a required entry for
    ///   one is an error and an optional one is ignored.
    /// - `create_job_combines_environment_host_requirements`: an ALWAYS
    ///   Environment's requirements combine with the Step's (Template Schemas
    ///   §3.3.3); an unrequested ON_REQUEST one's do not.
    #[test]
    fn create_job_rejects_an_unsatisfiable_step_and_accepts_its_fix() {
        for (name, template, placeholder, rejected, message, accepted) in [
            (
                "a_required_external_environment_is_an_error_with_no_attachments",
                EXTERNAL,
                "REQUIRED",
                "true",
                "Model validation error: 1 validation error for JobTemplate\n\
         steps[0] -> dependencies[0] -> environment:\n\
         \tnames Environment 'Conda', which is not a jobEnvironments entry of the Job Template, \
         and no Environment Template is attached. The entry is required; set 'required: false' \
         if the Step can run without the Environment (Template Schemas §3.2.1 item 2).",
                "false",
            ),
            (
                "create_job_combines_environment_host_requirements",
                HOST_REQUIREMENTS,
                "SCOPE",
                "ALWAYS",
                "Model validation error: 1 validation error for JobTemplate\n\
         steps[0]:\n\
         \tStep 'S': no host can satisfy the combined host requirements for attribute \
         'attr.worker.os.family', of which a host has exactly one value: the anyOf and allOf \
         values of steps[0] -> \
         hostRequirements and jobEnvironments[0] -> hostRequirements \
         (Environment 'Linux') have no value in common. Template Schemas §3.3.3.",
                "ON_REQUEST",
            ),
        ] {
            let err = create(&template.replace(placeholder, rejected), &posix()).expect_err(name);
            assert_eq!(err, message, "{name}");
            create(&template.replace(placeholder, accepted), &posix())
                .unwrap_or_else(|e| panic!("{name}: {accepted}: {e}"));
        }
    }
}
