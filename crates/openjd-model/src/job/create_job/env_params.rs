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
//! with no error from those, [`step5_effective_values`],
//! [`step6_enable_ifs_and_groups`] and [`step7_value_checks`]; then
//! [`report_enable_if_errors`] and [`report_unreachable_attachments`].
//! Step 8, the Environments' `hostRequirements` and each Step's combined
//! set, is in `host_requirements.rs`. Each Environment of the Job, attached
//! or a `jobEnvironments` entry, in the Job's Environment order ([`Environments`]),
//! is a [`DeclaringEnvironment`], whose values convert and are checked the
//! same way (§4.5), under its own document's profile. Steps 4 and 6 decide
//! each one's status with [`template::decide_job_environments`], as
//! template validation does with what it knows. See
//! `specs/model/job-creation.md`, "Environments and their values
//! (ENV_PARAMS)".

use std::cell::{Cell, OnceCell, RefCell};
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
use crate::template::validate_v2023_09::format_strings as tvfs;
use crate::template::validate_v2023_09::helpers::{steps_phrase, ByValues};
use crate::template::{
    self, DisabledEntryEffect, EnvironmentParameterDefinition, EnvironmentParameterValue,
    KnownEntry, KnownStatus,
};
use crate::types::{JobParameterType, ValidationContext};

use super::environment_templates::{self, EntryTarget, EVERY_ATTACHED_ENVIRONMENT};
use super::parameters::coerce_from_str;
use super::staged::{Stage, StagedErrors, NO_SINGLE_INDEX};
use super::{EvalBudgets, Submission};
use crate::job::{DiscardedHostRequirement, EnvironmentStatus, OptionalEntryNotFound};

/// The values one `environment:` entry supplies to one Environment.
pub(crate) struct Supplied<'s> {
    /// The name of the Step whose entry it is, which the constraint 5
    /// messages name first.
    pub(crate) step: &'s str,
    /// The entry's `parameters`, by name; empty for an entry without them.
    pub(crate) params: &'s BTreeMap<String, EnvironmentParameterValue>,
    /// The scope its format strings resolve in (§3.2 bullet 2).
    pub(crate) symtab: &'s SymbolTable,
    /// The entry's full path, `... steps[i] -> dependencies[j]`.
    pub(crate) entry_path: Vec<PathElement>,
}

/// One Environment of the Job, set up for deciding which Steps' Sessions
/// enter it and for computing each Step's effective values for it.
pub(crate) struct DeclaringEnvironment<'a> {
    /// The document that declares it.
    pub(crate) document: job::Document,
    /// The Environment.
    pub(crate) env: &'a template::Environment,
    /// The Environment's `name`.
    pub(crate) name: &'a str,
    /// How messages name the Environment: `'Name'`, then, for an attached
    /// one, its document: `'Name' (conda.yaml)`.
    pub(crate) label: String,
    /// Whether its document lists `ENV_PARAMS`. Without it the Environment
    /// behaves as `activation: ALWAYS` with no `enableIf`, and a disabled
    /// entry for it has no effect (§4 item 4, §7.4.1 step 4); in a Job
    /// Template, only a template built or edited in code has such an entry.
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
    /// The names of the parameters its own `enableIf` reads
    /// ([`tv::enable_if_reads`]), found on first use.
    reads: OnceCell<HashSet<&'a str>>,
    /// Whether its own `enableIf` reads `Job.EnvNames`, found on first use.
    reads_env_names: OnceCell<bool>,
    /// The `enableIf` results so far, one per distinct set of the values
    /// it reads (§3.2.2), each `true`, `false`, `None` for an unresolved
    /// result (only a superseded Environment's, which may read a value as
    /// `unresolved[T]`), or the error, with the names of the Steps it was
    /// evaluated for, in Step order.
    decisions: RefCell<ByValues<Result<Option<bool>, String>, String>>,
    /// For an Environment with `activation: ALWAYS`, the Steps its
    /// `enableIf` is `false` for, in Step order: each is an error (§4 item
    /// 4, §3.2.2 item 6), reported once for all of them
    /// ([`report_enable_if_errors`](Self::report_enable_if_errors)).
    always_disabled: RefCell<Vec<String>>,
}

/// What an Environment's own `enableIf` (§4 item 6) decides for one Step
/// (§3.2.2), at job creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnableIf {
    /// Absent, or `true`: the Environment is entered.
    Enabled,
    /// `false`: the Environment is disabled for the Step.
    Disabled,
    /// Not evaluated: it reads (references) a parameter whose effective
    /// value is missing, fails to resolve, or does not convert (§3.2.2 item
    /// 2). That value is an error already, of constraint 7 or 6, so job
    /// creation fails; the Environment is not disabled for the Step, and
    /// its other value checks are made.
    NotEvaluated,
    /// The evaluation failed or did not fit `bool` (reported once, by
    /// [`DeclaringEnvironment::report_enable_if_errors`]). Job creation
    /// fails either way; the Environment is checked as if it is not
    /// disabled, so the Step's other mistakes for it (a value that breaks a
    /// constraint) are reported in the same run.
    Failed,
}

/// A resolved `default` (§4.5 item 1): the value converted to the
/// parameter's type, if it converts, and the errors of the checks it
/// failed, reported once, by the first Step for which the Environment is
/// not disabled that takes it (or, for a literal, when the Environment is
/// set up, §4.5 item 2).
struct DefaultOutcome {
    value: Option<ExprValue>,
    errors: Vec<crate::error::ValidationError>,
    reported: Cell<bool>,
}

/// One value check of [`PendingValues`], reported at §7.4.1 step 7 when
/// the Environment is not disabled for the Step.
enum Deferred {
    /// An error of a supplied value.
    Error(crate::error::ValidationError),
    /// The failed checks of definition `k`'s resolved `default`.
    Default(usize),
}

/// One Step's effective values for one Environment (§3.2.2), computed at
/// §7.4.1 step 5, before the Environment's own `enableIf` (step 6) decides
/// whether step 7 checks them.
pub(crate) struct PendingValues<'a> {
    /// The values, when every parameter has one and every check passed.
    values: Option<job::EnvironmentParameterValues>,
    /// For each definition, in order, the value known to the `enableIf`, in
    /// transport form: the effective value when it converts to the type,
    /// whether or not it meets the other constraints, and `None` when it is
    /// missing or does not convert.
    known: Vec<Option<ExprValue>>,
    /// The value checks' errors (step 7).
    deferred: Vec<Deferred>,
    /// The parameters with neither a supplied value nor a `default`
    /// (constraint 7), reported at step 5 whatever the Environment's
    /// `enableIf` decides.
    pub(crate) missing: Vec<&'a str>,
}

impl<'a> DeclaringEnvironment<'a> {
    /// Set up `env`, whose path is `env_path`, of `document`, which lists
    /// `ENV_PARAMS` exactly when `lists_env_params`. A duplicated parameter
    /// name is a template-validation error, reachable only by editing a
    /// decoded template; its first definition is used, as template
    /// validation types it, and [`check_definitions`](Self::check_definitions)
    /// reports each later one.
    pub(crate) fn new(
        document: job::Document,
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
        let label = match &document {
            job::Document::JobTemplate => format!("'{}'", env.name),
            attached => format!("'{}' ({attached})", env.name),
        };
        Self {
            document,
            env,
            name: &env.name,
            label,
            lists_env_params,
            defaults: (0..defs.len()).map(|_| OnceCell::new()).collect(),
            names: defs.iter().map(|(_, def)| def.name()).collect(),
            defs,
            env_path: env_path.to_vec(),
            declared,
            declared_list: OnceCell::new(),
            reads: OnceCell::new(),
            reads_env_names: OnceCell::new(),
            decisions: RefCell::new(ByValues::default()),
            always_disabled: RefCell::new(Vec::new()),
        }
    }

