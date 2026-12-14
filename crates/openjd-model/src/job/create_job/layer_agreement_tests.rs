// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Template validation and job creation decide each Environment's status
//! for a Step with one rule ([`crate::template::decide_job_environments`])
//! and build the single-layer rule's layers from those statuses with one
//! function ([`wrap_layers`]). These tests pin that the two stages agree:
//! wherever template validation knows a status (§7.6 rule 5), job creation,
//! with any Job Parameter values, decides the same one, so every layer
//! template validation counts as certain job creation counts too, and job
//! creation counts no layer that template validation knows is not entered.

use std::path::Path;

use crate::job::{self, EnvironmentScope, EnvironmentStatus};
use crate::template::validate_v2023_09::format_strings::known_enable_ifs;
use crate::template::validate_v2023_09::wrap_actions::{
    job_environment_reads, known_step_statuses, wrap_layers,
};
use crate::template::{JobTemplate, KnownStatus};
use crate::types::{CallerLimits, JobParameterInputValues};

const ALLOW: &[&str] = &["ENV_PARAMS", "EXPR", "WRAP_ACTIONS", "FEATURE_BUNDLE_1"];

/// `src` decoded and validated with `ENV_PARAMS` accepted, as `openjd
/// check` decodes it with the opt-in; `None` when template validation
/// rejects it.
fn decode(src: &str) -> Option<JobTemplate> {
    let limits = CallerLimits {
        accept_unreleased_env_params: true,
        ..CallerLimits::default()
    };
    let value =
        crate::template::parse::document_string_to_object(src, crate::DocumentType::Yaml, &limits)
            .ok()?;
    crate::decode_job_template(value, Some(ALLOW), &limits).ok()
}

/// The status job creation recorded for a Step's Environment of `scope`
/// named `name`: `NotConsidered` when it has no row.
fn created_status(step: &job::Step, scope: EnvironmentScope, name: &str) -> KnownStatus {
    step.environment_statuses
        .iter()
        .flat_map(|s| &s.environments)
        .find(|row| row.scope == scope && row.environment == name)
        .map_or(KnownStatus::NotConsidered, |row| {
            KnownStatus::Known(row.status)
        })
}

/// The status `check_environment_templates` knows for a Step's Environment
/// of `scope` named `name` (`known_environment_statuses`):
/// `NotConsidered` when it has no row, `NotKnown` for a `NotKnown` row.
fn checked_status(
    statuses: &job::StepEnvironmentStatuses,
    scope: EnvironmentScope,
    name: &str,
) -> KnownStatus {
    statuses
        .environments
        .iter()
        .find(|row| row.scope == scope && row.environment == name)
        .map_or(KnownStatus::NotConsidered, |row| match row.status {
            EnvironmentStatus::NotKnown => KnownStatus::NotKnown,
            status => KnownStatus::Known(status),
        })
}

/// Whether template validation's knowledge `known` admits job creation's
/// decision `created`.
fn agrees(known: KnownStatus, created: KnownStatus) -> bool {
    known == KnownStatus::NotKnown || known == created
}

