// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

use std::collections::HashSet;

use openjd_expr::symbol_table::SymbolTable;
use openjd_expr::types::ExprType;
use openjd_expr::value::ExprValue;

use crate::error::{path_field, PathElement, ValidationErrors};
use crate::template::expr_field::ExprFieldEval;
use crate::template::*;
use crate::types::{fixed_type, JobParameterType, ModelExtension, ValidationContext};

use super::eval::FsEval;
use super::helpers;
use super::host_requirements::HostRequirementsStandards;
use super::lets::{let_names, validate_let_bindings};

/// Add `{prefix}Param.<name>` and `{prefix}RawParam.<name>` for each
/// definition in `defs`, as unresolved values of the types Template Schemas
/// §7.3.1 gives them: `Param` has the expression type of the parameter
/// type, and `RawParam` the same except `string` for PATH and
/// `list[string]` for LIST[PATH]. Without `host`, the `Param` of a PATH or
/// LIST[PATH] parameter is left out, since mapping a path needs a host
/// (the template scope, §7.3.2). A name that `defs` yields twice (an error
/// another pass reports) is set by each in turn.
///
/// `prefix` is `""` for Job Parameters and `"Env."` for an Environment's
/// own `envParameterDefinitions` (`ENV_PARAMS`, §4.5).
/// Job creation binds an Environment parameter's value with these types
/// ([`crate::job::bind_environment_parameter`]).
pub(crate) fn add_params<'d>(
    symtab: &mut SymbolTable,
    prefix: &str,
    defs: impl IntoIterator<Item = (&'d str, JobParameterType)>,
    host: bool,
) {
    for (name, pt) in defs {
        // A parameter name is an `<Identifier>`, so `set` cannot fail.
        if host || !matches!(pt, JobParameterType::Path | JobParameterType::ListPath) {
            let _ = symtab.set(
                &format!("{prefix}Param.{name}"),
                ExprValue::unresolved(pt.expr_type()),
            );
        }
        let _ = symtab.set(
            &format!("{prefix}RawParam.{name}"),
            ExprValue::unresolved(pt.raw_expr_type()),
        );
    }
}

/// The name and type of each Job Parameter definition, for [`add_params`].
fn job_param_names_and_types(
    params: Option<&[JobParameterDefinition]>,
) -> impl Iterator<Item = (&str, JobParameterType)> {
    params
        .into_iter()
        .flatten()
        .map(|p| (p.name(), p.job_param_type()))
}

/// The name and type of each of `env`'s `envParameterDefinitions`, for
/// [`add_params`]. A duplicated name (reported by pass 11) is typed by its
/// first definition, as the entry checks type it.
pub(crate) fn env_param_names_and_types(
    env: &Environment,
) -> impl Iterator<Item = (&str, JobParameterType)> {
    let mut seen = HashSet::new();
    env.env_parameter_definitions
        .iter()
        .flatten()
        .filter(move |d| seen.insert(d.name()))
        .map(|d| (d.name(), d.job_param_type()))
}

/// Add `Session.*` (§7.3.1), which only a Session on a host binds.
fn add_session_symbols(symtab: &mut SymbolTable) {
    for (name, t) in [
        ("Session.WorkingDirectory", ExprType::PATH),
        ("Session.HasPathMappingRules", ExprType::BOOL),
        ("Session.PathMappingRulesFile", ExprType::PATH),
    ] {
        symtab.set(name, ExprValue::unresolved(t)).expect("symtab");
    }
}

