// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! CLI argument parsing and parameter coercion for the run command.

use crate::common::{read_input_file_with, MAX_FILE_INPUT_SIZE};
use openjd_sessions::path_mapping::PathMappingRule;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Parse job parameters from CLI `--job-param` / `-p` arguments.
///
/// Supports `Key=Value`, `file://path` (JSON/YAML), and inline JSON `{...}`.
/// `float_params` names the FLOAT parameters the templates define, so that a
/// number given to one is a float value (see `json_val_to_expr`).
pub fn parse_cli_parameters(
    args: &[String],
    float_params: &HashSet<String>,
) -> Result<HashMap<String, openjd_expr::ExprValue>, Box<dyn std::error::Error>> {
    let mut params = HashMap::new();
    for arg in args {
        let arg = arg.trim();
        if arg.starts_with("file://") {
            let path = PathBuf::from(arg.trim_start_matches("file://"));
            let content = read_input_file_with(
                &path,
                Some(MAX_FILE_INPUT_SIZE),
                || {
                    format!(
                        "Provided parameter file '{}' does not exist.",
                        path.display()
                    )
                },
                || format!("Cannot read parameter file '{}'", path.display()),
            )?;
            let value = openjd_model::template::parse::document_string_to_object(
                &content,
                crate::common::document_type(&path),
                &crate::common::caller_limits(),
            )
            .map_err(|_| format!("Job parameter file '{}' should contain a dictionary.", arg))?;
            for (k, v) in value.as_object().unwrap() {
                params.insert(k.clone(), json_val_to_expr(v, float_params.contains(k)));
            }
        } else if arg.starts_with('{') && arg.ends_with('}') {
            let value: serde_json::Value = serde_json::from_str(arg)
                .map_err(|_| format!("Job parameter string ('{arg}') not formatted correctly. It must be key=value pairs, inline JSON, or a path to a JSON or YAML document prefixed with 'file://'."))?;
            if let Some(obj) = value.as_object() {
                for (k, v) in obj {
                    params.insert(k.clone(), json_val_to_expr(v, float_params.contains(k)));
                }
            } else {
                return Err(format!("Job parameter ('{arg}') must contain a dictionary mapping job parameters to their value.").into());
            }
        } else if let Some((key, value)) = arg.split_once('=') {
            params.insert(
                key.to_string(),
                openjd_expr::ExprValue::String(value.to_string()),
            );
        } else {
            return Err(format!("Job parameter string ('{arg}') not formatted correctly. It must be key=value pairs, inline JSON, or a path to a JSON or YAML document prefixed with 'file://'.").into());
        }
    }
    Ok(params)
}

/// The names of the FLOAT job parameters `job_template` and
/// `environment_templates` define, for [`parse_cli_parameters`].
pub fn float_parameter_names(
    job_template: &openjd_model::template::JobTemplate,
    environment_templates: &[openjd_model::template::EnvironmentTemplate],
) -> HashSet<String> {
    let env_params = environment_templates
        .iter()
        .filter_map(|et| et.parameter_definitions.as_deref())
        .flatten();
    job_template
        .parameter_definitions_list()
        .iter()
        .chain(env_params)
        .filter(|p| p.job_param_type() == openjd_model::types::JobParameterType::Float)
        .map(|p| p.name().to_string())
        .collect()
}

/// A parameter value from a JSON or YAML document. `float_param` says the
/// parameter is a FLOAT.
///
/// A FLOAT given as a number has no spelling, so it is written the way a
/// computed float is, as CPython's `repr` writes it (Expression Language
/// §1.3.4): the number `2` is `2.0`. Here:
///
/// - Any number given to a FLOAT is a float value with no spelling, whatever
///   its size.
/// - Otherwise, a number serde_json reads as a float is its text as Python
///   writes it (`repr(float)`, which is also `str(float)`): `format_float`'s
///   text, but `-0.0` for negative zero. An INT or BOOL reads that text, so
///   `3.0` is refused as it was when every number was text. serde_json reads
///   `-0`, and an integer below `i64::MIN` or above `u64::MAX`, as a float.
/// - Otherwise, an integer is its digits, so a STRING keeps them and an INT
///   reads or quotes them.
///
/// Anything else is passed as its JSON text.
fn json_val_to_expr(v: &serde_json::Value, float_param: bool) -> openjd_expr::ExprValue {
    use openjd_expr::ExprValue;
    match v {
        serde_json::Value::String(s) => ExprValue::String(s.clone()),
        serde_json::Value::Number(n) => {
            let float = n
                .as_f64()
                .and_then(|f| openjd_expr::value::Float64::new(f).ok());
            match float {
                Some(f) if float_param => ExprValue::Float(f),
                Some(f) if n.is_f64() => ExprValue::String(python_float_text(f.value(), n)),
                _ => ExprValue::String(n.to_string()),
            }
        }
        other => ExprValue::String(other.to_string()),
    }
}

