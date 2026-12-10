// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Each Step's Environments and its effective Environment parameter values
//! (`ENV_PARAMS`, Template Schemas §3.2.2), decided by job creation in the
//! steps of §7.4.1.
//!
//! Job creation keeps one [`StepState`] per Step and takes the steps in
//! order, each a function named after it: [`step2_entry_enable_ifs`],
//! [`step3_resolve_entries`], [`step4_environment_set`], then, for a Step
//! with no error from those, [`step5_effective_values`] and
//! [`step7_value_checks`]. Each Job Environment, in the Job's Environment
//! order ([`Environments`]), is a [`DeclaringEnvironment`], whose values
//! convert and are checked the same way (§4.5). See
//! `specs/model/job-creation.md`, "Environments and their values
//! (ENV_PARAMS)".

use std::cell::{Cell, OnceCell};
use std::collections::{BTreeMap, HashMap, HashSet};

use openjd_expr::path_mapping::PathFormat;
use openjd_expr::{ExprType, ExprValue, FormatStringOptions, SymbolTable};

use crate::error::{path_field, path_index, PathElement, ValidationErrors};
use crate::format_string::FormatString;
use crate::job;
use crate::template::expr_field::{self, ExprField, ExprFieldEval};
use crate::template::validate_v2023_09::env_params::{
    self as tv, always_entry_disabled_message, EVERY_JOB_ENVIRONMENT,
};
use crate::template::{
    self, DisabledEntryEffect, EnvironmentParameterDefinition, EnvironmentParameterValue,
    KnownApplicability, KnownEntry,
};
use crate::types::{JobParameterType, ValidationContext};

use super::parameters::coerce_from_str;
use super::staged::{Stage, StagedErrors, NO_SINGLE_INDEX};
use super::{EvalBudgets, Submission};
use crate::job::{EnvironmentStatus, OptionalEntryNotFound};

/// The values one `environment:` entry supplies to one Environment.
pub(crate) struct Supplied<'s> {
    /// The name of the Step whose entry it is, which the constraint 5
    /// messages name first.
    pub(crate) step: &'s str,
    /// The entry's `parameters`, by name; empty for an entry without them.
    pub(crate) params: &'s BTreeMap<String, EnvironmentParameterValue>,
    /// The scope its format strings resolve in (§3.2 bullet 2).
    pub(crate) symtab: &'s SymbolTable,
    /// The entry's full path, `steps[i] -> dependencies[j]`.
    pub(crate) entry_path: Vec<PathElement>,
}

/// One Job Environment, set up for deciding which Steps' Sessions enter
/// it and for computing each Step's effective values for it.
pub(crate) struct DeclaringEnvironment<'a> {
    /// The Environment.
    pub(crate) env: &'a template::Environment,
    /// The Environment's `name`.
    pub(crate) name: &'a str,
    /// How messages name the Environment: `'Name'`.
    pub(crate) label: String,
    /// Whether the Job Template lists `ENV_PARAMS`. Without it the
    /// Environment behaves as `activation: ALWAYS`, and a disabled entry for
    /// it has no effect (§4 item 4, §7.4.1 step 4); only a template built or
    /// edited in code has such an entry.
    lists_env_params: bool,
    /// The definitions, each with its index in `envParameterDefinitions`,
    /// less any whose name an earlier one has.
    defs: Vec<(usize, &'a EnvironmentParameterDefinition)>,
    /// The full path of the Environment.
    env_path: Vec<PathElement>,
    /// Each definition's resolved `default`, resolved on first use.
    defaults: Vec<OnceCell<DefaultOutcome>>,
    /// The declared names in written order.
    names: Vec<&'a str>,
    /// The same names, for constraint 5's lookup of each supplied key, so
    /// an entry costs O(its keys), not O(keys times definitions).
    declared: HashSet<&'a str>,
    /// The constraint 5 message's capped list of declared names, built on
    /// first use.
    declared_list: OnceCell<String>,
}

/// A resolved `default` (§4.5 item 1): the value converted to the
/// parameter's type, if it converts, and the errors of the checks it
/// failed, reported once, by the first Step that takes it (or, for a
/// literal, when the Environment is set up, §4.5 item 2).
struct DefaultOutcome {
    value: Option<ExprValue>,
    errors: Vec<crate::error::ValidationError>,
    reported: Cell<bool>,
}

/// One value check of [`PendingValues`], reported at §7.4.1 step 7.
enum Deferred {
    /// An error of a supplied value.
    Error(crate::error::ValidationError),
    /// The failed checks of definition `k`'s resolved `default`.
    Default(usize),
}

