// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Expression fields per Template Schemas §7.6 (`@expr <type>`).
//!
//! An expression field holds one Expression Language expression, written
//! without `{{ }}`, or a boolean, integer, or float scalar used as written.
//! [`ExprField`] is the value as a template writes it. The crate-private
//! functions below check it against the field's **target type**: at
//! template validation ([`validate`]), before its stage, where it may be
//! known ([`known_value`]), and when it is evaluated ([`resolve`]). Each
//! field that uses the type supplies its own target type, scope, and
//! stage, so later fields reuse the checker unchanged.

use openjd_expr::{
    ExprProfile, ExprType, ExprValue, ExpressionError, FunctionLibrary, ParsedExpression,
    PathFormat, SymbolTable, TypeFitError, ValueFitError,
};
use serde::{Deserialize, Deserializer};
use std::sync::Arc;

use crate::types::ValidationContext;

/// The value of an expression field (Template Schemas §7.6), as written.
///
/// A YAML or JSON boolean decodes as [`Bool`](Self::Bool), an integer as
/// [`Int`](Self::Int), a number with a fraction or exponent as
/// [`Float`](Self::Float), a string as [`Expression`](Self::Expression),
/// and a present `null` as [`Null`](Self::Null). A list, a map, or an
/// integer above `i64::MAX` that fits `u64` is a decode error; a larger
/// integer, or one below `i64::MIN`, arrives from JSON number parsing as a
/// float and decodes as [`Float`](Self::Float).
///
/// A scalar of any type decodes, and so does a present `null`, so that
/// template validation, which knows the field's target type, can report
/// a scalar that does not fit it, or the `null`, at the field's path. A
/// string is never read as a scalar: `"true"` is the expression `true`.
///
/// serde decodes a present `null` as `None` for a plain `Option` field, so
/// an optional expression field needs a `deserialize_with` that keeps it as
/// `Some(Null)`; `enableIf` uses one.
#[derive(Debug, Clone)]
pub enum ExprField {
    /// A boolean scalar, used as written.
    Bool(bool),
    /// An integer scalar, used as written (widened for a `float` target).
    Int(i64),
    /// A float scalar, used as written.
    Float(f64),
    /// A string: the source of one expression, without `{{ }}`.
    Expression(String),
    /// A present `null`, which template validation rejects (§7.6). An
    /// absent field is `None` in the `Option` that holds an `ExprField`,
    /// never this.
    Null,
}

/// Floats compare by bit pattern, which is reflexive, as `Eq` requires. A
/// decoded value is never NaN (JSON has none, and YAML's `.nan` does not
/// decode to a number); the one difference from `f64` equality a template
/// can show is that `-0.0` and `0.0` are unequal, as they are written
/// differently.
impl PartialEq for ExprField {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Expression(a), Self::Expression(b)) => a == b,
            (Self::Null, Self::Null) => true,
            _ => false,
        }
    }
}

impl Eq for ExprField {}

impl ExprField {
    /// The boolean scalar, or `None` for any other value, an expression
    /// included (even a constant one such as `"true"`, which is evaluated
    /// like any other).
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

impl ExprField {
    /// Decode a YAML/JSON value. `field`, when given, names the field in a
    /// decode error, as well as the path the error carries.
    fn from_json(value: serde_json::Value, field: Option<&str>) -> Result<Self, String> {
        match value {
            serde_json::Value::Bool(b) => Ok(Self::Bool(b)),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Ok(Self::Int(i))
                } else if let Some(f) = n.as_f64().filter(|_| n.is_f64()) {
                    Ok(Self::Float(f))
                } else {
                    // A `u64` above `i64::MAX`. (An integer outside both
                    // reaches here as a JSON float, which YAML's and
                    // serde_json's number parsing produce for it.)
                    let prefix = field.map(|f| format!("{f}: ")).unwrap_or_default();
                    Err(format!(
                        "{prefix}the integer {n} is out of range for an expression field \
                         (Template Schemas §7.6)"
                    ))
                }
            }
            serde_json::Value::String(s) => Ok(Self::Expression(s)),
            serde_json::Value::Null => Ok(Self::Null),
            _ => Err(match field {
                Some(f) => format!(
                    "{f} must be a boolean, integer, float, or string (an expression field, \
                     Template Schemas §7.6)"
                ),
                None => "an expression field must be a boolean, integer, float, or string \
                         (Template Schemas §7.6)"
                    .to_string(),
            }),
        }
    }
}

