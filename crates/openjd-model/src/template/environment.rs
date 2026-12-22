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
use crate::job::EnvironmentStatus;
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
    /// constraints (§4.5). Job creation computes from it each Step's
    /// effective values for an Environment of the Job the Step's Sessions enter
    /// (§3.2.2), and binds each parameter's `Env.Param.*` and
    /// `Env.RawParam.*` as unresolved for the Environment's carried-forward
    /// checks.
    #[serde(default, deserialize_with = "super::deserialize_present")]
    pub env_parameter_definitions: Option<Vec<EnvironmentParameterDefinition>>,
    /// §4 item 4 `activation` (`ENV_PARAMS` extension): which Sessions enter
    /// this Environment. Absent means [`EnvironmentActivation::ByDefault`] in
    /// a document that lists `ENV_PARAMS`; see [`activation`](Self::activation).
    /// Template validation rejects the field without `ENV_PARAMS` and on a
    /// `stepEnvironments` entry. Job creation decides from it which Steps'
    /// Sessions enter the Environment.
    #[serde(default, deserialize_with = "super::deserialize_present")]
    pub activation: Option<EnvironmentActivation>,
    /// §4 item 5 `hostRequirements` (`ENV_PARAMS` extension): requirements
    /// on the Worker Host that every Session entering this Environment must
    /// satisfy, with the Step's type and constraints (§3.3), each object
    /// checked on its own, with the §3.3 rules that `ENV_PARAMS` relaxes
    /// (an empty object means no requirements). Template validation rejects
    /// the field without `ENV_PARAMS` and on a `stepEnvironments` entry, and pass 8
    /// checks its format strings in the Environment's §7.3.2 scope. Job
    /// creation resolves it for each Step whose Sessions enter the
    /// Environment, with that Step's effective values, and combines it with
    /// the Step's own (§3.3.3, §7.4.1 step 8); in a document that does not
    /// list `ENV_PARAMS` it is not read.
    #[serde(default, deserialize_with = "super::deserialize_present")]
    pub host_requirements: Option<HostRequirements>,
    /// §4 item 6 `enableIf` (`ENV_PARAMS` extension): an expression field of
    /// type `bool` (§7.6) deciding whether a Step's Sessions enter this
    /// Environment. Permitted on every position: a `jobEnvironments` entry,
    /// a `stepEnvironments` entry, and an Environment Template's
    /// `environment`. Template validation rejects the field without
    /// `ENV_PARAMS`, and pass 8 checks it in its §7.3.2 scope with the
    /// expression-field checker. Job creation resolves it once for each
    /// Step that the Environment applies to (§3.2 constraint 7): for an
    /// Environment of the Job, in its `hostRequirements` scope with that
    /// Step's concrete effective values for it (§3.2.2 item 2; it is not
    /// evaluated, and does not disable the Environment, when it reads a
    /// value that is missing, fails to resolve, or does not convert); for a
    /// Step Environment, in the Step's template scope. A Step for which it is
    /// `false` does not enter the Environment, and it never decides
    /// constraint 7 (§4 item 6, §7.4.1 step 6). In a document that does
    /// not list `ENV_PARAMS` it is not read.
    #[serde(default, deserialize_with = "super::expr_field::deserialize_enable_if")]
    pub enable_if: Option<ExprField>,
    /// §4 item 7 `exclusiveGroup` (`ENV_PARAMS` extension): a name shared
    /// by Environments of which a Step's Sessions enter at most one.
    /// Template validation checks that the value is an `<Identifier>`
    /// (§7.1), and rejects the field without `ENV_PARAMS`, on a
    /// `stepEnvironments` entry, and on an Environment with `activation:
    /// ALWAYS` (constraint 1). Job creation decides each Step's group at
    /// §7.4.1 step 6 (`Superseded`).
    #[serde(default, deserialize_with = "super::deserialize_present")]
    pub exclusive_group: Option<String>,
    pub script: Option<EnvironmentScript>,
    pub variables: Option<HashMap<String, FormatString>>,
}