/// One Step's effective values for one Environment (§3.2.2), computed at
/// §7.4.1 step 5, whose value checks step 7 reports.
pub(crate) struct PendingValues<'a> {
    /// The values, when every parameter has one and every check passed.
    values: Option<job::EnvironmentParameterValues>,
    /// The value checks' errors (step 7).
    deferred: Vec<Deferred>,
    /// The parameters with neither a supplied value nor a `default`
    /// (constraint 7), reported at step 5.
    pub(crate) missing: Vec<&'a str>,
}

impl<'a> DeclaringEnvironment<'a> {
    /// Set up `env`, whose path is `env_path`, of a Job Template that lists
    /// `ENV_PARAMS` exactly when `lists_env_params`. A duplicated parameter
    /// name is a template-validation error, reachable only by editing a
    /// decoded template; its first definition is used, as template
    /// validation types it, and [`check_definitions`](Self::check_definitions)
    /// reports each later one.
    pub(crate) fn new(
        env: &'a template::Environment,
        env_path: &[PathElement],
        lists_env_params: bool,
    ) -> Self {
        let all = env.env_parameter_definitions.as_deref().unwrap_or(&[]);
        let mut declared = HashSet::with_capacity(all.len());
        let defs: Vec<_> = all
            .iter()
            .enumerate()
            .filter(|(_, def)| declared.insert(def.name()))
            .collect();
        Self {
            env,
            name: &env.name,
            label: format!("'{}'", env.name),
            lists_env_params,
            defaults: (0..defs.len()).map(|_| OnceCell::new()).collect(),
            names: defs.iter().map(|(_, def)| def.name()).collect(),
            defs,
            env_path: env_path.to_vec(),
            declared,
            declared_list: OnceCell::new(),
        }
    }

    /// Whether the Environment applies to a Step whose entry for it is
    /// `entry` ([`template::Environment::applies`]).
    pub(crate) fn applies(&self, entry: KnownEntry) -> KnownApplicability {
        self.env.applies(self.lists_env_params, entry)
    }

    /// What a Step's disabled entry naming the Environment does
    /// ([`template::Environment::disabled_entry_effect`]).
    pub(crate) fn disabled_entry_effect(&self) -> DisabledEntryEffect {
        self.env.disabled_entry_effect(self.lists_env_params)
    }

    /// True when the Environment declares parameters, so every Step that
    /// enters it gets effective values for it.
    pub(crate) fn declares_parameters(&self) -> bool {
        !self.defs.is_empty()
    }

    /// The checks of the definitions themselves, in written order: §4.5
    /// item 2, every literal `default` checked now, so a literal that fails
    /// a check is an error even when every Step supplies the parameter, or
    /// no Step enters the Environment (the check is of the definition, not
    /// of a Step's effective value); and a definition whose name an earlier
    /// one has (§4.5, reachable only by editing a decoded template), which
    /// would otherwise be ignored, at its path with the message template
    /// validation gives it (`validate_parameter_definitions` in
    /// `validate_v2023_09/helpers.rs`), its literal `default` still checked
    /// against its own definition, as there.
    pub(crate) fn check_definitions(
        &self,
        default_symtab: &SymbolTable,
        budgets: EvalBudgets,
        errors: &mut ValidationErrors,
    ) {
        let all = self.env.env_parameter_definitions.as_deref().unwrap_or(&[]);
        let mut kept = self
            .defs
            .iter()
            .map(|(index, _)| *index)
            .enumerate()
            .peekable();
        let defs_path = path_field(&self.env_path, "envParameterDefinitions");
        for (index, def) in all.iter().enumerate() {
            let Some((k, _)) = kept.next_if(|(_, i)| *i == index) else {
                let def_path = path_index(&defs_path, index);
                errors.add(
                    &def_path,
                    format!("duplicate parameter name: '{}'", def.name()),
                );
                if let Some(EnvironmentParameterValue::Literal(lit)) = &def.default {
                    tv::convert_and_check_literal_value(
                        def,
                        lit,
                        &path_field(&def_path, "default"),
                        errors,
                    );
                }
                continue;
            };
            if matches!(def.default, Some(EnvironmentParameterValue::Literal(_))) {
                let outcome = self.default_outcome(k, default_symtab, budgets);
                if !outcome.reported.replace(true) {
                    errors.errors.extend(outcome.errors.iter().cloned());
                }
            }
        }
    }

    /// The resolved `default` of definition `k`, which has one, resolving
    /// it on first use. Its errors are not reported here.
    fn default_outcome(
        &self,
        k: usize,
        default_symtab: &SymbolTable,
        budgets: EvalBudgets,
    ) -> &DefaultOutcome {
        self.defaults[k].get_or_init(|| {
            let (index, def) = self.defs[k];
            let path = path_field(
                &path_index(
                    &path_field(&self.env_path, "envParameterDefinitions"),
                    index,
                ),
                "default",
            );
            let mut scratch = ValidationErrors::default();
            let value = def.default.as_ref().and_then(|default| {
                resolve_value(def, default, default_symtab, budgets, &path, &mut scratch)
            });
            DefaultOutcome {
                value,
                errors: scratch.errors,
                reported: Cell::new(false),
            }
        })
    }

