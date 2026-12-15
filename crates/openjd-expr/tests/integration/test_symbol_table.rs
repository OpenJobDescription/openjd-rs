#![allow(clippy::approx_constant)]
// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Tests ported from Python test_symbol_table.py

use openjd_expr::value::Float64;
use openjd_expr::{ExprType, ExprValue, ExpressionError, PathFormat, SymbolTable};

// ══════════════════════════════════════════════════════════════
// TestSymbolTable
// ══════════════════════════════════════════════════════════════

#[test]
fn construct_empty() {
    let st = SymbolTable::new();
    assert!(!st.contains("Param"));
}

#[test]
fn construct_from_pairs() {
    let st = SymbolTable::from_pairs(vec![
        ("Param.Frame", ExprValue::Int(42)),
        ("Param.Name", ExprValue::String("test".into())),
    ])
    .unwrap();
    assert!(st.contains("Param"));
    assert_eq!(st.get_value("Param.Frame"), Some(&ExprValue::Int(42)));
    assert_eq!(
        st.get_value("Param.Name"),
        Some(&ExprValue::String("test".into()))
    );
}

#[test]
fn construct_with_path() {
    let st = SymbolTable::from_pairs(vec![(
        "Param.InputFile",
        ExprValue::new_path("/projects/render.exr", PathFormat::Posix),
    )])
    .unwrap();
    assert_eq!(
        st.get_value("Param.InputFile").unwrap().to_display_string(),
        "/projects/render.exr"
    );
}

#[test]
fn construct_nested_subtable() {
    let mut inner = SymbolTable::new();
    inner.set("Frame", ExprValue::Int(100)).unwrap();
    inner
        .set("Name", ExprValue::String("nested".into()))
        .unwrap();
    let mut st = SymbolTable::new();
    st.set_table("Param", inner);
    assert_eq!(st.get_value("Param.Frame"), Some(&ExprValue::Int(100)));
    assert_eq!(
        st.get_value("Param.Name"),
        Some(&ExprValue::String("nested".into()))
    );
}

#[test]
fn construct_from_clone() {
    let original = SymbolTable::from_pairs(vec![("Param.Frame", ExprValue::Int(42))]).unwrap();
    let copy = original.clone();
    assert_eq!(copy.get_value("Param.Frame"), Some(&ExprValue::Int(42)));
}

#[test]
fn set_dotted_path() {
    let mut st = SymbolTable::new();
    st.set("Task.Param.Index", ExprValue::Int(5)).unwrap();
    assert!(st.get_table("Task").is_some());
    assert!(st.get_table("Task").unwrap().get_table("Param").is_some());
    assert_eq!(st.get_value("Task.Param.Index"), Some(&ExprValue::Int(5)));
}

#[test]
fn set_creates_intermediate_tables() {
    let mut st = SymbolTable::new();
    st.set("A.B.C.D", ExprValue::String("deep".into())).unwrap();
    assert!(st.get_table("A").is_some());
    assert!(st.get_table("A").unwrap().get_table("B").is_some());
    assert_eq!(
        st.get_value("A.B.C.D"),
        Some(&ExprValue::String("deep".into()))
    );
}

#[test]
fn set_various_types() {
    let mut st = SymbolTable::new();
    st.set("b", ExprValue::Bool(true)).unwrap();
    st.set("i", ExprValue::Int(42)).unwrap();
    st.set("f", ExprValue::Float(Float64::new(1.2345).unwrap()))
        .unwrap();
    st.set("s", ExprValue::String("hello".into())).unwrap();
    st.set("n", ExprValue::Null).unwrap();
    assert!(matches!(st.get_value("b"), Some(ExprValue::Bool(true))));
    assert!(matches!(st.get_value("i"), Some(ExprValue::Int(42))));
    assert!(matches!(st.get_value("f"), Some(ExprValue::Float(_))));
    assert!(matches!(st.get_value("s"), Some(ExprValue::String(_))));
    assert!(matches!(st.get_value("n"), Some(ExprValue::Null)));
}

#[test]
fn set_expr_value_passthrough() {
    let mut st = SymbolTable::new();
    st.set("Test", ExprValue::Int(999)).unwrap();
    assert_eq!(st.get_value("Test"), Some(&ExprValue::Int(999)));
}

#[test]
fn get_existing() {
    let st = SymbolTable::from_pairs(vec![("Param.X", ExprValue::Int(1))]).unwrap();
    assert!(st.get("Param").is_some());
    assert!(st.get("Missing").is_none());
}

// ══════════════════════════════════════════════════════════════
// TestDottedPathLookup
// ══════════════════════════════════════════════════════════════

#[test]
fn getitem_dotted() {
    let st = SymbolTable::from_pairs(vec![("Param.X", ExprValue::Int(42))]).unwrap();
    assert_eq!(st.get_value("Param.X"), Some(&ExprValue::Int(42)));
}

#[test]
fn getitem_dotted_deep() {
    let st = SymbolTable::from_pairs(vec![("A.B.C", ExprValue::String("hello".into()))]).unwrap();
    assert_eq!(
        st.get_value("A.B.C"),
        Some(&ExprValue::String("hello".into()))
    );
}

