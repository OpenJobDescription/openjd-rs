// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Environment template per spec §1.2.

use super::constrained_strings::ExtensionName;
use super::environment::Environment;
use super::parameters::JobParameterDefinition;
use serde::Deserialize;

/// §1.2 EnvironmentTemplate
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct EnvironmentTemplate {
    pub specification_version: String,
    /// §1.2 item 2 `$schema`: accepted and ignored, for JSON-editing IDEs.
    #[serde(rename = "$schema")]
    pub schema: Option<String>,
    pub extensions: Option<Vec<ExtensionName>>,
    pub parameter_definitions: Option<Vec<JobParameterDefinition>>,
    pub environment: Environment,
}

impl EnvironmentTemplate {
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn environment(&self) -> &Environment {
        &self.environment
    }

    /// The template's own profile: its specification revision and the
    /// extensions it declares, as [`JobTemplate::profile`](super::JobTemplate::profile)
    /// gives a Job Template's. An extension applies to the document that
    /// lists it (Template Schemas §1.2 item 3), so the merge of Job
    /// Parameter definitions applies each template's own RANGE_EXPR length
    /// rule (§2.10).
    pub fn profile(&self) -> crate::ModelProfile {
        crate::ModelProfile::of_document(
            &self.specification_version,
            self.extensions.iter().flatten().map(|e| e.as_str()),
        )
    }

    /// [`profile`](Self::profile) wrapped in a
    /// [`ValidationContext`](crate::types::ValidationContext) with default
    /// caller limits.
    pub fn default_validation_context(&self) -> crate::types::ValidationContext {
        crate::types::ValidationContext::from_profile(self.profile())
    }
}
