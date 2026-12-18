// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Pass 8: Format string validation.
//!
//! Validates all format string references resolve to defined variables by
//! building scope-appropriate symbol tables and evaluating expressions against
//! them. This works for both base spec (simple `{{Param.X}}` references) and
//! EXPR (full expressions) — the evaluator handles both.

use std::collections::HashSet;

use openjd_expr::symbol_table::SymbolTable;
use openjd_expr::FormatString;

use crate::error::{path_field, path_index, PathElement, ValidationErrors};
use crate::template::*;
use crate::types::{ModelExtension, ValidationContext};

use super::env_params::IndexedJobEnvironments;
use super::helpers;
use super::structure;
use super::EffectiveLimits;
use actions::{validate_env_body, validate_env_comprehensions, validate_step_script};
pub(crate) use carried_forward::{
    check_carried_forward_environment, check_carried_forward_let_bindings,
    check_carried_forward_step_script,
};
use constraints::ResolvedConstraint;
pub(crate) use env_params::{
    known_enable_ifs, known_environment_template_enable_if, step_template_scope, KnownEnableIfs,
};
use env_params::{
    validate_enable_if, validate_env_enable_if, validate_env_entry_values,
    validate_env_param_defaults,
};
pub(crate) use eval::FS_ERROR_PREFIX;
use eval::{validate_fs_with, validate_int_range_fs};
pub(crate) use host_requirements::check_partially_resolved_host_requirements;
use host_requirements::{validate_host_requirements_fs, HostRequirementsRules};
pub(crate) use lets::let_name_strs;
use lets::let_names;
pub(crate) use scope::{add_params, env_param_names_and_types, unresolve_template_paths};
use scope::{FsCtx, RetainedBindings, RETAINED_SCOPE_BUDGET};

mod actions;
mod carried_forward;
mod constraints;
mod env_params;
mod eval;
mod host_requirements;
mod lets;
mod scope;

/// Reported at a STRING, PATH or FLOAT task parameter `range` written as
/// one format string in a template without `EXPR` (Template Schemas
/// §3.4.1; the form is Expression Language §1.3.12's).
const RANGE_EXPRESSION_REQUIRES_EXPR: &str =
    "A range expression (format string) requires the EXPR extension.";

/// Pass 8 for a Job Template: its `name`; each Step's `let` bindings and
/// `hostRequirements`; each `jobEnvironments` entry ([`validate_environment`]); each
/// Step's other fields ([`validate_step`]); and, with `EXPR`, the
/// comprehension-variable rules of every Environment's script.
/// `Job.EnvNames` is `env_names` when it is given, the combined Job's for
/// `check_environment_templates`, else `unresolved`; likewise `Step.Name`
/// is `step_name`, for a Job Template of one Step.
pub fn validate_format_strings(
    jt: &JobTemplate,
    ctx: &ValidationContext,
    known: &KnownEnableIfs,
    job_envs: &IndexedJobEnvironments<'_>,
    env_names: Option<&openjd_expr::ExprValue>,
    step_name: Option<&str>,
    errors: &mut ValidationErrors,
) {
    validate_format_strings_in_fields(
        Fields::All,
        jt,
        ctx,
        known,
        job_envs,
        env_names,
        step_name,
        errors,
    );
}

/// The fields of a Job Template whose format strings
/// [`validate_format_strings_in_fields`] checks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fields {
    /// Every field, in [`validate_format_strings`]' order.
    All,
    /// The `jobEnvironments` entries.
    JobEnvironments,
    /// The Steps.
    Steps,
}

