// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Each Step's Environment statuses, effective Environment parameter
//! values and discarded host requirements on the Job that
//! [`create_job`](super::create_job()) returns, and the last checks of §7.4.1 over each Step's set of
//! Environments as job creation decides it.

use crate::error::ModelError;
use crate::job;
use crate::template::validate_v2023_09::wrap_actions::{
    report_wrap_layers, wrap_layers_of_documents,
};
use crate::template::KnownStatus;
use crate::types::ModelExtension;

use super::env_params::StepState;
use super::staged::{Stage, StagedErrors, NO_SINGLE_INDEX};

/// The Job of `sub`, from `job`, the Job built from the Job Template alone,
/// and every Step's `states`, after §7.4.1 steps 1–6 and 7's value checks:
/// the attached Environments before the Job Template's own (§1.1 item 7),
/// each Step's values, then the `WRAP_ACTIONS` single-layer rule over each
/// Step's set (RFC 0008, step 7), then each Step's combined host
/// requirements over the Environments `envs` (step 8), then each Step's
/// statuses and discarded host requirements. Every error in `staged` is
/// reported in one `ModelValidation` error ([`StagedErrors::finish`]); the
/// caller limits only when there is no other, measured before step 8, on
/// the Steps and every Environment of the Job, which it does not change.
pub(super) fn created_job(
    sub: &super::Submission<'_>,
    envs: &super::env_params::Environments<'_>,
    mut job: job::Job,
    mut states: Vec<StepState<'_>>,
    mut staged: StagedErrors,
) -> Result<job::Job, ModelError> {
    if !sub.attached.is_empty() {
        let attached = sub.candidates[..sub.attached.len()].iter().map(|c| {
            // Filtered to the symbols the Environment references, so
            // `Job.EnvNames` is kept only by one that reads it.
            super::convert_environment_with_symtab(c.environment, Some(&sub.attached_symtab))
        });
        let environments: Vec<_> = attached
            .chain(job.job_environments.take().into_iter().flatten())
            .collect();
        job.job_environment_documents =
            Some(sub.candidates.iter().map(|c| c.document.clone()).collect());
        job.job_environments = Some(environments);
    }
    // The caller limits abort job creation alone, and only when no other
    // error was found, so they are reported after every other check.
    let limits = super::check_caller_limits(
        &job.steps,
        job.job_environments.as_deref(),
        job.job_environment_documents.as_deref(),
        sub.ctx,
    );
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
    staged.finish(sub.model_name())?;
    limits?;

    // Some exactly when a document of the Job lists `ENV_PARAMS`.
    let lists_env_params = sub.lists_env_params
        || sub.attached.iter().any(|a| {
            a.template
                .profile()
                .has_extension(ModelExtension::EnvParams)
        });
    for (step, mut state) in job.steps.iter_mut().zip(states) {
        step.discarded_host_requirements = std::mem::take(&mut state.discarded_host_requirements);
        step.environment_statuses = lists_env_params.then(|| step_statuses(sub, envs, state));
    }
    Ok(job)
}

/// The scope of an Environment of the Job declared by `document`.
fn scope_of(document: &job::Document) -> job::EnvironmentScope {
    match document {
        job::Document::JobTemplate => job::EnvironmentScope::Job,
        job::Document::EnvironmentTemplate { .. } => job::EnvironmentScope::Attached,
    }
}

/// What job creation decided about one Step's Environments: every
/// Environment it considered, with its status, and its optional entries
/// that named nothing.
pub(super) fn step_statuses(
    sub: &super::Submission<'_>,
    envs: &super::env_params::Environments<'_>,
    state: StepState<'_>,
) -> job::StepEnvironmentStatuses {
    let job_envs = sub
        .candidates
        .iter()
        .zip(&state.envs)
        .enumerate()
        .filter_map(|(c, (cand, decided))| {
            let status = decided.status?;
            debug_assert!(
                decided.superseded_by.is_none() || status == job::EnvironmentStatus::Superseded,
                "a winner is recorded only for a superseded Environment"
            );
            // A `jobEnvironments` entry whose name an earlier one has (a
            // template-validation error) takes the first's decision, its
            // group's included (`Environments::reached_environment`), so
            // its row records the first's group. An Environment from a
            // document that does not list `ENV_PARAMS` has no group (§4
            // item 4), whatever was set in code.
            let first = &sub.candidates[envs.reached_environment(c)];
            Some(job::StepEnvironmentStatus {
                document: cand.document.clone(),
                environment: cand.environment.name.clone(),
                scope: scope_of(&cand.document),
                status,
                exclusive_group: first
                    .environment
                    .effective_exclusive_group()
                    .filter(|_| first.lists_env_params)
                    .map(str::to_string),
                superseded_by: decided.superseded_by.map(|w| {
                    let winner = &sub.candidates[w];
                    job::SupersedingEnvironment {
                        document: winner.document.clone(),
                        environment: winner.environment.name.clone(),
                        scope: scope_of(&winner.document),
                    }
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
            status: match KnownStatus::from_enable_if(enabled) {
                KnownStatus::Known(status) => status,
                // Only before the Job is created.
                KnownStatus::NotKnown | KnownStatus::NotConsidered => {
                    job::EnvironmentStatus::NotKnown
                }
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
/// Environment set (§7.4.1 step 7): the Environments of the Job its
/// Sessions enter, attached ones included, each named with its document,
/// and its Step Environments whose own `enableIf` is not `false`, as steps
/// 4 and 6 decided them, built with [`wrap_layers_of_documents`] as
/// template validation builds them (§7.6 rule 5, from what it knows): the
/// Step's final set, without a disabled or superseded one. This check also
/// covers an `enableIf` known only at job creation, on an entry or an
/// Environment, an `exclusiveGroup` that template validation does not
/// decide, and the attached Environments, which it does not know. Steps
/// with the same layers get one error, filed under the first.
pub(super) fn check_wrap_layers(
    sub: &super::Submission<'_>,
    states: &[StepState<'_>],
    staged: &mut StagedErrors,
) {
    use job::EnvironmentStatus::Entered;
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
            let document = match &cand.document {
                job::Document::JobTemplate => None,
                attached => Some(attached),
            };
            (cand.environment, document, status)
        });
        let step_envs = state
            .template
            .step_environments
            .iter()
            .flatten()
            .zip(&state.step_environments_enabled)
            .map(|(env, &enabled)| (env, KnownStatus::from_enable_if(enabled)));
        (
            state.index,
            state.template.name.as_str(),
            wrap_layers_of_documents(job, step_envs),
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
