// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Tests ported from Python test_types.py — ExprType system tests.

use openjd_expr::types::{ExprType, TypeCode};
use std::collections::{HashMap, HashSet};

fn p(s: &str) -> ExprType {
    ExprType::parse(s).unwrap()
}

// ══════════════════════════════════════════════════════════════
// TestExprType
// ══════════════════════════════════════════════════════════════

#[test]
fn basic_types() {
    assert_eq!(ExprType::BOOL.code(), TypeCode::Bool);
    assert_eq!(ExprType::INT.code(), TypeCode::Int);
    assert_eq!(ExprType::FLOAT.code(), TypeCode::Float);
    assert_eq!(ExprType::STRING.code(), TypeCode::String);
    assert_eq!(ExprType::PATH.code(), TypeCode::Path);
}

#[test]
fn nullable() {
    let t = ExprType::union(vec![ExprType::INT, ExprType::NULLTYPE]).unwrap();
    assert_eq!(t.code(), TypeCode::Union);
    assert_eq!(t.to_string(), "int?");
}

#[test]
fn list_of() {
    let t = ExprType::list(ExprType::INT).unwrap();
    assert_eq!(t.code(), TypeCode::List);
    assert_eq!(t.params(), vec![ExprType::INT]);
}

#[test]
fn equality() {
    assert_eq!(ExprType::INT, ExprType::new(TypeCode::Int, vec![]).unwrap());
    assert_ne!(ExprType::INT, ExprType::FLOAT);
    assert_eq!(
        ExprType::list(ExprType::INT).unwrap(),
        ExprType::list(ExprType::INT).unwrap()
    );
    assert_ne!(
        ExprType::list(ExprType::INT).unwrap(),
        ExprType::list(ExprType::STRING).unwrap()
    );
}

#[test]
fn hash() {
    let mut s = HashSet::new();
    s.insert(ExprType::INT);
    s.insert(ExprType::FLOAT);
    s.insert(ExprType::STRING);
    s.insert(ExprType::INT);
    assert_eq!(s.len(), 3);
}

#[test]
fn display_str() {
    assert_eq!(ExprType::INT.to_string(), "int");
    assert_eq!(ExprType::BOOL.to_string(), "bool");
    assert_eq!(
        ExprType::list(ExprType::INT).unwrap().to_string(),
        "list[int]"
    );
    assert_eq!(
        ExprType::union(vec![ExprType::INT, ExprType::NULLTYPE])
            .unwrap()
            .to_string(),
        "int?"
    );
}

// ══════════════════════════════════════════════════════════════
// TestExprTypeStringConstruction
// ══════════════════════════════════════════════════════════════

#[test]
fn parse_basic_types() {
    assert_eq!(p("int"), ExprType::INT);
    assert_eq!(p("float"), ExprType::FLOAT);
    assert_eq!(p("string"), ExprType::STRING);
    assert_eq!(p("bool"), ExprType::BOOL);
    assert_eq!(p("path"), ExprType::PATH);
    assert_eq!(p("range_expr"), ExprType::RANGE_EXPR);
    assert_eq!(p("nulltype"), ExprType::NULLTYPE);
}

#[test]
fn parse_case_sensitive() {
    assert_eq!(
        ExprType::parse("INT").unwrap_err(),
        "Unknown type string: INT"
    );
    assert_eq!(
        ExprType::parse("String").unwrap_err(),
        "Unknown type string: String"
    );
}

#[test]
fn parse_whitespace_rejected() {
    assert_eq!(
        ExprType::parse(" int").unwrap_err(),
        "Unknown type string:  int"
    );
    assert_eq!(
        ExprType::parse("int ").unwrap_err(),
        "Unknown type string: int "
    );
    assert_eq!(
        ExprType::parse("list[int ]").unwrap_err(),
        "Unknown type string: int "
    );
    assert_eq!(
        ExprType::parse("list[ int]").unwrap_err(),
        "Unknown type string:  int"
    );
}

#[test]
fn parse_signature_basic() {
    let t = p("(int, int) -> int");
    assert_eq!(t.code(), TypeCode::Signature);
    assert_eq!(t.sig_params(), &[ExprType::INT, ExprType::INT]);
    assert_eq!(*t.sig_return(), ExprType::INT);
}

#[test]
fn parse_signature_union_return() {
    let t = p("(int, int) -> float | int");
    assert_eq!(t.code(), TypeCode::Signature);
    assert_eq!(t.sig_params(), &[ExprType::INT, ExprType::INT]);
    assert_eq!(t.sig_return().code(), TypeCode::Union);
    assert_eq!(t.sig_return().to_string(), "float | int");
}

#[test]
fn parse_signature_no_params() {
    let t = p("() -> string");
    assert_eq!(t.code(), TypeCode::Signature);
    assert!(t.sig_params().is_empty());
    assert_eq!(*t.sig_return(), ExprType::STRING);
}

#[test]
fn parse_signature_generic() {
    let t = p("(list[T1], int) -> T1");
    assert_eq!(t.code(), TypeCode::Signature);
    assert_eq!(t.sig_params().len(), 2);
    assert_eq!(*t.sig_return(), ExprType::T1);
}

fn sig(params: Vec<ExprType>, ret: ExprType) -> ExprType {
    ExprType::signature(params, ret).unwrap()
}

fn union(types: Vec<ExprType>) -> ExprType {
    ExprType::union(types).unwrap()
}

fn or_null(t: ExprType) -> ExprType {
    union(vec![t, ExprType::NULLTYPE])
}

/// A signature inside a union or a nullable is written in parentheses, so
/// that its text parses back to the same type. A signature anywhere else,
/// including another signature's parameter list, is written bare.
#[test]
fn signature_display_round_trips() {
    let int_to_int = sig(vec![ExprType::INT], ExprType::INT);
    let cases: Vec<(ExprType, &str)> = vec![
        // In a union.
        (
            union(vec![int_to_int.clone(), ExprType::INT]),
            "((int) -> int) | int",
        ),
        (
            union(vec![sig(vec![], ExprType::INT), ExprType::STRING]),
            "(() -> int) | string",
        ),
        // A union that starts and ends with a signature.
        (
            union(vec![
                sig(vec![], ExprType::INT),
                sig(vec![], ExprType::STRING),
            ]),
            "(() -> int) | (() -> string)",
        ),
        // Nullable, alone and with other members.
        (or_null(int_to_int.clone()), "((int) -> int)?"),
        (
            or_null(union(vec![int_to_int.clone(), ExprType::INT])),
            "((int) -> int) | int | nulltype",
        ),
        // As a parameter.
        (
            sig(vec![int_to_int.clone()], ExprType::STRING),
            "((int) -> int) -> string",
        ),
        (
            sig(vec![ExprType::INT, int_to_int.clone()], ExprType::STRING),
            "(int, (int) -> int) -> string",
        ),
        (
            sig(
                vec![union(vec![int_to_int.clone(), ExprType::INT])],
                ExprType::STRING,
            ),
            "(((int) -> int) | int) -> string",
        ),
        (
            sig(vec![or_null(int_to_int.clone())], ExprType::STRING),
            "(((int) -> int)?) -> string",
        ),
        // As a return type: bare, and in parentheses inside a returned union.
        (
            sig(vec![ExprType::INT], int_to_int.clone()),
            "(int) -> (int) -> int",
        ),
        (
            sig(vec![ExprType::INT], or_null(int_to_int.clone())),
            "(int) -> ((int) -> int)?",
        ),
        (
            sig(
                vec![ExprType::INT],
                union(vec![int_to_int.clone(), ExprType::STRING]),
            ),
            "(int) -> ((int) -> int) | string",
        ),
        // In brackets: bare.
        (
            ExprType::list(int_to_int.clone()).unwrap(),
            "list[(int) -> int]",
        ),
        (
            ExprType::unresolved(int_to_int.clone()).unwrap(),
            "unresolved[(int) -> int]",
        ),
        (
            or_null(ExprType::list(int_to_int.clone()).unwrap()),
            "list[(int) -> int]?",
        ),
    ];
    for (t, text) in cases {
        assert_eq!(t.to_string(), text);
        assert_eq!(
            ExprType::parse(text).unwrap_or_else(|e| panic!("{text}: {e}")),
            t,
            "{text}"
        );
    }
}