impl<'de> Deserialize<'de> for ExprField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_json(value, None).map_err(serde::de::Error::custom)
    }
}

/// `deserialize_with` for an optional `enableIf` (§3.2 item 3.2, §4 item 6):
/// a present `null` becomes `Some(ExprField::Null)` rather than `None`, so
/// that template validation reports it at the field's path (§7.6). Pair it
/// with `#[serde(default)]`, which gives `None` when the key is absent. A
/// value of another kind is a decode error that names `enableIf`.
pub(crate) fn deserialize_enable_if<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ExprField>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    ExprField::from_json(value, Some("enableIf"))
        .map(Some)
        .map_err(serde::de::Error::custom)
}

/// What an expression field is evaluated with: the profile it parses
/// under, the function library, and the caller's evaluation budgets. The
/// scope (the symbol table) is passed per call. Paths are always POSIX:
/// both expression fields (the two `enableIf`s) are evaluated in
/// template scope, not a host context (Template Schemas §7.6, the paragraph
/// after its rules).
pub(crate) struct ExprFieldEval {
    profile: ExprProfile,
    library: Arc<FunctionLibrary>,
    memory_limit: Option<usize>,
    operation_limit: Option<usize>,
}

impl ExprFieldEval {
    /// The evaluator for an expression field of a document validated or
    /// instantiated with `ctx`: its profile in template scope and the
    /// caller's budgets.
    pub(crate) fn for_template_scope(ctx: &ValidationContext) -> Self {
        let profile = ctx.profile.to_expr_profile(openjd_expr::HostContext::None);
        Self {
            library: FunctionLibrary::for_profile(&profile),
            profile,
            memory_limit: ctx.caller_limits.max_eval_memory_bytes,
            operation_limit: ctx.caller_limits.max_eval_operations,
        }
    }

    fn parse(&self, source: &str) -> Result<ParsedExpression, String> {
        ParsedExpression::with_profile(source, &self.profile).map_err(|e| {
            let text = e.to_string();
            // §7.6 rule 1: a value written as a Format String is a parse
            // error, and the message should say why.
            let text = if source.contains("{{") {
                with_format_string_hint(&text, &e.message())
            } else {
                text
            };
            format!("Invalid expression: {text}")
        })
    }

    fn evaluate(
        &self,
        parsed: &ParsedExpression,
        symtab: &SymbolTable,
    ) -> Result<ExprValue, ExpressionError> {
        let mut builder = parsed
            .with_library(&self.library)
            // Both expression fields (the two `enableIf`s) are evaluated
            // in template scope, not a host context: POSIX paths always
            // (Template Schemas §7.6, after its rules). A
            // later expression field in a host context would need a path
            // format here.
            .with_path_format(PathFormat::Posix);
        if let Some(m) = self.memory_limit {
            builder = builder.with_memory_limit(m);
        }
        if let Some(o) = self.operation_limit {
            builder = builder.with_operation_limit(o);
        }
        builder.evaluate(&[symtab])
    }
}

/// `text`, a rendered expression error whose first part is `summary`,
/// with the §7.6 rule 1 hint after the summary. The hint goes before the
/// expression and caret lines that follow, so the error stays one block of
/// indented continuation lines. When `text` does not start with `summary`
/// the hint goes before the first line break.
fn with_format_string_hint(text: &str, summary: &str) -> String {
    let at = if text.starts_with(summary) {
        summary.len()
    } else {
        text.find('\n').unwrap_or(text.len())
    };
    let sep = if text[..at].ends_with(['.', '?', '!']) {
        " "
    } else {
        ". "
    };
    format!(
        "{}{sep}An expression field takes an expression without '{{{{ }}}}' (Template Schemas \
         §7.6).{}",
        &text[..at],
        &text[at..]
    )
}

