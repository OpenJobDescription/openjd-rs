// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Each Step's Environments (`ENV_PARAMS`), decided by job creation in the
//! steps of Template Schemas §7.4.1.
//!
//! Job creation keeps one [`StepState`] per Step and takes the steps in
//! order, each a function named after it: [`step2_entry_enable_ifs`],
//! [`step3_resolve_entries`] and [`step4_environment_set`]. Each Job
//! Environment, in the Job's Environment order ([`Environments`]), is a
//! [`DeclaringEnvironment`]. See `specs/model/job-creation.md`,
//! "Environments and their values (ENV_PARAMS)".

use std::collections::{HashMap, HashSet};

use openjd_expr::{ExprType, ExprValue, SymbolTable};

use crate::error::{path_field, path_index, PathElement, ValidationErrors};
use crate::template::expr_field::{self, ExprField, ExprFieldEval};
use crate::template::validate_v2023_09::env_params::always_entry_disabled_message;
use crate::template::{self, DisabledEntryEffect, KnownApplicability, KnownEntry};
use crate::types::ValidationContext;

use super::staged::{Stage, StagedErrors};
use super::statuses::{EnvironmentStatus, OptionalEntryNotFound, SubmissionWarning};
use super::Submission;

/// One Job Environment, set up for deciding which Steps' Sessions enter
/// it.
pub(crate) struct DeclaringEnvironment<'a> {
    /// The Environment.
    pub(crate) env: &'a template::Environment,
    /// Whether the Job Template lists `ENV_PARAMS`. Without it the
    /// Environment behaves as `activation: ALWAYS`, and a disabled entry for
    /// it has no effect (§4 item 4, §7.4.1 step 4); only a template built or
    /// edited in code has such an entry.
    /// The Environment's `name`.
    pub(crate) name: &'a str,
    /// How messages name the Environment: `'Name'`.
    pub(crate) label: String,
    lists_env_params: bool,
}

impl<'a> DeclaringEnvironment<'a> {
    /// Set up `env`, of a Job Template that lists `ENV_PARAMS` exactly when
    /// `lists_env_params`.
    pub(crate) fn new(env: &'a template::Environment, lists_env_params: bool) -> Self {
        Self {
            env,
            name: &env.name,
            label: format!("'{}'", env.name),
            lists_env_params,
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
/// with the names an `environment:` entry can refer to (§3.2.1). An index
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
    /// `jobEnvironments` entry of that name, or none (§3.2.1 items 1 and
    /// 2).
    fn resolve(&self, name: &str) -> Option<usize> {
        self.names.get(name).copied()
    }

    /// The Environment an entry naming Environment `c` reaches: `c`
    /// itself, except for a `jobEnvironments` entry whose name an earlier
    /// one has (a template-validation error), which an entry reaches only
    /// as the first.
    pub(crate) fn reached_environment(&self, c: usize) -> usize {
        self.resolve(self.get(c).name).unwrap_or(c)
    }
}

/// The Environments of `sub`, one [`DeclaringEnvironment`] per
/// `jobEnvironments` entry.
pub(crate) fn job_environments<'a>(sub: &Submission<'a>) -> Environments<'a> {
    let lists_env_params = sub
        .job_template
        .profile()
        .has_extension(crate::types::ModelExtension::EnvParams);
    let job: Vec<_> = sub
        .candidates
        .iter()
        .map(|c| DeclaringEnvironment::new(c.environment, lists_env_params))
        .collect();
    // A duplicated name (a template-validation error) keeps the first.
    let mut names = HashMap::new();
    for (c, de) in job.iter().enumerate() {
        names.entry(de.name).or_insert(c);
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
    /// Step's `let` bindings), the scope of an entry's `enableIf` (§7.3.2).
    /// It resolves in it with POSIX paths: it is a TEMPLATE-scope field, not
    /// host context (Expression Language §1.2.1, §7.6).
    pub(crate) symtab: SymbolTable,
    /// The Step's `environment:` entries, in `dependencies` order, without
    /// a duplicate (step 2).
    entries: Vec<Entry<'a>>,
    /// Per Job Environment ([`Environments`]): `None` when the Step does not
    /// consider it, else whether its Sessions enter it, or why not (step 4).
    pub(crate) statuses: Vec<Option<EnvironmentStatus>>,
    /// Its enabled `required: false` entries that named no Environment
    /// (step 3).
    pub(crate) not_found: Vec<OptionalEntryNotFound>,
    /// Whether it has an error from steps 2–4, so that it has no fixed set
    /// of Environments.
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
            statuses: vec![None; sub.candidates.len()],
            not_found: Vec::new(),
            stopped: false,
        }
    }

    /// Whether the Step's Sessions enter Job Environment `c`: never for a
    /// [`stopped`](Self::stopped) Step.
    pub(crate) fn enters(&self, c: usize) -> bool {
        !self.stopped && self.statuses[c] == Some(EnvironmentStatus::Entered)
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
/// (§3.2.1 items 1 and 2).
///
/// For an enabled entry, a required one that resolves to nothing is an
/// error, and an optional one has no effect, with a warning (item 2). An
/// enabled entry's `parameters` are checked at step 5 whatever `required`
/// says, so one for an Environment that declares none is an error (§3.2
/// constraint 5). A disabled entry supplies nothing, so it is resolved only
/// to learn what it may mean (step 4): one that resolves to nothing has no
/// effect, whatever `required` says.
pub(crate) fn step3_resolve_entries(
    envs: &Environments<'_>,
    state: &mut StepState<'_>,
    staged: &mut StagedErrors,
    warnings: &mut Vec<SubmissionWarning>,
) {
    for e in &mut state.entries {
        e.target = envs.resolve(e.name);
        if e.enabled != Some(true) || e.target.is_some() {
            continue;
        }
        let env_path = path_field(&e.path, "environment");
        let what = format!(
            "names Environment '{}', which is not a jobEnvironments entry of the Job Template, \
             and no Environment Template is attached.",
            e.name
        );
        if e.dep.is_required() {
            staged.at(Stage::Step3, state.index, e.index).add(
                &env_path,
                format!(
                    "{what} The entry is required; set 'required: false' if the Step can run \
                     without the Environment (Template Schemas §3.2.1 item 2)."
                ),
            );
        } else {
            warnings.push(SubmissionWarning {
                path: env_path,
                message: format!("{what} The entry has 'required: false', so it has no effect."),
            });
            state.not_found.push(OptionalEntryNotFound {
                dependency_index: e.index,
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
    for (c, status) in state.statuses.iter_mut().enumerate() {
        let de = envs.get(c);
        let (disabled, requested, failed) = entry[envs.reached_environment(c)];
        *status = match de.applies(KnownEntry::from_entry_flags(disabled, requested, failed)) {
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
