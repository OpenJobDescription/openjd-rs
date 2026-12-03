// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Environment parameter types (`ENV_PARAMS` extension): §4.5
//! `<EnvironmentParameterDefinition>` and the §3.2
//! `<EnvironmentParameterValue>` that both a definition's `default` and a
//! Step's `environment:` entry hold.

use std::collections::BTreeMap;

use super::parameters::JobParameterDefinition;
use crate::format_string::FormatString;
use crate::types::JobParameterType;
use serde::Deserialize;

/// A value written for an Environment parameter: the `default` of an
/// [`EnvironmentParameterDefinition`] or one value of a `<StepDependency>`
/// `environment:` entry's `parameters` (§3.2, §4.5).
///
/// Both positions are `@fmtstring`, and the spec splits them the same way:
/// a string containing `{{` is a format string, which the spec resolves at
/// job creation,
/// and anything else is a literal written as the `default` of a
/// `<JobParameterDefinition>` of the parameter's type is written. Which
/// literals are valid depends on the parameter's type, which is not known
/// when the value is decoded, so a literal is kept as written and checked
/// by template validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvironmentParameterValue {
    /// A string containing `{{`, parsed as a format string.
    FormatString(FormatString),
    /// Any other value, exactly as written: a string without `{{`, a
    /// number, a bool, a list, or (always invalid, reported by template
    /// validation) an object or `null`.
    Literal(serde_json::Value),
}

impl EnvironmentParameterValue {
    /// Classify a value as written. A string containing `{{` is parsed as a
    /// format string, and a parse failure (for example `"a{{b"`, "Braces
    /// mismatch") is returned as the error.
    fn from_json(value: serde_json::Value) -> Result<Self, String> {
        match value {
            serde_json::Value::String(s) if s.contains("{{") => FormatString::new(&s)
                .map(Self::FormatString)
                .map_err(|e| e.to_string()),
            other => Ok(Self::Literal(other)),
        }
    }
}

impl<'de> Deserialize<'de> for EnvironmentParameterValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_json(value).map_err(serde::de::Error::custom)
    }
}

/// The `parameters` map of a `<StepDependency>` `environment:` entry
/// (§3.2 `<EnvironmentParameterValues>`), keyed by parameter name.
///
/// Keys are kept as plain strings so template validation can report a key
/// that is not an `<Identifier>` at its own path. The map is ordered by
/// key: the workspace's `serde_json` has no `preserve_order` feature, so a
/// template's map reaches the decoder sorted by key and written order is
/// not available to keep.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct EnvironmentParameterValueMap(pub BTreeMap<String, EnvironmentParameterValue>);

impl EnvironmentParameterValueMap {
    /// The number of entries.
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// True when the map has no entries.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterate the entries in key order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &EnvironmentParameterValue)> {
        self.0.iter()
    }

    /// The value supplied for `name`, if any.
    #[must_use]
    pub(crate) fn get(&self, name: &str) -> Option<&EnvironmentParameterValue> {
        self.0.get(name)
    }
}

/// §4.5 `<EnvironmentParameterDefinition>` (`ENV_PARAMS` extension).
///
/// It has the shape of a `<JobParameterDefinition>` of the same `type`,
/// except that `default` is a format string, which the spec resolves at
/// job creation, so
/// it cannot be held by the Job Parameter type's typed `default` field
/// (an INT `default` of `"{{Param.Seats}}"` is not an integer). The
/// definition is decoded by removing `default`, decoding the rest as a
/// [`JobParameterDefinition`] (whose `default` is then always `None`),
/// and keeping `default` as an [`EnvironmentParameterValue`].
///
/// Every field of that shape is permitted (§4.5): any type the
/// document allows, `RANGE_EXPR` included, and `userInterface`,
/// `objectType`, and `dataFlow`, which are informational: they describe
/// the parameter to tools and change nothing about job creation or how the
/// Job runs, and an Environment parameter's `dataFlow` does not add to the
/// Job's data flow.
#[derive(Debug, Clone)]
pub struct EnvironmentParameterDefinition {
    /// The definition without its `default`. Decode leaves its typed
    /// `default` field `None`; template validation checks this definition
    /// and not its typed `default`, which belongs in
    /// [`default`](Self::default).
    pub definition: JobParameterDefinition,
    /// The `default`, as written.
    pub default: Option<EnvironmentParameterValue>,
}

impl EnvironmentParameterDefinition {
    /// The parameter's name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.definition.name()
    }

    /// The parameter's type.
    #[must_use]
    pub fn job_param_type(&self) -> JobParameterType {
        self.definition.job_param_type()
    }

    /// The type as the specification spells it (`STRING`, `LIST[PATH]`, ...).
    #[must_use]
    pub fn type_name(&self) -> &str {
        self.definition.type_name()
    }

    /// Check an effective value against this parameter's constraints
    /// (§4.5 item 2): those of the Job Parameter of the same type, with a
    /// RANGE_EXPR's lengths checked as written and in canonical form (§4.5
    /// item 4), and the length limit of §4.5 item 5. `value` is in Job
    /// Parameter form; a RANGE_EXPR is the string as written where there is
    /// one.
    pub(crate) fn check_value_constraints(
        &self,
        value: &openjd_expr::ExprValue,
    ) -> Result<(), String> {
        self.definition
            .check_environment_parameter_constraints(value)?;
        check_value_length(self.name(), self.job_param_type(), value)
    }
}

/// The most characters a STRING or PATH effective value, and each element
/// of a LIST[STRING] or LIST[PATH] one, may have (§4.5 item 5): the maximum
/// length of a `<JobParameterStringValue>` (§2.5). It is the same number as
/// `EffectiveLimits::max_job_param_string_len`, which is not used here
/// because §4.5 item 5 fixes the limit for every profile and caller.
const MAX_VALUE_CHARS: usize = 1024;

