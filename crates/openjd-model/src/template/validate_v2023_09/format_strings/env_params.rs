// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

use openjd_expr::symbol_table::SymbolTable;
use openjd_expr::types::ExprType;
use openjd_expr::FormatString;

use crate::error::{path_field, path_index, PathElement, ValidationErrors};
use crate::template::expr_field;
use crate::template::*;
use crate::types::ValidationContext;

use super::eval::{add_fs_validation_error, FsEval};
use super::scope::FsCtx;
use super::IndexedJobEnvironments;

/// What each `enableIf` of a Job Template is known to be at template
/// validation (Template Schemas §7.6 rule 5, §3.2.2 item 5): `Some(true)`
/// or `Some(false)` when it is absent (`true`), a boolean scalar, or an
/// expression that evaluates to one with every Job Parameter, `Job.*`,
/// `Step.Name`, and `Env.Param.*` value as `unresolved[T]` of its type
/// ([`expr_field::known_bool`]); `None` when it is not known. Every check
/// before job creation that depends on whether an entry is enabled or an
/// Environment is disabled reads these, so they all agree.
#[derive(Debug, Default)]
pub(crate) struct KnownEnableIfs {
    /// Per `jobEnvironments` entry, in order.
    job_environments: Vec<Option<bool>>,
    /// Per Step, per `dependencies` entry: the entry's `enableIf`,
    /// `Some(true)` for one that is absent or not an `environment:`
    /// entry.
    entries: Vec<Vec<Option<bool>>>,
    /// Per Step, per `stepEnvironments` entry.
    step_environments: Vec<Vec<Option<bool>>>,
}

impl KnownEnableIfs {
    /// The `enableIf` of `jobEnvironments[k]`.
    pub(crate) fn job_environment(&self, k: usize) -> Option<bool> {
        self.job_environments.get(k).copied().unwrap_or(Some(true))
    }

    /// The `enableIf` of `steps[i] -> dependencies[j]`.
    pub(crate) fn entry(&self, i: usize, j: usize) -> Option<bool> {
        self.entries
            .get(i)
            .and_then(|e| e.get(j))
            .copied()
            .unwrap_or(Some(true))
    }

    /// The `enableIf` of `steps[i] -> stepEnvironments[j]`.
    pub(crate) fn step_environment(&self, i: usize, j: usize) -> Option<bool> {
        self.step_environments
            .get(i)
            .and_then(|e| e.get(j))
            .copied()
            .unwrap_or(Some(true))
    }

    /// What `steps[i]`'s first well-formed `environment:` entry naming
    /// `name` is known to be (§3.2 constraint 3 forbids a second; template
    /// validation does not check it).
    pub(crate) fn entry_in_step(&self, i: usize, step: &StepTemplate, name: &str) -> KnownEntry {
        let found = step
            .dependencies
            .iter()
            .flatten()
            .position(|d| d.environment() == Some(name));
        match found {
            None => KnownEntry::Absent,
            Some(j) => KnownEntry::from_known_enable_if(self.entry(i, j)),
        }
    }
}

/// `step`'s template scope as template validation builds it (pass 8,
/// §7.3.2), under `ctx`'s profile and caller budgets, with every Job
/// Parameter, `Job.*` and `Step.Name` value as `unresolved[T]` of its type
/// and each `let` binding evaluated there, so bound to a value whose type
/// is the binding's static type; `None` when a binding failed there (for
/// example under a caller budget lower than the one the template was
/// validated with), so its static type is not known. Job creation reads a
/// stopped Step's binding types from it to evaluate its Step Environments'
/// `enableIf`s once for the Job (§4 item 6: the bindings are
/// `unresolved[T]` of their types).
pub(crate) fn step_template_scope(
    jt: &JobTemplate,
    ctx: &ValidationContext,
    step: &crate::template::StepTemplate,
) -> Option<openjd_expr::SymbolTable> {
    let f = FsCtx::new(ctx, jt.parameter_definitions.as_deref());
    let mut errors = ValidationErrors::default();
    let scope = f.step_let_scope(step, &[], &mut errors);
    errors.is_empty().then_some(scope.symtab)
}

