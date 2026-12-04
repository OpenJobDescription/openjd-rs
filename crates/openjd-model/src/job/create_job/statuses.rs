// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! What [`create_job_with_environment_statuses`](super::create_job_with_environment_statuses)
//! returns besides the Job: each Step's Environment statuses and the
//! warnings ([`CreatedJob`]), and the last checks of §7.4.1 over each
//! Step's final set of Environments.

use crate::error::{path_to_string, ModelError, PathElement};
use crate::job;
use crate::template::validate_v2023_09::wrap_actions::report_wrap_layers;

use super::env_params::StepState;
use super::staged::{Stage, StagedErrors, NO_SINGLE_INDEX};

/// A condition a submission should be warned about but that does not
/// reject it: an enabled `required: false` `environment:` entry
/// (`ENV_PARAMS`) that names no Environment (Template Schemas §3.2.1 item
/// 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmissionWarning {
    /// Where it is, as error paths are written.
    pub path: Vec<PathElement>,
    /// What it is.
    pub message: String,
}

/// `path: message`, as the error paths are written.
impl std::fmt::Display for SubmissionWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", path_to_string(&self.path), self.message)
    }
}

/// A Job created from a Job Template, with what job creation decided about
/// each Step's Environments, returned by
/// [`create_job_with_environment_statuses`](super::create_job_with_environment_statuses).
#[derive(Debug, Clone, PartialEq)]
pub struct CreatedJob {
    /// The Job: its `job_environments` are the Job Template's, in written
    /// order, which is the Job's Environment order, the order a Session
    /// enters them (Template Schemas §1.1 item 7). Each Step's
    /// `entered_job_environments` names them.
    pub job: job::Job,
    /// The document of each entry of `job.job_environments`, index for
    /// index: [`job::Document::JobTemplate`] for each.
    pub environment_documents: Vec<job::Document>,
    /// Conditions to warn about, in the order found: each enabled
    /// `required: false` `environment:` entry that resolves to no
    /// Environment (§3.2.1 item 2).
    pub warnings: Vec<SubmissionWarning>,
    /// For each Step of `job`, index for index, every Environment the Step
    /// considered, in the Job's Environment order, with whether its
    /// Sessions enter it or which decision left it out (declined), and the
    /// Step's `required: false` entries that named no Environment.
    pub environment_statuses: Vec<StepEnvironmentStatuses>,
}

/// Whether one Step's Sessions enter an Environment they considered, and
/// if not, which decision of Template Schemas §7.4.1 left it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnvironmentStatus {
    /// The Step's Sessions enter it.
    Entered,
    /// A `BY_DEFAULT` Environment that a disabled `environment:` entry of
    /// the Step declines (§3.2 item 3.2, §7.4.1 step 4).
    Declined,
}

/// Where an Environment of a Job comes from, the parts of the Job's
/// Environment order (Template Schemas §1.1 item 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnvironmentScope {
    /// A `jobEnvironments` entry of the Job Template.
    Job,
    /// A `stepEnvironments` entry of the Step.
    Step,
}

/// One Environment a Step's Sessions considered, and whether they enter it
/// ([`StepEnvironmentStatuses`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StepEnvironmentStatus {
    /// The Environment's `name`.
    pub name: String,
    /// The document that declares it: [`job::Document::JobTemplate`].
    pub document: job::Document,
    /// Its part of the Job's Environment order.
    pub scope: EnvironmentScope,
    /// Whether the Step's Sessions enter it, or why not.
    pub status: EnvironmentStatus,
}

/// An enabled `environment:` entry with `required: false` that resolved to
/// no Environment (Template Schemas §3.2.1 item 2), so it has no effect.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OptionalEntryNotFound {
    /// The entry's 0-based position in the Step's `dependencies` list.
    pub dependency_index: usize,
    /// The Environment name the entry gives.
    pub environment: String,
}

/// Every Environment one Step of a [`CreatedJob`] considered, with whether
/// its Sessions enter it, and its optional entries that named nothing.
///
/// An Environment is *considered* by a Step when the Step's Sessions would
/// enter it by its `activation` (Template Schemas §4 item 4): every
/// `ALWAYS` and `BY_DEFAULT` Environment, every `ON_REQUEST` one an enabled
/// `environment:` entry of the Step requests, and every Step Environment of
/// the Step. An `ON_REQUEST` Environment the Step does not request is not
/// listed. In a Job Template without `ENV_PARAMS` every Job Environment
/// behaves as `ALWAYS` (§4 item 4), so its Environments are all `Entered`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepEnvironmentStatuses {
    /// The considered Environments in the Job's Environment order: the Job
    /// Template's `jobEnvironments`, then the Step's `stepEnvironments`,
    /// each in written order. The `Entered` ones, in this order, are the
    /// Environments the Step's Sessions enter.
    pub environments: Vec<StepEnvironmentStatus>,
    /// The Step's enabled `required: false` entries that named no
    /// Environment, in `dependencies` order. Each also produced a
    /// [`SubmissionWarning`].
    pub not_found: Vec<OptionalEntryNotFound>,
}

