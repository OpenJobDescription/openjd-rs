// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Operation counts for reading a variable (specs/expr/evaluator.md,
//! "Operation Counting"). A read returns a copy of the value, and before it
//! copies it, it adds one operation for each whole 256 bytes of the copy's
//! size: the text of each string and path, 8 bytes for each number in a list
//! and 1 for each bool, a range expression's runs, and 32 bytes for each part
//! the copy allocates on its own (a string or path in a list, a float's kept
//! text, an element of a list of lists). A name read adds nothing else; a
//! dotted name such as `Param.S` adds 1 more, as a property access. The size
//! counts no field whose size depends on the target, so these counts hold on
//! wasm32 too (see openjd-for-js's smoke tests).

use openjd_expr::*;

/// 4,000 operations' worth of bytes.
const MB: usize = 256 * 4000;

/// A table with `S` and `Param.S` both bound to `"a" * len`.
fn strings(len: usize) -> SymbolTable {
    let mut st = SymbolTable::new();
    st.set("S", ExprValue::String("a".repeat(len))).unwrap();
    st.set("Param.S", ExprValue::String("a".repeat(len)))
        .unwrap();
    st
}

/// A table with `X` bound to `value`.
fn holding(value: ExprValue) -> SymbolTable {
    let mut st = SymbolTable::new();
    st.set("X", value).unwrap();
    st
}

fn ops(expr: &str, st: &SymbolTable) -> usize {
    ParsedExpression::new(expr)
        .unwrap()
        .evaluate_with_metrics(&[st])
        .unwrap()
        .operation_count
}

fn eval_err(expr: &str, st: &SymbolTable, operations: usize, memory: usize) -> String {
    ParsedExpression::new(expr)
        .unwrap()
        .with_memory_limit(memory)
        .with_operation_limit(operations)
        .evaluate_with_metrics(&[st])
        .unwrap_err()
        .to_string()
}

// ── Exact counts, one per value shape ──

/// A read of a 1,024,000-byte string adds 4,000 operations, by name and by
/// dotted name, and two reads add it twice. Catches a read charged nothing,
/// which gives 1, 2 and 2, or charged once per expression.
#[test]
fn a_read_adds_one_operation_per_256_bytes_of_its_value() {
    let st = strings(MB);
    assert_eq!(ops("len(S)", &st), 1 + 4000);
    assert_eq!(ops("len(Param.S)", &st), 1 + 1 + 4000);
    assert_eq!(ops("S == S", &st), ops("S == S", &strings(3)) + 2 * 4000);
}

/// A path is charged by its text, as a string is: two reads of a
/// 1,024,000-byte path add 8,000 operations to a comparison of short ones.
#[test]
fn a_path_read_is_charged_by_its_text() {
    let path = |len: usize| {
        holding(ExprValue::new_path(
            "a".repeat(len),
            path_mapping::PathFormat::Posix,
        ))
    };
    assert_eq!(ops("X == X", &path(MB)), ops("X == X", &path(1)) + 2 * 4000);
}

/// A list of numbers is charged 8 bytes for each, and a list of bools 1 for
/// each: 128,000 ints or floats, or 1,024,000 bools, are 4,000 operations.
/// Catches a charge for strings only.
#[test]
fn a_list_of_numbers_or_bools_is_charged_by_its_elements() {
    assert_eq!(
        ops("len(X)", &holding(ExprValue::ListInt(vec![0; 128_000]))),
        1 + 4000
    );
    let floats = vec![value::Float64::new(0.5).unwrap(); 128_000];
    assert_eq!(
        ops("len(X)", &holding(ExprValue::ListFloat(floats))),
        1 + 4000
    );
    assert_eq!(
        ops("len(X)", &holding(ExprValue::ListBool(vec![true; MB]))),
        1 + 4000
    );
}