/// `f`, read from the JSON number `n`, as Python's `repr(float)` writes it.
/// `f` has passed `Float64::new`, which drops the sign of zero, so the sign
/// is read from `n`.
fn python_float_text(f: f64, n: &serde_json::Number) -> String {
    if f == 0.0 && n.as_f64().is_some_and(f64::is_sign_negative) {
        "-0.0".to_string()
    } else {
        openjd_expr::value::format_float(f)
    }
}

/// Parse `--task-param` arguments into a single task parameter set.
pub fn parse_task_params(
    args: &[String],
) -> Result<HashMap<String, String>, Box<dyn std::error::Error>> {
    let mut params = HashMap::new();
    let mut errors = Vec::new();
    for arg in args {
        let arg = arg.trim();
        if let Some((name, value)) = arg.split_once('=') {
            if !name.is_empty() && !value.is_empty() {
                if params.contains_key(name) {
                    errors.push(format!(
                        "Task parameter '{name}' has been defined more than once."
                    ));
                } else {
                    params.insert(name.to_string(), value.to_string());
                }
            } else {
                errors.push(format!(
                    "Task parameter '{arg}' defined incorrectly. Expected '<NAME>=<VALUE>' format."
                ));
            }
        } else {
            errors.push(format!(
                "Task parameter '{arg}' defined incorrectly. Expected '<NAME>=<VALUE>' format."
            ));
        }
    }
    if !errors.is_empty() {
        let msg = errors
            .iter()
            .map(|e| format!("\n - {e}"))
            .collect::<String>();
        return Err(format!("Found the following errors collecting Task parameters:{msg}").into());
    }
    Ok(params)
}

/// Parse `--tasks` argument into a list of task parameter sets.
pub fn parse_tasks_arg(
    arg: &str,
) -> Result<Vec<HashMap<String, String>>, Box<dyn std::error::Error>> {
    let arg = arg.trim();
    let raw: serde_json::Value = if arg.starts_with("file://") {
        let path = std::path::Path::new(arg.trim_start_matches("file://"));
        let content = read_input_file_with(
            path,
            Some(MAX_FILE_INPUT_SIZE),
            || format!("Provided tasks file '{}' does not exist.", path.display()),
            || format!("Cannot read tasks file '{}'", path.display()),
        )?;
        openjd_model::template::parse::document_string_to_value(
            &content,
            crate::common::document_type(path),
            &openjd_model::CallerLimits::default(),
        )
        .map_err(|e| {
            format!(
                "Tasks file '{}' is formatted incorrectly: {e}",
                path.display()
            )
        })?
    } else {
        serde_json::from_str(arg)
            .map_err(|_| "--tasks argument must be a JSON encoded list of maps or a string with the file:// prefix.")?
    };

    let arr = raw
        .as_array()
        .ok_or("--tasks argument must be a list of maps from string to string when decoded.")?;
    let mut result = Vec::new();
    for item in arr {
        let obj = item
            .as_object()
            .ok_or("--tasks argument must be a list of maps from string to string when decoded.")?;
        let mut map = HashMap::new();
        for (k, v) in obj {
            let s = match v {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                _ => return Err(
                    "--tasks argument must be a list of maps from string to string when decoded."
                        .into(),
                ),
            };
            map.insert(k.clone(), s);
        }
        result.push(map);
    }
    Ok(result)
}