#[test]
fn getitem_dotted_missing() {
    let st = SymbolTable::from_pairs(vec![("Param.X", ExprValue::Int(42))]).unwrap();
    assert!(st.get_value("Param.Y").is_none());
}

#[test]
fn contains_dotted() {
    let st = SymbolTable::from_pairs(vec![
        ("Param.X", ExprValue::Int(42)),
        ("Param.Y", ExprValue::String("hi".into())),
    ])
    .unwrap();
    assert!(st.contains("Param.X"));
    assert!(st.contains("Param.Y"));
    assert!(!st.contains("Param.Z"));
}

#[test]
fn get_dotted() {
    let st = SymbolTable::from_pairs(vec![("Param.X", ExprValue::Int(42))]).unwrap();
    assert!(st.get("Param.X").is_some());
    assert!(st.get("Param.Y").is_none());
}

#[test]
fn simple_key_works() {
    let st = SymbolTable::from_pairs(vec![("X", ExprValue::Int(42))]).unwrap();
    assert!(st.contains("X"));
    assert_eq!(st.get_value("X"), Some(&ExprValue::Int(42)));
}

#[test]
fn get_returns_subtable() {
    let st = SymbolTable::from_pairs(vec![
        ("Param.X", ExprValue::Int(42)),
        ("Param.Y", ExprValue::String("hi".into())),
    ])
    .unwrap();
    assert!(st.get_table("Param").is_some());
}

#[test]
fn contains_namespace() {
    let st = SymbolTable::from_pairs(vec![("Param.X", ExprValue::Int(42))]).unwrap();
    assert!(st.contains("Param"));
    assert!(st.contains("Param.X"));
    assert!(!st.contains("Other"));
}

// ══════════════════════════════════════════════════════════════
// Integration: SymbolTable with ParsedExpression::evaluate
// ══════════════════════════════════════════════════════════════

#[test]
fn eval_with_symtab() {
    let st = SymbolTable::from_pairs(vec![
        ("Param.Frame", ExprValue::Int(42)),
        ("Param.Name", ExprValue::String("test".into())),
    ])
    .unwrap();
    let r = openjd_expr::ParsedExpression::new("Param.Frame + 1")
        .and_then(|p| p.evaluate(&st))
        .unwrap();
    assert_eq!(r.to_display_string(), "43");
}

#[test]
fn eval_with_path() {
    let st = SymbolTable::from_pairs(vec![(
        "P",
        ExprValue::new_path("/a/b/file.txt", PathFormat::Posix),
    )])
    .unwrap();
    let parsed = openjd_expr::ParsedExpression::new("P.name").unwrap();
    let symtabs = [&st];
    let r = parsed
        .with_path_format(PathFormat::Posix)
        .evaluate(&symtabs)
        .unwrap();
    assert_eq!(r.to_display_string(), "file.txt");
}

#[test]
fn eval_with_list() {
    let st = SymbolTable::from_pairs(vec![(
        "Items",
        ExprValue::make_list(
            vec![ExprValue::Int(10), ExprValue::Int(20)],
            openjd_expr::ExprType::INT,
        )
        .unwrap(),
    )])
    .unwrap();
    let r = openjd_expr::ParsedExpression::new("Items[0] + Items[1]")
        .and_then(|p| p.evaluate(&st))
        .unwrap();
    assert_eq!(r.to_display_string(), "30");
}

// ══════════════════════════════════════════════════════════════
// Generic set() with Into<ExprValue> (B)
// ══════════════════════════════════════════════════════════════

#[test]
fn set_i32() {
    let mut st = SymbolTable::new();
    st.set("X", 42).unwrap();
    assert_eq!(st.get_value("X"), Some(&ExprValue::Int(42)));
}

#[test]
fn set_i64() {
    let mut st = SymbolTable::new();
    st.set("X", 42_i64).unwrap();
    assert_eq!(st.get_value("X"), Some(&ExprValue::Int(42)));
}

#[test]
fn set_f64() {
    let mut st = SymbolTable::new();
    st.set("X", ExprValue::Float(Float64::new(1.2345).unwrap()))
        .unwrap();
    assert!(matches!(st.get_value("X"), Some(ExprValue::Float(_))));
}

#[test]
fn set_bool() {
    let mut st = SymbolTable::new();
    st.set("X", true).unwrap();
    assert_eq!(st.get_value("X"), Some(&ExprValue::Bool(true)));
}

#[test]
fn set_str_ref() {
    let mut st = SymbolTable::new();
    st.set("X", "hello").unwrap();
    assert_eq!(st.get_value("X"), Some(&ExprValue::String("hello".into())));
}

#[test]
fn set_string_owned() {
    let mut st = SymbolTable::new();
    st.set("X", String::from("hello")).unwrap();
    assert_eq!(st.get_value("X"), Some(&ExprValue::String("hello".into())));
}

#[test]
fn set_expr_value_still_works() {
    let mut st = SymbolTable::new();
    st.set("X", ExprValue::Int(42)).unwrap();
    assert_eq!(st.get_value("X"), Some(&ExprValue::Int(42)));
}