/// Add the `Job.*` symbols of the template and session scopes, for a
/// caller that has checked the `EXPR` extension: `Job.Name`, and with
/// `env_names_active` (`ENV_PARAMS`, which requires `EXPR`) `Job.EnvNames`,
/// whose value is known only once the Environments of the Job are
/// (Template Schemas §7.3.1, §7.4): `env_names` when it is given
/// ([`FsCtx::env_names`]), else `unresolved`. Neither is in the scope of
/// the Job Template's `name`, and an Environment parameter `default` has
/// `Job.Name` only ([`FsCtx::env_default_scope`]).
fn add_job_symbols(
    symtab: &mut SymbolTable,
    env_names_active: bool,
    env_names: Option<&ExprValue>,
) {
    symtab
        .set("Job.Name", ExprValue::unresolved(ExprType::STRING))
        .expect("symtab");
    if env_names_active {
        let value = env_names
            .cloned()
            .unwrap_or_else(|| ExprValue::unresolved(fixed_type(ExprType::list(ExprType::STRING))));
        symtab.set("Job.EnvNames", value).expect("symtab");
    }
}

/// Add `{prefix}File.<name>` (`Env.File.*` or `Task.File.*`) for each
/// embedded file of a script. A `filename` is a plain string, so a Session
/// allocates the files before it evaluates the script's `let` bindings,
/// and these are in their scope.
///
/// A name that fails the embedded file name check, such as `x.y`, is one
/// structure validation reports. It is still bound, after every name that
/// passes, and a binding that conflicts with an earlier one (`x.y` nests
/// under the PATH `x` binds) is dropped. So with files `x` and `x.y`, in
/// either order, `x` is bound, and a lone `x.y` is bound too. A reference
/// to a dropped name is reported at the reference.
fn add_files(symtab: &mut SymbolTable, prefix: &str, files: Option<&[EmbeddedFile]>) {
    let (valid, invalid): (Vec<_>, Vec<_>) = files
        .into_iter()
        .flatten()
        .partition(|f| helpers::is_embedded_file_name(&f.name));
    for f in valid.into_iter().chain(invalid) {
        let _ = symtab.set(
            &format!("{prefix}File.{}", f.name),
            ExprValue::unresolved(ExprType::PATH),
        );
    }
}

/// Copy the values of `step`'s `let` bindings from `step_scope`, its
/// template scope, into `symtab`. They are copied last: a binding named like
/// a scope root (`Session`, an error pass 8 reports) collides with it and is
/// dropped, and a dotted name (an error too) sets the symbol it names. A
/// binding with an empty name or no expression, which pass 8 reports and
/// does not evaluate, has no value and is not copied. `symtab` is a host
/// scope, so a value whose type contains `path` is then made unresolved
/// ([`unresolve_template_paths`]).
fn copy_step_lets(symtab: &mut SymbolTable, step: &StepTemplate, step_scope: &SymbolTable) {
    if step.let_bindings.is_none() {
        return;
    }
    for binding in step.let_bindings.iter().flatten() {
        let Some(eq) = binding.find('=') else {
            continue;
        };
        let name = binding[..eq].trim();
        if name.is_empty() || binding[eq + 1..].trim().is_empty() {
            continue;
        }
        if let Some(value) = step_scope.get_value(name) {
            let _ = symtab.set(name, value.clone());
        }
    }
    unresolve_template_paths(symtab);
}

/// A step's template-scope symtab with its step-level `let` bindings
/// evaluated in, built by [`FsCtx::step_let_scope`] (or from [`RetainedBindings`])
/// and shared by the sites of one step when evaluating them reported
/// nothing.
pub(super) struct StepLetScope {
    pub(super) symtab: SymbolTable,
    names: HashSet<String>,
}

/// Most bytes [`RetainedBindings`] may hold across all steps at once. This
/// is the extra peak memory sharing with host requirements costs; real
/// templates keep a few kilobytes.
pub(super) const RETAINED_SCOPE_BUDGET: usize = 4 * 1024 * 1024;

/// A step's clean `let` values, kept from the host-requirements loop for the
/// step's ranges and body. Only the bindings are kept, not the symtab, and
/// only values whose heap size is known exactly, so [`Self::bytes`] plus
/// [`Self::DEQUE_MIN_BYTES`] is at least the bytes their allocations request
/// (allocator rounding is not counted).
pub(super) struct RetainedBindings {
    pub(super) step: usize,
    bindings: Vec<(String, ExprValue)>,
    bytes: usize,
}

