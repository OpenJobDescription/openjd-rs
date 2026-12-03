// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Pass 11: validate or reject `ENV_PARAMS` features (RFC 0010).
//!
//! Seven schema additions are gated by the `ENV_PARAMS` extension:
//! - `envParameterDefinitions` on an `<Environment>` (§4 item 3, §4.5);
//! - `activation` on an `<Environment>` (§4 item 4);
//! - `hostRequirements` on an `<Environment>` (§4 item 5);
//! - `enableIf` on an `<Environment>` (§4 item 6), on every position,
//!   whose value pass 8 checks;
//! - `exclusiveGroup` on an `<Environment>` (§4 item 7);
//! - the `step:` form of a `<StepDependency>`, a synonym of `dependsOn:`
//!   whose Step rules are pass 6's (§3.2 item 2);
//! - the `environment:` form of a `<StepDependency>` (§3.2).
//!
//! A document that lists `ENV_PARAMS` must also list `EXPR` (§1.1 item 3,
//! §1.2 item 3); [`check_expr_prerequisite`] rejects one that does not
//! before any pass runs, so every rule here and in pass 8 takes `EXPR` as
//! listed wherever `ENV_PARAMS` is.
//!
//! Without the extension each use is an error. With it, this pass checks
//! the structural rules that do not involve format strings:
//!
//! - §4, after item 10: no `envParameterDefinitions`, `activation`,
//!   `hostRequirements` or `exclusiveGroup` on a `stepEnvironments` entry;
//! - §4 item 3 constraints 1–3: 1–50 definitions with unique names, and
//!   §4.5 item 2: each definition's own checks, those of the Job Parameter
//!   of the same type (every type is available, since `EXPR` is listed),
//!   which include those of a `userInterface`, `objectType`, or `dataFlow`
//!   (permitted, and informational);
//! - §4 item 7: an `exclusiveGroup` is an `<Identifier>` (§7.1), and not on
//!   an Environment with `activation: ALWAYS` (constraint 1);
//! - §4 item 4: an Environment with `activation: ALWAYS`, which cannot be
//!   disabled (§3.2.2 item 6), whose own `enableIf` is known to be `false`
//!   ([`KnownEnableIfs`], the value passes 8 and 10 read) is an error;
//! - §4.1: the name an `environment:` entry gives is an `<EnvironmentName>`.
//!
//! §3.2 constraint 1 (exactly one of `dependsOn`, `step`, and
//! `environment`) is checked with the other dependency rules in pass 6.
//! Format-string values, `default`s, and `enableIf` expressions are checked
//! against their scopes in pass 8, which reads the [`IndexedJobEnvironments`] this
//! module builds. §3.2 constraints 2 to 8 and literal values are not
//! checked.

use super::helpers::{validate_environment_name, validate_parameter_definitions, EnvPlacement};
use std::collections::{BTreeMap, HashMap, HashSet};

use super::EffectiveLimits;
use crate::error::{path_field, path_index, PathElement, ValidationErrors};
use crate::template::{
    Environment, EnvironmentParameterDefinition, EnvironmentParameterValue, EnvironmentTemplate,
    JobTemplate, KnownApplicability, KnownEntry,
};
use crate::types::{ModelExtension, ValidationContext};

use super::format_strings::KnownEnableIfs;
use crate::template::is_identifier;

/// §4 item 3 constraint 2: at most 50 definitions on an Environment.
/// Fixed by the spec; not raised by `FEATURE_BUNDLE_1`.
const MAX_ENV_PARAMS: usize = 50;

/// One `jobEnvironments` entry, indexed for pass 8's checks of the
/// entries that name it. Built once per template, so each lookup is O(1)
/// and the Environment's `enableIf` is parsed once.
pub(crate) struct IndexedJobEnvironment<'a> {
    /// The Environment.
    pub(crate) env: &'a Environment,
    /// What its own `enableIf` is known to be (§7.6 rule 5).
    enabled: Option<bool>,
    /// The names of the definitions its `enableIf` reads
    /// ([`enable_if_reads`]).
    read_names: HashSet<&'a str>,
    /// The definitions by name; for a duplicated name, the first.
    pub(crate) defs: HashMap<&'a str, &'a EnvironmentParameterDefinition>,
    /// The declared names in written order, each once.
    names: Vec<&'a str>,
}

/// The [`IndexedJobEnvironment`] of each `jobEnvironments` entry, looked up by the
/// name an `environment:` entry gives: the first entry of a duplicated
/// name.
pub(crate) struct IndexedJobEnvironments<'a> {
    names: HashMap<&'a str, usize>,
    envs: Vec<IndexedJobEnvironment<'a>>,
}

impl<'a> IndexedJobEnvironments<'a> {
    /// The Job Environment an entry naming `name` refers to.
    pub(crate) fn get(&self, name: &str) -> Option<&IndexedJobEnvironment<'a>> {
        self.index_of(name).map(|k| &self.envs[k])
    }

    /// The index of the Job Environment an entry naming `name` refers to.
    fn index_of(&self, name: &str) -> Option<usize> {
        self.names.get(name).copied()
    }
}

