// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Pass 6: Structural validation.
//!
//! Validates template structure using EffectiveRules.

use std::collections::{HashMap, HashSet};

use super::helpers::*;
use super::EffectiveRules;
use crate::capabilities;
use crate::error::{path_field, path_index, PathElement, ValidationErrors};
use crate::template::*;
use crate::types::{ModelExtension, ValidationContext};

pub fn validate_structure(
    jt: &JobTemplate,
    limits: &super::EffectiveLimits,
    rules: &EffectiveRules,
    ctx: &ValidationContext,
    errors: &mut ValidationErrors,
) {
    let root: Vec<PathElement> = vec![];

    // Template-level
    if jt.steps.is_empty() {
        errors.add(&root, "must have at least one step.");
    }
    // Caller-imposed step count limit
    if let Some(max) = ctx.caller_limits.max_step_count {
        if jt.steps.len() > max {
            errors.add(
                &path_field(&root, "steps"),
                format!(
                    "exceeds caller limit of {} steps ({} steps).",
                    max,
                    jt.steps.len()
                ),
            );
        }
    }
    if jt.name.raw().is_empty() {
        errors.add(&path_field(&root, "name"), "must not be empty.");
    }
    // §1.1.1: no Cc characters in the job name. Checked on the literal
    // segments only: literal text appears verbatim in every possible
    // resolution, so a control character there is a certain violation —
    // even for an otherwise-interpolated name. Expression *source* text
    // is exempt (a multi-line expression is legal); what an expression
    // *resolves to* is checked on the resolved value instead — statically
    // in the format-string pass when the name is fully static, and at job
    // creation otherwise.
    if jt
        .name
        .literal_segments()
        .any(|s| s.chars().any(|c| c.is_control()))
    {
        errors.add(&path_field(&root, "name"), "contains control characters.");
    }

    // Empty extensions list is rejected early in parse.rs (pass 4).
    // Every `<Description>` (§7.2) is checked as it is decoded, by
    // `Description::new`.

    // Parameter definitions
    if let Some(params) = &jt.parameter_definitions {
        validate_parameter_definitions(
            params,
            &path_field(&root, "parameterDefinitions"),
            limits.max_param_count,
            JobParameterDefinition::name,
            |p, p_path, errors| {
                validate_job_parameter_definition(p, p_path, limits, rules, ctx, errors);
            },
            errors,
        );
    }

    // Environment name uniqueness (spec 2023-09 §1, §3):
    //   - unique within jobEnvironments
    //   - unique within each step's stepEnvironments
    //   - a stepEnvironment must not share a name with a jobEnvironment
    // Different steps may reuse a stepEnvironment name; only one step's environments
    // are ever active in a session at a time. Matches openjd-model-for-python.
    let mut job_env_names = HashSet::new();
    let mut env_count: usize = 0;
    if let Some(envs) = &jt.job_environments {
        let envs_path = path_field(&root, "jobEnvironments");
        if envs.is_empty() {
            errors.add(&envs_path, "must not be empty.");
        }
        for (i, env) in envs.iter().enumerate() {
            env_count += 1;
            // Job creation reports a duplicate that declares parameters in an
            // edited template with the same message (`job_environments` in
            // `job/create_job/env_params.rs`).
            if !job_env_names.insert(env.name.clone()) {
                errors.add(
                    &path_index(&envs_path, i),
                    format!("duplicate environment name: '{}'", env.name),
                );
            }
        }
    }
    for (i, step) in jt.steps.iter().enumerate() {
        if let Some(envs) = &step.step_environments {
            let envs_path = path_field(
                &[PathElement::Field("steps".into()), PathElement::Index(i)],
                "stepEnvironments",
            );
            if envs.is_empty() {
                errors.add(&envs_path, "must not be empty.");
            }
            let mut step_env_names = HashSet::new();
            for (j, env) in envs.iter().enumerate() {
                env_count += 1;
                if job_env_names.contains(&env.name) || !step_env_names.insert(env.name.clone()) {
                    errors.add(
                        &path_index(&envs_path, j),
                        format!("duplicate environment name: '{}'", env.name),
                    );
                }
            }
        }
    }

    // Caller-imposed total environment count limit (job + all step environments combined)
    if let Some(max) = ctx.caller_limits.max_env_count {
        if env_count > max {
            errors.add(
                &root,
                format!(
                    "total environments ({}) exceeds caller limit of {}.",
                    env_count, max
                ),
            );
        }
    }

    // Step validation
    let all_step_names: HashSet<String> = jt.steps.iter().map(|s| s.name.clone()).collect();
    let fb1_active = ctx
        .profile
        .has_extension(crate::types::ModelExtension::FeatureBundle1);
    let env_params_active = ctx
        .profile
        .has_extension(crate::types::ModelExtension::EnvParams);
    let mut step_names = HashSet::new();
    for (i, step) in jt.steps.iter().enumerate() {
        let step_path = vec![PathElement::Field("steps".into()), PathElement::Index(i)];
        let name = step.name.clone();
        if !step_names.insert(name.clone()) {
            errors.add(
                &path_field(&step_path, "name"),
                format!("duplicate step name: '{name}'"),
            );
        }
        if name.is_empty() {
            errors.add(&path_field(&step_path, "name"), "must not be empty.");
        }
        if name.chars().any(|c| c.is_control()) {
            errors.add(
                &path_field(&step_path, "name"),
                "contains control characters.",
            );
        }
        if name.contains("{{") {
            errors.add(
                &path_field(&step_path, "name"),
                "must not contain format string expressions.",
            );
        }
        // Must have script or SimpleAction
        if step.script.is_none()
            && step.bash.is_none()
            && step.python.is_none()
            && step.cmd.is_none()
            && step.powershell.is_none()
            && step.node.is_none()
        {
            errors.add(&step_path, "must have 'script' or a simple action field.");
        }

        // Dependencies
        if let Some(deps) = &step.dependencies {
            let deps_path = path_field(&step_path, "dependencies");
            if deps.is_empty() {
                errors.add(&deps_path, "must not be empty.");
            }
            let mut dep_names = HashSet::new();
            for (j, dep) in deps.iter().enumerate() {
                let dep_path = path_index(&deps_path, j);
                validate_dependency_form(dep, &dep_path, env_params_active, errors);
                // The Step checks apply to `dependsOn` and `step` entries
                // alike (§3.2 item 2), so a `step` and a `dependsOn` entry
                // naming one Step are duplicates. The
                // `environment:` form (ENV_PARAMS) is checked in pass 11.
                let Some(depends_on) = dep.step() else {
                    continue;
                };
                if depends_on == step.name {
                    errors.add(&dep_path, "cannot depend on itself.");
                }
                if !step_names.contains(depends_on) && !all_step_names.contains(depends_on) {
                    errors.add(&dep_path, format!("dependency '{depends_on}' not found."));
                }
                if !dep_names.insert(depends_on) {
                    errors.add(&dep_path, format!("duplicate dependency '{depends_on}'."));
                }
            }
            // Caller-imposed limit on the Step's `environment:` entries,
            // counted as written (Template Schemas §3 lets an
            // implementation constrain `dependencies`).
            if let Some(max) = ctx.caller_limits.max_step_environment_entries {
                let count = deps.iter().filter(|d| d.environment.is_some()).count();
                if count > max {
                    errors.add(
                        &deps_path,
                        format!(
                            "exceeds caller limit of {max} 'environment' entries ({count} entries)."
                        ),
                    );
                }
            }
        }

        // Host requirements
        if let Some(hr) = &step.host_requirements {
            let hr_path = path_field(&step_path, "hostRequirements");
            validate_host_requirements_in_profile(hr, &hr_path, rules, ctx, errors);
        }

        // Parameter space
        if let Some(ps) = &step.parameter_space {
            validate_step_param_space(
                ps,
                &path_field(&step_path, "parameterSpace"),
                limits,
                rules,
                errors,
            );
        }

        // Script actions
        if let Some(script) = &step.script {
            validate_step_script(script, &path_field(&step_path, "script"), rules, errors);
        }

        // SimpleAction fields (§8): validate the desugared script with the
        // same code, then re-root every error onto the authored field so no
        // diagnostic names a synthesized node. Skipped when the extension
        // is off (pass 7 rejects the field outright) and when the step also
        // has `script` (pass 7 rejects the combination; validating the sugar
        // against a step whose `Task.File.*` come from the authored script
        // would only add noise about the generated file).
        if fb1_active && step.script.is_none() {
            for (kind, sa) in step.simple_actions() {
                let sa_path = path_field(&step_path, kind.field_name());
                // The desugared `args` always holds the generated file
                // reference, so the shared check cannot see an authored
                // empty list (Python's `ArgListType` requires ≥ 1).
                if sa.args.as_ref().is_some_and(Vec::is_empty) {
                    errors.add(
                        &path_field(&sa_path, "args"),
                        "if provided, must not be empty.",
                    );
                }
                let mut scratch = ValidationErrors::default();
                validate_step_script(&kind.desugar(&step.name, sa), &[], rules, &mut scratch);
                errors.extend_remapped(scratch, |rel| {
                    let mut p = sa_path.clone();
                    p.extend(kind.remap_desugared_path(rel));
                    p
                });
            }
        }
    }

    // Cycle detection
    detect_dependency_cycles(&jt.steps, errors);

    // Environments
    if let Some(envs) = &jt.job_environments {
        let envs_path = path_field(&root, "jobEnvironments");
        for (i, env) in envs.iter().enumerate() {
            validate_single_environment(
                env,
                limits,
                rules,
                ctx,
                EnvPlacement::Declaring,
                &path_index(&envs_path, i),
                errors,
            );
        }
    }
    for (i, step) in jt.steps.iter().enumerate() {
        if let Some(envs) = &step.step_environments {
            let envs_path = path_field(
                &[PathElement::Field("steps".into()), PathElement::Index(i)],
                "stepEnvironments",
            );
            for (j, env) in envs.iter().enumerate() {
                validate_single_environment(
                    env,
                    limits,
                    rules,
                    ctx,
                    EnvPlacement::Step,
                    &path_index(&envs_path, j),
                    errors,
                );
            }
        }
    }
}