impl RetainedBindings {
    /// The deque's smallest nonzero buffer (four entries) less what the
    /// first entry's charge covers, charged before anything is kept.
    pub(super) const DEQUE_MIN_BYTES: usize = 2 * std::mem::size_of::<Self>();

    /// The scope's bindings, or `None` when there are none (nothing to save)
    /// or a value's heap size is not known exactly.
    pub(super) fn from_scope(step: usize, scope: StepLetScope) -> Option<Self> {
        if scope.names.is_empty() {
            return None;
        }
        // The deque holding entries may have twice the capacity it uses
        // (its smallest buffer is charged up front, see `DEQUE_MIN_BYTES`).
        let mut bytes = 2 * std::mem::size_of::<Self>()
            + scope.names.len() * std::mem::size_of::<(String, ExprValue)>();
        let mut bindings = Vec::with_capacity(scope.names.len());
        for name in scope.names {
            let value = scope.symtab.get_value(&name)?.clone();
            bytes += name.capacity() + exact_heap_size(&value)?;
            bindings.push((name, value));
        }
        Some(Self {
            step,
            bindings,
            bytes,
        })
    }

    /// Bytes charged: twice this entry's deque slot (for spare capacity),
    /// the bindings vector, and each name's and value's allocation.
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    /// The step's scope again: the base symtab with the bindings set in.
    pub(super) fn into_scope(self, base: SymbolTable) -> StepLetScope {
        let mut symtab = base;
        let mut names = HashSet::with_capacity(self.bindings.len());
        for (name, value) in self.bindings {
            let _ = symtab.set(&name, value);
            names.insert(name);
        }
        StepLetScope { symtab, names }
    }
}

/// Heap bytes a scalar value owns, or `None` for lists, ranges, unresolved
/// types with parameters, and any variant added later, whose allocation this
/// crate cannot measure.
fn exact_heap_size(value: &ExprValue) -> Option<usize> {
    match value {
        ExprValue::Null | ExprValue::Bool(_) | ExprValue::Int(_) => Some(0),
        // A parameterless type (`unresolved[int]`) owns no heap.
        ExprValue::Unresolved(t) if t.params().is_empty() => Some(0),
        // `memory_size` counts a float's preserved spelling exactly.
        ExprValue::Float(_) => Some(value.memory_size() - std::mem::size_of::<ExprValue>()),
        ExprValue::String(s) | ExprValue::Path { value: s, .. } => Some(s.capacity()),
        _ => None,
    }
}

/// What pass 8 uses throughout one document: the validation context, the
/// document's own Job Parameters, the extensions that change a scope, the
/// evaluators, the limits and the standard capabilities. Its methods build
/// the scopes of Template Schemas §7.3.2.
pub(super) struct FsCtx<'a> {
    pub(super) ctx: &'a ValidationContext,
    pub(super) params: Option<&'a [JobParameterDefinition]>,
    /// `EXPR`: `let`, `Job.*`, `Step.Name`, the comprehension-variable
    /// rules, and the whole-field STRING, PATH and FLOAT `range`.
    /// [`FsEval`] carries the same flag for expressions beyond a reference.
    pub(super) expr: bool,
    /// `ENV_PARAMS`, which requires `EXPR`.
    pub(super) env_params: bool,
    /// Whether the Job Template itself lists `EXPR`, which decides the
    /// target type of a numeric range list element
    /// (`TaskParameterType::range_list_item_target`). `false` for an
    /// Environment Template, which has no Steps.
    pub(super) template_expr: bool,
    /// Template scope: no host functions.
    pub(super) template: FsEval,
    /// Session and task scopes: host functions type-check, unresolved.
    pub(super) host: FsEval,
    /// Expression fields (`enableIf`), in template scope.
    pub(super) field: ExprFieldEval,
    pub(super) limits: super::EffectiveLimits,
    pub(super) standards: HostRequirementsStandards,
    /// `Job.EnvNames` when it is known: the combined Job's, for
    /// `check_environment_templates`, which knows the Environments of the
    /// Job (§7.4.1 step 1). `None` at template validation, where it is
    /// `unresolved[list[string]]`.
    pub(super) env_names: Option<ExprValue>,
    /// `Step.Name` when it is known: the one Step's own name, for
    /// `check_environment_templates`, which checks a Job Template of that
    /// one Step. `None` at template validation, where it is
    /// `unresolved[string]`.
    pub(super) step_name: Option<String>,
    /// Whether the fields `check_environment_templates` leaves to job
    /// creation, whose errors it drops, go unchecked: every `enableIf`,
    /// `hostRequirements` and `parameterSpace`, an `environment:` entry's
    /// `parameters`, and an Environment's `envParameterDefinitions`
    /// (`create_job::environment_templates::left_to_job_creation`). `false`
    /// at template validation, which checks every field.
    pub(super) job_creation_fields_skipped: bool,
}