/// "a boolean scalar or a string holding one expression", naming the
/// scalar kinds that fit `target`, for the messages about a written value.
fn accepted_forms(target: &ExprType) -> String {
    let kinds: Vec<&str> = [
        (ExprType::BOOL, "boolean"),
        (ExprType::INT, "integer"),
        (ExprType::FLOAT, "float"),
    ]
    .iter()
    .filter(|(t, _)| t.fit_with_int_widening(target).is_ok())
    .map(|(_, k)| *k)
    .collect();
    let scalars = match kinds.as_slice() {
        [] => return "a string holding one expression".to_string(),
        [one] => (*one).to_string(),
        [a, b] => format!("{a} or {b}"),
        [rest @ .., last] => format!("{}, or {last}", rest.join(", ")),
    };
    let article = if scalars.starts_with('i') { "an" } else { "a" };
    format!("{article} {scalars} scalar or a string holding one expression")
}

fn scalar_value(field: &ExprField, target: &ExprType) -> Option<Result<ExprValue, String>> {
    let (value, kind, text) = match field {
        ExprField::Bool(b) => (ExprValue::Bool(*b), "boolean", b.to_string()),
        ExprField::Int(i) => (ExprValue::Int(*i), "integer", i.to_string()),
        ExprField::Float(f) => match openjd_expr::value::Float64::new(*f) {
            // `{:?}` keeps the fraction of a whole number: `3.0`, not `3`.
            Ok(v) => (ExprValue::Float(v), "float", format!("{f:?}")),
            Err(_) => {
                return Some(Err(format!(
                    "the float scalar {f:?} is not a finite number (Template Schemas §7.6)."
                )))
            }
        },
        ExprField::Null => {
            return Some(Err(format!(
                "must not be null: an expression field of type {target} takes {} (Template \
                 Schemas §7.6).",
                accepted_forms(target)
            )))
        }
        ExprField::Expression(_) => return None,
    };
    Some(value.fit_with_int_widening(target).map_err(|_| {
        format!(
            "the {kind} scalar {text} does not fit type {target}: an expression field of type \
             {target} takes {} (Template Schemas §7.6).",
            accepted_forms(target)
        )
    }))
}

/// Template validation of an expression field against `target` (§7.6
/// rules 1, 2, and 4), with `symtab` the field's scope at template
/// validation. Returns the message to report at the field's path.
///
/// A scalar must fit `target`, and a `null` is an error. An expression
/// must parse, its references must be available in `symtab`, and its
/// static type must fit `target` ([`ExprType::fit_with_int_widening`]).
pub(crate) fn validate(
    field: &ExprField,
    target: &ExprType,
    symtab: &SymbolTable,
    ev: &ExprFieldEval,
) -> Result<(), String> {
    let ExprField::Expression(source) = field else {
        return scalar_value(field, target)
            .expect("every non-expression form is a scalar or null")
            .map(|_| ());
    };
    let parsed = ev.parse(source)?;
    let value = ev
        .evaluate(&parsed, symtab)
        .map_err(|e| format!("Invalid expression: {e}"))?;
    // A static type of `any` gives no type to check: a `let` binding
    // that failed, which pass 8 reports itself, is bound so.
    if let Err(TypeFitError::Mismatch(t)) = value.expr_type().fit_with_int_widening(target) {
        if t.code() == openjd_expr::TypeCode::Any {
            return Ok(());
        }
    }
    fit_type(&value, target)
}

