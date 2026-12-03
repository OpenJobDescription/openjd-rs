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
/// when the value is decoded, so a literal is kept as written. Template
/// validation checks a format string's expressions against its scope
/// (pass 8), and does not check a literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvironmentParameterValue {
    /// A string containing `{{`, parsed as a format string.
    FormatString(FormatString),
    /// Any other value, exactly as written: a string without `{{`, a
    /// number, a bool, a list, or an object or `null`, which no parameter
    /// type accepts.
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
/// Keys are kept as plain strings, so a key that is not an `<Identifier>`
/// decodes and can be reported at its own path. The map is ordered by
/// key: the workspace's `serde_json` has no `preserve_order` feature, so a
/// template's map reaches the decoder sorted by key and written order is
/// not available to keep.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct EnvironmentParameterValueMap(pub BTreeMap<String, EnvironmentParameterValue>);

impl EnvironmentParameterValueMap {
    /// Iterate the entries in key order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &EnvironmentParameterValue)> {
        self.0.iter()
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
            // A list is a literal even when an element contains `{{`.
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
}
