// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Each Step's Environment statuses and effective Environment parameter
//! values on the Job that [`create_job`](super::create_job) returns, and the
//! last checks of §7.4.1 over each Step's set of Environments as job creation
//! decides it.

use crate::error::ModelError;
use crate::job;
use crate::template::validate_v2023_09::wrap_actions::{report_wrap_layers, wrap_layers};
use crate::template::KnownStatus;

use super::env_params::StepState;
use super::staged::{Stage, StagedErrors, NO_SINGLE_INDEX};

/// The Job of `sub`, from `job` and every Step's `states`, after §7.4.1
/// steps 1–6 and 7's value checks: each Step's values, Environments and
/// statuses, then the
/// `WRAP_ACTIONS` single-layer rule over each Step's set (RFC 0008, step
/// 7). Every error in `staged` is reported in one `ModelValidation`
/// error ([`StagedErrors::finish`]); the caller limits only when there is
/// no other.
pub(super) fn created_job(
    sub: &super::Submission<'_>,
    mut job: job::Job,
    states: Vec<StepState<'_>>,
    mut staged: StagedErrors,
) -> Result<job::Job, ModelError> {
    // The caller limits abort job creation alone, and only when no other
    // error was found, so they are reported after every other check.
    let limits = super::check_caller_limits(&job.steps, job.job_environments.as_deref(), sub.ctx);
    check_wrap_layers(sub, &states, &mut staged);
    staged.finish("JobTemplate")?;
    limits?;

    let lists_env_params = sub
        .job_template
        .profile()
        .has_extension(crate::types::ModelExtension::EnvParams);
    for (step, mut state) in job.steps.iter_mut().zip(states) {
        // The values in the Job's Environment order.
        let values: Vec<_> = state
            .envs
            .iter_mut()
            .filter_map(|e| e.values.take())
            .collect();
        step.environment_parameters = (!values.is_empty()).then_some(values);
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
    let job_envs = sub
        .candidates
        .iter()
        .zip(&state.envs)
        .filter_map(|(c, decided)| {
            Some(job::StepEnvironmentStatus {
                document: job::Document::JobTemplate,
                environment: c.environment.name.clone(),
                scope: job::EnvironmentScope::Job,
                status: decided.status?,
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
/// validation builds them (§7.6 rule 5, from what it knows). This check
/// also covers an `enableIf` known only at job creation, on an entry or an
/// Environment. It does not yet apply an Environment's `exclusiveGroup`:
/// every Job Environment the Step enters counts, so it can reject a Job
/// whose template validation passed.
/// Steps with the same layers get one error, filed under the first.
fn check_wrap_layers(
    sub: &super::Submission<'_>,
    states: &[StepState<'_>],
    staged: &mut StagedErrors,
) {
    use job::EnvironmentStatus::{Disabled, Entered};
    // A stopped Step enters no Environment for the rule, so it neither
    // joins nor heads a group.
    let steps = states.iter().filter(|state| !state.stopped).map(|state| {
        // By name, as the Step's `Entered` statuses name them, so a
        // `jobEnvironments` entry whose name an earlier one has (a
        // template-validation error) counts when either is entered.
        let entered: std::collections::HashSet<&str> = sub
            .candidates
            .iter()
            .enumerate()
            .filter(|(c, _)| state.enters(*c))
            .map(|(_, cand)| cand.environment.name.as_str())
            .collect();
        let job = sub.candidates.iter().map(|cand| {
            let status = if entered.contains(cand.environment.name.as_str()) {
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