/// Check that job creation of `jt`, with each of `inputs`, agrees with
/// what template validation knows of every Step's Environments and layers.
/// Returns the number of job creations that succeeded and were compared, and
/// adds each `jobEnvironments` entry's status template validation knew, by status, to
/// `known_counts`.
fn check_agreement(
    name: &str,
    jt: &JobTemplate,
    inputs: &[JobParameterInputValues],
    known_counts: &mut std::collections::HashMap<String, usize>,
) -> usize {
    let ctx = jt.default_validation_context();
    let known = known_enable_ifs(jt, &ctx, None);
    let reads = job_environment_reads(jt, &ctx);
    let job_envs = jt.job_environments.as_deref().unwrap_or(&[]);
    // What check_environment_templates knows, with nothing attached: at
    // least every status template validation knows, the same one, and one
    // job creation agrees with.
    let checked = crate::known_environment_statuses(jt, &[], &ctx);
    assert_eq!(checked.len(), jt.steps.len(), "{name}");
    for (i, template) in jt.steps.iter().enumerate() {
        let (job_known, step_known) = known_step_statuses(jt, &reads, &known, i, template);
        let names = job_envs
            .iter()
            .map(|e| (EnvironmentScope::Job, e.name.as_str()))
            .zip(job_known)
            .chain(
                template
                    .step_environments
                    .iter()
                    .flatten()
                    .map(|e| (EnvironmentScope::Step, e.name.as_str()))
                    .zip(step_known),
            );
        for ((scope, env), tv) in names {
            let ck = checked_status(&checked[i], scope, env);
            assert!(
                tv == KnownStatus::NotKnown || ck == tv,
                "{name}: Step {i}, {scope:?} {env}: template validation knows {tv:?}, \
                 check_environment_templates {ck:?}"
            );
        }
    }
    let mut compared = 0;
    for input in inputs {
        // POSIX paths on every host, as the integration tests' `job_params`
        // uses: on Windows "/templates" is not absolute, so every input
        // would be rejected and nothing compared.
        let mut opts = crate::PathParameterOptions::new("/templates", "/work");
        opts.path_format = openjd_expr::path_mapping::PathFormat::Posix;
        let Ok(params) = crate::preprocess_job_parameters(jt, input, &[], &opts) else {
            continue;
        };
        let Ok(created) = crate::create_job(jt, &[], &params, &ctx) else {
            continue;
        };
        compared += 1;
        for (i, (template, step)) in jt.steps.iter().zip(&created.steps).enumerate() {
            let (job_known, step_known) = known_step_statuses(jt, &reads, &known, i, template);
            let job_created: Vec<KnownStatus> = job_envs
                .iter()
                .map(|e| created_status(step, EnvironmentScope::Job, &e.name))
                .collect();
            let step_envs: Vec<_> = template.step_environments.iter().flatten().collect();
            let step_created: Vec<KnownStatus> = step_envs
                .iter()
                .map(|e| created_status(step, EnvironmentScope::Step, &e.name))
                .collect();
            for want in &job_known {
                *known_counts.entry(format!("{want:?}")).or_default() += 1;
            }
            for (k, got) in job_created.iter().enumerate() {
                let ck = checked_status(&checked[i], EnvironmentScope::Job, &job_envs[k].name);
                assert!(
                    agrees(ck, *got),
                    "{name}, input {input:?}: Step {i}, jobEnvironments[{k}]: \
                     check_environment_templates knows {ck:?}, job creation decided {got:?}"
                );
            }
            for (k, (want, got)) in job_known.iter().zip(&job_created).enumerate() {
                assert!(
                    agrees(*want, *got),
                    "{name}, input {input:?}: Step {i}, jobEnvironments[{k}]: template \
                     validation knows {want:?}, job creation decided {got:?}"
                );
            }
            for (j, (want, got)) in step_known.iter().zip(&step_created).enumerate() {
                assert!(
                    agrees(*want, *got),
                    "{name}, input {input:?}: Step {i}, stepEnvironments[{j}]: template \
                     validation knows {want:?}, job creation decided {got:?}"
                );
            }
            // The layers template validation counts as certain are among
            // those job creation counts, and those are among the ones
            // template validation does not know to be left out.
            let certain = wrap_layers(
                job_envs.iter().zip(job_known.iter().copied()),
                step_envs.iter().copied().zip(step_known.iter().copied()),
            );
            let counted = wrap_layers(
                job_envs.iter().zip(job_created.iter().copied()),
                step_envs.iter().copied().zip(step_created.iter().copied()),
            );
            let possible = |s: &KnownStatus| match s {
                KnownStatus::NotKnown => KnownStatus::Known(EnvironmentStatus::Entered),
                other => *other,
            };
            let possible = wrap_layers(
                job_envs.iter().zip(job_known.iter().map(possible)),
                step_envs
                    .iter()
                    .copied()
                    .zip(step_known.iter().map(possible)),
            );
            assert!(
                certain.iter().all(|l| counted.contains(l)),
                "{name}, input {input:?}: Step {i}: {certain:?} not all in {counted:?}"
            );
            assert!(
                counted.iter().all(|l| possible.contains(l)),
                "{name}, input {input:?}: Step {i}: {counted:?} not all in {possible:?}"
            );
        }
    }
    compared
}