#[test]
fn set_dotted_generic() {
    let mut st = SymbolTable::new();
    st.set("Param.Frame", 42).unwrap();
    st.set("Param.Name", "test").unwrap();
    assert_eq!(st.get_value("Param.Frame"), Some(&ExprValue::Int(42)));
    assert_eq!(
        st.get_value("Param.Name"),
        Some(&ExprValue::String("test".into()))
    );
}

// ══════════════════════════════════════════════════════════════
// From<ExprType> auto-wraps as unresolved (C)
// ══════════════════════════════════════════════════════════════

#[test]
fn set_expr_type_becomes_unresolved() {
    let mut st = SymbolTable::new();
    st.set("X", openjd_expr::ExprType::INT).unwrap();
    assert!(matches!(st.get_value("X"), Some(ExprValue::Unresolved(_))));
}

#[test]
fn set_expr_type_path_unresolved() {
    let mut st = SymbolTable::new();
    st.set("Session.Dir", openjd_expr::ExprType::PATH).unwrap();
    let val = st.get_value("Session.Dir").unwrap();
    assert!(val.is_unresolved());
    assert_eq!(val.expr_type().to_string(), "unresolved[path]");
}

// ══════════════════════════════════════════════════════════════
// symtab! macro (D)
// ══════════════════════════════════════════════════════════════

#[test]
fn symtab_macro_basic() {
    let st = openjd_expr::symtab! {
        "Param.Frame" => 42,
        "Param.Name" => "test",
    };
    assert_eq!(st.get_value("Param.Frame"), Some(&ExprValue::Int(42)));
    assert_eq!(
        st.get_value("Param.Name"),
        Some(&ExprValue::String("test".into()))
    );
}

#[test]
fn symtab_macro_mixed_types() {
    let st = openjd_expr::symtab! {
        "i" => 1,
        "f" => ExprValue::Float(Float64::new(2.5).unwrap()),
        "b" => true,
        "s" => "hi",
        "u" => openjd_expr::ExprType::STRING,
    };
    assert!(matches!(st.get_value("i"), Some(ExprValue::Int(1))));
    assert!(matches!(st.get_value("f"), Some(ExprValue::Float(_))));
    assert!(matches!(st.get_value("b"), Some(ExprValue::Bool(true))));
    assert!(matches!(st.get_value("s"), Some(ExprValue::String(_))));
    assert!(matches!(st.get_value("u"), Some(ExprValue::Unresolved(_))));
}

#[test]
fn symtab_macro_empty() {
    let st = openjd_expr::symtab! {};
    assert!(!st.contains("anything"));
}

#[test]
fn symtab_macro_trailing_comma() {
    let st = openjd_expr::symtab! {
        "X" => 1,
    };
    assert_eq!(st.get_value("X"), Some(&ExprValue::Int(1)));
}

#[test]
fn symtab_macro_eval() {
    let st = openjd_expr::symtab! {
        "Param.X" => 10,
        "Param.Y" => 20,
    };
    let r = openjd_expr::ParsedExpression::new("Param.X + Param.Y")
        .and_then(|p| p.evaluate(&st))
        .unwrap();
    assert_eq!(r.to_display_string(), "30");
}

// ══════════════════════════════════════════════════════════════
// FromIterator (E)
// ══════════════════════════════════════════════════════════════

#[test]
fn from_iterator() {
    let st: SymbolTable = [
        ("Param.Frame", ExprValue::from(42)),
        ("Param.Name", ExprValue::from("test")),
    ]
    .into_iter()
    .collect();
    assert_eq!(st.get_value("Param.Frame"), Some(&ExprValue::Int(42)));
    assert_eq!(
        st.get_value("Param.Name"),
        Some(&ExprValue::String("test".into()))
    );
}

#[test]
fn from_iterator_empty() {
    let st: SymbolTable = std::iter::empty::<(&str, ExprValue)>().collect();
    assert!(!st.contains("anything"));
}

#[test]
fn from_iterator_vec() {
    let pairs = vec![("A", ExprValue::Int(1)), ("B", ExprValue::Int(2))];
    let st: SymbolTable = pairs.into_iter().collect();
    assert_eq!(st.get_value("A"), Some(&ExprValue::Int(1)));
    assert_eq!(st.get_value("B"), Some(&ExprValue::Int(2)));
}

// ══════════════════════════════════════════════════════════════
// Error cases (SymbolTableError)
// ══════════════════════════════════════════════════════════════

#[test]
fn set_conflict_scalar_then_dotted() {
    // Setting "A.B" as scalar, then "A.B.C" should fail because "A.B" is not a table
    let mut st = SymbolTable::new();
    st.set("A.B", 42).unwrap();
    let err = st.set("A.B.C", "deep").unwrap_err();
    assert!(err.to_string().contains("is not a table"));
}

#[test]
fn set_overwrite_value() {
    let mut st = SymbolTable::new();
    st.set("X", 1).unwrap();
    st.set("X", 2).unwrap();
    assert_eq!(st.get_value("X"), Some(&ExprValue::Int(2)));
}

// ══════════════════════════════════════════════════════════════
// API coverage: keys, all_paths, get_string, set_string
// ══════════════════════════════════════════════════════════════

