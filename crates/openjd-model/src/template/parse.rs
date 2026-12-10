// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Template parsing: YAML/JSON decoding and dispatch by specificationVersion.
//!
//! Mirrors Python `_parse.py`.

use std::str::FromStr;

use crate::error::{
    path_field, path_index, path_to_string, ModelError, PathElement, ValidationErrors,
};
use crate::template::constrained_strings::ExtensionName;
use crate::template::validation as validate;
use crate::template::{EnvironmentTemplate, JobTemplate};
use crate::types::{
    CallerLimits, Extensions, JobParameterType, ModelExtension, SpecificationRevision,
    TaskParameterType, TemplateSpecificationVersion, ValidationContext,
};

/// Document format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub enum DocumentType {
    Json,
    Yaml,
}

/// Maximum structural nesting depth for YAML documents.
///
/// A valid OpenJD template reaches at most ~8 levels of nesting
/// (e.g. `steps[0].script.embeddedFiles[0].data`). 128 is generous
/// while preventing stack exhaustion from pathological inputs.
///
/// [`document_string_to_value`], and so [`document_string_to_object`],
/// parses a YAML document nested up to 128 containers deep, counting the
/// top-level mapping or sequence, and fails on a deeper one. A JSON
/// document has `serde_json`'s own recursion limit instead, which parses
/// one up to 127 containers deep, so the two formats differ by one level.
/// Parsing a YAML document at this limit takes up to about 3.25 MiB of
/// stack in a debug build and up to 512 KiB in a release build, for nested
/// mappings (measured on Linux aarch64); nested sequences take somewhat
/// less.
pub const MAX_DOCUMENT_DEPTH: usize = 128;

/// Parse a JSON or YAML document into a [`serde_json::Value`] of any shape.
///
/// Templates and job parameter files are parsed with this parser through
/// [`document_string_to_object`], and other documents whose top level may
/// be a list, such as the CLI's `--tasks` files, with it directly.
///
/// JSON is parsed by `serde_json`, whose recursion limit lets a document
/// nest 127 levels. YAML is parsed with strict booleans, non-finite floats
/// kept as strings, a nesting budget of [`MAX_DOCUMENT_DEPTH`], and
/// serde-saphyr's other default budgets. Aliases are expanded while the
/// document is parsed, and the budgets on nodes (250,000), events
/// (1,000,000), scalar text (64 MiB) and replayed alias events (1,000,000)
/// are charged for the expanded document. The events and scalar bytes
/// copied into open anchors are limited to 1,000,000 and 64 MiB in total
/// for the document, each copy counted once per enclosing anchor; the
/// aliases and anchors written in the text to 50,000 each; and merge keys,
/// replayed ones included, to 10,000. An anchor may be aliased any number
/// of times within these budgets. The full list is in
/// `specs/model/parsing.md`, "Pass 1: Raw Parsing".
///
/// # Errors
///
/// * [`ModelError::ModelValidation`] when `caller_limits.max_template_size`
///   is set and the document is longer than it, checked before parsing:
///   `"Template document size (<N> bytes) exceeds caller limit of <M> bytes."`
/// * [`ModelError::DecodeValidation`] when the document does not parse or
///   breaches a budget: `"The document is not a valid JSON document. <error>"`
///   or `"The document is not a valid YAML document. <error>"`.
pub fn document_string_to_value(
    document: &str,
    doc_type: DocumentType,
    caller_limits: &CallerLimits,
) -> Result<serde_json::Value, ModelError> {
    parse_document(document, doc_type, caller_limits, "")
}

/// Parse a JSON or YAML document whose top level is a mapping into a
/// [`serde_json::Value`] object.
///
/// Parses as [`document_string_to_value`] does. The parse-error message
/// says the document must consist of key-value pairs: `"The document is not
/// a valid YAML document consisting of key-value pairs. <error>"`. A
/// document that parses to anything other than a mapping is a
/// [`ModelError::DecodeValidation`] error, `"The document is not a valid
/// Yaml document consisting of key-value pairs."` (or `Json`).
pub fn document_string_to_object(
    document: &str,
    doc_type: DocumentType,
    caller_limits: &CallerLimits,
) -> Result<serde_json::Value, ModelError> {
    let parsed = parse_document(
        document,
        doc_type,
        caller_limits,
        " consisting of key-value pairs",
    )?;

    if !parsed.is_object() {
        return Err(ModelError::DecodeValidation(format!(
            "The document is not a valid {doc_type:?} document consisting of key-value pairs."
        )));
    }

    Ok(parsed)
}