impl Environment {
    /// `activation` with its default applied (§4 item 4: absent means
    /// `BY_DEFAULT`), as it applies in a document that lists `ENV_PARAMS`.
    ///
    /// An Environment from a document that does not list `ENV_PARAMS`
    /// behaves as one with `activation: ALWAYS` and no `enableIf`, except
    /// that a Step's disabled `environment:` entry for it has no effect and
    /// is not an error (§4 item 4, §3.2 item 3.2). This method does not know the document, so it returns the value as
    /// written, or `BY_DEFAULT`. For an Environment of a Job Template that does not
    /// list `ENV_PARAMS` the two readings agree: no Step has an `environment:`
    /// entry and the Environment has no `enableIf`, so every Session enters
    /// it either way.
    #[must_use]
    pub fn activation(&self) -> EnvironmentActivation {
        self.activation.unwrap_or_default()
    }

    /// What §7.4.1 steps 4 and 6 decide about the Environment, an
    /// Environment of the Job from a document that lists `ENV_PARAMS` exactly when
    /// `lists_env_params`, for one Step (§4, after item 10), before the
    /// `exclusiveGroup` rule (§4 item 7): `entry` is what the Step's
    /// `environment:` entry for it is (§3.2 item 3.2) and `enabled` what its
    /// own `enableIf` is for the Step (§4 item 6; `Some(true)` when absent),
    /// each `None` or [`KnownEntry::NotKnown`] when that is not known.
    ///
    /// Template validation decides with what is known before the Job is
    /// created (§7.6 rule 5), job creation with what it evaluated, so the
    /// two read the rule from one place; [`decide_job_environments`] then
    /// applies the `exclusiveGroup` rule. It applies, or not, by its
    /// `activation` and the entry ([`applies`](Self::applies)). One that
    /// applies is entered when it cannot be disabled (`ALWAYS`, for which an
    /// `enableIf` that is `false` is an error the caller reports, §3.2.2
    /// item 6) or its `enableIf` is `true`, and disabled when that is
    /// `false`. One that does not apply is declined by a disabled entry
    /// (`BY_DEFAULT`), or not considered.
    ///
    /// Whether it applies is not what constraint 7 reads: that does not
    /// depend on its `enableIf` or its group (§3.2 constraint 7).
    pub(crate) fn step_status(
        &self,
        lists_env_params: bool,
        entry: KnownEntry,
        enabled: Option<bool>,
    ) -> KnownStatus {
        match self.applies(lists_env_params, entry) {
            KnownApplicability::NotKnown => KnownStatus::NotKnown,
            KnownApplicability::DoesNotApply => {
                if self.disabled_entry_effect(lists_env_params) == DisabledEntryEffect::Declines {
                    KnownStatus::Known(EnvironmentStatus::Declined)
                } else {
                    KnownStatus::NotConsidered
                }
            }
            KnownApplicability::Applies => {
                if !self
                    .effective_activation(lists_env_params)
                    .can_be_disabled()
                {
                    return KnownStatus::Known(EnvironmentStatus::Entered);
                }
                KnownStatus::from_enable_if(enabled)
            }
        }
    }

    /// The `activation` the Environment behaves with in a document that
    /// lists `ENV_PARAMS` exactly when `lists_env_params`: `ALWAYS` in one
    /// that does not, whatever it writes (§4 item 4), else
    /// [`activation`](Self::activation).
    pub(crate) fn effective_activation(&self, lists_env_params: bool) -> EnvironmentActivation {
        if lists_env_params {
            self.activation()
        } else {
            EnvironmentActivation::Always
        }
    }

    /// Whether the Environment applies to a Step whose `environment:` entry
    /// for it is `entry` (§4 item 4, §3.2 item 3.2, §3.2 constraint 7),
    /// before its own `enableIf` and its `exclusiveGroup`; see
    /// [`EnvironmentActivation::applies`]. One from a document that does not
    /// list `ENV_PARAMS` applies to every Step.
    pub(crate) fn applies(&self, lists_env_params: bool, entry: KnownEntry) -> KnownApplicability {
        self.effective_activation(lists_env_params).applies(entry)
    }