/// The rules of §2 `<JobParameterDefinition>` for one definition `p` at
/// `p_path`, other than its name's uniqueness: its name is at most
/// `max_identifier_len` characters, its type is one the document's
/// extensions allow, the type's own rules hold
/// ([`JobParameterDefinition::validate_definition_with`], with a RANGE_EXPR
/// `default` checked against its lengths only in a document that lists
/// `ENV_PARAMS`, §2.10), and, in a document that lists `ENV_PARAMS`, the
/// PATH and LIST[PATH] default rules with both path formats (§2.2, §2.12).
/// A Job Template's `parameterDefinitions` and, with `ENV_PARAMS`, an
/// Environment Template's (§1.2 item 4) are checked by this.
pub(crate) fn validate_job_parameter_definition(
    p: &JobParameterDefinition,
    p_path: &[PathElement],
    limits: &super::EffectiveLimits,
    rules: &EffectiveRules,
    ctx: &ValidationContext,
    errors: &mut ValidationErrors,
) {
    if p.name().chars().count() > limits.max_identifier_len {
        errors.add(
            p_path,
            format!("name exceeds {} characters.", limits.max_identifier_len),
        );
    }
    if !rules.allowed_job_param_types.contains(&p.job_param_type()) {
        errors.add(
            p_path,
            format!("parameter type '{}' is not allowed.", p.type_name()),
        );
    }
    if let Err(param_errors) = p.validate_definition_with(
        limits,
        crate::template::RangeExprLengthCheck::for_job_parameter(&ctx.profile),
    ) {
        for e in param_errors {
            errors.add(p_path, e);
        }
    }
    if ctx.profile.has_extension(ModelExtension::EnvParams) {
        for e in crate::job::create_job::parameters::path_default_errors_in_both_path_formats(p) {
            errors.add(p_path, e);
        }
    }
}