/// The parser behind [`document_string_to_value`] and
/// [`document_string_to_object`]. `expected_shape` is appended to the
/// document kind in the parse-error message.
fn parse_document(
    document: &str,
    doc_type: DocumentType,
    caller_limits: &CallerLimits,
    expected_shape: &str,
) -> Result<serde_json::Value, ModelError> {
    if let Some(max) = caller_limits.max_template_size {
        if document.len() > max {
            return Err(ModelError::ModelValidation(ValidationErrors::single(
                format!(
                    "Template document size ({} bytes) exceeds caller limit of {max} bytes.",
                    document.len()
                ),
            )));
        }
    }

    match doc_type {
        DocumentType::Json => serde_json::from_str(document).map_err(|e| {
            ModelError::DecodeValidation(format!(
                "The document is not a valid JSON document{expected_shape}. {e}"
            ))
        }),
        DocumentType::Yaml => serde_saphyr::from_str_with_options(document, yaml_parser_options())
            .map_err(|e| {
                ModelError::DecodeValidation(format!(
                    "The document is not a valid YAML document{expected_shape}. {e}"
                ))
            }),
    }
}

/// The YAML parser settings for every OpenJD document.
///
/// The budget is serde-saphyr's default with two changes. `max_depth` is
/// [`MAX_DOCUMENT_DEPTH`]. `enforce_alias_anchor_ratio` is off, so an anchor
/// can be aliased any number of times: that heuristic rejects a document
/// with at least 100 aliases and more than ten per anchor only after the
/// whole document has been parsed and expanded (serde-saphyr's
/// `check_post_scan_heuristics`, called from `BudgetEnforcer::finalize`),
/// so it limits no work, and
/// YAML writers such as PyYAML's `safe_dump` emit one anchor for an object
/// that many steps share. The absolute budgets, listed on
/// [`document_string_to_value`], are charged while the document is parsed
/// and its aliases expanded.
fn yaml_parser_options() -> serde_saphyr::Options {
    serde_saphyr::options! {
        strict_booleans: true,
        // Keep non-finite scalars as strings for field-specific model validation.
        non_finite_float_policy: serde_saphyr::NonFiniteFloatPolicy::AsString,
        budget: serde_saphyr::budget! {
            max_depth: MAX_DOCUMENT_DEPTH,
            enforce_alias_anchor_ratio: false,
        },
    }
}