    /// What a Step's disabled `environment:` entry naming the Environment
    /// does (§3.2 item 3.2): none for one from a document that does not
    /// list `ENV_PARAMS` (§4 item 4), else
    /// [`EnvironmentActivation::disabled_entry_effect`].
    pub(crate) fn disabled_entry_effect(&self, lists_env_params: bool) -> DisabledEntryEffect {
        if lists_env_params {
            self.activation().disabled_entry_effect()
        } else {
            DisabledEntryEffect::NoEffect
        }
    }

    /// Whether the Environment defines any of the `WRAP_ACTIONS` hooks
    /// (RFC 0008), which the single-layer rule counts.
    pub(crate) fn defines_wrap_hooks(&self) -> bool {
        self.script
            .as_ref()
            .is_some_and(|s| s.actions.has_any_wrap_hook())
    }

    /// The `exclusiveGroup` that the superseding rule (§4 item 7) applies
    /// with: none for an Environment whose `activation` does not
    /// [allow one](EnvironmentActivation::allows_group) (constraint 1,
    /// reported by template validation).
    pub(crate) fn effective_exclusive_group(&self) -> Option<&str> {
        self.exclusive_group
            .as_deref()
            .filter(|_| self.activation().allows_group())
    }
}

/// What §7.4.1 steps 4 and 6 decide about one Environment of the Job for one Step
/// ([`decide_job_environments`]): its status, and for a superseded one,
/// the index of the member of its `exclusiveGroup` that the Step's Sessions
/// enter, when that is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StepDecision {
    /// Its status, as far as it is known.
    pub(crate) status: KnownStatus,
    /// For a `Superseded` one, the Environment (its index in the input)
    /// that superseded it, when that is known; `None` otherwise.
    pub(crate) superseded_by: Option<usize>,
}

/// §7.4.1 steps 4 and 6 for one Step: what is decided about each of `envs`,
/// the Job's Environments in its Environment order, each with whether its
/// document lists `ENV_PARAMS` and what the Step's `environment:` entry for
/// it is ([`Environment::step_status`]),
/// and then the `exclusiveGroup` rule over them (§4 item 7, and the
/// paragraph after item 10). Template validation decides with what it
/// knows, job creation with what it evaluated, so the two read the rule
/// from one place.
///
/// The Environments are taken in order. One that does not apply to the
/// Step is declined or not considered. For one that applies, or may apply:
///
/// - when an earlier one of its group would be entered by itself (applies
///   and its own `enableIf` is known to be `true`), it is `Superseded` if it
///   certainly applies, and not known otherwise; `superseded(i)` is called
///   for each superseded one, and `superseded_by` names the earlier one when
///   that one is certainly entered;
/// - otherwise `enabled(i)` is its own `enableIf` for the Step (`None` when
///   not known), which decides its status; a grouped one is certain only
///   when no earlier one of its group may take the group, and one that is
///   not disabled may take it.
///
/// `earlier_documents_known` is whether every document that comes before
/// these Environments in the Job's Environment order is known. When it is
/// not, as at template validation, which is not given the Environment
/// Templates to be attached, an attached Environment may take any group
/// first, so a grouped Environment is never certainly entered or disabled,
/// though one is still certainly superseded by an earlier one that would be
/// entered by itself. Template validation's value checks apply the same
/// reading, that a grouped `jobEnvironments` entry is never certainly entered, on
/// their own (`IndexedJobEnvironment::checks_values`). An Environment of a
/// document that does not list `ENV_PARAMS` has no group.
///
/// An Environment whose `decides` flag is `false` (a `jobEnvironments`
/// entry whose name an earlier one has, a template-validation error that
/// job creation also meets in an edited template) gets the status of step
/// 4 alone and takes no part in a group; `enabled` and `superseded` are not
/// called for it.
pub(crate) fn decide_job_environments<'e>(
    envs: impl IntoIterator<Item = (&'e Environment, bool, KnownEntry, bool)>,
    earlier_documents_known: bool,
    mut enabled: impl FnMut(usize) -> Option<bool>,
    mut superseded: impl FnMut(usize),
) -> Vec<StepDecision> {
    // Per group: the first member that may take it, whether that one
    // certainly does, and whether one would be entered by itself.
    let mut groups: HashMap<&str, (usize, bool, bool)> = HashMap::new();
    let mut decisions = Vec::new();
    for (i, (env, lists_env_params, entry, decides)) in envs.into_iter().enumerate() {
        let applies = env.applies(lists_env_params, entry);
        if !decides || applies == KnownApplicability::DoesNotApply {
            decisions.push(StepDecision {
                status: env.step_status(lists_env_params, entry, Some(true)),
                superseded_by: None,
            });
            continue;
        }
        let certain = applies == KnownApplicability::Applies;
        let group = env.effective_exclusive_group().filter(|_| lists_env_params);
        if let Some(&(first, first_certain, true)) = group.and_then(|g| groups.get(g)) {
            let status = if certain {
                superseded(i);
                KnownStatus::Known(EnvironmentStatus::Superseded)
            } else {
                KnownStatus::NotKnown
            };
            decisions.push(StepDecision {
                status,
                superseded_by: (certain && first_certain).then_some(first),
            });
            continue;
        }
        let own_enable_if = enabled(i);
        let status = env.step_status(lists_env_params, entry, own_enable_if);
        let own = status.certainly_entered();
        let status = match group {
            // An earlier one of its group, or an earlier document's, may
            // take the group.
            Some(g) if !earlier_documents_known || groups.contains_key(g) => KnownStatus::NotKnown,
            _ => status,
        };
        if let Some(g) = group.filter(|_| own_enable_if != Some(false)) {
            groups
                .entry(g)
                .or_insert((i, status.certainly_entered(), false))
                .2 |= own;
        }
        decisions.push(StepDecision {
            status,
            superseded_by: None,
        });
    }
    decisions
}