/// Pass 6 checks of one Environment at `path`. With ENV_PARAMS, an
/// Environment at a [`EnvPlacement::Declaring`] position also has its
/// `hostRequirements` checked, on their own (§4 item 5, §3.3.3); pass 11
/// rejects them without the extension and on a `stepEnvironments` entry.
pub fn validate_single_environment(
    env: &Environment,
    limits: &super::EffectiveLimits,
    rules: &EffectiveRules,
    ctx: &ValidationContext,
    placement: EnvPlacement,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    if env.script.is_none() && env.variables.is_none() {
        errors.add(path, "must have at least one of 'script' or 'variables'.");
    }
    validate_environment_name(&env.name, &path_field(path, "name"), limits, errors);

    if let Some(vars) = &env.variables {
        let vars_path = path_field(path, "variables");
        if vars.is_empty() {
            errors.add(&vars_path, "if provided, must not be empty.");
        }
        for (name, value) in vars {
            let var_path = path_field(&vars_path, name);
            validate_env_var_name(name, &var_path, errors);
            if value.raw().contains('\0') {
                errors.add(
                    &var_path,
                    "value contains a NUL byte, which cannot be represented in a process environment.",
                );
            }
            if value.raw().chars().count() > limits.max_env_var_value_len {
                errors.add(
                    &var_path,
                    format!("value exceeds {} characters.", limits.max_env_var_value_len),
                );
            }
        }
    }

    if let Some(script) = &env.script {
        let script_path = path_field(path, "script");
        let actions_path = path_field(&script_path, "actions");
        // An environment script must define at least one action. Either
        // `onEnter` or `onExit` alone satisfies this, so an environment whose
        // only work is cleanup is valid. With `WRAP_ACTIONS` a complete set of
        // wrap hooks also satisfies it. Requiring at least one of the five
        // known actions is what rejects an empty `actions: {}`. The
        // all-or-nothing wrap-hook rule (defining any wrap hook requires all
        // three) is enforced separately in `wrap_actions.rs`, not here.
        if !script.actions.has_any_action() {
            errors.add(
                &actions_path,
                if rules.wrap_actions_enabled {
                    "must define at least one of onEnter or onExit, or the complete set of wrap hooks (onWrapEnvEnter, onWrapTaskRun, and onWrapEnvExit together)."
                } else {
                    "must define at least one of onEnter or onExit."
                },
            );
        }
        for (name, action) in script.actions.iter_named() {
            validate_action(action, &path_field(&actions_path, name), rules, errors);
        }
        if let Some(files) = &script.embedded_files {
            let files_path = path_field(&script_path, "embeddedFiles");
            if files.is_empty() {
                errors.add(&files_path, "must not be empty.");
            }
            validate_embedded_files(files, &files_path, errors);
        }
    }

    if let Some(hr) = env.host_requirements.as_ref().filter(|_| {
        placement == EnvPlacement::Declaring
            && ctx
                .profile
                .has_extension(crate::types::ModelExtension::EnvParams)
    }) {
        validate_host_requirements_in_profile(
            hr,
            &path_field(path, "hostRequirements"),
            rules,
            ctx,
            errors,
        );
    }
}

/// Structural checks for a step script (§3.5) rooted at `script_path`: the
/// `onRun` action, `Task.File.*` references against the embedded file names,
/// and the embedded files themselves. Shared by the authored `script` field
/// and the desugared SimpleAction forms.
fn validate_step_script(
    script: &StepScript,
    script_path: &[PathElement],
    rules: &EffectiveRules,
    errors: &mut ValidationErrors,
) {
    let action_path = path_field(&path_field(script_path, "actions"), "onRun");
    validate_action(&script.actions.on_run, &action_path, rules, errors);

    // Task.File.* references
    let file_names: HashSet<String> = script
        .embedded_files
        .as_ref()
        .map(|files| files.iter().map(|f| f.name.clone()).collect())
        .unwrap_or_default();
    let all_fs: Vec<&openjd_expr::FormatString> = {
        let mut v = vec![&script.actions.on_run.command];
        if let Some(args) = &script.actions.on_run.args {
            v.extend(args.iter());
        }
        v
    };
    for fs in &all_fs {
        for name in fs.expression_names() {
            if let Some(tail) = name.strip_prefix("Task.File.") {
                // Only the first dotted segment is the embedded-file
                // key. `Task.File.<name>` is `path` typed, so any
                // further segments are property access on that value —
                // RFC 0005 uses `{{Task.File.Run.name}}` directly.
                // Embedded file names are identifiers (no dots, see
                // the name validation below), so the first segment is
                // unambiguous.
                let file_name = tail.split_once('.').map_or(tail, |(key, _)| key);
                if !file_names.contains(file_name) {
                    errors.add(
                        script_path,
                        format!("references undefined embedded file '{file_name}'."),
                    );
                }
            }
        }
    }

    // Embedded files
    if let Some(files) = &script.embedded_files {
        let files_path = path_field(script_path, "embeddedFiles");
        if files.is_empty() {
            errors.add(&files_path, "must not be empty.");
        }
        validate_embedded_files(files, &files_path, errors);
    }
}