/// `value`'s static type checked against `target`, or the message for a
/// type that does not fit.
fn fit_type(value: &ExprValue, target: &ExprType) -> Result<(), String> {
    value
        .expr_type()
        .fit_with_int_widening(target)
        .map_err(|e| match e {
            TypeFitError::NullType => {
                format!(
                    "has type nulltype, which does not fit type {target} (Template Schemas §7.6)."
                )
            }
            TypeFitError::Mismatch(t) => format!(
                "has type {t}, which does not fit type {target}; an expression field converts no \
             type except int to float (Template Schemas §7.6)."
            ),
        })
}

/// Evaluate an expression field against `target` (§7.6), with `symtab`
/// the field's scope at its stage. Returns the value, an `int` widened
/// where `target` wants a `float`, or the message to report at the
/// field's path: a failed evaluation, a `null` result, or a result that
/// does not fit. A scalar or `null` that template validation would reject
/// is rejected with its message.
pub(crate) fn resolve(
    field: &ExprField,
    target: &ExprType,
    symtab: &SymbolTable,
    ev: &ExprFieldEval,
) -> Result<ExprValue, String> {
    let ExprField::Expression(source) = field else {
        return scalar_value(field, target).expect("every non-expression form is a scalar or null");
    };
    fit_result(evaluate_expression(source, symtab, ev)?, target)
}

/// The value of the expression `source` at job creation, or the message
/// for a parse or evaluation error.
fn evaluate_expression(
    source: &str,
    symtab: &SymbolTable,
    ev: &ExprFieldEval,
) -> Result<ExprValue, String> {
    let parsed = ev.parse(source)?;
    ev.evaluate(&parsed, symtab)
        .map_err(|e| format!("could not be evaluated: {e}"))
}

/// As [`resolve`], with `symtab` binding some values as `unresolved[T]`
/// (Template Schemas §4 items 6 and 7, `ENV_PARAMS`): `Ok(None)` when the
/// value is unresolved and its type fits `target`. So an error is returned
/// only where it holds whatever the unresolved values are: a failed
/// evaluation, a `null` or a concrete value that does not fit, or an
/// unresolved value whose type does not fit. An exceeded evaluation budget
/// (operations or memory) of an expression that reads an unresolved value
/// is `Ok(None)` too: with a value unresolved the evaluator takes both
/// sides of a conditional or an `and`, which no concrete evaluation does,
/// so the budget error may not hold for any value. The evaluation still
/// stops at the budget.
pub(crate) fn resolve_partially(
    field: &ExprField,
    target: &ExprType,
    symtab: &SymbolTable,
    ev: &ExprFieldEval,
) -> Result<Option<ExprValue>, String> {
    let ExprField::Expression(source) = field else {
        return scalar_value(field, target)
            .expect("every non-expression form is a scalar or null")
            .map(Some);
    };
    let parsed = ev.parse(source)?;
    let value = match ev.evaluate(&parsed, symtab) {
        Ok(value) => value,
        Err(e) if is_budget_error(&e) && reads_unresolved(&parsed, symtab) => return Ok(None),
        Err(e) => return Err(format!("could not be evaluated: {e}")),
    };
    if value.is_unresolved() {
        return fit_type(&value, target).map(|()| None);
    }
    fit_result(value, target).map(Some)
}

/// Whether `e`, or an error it holds, is an exceeded operation or memory
/// budget.
fn is_budget_error(e: &openjd_expr::ExpressionError) -> bool {
    matches!(
        e.kind(),
        openjd_expr::ExpressionErrorKind::MemoryLimitExceeded { .. }
            | openjd_expr::ExpressionErrorKind::OperationLimitExceeded { .. }
    ) || e.sub_errors().iter().any(is_budget_error)
}

/// Whether `parsed` reads a symbol that `symtab` binds as unresolved.
fn reads_unresolved(parsed: &ParsedExpression, symtab: &SymbolTable) -> bool {
    parsed
        .accessed_symbols()
        .iter()
        .any(|name| symtab.get_value(name).is_some_and(ExprValue::is_unresolved))
}