#[test]
fn keys_returns_top_level() {
    let st = SymbolTable::from_pairs(vec![
        ("Param.X", ExprValue::Int(1)),
        ("Task.Y", ExprValue::Int(2)),
    ])
    .unwrap();
    let mut keys: Vec<&str> = st.keys().collect();
    keys.sort();
    assert_eq!(keys, vec!["Param", "Task"]);
}

#[test]
fn all_paths_collects_leaves() {
    let st = SymbolTable::from_pairs(vec![
        ("Param.X", ExprValue::Int(1)),
        ("Param.Y", ExprValue::Int(2)),
        ("Task.Name", ExprValue::String("t".into())),
    ])
    .unwrap();
    let mut paths = st.all_paths("");
    paths.sort();
    assert_eq!(paths, vec!["Param.X", "Param.Y", "Task.Name"]);
}

#[test]
fn get_string_returns_str() {
    let mut st = SymbolTable::new();
    st.set("X", "hello").unwrap();
    assert_eq!(st.get_string("X"), Some("hello"));
    assert_eq!(st.get_string("Missing"), None);
}

#[test]
fn get_string_returns_path_value() {
    let mut st = SymbolTable::new();
    st.set("P", ExprValue::new_path("/a/b", PathFormat::Posix))
        .unwrap();
    assert_eq!(st.get_string("P"), Some("/a/b"));
}

#[test]
fn set_string_convenience() {
    let mut st = SymbolTable::new();
    st.set_string("Param.Name", "test").unwrap();
    assert_eq!(
        st.get_value("Param.Name"),
        Some(&ExprValue::String("test".into()))
    );
}

#[test]
fn set_value_over_existing_table_errors() {
    let mut st = SymbolTable::new();
    st.set("A.B.C", ExprValue::Int(1)).unwrap();
    // A.B is a table containing C. Setting A.B to a scalar should error.
    let err = st.set("A.B", ExprValue::Int(2)).unwrap_err();
    assert!(
        err.to_string().contains("A.B"),
        "Error should mention the conflicting path: {err}"
    );
}

// ══════════════════════════════════════════════════════════════
// SerializedSymbolTable round-trip
// ══════════════════════════════════════════════════════════════

fn round_trip(symtab: &SymbolTable, path_format: PathFormat) -> SymbolTable {
    let json = serde_json::to_string(symtab).unwrap();
    let serialized: openjd_expr::SerializedSymbolTable = serde_json::from_str(&json).unwrap();
    serialized.to_symtab(path_format).unwrap()
}

#[test]
fn round_trip_int() {
    let mut st = SymbolTable::new();
    st.set("x", ExprValue::Int(42)).unwrap();
    let rt = round_trip(&st, PathFormat::Posix);
    assert_eq!(rt.get_value("x"), Some(&ExprValue::Int(42)));
}

#[test]
fn round_trip_float() {
    let mut st = SymbolTable::new();
    st.set("x", ExprValue::Float(Float64::new(3.14).unwrap()))
        .unwrap();
    let rt = round_trip(&st, PathFormat::Posix);
    assert!(matches!(rt.get_value("x"), Some(ExprValue::Float(f)) if f.value() == 3.14));
}

#[test]
fn round_trip_string() {
    let mut st = SymbolTable::new();
    st.set("x", ExprValue::String("hello".into())).unwrap();
    let rt = round_trip(&st, PathFormat::Posix);
    assert_eq!(rt.get_value("x"), Some(&ExprValue::String("hello".into())));
}

#[test]
fn round_trip_bool() {
    let mut st = SymbolTable::new();
    st.set("x", ExprValue::Bool(true)).unwrap();
    let rt = round_trip(&st, PathFormat::Posix);
    assert_eq!(rt.get_value("x"), Some(&ExprValue::Bool(true)));
}

#[test]
fn round_trip_null() {
    let mut st = SymbolTable::new();
    st.set("x", ExprValue::Null).unwrap();
    let rt = round_trip(&st, PathFormat::Posix);
    assert_eq!(rt.get_value("x"), Some(&ExprValue::Null));
}

#[test]
fn round_trip_path_posix() {
    let mut st = SymbolTable::new();
    st.set("x", ExprValue::new_path("/tmp/out", PathFormat::Posix))
        .unwrap();
    let rt = round_trip(&st, PathFormat::Posix);
    assert_eq!(
        rt.get_value("x"),
        Some(&ExprValue::new_path("/tmp/out", PathFormat::Posix))
    );
}

#[test]
fn round_trip_path_windows() {
    let mut st = SymbolTable::new();
    st.set("x", ExprValue::new_path("C:\\out", PathFormat::Windows))
        .unwrap();
    // Deserialize with a different format — the value is preserved but format comes from the receiver
    let rt = round_trip(&st, PathFormat::Windows);
    assert_eq!(
        rt.get_value("x"),
        Some(&ExprValue::new_path("C:\\out", PathFormat::Windows))
    );
}

#[test]
fn round_trip_path_format_changes_on_deserialize() {
    let mut st = SymbolTable::new();
    st.set("x", ExprValue::new_path("/tmp/out", PathFormat::Posix))
        .unwrap();
    // Deserialize with Windows format — path separators are normalized to the receiver's format
    let rt = round_trip(&st, PathFormat::Windows);
    let v = rt.get_value("x").unwrap();
    assert_eq!(v.to_display_string(), "\\tmp\\out");
    assert_eq!(v.expr_type().to_string(), "path");
}

