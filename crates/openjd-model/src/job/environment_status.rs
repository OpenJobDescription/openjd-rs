// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! What job creation decided about each Step's Environments (`ENV_PARAMS`),
//! kept on the Job: [`Step::environment_statuses`](super::Step::environment_statuses)
//! and [`Step::discarded_host_requirements`](super::Step::discarded_host_requirements).

use serde::{Deserialize, Serialize};

use super::{Document, EnvironmentRef};

/// A host requirement that resolved to nothing for a Step and was
/// discarded (`ENV_PARAMS`, Template Schemas §3.3): an amount whose `min`
/// and `max` both resolved to `null`, or an attribute whose `anyOf` and
/// `allOf`, each written as one expression, resolved to `null`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscardedHostRequirement {
    /// The Environment whose `hostRequirements` held it, by `(document,
    /// environment)`; `None` for the Step's own. Not serialized when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<EnvironmentRef>,
    /// Whether it was an amount or an attribute requirement.
    pub kind: HostRequirementKind,
    /// Its resolved capability name.
    pub name: String,
}

/// The kind of a `hostRequirements` entry (Template Schemas §3.3): the
/// two lists a `<HostRequirements>` has. Serialized as `"AMOUNT"` or
/// `"ATTRIBUTE"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HostRequirementKind {
    /// An `amounts` entry (§3.3.1).
    Amount,
    /// An `attributes` entry (§3.3.2).
    Attribute,
}

impl From<crate::template::validate_v2023_09::helpers::CapabilityKind> for HostRequirementKind {
    fn from(kind: crate::template::validate_v2023_09::helpers::CapabilityKind) -> Self {
        use crate::template::validate_v2023_09::helpers::CapabilityKind;
        match kind {
            CapabilityKind::Amount => Self::Amount,
            CapabilityKind::Attribute => Self::Attribute,
        }
    }
}

/// What job creation decided about one Environment a Step considered:
/// whether the Step's Sessions enter it, and if not, which decision of
/// Template Schemas §7.4.1 left it out.
///
/// Serialized as `"ENTERED"`, `"DECLINED"`, `"DISABLED"`, `"SUPERSEDED"`
/// or `"NOT_KNOWN"`. `Entered` is the only status
/// whose Environment a Session enters: for a row of a scope other than
/// [`EnvironmentScope::Step`], every other status, including any a later
/// version adds, means it is not entered. So a reader decodes a status it
/// does not know as [`Unrecognized`](Self::Unrecognized) and treats it as
/// not entered. The Step Environments a Session enters are the Step's
/// `step_environments`, which its `Step`-scope rows only record. Later
/// versions will add statuses, so a `match` needs a wildcard arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum EnvironmentStatus {
    /// Job creation decided the Step's Sessions enter it. For a row of a
    /// scope other than [`EnvironmentScope::Step`], the only status whose
    /// Environment is entered.
    Entered,
    /// A `BY_DEFAULT` Environment that a disabled `environment:` entry of
    /// the Step declines (§3.2 item 3.2, §7.4.1 step 4). Its own `enableIf`
    /// is not evaluated for the Step.
    Declined,
    /// Its own `enableIf` (§4 item 6) is `false` for the Step (§7.4.1 step
    /// 6). A Step Environment with this status is not in the Step's
    /// `step_environments`.
    Disabled,
    /// An earlier Environment of its `exclusiveGroup` (§4 item 7) remains
    /// in the Step's set (§7.4.1 step 6), which
    /// [`StepEnvironmentStatus::superseded_by`] names. Its own `enableIf`
    /// is still evaluated for the Step, unless it reads a missing value,
    /// and its `hostRequirements` resolved, unless that `enableIf` is
    /// `false` or a value is missing, only so that their errors are
    /// reported.
    Superseded,
    /// Given only by
    /// [`known_environment_statuses`](crate::known_environment_statuses),
    /// before the Job is created, never by job creation: which of the
    /// others it is, or for an `ON_REQUEST` one whether the Step considers
    /// it at all, depends on an `enableIf` that is not known before then
    /// (Template Schemas §4, after item 10; §7.6 rule 5), or the Step has
    /// an error from §7.4.1 steps 2–4, so it has no fixed set.
    NotKnown,
    /// A status this version does not know, decoded from JSON that a later
    /// version wrote: for a row of a scope other than
    /// [`EnvironmentScope::Step`], the Environment is not entered. The
    /// status itself is
    /// lost, so any two unknown statuses decode equal. Job creation never
    /// writes it, and serializing it is an error, so a reader cannot write
    /// back a status it lost.
    #[serde(other, skip_serializing)]
    Unrecognized,
}