/// §4.5 item 5 for a value of parameter `name` of type `pt`. Other types,
/// RANGE_EXPR included, have no such limit here: a RANGE_EXPR's
/// `maxLength` defaults to 1024 (§2.10).
fn check_value_length(
    name: &str,
    pt: JobParameterType,
    value: &openjd_expr::ExprValue,
) -> Result<(), String> {
    use openjd_expr::ExprValue;
    let too_long = |n: usize| n > MAX_VALUE_CHARS;
    match (pt, value) {
        (
            JobParameterType::String | JobParameterType::Path,
            // Callers pass values in Job Parameter form, where a PATH is a
            // string; a `path` value built in code is checked the same way.
            ExprValue::String(v) | ExprValue::Path { value: v, .. },
        ) => {
            let n = v.chars().count();
            if too_long(n) {
                return Err(format!(
                    "Parameter '{name}': value has {n} characters, more than the \
                     {MAX_VALUE_CHARS} an Environment parameter value may have \
                     (Template Schemas §4.5 item 5)"
                ));
            }
        }
        (
            JobParameterType::ListString | JobParameterType::ListPath,
            ExprValue::ListString(items, _) | ExprValue::ListPath(items, _, _),
        ) => {
            for (i, v) in items.iter().enumerate() {
                let n = v.chars().count();
                if too_long(n) {
                    return Err(format!(
                        "Parameter '{name}': item[{i}] has {n} characters, more than the \
                         {MAX_VALUE_CHARS} an element of an Environment parameter value may \
                         have (Template Schemas §4.5 item 5)"
                    ));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

impl<'de> Deserialize<'de> for EnvironmentParameterDefinition {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut value = serde_json::Value::deserialize(deserializer)?;
        let default = match value.as_object_mut() {
            Some(obj) => obj.remove("default"),
            None => {
                return Err(serde::de::Error::custom(
                    "an Environment parameter definition must be an object",
                ))
            }
        };
        let definition: JobParameterDefinition =
            serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        // An explicit `default: null` means no default, as it does for a
        // `<JobParameterDefinition>`, whose typed `default` is an `Option`.
        let default = default
            .filter(|v| !v.is_null())
            .map(EnvironmentParameterValue::from_json)
            .transpose()
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            definition,
            default,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_classification() {
        let fs = EnvironmentParameterValue::from_json(serde_json::json!("{{Param.X}}")).unwrap();
        assert!(
            matches!(&fs, EnvironmentParameterValue::FormatString(f) if f.raw() == "{{Param.X}}")
        );
        for literal in [
            serde_json::json!("plain"),
            serde_json::json!(7),
            // A list is a literal even when an element contains `{{`;
            // template validation rejects such elements.
            serde_json::json!(["{{X}}"]),
        ] {
            assert_eq!(
                EnvironmentParameterValue::from_json(literal.clone()).unwrap(),
                EnvironmentParameterValue::Literal(literal)
            );
        }
    }

    #[test]
    fn unbalanced_braces_are_a_format_string_error() {
        let err = EnvironmentParameterValue::from_json(serde_json::json!("a{{b")).unwrap_err();
        assert_eq!(
            err,
            "Failed to parse interpolation expression at [1, 4]. Reason: Braces mismatch.\n  a{{b\n   ^~"
        );
    }

    #[test]
    fn definition_keeps_default_out_of_the_job_parameter() {
        let d: EnvironmentParameterDefinition = serde_json::from_value(serde_json::json!({
            "name": "Seats", "type": "INT", "default": "{{Param.Seats}}"
        }))
        .unwrap();
        assert_eq!(d.name(), "Seats");
        assert_eq!(d.job_param_type(), JobParameterType::Int);
        assert!(d.definition.default_value().is_none());
        assert!(matches!(
            d.default,
            Some(EnvironmentParameterValue::FormatString(_))
        ));
    }

    fn def(ty: &str) -> EnvironmentParameterDefinition {
        serde_json::from_value(serde_json::json!({"name": "V", "type": ty})).unwrap()
    }

    #[test]
    fn value_length_counts_characters() {
        use openjd_expr::path_mapping::PathFormat;
        use openjd_expr::{ExprType, ExprValue};
        // 'é' is two bytes in UTF-8, so a byte count would reject 1024.
        let ok = "é".repeat(MAX_VALUE_CHARS);
        let long = "é".repeat(MAX_VALUE_CHARS + 1);
        let s = |v: &str| ExprValue::String(v.to_string());
        let p = |v: &str| ExprValue::new_path(v, PathFormat::Posix);
        let ls = |v: &str| ExprValue::make_list(vec![s("a"), s(v)], ExprType::STRING).unwrap();
        let lp = |v: &str| ExprValue::make_list(vec![p("a"), p(v)], ExprType::PATH).unwrap();
        for (ty, value_ok, value_long, item) in [
            ("STRING", s(&ok), s(&long), false),
            ("PATH", s(&ok), s(&long), false),
            ("PATH", p(&ok), p(&long), false),
            ("LIST[STRING]", ls(&ok), ls(&long), true),
            ("LIST[PATH]", ls(&ok), ls(&long), true),
            ("LIST[PATH]", lp(&ok), lp(&long), true),
        ] {
            let d = def(ty);
            assert_eq!(d.check_value_constraints(&value_ok), Ok(()), "{ty}");
            let err = d.check_value_constraints(&value_long).unwrap_err();
            let want = if item {
                "item[1] has 1025 characters"
            } else {
                "value has 1025 characters"
            };
            assert!(err.contains(want), "{ty}: {err}");
        }
    }
}