#[test]
fn round_trip_list_int() {
    let mut st = SymbolTable::new();
    st.set(
        "x",
        ExprValue::make_list(vec![ExprValue::Int(1), ExprValue::Int(2)], ExprType::INT).unwrap(),
    )
    .unwrap();
    let rt = round_trip(&st, PathFormat::Posix);
    let v = rt.get_value("x").unwrap();
    assert_eq!(v.list_len(), Some(2));
}

#[test]
fn round_trip_list_string() {
    let mut st = SymbolTable::new();
    st.set(
        "x",
        ExprValue::make_list(
            vec![ExprValue::from("a"), ExprValue::from("b")],
            ExprType::STRING,
        )
        .unwrap(),
    )
    .unwrap();
    let rt = round_trip(&st, PathFormat::Posix);
    let v = rt.get_value("x").unwrap();
    assert_eq!(v.list_len(), Some(2));
    assert_eq!(v.expr_type().to_string(), "list[string]");
}

#[test]
fn round_trip_list_list() {
    let inner1 =
        ExprValue::make_list(vec![ExprValue::Int(1), ExprValue::Int(2)], ExprType::INT).unwrap();
    let inner2 = ExprValue::make_list(vec![ExprValue::Int(3)], ExprType::INT).unwrap();
    let outer =
        ExprValue::make_list(vec![inner1, inner2], ExprType::list(ExprType::INT).unwrap()).unwrap();
    let mut st = SymbolTable::new();
    st.set("x", outer).unwrap();
    let rt = round_trip(&st, PathFormat::Posix);
    let v = rt.get_value("x").unwrap();
    assert_eq!(v.expr_type().to_string(), "list[list[int]]");
    assert_eq!(v.list_len(), Some(2));
}

#[test]
fn round_trip_dotted_paths() {
    let mut st = SymbolTable::new();
    st.set("Param.Frame", ExprValue::Int(42)).unwrap();
    st.set("Param.Name", ExprValue::from("shot_01")).unwrap();
    let rt = round_trip(&st, PathFormat::Posix);
    assert_eq!(rt.get_value("Param.Frame"), Some(&ExprValue::Int(42)));
    assert_eq!(
        rt.get_value("Param.Name"),
        Some(&ExprValue::String("shot_01".into()))
    );
}

#[test]
fn round_trip_skips_unresolved() {
    let mut st = SymbolTable::new();
    st.set("x", ExprValue::Int(1)).unwrap();
    st.set("y", ExprValue::unresolved(ExprType::STRING))
        .unwrap();
    let rt = round_trip(&st, PathFormat::Posix);
    assert_eq!(rt.get_value("x"), Some(&ExprValue::Int(1)));
    // Unresolved values are skipped during serialization
    assert_eq!(rt.get_value("y"), None);
}

#[test]
fn round_trip_empty_list() {
    let mut st = SymbolTable::new();
    st.set("x", ExprValue::make_list(vec![], ExprType::INT).unwrap())
        .unwrap();
    let rt = round_trip(&st, PathFormat::Posix);
    let v = rt.get_value("x").unwrap();
    assert_eq!(v.list_len(), Some(0));
}

// ══════════════════════════════════════════════════════════════
// Serialization determinism (issue #243)
// ══════════════════════════════════════════════════════════════

#[test]
fn serialize_emits_entries_in_sorted_path_order() {
    // Insert in non-sorted order to make ordering by insertion visible.
    let mut st = SymbolTable::new();
    st.set("Task.Param.Frame", ExprValue::Int(7)).unwrap();
    st.set("Param.B", ExprValue::Int(2)).unwrap();
    st.set("Session.WorkingDirectory", ExprValue::from("/tmp"))
        .unwrap();
    st.set("Param.A", ExprValue::Int(1)).unwrap();
    let json: serde_json::Value = serde_json::to_value(&st).unwrap();
    let names: Vec<&str> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e.get("name").unwrap().as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "Param.A",
            "Param.B",
            "Session.WorkingDirectory",
            "Task.Param.Frame"
        ]
    );
}

#[test]
fn serialize_is_byte_identical_across_instances() {
    // Two independently-built tables with the same contents must produce
    // identical bytes, regardless of HashMap iteration order or insertion
    // order. This is what content-addressing of resolvedSymTab relies on.
    let build = |reversed: bool| {
        let mut pairs = vec![
            ("Param.Frame", ExprValue::Int(42)),
            ("Param.Name", ExprValue::from("shot_01")),
            ("Session.HasPathMappingRules", ExprValue::from("false")),
            ("Task.Param.Chunk", ExprValue::Int(3)),
        ];
        if reversed {
            pairs.reverse();
        }
        SymbolTable::from_pairs(pairs).unwrap()
    };
    let a = serde_json::to_string(&build(false)).unwrap();
    let b = serde_json::to_string(&build(true)).unwrap();
    assert_eq!(a, b);
}

#[test]
fn all_paths_returns_sorted_order() {
    let mut st = SymbolTable::new();
    st.set("Z", ExprValue::Int(1)).unwrap();
    st.set("A.Y", ExprValue::Int(2)).unwrap();
    st.set("A.X", ExprValue::Int(3)).unwrap();
    st.set("M", ExprValue::Int(4)).unwrap();
    assert_eq!(st.all_paths(""), vec!["A.X", "A.Y", "M", "Z"]);
}

