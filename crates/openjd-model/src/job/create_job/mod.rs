// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Job creation: parameter preprocessing and template instantiation.
//!
//! Mirrors Python `_create_job.py` and `_merge_job_parameter.py`.

mod env_params;
mod host_requirements;
mod instantiate;
#[cfg(test)]
mod layer_agreement_tests;
pub mod parameters;
mod ranges;
mod staged;
mod statuses;

use indexmap::IndexMap;

use openjd_expr::path_mapping::PathFormat;

use openjd_expr::{ExprValue, SymbolTable};

use crate::error::{path_field, path_index, ModelError, PathElement};
use crate::job;
use crate::template::validate_v2023_09::EffectiveLimits;
use crate::template::{Environment, JobTemplate};
use crate::types::{JobParameterValues, ModelExtension, ValidationContext};

use staged::{Stage, StagedErrors};

// Re-exports — preserve the existing public API
pub use instantiate::{
    convert_environment, convert_environment_with_symtab, evaluate_let_bindings,
};
pub use parameters::{
    build_symbol_table, merge_job_parameter_definitions, preprocess_job_parameters,
    MergedParameterDefinition, PathParameterOptions,
};

/// Caller evaluation budgets applied to every expression evaluation job
/// creation performs (format-string resolution, `let` bindings, task
/// ranges) — `CallerLimits::max_eval_memory_bytes` /
/// `max_eval_operations`, the Expression Language spec's
/// "Memory-bounded evaluation" lever. `None` uses the spec-recommended
/// defaults. Template validation and the session runtime apply the
/// same budgets, so job creation is never the stage where a lowered
/// budget silently stops applying.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EvalBudgets {
    pub(crate) memory: Option<usize>,
    pub(crate) operations: Option<usize>,
}

impl EvalBudgets {
    pub(crate) fn from_ctx(ctx: &ValidationContext) -> Self {
        Self {
            memory: ctx.caller_limits.max_eval_memory_bytes,
            operations: ctx.caller_limits.max_eval_operations,
        }
    }

    /// The standard job-creation resolution options: POSIX path format
    /// (job creation resolves no host paths) plus the caller budgets.
    /// Call sites chain their field-specific target type onto it.
    pub(crate) fn fs_options(&self) -> openjd_expr::FormatStringOptions<'static> {
        let mut opts = openjd_expr::FormatStringOptions::new().with_path_format(PathFormat::Posix);
        if let Some(m) = self.memory {
            opts = opts.with_memory_limit(m);
        }
        if let Some(o) = self.operations {
            opts = opts.with_operation_limit(o);
        }
        opts
    }
}