/// What is known before the Job is created about whether an Environment
/// applies to a Step (§4, after item 10; §7.6 rule 5): decided from its
/// `activation` and the Step's entry, before its own `enableIf` and its
/// `exclusiveGroup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KnownApplicability {
    /// Known to apply.
    Applies,
    /// Known not to apply.
    DoesNotApply,
    /// Not known before the Job is created; decided then.
    NotKnown,
}

/// What §7.4.1 steps 4 and 6 decide about one Environment for one Step, as
/// far as their inputs are known ([`Environment::step_status`]). Job creation
/// knows every input, so it never gets `NotKnown`; template validation gets
/// it wherever an `enableIf` it depends on is not known (§7.6 rule 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KnownStatus {
    /// The Step considers it, with this status.
    Known(EnvironmentStatus),
    /// The Step does not consider it: an `ON_REQUEST` one it does not
    /// request.
    NotConsidered,
    /// Decided only when the Job is created.
    NotKnown,
}

impl KnownStatus {
    /// The status of an Environment that applies to the Step and can be
    /// disabled, or of a Step Environment, whose own `enableIf` is
    /// `enabled` (`None` when not known): entered when `true`, disabled
    /// when `false`.
    pub(crate) fn from_enable_if(enabled: Option<bool>) -> Self {
        match enabled {
            Some(true) => Self::Known(EnvironmentStatus::Entered),
            Some(false) => Self::Known(EnvironmentStatus::Disabled),
            None => Self::NotKnown,
        }
    }

    /// Whether the Step's Sessions certainly enter it.
    pub(crate) fn certainly_entered(self) -> bool {
        self == Self::Known(EnvironmentStatus::Entered)
    }
}

/// What a Step's `environment:` entry for one Environment is known to be
/// before the Job is created (§3.2 item 3.2, checked-at paragraph; §7.6 rule
/// 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KnownEntry {
    /// The Step has no entry for the Environment.
    Absent,
    /// An entry whose `enableIf` is absent or known to be `true`.
    Enabled,
    /// An entry whose `enableIf` is known to be `false`: it
    /// requests nothing, declines a `BY_DEFAULT` Environment, is an error
    /// for an `ALWAYS` one, and has no effect on one from a document that
    /// does not list `ENV_PARAMS`.
    Disabled,
    /// An entry whose `enableIf` is not known before the Job is created
    /// (§7.6 rule 5), decided then.
    NotKnown,
}

