// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Job template per spec §1.1.

use super::constrained_strings::{Description, ExtensionName};
use super::environment::Environment;
use super::parameters::JobParameterDefinition;
use super::step::StepTemplate;
use crate::format_string::FormatString;
use serde::Deserialize;

/// §1.1 JobTemplate
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct JobTemplate {
    pub specification_version: String,
    #[serde(rename = "$schema")]
    pub schema: Option<String>,
    pub extensions: Option<Vec<ExtensionName>>,
    pub name: FormatString,
    pub description: Option<Description>,
    pub parameter_definitions: Option<Vec<JobParameterDefinition>>,
    pub job_environments: Option<Vec<Environment>>,
    pub steps: Vec<StepTemplate>,
}

impl JobTemplate {
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn name(&self) -> &FormatString {
        &self.name
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn description(&self) -> Option<&str> {
        self.description.as_ref().map(|d| d.0.as_str())
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn parameter_definitions_list(&self) -> &[JobParameterDefinition] {
        match &self.parameter_definitions {
            Some(defs) => defs,
            None => &[],
        }
    }

    /// Derive the [`ModelProfile`](crate::ModelProfile) described by
    /// this template: the revision from `specificationVersion` and the
    /// extensions set declared on the template.
    ///
    /// Entries in the `extensions` list that don't name a known
    /// [`ModelExtension`](crate::types::ModelExtension) are silently
    /// skipped. `ENV_PARAMS` is included: decoding accepts a template that
    /// lists it only with `CallerLimits::accept_unreleased_env_params`, so
    /// it is in the profile of a decoded template only when the caller
    /// opted in. A template deserialized directly, without `decode_*`, is
    /// not validated, and its profile includes `ENV_PARAMS` if it lists it,
    /// so `create_job` needs a context that enables `ENV_PARAMS` for it.
    ///
    /// This is the "what the template says it needs" profile — the one
    /// to pass to sessions, to
    /// [`ModelProfile::to_expr_profile`](crate::ModelProfile::to_expr_profile),
    /// or to wrap in a
    /// [`ValidationContext`](crate::types::ValidationContext) when
    /// calling `create_job`.
    pub fn profile(&self) -> crate::ModelProfile {
        crate::ModelProfile::of_document(
            &self.specification_version,
            self.extensions.iter().flatten().map(|e| e.as_str()),
        )
    }

    /// Convenience: wrap [`profile`](Self::profile) in a
    /// [`ValidationContext`](crate::types::ValidationContext) with
    /// default caller limits. Equivalent to
    /// `ValidationContext::from_profile(self.profile())`.
    ///
    /// This is the "do what the template says" context for `create_job`,
    /// which requires a context whose revision matches the template's
    /// and whose extensions cover everything the template declares.
    /// Callers imposing policy (caller limits, extra extensions) should
    /// layer it on with
    /// [`with_caller_limits`](crate::types::ValidationContext::with_caller_limits)
    /// or build a `ValidationContext` explicitly; note that this
    /// convenience uses **default** caller limits, so a caller that set
    /// limits at decode must carry them here too.
    pub fn default_validation_context(&self) -> crate::types::ValidationContext {
        crate::types::ValidationContext::from_profile(self.profile())
    }
}
