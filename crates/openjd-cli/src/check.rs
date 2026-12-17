// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `openjd check` command — validate a template file.

use clap::Args;
use openjd_model::template::parse;
use std::path::PathBuf;

#[derive(Args)]
pub struct CheckArgs {
    /// Path to the template file
    pub path: PathBuf,

    /// Extensions to support (comma-separated or repeated). Empty string disables all.
    #[arg(long = "extensions")]
    pub extensions: Option<String>,

    /// Environment Template files to check a Job Template against, in the
    /// order a queue would attach them (repeatable)
    #[arg(long = "environment", alias = "env")]
    pub environments: Vec<PathBuf>,
}

pub fn execute(args: CheckArgs) -> Result<(), Box<dyn std::error::Error>> {
    let path = &args.path;
    let content = crate::common::read_input_file(path)?;
    let template_value = parse::document_string_to_object(
        &content,
        crate::common::document_type(path),
        &crate::common::caller_limits(),
    )?;

    // Owned, so the template value can be moved into the decoder below
    // instead of copied.
    let version_str = template_value
        .get("specificationVersion")
        .and_then(|v| v.as_str())
        .ok_or("Missing field 'specificationVersion'")?
        .to_string();

    let exts = crate::common::parse_extensions(&args.extensions)?;
    let supported: Vec<&str> = exts.iter().map(|s| s.as_str()).collect();

    let version = version_str.parse::<openjd_model::TemplateSpecificationVersion>();
    match version {
        Ok(v) if v.is_job_template() => {
            let job_template = parse::decode_job_template(
                template_value,
                Some(&supported),
                &crate::common::caller_limits(),
            )?;
            let env_templates =
                crate::common::read_environment_templates(&args.environments, &supported)?;
            let labels = crate::common::environment_labels(&args.environments);
            let attached = crate::common::attach_environment_templates(&env_templates, &labels);
            let ctx = crate::common::submission_context(&job_template);
            if !attached.is_empty() {
                check_with_environments(&job_template, &attached, &ctx)?;
            }
            // Only a document that lists `ENV_PARAMS` can disable or
            // supersede an Environment, so without one there is no line to
            // print and the statuses are not computed.
            let lists_env_params = std::iter::once(job_template.profile())
                .chain(env_templates.iter().map(|t| t.profile()))
                .any(|p| p.has_extension(openjd_model::ModelExtension::EnvParams));
            if lists_env_params {
                let statuses =
                    openjd_model::known_environment_statuses(&job_template, &attached, &ctx);
                for line in left_out_lines(&job_template, &statuses) {
                    println!("{line}");
                }
            }
        }
        Ok(v) if v.is_environment_template() => {
            if !args.environments.is_empty() {
                return Err(
                    "--environment applies only when checking a Job Template; this is an \
                     Environment Template."
                        .into(),
                );
            }
            parse::decode_environment_template(
                template_value,
                Some(&supported),
                &crate::common::caller_limits(),
            )?;
        }
        Ok(_) | Err(_) => {
            return Err(format!("Unknown template 'specificationVersion' ({version_str}).").into());
        }
    }

    println!("Template at '{}' passes validation checks.", path.display());
    Ok(())
}

/// The checks of `job_template` with `attached` that need no Job Parameter
/// values: the Job Parameter merge and the satisfiability of each merged
/// definition's constraints (Template Schemas §1.2.1), then
/// `check_environment_templates` (§3.2). Warnings go to stderr.
fn check_with_environments(
    job_template: &openjd_model::template::JobTemplate,
    attached: &[openjd_model::AttachedEnvironmentTemplate<'_>],
    ctx: &openjd_model::ValidationContext,
) -> Result<(), Box<dyn std::error::Error>> {
    // Every merged definition whose constraints no value meets, one line
    // each, as `preprocess_job_parameters` reports them for `openjd run`.
    let unsatisfiable: Vec<String> =
        openjd_model::merge_job_parameter_definitions(job_template, attached)?
            .iter()
            .filter_map(|merged| merged.validate_satisfiable().err())
            .map(|e| match e {
                openjd_model::ModelError::DecodeValidation(message)
                | openjd_model::ModelError::Compatibility(message) => message,
                other => other.to_string(),
            })
            .collect();
    if !unsatisfiable.is_empty() {
        return Err(openjd_model::ModelError::DecodeValidation(unsatisfiable.join("\n")).into());
    }
    let warnings = openjd_model::check_environment_templates(job_template, attached, ctx)?;
    crate::common::print_submission_warnings(&warnings);
    Ok(())
}

/// The lines for each Step's Environments that its Sessions would enter
/// but that are certainly left out before the Job is created
/// (`ENV_PARAMS`, Template Schemas §4 items 6 and 7): one naming those its
/// own `enableIf` disables, in the order a Session enters them, then one
/// for each that an earlier Environment of its `exclusiveGroup`
/// supersedes, naming the winner when that is known.
fn left_out_lines(
    jt: &openjd_model::template::JobTemplate,
    statuses: &[openjd_model::job::StepEnvironmentStatuses],
) -> Vec<String> {
    use openjd_model::job::{EnvironmentScope, EnvironmentStatus};
    let label =
        |name: &str, scope: EnvironmentScope, document: &openjd_model::job::Document| match scope {
            EnvironmentScope::Job => format!("'{name}' (jobEnvironments)"),
            EnvironmentScope::Step => format!("'{name}' (stepEnvironments)"),
            // `Attached`, and any later scope, by its document.
            _ => format!("'{name}' ({document})"),
        };
    let mut lines = Vec::new();
    for (step, statuses) in jt.steps.iter().zip(statuses) {
        let envs = &statuses.environments;
        let disabled: Vec<String> = envs
            .iter()
            .filter(|s| s.status == EnvironmentStatus::Disabled)
            .map(|s| label(&s.environment, s.scope, &s.document))
            .collect();
        if !disabled.is_empty() {
            let noun = if disabled.len() == 1 {
                "Environment"
            } else {
                "Environments"
            };
            lines.push(format!(
                "Step '{}': enableIf: false disables {noun} {} for its Sessions.",
                step.name,
                disabled.join(", ")
            ));
        }
        for s in envs
            .iter()
            .filter(|s| s.status == EnvironmentStatus::Superseded)
        {
            let winner = s.superseded_by.as_ref().map_or(String::new(), |w| {
                format!(" with {}", label(&w.environment, w.scope, &w.document))
            });
            lines.push(format!(
                "Step '{}': exclusiveGroup '{}' supersedes Environment {}{winner} for its \
                 Sessions.",
                step.name,
                s.exclusive_group.as_deref().unwrap_or_default(),
                label(&s.environment, s.scope, &s.document),
            ));
        }
    }
    lines
}