    /// What steps 4 and 6 decide about the Environment for a Step whose
    /// entry for it is `entry` and for which its own `enableIf` is `enabled`,
    /// before the `exclusiveGroup` rule
    /// ([`template::Environment::step_status`]). Step 4 asks with `enabled`
    /// `true`, before step 6 decides the `enableIf` and the groups with
    /// [`template::decide_job_environments`].
    pub(crate) fn step_status(&self, entry: KnownEntry, enabled: bool) -> KnownStatus {
        self.env
            .step_status(self.lists_env_params, entry, Some(enabled))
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
    ///
    /// Before any Job Parameter value is known (`known`), a `default` is
    /// resolved only where it reads nothing not known then (a literal), each
    /// supplied literal is converted and checked, and so is each format
    /// string that reads only what the Step's `symtab` holds then (`Job.EnvNames` and
    /// `Step.Name`, [`reads_only`]); any other format string is checked only
    /// against the single-expression rule for a list-typed parameter
    /// ([`tv::check_list_format_string`]). Those checks wait for
    /// `commit_values` too.
    pub(crate) fn values_for_step(
        &self,
        supplied: Option<&Supplied<'_>>,
        default_symtab: &SymbolTable,
        budgets: EvalBudgets,
        known: bool,
        errors: &mut ValidationErrors,
    ) -> PendingValues<'a> {
        let mut pending = PendingValues {
            values: None,
            known: Vec::with_capacity(self.defs.len()),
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
                    let v = match value {
                        // Before the Job is created, a format string that
                        // reads a value not known then is checked only
                        // against the single-expression rule.
                        EnvironmentParameterValue::FormatString(fs)
                            if known && !reads_only(fs, s.symtab) =>
                        {
                            tv::check_list_format_string(
                                def.job_param_type(),
                                fs,
                                &path,
                                &mut scratch,
                            );
                            None
                        }
                        _ => resolve_value(def, value, s.symtab, budgets, &path, &mut scratch),
                    };
                    let ok = scratch.is_empty() && v.is_some();
                    pending
                        .deferred
                        .extend(scratch.errors.into_iter().map(Deferred::Error));
                    (v, ok)
                }
                None if def.default.is_none() => {
                    pending.missing.push(def.name());
                    (None, false)
                }
                // Before the Job is created, a `default` is resolved only
                // where it reads nothing that is not known then.
                None if known
                    && !matches!(&def.default, Some(EnvironmentParameterValue::Literal(_)))
                    && !matches!(&def.default,
                        Some(EnvironmentParameterValue::FormatString(fs))
                            if reads_only(fs, default_symtab)) =>
                {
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
            pending
                .known
                .push(value.clone().map(|v| to_transport(def.job_param_type(), v)));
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
                document: self.document.clone(),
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

    /// Decide the Environment's own `enableIf` (§4 item 6) for the Step
    /// named `step_name`, whose effective values for it are `pending`
    /// (§3.2.2), in `base`, its TEMPLATE scope (§7.3.2), with `ctx`'s
    /// profile and budgets, its document's. Steps with equal values of the
    /// parameters it reads share one evaluation, and a failure is kept for
    /// [`report_enable_if_errors`](Self::report_enable_if_errors), which
    /// reports it once, naming them all. An Environment of a document
    /// that does not list `ENV_PARAMS` behaves as one with no `enableIf`
    /// (§4 item 4).
    ///
    /// An Environment with `activation: ALWAYS` cannot be disabled (§4 item
    /// 4, §3.2.2 item 6): a `false` result records the Step for that error,
    /// which `report_enable_if_errors` reports, and returns
    /// [`EnableIf::Enabled`], so the Step is checked as entering it and its
    /// other mistakes for it are reported in the same run. An `enableIf`
    /// that is not evaluated is also [`EnableIf::Enabled`] for it.
    pub(crate) fn decide_enable_if(
        &self,
        pending: &PendingValues<'_>,
        step_name: &str,
        base: &SymbolTable,
        ctx: &ValidationContext,
    ) -> EnableIf {
        let Some(field) = self
            .env
            .enable_if
            .as_ref()
            .filter(|_| self.lists_env_params)
        else {
            return EnableIf::Enabled;
        };
        let decision = match field.as_bool() {
            Some(true) => EnableIf::Enabled,
            Some(false) => EnableIf::Disabled,
            None => match self.evaluate_enable_if(field, pending, step_name, base, ctx, false) {
                None => EnableIf::NotEvaluated,
                Some(Ok(Some(false))) => EnableIf::Disabled,
                // Every value it reads is concrete here, so the result is
                // too.
                Some(Ok(_)) => EnableIf::Enabled,
                Some(Err(())) => EnableIf::Failed,
            },
        };
        if self.env.activation().can_be_disabled() {
            return decision;
        }
        match decision {
            EnableIf::Disabled => {
                self.always_disabled
                    .borrow_mut()
                    .push(step_name.to_string());
                EnableIf::Enabled
            }
            EnableIf::NotEvaluated => EnableIf::Enabled,
            EnableIf::Enabled | EnableIf::Failed => decision,
        }
    }

    /// The table this Environment's own `enableIf` resolves in for a Step,
    /// before its `Env.*` symbols: Environment `c`'s TEMPLATE scope in `sub`
    /// ([`Submission::template_scope`]), with `Job.EnvNames` only when the
    /// `enableIf` reads it. Each evaluation copies the table, so leaving
    /// out the list of every Environment's name keeps the cost of deciding
    /// every Environment for a Step linear in their number when their
    /// `enableIf`s do not read it; one that reads it costs the length of the
    /// list, as reading the list does. `ctx` is its document's context.
    pub(crate) fn enable_if_base<'s>(
        &self,
        sub: &'s Submission<'_>,
        c: usize,
        ctx: &ValidationContext,
    ) -> &'s SymbolTable {
        let reads = *self.reads_env_names.get_or_init(|| {
            self.env.enable_if.as_ref().is_some_and(|field| {
                // An expression that does not parse reads nothing; its
                // evaluation reports the error.
                expr_field::accessed_symbols(field, &ExprFieldEval::for_template_scope(ctx))
                    // As `instantiate::reads_symbol` tests the carried-forward
                    // fields: a list has no attributes, so no symbol below it.
                    .is_some_and(|symbols| symbols.contains("Job.EnvNames"))
            })
        });
        sub.template_scope(&sub.candidates[c], reads)
    }

    /// §4 item 7, §7.4.1 step 6: evaluate the own `enableIf` of this
    /// Environment, which is superseded for the Step named `step_name`, so
    /// that its error is reported (once, with the Steps that share its
    /// values, by [`report_enable_if_errors`](Self::report_enable_if_errors)).
    /// The Step's values `pending` are not checked: one that fails to
    /// resolve or does not convert is read as `unresolved[T]` of its
    /// parameter's type, and one that is missing (constraint 7) stops the
    /// evaluation, as for any Environment (§3.2.2 item 2). The result does
    /// not change the Step's set; a literal `enableIf` evaluates to itself,
    /// with nothing to report.
    ///
    /// Returns whether the Environment's `hostRequirements` are resolved for
    /// the Step (§4 item 7, §7.4.1 step 8): unless the `enableIf` is
    /// `false`, which an unresolved or failed result is not, and unless a
    /// value is missing, which is already an error (as for an entered
    /// Environment whose values were rejected).
    pub(crate) fn superseded_requirements_resolved(
        &self,
        pending: &PendingValues<'_>,
        step_name: &str,
        base: &SymbolTable,
        ctx: &ValidationContext,
    ) -> bool {
        // The requirements are resolved unless the enableIf evaluates to
        // false; a result that is unresolved or failed is not false.
        let evaluates_to_false = match self.env.enable_if.as_ref() {
            None => false,
            Some(field) => match field.as_bool() {
                Some(b) => !b,
                None => matches!(
                    self.evaluate_enable_if(field, pending, step_name, base, ctx, true),
                    Some(Ok(Some(false)))
                ),
            },
        };
        !evaluates_to_false && pending.missing.is_empty()
    }

