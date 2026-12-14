// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Template validation pipeline.
//!
//! Validates templates through multiple passes (passes 5–11 of the decode pipeline):
//! - Pass 5: Enforce limits (EffectiveLimits)
//! - Pass 6: Structural validation (EffectiveRules)
//! - Pass 7: FEATURE_BUNDLE_1 (validate or reject)
//! - Pass 8: Format strings (base or EXPR profile)
//! - Pass 9: TASK_CHUNKING (validate or reject)
//! - Pass 10: WRAP_ACTIONS (validate or reject, RFC 0008)
//! - Pass 11: ENV_PARAMS (validate or reject, RFC 0010)

pub(crate) mod env_params;
mod feature_bundle_1;
pub(crate) mod format_strings;
pub(crate) mod helpers;
mod limits;
mod structure;
mod task_chunking;
pub(crate) mod wrap_actions;

use crate::error::{ModelError, ValidationErrors};
use crate::template::*;
use crate::types::{JobParameterType, ModelExtension, TaskParameterType, ValidationContext};

/// Numeric limits computed from revision + extensions.
#[derive(Debug, Clone)]
pub struct EffectiveLimits {
    pub max_identifier_len: usize,
    pub max_job_name_len: usize,
    pub max_step_name_len: usize,
    pub max_env_name_len: usize,
    pub max_param_count: usize,
    /// Maximum parameter count in an *environment template*. This is held
    /// separately from `max_param_count` because environment templates
    /// are always capped at 50 in 2023-09, even when `FEATURE_BUNDLE_1`
    /// raises the job-template limit to 200.
    pub max_env_template_param_count: usize,
    pub max_filename_len: usize,
    /// Maximum elements in a task parameter's *list*-form range —
    /// `<IntRangeList>` (§3.4.1.1), `<FloatRangeList>` (§3.4.1.2) and
    /// `<StringRangeList>` (§3.4.1.3).
    ///
    /// Do not apply this to an `<IntRangeExpr>` expansion. §3.4.1.1.1
    /// constrains that form only by "no two ranges may overlap", and its stated
    /// purpose is expressing frame ranges succinctly — capping the expansion
    /// rejects the form's primary use case and pre-empts the host service's own
    /// task-count limits, which it may raise per account. A host that wants to
    /// bound fan-out has `CallerLimits::max_task_count`.
    pub max_task_param_range_len: usize,
    pub max_task_param_string_len: usize,
    pub max_job_param_string_len: usize,
    // There is deliberately no command-length limit here: §5.1
    // `<CommandString>` states that the specification imposes no maximum
    // string length. A host that wants to bound command length has
    // `CallerLimits::max_resolved_arg_len`.
    /// §4.4.2: maximum characters in an environment variable value (resolved).
    pub max_env_var_value_len: usize,
}

// Note: there is no `Default` impl for `EffectiveLimits`. All call sites
// must go through `from_context(&ValidationContext)` so that the limits
// applied match the template's declared revision and extensions. A
// stand-alone "default" value would duplicate the revision-specific
// baseline below and could drift silently on the next revision bump.

impl EffectiveLimits {
    pub fn from_context(ctx: &ValidationContext) -> Self {
        // Dispatch on the revision first so that a future revision can
        // change baseline limits — or the set of extensions that affect
        // them — without reshaping this function. Today there is only one
        // revision; the match records intent and localizes where the first
        // revision bump needs to plug in.
        match ctx.profile.revision() {
            crate::types::SpecificationRevision::V2023_09 => Self::from_context_v2023_09(ctx),
        }
    }

    fn from_context_v2023_09(ctx: &ValidationContext) -> Self {
        let fb1 = ctx.profile.has_extension(ModelExtension::FeatureBundle1);
        Self {
            max_identifier_len: if fb1 { 512 } else { 64 },
            max_job_name_len: if fb1 { 512 } else { 128 },
            max_step_name_len: if fb1 { 512 } else { 64 },
            max_env_name_len: if fb1 { 512 } else { 64 },
            max_param_count: if fb1 { 200 } else { 50 },
            // Environment-template param count is NOT raised by FB1 in 2023-09.
            max_env_template_param_count: 50,
            max_filename_len: if fb1 { 256 } else { 64 },
            max_task_param_range_len: 1024,
            max_task_param_string_len: 1024,
            max_job_param_string_len: 1024,
            // §4.4.2: environment variable value, 2048 characters.
            max_env_var_value_len: 2048,
        }
    }
}