/// Create an instantiated Job from a validated JobTemplate and preprocessed
/// parameter values.
///
/// Environment template parameters should already be merged into
/// `job_parameter_values` via [`preprocess_job_parameters`] before calling
/// this function.
///
/// `ctx` carries the specification revision, enabled extensions, and caller
/// limits that apply to this job instance. Its revision must match the
/// template's, and it must enable every extension the template declares
/// (enabling more is allowed); `create_job` returns a `Compatibility` error
/// otherwise. The convenient "do what the template says" context is
/// [`JobTemplate::default_validation_context`], with
/// [`with_caller_limits`](crate::types::ValidationContext::with_caller_limits)
/// layered on for caller policy (e.g. "enforce stricter caller limits
/// on this queue").
///
/// Job creation takes the steps of Template Schemas §7.4.1 over the Job
/// Template, and records on each Step what it decided about the Step's
/// Environments (with `ENV_PARAMS`, [`job::Step::environment_statuses`],
/// which [`job::Job::entered_job_environments`] reads), the Step's
/// effective Environment parameter values
/// ([`job::Step::environment_parameters`]), and, with `ENV_PARAMS`, the
/// host requirements that resolved to nothing and were discarded
/// ([`job::Step::discarded_host_requirements`]); a Step's
/// `host_requirements` are its combined host requirements (§3.3.3) when a
/// Job Environment it enters has requirements. Every check failure
/// is reported in one `ModelError::ModelValidation` for `JobTemplate`, in
/// the order of §7.4.1's steps; a failure that makes a Step
/// uninstantiable (resolving its host requirements or parameter space)
/// aborts job creation and is reported alone, and the caller limits are
/// checked only when there is no other error. In particular, with
/// `ENV_PARAMS` an enabled `environment:` entry that names no
/// `jobEnvironments` entry is an error unless it has `required: false`,
/// when it has no effect and the Step's statuses record it.
/// The steps, the error order and the aborts are in
/// `specs/model/job-creation.md`, "create_job" and "Error order".
pub fn create_job(
    job_template: &JobTemplate,
    job_parameter_values: &JobParameterValues,
    ctx: &ValidationContext,
) -> Result<job::Job, ModelError> {
    let mut staged = StagedErrors::default();
    let sub = Submission::new(job_template, job_parameter_values, ctx, &mut staged)?;
    // §4.5 item 2: the Job Environments' literal `default`s are checked
    // before any Step, since one that fails is an error even when no Step
    // takes it.
    let envs = env_params::job_environments(&sub, staged.at(Stage::Validation, 0, 0));
    let mut steps = Vec::with_capacity(job_template.steps.len());
    let mut states = Vec::with_capacity(job_template.steps.len());
    for (index, st) in job_template.steps.iter().enumerate() {
        let Some((mut step, mut state)) =
            instantiate::instantiate_step(st, index, &sub, &mut staged)?
        else {
            continue;
        };
        take_job_creation_steps(&sub, &envs, &mut state, &mut staged);
        instantiate::finish_step(&mut step, &mut state);
        steps.push(step);
        states.push(state);
    }
    // A Step whose `let` binding failed cannot be instantiated, so the
    // other Steps get only §7.4.1 step 2, and the errors so far are
    // reported.
    if steps.len() < job_template.steps.len() {
        staged.discard_after(Stage::Step2);
        staged.finish("JobTemplate")?;
        return Err(ModelError::DecodeValidation(
            "internal error: a step was skipped without a recorded error".to_string(),
        ));
    }
    env_params::report_enable_if_errors(&sub, &envs, &mut staged);
    let job = sub.job(steps);
    statuses::created_job(&sub, &envs, job, states, staged)
}

/// §7.4.1 steps 2–7 for one Step (step 8 is taken once every Step is
/// decided). A Step with an error from steps 2–4 has no fixed set of
/// Environments (it is stopped), so steps 5–8 are not taken for it; its Step Environments' `enableIf`s are evaluated once for
/// the Job instead
/// ([`env_params::evaluate_step_environment_enable_ifs_for_job`]).
fn take_job_creation_steps<'a>(
    sub: &Submission<'_>,
    envs: &env_params::Environments<'a>,
    state: &mut env_params::StepState<'a>,
    staged: &mut StagedErrors,
) {
    env_params::step2_entry_enable_ifs(sub, state, staged);
    env_params::step3_resolve_entries(envs, state, staged);
    env_params::step4_environment_set(envs, state, staged);
    state.stopped = staged.stopped(state.index);
    if state.stopped {
        env_params::evaluate_step_environment_enable_ifs_for_job(sub, envs, state, staged);
    } else {
        env_params::step5_effective_values(sub, envs, state, staged);
        env_params::step6_enable_ifs_and_groups(sub, envs, state, staged);
        env_params::step7_value_checks(envs, state, staged);
    }
}

/// One Job Environment of the Job, in written order. Its index in
/// [`Submission::candidates`] is its position in the Job's Environment
/// order, under which its errors are filed ([`staged`]).
pub(super) struct Candidate<'a> {
    /// The Environment as written.
    pub(super) environment: &'a Environment,
    /// Its path, `jobEnvironments[k]`.
    pub(super) path: Vec<PathElement>,
}

/// One job creation's inputs and what is derived from them once, before
/// §7.4.1's steps: the symbol tables and the Job Environments
/// ([`Candidate`]).
pub(super) struct Submission<'a> {
    pub(super) job_template: &'a JobTemplate,
    job_parameter_values: &'a JobParameterValues,
    /// The Job Template's parameter names, in definition order.
    parameter_order: Vec<String>,
    pub(super) ctx: &'a ValidationContext,
    /// The resolved `Job.Name`.
    pub(super) job_name: String,
    /// The Job Template's TEMPLATE scope (§7.3.1): the Job Parameters,
    /// with `EXPR` `Job.Name`, and with `ENV_PARAMS` `Job.EnvNames`.
    pub(super) symtab: SymbolTable,
    /// [`symtab`](Self::symtab) without `Job.EnvNames`: the base of a Job
    /// Environment's carried-forward checks when its fields do not read it,
    /// so the cost of those checks does not grow with the number of Job
    /// Environments times the length of the list; likewise the base of an
    /// Environment's own `enableIf` that does not read it.
    pub(super) env_check_symtab: SymbolTable,
    /// The table `default`s resolve in: the Job Parameters and `Job.Name`,
    /// without `Job.EnvNames` (§4.5 item 1, §7.3.2).
    pub(super) default_symtab: SymbolTable,
    /// The Job Environments, in written order.
    pub(super) candidates: Vec<Candidate<'a>>,
    /// Whether `ctx` enables `EXPR`.
    pub(super) has_expr: bool,
    /// Whether the template itself lists `EXPR`, which decides how a
    /// numeric range list element resolves
    /// (`TaskParameterType::range_list_item_target`). Taken from the
    /// template, as template validation takes it, not from `ctx`, which may
    /// enable extensions the template does not declare: a template's
    /// element must resolve the way it was validated.
    pub(super) template_expr: bool,
    pub(super) limits: EffectiveLimits,
    pub(super) budgets: EvalBudgets,
}