impl<'a> FsCtx<'a> {
    pub(super) fn new(
        ctx: &'a ValidationContext,
        params: Option<&'a [JobParameterDefinition]>,
    ) -> Self {
        let env_params = ctx.profile.has_extension(ModelExtension::EnvParams);
        // Only an unsupported revision errs, and it cannot reach v2023-09
        // validation.
        let attributes = crate::capabilities::standard_attribute_capabilities(
            ctx.profile.revision(),
            ctx.profile.extensions(),
        )
        .unwrap_or(&[]);
        let amounts = crate::capabilities::standard_amount_capability_names(
            ctx.profile.revision(),
            ctx.profile.extensions(),
        )
        .unwrap_or(&[]);
        Self {
            ctx,
            params,
            expr: ctx.profile.has_extension(ModelExtension::Expr),
            env_params,
            template_expr: false,
            template: FsEval::new(ctx, openjd_expr::HostContext::None),
            host: FsEval::new(ctx, openjd_expr::HostContext::Unresolved),
            field: ExprFieldEval::for_template_scope(ctx),
            limits: super::EffectiveLimits::from_context(ctx),
            standards: HostRequirementsStandards {
                amounts,
                attribute_names: attributes.iter().map(|(name, _)| *name).collect(),
                attributes,
            },
            env_names: None,
            step_name: None,
            job_creation_fields_skipped: false,
        }
    }

    /// The template scope (§7.3.2): `RawParam.*` and the non-PATH
    /// `Param.*`. The scope of the Job Template's `name`.
    pub(super) fn template_scope(&self) -> SymbolTable {
        let mut symtab = SymbolTable::new();
        add_params(
            &mut symtab,
            "",
            job_param_names_and_types(self.params),
            false,
        );
        symtab
    }

    /// The template scope and, with `EXPR`, `Job.Name` (and `Job.EnvNames`
    /// with `ENV_PARAMS`): the scope of a `jobEnvironments` entry's fields that are
    /// resolved when the Job is created, such as `timeout`.
    pub(super) fn job_scope(&self) -> SymbolTable {
        let mut symtab = self.template_scope();
        if self.expr {
            add_job_symbols(&mut symtab, self.env_params, self.env_names.as_ref());
        }
        symtab
    }

    /// A Step's template scope before its `let` bindings: the job scope
    /// and, with `EXPR`, `Step.Name`.
    pub(super) fn step_base_scope(&self) -> SymbolTable {
        let mut symtab = self.job_scope();
        if self.expr {
            symtab
                .set("Step.Name", self.step_name_value())
                .expect("symtab");
        }
        symtab
    }

    /// `Step.Name`'s value: [`step_name`](Self::step_name) when it is known,
    /// else `unresolved[string]`.
    fn step_name_value(&self) -> ExprValue {
        self.step_name.as_ref().map_or_else(
            || ExprValue::unresolved(ExprType::STRING),
            |name| ExprValue::String(name.clone()),
        )
    }