/// [`KnownEnableIfs`] for `jt`, in each `enableIf`'s template-validation
/// scope (§7.3.2): a `jobEnvironments` entry's, the `hostRequirements` scope; an
/// entry's and a Step Environment's, the Step's template scope with its
/// `let` bindings evaluated (a failed binding is `unresolved`).
/// `Job.EnvNames` is `env_names` when it is given, the combined Job's for
/// `check_environment_templates`, else `unresolved`.
pub(crate) fn known_enable_ifs(
    jt: &JobTemplate,
    ctx: &ValidationContext,
    env_names: Option<&openjd_expr::ExprValue>,
) -> KnownEnableIfs {
    let f = FsCtx {
        env_names: env_names.cloned(),
        ..FsCtx::new(ctx, jt.parameter_definitions.as_deref())
    };
    let job_environments = jt
        .job_environments
        .iter()
        .flatten()
        .map(|env| match &env.enable_if {
            None => Some(true),
            Some(field) => {
                expr_field::known_bool(Some(field), &f.env_host_requirements_scope(env), &f.field)
            }
        })
        .collect();
    let mut entries = Vec::with_capacity(jt.steps.len());
    let mut step_environments = Vec::with_capacity(jt.steps.len());
    for step in &jt.steps {
        let has_expression = step
            .dependencies
            .iter()
            .flatten()
            .any(|d| matches!(d.enable_if, Some(ExprField::Expression(_))))
            || step
                .step_environments
                .iter()
                .flatten()
                .any(|e| matches!(e.enable_if, Some(ExprField::Expression(_))));
        // The Step's template scope, built only when an expression needs
        // it. Pass 8 reports its `let` errors.
        let symtab = if has_expression {
            f.step_let_scope(step, &[], &mut ValidationErrors::default())
                .symtab
        } else {
            SymbolTable::new()
        };
        let known = |field: Option<&ExprField>| expr_field::known_bool(field, &symtab, &f.field);
        entries.push(
            step.dependencies
                .iter()
                .flatten()
                .map(|d| {
                    if d.environment().is_some() {
                        known(d.enable_if.as_ref())
                    } else {
                        Some(true)
                    }
                })
                .collect(),
        );
        step_environments.push(
            step.step_environments
                .iter()
                .flatten()
                .map(|e| known(e.enable_if.as_ref()))
                .collect(),
        );
    }
    KnownEnableIfs {
        job_environments,
        entries,
        step_environments,
    }
}

/// What an Environment Template's own `enableIf` is known to be at
/// template validation, in its `hostRequirements` scope (§7.3.2, §7.6
/// rule 5); `Some(true)` when it is absent. `Job.EnvNames` is `env_names`
/// when it is given, as for [`known_enable_ifs`].
pub(crate) fn known_environment_template_enable_if(
    et: &crate::template::EnvironmentTemplate,
    ctx: &ValidationContext,
    env_names: Option<&openjd_expr::ExprValue>,
) -> Option<bool> {
    let env = &et.environment;
    let Some(field) = &env.enable_if else {
        return Some(true);
    };
    let f = FsCtx {
        env_names: env_names.cloned(),
        ..FsCtx::new(ctx, et.parameter_definitions.as_deref())
    };
    expr_field::known_bool(Some(field), &f.env_host_requirements_scope(env), &f.field)
}

