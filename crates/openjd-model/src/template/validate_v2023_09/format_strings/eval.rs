// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

use openjd_expr::function_library::FunctionLibrary;
use openjd_expr::path_mapping::PathFormat;
use openjd_expr::symbol_table::SymbolTable;
use openjd_expr::FormatString;

use crate::error::{path_index, PathElement, ValidationErrors};
use crate::types::{ModelExtension, ValidationContext};

use super::constraints::ResolvedConstraint;

/// Reported at a format string that uses more than a bare reference in a
/// template without `EXPR` (Template Schemas §7.3).
const COMPLEX_EXPRESSION_REQUIRES_EXPR: &str = "complex expressions require the EXPR extension.";

/// Profile, function library and caller evaluation budgets for one validation
/// scope. Pass 8 and the job-creation re-checks both evaluate every
/// format-string expression; the budgets
/// (`CallerLimits::max_eval_memory_bytes` / `max_eval_operations`) bound
/// each of those evaluations exactly as they bound resolution at job
/// creation and run time, so a lowered budget fails at the earliest
/// stage that can detect it. Evaluation/parse errors are always
/// reported: `create_job` requires a context that enables the
/// template's declared extensions (see `create_job`'s `ctx` docs), so
/// an error at either stage is a template defect or a deterministic
/// value-dependent failure that every session would hit.
///
/// Every evaluation runs under `PathFormat::Posix`: template validation
/// and job creation happen outside host context, where the model keeps
/// all paths POSIX (only `openjd-sessions` evaluates under
/// `PathFormat::host()` — see `preprocess_job_parameters` in
/// `specs/model/job-creation.md`, which explains why paths stay POSIX
/// until template evaluation on the host). This keeps the two stages consistent
/// with each other and with the POSIX-format values `create_job` seeds
/// into its check symbol tables, and makes validation outcomes
/// independent of the OS running them.
///
/// A path built from a literal in a host-scope field is not folded in
/// POSIX: the host-scope library (`HostContext::Unresolved`) returns
/// `unresolved[path]` from `path()`, because the worker's path format
/// isn't known yet, and a TEMPLATE-scope path reaching a host-scope
/// symbol table is unresolved too ([`unresolve_template_paths`](super::scope::unresolve_template_paths); see
/// specs/model/validation.md § Path Format).
pub(super) struct FsEval {
    /// `EXPR`: an interpolation may be any expression. Without it, each
    /// interpolation is a `<ValueReference>`, a bare dotted name
    /// (Template Schemas §7.3).
    expr: bool,
    pub(super) profile: openjd_expr::ExprProfile,
    pub(super) lib: std::sync::Arc<FunctionLibrary>,
    memory_limit: Option<usize>,
    operation_limit: Option<usize>,
}

impl FsEval {
    /// The evaluator for `ctx`'s profile in `host_context`: `None` for
    /// template scope, `Unresolved` for session and task scopes, where host
    /// functions such as `apply_path_mapping` type-check.
    pub(super) fn new(ctx: &ValidationContext, host_context: openjd_expr::HostContext) -> Self {
        let profile = ctx.profile.to_expr_profile(host_context);
        Self {
            expr: ctx.profile.has_extension(ModelExtension::Expr),
            lib: FunctionLibrary::for_profile(&profile),
            profile,
            memory_limit: ctx.caller_limits.max_eval_memory_bytes,
            operation_limit: ctx.caller_limits.max_eval_operations,
        }
    }

    /// Evaluation options matching how the field will later resolve,
    /// with this scope's library and the caller budgets applied.
    pub(super) fn options<'b>(
        &'b self,
        target: Option<&'b openjd_expr::ExprType>,
    ) -> openjd_expr::FormatStringOptions<'b> {
        let mut opts = openjd_expr::FormatStringOptions::new()
            .with_library(&*self.lib)
            .with_path_format(PathFormat::Posix);
        if let Some(t) = target {
            opts = opts.with_target_type(t);
        }
        if let Some(m) = self.memory_limit {
            opts = opts.with_memory_limit(m);
        }
        if let Some(o) = self.operation_limit {
            opts = opts.with_operation_limit(o);
        }
        opts
    }

    /// Apply the caller budgets and the POSIX path format (see the
    /// struct docs) to a raw [`openjd_expr::EvalBuilder`] — for the
    /// evaluation sites (let bindings) that parse expressions
    /// directly rather than resolving a `FormatString`.
    pub(super) fn budgeted<'b>(
        &self,
        mut builder: openjd_expr::EvalBuilder<'b>,
    ) -> openjd_expr::EvalBuilder<'b> {
        builder = builder.with_path_format(PathFormat::Posix);
        if let Some(m) = self.memory_limit {
            builder = builder.with_memory_limit(m);
        }
        if let Some(o) = self.operation_limit {
            builder = builder.with_operation_limit(o);
        }
        builder
    }
}

/// Validate a format string against a symbol table, reporting errors at the given path.
fn validate_fs(
    fs: &FormatString,
    symtab: &SymbolTable,
    ev: &FsEval,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    validate_fs_with(fs, symtab, ev, path, None, errors);
}