/// One Job Parameter input of `F`.
fn input(f: bool) -> JobParameterInputValues {
    [(
        "F".to_string(),
        openjd_expr::ExprValue::String(if f { "true" } else { "false" }.to_string()),
    )]
    .into_iter()
    .collect()
}

/// Every combination of a wrapping `jobEnvironments` entry's `activation` and own
/// `enableIf`, a Step's entry for it, and a wrapping Step Environment's
/// `enableIf`, each known, `false`-known or decided only at job creation
/// (by a Job Parameter, by the Step's value, or by `Step.Name`), beside a
/// second `jobEnvironments` entry with the opposite `enableIf`: the stages agree on
/// every Environment's status and every layer, for both values of the Job
/// Parameter.
#[test]
fn the_stages_agree_on_every_status_and_layer() {
    let wrap = "script: {actions: {onWrapEnvEnter: {command: x}, onWrapTaskRun: {command: x}, \
                onWrapEnvExit: {command: x}}}";
    let enable_ifs = [
        "",
        "enableIf: true, ",
        "enableIf: false, ",
        "enableIf: \"Param.F\", ",
        "enableIf: \"not Param.F\", ",
        "enableIf: \"Env.Param.X == 1\", ",
    ];
    let entries = [
        "",
        "dependencies: [{environment: A}]\n  ",
        "dependencies: [{environment: A, enableIf: false}]\n  ",
        "dependencies: [{environment: A, enableIf: \"Param.F\"}]\n  ",
        "dependencies: [{environment: A, parameters: {X: 0}}]\n  ",
    ];
    let step_enable_ifs = [
        "",
        "enableIf: false, ",
        "enableIf: \"Param.F\", ",
        "enableIf: \"Step.Name == 'S'\", ",
    ];
    let inputs = [input(true), input(false)];
    let (mut decoded, mut compared) = (0, 0);
    let mut known_counts = std::collections::HashMap::new();
    for activation in ["ALWAYS", "BY_DEFAULT", "ON_REQUEST"] {
        for own in enable_ifs {
            for entry in entries {
                for step_env in step_enable_ifs {
                    let src = format!(
                        "specificationVersion: jobtemplate-2023-09\n\
                         extensions: [ENV_PARAMS, EXPR, WRAP_ACTIONS]\nname: J\n\
                         parameterDefinitions: [{{name: F, type: BOOL, default: true}}]\n\
                         jobEnvironments:\n\
                         - {{name: A, activation: {activation}, {own}envParameterDefinitions: \
                         [{{name: X, type: INT, default: 1}}], {wrap}}}\n\
                         - {{name: B, enableIf: \"not Param.F\", variables: {{V: x}}}}\n\
                         steps:\n- name: S\n  {entry}stepEnvironments:\n  \
                         - {{name: L, {step_env}{wrap}}}\n  \
                         script: {{actions: {{onRun: {{command: x}}}}}}\n\
                         - name: T\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
                    );
                    let Some(jt) = decode(&src) else {
                        continue;
                    };
                    decoded += 1;
                    compared += check_agreement(&src, &jt, &inputs, &mut known_counts);
                }
            }
        }
    }
    // Most combinations decode, and most of those create a Job for some
    // input, so the comparison is not vacuous.
    assert!(decoded > 150, "{decoded} decoded");
    assert!(compared > 150, "{compared} compared");
    // Template validation knows each status somewhere, so every kind of
    // agreement is checked, not only `NotKnown`'s.
    for status in [
        "Known(Entered)",
        "Known(Declined)",
        "Known(Disabled)",
        "NotConsidered",
        "NotKnown",
    ] {
        assert!(
            known_counts.get(status).is_some_and(|n| *n > 10),
            "{status}: {known_counts:?}"
        );
    }
}