/// A signature's return type runs to the end of the text, so the
/// unparenthesised forms keep their meaning: a signature that returns a union
/// or a nullable.
#[test]
fn signature_return_extends_to_the_end() {
    let returns_union = p("(int) -> int | string");
    assert_eq!(
        returns_union,
        sig(
            vec![ExprType::INT],
            union(vec![ExprType::INT, ExprType::STRING])
        )
    );
    assert_eq!(returns_union.to_string(), "(int) -> int | string");
    let returns_nullable = p("(int) -> int?");
    assert_eq!(
        returns_nullable,
        sig(vec![ExprType::INT], or_null(ExprType::INT))
    );
    assert_eq!(returns_nullable.to_string(), "(int) -> int?");
    // Text that does not start with a signature splits at each ` | ` first,
    // so a bare signature after the first member returns only `int`.
    assert_eq!(
        p("int | (int) -> int | string"),
        union(vec![
            sig(vec![ExprType::INT], ExprType::INT),
            ExprType::INT,
            ExprType::STRING
        ])
    );
}

/// Normalization can display a parsed type deeper than `parse`'s limit: a
/// union with an `unresolved` member is hoisted into `unresolved[...]`.
#[test]
fn hoisted_unresolved_can_display_past_the_parse_limit() {
    let lists = |n: usize| format!("{}int{}", "list[".repeat(n), "]".repeat(n));
    let t = p(&format!("{} | unresolved[string]", lists(9)));
    let shown = t.to_string();
    assert_eq!(shown, format!("unresolved[{} | string]", lists(9)));
    assert_eq!(
        ExprType::parse(&shown).unwrap_err(),
        "Type nesting depth exceeded"
    );
    // One level shallower, the text parses back.
    let t = p(&format!("{} | unresolved[string]", lists(8)));
    assert_eq!(p(&t.to_string()), t);
}

/// Parentheses group only a signature, once.
#[test]
fn parenthesised_type_must_be_one_signature() {
    for (text, err) in [
        ("(int)", "Unknown type string: (int)"),
        ("(int)?", "Unknown type string: (int)"),
        ("int | (string)", "Unknown type string: (string)"),
        ("(((int) -> int))", "Unknown type string: (((int) -> int))"),
        ("((int) -> int", "Unknown type string: ((int) -> int"),
        ("(int) -> int)", "Unknown type string: int)"),
        ("()", "Unknown type string: ()"),
        ("(int] -> int", "Unknown type string: (int] -> int"),
        ("(int[) -> int]", "Unknown type string: (int[) -> int]"),
        ("(int) ->  int", "Unknown type string:  int"),
        ("(int) ->int", "Unknown type string: (int) ->int"),
    ] {
        assert_eq!(ExprType::parse(text).unwrap_err(), err, "{text}");
    }
}

#[test]
fn parse_list_types() {
    assert_eq!(p("list[int]"), ExprType::list(ExprType::INT).unwrap());
    assert_eq!(p("list[string]"), ExprType::list(ExprType::STRING).unwrap());
    assert_eq!(p("list[float]"), ExprType::list(ExprType::FLOAT).unwrap());
    assert_eq!(p("list[path]"), ExprType::list(ExprType::PATH).unwrap());
    assert_eq!(p("list[bool]"), ExprType::list(ExprType::BOOL).unwrap());
}

#[test]
fn parse_nested_list() {
    assert_eq!(
        p("list[list[int]]"),
        ExprType::list(ExprType::list(ExprType::INT).unwrap()).unwrap()
    );
}

#[test]
fn parse_optional_types() {
    let int_opt = p("int?");
    assert_eq!(int_opt.code(), TypeCode::Union);
    assert_eq!(int_opt.to_string(), "int?");

    let string_opt = p("string?");
    assert_eq!(string_opt.code(), TypeCode::Union);
    assert_eq!(string_opt.to_string(), "string?");

    let list_opt = p("list[int]?");
    assert_eq!(list_opt.code(), TypeCode::Union);
    assert_eq!(list_opt.to_string(), "list[int]?");
}

#[test]
fn parse_unknown_type_raises() {
    assert_eq!(
        ExprType::parse("notavalidtype").unwrap_err(),
        "Unknown type string: notavalidtype"
    );
}

// ══════════════════════════════════════════════════════════════
// TestUnionTypes
// ══════════════════════════════════════════════════════════════

#[test]
fn any_type() {
    assert_eq!(ExprType::ANY.code(), TypeCode::Any);
    assert_eq!(ExprType::ANY.to_string(), "any");
}

#[test]
fn noreturn_type() {
    assert_eq!(ExprType::NORETURN.code(), TypeCode::NoReturn);
    assert_eq!(ExprType::NORETURN.to_string(), "noreturn");
    assert_eq!(p("noreturn"), ExprType::NORETURN);
}

#[test]
fn noreturn_collapses_in_union() {
    assert_eq!(
        ExprType::union(vec![ExprType::INT, ExprType::NORETURN]).unwrap(),
        ExprType::INT
    );
}

#[test]
fn noreturn_collapses_with_multiple() {
    let u = ExprType::union(vec![ExprType::INT, ExprType::STRING, ExprType::NORETURN]).unwrap();
    assert_eq!(u.code(), TypeCode::Union);
    assert!(!u.params().contains(&ExprType::NORETURN));
    assert_eq!(u.to_string(), "int | string");
}

#[test]
fn noreturn_only_union() {
    assert_eq!(
        ExprType::union(vec![ExprType::NORETURN, ExprType::NORETURN]).unwrap(),
        ExprType::NORETURN
    );
}

#[test]
fn union_construction() {
    let u = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
    assert_eq!(u.code(), TypeCode::Union);
    assert_eq!(u.to_string(), "int | string");
}

#[test]
fn union_deduplication() {
    let u = ExprType::union(vec![ExprType::INT, ExprType::INT]).unwrap();
    assert_eq!(u.code(), TypeCode::Int);
}

#[test]
fn union_single_element_unwrap() {
    let u = ExprType::union(vec![ExprType::STRING]).unwrap();
    assert_eq!(u.code(), TypeCode::String);
}

#[test]
fn union_flattening() {
    let u1 = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
    let u2 = ExprType::union(vec![ExprType::FLOAT, ExprType::BOOL]).unwrap();
    let combined = ExprType::union(vec![u1, u2]).unwrap();
    assert_eq!(combined.code(), TypeCode::Union);
    assert_eq!(combined.params().len(), 4);
    assert_eq!(combined.to_string(), "bool | float | int | string");
}

#[test]
fn union_any_absorption() {
    assert_eq!(
        ExprType::union(vec![ExprType::INT, ExprType::ANY])
            .unwrap()
            .code(),
        TypeCode::Any
    );
}

#[test]
fn union_string_parsing() {
    let u = p("int | string");
    assert_eq!(u.code(), TypeCode::Union);
    assert_eq!(u.to_string(), "int | string");
}

#[test]
fn union_string_parsing_multiple() {
    let u = p("bool | float | int");
    assert_eq!(u.code(), TypeCode::Union);
    assert_eq!(u.params().len(), 3);
}