fn validate_action(
    action: &Action,
    path: &[PathElement],
    rules: &EffectiveRules,
    errors: &mut ValidationErrors,
) {
    let cmd = action.command.raw();
    if cmd.is_empty() {
        errors.add(&path_field(path, "command"), "must not be empty.");
    }
    if cmd.chars().any(|c| c.is_control()) {
        errors.add(&path_field(path, "command"), "contains control characters.");
    }
    if let Some(args) = &action.args {
        let args_path = path_field(path, "args");
        if args.is_empty() {
            errors.add(&args_path, "if provided, must not be empty.");
        }
        for (i, arg) in args.iter().enumerate() {
            if arg
                .raw()
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\r')
            {
                errors.add(&path_index(&args_path, i), "contains control characters.");
            }
        }
    }
    // A format-string `mode` (CancelationMode::DeferredMode) defers the
    // TERMINATE-vs-NOTIFY_THEN_TERMINATE decision to run time. It is gated
    // on FEATURE_BUNDLE_1 (the same extension that admits format strings
    // into the other literal-typed Action fields). Any format string is
    // permitted; the resolved value must be one of the two mode names at
    // run time (Template Schemas §5.3), with whole-field expressions
    // additionally allowed to resolve to null (dropping the object).
    if let Some(CancelationMode::DeferredMode { .. }) = &action.cancelation {
        if !rules.allow_fmtstring_in_numeric_fields {
            errors.add(
                path,
                "a format string in cancelation mode requires the FEATURE_BUNDLE_1 extension.",
            );
        }
    }
    let notify_period = match &action.cancelation {
        Some(CancelationMode::NotifyThenTerminate {
            notify_period_in_seconds: Some(period),
        }) => Some(period),
        Some(CancelationMode::DeferredMode {
            notify_period_in_seconds: Some(period),
            ..
        }) => Some(period),
        _ => None,
    };
    if let Some(period) = notify_period {
        let raw = period.raw().trim();
        if !period.has_complex_expressions() && !raw.contains("{{") {
            match raw.parse::<i64>() {
                Ok(v) if v <= 0 => errors.add(path, "notifyPeriodInSeconds must be > 0."),
                Ok(v) if v > 600 => errors.add(path, "notifyPeriodInSeconds must not exceed 600."),
                Ok(_) => {}
                Err(_) => errors.add(path, "notifyPeriodInSeconds must be a positive integer."),
            }
        } else if !rules.allow_fmtstring_in_numeric_fields {
            errors.add(
                path,
                "format strings in notifyPeriodInSeconds are not allowed.",
            );
        }
    }
    if let Some(timeout) = &action.timeout {
        let raw = timeout.raw().trim();
        if !timeout.has_complex_expressions() && !raw.contains("{{") {
            match raw.parse::<i64>() {
                Ok(v) if v <= 0 => errors.add(path, "timeout must be > 0."),
                Ok(_) => {}
                Err(_) => errors.add(path, "timeout must be a positive integer."),
            }
        } else if !rules.allow_fmtstring_in_numeric_fields {
            errors.add(path, "format strings in timeout are not allowed.");
        }
    }
}

/// §3.3 checks of one `hostRequirements` object at `hr_path` against the
/// standard capability tables of `ctx`'s profile: a Step's, or with
/// `ENV_PARAMS` an Environment's (§4 item 5), each checked on its own
/// (§3.3.3).
pub(super) fn validate_host_requirements_in_profile(
    hr: &HostRequirements,
    hr_path: &[PathElement],
    rules: &EffectiveRules,
    ctx: &ValidationContext,
    errors: &mut ValidationErrors,
) {
    match (
        capabilities::standard_amount_capability_names(
            ctx.profile.revision(),
            ctx.profile.extensions(),
        ),
        capabilities::standard_attribute_capability_names(
            ctx.profile.revision(),
            ctx.profile.extensions(),
        ),
    ) {
        (Ok(std_amounts), Ok(std_attrs)) => {
            validate_host_requirements(hr, hr_path, rules, std_amounts, &std_attrs, errors);
        }
        _ => {
            let ext_list: Vec<_> = ctx
                .profile
                .extensions()
                .iter()
                .map(|e| e.as_str())
                .collect();
            errors.add(
                hr_path,
                format!(
                    "cannot validate: no capability definitions for revision {} with extensions {:?}.",
                    ctx.profile.revision(), ext_list
                ),
            );
        }
    }
}

