// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

use openjd_expr::symbol_table::SymbolTable;

use crate::error::{path_index, PathElement, ValidationErrors};
use crate::template::*;
use crate::types::ValidationContext;

use super::actions::{validate_env_body, validate_step_script_body};
use super::eval::FsEval;
use super::lets::evaluate_let_binding;
use super::scope::FsCtx;

// ── Job-creation resolved-value checks ──────────────────────────────
//
// `create_job` carries the session/task-scope format strings — action
// `command`/`args`, environment `variables` values, embedded-file
// `data` — forward unresolved (only a worker host can bind `Session.*`
// / `Task.*` / `Env.File.*`), along with action `timeout` /
// `cancelation`, which are template scope but also resolve on the
// worker. Of the spec's three processing stages
// (Template Schemas §7.4: template validation, job creation, task
// execution on the worker host), job creation is the first at which
// `Param.*` / `RawParam.*` have real values. The functions below
// re-run exactly the resolved-value checks pass 8 applies to those
// fields (and to the `let` bindings feeding them), against symbol
// tables with the parameters bound: a violation
// pass 8 could only lower-bound becomes decidable at job creation, and
// fails at submission instead of on every worker.
//
// Both walk the *template* types (the fields are carried forward
// as-is), report at the same field paths as pass 8, and evaluate under
// the same caller budgets (`FsEval`).

/// Job-creation resolved-value checks for a step script: the body pass 8
/// checks ([`validate_step_script_body`]), in pass 8's order.
///
/// `symtab` is the task-scope check table: concrete `Param.*` /
/// `RawParam.*` / `Job.Name` / `Step.Name` / `let` bindings, with
/// `Unresolved` placeholders for `Session.*`, `Task.*`, and PATH
/// `Param.*`. `template_symtab` is the step's template-scope table
/// (concrete `Param.*` minus PATH, `RawParam.*`, `Job.Name`,
/// `Step.Name`, step-level `let` bindings) that `timeout` /
/// `cancelation` resolve against, as at pass 8.
pub(crate) fn check_carried_forward_step_script(
    script: &StepScript,
    symtab: &SymbolTable,
    template_symtab: &SymbolTable,
    ctx: &ValidationContext,
    script_path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let f = FsCtx::new(ctx, None);
    validate_step_script_body(&f, script, symtab, template_symtab, script_path, errors);
}

/// Job-creation resolved-value checks for an environment (job-level or
/// step-level): the body pass 8 checks ([`validate_env_body`]), in pass 8's
/// order.
///
/// `symtab` is the session-scope check table: concrete `Param.*` /
/// `RawParam.*` / `Job.Name` (and `Step.Name` for step environments) /
/// `let` bindings, with `Unresolved` placeholders for `Session.*`,
/// `Env.File.*`, and PATH `Param.*`. `template_symtab` is the
/// template-scope table `timeout` / `cancelation` resolve against (the
/// job's table for an Environment of the Job, the step's for a step
/// environment),
/// as at pass 8.
pub(crate) fn check_carried_forward_environment(
    env: &Environment,
    symtab: &SymbolTable,
    template_symtab: &SymbolTable,
    ctx: &ValidationContext,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let f = FsCtx::new(ctx, None);
    validate_env_body(&f, env, symtab, template_symtab, path, errors);
}

/// Job-creation evaluation of a `let` block into a check symbol table
/// (step-level bindings with `host_context = None`, script-level ones in
/// step scripts and environments with `Unresolved`): each binding is
/// parsed under the context's profile for `host_context` — the profile
/// pass 8 parsed it with — and evaluated under `PathFormat::Posix` with
/// the caller's budgets, through the same [`evaluate_let_binding`] pass 8
/// uses. A failure is reported at `let_path[j]` with pass 8's message
/// and caret, and the name is bound `Unresolved(ANY)` so the scope's
/// remaining bindings and checks still run (pass 8's continuation
/// policy).
///
/// Structural checks (names, duplicates, shadowing, count) are template
/// validation's job and are not repeated; a structurally malformed
/// binding — no `=`, empty name or expression, which decode rejects — is
/// skipped.
pub(crate) fn check_carried_forward_let_bindings(
    bindings: &[String],
    let_path: &[PathElement],
    symtab: &mut SymbolTable,
    ctx: &ValidationContext,
    host_context: openjd_expr::HostContext,
    errors: &mut ValidationErrors,
) {
    let ev = FsEval::new(ctx, host_context);
    for (j, binding) in bindings.iter().enumerate() {
        let Some(eq_pos) = binding.find('=') else {
            continue;
        };
        if binding[..eq_pos].trim().is_empty() || binding[eq_pos + 1..].trim().is_empty() {
            continue;
        }
        evaluate_let_binding(
            binding,
            eq_pos,
            &path_index(let_path, j),
            false,
            symtab,
            &ev,
            errors,
        );
    }
}