#[test]
fn union_nullable_display_single() {
    assert_eq!(
        ExprType::union(vec![ExprType::INT, ExprType::NULLTYPE])
            .unwrap()
            .to_string(),
        "int?"
    );
}

#[test]
fn union_nullable_display_multiple() {
    let u = ExprType::union(vec![ExprType::INT, ExprType::FLOAT, ExprType::NULLTYPE]).unwrap();
    assert_eq!(u.to_string(), "float | int | nulltype");
}

#[test]
fn union_equality_order_independent() {
    let u1 = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
    let u2 = ExprType::union(vec![ExprType::STRING, ExprType::INT]).unwrap();
    assert_eq!(u1, u2);
}

#[test]
fn union_hash_consistent() {
    let u1 = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
    let u2 = p("int | string");
    let mut s = HashSet::new();
    s.insert(u1);
    s.insert(u2);
    assert_eq!(s.len(), 1);
}

#[test]
fn union_roundtrip() {
    let original = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
    let roundtrip = p(&original.to_string());
    assert_eq!(roundtrip, original);
}

#[test]
fn union_inside_list() {
    let t = p("list[int | float]");
    assert_eq!(t.code(), TypeCode::List);
    assert_eq!(t.params()[0].code(), TypeCode::Union);
    assert_eq!(t.to_string(), "list[float | int]");
}

#[test]
fn union_of_list_with_union_element() {
    let t = p("list[int | string] | path");
    assert_eq!(t.code(), TypeCode::Union);
    assert_eq!(t.to_string(), "list[int | string] | path");
}

#[test]
fn any_matches_anything() {
    assert!(ExprType::ANY.match_type(&ExprType::INT).is_some());
    assert!(ExprType::ANY.match_type(&ExprType::STRING).is_some());
    assert!(ExprType::ANY
        .match_type(&ExprType::list(ExprType::INT).unwrap())
        .is_some());
}

#[test]
fn anything_matches_any() {
    assert!(ExprType::INT.match_type(&ExprType::ANY).is_some());
    assert!(ExprType::STRING.match_type(&ExprType::ANY).is_some());
}

#[test]
fn is_concrete() {
    assert!(ExprType::INT.is_concrete());
    assert!(ExprType::STRING.is_concrete());
    assert!(ExprType::list(ExprType::INT).unwrap().is_concrete());
    assert!(!ExprType::T1.is_concrete());
    assert!(!ExprType::list(ExprType::T1).unwrap().is_concrete());
    assert!(!ExprType::ANY.is_concrete());
    assert!(!ExprType::union(vec![ExprType::INT, ExprType::STRING])
        .unwrap()
        .is_concrete());
    // Nested union inside list
    let list_union =
        ExprType::list(ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap()).unwrap();
    assert!(!list_union.is_concrete());
}

#[test]
fn union_matches_member() {
    let u = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
    assert!(u.match_type(&ExprType::INT).is_some());
    assert!(u.match_type(&ExprType::STRING).is_some());
    assert!(u.match_type(&ExprType::FLOAT).is_none());
}

#[test]
fn member_matches_union() {
    let u = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
    assert!(ExprType::INT.match_type(&u).is_some());
    assert!(ExprType::STRING.match_type(&u).is_some());
    assert!(ExprType::FLOAT.match_type(&u).is_none());
}

#[test]
fn union_matches_union_with_overlap() {
    let u1 = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
    let u2 = ExprType::union(vec![ExprType::STRING, ExprType::FLOAT]).unwrap();
    assert!(u1.match_type(&u2).is_some());
    assert!(u2.match_type(&u1).is_some());
}

#[test]
fn typevar_binds_to_union() {
    let u = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
    let b = ExprType::T1.match_type(&u).unwrap();
    assert_eq!(b[&TypeCode::TypeVarT1], u);
    let b2 = u.match_type(&ExprType::T1).unwrap();
    assert_eq!(b2[&TypeCode::TypeVarT1], u);
}

#[test]
fn nested_typevar_binds_to_union() {
    let list_t1 = ExprType::list(ExprType::T1).unwrap();
    let inner_union = ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap();
    let list_union = ExprType::list(inner_union.clone()).unwrap();
    let result = list_t1.match_type(&list_union).unwrap();
    assert_eq!(result[&TypeCode::TypeVarT1], inner_union);
}

#[test]
fn any_with_typevar() {
    let b = ExprType::T1.match_type(&ExprType::ANY).unwrap();
    assert_eq!(b[&TypeCode::TypeVarT1], ExprType::ANY);
    let b2 = ExprType::ANY.match_type(&ExprType::T1).unwrap();
    assert_eq!(b2[&TypeCode::TypeVarT1], ExprType::ANY);
}

// ══════════════════════════════════════════════════════════════
// TestTypeVariables
// ══════════════════════════════════════════════════════════════

#[test]
fn is_symbolic_simple() {
    assert!(ExprType::T1.is_symbolic());
    assert!(!ExprType::INT.is_symbolic());
}

#[test]
fn is_symbolic_nested() {
    assert!(ExprType::list(ExprType::T1).unwrap().is_symbolic());
    assert!(!ExprType::list(ExprType::INT).unwrap().is_symbolic());
}

#[test]
fn match_simple() {
    let b = ExprType::T1.match_type(&ExprType::INT).unwrap();
    assert_eq!(b[&TypeCode::TypeVarT1], ExprType::INT);
}

#[test]
fn match_nested() {
    let list_t1 = ExprType::list(ExprType::T1).unwrap();
    let list_int = ExprType::list(ExprType::INT).unwrap();
    let b = list_t1.match_type(&list_int).unwrap();
    assert_eq!(b[&TypeCode::TypeVarT1], ExprType::INT);
}

#[test]
fn match_no_match() {
    let list_t1 = ExprType::list(ExprType::T1).unwrap();
    assert!(list_t1.match_type(&ExprType::INT).is_none());
    assert!(list_t1.match_type(&ExprType::STRING).is_none());
}

#[test]
fn substitute() {
    let list_t1 = ExprType::list(ExprType::T1).unwrap();
    let mut bindings = HashMap::new();
    bindings.insert(TypeCode::TypeVarT1, ExprType::INT);
    assert_eq!(
        list_t1.substitute(&bindings).unwrap(),
        ExprType::list(ExprType::INT).unwrap()
    );
}

// ══════════════════════════════════════════════════════════════
// TestUnknownType
// ══════════════════════════════════════════════════════════════

#[test]
fn unknown_construct_with_constraint() {
    let t = ExprType::unresolved(ExprType::INT).unwrap();
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t.params(), vec![ExprType::INT]);
}

#[test]
fn unknown_parse_bare() {
    let t = p("unresolved");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t.params(), vec![ExprType::ANY]);
}