/// [`validate_format_strings`] for the `fields` of `jt` only, with the
/// errors of each in the order and with the paths
/// [`validate_format_strings`] reports them. With
/// [`Fields::JobEnvironments`] or [`Fields::Steps`], for
/// `check_environment_templates`, the fields it leaves to job creation go
/// unchecked too ([`FsCtx::job_creation_fields_skipped`]), and so do the
/// comprehension-variable rules, whose errors have no path; so does what
/// only those fields' checks read, such as which `default`s each Step
/// takes, and a Step's `let` bindings are evaluated once, with the Step.
#[allow(clippy::too_many_arguments)]
pub(crate) fn validate_format_strings_in_fields(
    fields: Fields,
    jt: &JobTemplate,
    ctx: &ValidationContext,
    known: &KnownEnableIfs,
    job_envs: &IndexedJobEnvironments<'_>,
    env_names: Option<&openjd_expr::ExprValue>,
    step_name: Option<&str>,
    errors: &mut ValidationErrors,
) {
    let job_environments = fields != Fields::Steps;
    let steps = fields != Fields::JobEnvironments;
    let f = FsCtx {
        // `create_job` takes this from the template too, since its context
        // may enable more extensions than the template declares.
        template_expr: jt.profile().has_extension(ModelExtension::Expr),
        env_names: env_names.cloned(),
        step_name: step_name.map(str::to_string),
        job_creation_fields_skipped: fields != Fields::All,
        ..FsCtx::new(ctx, jt.parameter_definitions.as_deref())
    };
    if fields == Fields::All {
        validate_fs_with(
            &jt.name,
            &f.template_scope(),
            &f.template,
            &path_field(&[], "name"),
            Some(&ResolvedConstraint::Text {
                max_len: f.limits.max_job_name_len,
                forbid_control_chars: true,
                forbid_empty: true,
            }),
            errors,
        );
    }
    // The `let` bindings and `hostRequirements` of each Step that has
    // `hostRequirements`; the `let` errors of such a Step are reported
    // here and only here. A clean scope's bindings are kept for the Step's
    // ranges and body while all kept bindings stay within
    // `RETAINED_SCOPE_BUDGET`; past it, or when they are not clean, those
    // sites evaluate the bindings again without reporting. Where the
    // `hostRequirements` go unchecked, so does this loop, and `validate_step`
    // reports the `let` errors.
    let mut retained = std::collections::VecDeque::new();
    let mut retained_bytes = RetainedBindings::DEQUE_MIN_BYTES;
    let steps_host_requirements = steps && !f.job_creation_fields_skipped;
    for (i, step) in jt
        .steps
        .iter()
        .enumerate()
        .filter(|_| steps_host_requirements)
    {
        let Some(hr) = &step.host_requirements else {
            continue;
        };
        let step_path = path_index(&path_field(&[], "steps"), i);
        let before = errors.len();
        let scope = f.step_let_scope(step, &step_path, errors);
        let clean = errors.len() == before;
        let hr_path = path_field(&step_path, "hostRequirements");
        validate_host_requirements_fs(
            &f,
            hr,
            &scope.symtab,
            &hr_path,
            HostRequirementsRules {
                env_params: f.env_params,
                known_value_checks: true,
            },
            errors,
        );
        if let Some(kept) = clean
            .then(|| RetainedBindings::from_scope(i, scope))
            .flatten()
        {
            let bytes = kept.bytes();
            if retained_bytes + bytes <= RETAINED_SCOPE_BUDGET {
                retained_bytes += bytes;
                retained.push_back(kept);
            }
        }
    }
    let job_scope = f.job_scope();
    let default_scope = f.env_default_scope();
    let envs_path = path_field(&[], "jobEnvironments");
    let defaults_taken = if f.env_params && job_environments && !f.job_creation_fields_skipped {
        super::env_params::defaults_taken(jt, job_envs, known)
    } else {
        Vec::new()
    };
    let checked_job_environments = jt
        .job_environments
        .iter()
        .flatten()
        .filter(|_| job_environments);
    for (i, env) in checked_job_environments.enumerate() {
        let env_path = path_index(&envs_path, i);
        let taken = |name: &str| defaults_taken.get(i).is_some_and(|t| t.contains(name));
        validate_environment(
            &f,
            env,
            &taken,
            &job_scope,
            &default_scope,
            &env_path,
            errors,
        );
    }
    for (i, step) in jt.steps.iter().enumerate().filter(|_| steps) {
        let step_path = path_index(&path_field(&[], "steps"), i);
        let kept = match retained.front() {
            Some(kept) if kept.step == i => retained.pop_front(),
            _ => None,
        };
        validate_step(&f, step, i, kept, known, job_envs, &step_path, errors);
    }
    // The comprehension-variable errors have no path, and
    // `check_environment_templates` keeps none of a Job Template's, so of
    // a Job Template only template validation checks them (an attached
    // Environment Template's pass still does).
    if f.expr && fields == Fields::All {
        let envs = jt
            .steps
            .iter()
            .flat_map(|s| s.step_environments.iter().flatten());
        for env in jt.job_environments.iter().flatten().chain(envs) {
            validate_env_comprehensions(env, errors);
        }
    }
}

