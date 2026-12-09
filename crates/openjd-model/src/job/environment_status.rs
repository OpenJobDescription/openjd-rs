// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! What job creation decided about each Step's Environments (`ENV_PARAMS`),
//! kept on the Job: [`Step::environment_statuses`](super::Step::environment_statuses).

use serde::{Deserialize, Serialize};

use super::Document;

/// Whether one Step's Sessions enter an Environment they considered, and
/// if not, which decision of Template Schemas §7.4.1 left it out.
///
/// Serialized as `"ENTERED"` or `"DECLINED"`. Attached Environment
/// Templates will add statuses, so a `match` needs a wildcard arm; a
/// reader of the JSON from before a status was added rejects it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum EnvironmentStatus {
    /// The Step's Sessions enter it.
    Entered,
    /// A `BY_DEFAULT` Environment that a disabled `environment:` entry of
    /// the Step declines (§3.2 item 3.2, §7.4.1 step 4).
    Declined,
}

/// Where an Environment of a Job comes from, the parts of the Job's
/// Environment order (Template Schemas §1.1 item 7).
///
/// Serialized as `"JOB"` or `"STEP"`. Attached Environment Templates will
/// add a scope, so a `match` needs a wildcard arm; a reader of the JSON
/// from before a scope was added rejects it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum EnvironmentScope {
    /// A `jobEnvironments` entry of the Job Template.
    Job,
    /// A `stepEnvironments` entry of the Step.
    Step,
}

/// One Environment a Step's Sessions considered, and whether they enter it
/// ([`StepEnvironmentStatuses::environments`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepEnvironmentStatus {
    /// The document that declares it: [`Document::JobTemplate`].
    pub document: Document,
    /// The Environment's `name`, as
    /// [`EnvironmentRef::environment`](super::EnvironmentRef::environment)
    /// names it.
    pub environment: String,
    /// Its part of the Job's Environment order.
    pub scope: EnvironmentScope,
    /// Whether the Step's Sessions enter it, or why not.
    pub status: EnvironmentStatus,
}

/// An enabled `environment:` entry with `required: false` that resolved to
/// no Environment (Template Schemas §3.2.1 item 2), so it has no effect.
/// Job creation reports no warning for it; this record is how a consumer
/// learns of it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionalEntryNotFound {
    /// The entry's 0-based position in the Step's `dependencies` list.
    pub dependency_index: usize,
    /// The Environment name the entry gives.
    pub environment: String,
}

/// Every Environment one Step considered, with whether its Sessions enter
/// it, and its optional `environment:` entries that named nothing: what
/// job creation decided about the Step's Environments (Template Schemas
/// §7.4.1 steps 3 and 4).
///
/// An Environment is *considered* by a Step when the Step's Sessions would
/// enter it by its `activation` (Template Schemas §4 item 4): every
/// `ALWAYS` and `BY_DEFAULT` Environment, every `ON_REQUEST` one an enabled
/// `environment:` entry of the Step requests, and every Step Environment of
/// the Step. An `ON_REQUEST` Environment the Step does not request is not
/// listed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepEnvironmentStatuses {
    /// The considered Environments in the Job's Environment order: the Job
    /// Template's `jobEnvironments`, then the Step's `stepEnvironments`,
    /// each in written order. The `Entered` ones of scope
    /// [`EnvironmentScope::Job`], in this order, are the Job Environments
    /// the Step's Sessions enter
    /// ([`Step::entered_job_environments`](super::Step::entered_job_environments)).
    pub environments: Vec<StepEnvironmentStatus>,
    /// The Step's enabled `required: false` entries that named no
    /// Environment, in `dependencies` order. Not serialized when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub optional_entries_not_found: Vec<OptionalEntryNotFound>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The persisted JSON of each status shape, and its round trip.
    #[test]
    fn statuses_serialize_as_documented_and_round_trip() {
        let full = StepEnvironmentStatuses {
            environments: vec![
                StepEnvironmentStatus {
                    document: Document::JobTemplate,
                    environment: "A".to_string(),
                    scope: EnvironmentScope::Job,
                    status: EnvironmentStatus::Declined,
                },
                StepEnvironmentStatus {
                    document: Document::JobTemplate,
                    environment: "L".to_string(),
                    scope: EnvironmentScope::Step,
                    status: EnvironmentStatus::Entered,
                },
            ],
            optional_entries_not_found: vec![OptionalEntryNotFound {
                dependency_index: 2,
                environment: "Missing".to_string(),
            }],
        };
        let full_json = concat!(
            r#"{"environments":["#,
            r#"{"document":{"kind":"JobTemplate"},"environment":"A","scope":"JOB","status":"DECLINED"},"#,
            r#"{"document":{"kind":"JobTemplate"},"environment":"L","scope":"STEP","status":"ENTERED"}],"#,
            r#""optionalEntriesNotFound":[{"dependencyIndex":2,"environment":"Missing"}]}"#
        );
        let empty = StepEnvironmentStatuses::default();
        for (statuses, json) in [(full, full_json), (empty, r#"{"environments":[]}"#)] {
            assert_eq!(serde_json::to_string(&statuses).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<StepEnvironmentStatuses>(json).unwrap(),
                statuses
            );
        }
    }
}
