// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Each Step's Environment statuses and effective Environment parameter
//! values on the Job that [`create_job`](super::create_job) returns, and the
//! last checks of §7.4.1 over each Step's final set of Environments.

use crate::error::ModelError;
use crate::job;
use crate::template::validate_v2023_09::wrap_actions::report_wrap_layers;

use super::env_params::StepState;
use super::staged::{Stage, StagedErrors, NO_SINGLE_INDEX};

/// The Job of `sub`, from `job` and every Step's `states`, after §7.4.1
/// steps 1–5 and 7's value checks: each Step's values, Environments and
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
        let statuses = step_statuses(sub, state);
        step.entered_job_environments = entered_job_environments(&statuses, sub.candidates.len());
        step.environment_statuses = lists_env_params.then_some(statuses);
    }
    Ok(job)
}

/// One Step's [`job::Step::entered_job_environments`], from its `statuses`:
/// the `Entered` Job Environments, in order, or `None` when that is all
/// `job_environment_count` of them.
fn entered_job_environments(
    statuses: &job::StepEnvironmentStatuses,
    job_environment_count: usize,
) -> Option<Vec<job::EnvironmentRef>> {
    let entered: Vec<job::EnvironmentRef> = statuses
        .environments
        .iter()
        .filter(|s| s.scope == job::EnvironmentScope::Job)
        .filter(|s| s.status == job::EnvironmentStatus::Entered)
        .map(|s| job::EnvironmentRef {
            document: s.document.clone(),
            environment: s.environment.clone(),
        })
        .collect();
    (entered.len() < job_environment_count).then_some(entered)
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
        .map(|env| job::StepEnvironmentStatus {
            document: job::Document::JobTemplate,
            environment: env.name.clone(),
            scope: job::EnvironmentScope::Step,
            status: job::EnvironmentStatus::Entered,
        });
    job::StepEnvironmentStatuses {
        environments: job_envs.chain(step).collect(),
        optional_entries_not_found: state.not_found,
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
