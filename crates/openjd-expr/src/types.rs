// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Expression type system.
//!
//! Mirrors Python `openjd.expr._types` and the spec's ExprType definition.
//! Supports primitive types, list types, union types, type variables,
//! unresolved types, and normalization rules.

use std::collections::HashMap;
use std::fmt;

use crate::error::{ExpressionError, ExpressionErrorKind};

/// The maximum nesting depth of an [`ExprType`].
///
/// A type's depth is the number of types on the longest path from it down
/// to a type with no parameters, not counting `unresolved[...]` wrappers:
/// `int` is 1 deep, `list[int]` 2, `list[int | string]` 3,
/// `(int) -> list[int]` 3, and `unresolved[list[int]]` 2, as deep as
/// `list[int]`. Lists, unions and signatures each count as a level.
/// `unresolved[T]` does not, so that the type of an unresolved value is as
/// deep as its constraint, and an `ExprValue::Unresolved` holding any type
/// has a type. Only a one-parameter `unresolved` counts no level; a bare or
/// many-parameter one (which only [`ExprType::new`] builds) counts one. A
/// one-parameter `unresolved` is never the parameter of another
/// one-parameter `unresolved` (`unresolved[unresolved[T]]` normalizes to
/// `unresolved[T]`), so a type `MAX_TYPE_DEPTH` deep nests at most
/// `2 * MAX_TYPE_DEPTH` levels.
///
/// Every constructor rejects a type deeper than this with
/// [`ExpressionErrorKind::TypeTooDeep`], so no `ExprType` value is ever
/// deeper. That bounds the recursion of every operation that walks a type
/// (`==`, `Hash`, `Display`, `Debug`, `Drop`, [`ExprType::satisfies`],
/// [`ExprType::match_type`], coercion), which would otherwise overflow the
/// stack and abort the process on a type built deep enough through this
/// API.
///
/// [`ExprType::parse`] stops at 10 levels of nesting (11 deep), the function
/// library's signatures are at most 4 deep, and list values a template
/// builds nest at most two lists, so no parsed type and no concrete value
/// built from a template's values comes near the limit. (A value built
/// through the Rust API, and values an evaluation derives from it, can.)
/// Static typing builds deeper types: a list comprehension over an
/// unresolved value is `list[T | nulltype]`, two levels over its element,
/// so 31 comprehensions, each the body of the next, type as 63 deep, and
/// nesting more that way fails,
/// although [`MAX_EXPRESSION_DEPTH`](crate::MAX_EXPRESSION_DEPTH) (also 64)
/// allows about twice as many. Comprehension bodies wrapped in many
/// `([x] if C else 1)`, and chains of `let` bindings, can type deeper than
/// any fixed limit. All of these contrived expressions fail validation with
/// [`ExpressionErrorKind::TypeTooDeep`], a deliberate hardening limit like
/// `MAX_EXPRESSION_DEPTH` (see `specs/expr/type-system.md` § Depth limit).
pub const MAX_TYPE_DEPTH: usize = 64;

/// Type codes for expression values.
///
/// Marked `#[non_exhaustive]` so that future revisions and extensions can
/// introduce new primitive types (e.g. `Duration`, `Url`) without a SemVer
/// break. External callers must use a wildcard arm when matching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
#[non_exhaustive]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub enum TypeCode {
    NullType,
    Bool,
    Int,
    Float,
    String,
    Path,
    List,
    RangeExpr,
    Any,
    Union,
    NoReturn,
    Unresolved,
    TypeVarT,
    TypeVarT1,
    TypeVarT2,
    TypeVarT3,
    /// Function signature: params are [param_type_0, ..., param_type_n, return_type].
    Signature,
}

/// Represents a type in the expression language.
///
/// Fields are crate-private to enforce normalization and the
/// [`MAX_TYPE_DEPTH`] limit via constructors, which return `Err` for a type
/// deeper than the limit. Use [`code()`](ExprType::code) and
/// [`params()`](ExprType::params) for read access.
#[derive(Clone, Eq, serde::Serialize)]
pub struct ExprType {
    code: TypeCode,
    params: Vec<ExprType>,
    /// This type's depth (see [`MAX_TYPE_DEPTH`]), computed once by
    /// [`ExprType::build`]. At most `MAX_TYPE_DEPTH`, so it fits a `u8`,
    /// which sits in the struct's padding. It is a function of `code` and
    /// `params`, so equality and hashing ignore it.
    #[serde(skip)]
    depth: u8,
}

// `MAX_TYPE_DEPTH` must fit the `depth` field.
const _: () = assert!(MAX_TYPE_DEPTH < u8::MAX as usize);

impl fmt::Debug for ExprType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The cached depth is not part of the type's identity.
        f.debug_struct("ExprType")
            .field("code", &self.code)
            .field("params", &self.params)
            .finish()
    }
}

// ── Constants ──

impl ExprType {
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const BOOL: ExprType = ExprType {
        code: TypeCode::Bool,
        params: Vec::new(),
        depth: 1,
    };
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const INT: ExprType = ExprType {
        code: TypeCode::Int,
        params: Vec::new(),
        depth: 1,
    };
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const FLOAT: ExprType = ExprType {
        code: TypeCode::Float,
        params: Vec::new(),
        depth: 1,
    };
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const STRING: ExprType = ExprType {
        code: TypeCode::String,
        params: Vec::new(),
        depth: 1,
    };
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const PATH: ExprType = ExprType {
        code: TypeCode::Path,
        params: Vec::new(),
        depth: 1,
    };
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const RANGE_EXPR: ExprType = ExprType {
        code: TypeCode::RangeExpr,
        params: Vec::new(),
        depth: 1,
    };
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const NULLTYPE: ExprType = ExprType {
        code: TypeCode::NullType,
        params: Vec::new(),
        depth: 1,
    };
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const ANY: ExprType = ExprType {
        code: TypeCode::Any,
        params: Vec::new(),
        depth: 1,
    };
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const NORETURN: ExprType = ExprType {
        code: TypeCode::NoReturn,
        params: Vec::new(),
        depth: 1,
    };
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const T: ExprType = ExprType {
        code: TypeCode::TypeVarT,
        params: Vec::new(),
        depth: 1,
    };
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const T1: ExprType = ExprType {
        code: TypeCode::TypeVarT1,
        params: Vec::new(),
        depth: 1,
    };
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const T2: ExprType = ExprType {
        code: TypeCode::TypeVarT2,
        params: Vec::new(),
        depth: 1,
    };
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub const T3: ExprType = ExprType {
        code: TypeCode::TypeVarT3,
        params: Vec::new(),
        depth: 1,
    };

    /// The type code for this type.
    pub fn code(&self) -> TypeCode {
        self.code
    }

    /// The type parameters (e.g. element type for lists, member types for unions).
    pub fn params(&self) -> &[ExprType] {
        &self.params
    }

    /// This type's depth, as [`MAX_TYPE_DEPTH`] defines it.
    pub(crate) fn depth(&self) -> usize {
        self.depth as usize
    }

    /// The single point every `ExprType` with parameters is built through:
    /// computes the depth and rejects a type deeper than [`MAX_TYPE_DEPTH`].
    /// It does not normalize; the public constructors normalize first.
    fn build(code: TypeCode, params: Vec<ExprType>) -> Result<ExprType, ExpressionError> {
        let deepest = params.iter().map(ExprType::depth).max().unwrap_or(0);
        // `unresolved[T]` is as deep as `T` (see `MAX_TYPE_DEPTH`); every
        // other type is a level deeper than its deepest parameter.
        let depth = match (code, params.as_slice()) {
            (TypeCode::Unresolved, [_]) => deepest,
            _ => 1 + deepest,
        };
        if depth > MAX_TYPE_DEPTH {
            return Err(ExpressionError::from_kind(
                ExpressionErrorKind::TypeTooDeep {
                    limit: MAX_TYPE_DEPTH,
                },
            ));
        }
        Ok(ExprType {
            code,
            params,
            // At most `MAX_TYPE_DEPTH`, checked above, which fits a `u8`.
            depth: depth as u8,
        })
    }

    /// Build a fixed type that is a few levels deep, such as
    /// `list[string]` or `int | nulltype`, from one of the fallible
    /// constructors.
    ///
    /// Only for a type written out in the source from constants, never
    /// for one derived from a caller's type: such a type is at most 3
    /// deep, so the constructor cannot fail, and the panic is unreachable.
    pub(crate) fn fixed(t: Result<ExprType, ExpressionError>) -> ExprType {
        t.expect("a fixed type written from constants is far below MAX_TYPE_DEPTH")
    }

    /// The list type `list[elem]`.
    ///
    /// Normalizes `list[unresolved[T]]` to `unresolved[list[T]]`, since an
    /// unresolved value never sits inside a list.
    ///
    /// Returns [`ExpressionErrorKind::TypeTooDeep`] if the result would be
    /// deeper than [`MAX_TYPE_DEPTH`], that is, if `elem` is already at the
    /// limit.
    pub fn list(elem: ExprType) -> Result<Self, ExpressionError> {
        // Normalize: list[unresolved[T]] -> unresolved[list[T]]
        if let (TypeCode::Unresolved, [inner]) = (elem.code, elem.params.as_slice()) {
            let inner_list = ExprType::build(TypeCode::List, vec![inner.clone()])?;
            return ExprType::build(TypeCode::Unresolved, vec![inner_list]);
        }
        ExprType::build(TypeCode::List, vec![elem])
    }

    /// The union of `types`, normalized: nested unions are flattened,
    /// `noreturn` members dropped, duplicates removed, an `any` member
    /// absorbs the rest, an `unresolved` member is hoisted
    /// (`T | unresolved[S]` is `unresolved[T | S]`), a single member is
    /// returned as itself and no members give `noreturn`.
    ///
    /// Returns [`ExpressionErrorKind::TypeTooDeep`] if the normalized
    /// result would be deeper than [`MAX_TYPE_DEPTH`].
    pub fn union(types: Vec<ExprType>) -> Result<Self, ExpressionError> {
        normalize_union(types)
    }

    /// The type `unresolved[constraint]` of a value that is not known until
    /// run time. `unresolved[unresolved[T]]` normalizes to `unresolved[T]`.
    ///
    /// `unresolved[T]` is as deep as `T` (see [`MAX_TYPE_DEPTH`]), so this
    /// never fails today; it returns a `Result` like the other
    /// constructors.
    pub fn unresolved(constraint: ExprType) -> Result<Self, ExpressionError> {
        // Normalize: unresolved[unresolved[T]] -> unresolved[T]
        if constraint.code == TypeCode::Unresolved {
            return Ok(constraint);
        }
        ExprType::build(TypeCode::Unresolved, vec![constraint])
    }

    /// Create a function signature type: `(param_types) -> return_type`.
    /// Stored as params = [param0, param1, ..., return_type].
    ///
    /// Returns [`ExpressionErrorKind::TypeTooDeep`] if the result would be
    /// deeper than [`MAX_TYPE_DEPTH`].
    pub fn signature(
        param_types: Vec<ExprType>,
        return_type: ExprType,
    ) -> Result<Self, ExpressionError> {
        let mut params = param_types;
        params.push(return_type);
        ExprType::build(TypeCode::Signature, params)
    }

    /// Get the parameter types of a signature (all params except the last).
    pub fn sig_params(&self) -> &[ExprType] {
        debug_assert_eq!(self.code, TypeCode::Signature);
        &self.params[..self.params.len() - 1]
    }

    /// Get the return type of a signature (the last param).
    pub fn sig_return(&self) -> &ExprType {
        debug_assert_eq!(self.code, TypeCode::Signature);
        self.params.last().unwrap()
    }

    /// Try to match a call's argument types against this signature.
    /// Returns type variable bindings if successful, None if no match.
    ///
    /// A type variable that appears in more than one parameter must bind
    /// consistently across them. Two bindings are consistent when they are
    /// the same type or an implicitly coercible pair (`int`/`float`,
    /// `path`/`string`, `range_expr`/`list[int]`).
    ///
    /// A `list[<var>]` parameter matched by the empty list literal
    /// (`list[nulltype]`) binds the variable only *weakly*: if any other
    /// parameter binds it, that binding wins outright (`1 in []` binds
    /// `T = int`); if nothing else does, the variable is `nulltype` as before
    /// (`sorted([])` still returns `list[nulltype]`).
    pub fn match_call(&self, arg_types: &[ExprType]) -> Option<HashMap<TypeCode, ExprType>> {
        let sig_params = self.sig_params();
        if sig_params.len() != arg_types.len() {
            return None;
        }
        let mut bindings = HashMap::new();
        let mut weak = HashMap::new();
        for (sig_p, arg_t) in sig_params.iter().zip(arg_types.iter()) {
            let sub = sig_p.match_type(arg_t)?;
            let target = if is_empty_list_against_list_var(sig_p, arg_t) {
                &mut weak
            } else {
                &mut bindings
            };
            for (k, v) in sub {
                merge_binding(target, k, v)?;
            }
        }
        apply_weak_bindings(&mut bindings, weak);
        Some(bindings)
    }