impl<'a> Submission<'a> {
    /// Check `ctx` and the Job Parameter values, resolve `Job.Name`, build
    /// the symbol tables and the candidates, and file the Job Environments'
    /// carried-forward checks in `staged` ([`Stage::Validation`]).
    fn new(
        job_template: &'a JobTemplate,
        job_parameter_values: &'a JobParameterValues,
        ctx: &'a ValidationContext,
        staged: &mut StagedErrors,
    ) -> Result<Self, ModelError> {
        check_context_compatible(job_template, ctx)?;
        // Validate parameter values against template constraints.
        let merged = parameters::merge_job_parameter_definitions(job_template, &[])?;
        for param in &merged {
            if let Some(jpv) = job_parameter_values.get(&param.name) {
                param.check_constraints(&jpv.value)?;
            }
        }
        let parameter_order = merged.into_iter().map(|p| p.name).collect();
        let limits = EffectiveLimits::from_context(ctx);
        let budgets = EvalBudgets::from_ctx(ctx);
        let has_expr = ctx.profile.has_extension(ModelExtension::Expr);

        let mut symtab = build_symbol_table(job_parameter_values)?;
        let job_name = resolve_job_name(job_template, &symtab, &limits, budgets)?;
        let mut default_symtab = symtab.clone();
        default_symtab.set("Job.Name", ExprValue::String(job_name.clone()))?;

        let candidates: Vec<Candidate<'a>> = job_template
            .job_environments
            .iter()
            .flatten()
            .enumerate()
            .map(|(k, env)| Candidate {
                environment: env,
                path: path_index(&path_field(&[], "jobEnvironments"), k),
            })
            .collect();
        if has_expr {
            symtab.set("Job.Name", ExprValue::String(job_name.clone()))?;
        }
        let env_check_symtab = symtab.clone();
        // §7.3.1, §7.4.1: concrete before any TEMPLATE-scope expression,
        // including a Step's `let` bindings. Template validation rejects a
        // reference without ENV_PARAMS, which lists EXPR, so it is bound only
        // then.
        if job_template
            .profile()
            .has_extension(ModelExtension::EnvParams)
        {
            let names: Vec<String> = candidates
                .iter()
                .map(|c| c.environment.name.clone())
                .collect();
            symtab.set("Job.EnvNames", env_names_value(&names))?;
        }

        let sub = Self {
            job_template,
            job_parameter_values,
            parameter_order,
            ctx,
            job_name,
            symtab,
            env_check_symtab,
            default_symtab,
            candidates,
            has_expr,
            template_expr: job_template.profile().has_extension(ModelExtension::Expr),
            limits,
            budgets,
        };
        sub.check_job_environments_carried_forward(staged.at(Stage::Validation, 0, 0))?;
        Ok(sub)
    }

    /// Re-run the carried-forward resolved-value checks of the Job
    /// Environments (and evaluate the `let` bindings feeding them) against
    /// check symbol tables where the Job Parameters are bound to their
    /// values. A violation template validation could only lower-bound is
    /// decidable here: fail at submission, not on the worker.
    fn check_job_environments_carried_forward(
        &self,
        errors: &mut crate::error::ValidationErrors,
    ) -> Result<(), ModelError> {
        for c in &self.candidates {
            let base = if instantiate::reads_symbol(c.environment, "Job.EnvNames") {
                &self.symtab
            } else {
                &self.env_check_symtab
            };
            let env_symtab = instantiate::build_env_check_symtab(
                c.environment,
                base,
                self.has_expr,
                self.ctx,
                &c.path,
                errors,
            )?;
            crate::template::validate_v2023_09::format_strings::check_carried_forward_environment(
                c.environment,
                &env_symtab,
                base,
                self.ctx,
                &c.path,
                errors,
            );
        }
        Ok(())
    }