/// Pass-8 check of one format-string Environment parameter value against
/// `symtab`: the default scope for a `default`, the entry-value scope for
/// an `environment:` entry value. `param_type` is the parameter's type,
/// whose expression type a single `{{ }}` expression resolves with (§3.2,
/// §4.5 item 1), or `None` when the parameter is not known here.
///
/// An error of a value whose type is known, which job creation can report
/// too, is worded as job creation words it
/// (`create_job::env_params::resolve_format_string`): `could not be
/// resolved as a value of type T: ` and the evaluation error, in place of
/// pass 8's `Failed to parse interpolation expression at [s, e]. `, so one
/// failing value reads the same at both stages. A name that resolves
/// nowhere keeps pass 8's wording: a template with one is rejected here, so
/// job creation never reports it.
///
/// `full` says whether job creation certainly evaluates the value and
/// reports its failures. Where it may not (`false`), an error is reported
/// only when it holds whatever the values not yet known are (§7.6 rule 6):
/// the value is checked as the Expression Language checks a part of an
/// expression that a run may skip, reporting only a name that resolves
/// nowhere and an exceeded budget
/// ([`openjd_expr::ExpressionError::is_independent_of_values`]).
/// The other failures are not reported here (Template Schemas §7.4.2, as
/// the RFC 0011 change to the specification proposes it); job creation
/// reports them where it evaluates the value.
fn validate_env_param_value_fs(
    fs: &FormatString,
    param_type: Option<crate::types::JobParameterType>,
    full: bool,
    symtab: &SymbolTable,
    ev: &FsEval,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    if fs.is_literal() {
        return;
    }
    let target = param_type.map(|t| t.expr_type());
    if let Err(e) = fs.validate_expressions(symtab, &ev.options(target.as_ref())) {
        let reported = full
            || e.expression_error
                .as_deref()
                .is_none_or(openjd_expr::ExpressionError::is_independent_of_values);
        if !reported {
            return;
        }
        let before = errors.len();
        add_fs_validation_error(&e, path, errors);
        let Some(param_type) = param_type else {
            return;
        };
        if e.expression_error
            .as_deref()
            .is_none_or(names_resolve_nowhere)
        {
            return;
        }
        let prefix = format!("{}{}, {}]. ", super::eval::FS_ERROR_PREFIX, e.start, e.end);
        for error in &mut errors.errors[before..] {
            if let Some(rest) = error.message.strip_prefix(&prefix) {
                error.message = format!(
                    "could not be resolved as a value of type {}: {rest}",
                    param_type.as_spec_str()
                );
            }
        }
    }
}

/// Whether `e` is, or contains, a name that resolves nowhere: an undefined
/// symbol, an unknown function, or a member no type has.
fn names_resolve_nowhere(e: &openjd_expr::ExpressionError) -> bool {
    use openjd_expr::ExpressionErrorKind as K;
    matches!(
        e.kind(),
        K::UndefinedVariable { .. } | K::UnknownFunction { .. } | K::UnknownMember { .. }
    ) || e.sub_errors().iter().any(names_resolve_nowhere)
}

/// Pass-8 checks of a Step's format-string `environment:` entry values
/// (`ENV_PARAMS`, §3.2) against `symtab`, the Step's template scope. A
/// value for a `jobEnvironments` entry's parameter has that parameter's type as
/// its target type; one for an external Environment, whose definitions are
/// known only when the Job is created, has none. A value is checked in full
/// where job creation
/// [certainly resolves](super::super::env_params::IndexedJobEnvironment::certainly_resolved) it,
/// and otherwise as one that job creation may not evaluate: for an
/// external Environment, for an entry whose `enableIf` is not known to be
/// `true`, and wherever the Environment may be disabled for the Step and
/// its own `enableIf` does not read the value.
#[allow(clippy::too_many_arguments)]
pub(super) fn validate_env_entry_values(
    f: &FsCtx<'_>,
    job_envs: &IndexedJobEnvironments<'_>,
    step: &StepTemplate,
    step_index: usize,
    known: &KnownEnableIfs,
    symtab: &SymbolTable,
    step_path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let Some(deps) = &step.dependencies else {
        return;
    };
    let deps_path = path_field(step_path, "dependencies");
    for (j, dep) in deps.iter().enumerate() {
        let (Some(env_name), Some(params)) = (dep.environment(), &dep.parameters) else {
            continue;
        };
        let job_env = job_envs.get(env_name);
        let entry = KnownEntry::from_known_enable_if(known.entry(step_index, j));
        let resolved = job_env.map(|e| e.certainly_resolved(entry, Some(&params.0)));
        let params_path = path_field(&path_index(&deps_path, j), "parameters");
        for (key, value) in params.iter() {
            let EnvironmentParameterValue::FormatString(fs) = value else {
                continue;
            };
            let param_type = job_env
                .and_then(|e| e.defs.get(key.as_str()))
                .map(|d| d.job_param_type());
            let full = resolved.as_ref().is_some_and(|r| r(key));
            validate_env_param_value_fs(
                fs,
                param_type,
                full,
                symtab,
                &f.template,
                &path_field(&params_path, key),
                errors,
            );
        }
    }
}