// ── Refactor coverage: all_paths return value, from_pairs IntoIterator ──

#[test]
fn all_paths_returns_owned_vec() {
    let st = SymbolTable::from_pairs(vec![
        ("Param.X", ExprValue::Int(1)),
        ("Param.Y", ExprValue::Int(2)),
    ])
    .unwrap();
    // Consume the returned Vec directly (no out-param plumbing).
    let mut paths = st.all_paths("");
    paths.sort();
    assert_eq!(paths, vec!["Param.X", "Param.Y"]);
}

#[test]
fn all_paths_with_prefix() {
    let st = SymbolTable::from_pairs(vec![("A", ExprValue::Int(1))]).unwrap();
    assert_eq!(st.all_paths("Task"), vec!["Task.A"]);
}

#[test]
fn all_paths_empty_table() {
    let st = SymbolTable::new();
    assert!(st.all_paths("").is_empty());
}

#[test]
fn from_pairs_accepts_array() {
    // Arrays implement IntoIterator, so no `vec!` macro needed.
    let st = SymbolTable::from_pairs([("X", ExprValue::Int(1)), ("Y", ExprValue::Int(2))]).unwrap();
    assert_eq!(st.get_value("X"), Some(&ExprValue::Int(1)));
    assert_eq!(st.get_value("Y"), Some(&ExprValue::Int(2)));
}

#[test]
fn from_pairs_accepts_iterator_chain() {
    // Any IntoIterator — e.g., map() — works directly, no collect() needed.
    let st = SymbolTable::from_pairs(
        ["x", "y", "z"]
            .iter()
            .enumerate()
            .map(|(i, &k)| (k, ExprValue::Int(i as i64))),
    )
    .unwrap();
    assert_eq!(st.get_value("x"), Some(&ExprValue::Int(0)));
    assert_eq!(st.get_value("y"), Some(&ExprValue::Int(1)));
    assert_eq!(st.get_value("z"), Some(&ExprValue::Int(2)));
}

#[test]
fn from_pairs_accepts_empty_iter() {
    let st = SymbolTable::from_pairs(std::iter::empty::<(&str, ExprValue)>()).unwrap();
    assert!(st.keys().next().is_none());
}

#[test]
fn symbol_table_error_converts_to_expression_error() {
    // The From<SymbolTableError> for ExpressionError impl preserves the
    // original message verbatim, so no context is lost when bubbling
    // through `?` in evaluator code paths.
    let mut st = SymbolTable::new();
    st.set("A.B", 42).unwrap();
    let sym_err = st.set("A.B.C", "deep").unwrap_err();
    let sym_msg = sym_err.to_string();

    let expr_err: ExpressionError = sym_err.into();
    let expr_msg = expr_err.to_string();
    assert_eq!(expr_msg, sym_msg);
}

// ══════════════════════════════════════════════════════════════
// SEC-2026-6: Entry-count cap on transport deserialization
// ══════════════════════════════════════════════════════════════

use openjd_expr::{SerializedSymbolTable, MAX_SYMBOL_TABLE_ENTRIES};