    /// Resolve the return type of a signature given argument types.
    /// Matches args, substitutes bindings into return type.
    ///
    /// Returns `Ok(None)` if the arguments do not match, and
    /// [`ExpressionErrorKind::TypeTooDeep`] if the substituted return type
    /// would be deeper than [`MAX_TYPE_DEPTH`].
    pub fn resolve_call(
        &self,
        arg_types: &[ExprType],
    ) -> Result<Option<ExprType>, ExpressionError> {
        match self.match_call(arg_types) {
            Some(bindings) => self.sig_return().substitute(&bindings).map(Some),
            None => Ok(None),
        }
    }
}

// ── Type variable unification ──

/// True when `param` is `list[<type variable>]` and `arg` is the empty list
/// literal's type `list[nulltype]`. Such a match binds the variable weakly;
/// see [`ExprType::match_call`].
pub(crate) fn is_empty_list_against_list_var(param: &ExprType, arg: &ExprType) -> bool {
    param.code == TypeCode::List
        && arg.code == TypeCode::List
        && matches!(arg.params.as_slice(), [elem] if elem.code == TypeCode::NullType)
        && matches!(
            param.params.as_slice(),
            [v] if matches!(
                v.code,
                TypeCode::TypeVarT | TypeCode::TypeVarT1 | TypeCode::TypeVarT2 | TypeCode::TypeVarT3
            )
        )
}

/// Fold weak (empty-list) bindings into `bindings` for any variable that
/// nothing bound strongly.
pub(crate) fn apply_weak_bindings(
    bindings: &mut HashMap<TypeCode, ExprType>,
    weak: HashMap<TypeCode, ExprType>,
) {
    for (k, v) in weak {
        bindings.entry(k).or_insert(v);
    }
}

/// Record a binding for type variable `var`, reconciling it with any
/// binding the same variable already has. Returns `None` on conflict.
pub(crate) fn merge_binding(
    bindings: &mut HashMap<TypeCode, ExprType>,
    var: TypeCode,
    new: ExprType,
) -> Option<()> {
    let merged = match bindings.get(&var) {
        Some(existing) => unify_binding(existing, &new)?,
        None => new,
    };
    bindings.insert(var, merged);
    Some(())
}

/// Reconcile two candidate bindings for one type variable.
///
/// The bindings agree when they are the same type, or when one implicitly
/// coerces to the other under the language's non-destructive rules
/// (`int` → `float`, `path` → `string`, `range_expr` → `list[int]`), in
/// which case the wider type is kept. Lists reconcile element-wise, where a
/// `nulltype` element (the empty list literal `[]`) yields to the other
/// element type because `list[nulltype]` is compatible with every `list[T]`.
/// A union agrees if any member does, and `any` agrees with everything.
/// Anything else is a conflict, including a bare `nulltype` against a scalar:
/// `null` is not an `int`.
///
/// This is what lets `__contains__(list[T], T)` accept `1 in [1.0, 2.0]`,
/// `path([...]) in ["/a"]` and `[] in [[1]]` while refusing `"a" in [1, 2]`
/// and `null in [1, 2]`.
pub(crate) fn unify_binding(a: &ExprType, b: &ExprType) -> Option<ExprType> {
    unify_inner(a, b, false)
}

fn unify_inner(a: &ExprType, b: &ExprType, as_list_element: bool) -> Option<ExprType> {
    if a == b {
        return Some(a.clone());
    }
    match (a.code, b.code) {
        // `any` is the type of a value whose type is unknown (a `let` binding
        // that already failed is rebound as `unresolved[any]` so later
        // bindings do not cascade). It matches everything in `match_type` and
        // must not manufacture a conflict here either.
        (TypeCode::Any, _) => Some(b.clone()),
        (_, TypeCode::Any) => Some(a.clone()),
        (TypeCode::NullType, _) if as_list_element => Some(b.clone()),
        (_, TypeCode::NullType) if as_list_element => Some(a.clone()),
        (TypeCode::Int, TypeCode::Float) | (TypeCode::Float, TypeCode::Int) => {
            Some(ExprType::FLOAT)
        }
        (TypeCode::Path, TypeCode::String) | (TypeCode::String, TypeCode::Path) => {
            Some(ExprType::STRING)
        }
        // A `List` with no params is constructible through `ExprType::new`
        // and is malformed; it unifies with nothing rather than panicking.
        (TypeCode::RangeExpr, TypeCode::List) if matches!(b.params.first(), Some(e) if e.code == TypeCode::Int) => {
            Some(b.clone())
        }
        (TypeCode::List, TypeCode::RangeExpr) if matches!(a.params.first(), Some(e) if e.code == TypeCode::Int) => {
            Some(a.clone())
        }
        // The unified type is never deeper than the deeper of `a` and `b`
        // (every other arm returns one of them or a scalar), so `list`
        // cannot fail here; if it did, the two would not unify.
        (TypeCode::List, TypeCode::List) => match (a.params.as_slice(), b.params.as_slice()) {
            ([ea], [eb]) => ExprType::list(unify_inner(ea, eb, true)?).ok(),
            _ => None,
        },
        (TypeCode::Union, _) => a
            .params
            .iter()
            .find_map(|m| unify_inner(m, b, as_list_element))
            .map(|_| a.clone()),
        (_, TypeCode::Union) => b
            .params
            .iter()
            .find_map(|m| unify_inner(a, m, as_list_element))
            .map(|_| b.clone()),
        _ => None,
    }
}

// ── List element join ──

/// Join the types of two list elements into the element type of a list
/// holding both — the list-literal type inference of RFC 0005 §"List
/// Literal Type Inference", as a type-level operation. Returns `None` when
/// the two cannot share a list.
///
/// This is the single join used by concrete list construction
/// (`ExprValue::make_list`, `eval_list`'s homogeneity check) and by the
/// validation-time hoisting of list literals and comprehensions with an
/// `Unresolved` element, so that every evaluation stage accepts and
/// rejects the same combinations. Rules:
///
/// - Identical types join to themselves.
/// - `int` and `float` join to `float`; `path` and `string` to `string`.
/// - `list[A]` and `list[B]` join to `list[A ⊔ B]`, where inside a list a
///   `nulltype` element yields to anything (`list[nulltype]` is the empty
///   list, compatible with every list type).
/// - A union joins with a type if any member does; the result is the union
///   of the members' joins. A value of the union type that is an
///   incompatible member fails at run time, so only the compatible members
///   describe a list that is actually built.
/// - `unresolved[T]` joins as `T`; `any` or an unbound type variable
///   joins with anything as `any` (its values need not have the other's
///   type).
/// - Each side is first reduced to its [`list_element_contribution`]: a
///   top-level `nulltype` union member is dropped (a `null` element always
///   fails), so `int?` joins as `int` and `int?` against `string?` is a
///   conflict.
/// - Everything else is a conflict — notably `bool` against `int`, a scalar
///   against a list, `range_expr` against `list[int]`, a top-level
///   `nulltype` (a list literal cannot hold `null`).
///
/// Returns [`ExpressionErrorKind::TypeTooDeep`] if the joined type would be
/// deeper than [`MAX_TYPE_DEPTH`]: joining union members can make a type a
/// level deeper than either side.
pub(crate) fn join_list_element(
    a: &ExprType,
    b: &ExprType,
) -> Result<Option<ExprType>, ExpressionError> {
    let (Some(a), Some(b)) = (list_element_contribution(a)?, list_element_contribution(b)?) else {
        return Ok(None);
    };
    join_element_inner(&a, &b, false)
}

/// The type an element of type `t` contributes to a list built from it:
/// `t` without the members whose values can never be part of a built list,
/// or `None` when no value of `t` can be.
///
/// - `unresolved[T]` contributes as `T`.
/// - A top-level `nulltype` contributes nothing — a list literal cannot
///   hold `null` (`[None]` fails), so a `nulltype` element never builds a
///   list. A union drops its `nulltype` member: `int | nulltype`
///   contributes `int`.
///
/// A `list[nulltype]` union member is kept: it still joins with any
/// list (`[([] if c else [1]), ['a']]` builds when `c` holds), so
/// dropping it before the join would reject a list that can be built.
/// Nor is it dropped from a joined union: `[([] if c else [1])]` is a
/// `list[list[nulltype] | list[int]]`, since a run where `c` holds builds
/// `[[]]`, whose element is the untyped empty list (§1.2.1).
pub(crate) fn list_element_contribution(t: &ExprType) -> Result<Option<ExprType>, ExpressionError> {
    let t = match (t.code, t.params.as_slice()) {
        (TypeCode::Unresolved, [inner]) => inner,
        _ => t,
    };
    Ok(match t.code {
        TypeCode::NullType => None,
        TypeCode::Union => {
            let members: Vec<ExprType> = t
                .params
                .iter()
                .filter(|m| m.code != TypeCode::NullType)
                .cloned()
                .collect();
            if members.is_empty() {
                None
            } else {
                Some(ExprType::union(members)?)
            }
        }
        _ => Some(t.clone()),
    })
}

fn is_unknown_element(t: &ExprType) -> bool {
    matches!(
        t.code,
        TypeCode::Any
            | TypeCode::TypeVarT
            | TypeCode::TypeVarT1
            | TypeCode::TypeVarT2
            | TypeCode::TypeVarT3
    )
}

/// `t` with an element of unknown type ([`is_unknown_element`]), or a
/// union member of one, as `any` (which absorbs the union).
fn unknown_element_as_any(t: ExprType) -> ExprType {
    if is_unknown_element(&t)
        || (t.code == TypeCode::Union && t.params.iter().any(is_unknown_element))
    {
        ExprType::ANY
    } else {
        t
    }
}

fn join_element_inner(
    a: &ExprType,
    b: &ExprType,
    nested: bool,
) -> Result<Option<ExprType>, ExpressionError> {
    if let (TypeCode::Unresolved, [inner]) = (a.code, a.params.as_slice()) {
        return join_element_inner(inner, b, nested);
    }
    if let (TypeCode::Unresolved, [inner]) = (b.code, b.params.as_slice()) {
        return join_element_inner(a, inner, nested);
    }
    if a == b && !is_unknown_element(a) {
        return Ok(Some(a.clone()));
    }
    Ok(match (a.code, b.code) {
        // An element of unknown type (`any`, or a type variable left
        // unbound, such as the `T1` of `flatten` of a `list[any]`) need not
        // have the other's type (`[s, path('/b')]` with `s` a string is a
        // `list[string]`), nor does another one (two `T1` elements may be
        // an int and a float): the values decide.
        _ if is_unknown_element(a) || is_unknown_element(b) => Some(ExprType::ANY),
        (TypeCode::NullType, _) if nested => Some(b.clone()),
        (_, TypeCode::NullType) if nested => Some(a.clone()),
        (TypeCode::Union, _) => return join_union_members(&a.params, b, nested),
        (_, TypeCode::Union) => return join_union_members(&b.params, a, nested),
        (TypeCode::Int, TypeCode::Float) | (TypeCode::Float, TypeCode::Int) => {
            Some(ExprType::FLOAT)
        }
        (TypeCode::Path, TypeCode::String) | (TypeCode::String, TypeCode::Path) => {
            Some(ExprType::STRING)
        }
        (TypeCode::List, TypeCode::List) => match (a.params.as_slice(), b.params.as_slice()) {
            ([ea], [eb]) => match join_element_inner(ea, eb, true)? {
                Some(e) => Some(ExprType::list(e)?),
                None => None,
            },
            _ => None,
        },
        _ => None,
    })
}

/// The union of each member's join with `other`, or `None` if no member
/// joins. The join is commutative, so the member side does not matter.
fn join_union_members(
    members: &[ExprType],
    other: &ExprType,
    nested: bool,
) -> Result<Option<ExprType>, ExpressionError> {
    let mut joined = Vec::new();
    for m in members {
        if let Some(j) = join_element_inner(m, other, nested)? {
            joined.push(j);
        }
    }
    if joined.is_empty() {
        Ok(None)
    } else {
        ExprType::union(joined).map(Some)
    }
}

/// Why [`join_list_element_types`] found no element type.
#[derive(Debug)]
pub(crate) enum ListJoinError {
    /// `(joined_so_far, offending)`: the first element that cannot join
    /// the elements before it.
    Conflict(ExprType, ExprType),
    /// The joined type would be deeper than [`MAX_TYPE_DEPTH`].
    TooDeep(ExpressionError),
}

impl From<ExpressionError> for ListJoinError {
    fn from(e: ExpressionError) -> Self {
        ListJoinError::TooDeep(e)
    }
}

/// Fold [`join_list_element`] over a list's element types.
///
/// Returns `Ok(None)` for no elements, `Ok(Some(t))` with the joined
/// element type, or `Err(ListJoinError::Conflict(joined_so_far,
/// offending))` at the first element that cannot join the elements before
/// it. Every element, including a lone one, is reduced to its
/// [`list_element_contribution`]; a first element that contributes nothing
/// (`nulltype`) fails as `Conflict(t, t)`, and a lone one of unknown type
/// (a type variable, or a union with one) is `any`, as its join with
/// another element is. A join deeper than [`MAX_TYPE_DEPTH`] is
/// `Err(ListJoinError::TooDeep)`.
pub(crate) fn join_list_element_types<I>(types: I) -> Result<Option<ExprType>, ListJoinError>
where
    I: IntoIterator<Item = ExprType>,
{
    let mut acc: Option<ExprType> = None;
    for t in types {
        acc = Some(match acc {
            // A lone element of unknown type (a type variable) is `any`,
            // as it is when it joins another element.
            None => match list_element_contribution(&t)? {
                Some(c) => unknown_element_as_any(c),
                None => return Err(ListJoinError::Conflict(t.clone(), t)),
            },
            Some(prev) => match join_list_element(&prev, &t)? {
                Some(j) => j,
                None => return Err(ListJoinError::Conflict(prev, t)),
            },
        });
    }
    Ok(acc)
}