/// Where an Environment of a Job comes from, the parts of the Job's
/// Environment order (Template Schemas §1.1 item 7).
///
/// Serialized as `"ATTACHED"`, `"JOB"` or `"STEP"`. A later version may add
/// a scope, so a `match` needs a wildcard arm. A reader rejects a scope it
/// does not know, and with it the whole Step, since it cannot tell which
/// Environment the row names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum EnvironmentScope {
    /// The `environment` of an Environment Template attached to the
    /// submission (Template Schemas §3.2.1).
    Attached,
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
    /// The document that declares it. Job creation writes
    /// [`Document::EnvironmentTemplate`] for an attached Environment, else
    /// [`Document::JobTemplate`].
    pub document: Document,
    /// The Environment's `name`, as
    /// [`EnvironmentRef::environment`](super::EnvironmentRef::environment)
    /// names it.
    pub environment: String,
    /// Its part of the Job's Environment order. Job creation writes
    /// [`EnvironmentScope::Attached`] exactly when `document` is an
    /// Environment Template.
    pub scope: EnvironmentScope,
    /// What job creation decided about it ([`EnvironmentStatus`]).
    pub status: EnvironmentStatus,
    /// The Environment's `exclusiveGroup` (Template Schemas §4 item 7),
    /// whatever its `status`; `None` for one without, which includes every
    /// Step Environment (the field is not permitted there), and for one
    /// whose group has no effect (an `activation: ALWAYS` one, or one from
    /// a document that does not list `ENV_PARAMS`, either of which template
    /// validation rejects with a group). A `jobEnvironments` entry
    /// whose name an earlier one has (a template-validation error) records
    /// the first's, whose decision it takes. Not serialized when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive_group: Option<String>,
    /// For a [`Superseded`](EnvironmentStatus::Superseded) one, the member
    /// of its `exclusiveGroup` the Step's Sessions enter: the earliest one
    /// in the Job's Environment order that remains in the Step's set
    /// (§7.4.1 step 6). `None` for every other `status`. Not serialized when
    /// `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<SupersedingEnvironment>,
}

/// The Environment that superseded another for a Step
/// ([`StepEnvironmentStatus::superseded_by`]): an attached Environment or a
/// `jobEnvironments` entry, since a Step Environment has no `exclusiveGroup`.
/// `document`, `environment` and `scope` are those of the winner's own row,
/// so it can be matched on the same three fields, also when an attached
/// Environment and a `jobEnvironments` entry share a name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupersedingEnvironment {
    /// The document that declares it, as in
    /// [`StepEnvironmentStatus::document`].
    pub document: Document,
    /// The Environment's `name`.
    pub environment: String,
    /// Its part of the Job's Environment order: job creation writes
    /// [`EnvironmentScope::Attached`] or [`EnvironmentScope::Job`].
    pub scope: EnvironmentScope,
}

/// An enabled `environment:` entry with `required: false` that resolved to
/// no Environment (Template Schemas §3.2.1 item 2), so it has no effect.
/// Job creation reports no warning for it; this record is how a consumer
/// learns of it. Before the Job is created,
/// [`check_environment_templates`](crate::check_environment_templates)
/// warns of it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionalEntryNotFound {
    /// The entry's 0-based index in the Step template's `dependencies`
    /// (the Job Template path `steps[i] -> dependencies[j]`).
    /// [`Step::dependencies`](super::Step::dependencies) keeps only the
    /// Step's `step:` entries, so this is not an index into that list.
    pub step_template_dependency_index: usize,
    /// The Environment name the entry gives.
    pub environment: String,
}

/// Every Environment one Step considered, with whether its Sessions enter
/// it, and its optional `environment:` entries that named nothing: what
/// job creation decided about the Step's Environments (Template Schemas
/// §7.4.1 steps 3, 4 and 6).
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
    /// The considered Environments. Job creation lists them in the Job's
    /// Environment order: the attached Environments in attachment order,
    /// then the Job Template's `jobEnvironments`, then the Step's
    /// `stepEnvironments`, each in written order; a decoded Step's
    /// rows are read as written. The `Entered` ones of a scope other than
    /// [`EnvironmentScope::Step`], in their order, are the Environments of the Job
    /// the Step's Sessions enter
    /// ([`Job::entered_job_environments`](super::Job::entered_job_environments)),
    /// and an Environment of the Job with no row is not entered.
    pub environments: Vec<StepEnvironmentStatus>,
    /// The Step's enabled `required: false` entries that named no
    /// Environment, in the Step template's `dependencies` order. Not
    /// serialized when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub optional_entries_not_found: Vec<OptionalEntryNotFound>,
}