    /// Evaluate the expression `field`, this Environment's `enableIf`, for
    /// the Step named `step_name`, with its values `pending`, in `base`
    /// plus this Environment's `Env.RawParam.*` of any type (a path as its
    /// unmapped string) and `Env.Param.*` of types other than PATH and
    /// LIST\[PATH\] (§7.3.2), each bound with
    /// [`job::bind_environment_parameter`]. Only the values it reads
    /// (references, whether or not evaluation reaches the reference) are
    /// bound. `None` when it is not evaluated: it reads a value that is
    /// missing, or, unless `superseded`, one that fails to resolve or does
    /// not convert (§3.2.2 item 2). For a `superseded` Environment such a
    /// value is `unresolved[T]` of its parameter's type (§4 item 7), and an
    /// error is one that holds whatever it is, except a budget error
    /// ([`expr_field::resolve_partially`]).
    ///
    /// Steps with equal values of the parameters it reads, and the same
    /// ones unresolved, share one evaluation. The result is `Ok` with its
    /// value (`None` when it is unresolved, which only a `superseded` one's
    /// can be), or `Err` when it failed, which
    /// [`report_enable_if_errors`](Self::report_enable_if_errors) reports.
    fn evaluate_enable_if(
        &self,
        field: &ExprField,
        pending: &PendingValues<'_>,
        step_name: &str,
        base: &SymbolTable,
        ctx: &ValidationContext,
        superseded: bool,
    ) -> Option<Result<Option<bool>, ()>> {
        let reads = self.reads.get_or_init(|| {
            tv::enable_if_reads(self.env, ctx)
                .into_iter()
                .map(EnvironmentParameterDefinition::name)
                .collect()
        });
        let mut read = Vec::new();
        let mut unresolved = Vec::new();
        for ((_, def), value) in self.defs.iter().zip(&pending.known) {
            if !reads.contains(def.name()) {
                continue;
            }
            match value {
                Some(v) => read.push((def.name(), v)),
                // §3.2.2 item 2: a value it reads must be concrete, except
                // that a superseded Environment's may be unresolved, though
                // not missing.
                None if superseded && !pending.missing.contains(&def.name()) => {
                    unresolved.push((def.name(), def.job_param_type()));
                }
                None => return None,
            }
        }
        // The key holds only the values it reads, so Steps that differ in
        // the others share one evaluation (§3.2.2 equality). The read
        // parameters it lacks are the unresolved ones, so it says which
        // those are too.
        let mut read_values = SymbolTable::new();
        for &(name, value) in &read {
            // A parameter name is an `<Identifier>`, so `set` cannot fail.
            let _ = read_values.set(name, value.clone());
        }
        let key = job::equality_key(
            openjd_expr::SerializedSymbolTable::from_symtab(&read_values).as_value(),
        );
        let evaluate = || {
            in_entries_read(field, base, ctx, |base| {
                let mut symtab = base.clone();
                for &(name, value) in &read {
                    // Before a host is known, a path type has no `Env.Param.*`.
                    job::bind_environment_parameter(&mut symtab, name, value, None, |e| e)?;
                }
                tvfs::add_params(&mut symtab, "Env.", unresolved.iter().copied(), false);
                // The evaluator pass 8 checked the field with: its document's
                // profile, in template scope, with POSIX paths.
                let ev = ExprFieldEval::for_template_scope(ctx);
                // `resolve_partially` returns only values that fit `bool`,
                // and a concrete one when nothing it reads is unresolved.
                expr_field::resolve_partially(field, &ExprType::BOOL, &symtab, &ev)
                    .map(|v| v.map(|v| v == ExprValue::Bool(true)))
            })
        };
        let mut decisions = self.decisions.borrow_mut();
        let result = decisions.add(key, step_name.to_string(), evaluate);
        Some(result.as_ref().copied().map_err(|_| ()))
    }

    /// Whether `field`, this Environment's own `enableIf`, reads only
    /// values known in `base` ([`symbols_known`]) and its parameters whose
    /// values for the Step, `pending`, are known, so that
    /// `check_environment_templates` decides it as job creation does.
    fn enable_if_reads_only(
        &self,
        field: &ExprField,
        pending: &PendingValues<'_>,
        base: &SymbolTable,
        ctx: &ValidationContext,
    ) -> bool {
        let Some(symbols) =
            expr_field::accessed_symbols(field, &ExprFieldEval::for_template_scope(ctx))
        else {
            return matches!(field, ExprField::Bool(_));
        };
        symbols.iter().all(|symbol| {
            let param = symbol
                .strip_prefix("Env.Param.")
                .or_else(|| symbol.strip_prefix("Env.RawParam."))
                .map(|rest| rest.split('.').next().unwrap_or(rest));
            match param {
                Some(name) => self
                    .defs
                    .iter()
                    .zip(&pending.known)
                    .any(|((_, def), v)| def.name() == name && v.is_some()),
                None => symbols_known(&HashSet::from([symbol.clone()]), base),
            }
        })
    }

    /// §4 item 6, §7.4.1 step 6: when no Step evaluated this Environment's
    /// own `enableIf` (an expression), whatever the reason, evaluate it
    /// once for the Job, in `base` with every `Env.Param.*` and
    /// `Env.RawParam.*` as `unresolved[T]` of its parameter's type, its
    /// `default` unused. An error is reported, at `<environment> ->
    /// enableIf`, only where it holds whatever those values are, except a
    /// budget error ([`expr_field::resolve_partially`]); the result is
    /// discarded.
    pub(crate) fn evaluate_enable_if_for_job(
        &self,
        base: &SymbolTable,
        ctx: &ValidationContext,
        errors: &mut ValidationErrors,
    ) {
        let Some(field @ ExprField::Expression(_)) = self
            .env
            .enable_if
            .as_ref()
            .filter(|_| self.lists_env_params)
        else {
            return;
        };
        if !self.decisions.borrow().groups().is_empty() {
            return;
        }
        let ev = ExprFieldEval::for_template_scope(ctx);
        let resolved = in_entries_read(field, base, ctx, |base| {
            let mut symtab = base.clone();
            tvfs::add_params(
                &mut symtab,
                "Env.",
                tvfs::env_param_names_and_types(self.env),
                false,
            );
            expr_field::resolve_partially(field, &ExprType::BOOL, &symtab, &ev)
        });
        if let Err(msg) = resolved {
            errors.add(
                &path_field(&self.env_path, "enableIf"),
                with_note(&msg, ENABLE_IF_FOR_THE_JOB_NOTE),
            );
        }
    }