/// Pass-8 checks of a `jobEnvironments` entry or an Environment Template's
/// `environment` at `env_path`. With `ENV_PARAMS`: its `enableIf` and
/// `hostRequirements` in their scope (§7.3.2), and its parameter `default`s
/// in `default_scope`, in full where `taken` says a Step is known to take
/// them. Then its script's `let` bindings and body
/// ([`validate_env_body`]) in its session scope, its `timeout`s in
/// `job_scope`.
fn validate_environment(
    f: &FsCtx<'_>,
    env: &Environment,
    taken: &dyn Fn(&str) -> bool,
    job_scope: &SymbolTable,
    default_scope: &SymbolTable,
    env_path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    if f.env_params && !f.job_creation_fields_skipped {
        let hr_scope = f.env_host_requirements_scope(env);
        validate_env_enable_if(f, env, &hr_scope, env_path, errors);
        if let Some(hr) = &env.host_requirements {
            let hr_path = path_field(env_path, "hostRequirements");
            validate_host_requirements_fs(
                f,
                hr,
                &hr_scope,
                &hr_path,
                HostRequirementsRules {
                    env_params: true,
                    known_value_checks: true,
                },
                errors,
            );
        }
        validate_env_param_defaults(env, taken, default_scope, &f.template, env_path, errors);
    }
    let mut symtab = f.session_scope(env, None);
    f.validate_lets(
        env.script.as_ref().and_then(|s| s.let_bindings.as_deref()),
        &path_field(&path_field(env_path, "script"), "let"),
        &HashSet::new(),
        &mut symtab,
        &f.host,
        errors,
    );
    validate_env_body(f, env, &symtab, job_scope, env_path, errors);
}