    /// The effective values of this Environment for a Step (§3.2.2), which
    /// supplies `supplied` when it has an enabled `environment:` entry
    /// naming this Environment. Every value and `default` is resolved, in
    /// its scope (`default_symtab` for a `default`, §4.5 item 1).
    ///
    /// Reports into `errors` at once every key the Environment does not
    /// declare (constraint 5). The parameters it lacks (constraint 7) are
    /// kept in [`PendingValues::missing`], for the caller's constraint 7
    /// error. The value checks (constraint 6, §4.5 item 3) are kept in the
    /// result, for [`commit_values`](Self::commit_values) to report.
    pub(crate) fn values_for_step(
        &self,
        supplied: Option<&Supplied<'_>>,
        default_symtab: &SymbolTable,
        budgets: EvalBudgets,
        errors: &mut ValidationErrors,
    ) -> PendingValues<'a> {
        let mut pending = PendingValues {
            values: None,
            deferred: Vec::new(),
            missing: Vec::new(),
        };
        let mut table = SymbolTable::new();
        let mut complete = true;

        if let Some(s) = supplied {
            self.check_supplied_keys(s, errors);
        }
        for (k, &(_, def)) in self.defs.iter().enumerate() {
            let given = supplied.and_then(|s| s.params.get(def.name()).map(|v| (s, v)));
            // The value, and whether it met every check.
            let (value, ok) = match given {
                Some((s, value)) => {
                    let path = path_field(&path_field(&s.entry_path, "parameters"), def.name());
                    let mut scratch = ValidationErrors::default();
                    let v = resolve_value(def, value, s.symtab, budgets, &path, &mut scratch);
                    let ok = scratch.is_empty();
                    pending
                        .deferred
                        .extend(scratch.errors.into_iter().map(Deferred::Error));
                    (v, ok)
                }
                None if def.default.is_none() => {
                    pending.missing.push(def.name());
                    (None, false)
                }
                None => {
                    let outcome = self.default_outcome(k, default_symtab, budgets);
                    let ok = outcome.errors.is_empty();
                    if !ok {
                        pending.deferred.push(Deferred::Default(k));
                    }
                    (outcome.value.clone(), ok)
                }
            };
            match (value, ok) {
                // A definition's name is an `<Identifier>`, so `set`
                // cannot fail on it.
                (Some(v), true) => {
                    let v = to_transport(def.job_param_type(), v);
                    if table.set(def.name(), v).is_err() {
                        complete = false;
                    }
                }
                _ => complete = false,
            }
        }
        pending.values =
            (complete && self.declares_parameters()).then(|| job::EnvironmentParameterValues {
                document: job::Document::JobTemplate,
                environment: self.name.to_string(),
                values: openjd_expr::SerializedSymbolTable::from_symtab(&table),
            });
        pending
    }

    /// Report the value checks of `pending`, for the Step named
    /// `step_name`, and return its values (`None` when a parameter has no
    /// value or a check failed). A failed resolved `default` is reported
    /// once, naming the first Step that reports it. The parameters it lacks
    /// (constraint 7) are the caller's to report, from
    /// [`PendingValues::missing`], before this is called.
    pub(crate) fn commit_values(
        &self,
        pending: PendingValues<'a>,
        step_name: &str,
        errors: &mut ValidationErrors,
    ) -> Option<job::EnvironmentParameterValues> {
        for d in pending.deferred {
            match d {
                Deferred::Error(e) => errors.errors.push(e),
                Deferred::Default(k) => {
                    let Some(outcome) = self.defaults[k].get() else {
                        continue;
                    };
                    if outcome.reported.replace(true) {
                        continue;
                    }
                    for e in &outcome.errors {
                        let mut e = e.clone();
                        e.message = format!(
                            "for Step '{step_name}', which does not supply this parameter: {}",
                            e.message
                        );
                        errors.errors.push(e);
                    }
                }
            }
        }
        pending.values
    }

    /// Constraint 5: every supplied key names a declared parameter. An
    /// Environment that declares none rejects any key, with one error. As
    /// at template validation, only an entry's first undeclared key lists
    /// the declared names, and every list is capped ([`capped_name_list`]),
    /// so messages stay short however long the names are.
    ///
    /// [`capped_name_list`]: crate::template::validate_v2023_09::helpers::capped_name_list
    fn check_supplied_keys(&self, s: &Supplied<'_>, errors: &mut ValidationErrors) {
        let mut keys = tv::SuppliedKeys::new(
            s.step,
            &self.label,
            &self.names,
            &self.declared_list,
            path_field(&s.entry_path, "parameters"),
        );
        if keys.report_if_none_declared(s.params.keys().map(String::as_str), errors) {
            return;
        }
        for key in s.params.keys() {
            if !self.declared.contains(key.as_str()) {
                keys.report_undeclared(key, errors);
            }
        }
    }
}

