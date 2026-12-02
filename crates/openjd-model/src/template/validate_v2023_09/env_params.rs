// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Pass 11: validate or reject `ENV_PARAMS` features (RFC 0010).
//!
//! Six schema additions are gated by the `ENV_PARAMS` extension:
//! - `envParameterDefinitions` on an `<Environment>` (§4 item 3, §4.5);
//! - `activation` on an `<Environment>` (§4 item 4);
//! - `hostRequirements` on an `<Environment>` (§4 item 5);
//! - `enableIf` on an `<Environment>` (§4 item 6), on every position;
//! - `exclusiveGroup` on an `<Environment>` (§4 item 7);
//! - the `step:` form of a `<StepDependency>`, a synonym of `dependsOn:`
//!   whose Step rules are pass 6's (§3.2 item 2), and the `environment:`
//!   form (§3.2).
//!
//! A document that lists `ENV_PARAMS` must also list `EXPR` (§1.1 item 3,
//! §1.2 item 3); [`check_expr_prerequisite`] rejects one that does not
//! before any pass runs.
//!
//! Without the extension each use is an error. With it, this pass checks
//! the structural rules of the fields that involve no format string and no
//! expression:
//!
//! - §4, after item 10: no `envParameterDefinitions`, `activation`,
//!   `hostRequirements`, or `exclusiveGroup` on a `stepEnvironments` entry;
//! - §4 item 3 constraints 1–3: 1–50 definitions with unique names;
//! - §4.5 and its item 2: each definition's own checks, those of the Job
//!   Parameter of the same type (every Job Parameter type is available,
//!   since `EXPR` is listed), which include those of a `userInterface`,
//!   `objectType`, or `dataFlow` (permitted, and informational);
//! - §4 item 7: an `exclusiveGroup` is an `<Identifier>` (§7.1), and not on
//!   an Environment with `activation: ALWAYS` (constraint 1);
//! - §4.1: the name an `environment:` entry gives is an
//!   `<EnvironmentName>`.
//!
//! §3.2 constraint 1 (exactly one of `dependsOn`, `step`, and
//! `environment`) is checked with the other dependency rules in pass 6, and
//! an Environment's `hostRequirements` against §3.3 in pass 6 too.

use std::collections::HashSet;

use super::EffectiveLimits;
use crate::error::{path_field, path_index, PathElement, ValidationErrors};
use crate::template::{
    is_identifier, Environment, EnvironmentParameterDefinition, EnvironmentTemplate, JobTemplate,
};
use crate::types::{ModelExtension, ValidationContext};

/// §4 item 3 constraint 2: at most 50 definitions on an Environment. Fixed
/// by the spec; not raised by `FEATURE_BUNDLE_1`.
const MAX_ENV_PARAMS: usize = 50;

/// Where an Environment sits, which decides whether it may declare
/// parameters (§4, after item 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EnvPlacement {
    /// A `jobEnvironments` entry or an Environment Template's
    /// `environment`.
    Declaring,
    /// A `stepEnvironments` entry.
    Step,
}

/// The prerequisite of `ENV_PARAMS`: a document that lists it must also
/// list `EXPR` (Template Schemas §1.1 item 3; §1.2 item 3 gives an
/// Environment Template the same prerequisites). `section` is the item
/// the message cites. Reports at `extensions` and returns `false` when
/// the document breaks the rule; the caller then runs no other pass, so
/// every other check may take `EXPR` as listed wherever `ENV_PARAMS` is.
pub(super) fn check_expr_prerequisite(
    ctx: &ValidationContext,
    section: &str,
    errors: &mut ValidationErrors,
) -> bool {
    let ok = !ctx.profile.has_extension(ModelExtension::EnvParams)
        || ctx.profile.has_extension(ModelExtension::Expr);
    if !ok {
        errors.add(
            &path_field(&[], "extensions"),
            format!(
                "ENV_PARAMS requires EXPR; both must be listed in the template's `extensions` \
                 (Template Schemas {section})."
            ),
        );
    }
    ok
}