// ── List comprehension types (2026-02 Expression Language §1.3.7) ──

/// What the loop variable of a comprehension over a value of type `t`
/// is bound to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ComprehensionVar {
    /// The loop variable has this type.
    Typed(ExprType),
    /// The iterable can only be the empty list, or `null` (which fails
    /// every run): the body never runs.
    EmptyOnly,
    /// No run binds the loop variable, and some run fails to iterate the
    /// iterable: each member of its type is the empty list, `null`, or a
    /// type that cannot be iterated, and at least one cannot be iterated.
    NeverBound {
        /// The static pass reports [`cannot_iterate_error`]: no member is a
        /// list or `null`, so every run fails with it. When one is, the
        /// comprehension is the empty list: a run whose iterable is the
        /// empty list succeeds, and a `null` iterable, which fails a run
        /// too, is accepted as the static pass accepts an iterable that can
        /// only be `null` (§1.3.7).
        reports_cannot_iterate: bool,
    },
}

/// The error a run reports for a list comprehension over a value of type
/// `t`, which cannot be iterated: `Cannot iterate over T`, with
/// `unresolved[T]` read as `T` (§1.3.7).
pub(crate) fn cannot_iterate_error(t: &ExprType) -> ExpressionError {
    let t = match (t.code, t.params.as_slice()) {
        (TypeCode::Unresolved, [inner]) => inner,
        _ => t,
    };
    ExpressionError::type_error(format!("Cannot iterate over {t}"))
}

/// The loop variable's type for a comprehension over an unresolved
/// iterable of type `t` (§1.3.7): `E` for `list[E]`, `int` for
/// `range_expr`, the union of the members' element types for a union, and
/// `any` for `any`, a type variable, a list whose element is one (or a
/// bare `unresolved`), or `noreturn` (such an iterable fails the run
/// itself). A `nulltype` list element contributes nothing (§1.2.1: it marks
/// the list as possibly empty), nor does a `nulltype` iterable or union
/// member (a `null` iterable fails every run), nor a member whose type
/// cannot be iterated (`bool`, `int`, `float`, `string`, `path`, or a
/// function signature: a run that takes it fails). `unresolved[T]` is read as `T`: the value is not known,
/// but its type is.
///
/// When nothing contributes, the result is [`ComprehensionVar::EmptyOnly`]
/// if no member cannot be iterated, and [`ComprehensionVar::NeverBound`]
/// otherwise.
///
/// Returns [`ExpressionErrorKind::TypeTooDeep`] if the union of element
/// types would be deeper than [`MAX_TYPE_DEPTH`].
pub(crate) fn comprehension_var(t: &ExprType) -> Result<ComprehensionVar, ExpressionError> {
    let t = match (t.code, t.params.as_slice()) {
        (TypeCode::Unresolved, [inner]) => inner,
        _ => t,
    };
    let members: &[ExprType] = if t.code == TypeCode::Union {
        &t.params
    } else {
        std::slice::from_ref(t)
    };
    let mut elems = Vec::new();
    // Whether a member is a type that cannot be iterated, and whether one is
    // a list (whose run may be the empty list) or `null` (which the static
    // pass accepts like the empty list, §1.3.7, though iterating it fails).
    let mut cannot_iterate = false;
    let mut may_be_empty_or_null = false;
    for m in members {
        match m.code {
            TypeCode::List => {
                may_be_empty_or_null = true;
                let [elem] = m.params.as_slice() else {
                    // A list built by `ExprType::new` with no element type
                    // (the parser and `ExprType::list` give every list one)
                    // says nothing of its elements.
                    elems.push(ExprType::ANY);
                    continue;
                };
                if let Some(e) = list_element_contribution(elem)? {
                    // A bare `unresolved` element (any type), or a type
                    // variable left unbound (`list[T3]`), binds `any`.
                    let e = if (e.code == TypeCode::Unresolved && e.params.is_empty())
                        || matches!(
                            e.code,
                            TypeCode::TypeVarT
                                | TypeCode::TypeVarT1
                                | TypeCode::TypeVarT2
                                | TypeCode::TypeVarT3
                        ) {
                        ExprType::ANY
                    } else {
                        e
                    };
                    elems.push(e);
                }
            }
            TypeCode::RangeExpr => elems.push(ExprType::INT),
            // A `null` iterable fails every run: it contributes nothing.
            TypeCode::NullType => may_be_empty_or_null = true,
            // `any`, an unconstrained `unresolved`, a type variable, or
            // `noreturn` (which fails the run itself): only a run, which
            // has the value, can tell.
            TypeCode::Any
            | TypeCode::Unresolved
            | TypeCode::TypeVarT
            | TypeCode::TypeVarT1
            | TypeCode::TypeVarT2
            | TypeCode::TypeVarT3
            | TypeCode::NoReturn => elems.push(ExprType::ANY),
            // A type that cannot be iterated: a run that takes this member
            // fails, so it contributes nothing.
            TypeCode::Bool
            | TypeCode::Int
            | TypeCode::Float
            | TypeCode::String
            | TypeCode::Path
            | TypeCode::Signature => cannot_iterate = true,
            // `members` holds the members of a normalized union, and a
            // union never has a union member.
            TypeCode::Union => elems.push(ExprType::ANY),
        }
    }
    Ok(if !elems.is_empty() {
        ComprehensionVar::Typed(ExprType::union(elems)?)
    } else if !cannot_iterate {
        ComprehensionVar::EmptyOnly
    } else {
        ComprehensionVar::NeverBound {
            reports_cannot_iterate: !may_be_empty_or_null,
        }
    })
}

/// The type of a comprehension over an unresolved iterable (or with an
/// unresolved filter) whose element expression has type `body` (§1.3.7).
/// `T` is `body` without a `nulltype` member (a list cannot hold `null`),
/// with a union of list types read as one list of the union of their
/// elements ([`merge_list_union`]). The run may keep no element, so the
/// type covers the untyped empty list too:
///
/// - `list[T | nulltype]`: a run that keeps elements takes its type from
///   them, and one that keeps none is `list[nulltype]`.
/// - nothing is left of `T`, `T` is `noreturn`, or every form of `T` is a
///   list of lists ([`comprehension_too_deep`], a run that keeps an
///   element fails): `list[nulltype]`, the only run that can succeed.
///
/// Returns [`ExpressionErrorKind::TypeTooDeep`] if the list type would be
/// deeper than [`MAX_TYPE_DEPTH`].
pub(crate) fn comprehension_list_type(body: &ExprType) -> Result<ExprType, ExpressionError> {
    let body = match (body.code, body.params.as_slice()) {
        (TypeCode::Unresolved, [inner]) => inner,
        _ => body,
    };
    let empty = ExprType::fixed(ExprType::list(ExprType::NULLTYPE));
    let Some(t) = list_element_contribution(body)? else {
        return Ok(empty);
    };
    // `noreturn` (a body that never produces a value) needs no case: the
    // union below drops it, leaving `list[nulltype]`.
    let t = merge_list_union(t)?;
    if comprehension_too_deep(&t)? {
        return Ok(empty);
    }
    ExprType::list(ExprType::union(vec![t, ExprType::NULLTYPE])?)
}

/// Whether `t`, as a comprehension's element type `T` (§1.3.7), makes the
/// comprehension nest lists more than two levels deep (§1.2.1): every
/// form of `T` (each member of a union `T`, each of their
/// [`list_forms`], `nulltype` aside) is a list of lists. A form that is
/// not leaves a run that builds a valid list, which validation must not
/// reject; with no form left there is nothing to nest. A form holding a
/// type variable (`list[list[T1]]`, from typing an operation on an
/// element of unknown type) does not say what its values are, so it does
/// not count.
///
/// Returns [`ExpressionErrorKind::TypeTooDeep`] if a form would be deeper
/// than [`MAX_TYPE_DEPTH`].
pub(crate) fn comprehension_too_deep(t: &ExprType) -> Result<bool, ExpressionError> {
    fn depth(t: &ExprType) -> usize {
        match (t.code, t.params.as_slice()) {
            (TypeCode::List, [elem]) => 1 + depth(elem),
            _ => 0,
        }
    }
    let members: &[ExprType] = if t.code == TypeCode::Union {
        &t.params
    } else {
        std::slice::from_ref(t)
    };
    let mut forms = Vec::new();
    for m in members.iter().filter(|m| m.code != TypeCode::NullType) {
        forms.extend(list_forms(m)?);
    }
    Ok(!forms.is_empty() && forms.iter().all(|f| depth(f) >= 2 && !f.is_symbolic()))
}

/// A union of list types as the single list type it equals (§1.2.1: a
/// list type with a union element type is one list type per member):
/// `list[A] | list[B]` is `list[A | B]`, applied at every depth. Any
/// other type is returned unchanged (a union with a non-list member, or
/// none at all, has its list members merged in place).
///
/// Returns [`ExpressionErrorKind::TypeTooDeep`] if the merged type would be
/// deeper than [`MAX_TYPE_DEPTH`]: merging a union that has a non-list
/// member as well (`int | list[A] | list[B]`, which becomes
/// `int | list[A | B]`) adds a level.
pub(crate) fn merge_list_union(t: ExprType) -> Result<ExprType, ExpressionError> {
    match t.code {
        TypeCode::List => match t.params.as_slice() {
            [elem] => ExprType::list(merge_list_union(elem.clone())?),
            _ => Ok(t),
        },
        TypeCode::Union => {
            let (lists, others): (Vec<ExprType>, Vec<ExprType>) =
                t.params.into_iter().partition(ExprType::is_list);
            let mut members = others;
            if !lists.is_empty() {
                let elems: Vec<ExprType> = lists
                    .into_iter()
                    .filter_map(|l| l.params.into_iter().next())
                    .collect();
                members.push(ExprType::list(merge_list_union(ExprType::union(elems)?)?)?);
            }
            ExprType::union(members)
        }
        _ => Ok(t),
    }
}

/// The forms of a type whose list element types may be unions (§1.2.1):
/// `list[int | float | nulltype]` has the forms `list[int]`,
/// `list[float]`, and `list[nulltype]`, at every depth. A top-level union
/// has its members' forms, since a value of the union is a value of one
/// member: `list[int] | list[string]` has the same forms as
/// `list[int | string]`, and `int | string` has `int` and `string`. A
/// type with no union in it is its own single form.
///
/// A form is never deeper than `t`, but the result is a `Result` because
/// each form is built through the checked constructors.
pub(crate) fn list_forms(t: &ExprType) -> Result<Vec<ExprType>, ExpressionError> {
    match (t.code, t.params.as_slice()) {
        (TypeCode::List, [elem]) => element_forms(elem)?
            .into_iter()
            .map(ExprType::list)
            .collect(),
        (TypeCode::Union, _) => element_forms(t),
        _ => Ok(vec![t.clone()]),
    }
}

fn element_forms(elem: &ExprType) -> Result<Vec<ExprType>, ExpressionError> {
    let members: &[ExprType] = if elem.code == TypeCode::Union {
        &elem.params
    } else {
        std::slice::from_ref(elem)
    };
    let mut forms = Vec::new();
    for m in members {
        for f in list_forms(m)? {
            if !forms.contains(&f) {
                forms.push(f);
            }
        }
    }
    Ok(forms)
}

// ── Normalization ──

fn normalize_union(types: Vec<ExprType>) -> Result<ExprType, ExpressionError> {
    let mut members = Vec::new();
    for t in types {
        match t.code {
            TypeCode::Any => return Ok(ExprType::ANY),
            TypeCode::NoReturn => continue,
            TypeCode::Union => members.extend(t.params),
            _ => members.push(t),
        }
    }
    // Hoist unresolved: T | unresolved[S] -> unresolved[T | S]
    let mut unresolved_constraints = Vec::new();
    let mut non_unresolved = Vec::new();
    for m in &members {
        if m.code == TypeCode::Unresolved {
            // A bare `unresolved` (any type) is `unresolved[any]`.
            unresolved_constraints.push(m.params.first().cloned().unwrap_or(ExprType::ANY));
        } else {
            non_unresolved.push(m.clone());
        }
    }
    if !unresolved_constraints.is_empty() {
        let mut all_parts = non_unresolved;
        all_parts.extend(unresolved_constraints);
        let inner = ExprType::union(all_parts)?;
        return ExprType::unresolved(inner);
    }
    // Deduplicate
    members.sort_by_key(|a| a.to_string());
    members.dedup();
    match members.len() {
        0 => Ok(ExprType::NORETURN),
        1 => Ok(members.into_iter().next().unwrap()),
        _ => ExprType::build(TypeCode::Union, members),
    }
}