fn validate_host_requirements(
    hr: &HostRequirements,
    path: &[PathElement],
    rules: &EffectiveRules,
    standard_amounts: &[&str],
    standard_attrs: &[&str],
    errors: &mut ValidationErrors,
) {
    // §3.3 constraint 1 does not apply in a document that lists
    // ENV_PARAMS: there an empty object, or empty lists, mean no
    // requirements.
    let has_amounts = hr.amounts.as_ref().is_some_and(|a| !a.is_empty());
    let has_attrs = hr.attributes.as_ref().is_some_and(|a| !a.is_empty());
    if !has_amounts && !has_attrs && !rules.env_params_enabled {
        errors.add(path, "must have at least one of amounts or attributes.");
    }
    let total =
        hr.amounts.as_ref().map_or(0, |a| a.len()) + hr.attributes.as_ref().map_or(0, |a| a.len());
    if total > 50 {
        errors.add(path, "total amounts + attributes must not exceed 50.");
    }

    if let Some(amounts) = &hr.amounts {
        let amounts_path = path_field(path, "amounts");
        let mut names = HashSet::new();
        for (i, amt) in amounts.iter().enumerate() {
            let amt_path = path_index(&amounts_path, i);
            // `name` is `@fmtstring` (§3.3.1), and its §3.3.1.1
            // constraints apply to the resolved name. A literal is its own
            // resolved name, so it is checked here. Pass 8 checks a name
            // that is fully static, and job creation checks the resolved
            // name, including uniqueness.
            if amt.name.is_literal() {
                let name = amt.name.raw();
                // With ENV_PARAMS the rule applies to the amounts left
                // after discarding (§3.3), so only two amounts that are
                // certainly kept are duplicates here; job creation
                // compares the rest.
                let kept = !rules.env_params_enabled || !amt.is_nullable();
                if kept && !names.insert(name.to_lowercase()) {
                    errors.add(&amt_path, format!("duplicate amount name '{name}'."));
                }
                check_capability_name(
                    name,
                    CapabilityKind::Amount,
                    standard_amounts,
                    &amt_path,
                    errors,
                );
            }
            if amt.min.is_none() && amt.max.is_none() {
                errors.add(&amt_path, "must have at least one of min or max.");
            }
            for (field, fs) in [("min", &amt.min), ("max", &amt.max)] {
                if let Some(fs) = fs {
                    if (fs.has_complex_expressions() || fs.raw().contains("{{"))
                        && !rules.allow_fmtstring_in_numeric_fields
                    {
                        errors.add(
                            &path_field(&amt_path, field),
                            "format strings are not allowed.",
                        );
                    }
                }
            }
            let mut parse_literal_amount =
                |field: &str, value: &Option<openjd_expr::FormatString>| -> Option<f64> {
                    let fs = value.as_ref()?;
                    if !fs.is_literal() {
                        return None;
                    }
                    let Ok(value) = fs.raw().trim().parse::<f64>() else {
                        errors.add(&path_field(&amt_path, field), "must be a number.");
                        return None;
                    };
                    if !value.is_finite() {
                        errors.add(&path_field(&amt_path, field), "must be a finite number.");
                        return None;
                    }
                    Some(value)
                };
            let min_val = parse_literal_amount("min", &amt.min);
            let max_val = parse_literal_amount("max", &amt.max);
            if let Some(min) = min_val {
                if min < 0.0 {
                    errors.add(&path_field(&amt_path, "min"), "must be non-negative.");
                }
            }
            if let Some(max) = max_val {
                if max <= 0.0 {
                    errors.add(&path_field(&amt_path, "max"), "must be positive.");
                }
            }
            if let (Some(min), Some(max)) = (min_val, max_val) {
                if min > max {
                    errors.add(&amt_path, format!("min ({min}) > max ({max})."));
                }
            }
        }
    }

    if let Some(attrs) = &hr.attributes {
        let attrs_path = path_field(path, "attributes");
        let mut names = HashSet::new();
        for (i, attr) in attrs.iter().enumerate() {
            let attr_path = path_index(&attrs_path, i);
            // `name` is `@fmtstring` (§3.3.2), and its §3.3.2.1
            // constraints apply to the resolved name. A literal is its own
            // resolved name, so it is checked here. Pass 8 checks a name
            // that is fully static, and job creation checks the resolved
            // name, including uniqueness.
            if attr.name.is_literal() {
                let name = attr.name.raw();
                // As for amounts: only certainly kept attributes here.
                let kept = !rules.env_params_enabled || !attr.is_nullable();
                if kept && !names.insert(name.to_lowercase()) {
                    errors.add(&attr_path, format!("duplicate attribute name '{name}'."));
                }
                check_capability_name(
                    name,
                    CapabilityKind::Attribute,
                    standard_attrs,
                    &attr_path,
                    errors,
                );
            }
            if attr.any_of.is_none() && attr.all_of.is_none() {
                errors.add(&attr_path, "must have at least one of anyOf or allOf.");
            }
            for (field, vals) in [("anyOf", &attr.any_of), ("allOf", &attr.all_of)] {
                let field_path = path_field(&attr_path, field);
                if let Some(AttributeValues::Expression(fs)) = vals {
                    check_attribute_values_expression(fs, &field_path, rules, errors);
                }
                if let Some(vals) = vals.as_ref().and_then(AttributeValues::as_list) {
                    if vals.is_empty() {
                        errors.add(&field_path, "must not be empty.");
                    }
                    if vals.len() > 50 {
                        errors.add(&field_path, "exceeds 50 elements.");
                    }
                    for (j, v) in vals.iter().enumerate() {
                        let v_path = path_index(&field_path, j);
                        let s = v.raw();
                        // Gated on is_literal for the same reason as the pattern
                        // check below: for a format string these measure the raw
                        // template text, not the value the constraint applies to.
                        // A 176-character format string resolving to a legal
                        // 14-character value was rejected here, where the
                        // reference implementation accepts it -- its
                        // `_validate_attribute_list` skips any FormatString
                        // carrying expressions. Both are re-checked on the
                        // resolved value at job creation, so nothing is lost.
                        if v.is_literal() {
                            if s.is_empty() {
                                errors.add(&v_path, "must not be empty.");
                            }
                            if s.chars().count() > 100 {
                                errors.add(&v_path, "exceeds 100 characters.");
                            }
                        }
                        if !s.is_empty() && !ATTR_VALUE_RE.is_match(s) && v.is_literal() {
                            errors.add(
                                &v_path,
                                format!("value '{}' contains invalid characters.", s),
                            );
                        }
                    }
                }
            }
            // Standard capability value checks, for a literal name. Pass 8
            // applies them for a name that is fully static, and job creation
            // for the resolved name.
            let attr_lower = if attr.name.is_literal() {
                attr.name.raw().to_lowercase()
            } else {
                String::new()
            };
            // The generic 50-element cap above is not relaxed — it applies
            // to the template element count regardless of expressions, so a
            // deferred single-valued list is still bounded here.
            check_single_valued_all_of(
                &attr_lower,
                attr.all_of.as_ref().and_then(AttributeValues::as_list),
                &attr_path,
                errors,
            );
            if attr_lower == "attr.worker.os.family" {
                let valid = ["linux", "windows", "macos"];
                for (field, vals) in [("anyOf", &attr.any_of), ("allOf", &attr.all_of)] {
                    if let Some(vals) = vals.as_ref().and_then(AttributeValues::as_list) {
                        for v in vals {
                            if v.is_literal()
                                && !valid.iter().any(|vv| vv.eq_ignore_ascii_case(v.raw()))
                            {
                                errors.add(
                                    &path_field(&attr_path, field),
                                    format!(
                                        "value '{}' is not valid for attr.worker.os.family.",
                                        v.raw()
                                    ),
                                );
                            }
                        }
                    }
                }
            }
            if attr_lower == "attr.worker.cpu.arch" {
                let valid = ["x86_64", "arm64"];
                for (field, vals) in [("anyOf", &attr.any_of), ("allOf", &attr.all_of)] {
                    if let Some(vals) = vals.as_ref().and_then(AttributeValues::as_list) {
                        for v in vals {
                            if v.is_literal()
                                && !valid.iter().any(|vv| vv.eq_ignore_ascii_case(v.raw()))
                            {
                                errors.add(
                                    &path_field(&attr_path, field),
                                    format!(
                                        "value '{}' is not valid for attr.worker.cpu.arch.",
                                        v.raw()
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The structural checks of an `anyOf` or `allOf` written as a string in
/// place of the list (§3.3.2): it needs `ENV_PARAMS`, and it must be
/// exactly one `{{ }}` expression with no other text, since a list has no
/// string form. Pass 8 checks the expression itself.
fn check_attribute_values_expression(
    fs: &openjd_expr::FormatString,
    field_path: &[PathElement],
    rules: &EffectiveRules,
    errors: &mut ValidationErrors,
) {
    if !rules.env_params_enabled {
        errors.add(
            field_path,
            "must be a list of values, not a string. A string holding one {{ }} expression \
             is accepted in place of the list only with the ENV_PARAMS extension (Template \
             Schemas §3.3.2).",
        );
    } else if !is_one_expression(fs) {
        errors.add(
            field_path,
            "must be a list of values, or a string that is exactly one {{ }} expression with \
             no other text. A list has no string form, so the expression cannot be joined \
             with other text (Template Schemas §3.3.2).",
        );
    }
}

/// Whether `fs` is exactly one `{{ }}` expression with no other text: a
/// `<ListExpressionString>` (§3.3.2).
pub(super) fn is_one_expression(fs: &openjd_expr::FormatString) -> bool {
    fs.segment_count() == 1 && !fs.is_literal()
}

fn validate_step_param_space(
    space: &StepParameterSpaceDefinition,
    path: &[PathElement],
    limits: &super::EffectiveLimits,
    rules: &EffectiveRules,
    errors: &mut ValidationErrors,
) {
    let tpd_path = path_field(path, "taskParameterDefinitions");
    if space.task_parameter_definitions.is_empty() {
        errors.add(&tpd_path, "must not be empty.");
    }
    if space.task_parameter_definitions.len() > 16 {
        errors.add(&tpd_path, "exceeds 16 elements.");
    }
    let mut names = HashSet::new();
    for (i, p) in space.task_parameter_definitions.iter().enumerate() {
        let p_path = path_index(&tpd_path, i);
        if !names.insert(p.name().to_string()) {
            errors.add(
                &p_path,
                format!("duplicate task parameter name '{}'.", p.name()),
            );
        }
        // Check type is allowed
        if !rules
            .allowed_task_param_types
            .contains(&p.task_param_type())
        {
            errors.add(
                &p_path,
                format!(
                    "task parameter type '{}' is not allowed.",
                    p.task_param_type()
                ),
            );
        }
        validate_task_param_range(p, &p_path, limits, errors);
    }
    if let Some(comb) = &space.combination {
        validate_combination_expr(comb, &names, &path_field(path, "combination"), errors);
    }
}

fn validate_combination_expr(
    expr: &str,
    param_names: &HashSet<String>,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    for ch in expr.chars() {
        if !ch.is_alphanumeric()
            && ch != '_'
            && ch != '*'
            && ch != '('
            && ch != ')'
            && ch != ','
            && ch != ' '
        {
            errors.add(path, format!("contains disallowed character '{ch}'."));
            return;
        }
    }
    if expr.chars().count() > 1280 {
        errors.add(path, "exceeds 1280 characters.");
    }
    let mut depth = 0i32;
    for ch in expr.chars() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    errors.add(path, "unmatched ')'.");
                    return;
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        errors.add(path, "unmatched '('.");
        return;
    }

    // Tokenize into names and operators
    #[derive(Debug, PartialEq)]
    enum Token {
        Name(String),
        Star,
        LParen,
        RParen,
        Comma,
    }
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in expr.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            current.push(ch);
        } else {
            if !current.is_empty() {
                tokens.push(Token::Name(current.clone()));
                current.clear();
            }
            match ch {
                '*' => tokens.push(Token::Star),
                '(' => tokens.push(Token::LParen),
                ')' => tokens.push(Token::RParen),
                ',' => tokens.push(Token::Comma),
                ' ' => {}
                _ => {}
            }
        }
    }
    if !current.is_empty() {
        tokens.push(Token::Name(current));
    }

    if tokens.is_empty() {
        errors.add(path, "combination expression is empty.");
        return;
    }

    // Structural checks
    let mut prev_was_name = false;
    let mut all_names: Vec<String> = Vec::new();

    for (i, tok) in tokens.iter().enumerate() {
        match tok {
            Token::Name(name) => {
                if prev_was_name {
                    errors.add(path, "missing operator between parameters.");
                    return;
                }
                if !param_names.contains(name) {
                    errors.add(path, format!("references unknown parameter '{name}'."));
                }
                all_names.push(name.clone());
                prev_was_name = true;
            }
            Token::Star => {
                if !(prev_was_name || i > 0 && matches!(tokens.get(i - 1), Some(Token::RParen))) {
                    errors.add(path, "operator '*' without left operand.");
                    return;
                }
                prev_was_name = false;
            }
            Token::LParen => {
                prev_was_name = false;
            }
            Token::RParen => {
                if !prev_was_name {
                    errors.add(path, "empty group in combination expression.");
                    return;
                }
                prev_was_name = true; // ) acts like a name for operator adjacency
            }
            Token::Comma => {
                if !prev_was_name {
                    errors.add(path, "empty element in combination expression.");
                    return;
                }
                prev_was_name = false;
            }
        }
    }
    // Check trailing operator
    if let Some(last) = tokens.last() {
        if matches!(last, Token::Star | Token::Comma) {
            errors.add(path, "trailing operator in combination expression.");
        }
    }

    // Check duplicate references
    let mut seen = HashSet::new();
    for name in &all_names {
        if !seen.insert(name.clone()) {
            errors.add(
                path,
                format!("parameter '{name}' appears more than once in combination."),
            );
        }
    }

    // Check all params are referenced
    let found_set: HashSet<String> = all_names.into_iter().collect();
    for name in param_names {
        if !found_set.contains(name) {
            errors.add(
                path,
                format!("parameter '{name}' missing from combination expression."),
            );
        }
    }
}

fn validate_embedded_files(
    files: &[EmbeddedFile],
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let mut names = HashSet::new();
    for (i, f) in files.iter().enumerate() {
        let f_path = path_index(path, i);
        if !names.insert(&f.name) {
            errors.add(
                &f_path,
                format!("duplicate embedded file name '{}'.", f.name),
            );
        }
        if f.name.is_empty()
            || !f
                .name
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
            || !f.name.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            errors.add(
                &path_field(&f_path, "name"),
                format!("'{}' is not a valid identifier.", f.name),
            );
        }
        if f.data.is_none() {
            errors.add(
                &f_path,
                format!("embedded file '{}' is missing 'data' field.", f.name),
            );
        }
        if let Some(data) = &f.data {
            if data.raw().is_empty() {
                errors.add(&path_field(&f_path, "data"), "must not be empty.");
            }
        }
        if let Some(filename) = &f.filename {
            let fname = filename.as_str();
            if fname.is_empty() {
                errors.add(&path_field(&f_path, "filename"), "must not be empty.");
            }
            if fname.contains('/') || fname.contains('\\') {
                errors.add(
                    &path_field(&f_path, "filename"),
                    "must not contain path separators.",
                );
            }
            if fname.contains('\0') {
                errors.add(
                    &path_field(&f_path, "filename"),
                    "must not contain null characters.",
                );
            }
            if fname == "." || fname == ".." {
                errors.add(
                    &path_field(&f_path, "filename"),
                    format!("must not be '{fname}'."),
                );
            }
        }
    }
}

/// §3.2 constraint 1: an entry has exactly one of `dependsOn`, `step`, and
/// `environment`, and `required`, `enableIf`, and `parameters` only with
/// `environment`.
///
/// Without `ENV_PARAMS` neither the `step` nor the `environment` form
/// exists, so an entry with none of the keys is reported as missing
/// `dependsOn`, and an entry with more than one names only the keys it has.
/// With it, the messages name all three forms. A `required`, `enableIf`, or
/// `parameters` key without `environment` is reported here with or without
/// the extension; a `step` or `environment` key without the extension is
/// reported by the gates in pass 11.
fn validate_dependency_form(
    dep: &StepDependency,
    dep_path: &[PathElement],
    env_params_active: bool,
    errors: &mut ValidationErrors,
) {
    let present: Vec<&str> = [
        ("dependsOn", dep.depends_on.is_some()),
        ("step", dep.step.is_some()),
        ("environment", dep.environment.is_some()),
    ]
    .into_iter()
    .filter_map(|(key, is)| is.then_some(key))
    .collect();
    const ALL_FORMS: &str = "must have exactly one of 'dependsOn', 'step', or 'environment'";
    match (present.as_slice(), env_params_active) {
        ([], true) => errors.add(dep_path, format!("{ALL_FORMS}.")),
        ([], false) => errors.add(dep_path, "must have 'dependsOn'."),
        ([_], _) => {}
        ([a, b], true) => errors.add(dep_path, format!("{ALL_FORMS}, not both '{a}' and '{b}'.")),
        ([a, b], false) => errors.add(
            dep_path,
            format!("must have exactly one of '{a}' or '{b}', not both."),
        ),
        (_, _) => errors.add(dep_path, format!("{ALL_FORMS}, not all three.")),
    }
    if dep.environment.is_none() {
        for (key, present) in [
            ("required", dep.required.is_some()),
            ("enableIf", dep.enable_if.is_some()),
            ("parameters", dep.parameters.is_some()),
        ] {
            if present {
                // Without ENV_PARAMS the `environment` form does not exist,
                // so the message names the extension as well.
                let msg = if env_params_active {
                    format!("'{key}' is permitted only with 'environment'.")
                } else {
                    format!(
                        "'{key}' is permitted only with 'environment', which requires the \
                         ENV_PARAMS extension."
                    )
                };
                errors.add(&path_field(dep_path, key), msg);
            }
        }
    }
}

fn detect_dependency_cycles(steps: &[StepTemplate], errors: &mut ValidationErrors) {
    let step_names: HashSet<String> = steps.iter().map(|s| s.name.clone()).collect();
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for step in steps {
        let name = step.name.clone();
        let deps: Vec<String> = step
            .dependencies
            .as_ref()
            .map(|d| {
                d.iter()
                    .filter_map(|dep| dep.step().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        adj.insert(name, deps);
    }
    // Kahn's algorithm
    let mut in_degree: HashMap<String, usize> = HashMap::new();
    for name in &step_names {
        in_degree.insert(name.clone(), 0);
    }
    for deps in adj.values() {
        for dep in deps {
            if let Some(d) = in_degree.get_mut(dep) {
                *d += 1;
            }
        }
    }
    let mut queue: Vec<String> = in_degree
        .iter()
        .filter(|(_, &d)| d == 0)
        .map(|(n, _)| n.clone())
        .collect();
    let mut visited = 0;
    while let Some(node) = queue.pop() {
        visited += 1;
        if let Some(deps) = adj.get(&node) {
            for dep in deps {
                if let Some(d) = in_degree.get_mut(dep) {
                    *d -= 1;
                    if *d == 0 {
                        queue.push(dep.clone());
                    }
                }
            }
        }
    }
    if visited < step_names.len() {
        errors.add(&[], "step dependencies contain a cycle.");
    }
}

fn validate_task_param_range(
    p: &TaskParameterDefinition,
    path: &[PathElement],
    limits: &super::EffectiveLimits,
    errors: &mut ValidationErrors,
) {
    match p {
        TaskParameterDefinition::INT(tp) => match &tp.range {
            IntRange::List(items) => {
                if items.is_empty() {
                    errors.add(
                        path,
                        format!("INT parameter '{}' range must not be empty.", tp.name),
                    );
                }
                if items.len() > limits.max_task_param_range_len {
                    errors.add(
                        path,
                        format!(
                            "INT parameter '{}' range exceeds {} elements.",
                            tp.name, limits.max_task_param_range_len
                        ),
                    );
                }
            }
            IntRange::Expression(expr) => {
                // Grammar only. `max_task_param_range_len` deliberately does not
                // apply to an expression's expansion — see its doc comment.
                let raw = expr.raw();
                if !raw.contains("{{") {
                    if let Err(e) = raw.parse::<openjd_expr::RangeExpr>() {
                        errors.add(
                            path,
                            format!("INT parameter '{}' range expression error: {e}", tp.name),
                        );
                    }
                }
            }
        },
        TaskParameterDefinition::FLOAT(tp) => match &tp.range {
            FloatRange::List(items) => {
                if items.is_empty() {
                    errors.add(
                        path,
                        format!("FLOAT parameter '{}' range must not be empty.", tp.name),
                    );
                }
                if items.len() > limits.max_task_param_range_len {
                    errors.add(
                        path,
                        format!(
                            "FLOAT parameter '{}' range exceeds {} elements.",
                            tp.name, limits.max_task_param_range_len
                        ),
                    );
                }
            }
            FloatRange::Expression(_) => {}
        },
        TaskParameterDefinition::STRING(tp) => {
            if let StringRange::List(items) = &tp.range {
                if items.is_empty() {
                    errors.add(
                        path,
                        format!("STRING parameter '{}' range must not be empty.", tp.name),
                    );
                }
                if items.len() > limits.max_task_param_range_len {
                    errors.add(
                        path,
                        format!(
                            "STRING parameter '{}' range exceeds {} elements.",
                            tp.name, limits.max_task_param_range_len
                        ),
                    );
                }
            }
        }
        TaskParameterDefinition::PATH(tp) => {
            if let StringRange::List(items) = &tp.range {
                if items.is_empty() {
                    errors.add(
                        path,
                        format!("PATH parameter '{}' range must not be empty.", tp.name),
                    );
                }
                if items.len() > limits.max_task_param_range_len {
                    errors.add(
                        path,
                        format!(
                            "PATH parameter '{}' range exceeds {} elements.",
                            tp.name, limits.max_task_param_range_len
                        ),
                    );
                }
                for (i, item) in items.iter().enumerate() {
                    if item.raw().is_empty() {
                        errors.add(
                            path,
                            format!("PATH parameter '{}' range[{i}] must not be empty.", tp.name),
                        );
                    }
                }
            }
        }
        TaskParameterDefinition::CHUNK_INT(tp) => match &tp.range {
            IntRange::List(items) => {
                if items.is_empty() {
                    errors.add(
                        path,
                        format!(
                            "CHUNK[INT] parameter '{}' range must not be empty.",
                            tp.name
                        ),
                    );
                }
                if items.len() > limits.max_task_param_range_len {
                    errors.add(
                        path,
                        format!(
                            "CHUNK[INT] parameter '{}' range exceeds {} elements.",
                            tp.name, limits.max_task_param_range_len
                        ),
                    );
                }
            }
            IntRange::Expression(expr) => {
                if !expr.raw().contains("{{") {
                    match expr.raw().parse::<openjd_expr::RangeExpr>() {
                        Err(e) => errors.add(
                            path,
                            format!(
                                "CHUNK[INT] parameter '{}' range expression error: {e}",
                                tp.name
                            ),
                        ),
                        // A literal range is checked against the CHUNK[INT]
                        // value bound here, with the template path, as well
                        // as at job creation (which covers resolved ranges).
                        Ok(r) => {
                            if let Some(v) =
                                crate::job::step_param_space::chunk_int_range_expr_value_beyond_bound(&r)
                            {
                                errors.add(
                                    path,
                                    format!(
                                        "CHUNK[INT] parameter '{}' range expression error: {}",
                                        tp.name,
                                        crate::job::step_param_space::chunk_int_value_bound_message(v)
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        },
    }
}