/// Report, at `step_path`, the parameters without a `default` that the Step
/// named `step` does not supply (constraint 7): one error for the
/// Environments `why` names, with the list capped as template validation
/// caps it ([`tv::missing_parameters_message`]). `missing` holds each
/// Environment's label with its missing names; `why` says which
/// Environments apply to the Step, and cites the rule. No group gets the
/// disabled-entry note: a disabled entry for an Environment with
/// parameters that applies to the Step is one for an `ALWAYS` one, which
/// stops the Step at step 4.
pub(crate) fn report_missing_parameters(
    step_path: &[PathElement],
    step: &str,
    missing: &[(String, Vec<&str>)],
    why: &str,
    errors: &mut ValidationErrors,
) {
    if missing.iter().all(|(_, names)| names.is_empty()) {
        return;
    }
    errors.add(
        step_path,
        tv::missing_parameters_message(step, missing, why, &HashSet::new()),
    );
}

/// Convert one written value (a `default` or an entry value) to the
/// parameter's type and check it, reporting every failure at `path`.
/// Returns the value in Job Parameter form (a string for PATH, a list of
/// strings for LIST[PATH]) when it converts to the parameter's type, even
/// when it breaks a constraint (reported); `None` when it does not
/// convert. A PATH or
/// LIST[PATH] value is used as given (§4.5 item 3): only its constraints
/// are checked.
fn resolve_value(
    def: &EnvironmentParameterDefinition,
    value: &EnvironmentParameterValue,
    symtab: &SymbolTable,
    budgets: EvalBudgets,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) -> Option<ExprValue> {
    let fs = match value {
        // The template-validation check: the Job Parameter `default`
        // decoder of the type, list elements that are not format strings,
        // and the definition's constraints, checked as written.
        EnvironmentParameterValue::Literal(lit) => {
            return tv::convert_and_check_literal_value(def, lit, path, errors).0;
        }
        EnvironmentParameterValue::FormatString(fs) => fs,
    };
    let (value, text) =
        resolve_format_string(def.job_param_type(), fs, symtab, budgets, path, errors)?;
    // The constraints see the value that is stored, so every effective
    // value satisfies its definition (§4.5 item 2). A RANGE_EXPR with a
    // written string is checked as that string, which for an Environment
    // parameter checks both it and its canonical form
    // (`check_value_constraints` passes `AsWrittenAndCanonical`). It also
    // applies the length limit of §4.5 item 5.
    let checked = text.map_or_else(|| value.clone(), ExprValue::String);
    if let Err(e) = def.check_value_constraints(&checked) {
        errors.add(path, e);
    }
    Some(value)
}

/// Resolve a format-string value of type `pt` in `symtab` and convert it,
/// reporting a failure at `path`. Returns the value in Job Parameter form,
/// with, for RANGE_EXPR, the value as written, which its length
/// constraints check besides its canonical form (§4.5 item 4): the
/// resolved string, or a single `{{ }}` expression's string result (`None`
/// for one whose result is a `range_expr`, which has only its canonical
/// form, and for every other type).
///
/// Format strings are TEMPLATE-scope fields, resolved at Job creation
/// (§7.3.2, §7.4), so they evaluate with POSIX semantics, as every other
/// job-creation field does (Expression Language §1.2.1): path operations
/// (`path(RawParam.Dir) / 'sub'`) use POSIX rules on every host.
fn resolve_format_string(
    pt: JobParameterType,
    fs: &FormatString,
    symtab: &SymbolTable,
    budgets: EvalBudgets,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) -> Option<(ExprValue, Option<String>)> {
    let before = errors.len();
    tv::check_list_format_string(pt, fs, path, errors);
    if errors.len() > before {
        return None;
    }
    let opts = budgets.fs_options();
    let resolved = if fs.segment_count() == 1 {
        resolve_single_expression(pt, fs, symtab, &opts)
    } else {
        fs.resolve_string_with(symtab, &opts)
            .map_err(|e| e.to_string())
            .and_then(|s| {
                let value = coerce_from_str(&s, pt)?;
                Ok((value, (pt == JobParameterType::RangeExpr).then_some(s)))
            })
    };
    resolved
        .map_err(|e| {
            errors.add(
                path,
                format!(
                    "could not be resolved as a value of type {}: {e}",
                    pt.as_spec_str()
                ),
            );
        })
        .ok()
}