    /// Report each failed `enableIf` evaluation of
    /// [`decide_enable_if`](Self::decide_enable_if) at `<environment> ->
    /// enableIf`, once per set of values it read, naming the Steps it was
    /// evaluated for; then, for an Environment with `activation: ALWAYS`,
    /// one error naming every Step its `enableIf` is `false` for (§4 item 4,
    /// §3.2.2 item 6). Each goes to `add` with the name of the first Step it
    /// names, its path and its message.
    pub(crate) fn report_enable_if_errors(
        &self,
        mut add: impl FnMut(&str, Vec<PathElement>, String),
    ) {
        let path = path_field(&self.env_path, "enableIf");
        for (result, steps) in self.decisions.borrow().groups() {
            let Err(msg) = result else {
                continue;
            };
            add(
                &steps[0],
                path.clone(),
                with_note(msg, &format!("Evaluated for {}.", steps_phrase(steps))),
            );
        }
        let disabled = self.always_disabled.borrow();
        if let Some(first) = disabled.first() {
            add(
                first,
                path,
                format!(
                    "Environment {} has activation ALWAYS, so it cannot be disabled, but its \
                     enableIf is false for {} (Template Schemas §4 item 4).",
                    self.label,
                    steps_phrase(&disabled)
                ),
            );
        }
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

/// The note on an error of an Environment's `enableIf` evaluated once for
/// the Job (Template Schemas §4 item 6).
const ENABLE_IF_FOR_THE_JOB_NOTE: &str = "Evaluated once for the Job, since no Step evaluated \
                                          it, with every Env.Param.* and Env.RawParam.* \
                                          unresolved.";

/// The note on an error of a Step Environment's `enableIf` evaluated once
/// for the Job (Template Schemas §4 item 6).
const STEP_ENABLE_IF_FOR_THE_JOB_NOTE: &str = "Evaluated once for the Job, since the Step has \
                                               an earlier error, with the Step's let bindings \
                                               unresolved.";

/// `message` with the sentence `note` (such as "Resolved for Step 'A'.")
/// after its first line, so an expression error's source and caret lines
/// stay last.
pub(super) fn with_note(message: &str, note: &str) -> String {
    let (first, rest) = match message.split_once('\n') {
        Some((first, rest)) => (first, Some(rest)),
        None => (message, None),
    };
    let sep = if first.ends_with('.') { " " } else { ". " };
    match rest {
        Some(rest) => format!("{first}{sep}{note}\n{rest}"),
        None => format!("{first}{sep}{note}"),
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

/// [`super::in_entries_read`] for `field`, an expression field evaluated in
/// `base`: `evaluate` with only the entries of `base` that `field` reads,
/// then, if that fails, with `base`.
fn in_entries_read<T, E>(
    field: &ExprField,
    base: &SymbolTable,
    ctx: &ValidationContext,
    evaluate: impl FnMut(&SymbolTable) -> Result<T, E>,
) -> Result<T, E> {
    let symbols = expr_field::accessed_symbols(field, &ExprFieldEval::for_template_scope(ctx))
        .unwrap_or_default();
    super::in_entries_read(&symbols, base, evaluate)
}

/// Whether every symbol `fs` reads (references) has a known value in
/// `symtab` ([`symbols_known`]). `check_environment_templates` resolves
/// such a field before the Job is created, as job creation does.
pub(crate) fn reads_only(fs: &FormatString, symtab: &SymbolTable) -> bool {
    symbols_known(&fs.accessed_symbols(), symtab)
}

/// Whether each of `symbols` has a known value in `symtab`: the symbol
/// itself, or a prefix of it, such as `Job.EnvNames` for
/// `Job.EnvNames.foo`, is a value there that is not `unresolved`.
pub(crate) fn symbols_known(symbols: &HashSet<String>, symtab: &SymbolTable) -> bool {
    symbols.iter().all(|symbol| {
        let mut prefix = symbol.as_str();
        loop {
            if let Some(v) = symtab.get_value(prefix) {
                return !v.is_unresolved();
            }
            match prefix.rsplit_once('.') {
                Some((head, _)) => prefix = head,
                None => return false,
            }
        }
    })
}

/// Whether each of `symbols` is bound in `symtab`, known or `unresolved`
/// (the symbol itself or a prefix of it, as [`symbols_known`]), or is one of
/// an Environment's own `Env.*` symbols when `env` holds.
pub(crate) fn symbols_bound(symbols: &HashSet<String>, symtab: &SymbolTable, env: bool) -> bool {
    symbols.iter().all(|symbol| {
        if env && symbol.starts_with("Env.") {
            return true;
        }
        let mut prefix = symbol.as_str();
        loop {
            if symtab.get_value(prefix).is_some() {
                return true;
            }
            match prefix.rsplit_once('.') {
                Some((head, _)) => prefix = head,
                None => return false,
            }
        }
    })
}

/// Whether the expression field `field` reads only values known in
/// `symtab` ([`symbols_known`]); a scalar reads none. `ctx` is its
/// document's context, whose profile parses it.
pub(crate) fn field_reads_only(
    field: &ExprField,
    symtab: &SymbolTable,
    ctx: &ValidationContext,
) -> bool {
    match field {
        ExprField::Expression(_) => {
            expr_field::accessed_symbols(field, &ExprFieldEval::for_template_scope(ctx))
                .is_some_and(|symbols| symbols_known(&symbols, symtab))
        }
        _ => true,
    }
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

/// The Environments of the Job, in the Job's Environment order (§1.1 item
/// 7): the attached Environments, then `jobEnvironments`, with the names an
/// `environment:` entry can refer to (§3.2 item 3, §3.2.1). An index into
/// them is an index into [`Submission::candidates`].
pub(crate) struct Environments<'a> {
    /// One per Environment of the Job.
    pub(crate) all: Vec<DeclaringEnvironment<'a>>,
    /// The names entries resolve, and what the attachments alone decide.
    pub(crate) attachments: environment_templates::Attachments,
}

impl<'a> Environments<'a> {
    /// How many there are.
    pub(crate) fn len(&self) -> usize {
        self.all.len()
    }

    /// Environment `c`.
    pub(crate) fn get(&self, c: usize) -> &DeclaringEnvironment<'a> {
        &self.all[c]
    }

    /// The Environment an entry naming `name` refers to (§3.2.1).
    fn resolve(&self, name: &str) -> EntryTarget {
        self.attachments.resolve(name)
    }

    /// The Environment an entry naming Environment `c` reaches: `c`
    /// itself, except for a `jobEnvironments` entry whose name an earlier
    /// one has (a template-validation error), which an entry reaches only
    /// as the first, and which gets no values of its own (the statuses'
    /// rows record its group by the same rule, `statuses::step_statuses`).
    pub(crate) fn reached_environment(&self, c: usize) -> usize {
        if self.attachments.is_attached(c) {
            return c;
        }
        match self.resolve(self.get(c).name) {
            EntryTarget::JobEnvironment(first) => first,
            _ => c,
        }
    }
}

/// The Environments of `sub`, one [`DeclaringEnvironment`] per Environment
/// of the Job, with their definitions checked into `errors`
/// ([`DeclaringEnvironment::check_definitions`]), in the Job's Environment
/// order.
///
/// A `jobEnvironments` entry whose name an earlier one has is a
/// template-validation error, reachable only by editing a decoded template.
/// It follows the first (see [`Environments::reached_environment`]), so its
/// own `envParameterDefinitions` would be ignored: one that declares any is
/// reported here, at its path, with the message template validation gives
/// it (`validate_v2023_09/structure.rs`), and its literal `default`s and
/// duplicated parameter names are checked as every other Environment's
/// are. An attachment named like another document's Environment is not
/// such an entry: it is an Environment of its own (§3.2.1 items 3 and 4).
pub(crate) fn environments<'a>(
    sub: &Submission<'a>,
    errors: &mut ValidationErrors,
) -> Environments<'a> {
    let all: Vec<_> = sub
        .candidates
        .iter()
        .map(|c| {
            DeclaringEnvironment::new(
                c.document.clone(),
                c.environment,
                &c.path,
                c.lists_env_params,
            )
        })
        .collect();
    let envs = Environments {
        all,
        attachments: environment_templates::Attachments::new(
            &sub.candidates,
            sub.attached.len(),
            sub.lists_env_params,
        ),
    };
    for (c, de) in envs.all.iter().enumerate() {
        if envs.reached_environment(c) != c && de.declares_parameters() {
            errors.add(
                &de.env_path,
                format!("duplicate environment name: '{}'", de.name),
            );
        }
        de.check_definitions(&sub.default_symtab, sub.budgets, errors);
    }
    envs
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
    /// Per Environment of the Job ([`Environments`]).
    pub(crate) envs: Vec<EnvState<'a>>,
    /// Per `stepEnvironments` entry, whether its own `enableIf` lets the
    /// Step's Sessions enter it (step 6): `Some(true)` when it is absent,
    /// `true`, or failed (reported); `None` when that is not known before
    /// the Job is created ([`Submission::known`]).
    pub(crate) step_environments_enabled: Vec<Option<bool>>,
    /// Its enabled `required: false` entries that named no Environment
    /// (step 3).
    pub(crate) not_found: Vec<OptionalEntryNotFound>,
    /// Its own host requirements that resolved to nothing and were
    /// discarded (§3.3), in written order with amounts first, then each
    /// entered Environment's of the Job (step 8).
    pub(crate) discarded_host_requirements: Vec<DiscardedHostRequirement>,
    /// Whether it has an error from steps 2–4, so that it has no fixed set
    /// of Environments and steps 5–8 are not taken for it.
    pub(crate) stopped: bool,
}

/// A Step's values for an Environment of the Job superseded for it, with which its
/// `hostRequirements` are resolved for the Step
/// ([`StepState::values_for_superseded_environment`]).
pub(crate) struct SupersededValues<'d> {
    /// The values that convert; `None` for an Environment that declares
    /// no parameters.
    pub(crate) values: Option<job::EnvironmentParameterValues>,
    /// The name and type of each parameter whose value fails to resolve or
    /// does not convert, read as `unresolved[T]`.
    pub(crate) unresolved: Vec<(&'d str, JobParameterType)>,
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
    /// stops the Step, or, before the Job is created, when it is not known.
    enabled: Option<bool>,
    /// The Environments of the Job its name refers to (step 3).
    target: EntryTarget,
}

/// One Step's decisions about one Environment of the Job.
pub(crate) struct EnvState<'a> {
    /// What the Step's entries for it are (step 4).
    entry: KnownEntry,
    /// `None` when the Step does not consider it, else whether its
    /// Sessions enter it, or why not (steps 4 and 6).
    pub(crate) status: Option<EnvironmentStatus>,
    /// The Step's effective values for it, not yet checked (step 5).
    pending: Option<PendingValues<'a>>,
    /// For a superseded one, the member of its group the Step's Sessions
    /// enter (step 6).
    pub(crate) superseded_by: Option<usize>,
    /// For a superseded one, whether its `hostRequirements` are resolved
    /// for the Step, only to report their errors (step 6,
    /// [`DeclaringEnvironment::superseded_requirements_resolved`]).
    resolves_superseded_requirements: bool,
    /// For a superseded one, whether step 6 decided
    /// [`resolves_superseded_requirements`](Self::resolves_superseded_requirements);
    /// before the Job is created it does only where its `enableIf` reads
    /// nothing not known then.
    superseded_decided: bool,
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
        discarded_host_requirements: Vec<DiscardedHostRequirement>,
    ) -> Self {
        Self {
            index,
            template,
            path: path_index(&path_field(&sub.job_path, "steps"), index),
            symtab,
            entries: Vec::new(),
            envs: (0..sub.candidates.len())
                .map(|_| EnvState {
                    entry: KnownEntry::Absent,
                    status: None,
                    pending: None,
                    superseded_by: None,
                    resolves_superseded_requirements: false,
                    superseded_decided: false,
                    values: None,
                })
                .collect(),
            step_environments_enabled: vec![
                Some(true);
                template.step_environments.iter().flatten().count()
            ],
            not_found: Vec::new(),
            discarded_host_requirements,
            stopped: false,
        }
    }

    /// Whether the Step's Sessions enter Environment `c` of the Job: never
    /// for a [`stopped`](Self::stopped) Step.
    pub(crate) fn enters_job_environment(&self, c: usize) -> bool {
        !self.stopped && self.envs[c].status == Some(EnvironmentStatus::Entered)
    }

    /// Whether step 6 decided whether Environment `c`'s `hostRequirements`
    /// are resolved for the Step, for a superseded one
    /// ([`EnvState::superseded_decided`]).
    pub(crate) fn superseded_requirements_decided(&self, c: usize) -> bool {
        self.envs[c].superseded_decided
    }

    /// Whether an entry that is not known to be disabled names Environment
    /// `c` ambiguously (§3.2.1 item 3): job creation computes no values
    /// for it then, since such an enabled entry stops the Step.
    pub(crate) fn names_environment_ambiguously(&self, c: usize) -> bool {
        self.entries.iter().any(|e| {
            e.enabled != Some(false)
                && matches!(&e.target, EntryTarget::Ambiguous(many) if many.contains(&c))
        })
    }

    /// Whether the Step's values for Environment `c` are not known before
    /// the Job is created: an entry whose `enableIf` is not known may name
    /// it, and supply them. (An enabled entry that names it ambiguously
    /// stops the Step.)
    fn environment_values_unknown(&self, c: usize) -> bool {
        self.entries
            .iter()
            .any(|e| e.enabled.is_none() && e.target.targets().contains(&c))
    }

    /// For Environment `c` of the Job (`de`), superseded for the Step, when its
    /// `hostRequirements` are resolved for the Step (step 8,
    /// [`EnvState::resolves_superseded_requirements`]): the Step's values
    /// for it that convert, whether or not they meet the other constraints,
    /// and the name and type of each of the others, which fail to resolve
    /// or do not convert, and are read as `unresolved[T]` (§4 item 7).
    /// `None` when they are not resolved for the Step.
    pub(crate) fn values_for_superseded_environment<'d>(
        &self,
        c: usize,
        de: &DeclaringEnvironment<'d>,
    ) -> Option<SupersededValues<'d>> {
        // Step 6, which a stopped Step does not take, sets this only for an
        // Environment it supersedes.
        let env = &self.envs[c];
        if !env.resolves_superseded_requirements {
            return None;
        }
        let pending = env.pending.as_ref()?;
        let mut table = SymbolTable::new();
        let mut unresolved = Vec::new();
        for ((_, def), value) in de.defs.iter().zip(&pending.known) {
            match value {
                // A definition's name is an `<Identifier>`, so `set`
                // cannot fail on it.
                Some(v) => {
                    let _ = table.set(def.name(), v.clone());
                }
                None => unresolved.push((def.name(), def.job_param_type())),
            }
        }
        let values = de
            .declares_parameters()
            .then(|| job::EnvironmentParameterValues {
                document: de.document.clone(),
                environment: de.name.to_string(),
                values: openjd_expr::SerializedSymbolTable::from_symtab(&table),
            });
        Some(SupersededValues { values, unresolved })
    }

    /// What the Step's enabled entry for Environment `c` of the Job
    /// supplies, if it has one; `none` stands in for an entry without
    /// `parameters`.
    fn supplied_for_environment<'s>(
        &'s self,
        c: usize,
        none: &'s BTreeMap<String, EnvironmentParameterValue>,
    ) -> Option<Supplied<'s>> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.enabled == Some(true) && e.target.single() == Some(c))?;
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
/// ignored. Before the Job is created ([`Submission::known`]) an entry's
/// `enableIf` is what is known of it, `None` when that is not known.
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
        let enabled = match &sub.known {
            // Before the Job is created, an `enableIf` that reads only what
            // is known then is resolved as at job creation.
            Some(known)
                if !dep
                    .enable_if
                    .as_ref()
                    .is_some_and(|f| field_reads_only(f, &state.symtab, sub.ctx)) =>
            {
                known.enable_ifs.entry(state.index, j)
            }
            _ => resolve_enable_if(
                dep.enable_if.as_ref(),
                &state.symtab,
                sub.ctx,
                &path,
                errors,
            ),
        };
        state.entries.push(Entry {
            index: j,
            dep,
            name,
            path,
            enabled,
            target: EntryTarget::Absent,
        });
    }
}