/// Build a JSON transport blob with `n` entries, each with a unique name
/// so `SymbolTable::set` does not conflict.
fn build_transport_json(n: usize) -> String {
    let mut s = String::from("[");
    for i in 0..n {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!(r#"{{"name":"k{i}","type":"int","value":"{i}"}}"#));
    }
    s.push(']');
    s
}

#[test]
fn serialized_symtab_accepts_exactly_max_entries() {
    let json = build_transport_json(MAX_SYMBOL_TABLE_ENTRIES);
    let serialized = SerializedSymbolTable::from_json_str(&json).unwrap();
    let st = serialized
        .to_symtab(PathFormat::Posix)
        .expect("exactly MAX_SYMBOL_TABLE_ENTRIES must succeed");
    assert_eq!(st.all_paths("").len(), MAX_SYMBOL_TABLE_ENTRIES);
}

#[test]
fn symbol_table_deserialize_rejects_oversize_array() {
    let json = build_transport_json(MAX_SYMBOL_TABLE_ENTRIES + 1);
    let err = serde_json::from_str::<SymbolTable>(&json)
        .expect_err("oversized array must be rejected by Deserialize");
    let msg = err.to_string();
    assert!(
        msg.contains("too many entries"),
        "expected entry-cap error, got: {msg}"
    );
}

#[test]
fn symbol_table_deserialize_accepts_exactly_max_entries() {
    let json = build_transport_json(MAX_SYMBOL_TABLE_ENTRIES);
    let st: SymbolTable =
        serde_json::from_str(&json).expect("exactly MAX_SYMBOL_TABLE_ENTRIES must deserialize");
    assert_eq!(st.all_paths("").len(), MAX_SYMBOL_TABLE_ENTRIES);
}

/// `entries` checks the cap before it reads any entry: a table at the cap
/// passes and fails on its first (nameless) entry.
#[test]
fn entries_checks_the_cap_before_reading_an_entry() {
    use openjd_expr::SerializedSymbolTableError;
    let nameless = |n| {
        SerializedSymbolTable::from_value(serde_json::Value::Array(vec![serde_json::json!({}); n]))
    };
    let over = nameless(MAX_SYMBOL_TABLE_ENTRIES + 1);
    let too_many = SerializedSymbolTableError::TooManyEntries(MAX_SYMBOL_TABLE_ENTRIES + 1);
    assert_eq!(over.entries().err(), Some(too_many.clone()));
    // `to_symtab` reports it too, before reading an entry.
    assert_eq!(
        over.to_symtab(PathFormat::Posix).unwrap_err(),
        too_many.to_string()
    );
    let at = nameless(MAX_SYMBOL_TABLE_ENTRIES);
    let first = at.entries().unwrap().next().unwrap();
    assert_eq!(first, Err(SerializedSymbolTableError::NoName(0)));
}

/// Each malformed transport value or entry gives its own error, and
/// `Display` (what `to_symtab` reports) names what is wrong.
#[test]
fn entries_reports_each_malformed_entry() {
    use openjd_expr::SerializedSymbolTableError as E;
    use serde_json::json;
    let first_error = |v: serde_json::Value| -> E {
        let t = SerializedSymbolTable::from_value(v);
        let e = match t.entries() {
            Err(e) => e,
            Ok(mut it) => it.find_map(Result::err).expect("an entry error"),
        };
        assert_eq!(t.to_symtab(PathFormat::Posix).unwrap_err(), e.to_string());
        e
    };
    let rows: Vec<(serde_json::Value, E, &str)> = vec![
        (json!({"a": 1}), E::NotAnArray, "expected JSON array"),
        (
            json!([{"name": "a", "type": "int", "value": "1"}, {"name": 5, "type": "int", "value": "1"}]),
            E::NoName(1),
            "missing 'name' field",
        ),
        (
            json!([{"name": "a", "value": "1"}]),
            E::NoType("a".into()),
            "missing 'type' field",
        ),
        (
            json!([{"name": "a", "type": 7, "value": "1"}]),
            E::NoType("a".into()),
            "missing 'type' field",
        ),
        (
            json!([{"name": "a", "type": "INT", "value": "1"}]),
            E::BadType {
                name: "a".into(),
                type_str: "INT".into(),
                reason: "Unknown type string: INT".into(),
            },
            "bad type 'INT': Unknown type string: INT",
        ),
        (
            json!([{"name": "a", "type": "int"}]),
            E::NoValue("a".into()),
            "missing 'value' field",
        ),
    ];
    for (value, error, message) in rows {
        let e = first_error(value);
        assert_eq!(e, error);
        assert_eq!(e.to_string(), format!("SerializedSymbolTable: {message}"));
    }
    let over = E::TooManyEntries(MAX_SYMBOL_TABLE_ENTRIES + 1).to_string();
    assert_eq!(
        over,
        format!(
            "SerializedSymbolTable: too many entries ({}); maximum is {MAX_SYMBOL_TABLE_ENTRIES}",
            MAX_SYMBOL_TABLE_ENTRIES + 1
        )
    );
}

/// A well-formed entry keeps its name, type as written, parsed type and
/// raw value; `decode` reads the value as its type.
#[test]
fn entries_yields_each_entry_with_its_type() {
    let t = SerializedSymbolTable::from_value(serde_json::json!([
        {"name": "A.b", "type": "list[int]", "value": ["1", "2"]},
        {"name": "P", "type": "path", "value": "a\\b"},
    ]));
    let entries: Vec<_> = t.entries().unwrap().map(Result::unwrap).collect();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        (entries[0].name, &entries[0].ty),
        ("A.b", &ExprType::list(ExprType::INT).unwrap())
    );
    assert_eq!(entries[0].value, &serde_json::json!(["1", "2"]));
    assert_eq!(
        entries[0].decode(PathFormat::Posix).unwrap(),
        ExprValue::make_list(vec![ExprValue::Int(1), ExprValue::Int(2)], ExprType::INT).unwrap()
    );
    assert_eq!(
        entries[1].decode(PathFormat::Windows).unwrap(),
        ExprValue::new_path("a\\b", PathFormat::Windows)
    );
}

#[test]
fn in_process_set_not_capped() {
    // The cap applies only to transport deserialization. Direct
    // SymbolTable::set calls are trusted and must not be capped.
    let mut st = SymbolTable::new();
    for i in 0..(MAX_SYMBOL_TABLE_ENTRIES + 100) {
        st.set(&format!("k{i}"), ExprValue::Int(i as i64)).unwrap();
    }
    assert_eq!(st.all_paths("").len(), MAX_SYMBOL_TABLE_ENTRIES + 100);
}

// ══════════════════════════════════════════════════════════════
// SerializedSymbolTable equality + hashing
// ══════════════════════════════════════════════════════════════

fn hash_of<T: std::hash::Hash>(v: &T) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