    /// A Step's template scope: [`step_base_scope`](Self::step_base_scope)
    /// with, under `EXPR`, the Step's `let` bindings evaluated in by
    /// `validate_let_bindings`, which reports into `errors`. The scope of
    /// the Step's `hostRequirements`, `parameterSpace`, `environment:`
    /// entries, `timeout`s, and Step Environment `enableIf`s. Without
    /// `EXPR` it evaluates nothing, and the Step body reports the `let`.
    pub(super) fn step_let_scope(
        &self,
        step: &StepTemplate,
        step_path: &[PathElement],
        errors: &mut ValidationErrors,
    ) -> StepLetScope {
        let mut symtab = self.step_base_scope();
        let mut names = HashSet::new();
        if let (true, Some(bindings)) = (self.expr, &step.let_bindings) {
            validate_let_bindings(
                bindings,
                &path_field(step_path, "let"),
                &HashSet::new(),
                &mut symtab,
                &self.template,
                errors,
            );
            names = let_names(Some(bindings));
        }
        StepLetScope { symtab, names }
    }

    /// The scope of an Environment parameter `default` (`ENV_PARAMS`,
    /// §4.5 item 1, §7.3.2): the template scope of the document's own Job
    /// Parameters, and `Job.Name`. `Job.EnvNames` is not in it.
    pub(super) fn env_default_scope(&self) -> SymbolTable {
        let mut symtab = self.template_scope();
        add_job_symbols(&mut symtab, false, None);
        symtab
    }

    /// The scope of an Environment's `hostRequirements` and of a `jobEnvironments`
    /// entry's or an Environment Template's `enableIf` (`ENV_PARAMS`,
    /// §7.3.2): the template scope, `Job.Name`, `Job.EnvNames`, and the
    /// Environment's own `Env.RawParam.*` and non-PATH `Env.Param.*`. No
    /// `Step.Name`, `let` binding, `Session.*`, or `Env.File.*`.
    pub(super) fn env_host_requirements_scope(&self, env: &Environment) -> SymbolTable {
        let mut symtab = self.template_scope();
        add_job_symbols(&mut symtab, true, self.env_names.as_ref());
        add_params(&mut symtab, "Env.", env_param_names_and_types(env), false);
        symtab
    }

    /// What the session and task scopes share: every `Param.*` and
    /// `RawParam.*`, `Session.*`, and, with `EXPR`, `Job.Name` (and with
    /// `ENV_PARAMS`, `Job.EnvNames`) and, for a Step, `Step.Name`.
    fn host_scope(&self, step: bool) -> SymbolTable {
        let mut symtab = SymbolTable::new();
        add_params(
            &mut symtab,
            "",
            job_param_names_and_types(self.params),
            true,
        );
        add_session_symbols(&mut symtab);
        if self.expr {
            add_job_symbols(&mut symtab, self.env_params, self.env_names.as_ref());
            if step {
                symtab
                    .set("Step.Name", self.step_name_value())
                    .expect("symtab");
            }
        }
        symtab
    }

    /// `env`'s session scope: the host scope, the Environment's `Env.File.*`,
    /// and its own `Env.Param.*` and `Env.RawParam.*` (`ENV_PARAMS`, §7.3.1),
    /// and for a Step Environment, with `EXPR`, `Step.Name` and the Step's
    /// `let` values from `step`, the Step and its template scope. Only the
    /// Environment's own parameters are added, so a reference to another
    /// Environment's is an undefined variable.
    pub(super) fn session_scope(
        &self,
        env: &Environment,
        step: Option<(&StepTemplate, &SymbolTable)>,
    ) -> SymbolTable {
        let mut symtab = self.host_scope(step.is_some());
        add_files(
            &mut symtab,
            "Env.",
            env.script
                .as_ref()
                .and_then(|s| s.embedded_files.as_deref()),
        );
        add_params(&mut symtab, "Env.", env_param_names_and_types(env), true);
        if let (true, Some((step, step_scope))) = (self.expr, step) {
            copy_step_lets(&mut symtab, step, step_scope);
        }
        symtab
    }