/// A single `{{ }}` expression of type `pt`, as [`resolve_format_string`]
/// returns it. It evaluates with the parameter's type as its target type
/// (INT, FLOAT, BOOL, RANGE_EXPR, ... convert as
/// `coerce_to_job_parameter_type` converts the result). For PATH and
/// LIST[PATH] a `string` result converts to a POSIX `path`, which keeps
/// its text unchanged, so the value is the string as written:
/// `{{RawParam.Dir}}` with `C:\x` stays `C:\x`, as the literal and any
/// multi-segment format string give it.
fn resolve_single_expression(
    pt: JobParameterType,
    fs: &FormatString,
    symtab: &SymbolTable,
    opts: &FormatStringOptions<'_>,
) -> Result<(ExprValue, Option<String>), String> {
    let target = pt.expr_type();
    let resolved = fs
        .resolve_with(symtab, &opts.clone().with_target_type(&target))
        .map_err(|e| e.to_string())?;
    let value = super::parameters::coerce_to_job_parameter_type(&paths_to_strings(resolved), pt)?;
    // The canonical form of a computed range_expr must be a valid
    // <IntRangeExpr>; an empty range_expr (a slice of nothing, for
    // example) is not.
    if let ExprValue::RangeExpr(r) = &value {
        coerce_from_str(&r.to_string(), pt)?;
    }
    // The target type converts a string result to a `range_expr`, so the
    // string the expression wrote is read by evaluating it again with no
    // target type. Only a string result has a spelling to check (§4.5 item
    // 4); a `range_expr` result has only its canonical form.
    let text = match pt {
        JobParameterType::RangeExpr => match fs.resolve_with(symtab, opts) {
            Ok(ExprValue::String(s)) => Some(s),
            // Any other result, a `range_expr` included, has no spelling
            // to check. The expression already evaluated with the target
            // type under the same budgets, so a failure here leaves the
            // value checked in canonical form only; no input is known to
            // make it fail.
            _ => None,
        },
        _ => None,
    };
    Ok((value, text))
}

/// A `path` result converted to its Job Parameter form (a string), and a
/// `list[path]` to a list of strings; any other value unchanged.
fn paths_to_strings(v: ExprValue) -> ExprValue {
    match v {
        ExprValue::Path { value, .. } => ExprValue::String(value),
        ExprValue::ListPath(items, _, _) => {
            ExprValue::make_list(
                items.into_iter().map(ExprValue::String).collect(),
                ExprType::STRING,
            )
            // A list of strings is always constructible.
            .unwrap_or(ExprValue::Null)
        }
        other => other,
    }
}

/// The transport form of a checked value: PATH as a `path`, LIST[PATH] as
/// a `list[path]`, so the stored type is the parameter's own. The strings
/// are kept (POSIX construction does not rewrite separators). A RANGE_EXPR
/// keeps its `range_expr`, which a symbol table serializes in canonical
/// form.
fn to_transport(pt: JobParameterType, v: ExprValue) -> ExprValue {
    match (pt, v) {
        (JobParameterType::Path, ExprValue::String(s)) => ExprValue::new_path(s, PathFormat::Posix),
        (JobParameterType::ListPath, ExprValue::ListString(items, _)) => ExprValue::make_list(
            items
                .into_iter()
                .map(|s| ExprValue::new_path(s, PathFormat::Posix))
                .collect(),
            ExprType::PATH,
        )
        // A list of paths is always constructible.
        .unwrap_or(ExprValue::Null),
        (_, v) => v,
    }
}

/// The value of an `enableIf` (an expression field of type `bool`, §7.6)
/// at `owner_path -> enableIf`, resolved in `symtab` with the profile and
/// library of the Step's template scope: `true` when it is absent. `None`
/// after reporting a value that fails to evaluate or does not resolve to
/// `true` or `false` (`null` included).
fn resolve_enable_if(
    field: Option<&ExprField>,
    symtab: &SymbolTable,
    ctx: &ValidationContext,
    owner_path: &[PathElement],
    errors: &mut ValidationErrors,
) -> Option<bool> {
    let Some(field) = field else {
        return Some(true);
    };
    // The evaluator pass 8 checked the field with: the Step's template
    // scope, with POSIX paths (not host context).
    let ev = ExprFieldEval::for_template_scope(ctx);
    match expr_field::resolve(field, &ExprType::BOOL, symtab, &ev) {
        Ok(ExprValue::Bool(b)) => Some(b),
        // `resolve` returns only values that fit `bool`.
        Ok(other) => unreachable!("an expression field of type bool resolved to {other:?}"),
        Err(msg) => {
            errors.add(&path_field(owner_path, "enableIf"), msg);
            None
        }
    }
}