#[test]
fn serialized_symtab_eq_hash_insertion_order_independent() {
    // SymbolTable serialization is canonical (sorted paths), so the same
    // logical table built in different insertion orders must produce
    // equal SerializedSymbolTables with equal hashes.
    let mut a = SymbolTable::new();
    a.set("Param.A", ExprValue::Int(1)).unwrap();
    a.set("Param.B", ExprValue::String("x".into())).unwrap();
    let mut b = SymbolTable::new();
    b.set("Param.B", ExprValue::String("x".into())).unwrap();
    b.set("Param.A", ExprValue::Int(1)).unwrap();

    let sa = SerializedSymbolTable::from_symtab(&a);
    let sb = SerializedSymbolTable::from_symtab(&b);
    assert_eq!(sa, sb);
    assert_eq!(hash_of(&sa), hash_of(&sb));
}

#[test]
fn serialized_symtab_ne_different_values() {
    let mut a = SymbolTable::new();
    a.set("Param.A", ExprValue::Int(1)).unwrap();
    let mut b = SymbolTable::new();
    b.set("Param.A", ExprValue::Int(2)).unwrap();
    assert_ne!(
        SerializedSymbolTable::from_symtab(&a),
        SerializedSymbolTable::from_symtab(&b)
    );
}

#[test]
fn serialized_symtab_eq_is_transport_level() {
    // Transport format preserves the original float literal, so tables
    // built from "1.0" vs "1.00" are transport-unequal even though the
    // ExprValues compare equal.
    let mut a = SymbolTable::new();
    a.set(
        "Param.F",
        ExprValue::Float(Float64::with_str(1.0, "1.0".into()).unwrap()),
    )
    .unwrap();
    let mut b = SymbolTable::new();
    b.set(
        "Param.F",
        ExprValue::Float(Float64::with_str(1.0, "1.00".into()).unwrap()),
    )
    .unwrap();
    assert_eq!(
        a.get_value("Param.F"),
        b.get_value("Param.F"),
        "ExprValue equality ignores the preserved literal"
    );
    assert_ne!(
        SerializedSymbolTable::from_symtab(&a),
        SerializedSymbolTable::from_symtab(&b),
        "transport equality preserves the original literal"
    );
}

// ══════════════════════════════════════════════════════════════
// Dotted-path edge cases: empty segments and conflict reporting
// ══════════════════════════════════════════════════════════════

/// Empty segments are ordinary keys: `"a..b"` is `a` → `""` → `b`, and a
/// leading or trailing dot adds an empty key at that end.
#[test]
fn dotted_paths_with_empty_segments() {
    let mut st = SymbolTable::new();
    st.set("a..b", 1).unwrap();
    st.set(".lead", 2).unwrap();
    st.set("trail.", 3).unwrap();
    // ".lead" made "" a table, so a value cannot be set there.
    let err = st.set("", 4).unwrap_err();
    assert_eq!((err.key.as_str(), err.conflict.as_str()), ("", ""));
    assert_eq!(st.get_value("a..b"), Some(&ExprValue::Int(1)));
    assert!(st.get_table("a.").is_some());
    assert_eq!(st.get_value(".lead"), Some(&ExprValue::Int(2)));
    assert_eq!(st.get_value("trail."), Some(&ExprValue::Int(3)));
    let mut fresh = SymbolTable::new();
    fresh.set("", 4).unwrap();
    assert_eq!(fresh.get_value(""), Some(&ExprValue::Int(4)));
    let mut keys: Vec<&str> = st.keys().collect();
    keys.sort();
    assert_eq!(keys, vec!["", "a", "trail"]);
}

/// A lookup through a value, or past the end of a path, finds nothing.
#[test]
fn get_through_a_value_is_none() {
    let mut st = SymbolTable::new();
    st.set("A.B", 1).unwrap();
    assert!(st.get("A.B.C").is_none());
    assert!(st.get("A.X").is_none());
    assert!(st.get("Z").is_none());
    assert!(matches!(
        st.get("A"),
        Some(openjd_expr::symbol_table::SymbolTableEntry::Table(_))
    ));
}

/// The error names the whole key and the segment that conflicts, whether
/// that segment is an intermediate value, the last segment, or a
/// single-segment key over a table.
#[test]
fn set_conflict_names_the_conflicting_segment() {
    let mut st = SymbolTable::new();
    st.set("A.B", 1).unwrap();
    st.set("T.X", 1).unwrap();
    let mid = st.set("A.B.C.D", 2).unwrap_err();
    assert_eq!((mid.key.as_str(), mid.conflict.as_str()), ("A.B.C.D", "B"));
    let last = st.set("A", 2).unwrap_err();
    assert_eq!((last.key.as_str(), last.conflict.as_str()), ("A", "A"));
    let nested_last = st.set("Q.T", 1).and_then(|()| st.set("Q", 2)).unwrap_err();
    assert_eq!(
        (nested_last.key.as_str(), nested_last.conflict.as_str()),
        ("Q", "Q")
    );
    let through_value = st.set("T.X.Y", 1).unwrap_err();
    assert_eq!(
        (through_value.key.as_str(), through_value.conflict.as_str()),
        ("T.X.Y", "X")
    );
    st.set("N.M.T", 1).unwrap();
    let deep_last = st.set("N.M", 2).unwrap_err();
    assert_eq!(
        (deep_last.key.as_str(), deep_last.conflict.as_str()),
        ("N.M", "M")
    );
    assert_eq!(st.get_value("A.B"), Some(&ExprValue::Int(1)));
}