// ── Queries ──

impl ExprType {
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn is_list(&self) -> bool {
        self.code == TypeCode::List
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn list_element_type(&self) -> Option<&ExprType> {
        if self.code == TypeCode::List {
            self.params.first()
        } else {
            None
        }
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn is_symbolic(&self) -> bool {
        matches!(
            self.code,
            TypeCode::TypeVarT | TypeCode::TypeVarT1 | TypeCode::TypeVarT2 | TypeCode::TypeVarT3
        ) || self.params.iter().any(|p| p.is_symbolic())
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn is_concrete(&self) -> bool {
        if matches!(
            self.code,
            TypeCode::Any
                | TypeCode::Union
                | TypeCode::Unresolved
                | TypeCode::TypeVarT
                | TypeCode::TypeVarT1
                | TypeCode::TypeVarT2
                | TypeCode::TypeVarT3
                | TypeCode::Signature
        ) {
            return false;
        }
        self.params.iter().all(|p| p.is_concrete())
    }

    /// Returns `true` if a value of this type is already acceptable where
    /// `target` is required, so that no conversion is needed.
    ///
    /// The relation is **directional**: `int` satisfies `any`, but `any` does
    /// not satisfy `int`. See [`match_type`](Self::match_type) for the
    /// related but different symmetric operation.
    ///
    /// The rules:
    ///
    /// - An `any` target accepts every type — RFC 0005 lists it as
    ///   "matches anything".
    /// - A union target is satisfied when **any** member is satisfied, so
    ///   `int` satisfies `int | string`.
    /// - A union source satisfies a target only when **every** member does,
    ///   since any one of them could be the runtime type.
    /// - `list[T]` is covariant in its element type: `list[int]` satisfies
    ///   `list[any]` and `list[int | string]`.
    /// - Nothing satisfies a type variable, `noreturn`, `unresolved[T]`, or a
    ///   signature. None of those denote a set of runtime values that a value
    ///   could belong to. Type variables in particular are bound by signature
    ///   matching before any value is coerced, so encountering one here means
    ///   it was never bound — see `specs/expr/values.md`.
    /// - Otherwise the two types must be equal.
    pub fn satisfies(&self, target: &ExprType) -> bool {
        if !target.denotes_runtime_values() {
            return false;
        }
        match (self.code, target.code) {
            // An `any` target accepts every type (RFC 0005: "matches
            // anything").
            (_, TypeCode::Any) => true,
            // An unresolved source delegates to its constraint: the
            // constraint is what the resolved value's type will be.
            // `ExprType::new` can build a param-less `unresolved`, which
            // constrains nothing, so index safely.
            (TypeCode::Unresolved, _) => self.params.first().is_some_and(|c| c.satisfies(target)),
            // A union source must satisfy via **every** member, since any of
            // them could be the runtime type; a union target via at least
            // one. Source before target: the (union, union) case has to
            // decompose the source, because no multi-member union fits
            // inside a single member — not even its own.
            (TypeCode::Union, _) => self.params.iter().all(|m| m.satisfies(target)),
            (_, TypeCode::Union) => target.params.iter().any(|m| self.satisfies(m)),
            // A source of unknown type is not *known* to belong to any
            // narrower target. (Unbound type variables fall out below:
            // symbolic sources never equal a value-denoting target.)
            (TypeCode::Any, _) => false,
            // `list[T]` is covariant in its element type.
            (TypeCode::List, TypeCode::List)
                if self.params.len() == 1 && target.params.len() == 1 =>
            {
                self.params[0].satisfies(&target.params[0])
            }
            _ => !self.is_symbolic() && self == target,
        }
    }

    /// Whether an expression of this static type fits `target` with no
    /// conversion except `int` to `float`, element-wise in lists: the
    /// static half of [`ExprValue::fit_with_int_widening`].
    ///
    /// `unresolved[U]` is checked as `U`. Where `target` admits `nulltype`,
    /// the type must fit it. Otherwise `nulltype` is an error, and `U?` is
    /// accepted when `U` fits, its `null` being an error once the value is
    /// known. Fitting is [`satisfies`](Self::satisfies), or `satisfies`
    /// after every `int` is replaced by `float`.
    ///
    /// [`ExprValue::fit_with_int_widening`]: crate::value::ExprValue::fit_with_int_widening
    pub fn fit_with_int_widening(&self, target: &ExprType) -> Result<(), TypeFitError> {
        // Normalization hoists `unresolved` to the root, so one unwrap reads
        // through it.
        let t = match self.code {
            TypeCode::Unresolved => self.params.first().cloned().unwrap_or(ExprType::ANY),
            _ => self.clone(),
        };
        let t = if ExprType::NULLTYPE.satisfies(target) {
            t
        } else if t.code == TypeCode::NullType {
            return Err(TypeFitError::NullType);
        } else if t.code == TypeCode::Union {
            let members = t.params.iter().filter(|m| m.code != TypeCode::NullType);
            // Some members of a union that already exists: no deeper than it.
            ExprType::union(members.cloned().collect())
                .expect("a union of some members of a type is no deeper than the type")
        } else {
            t
        };
        if t.satisfies(target) || t.widen_int().satisfies(target) {
            Ok(())
        } else {
            Err(TypeFitError::Mismatch(t))
        }
    }

    /// This type with every `int` replaced by `float`, inside lists and
    /// unions too. Replacing a leaf by a leaf never makes a type deeper, so
    /// the constructors here cannot fail.
    pub(crate) fn widen_int(&self) -> ExprType {
        const SAME_DEPTH: &str = "replacing int by float keeps a type's depth";
        match self.code {
            TypeCode::Int => ExprType::FLOAT,
            TypeCode::List if self.params.len() == 1 => {
                ExprType::list(self.params[0].widen_int()).expect(SAME_DEPTH)
            }
            TypeCode::Union => ExprType::union(self.params.iter().map(|p| p.widen_int()).collect())
                .expect(SAME_DEPTH),
            _ => self.clone(),
        }
    }

    /// Returns `true` if this type denotes a set of runtime values.
    ///
    /// Type variables, `noreturn`, `unresolved[T]`, and signatures do not:
    /// no value can ever *be* one of those, so nothing satisfies them and
    /// coercion rejects them as targets outright.
    ///
    /// The check is recursive, because those codes can appear nested where
    /// they are just as unusable: `list[T1]` cannot be built without a
    /// binding for `T1` any more than `T1` can. A union is the one case that
    /// tolerates an unusable part — it denotes values when **any** member
    /// does, since a value only has to land in one of them, and
    /// [`Self::satisfies`] and the coercion destination list both consider
    /// members individually.
    pub(crate) fn denotes_runtime_values(&self) -> bool {
        match self.code {
            TypeCode::TypeVarT
            | TypeCode::TypeVarT1
            | TypeCode::TypeVarT2
            | TypeCode::TypeVarT3
            | TypeCode::NoReturn
            | TypeCode::Unresolved
            | TypeCode::Signature => false,
            TypeCode::Union => self.params.iter().any(|p| p.denotes_runtime_values()),
            _ => self.params.iter().all(|p| p.denotes_runtime_values()),
        }
    }

    /// Replace every type variable with `any`, recursively.
    ///
    /// This is the value-set reading of an unbound variable: the concrete
    /// value it stands for has *some* type, unknown here, which is exactly
    /// the set of possibilities `any` denotes. The shape around the
    /// variable is preserved — `list[T1]` becomes `list[any]`. Unions
    /// re-normalize, so `int | T1` collapses to `any` (a union with an
    /// `any` member accepts everything).
    ///
    /// The result is never deeper than `self`, but it is a `Result`
    /// because it is rebuilt through the checked constructors.
    pub(crate) fn erase_type_vars(&self) -> Result<ExprType, ExpressionError> {
        if !self.is_symbolic() {
            return Ok(self.clone());
        }
        let bindings = HashMap::from([
            (TypeCode::TypeVarT, ExprType::ANY),
            (TypeCode::TypeVarT1, ExprType::ANY),
            (TypeCode::TypeVarT2, ExprType::ANY),
            (TypeCode::TypeVarT3, ExprType::ANY),
        ]);
        self.substitute(&bindings)
    }

    /// Substitute type variables with concrete types.
    ///
    /// Returns [`ExpressionErrorKind::TypeTooDeep`] if the result would be
    /// deeper than [`MAX_TYPE_DEPTH`], as it can be when a variable is
    /// bound to a deep type (`list[T]` with `T` bound to a type at the
    /// limit).
    pub fn substitute(
        &self,
        bindings: &HashMap<TypeCode, ExprType>,
    ) -> Result<ExprType, ExpressionError> {
        if let Some(bound) = bindings.get(&self.code) {
            return Ok(bound.clone());
        }
        if self.params.is_empty() {
            return Ok(self.clone());
        }
        let new_params = self
            .params
            .iter()
            .map(|p| p.substitute(bindings))
            .collect::<Result<Vec<_>, _>>()?;
        ExprType::new(self.code, new_params)
    }

    /// Try to match this (possibly symbolic) type against another type.
    /// Returns bindings if successful, None if no match.
    pub fn match_type(&self, other: &ExprType) -> Option<HashMap<TypeCode, ExprType>> {
        // Type variables bind
        if matches!(
            self.code,
            TypeCode::TypeVarT | TypeCode::TypeVarT1 | TypeCode::TypeVarT2 | TypeCode::TypeVarT3
        ) {
            let mut m = HashMap::new();
            m.insert(self.code, other.clone());
            return Some(m);
        }
        if matches!(
            other.code,
            TypeCode::TypeVarT | TypeCode::TypeVarT1 | TypeCode::TypeVarT2 | TypeCode::TypeVarT3
        ) {
            let mut m = HashMap::new();
            m.insert(other.code, self.clone());
            return Some(m);
        }
        // ANY matches anything
        if self.code == TypeCode::Any || other.code == TypeCode::Any {
            return Some(HashMap::new());
        }
        // UNRESOLVED delegates to constraint (a bare `unresolved` is any type)
        if self.code == TypeCode::Unresolved {
            return self
                .params
                .first()
                .unwrap_or(&ExprType::ANY)
                .match_type(other);
        }
        if other.code == TypeCode::Unresolved {
            return self.match_type(other.params.first().unwrap_or(&ExprType::ANY));
        }
        // UNION: matches if any member matches
        if self.code == TypeCode::Union && other.code == TypeCode::Union {
            for s in &self.params {
                for c in &other.params {
                    if let Some(r) = s.match_type(c) {
                        return Some(r);
                    }
                }
            }
            return None;
        }
        if self.code == TypeCode::Union {
            for member in &self.params {
                if let Some(r) = member.match_type(other) {
                    return Some(r);
                }
            }
            return None;
        }
        if other.code == TypeCode::Union {
            for member in &other.params {
                if let Some(r) = self.match_type(member) {
                    return Some(r);
                }
            }
            return None;
        }
        // Same code, match params
        if self.code != other.code {
            return None;
        }
        if self.params.len() != other.params.len() {
            return None;
        }
        let mut bindings = HashMap::new();
        for (sp, cp) in self.params.iter().zip(other.params.iter()) {
            let sub = sp.match_type(cp)?;
            for (k, v) in sub {
                merge_binding(&mut bindings, k, v)?;
            }
        }
        Some(bindings)
    }

    /// Construct with normalization: a union is normalized as
    /// [`union`](Self::union) does, a one-parameter list as
    /// [`list`](Self::list) and a one-parameter `unresolved` as
    /// [`unresolved`](Self::unresolved). Any other code is built with the
    /// parameters as given.
    ///
    /// Returns [`ExpressionErrorKind::TypeTooDeep`] if the result would be
    /// deeper than [`MAX_TYPE_DEPTH`].
    pub fn new(code: TypeCode, params: Vec<ExprType>) -> Result<Self, ExpressionError> {
        match code {
            TypeCode::Union => normalize_union(params),
            TypeCode::List if params.len() == 1 => {
                ExprType::list(params.into_iter().next().unwrap())
            }
            TypeCode::Unresolved if params.len() == 1 => {
                ExprType::unresolved(params.into_iter().next().unwrap())
            }
            _ => ExprType::build(code, params),
        }
    }
}

// ── Parsing ──

impl ExprType {
    const MAX_PARSE_DEPTH: usize = 10;

    /// Parse a type string like "int", "list\[string\]", "int?", "int | string", "unresolved\[int\]".
    ///
    /// Text that starts with a signature is that signature, and its return
    /// type runs to the end of the text. Any other text splits at each
    /// " | " outside brackets and parentheses. `Display` writes a signature
    /// in a union or a nullable in parentheses: "((int) -> int) | string",
    /// "((int) -> int)?".
    ///
    /// Parsing stops at 10 levels of nesting, so a parsed type is at most 11
    /// deep, well below [`MAX_TYPE_DEPTH`].
    pub fn parse(s: &str) -> Result<ExprType, String> {
        Self::parse_inner(s, 0)
    }

    fn parse_inner(s: &str, depth: usize) -> Result<ExprType, String> {
        if depth > Self::MAX_PARSE_DEPTH {
            return Err("Type nesting depth exceeded".to_string());
        }
        // Signature: (T1, T2) -> T3, checked before the union split because
        // the return type runs to the end of the text and may contain ` | `.
        if let Some((params_str, ret_str)) = split_signature(s) {
            let param_types = if params_str.is_empty() {
                Vec::new()
            } else {
                split_params(params_str)
                    .iter()
                    .map(|p| Self::parse_inner(p, depth + 1))
                    .collect::<Result<Vec<_>, _>>()?
            };
            let return_type = Self::parse_inner(ret_str, depth + 1)?;
            return ExprType::signature(param_types, return_type).map_err(|e| e.to_string());
        }
        // A signature in parentheses, as `Display` writes one inside a union
        // or a nullable. It parses at this depth, so the
        // parentheses count no level of their own.
        if let Some(inner) = s.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
            if closing_paren(s) == Some(s.len() - 1) && split_signature(inner).is_some() {
                return Self::parse_inner(inner, depth);
            }
        }
        // Union: split on " | " outside brackets/parens
        let parts = split_union(s);
        if parts.len() > 1 {
            let types: Result<Vec<_>, _> = parts
                .iter()
                .map(|p| Self::parse_inner(p, depth + 1))
                .collect();
            return ExprType::union(types?).map_err(|e| e.to_string());
        }
        // Base types
        match s {
            "bool" => return Ok(ExprType::BOOL),
            "int" => return Ok(ExprType::INT),
            "float" => return Ok(ExprType::FLOAT),
            "string" => return Ok(ExprType::STRING),
            "path" => return Ok(ExprType::PATH),
            "range_expr" => return Ok(ExprType::RANGE_EXPR),
            "nulltype" => return Ok(ExprType::NULLTYPE),
            "noreturn" => return Ok(ExprType::NORETURN),
            "any" => return Ok(ExprType::ANY),
            "unresolved" => return ExprType::unresolved(ExprType::ANY).map_err(|e| e.to_string()),
            _ => {}
        }
        // Optional: T?
        if let Some(inner) = s.strip_suffix('?') {
            let t = Self::parse_inner(inner, depth + 1)?;
            return ExprType::union(vec![t, ExprType::NULLTYPE]).map_err(|e| e.to_string());
        }
        // list[T]
        if let Some(inner) = s.strip_prefix("list[").and_then(|s| s.strip_suffix(']')) {
            let elem = Self::parse_inner(inner, depth + 1)?;
            return ExprType::list(elem).map_err(|e| e.to_string());
        }
        // unresolved[T]
        if let Some(inner) = s
            .strip_prefix("unresolved[")
            .and_then(|s| s.strip_suffix(']'))
        {
            let constraint = Self::parse_inner(inner, depth + 1)?;
            return ExprType::unresolved(constraint).map_err(|e| e.to_string());
        }
        // Type variables
        match s {
            "T" => return Ok(ExprType::T),
            "T1" => return Ok(ExprType::T1),
            "T2" => return Ok(ExprType::T2),
            "T3" => return Ok(ExprType::T3),
            _ => {}
        }
        Err(format!("Unknown type string: {s}"))
    }
}

/// The index of the `)` that closes the `(` at the start of `s`, counting
/// brackets and parentheses together as `split_union` and `split_params` do.
fn closing_paren(s: &str) -> Option<usize> {
    if !s.starts_with('(') {
        return None;
    }
    let mut depth = 0usize;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'[' | b'(' => depth += 1,
            b']' | b')' => {
                depth -= 1;
                if depth == 0 {
                    return (b == b')').then_some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Split `(params) -> ret` into its parameter text and return text, or
/// `None` if `s` is not that form.
fn split_signature(s: &str) -> Option<(&str, &str)> {
    let close = closing_paren(s)?;
    let ret = s[close + 1..].strip_prefix(" -> ")?;
    Some((&s[1..close], ret))
}

fn split_union(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'[' | b'(' => depth += 1,
            b']' | b')' => depth -= 1,
            b' ' if depth == 0
                && i + 2 < bytes.len()
                && bytes[i + 1] == b'|'
                && bytes[i + 2] == b' ' =>
            {
                parts.push(&s[start..i]);
                i += 3;
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&s[start..]);
    parts
}

/// Split on ", " respecting brackets and parens.
fn split_params(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'[' | b'(' => depth += 1,
            b']' | b')' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let last = s[start..].trim();
    if !last.is_empty() {
        parts.push(last);
    }
    parts
}

// ── Display ──

impl fmt::Display for ExprType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code {
            TypeCode::NullType => write!(f, "nulltype"),
            TypeCode::Bool => write!(f, "bool"),
            TypeCode::Int => write!(f, "int"),
            TypeCode::Float => write!(f, "float"),
            TypeCode::String => write!(f, "string"),
            TypeCode::Path => write!(f, "path"),
            TypeCode::RangeExpr => write!(f, "range_expr"),
            TypeCode::Any => write!(f, "any"),
            TypeCode::NoReturn => write!(f, "noreturn"),
            TypeCode::TypeVarT => write!(f, "T"),
            TypeCode::TypeVarT1 => write!(f, "T1"),
            TypeCode::TypeVarT2 => write!(f, "T2"),
            TypeCode::TypeVarT3 => write!(f, "T3"),
            TypeCode::List => {
                if let Some(elem) = self.params.first() {
                    write!(f, "list[{elem}]")
                } else {
                    write!(f, "list")
                }
            }
            TypeCode::Unresolved => {
                if let Some(constraint) = self.params.first() {
                    if constraint.code == TypeCode::Any {
                        write!(f, "unresolved")
                    } else {
                        write!(f, "unresolved[{constraint}]")
                    }
                } else {
                    write!(f, "unresolved")
                }
            }
            TypeCode::Union => {
                let non_null: Vec<_> = self
                    .params
                    .iter()
                    .filter(|t| t.code != TypeCode::NullType)
                    .collect();
                let has_null = non_null.len() < self.params.len();
                if has_null && non_null.len() == 1 {
                    return write!(f, "{}?", Grouped(non_null[0]));
                }
                let mut parts: Vec<std::string::String> =
                    non_null.iter().map(|t| Grouped(t).to_string()).collect();
                if has_null {
                    parts.push("nulltype".to_string());
                }
                write!(f, "{}", parts.join(" | "))
            }
            TypeCode::Signature => {
                let params = &self.params[..self.params.len() - 1];
                let ret = self.params.last().unwrap();
                let param_strs: Vec<String> = params.iter().map(|p| p.to_string()).collect();
                write!(f, "({}) -> {}", param_strs.join(", "), ret)
            }
        }
    }
}

/// Writes a type as a member of a union or the inner type of a nullable: a
/// signature in parentheses, since its return type would otherwise take in
/// the ` | ` or `?` that follows it, and any other type as `Display` writes
/// it. A signature's parameters need no parentheses, because the commas and
/// the closing parenthesis of the parameter list end each one.
struct Grouped<'a>(&'a ExprType);

impl fmt::Display for Grouped<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.code == TypeCode::Signature {
            write!(f, "({})", self.0)
        } else {
            write!(f, "{}", self.0)
        }
    }
}