/// Every combination of three wrapping `jobEnvironments` entries' groups, own
/// `enableIf`s and a Step's entries for them, each `enableIf` known,
/// `false`-known or decided only at job creation: the stages agree on every
/// Environment's status, a superseded one included, and every layer, for
/// both values of the Job Parameter. Template validation is not given the
/// Environment Templates to be attached, so it knows a grouped one only to
/// be superseded, declined or not considered, never entered or disabled.
#[test]
fn the_stages_agree_on_every_group() {
    let wrap = "script: {actions: {onWrapEnvEnter: {command: x}, onWrapTaskRun: {command: x}, \
                onWrapEnvExit: {command: x}}}";
    let enable_ifs = [
        "",
        "enableIf: false, ",
        "enableIf: \"Param.F\", ",
        "enableIf: \"not Param.F\", ",
    ];
    let groups = ["exclusiveGroup: G, ", "exclusiveGroup: H, ", ""];
    let entries = [
        "",
        "dependencies: [{environment: A, enableIf: false}]\n  ",
        "dependencies: [{environment: A, enableIf: \"Param.F\"}, {environment: C}]\n  ",
        "dependencies: [{environment: C}]\n  ",
    ];
    let inputs = [input(true), input(false)];
    let (mut decoded, mut compared) = (0, 0);
    let mut known_counts = std::collections::HashMap::new();
    for a in enable_ifs {
        for b in enable_ifs {
            for b_group in groups {
                for c_group in groups {
                    for entry in entries {
                        let src = format!(
                            "specificationVersion: jobtemplate-2023-09\n\
                             extensions: [ENV_PARAMS, EXPR, WRAP_ACTIONS]\nname: J\n\
                             parameterDefinitions: [{{name: F, type: BOOL, default: true}}]\n\
                             jobEnvironments:\n\
                             - {{name: A, exclusiveGroup: G, {a}{wrap}}}\n\
                             - {{name: B, {b_group}{b}{wrap}}}\n\
                             - {{name: C, activation: ON_REQUEST, {c_group}{wrap}}}\n\
                             steps:\n- name: S\n  {entry}\
                             script: {{actions: {{onRun: {{command: x}}}}}}\n\
                             - name: T\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
                        );
                        let Some(jt) = decode(&src) else {
                            continue;
                        };
                        decoded += 1;
                        compared += check_agreement(&src, &jt, &inputs, &mut known_counts);
                    }
                }
            }
        }
    }
    assert!(decoded > 150, "{decoded} decoded");
    assert!(compared > 150, "{compared} compared");
    for status in [
        "Known(Entered)",
        "Known(Declined)",
        "Known(Disabled)",
        "Known(Superseded)",
        "NotConsidered",
        "NotKnown",
    ] {
        assert!(
            known_counts.get(status).is_some_and(|n| *n > 10),
            "{status}: {known_counts:?}"
        );
    }
}

/// The same agreement over every `ENV_PARAMS` `job_templates` conformance
/// file that template validation accepts, with the Job Parameters'
/// defaults, when `OPENJD_CONFORMANCE_TESTS` names the specification's
/// `conformance-tests` directory; skipped otherwise.
#[test]
fn the_stages_agree_over_the_conformance_job_templates() {
    let Some(dir) = std::env::var_os("OPENJD_CONFORMANCE_TESTS") else {
        eprintln!("OPENJD_CONFORMANCE_TESTS is not set; skipped");
        return;
    };
    let dir = Path::new(&dir).join("2023-09/ENV_PARAMS/job_templates");
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "yaml" || x == "json"))
        .collect();
    entries.sort();
    let (mut decoded, mut compared) = (0, 0);
    for path in &entries {
        let src = std::fs::read_to_string(path).unwrap();
        let Some(jt) = decode(&src) else {
            continue;
        };
        decoded += 1;
        compared += check_agreement(
            &path.display().to_string(),
            &jt,
            &[JobParameterInputValues::new()],
            &mut std::collections::HashMap::new(),
        );
    }
    eprintln!(
        "{} files, {decoded} accepted by template validation, {compared} Jobs created and compared",
        entries.len()
    );
    assert!(compared > 0);
}