/// §7.4.1 step 3: each entry's name resolved (§3.2 item 3, §3.2.1): a
/// `jobEnvironments` entry first, then the attachments.
///
/// For an enabled entry, a required one that resolves to nothing, and a
/// name two or more attachments define, are errors; an optional one that
/// resolves to nothing has no effect (§3.2.1 item 2): the Step's statuses
/// record it ([`job::StepEnvironmentStatuses::optional_entries_not_found`]).
/// An enabled entry's `parameters` are checked at step 5 whatever
/// `required` says, so one for an Environment that declares none is an
/// error (§3.2 constraint 5). A disabled entry supplies nothing, so it is
/// resolved only to learn what it may mean (step 4): one that resolves to
/// nothing has no effect, whatever `required` says, and a name two or more
/// attachments define refers to each of them (§3.2.1 item 3).
pub(crate) fn step3_resolve_entries(
    envs: &Environments<'_>,
    state: &mut StepState<'_>,
    staged: &mut StagedErrors,
) {
    for e in &mut state.entries {
        e.target = envs.resolve(e.name);
        if e.enabled != Some(true) {
            continue;
        }
        let errors = staged.at(Stage::Step3, state.index, e.index);
        let env_path = path_field(&e.path, "environment");
        if envs
            .attachments
            .report_entry(&e.target, e.name, e.dep.is_required(), &env_path, errors)
        {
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
/// entry's `enableIf`. One that an entry whose `enableIf` is not known
/// may name is `NotKnown`, unless it is `ALWAYS`: before the Job is created
/// ([`Submission::known`]), and at job creation for an entry whose
/// `enableIf` failed, which stops the Step.
pub(crate) fn step4_environment_set(
    envs: &Environments<'_>,
    state: &mut StepState<'_>,
    staged: &mut StagedErrors,
) {
    // Per Environment: whether an entry disables it, requests it, or has
    // an `enableIf` that failed (reported at step 2, which stops the Step)
    // or, before the Job is created, is not known.
    let mut entry = vec![(false, false, false); envs.len()];
    for e in &state.entries {
        // A disabled entry naming several disables each (§3.2.1 item 3). An
        // enabled one is an error (step 3), which stops the Step, so what it
        // requests here is never used.
        for &c in e.target.targets() {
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
    }
    for (c, env) in state.envs.iter_mut().enumerate() {
        let (disabled, requested, failed) = entry[envs.reached_environment(c)];
        env.entry = KnownEntry::from_entry_flags(disabled, requested, failed);
        // Before step 6, as if its own `enableIf` is `true`.
        env.status = match envs.get(c).step_status(env.entry, true) {
            KnownStatus::Known(status) => Some(status),
            KnownStatus::NotKnown => Some(EnvironmentStatus::NotKnown),
            KnownStatus::NotConsidered => None,
        };
    }
}

/// §7.4.1 step 5: the Step's effective values (§3.2.2), constraints 5 and 7.
///
/// They are computed for each Environment in the Step's set, with
/// constraint 5 (an entry's keys) and constraint 7 (every parameter without
/// a `default` supplied); before the Job is created, not for one whose
/// values an entry whose `enableIf` is not known may supply
/// ([`StepState::environment_values_unknown`]). One error lists the attachments' missing
/// parameters and one the `jobEnvironments` entries', each filed under the first
/// Environment it lists. An attachment no enabled entry can reach (§3.2.1
/// items 3 and 4) is reported once, at the attachment
/// ([`report_unreachable_attachments`]), and one named like a
/// `stepEnvironments` entry of the Step (§3.2.1 item 5) gets an error of
/// its own.
pub(crate) fn step5_effective_values<'a>(
    sub: &Submission<'_>,
    envs: &Environments<'a>,
    state: &mut StepState<'a>,
    staged: &mut StagedErrors,
) {
    let none = BTreeMap::new();
    // The attachments' missing parameters, then the `jobEnvironments` entries', each
    // with the first Environment that has some.
    let mut missing: [(Vec<_>, Option<usize>); 2] = Default::default();
    let mut step_env_names: Option<HashSet<&str>> = None;
    for c in 0..envs.len() {
        // A `jobEnvironments` entry whose name an earlier one has gets no values
        // of its own. Before the Job is created, neither does one whose
        // values an entry whose `enableIf` is not known may supply.
        if state.envs[c].status != Some(EnvironmentStatus::Entered)
            || envs.reached_environment(c) != c
            || state.environment_values_unknown(c)
        {
            continue;
        }
        let de = envs.get(c);
        let pending = de.values_for_step(
            state.supplied_for_environment(c, &none).as_ref(),
            &sub.default_symtab,
            sub.budgets,
            sub.known.is_some(),
            staged.at(Stage::Step5, state.index, c),
        );
        let attached = envs.attachments.is_attached(c);
        let names = &pending.missing;
        if !names.is_empty() && !(attached && envs.attachments.is_unreachable(c)) {
            let step_env_names = step_env_names.get_or_insert_with(|| {
                let st = state.template;
                st.step_environments
                    .iter()
                    .flatten()
                    .map(|e| e.name.as_str())
                    .collect()
            });
            if attached && step_env_names.contains(de.name) {
                staged.at(Stage::Step5, state.index, c).add(
                    &state.path,
                    environment_templates::named_like_step_environment_message(
                        de.env, &de.label, names,
                    ),
                );
            } else {
                let (list, first) = &mut missing[usize::from(!attached)];
                list.push((de.label.clone(), names.clone()));
                first.get_or_insert(c);
            }
        }
        state.envs[c].pending = Some(pending);
    }
    for ((list, first), why) in missing
        .into_iter()
        .zip([EVERY_ATTACHED_ENVIRONMENT, EVERY_JOB_ENVIRONMENT])
    {
        report_missing_parameters(
            &state.path,
            &state.template.name,
            &list,
            why,
            staged.at(Stage::Step5, state.index, first.unwrap_or(NO_SINGLE_INDEX)),
        );
    }
}

/// §7.4.1 step 6: the Environments' own `enableIf`s and groups (§4 items
/// 6 and 7).
///
/// First each Step Environment's, in the Step's template scope (§7.3.2),
/// as step 2 resolves an entry's: one that is `false` is disabled, and one
/// that fails is reported and kept. In a Job Template that does not list
/// `ENV_PARAMS` a Step Environment has no `enableIf` (§4 item 4), so one
/// that a template edited in code carries is not read. Then the
/// Environments of the Job the Step's Sessions would enter, attached ones
/// first, in the Job's Environment order, by
/// [`template::decide_job_environments`] with every document known, each
/// under its own document's profile (one from a document that does not
/// list `ENV_PARAMS` has no `enableIf` and no group): one whose `exclusiveGroup` an earlier one that remains in the
/// Step's set already has is `Superseded`, and its own `enableIf` is still
/// evaluated with the Step's values, only to report an error, which also
/// decides whether its `hostRequirements` are resolved for the Step at step
/// 8 ([`DeclaringEnvironment::superseded_requirements_resolved`]); any other's is
/// decided with the Step's values ([`DeclaringEnvironment::decide_enable_if`]),
/// so one whose `enableIf` is `false` is `Disabled`, and one it does not
/// disable takes its group. A `jobEnvironments` entry whose name an earlier one has
/// gets no decision of its own: one that step 4 enters takes the first's.
pub(crate) fn step6_enable_ifs_and_groups(
    sub: &Submission<'_>,
    envs: &Environments<'_>,
    state: &mut StepState<'_>,
    staged: &mut StagedErrors,
) {
    let st = state.template;
    // Without ENV_PARAMS in the Job Template no Step Environment has an
    // `enableIf` (§4 item 4); only a template built or edited in code can
    // carry one, and it is not read. Each Environment of the Job follows
    // its own document, below.
    let lists_env_params = sub
        .job_template
        .profile()
        .has_extension(crate::types::ModelExtension::EnvParams);
    for (j, env) in st
        .step_environments
        .iter()
        .flatten()
        .enumerate()
        .filter(|_| lists_env_params)
    {
        if let Some(known) = &sub.known {
            if !env
                .enable_if
                .as_ref()
                .is_some_and(|f| field_reads_only(f, &state.symtab, sub.ctx))
            {
                state.step_environments_enabled[j] =
                    known.enable_ifs.step_environment(state.index, j);
                continue;
            }
        }
        let path = path_index(&path_field(&state.path, "stepEnvironments"), j);
        // Step Environments come after every Environment of the Job in the
        // Job's Environment order.
        let errors = staged.at(Stage::Step6, state.index, envs.len() + j);
        let enabled = resolve_enable_if(
            env.enable_if.as_ref(),
            &state.symtab,
            sub.ctx,
            &path,
            errors,
        );
        state.step_environments_enabled[j] = Some(enabled != Some(false));
    }
    let pending = |c: usize| {
        let Some(pending) = &state.envs[c].pending else {
            unreachable!("step 5 gives every entered Environment values")
        };
        pending
    };
    let ctx = |c: usize| -> &ValidationContext { &sub.candidates[c].ctx };
    let base = |c: usize| envs.get(c).enable_if_base(sub, c, ctx(c));
    // A Step's set is decided again where step 4 entered an Environment,
    // and, before the Job is created, where it may (`NotKnown`, which job
    // creation gives only a stopped Step, which does not take step 6).
    let decides: Vec<bool> = (0..envs.len())
        .map(|c| {
            // A Step that names it ambiguously, with an entry not known to be
            // disabled, is stopped at job creation whatever that entry is
            // (§3.2.1 item 3; a disabled one for an `ALWAYS` one is an
            // error), so it decides nothing for it.
            envs.reached_environment(c) == c
                && !state.names_environment_ambiguously(c)
                && matches!(
                    state.envs[c].status,
                    Some(EnvironmentStatus::Entered | EnvironmentStatus::NotKnown)
                )
        })
        .collect();
    // Per Environment of the Job: for a superseded one, whether its
    // `hostRequirements` are resolved for the Step (step 8), and whether
    // that was decided.
    let mut resolves_requirements = vec![false; envs.len()];
    let mut decided = vec![false; envs.len()];
    let decisions = template::decide_job_environments(
        (0..envs.len()).map(|c| {
            // A `jobEnvironments` entry whose name an earlier one has, or one that
            // step 4 does not enter, is not decided again.
            let de = envs.get(c);
            (de.env, de.lists_env_params, state.envs[c].entry, decides[c])
        }),
        true,
        |c| {
            let de = envs.get(c);
            if let Some(known) = &sub.known {
                return known.environment_enabled(sub, envs, state, c);
            }
            Some(de.decide_enable_if(pending(c), &st.name, base(c), ctx(c)) != EnableIf::Disabled)
        },
        |c| {
            // Its own `enableIf` is evaluated for the Step only to report an
            // error (§4 item 7); before the Job is created, only where it
            // reads nothing that is not known then.
            let de = envs.get(c);
            let evaluated = sub.known.is_none()
                || de.env.enable_if.as_ref().is_none_or(|field| {
                    de.enable_if_reads_only(field, pending(c), base(c), ctx(c))
                });
            if evaluated {
                decided[c] = true;
                resolves_requirements[c] =
                    de.superseded_requirements_resolved(pending(c), &st.name, base(c), ctx(c));
            }
        },
    );
    for (c, decision) in decisions.into_iter().enumerate() {
        if !decides[c] {
            continue;
        }
        let env = &mut state.envs[c];
        env.status = match decision.status {
            KnownStatus::Known(status) => Some(status),
            KnownStatus::NotKnown => Some(EnvironmentStatus::NotKnown),
            // `decides` holds only for one that step 4 considers.
            KnownStatus::NotConsidered => None,
        };
        env.superseded_by = decision.superseded_by;
        env.resolves_superseded_requirements = resolves_requirements[c];
        env.superseded_decided = decided[c];
    }
    // A `jobEnvironments` entry whose name an earlier one has, which step 4 enters,
    // follows the first's decision: no entry reaches it, so it has no values
    // of its own for an `enableIf` to read.
    for c in 0..envs.len() {
        let first = envs.reached_environment(c);
        if first != c
            && matches!(
                state.envs[c].status,
                Some(EnvironmentStatus::Entered | EnvironmentStatus::NotKnown)
            )
        {
            state.envs[c].status = state.envs[first].status;
            state.envs[c].superseded_by = state.envs[first].superseded_by;
        }
    }
}

/// What is known before the Job is created (§7.6 rule 5), with which
/// `check_environment_templates` takes §7.4.1's steps in place of the
/// values job creation resolves ([`Submission::known`]).
pub(crate) struct KnownInputs {
    /// The Job Template's `enableIf`s, as template validation knows them,
    /// with `Job.EnvNames` the combined Job's: what the steps read for an
    /// `enableIf` that reads a value not known before the Job is created
    /// (one that reads only what is known is resolved as at job creation).
    pub(crate) enable_ifs: tvfs::KnownEnableIfs,
    /// Each attached Environment's own `enableIf`, as its Environment
    /// Template's validation knows it, with `Job.EnvNames` the combined
    /// Job's.
    pub(crate) attached: Vec<Option<bool>>,
    /// `Job.EnvNames`, the combined Job's (§7.4.1 step 1), with which the
    /// fields that read it are checked again ([`super::environment_templates`]).
    pub(crate) env_names: ExprValue,
}

impl KnownInputs {
    /// What Environment `c`'s own `enableIf` is known to be for the Step of
    /// `state`. Where the Environment certainly applies to the Step (step 4
    /// left it `Entered`) and the `enableIf` reads
    /// only `Job.EnvNames` and the Step's values for it that are known, it
    /// is decided by job creation's own evaluator
    /// ([`DeclaringEnvironment::decide_enable_if`]), which records its error
    /// and its `ALWAYS` rule for the Step; otherwise by
    /// [`tv::known_enable_if_for_step`], the rule template validation
    /// reads: `true` where it reads a value of the Step's that is missing or
    /// a literal that does not convert, which job creation does not evaluate
    /// (§3.2.2 item 2). For one with `activation: ALWAYS`, which cannot be
    /// disabled, it is `Some(true)`; one known to be `false` for the Step
    /// is recorded for the error job creation reports (§4 item 4, §3.2.2
    /// item 6), [`DeclaringEnvironment::report_enable_if_errors`]. One that
    /// has no `enableIf`, as in a document that does not list `ENV_PARAMS`,
    /// is known to be `true`.
    pub(crate) fn environment_enabled(
        &self,
        sub: &Submission<'_>,
        envs: &Environments<'_>,
        state: &StepState<'_>,
        c: usize,
    ) -> Option<bool> {
        let de = envs.get(c);
        let ctx = &sub.candidates[c].ctx;
        // One that reads only what is known before the Job is created, its
        // values for the Step included, is decided as at job creation, by
        // its own evaluator, which records an error for the Step.
        if let (Some(field), true) = (de.env.enable_if.as_ref(), de.lists_env_params) {
            let empty = PendingValues {
                values: None,
                known: Vec::new(),
                deferred: Vec::new(),
                missing: Vec::new(),
            };
            let pending = state.envs[c].pending.as_ref().unwrap_or(&empty);
            let base = de.enable_if_base(sub, c, ctx);
            // Only where step 4 leaves it `Entered` for the Step, so that job
            // creation evaluates it for the Step too.
            let applies = state.envs[c].status == Some(EnvironmentStatus::Entered);
            if applies && de.enable_if_reads_only(field, pending, base, ctx) {
                let decided = de.decide_enable_if(pending, &state.template.name, base, ctx);
                return Some(decided != EnableIf::Disabled);
            }
        }
        let none = BTreeMap::new();
        let supplied = state.supplied_for_environment(c, &none);
        let reads = tv::enable_if_reads(de.env, ctx);
        let attached = self.attached.len();
        let known = if c < attached {
            self.attached[c]
        } else {
            self.enable_ifs.job_environment(c - attached)
        };
        let enabled = tv::known_enable_if_for_step(known, &reads, supplied.map(|s| s.params));
        if de.env.activation().can_be_disabled() {
            return enabled;
        }
        if enabled == Some(false) {
            de.always_disabled
                .borrow_mut()
                .push(state.template.name.clone());
        }
        Some(true)
    }
}

/// The errors of the Environments' own `enableIf`s that are about no single
/// Step (§7.4.1 step 6): first each `enableIf` of an Environment of the
/// Job that no Step evaluated, under its document's profile, evaluated once for the Job
/// ([`DeclaringEnvironment::evaluate_enable_if_for_job`]), filed after every
/// Step's errors of step 6; then each failed evaluation, reported once for
/// all the Steps it was evaluated for, and each `ALWAYS` Environment's
/// `enableIf` that is `false` for some Step, each filed under the first
/// Step it names. A `jobEnvironments` entry whose name an earlier one has (a
/// template-validation error) is reached by no Step, so its `enableIf` is
/// evaluated for the Job too. Before the Job is created
/// ([`Submission::known`]) one is evaluated for the Job only where
/// `no_step_evaluates(c)`, that is, where it is certain that no Step
/// evaluates it at job creation either, and it reads only `Job.EnvNames`
/// and its Environment's own values; job creation passes `|_| true`.
pub(crate) fn report_enable_if_errors(
    sub: &Submission<'_>,
    envs: &Environments<'_>,
    no_step_evaluates: impl Fn(usize) -> bool,
    staged: &mut StagedErrors,
) {
    let step_index: HashMap<&str, usize> = sub
        .job_template
        .steps
        .iter()
        .enumerate()
        .map(|(i, st)| (st.name.as_str(), i))
        .collect();
    for c in 0..envs.len() {
        let de = envs.get(c);
        let ctx = &sub.candidates[c].ctx;
        let base = de.enable_if_base(sub, c, ctx);
        // Before the Job is created, only where no Step can evaluate it at
        // job creation, and it reads nothing but `Job.EnvNames` and its own
        // `Env.*` values, which are unresolved here as there.
        let for_the_job = sub.known.is_none()
            || no_step_evaluates(c)
                && de.env.enable_if.as_ref().is_some_and(|field| {
                    expr_field::accessed_symbols(field, &ExprFieldEval::for_template_scope(ctx))
                        .is_some_and(|symbols| symbols_bound(&symbols, base, true))
                });
        if for_the_job {
            de.evaluate_enable_if_for_job(base, ctx, staged.at(Stage::Step6, NO_SINGLE_INDEX, c));
        }
        de.report_enable_if_errors(|first, path, message| {
            let i = step_index.get(first).copied().unwrap_or(NO_SINGLE_INDEX);
            staged.at(Stage::Step6, i, c).add(&path, message);
        });
    }
}

/// §3.2 constraint 7 for the attachments no enabled entry can reach (§3.2.1
/// items 3 and 4, and every attachment to a Job Template that does not
/// list `ENV_PARAMS`, §3.2 item 3): one error at each with parameters without a
/// `default` ([`environment_templates::Attachments::report_unreachable`]), where it
/// applies to some Step of `states` that is not stopped (its status after
/// step 4 is not `Declined`, and so is `Entered`, `Disabled` or
/// `Superseded` after step 6), filed after every Step's errors of step 5.
/// Whether it applies does not depend on its own `enableIf` (§3.2
/// constraint 7), so before the Job is created, where step 6 may leave its
/// status `NotKnown`, it applies to a Step where step 4 alone certainly
/// enters it.
pub(crate) fn report_unreachable_attachments(
    envs: &Environments<'_>,
    states: &[StepState<'_>],
    staged: &mut StagedErrors,
) {
    use EnvironmentStatus::{Disabled, Entered, Superseded};
    let applies = |doc: usize| {
        states.iter().any(|state| {
            let env = &state.envs[doc];
            !state.stopped
                && (matches!(env.status, Some(Entered | Disabled | Superseded))
                    || envs.get(doc).step_status(env.entry, true) == KnownStatus::Known(Entered))
        })
    };
    envs.attachments
        .report_unreachable(applies, |doc, path, message| {
            staged
                .at(Stage::Step5, NO_SINGLE_INDEX, doc)
                .add(path, message);
        });
}

/// The scope in which the Step Environments' `enableIf`s of `state`, a
/// stopped Step, are evaluated for the Job: the Step's template scope with
/// each `let` binding `unresolved[T]` of the type template validation gives
/// it ([`tvfs::step_template_scope`]), its static type, not the type of the
/// value job creation computed, which for `[1] if Param.F else []` is
/// narrower (§4 item 6). `None` when pass 8 reports any error in the
/// Step's `let` bindings, or leaves a binding's name unbound, or the name
/// cannot be bound here, so a binding's static type may not be known: for
/// example under a caller budget lower than the one the template was
/// validated with, or, in a template edited after validation, an
/// expression only template validation rejects or a binding named like a
/// scope root.
fn bindings_unresolved(sub: &Submission<'_>, state: &StepState<'_>) -> Option<SymbolTable> {
    let typed = tvfs::step_template_scope(sub.job_template, sub.ctx, state.template)?;
    let mut symtab = state.symtab.clone();
    for name in tvfs::let_name_strs(state.template.let_bindings.as_deref()) {
        let t = typed.get_value(name)?.expr_type();
        symtab.set(name, ExprValue::unresolved(t)).ok()?;
    }
    Some(symtab)
}

/// §4 item 6: at job creation, the Step Environments' `enableIf`s of
/// `state`, a Step that is [`stopped`](StepState::stopped), so that step 6
/// evaluates none of them, evaluated once for the Job: in the Step's
/// template scope with `Step.Name` concrete and every `let` binding as
/// `unresolved[T]` of the type template validation gives it
/// ([`bindings_unresolved`]); none is evaluated when a binding's type is not
/// known. An error is reported only where it holds whatever those values
/// are, except a budget error ([`expr_field::resolve_partially`]), filed
/// after every Step's
/// errors of step 6 and the Environments of the Job evaluated for it, by Step
/// and then entry, and the result is discarded. In a Job Template that does
/// not list `ENV_PARAMS` a Step Environment has no `enableIf` (§4 item 4).
pub(crate) fn evaluate_step_environment_enable_ifs_for_job(
    sub: &Submission<'_>,
    envs: &Environments<'_>,
    state: &StepState<'_>,
    staged: &mut StagedErrors,
) {
    if !sub
        .job_template
        .profile()
        .has_extension(crate::types::ModelExtension::EnvParams)
    {
        return;
    }
    let mut symtab: Option<Option<SymbolTable>> = None;
    let ev = ExprFieldEval::for_template_scope(sub.ctx);
    for (j, env) in state
        .template
        .step_environments
        .iter()
        .flatten()
        .enumerate()
    {
        let Some(field @ ExprField::Expression(_)) = env.enable_if.as_ref() else {
            continue;
        };
        let Some(symtab) = symtab.get_or_insert_with(|| bindings_unresolved(sub, state)) else {
            // A binding's static type is not known, so no error could be
            // shown to hold whatever the bindings are.
            return;
        };
        // Before the Job is created, only one that reads nothing but what
        // the Step's known scope binds, with its `let` bindings unresolved
        // as at job creation.
        if sub.known.is_some()
            && !expr_field::accessed_symbols(field, &ev)
                .is_some_and(|symbols| symbols_bound(&symbols, symtab, false))
        {
            continue;
        }
        if let Err(msg) = expr_field::resolve_partially(field, &ExprType::BOOL, symtab, &ev) {
            let path = path_index(&path_field(&state.path, "stepEnvironments"), j);
            // One position per Step, after the Environments of the Job, so two
            // stopped Steps' errors follow the template's order.
            staged
                .at(
                    Stage::Step6,
                    NO_SINGLE_INDEX,
                    envs.len().saturating_add(state.index),
                )
                .add(
                    &path_field(&path, "enableIf"),
                    with_note(&msg, STEP_ENABLE_IF_FOR_THE_JOB_NOTE),
                );
        }
    }
}

/// §7.4.1 step 7: the value checks (§3.2 constraint 6).
///
/// They are made for each Environment with values from step 5 that the
/// Step's Sessions enter after step 6, whose values the Step keeps when
/// they pass. A disabled one's are not checked (§3.2.2).
pub(crate) fn step7_value_checks<'a>(
    envs: &Environments<'a>,
    state: &mut StepState<'a>,
    staged: &mut StagedErrors,
) {
    let name = &state.template.name;
    for (c, env) in state.envs.iter_mut().enumerate() {
        if env.status != Some(EnvironmentStatus::Entered) {
            continue;
        }
        if let Some(pending) = env.pending.take() {
            env.values =
                envs.get(c)
                    .commit_values(pending, name, staged.at(Stage::Step7, state.index, c));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::validate_v2023_09::format_strings::add_params;

    /// `job::bind_environment_parameter` binds a value of each parameter
    /// type, in the transport form job creation keeps it in, with the types
    /// template validation gives its names (`add_params`), with and without
    /// a host: the two stages read an Environment's values alike.
    #[test]
    fn bound_values_have_the_types_template_validation_gives_them() {
        use JobParameterType as T;
        for (pt, text) in [
            (T::String, "s"),
            (T::Int, "3"),
            (T::Float, "3.10"),
            (T::Path, "/a"),
            (T::Bool, "true"),
            (T::RangeExpr, "1-3"),
            (T::ListString, "[\"a\"]"),
            (T::ListInt, "[1]"),
            (T::ListFloat, "[1.5]"),
            (T::ListPath, "[\"/a\"]"),
            (T::ListBool, "[true]"),
            (T::ListListInt, "[[1]]"),
        ] {
            let value = to_transport(pt, coerce_from_str(text, pt).unwrap());
            for host in [false, true] {
                let mut expected = SymbolTable::new();
                add_params(&mut expected, "Env.", [("P", pt)], host);
                let mut bound = SymbolTable::new();
                let mut identity =
                    |s: &str| Ok::<_, String>(ExprValue::new_path(s, PathFormat::Posix));
                let map = host.then_some(&mut identity as job::MapPath<'_, String>);
                job::bind_environment_parameter(&mut bound, "P", &value, map, |e| e).unwrap();
                for key in ["Env.Param.P", "Env.RawParam.P"] {
                    // `add_params` binds `unresolved[T]` of the type.
                    let want = expected.get_value(key);
                    let got = bound
                        .get_value(key)
                        .map(|v| ExprValue::unresolved(v.expr_type()));
                    assert_eq!(got.as_ref(), want, "{pt:?} host {host}: {key}");
                }
            }
        }
    }
}