/// Validate `ENV_PARAMS` rules for a Job Template.
pub fn validate_env_params_job_template(
    jt: &JobTemplate,
    ctx: &ValidationContext,
    errors: &mut ValidationErrors,
) {
    let active = ctx.profile.has_extension(ModelExtension::EnvParams);
    let limits = EffectiveLimits::from_context(ctx);

    let root: Vec<PathElement> = vec![];
    if let Some(envs) = &jt.job_environments {
        let envs_path = path_field(&root, "jobEnvironments");
        for (i, env) in envs.iter().enumerate() {
            check_environment(
                env,
                &path_index(&envs_path, i),
                EnvPlacement::Declaring,
                active,
                &limits,
                errors,
            );
        }
    }

    for (i, step) in jt.steps.iter().enumerate() {
        let step_path = path_index(&path_field(&root, "steps"), i);
        if let Some(envs) = &step.step_environments {
            let envs_path = path_field(&step_path, "stepEnvironments");
            for (j, env) in envs.iter().enumerate() {
                check_environment(
                    env,
                    &path_index(&envs_path, j),
                    EnvPlacement::Step,
                    active,
                    &limits,
                    errors,
                );
            }
        }

        let Some(deps) = &step.dependencies else {
            continue;
        };
        let deps_path = path_field(&step_path, "dependencies");
        for (j, dep) in deps.iter().enumerate() {
            let dep_path = path_index(&deps_path, j);
            // §3.2 item 2: `step` is the ENV_PARAMS synonym of `dependsOn`;
            // its Step rules are pass 6's.
            if dep.step.is_some() && !active {
                errors.add(
                    &dep_path,
                    "the 'step' form of a dependency requires the ENV_PARAMS extension.",
                );
            }
            let Some(name) = &dep.environment else {
                continue;
            };
            if !active {
                errors.add(
                    &dep_path,
                    "the 'environment' form of a dependency requires the ENV_PARAMS extension.",
                );
                continue;
            }
            // §4.1 `<EnvironmentName>`: the name is checked whatever the
            // entry's form, since an invalid name can never resolve.
            check_environment_name(name, &path_field(&dep_path, "environment"), &limits, errors);
        }
    }
}

/// Validate `ENV_PARAMS` rules for an Environment Template.
pub fn validate_env_params_environment_template(
    et: &EnvironmentTemplate,
    ctx: &ValidationContext,
    errors: &mut ValidationErrors,
) {
    let active = ctx.profile.has_extension(ModelExtension::EnvParams);
    let limits = EffectiveLimits::from_context(ctx);
    check_environment(
        &et.environment,
        &path_field(&[], "environment"),
        EnvPlacement::Declaring,
        active,
        &limits,
        errors,
    );
}