/// Coerce string task parameter values to the types declared in the parameter space.
pub fn coerce_task_params(
    params: &HashMap<String, String>,
    space: &openjd_model::job::StepParameterSpace,
) -> Result<openjd_model::types::TaskParameterSet, Box<dyn std::error::Error>> {
    use openjd_model::job::TaskParameter;
    use openjd_model::types::{TaskParameterType, TaskParameterValue};

    let mut result = openjd_model::types::TaskParameterSet::new();
    let mut errors = Vec::new();

    for name in params.keys() {
        if !space.task_parameter_definitions.contains_key(name) {
            errors.push(format!("Unknown task parameter '{name}'."));
        }
    }
    for name in space.task_parameter_definitions.keys() {
        if !params.contains_key(name) {
            errors.push(format!("Missing task parameter '{name}'."));
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("\n").into());
    }

    for (name, value) in params {
        let tp = &space.task_parameter_definitions[name];
        let (param_type, expr_value) = match tp {
            // INT and FLOAT values are numeric strings: white space around
            // the number is ignored, as in a template (Template Schemas §7.5).
            TaskParameter::Int { .. } => {
                let v: i64 = value
                    .trim()
                    .parse()
                    .map_err(|_| format!("Task parameter '{name}': expected INT, got '{value}'"))?;
                (TaskParameterType::Int, openjd_expr::ExprValue::Int(v))
            }
            TaskParameter::Float { .. } => {
                let v: f64 = value.trim().parse().map_err(|_| {
                    format!("Task parameter '{name}': expected FLOAT, got '{value}'")
                })?;
                if !v.is_finite() {
                    return Err(format!(
                        "Task parameter '{name}': value must be finite, got '{value}'"
                    )
                    .into());
                }
                let float = openjd_expr::value::Float64::new(v).map_err(|e| {
                    format!("Task parameter '{name}': invalid float '{value}': {e}")
                })?;
                (
                    TaskParameterType::Float,
                    openjd_expr::ExprValue::Float(float),
                )
            }
            TaskParameter::String { .. } => (
                TaskParameterType::String,
                openjd_expr::ExprValue::String(value.clone()),
            ),
            TaskParameter::Path { .. } => (
                TaskParameterType::Path,
                openjd_expr::ExprValue::new_path(value.clone(), openjd_expr::PathFormat::host()),
            ),
            TaskParameter::ChunkInt { chunks, .. } => {
                let r: openjd_expr::RangeExpr =
                    value.parse().map_err(|e: openjd_expr::ExpressionError| {
                        format!("Task parameter '{name}': invalid range expression '{value}': {e}")
                    })?;
                // A CONTIGUOUS chunk is always written <N>-<M>, even with one
                // or two values (Template Schemas §3.4.1.5), as the chunks the
                // model builds are.
                let contiguous =
                    chunks.range_constraint == openjd_model::template::RangeConstraint::Contiguous;
                let r = r.with_contiguous(contiguous);
                (
                    TaskParameterType::ChunkInt,
                    openjd_expr::ExprValue::RangeExpr(r),
                )
            }
        };
        result.insert(
            name.clone(),
            TaskParameterValue {
                param_type,
                value: expr_value,
            },
        );
    }
    Ok(result)
}