/// An evaluated expression field's value checked against `target`, or the
/// message for a `null` or a value that does not fit.
fn fit_result(value: ExprValue, target: &ExprType) -> Result<ExprValue, String> {
    value.fit_with_int_widening(target).map_err(|e| match e {
        ValueFitError::Null => {
            format!("resolved to null, which does not fit type {target} (Template Schemas §7.6).")
        }
        ValueFitError::Mismatch(t) => format!(
            "resolved to a value of type {t}, which does not fit type {target} (Template \
             Schemas §7.6)."
        ),
    })
}

/// The symbols an expression field reads, or `None` for a scalar, a
/// `null`, or an expression that does not parse.
pub(crate) fn accessed_symbols(
    field: &ExprField,
    ev: &ExprFieldEval,
) -> Option<std::collections::HashSet<String>> {
    let ExprField::Expression(source) = field else {
        return None;
    };
    ev.parse(source).ok().map(|p| p.accessed_symbols().clone())
}

/// The value of an expression field before the stage at which it is
/// evaluated, when it is *known* there (Template Schemas §7.6 rule 5):
/// `symtab` binds each value not yet known to `unresolved[T]` of its type.
/// A scalar that fits `target` is known. An expression is known when it
/// parses, evaluates, and gives a value that is not unresolved and fits
/// `target`, by the Expression Language's rules for unknown operands
/// (2026-02 §2.1.6) and for conditionals with unknown conditions, so
/// `"true"` and `"Param.F and false"` are known and `"Param.F"` is not.
/// `None` otherwise, a parse or evaluation error included: template
/// validation reports those elsewhere, and a field it cannot evaluate is
/// not known.
pub(crate) fn known_value(
    field: &ExprField,
    target: &ExprType,
    symtab: &SymbolTable,
    ev: &ExprFieldEval,
) -> Option<ExprValue> {
    let ExprField::Expression(source) = field else {
        return scalar_value(field, target)?.ok();
    };
    let parsed = ev.parse(source).ok()?;
    let value = ev.evaluate(&parsed, symtab).ok()?;
    if value.is_unresolved() {
        return None;
    }
    fit_result(value, target).ok()
}