/// Pass-8 check of each `environment:` entry's `enableIf` (`ENV_PARAMS`,
/// §3.2 item 3.2 and constraint 9): an expression field of type
/// `bool` (§7.6), checked against `symtab`, the Step's template scope,
/// which is the scope of a `parameters` value. A scalar must be a boolean,
/// a `null` is an error, and an expression must parse and have a type that
/// fits `bool` (a `bool?` is accepted, its `null` being an error when the
/// Job is created). An `enableIf` on an entry that is not a well-formed
/// `environment:` entry is reported by pass 6 and not checked here.
pub(super) fn validate_enable_if(
    f: &FsCtx<'_>,
    step: &StepTemplate,
    symtab: &SymbolTable,
    step_path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let deps_path = path_field(step_path, "dependencies");
    for (j, dep) in step.dependencies.iter().flatten().enumerate() {
        let (Some(_), Some(enable_if)) = (dep.environment(), &dep.enable_if) else {
            continue;
        };
        if let Err(msg) = expr_field::validate(enable_if, &ExprType::BOOL, symtab, &f.field) {
            errors.add(&path_field(&path_index(&deps_path, j), "enableIf"), msg);
        }
    }
}

/// Pass-8 check of an Environment's own `enableIf` (`ENV_PARAMS`, §4 item
/// 6): an expression field of type `bool` (§7.6), checked
/// against `symtab`, the scope §7.3.2 gives it. For a
/// `jobEnvironments` entry or an Environment Template's `environment` that
/// is its `hostRequirements` scope (§7.3.2); for a `stepEnvironments`
/// entry, the Step's template scope (`RawParam.*`, non-PATH `Param.*`,
/// `Job.Name`, `Job.EnvNames`, `Step.Name`, and the Step's `let`). The
/// caller checks it only in a document that lists `ENV_PARAMS`; pass 11
/// rejects it otherwise.
pub(super) fn validate_env_enable_if(
    f: &FsCtx<'_>,
    env: &Environment,
    symtab: &SymbolTable,
    env_path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let Some(enable_if) = &env.enable_if else {
        return;
    };
    if let Err(msg) = expr_field::validate(enable_if, &ExprType::BOOL, symtab, &f.field) {
        errors.add(&path_field(env_path, "enableIf"), msg);
    }
}

/// Pass-8 checks of the format-string `default`s of an Environment's
/// `envParameterDefinitions` (`ENV_PARAMS`, §4.5 item 1, §7.3.2). A `default` may
/// reference `RawParam.*` and the non-PATH `Param.*` of the same
/// document's top-level `parameterDefinitions`, and `Job.Name`, and nothing
/// else, so it is
/// checked against `default_symtab`, the template-scope table of the
/// document's own parameters with `Job.Name`
/// ([`FsCtx::env_default_scope`]), which the caller builds once per
/// document. A `default` is checked in full when `taken` says that some
/// Step is known to take it, and otherwise as a value that job creation
/// may not evaluate (§4.5 item 2; [`validate_env_param_value_fs`]).
pub(super) fn validate_env_param_defaults(
    env: &Environment,
    taken: &dyn Fn(&str) -> bool,
    default_symtab: &SymbolTable,
    ev: &FsEval,
    env_path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let Some(defs) = &env.env_parameter_definitions else {
        return;
    };
    let defs_path = path_field(env_path, "envParameterDefinitions");
    for (k, def) in defs.iter().enumerate() {
        let Some(EnvironmentParameterValue::FormatString(fs)) = &def.default else {
            continue;
        };
        validate_env_param_value_fs(
            fs,
            Some(def.job_param_type()),
            taken(def.name()),
            default_symtab,
            ev,
            &path_field(&path_index(&defs_path, k), "default"),
            errors,
        );
    }
}