#[test]
fn unknown_parse_int() {
    let t = p("unresolved[int]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t.params(), vec![ExprType::INT]);
}

#[test]
fn unknown_parse_list() {
    let t = p("unresolved[list[string]]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t.params(), vec![ExprType::list(ExprType::STRING).unwrap()]);
}

#[test]
fn unknown_parse_union() {
    let t = p("unresolved[int | float]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t.params()[0].code(), TypeCode::Union);
}

#[test]
fn unknown_parse_any() {
    assert_eq!(p("unresolved[any]"), p("unresolved"));
}

#[test]
fn unknown_str_bare() {
    assert_eq!(p("unresolved").to_string(), "unresolved");
}
#[test]
fn unknown_str_any_is_bare() {
    assert_eq!(
        ExprType::unresolved(ExprType::ANY).unwrap().to_string(),
        "unresolved"
    );
}
#[test]
fn unknown_str_int() {
    assert_eq!(p("unresolved[int]").to_string(), "unresolved[int]");
}
#[test]
fn unknown_str_list() {
    assert_eq!(
        p("unresolved[list[string]]").to_string(),
        "unresolved[list[string]]"
    );
}

#[test]
fn unknown_roundtrip_bare() {
    let t = p("unresolved");
    assert_eq!(p(&t.to_string()), t);
}

#[test]
fn unknown_roundtrip_constrained() {
    for s in &[
        "unresolved[int]",
        "unresolved[list[string]]",
        "unresolved[float | int]",
    ] {
        let t = p(s);
        assert_eq!(p(&t.to_string()), t, "roundtrip failed for {s}");
    }
}

#[test]
fn unknown_equality() {
    assert_eq!(p("unresolved[int]"), p("unresolved[int]"));
    assert_ne!(p("unresolved[int]"), p("unresolved[float]"));
    assert_eq!(p("unresolved"), p("unresolved[any]"));
}

#[test]
fn unknown_hash() {
    let mut s = HashSet::new();
    s.insert(p("unresolved[int]"));
    s.insert(p("unresolved[int]"));
    assert_eq!(s.len(), 1);
}

#[test]
fn unknown_not_concrete() {
    assert!(!p("unresolved").is_concrete());
    assert!(!p("unresolved[int]").is_concrete());
}

#[test]
fn unknown_not_symbolic() {
    assert!(!p("unresolved[int]").is_symbolic());
}

#[test]
fn unknown_symbolic_if_constraint_is() {
    let t = ExprType::unresolved(ExprType::T1).unwrap();
    assert!(t.is_symbolic());
}

#[test]
fn unknown_match_delegates_to_constraint() {
    let t = p("unresolved[int]");
    assert!(t.match_type(&ExprType::INT).is_some());
    assert!(t.match_type(&ExprType::STRING).is_none());
    assert!(t.match_type(&ExprType::FLOAT).is_none());
}

#[test]
fn unknown_match_symmetric() {
    let t = p("unresolved[int]");
    assert!(ExprType::INT.match_type(&t).is_some());
    assert!(ExprType::STRING.match_type(&t).is_none());
}

#[test]
fn unknown_match_union_constraint() {
    let t = p("unresolved[int | float]");
    assert!(t.match_type(&ExprType::INT).is_some());
    assert!(t.match_type(&ExprType::FLOAT).is_some());
    assert!(t.match_type(&ExprType::STRING).is_none());
}

#[test]
fn unknown_match_any_constraint() {
    let t = p("unresolved");
    assert!(t.match_type(&ExprType::INT).is_some());
    assert!(t.match_type(&ExprType::STRING).is_some());
    assert!(t
        .match_type(&ExprType::list(ExprType::INT).unwrap())
        .is_some());
}

#[test]
fn unknown_match_unknown_vs_unknown() {
    let t1 = p("unresolved[int]");
    let t2 = p("unresolved[int]");
    assert!(t1.match_type(&t2).is_some());
}

#[test]
fn unknown_match_unknown_vs_any() {
    let t = p("unresolved[int]");
    assert!(t.match_type(&ExprType::ANY).is_some());
    assert!(ExprType::ANY.match_type(&t).is_some());
}

#[test]
fn unknown_substitute_constraint() {
    let t = ExprType::unresolved(ExprType::T1).unwrap();
    let mut bindings = HashMap::new();
    bindings.insert(TypeCode::TypeVarT1, ExprType::INT);
    assert_eq!(
        t.substitute(&bindings).unwrap(),
        ExprType::unresolved(ExprType::INT).unwrap()
    );
}

// ══════════════════════════════════════════════════════════════
// TestUnknownTypeNormalization
// ══════════════════════════════════════════════════════════════

#[test]
fn norm_list_of_unknown_hoists() {
    let t = p("list[unresolved[int]]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t, p("unresolved[list[int]]"));
}

#[test]
fn norm_list_of_unknown_union_constraint() {
    let t = p("list[unresolved[int | float]]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t, p("unresolved[list[float | int]]"));
}

#[test]
fn norm_list_of_concrete_unchanged() {
    assert_eq!(p("list[int]").code(), TypeCode::List);
}

#[test]
fn norm_union_with_unknown_hoists() {
    let t = p("string | unresolved[int]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t, p("unresolved[int | string]"));
}

#[test]
fn norm_union_with_unknown_preserves_all() {
    let t = p("string | bool | unresolved[int]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t, p("unresolved[bool | int | string]"));
}

#[test]
fn norm_union_without_unknown_unchanged() {
    assert_eq!(p("int | string").code(), TypeCode::Union);
}

#[test]
fn norm_union_of_two_unknowns_merges() {
    let t = p("unresolved[int] | unresolved[float]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t, p("unresolved[float | int]"));
}

#[test]
fn norm_union_of_same_unknowns_dedup() {
    let t = p("unresolved[int] | unresolved[int]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t, p("unresolved[int]"));
}

#[test]
fn norm_nested_unknown_flattens() {
    let t = p("unresolved[unresolved[int]]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t, p("unresolved[int]"));
}

#[test]
fn norm_triple_nested_unknown_flattens() {
    let t = p("unresolved[unresolved[unresolved[int]]]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t, p("unresolved[int]"));
}

#[test]
fn norm_list_unknown_then_union() {
    let t = p("list[unresolved[int]] | string");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t, p("unresolved[list[int] | string]"));
}

#[test]
fn norm_union_unknown_with_any_absorbs() {
    assert_eq!(p("unresolved[int] | any").code(), TypeCode::Any);
}

#[test]
fn norm_union_unknown_with_noreturn_collapses() {
    assert_eq!(p("unresolved[int] | noreturn"), p("unresolved[int]"));
}

#[test]
fn norm_unknown_never_inside_list() {
    let t = p("list[unresolved[string]]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    assert_eq!(t.params()[0], p("list[string]"));
}

#[test]
fn norm_unknown_never_inside_union() {
    let t = p("int | unresolved[float]");
    assert_eq!(t.code(), TypeCode::Unresolved);
    let constraint = &t.params()[0];
    if constraint.code() == TypeCode::Union {
        for member in constraint.params() {
            assert_ne!(member.code(), TypeCode::Unresolved);
        }
    }
}

// ══════════════════════════════════════════════════════════════
// Extended type variable matching and substitution tests
// ══════════════════════════════════════════════════════════════

// -- Multiple type variables --

#[test]
fn match_two_independent_typevars() {
    // __eq__(T1, T2) -> bool pattern: T1 and T2 bind independently
    let sig_left = ExprType::T1;
    let sig_right = ExprType::T2;
    let b1 = sig_left.match_type(&ExprType::INT).unwrap();
    let b2 = sig_right.match_type(&ExprType::STRING).unwrap();
    assert_eq!(b1[&TypeCode::TypeVarT1], ExprType::INT);
    assert_eq!(b2[&TypeCode::TypeVarT2], ExprType::STRING);
}

#[test]
fn match_t_and_t1_are_distinct() {
    let b = ExprType::T.match_type(&ExprType::INT).unwrap();
    assert_eq!(b[&TypeCode::TypeVarT], ExprType::INT);
    assert!(!b.contains_key(&TypeCode::TypeVarT1));
}

// -- Same typevar used twice (consistent binding) --

#[test]
fn match_contains_signature() {
    // A (list[T1], T1)-shaped generic signature (the registered __contains__
    // uses (list[T1], T2); this exercises same-var binding consistency)
    // Match list[T1] against list[int] => T1=int
    // Then match T1 against int => T1=int (consistent)
    let list_t1 = ExprType::list(ExprType::T1).unwrap();
    let list_int = ExprType::list(ExprType::INT).unwrap();
    let b1 = list_t1.match_type(&list_int).unwrap();
    assert_eq!(b1[&TypeCode::TypeVarT1], ExprType::INT);
    let b2 = ExprType::T1.match_type(&ExprType::INT).unwrap();
    assert_eq!(b2[&TypeCode::TypeVarT1], ExprType::INT);
    // Both bind T1 to int — consistent
    assert_eq!(b1[&TypeCode::TypeVarT1], b2[&TypeCode::TypeVarT1]);
}

#[test]
fn match_conflicting_bindings_fail() {
    // list[T1] matched against list[int] gives T1=int
    // Then if we try to match T1 against string, that's a different binding
    // The match_type on a composite should detect this
    // Simulate: signature (list[T1], list[T1]) matched against (list[int], list[string])
    let sig = ExprType::list(ExprType::T1).unwrap();
    let b1 = sig
        .match_type(&ExprType::list(ExprType::INT).unwrap())
        .unwrap();
    let b2 = sig
        .match_type(&ExprType::list(ExprType::STRING).unwrap())
        .unwrap();
    // T1 binds to int in first, string in second — conflict
    assert_ne!(b1[&TypeCode::TypeVarT1], b2[&TypeCode::TypeVarT1]);
}

#[test]
fn match_nested_list_consistent_binding() {
    // list[list[T1]] matched against list[list[int]]
    let sig = ExprType::list(ExprType::list(ExprType::T1).unwrap()).unwrap();
    let concrete = ExprType::list(ExprType::list(ExprType::INT).unwrap()).unwrap();
    let b = sig.match_type(&concrete).unwrap();
    assert_eq!(b[&TypeCode::TypeVarT1], ExprType::INT);
}

#[test]
fn match_nested_list_conflicting_inner() {
    // list[list[T1]] vs list[list[string]] — T1 binds to string
    let sig = ExprType::list(ExprType::list(ExprType::T1).unwrap()).unwrap();
    let concrete = ExprType::list(ExprType::list(ExprType::STRING).unwrap()).unwrap();
    let b = sig.match_type(&concrete).unwrap();
    assert_eq!(b[&TypeCode::TypeVarT1], ExprType::STRING);
}

// -- Getitem signature: list[T1] × int -> T1 --

#[test]
fn match_getitem_list_int() {
    let list_t1 = ExprType::list(ExprType::T1).unwrap();
    let b = list_t1
        .match_type(&ExprType::list(ExprType::INT).unwrap())
        .unwrap();
    // Return type T1 substituted gives int
    let ret = ExprType::T1.substitute(&b).unwrap();
    assert_eq!(ret, ExprType::INT);
}

#[test]
fn match_getitem_list_string() {
    let list_t1 = ExprType::list(ExprType::T1).unwrap();
    let b = list_t1
        .match_type(&ExprType::list(ExprType::STRING).unwrap())
        .unwrap();
    let ret = ExprType::T1.substitute(&b).unwrap();
    assert_eq!(ret, ExprType::STRING);
}

#[test]
fn match_getitem_list_list_int() {
    // list[list[int]][0] -> list[int]
    let list_t1 = ExprType::list(ExprType::T1).unwrap();
    let b = list_t1
        .match_type(&ExprType::list(ExprType::list(ExprType::INT).unwrap()).unwrap())
        .unwrap();
    let ret = ExprType::T1.substitute(&b).unwrap();
    assert_eq!(ret, ExprType::list(ExprType::INT).unwrap());
}

// -- List concat: list[T1] + list[T2] -> list[T3] --

#[test]
fn match_list_concat_same_type() {
    let sig1 = ExprType::list(ExprType::T1).unwrap();
    let sig2 = ExprType::list(ExprType::T2).unwrap();
    let b1 = sig1
        .match_type(&ExprType::list(ExprType::INT).unwrap())
        .unwrap();
    let b2 = sig2
        .match_type(&ExprType::list(ExprType::INT).unwrap())
        .unwrap();
    assert_eq!(b1[&TypeCode::TypeVarT1], ExprType::INT);
    assert_eq!(b2[&TypeCode::TypeVarT2], ExprType::INT);
}

#[test]
fn match_list_concat_different_types() {
    let sig1 = ExprType::list(ExprType::T1).unwrap();
    let sig2 = ExprType::list(ExprType::T2).unwrap();
    let b1 = sig1
        .match_type(&ExprType::list(ExprType::INT).unwrap())
        .unwrap();
    let b2 = sig2
        .match_type(&ExprType::list(ExprType::STRING).unwrap())
        .unwrap();
    assert_eq!(b1[&TypeCode::TypeVarT1], ExprType::INT);
    assert_eq!(b2[&TypeCode::TypeVarT2], ExprType::STRING);
}

// -- Substitute with multiple bindings --

#[test]
fn substitute_multiple_typevars() {
    // Simulate resolving a return type that uses T1
    let ret_type = ExprType::list(ExprType::T1).unwrap();
    let mut bindings = HashMap::new();
    bindings.insert(TypeCode::TypeVarT1, ExprType::FLOAT);
    bindings.insert(TypeCode::TypeVarT2, ExprType::STRING); // unused but present
    assert_eq!(
        ret_type.substitute(&bindings).unwrap(),
        ExprType::list(ExprType::FLOAT).unwrap()
    );
}

#[test]
fn substitute_nested() {
    // list[list[T1]] with T1=int -> list[list[int]]
    let t = ExprType::list(ExprType::list(ExprType::T1).unwrap()).unwrap();
    let mut b = HashMap::new();
    b.insert(TypeCode::TypeVarT1, ExprType::INT);
    assert_eq!(
        t.substitute(&b).unwrap(),
        ExprType::list(ExprType::list(ExprType::INT).unwrap()).unwrap()
    );
}

#[test]
fn substitute_no_match_passthrough() {
    // T2 not in bindings -> stays as T2
    let mut b = HashMap::new();
    b.insert(TypeCode::TypeVarT1, ExprType::INT);
    assert_eq!(ExprType::T2.substitute(&b).unwrap(), ExprType::T2);
}

#[test]
fn substitute_in_union() {
    // T1 | string with T1=int -> int | string
    let t = ExprType::union(vec![ExprType::T1, ExprType::STRING]).unwrap();
    let mut b = HashMap::new();
    b.insert(TypeCode::TypeVarT1, ExprType::INT);
    let result = t.substitute(&b).unwrap();
    assert_eq!(
        result,
        ExprType::union(vec![ExprType::INT, ExprType::STRING]).unwrap()
    );
}

#[test]
fn substitute_in_unresolved() {
    // unresolved[T1] with T1=int -> unresolved[int]
    let t = ExprType::unresolved(ExprType::T1).unwrap();
    let mut b = HashMap::new();
    b.insert(TypeCode::TypeVarT1, ExprType::INT);
    assert_eq!(
        t.substitute(&b).unwrap(),
        ExprType::unresolved(ExprType::INT).unwrap()
    );
}

// -- Concrete vs concrete matching (no type vars) --

#[test]
fn match_concrete_same() {
    assert_eq!(
        ExprType::INT.match_type(&ExprType::INT),
        Some(HashMap::new())
    );
}

#[test]
fn match_concrete_different() {
    assert!(ExprType::INT.match_type(&ExprType::STRING).is_none());
}

#[test]
fn match_concrete_list_same() {
    assert_eq!(
        ExprType::list(ExprType::INT)
            .unwrap()
            .match_type(&ExprType::list(ExprType::INT).unwrap()),
        Some(HashMap::new())
    );
}

#[test]
fn match_concrete_list_different_elem() {
    assert!(ExprType::list(ExprType::INT)
        .unwrap()
        .match_type(&ExprType::list(ExprType::STRING).unwrap())
        .is_none());
}

#[test]
fn match_list_vs_nonlist() {
    assert!(ExprType::list(ExprType::INT)
        .unwrap()
        .match_type(&ExprType::INT)
        .is_none());
    assert!(ExprType::INT
        .match_type(&ExprType::list(ExprType::INT).unwrap())
        .is_none());
}

// -- Typevar in union matching --

#[test]
fn match_typevar_in_union_signature() {
    // Signature like T1 | string matched against int -> T1=int
    let sig = ExprType::union(vec![ExprType::T1, ExprType::STRING]).unwrap();
    let b = sig.match_type(&ExprType::INT).unwrap();
    assert_eq!(b[&TypeCode::TypeVarT1], ExprType::INT);
}

#[test]
fn match_typevar_in_union_matches_member() {
    // T1 | string matched against string -> empty bindings (string matches string directly)
    let sig = ExprType::union(vec![ExprType::T1, ExprType::STRING]).unwrap();
    // T1 matches string first in iteration, so we get T1=string
    let b = sig.match_type(&ExprType::STRING).unwrap();
    // Either T1 binds to string, or string matches string with no bindings — both valid
    assert!(b.is_empty() || b.get(&TypeCode::TypeVarT1) == Some(&ExprType::STRING));
}

// -- All four type variables --

#[test]
fn all_four_typevars_distinct() {
    assert_ne!(ExprType::T, ExprType::T1);
    assert_ne!(ExprType::T1, ExprType::T2);
    assert_ne!(ExprType::T2, ExprType::T3);
    assert!(ExprType::T.is_symbolic());
    assert!(ExprType::T1.is_symbolic());
    assert!(ExprType::T2.is_symbolic());
    assert!(ExprType::T3.is_symbolic());
}

#[test]
fn match_all_four_independently() {
    let b_t = ExprType::T.match_type(&ExprType::INT).unwrap();
    let b_t1 = ExprType::T1.match_type(&ExprType::FLOAT).unwrap();
    let b_t2 = ExprType::T2.match_type(&ExprType::STRING).unwrap();
    let b_t3 = ExprType::T3.match_type(&ExprType::BOOL).unwrap();
    assert_eq!(b_t[&TypeCode::TypeVarT], ExprType::INT);
    assert_eq!(b_t1[&TypeCode::TypeVarT1], ExprType::FLOAT);
    assert_eq!(b_t2[&TypeCode::TypeVarT2], ExprType::STRING);
    assert_eq!(b_t3[&TypeCode::TypeVarT3], ExprType::BOOL);
}

// ══════════════════════════════════════════════════════════════
// Signature type tests
// ══════════════════════════════════════════════════════════════

// -- Construction and display --

#[test]
fn sig_display_no_params() {
    let sig = ExprType::signature(vec![], ExprType::INT).unwrap();
    assert_eq!(sig.to_string(), "() -> int");
}

#[test]
fn sig_display_one_param() {
    let sig = ExprType::signature(vec![ExprType::STRING], ExprType::INT).unwrap();
    assert_eq!(sig.to_string(), "(string) -> int");
}

#[test]
fn sig_display_two_params() {
    let sig =
        ExprType::signature(vec![ExprType::STRING, ExprType::STRING], ExprType::BOOL).unwrap();
    assert_eq!(sig.to_string(), "(string, string) -> bool");
}

#[test]
fn sig_display_generic() {
    let sig = ExprType::signature(
        vec![ExprType::list(ExprType::T1).unwrap(), ExprType::INT],
        ExprType::T1,
    )
    .unwrap();
    assert_eq!(sig.to_string(), "(list[T1], int) -> T1");
}

#[test]
fn sig_display_contains() {
    let sig = ExprType::signature(
        vec![ExprType::list(ExprType::T1).unwrap(), ExprType::T1],
        ExprType::BOOL,
    )
    .unwrap();
    assert_eq!(sig.to_string(), "(list[T1], T1) -> bool");
}

// -- Parsing --

#[test]
fn sig_parse_no_params() {
    assert_eq!(
        p("() -> int"),
        ExprType::signature(vec![], ExprType::INT).unwrap()
    );
}

#[test]
fn sig_parse_one_param() {
    assert_eq!(
        p("(string) -> int"),
        ExprType::signature(vec![ExprType::STRING], ExprType::INT).unwrap()
    );
}

#[test]
fn sig_parse_two_params() {
    assert_eq!(
        p("(string, string) -> bool"),
        ExprType::signature(vec![ExprType::STRING, ExprType::STRING], ExprType::BOOL).unwrap()
    );
}

#[test]
fn sig_parse_generic() {
    assert_eq!(
        p("(list[T1], int) -> T1"),
        ExprType::signature(
            vec![ExprType::list(ExprType::T1).unwrap(), ExprType::INT],
            ExprType::T1
        )
        .unwrap()
    );
}

#[test]
fn sig_parse_contains() {
    assert_eq!(
        p("(list[T1], T1) -> bool"),
        ExprType::signature(
            vec![ExprType::list(ExprType::T1).unwrap(), ExprType::T1],
            ExprType::BOOL
        )
        .unwrap()
    );
}

#[test]
fn sig_parse_complex_return() {
    assert_eq!(
        p("(list[T1], list[T2]) -> list[T3]"),
        ExprType::signature(
            vec![
                ExprType::list(ExprType::T1).unwrap(),
                ExprType::list(ExprType::T2).unwrap()
            ],
            ExprType::list(ExprType::T3).unwrap()
        )
        .unwrap()
    );
}

// -- Roundtrip --

#[test]
fn sig_roundtrip() {
    for s in &[
        "() -> int",
        "(string) -> int",
        "(list[T1], int) -> T1",
        "(list[T1], T1) -> bool",
        "(T1, T2) -> bool",
        "(list[T1], list[T2]) -> list[T3]",
    ] {
        let t = p(s);
        assert_eq!(p(&t.to_string()), t, "roundtrip failed for {s}");
    }
}

// -- Accessors --

#[test]
fn sig_params_and_return() {
    let sig = ExprType::signature(vec![ExprType::STRING, ExprType::INT], ExprType::BOOL).unwrap();
    assert_eq!(sig.sig_params(), &[ExprType::STRING, ExprType::INT]);
    assert_eq!(sig.sig_return(), &ExprType::BOOL);
}

// -- match_call --

#[test]
fn match_call_concrete_exact() {
    // (string, string) -> bool matched with (string, string)
    let sig = p("(string, string) -> bool");
    let b = sig
        .match_call(&[ExprType::STRING, ExprType::STRING])
        .unwrap();
    assert!(b.is_empty());
}

#[test]
fn match_call_concrete_wrong_type() {
    let sig = p("(string, string) -> bool");
    assert!(sig.match_call(&[ExprType::STRING, ExprType::INT]).is_none());
}

#[test]
fn match_call_wrong_arity() {
    let sig = p("(string) -> int");
    assert!(sig
        .match_call(&[ExprType::STRING, ExprType::STRING])
        .is_none());
    assert!(sig.match_call(&[]).is_none());
}

#[test]
fn match_call_getitem() {
    // __getitem__(list[T1], int) -> T1
    let sig = p("(list[T1], int) -> T1");
    let b = sig
        .match_call(&[ExprType::list(ExprType::INT).unwrap(), ExprType::INT])
        .unwrap();
    assert_eq!(b[&TypeCode::TypeVarT1], ExprType::INT);
}

#[test]
fn match_call_contains_consistent() {
    // A (list[T1], T1)-shaped generic signature (the registered __contains__
    // uses (list[T1], T2); this exercises same-var binding consistency)
    let sig = p("(list[T1], T1) -> bool");
    let b = sig
        .match_call(&[ExprType::list(ExprType::INT).unwrap(), ExprType::INT])
        .unwrap();
    assert_eq!(b[&TypeCode::TypeVarT1], ExprType::INT);
}

#[test]
fn match_call_contains_conflict() {
    // A (list[T1], T1)-shaped signature with list[int] and string -> conflict
    // (note: the registered __contains__ uses (list[T1], T2), which accepts this)
    let sig = p("(list[T1], T1) -> bool");
    assert!(sig
        .match_call(&[ExprType::list(ExprType::INT).unwrap(), ExprType::STRING])
        .is_none());
}

#[test]
fn match_call_eq_any_types() {
    // __eq__(T1, T2) -> bool accepts any two types
    let sig = p("(T1, T2) -> bool");
    let b = sig.match_call(&[ExprType::INT, ExprType::STRING]).unwrap();
    assert_eq!(b[&TypeCode::TypeVarT1], ExprType::INT);
    assert_eq!(b[&TypeCode::TypeVarT2], ExprType::STRING);
}

// -- resolve_call --

#[test]
fn resolve_getitem_int() {
    let sig = p("(list[T1], int) -> T1");
    let ret = sig
        .resolve_call(&[ExprType::list(ExprType::INT).unwrap(), ExprType::INT])
        .unwrap()
        .unwrap();
    assert_eq!(ret, ExprType::INT);
}

#[test]
fn resolve_getitem_string() {
    let sig = p("(list[T1], int) -> T1");
    let ret = sig
        .resolve_call(&[ExprType::list(ExprType::STRING).unwrap(), ExprType::INT])
        .unwrap()
        .unwrap();
    assert_eq!(ret, ExprType::STRING);
}

#[test]
fn resolve_getitem_nested() {
    // list[list[int]][0] -> list[int]
    let sig = p("(list[T1], int) -> T1");
    let ret = sig
        .resolve_call(&[
            ExprType::list(ExprType::list(ExprType::INT).unwrap()).unwrap(),
            ExprType::INT,
        ])
        .unwrap()
        .unwrap();
    assert_eq!(ret, ExprType::list(ExprType::INT).unwrap());
}

#[test]
fn resolve_contains() {
    let sig = p("(list[T1], T1) -> bool");
    let ret = sig
        .resolve_call(&[ExprType::list(ExprType::INT).unwrap(), ExprType::INT])
        .unwrap()
        .unwrap();
    assert_eq!(ret, ExprType::BOOL);
}

#[test]
fn resolve_no_match_returns_none() {
    let sig = p("(list[T1], T1) -> bool");
    assert!(sig
        .resolve_call(&[ExprType::list(ExprType::INT).unwrap(), ExprType::STRING])
        .unwrap()
        .is_none());
}

#[test]
fn resolve_concrete_sig() {
    let sig = p("(string) -> int");
    assert_eq!(
        sig.resolve_call(&[ExprType::STRING]).unwrap().unwrap(),
        ExprType::INT
    );
}

#[test]
fn resolve_sorted() {
    // sorted(list[T1]) -> list[T1]
    let sig = p("(list[T1]) -> list[T1]");
    let ret = sig
        .resolve_call(&[ExprType::list(ExprType::STRING).unwrap()])
        .unwrap()
        .unwrap();
    assert_eq!(ret, ExprType::list(ExprType::STRING).unwrap());
}

#[test]
fn resolve_list_mul() {
    // list * int: (list[T1], int) -> list[T1]
    let sig = p("(list[T1], int) -> list[T1]");
    let ret = sig
        .resolve_call(&[ExprType::list(ExprType::FLOAT).unwrap(), ExprType::INT])
        .unwrap()
        .unwrap();
    assert_eq!(ret, ExprType::list(ExprType::FLOAT).unwrap());
}

// -- is_symbolic / is_concrete for signatures --

#[test]
fn sig_is_symbolic() {
    assert!(p("(list[T1], int) -> T1").is_symbolic());
    assert!(!p("(string, string) -> bool").is_symbolic());
}

#[test]
fn sig_not_concrete() {
    assert!(!p("(string) -> int").is_concrete());
    assert!(!p("(T1) -> T1").is_concrete());
}

// ══════════════════════════════════════════════════════════════
// TestExprValue — ported from Python test_types.py
// ══════════════════════════════════════════════════════════════

use openjd_expr::value::{ExprValue, Float64};
use openjd_expr::PathFormat;

#[test]
fn value_from_bool() {
    let val = ExprValue::Bool(true);
    assert_eq!(val.expr_type(), ExprType::BOOL);
    assert_eq!(val, ExprValue::Bool(true));
    assert!(!matches!(val, ExprValue::Null));
}

#[test]
fn value_from_int() {
    let val = ExprValue::Int(42);
    assert_eq!(val.expr_type(), ExprType::INT);
    assert_eq!(val, ExprValue::Int(42));
}

#[test]
fn value_from_float() {
    let val = ExprValue::Float(Float64::new(1.2345).unwrap());
    assert_eq!(val.expr_type(), ExprType::FLOAT);
}

#[test]
fn value_from_float_with_original_str() {
    let val = ExprValue::Float(Float64::with_str(3.5, "3.500".to_string()).unwrap());
    assert_eq!(val.to_display_string(), "3.500");
}

#[test]
fn value_from_string() {
    let val = ExprValue::String("hello".to_string());
    assert_eq!(val.expr_type(), ExprType::STRING);
    assert_eq!(val.to_display_string(), "hello");
}

#[test]
fn value_from_path() {
    let val = ExprValue::new_path("/tmp/test".to_string(), PathFormat::Posix);
    assert_eq!(val.expr_type(), ExprType::PATH);
    assert_eq!(val.to_display_string(), "/tmp/test");
}

#[test]
fn value_from_list() {
    let items = vec![ExprValue::Int(1), ExprValue::Int(2)];
    let val = ExprValue::make_list(items, ExprType::INT).unwrap();
    assert_eq!(val.expr_type().code(), TypeCode::List);
    assert_eq!(val.list_len(), Some(2));
}

#[test]
fn value_null() {
    let val = ExprValue::Null;
    assert!(matches!(val, ExprValue::Null));
    assert_eq!(val.expr_type().code(), TypeCode::NullType);
}

#[test]
fn value_to_string_bool() {
    assert_eq!(ExprValue::Bool(true).to_display_string(), "true");
    assert_eq!(ExprValue::Bool(false).to_display_string(), "false");
}

#[test]
fn value_to_string_int() {
    assert_eq!(ExprValue::Int(42).to_display_string(), "42");
    assert_eq!(ExprValue::Int(-5).to_display_string(), "-5");
}

#[test]
fn value_to_string_float() {
    assert_eq!(
        ExprValue::Float(Float64::new(1.2345).unwrap()).to_display_string(),
        "1.2345"
    );
}

#[test]
fn value_to_string_null() {
    assert_eq!(ExprValue::Null.to_display_string(), "null");
}

#[test]
fn value_equality() {
    assert_eq!(ExprValue::Int(5), ExprValue::Int(5));
    assert_ne!(ExprValue::Int(5), ExprValue::Int(6));
    assert_ne!(ExprValue::Int(5), ExprValue::String("5".to_string()));
}

#[test]
fn value_direct_construction() {
    assert_eq!(ExprValue::from(42i64).expr_type(), ExprType::INT);
    assert_eq!(
        ExprValue::Float(Float64::new(1.2345).unwrap()).expr_type(),
        ExprType::FLOAT
    );
    assert_eq!(ExprValue::from("hello").expr_type(), ExprType::STRING);
    assert_eq!(ExprValue::from(true).expr_type(), ExprType::BOOL);
    assert!(matches!(ExprValue::Null, ExprValue::Null));
}

#[test]
fn value_list_empty() {
    let val = ExprValue::make_list(vec![], ExprType::NULLTYPE).unwrap();
    assert_eq!(val.list_len(), Some(0));
}

#[test]
fn value_list_int_float_mix() {
    let items = vec![
        ExprValue::Int(1),
        ExprValue::Float(Float64::new(2.0).unwrap()),
        ExprValue::Int(3),
    ];
    let val = ExprValue::make_list(items, ExprType::FLOAT).unwrap();
    assert_eq!(val.expr_type(), ExprType::list(ExprType::FLOAT).unwrap());
}

#[test]
fn value_list_nested() {
    let inner1 =
        ExprValue::make_list(vec![ExprValue::Int(1), ExprValue::Int(2)], ExprType::INT).unwrap();
    let inner2 =
        ExprValue::make_list(vec![ExprValue::Int(3), ExprValue::Int(4)], ExprType::INT).unwrap();
    let val =
        ExprValue::make_list(vec![inner1, inner2], ExprType::list(ExprType::INT).unwrap()).unwrap();
    assert_eq!(
        val.expr_type(),
        ExprType::list(ExprType::list(ExprType::INT).unwrap()).unwrap()
    );
}

#[test]
fn value_list_path_string_mix() {
    let items = vec![
        ExprValue::new_path("/a".to_string(), PathFormat::Posix),
        ExprValue::String("b".to_string()),
    ];
    let val = ExprValue::make_list(items, ExprType::STRING).unwrap();
    assert_eq!(val.expr_type(), ExprType::list(ExprType::STRING).unwrap());
}

#[test]
fn value_type_coercion_str_to_int() {
    let val = ExprValue::from_str_coerce("42", &ExprType::INT, PathFormat::Posix).unwrap();
    assert_eq!(val, ExprValue::Int(42));
}

#[test]
fn value_type_coercion_str_to_float() {
    let val = ExprValue::from_str_coerce("1.2345", &ExprType::FLOAT, PathFormat::Posix).unwrap();
    assert_eq!(val.expr_type(), ExprType::FLOAT);
}

#[test]
fn value_type_coercion_str_to_bool() {
    let val_true = ExprValue::from_str_coerce("true", &ExprType::BOOL, PathFormat::Posix).unwrap();
    assert_eq!(val_true, ExprValue::Bool(true));
    let val_false =
        ExprValue::from_str_coerce("false", &ExprType::BOOL, PathFormat::Posix).unwrap();
    assert_eq!(val_false, ExprValue::Bool(false));
}

#[test]
fn value_type_coercion_str_to_path() {
    let val = ExprValue::from_str_coerce("/tmp", &ExprType::PATH, PathFormat::Posix).unwrap();
    assert_eq!(val.expr_type(), ExprType::PATH);
}

// ── ExprValue + unresolved ──

#[test]
fn value_unresolved_creation() {
    let v = ExprValue::unresolved(ExprType::INT);
    assert_eq!(v.expr_type(), p("unresolved[int]"));
    assert_eq!(v.expr_type().code(), TypeCode::Unresolved);
}

#[test]
fn value_unresolved_from_list_string_type() {
    let v = ExprValue::unresolved(ExprType::list(ExprType::STRING).unwrap());
    assert_eq!(v.expr_type(), p("unresolved[list[string]]"));
}

#[test]
fn value_unresolved_equality() {
    assert_eq!(
        ExprValue::unresolved(ExprType::INT),
        ExprValue::unresolved(ExprType::INT)
    );
    assert_ne!(
        ExprValue::unresolved(ExprType::INT),
        ExprValue::unresolved(ExprType::FLOAT)
    );
    assert_ne!(ExprValue::unresolved(ExprType::INT), ExprValue::Null);
}

#[test]
fn value_unresolved_is_unresolved() {
    assert!(ExprValue::unresolved(ExprType::INT).is_unresolved());
    assert!(!ExprValue::Int(42).is_unresolved());
}

#[test]
fn parse_deeply_nested_type_rejected() {
    // 10 levels of nesting should fail — limit is 10
    let mut s = "int".to_string();
    for _ in 0..11 {
        s = format!("list[{s}]");
    }
    let err = ExprType::parse(&s).unwrap_err();
    assert!(err.contains("nesting"), "got: {err}");
}

#[test]
fn parse_nesting_at_limit_ok() {
    // 10 levels should succeed
    let mut s = "int".to_string();
    for _ in 0..10 {
        s = format!("list[{s}]");
    }
    assert!(ExprType::parse(&s).is_ok());
}

// ══════════════════════════════════════════════════════════════
// satisfies — directional, unlike match_type
// ══════════════════════════════════════════════════════════════

fn t(s: &str) -> ExprType {
    ExprType::parse(s).unwrap()
}

/// The relation is directional: that is the whole point of having it
/// alongside `match_type`, which is a symmetric unification test.
#[test]
fn satisfies_is_directional_where_match_type_is_symmetric() {
    assert!(t("int").satisfies(&t("any")));
    assert!(!t("any").satisfies(&t("int")));
    // match_type reports both directions as a match, which is why it is
    // the wrong tool for deciding whether a value needs coercion.
    assert!(t("int").match_type(&t("any")).is_some());
    assert!(t("any").match_type(&t("int")).is_some());
}

#[test]
fn satisfies_union_target_needs_only_one_member() {
    assert!(t("int").satisfies(&t("int | string")));
    assert!(t("string").satisfies(&t("int | string")));
    assert!(t("nulltype").satisfies(&t("int?")));
    assert!(!t("bool").satisfies(&t("int | string")));
}

#[test]
fn satisfies_union_source_needs_every_member() {
    // Either possibility could be the runtime type, so both must be
    // acceptable.
    assert!(t("int | string").satisfies(&t("int | string")));
    assert!(t("int | string").satisfies(&t("any")));
    assert!(!t("int | string").satisfies(&t("int")));
}

#[test]
fn satisfies_list_is_covariant_in_its_element() {
    assert!(t("list[int]").satisfies(&t("list[any]")));
    assert!(t("list[int]").satisfies(&t("list[int | string]")));
    assert!(!t("list[int]").satisfies(&t("list[float]")));
    assert!(!t("list[any]").satisfies(&t("list[int]")));
    assert!(t("list[list[int]]").satisfies(&t("list[list[any]]")));
}

/// None of these denote a set of runtime values, so nothing satisfies them.
#[test]
fn satisfies_rejects_targets_that_are_not_value_sets() {
    for target in ["T", "T1", "T2", "T3", "noreturn", "unresolved[int]"] {
        let target = t(target);
        for source in ["int", "string", "list[int]", "any"] {
            assert!(!t(source).satisfies(&target), "{source} -> {target}");
        }
    }
    // A list parameterized by one of them is likewise unusable, which the
    // element-wise rule reports rather than the top-level check.
    assert!(!t("list[int]").satisfies(&t("list[T1]")));
}

/// An unresolved source delegates to its constraint, since that constraint
/// is what the resolved value's type will be.
#[test]
fn satisfies_unresolved_source_delegates_to_constraint() {
    assert!(t("unresolved[int]").satisfies(&t("int | string")));
    assert!(!t("unresolved[int]").satisfies(&t("string")));
}

/// A source of unknown type is not *known* to belong to any narrower target.
#[test]
fn satisfies_unknown_source_does_not_satisfy_narrower_target() {
    assert!(!t("any").satisfies(&t("int")));
    assert!(!t("T1").satisfies(&t("int")));
    assert!(t("any").satisfies(&t("any")));
}
