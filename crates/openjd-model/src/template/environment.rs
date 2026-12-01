// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Environment types per spec §4.

use super::actions::EnvironmentActions;
use super::constrained_strings::Description;
use super::env_parameters::EnvironmentParameterDefinition;
use super::expr_field::ExprField;
use super::host_requirements::HostRequirements;
use crate::format_string::FormatString;
use crate::types::{EndOfLine, FileType};
use serde::Deserialize;
use std::collections::HashMap;

/// §4 Environment
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct Environment {
    pub name: String,
    pub description: Option<Description>,
    /// §4 item 3 `envParameterDefinitions` (`ENV_PARAMS` extension): the
    /// parameters a Step may supply through an `environment:` entry of its
    /// `dependencies`. Template validation rejects the field without
    /// `ENV_PARAMS` and on a `stepEnvironments` entry, and checks the
    /// number of definitions, their names and each definition's own
    /// constraints (§4.5). Job creation does not read it.
    #[serde(default, deserialize_with = "super::deserialize_present")]
    pub env_parameter_definitions: Option<Vec<EnvironmentParameterDefinition>>,
    /// §4 item 4 `activation` (`ENV_PARAMS` extension): which Sessions enter
    /// this Environment. Absent means [`EnvironmentActivation::ByDefault`] in
    /// a document that lists `ENV_PARAMS`; see [`activation`](Self::activation).
    /// Template validation rejects the field without `ENV_PARAMS` and on a
    /// `stepEnvironments` entry. Job creation does not read it.
    #[serde(default, deserialize_with = "super::deserialize_present")]
    pub activation: Option<EnvironmentActivation>,
    /// §4 item 5 `hostRequirements` (`ENV_PARAMS` extension): requirements
    /// on the Worker Host that every Session entering this Environment must
    /// satisfy, with the Step's type and constraints (§3.3), each object
    /// checked on its own. The §3.3 rules that `ENV_PARAMS` relaxes, such
    /// as an empty object meaning no requirements, are not relaxed yet, so
    /// they hold here as for a Step. Template validation rejects the field without
    /// `ENV_PARAMS` and on a `stepEnvironments` entry. Job creation does not
    /// read it.
    #[serde(default, deserialize_with = "super::deserialize_present")]
    pub host_requirements: Option<HostRequirements>,
    /// §4 item 6 `enableIf` (`ENV_PARAMS` extension): an expression field of
    /// type `bool` (§7.6) deciding whether a Step's Sessions enter this
    /// Environment. Permitted on every position: a `jobEnvironments` entry,
    /// a `stepEnvironments` entry, and an Environment Template's
    /// `environment`. Template validation rejects the field without
    /// `ENV_PARAMS`; it does not check its value. Job creation does not read
    /// it.
    #[serde(default, deserialize_with = "super::expr_field::deserialize_enable_if")]
    pub enable_if: Option<ExprField>,
    /// §4 item 7 `exclusiveGroup` (`ENV_PARAMS` extension): a name shared
    /// by Environments of which a Step's Sessions enter at most one.
    /// Template validation checks that the value is an `<Identifier>`
    /// (§7.1), and rejects the field without `ENV_PARAMS`, on a
    /// `stepEnvironments` entry, and on an Environment with `activation:
    /// ALWAYS` (constraint 1). Job creation does not read it.
    #[serde(default, deserialize_with = "super::deserialize_present")]
    pub exclusive_group: Option<String>,
    pub script: Option<EnvironmentScript>,
    pub variables: Option<HashMap<String, FormatString>>,
}

/// §4.1 EnvironmentScript
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct EnvironmentScript {
    #[serde(rename = "let")]
    pub let_bindings: Option<Vec<String>>,
    pub actions: EnvironmentActions,
    pub embedded_files: Option<Vec<EmbeddedFile>>,
}

/// §6 EmbeddedFile
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct EmbeddedFile {
    pub name: String,
    #[serde(rename = "type")]
    pub file_type: FileType,
    pub filename: Option<String>,
    pub data: Option<FormatString>,
    pub runnable: Option<bool>,
    #[serde(rename = "endOfLine")]
    pub end_of_line: Option<EndOfLine>,
}

impl Environment {
    /// `activation` with its default applied (§4 item 4: absent means
    /// `BY_DEFAULT`), as it applies in a document that lists `ENV_PARAMS`.
    #[must_use]
    pub fn activation(&self) -> EnvironmentActivation {
        self.activation.unwrap_or_default()
    }

    /// Whether the Environment defines any of the `WRAP_ACTIONS` hooks
    /// (RFC 0008), which the single-layer rule counts.
    pub(crate) fn defines_wrap_hooks(&self) -> bool {
        self.script
            .as_ref()
            .is_some_and(|s| s.actions.has_any_wrap_hook())
    }
}

/// §4 item 4 `<EnvironmentActivation>` (`ENV_PARAMS` extension): which
/// Sessions of a Job enter an Environment. Values are case-sensitive; an
/// unrecognized value is rejected at decode (constraint 1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EnvironmentActivation {
    /// `ALWAYS`: every Session of the Job enters the Environment, and it
    /// cannot be disabled or declined (§4 item 4, §3.2.2 item 6).
    Always,
    /// `BY_DEFAULT`: every Session of the Job enters the Environment,
    /// except the Sessions of a Step that declines it or for which it is
    /// disabled (§4 items 4, 6 and 7, §3.2 item 3.2). The default in a
    /// document that lists `ENV_PARAMS`.
    #[default]
    ByDefault,
    /// `ON_REQUEST`: only the Sessions of a Step that requests the
    /// Environment through an enabled `environment:` entry of its
    /// `dependencies` enter it (§4 item 4).
    OnRequest,
}

impl EnvironmentActivation {
    /// Whether an Environment with this `activation` may have an
    /// `exclusiveGroup`: not `ALWAYS` (§4 item 7 constraint 1).
    pub(crate) fn allows_group(self) -> bool {
        match self {
            Self::Always => false,
            Self::ByDefault | Self::OnRequest => true,
        }
    }

    /// The value as a template writes it: `ALWAYS`, `BY_DEFAULT`, or
    /// `ON_REQUEST`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Always => "ALWAYS",
            Self::ByDefault => "BY_DEFAULT",
            Self::OnRequest => "ON_REQUEST",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activation_decodes_case_sensitively_with_by_default_as_default() {
        for (written, want) in [
            ("ALWAYS", EnvironmentActivation::Always),
            ("BY_DEFAULT", EnvironmentActivation::ByDefault),
            ("ON_REQUEST", EnvironmentActivation::OnRequest),
        ] {
            let got: EnvironmentActivation =
                serde_json::from_value(serde_json::json!(written)).unwrap();
            assert_eq!(got, want);
            assert_eq!(got.as_str(), written);
        }
        assert!(
            serde_json::from_value::<EnvironmentActivation>(serde_json::json!("always")).is_err()
        );
        assert_eq!(
            EnvironmentActivation::default(),
            EnvironmentActivation::ByDefault
        );
    }

    #[test]
    fn only_always_does_not_allow_a_group() {
        assert!(!EnvironmentActivation::Always.allows_group());
        assert!(EnvironmentActivation::ByDefault.allows_group());
        assert!(EnvironmentActivation::OnRequest.allows_group());
    }
}