    /// `Job.parameters`: the entries given for the Job Template's
    /// parameters, in definition order, then the rest, such as those
    /// Environment Templates contribute, in byte-wise name order.
    /// `job_parameter_values` is a HashMap, so its iteration order can
    /// differ from one map to the next.
    fn parameters(&self) -> IndexMap<String, job::JobParameter> {
        let values = self.job_parameter_values;
        let defined: std::collections::HashSet<&str> =
            self.parameter_order.iter().map(String::as_str).collect();
        let mut others: Vec<_> = values
            .iter()
            .filter(|(name, _)| !defined.contains(name.as_str()))
            .collect();
        others.sort_unstable_by(|a, b| a.0.cmp(b.0));
        self.parameter_order
            .iter()
            .filter_map(|name| values.get_key_value(name))
            .chain(others)
            .map(|(name, pv)| {
                (
                    name.clone(),
                    job::JobParameter {
                        name: name.clone(),
                        param_type: pv.param_type,
                        value: pv.value.clone(),
                    },
                )
            })
            .collect()
    }

    /// The Job, with no Step's `environment_statuses` or
    /// `environment_parameters` set yet.
    fn job(&self, steps: Vec<job::Step>) -> job::Job {
        let jt = self.job_template;
        job::Job {
            name: self.job_name.clone(),
            description: jt.description.as_ref().map(|d| d.0.clone()),
            // Every entry has passed decode-time recognition; one that does
            // not parse (a directly-constructed JobTemplate bypassing
            // decode) is skipped, since decode is the single source of
            // truth for extension recognition.
            extensions: jt.extensions.as_ref().map(|exts| {
                exts.iter()
                    .filter_map(|e| std::str::FromStr::from_str(e.as_str()).ok())
                    .collect()
            }),
            parameters: self.parameters(),
            steps,
            job_environments: jt.job_environments.as_ref().map(|envs| {
                envs.iter()
                    .map(|e| instantiate::convert_environment_with_symtab(e, Some(&self.symtab)))
                    .collect()
            }),
        }
    }
}

/// `Job.EnvNames` as an expression value: a `list[string]`.
fn env_names_value(names: &[String]) -> ExprValue {
    ExprValue::make_list(
        names.iter().cloned().map(ExprValue::String).collect(),
        openjd_expr::ExprType::STRING,
    )
    // A list of strings is always constructible.
    .unwrap_or(ExprValue::Null)
}

/// The context must be compatible with what the template declares: the
/// same revision, and at least the template's extensions enabled. Anything
/// less makes evaluation ambiguous (an error could be a context artifact
/// instead of a template defect), which is why evaluation errors can be
/// reported strictly.
fn check_context_compatible(
    job_template: &JobTemplate,
    ctx: &ValidationContext,
) -> Result<(), ModelError> {
    let template_profile = job_template.profile();
    // Unreachable until a second SpecificationRevision variant exists
    // (V2023_09 is the only one today, so both sides are always equal);
    // written now so revision coverage doesn't silently go missing when
    // one is added. No test can pin this error message until then.
    if ctx.profile.revision() != template_profile.revision() {
        return Err(ModelError::Compatibility(format!(
            "create_job requires a context matching the template's specification revision: \
             the template is {}, but the context is {}.",
            template_profile.revision(),
            ctx.profile.revision(),
        )));
    }
    // Iterate the template's own extension set rather than
    // `ModelExtension::ALL`: exhaustive by construction, so a future
    // variant omitted from `ALL` cannot escape the check. Sorted so the
    // message is deterministic (the set is a HashSet).
    let mut missing: Vec<&str> = template_profile
        .extensions()
        .iter()
        .filter(|e| !ctx.profile.has_extension(**e))
        .map(|e| e.as_str())
        .collect();
    missing.sort_unstable();
    if !missing.is_empty() {
        return Err(ModelError::Compatibility(format!(
            "create_job requires a context enabling every extension the template declares: \
             missing {}. An application that does not support an extension should reject \
             the template at decode via its supported-extensions list.",
            missing.join(", "),
        )));
    }
    Ok(())
}