/// The Job of `sub`, from `job` and every Step's `states`, after §7.4.1
/// steps 1–4: each Step's Environments and statuses, then the
/// `WRAP_ACTIONS` single-layer rule over each Step's set (RFC 0008, step
/// 7). Every error in `staged` is reported in one `ModelValidation`
/// error ([`StagedErrors::finish`]); the caller limits only when there is
/// no other.
pub(super) fn created_job(
    sub: &super::Submission<'_>,
    mut job: job::Job,
    states: Vec<StepState<'_>>,
    mut staged: StagedErrors,
    warnings: Vec<SubmissionWarning>,
) -> Result<CreatedJob, ModelError> {
    // The caller limits abort job creation alone, and only when no other
    // error was found, so they are reported after every other check.
    let limits = super::check_caller_limits(&job.steps, job.job_environments.as_deref(), sub.ctx);
    for (step, state) in job.steps.iter_mut().zip(&states) {
        let entered = || {
            sub.candidates
                .iter()
                .enumerate()
                .filter(|(c, _)| state.enters(*c))
        };
        step.entered_job_environments = (entered().count() < sub.candidates.len()).then(|| {
            entered()
                .map(|(_, c)| job::EnvironmentRef {
                    document: job::Document::JobTemplate,
                    environment: c.environment.name.clone(),
                })
                .collect()
        });
    }
    check_wrap_layers(sub, &states, &mut staged);
    staged.finish("JobTemplate")?;
    limits?;

    let environment_statuses = states
        .into_iter()
        .map(|state| step_statuses(sub, state))
        .collect();
    Ok(CreatedJob {
        job,
        environment_documents: vec![job::Document::JobTemplate; sub.candidates.len()],
        warnings,
        environment_statuses,
    })
}

/// What one Step reports in a [`CreatedJob`]: every Environment it
/// considered, with its status.
fn step_statuses(sub: &super::Submission<'_>, state: StepState<'_>) -> StepEnvironmentStatuses {
    let job_envs = sub
        .candidates
        .iter()
        .zip(&state.statuses)
        .filter_map(|(c, status)| {
            Some(StepEnvironmentStatus {
                name: c.environment.name.clone(),
                document: job::Document::JobTemplate,
                scope: EnvironmentScope::Job,
                status: (*status)?,
            })
        });
    let step = state
        .template
        .step_environments
        .iter()
        .flatten()
        .map(|env| StepEnvironmentStatus {
            name: env.name.clone(),
            document: job::Document::JobTemplate,
            scope: EnvironmentScope::Step,
            status: EnvironmentStatus::Entered,
        });
    let environments = job_envs.chain(step).collect();
    StepEnvironmentStatuses {
        environments,
        not_found: state.not_found,
    }
}

/// The `WRAP_ACTIONS` single-layer rule (RFC 0008) over each Step's
/// Environment set (§7.4.1 step 7): the Job Environments its Sessions
/// enter and its own Step Environments. Template validation checks the
/// layers that are certainly entered (§7.6 rule 5); this check also covers
/// an entry `enableIf` that is not known there.
/// Steps with the same layers get one error, filed under the first.
fn check_wrap_layers(
    sub: &super::Submission<'_>,
    states: &[StepState<'_>],
    staged: &mut StagedErrors,
) {
    // A stopped Step enters no Environment for the rule, so it neither
    // joins nor heads a group.
    let steps = states.iter().filter(|state| !state.stopped).map(|state| {
        // By name, as a Step's `entered_job_environments` names them, so a
        // `jobEnvironments` entry whose name an earlier one has (a
        // template-validation error) counts when either is entered.
        let entered: std::collections::HashSet<&str> = sub
            .candidates
            .iter()
            .enumerate()
            .filter(|(c, _)| state.enters(*c))
            .map(|(_, cand)| cand.environment.name.as_str())
            .collect();
        let mut layers: Vec<String> = sub
            .candidates
            .iter()
            .filter(|cand| {
                cand.environment.defines_wrap_hooks()
                    && entered.contains(cand.environment.name.as_str())
            })
            .map(|cand| format!("'{}'", cand.environment.name))
            .collect();
        layers.extend(
            state
                .template
                .step_environments
                .iter()
                .flatten()
                .filter(|env| env.defines_wrap_hooks())
                .map(|env| format!("'{}' (stepEnvironments)", env.name)),
        );
        (state.index, state.template.name.as_str(), layers)
    });
    // Which Environments a Step's Sessions enter depends on the Step, so no
    // layer is shared by all of them.
    report_wrap_layers(&[], steps, |i, message| {
        staged
            .at(Stage::Step7, i, NO_SINGLE_INDEX)
            .add(&states[i].path, message);
    });
}