/// Load path mapping rules from a file or inline JSON string.
pub fn load_path_mapping_rules(
    path: &Option<String>,
) -> Result<Vec<PathMappingRule>, Box<dyn std::error::Error>> {
    let Some(path_str) = path else {
        return Ok(Vec::new());
    };
    let path_str = path_str.trim();

    let content = if path_str.starts_with("file://") {
        let file_path = std::path::Path::new(path_str.trim_start_matches("file://"));
        read_input_file_with(
            file_path,
            Some(MAX_FILE_INPUT_SIZE),
            || {
                format!(
                    "Path mapping rules file '{}' does not exist.",
                    file_path.display()
                )
            },
            || {
                format!(
                    "Cannot read path mapping rules file '{}'",
                    file_path.display()
                )
            },
        )?
    } else {
        path_str.to_string()
    };

    let doc: serde_json::Value = serde_json::from_str(&content)
        .map_err(|e| format!("Path mapping rules must be valid JSON: {e}"))?;

    if !doc.is_object() {
        return Err(
            "Path mapping rules must be an object with 'version' and 'path_mapping_rules' fields"
                .into(),
        );
    }
    match doc.get("version").and_then(|v| v.as_str()) {
        Some("pathmapping-1.0") => {}
        _ => {
            return Err(
                "Path mapping rules must have a 'version' value of 'pathmapping-1.0'".into(),
            )
        }
    }
    let rules = doc
        .get("path_mapping_rules")
        .and_then(|v| v.as_array())
        .ok_or("Path mapping rules must contain a list named 'path_mapping_rules'")?;
    let rules: Vec<PathMappingRule> = rules
        .iter()
        .map(|r| serde_json::from_value(r.clone()))
        .collect::<Result<_, _>>()?;
    // Reject an invalid rule here (a relative source path, a path over
    // MAX_PATH_LEN, or a trie over the default size limit), naming the
    // rule, rather than when the session starts.
    openjd_sessions::path_mapping::PathMapper::new(rules.clone())
        .map_err(|e| format!("Invalid path mapping rules: {e}"))?;
    Ok(rules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn yaml_tasks_preserve_boolean_shorthands_as_strings() {
        let mut file = tempfile::NamedTempFile::with_suffix(".yaml").unwrap();
        for value in ["yes", "no", "on", "off", "y", "n"] {
            writeln!(file, "- Value: {value}").unwrap();
        }
        let arg = format!("file://{}", file.path().display());

        let tasks = parse_tasks_arg(&arg).unwrap();

        assert_eq!(tasks.len(), 6);
        for (task, expected) in tasks.iter().zip(["yes", "no", "on", "off", "y", "n"]) {
            assert_eq!(task["Value"], expected);
        }
    }

    #[test]
    fn yaml_tasks_keep_wrong_case_core_scalars_as_strings() {
        // YAML 1.2 Core resolves only lowercase, capitalized and uppercase
        // spellings of true, false, null and the non-finite floats. Any
        // other casing is a string, as in the Python implementation.
        let values = ["tRUE", "FAlse", "NUlL", ".NAn", "-.iNF"];
        let mut file = tempfile::NamedTempFile::with_suffix(".yaml").unwrap();
        for value in values {
            writeln!(file, "- Value: {value}").unwrap();
        }
        let arg = format!("file://{}", file.path().display());

        let tasks = parse_tasks_arg(&arg).unwrap();

        assert_eq!(tasks.len(), values.len());
        for (task, expected) in tasks.iter().zip(values) {
            assert_eq!(task["Value"], expected);
        }
    }

    #[test]
    fn yaml_tasks_reject_core_tag_with_wrong_case_value() {
        // An explicit `!!bool` or `!!float` tag only accepts that type's
        // YAML 1.2 Core spellings, so the tasks file is not valid YAML.
        for (value, expected) in [
            (
                "!!bool tRUE",
                "Validation error: The document is not a valid YAML document. error: line 1 \
                 column 17: invalid boolean (strict mode expects true/false)\n --> <input>:1:17\n  |\n1 | - Value: !!bool tRUE\n  |                 ^ \
                 invalid boolean (strict mode expects true/false)",
            ),
            (
                "!!float .NAn",
                "Validation error: The document is not a valid YAML document. error: line 1 \
                 column 18: invalid floating point\n --> <input>:1:18\n  |\n1 \
                 | - Value: !!float .NAn\n  |                  ^ invalid floating point",
            ),
        ] {
            let mut file = tempfile::NamedTempFile::with_suffix(".yaml").unwrap();
            writeln!(file, "- Value: {value}").unwrap();
            let arg = format!("file://{}", file.path().display());

            let err = parse_tasks_arg(&arg).unwrap_err();

            assert_eq!(
                err.to_string(),
                format!(
                    "Tasks file '{}' is formatted incorrectly: {expected}",
                    file.path().display()
                ),
                "{value}"
            );
        }
    }

    #[test]
    fn yaml_tasks_keep_non_finite_floats_as_strings() {
        // Task parameter values are strings, so YAML's non-finite float
        // spellings must reach validation as text rather than be rejected
        // by the YAML parser or lost as JSON null.
        let mut file = tempfile::NamedTempFile::with_suffix(".yaml").unwrap();
        for value in [".nan", ".inf", "-.inf"] {
            writeln!(file, "- Value: {value}").unwrap();
        }
        let arg = format!("file://{}", file.path().display());

        let tasks = parse_tasks_arg(&arg).unwrap();

        assert_eq!(tasks.len(), 3);
        for (task, expected) in tasks.iter().zip([".nan", ".inf", "-.inf"]) {
            assert_eq!(task["Value"], expected);
        }
    }

    /// Write `content` to a temporary file with `suffix` and return it with
    /// its `--tasks` argument.
    fn tasks_file(suffix: &str, content: &str) -> (tempfile::NamedTempFile, String) {
        let mut file = tempfile::NamedTempFile::with_suffix(suffix).unwrap();
        file.write_all(content.as_bytes()).unwrap();
        let arg = format!("file://{}", file.path().display());
        (file, arg)
    }

    /// Run `f` on a thread with a stack large enough for the parser and
    /// `serde_json::Value` to recurse to the depth budget in a debug build.
    fn with_large_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(f)
            .unwrap()
            .join()
            .unwrap()
    }

    #[test]
    fn yaml_tasks_accept_one_anchor_aliased_by_every_task() {
        // A YAML writer emits one anchor for a parameter set that many tasks
        // share; 150 aliases of it are 151 tasks.
        let mut content = String::from("- &t {Frame: 1}\n");
        for _ in 0..150 {
            content.push_str("- *t\n");
        }
        let (_file, arg) = tasks_file(".yaml", &content);

        let tasks = parse_tasks_arg(&arg).unwrap();

        assert_eq!(tasks.len(), 151);
        assert!(tasks.iter().all(|task| task["Frame"] == "1"));
    }

    #[test]
    fn tasks_files_nested_within_the_depth_limits_are_not_task_lists() {
        // A task list is a list of maps of scalars, so nested lists parse up
        // to the parser's depth limit, 127 levels for JSON and
        // MAX_DOCUMENT_DEPTH (128) for YAML, and are then refused for their
        // shape.
        let cases = [3, 64, 65, 127]
            .into_iter()
            .flat_map(|depth| [(depth, ".json"), (depth, ".yaml")])
            .chain([(128, ".yaml")]);
        for (depth, suffix) in cases {
            let content = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
            let err = with_large_stack(move || {
                let (_file, arg) = tasks_file(suffix, &content);
                parse_tasks_arg(&arg).unwrap_err().to_string()
            });
            assert_eq!(
                err, "--tasks argument must be a list of maps from string to string when decoded.",
                "{depth} levels, {suffix}"
            );
        }
    }

    #[test]
    fn tasks_files_nested_past_the_depth_limits_fail_to_parse() {
        let (json_path, json_err, yaml_path, yaml_err) = with_large_stack(|| {
            let (json, json_arg) =
                tasks_file(".json", &format!("{}{}", "[".repeat(128), "]".repeat(128)));
            let (yaml, yaml_arg) =
                tasks_file(".yaml", &format!("{}{}", "[".repeat(129), "]".repeat(129)));
            (
                json.path().display().to_string(),
                parse_tasks_arg(&json_arg).unwrap_err().to_string(),
                yaml.path().display().to_string(),
                parse_tasks_arg(&yaml_arg).unwrap_err().to_string(),
            )
        });
        assert_eq!(
            json_err,
            format!(
                "Tasks file '{json_path}' is formatted incorrectly: Validation error: The \
                 document is not a valid JSON document. recursion limit exceeded at line 1 \
                 column 128"
            )
        );
        assert_eq!(
            yaml_err,
            format!(
                "Tasks file '{yaml_path}' is formatted incorrectly: {}",
                concat!(
                    "Validation error: The document is not a valid YAML document. error: line 1 ",
                    "column 129: budget breached: Depth { depth: 129 }\n",
                    " --> <input>:1:66\n",
                    "  |\n",
                    "1 | …[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]…\n",
                    "  |                                                                  ^ budget breached: Depth { depth: 129 }",
                )
            )
        );
    }

    /// `- {<<: {<<: ... {Frame: 1}}}` with `merges` nested merge keys: the
    /// task list, one map and `merges` merged maps are `merges + 2` levels
    /// of YAML source that flatten to one task.
    fn nested_merge_task_list(merges: usize) -> String {
        format!(
            "- {}{{Frame: 1}}{}\n",
            "{<<: ".repeat(merges),
            "}".repeat(merges)
        )
    }

    #[test]
    fn yaml_tasks_with_merge_keys_nested_within_the_depth_budget_flatten_to_one_task() {
        // YAML merge keys flatten nesting, so a valid task list can be as deep
        // in its source as the depth budget allows: 126 merges are 128 levels.
        for merges in [62, 63, 126] {
            let tasks = with_large_stack(move || {
                let (_file, arg) = tasks_file(".yaml", &nested_merge_task_list(merges));
                parse_tasks_arg(&arg).unwrap()
            });
            assert_eq!(
                tasks,
                vec![HashMap::from([("Frame".to_string(), "1".to_string())])],
                "{merges} merges"
            );
        }
    }

    #[test]
    fn yaml_tasks_with_merge_keys_nested_past_the_depth_budget_fail_to_parse() {
        let (path, err) = with_large_stack(|| {
            let (file, arg) = tasks_file(".yaml", &nested_merge_task_list(127));
            (
                file.path().display().to_string(),
                parse_tasks_arg(&arg).unwrap_err().to_string(),
            )
        });
        assert_eq!(
            err,
            format!(
                "Tasks file '{path}' is formatted incorrectly: {}",
                concat!(
                    "Validation error: The document is not a valid YAML document. error: line 1 ",
                    "column 638: budget breached: Depth { depth: 129 }\n",
                    " --> <input>:1:66\n",
                    "  |\n",
                    "1 | …<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {Frame: 1}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}…\n",
                    "  |                                                                  ^ budget breached: Depth { depth: 129 }",
                )
            )
        );
    }

    /// `count` tasks in a chain of anchored merges: the first task is built
    /// from `nested` nested merge keys, and each later task merges the one
    /// before it, so each adds a merged mapping to the depth although its
    /// line of the source is two levels.
    fn merge_chain_task_list(nested: usize, count: usize) -> String {
        let mut doc = format!(
            "- &m0 {}{{Frame: 1}}{}\n",
            "{<<: ".repeat(nested),
            "}".repeat(nested)
        );
        for i in 1..count {
            doc.push_str(&format!("- &m{i} {{<<: *m{}, Frame: 1}}\n", i - 1));
        }
        doc
    }

    #[test]
    fn yaml_tasks_in_a_merge_chain_count_toward_the_depth_budget() {
        // A chain of 64 tasks is 65 levels with the task list and parses. The
        // third task of a chain that starts from 124 nested merges is 128
        // levels and parses; from 125 nested merges it is 129 levels and
        // breaches the budget.
        let (chain, within, path, err) = with_large_stack(|| {
            let (_chain, chain_arg) = tasks_file(".yaml", &merge_chain_task_list(0, 64));
            let (_within, within_arg) = tasks_file(".yaml", &merge_chain_task_list(124, 3));
            let (past, past_arg) = tasks_file(".yaml", &merge_chain_task_list(125, 3));
            (
                parse_tasks_arg(&chain_arg).unwrap(),
                parse_tasks_arg(&within_arg).unwrap(),
                past.path().display().to_string(),
                parse_tasks_arg(&past_arg).unwrap_err().to_string(),
            )
        });
        let one_task = HashMap::from([("Frame".to_string(), "1".to_string())]);
        assert_eq!(chain, vec![one_task.clone(); 64]);
        assert_eq!(within, vec![one_task; 3]);
        assert_eq!(
            err,
            format!(
                "Tasks file '{path}' is formatted incorrectly: {}",
                concat!(
                    "Validation error: The document is not a valid YAML document. error: line 3 column 12: budget breached: Depth { depth: 129 }\n",
                    " --> <input>:3:12\n",
                    "  |\n",
                    "1 | - &m0 {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: …\n",
                    "2 | - &m1 {<<: *m0, Frame: 1}\n",
                    "3 | - &m2 {<<: *m1, Frame: 1}\n",
                    "  |            ^ the value is used here\n",
                    "  | This value comes indirectly from the anchor at line 1 column 632:\n",
                    "  |\n",
                    "1 | …<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {Frame: 1}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}…\n",
                    "  |                                                                  ^ defined here\n",
                    "2 | …\n",
                    "3 | …\n",
                    "  |\n",
                )
            )
        );
    }
}