    /// `step`'s task scope, the scope of its script: the host scope with
    /// `Step.Name`, `Task.Param.*`, `Task.RawParam.*` (`string` for PATH),
    /// `Task.File.*`, and the Step's `let` values from `step_scope`, its
    /// template scope. `Env.File.*` is only in an Environment's own scripts
    /// (§7.3).
    pub(super) fn task_scope(&self, step: &StepTemplate, step_scope: &SymbolTable) -> SymbolTable {
        let mut symtab = self.host_scope(true);
        for tp in step
            .parameter_space
            .iter()
            .flat_map(|ps| &ps.task_parameter_definitions)
        {
            for (key, t) in tp.task_symbols() {
                symtab.set(&key, ExprValue::unresolved(t)).expect("symtab");
            }
        }
        let script = step.resolve_syntax_sugar();
        add_files(
            &mut symtab,
            "Task.",
            script.as_ref().and_then(|s| s.embedded_files.as_deref()),
        );
        if self.expr {
            copy_step_lets(&mut symtab, step, step_scope);
        }
        symtab
    }

    /// Validate `bindings` and evaluate them into `symtab` with `ev`, or,
    /// without `EXPR`, report them at `let_path`. `enclosing` holds the
    /// names an enclosing scope binds.
    pub(super) fn validate_lets(
        &self,
        bindings: Option<&[String]>,
        let_path: &[PathElement],
        enclosing: &HashSet<String>,
        symtab: &mut SymbolTable,
        ev: &FsEval,
        errors: &mut ValidationErrors,
    ) {
        let Some(bindings) = bindings else { return };
        if self.expr {
            validate_let_bindings(bindings, let_path, enclosing, symtab, ev, errors);
        } else {
            errors.add(let_path, "'let' requires the EXPR extension.");
        }
    }
}

/// Augment a session-scope symtab with `WrappedAction.*`, available in
/// all three wrap hooks (RFC 0008):
///
/// - `WrappedAction.Command` — string
/// - `WrappedAction.Args` — list[string]
/// - `WrappedAction.Environment` — list[string] (entries of the form `"KEY=value"`)
/// - `WrappedAction.Timeout` — int? (seconds, or `null` when the wrapped
///   action specified no timeout)
/// - `WrappedAction.Cancelation.Mode` — string? (`"TERMINATE"`,
///   `"NOTIFY_THEN_TERMINATE"`, or `null` when the wrapped action defines
///   no `<Cancelation>`)
/// - `WrappedAction.Cancelation.NotifyPeriodInSeconds` — int? (the
///   effective grace period when the mode is `NOTIFY_THEN_TERMINATE`;
///   `null` for `TERMINATE` or when no `<Cancelation>` is defined)
///
/// The caller has already cloned the session symtab, so we mutate in place.
/// The scope is merged over the symtab, so it replaces a `let` binding
/// named `WrappedAction`, a name the `<UserIdentifier>` rule rejects.
pub(super) fn add_wrapped_action_scope(symtab: &mut SymbolTable) {
    let mut scope = SymbolTable::new();
    for (name, ty) in [
        ("WrappedAction.Command", ExprType::STRING),
        (
            "WrappedAction.Args",
            fixed_type(ExprType::list(ExprType::STRING)),
        ),
        (
            "WrappedAction.Environment",
            fixed_type(ExprType::list(ExprType::STRING)),
        ),
        (
            "WrappedAction.Timeout",
            fixed_type(ExprType::union(vec![ExprType::INT, ExprType::NULLTYPE])),
        ),
        (
            "WrappedAction.Cancelation.Mode",
            fixed_type(ExprType::union(vec![ExprType::STRING, ExprType::NULLTYPE])),
        ),
        (
            "WrappedAction.Cancelation.NotifyPeriodInSeconds",
            fixed_type(ExprType::union(vec![ExprType::INT, ExprType::NULLTYPE])),
        ),
    ] {
        scope
            .set(name, ExprValue::unresolved(ty))
            .expect("the WrappedAction.* paths do not conflict with each other");
    }
    symtab.merge_from(&scope);
}