/// The [`IndexedJobEnvironments`] of `jt`, empty when it does not list `ENV_PARAMS`: pass
/// 11 then rejects every `environment:` entry and Environment parameter.
pub(crate) fn index_job_environments<'a>(
    jt: &'a JobTemplate,
    ctx: &ValidationContext,
    known: &KnownEnableIfs,
) -> IndexedJobEnvironments<'a> {
    let envs: &[Environment] = if ctx.profile.has_extension(ModelExtension::EnvParams) {
        jt.job_environments.as_deref().unwrap_or(&[])
    } else {
        &[]
    };
    let index = |(k, env): (usize, &'a Environment)| {
        let mut defs = HashMap::new();
        let mut names = Vec::new();
        for d in env.env_parameter_definitions.iter().flatten() {
            if !defs.contains_key(d.name()) {
                defs.insert(d.name(), d);
                names.push(d.name());
            }
        }
        let reads = enable_if_reads(env, ctx);
        IndexedJobEnvironment {
            env,
            enabled: known.job_environment(k),
            read_names: reads.iter().map(|d| d.name()).collect(),
            defs,
            names,
        }
    };
    let mut names = HashMap::new();
    for (k, env) in envs.iter().enumerate() {
        names.entry(env.name.as_str()).or_insert(k);
    }
    IndexedJobEnvironments {
        names,
        envs: envs.iter().enumerate().map(index).collect(),
    }
}

impl IndexedJobEnvironment<'_> {
    /// Which of a Step's values for the Environment job creation certainly
    /// resolves, where `entry` is what is known of the Step's
    /// `environment:` entry for it. Pass 8 checks those values in full and
    /// the others only for names that resolve nowhere and exceeded budgets
    /// (Template Schemas §7.4.2, as the RFC 0011 change to the
    /// specification proposes it), since a check before job creation reports only a violation
    /// that holds whatever the values unknown then turn out to be (the
    /// checked-at paragraph of §3.2; §7.6 rule 5).
    ///
    /// A value is certainly resolved only when the Step is certainly not
    /// left out of the Environment and the Environment applies to it: the
    /// entry is absent or known to be enabled (a disabled one supplies
    /// nothing, §3.2 item 3.2, and one not known may be disabled), the
    /// Environment applies to the Step (constraint 7), and it has no
    /// `exclusiveGroup` (§4 item 7: an attached Environment of its group
    /// may come first and supersede it). Then every value is resolved when
    /// the Environment is [certainly entered](Environment::certainly_entered)
    /// with its own `enableIf` (its `activation` is `ALWAYS`, which cannot be
    /// disabled, or the `enableIf` is known to be `true`), and otherwise the
    /// values that `enableIf` reads, since evaluating it for the Step needs
    /// them (§3.2.2 item 2). Decided once for the entry; the result tells a
    /// parameter's name in O(1).
    pub(crate) fn certainly_resolved(&self, entry: KnownEntry) -> impl Fn(&str) -> bool + '_ {
        let applies = matches!(entry, KnownEntry::Absent | KnownEntry::Enabled)
            && self.env.effective_exclusive_group().is_none()
            && self.env.applies(true, entry) == KnownApplicability::Applies;
        let all = applies && self.env.certainly_entered(self.enabled, entry);
        move |name| all || (applies && self.read_names.contains(name))
    }
}

/// For each `jobEnvironments` entry, the names of its parameters whose
/// `default` some Step is known to take (§4.5 item 2): a Step whose first
/// `environment:` entry naming the Environment (§3.2 constraint 3 forbids
/// a second) does not supply the parameter, or that has no such entry, and
/// for which job creation [certainly resolves](IndexedJobEnvironment::certainly_resolved)
/// the value. Empty for an entry that is not the one its name resolves to
/// (a duplicated name, reported elsewhere), which no Step's entry reaches.
/// One pass over the Steps' `dependencies` entries, each checked against
/// at most the 50 definitions of the Environment it names.
pub(crate) fn defaults_taken<'a>(
    jt: &JobTemplate,
    job_envs: &IndexedJobEnvironments<'a>,
    known: &KnownEnableIfs,
) -> Vec<HashSet<&'a str>> {
    let mut taken = vec![HashSet::new(); job_envs.envs.len()];
    // The number of Steps with an entry naming each Environment.
    let mut with_entry = vec![0usize; job_envs.envs.len()];
    let mut take =
        |k: usize,
         entry: KnownEntry,
         supplied: Option<&BTreeMap<String, EnvironmentParameterValue>>| {
            let index = &job_envs.envs[k];
            let resolved = index.certainly_resolved(entry);
            for &name in &index.names {
                if !supplied.is_some_and(|p| p.contains_key(name)) && resolved(name) {
                    taken[k].insert(name);
                }
            }
        };
    for (i, step) in jt.steps.iter().enumerate() {
        let mut seen = HashSet::new();
        for (j, d) in step.dependencies.iter().flatten().enumerate() {
            let Some(name) = d.environment().filter(|n| seen.insert(*n)) else {
                continue;
            };
            let Some(k) = job_envs.index_of(name) else {
                continue;
            };
            with_entry[k] += 1;
            let entry = KnownEntry::from_known_enable_if(known.entry(i, j));
            take(k, entry, d.parameters.as_ref().map(|p| &p.0));
        }
    }
    // The Steps with no entry take the defaults alike.
    for (k, n) in with_entry.into_iter().enumerate() {
        let reached = job_envs.index_of(job_envs.envs[k].env.name.as_str()) == Some(k);
        if reached && n < jt.steps.len() {
            take(k, KnownEntry::Absent, None);
        }
    }
    taken
}