impl KnownEntry {
    /// The state of a Step's entry for an Environment from what is known of
    /// it: disabled, else enabled, else not known, else absent.
    pub(crate) fn from_entry_flags(disabled: bool, enabled: bool, not_known: bool) -> Self {
        if disabled {
            Self::Disabled
        } else if enabled {
            Self::Enabled
        } else if not_known {
            Self::NotKnown
        } else {
            Self::Absent
        }
    }

    /// The state of an entry whose `enableIf` is known to be `known`
    /// (§7.6 rule 5): `Some(true)` enabled, `Some(false)` disabled, `None`
    /// not known.
    pub(crate) fn from_known_enable_if(known: Option<bool>) -> Self {
        match known {
            Some(true) => Self::Enabled,
            Some(false) => Self::Disabled,
            None => Self::NotKnown,
        }
    }
}

/// §4 item 4 `<EnvironmentActivation>` (`ENV_PARAMS` extension): which Sessions of a
/// Job enter an Environment, and whether its own `enableIf` (§4 item 6) may
/// leave a Step's Sessions out. Values are case-sensitive; an unrecognized
/// value is rejected at decode (constraint 1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EnvironmentActivation {
    /// `ALWAYS`: every Session of the Job enters the Environment, in its
    /// position in the Job's Environment order, and it cannot be disabled
    /// or declined: its `enableIf` being `false` for a Step is an error
    /// (§4 item 4, §3.2.2 item 6), and so is a Step's disabled
    /// `environment:` entry for it (§3.2 item 3.2). Template validation
    /// reports each one known then to be `false` (§7.6 rule 5), such as the
    /// scalar or `"false"`, on the Environment or on an entry naming a
    /// `jobEnvironments` entry. An
    /// Environment from a document that does not list `ENV_PARAMS` behaves
    /// as `ALWAYS`, but a disabled entry for it has no effect and is not an
    /// error (see [`Environment::activation`]).
    Always,
    /// `BY_DEFAULT`: every Session of the Job enters the Environment, in its
    /// position in the Job's Environment order, except the Sessions of a
    /// Step that declines it with a disabled `environment:` entry (§3.2
    /// item 3.2), of a Step for which its `enableIf` is `false`, and of a
    /// Step for which an earlier Environment of its `exclusiveGroup`
    /// supersedes it (§4 item 7). The default in a document that lists
    /// `ENV_PARAMS`. An Environment from a document that does not list it
    /// behaves as `ALWAYS` instead, except that a disabled entry for it has
    /// no effect (see [`Environment::activation`]).
    #[default]
    ByDefault,
    /// `ON_REQUEST`: only the Sessions of a Step that requests the
    /// Environment through an enabled `environment:` entry of its
    /// `dependencies` enter it, less any for which its `enableIf` is
    /// `false` or an earlier Environment of its `exclusiveGroup` supersedes
    /// it (§4 item 7).
    OnRequest,
}

impl EnvironmentActivation {
    /// Whether an Environment with this `activation`, in a document that
    /// lists `ENV_PARAMS`, applies to a Step whose `environment:` entry for
    /// it is `entry`, before its own `enableIf` and its `exclusiveGroup`
    /// (§4 item 4, §3.2 item 3.2): `ALWAYS` applies to every Step;
    /// `BY_DEFAULT` to every Step but one whose disabled entry declines it;
    /// `ON_REQUEST` to a Step whose enabled entry requests it. Whether a
    /// `BY_DEFAULT` or `ON_REQUEST` one applies is not known when the
    /// entry's `enableIf` is not known. Constraint 7 holds for each
    /// Environment that applies (§3.2 constraint 7).
    pub(crate) fn applies(self, entry: KnownEntry) -> KnownApplicability {
        use KnownEntry::{Absent, Disabled, Enabled, NotKnown};
        match (self, entry) {
            (Self::Always, Absent | Enabled | Disabled | NotKnown)
            | (Self::ByDefault, Absent | Enabled)
            | (Self::OnRequest, Enabled) => KnownApplicability::Applies,
            (Self::ByDefault | Self::OnRequest, NotKnown) => KnownApplicability::NotKnown,
            (Self::ByDefault, Disabled) | (Self::OnRequest, Absent | Disabled) => {
                KnownApplicability::DoesNotApply
            }
        }
    }

