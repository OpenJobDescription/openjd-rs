// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Operation counts for reading a variable (specs/expr/evaluator.md,
//! "Operation Counting"). A read returns a copy of the value, and before it
//! copies it, it adds one operation for each whole 256 bytes of the value's
//! `memory_size()`. A name read adds nothing else; a dotted name such as
//! `Param.S` adds 1 more, as a property access.
//!
//! Most strings here are 256 * k bytes long. `memory_size()` adds the size
//! of `ExprValue` itself, which is under 256 bytes, so such a string's read
//! adds exactly k.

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

// ── Exact counts ──

/// A read of a 1,024,000-byte string adds 4,000 operations, by name and by
/// dotted name, and two reads add it twice. Catches a read charged nothing
/// (the counts were 1, 2 and 2), or charged once per expression.
#[test]
fn a_read_adds_one_operation_per_256_bytes_of_its_value() {
    let st = strings(MB);
    assert_eq!(ops("len(S)", &st), 1 + 4000);
    assert_eq!(ops("len(Param.S)", &st), 1 + 1 + 4000);
    assert_eq!(ops("S == S", &st), ops("S == S", &strings(3)) + 2 * 4000);
}

/// A list is charged by its memory size the same way: 128,000 ints are
/// 1,024,000 bytes. Catches a charge for strings only.
#[test]
fn a_list_read_is_charged_by_its_memory_size() {
    let mut st = SymbolTable::new();
    st.set("L", ExprValue::ListInt(vec![0; 128_000])).unwrap();
    assert_eq!(ops("len(L)", &st), 1 + 4000);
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

/// The charge rounds down: a value of 255 bytes, counted as
/// `memory_size()` counts it, adds nothing, and one of 256 bytes adds 1.
/// Catches rounding up, which would add 1 to every read of a short string.
#[test]
fn a_read_of_under_256_bytes_adds_nothing_for_its_copy() {
    let header = ExprValue::String(String::new()).memory_size();
    let under = ExprValue::String("a".repeat(255 - header));
    let at = ExprValue::String("a".repeat(256 - header));
    assert_eq!((under.memory_size(), at.memory_size()), (255, 256));
    let mut st = SymbolTable::new();
    st.set("U", under).unwrap();
    st.set("A", at).unwrap();
    assert_eq!(ops("len(U)", &st), 1);
    assert_eq!(ops("len(A)", &st), 1 + 1);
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
/// at the read in its 2,495th iteration. Catches a read charged nothing:
/// the loop then ran to the end for 60,002 operations.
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