/// Each string or path in a list is charged its text and 32 bytes for its
/// own allocation: 1,000 strings of 224 bytes are 1,000 operations, and so
/// are 8,000 empty ones. Catches a list charged by its text alone, which
/// would charge 875 and 0.
#[test]
fn a_list_of_strings_or_paths_is_charged_32_bytes_more_for_each() {
    let text = ExprValue::make_list(
        (0..1000)
            .map(|_| ExprValue::String("a".repeat(224)))
            .collect(),
        ExprType::STRING,
    )
    .unwrap();
    assert_eq!(ops("len(X)", &holding(text)), 1 + 1000);
    let paths = ExprValue::make_list(
        (0..1000)
            .map(|_| ExprValue::new_path("a".repeat(224), path_mapping::PathFormat::Posix))
            .collect(),
        ExprType::PATH,
    )
    .unwrap();
    assert_eq!(ops("len(X)", &holding(paths)), 1 + 1000);
    let empty = ExprValue::make_list(
        (0..8000)
            .map(|_| ExprValue::String(String::new()))
            .collect(),
        ExprType::STRING,
    )
    .unwrap();
    assert_eq!(ops("len(X)", &holding(empty)), 1 + 1000);
}

/// Each element of a list of lists is charged its own copy and 32 bytes:
/// 1,000 lists of 28 ints are 1,000 operations.
#[test]
fn a_list_of_lists_is_charged_32_bytes_more_for_each_list() {
    let lists = ExprValue::make_list(
        (0..1000).map(|_| ExprValue::ListInt(vec![0; 28])).collect(),
        ExprType::list(ExprType::INT).unwrap(),
    )
    .unwrap();
    assert_eq!(ops("len(X)", &holding(lists)), 1 + 1000);
}

/// A float that keeps its text is charged the text and 32 bytes for its
/// allocation: 1,000 floats with 216 characters of text are 1,000
/// operations, and one float with 224 adds 1 to a read of one without.
#[test]
fn a_float_s_kept_text_is_charged_with_its_allocation() {
    let text = format!("2.5{}", "0".repeat(213));
    let floats = vec![value::Float64::with_str(2.5, text).unwrap(); 1000];
    assert_eq!(
        ops("len(X)", &holding(ExprValue::ListFloat(floats))),
        1 + 1000
    );
    let kept = value::Float64::with_str(2.5, format!("2.5{}", "0".repeat(221))).unwrap();
    let plain = value::Float64::new(2.5).unwrap();
    assert_eq!(
        ops("X > 0", &holding(ExprValue::Float(kept))),
        ops("X > 0", &holding(ExprValue::Float(plain))) + 1
    );
}

/// A range expression is charged 32 bytes for each run, 24 for the run and
/// 8 for its cumulative length. `from_ranges` keeps each of these 800
/// two-value runs as two runs of one value, so the read copies 1,600 runs
/// and adds 200 operations to a read of one run.
#[test]
fn a_range_expression_is_charged_by_its_runs() {
    let runs = (0..800)
        .map(|i| range_expr::IntRange::new(10 * i, 10 * i + 1, 1).unwrap())
        .collect();
    let range = range_expr::RangeExpr::from_ranges(runs).unwrap();
    assert_eq!(range.ranges().len(), 1600);
    assert_eq!(range.cumulative_lengths().len(), 1600);
    let one = holding(ExprValue::RangeExpr("1".parse().unwrap()));
    assert_eq!(
        ops("len(X)", &holding(ExprValue::RangeExpr(range))),
        ops("len(X)", &one) + 200
    );
}

/// The loop variable of a comprehension is a variable too: reading `x`
/// copies the 1,024,000-byte element, as reading `S` to build `[S]` does.
/// Catches a charge on symbol-table names that misses the comprehension's
/// own table.
#[test]
fn a_comprehension_variable_read_is_charged() {
    let st = strings(MB);
    // Read S (4,000), iterate once (1), read x (4,000), len (1).
    assert_eq!(ops("[len(x) for x in [S]]", &st), 4000 + 1 + 4000 + 1);
}

// ── What is not charged ──