/// Resolve the Job Template's `name` in `symtab` and check it (§1.1.1).
fn resolve_job_name(
    job_template: &JobTemplate,
    symtab: &SymbolTable,
    limits: &EffectiveLimits,
    budgets: EvalBudgets,
) -> Result<String, ModelError> {
    // Required string field (§1.1.1): a single whole-field expression
    // resolves with target type `string` (Expression Language §1.3.2), so
    // `null` and list values are errors rather than display renderings.
    let job_name = job_template
        .name
        .resolve_with(
            symtab,
            &budgets
                .fs_options()
                .with_target_type(&openjd_expr::ExprType::STRING),
        )
        .map(|v| match v {
            ExprValue::String(s) => s,
            other => other.to_display_string(),
        })
        .map_err(|e| ModelError::FormatStringError {
            message: format!("Failed to resolve job name: {e}"),
            input: Some(job_template.name.raw().to_string()),
            start: None,
            end: None,
            source: Some(e),
        })?;

    if job_name.chars().count() > limits.max_job_name_len {
        return Err(ModelError::DecodeValidation(format!(
            "Job name exceeds maximum length of {} characters (got {})",
            limits.max_job_name_len,
            job_name.chars().count()
        )));
    }
    // §1.1.1 minimum length 1: the raw-text pass rejects an empty literal,
    // but an interpolated name is only known here.
    if job_name.is_empty() {
        return Err(ModelError::DecodeValidation(
            "Job name must not resolve to an empty string".to_string(),
        ));
    }
    // §1.1.1 forbids control (Cc) characters in the resolved name. The
    // raw-text pass rejects control characters in the literal text, and
    // the format-string pass checks the resolved value when the name is
    // fully static — but a control character introduced by an
    // interpolated value is only known here.
    if job_name.chars().any(char::is_control) {
        return Err(ModelError::DecodeValidation(
            "Job name must not contain control characters".to_string(),
        ));
    }
    Ok(job_name)
}

/// The caller limits (`ctx.caller_limits`): the total task count across
/// all steps, each step script's size, and each Environment's size
/// (JSON-encoded bytes), every Step's Step Environments before the Job
/// Environments. The first one exceeded is the error; a value equal to its
/// limit is within it.
pub(super) fn check_caller_limits(
    steps: &[job::Step],
    job_environments: Option<&[job::Environment]>,
    ctx: &ValidationContext,
) -> Result<(), ModelError> {
    if let Some(max_task_count) = ctx.caller_limits.max_task_count {
        // u128: each step's count is a u64, so the sum cannot overflow, and
        // the total is compared and reported exactly.
        let mut total: u128 = 0;
        for step in steps {
            let step_tasks = step
                .parameter_space
                .as_ref()
                .map(|ps| {
                    crate::job::step_param_space::StepParameterSpaceIterator::new_with_chunk_override(ps, Some(1))
                        // `len` is an exact u64 on every target.
                        .map(|iter| iter.len())
                })
                .transpose()?
                .unwrap_or(1); // Steps without a parameter space have 1 task
            total += u128::from(step_tasks);
        }
        if total > u128::from(max_task_count) {
            return Err(ModelError::ModelValidation(
                crate::error::ValidationErrors::single(format!(
                    "Total task count ({total}) exceeds caller limit of {max_task_count}."
                )),
            ));
        }
    }
    if let Some(max) = ctx.caller_limits.max_step_script_size {
        for step in steps {
            let size = serde_json::to_string(&step.script)
                .map(|s| s.len())
                .unwrap_or(0);
            if size > max {
                return Err(ModelError::ModelValidation(
                    crate::error::ValidationErrors::single(format!(
                        "Step '{}' script size ({size} bytes) exceeds caller limit of {max} bytes.",
                        step.name
                    )),
                ));
            }
        }
    }
    if let Some(max) = ctx.caller_limits.max_environment_size {
        let all_envs = steps
            .iter()
            .flat_map(|s| s.step_environments.iter().flatten())
            .chain(job_environments.into_iter().flatten());
        for env in all_envs {
            let size = serde_json::to_string(env).map(|s| s.len()).unwrap_or(0);
            if size > max {
                return Err(ModelError::ModelValidation(
                    crate::error::ValidationErrors::single(format!(
                        "Environment '{}' size ({size} bytes) exceeds caller limit of {max} bytes.",
                        env.name
                    )),
                ));
            }
        }
    }
    Ok(())
}