    /// Whether an Environment with this `activation` can be disabled for a
    /// Step, by its own `enableIf` or by a Step's disabled entry: not for
    /// `ALWAYS`, for which either is an error (§4 item 4, §3.2.2 item 6).
    pub(crate) fn can_be_disabled(self) -> bool {
        match self {
            Self::Always => false,
            Self::ByDefault | Self::OnRequest => true,
        }
    }

    /// Whether an Environment with this `activation` may have an
    /// `exclusiveGroup`: not `ALWAYS` (§4 item 7 constraint 1).
    pub(crate) fn allows_group(self) -> bool {
        match self {
            Self::Always => false,
            Self::ByDefault | Self::OnRequest => true,
        }
    }

    /// What a Step's disabled `environment:` entry does to an Environment
    /// with this `activation`, in a document that lists `ENV_PARAMS` (§3.2
    /// item 3.2): it declines a `BY_DEFAULT` one, requests nothing of an
    /// `ON_REQUEST` one, and is an error for an `ALWAYS` one, which no
    /// Step can leave out (§3.2.2 item 6).
    pub(crate) fn disabled_entry_effect(self) -> DisabledEntryEffect {
        match self {
            Self::Always => DisabledEntryEffect::Error,
            Self::ByDefault => DisabledEntryEffect::Declines,
            Self::OnRequest => DisabledEntryEffect::NoEffect,
        }
    }
}

/// What a Step's disabled `environment:` entry does to the Environment it
/// names (§3.2 item 3.2); see [`Environment::disabled_entry_effect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DisabledEntryEffect {
    /// None: the Environment is `ON_REQUEST`, or from a document that does
    /// not list `ENV_PARAMS`.
    NoEffect,
    /// The Step declines the `BY_DEFAULT` Environment: its Sessions do not
    /// enter it, and it does not apply to the Step.
    Declines,
    /// An error: the Environment is `ALWAYS`.
    Error,
}

impl EnvironmentActivation {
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

#[cfg(test)]
mod tests {
    use super::*;
    use EnvironmentActivation::{Always, ByDefault, OnRequest};
    use KnownEntry::{Absent, Disabled, Enabled, NotKnown};

    fn env(activation: EnvironmentActivation) -> Environment {
        Environment {
            name: "E".into(),
            description: None,
            env_parameter_definitions: None,
            activation: Some(activation),
            host_requirements: None,
            enable_if: None,
            exclusive_group: None,
            script: None,
            variables: None,
        }
    }

    /// The §4 item 4 / §3.2 item 3.2 table, for every activation and entry.
    #[test]
    fn applies_follows_the_activation_and_entry_table() {
        use KnownApplicability::{Applies as A, DoesNotApply as D, NotKnown as N};
        let table = [
            (Always, [A, A, A, A]),
            (ByDefault, [A, A, D, N]),
            (OnRequest, [D, A, D, N]),
        ];
        for (activation, row) in table {
            for (entry, want) in [Absent, Enabled, Disabled, NotKnown].into_iter().zip(row) {
                assert_eq!(activation.applies(entry), want, "{activation:?} {entry:?}");
                assert_eq!(env(activation).applies(true, entry), want);
                // Without ENV_PARAMS every Environment behaves as ALWAYS.
                assert_eq!(env(activation).applies(false, entry), A);
            }
        }
    }

    #[test]
    fn a_disabled_entry_declines_by_default_and_is_an_error_for_always() {
        use DisabledEntryEffect::{Declines, Error, NoEffect};
        for (activation, want) in [
            (Always, Error),
            (ByDefault, Declines),
            (OnRequest, NoEffect),
        ] {
            assert_eq!(activation.disabled_entry_effect(), want);
            assert_eq!(env(activation).disabled_entry_effect(true), want);
            // §4 item 4: no effect in a document without ENV_PARAMS.
            assert_eq!(env(activation).disabled_entry_effect(false), NoEffect);
            assert_eq!(env(activation).effective_activation(true), activation);
            assert_eq!(env(activation).effective_activation(false), Always);
        }
    }