/// Pass-8 checks of a Step after its `hostRequirements`: its
/// `parameterSpace`, its `let` bindings, with `ENV_PARAMS` its
/// `environment:` entries' values and `enableIf`s, its script or
/// SimpleAction (§8) in its task scope, and its Step Environments. `kept`
/// holds the Step's clean `let` values from its `hostRequirements`, if
/// they were kept.
#[allow(clippy::too_many_arguments)]
fn validate_step(
    f: &FsCtx<'_>,
    step: &StepTemplate,
    step_index: usize,
    kept: Option<RetainedBindings>,
    known: &KnownEnableIfs,
    job_envs: &IndexedJobEnvironments<'_>,
    step_path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    // The ranges and the body share one evaluation of the Step's `let`
    // bindings. Their errors are reported once: with the Step's
    // `hostRequirements` when it has them, otherwise here, after the
    // ranges, as the body's. Where the `hostRequirements` and ranges go
    // unchecked (`job_creation_fields_skipped`), the bindings are evaluated
    // only here, reporting their errors.
    let reported = step.host_requirements.is_some() && !f.job_creation_fields_skipped;
    let ranges_checked = step.parameter_space.is_some() && !f.job_creation_fields_skipped;
    let mut scratch = ValidationErrors::default();
    let scope = match kept {
        Some(kept) => kept.into_scope(f.step_base_scope()),
        None if reported || ranges_checked => f.step_let_scope(step, step_path, &mut scratch),
        None => f.step_let_scope(step, step_path, errors),
    }
    .symtab;
    let clean = scratch.is_empty();
    drop(scratch);
    if let Some(ps) = step.parameter_space.as_ref().filter(|_| ranges_checked) {
        let ps_path = path_field(step_path, "parameterSpace");
        validate_parameter_space(f, ps, &scope, &ps_path, errors);
    }
    let step_scope = if reported || clean || !ranges_checked {
        scope
    } else {
        // Reported here, after the ranges, which read the scratch
        // evaluation (a failed binding is `unresolved(ANY)` there). Its
        // errors are not held through the ranges.
        drop(scope);
        f.step_let_scope(step, step_path, errors).symtab
    };
    let step_scope = &step_scope;
    if step.let_bindings.is_some() && !f.expr {
        errors.add(
            &path_field(step_path, "let"),
            "'let' requires the EXPR extension.",
        );
    }
    if f.env_params && !f.job_creation_fields_skipped {
        validate_env_entry_values(
            f, job_envs, step, step_index, known, step_scope, step_path, errors,
        );
        // `enableIf` has the same scope (§7.3.2).
        validate_enable_if(f, step, step_scope, step_path, errors);
    }
    let step_lets = step.let_bindings.as_deref();
    let mut task_scope = f.task_scope(step, step_scope);
    if let Some(script) = &step.script {
        let script_path = path_field(step_path, "script");
        validate_step_script(
            f,
            script,
            &script_path,
            step_lets,
            &mut task_scope,
            step_scope,
            errors,
        );
    } else if f.ctx.profile.has_extension(ModelExtension::FeatureBundle1) {
        // SimpleAction fields (§8, FEATURE_BUNDLE_1): validate the desugared
        // script with exactly the same code, into a scratch collection
        // rooted at the synthesized `script` node, then re-root every error
        // onto the field the author wrote (`steps[i] -> bash -> script`,
        // `-> args[k]`, `-> timeout`, ...). Each field gets its own copy of
        // the task scope so its `let` bindings do not leak into a sibling.
        // Skipped when the extension is off (pass 7 rejects the field) and
        // when the step also has `script` (pass 7 rejects the combination,
        // and the task scope's `Task.File.*` come from the authored
        // script).
        for (kind, sa) in step.simple_actions() {
            let sa_path = path_field(step_path, kind.field_name());
            let mut symtab = task_scope.clone();
            let mut scratch = ValidationErrors::default();
            let script = kind.desugar(&step.name, sa);
            validate_step_script(
                f,
                &script,
                &[],
                step_lets,
                &mut symtab,
                step_scope,
                &mut scratch,
            );
            errors.extend_remapped(scratch, |rel| {
                let mut p = sa_path.clone();
                p.extend(kind.remap_desugared_path(rel));
                p
            });
        }
    }
    let envs_path = path_field(step_path, "stepEnvironments");
    for (j, env) in step.step_environments.iter().flatten().enumerate() {
        let env_path = path_index(&envs_path, j);
        // §7.3.2: a Step Environment's `enableIf` has the Step's template
        // scope, the scope of an `environment:` entry's `enableIf`.
        if f.env_params && !f.job_creation_fields_skipped {
            validate_env_enable_if(f, env, step_scope, &env_path, errors);
        }
        let mut symtab = f.session_scope(env, Some((step, step_scope)));
        if let Some(bindings) = env.script.as_ref().and_then(|s| s.let_bindings.as_deref()) {
            f.validate_lets(
                Some(bindings),
                &path_field(&path_field(&env_path, "script"), "let"),
                &let_names(step_lets),
                &mut symtab,
                &f.host,
                errors,
            );
        }
        validate_env_body(f, env, &symtab, step_scope, &env_path, errors);
    }
}