/// Behavioral rules computed from revision + extensions.
#[derive(Debug, Clone)]
pub struct EffectiveRules {
    pub allowed_job_param_types: std::collections::HashSet<JobParameterType>,
    pub allowed_task_param_types: std::collections::HashSet<TaskParameterType>,
    pub allow_fmtstring_in_numeric_fields: bool,
    /// An environment script must define at least one action whether or not
    /// this flag is set, and either `onEnter` or `onExit` alone satisfies
    /// that. The flag decides two things: whether the RFC 0008 wrap hooks
    /// (`onWrapEnvEnter`, `onWrapTaskRun`, `onWrapEnvExit`) also count as an
    /// acceptable choice, and which wording the error uses when no action is
    /// defined. It does not make `onEnter` required.
    pub wrap_actions_enabled: bool,
    /// The document lists `ENV_PARAMS`: an empty `hostRequirements` is
    /// valid (§3.3 constraint 1 does not apply), a requirement whose
    /// values may resolve to nothing is not counted as a duplicate, and an
    /// attribute's `anyOf` or `allOf` may be one expression (§3.3.2).
    pub env_params_enabled: bool,
}

impl EffectiveRules {
    pub fn from_context(ctx: &ValidationContext) -> Self {
        // Dispatch on the revision first so that a future revision can
        // change the baseline rule set — or the set of extensions that
        // affect those rules — without reshaping this function. Mirrors
        // the pattern used by `EffectiveLimits::from_context`. Today
        // there is only one revision; the match records intent and
        // localizes where the first revision bump needs to plug in.
        match ctx.profile.revision() {
            crate::types::SpecificationRevision::V2023_09 => Self::from_context_v2023_09(ctx),
        }
    }

    fn from_context_v2023_09(ctx: &ValidationContext) -> Self {
        let expr = ctx.profile.has_extension(ModelExtension::Expr);
        let fb1 = ctx.profile.has_extension(ModelExtension::FeatureBundle1);
        let chunking = ctx.profile.has_extension(ModelExtension::TaskChunking);
        let wrap_actions = ctx.profile.has_extension(ModelExtension::WrapActions);
        let env_params = ctx.profile.has_extension(ModelExtension::EnvParams);

        let mut job_param_types: std::collections::HashSet<JobParameterType> = [
            JobParameterType::String,
            JobParameterType::Int,
            JobParameterType::Float,
            JobParameterType::Path,
        ]
        .into_iter()
        .collect();
        if expr {
            job_param_types.extend([
                JobParameterType::Bool,
                JobParameterType::RangeExpr,
                JobParameterType::ListString,
                JobParameterType::ListInt,
                JobParameterType::ListFloat,
                JobParameterType::ListPath,
                JobParameterType::ListBool,
                JobParameterType::ListListInt,
            ]);
        }

        let mut task_param_types: std::collections::HashSet<TaskParameterType> = [
            TaskParameterType::Int,
            TaskParameterType::Float,
            TaskParameterType::String,
            TaskParameterType::Path,
        ]
        .into_iter()
        .collect();
        if chunking {
            task_param_types.insert(TaskParameterType::ChunkInt);
        }

        Self {
            allowed_job_param_types: job_param_types,
            allowed_task_param_types: task_param_types,
            allow_fmtstring_in_numeric_fields: fb1,
            wrap_actions_enabled: wrap_actions,
            env_params_enabled: env_params,
        }
    }
}