    #[test]
    fn only_always_cannot_be_disabled_or_have_a_group() {
        for (activation, want) in [(Always, false), (ByDefault, true), (OnRequest, true)] {
            assert_eq!(activation.can_be_disabled(), want, "{activation:?}");
            assert_eq!(activation.allows_group(), want, "{activation:?}");
        }
        let mut grouped = env(Always);
        grouped.exclusive_group = Some("G".into());
        assert_eq!(grouped.effective_exclusive_group(), None);
        grouped.activation = Some(ByDefault);
        assert_eq!(grouped.effective_exclusive_group(), Some("G"));
    }

    /// `step_status` over every `activation`, entry and `enableIf`, in a
    /// document that lists `ENV_PARAMS` and in one that does not: what
    /// template validation and job creation both decide from.
    #[test]
    fn step_status_combines_applies_with_the_enable_if() {
        use crate::job::EnvironmentStatus::{Declined, Disabled as Off, Entered};
        use KnownStatus::{Known, NotConsidered, NotKnown as Unknown};
        let by_enable_if = |e: Option<bool>| match e {
            Some(true) => Known(Entered),
            Some(false) => Known(Off),
            None => Unknown,
        };
        for enabled in [Some(true), None, Some(false)] {
            for (activation, entry, want) in [
                (Always, Absent, Known(Entered)),
                (Always, Enabled, Known(Entered)),
                (Always, Disabled, Known(Entered)),
                (Always, NotKnown, Known(Entered)),
                (ByDefault, Absent, by_enable_if(enabled)),
                (ByDefault, Enabled, by_enable_if(enabled)),
                (ByDefault, Disabled, Known(Declined)),
                (ByDefault, NotKnown, Unknown),
                (OnRequest, Absent, NotConsidered),
                (OnRequest, Enabled, by_enable_if(enabled)),
                (OnRequest, Disabled, NotConsidered),
                (OnRequest, NotKnown, Unknown),
            ] {
                let e = env(activation);
                assert_eq!(
                    e.step_status(true, entry, enabled),
                    want,
                    "{activation:?} {entry:?} {enabled:?}"
                );
                assert_eq!(
                    e.step_status(true, entry, enabled).certainly_entered(),
                    want == Known(Entered)
                );
                // §4 item 4: without ENV_PARAMS it behaves as ALWAYS.
                assert_eq!(e.step_status(false, entry, enabled), Known(Entered));
            }
        }
    }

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