/// The Job Environments, in the Job's Environment order (§1.1 item 7),
/// with the names an `environment:` entry can refer to (§3.2 item 3). An index
/// into them is an index into [`Submission::candidates`].
pub(crate) struct Environments<'a> {
    /// One per `jobEnvironments` entry, in written order.
    pub(crate) job: Vec<DeclaringEnvironment<'a>>,
    /// Each name's first `jobEnvironments` entry.
    names: HashMap<&'a str, usize>,
}

impl<'a> Environments<'a> {
    /// How many there are.
    pub(crate) fn len(&self) -> usize {
        self.job.len()
    }

    /// Environment `c`.
    pub(crate) fn get(&self, c: usize) -> &DeclaringEnvironment<'a> {
        &self.job[c]
    }

    /// The Environment an entry naming `name` refers to: the first
    /// `jobEnvironments` entry of that name (§3.2 item 3), or none
    /// (§3.2.1 item 2).
    fn resolve(&self, name: &str) -> Option<usize> {
        self.names.get(name).copied()
    }

    /// The Environment an entry naming Environment `c` reaches: `c`
    /// itself, except for a `jobEnvironments` entry whose name an earlier
    /// one has (a template-validation error), which an entry reaches only
    /// as the first, and which gets no values of its own.
    pub(crate) fn reached_environment(&self, c: usize) -> usize {
        self.resolve(self.get(c).name).unwrap_or(c)
    }
}

/// The Environments of `sub`, one [`DeclaringEnvironment`] per
/// `jobEnvironments` entry, with their definitions checked into `errors`
/// ([`DeclaringEnvironment::check_definitions`]).
///
/// A `jobEnvironments` entry whose name an earlier one has is a
/// template-validation error, reachable only by editing a decoded template.
/// It follows the first (see [`Environments::reached_environment`]), so its
/// own `envParameterDefinitions` would be ignored: one that declares any is
/// reported here, at its path, with the message template validation gives
/// it (`validate_v2023_09/structure.rs`), and its literal `default`s and
/// duplicated parameter names are checked as every other Job Environment's
/// are ([`DeclaringEnvironment::check_definitions`]), in the Job's
/// Environment order.
pub(crate) fn job_environments<'a>(
    sub: &Submission<'a>,
    errors: &mut ValidationErrors,
) -> Environments<'a> {
    let lists_env_params = sub
        .job_template
        .profile()
        .has_extension(crate::types::ModelExtension::EnvParams);
    let job: Vec<_> = sub
        .candidates
        .iter()
        .map(|c| DeclaringEnvironment::new(c.environment, &c.path, lists_env_params))
        .collect();
    // A duplicated name (a template-validation error) keeps the first.
    let mut names = HashMap::new();
    for (c, de) in job.iter().enumerate() {
        names.entry(de.name).or_insert(c);
    }
    for (c, de) in job.iter().enumerate() {
        if names.get(de.name) != Some(&c) && de.declares_parameters() {
            errors.add(
                &de.env_path,
                format!("duplicate environment name: '{}'", de.name),
            );
        }
        de.check_definitions(&sub.default_symtab, sub.budgets, errors);
    }
    Environments { job, names }
}

/// What job creation has decided about one Step's Environments so far.
pub(crate) struct StepState<'a> {
    /// The Step's index.
    pub(crate) index: usize,
    pub(crate) template: &'a template::StepTemplate,
    /// `steps[i]`.
    pub(crate) path: Vec<PathElement>,
    /// The Step's full template scope (`Param.*` other than PATH,
    /// `RawParam.*`, `Job.Name`, `Job.EnvNames`, `Step.Name`, and the
    /// Step's `let` bindings), the scope of an entry's `enableIf` and of
    /// its format-string values (§7.3.2). They resolve in it with POSIX
    /// paths: they are TEMPLATE-scope fields, not host context (Expression
    /// Language §1.2.1, §7.6).
    pub(crate) symtab: SymbolTable,
    /// The Step's `environment:` entries, in `dependencies` order, without
    /// a duplicate (step 2).
    entries: Vec<Entry<'a>>,
    /// Per Job Environment ([`Environments`]).
    pub(crate) envs: Vec<EnvState<'a>>,
    /// Its enabled `required: false` entries that named no Environment
    /// (step 3).
    pub(crate) not_found: Vec<OptionalEntryNotFound>,
    /// Whether it has an error from steps 2–4, so that it has no fixed set
    /// of Environments and steps 5–7 are not taken for it.
    pub(crate) stopped: bool,
}

/// One `environment:` entry of a Step.
struct Entry<'a> {
    /// Its index in the Step's `dependencies`.
    index: usize,
    dep: &'a template::StepDependency,
    /// The Environment name it gives.
    name: &'a str,
    /// Its full path.
    path: Vec<PathElement>,
    /// Its `enableIf` (step 2); `None` when that failed (reported), which
    /// stops the Step.
    enabled: Option<bool>,
    /// The Job Environment its name refers to (step 3), if any.
    target: Option<usize>,
}