/// The value of an optional `bool` expression field (an `enableIf`) when
/// it is known before it is evaluated ([`known_value`]): `Some(true)` when
/// the field is absent, which is `true`.
pub(crate) fn known_bool(
    field: Option<&ExprField>,
    symtab: &SymbolTable,
    ev: &ExprFieldEval,
) -> Option<bool> {
    let Some(field) = field else {
        return Some(true);
    };
    match known_value(field, &ExprType::BOOL, symtab, ev)? {
        ExprValue::Bool(b) => Some(b),
        // `known_value` returns only values that fit `bool`.
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ty(s: &str) -> ExprType {
        ExprType::parse(s).expect("type")
    }

    fn with_ev<R>(f: impl FnOnce(&ExprFieldEval) -> R) -> R {
        let profile = ExprProfile::current();
        f(&ExprFieldEval {
            library: FunctionLibrary::for_profile(&profile),
            profile,
            memory_limit: None,
            operation_limit: None,
        })
    }

    fn expr(s: &str) -> ExprField {
        ExprField::Expression(s.to_string())
    }

    #[test]
    fn validate_scalars_against_target() {
        let st = SymbolTable::new();
        with_ev(|ev| {
            assert_eq!(
                validate(&ExprField::Bool(false), &ExprType::BOOL, &st, ev),
                Ok(())
            );
            assert_eq!(
                validate(&ExprField::Int(3), &ExprType::FLOAT, &st, ev),
                Ok(())
            );
            assert_eq!(
                validate(&ExprField::Float(3.0), &ExprType::FLOAT, &st, ev),
                Ok(())
            );
            assert_eq!(
                validate(&ExprField::Int(1), &ExprType::BOOL, &st, ev),
                Err(
                    "the integer scalar 1 does not fit type bool: an expression field of type \
                     bool takes a boolean scalar or a string holding one expression (Template \
                     Schemas §7.6)."
                        .to_string()
                )
            );
            assert_eq!(
                validate(&ExprField::Float(3.0), &ExprType::BOOL, &st, ev),
                Err(
                    "the float scalar 3.0 does not fit type bool: an expression field of type \
                     bool takes a boolean scalar or a string holding one expression (Template \
                     Schemas §7.6)."
                        .to_string()
                )
            );
            assert_eq!(
                validate(&ExprField::Float(1.5), &ExprType::INT, &st, ev),
                Err(
                    "the float scalar 1.5 does not fit type int: an expression field of type \
                     int takes an integer scalar or a string holding one expression (Template \
                     Schemas §7.6)."
                        .to_string()
                )
            );
            assert_eq!(
                validate(&ExprField::Null, &ty("int | float"), &st, ev),
                Err(
                    "must not be null: an expression field of type float | int takes an \
                     integer or float scalar or a string holding one expression (Template \
                     Schemas §7.6)."
                        .to_string()
                )
            );
            assert_eq!(
                validate(&ExprField::Bool(true), &ExprType::STRING, &st, ev),
                Err(
                    "the boolean scalar true does not fit type string: an expression field \
                     of type string takes a string holding one expression (Template Schemas \
                     §7.6)."
                        .to_string()
                )
            );
        });
    }

    #[test]
    fn validate_expressions() {
        let mut st = SymbolTable::new();
        st.set("Param.Mode", ExprValue::unresolved(ExprType::STRING))
            .expect("set");
        st.set("Param.Count", ExprValue::unresolved(ExprType::INT))
            .expect("set");
        with_ev(|ev| {
            assert_eq!(validate(&expr("true"), &ExprType::BOOL, &st, ev), Ok(()));
            assert_eq!(
                validate(&expr("Param.Mode == 'on'"), &ExprType::BOOL, &st, ev),
                Ok(())
            );
            assert_eq!(
                validate(
                    &expr("None if Param.Mode == 'x' else true"),
                    &ExprType::BOOL,
                    &st,
                    ev
                ),
                Ok(())
            );
            assert_eq!(
                validate(&expr("Param.Count"), &ExprType::FLOAT, &st, ev),
                Ok(())
            );
            assert_eq!(
                validate(&expr("Param.Mode"), &ExprType::BOOL, &st, ev),
                Err(
                    "has type string, which does not fit type bool; an expression field \
                     converts no type except int to float (Template Schemas §7.6)."
                        .to_string()
                )
            );
            assert_eq!(
                validate(&expr("None"), &ExprType::BOOL, &st, ev),
                Err(
                    "has type nulltype, which does not fit type bool (Template Schemas §7.6)."
                        .to_string()
                )
            );
            assert_eq!(
                validate(&expr("{{ true }}"), &ExprType::BOOL, &st, ev),
                Err(
                    "Invalid expression: Set literals are not supported. An expression field \
                     takes an expression without '{{ }}' (Template Schemas §7.6).\n  {{ true }}\n  \
                     ^~~~~~~~~~"
                        .to_string()
                )
            );
            // No hint for a parse error of a value without `{{`.
            assert_eq!(
                validate(&expr("1 +"), &ExprType::BOOL, &st, ev),
                Err(
                    "Invalid expression: Syntax error: Expected an expression\n  1 +\n  ^~~"
                        .to_string()
                )
            );
            assert_eq!(
                validate(&expr("Param.Nope"), &ExprType::BOOL, &st, ev),
                Err(
                    "Invalid expression: Undefined variable: 'Param.Nope'. Did you mean: \
                     Param.Mode\n  Param.Nope\n  ~~~~~~^~~~"
                        .to_string()
                )
            );
            // A '{{' inside a string literal is text, not a format string.
            assert_eq!(
                validate(&expr("'{{x}}' != Param.Mode"), &ExprType::BOOL, &st, ev),
                Ok(())
            );
        });
    }

    #[test]
    fn format_string_hint_placement() {
        let hint = "An expression field takes an expression without '{{ }}' (Template Schemas \
                    §7.6).";
        // After the summary, before the expression and caret lines.
        assert_eq!(
            with_format_string_hint("Bad thing\n  {{x}}\n  ^", "Bad thing"),
            format!("Bad thing. {hint}\n  {{{{x}}}}\n  ^")
        );
        // A summary that already ends a sentence gets no second period.
        assert_eq!(
            with_format_string_hint("Bad thing.\n  {{x}}", "Bad thing."),
            format!("Bad thing. {hint}\n  {{{{x}}}}")
        );
        // So does one that ends a question.
        assert_eq!(
            with_format_string_hint("Forgot a comma?\n  {{x}}", "Forgot a comma?"),
            format!("Forgot a comma? {hint}\n  {{{{x}}}}")
        );
        assert_eq!(
            with_format_string_hint("Stop!\n  {{x}}", "Stop!"),
            format!("Stop! {hint}\n  {{{{x}}}}")
        );
        // A summary that spans lines: after the whole summary.
        assert_eq!(
            with_format_string_hint("Bad\nthing\n  {{x}}", "Bad\nthing"),
            format!("Bad\nthing. {hint}\n  {{{{x}}}}")
        );
        // Text that does not start with the summary: before the first line
        // break, or at the end when there is none.
        assert_eq!(
            with_format_string_hint("Other\n  {{x}}", "Bad thing"),
            format!("Other. {hint}\n  {{{{x}}}}")
        );
        assert_eq!(
            with_format_string_hint("Other", "Bad thing"),
            format!("Other. {hint}")
        );
    }

    #[test]
    fn the_hint_needs_a_double_brace() {
        // A single brace is a set literal, not a format string.
        with_ev(|ev| {
            assert_eq!(
                validate(&expr("{1}"), &ExprType::BOOL, &SymbolTable::new(), ev),
                Err("Invalid expression: Set literals are not supported\n  {1}\n  ^~~".to_string())
            );
        });
    }

    #[test]
    fn accepted_forms_name_the_scalars_that_fit() {
        assert_eq!(
            accepted_forms(&ExprType::BOOL),
            "a boolean scalar or a string holding one expression"
        );
        // An int widens to float, so a float target takes both.
        assert_eq!(
            accepted_forms(&ExprType::FLOAT),
            "an integer or float scalar or a string holding one expression"
        );
        assert_eq!(
            accepted_forms(&ExprType::ANY),
            "a boolean, integer, or float scalar or a string holding one expression"
        );
        assert_eq!(
            accepted_forms(&ty("list[int]")),
            "a string holding one expression"
        );
    }

    #[test]
    fn a_non_finite_float_scalar_is_an_error() {
        // Not reachable by decoding (YAML delivers `.inf` and `.nan` as
        // strings), but a template built in code may hold one.
        with_ev(|ev| {
            assert_eq!(
                validate(
                    &ExprField::Float(f64::NAN),
                    &ExprType::FLOAT,
                    &SymbolTable::new(),
                    ev
                ),
                Err(
                    "the float scalar NaN is not a finite number (Template Schemas §7.6)."
                        .to_string()
                )
            );
        });
    }

    #[test]
    fn resolve_values() {
        let mut st = SymbolTable::new();
        st.set("Param.Mode", ExprValue::String("off".into()))
            .expect("set");
        with_ev(|ev| {
            assert_eq!(
                resolve(&expr("Param.Mode == 'on'"), &ExprType::BOOL, &st, ev),
                Ok(ExprValue::Bool(false))
            );
            assert_eq!(
                resolve(&ExprField::Bool(true), &ExprType::BOOL, &st, ev),
                Ok(ExprValue::Bool(true))
            );
            assert_eq!(
                resolve(&expr("2"), &ExprType::FLOAT, &st, ev).map(|v| v.expr_type()),
                Ok(ExprType::FLOAT)
            );
            assert_eq!(
                resolve(&ExprField::Int(2), &ExprType::FLOAT, &st, ev).map(|v| v.expr_type()),
                Ok(ExprType::FLOAT)
            );
            assert_eq!(
                resolve(
                    &expr("None if Param.Mode == 'off' else true"),
                    &ExprType::BOOL,
                    &st,
                    ev
                ),
                Err(
                    "resolved to null, which does not fit type bool (Template Schemas §7.6)."
                        .to_string()
                )
            );
            assert_eq!(
                resolve(&expr("Param.Mode"), &ExprType::BOOL, &st, ev),
                Err(
                    "resolved to a value of type string, which does not fit type bool \
                     (Template Schemas §7.6)."
                        .to_string()
                )
            );
            assert_eq!(
                resolve(&expr("[1][5]"), &ExprType::BOOL, &st, ev),
                Err(
                    "could not be evaluated: Index 5 out of bounds for list of length 1\n  \
                     [1][5]\n  ~~~^~~"
                        .to_string()
                )
            );
        });
    }

    #[test]
    fn decode_forms() {
        let d = |s: &str| serde_json::from_str::<ExprField>(s);
        assert_eq!(d("true").expect("bool"), ExprField::Bool(true));
        assert_eq!(d("3").expect("int"), ExprField::Int(3));
        assert_eq!(d("3.0").expect("float"), ExprField::Float(3.0));
        assert_eq!(d("\"true\"").expect("string"), expr("true"));
        // A string is kept as written; the parser trims it.
        assert_eq!(d("\" true \"").expect("string"), expr(" true "));
        assert_eq!(d("null").expect("null"), ExprField::Null);
        assert_eq!(
            d("[true]").expect_err("list").to_string(),
            "an expression field must be a boolean, integer, float, or string (Template Schemas \
             §7.6)"
        );
        assert_eq!(
            d("18446744073709551615").expect_err("u64").to_string(),
            "the integer 18446744073709551615 is out of range for an expression field (Template \
             Schemas §7.6)"
        );
        // Beyond u64 (or below i64), JSON number parsing gives a float.
        assert_eq!(
            d("-9223372036854775809").expect("float"),
            ExprField::Float(-9223372036854775809.0)
        );
        // `deserialize_enable_if` names the field and keeps a present null.
        let e = |s: &str| {
            deserialize_enable_if(&mut serde_json::Deserializer::from_str(s))
                .map_err(|e| e.to_string())
        };
        assert_eq!(e("null"), Ok(Some(ExprField::Null)));
        assert_eq!(e("false"), Ok(Some(ExprField::Bool(false))));
        assert_eq!(
            e("{}"),
            Err(
                "enableIf must be a boolean, integer, float, or string (an expression field, \
                 Template Schemas §7.6)"
                    .to_string()
            )
        );
        assert_eq!(
            e("18446744073709551615"),
            Err(
                "enableIf: the integer 18446744073709551615 is out of range for an expression \
                 field (Template Schemas §7.6)"
                    .to_string()
            )
        );
        assert_ne!(ExprField::Float(0.0), ExprField::Float(-0.0));
        assert_eq!(ExprField::Float(1.5), ExprField::Float(1.5));
        assert_ne!(ExprField::Int(1), ExprField::Float(1.0));
        assert_eq!(ExprField::Int(2), ExprField::Int(2));
        assert_ne!(ExprField::Int(1), ExprField::Int(2));
        assert_eq!(expr("ab"), expr("ab"));
        assert_ne!(expr("ab"), expr("ba"));
        assert_eq!(ExprField::Bool(true), ExprField::Bool(true));
        assert_ne!(ExprField::Bool(true), ExprField::Bool(false));
    }

    #[test]
    fn as_bool_reads_only_a_boolean_scalar() {
        assert_eq!(ExprField::Bool(true).as_bool(), Some(true));
        assert_eq!(ExprField::Bool(false).as_bool(), Some(false));
        // A constant expression is evaluated like any other, not read.
        assert_eq!(expr("true").as_bool(), None);
        assert_eq!(ExprField::Int(1).as_bool(), None);
        assert_eq!(ExprField::Null.as_bool(), None);
    }
}