/// Validate a template's `extensions` list against the library's known
/// set and the caller's allowlist, accumulating problems into
/// `errors`.
///
/// `ENV_PARAMS` is recognized only when `accept_unreleased_env_params`
/// (`CallerLimits::accept_unreleased_env_params`) is set; otherwise it is
/// reported as unsupported, as an unknown name is.
///
/// The returned [`Extensions`] contains every entry that was both
/// recognized by [`ModelExtension`] and permitted by
/// `supported_extensions`. Invalid entries don't stop the function;
/// they're reported via `errors` and skipped, so the caller sees every
/// problem in one validation pass.
///
/// Problems reported, each at path `extensions`:
///
/// * Empty list: `"if provided, must be a non-empty list."`
/// * One or more duplicate names: a single aggregated message
///   `"Duplicate values for extension name are not allowed. Duplicate values: A,B,C"`
///   (values are sorted for stable output).
/// * One or more unrecognized or not-permitted names: a single
///   aggregated message
///   `"Unsupported extension names: A, B, C"` (sorted).
///
/// The duplicate pass and the unsupported pass run independently —
/// callers see errors from both when both apply, matching the Python
/// Pydantic reference implementation.
fn validate_extensions_list(
    template_exts: Option<&[ExtensionName]>,
    supported_extensions: Option<&[&str]>,
    accept_unreleased_env_params: bool,
    errors: &mut ValidationErrors,
) -> Extensions {
    let path = path_field(&[], "extensions");
    let mut result = Extensions::new();

    let Some(exts) = template_exts else {
        return result;
    };

    if exts.is_empty() {
        errors.add(&path, "if provided, must be a non-empty list.");
        return result;
    }

    // Duplicate detection: collect all names that appear more than once,
    // report them in a single message with a stable (sorted) order.
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut duplicates: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for ext in exts {
        let name = ext.as_str();
        if !seen.insert(name) {
            duplicates.insert(name);
        }
    }
    if !duplicates.is_empty() {
        let joined: Vec<&str> = duplicates.iter().copied().collect();
        errors.add(
            &path,
            format!(
                "Duplicate values for extension name are not allowed. Duplicate values: {}",
                joined.join(",")
            ),
        );
    }

    // Support/recognition: a name is "supported" iff it's in the caller's
    // allowlist AND is a recognized ModelExtension. Both checks collapse
    // into a single "Unsupported extension names" message to match
    // Python's wording and to avoid two near-identical errors for the
    // common "caller didn't enable the extension" case.
    let allowlist: std::collections::HashSet<&str> = supported_extensions
        .unwrap_or(&[])
        .iter()
        .copied()
        .collect();
    let mut unsupported: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for ext in exts {
        let name = ext.as_str();
        // `ENV_PARAMS` is supported only for a caller that opts in
        // (`CallerLimits::accept_unreleased_env_params`); for any other it
        // is reported like an unknown name.
        let known = ModelExtension::from_listed_name(name)
            .filter(|known| *known != ModelExtension::EnvParams || accept_unreleased_env_params);
        match (known, allowlist.contains(name)) {
            (Some(known), true) => {
                result.insert(known);
            }
            _ => {
                unsupported.insert(name);
            }
        }
    }
    if !unsupported.is_empty() {
        let joined: Vec<&str> = unsupported.iter().copied().collect();
        errors.add(
            &path,
            format!("Unsupported extension names: {}", joined.join(", ")),
        );
    }

    result
}

/// A parameter type name as the template author spelled it, with the error path
/// it should be reported at.
type WrittenTypeName = (Vec<PathElement>, String);

/// Collect the `type` string of every Job Parameter and Task Parameter
/// definition, as written, from the raw document.
///
/// An Environment's `envParameterDefinitions` (ENV_PARAMS) are not collected:
/// a document that lists `ENV_PARAMS` lists `EXPR` too (Template Schemas §1.1
/// item 3), under which type names are case-insensitive, and template
/// validation rejects any other document that has them.
///
/// The two kinds are collected separately so each can be checked against its own
/// type table. Deserialization matches the tag case-blind (§2 makes type names
/// case-insensitive under EXPR), so the author's spelling does not survive it, and
/// the effective extension set does not exist until after it. This runs before the
/// document is moved into deserialization (`decode_as`), and
/// `check_type_name_canonical_case` consumes the result once the extensions are
/// known.
///
/// Anything that is not an object, or whose `type` is absent or not a string, is
/// skipped and left for deserialization to report. This function never errors.
fn collect_written_type_names(
    template: &serde_json::Value,
    job_names: &mut Vec<WrittenTypeName>,
    task_names: &mut Vec<WrittenTypeName>,
) {
    fn collect_from(
        defs: Option<&serde_json::Value>,
        path: &[PathElement],
        out: &mut Vec<WrittenTypeName>,
    ) {
        let Some(items) = defs.and_then(|v| v.as_array()) else {
            return;
        };
        for (i, item) in items.iter().enumerate() {
            if let Some(written) = item.get("type").and_then(|v| v.as_str()) {
                out.push((path_index(path, i), written.to_string()));
            }
        }
    }

    let root: Vec<PathElement> = vec![];
    collect_from(
        template.get("parameterDefinitions"),
        &path_field(&root, "parameterDefinitions"),
        job_names,
    );

    let Some(steps) = template.get("steps").and_then(|v| v.as_array()) else {
        return;
    };
    for (i, step) in steps.iter().enumerate() {
        let space_path = path_field(
            &path_index(&path_field(&root, "steps"), i),
            "parameterSpace",
        );
        collect_from(
            step.get("parameterSpace")
                .and_then(|s| s.get("taskParameterDefinitions")),
            &path_field(&space_path, "taskParameterDefinitions"),
            task_names,
        );
    }
}