/// The charge rounds down: a copy of 255 bytes adds nothing, and one of 256
/// adds 1. So do seven one-byte strings in a list (231 bytes) and eight (264
/// bytes). Catches rounding up, which would add 1 to every read of a short
/// string.
#[test]
fn a_copy_of_under_256_bytes_adds_nothing() {
    assert_eq!(ops("len(S)", &strings(255)), 1);
    assert_eq!(ops("len(S)", &strings(256)), 1 + 1);
    let list = |n: usize| {
        holding(
            ExprValue::make_list(
                (0..n).map(|_| ExprValue::String("a".into())).collect(),
                ExprType::STRING,
            )
            .unwrap(),
        )
    };
    assert_eq!(ops("len(X)", &list(7)), 1);
    assert_eq!(ops("len(X)", &list(8)), 1 + 1);
}

/// A read is charged for what the copy holds, not for the capacity of the
/// value it copies, nor for a list's cached memory size: three bytes with a
/// 1,024,000-byte buffer add nothing, and so do three ints in a list with
/// room for 128,000. A list of 1,000 one-byte strings built with a cached
/// size of 0 is charged 128 for its 33,000 bytes.
#[test]
fn a_read_is_charged_for_what_it_copies() {
    let mut text = String::with_capacity(MB);
    text.push_str("abc");
    assert_eq!(ops("len(X)", &holding(ExprValue::String(text))), 1);
    let mut ints = Vec::with_capacity(128_000);
    ints.extend([1, 2, 3]);
    assert_eq!(ops("len(X)", &holding(ExprValue::ListInt(ints))), 1);
    let hand_built = ExprValue::ListString(vec!["x".to_string(); 1000], 0);
    assert_eq!(ops("len(X)", &holding(hand_built)), 1 + 128);
}

/// Reads of short values keep their counts: an int, a three-character
/// string and a three-element list add nothing for their copies. This
/// guards the counts of ordinary template expressions, which the change
/// keeps.
#[test]
fn reads_of_short_values_keep_their_counts() {
    let mut st = strings(3);
    st.set("N", ExprValue::Int(7)).unwrap();
    st.set("Param.L", ExprValue::ListInt(vec![1, 2, 3]))
        .unwrap();
    assert_eq!(ops("len(S)", &st), 1);
    assert_eq!(ops("len(Param.S)", &st), 2);
    assert_eq!(ops("S == S", &st), 2);
    assert_eq!(ops("N + 1", &st), 1);
    assert_eq!(ops("len(Param.L)", &st), 2);
}

// ── The limit ──

/// The read is charged before its copy is made, so a read over the
/// operation limit fails on operations even when the copy would also go
/// over the memory limit. `len` is charged before its argument is read, so
/// the counts are 1 + 4,000 and 1 + 1 + 4,000. Catches a charge taken after
/// the copy, which fails on memory.
#[test]
fn a_read_over_the_limit_fails_before_it_copies() {
    let st = strings(MB);
    assert_eq!(
        eval_err("len(S)", &st, 3999, 1_000_000),
        [
            "Expression operation count (4001) exceeded limit (3999)\n",
            "  len(S)\n",
            "      ^",
        ]
        .concat()
    );
    assert_eq!(
        eval_err("len(Param.S)", &st, 4000, 1_000_000),
        [
            "Expression operation count (4002) exceeded limit (4000)\n",
            "  len(Param.S)\n",
            "      ~~~~~~^",
        ]
        .concat()
    );
}

/// A loop that reads a 1,024,000-byte string 10,000 times copies about
/// 10 GB. Each iteration is charged 4,005 operations, 4,000 of them for the
/// read, after 10,002 for `len` and `range`, so the default limit stops it
/// at the read in its 2,495th iteration. Catches a read charged nothing,
/// which lets the loop run to the end for 60,002 operations.
#[test]
fn a_loop_that_reads_a_large_value_stops_at_the_default_limit() {
    let st = strings(MB);
    let expr = "len([0 for i in range(10000) if len(S) > 0 and False])";
    let e = ParsedExpression::new(expr)
        .unwrap()
        .evaluate_with_metrics(&[&st])
        .unwrap_err()
        .to_string();
    assert_eq!(
        e,
        [
            "Expression operation count (10002476) exceeded limit (10000000)\n",
            "  len([0 for i in range(10000) if len(S) > 0 and False])\n",
            "                                      ^",
        ]
        .concat()
    );
}