/// Validate a job template through all passes.
pub(crate) fn validate_job_template(
    jt: &JobTemplate,
    ctx: &ValidationContext,
) -> Result<(), ModelError> {
    let limits = EffectiveLimits::from_context(ctx);
    let rules = EffectiveRules::from_context(ctx);
    let mut errors = ValidationErrors::default();

    // ENV_PARAMS requires EXPR (Template Schemas §1.1 item 3). Every
    // ENV_PARAMS rule assumes EXPR, so a document that breaks it is
    // rejected with this error alone (and WRAP_ACTIONS' own prerequisite
    // error, which is about the same list), before any pass runs.
    if !env_params::check_expr_prerequisite(ctx, "§1.1 item 3", &mut errors) {
        wrap_actions::check_expr_prerequisite(ctx, &mut errors);
        return errors.into_result("JobTemplate");
    }

    // Pass 5: Enforce limits
    limits::enforce_limits(jt, &limits, &mut errors);

    // Pass 6: Structural validation
    structure::validate_structure(jt, &limits, &rules, ctx, &mut errors);

    // Pass 7: FEATURE_BUNDLE_1 (validate or reject)
    feature_bundle_1::validate_feature_bundle_1(jt, ctx, &mut errors);

    // What each `enableIf` is known to be here (§7.6 rule 5), which every
    // check below that depends on one reads.
    let known = format_strings::known_enable_ifs(jt, ctx, None);
    // The `jobEnvironments` entries that entries name, for passes 8 and 11.
    let job_envs = env_params::index_job_environments(jt, ctx, &known);

    // Pass 8: Format strings (base or EXPR profile)
    format_strings::validate_format_strings(jt, ctx, &known, &job_envs, None, None, &mut errors);

    // Pass 9: TASK_CHUNKING (validate or reject)
    task_chunking::validate_task_chunking(jt, ctx, &mut errors);

    // Pass 10: WRAP_ACTIONS (validate or reject, RFC 0008)
    wrap_actions::validate_wrap_actions_job_template(jt, ctx, &known, &mut errors);

    // Pass 11: ENV_PARAMS (validate or reject, RFC 0010)
    env_params::validate_env_params_job_template(jt, ctx, &known, &job_envs, &mut errors);

    errors.into_result("JobTemplate")
}

/// Validate an environment template through all passes.
pub fn validate_environment_template(
    et: &EnvironmentTemplate,
    ctx: &ValidationContext,
) -> Result<(), ModelError> {
    let limits = EffectiveLimits::from_context(ctx);
    let rules = EffectiveRules::from_context(ctx);
    let mut errors = ValidationErrors::default();

    // An Environment Template has the Job Template's extension
    // prerequisites (Template Schemas §1.2 item 3), so ENV_PARAMS requires
    // EXPR here too; checked first, as for a Job Template.
    if !env_params::check_expr_prerequisite(ctx, "§1.2 item 3", &mut errors) {
        wrap_actions::check_expr_prerequisite(ctx, &mut errors);
        return errors.into_result("EnvironmentTemplate");
    }

    // Parameter definitions. An Environment Template has its own cap,
    // held in `limits.max_env_template_param_count` so the rule is
    // revision-aware (and does NOT scale with FEATURE_BUNDLE_1 in 2023-09).
    if let Some(params) = &et.parameter_definitions {
        let env_params = ctx.profile.has_extension(ModelExtension::EnvParams);
        helpers::validate_parameter_definitions(
            params,
            &crate::error::path_field(&[], "parameterDefinitions"),
            limits.max_env_template_param_count,
            JobParameterDefinition::name,
            // Each definition is a <JobParameterDefinition> (§1.2 item 4).
            // In a document that lists ENV_PARAMS it is checked by the Job
            // Template's rules (§2); otherwise only its count, its name's
            // uniqueness and length, and its default's type are checked.
            |p, p_path, errors| {
                if env_params {
                    structure::validate_job_parameter_definition(
                        p, p_path, &limits, &rules, ctx, errors,
                    );
                } else {
                    helpers::validate_parameter_name_length(p.name(), p_path, &limits, errors);
                }
            },
            &mut errors,
        );
    }

    // Pass 5: Enforce limits on the environment. It runs after the
    // parameter-definition checks, so their errors are listed first.
    limits::enforce_environment_template_limits(et, &limits, &mut errors);

    // Validate the environment
    structure::validate_single_environment(
        &et.environment,
        &limits,
        &rules,
        ctx,
        helpers::EnvPlacement::Declaring,
        &crate::error::path_field(&[], "environment"),
        &mut errors,
    );

    // Pass 7: FEATURE_BUNDLE_1 (validate or reject)
    feature_bundle_1::validate_feature_bundle_1_environment_template(et, ctx, &mut errors);

    // Pass 8: Format strings (base or EXPR profile)
    format_strings::validate_format_strings_environment_template(et, ctx, None, &mut errors);

    // WRAP_ACTIONS gating (RFC 0008)
    wrap_actions::validate_wrap_actions_environment_template(et, ctx, &mut errors);

    // ENV_PARAMS gating and Environment parameter definitions (RFC 0010)
    env_params::validate_env_params_environment_template(et, ctx, &mut errors);

    errors.into_result("EnvironmentTemplate")
}