/// One Step's decisions about one Job Environment.
#[derive(Default)]
pub(crate) struct EnvState<'a> {
    /// `None` when the Step does not consider it, else whether its
    /// Sessions enter it, or why not (step 4).
    pub(crate) status: Option<EnvironmentStatus>,
    /// The Step's effective values for it, not yet checked (step 5).
    pending: Option<PendingValues<'a>>,
    /// The Step's checked values for it (step 7).
    pub(crate) values: Option<job::EnvironmentParameterValues>,
}

impl<'a> StepState<'a> {
    /// Step `index` of `sub`, whose template scope is `symtab`, before any
    /// §7.4.1 step.
    pub(crate) fn new(
        sub: &Submission<'_>,
        index: usize,
        template: &'a template::StepTemplate,
        symtab: SymbolTable,
    ) -> Self {
        Self {
            index,
            template,
            path: path_index(&path_field(&[], "steps"), index),
            symtab,
            entries: Vec::new(),
            envs: (0..sub.candidates.len())
                .map(|_| EnvState::default())
                .collect(),
            not_found: Vec::new(),
            stopped: false,
        }
    }

    /// Whether the Step's Sessions enter Job Environment `c`: never for a
    /// [`stopped`](Self::stopped) Step.
    pub(crate) fn enters(&self, c: usize) -> bool {
        !self.stopped && self.envs[c].status == Some(EnvironmentStatus::Entered)
    }

    /// What the Step's enabled entry for Job Environment `c` supplies, if
    /// it has one; `none` stands in for an entry without `parameters`.
    fn supplied<'s>(
        &'s self,
        c: usize,
        none: &'s BTreeMap<String, EnvironmentParameterValue>,
    ) -> Option<Supplied<'s>> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.enabled == Some(true) && e.target == Some(c))?;
        let params = match &entry.dep.parameters {
            Some(p) => &p.0,
            None => none,
        };
        Some(Supplied {
            step: &self.template.name,
            params,
            symtab: &self.symtab,
            entry_path: entry.path.clone(),
        })
    }
}

/// §7.4.1 step 2: each `environment:` entry's `enableIf` (§3.2 item 3.2).
///
/// It resolves in the Step's template scope. A duplicate entry is §3.2
/// constraint 3, which template validation checks; it is checked again
/// for a template edited after decoding, so a second entry is not silently
/// ignored.
pub(crate) fn step2_entry_enable_ifs(
    sub: &Submission<'_>,
    state: &mut StepState<'_>,
    staged: &mut StagedErrors,
) {
    let deps_path = path_field(&state.path, "dependencies");
    let mut seen = HashSet::new();
    let st = state.template;
    for (j, dep) in st.dependencies.iter().flatten().enumerate() {
        let Some(name) = dep.environment() else {
            continue;
        };
        let path = path_index(&deps_path, j);
        let errors = staged.at(Stage::Step2, state.index, j);
        if !seen.insert(name) {
            errors.add(
                &path_field(&path, "environment"),
                format!("duplicate environment dependency '{name}'."),
            );
            continue;
        }
        let enabled = resolve_enable_if(
            dep.enable_if.as_ref(),
            &state.symtab,
            sub.ctx,
            &path,
            errors,
        );
        state.entries.push(Entry {
            index: j,
            dep,
            name,
            path,
            enabled,
            target: None,
        });
    }
}

/// §7.4.1 step 3: each entry's name resolved against the Job Environments
/// (§3.2 item 3, §3.2.1 item 2).
///
/// For an enabled entry, a required one that resolves to nothing is an
/// error, and an optional one has no effect (§3.2.1 item 2): the Step's
/// statuses record it ([`job::StepEnvironmentStatuses::optional_entries_not_found`]).
/// An enabled entry's `parameters` are checked at step 5 whatever
/// `required` says, so one for an Environment that declares none is an
/// error (§3.2 constraint 5). A disabled entry supplies nothing, so it is
/// resolved only to learn what it may mean (step 4): one that resolves to
/// nothing has no effect, whatever `required` says.
pub(crate) fn step3_resolve_entries(
    envs: &Environments<'_>,
    state: &mut StepState<'_>,
    staged: &mut StagedErrors,
) {
    for e in &mut state.entries {
        e.target = envs.resolve(e.name);
        if e.enabled != Some(true) || e.target.is_some() {
            continue;
        }
        if e.dep.is_required() {
            staged.at(Stage::Step3, state.index, e.index).add(
                &path_field(&e.path, "environment"),
                format!(
                    "names Environment '{}', which is not a jobEnvironments entry of the Job \
                     Template, and no Environment Template is attached. The entry is required; \
                     set 'required: false' if the Step can run without the Environment \
                     (Template Schemas §3.2.1 item 2).",
                    e.name
                ),
            );
        } else {
            // It has no effect (§3.2.1 item 2); the Step's statuses record it.
            state.not_found.push(OptionalEntryNotFound {
                step_template_dependency_index: e.index,
                environment: e.name.to_string(),
            });
        }
    }
}

