// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

use std::collections::HashSet;

use openjd_expr::eval::ParsedExpression;
use openjd_expr::symbol_table::SymbolTable;
use openjd_expr::types::ExprType;
use openjd_expr::value::ExprValue;

use crate::error::{path_index, PathElement, ValidationErrors};
use crate::template::*;

use super::eval::FsEval;

/// Maximum length of a `let` binding's `<UserIdentifier>` (§3.6.1).
///
/// Flat, so not `EffectiveLimits::max_identifier_len`: that is the §7.1 cap, 64
/// without `FEATURE_BUNDLE_1`, and a 512-character name must be accepted with
/// EXPR alone.
const MAX_LET_IDENTIFIER_LEN: usize = 512;

/// The names `bindings` bind, in order: the text before each `=`, trimmed.
fn let_name_strs(bindings: Option<&[String]>) -> impl Iterator<Item = &str> {
    bindings
        .into_iter()
        .flatten()
        .filter_map(|b| b.find('=').map(|eq| b[..eq].trim()))
}

/// The names `bindings` bind, as a set.
pub(super) fn let_names(bindings: Option<&[String]>) -> HashSet<String> {
    let_name_strs(bindings).map(str::to_string).collect()
}

/// The comprehension-variable rules for an Environment's script against
/// its `let` names.
pub(super) fn validate_env_comprehensions(env: &Environment, errors: &mut ValidationErrors) {
    let Some(script) = &env.script else { return };
    let env_let_names = let_names(script.let_bindings.as_deref());
    if env_let_names.is_empty() {
        return;
    }
    let path: Vec<PathElement> = vec![];
    for action in script.actions.iter_actions() {
        if let Err(e) = action.command.validate_comprehension_vars(&env_let_names) {
            errors.add(&path, e.to_string());
        }
        for arg in action.args.iter().flatten() {
            if let Err(e) = arg.validate_comprehension_vars(&env_let_names) {
                errors.add(&path, e.to_string());
            }
        }
    }
}

pub(super) fn validate_let_bindings(
    bindings: &[String],
    path: &[PathElement],
    enclosing_names: &HashSet<String>,
    symtab: &mut SymbolTable,
    ev: &FsEval,
    errors: &mut ValidationErrors,
) {
    if bindings.is_empty() {
        errors.add(path, "if provided, must not be empty.");
        return;
    }
    if bindings.len() > 50 {
        errors.add(path, "must not contain more than 50 bindings.");
    }
    let mut names = HashSet::new();
    for (i, binding) in bindings.iter().enumerate() {
        let b_path = path_index(path, i);
        let Some(eq_pos) = binding.find('=') else {
            errors.add(&b_path, format!("missing '=' in '{binding}'."));
            continue;
        };
        let name = binding[..eq_pos].trim();
        let expr = binding[eq_pos + 1..].trim();
        if name.is_empty() {
            errors.add(&b_path, "has empty name.");
            continue;
        }
        if expr.is_empty() {
            errors.add(
                &b_path,
                format!("binding '{name}' has no expression after '='."),
            );
            continue;
        }
        let first = name.chars().next().unwrap();
        if !first.is_ascii_lowercase() && first != '_' {
            errors.add(
                &b_path,
                format!("name '{name}' must start with lowercase letter or underscore."),
            );
        }
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            errors.add(
                &b_path,
                format!("name '{name}' contains invalid characters."),
            );
        }
        // Characters, not bytes: §3.6.1 caps characters, and the charset check
        // above does not `continue`, so a multi-byte name would otherwise draw a
        // spurious length error alongside the real one.
        if name.chars().count() > MAX_LET_IDENTIFIER_LEN {
            errors.add(
                &b_path,
                format!("name '{name}' exceeds {MAX_LET_IDENTIFIER_LEN} characters."),
            );
        }
        if !names.insert(name.to_string()) {
            errors.add(&b_path, format!("duplicate name '{name}'."));
        }
        if enclosing_names.contains(name) {
            errors.add(&b_path, format!("'{name}' shadows enclosing scope."));
        }
        evaluate_let_binding(binding, eq_pos, &b_path, true, symtab, ev, errors);
    }
}

/// Parse and evaluate one well-formed `name = expr` binding (`eq_pos` is
/// the `=`) into `symtab`, reporting a failure at `b_path` as
/// `Invalid expression in let binding '<name>': <error>` with the caret
/// aligned to the full binding string (matching Python and the run-time
/// `evaluate_let_bindings`). A failed binding is bound as
/// `Unresolved(ANY)` so later bindings and format strings in the scope
/// still evaluate instead of cascading "Undefined variable" errors.
///
/// `check_self_reference` adds pass 8's structural self-reference check
/// (the job-creation re-check leaves structure to template validation).
pub(super) fn evaluate_let_binding(
    binding: &str,
    eq_pos: usize,
    b_path: &[PathElement],
    check_self_reference: bool,
    symtab: &mut SymbolTable,
    ev: &FsEval,
    errors: &mut ValidationErrors,
) {
    let name = binding[..eq_pos].trim();
    let expr = binding[eq_pos + 1..].trim();
    // The prefix is included in error messages so caret positions align with
    // the full binding string, matching Python's behavior.
    let expr_start =
        eq_pos + 1 + binding[eq_pos + 1..].len() - binding[eq_pos + 1..].trim_start().len();
    let prefix = &binding[..expr_start];
    let report = |e: &openjd_expr::ExpressionError, errors: &mut ValidationErrors| {
        errors.add(
            b_path,
            format!(
                "Invalid expression in let binding '{name}': {}",
                e.message_with_expr_prefix(prefix)
            ),
        );
    };
    match ParsedExpression::with_profile(expr, &ev.profile) {
        Ok(parsed) => {
            // Check self-reference using the parsed AST's accessed symbols
            // rather than heuristic regex matching on the raw expression string.
            if check_self_reference && parsed.accessed_symbols().contains(name) {
                errors.add(b_path, format!("'{name}' references itself."));
            }
            match ev
                .budgeted(parsed.with_library(&ev.lib))
                .evaluate(&[symtab as &SymbolTable])
            {
                Ok(result) => {
                    // Set the binding in the symtab with its inferred value/type
                    // so subsequent bindings and format strings see the correct type.
                    // `set` fails only when the key path collides with an existing
                    // scalar or table, as a binding named like a scope root
                    // (`Session`) does. Template validation reports the name, so
                    // the binding is dropped and the scope keeps its symbol.
                    let _ = symtab.set(name, result);
                }
                Err(e) => {
                    report(&e, errors);
                    // Still add as unresolved(ANY) so later bindings don't cascade errors
                    let _ = symtab.set(name, ExprValue::unresolved(ExprType::ANY));
                }
            }
        }
        Err(e) => {
            report(&e, errors);
            let _ = symtab.set(name, ExprValue::unresolved(ExprType::ANY));
        }
    }
}