/// Validate the format strings in an INT or CHUNK[INT] `range` at
/// `range_path`: the whole-field `<IntRangeExpr>`, or each
/// `<TaskParameterStringValue>` element of an `<IntRangeList>` (Template
/// Schemas §3.4.1.1) at `range_path[k]`. A list element is checked with
/// `item_constraint`, which carries the target `resolve_int_range` resolves
/// it with (none without EXPR). The expression has no target:
/// `resolve_int_range` evaluates it untyped and then, failing a range or
/// list result, resolves it to a string. Literal elements were checked at
/// decode.
pub(super) fn validate_int_range_fs(
    range: &crate::template::IntRange,
    item_constraint: Option<&ResolvedConstraint<'_>>,
    symtab: &SymbolTable,
    ev: &FsEval,
    range_path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    match range {
        crate::template::IntRange::Expression(expr) => {
            validate_fs(expr, symtab, ev, range_path, errors);
        }
        crate::template::IntRange::List(items) => {
            for (k, item) in items.iter().enumerate() {
                if let crate::template::IntOrFormatString::FormatString(fs) = item {
                    validate_fs_with(
                        fs,
                        symtab,
                        ev,
                        &path_index(range_path, k),
                        item_constraint,
                        errors,
                    );
                }
            }
        }
    }
}

/// [`validate_fs`] plus a spec-mandated resolved-value constraint
/// (see the Spec-Mandated Resolved-Value Constraints section of
/// `specs/model/validation.md`), applied to the
/// [`openjd_expr::StaticResolution`] the validation already computes.
///
/// Without `EXPR`, an interpolation that is more than a bare dotted name
/// is reported first (Template Schemas §7.3). Every format string field
/// except a whole-field STRING, PATH or FLOAT `range` (which needs `EXPR`
/// whatever it holds, see `validate_parameter_space`) is checked here, so
/// this is the one place that rule is applied.
///
/// Returns that resolution, so a caller can apply checks that span more
/// than one field — such as the uniqueness of `hostRequirements` names —
/// to the values that are fully static. `None` for a literal (its raw text
/// is its value) or when the expressions fail to validate.
pub(super) fn validate_fs_with(
    fs: &FormatString,
    symtab: &SymbolTable,
    ev: &FsEval,
    path: &[PathElement],
    constraint: Option<&ResolvedConstraint<'_>>,
    errors: &mut ValidationErrors,
) -> Option<openjd_expr::StaticResolution> {
    if fs.is_literal() {
        // Spec-mandated constraints are covered for literal fields by the
        // raw-text passes (structure/limits) — raw text and resolved value
        // coincide, so re-checking here would double-report. The opt-in
        // caps have no raw-text pass, and a literal is the one case where
        // the resolved value is known exactly: one argv entry / one data
        // blob of exactly the raw text.
        if let Some(
            ResolvedConstraint::ResolvedString { max_len }
            | ResolvedConstraint::ArgListItem { max_len },
        ) = constraint
        {
            let n = fs.raw().chars().count();
            if n > *max_len {
                errors.add(
                    path,
                    format!("is {n} characters, exceeding the maximum of {max_len}."),
                );
            }
        }
        return None;
    }
    if !ev.expr && fs.has_complex_expressions() {
        errors.add(path, COMPLEX_EXPRESSION_REQUIRES_EXPR);
    }
    let target = constraint.and_then(ResolvedConstraint::target_type);
    match fs.validate_expressions(symtab, &ev.options(target.as_ref())) {
        Ok(sr) => {
            if let Some(c) = constraint {
                c.check(&sr, fs, path, errors);
            }
            Some(sr)
        }
        Err(e) => {
            add_fs_validation_error(&e, path, errors);
            None
        }
    }
}

/// The start of the message [`add_fs_validation_error`] reports, which the
/// position, `s, e]. `, and the error follow. Two places reword the
/// messages that start with it, and read it from here: job creation's
/// `create_job::host_requirements` (`resolution_wording`), and template
/// validation's check of an Environment parameter value in
/// `env_params.rs`.
pub(crate) const FS_ERROR_PREFIX: &str = "Failed to parse interpolation expression at [";

/// Report a failed [`FormatString::validate_expressions`] at `path`, with
/// one diagnostic span per sub-error (or one covering the interpolation).
pub(super) fn add_fs_validation_error(
    e: &openjd_expr::FormatStringValidationError,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let mut spans = Vec::new();
    if let Some(ref expr_err) = e.expression_error {
        // A compound error (e.g., if/else both branches fail): one span per
        // sub-error.
        for sub in expr_err.sub_errors() {
            if let (Some(expr), Some(col), Some(end_col)) =
                (sub.expr(), sub.col_offset(), sub.end_col_offset())
            {
                spans.push(crate::error::DiagnosticSpan {
                    summary: sub.message(),
                    source: expr.to_string(),
                    start: col,
                    end: end_col,
                    caret: sub.caret_offset().unwrap_or(0),
                });
            }
        }
    }
    // Fallback: single span covering the whole interpolation
    if spans.is_empty() {
        spans.push(crate::error::DiagnosticSpan {
            summary: e.message.clone(),
            source: e.input.clone(),
            start: e.start,
            end: e.end,
            caret: 0,
        });
    }
    let summary = if let Some(ref expr_err) = e.expression_error {
        expr_err.message()
    } else {
        e.message.clone()
    };
    let detail = crate::error::ErrorDetail { summary, spans };
    errors.add_with_detail(
        path,
        format!("{FS_ERROR_PREFIX}{}, {}]. {}", e.start, e.end, e.message),
        detail,
    );
}
