// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Each Step's Environment statuses, effective Environment parameter
//! values and discarded host requirements on the Job that
//! [`create_job`](super::create_job) returns, and the last checks of §7.4.1
//! over each Step's set of Environments as job creation decides it.

use crate::error::ModelError;
use crate::job;
use crate::template::validate_v2023_09::wrap_actions::{report_wrap_layers, wrap_layers};
use crate::template::KnownStatus;

use super::env_params::StepState;
use super::staged::{Stage, StagedErrors, NO_SINGLE_INDEX};

/// The Job of `sub`, from `job` and every Step's `states`, after §7.4.1
/// steps 1–6 and 7's value checks: each Step's values, then the
/// `WRAP_ACTIONS` single-layer rule over each Step's set (RFC 0008, step
/// 7), then each Step's combined host requirements over the Job
/// Environments `envs` (step 8), then each Step's statuses and discarded
/// host requirements. Every error in `staged` is reported in one
/// `ModelValidation` error ([`StagedErrors::finish`]); the caller limits
/// only when there is no other, measured before step 8, on the Steps and
/// Environments it does not change.
pub(super) fn created_job(
    sub: &super::Submission<'_>,
    envs: &super::env_params::Environments<'_>,
    mut job: job::Job,
    mut states: Vec<StepState<'_>>,
    mut staged: StagedErrors,
) -> Result<job::Job, ModelError> {
    // The caller limits abort job creation alone, and only when no other
    // error was found, so they are reported after every other check.
    let limits = super::check_caller_limits(&job.steps, job.job_environments.as_deref(), sub.ctx);
    for (step, state) in job.steps.iter_mut().zip(&mut states) {
        // The values in the Job's Environment order.
        let values: Vec<_> = state
            .envs
            .iter_mut()
            .filter_map(|e| e.values.take())
            .collect();
        step.environment_parameters = (!values.is_empty()).then_some(values);
    }
    check_wrap_layers(sub, &states, &mut staged);
    super::host_requirements::combine_step_host_requirements(
        &mut job,
        sub,
        envs,
        &mut states,
        &mut staged,
    );
    staged.finish("JobTemplate")?;
    limits?;

    let lists_env_params = sub
        .job_template
        .profile()
        .has_extension(crate::types::ModelExtension::EnvParams);
    for (step, mut state) in job.steps.iter_mut().zip(states) {
        step.discarded_host_requirements = std::mem::take(&mut state.discarded_host_requirements);
        step.environment_statuses = lists_env_params.then(|| step_statuses(sub, state));
    }
    Ok(job)
}

/// What job creation decided about one Step's Environments: every
/// Environment it considered, with its status, and its optional entries
/// that named nothing.
fn step_statuses(
    sub: &super::Submission<'_>,
    state: StepState<'_>,
) -> job::StepEnvironmentStatuses {
    // A `jobEnvironments` entry whose name an earlier one has (a
    // template-validation error) takes the first's decision, its group's
    // included (`Environments::reached_environment`), so its row records the
    // first's group.
    let mut first_of_name = std::collections::HashMap::new();
    for c in &sub.candidates {
        first_of_name
            .entry(c.environment.name.as_str())
            .or_insert(c.environment);
    }
    let job_envs = sub
        .candidates
        .iter()
        .zip(&state.envs)
        .filter_map(|(c, decided)| {
            let status = decided.status?;
            debug_assert!(
                decided.superseded_by.is_none() || status == job::EnvironmentStatus::Superseded,
                "a winner is recorded only for a superseded Environment"
            );
            Some(job::StepEnvironmentStatus {
                document: job::Document::JobTemplate,
                environment: c.environment.name.clone(),
                scope: job::EnvironmentScope::Job,
                status,
                exclusive_group: first_of_name[c.environment.name.as_str()]
                    .effective_exclusive_group()
                    .map(str::to_string),
                superseded_by: decided.superseded_by.map(|w| job::SupersedingEnvironment {
                    document: job::Document::JobTemplate,
                    environment: sub.candidates[w].environment.name.clone(),
                    scope: job::EnvironmentScope::Job,
                }),
            })
        });
    let step = state
        .template
        .step_environments
        .iter()
        .flatten()
        .zip(&state.step_environments_enabled)
        .map(|(env, &enabled)| job::StepEnvironmentStatus {
            document: job::Document::JobTemplate,
            environment: env.name.clone(),
            scope: job::EnvironmentScope::Step,
            status: if enabled {
                job::EnvironmentStatus::Entered
            } else {
                job::EnvironmentStatus::Disabled
            },
            // Template validation rejects `exclusiveGroup` on a
            // `stepEnvironments` entry, so none is superseded.
            exclusive_group: None,
            superseded_by: None,
        });
    job::StepEnvironmentStatuses {
        environments: job_envs.chain(step).collect(),
        optional_entries_not_found: state.not_found,
    }
}

/// The `WRAP_ACTIONS` single-layer rule (RFC 0008) over each Step's
/// Environment set (§7.4.1 step 7): the Job Environments its Sessions
/// enter and its Step Environments whose own `enableIf` is not `false`, as
/// steps 4 and 6 decided them, built with [`wrap_layers`] as template
/// validation builds them (§7.6 rule 5, from what it knows): the Step's
/// final set, without a disabled or superseded one. This check also covers
/// an `enableIf` known only at job creation, on an entry or an
/// Environment, and an `exclusiveGroup` that template validation does not
/// decide. Steps with the same layers get one error, filed under the first.
fn check_wrap_layers(
    sub: &super::Submission<'_>,
    states: &[StepState<'_>],
    staged: &mut StagedErrors,
) {
    use job::EnvironmentStatus::{Disabled, Entered};
    // A stopped Step enters no Environment for the rule, so it neither
    // joins nor heads a group.
    let steps = states.iter().filter(|state| !state.stopped).map(|state| {
        // Step 6 gives a `jobEnvironments` entry whose name an earlier one
        // has (a template-validation error) the first's decision, so each
        // counts exactly when the Step's statuses mark it `Entered`.
        let job = sub.candidates.iter().enumerate().map(|(c, cand)| {
            let status = if state.enters_job_environment(c) {
                KnownStatus::Known(Entered)
            } else {
                KnownStatus::NotConsidered
            };
            (cand.environment, status)
        });
        let step_envs = state
            .template
            .step_environments
            .iter()
            .flatten()
            .zip(&state.step_environments_enabled)
            .map(|(env, &enabled)| {
                (
                    env,
                    KnownStatus::Known(if enabled { Entered } else { Disabled }),
                )
            });
        (
            state.index,
            state.template.name.as_str(),
            wrap_layers(job, step_envs),
        )
    });
    // Which Environments a Step's Sessions enter depends on the Step, so no
    // layer is shared by all of them.
    report_wrap_layers(&[], steps, |i, message| {
        staged
            .at(Stage::Step7, i, NO_SINGLE_INDEX)
            .add(&states[i].path, message);
    });
}