/// Pass-8 checks of a Step's `parameterSpace` at `ps_path`: the format
/// strings of each task parameter's `range` (Template Schemas §3.4) and, for
/// CHUNK[INT], `chunks`, in `step_scope`, the Step's template scope.
fn validate_parameter_space(
    f: &FsCtx<'_>,
    ps: &StepParameterSpaceDefinition,
    step_scope: &SymbolTable,
    ps_path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let tpd_path = path_field(ps_path, "taskParameterDefinitions");
    // INT, CHUNK[INT] and FLOAT elements are typed with the target job
    // creation resolves them with, which depends on whether the template
    // itself enables EXPR (see `TaskParameterType::range_list_item_target`).
    for (j, tp) in ps.task_parameter_definitions.iter().enumerate() {
        let range_path = path_field(&path_index(&tpd_path, j), "range");
        let numeric_item = tp
            .task_param_type()
            .range_list_item_target(f.template_expr)
            .map(|target| ResolvedConstraint::NumericListItem { target });
        // §3.4.2: a STRING or PATH range element is at most 1024 characters
        // once resolved. As a list item it may also resolve to `null`
        // (skipped) or a list (flattened), Expression Language §1.3.2. The
        // §3.4.2 minimum of 1 is enforced for PATH only, matching the
        // reference implementation (see the TextListItem doc).
        let string_item = |forbid_empty| ResolvedConstraint::TextListItem {
            max_len: f.limits.max_task_param_string_len,
            forbid_empty,
        };
        let check_items = |items: &[FormatString],
                           constraint: &ResolvedConstraint<'_>,
                           errors: &mut ValidationErrors| {
            for (k, item) in items.iter().enumerate() {
                let path = path_index(&range_path, k);
                validate_fs_with(
                    item,
                    step_scope,
                    &f.template,
                    &path,
                    Some(constraint),
                    errors,
                );
            }
        };
        // §3.4.1: without EXPR, a STRING, PATH or FLOAT range is a list.
        // One format string is EXPR's `<ListExpressionString>`
        // (Expression Language §1.3.12).
        let whole_field = match tp {
            TaskParameterDefinition::FLOAT(t) => {
                matches!(t.range, crate::template::FloatRange::Expression(_))
            }
            TaskParameterDefinition::STRING(t) => {
                matches!(t.range, crate::template::StringRange::Expression(_))
            }
            TaskParameterDefinition::PATH(t) => {
                matches!(t.range, crate::template::StringRange::Expression(_))
            }
            TaskParameterDefinition::INT(_) | TaskParameterDefinition::CHUNK_INT(_) => false,
        };
        if whole_field && !f.expr {
            errors.add(&range_path, RANGE_EXPRESSION_REQUIRES_EXPR);
        }
        match tp {
            TaskParameterDefinition::INT(t) => {
                validate_int_range_fs(
                    &t.range,
                    numeric_item.as_ref(),
                    step_scope,
                    &f.template,
                    &range_path,
                    errors,
                );
            }
            TaskParameterDefinition::FLOAT(t) => {
                // §3.4.1.2: a format string element is checked with the
                // target `resolve_float_range` resolves it with. Literal
                // elements are skipped by `validate_fs_with`.
                if let crate::template::FloatRange::List(items) = &t.range {
                    for (k, item) in items.iter().enumerate() {
                        if let crate::template::FloatRangeItem::FormatString(fs) = item {
                            let path = path_index(&range_path, k);
                            validate_fs_with(
                                fs,
                                step_scope,
                                &f.template,
                                &path,
                                numeric_item.as_ref(),
                                errors,
                            );
                        }
                    }
                }
            }
            TaskParameterDefinition::STRING(t) => {
                if let crate::template::StringRange::List(items) = &t.range {
                    check_items(items, &string_item(false), errors);
                }
            }
            TaskParameterDefinition::PATH(t) => {
                if let crate::template::StringRange::List(items) = &t.range {
                    check_items(items, &string_item(true), errors);
                }
            }
            TaskParameterDefinition::CHUNK_INT(t) => {
                validate_int_range_fs(
                    &t.range,
                    numeric_item.as_ref(),
                    step_scope,
                    &f.template,
                    &range_path,
                    errors,
                );
                // TASK_CHUNKING chunks fields are `<intstring>` format
                // strings resolved at job creation; their literal forms are
                // checked in the task-chunking pass, the format-string forms
                // here.
                let chunks_path = path_field(&path_index(&tpd_path, j), "chunks");
                if let crate::template::IntOrFormatString::FormatString(fs) =
                    &t.chunks.default_task_count
                {
                    validate_fs_with(
                        fs,
                        step_scope,
                        &f.template,
                        &path_field(&chunks_path, "defaultTaskCount"),
                        Some(&ResolvedConstraint::Int {
                            min: 1,
                            min_msg: "defaultTaskCount must be >= 1.",
                            max: None,
                            parse_msg: "defaultTaskCount must be an integer.",
                            nullable: false,
                        }),
                        errors,
                    );
                }
                if let Some(crate::template::IntOrFormatString::FormatString(fs)) =
                    &t.chunks.target_runtime_seconds
                {
                    validate_fs_with(
                        fs,
                        step_scope,
                        &f.template,
                        &path_field(&chunks_path, "targetRuntimeSeconds"),
                        Some(&ResolvedConstraint::Int {
                            min: 0,
                            min_msg: "targetRuntimeSeconds must be >= 0.",
                            max: None,
                            parse_msg: "targetRuntimeSeconds must be an integer.",
                            nullable: true,
                        }),
                        errors,
                    );
                }
            }
        }
    }
}