impl StepEnvironmentStatuses {
    /// The rows of the Environments of the Job the Step's Sessions enter, in
    /// order: the [`EnvironmentStatus::Entered`] rows whose scope is not
    /// [`EnvironmentScope::Step`]. The one home of that rule, which
    /// [`Job::entered_job_environments`](super::Job::entered_job_environments)
    /// and the two `Step` methods that read the statuses share.
    pub(super) fn entered_job_environment_rows(
        &self,
    ) -> impl Iterator<Item = &StepEnvironmentStatus> {
        self.environments
            .iter()
            .filter(|s| s.scope != EnvironmentScope::Step && s.status == EnvironmentStatus::Entered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Job Template row for `environment` of `scope` with `status`, with
    /// no group.
    fn row(
        environment: &str,
        scope: EnvironmentScope,
        status: EnvironmentStatus,
    ) -> StepEnvironmentStatus {
        StepEnvironmentStatus {
            document: Document::JobTemplate,
            environment: environment.to_string(),
            scope,
            status,
            exclusive_group: None,
            superseded_by: None,
        }
    }

    /// The persisted JSON of a discarded requirement, the Step's own and an
    /// Environment's, and its round trip.
    #[test]
    fn discarded_host_requirements_serialize_as_documented_and_round_trip() {
        let own = DiscardedHostRequirement {
            environment: None,
            kind: HostRequirementKind::Amount,
            name: "amount.worker.gpu".to_string(),
        };
        let environment = DiscardedHostRequirement {
            environment: Some(EnvironmentRef {
                document: Document::JobTemplate,
                environment: "E".to_string(),
            }),
            kind: HostRequirementKind::Attribute,
            name: "custom:attr.a".to_string(),
        };
        for (discarded, json) in [
            (own, r#"{"kind":"AMOUNT","name":"amount.worker.gpu"}"#),
            (
                environment,
                r#"{"environment":{"document":{"kind":"JobTemplate"},"environment":"E"},"kind":"ATTRIBUTE","name":"custom:attr.a"}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&discarded).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<DiscardedHostRequirement>(json).unwrap(),
                discarded
            );
        }
        assert!(serde_json::from_str::<HostRequirementKind>(r#""amount""#).is_err());
    }

    /// The persisted JSON of each status shape, and its round trip.
    #[test]
    fn statuses_serialize_as_documented_and_round_trip() {
        let full = StepEnvironmentStatuses {
            environments: vec![
                row("A", EnvironmentScope::Job, EnvironmentStatus::Declined),
                row("B", EnvironmentScope::Job, EnvironmentStatus::Disabled),
                StepEnvironmentStatus {
                    exclusive_group: Some("G".to_string()),
                    ..row("C", EnvironmentScope::Job, EnvironmentStatus::Entered)
                },
                StepEnvironmentStatus {
                    exclusive_group: Some("G".to_string()),
                    superseded_by: Some(SupersedingEnvironment {
                        document: Document::JobTemplate,
                        environment: "C".to_string(),
                        scope: EnvironmentScope::Job,
                    }),
                    ..row("D", EnvironmentScope::Job, EnvironmentStatus::Superseded)
                },
                row("L", EnvironmentScope::Step, EnvironmentStatus::Entered),
                StepEnvironmentStatus {
                    document: Document::EnvironmentTemplate {
                        index: 0,
                        label: Some("conda.yaml".to_string()),
                    },
                    ..row("A", EnvironmentScope::Attached, EnvironmentStatus::Entered)
                },
            ],
            optional_entries_not_found: vec![OptionalEntryNotFound {
                step_template_dependency_index: 2,
                environment: "Missing".to_string(),
            }],
        };
        let full_json = concat!(
            r#"{"environments":["#,
            r#"{"document":{"kind":"JobTemplate"},"environment":"A","scope":"JOB","status":"DECLINED"},"#,
            r#"{"document":{"kind":"JobTemplate"},"environment":"B","scope":"JOB","status":"DISABLED"},"#,
            r#"{"document":{"kind":"JobTemplate"},"environment":"C","scope":"JOB","status":"ENTERED","exclusiveGroup":"G"},"#,
            r#"{"document":{"kind":"JobTemplate"},"environment":"D","scope":"JOB","status":"SUPERSEDED","exclusiveGroup":"G","#,
            r#""supersededBy":{"document":{"kind":"JobTemplate"},"environment":"C","scope":"JOB"}},"#,
            r#"{"document":{"kind":"JobTemplate"},"environment":"L","scope":"STEP","status":"ENTERED"},"#,
            r#"{"document":{"kind":"EnvironmentTemplate","index":0,"label":"conda.yaml"},"#,
            r#""environment":"A","scope":"ATTACHED","status":"ENTERED"}],"#,
            r#""optionalEntriesNotFound":[{"stepTemplateDependencyIndex":2,"#,
            r#""environment":"Missing"}]}"#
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

    /// `NotKnown`, which only `known_environment_statuses` gives, is
    /// written and read back as `NOT_KNOWN`.
    #[test]
    fn not_known_round_trips() {
        assert_eq!(
            serde_json::to_string(&EnvironmentStatus::NotKnown).unwrap(),
            r#""NOT_KNOWN""#
        );
        assert_eq!(
            serde_json::from_str::<EnvironmentStatus>(r#""NOT_KNOWN""#).unwrap(),
            EnvironmentStatus::NotKnown
        );
    }

    /// A status that a later version wrote decodes as `Unrecognized`, and
    /// `Unrecognized` cannot be written back; an unknown scope still fails.
    #[test]
    fn an_unknown_status_decodes_as_unrecognized_and_cannot_be_written() {
        let row = |scope: &str, status: &str| {
            format!(
                r#"{{"document":{{"kind":"JobTemplate"}},"environment":"A","scope":"{scope}","status":"{status}"}}"#
            )
        };
        for status in ["LATER", "", "entered", "Entered", "superseded"] {
            let decoded: StepEnvironmentStatus = serde_json::from_str(&row("JOB", status)).unwrap();
            assert_eq!(
                decoded.status,
                EnvironmentStatus::Unrecognized,
                "{status:?}"
            );
            let err = serde_json::to_string(&decoded).unwrap_err();
            assert!(err.to_string().contains("Unrecognized"), "{err}");
        }
        assert_eq!(
            serde_json::to_string(&EnvironmentStatus::Unrecognized)
                .unwrap_err()
                .to_string(),
            "the enum variant EnvironmentStatus::Unrecognized cannot be serialized"
        );
        // A key a later version adds to a row is ignored, so a reader built
        // before `exclusiveGroup` and `supersededBy` read such a row.
        let later = r#"{"document":{"kind":"JobTemplate"},"environment":"A","scope":"JOB","status":"LATER","laterKey":{"a":1}}"#;
        let decoded: StepEnvironmentStatus = serde_json::from_str(later).unwrap();
        assert_eq!(decoded.status, EnvironmentStatus::Unrecognized);
        let later = later.replace("LATER", "ENTERED");
        let decoded: StepEnvironmentStatus = serde_json::from_str(&later).unwrap();
        assert_eq!(decoded.status, EnvironmentStatus::Entered);
        // The status itself is lost: two unknown statuses decode equal.
        let [a, b] = ["LATER", "NOT_KNOWN_YET"].map(|status| {
            serde_json::from_str::<StepEnvironmentStatus>(&row("JOB", status)).unwrap()
        });
        assert_eq!(a, b);
        // A number is not a status of any version. serde also reads a unit
        // variant from a one-key map, so `{"LATER": null}` is an
        // unknown status too, and `{"ENTERED": 5}` is not one.
        assert!(serde_json::from_str::<EnvironmentStatus>("1").is_err());
        assert_eq!(
            serde_json::from_str::<EnvironmentStatus>(r#"{"LATER":null}"#).unwrap(),
            EnvironmentStatus::Unrecognized
        );
        assert!(serde_json::from_str::<EnvironmentStatus>(r#"{"ENTERED":5}"#).is_err());
        assert_eq!(
            serde_json::from_str::<EnvironmentStatus>(r#"{"ENTERED":null}"#).unwrap(),
            EnvironmentStatus::Entered
        );
        // An unknown scope, or one in another case, rejects the row: there
        // is no fallback for a scope.
        for scope in ["LATER_SCOPE", "attached"] {
            let err =
                serde_json::from_str::<StepEnvironmentStatus>(&row(scope, "ENTERED")).unwrap_err();
            assert!(
                err.to_string()
                    .contains(&format!("unknown variant `{scope}`")),
                "{err}"
            );
        }
    }
}