/// The prerequisite of `ENV_PARAMS`: a document that lists it must also
/// list `EXPR` (Template Schemas §1.1 item 3; §1.2 item 3 gives an
/// Environment Template the same prerequisites). `section` is the item
/// the message cites. Reports at `extensions` and returns `false` when
/// the document breaks the rule; the caller then runs no other pass, so
/// every other check here, in pass 8, and at job creation may take `EXPR`
/// as listed wherever `ENV_PARAMS` is.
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
    known: &KnownEnableIfs,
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
                known.job_environment(i),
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
                    known.step_environment(i, j),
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
            validate_environment_name(name, &path_field(&dep_path, "environment"), &limits, errors);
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
        super::format_strings::known_environment_template_enable_if(et, ctx),
        &limits,
        errors,
    );
}

/// The `ENV_PARAMS` fields of one Environment: where each is permitted
/// (§4 items 3–7, and the paragraph after item 10), then, where they are,
/// the rules of `activation` (§4 item 4), `exclusiveGroup` (§4 item 7) and
/// `envParameterDefinitions` (§4 item 3, §4.5). `enabled` is what its
/// `enableIf` is known to be (§7.6 rule 5). An `enableIf`'s value, and the
/// format strings of `hostRequirements`, are checked by pass 8, and their
/// §3.3 structure by pass 6.
fn check_environment(
    env: &Environment,
    env_path: &[PathElement],
    placement: EnvPlacement,
    active: bool,
    enabled: Option<bool>,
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
    // §4 item 4 and §3.2.2 item 6: an `ALWAYS` Environment cannot be
    // disabled, and an `enableIf` known to be `false` is known here (§7.6
    // rule 5). Any other is decided at job creation.
    if !env.activation().can_be_disabled() && enabled == Some(false) {
        errors.add(
            &path_field(env_path, "enableIf"),
            format!(
                "Environment '{}' has activation ALWAYS, so it cannot be disabled, but its \
                 enableIf is false for every Step (Template Schemas §4 item 4).",
                env.name
            ),
        );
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
    validate_parameter_definitions(
        defs,
        &path_field(env_path, "envParameterDefinitions"),
        MAX_ENV_PARAMS,
        EnvironmentParameterDefinition::name,
        |def, def_path, errors| check_definition(def, def_path, limits, errors),
        errors,
    );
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
    // to one that is allowed. §4.5: `userInterface`,
    // `objectType`, and `dataFlow` are permitted, with the shape and
    // constraints of the Job Parameter of the same type (checked by
    // `validate_definition` below); they are informational and change
    // nothing about job creation or how the Job runs.
    //
    // §4.5 item 2: the definition's own constraints, as for the Job
    // Parameter of the same type. Decode keeps the `default` out of
    // `definition`; pass 8 checks a format-string one, and a literal one
    // is not checked.
    if let Err(msgs) = def.definition.validate_definition(limits) {
        for m in msgs {
            errors.add(def_path, m);
        }
    }
}

/// The definitions of `env`'s parameters that its own `enableIf` (§4 item
/// 6) reads, through `Env.Param.*` or `Env.RawParam.*`; none
/// for an `enableIf` that is absent, a scalar, or does not parse.
pub(crate) fn enable_if_reads<'a>(
    env: &'a Environment,
    ctx: &ValidationContext,
) -> Vec<&'a EnvironmentParameterDefinition> {
    use crate::template::expr_field::{self, ExprField, ExprFieldEval};
    let Some(field @ ExprField::Expression(_)) = &env.enable_if else {
        return Vec::new();
    };
    let Some(symbols) =
        expr_field::accessed_symbols(field, &ExprFieldEval::for_template_scope(ctx))
    else {
        return Vec::new();
    };
    let defs = env.env_parameter_definitions.as_deref().unwrap_or(&[]);
    let mut out: Vec<&EnvironmentParameterDefinition> = Vec::new();
    for symbol in &symbols {
        let Some(rest) = symbol
            .strip_prefix("Env.Param.")
            .or_else(|| symbol.strip_prefix("Env.RawParam."))
        else {
            continue;
        };
        let name = rest.split('.').next().unwrap_or(rest);
        out.extend(defs.iter().find(|d| d.name() == name));
    }
    out
}