/// Format string validation for a standalone environment template.
///
/// Scope selection is the one for a `jobEnvironments` entry
/// ([`validate_environment`]), with the template's own
/// `parameterDefinitions` as the Job Parameters: the body is validated in
/// session scope, and action `timeout` and `notifyPeriodInSeconds` (plain
/// `@fmtstring`, resolved at job creation) in template scope with `Job.*`.
/// `Step.Name` is in neither: an environment template is not attached to a
/// step. `Job.EnvNames` is `env_names` when it is given, as for
/// [`validate_format_strings`].
pub fn validate_format_strings_environment_template(
    et: &EnvironmentTemplate,
    ctx: &ValidationContext,
    env_names: Option<&openjd_expr::ExprValue>,
    errors: &mut ValidationErrors,
) {
    validate_format_strings_environment_template_in_fields(Fields::All, et, ctx, env_names, errors);
}

/// [`validate_format_strings_environment_template`], without the fields
/// `check_environment_templates` leaves to job creation unless `fields` is
/// [`Fields::All`] ([`FsCtx::job_creation_fields_skipped`]). An
/// Environment Template has no Steps, so [`Fields::JobEnvironments`] and
/// [`Fields::Steps`] are the same here.
pub(crate) fn validate_format_strings_environment_template_in_fields(
    fields: Fields,
    et: &EnvironmentTemplate,
    ctx: &ValidationContext,
    env_names: Option<&openjd_expr::ExprValue>,
    errors: &mut ValidationErrors,
) {
    let f = FsCtx {
        env_names: env_names.cloned(),
        job_creation_fields_skipped: fields != Fields::All,
        ..FsCtx::new(ctx, et.parameter_definitions.as_deref())
    };
    let env_path = path_field(&[], "environment");
    // No Step is known to take a `default` of an Environment Template
    // validated alone.
    validate_environment(
        &f,
        &et.environment,
        &|_| false,
        &f.job_scope(),
        &f.env_default_scope(),
        &env_path,
        errors,
    );
    if f.expr {
        validate_env_comprehensions(&et.environment, errors);
    }
}