    /// `decide_job_environments` over a group in each input state, with
    /// every earlier document known (job creation) and not (template
    /// validation): who is entered, disabled, superseded or not known, and
    /// who superseded whom; `enabled` is not called for one superseded or
    /// one that does not apply, and `superseded` is called for each one
    /// superseded.
    #[test]
    fn decide_job_environments_applies_the_group_rule() {
        use crate::job::EnvironmentStatus::{Declined, Disabled as Off, Entered, Superseded};
        use KnownStatus::{Known, NotConsidered, NotKnown as Unknown};
        let grouped = |activation, group: &str| {
            let mut e = env(activation);
            e.exclusive_group = Some(group.into());
            e
        };
        // Each row: the Environments with their entries and own enableIfs,
        // then for known and not known earlier documents the decisions.
        type Row<'a> = (
            &'a str,
            Vec<(Environment, KnownEntry, Option<bool>)>,
            Vec<(KnownStatus, Option<usize>)>,
            Vec<(KnownStatus, Option<usize>)>,
        );
        let g = |a| grouped(a, "G");
        let rows: Vec<Row> = vec![
            (
                "the first enabled member is entered, the later superseded",
                vec![
                    (g(ByDefault), Absent, Some(true)),
                    (g(ByDefault), Absent, Some(true)),
                ],
                vec![(Known(Entered), None), (Known(Superseded), Some(0))],
                vec![(Unknown, None), (Known(Superseded), None)],
            ),
            (
                "a disabled member lets the next in",
                vec![
                    (g(ByDefault), Absent, Some(false)),
                    (g(ByDefault), Absent, Some(true)),
                ],
                vec![(Known(Off), None), (Known(Entered), None)],
                vec![(Unknown, None), (Unknown, None)],
            ),
            (
                "a member not known to be enabled may take the group",
                vec![
                    (g(ByDefault), Absent, None),
                    (g(ByDefault), Absent, Some(true)),
                    (g(ByDefault), Absent, Some(true)),
                ],
                vec![(Unknown, None), (Unknown, None), (Known(Superseded), None)],
                vec![(Unknown, None), (Unknown, None), (Known(Superseded), None)],
            ),
            (
                "an entry not known: not certain, but it may take the group",
                vec![
                    (g(ByDefault), NotKnown, Some(true)),
                    (g(ByDefault), Absent, Some(true)),
                    (g(OnRequest), NotKnown, Some(true)),
                ],
                vec![(Unknown, None), (Unknown, None), (Unknown, None)],
                vec![(Unknown, None), (Unknown, None), (Unknown, None)],
            ),
            (
                "declined and not requested members take no part",
                vec![
                    (g(ByDefault), Disabled, Some(true)),
                    (g(OnRequest), Absent, Some(true)),
                    (g(ByDefault), Absent, Some(true)),
                ],
                vec![
                    (Known(Declined), None),
                    (NotConsidered, None),
                    (Known(Entered), None),
                ],
                vec![
                    (Known(Declined), None),
                    (NotConsidered, None),
                    (Unknown, None),
                ],
            ),
            (
                "another group and an ungrouped one are decided alone",
                vec![
                    (g(ByDefault), Absent, Some(true)),
                    (grouped(ByDefault, "H"), Absent, Some(true)),
                    (env(ByDefault), Absent, Some(false)),
                    (env(Always), Absent, Some(false)),
                ],
                vec![
                    (Known(Entered), None),
                    (Known(Entered), None),
                    (Known(Off), None),
                    (Known(Entered), None),
                ],
                vec![
                    (Unknown, None),
                    (Unknown, None),
                    (Known(Off), None),
                    (Known(Entered), None),
                ],
            ),
            (
                // Constraint 1, reported by template validation: an ALWAYS
                // Environment's group has no effect.
                "an ALWAYS member's group has no effect",
                vec![
                    (g(Always), Absent, Some(true)),
                    (g(ByDefault), Absent, Some(true)),
                ],
                vec![(Known(Entered), None), (Known(Entered), None)],
                vec![(Known(Entered), None), (Unknown, None)],
            ),
        ];
        for (name, envs, known, not_known) in &rows {
            for (earlier_known, want) in [(true, known), (false, not_known)] {
                let mut asked = Vec::new();
                let mut superseded = Vec::new();
                let got = decide_job_environments(
                    envs.iter().map(|(e, entry, _)| (e, true, *entry, true)),
                    earlier_known,
                    |i| {
                        asked.push(i);
                        envs[i].2
                    },
                    |i| superseded.push(i),
                );
                let got: Vec<_> = got.iter().map(|d| (d.status, d.superseded_by)).collect();
                assert_eq!(
                    &got, want,
                    "{name}, earlier documents known: {earlier_known}"
                );
                for (i, (status, _)) in got.iter().enumerate() {
                    assert_eq!(
                        superseded.contains(&i),
                        *status == Known(Superseded),
                        "{name}: superseded({i})"
                    );
                    // Neither a superseded one nor one that does not apply
                    // is asked for its enableIf.
                    if *status == Known(Superseded)
                        || envs[i].0.applies(true, envs[i].1) == KnownApplicability::DoesNotApply
                    {
                        assert!(!asked.contains(&i), "{name}: enabled({i})");
                    }
                }
            }
        }
        // Without ENV_PARAMS there is no group, and every one is entered.
        let envs = [g(ByDefault), g(ByDefault)];
        let got = decide_job_environments(
            envs.iter().map(|e| (e, false, Absent, true)),
            true,
            |_| Some(true),
            |_| panic!("nothing is superseded"),
        );
        assert!(got.iter().all(|d| d.status == Known(Entered)));
        // One that does not decide gets step 4's status alone.
        let got = decide_job_environments(
            envs.iter().map(|e| (e, true, Absent, false)),
            true,
            |_| panic!("not asked"),
            |_| panic!("nothing is superseded"),
        );
        assert!(got
            .iter()
            .all(|d| d.status == Known(Entered) && d.superseded_by.is_none()));
    }
}