/// Reject a parameter type name that names a real type but is not spelled the way
/// the specification spells it, unless the EXPR extension is in effect.
///
/// §2: "When the `EXPR` extension is enabled, job parameter and task parameter type
/// names become case-insensitive." Without it they are case-sensitive, so
/// `string` is not a spelling of `STRING`.
///
/// A spelling that names no type at all is left alone: deserialization already
/// reported it as an unknown type, and it would be reported twice otherwise.
fn check_type_name_canonical_case(
    job_names: &[WrittenTypeName],
    task_names: &[WrittenTypeName],
    extensions: &Extensions,
    errors: &mut ValidationErrors,
) {
    if extensions.contains(&ModelExtension::Expr) {
        return;
    }
    for (path, written) in job_names {
        if let Some(canonical) = JobParameterType::from_spec_str(written).map(|t| t.as_spec_str()) {
            if canonical != written {
                errors.add(
                    path,
                    canonical_case_message("parameter", written, canonical),
                );
            }
        }
    }
    for (path, written) in task_names {
        if let Some(canonical) = TaskParameterType::from_spec_str(written).map(|t| t.as_spec_str())
        {
            if canonical != written {
                errors.add(
                    path,
                    canonical_case_message("task parameter", written, canonical),
                );
            }
        }
    }
}

fn canonical_case_message(kind: &str, written: &str, canonical: &str) -> String {
    format!(
        "{kind} type '{written}' is not recognized. Type names are case-sensitive \
         without the EXPR extension; expected '{canonical}'."
    )
}

/// Deserialize a template of version `version_str` as `T`. A decode error
/// is a [`ModelError::DecodeValidation`] that names where in the document
/// it is, as model validation errors write paths: `steps[1] -> bogus:
/// unknown field ...` for an unknown key. A missing key of the document
/// itself has no location: ``missing field `steps` ``.
fn decode_as<T: serde::de::DeserializeOwned>(
    template: serde_json::Value,
    version_str: &str,
) -> Result<T, ModelError> {
    serde_path_to_error::deserialize(template).map_err(|e| {
        let path: Vec<PathElement> = e
            .path()
            .iter()
            .filter_map(|segment| match segment {
                serde_path_to_error::Segment::Map { key } => Some(PathElement::Field(key.clone())),
                serde_path_to_error::Segment::Seq { index } => Some(PathElement::Index(*index)),
                serde_path_to_error::Segment::Enum { .. }
                | serde_path_to_error::Segment::Unknown => None,
            })
            .collect();
        let at = if path.is_empty() {
            String::new()
        } else {
            format!("{}: ", path_to_string(&path))
        };
        ModelError::DecodeValidation(format!("'{version_str}' failed checks: {at}{}", e.inner()))
    })
}

/// Decode and validate a job template from a YAML value.
pub fn decode_job_template(
    template: serde_json::Value,
    supported_extensions: Option<&[&str]>,
    caller_limits: &CallerLimits,
) -> Result<JobTemplate, ModelError> {
    // Extract specificationVersion
    let version_str = template
        .get("specificationVersion")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| {
            ModelError::DecodeValidation(
                "Template is missing Open Job Description schema version key: specificationVersion"
                    .to_string(),
            )
        })?;

    let version = TemplateSpecificationVersion::from_str(&version_str)
        .map_err(|_| {
            let allowed = TemplateSpecificationVersion::JobTemplate2023_09.as_str();
            ModelError::DecodeValidation(format!(
                "Unknown template version: {version_str}. Values allowed for 'specificationVersion' in Job Templates are: {allowed}"
            ))
        })?;

    if !version.is_job_template() {
        let allowed = TemplateSpecificationVersion::JobTemplate2023_09.as_str();
        return Err(ModelError::DecodeValidation(format!(
            "Specification version '{version_str}' is not a Job Template version. \
             Values allowed for 'specificationVersion' in Job Templates are: {allowed}"
        )));
    }

    // Collect the type names as written, before `template` is moved below.
    let mut job_type_names = Vec::new();
    let mut task_type_names = Vec::new();
    collect_written_type_names(&template, &mut job_type_names, &mut task_type_names);

    let jt: JobTemplate = match version.revision() {
        // Future revisions may decode into a different struct layout.
        // Making the match explicit now localizes the dispatch point.
        SpecificationRevision::V2023_09 => decode_as(template, &version_str)?,
    };

    // Build extension set with collect-all error reporting. Any problems
    // (empty list, duplicates, unsupported names) are reported through
    // `errors` with path `extensions` and aggregated messages.
    let mut errors = ValidationErrors::default();
    let extensions = validate_extensions_list(
        jt.extensions.as_deref(),
        supported_extensions,
        caller_limits.accept_unreleased_env_params,
        &mut errors,
    );
    check_type_name_canonical_case(&job_type_names, &task_type_names, &extensions, &mut errors);
    errors.into_result("JobTemplate")?;

    // Route to the revision-specific validation pipeline via the
    // revision-neutral dispatcher. The revision comes from the template's
    // declared `specificationVersion`, not from a hardcoded constant.
    let ctx = ValidationContext::with_extensions(version.revision(), extensions)
        .with_caller_limits(caller_limits.clone());
    validate::validate_job_template(&jt, &ctx)?;

    Ok(jt)
}