// ── Eq / Hash ──

impl PartialEq for ExprType {
    fn eq(&self, other: &Self) -> bool {
        self.code == other.code && self.params == other.params
    }
}

/// Why a static type does not fit a target under
/// [`ExprType::fit_with_int_widening`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeFitError {
    /// The type is `nulltype`, and the target does not admit it.
    NullType,
    /// The type does not fit even with `int` widened to `float`. Carries
    /// the type that was checked: `unresolved[U]` read as `U`, without the
    /// `nulltype` member of a union when the target does not admit it.
    Mismatch(ExprType),
}

impl std::hash::Hash for ExprType {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.code.hash(state);
        self.params.hash(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Basic types ──
    #[test]
    fn basic_types() {
        assert_eq!(ExprType::BOOL.code, TypeCode::Bool);
        assert_eq!(ExprType::INT.code, TypeCode::Int);
        assert_eq!(ExprType::FLOAT.code, TypeCode::Float);
        assert_eq!(ExprType::STRING.code, TypeCode::String);
        assert_eq!(ExprType::PATH.code, TypeCode::Path);
    }

    // ── Display ──
    #[test]
    fn display_int() {
        assert_eq!(ExprType::INT.to_string(), "int");
    }
    #[test]
    fn display_list_int() {
        assert_eq!(
            ExprType::list(ExprType::INT).unwrap().to_string(),
            "list[int]"
        );
    }
    #[test]
    fn display_any() {
        assert_eq!(ExprType::ANY.to_string(), "any");
    }
    #[test]
    fn display_noreturn() {
        assert_eq!(ExprType::NORETURN.to_string(), "noreturn");
    }
    #[test]
    fn display_typevar() {
        assert_eq!(ExprType::T1.to_string(), "T1");
    }
    #[test]
    fn display_union() {
        assert_eq!(
            ExprType::union(vec![ExprType::INT, ExprType::STRING])
                .unwrap()
                .to_string(),
            "int | string"
        );
    }
    #[test]
    fn display_nullable() {
        assert_eq!(
            ExprType::union(vec![ExprType::INT, ExprType::NULLTYPE])
                .unwrap()
                .to_string(),
            "int?"
        );
    }
    #[test]
    fn display_unresolved_bare() {
        assert_eq!(
            ExprType::unresolved(ExprType::ANY).unwrap().to_string(),
            "unresolved"
        );
    }
    #[test]
    fn display_unresolved_int() {
        assert_eq!(
            ExprType::unresolved(ExprType::INT).unwrap().to_string(),
            "unresolved[int]"
        );
    }

    // ── Parsing ──
    #[test]
    fn parse_int() {
        assert_eq!(ExprType::parse("int").unwrap(), ExprType::INT);
    }
    #[test]
    fn parse_float() {
        assert_eq!(ExprType::parse("float").unwrap(), ExprType::FLOAT);
    }
    #[test]
    fn parse_string() {
        assert_eq!(ExprType::parse("string").unwrap(), ExprType::STRING);
    }
    #[test]
    fn parse_bool() {
        assert_eq!(ExprType::parse("bool").unwrap(), ExprType::BOOL);
    }
    #[test]
    fn parse_path() {
        assert_eq!(ExprType::parse("path").unwrap(), ExprType::PATH);
    }
    #[test]
    fn parse_range_expr() {
        assert_eq!(ExprType::parse("range_expr").unwrap(), ExprType::RANGE_EXPR);
    }
    #[test]
    fn parse_nulltype() {
        assert_eq!(ExprType::parse("nulltype").unwrap(), ExprType::NULLTYPE);
    }
    #[test]
    fn parse_noreturn() {
        assert_eq!(ExprType::parse("noreturn").unwrap(), ExprType::NORETURN);
    }
    #[test]
    fn parse_any() {
        assert_eq!(ExprType::parse("any").unwrap(), ExprType::ANY);
    }
    #[test]
    fn parse_list_int() {
        assert_eq!(
            ExprType::parse("list[int]").unwrap(),
            ExprType::list(ExprType::INT).unwrap()
        );
    }
    #[test]
    fn parse_list_string() {
        assert_eq!(
            ExprType::parse("list[string]").unwrap(),
            ExprType::list(ExprType::STRING).unwrap()
        );
    }
    #[test]
    fn parse_nested_list() {
        assert_eq!(
            ExprType::parse("list[list[int]]").unwrap(),
            ExprType::list(ExprType::list(ExprType::INT).unwrap()).unwrap()
        );
    }
    #[test]
    fn parse_optional() {
        let t = ExprType::parse("int?").unwrap();
        assert_eq!(t.code, TypeCode::Union);
        assert_eq!(t.to_string(), "int?");
    }
    #[test]
    fn parse_union() {
        let t = ExprType::parse("int | string").unwrap();
        assert_eq!(t.code, TypeCode::Union);
        assert_eq!(t.to_string(), "int | string");
    }
    #[test]
    fn parse_unresolved_bare() {
        assert_eq!(
            ExprType::parse("unresolved").unwrap(),
            ExprType::unresolved(ExprType::ANY).unwrap()
        );
    }
    #[test]
    fn parse_unresolved_int() {
        assert_eq!(
            ExprType::parse("unresolved[int]").unwrap(),
            ExprType::unresolved(ExprType::INT).unwrap()
        );
    }
    #[test]
    fn parse_unresolved_list() {
        assert_eq!(
            ExprType::parse("unresolved[list[string]]").unwrap(),
            ExprType::unresolved(ExprType::list(ExprType::STRING).unwrap()).unwrap()
        );
    }
    #[test]
    fn parse_unknown_rejects() {
        assert!(ExprType::parse("notavalidtype").is_err());
    }
    #[test]
    fn parse_case_sensitive() {
        assert!(ExprType::parse("INT").is_err());
    }
    #[test]
    fn parse_whitespace_rejected() {
        assert!(ExprType::parse(" int").is_err());
    }

    // ── Roundtrip ──
    #[test]
    fn roundtrip_bare() {
        let t = ExprType::parse("unresolved").unwrap();
        assert_eq!(ExprType::parse(&t.to_string()).unwrap(), t);
    }
    #[test]
    fn roundtrip_constrained() {
        for s in &[
            "unresolved[int]",
            "unresolved[list[string]]",
            "unresolved[float | int]",
        ] {
            let t = ExprType::parse(s).unwrap();
            assert_eq!(
                ExprType::parse(&t.to_string()).unwrap(),
                t,
                "roundtrip failed for {s}"
            );
        }
    }

    // ── Equality / Hash ──
    #[test]
    fn eq_same() {
        assert_eq!(ExprType::INT, ExprType::INT);
    }
    #[test]
    fn eq_diff() {
        assert_ne!(ExprType::INT, ExprType::FLOAT);
    }
    #[test]
    fn eq_list() {
        assert_eq!(
            ExprType::list(ExprType::INT).unwrap(),
            ExprType::list(ExprType::INT).unwrap()
        );
    }
    #[test]
    fn ne_list() {
        assert_ne!(
            ExprType::list(ExprType::INT).unwrap(),
            ExprType::list(ExprType::STRING).unwrap()
        );
    }
    #[test]
    fn hash_consistent() {
        use std::collections::HashSet;
        let mut s = HashSet::new();
        s.insert(ExprType::INT);
        s.insert(ExprType::FLOAT);
        s.insert(ExprType::INT);
        assert_eq!(s.len(), 2);
    }

    // ── Union normalization ──
    #[test]
    fn union_dedup() {
        assert_eq!(
            ExprType::union(vec![ExprType::INT, ExprType::INT])
                .unwrap()
                .code,
            TypeCode::Int
        );
    }
    #[test]
    fn union_single_unwrap() {
        assert_eq!(
            ExprType::union(vec![ExprType::STRING]).unwrap().code,
            TypeCode::String
        );
    }
    #[test]
    fn union_flatten() {
        let u1 = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
        let u2 = ExprType::union(vec![ExprType::FLOAT, ExprType::BOOL]).unwrap();
        let combined = ExprType::union(vec![u1, u2]).unwrap();
        assert_eq!(combined.code, TypeCode::Union);
        assert_eq!(combined.params.len(), 4);
        assert_eq!(combined.to_string(), "bool | float | int | string");
    }
    #[test]
    fn union_any_absorbs() {
        assert_eq!(
            ExprType::union(vec![ExprType::INT, ExprType::ANY])
                .unwrap()
                .code,
            TypeCode::Any
        );
    }
    #[test]
    fn union_noreturn_collapses() {
        assert_eq!(
            ExprType::union(vec![ExprType::INT, ExprType::NORETURN]).unwrap(),
            ExprType::INT
        );
    }
    #[test]
    fn union_all_noreturn() {
        assert_eq!(
            ExprType::union(vec![ExprType::NORETURN, ExprType::NORETURN]).unwrap(),
            ExprType::NORETURN
        );
    }
    #[test]
    fn union_order_independent() {
        let u1 = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
        let u2 = ExprType::union(vec![ExprType::STRING, ExprType::INT]).unwrap();
        assert_eq!(u1, u2);
    }
    #[test]
    fn union_hash_consistent() {
        use std::collections::HashSet;
        let u1 = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
        let u2 = ExprType::parse("int | string").unwrap();
        let mut s = HashSet::new();
        s.insert(u1);
        s.insert(u2);
        assert_eq!(s.len(), 1);
    }

    // ── Unresolved normalization ──
    #[test]
    fn list_of_unresolved_hoists() {
        let t = ExprType::list(ExprType::unresolved(ExprType::INT).unwrap()).unwrap();
        assert_eq!(t.code, TypeCode::Unresolved);
        assert_eq!(
            t,
            ExprType::unresolved(ExprType::list(ExprType::INT).unwrap()).unwrap()
        );
    }
    #[test]
    fn union_with_unresolved_hoists() {
        let t = ExprType::union(vec![
            ExprType::STRING,
            ExprType::unresolved(ExprType::INT).unwrap(),
        ])
        .unwrap();
        assert_eq!(t.code, TypeCode::Unresolved);
        assert_eq!(
            t,
            ExprType::unresolved(ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap())
                .unwrap()
        );
    }
    #[test]
    fn nested_unresolved_flattens() {
        let t = ExprType::unresolved(ExprType::unresolved(ExprType::INT).unwrap()).unwrap();
        assert_eq!(t.code, TypeCode::Unresolved);
        assert_eq!(t, ExprType::unresolved(ExprType::INT).unwrap());
    }
    #[test]
    fn unresolved_never_inside_list() {
        let t = ExprType::list(ExprType::unresolved(ExprType::STRING).unwrap()).unwrap();
        assert_eq!(t.code, TypeCode::Unresolved);
        assert_eq!(t.params[0], ExprType::list(ExprType::STRING).unwrap());
    }

    // ── is_symbolic / is_concrete ──
    #[test]
    fn concrete_int() {
        assert!(ExprType::INT.is_concrete());
    }
    #[test]
    fn concrete_list_int() {
        assert!(ExprType::list(ExprType::INT).unwrap().is_concrete());
    }
    #[test]
    fn not_concrete_any() {
        assert!(!ExprType::ANY.is_concrete());
    }
    #[test]
    fn not_concrete_union() {
        assert!(!ExprType::union(vec![ExprType::INT, ExprType::STRING])
            .unwrap()
            .is_concrete());
    }
    #[test]
    fn not_concrete_typevar() {
        assert!(!ExprType::T1.is_concrete());
    }
    #[test]
    fn symbolic_t1() {
        assert!(ExprType::T1.is_symbolic());
    }
    #[test]
    fn not_symbolic_int() {
        assert!(!ExprType::INT.is_symbolic());
    }
    #[test]
    fn symbolic_list_t1() {
        assert!(ExprType::list(ExprType::T1).unwrap().is_symbolic());
    }

    // ── match_type ──
    #[test]
    fn match_simple_typevar() {
        let b = ExprType::T1.match_type(&ExprType::INT).unwrap();
        assert_eq!(b[&TypeCode::TypeVarT1], ExprType::INT);
    }
    #[test]
    fn match_nested_typevar() {
        let list_t1 = ExprType::list(ExprType::T1).unwrap();
        let list_int = ExprType::list(ExprType::INT).unwrap();
        let b = list_t1.match_type(&list_int).unwrap();
        assert_eq!(b[&TypeCode::TypeVarT1], ExprType::INT);
    }
    #[test]
    fn match_no_match() {
        let list_t1 = ExprType::list(ExprType::T1).unwrap();
        assert!(list_t1.match_type(&ExprType::INT).is_none());
    }
    #[test]
    fn match_any() {
        assert!(ExprType::ANY.match_type(&ExprType::INT).is_some());
        assert!(ExprType::INT.match_type(&ExprType::ANY).is_some());
    }
    #[test]
    fn match_union_member() {
        let u = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
        assert!(u.match_type(&ExprType::INT).is_some());
        assert!(u.match_type(&ExprType::STRING).is_some());
        assert!(u.match_type(&ExprType::FLOAT).is_none());
    }
    #[test]
    fn match_unresolved_delegates() {
        let t = ExprType::unresolved(ExprType::INT).unwrap();
        assert!(t.match_type(&ExprType::INT).is_some());
        assert!(t.match_type(&ExprType::STRING).is_none());
    }

    // ── substitute ──
    #[test]
    fn substitute_typevar() {
        let list_t1 = ExprType::list(ExprType::T1).unwrap();
        let mut bindings = HashMap::new();
        bindings.insert(TypeCode::TypeVarT1, ExprType::INT);
        assert_eq!(
            list_t1.substitute(&bindings).unwrap(),
            ExprType::list(ExprType::INT).unwrap()
        );
    }

    // === unify_binding: one type variable bound from two parameters ===

    #[test]
    fn unify_identical_types() {
        assert_eq!(
            unify_binding(&ExprType::INT, &ExprType::INT),
            Some(ExprType::INT)
        );
    }

    #[test]
    fn unify_coercible_pairs_keep_the_wider_type() {
        assert_eq!(
            unify_binding(&ExprType::INT, &ExprType::FLOAT),
            Some(ExprType::FLOAT)
        );
        assert_eq!(
            unify_binding(&ExprType::FLOAT, &ExprType::INT),
            Some(ExprType::FLOAT)
        );
        assert_eq!(
            unify_binding(&ExprType::PATH, &ExprType::STRING),
            Some(ExprType::STRING)
        );
        assert_eq!(
            unify_binding(&ExprType::STRING, &ExprType::PATH),
            Some(ExprType::STRING)
        );
        let list_int = ExprType::list(ExprType::INT).unwrap();
        assert_eq!(
            unify_binding(&ExprType::RANGE_EXPR, &list_int),
            Some(list_int.clone())
        );
        assert_eq!(
            unify_binding(&list_int, &ExprType::RANGE_EXPR),
            Some(list_int)
        );
    }

    #[test]
    fn unify_range_expr_only_with_list_int() {
        assert_eq!(
            unify_binding(
                &ExprType::RANGE_EXPR,
                &ExprType::list(ExprType::FLOAT).unwrap()
            ),
            None
        );
        assert_eq!(
            unify_binding(
                &ExprType::RANGE_EXPR,
                &ExprType::list(ExprType::STRING).unwrap()
            ),
            None
        );
    }

    #[test]
    fn unify_incompatible_pairs_conflict() {
        for (a, b) in [
            (ExprType::INT, ExprType::STRING),
            (ExprType::STRING, ExprType::INT),
            (ExprType::BOOL, ExprType::INT),
            (ExprType::BOOL, ExprType::FLOAT),
            (ExprType::BOOL, ExprType::STRING),
            (ExprType::PATH, ExprType::INT),
            (ExprType::INT, ExprType::list(ExprType::INT).unwrap()),
        ] {
            assert_eq!(unify_binding(&a, &b), None, "{a} vs {b}");
        }
    }

    #[test]
    fn unify_nulltype_is_a_scalar_at_top_level() {
        // `null in [1, 2]`: the item is nulltype and the element type int.
        // nulltype yields only as a list *element* (the empty list), not as
        // a value standing on its own.
        assert_eq!(unify_binding(&ExprType::NULLTYPE, &ExprType::INT), None);
        assert_eq!(unify_binding(&ExprType::INT, &ExprType::NULLTYPE), None);
    }

    #[test]
    fn unify_lists_element_wise_and_empty_list_yields() {
        let list_int = ExprType::list(ExprType::INT).unwrap();
        let list_float = ExprType::list(ExprType::FLOAT).unwrap();
        let list_null = ExprType::list(ExprType::NULLTYPE).unwrap();
        assert_eq!(
            unify_binding(&list_int, &list_float),
            Some(list_float.clone())
        );
        assert_eq!(unify_binding(&list_int, &list_null), Some(list_int.clone()));
        assert_eq!(unify_binding(&list_null, &list_int), Some(list_int.clone()));
        assert_eq!(
            unify_binding(
                &ExprType::list(list_int.clone()).unwrap(),
                &ExprType::list(list_null).unwrap()
            ),
            Some(ExprType::list(list_int).unwrap())
        );
        assert_eq!(
            unify_binding(
                &ExprType::list(ExprType::INT).unwrap(),
                &ExprType::list(ExprType::STRING).unwrap()
            ),
            None
        );
    }

    #[test]
    fn unify_union_agrees_if_any_member_does() {
        let u = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
        assert_eq!(unify_binding(&u, &ExprType::INT), Some(u.clone()));
        assert_eq!(unify_binding(&ExprType::FLOAT, &u), Some(u.clone()));
        assert_eq!(unify_binding(&u, &ExprType::BOOL), None);
    }

    #[test]
    fn match_call_reconciles_repeated_type_variable() {
        let sig = ExprType::parse("(list[T], T) -> bool").unwrap();
        let list_int = ExprType::list(ExprType::INT).unwrap();
        // Same type binds.
        assert!(sig.match_call(&[list_int.clone(), ExprType::INT]).is_some());
        // Coercible pair binds to the wider type.
        let b = sig
            .match_call(&[ExprType::list(ExprType::FLOAT).unwrap(), ExprType::INT])
            .unwrap();
        assert_eq!(b[&TypeCode::TypeVarT], ExprType::FLOAT);
        // Incompatible pair does not match.
        assert!(sig
            .match_call(&[list_int.clone(), ExprType::STRING])
            .is_none());
        assert!(sig
            .match_call(&[list_int.clone(), ExprType::NULLTYPE])
            .is_none());
        // The empty list binds only weakly, so the item's type wins.
        let b = sig
            .match_call(&[
                ExprType::list(ExprType::NULLTYPE).unwrap(),
                ExprType::STRING,
            ])
            .unwrap();
        assert_eq!(b[&TypeCode::TypeVarT], ExprType::STRING);
    }

    #[test]
    fn empty_list_binds_weakly_but_still_binds_when_alone() {
        // Review finding on #396: a fast path that made `list[<var>]` vs
        // `list[nulltype]` bind nothing leaked the variable into the return
        // type of the one-parameter list generics. `sorted([])` must still
        // resolve to `list[nulltype]`, and so must `[] * 3`.
        let sorted = ExprType::parse("(list[T1]) -> list[T1]").unwrap();
        assert_eq!(
            sorted
                .resolve_call(&[ExprType::list(ExprType::NULLTYPE).unwrap()])
                .unwrap(),
            Some(ExprType::list(ExprType::NULLTYPE).unwrap())
        );
        let mul = ExprType::parse("(list[T], int) -> list[T]").unwrap();
        assert_eq!(
            mul.resolve_call(&[ExprType::list(ExprType::NULLTYPE).unwrap(), ExprType::INT])
                .unwrap(),
            Some(ExprType::list(ExprType::NULLTYPE).unwrap())
        );
        // And with a sibling that binds the variable, the sibling wins.
        let contains = ExprType::parse("(list[T], T) -> bool").unwrap();
        let b = contains
            .match_call(&[ExprType::list(ExprType::NULLTYPE).unwrap(), ExprType::INT])
            .unwrap();
        assert_eq!(b[&TypeCode::TypeVarT], ExprType::INT);
        // A weak binding never conflicts with a strong one, in either order.
        let rev = ExprType::parse("(T, list[T]) -> bool").unwrap();
        let b = rev
            .match_call(&[
                ExprType::STRING,
                ExprType::list(ExprType::NULLTYPE).unwrap(),
            ])
            .unwrap();
        assert_eq!(b[&TypeCode::TypeVarT], ExprType::STRING);
    }

    #[test]
    fn unify_any_never_conflicts() {
        // Review finding on #396: openjd-model rebinds a failed `let` as
        // `unresolved[any]` so later bindings do not cascade errors; a
        // conflict here would report `Cannot use 'in' operator with list[int]
        // and any` on top of the real error.
        assert_eq!(
            unify_binding(&ExprType::INT, &ExprType::ANY),
            Some(ExprType::INT)
        );
        assert_eq!(
            unify_binding(&ExprType::ANY, &ExprType::INT),
            Some(ExprType::INT)
        );
        assert_eq!(
            unify_binding(
                &ExprType::list(ExprType::INT).unwrap(),
                &ExprType::list(ExprType::ANY).unwrap()
            ),
            Some(ExprType::list(ExprType::INT).unwrap())
        );
        let sig = ExprType::parse("(list[T], T) -> bool").unwrap();
        assert!(sig
            .match_call(&[ExprType::list(ExprType::INT).unwrap(), ExprType::ANY])
            .is_some());
    }

    #[test]
    fn unify_malformed_list_yields_none_not_panic() {
        // Review finding on #396: `ExprType::new(TypeCode::List, vec![]).unwrap()` is
        // constructible and the repo treats it as a real input elsewhere
        // (test_target_type_union::malformed_list_source_is_rejected).
        let bad = ExprType::new(TypeCode::List, vec![]).unwrap();
        assert_eq!(
            unify_binding(&bad, &ExprType::list(ExprType::INT).unwrap()),
            None
        );
        assert_eq!(
            unify_binding(&ExprType::list(ExprType::INT).unwrap(), &bad),
            None
        );
        assert_eq!(unify_binding(&bad, &ExprType::RANGE_EXPR), None);
        assert_eq!(unify_binding(&ExprType::RANGE_EXPR, &bad), None);
        let sig = ExprType::parse("(list[T], T) -> bool").unwrap();
        assert!(sig
            .match_call(&[
                ExprType::list(ExprType::list(ExprType::INT).unwrap()).unwrap(),
                bad
            ])
            .is_none());
    }

    // ── List element join (resolved-value-limits item 24) ──

    fn join(a: &str, b: &str) -> Option<String> {
        let (a, b) = (ExprType::parse(a).unwrap(), ExprType::parse(b).unwrap());
        let ab = join_list_element(&a, &b).unwrap().map(|t| t.to_string());
        let ba = join_list_element(&b, &a).unwrap().map(|t| t.to_string());
        assert_eq!(ab, ba, "join must be commutative for {a} and {b}");
        ab
    }

    #[test]
    fn comprehension_var_binds_any_for_every_type_variable() {
        let any = ComprehensionVar::Typed(ExprType::ANY);
        for v in ["T", "T1", "T2", "T3"] {
            let t = ExprType::parse(v).unwrap();
            assert_eq!(comprehension_var(&t).unwrap(), any, "{v}");
            assert_eq!(
                comprehension_var(&ExprType::list(t).unwrap()).unwrap(),
                any,
                "list[{v}]"
            );
        }
    }

    #[test]
    fn comprehension_var_is_never_bound_only_for_a_type_that_cannot_be_iterated() {
        let tp = |s: &str| ExprType::parse(s).unwrap();
        let var = |s: &str| comprehension_var(&tp(s)).unwrap();
        let typed = |s: &str| ComprehensionVar::Typed(tp(s));
        let never_bound = |reports_cannot_iterate| ComprehensionVar::NeverBound {
            reports_cannot_iterate,
        };
        for (t, want) in [
            // No member can be iterated: every run fails.
            ("bool", never_bound(true)),
            ("int", never_bound(true)),
            ("float", never_bound(true)),
            ("string", never_bound(true)),
            ("path", never_bound(true)),
            ("unresolved[int]", never_bound(true)),
            ("int | string", never_bound(true)),
            ("unresolved[bool | path]", never_bound(true)),
            // Beside `null` or the empty list, a run may succeed with no
            // element.
            ("int?", never_bound(false)),
            ("int | list[nulltype]", never_bound(false)),
            // A member that can be iterated, or a type not known.
            ("list[int]", typed("int")),
            ("range_expr", typed("int")),
            ("int | list[string]", typed("string")),
            ("path | range_expr", typed("int")),
            ("int | any", typed("any")),
            ("string | T1", typed("any")),
            ("any", typed("any")),
            ("noreturn", typed("any")),
            // Only empty or `null`.
            ("nulltype", ComprehensionVar::EmptyOnly),
            ("list[nulltype]", ComprehensionVar::EmptyOnly),
            ("list[nulltype]?", ComprehensionVar::EmptyOnly),
        ] {
            assert_eq!(var(t), want, "{t}");
        }
        let bare = ExprType::new(TypeCode::Unresolved, vec![]).unwrap();
        assert_eq!(comprehension_var(&bare).unwrap(), typed("any"));
        let untyped_list = ExprType::new(TypeCode::List, vec![]).unwrap();
        assert_eq!(comprehension_var(&untyped_list).unwrap(), typed("any"));
        // A signature is a known type that cannot be iterated.
        let sig = ExprType::new(TypeCode::Signature, vec![ExprType::INT, ExprType::INT]).unwrap();
        assert_eq!(comprehension_var(&sig).unwrap(), never_bound(true));
    }

    #[test]
    fn cannot_iterate_error_names_the_iterable_type() {
        let tp = |s: &str| ExprType::parse(s).unwrap();
        for (t, name) in [
            ("int", "int"),
            ("unresolved[int]", "int"),
            ("unresolved[bool | path]", "bool | path"),
        ] {
            let e = cannot_iterate_error(&tp(t));
            assert!(
                matches!(e.kind(), ExpressionErrorKind::TypeError { .. }),
                "{t}: {e:?}"
            );
            assert_eq!(e.to_string(), format!("Cannot iterate over {name}"), "{t}");
        }
    }

    #[test]
    fn comprehension_too_deep_ignores_type_variable_forms() {
        let tp = |s: &str| ExprType::parse(s).unwrap();
        assert!(comprehension_too_deep(&tp("list[list[int]]")).unwrap());
        assert!(!comprehension_too_deep(&tp("list[list[T1]]")).unwrap());
        assert!(!comprehension_too_deep(&tp("list[int]")).unwrap());
    }

    #[test]
    fn join_list_element_scalars() {
        assert_eq!(join("int", "int").as_deref(), Some("int"));
        assert_eq!(join("int", "float").as_deref(), Some("float"));
        assert_eq!(join("path", "string").as_deref(), Some("string"));
        assert_eq!(join("int", "string"), None);
        assert_eq!(join("bool", "int"), None);
        assert_eq!(join("bool", "float"), None);
        assert_eq!(join("path", "int"), None);
        // A list literal cannot hold null, so a top-level nulltype never
        // yields.
        assert_eq!(join("nulltype", "int"), None);
        // `range_expr` is not a list literal element beside `list[int]`.
        assert_eq!(join("range_expr", "list[int]"), None);
        assert_eq!(join("int", "list[int]"), None);
    }

    #[test]
    fn join_list_element_lists() {
        assert_eq!(
            join("list[int]", "list[float]").as_deref(),
            Some("list[float]")
        );
        assert_eq!(
            join("list[path]", "list[string]").as_deref(),
            Some("list[string]")
        );
        assert_eq!(
            join("list[nulltype]", "list[int]").as_deref(),
            Some("list[int]")
        );
        assert_eq!(
            join("list[nulltype]", "list[nulltype]").as_deref(),
            Some("list[nulltype]")
        );
        assert_eq!(join("list[int]", "list[string]"), None);
        assert_eq!(join("list[int]", "list[bool]"), None);
        // An unbound type variable says nothing of its values: `any`.
        assert_eq!(join("list[int]", "list[T3]").as_deref(), Some("list[any]"));
    }

    #[test]
    fn join_list_element_unions() {
        assert_eq!(join("float | int", "int").as_deref(), Some("float | int"));
        assert_eq!(join("float | int", "float").as_deref(), Some("float"));
        assert_eq!(join("int | string", "int").as_deref(), Some("int"));
        assert_eq!(join("int?", "int").as_deref(), Some("int"));
        assert_eq!(join("int | string", "bool"), None);
        assert_eq!(
            join("list[int] | list[nulltype]", "list[int]").as_deref(),
            Some("list[int]")
        );
        assert_eq!(
            join("list[float] | list[int]", "list[float]").as_deref(),
            Some("list[float]")
        );
        // Auditor finding B1: a union's `nulltype` member never survives
        // at the top level — a `null` element always fails — so two
        // optionals of incompatible types are a conflict, not `nulltype`.
        assert_eq!(join("int?", "string?"), None);
        assert_eq!(join("int?", "float?").as_deref(), Some("float"));
        assert_eq!(join("nulltype", "nulltype"), None);
        // Auditor iteration-2 finding B1: the union's empty-list member
        // joins with `list[string]` even though `list[int]` does not.
        assert_eq!(
            join("list[int] | list[nulltype]", "list[string]").as_deref(),
            Some("list[string]")
        );
        assert_eq!(join("list[int] | list[nulltype]", "int"), None);
        assert_eq!(
            join("list[int] | nulltype", "list[string] | nulltype"),
            None,
            "list[int] | nulltype against list[string] | nulltype"
        );
    }

    #[test]
    fn list_element_contribution_drops_unbuildable_members() {
        let c = |s: &str| {
            list_element_contribution(&ExprType::parse(s).unwrap())
                .unwrap()
                .map(|t| t.to_string())
        };
        assert_eq!(c("int").as_deref(), Some("int"));
        assert_eq!(c("int?").as_deref(), Some("int"));
        assert_eq!(c("unresolved[string?]").as_deref(), Some("string"));
        assert_eq!(c("nulltype"), None);
        // The empty-list member stays: it still joins with other lists
        // (auditor iteration-2 finding B1). The join's result drops it.
        assert_eq!(
            c("list[int] | list[nulltype]").as_deref(),
            Some("list[int] | list[nulltype]")
        );
        assert_eq!(
            c("list[nulltype] | nulltype").as_deref(),
            Some("list[nulltype]")
        );
        assert_eq!(
            c("int | list[nulltype]").as_deref(),
            Some("int | list[nulltype]")
        );
    }

    #[test]
    fn join_list_element_unresolved_and_any() {
        assert_eq!(join("unresolved[int]", "float").as_deref(), Some("float"));
        assert_eq!(
            join("unresolved[list[nulltype]]", "list[int]").as_deref(),
            Some("list[int]")
        );
        assert_eq!(join("any", "list[int]").as_deref(), Some("any"));
        assert_eq!(join("path", "any").as_deref(), Some("any"));
    }

    #[test]
    fn join_list_element_types_folds() {
        let ts = |s: &[&str]| {
            s.iter()
                .map(|t| ExprType::parse(t).unwrap())
                .collect::<Vec<_>>()
        };
        let join_list_element_types = |ts: Vec<ExprType>| match super::join_list_element_types(ts) {
            Ok(t) => Ok(t),
            Err(ListJoinError::Conflict(a, b)) => Err((a, b)),
            Err(ListJoinError::TooDeep(e)) => panic!("{e}"),
        };
        assert_eq!(join_list_element_types(ts(&[])), Ok(None));
        assert_eq!(
            join_list_element_types(ts(&["list[nulltype]", "list[int]", "list[float]"])),
            Ok(Some(ExprType::parse("list[float]").unwrap()))
        );
        // Pairwise, not set-wise: int/float and path/string pairs do not
        // make int, float, string, path mutually compatible.
        assert_eq!(
            join_list_element_types(ts(&["int", "float", "string", "path"])),
            Err((ExprType::FLOAT, ExprType::STRING))
        );
        // A lone element contributes its buildable members; a lone
        // `nulltype` contributes nothing.
        assert_eq!(
            join_list_element_types(ts(&["int?"])),
            Ok(Some(ExprType::INT))
        );
        assert_eq!(
            join_list_element_types(ts(&["nulltype"])),
            Err((ExprType::NULLTYPE, ExprType::NULLTYPE))
        );
        // A lone union element keeps its empty-list form: the run that
        // takes it builds `[[]]` (round 2 A-F1 of audit loop 3).
        assert_eq!(
            join_list_element_types(ts(&["list[string] | list[nulltype]"])),
            Ok(Some(
                ExprType::parse("list[string] | list[nulltype]").unwrap()
            ))
        );
    }

    #[test]
    fn bare_unresolved_matches_as_unresolved_any() {
        // A bare `unresolved` (never built by `parse`) is read as
        // `unresolved[any]` by `match_type` as the receiver.
        let bare = ExprType::new(TypeCode::Unresolved, vec![]).unwrap();
        assert!(bare.match_type(&ExprType::STRING).is_some());
        assert!(bare
            .match_type(&ExprType::list(ExprType::INT).unwrap())
            .is_some());
    }

    #[test]
    fn merge_list_union_merges_at_every_depth() {
        let m = |t: &str| {
            merge_list_union(ExprType::parse(t).unwrap())
                .unwrap()
                .to_string()
        };
        assert_eq!(m("list[int] | list[string]"), "list[int | string]");
        assert_eq!(
            m("list[list[int] | list[string] | nulltype]"),
            "list[list[int | string]?]"
        );
        assert_eq!(
            m("int | list[int] | list[float]"),
            "int | list[float | int]"
        );
        assert_eq!(m("int"), "int");
    }

    // ── Depth limit (MAX_TYPE_DEPTH) ──

    fn deep_list(depth: usize) -> ExprType {
        let mut t = ExprType::INT;
        for _ in 1..depth {
            t = ExprType::list(t).unwrap();
        }
        t
    }

    fn is_too_deep(r: Result<ExprType, ExpressionError>) -> bool {
        matches!(
            r.map_err(|e| e.kind().clone()),
            Err(ExpressionErrorKind::TypeTooDeep {
                limit: MAX_TYPE_DEPTH
            })
        )
    }

    #[test]
    fn depth_counts_every_level_but_unresolved() {
        let d = |s: &str| ExprType::parse(s).unwrap().depth;
        assert_eq!(ExprType::INT.depth, 1);
        assert_eq!(ExprType::T1.depth, 1);
        assert_eq!(d("list[int]"), 2);
        assert_eq!(d("list[int | string]"), 3);
        assert_eq!(d("(int) -> list[int]"), 3);
        assert_eq!(d("() -> int"), 2);
        assert_eq!(d("unresolved[list[int]]"), 2);
        assert_eq!(d("unresolved"), 1);
        assert_eq!(d("list[int]?"), 3);
        // A nested union is flattened before it is counted.
        let inner = ExprType::parse("list[int] | string").unwrap();
        assert_eq!(
            ExprType::union(vec![inner, ExprType::PATH]).unwrap().depth,
            3
        );
        assert_eq!(deep_list(MAX_TYPE_DEPTH).depth as usize, MAX_TYPE_DEPTH);
    }

    /// `parse` stops at 10 levels, so what it builds is at most 11 deep:
    /// far from the limit.
    #[test]
    fn parsed_types_are_at_most_11_deep() {
        let nested = |n: usize| format!("{}int{}", "list[".repeat(n), "]".repeat(n));
        assert_eq!(ExprType::parse(&nested(10)).unwrap().depth, 11);
        assert!(ExprType::parse(&nested(11)).is_err());
        let unions = |n: usize| format!("{}int{}", "list[string | ".repeat(n), "]".repeat(n));
        assert!(ExprType::parse(&unions(5)).unwrap().depth <= 11);
        assert!(ExprType::parse(&unions(6)).is_err());
        // A signature in parentheses counts no level of its own: each
        // `(() -> T)?` is two, the nullable and the signature.
        let grouped = |n: usize| format!("{}int{}", "(() -> ".repeat(n), ")?".repeat(n));
        assert_eq!(ExprType::parse(&grouped(5)).unwrap().depth, 11);
        assert!(ExprType::parse(&grouped(6)).is_err());
        // Each other nesting form counts toward parse's limit too: a
        // signature's parameter and return type, `T?` and `unresolved[T]`.
        let params = |n: usize| format!("{}int{}", "(".repeat(n), ") -> int".repeat(n));
        let returns = |n: usize| format!("{}int", "() -> ".repeat(n));
        let optionals = |n: usize| format!("int{}", "?".repeat(n));
        let unresolved = |n: usize| format!("{}int{}", "unresolved[".repeat(n), "]".repeat(n));
        for (form, f) in [
            ("params", &params as &dyn Fn(usize) -> String),
            ("returns", &returns),
            ("optionals", &optionals),
            ("unresolved", &unresolved),
        ] {
            let t = ExprType::parse(&f(10)).unwrap_or_else(|e| panic!("{form}: {e}"));
            assert!(t.depth <= 11, "{form}: {}", t.depth);
            assert!(ExprType::parse(&f(11)).is_err(), "{form} at 11");
        }
    }

    /// The derived operations that can build a type deeper than their
    /// inputs report the limit instead.
    #[test]
    fn merge_list_union_past_the_limit_is_an_error() {
        // `int | list[A] | list[B]` becomes `int | list[A | B]`, a level
        // deeper.
        let lists_of =
            |leaf: ExprType, depth: usize| (1..depth).fold(leaf, |t, _| ExprType::list(t).unwrap());
        let union_of = |d: usize| {
            ExprType::union(vec![
                ExprType::INT,
                ExprType::list(lists_of(ExprType::INT, d)).unwrap(),
                ExprType::list(lists_of(ExprType::STRING, d)).unwrap(),
            ])
            .unwrap()
        };
        let below = union_of(MAX_TYPE_DEPTH - 3);
        assert_eq!(below.depth as usize, MAX_TYPE_DEPTH - 1);
        assert_eq!(
            merge_list_union(below).unwrap().depth as usize,
            MAX_TYPE_DEPTH
        );
        let at = union_of(MAX_TYPE_DEPTH - 2);
        assert_eq!(at.depth as usize, MAX_TYPE_DEPTH);
        assert!(is_too_deep(merge_list_union(at)));
        // Inside a list, too.
        let in_list = ExprType::list(union_of(MAX_TYPE_DEPTH - 3)).unwrap();
        assert_eq!(in_list.depth as usize, MAX_TYPE_DEPTH);
        assert!(is_too_deep(merge_list_union(in_list)));
    }

    #[test]
    fn list_element_join_past_the_limit_is_an_error() {
        // Joining `list[nulltype] | list[any]` with `list[X]` member by
        // member gives `list[X] | list[any]`, a level deeper than `list[X]`.
        let members = ExprType::parse("list[nulltype] | list[any]").unwrap();
        let below = deep_list(MAX_TYPE_DEPTH - 1);
        let joined = join_list_element(&members, &below).unwrap().unwrap();
        assert_eq!(joined.depth as usize, MAX_TYPE_DEPTH);
        let at = deep_list(MAX_TYPE_DEPTH);
        let err = join_list_element(&members, &at).expect_err("the join adds a level");
        assert!(matches!(
            err.kind(),
            ExpressionErrorKind::TypeTooDeep { .. }
        ));
        assert!(matches!(
            join_list_element_types([members, at]),
            Err(ListJoinError::TooDeep(_))
        ));
    }

    #[test]
    fn comprehension_list_type_past_the_limit_is_an_error() {
        // `list[T | nulltype]` for a body of type `T`: two levels over `T`
        // when `T` is not a union.
        assert!(comprehension_list_type(&deep_list(MAX_TYPE_DEPTH - 2)).is_ok());
        let err = comprehension_list_type(
            &ExprType::union(vec![deep_list(MAX_TYPE_DEPTH - 1), ExprType::STRING]).unwrap(),
        )
        .expect_err("list[T | nulltype] is past the limit");
        assert!(matches!(
            err.kind(),
            ExpressionErrorKind::TypeTooDeep { .. }
        ));
        assert!(is_too_deep(ExprType::list(deep_list(MAX_TYPE_DEPTH))));
    }

    // ── Fitting with int widening ──

    use crate::value::{ExprValue, ValueFitError};

    fn ty(s: &str) -> ExprType {
        ExprType::parse(s).expect("type")
    }

    fn static_fit(t: &str, target: &str) -> Result<(), TypeFitError> {
        ty(t).fit_with_int_widening(&ty(target))
    }

    #[test]
    fn static_fit_exact_choice_and_any() {
        assert_eq!(static_fit("bool", "bool"), Ok(()));
        assert_eq!(static_fit("int", "int | string"), Ok(()));
        assert_eq!(static_fit("string", "int | string"), Ok(()));
        assert_eq!(static_fit("list[int]", "any"), Ok(()));
        assert_eq!(static_fit("list[string]", "list[string]"), Ok(()));
    }

    #[test]
    fn static_fit_no_conversion_but_int_to_float() {
        assert_eq!(
            static_fit("string", "bool"),
            Err(TypeFitError::Mismatch(ExprType::STRING))
        );
        assert_eq!(
            static_fit("int", "bool"),
            Err(TypeFitError::Mismatch(ExprType::INT))
        );
        assert_eq!(
            static_fit("float", "int"),
            Err(TypeFitError::Mismatch(ExprType::FLOAT))
        );
        assert_eq!(static_fit("int", "float"), Ok(()));
        assert_eq!(static_fit("list[int]", "list[float]"), Ok(()));
        assert_eq!(static_fit("list[list[int]]", "list[list[float]]"), Ok(()));
        assert_eq!(static_fit("int | float", "float"), Ok(()));
        assert_eq!(
            static_fit("list[int]", "list[string]"),
            Err(TypeFitError::Mismatch(ty("list[int]")))
        );
        // A `list` built without an element type fits nothing.
        let bare_list = ExprType::new(TypeCode::List, vec![]).unwrap();
        assert_eq!(
            bare_list.fit_with_int_widening(&ExprType::FLOAT),
            Err(TypeFitError::Mismatch(bare_list.clone()))
        );
    }

    #[test]
    fn static_fit_optional_and_nulltype() {
        // `U?` is accepted where the target does not admit nulltype.
        assert_eq!(static_fit("bool?", "bool"), Ok(()));
        assert_eq!(static_fit("int?", "float"), Ok(()));
        assert_eq!(
            static_fit("string?", "bool"),
            Err(TypeFitError::Mismatch(ExprType::STRING))
        );
        // nulltype is an error unless the target admits it.
        assert_eq!(static_fit("nulltype", "bool"), Err(TypeFitError::NullType));
        assert_eq!(static_fit("nulltype", "bool?"), Ok(()));
        assert_eq!(static_fit("nulltype", "any"), Ok(()));
        assert_eq!(static_fit("bool?", "bool?"), Ok(()));
    }

    #[test]
    fn static_fit_reads_unresolved_as_its_type() {
        assert_eq!(
            ExprType::unresolved(ExprType::BOOL)
                .unwrap()
                .fit_with_int_widening(&ExprType::BOOL),
            Ok(())
        );
        assert_eq!(
            ExprType::unresolved(ty("bool?"))
                .unwrap()
                .fit_with_int_widening(&ExprType::BOOL),
            Ok(())
        );
        assert_eq!(
            ExprType::unresolved(ExprType::STRING)
                .unwrap()
                .fit_with_int_widening(&ExprType::BOOL),
            Err(TypeFitError::Mismatch(ExprType::STRING))
        );
        assert_eq!(
            ExprType::unresolved(ExprType::INT)
                .unwrap()
                .fit_with_int_widening(&ExprType::FLOAT),
            Ok(())
        );
    }

    #[test]
    fn value_fit_widens_int_only() {
        let float = ExprValue::Int(3)
            .fit_with_int_widening(&ExprType::FLOAT)
            .expect("widens");
        assert_eq!(float.expr_type(), ExprType::FLOAT);
        assert_eq!(float.to_display_string(), "3.0");
        let list = ExprValue::ListInt(vec![1, 2])
            .fit_with_int_widening(&ty("list[float]"))
            .expect("widens");
        assert_eq!(list.expr_type(), ty("list[float]"));
        assert_eq!(
            ExprValue::Int(1).fit_with_int_widening(&ExprType::BOOL),
            Err(ValueFitError::Mismatch(ExprType::INT))
        );
        assert_eq!(
            ExprValue::String("true".into()).fit_with_int_widening(&ExprType::BOOL),
            Err(ValueFitError::Mismatch(ExprType::STRING))
        );
        // An int stays an int where it fits as is. (`ExprValue`'s `==`
        // compares numbers by value, so compare the type.)
        assert_eq!(
            ExprValue::Int(3)
                .fit_with_int_widening(&ty("int | float"))
                .map(|v| v.expr_type()),
            Ok(ExprType::INT)
        );
    }

    #[test]
    fn value_null_is_an_error_unless_admitted() {
        assert_eq!(
            ExprValue::Null.fit_with_int_widening(&ExprType::BOOL),
            Err(ValueFitError::Null)
        );
        assert_eq!(
            ExprValue::Null.fit_with_int_widening(&ty("bool?")),
            Ok(ExprValue::Null)
        );
        assert_eq!(
            ExprValue::Null.fit_with_int_widening(&ExprType::ANY),
            Ok(ExprValue::Null)
        );
    }
}