/// Augment with `WrappedEnv.Name`, available only in `onWrapEnvEnter` and
/// `onWrapEnvExit` (RFC 0008). Merged over the symtab, as in
/// [`add_wrapped_action_scope`].
pub(super) fn add_wrapped_env_name_scope(symtab: &mut SymbolTable) {
    add_wrap_name_scope(symtab, "WrappedEnv");
}

/// Augment with `WrappedStep.Name`, available only in `onWrapTaskRun`
/// (RFC 0008). Merged over the symtab, as in [`add_wrapped_action_scope`].
pub(super) fn add_wrapped_step_name_scope(symtab: &mut SymbolTable) {
    add_wrap_name_scope(symtab, "WrappedStep");
}

/// Merge `<root>.Name`, a string, over `symtab`, replacing any value bound
/// at `root`.
fn add_wrap_name_scope(symtab: &mut SymbolTable, root: &str) {
    let mut names = SymbolTable::new();
    names
        .set("Name", ExprValue::unresolved(ExprType::STRING))
        .expect("a fresh table has no conflicts");
    let mut scope = SymbolTable::new();
    scope.set_table(root, names);
    symtab.merge_from(&scope);
}

/// Make every concrete value in `symtab` whose type contains `path`
/// unresolved, for a host-scope check made before the worker is known.
///
/// Those values come from TEMPLATE scope (step-level `let` bindings), where
/// paths are POSIX. The session converts them to the worker's path format
/// before host-scope fields use them (`SerializedSymbolTable::to_symtab`
/// with `PathFormat::host()`), so `C:\a\b` may have one component or
/// three there, and a host-scope check can no more fold them in POSIX than
/// it can a literal `path()` (specs/model/validation.md § Path Format).
pub(crate) fn unresolve_template_paths(symtab: &mut SymbolTable) {
    fn has_path(t: &ExprType) -> bool {
        t.code() == openjd_expr::TypeCode::Path || t.params().iter().any(has_path)
    }
    for name in symtab.all_paths("") {
        let ty = match symtab.get_value(&name) {
            Some(v) if !v.is_unresolved() => v.expr_type(),
            _ => continue,
        };
        if has_path(&ty) {
            symtab
                .set(&name, ExprValue::unresolved(ty))
                .expect("replacing an existing leaf value cannot conflict");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Template validation's task scope types each task parameter's
    /// `Task.Param.*` and `Task.RawParam.*` by `TaskParameterType::expr_type`
    /// and `raw_expr_type`, as job
    /// creation's check scope does (see `create_job::instantiate`'s test).
    #[test]
    fn task_scope_types_task_parameters_by_their_type() {
        let jt = crate::template::test_support::template_with_every_task_parameter_type();
        let ctx = jt.default_validation_context();
        let f = FsCtx::new(&ctx, jt.parameter_definitions.as_deref());
        let step = &jt.steps[0];
        let symtab = f.task_scope(step, &SymbolTable::new());
        let defs = &step
            .parameter_space
            .as_ref()
            .unwrap()
            .task_parameter_definitions;
        assert_eq!(defs.len(), 5);
        for tp in defs {
            let t = tp.task_param_type();
            for (key, want) in [
                (format!("Task.Param.{}", tp.name()), t.expr_type()),
                (format!("Task.RawParam.{}", tp.name()), t.raw_expr_type()),
            ] {
                assert_eq!(
                    symtab.get_value(&key),
                    Some(&ExprValue::unresolved(want)),
                    "{key}"
                );
            }
        }
    }

    /// The charge for one kept binding covers its deque slots, its entry in
    /// the bindings vector, its name, and its value.
    #[test]
    fn retained_bindings_charge_every_allocation() {
        let mut symtab = SymbolTable::new();
        symtab.set("ab", ExprValue::String("xyz".into())).unwrap();
        let scope = StepLetScope {
            symtab,
            names: HashSet::from(["ab".to_string()]),
        };
        let kept = RetainedBindings::from_scope(0, scope).unwrap();
        assert_eq!(
            kept.bytes(),
            2 * std::mem::size_of::<RetainedBindings>()
                + std::mem::size_of::<(String, ExprValue)>()
                + 2
                + 3
        );
    }
}