/// Decode and validate an environment template from a YAML value.
pub fn decode_environment_template(
    template: serde_json::Value,
    supported_extensions: Option<&[&str]>,
    caller_limits: &CallerLimits,
) -> Result<EnvironmentTemplate, ModelError> {
    let version_str = template
        .get("specificationVersion")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| {
            ModelError::DecodeValidation(
                "Template is missing Open Job Description schema version key: specificationVersion"
                    .to_string(),
            )
        })?;

    let version = TemplateSpecificationVersion::from_str(&version_str).map_err(|_| {
        let allowed = TemplateSpecificationVersion::Environment2023_09.as_str();
        ModelError::DecodeValidation(format!(
            "Unknown template version: {version_str}. Allowed values are: {allowed}"
        ))
    })?;

    if !version.is_environment_template() {
        let allowed = TemplateSpecificationVersion::Environment2023_09.as_str();
        return Err(ModelError::DecodeValidation(format!(
            "Specification version '{version_str}' is not an Environment Template version. \
             Allowed values for 'specificationVersion' are: {allowed}"
        )));
    }

    // An environment template's `parameterDefinitions` is the same
    // `JobParameterDefinition` union a job template's is, so §2's casing rule
    // applies here too. Collected before `template` is moved below. There are no
    // steps on this document, so no task parameter names.
    let mut job_type_names = Vec::new();
    let mut task_type_names = Vec::new();
    collect_written_type_names(&template, &mut job_type_names, &mut task_type_names);

    let et: EnvironmentTemplate = match version.revision() {
        // Future revisions may decode into a different struct layout.
        // Making the match explicit now localizes the dispatch point,
        // mirroring `decode_job_template`.
        SpecificationRevision::V2023_09 => decode_as(template, &version_str)?,
    };

    // Build extension set with collect-all error reporting. Same helper
    // as decode_job_template; the error model name is different.
    let mut errors = ValidationErrors::default();
    let extensions = validate_extensions_list(
        et.extensions.as_deref(),
        supported_extensions,
        caller_limits.accept_unreleased_env_params,
        &mut errors,
    );
    check_type_name_canonical_case(&job_type_names, &task_type_names, &extensions, &mut errors);
    errors.into_result("EnvironmentTemplate")?;

    let mut ctx = ValidationContext::with_extensions(version.revision(), extensions);
    ctx.caller_limits = caller_limits.clone();
    validate::validate_environment_template(&et, &ctx)?;

    Ok(et)
}

/// Auto-detect template type and decode.
// Both variants are large structs only used as return values, not stored in collections.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub enum DecodedTemplate {
    Job(JobTemplate),
    Environment(EnvironmentTemplate),
}