/// The `ENV_PARAMS` fields of one Environment: where each is permitted
/// (§4 items 3–7, and the paragraph after item 10), then, where they are,
/// the rules of `exclusiveGroup` (§4 item 7) and `envParameterDefinitions`
/// (§4 item 3, §4.5). The §3.3 structure of `hostRequirements` is checked
/// by pass 6.
fn check_environment(
    env: &Environment,
    env_path: &[PathElement],
    placement: EnvPlacement,
    active: bool,
    limits: &EffectiveLimits,
    errors: &mut ValidationErrors,
) {
    const OWN_STEP_ONLY: &str =
        "is not permitted on a stepEnvironments entry, which only its own Step's Sessions enter.";
    // Each field, whether the Environment has it, and the error for it on a
    // `stepEnvironments` entry (`None`: permitted there).
    let fields = [
        ("enableIf", env.enable_if.is_some(), None),
        ("activation", env.activation.is_some(), Some(OWN_STEP_ONLY)),
        (
            "hostRequirements",
            env.host_requirements.is_some(),
            Some(
                "is not permitted on a stepEnvironments entry, whose Step has hostRequirements \
                 of its own.",
            ),
        ),
        (
            "exclusiveGroup",
            env.exclusive_group.is_some(),
            Some(OWN_STEP_ONLY),
        ),
        (
            "envParameterDefinitions",
            env.env_parameter_definitions.is_some(),
            Some(
                "is not permitted on a stepEnvironments entry; only a jobEnvironments entry or an \
                 Environment Template's environment may declare parameters.",
            ),
        ),
    ];
    if !active || placement == EnvPlacement::Step {
        for (field, _, on_step) in fields.into_iter().filter(|(_, present, _)| *present) {
            let path = path_field(env_path, field);
            if !active {
                errors.add(
                    &path,
                    format!("{field} on an Environment requires the ENV_PARAMS extension."),
                );
            } else if let Some(msg) = on_step {
                errors.add(&path, msg);
            }
        }
        return;
    }
    // §4 item 7: an `<Identifier>` (§7.1), and not on an `ALWAYS`
    // Environment (constraint 1).
    if let Some(group) = &env.exclusive_group {
        let path = path_field(env_path, "exclusiveGroup");
        if !is_identifier(group) || group.chars().count() > limits.max_identifier_len {
            errors.add(
                &path,
                format!(
                    "'{group}' is not a valid exclusiveGroup: it must match \
                     [A-Za-z_][A-Za-z0-9_]* and be at most {} characters (Template Schemas \
                     §7.1).",
                    limits.max_identifier_len
                ),
            );
        }
        if !env.activation().allows_group() {
            errors.add(
                &path,
                format!(
                    "Environment '{}' has activation ALWAYS, which cannot be disabled, so it \
                     must not have an exclusiveGroup (Template Schemas §4 item 7 constraint \
                     1).",
                    env.name
                ),
            );
        }
    }
    let Some(defs) = &env.env_parameter_definitions else {
        return;
    };
    let defs_path = path_field(env_path, "envParameterDefinitions");
    if defs.is_empty() {
        errors.add(
            &defs_path,
            "if provided, must contain at least one element.",
        );
    }
    if defs.len() > MAX_ENV_PARAMS {
        errors.add(
            &defs_path,
            format!("must not contain more than {MAX_ENV_PARAMS} elements."),
        );
    }
    let mut names = HashSet::new();
    for (k, def) in defs.iter().enumerate() {
        let def_path = path_index(&defs_path, k);
        if !names.insert(def.name()) {
            errors.add(
                &def_path,
                format!("duplicate parameter name: '{}'", def.name()),
            );
        }
        check_definition(def, &def_path, limits, errors);
    }
}

/// §4.5 for one definition, without its `default`: the name's length and
/// the definition's own constraints, as for the Job Parameter of the same
/// type (§4.5 item 2). Decode keeps the `default` out of `definition`.
fn check_definition(
    def: &EnvironmentParameterDefinition,
    def_path: &[PathElement],
    limits: &EffectiveLimits,
    errors: &mut ValidationErrors,
) {
    if def.name().chars().count() > limits.max_identifier_len {
        errors.add(
            def_path,
            format!("name exceeds {} characters.", limits.max_identifier_len),
        );
    }
    // §4.5: any type a `<JobParameterDefinition>` has in a document
    // that lists `EXPR`, which `ENV_PARAMS` requires, so every type decodes
    // to one that is allowed. §4.5: `userInterface`, `objectType`, and
    // `dataFlow` are permitted, with the shape and constraints of the Job
    // Parameter of the same type (checked by `validate_definition`); they
    // are informational and change nothing about job creation or how the
    // Job runs.
    if let Err(msgs) = def.definition.validate_definition(limits) {
        for m in msgs {
            errors.add(def_path, m);
        }
    }
}

/// §4.1 `<EnvironmentName>` for the `environment` key of a dependency
/// entry: 1 to `max_env_name_len` characters, no Cc characters. The
/// messages match the ones for an `<Environment>`'s own `name`.
fn check_environment_name(
    name: &str,
    path: &[PathElement],
    limits: &EffectiveLimits,
    errors: &mut ValidationErrors,
) {
    if name.is_empty() {
        errors.add(path, "must not be empty.");
    }
    if name.chars().count() > limits.max_env_name_len {
        errors.add(
            path,
            format!("exceeds {} characters.", limits.max_env_name_len),
        );
    }
    if name.chars().any(char::is_control) {
        errors.add(path, "contains control characters.");
    }
}