/// §7.4.1 step 4: the Step's set of Environments (§4 item 4, §3.2 item 3.2).
///
/// Its Sessions would enter every Environment with `activation: ALWAYS`,
/// every `BY_DEFAULT` one that no disabled entry declines, and every
/// `ON_REQUEST` one an enabled entry requests; then the Step's
/// `stepEnvironments`. A disabled entry for an
/// `ALWAYS` one is an error naming the Step and the Environment, at the
/// entry's `enableIf`.
pub(crate) fn step4_environment_set(
    envs: &Environments<'_>,
    state: &mut StepState<'_>,
    staged: &mut StagedErrors,
) {
    // Per Environment: whether an entry disables it, requests it, or has
    // an `enableIf` that failed (reported at step 2, which stops the Step).
    let mut entry = vec![(false, false, false); envs.len()];
    for e in &state.entries {
        let Some(c) = e.target else {
            continue;
        };
        match e.enabled {
            Some(true) => entry[c].1 = true,
            None => entry[c].2 = true,
            Some(false) => {
                entry[c].0 = true;
                let de = envs.get(c);
                if de.disabled_entry_effect() == DisabledEntryEffect::Error {
                    staged.at(Stage::Step4, state.index, e.index).add(
                        &path_field(&e.path, "enableIf"),
                        always_entry_disabled_message(&state.template.name, &de.label),
                    );
                }
            }
        }
    }
    for (c, env) in state.envs.iter_mut().enumerate() {
        let de = envs.get(c);
        let (disabled, requested, failed) = entry[envs.reached_environment(c)];
        env.status = match de.applies(KnownEntry::from_entry_flags(disabled, requested, failed)) {
            KnownApplicability::Applies => Some(EnvironmentStatus::Entered),
            // Only an entry whose `enableIf` failed, which stops the Step,
            // so its set is never used.
            KnownApplicability::NotKnown => None,
            // Only a disabled entry leaves a Step's Sessions out of a
            // `BY_DEFAULT` one.
            KnownApplicability::DoesNotApply => (de.disabled_entry_effect()
                == DisabledEntryEffect::Declines)
                .then_some(EnvironmentStatus::Declined),
        };
    }
}

/// §7.4.1 step 5: the Step's effective values (§3.2.2), constraints 5 and 7.
///
/// They are computed for each Environment in the Step's set, with
/// constraint 5 (an entry's keys) and constraint 7 (every parameter without
/// a `default` supplied). One error lists the missing parameters, filed
/// under the first Environment it lists.
pub(crate) fn step5_effective_values<'a>(
    sub: &Submission<'_>,
    envs: &Environments<'a>,
    state: &mut StepState<'a>,
    staged: &mut StagedErrors,
) {
    let none = BTreeMap::new();
    let mut missing = Vec::new();
    let mut first = None;
    for c in 0..envs.len() {
        // A Job Environment whose name an earlier one has gets no values
        // of its own.
        if state.envs[c].status != Some(EnvironmentStatus::Entered)
            || envs.reached_environment(c) != c
        {
            continue;
        }
        let de = envs.get(c);
        let pending = de.values_for_step(
            state.supplied(c, &none).as_ref(),
            &sub.default_symtab,
            sub.budgets,
            staged.at(Stage::Step5, state.index, c),
        );
        if !pending.missing.is_empty() {
            missing.push((de.label.clone(), pending.missing.clone()));
            first.get_or_insert(c);
        }
        state.envs[c].pending = Some(pending);
    }
    report_missing_parameters(
        &state.path,
        &state.template.name,
        &missing,
        EVERY_JOB_ENVIRONMENT,
        staged.at(Stage::Step5, state.index, first.unwrap_or(NO_SINGLE_INDEX)),
    );
}

/// §7.4.1 step 7: the value checks (§3.2 constraint 6).
///
/// They are made for each Environment with values from step 5, whose
/// values the Step keeps when they pass.
pub(crate) fn step7_value_checks<'a>(
    envs: &Environments<'a>,
    state: &mut StepState<'a>,
    staged: &mut StagedErrors,
) {
    let name = &state.template.name;
    for (c, env) in state.envs.iter_mut().enumerate() {
        if let Some(pending) = env.pending.take() {
            env.values =
                envs.get(c)
                    .commit_values(pending, name, staged.at(Stage::Step7, state.index, c));
        }
    }
}