/// Auto-detect whether a template is a job or environment template and decode it.
pub fn decode_template(
    template: serde_json::Value,
    supported_extensions: Option<&[&str]>,
    caller_limits: &CallerLimits,
) -> Result<DecodedTemplate, ModelError> {
    let version_str = template
        .get("specificationVersion")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| {
            ModelError::DecodeValidation(
                "Template is missing Open Job Description schema version key: specificationVersion"
                    .to_string(),
            )
        })?;

    let version = version_str
        .parse::<TemplateSpecificationVersion>()
        .map_err(|_| {
            ModelError::DecodeValidation(format!("Unknown template version: {version_str}"))
        })?;

    if version.is_job_template() {
        decode_job_template(template, supported_extensions, caller_limits).map(DecodedTemplate::Job)
    } else {
        decode_environment_template(template, supported_extensions, caller_limits)
            .map(DecodedTemplate::Environment)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaml_val(s: &str) -> serde_json::Value {
        serde_saphyr::from_str(s).unwrap()
    }

    // -- document_string_to_object --

    #[test]
    fn test_doc_string_to_object_json() {
        let result = document_string_to_object(
            r#"{"key": "value"}"#,
            DocumentType::Json,
            &CallerLimits::default(),
        )
        .unwrap();
        assert_eq!(result["key"].as_str().unwrap(), "value");
    }

    #[test]
    fn test_doc_string_to_object_yaml() {
        let result =
            document_string_to_object("key: value\n", DocumentType::Yaml, &CallerLimits::default())
                .unwrap();
        assert_eq!(result["key"].as_str().unwrap(), "value");
    }

    #[test]
    fn test_doc_string_not_a_dict_json() {
        assert!(document_string_to_object(
            "[1, 2, 3]",
            DocumentType::Json,
            &CallerLimits::default()
        )
        .is_err());
    }

    #[test]
    fn test_doc_string_not_a_dict_yaml() {
        assert!(document_string_to_object(
            "- 1\n- 2\n",
            DocumentType::Yaml,
            &CallerLimits::default()
        )
        .is_err());
    }

    #[test]
    fn test_doc_string_bad_parse_json() {
        assert!(
            document_string_to_object("{", DocumentType::Json, &CallerLimits::default()).is_err()
        );
    }

    #[test]
    fn test_doc_string_bad_parse_yaml() {
        assert!(
            document_string_to_object("-", DocumentType::Yaml, &CallerLimits::default()).is_err()
        );
    }

    // -- decode_job_template --

    #[test]
    fn test_decode_job_template_missing_spec_version() {
        let v = yaml_val(r#"{"notspecversion": "badvalue"}"#);
        assert!(decode_job_template(v, None, &CallerLimits::default()).is_err());
    }

    #[test]
    fn test_decode_job_template_unknown_version() {
        let v = yaml_val(r#"{"specificationVersion": "badvalue"}"#);
        assert!(decode_job_template(v, None, &CallerLimits::default()).is_err());
    }

    #[test]
    fn test_decode_job_template_not_job_version() {
        let v = yaml_val(r#"{"specificationVersion": "environment-2023-09"}"#);
        assert!(decode_job_template(v, None, &CallerLimits::default()).is_err());
    }

    #[test]
    fn test_decode_job_template_success() {
        let v = yaml_val(
            r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "name",
            "steps": [{"name": "step", "script": {"actions": {"onRun": {"command": "do thing"}}}}]
        }"#,
        );
        let jt = decode_job_template(v, None, &CallerLimits::default()).unwrap();
        assert_eq!(jt.specification_version, "jobtemplate-2023-09");
    }

    // -- decode_environment_template --

    #[test]
    fn test_decode_env_template_missing_spec_version() {
        let v = yaml_val(r#"{"notspecversion": "badvalue"}"#);
        assert!(decode_environment_template(v, None, &CallerLimits::default()).is_err());
    }

    #[test]
    fn test_decode_env_template_unknown_version() {
        let v = yaml_val(r#"{"specificationVersion": "badvalue"}"#);
        assert!(decode_environment_template(v, None, &CallerLimits::default()).is_err());
    }

    #[test]
    fn test_decode_env_template_not_env_version() {
        let v = yaml_val(r#"{"specificationVersion": "jobtemplate-2023-09"}"#);
        assert!(decode_environment_template(v, None, &CallerLimits::default()).is_err());
    }

    #[test]
    fn test_decode_env_template_success() {
        let v = yaml_val(
            r#"{
            "specificationVersion": "environment-2023-09",
            "environment": {
                "name": "FooEnv",
                "description": "A description",
                "script": {"actions": {"onEnter": {"command": "echo", "args": ["Hello", "World"]}}}
            }
        }"#,
        );
        let et = decode_environment_template(v, None, &CallerLimits::default()).unwrap();
        assert_eq!(et.specification_version, "environment-2023-09");
    }

    // -- decode_template (auto-detect) --

    #[test]
    fn test_decode_template_auto_detect_job() {
        let v = yaml_val(
            r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "name",
            "steps": [{"name": "step", "script": {"actions": {"onRun": {"command": "do thing"}}}}]
        }"#,
        );
        assert!(matches!(
            decode_template(v, None, &CallerLimits::default()).unwrap(),
            DecodedTemplate::Job(_)
        ));
    }

    #[test]
    fn test_decode_template_auto_detect_env() {
        let v = yaml_val(
            r#"{
            "specificationVersion": "environment-2023-09",
            "environment": {
                "name": "FooEnv",
                "description": "A description",
                "script": {"actions": {"onEnter": {"command": "echo", "args": ["Hello", "World"]}}}
            }
        }"#,
        );
        assert!(matches!(
            decode_template(v, None, &CallerLimits::default()).unwrap(),
            DecodedTemplate::Environment(_)
        ));
    }

    #[test]
    fn test_decode_template_missing_version() {
        let v = yaml_val(r#"{"name": "test"}"#);
        let err = decode_template(v, None, &CallerLimits::default()).unwrap_err();
        assert!(err.to_string().contains("specificationVersion"));
    }

    #[test]
    fn test_decode_template_unknown_version() {
        let v = yaml_val(r#"{"specificationVersion": "badvalue"}"#);
        let err = decode_template(v, None, &CallerLimits::default()).unwrap_err();
        assert!(err.to_string().contains("Unknown template version"));
    }

    // ══════════════════════════════════════════════════════════════
    // ══════════════════════════════════════════════════════════════
    // ModelValidation structured errors via decode_job_template
    // ══════════════════════════════════════════════════════════════
    #[test]
    fn validation_error_has_structured_paths() {
        // Step name exceeds 64 chars — triggers ModelValidation
        let long_name = "a".repeat(128);
        let v = yaml_val(&format!(
            r#"{{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "test",
            "steps": [{{"name": "{long_name}", "script": {{"actions": {{"onRun": {{"command": "echo"}}}}}}}}]
        }}"#,
        ));
        let err = decode_job_template(v, None, &Default::default()).unwrap_err();
        let errors = match &err {
            crate::error::ModelError::ModelValidation(e) => e,
            other => panic!("expected ModelValidation, got: {other}"),
        };
        assert_eq!(errors.len(), 1);
        let e = &errors.errors[0];
        assert_eq!(
            e.path,
            vec![
                crate::error::PathElement::Field("steps".into()),
                crate::error::PathElement::Index(0),
                crate::error::PathElement::Field("name".into()),
            ]
        );
        assert!(
            e.message.contains("64"),
            "expected message about 64-char limit, got: {}",
            e.message
        );
        // Display output matches the Pydantic-compatible format
        assert_eq!(
            err.to_string(),
            format!(
                "Model validation error: 1 validation error for JobTemplate\nsteps[0] -> name:\n\t{}",
                e.message
            )
        );
    }

    #[test]
    fn validation_error_paths_contain_steps() {
        // Missing 'script' — step has no actions
        let v = yaml_val(
            r#"{
            "specificationVersion": "jobtemplate-2023-09",
            "name": "test",
            "steps": [{"name": "s"}]
        }"#,
        );
        let err = decode_job_template(v, None, &Default::default()).unwrap_err();
        let errors = match &err {
            crate::error::ModelError::ModelValidation(e) => e,
            other => panic!("expected ModelValidation, got: {other}"),
        };
        assert!(!errors.is_empty());
        // Every error should reference steps[0]
        for e in &errors.errors {
            assert!(
                e.path.len() >= 2,
                "expected path with at least 2 elements, got: {:?}",
                e.path
            );
            assert_eq!(e.path[0], crate::error::PathElement::Field("steps".into()),);
            assert_eq!(e.path[1], crate::error::PathElement::Index(0),);
        }
    }
}
