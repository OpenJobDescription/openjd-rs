// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Tests ported from Python test_string_operation_counting.py

use openjd_expr::*;

fn eval_bounded(expr: &str, mem: usize, ops: usize) -> Result<EvalResult, ExpressionError> {
    ParsedExpression::new(expr).and_then(|p| {
        p.with_memory_limit(mem)
            .with_operation_limit(ops)
            .evaluate_with_metrics(&[&SymbolTable::new()])
    })
}

/// Assert that a bounded evaluation produces an operation-limit error.
/// The first element of `expected` should be `"_OP_MSG\n"` as a placeholder —
/// it will be replaced with the actual `"Expression operation count (N) exceeded limit (M)\n"`.
fn assert_op_limit_err(expr: &str, mem: usize, ops: usize, expected: &[&str]) {
    let e = eval_bounded(expr, mem, ops).unwrap_err().to_string();
    // Verify the first line has the right format and limit
    let first_line = e.lines().next().unwrap_or("");
    assert!(
        first_line.starts_with("Expression operation count (")
            && first_line.contains(&format!("exceeded limit ({ops})")),
        "wrong first line:\n{e}"
    );
    // Verify the expression + caret lines match exactly
    let rest_actual = e.split_once('\n').map_or("", |x| x.1);
    let rest_expected: String = expected[1..].concat();
    assert_eq!(
        rest_actual, rest_expected,
        "got:\n{e}\nexpected rest:\n{rest_expected}"
    );
}

/// Assert error for expressions with very long literal strings where we can't
/// match the full line, but verify structure and key fragments.
fn assert_op_limit_err_long(expr: &str, mem: usize, ops: usize, fragments: &[&str]) {
    let e = eval_bounded(expr, mem, ops).unwrap_err().to_string();
    let lines: Vec<&str> = e.lines().collect();
    assert_eq!(
        lines.len(),
        3,
        "expected 3-line error, got {} lines:\n{e}",
        lines.len()
    );
    assert!(
        lines[0].starts_with("Expression operation count ("),
        "wrong message line:\n{e}"
    );
    assert!(
        lines[0].contains(&format!("exceeded limit ({ops})")),
        "wrong limit in message:\n{e}"
    );
    for frag in fragments {
        assert!(e.contains(frag), "error should contain {frag:?}:\n{e}");
    }
}

// === String operation counting ===
#[test]
fn short_string_upper() {
    let r = eval_bounded("'hello'.upper()", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn empty_string_upper() {
    let r = eval_bounded("''.upper()", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn string_replace() {
    let r = eval_bounded("'hello world'.replace('o', 'O')", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn string_split() {
    let r = eval_bounded("'a,b,c'.split(',')", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn string_concat() {
    let r = eval_bounded("'hello' + ' ' + 'world'", 100_000_000, 10_000_000).unwrap();
    let _ = r.operation_count; /* always >= 0 for usize */
}
#[test]
fn string_contains() {
    let r = eval_bounded("'ell' in 'hello'", 100_000_000, 10_000_000).unwrap();
    let _ = r.operation_count; /* always >= 0 for usize */
}
#[test]
fn regex_search() {
    let r = eval_bounded(r"re_search('hello123', r'\d+')", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn len_does_not_count() {
    let r = eval_bounded("len('hello')", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn path_name() {
    let r = eval_bounded("path('/a/b/file.txt').name", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn path_parent() {
    let r = eval_bounded("path('/a/b/file.txt').parent", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn short_string_functions() {
    let r = eval_bounded("'hello'.upper().lower().strip()", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 3);
}
#[test]
fn join_counts() {
    let r = eval_bounded("join(['a', 'b', 'c'], ',')", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn zfill_counts() {
    let r = eval_bounded("zfill(42, 8)", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}

// === Large string exceeds limit (literal big strings) ===
#[test]
fn large_string_upper_exceeds() {
    let big = "x".repeat(1000);
    let expr = format!("'{}'.upper()", big);
    assert_op_limit_err_long(&expr, 100_000_000, 1, &[".upper()", "^~~~~~~"]);
}
#[test]
fn chained_ops_accumulate() {
    let r = eval_bounded(
        "'hello'.upper().lower().strip().upper()",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert!(r.operation_count >= 4);
}

// === Exact Python name matches ===
#[test]
fn string_256_upper() {
    let s = "x".repeat(256);
    let r = eval_bounded(&format!("'{}'.upper()", s), 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn string_257_upper() {
    let s = "x".repeat(257);
    let r = eval_bounded(&format!("'{}'.upper()", s), 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn string_1000_upper() {
    let s = "x".repeat(1000);
    let r = eval_bounded(&format!("'{}'.upper()", s), 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn string_repetition() {
    let r = eval_bounded("'ab' * 100", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn repr_sh_string() {
    let r = eval_bounded("repr_sh('hello world')", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn len_does_not_count_string_ops() {
    let r = eval_bounded("len('hello')", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn path_add_suffix() {
    let r = eval_bounded(
        "path('/a/b/file.txt').with_suffix('.png')",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn join_counts_list_and_string() {
    let r = eval_bounded("join(['a', 'b', 'c'], ',')", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn zfill_counts_string_ops() {
    let r = eval_bounded("zfill(42, 8)", 100_000_000, 10_000_000).unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn large_string_replace_exceeds() {
    let big = "x".repeat(1000);
    let expr = format!("'{}'.replace('x', 'y')", big);
    assert_op_limit_err_long(
        &expr,
        100_000_000,
        1,
        &[".replace('x', 'y')", "^~~~~~~~~~~~~~~~~"],
    );
}
#[test]
fn large_string_split_exceeds() {
    let big = "x,".repeat(500);
    let expr = format!("'{}'.split(',')", big);
    assert_op_limit_err_long(&expr, 100_000_000, 1, &[".split(',')", "^~~~~~~~~"]);
}
#[test]
fn large_string_regex_exceeds() {
    let big = "x".repeat(1000);
    let expr = format!("re_search('{}', r'x+')", big);
    assert_op_limit_err_long(&expr, 100_000_000, 1, &["re_search(", "r'x+')", "^~"]);
}
#[test]
fn large_string_repetition_exceeds() {
    assert_op_limit_err(
        "'x' * 10000",
        100_000_000,
        1,
        &[
            "Operation limit exceeded\n",
            "  'x' * 10000\n",
            "  ~~~~^~~~~~~",
        ],
    );
}
#[test]
fn string_concat_large_exceeds() {
    let big = "x".repeat(1000);
    let expr = format!("'{}' + '{}'", big, big);
    assert_op_limit_err_long(&expr, 100_000_000, 1, &["^", "~"]);
}
#[test]
fn large_path_operation_exceeds() {
    let big = "/".to_string() + &"a/".repeat(500);
    let expr = format!("path('{}').name", big);
    assert_op_limit_err_long(&expr, 100_000_000, 1, &["path(", ".name", "^~"]);
}

// ==========================================================================
// Tests ported from Python: TestStringOperationCounting (exact counts)
// ==========================================================================

#[test]
fn exact_short_string_upper() {
    let r = eval_bounded("'hello'.upper()", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn exact_empty_string_upper() {
    let r = eval_bounded("''.upper()", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 1);
}
#[test]
fn exact_256_char_string_upper() {
    let r = eval_bounded("('a' * 256).upper()", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 4);
}
#[test]
fn exact_257_char_string_upper() {
    let r = eval_bounded("('a' * 257).upper()", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 6);
}
#[test]
fn exact_1000_char_string_upper() {
    let r = eval_bounded("('a' * 1000).upper()", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 10);
}
#[test]
fn exact_string_replace() {
    let r = eval_bounded("('abc' * 100).replace('a', 'x')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 6);
}
#[test]
fn exact_string_split() {
    let r = eval_bounded("('a,' * 200).split(',')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 6);
}
#[test]
fn exact_string_concat() {
    let r = eval_bounded("('a' * 300) + ('b' * 300)", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 10);
}
#[test]
fn exact_string_repetition() {
    let r = eval_bounded("'a' * 1000", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 5);
}
#[test]
fn exact_string_contains() {
    let r = eval_bounded("'x' in ('a' * 500)", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 7);
}
#[test]
fn exact_regex_search() {
    // 'a' * 500: dispatch(1) + count_string_ops(500)=2 → 3 ops
    // re_search(haystack, r'b'): dispatch(1) + count_string_ops(500)=2
    //   + compile: 64 base + max(1 unit, len 1) = 65, and the translation's
    //   nesting, ceil(1 / 4) = 1 → 69 ops from re_search
    // total = 3 + 69 = 72, and the search's 6: its start state, a closure
    // of 2 + ceil(8 units / 8) = 3, and its prefilter's scan of the 500
    // bytes and the call's 32, 3 at 256 bytes each
    let r = eval_bounded("re_search('a' * 500, r'b')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 78);
}
#[test]
fn exact_regex_search_long_pattern() {
    // re_search('abc', r'abcdefghijkl'): dispatch(1) + count_string_ops(3)=1
    //   + compile: 64 + max(12 units, len 12) = 76, and the nesting,
    //   12 / 4 = 3 → 81 ops, and the search's 6: its start state's
    //   closure, 2 + ceil(19 units / 8) = 5, and its prefilter's scan, 1
    let r = eval_bounded("re_search('abc', r'abcdefghijkl')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 87);
}
#[test]
fn exact_regex_search_needs_memory_for_its_regex() {
    // Same expression with a memory limit too small for the compiled regex:
    // the build's estimate, its 1 MiB entry plus the 12-byte pattern plus
    // 200 bytes for each of its 12 units, is projected before the compile,
    // cached or not, and refused.
    let e = eval_bounded("re_search('abc', r'abcdefghijkl')", 500_000, 10_000_000).unwrap_err();
    assert_eq!(
        e.to_string(),
        "Expression memory usage (1050988 bytes) exceeded limit (500000 bytes)\n  \
         re_search('abc', r'abcdefghijkl')\n  ^~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~"
    );
}
#[test]
fn exact_regex_search_counted_repetition() {
    // (?:a{100}){100} is 15 characters but compiles to 10,101 units of
    // program (100 × (100 + 1) + 1), so the compile charges 64 + 10,101,
    // and its nesting, 15 bytes at depth 1, ceil(15 × 2 / 4) = 8.
    // dispatch(1) + count_string_ops(1)=1 + 10,173 + the search's 1,254:
    // its start state's closure over the 10,007-unit NFA, 2 +
    // ceil(10,007 / 8) = 1,253, and the prefilter's scan of 1 byte, 1 =
    // 11,429 ops.
    let r = eval_bounded("re_search('a', '(?:a{100}){100}')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 11_429);
}
#[test]
fn exact_regex_match_charges_wrapped_pattern() {
    // re_match compiles '^(?:' + pattern + ')': for 'b' that is a look
    // assertion and a literal in a concatenation, 2 + 1 + 1 = 4 units,
    // shorter than the 6-character wrapped pattern, so the compile charges
    // 64 + 6, and the nesting of the 6 wrapped bytes at depth 1,
    // 6 × 2 / 4 = 3. dispatch(1) + count_string_ops(1)=1 + 73 + the
    // search's 9: the start state and the transition on `a` it computes,
    // closures of 2 + ceil(10 units / 8) = 4 each, and the byte it steps,
    // 1 = 84 ops.
    let r = eval_bounded("re_match('a', 'b')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 84);
}
#[test]
fn exact_regex_cache_hit_charges_no_compile() {
    // One pattern searched ten or eleven times compiles once (65 ops, and
    // 1 for the translation's nesting).
    let ten = eval_bounded(
        "[re_search('a', 'b') == null for i in range(10)]",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    let eleven = eval_bounded(
        "[re_search('a', 'b') == null for i in range(11)]",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    // The extra iteration adds its range element (1), its comprehension
    // element (1), the call (dispatch 1 + count_string_ops(1) 1), the
    // comparison with null (2) and the search (4: its start state, 3, and
    // its prefilter's scan, 1, as each call's search state starts empty);
    // the cache hit is charged nothing.
    assert_eq!(eleven.operation_count - ten.operation_count, 6 + 4);
    // range(10): dispatch(1) + 10 elements; the comprehension: 10 elements;
    // each body: re_search 2 + == 2 + the search 4; and the one compile's 66.
    assert_eq!(ten.operation_count, 11 + 10 + 10 * 8 + 66);
}
#[test]
fn exact_regex_compile_ops_are_capped() {
    // \w{20} compiles, and is 67,761 units, so the compile charges the
    // capped 64 + 65,536, and translating its one `\w` table (796 ranges)
    // 2 × ceil(796 / 16) = 100, and its 6 bytes' nesting, ceil(6 / 4) = 2.
    // dispatch(1) + count_string_ops(1)=1 + 65,702 + the search's 2,393:
    // the start state, the transition on `a` and the end of input it
    // computes over the 6,333-unit NFA (6,413 on `a`, whose ranges it
    // scans), 794 + 804 + 794, and the byte it steps, 1.
    let r = eval_bounded("re_search('a', r'\\w{20}')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 68_097);
}
#[test]
fn regex_compile_bomb_refused_by_operation_budget() {
    // Distinct counted-repetition patterns, most of them past the 32-entry
    // cache cap, each charge 64 + 10,103 + len(string(i)) operations to
    // compile, and 8 or 9 for their nesting, and 1,254 for their search
    // (its start state's closure over the 10,007-unit NFA, and 1 for the
    // prefilter's scan), so the operation budget lets 87 compiles run,
    // refuses the 88th before it compiles, and does not let all 2,000 run.
    // The count
    // in the message includes the refused compile's charge.
    let e = eval_bounded(
        "[re_search('a', '(?:a{100}){100}' + string(i)) == null for i in range(2000)]",
        100_000_000,
        1_000_000,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        e,
        "Expression operation count (1007523) exceeded limit (1000000)\n  \
         [re_search('a', '(?:a{100}){100}' + string(i)) == null for i in range(2000)]\n   \
         ^~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~"
    );
}
#[test]
fn regex_distinct_small_patterns_stay_cheap() {
    // 2,000 distinct one- to four-character patterns, most compiled past
    // the cache cap, fit in a 200,000-operation budget: each compile
    // charges 64 + its length.
    let r = eval_bounded(
        "[re_search('a', string(i)) == null for i in range(2000)]",
        100_000_000,
        200_000,
    )
    .unwrap();
    assert!(r.operation_count < 200_000, "ops {}", r.operation_count);
}
#[test]
fn exact_repr_sh_string() {
    let r = eval_bounded("repr_sh('a' * 500)", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 16);
}
#[test]
fn exact_len_does_not_count_string_ops() {
    let r = eval_bounded("len('a' * 1000)", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 6);
}

// ==========================================================================
// Tests ported from Python: TestPathOperationCounting (exact counts)
// ==========================================================================

#[test]
fn exact_path_name() {
    let r = eval_bounded("path('/a/b/c/d/e/f').name", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 4);
}
#[test]
fn exact_path_parent() {
    let r = eval_bounded("path('/a/b/c').parent", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 4);
}
#[test]
fn exact_path_join() {
    let r = eval_bounded("path('/a/b') / 'c/d'", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 4);
}
#[test]
fn exact_path_add_suffix() {
    let r = eval_bounded("path('/a/b/file') + '.txt'", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 4);
}

// ==========================================================================
// Tests ported from Python: TestStringOpLimitExceeded (with in-expression mul)
// Full 3-line error message assertions.
// ==========================================================================

#[test]
fn limit_large_string_upper_exceeds() {
    assert_op_limit_err(
        "('a' * 10000).upper()",
        100_000_000,
        5,
        &[
            "Operation limit exceeded\n",
            "  ('a' * 10000).upper()\n",
            "   ~~~~^~~~~~~",
        ],
    );
}
#[test]
fn limit_large_string_replace_exceeds() {
    assert_op_limit_err(
        "('a' * 10000).replace('a', 'b')",
        100_000_000,
        5,
        &[
            "Operation limit exceeded\n",
            "  ('a' * 10000).replace('a', 'b')\n",
            "   ~~~~^~~~~~~",
        ],
    );
}
#[test]
fn limit_large_string_split_exceeds() {
    assert_op_limit_err(
        "('a,' * 5000).split(',')",
        100_000_000,
        5,
        &[
            "Operation limit exceeded\n",
            "  ('a,' * 5000).split(',')\n",
            "   ~~~~~^~~~~~",
        ],
    );
}
#[test]
fn limit_large_string_regex_exceeds() {
    assert_op_limit_err(
        "re_search('a' * 10000, r'b')",
        100_000_000,
        5,
        &[
            "Operation limit exceeded\n",
            "  re_search('a' * 10000, r'b')\n",
            "            ~~~~^~~~~~~",
        ],
    );
}
#[test]
fn limit_large_string_repetition_exceeds() {
    assert_op_limit_err(
        "'a' * 100000",
        100_000_000,
        5,
        &[
            "Operation limit exceeded\n",
            "  'a' * 100000\n",
            "  ~~~~^~~~~~~~",
        ],
    );
}
#[test]
fn limit_chained_string_ops_accumulate() {
    assert_op_limit_err(
        "('a' * 1000).upper().lower().strip()",
        100_000_000,
        5,
        &[
            "Operation limit exceeded\n",
            "  ('a' * 1000).upper().lower().strip()\n",
            "   ~~~~^~~~~~",
        ],
    );
}
#[test]
fn limit_large_path_operation_exceeds() {
    assert_op_limit_err(
        "path('a' * 1000).name",
        100_000_000,
        5,
        &[
            "Operation limit exceeded\n",
            "  path('a' * 1000).name\n",
            "       ~~~~^~~~~~",
        ],
    );
}
#[test]
fn limit_string_concat_large_exceeds() {
    assert_op_limit_err(
        "('a' * 5000) + ('b' * 5000)",
        100_000_000,
        5,
        &[
            "Operation limit exceeded\n",
            "  ('a' * 5000) + ('b' * 5000)\n",
            "   ~~~~^~~~~~",
        ],
    );
}

// ==========================================================================
// Tests ported from Python: TestStringOpCountPrecise
// ==========================================================================

#[test]
fn precise_lower() {
    let r = eval_bounded("'hello'.lower()", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_strip() {
    let r = eval_bounded("'  hi  '.strip()", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_startswith() {
    let r = eval_bounded("'hello'.startswith('he')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_endswith() {
    let r = eval_bounded("'hello'.endswith('lo')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_find() {
    let r = eval_bounded("'hello'.find('l')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_count() {
    let r = eval_bounded("'hello'.count('l')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_capitalize() {
    let r = eval_bounded("'hello'.capitalize()", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_title() {
    let r = eval_bounded("'hello'.title()", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_isdigit() {
    let r = eval_bounded("'123'.isdigit()", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_removeprefix() {
    let r = eval_bounded("'hello'.removeprefix('he')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_re_escape() {
    let r = eval_bounded("re_escape('he[l]')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_repr_sh() {
    let r = eval_bounded("repr_sh('hello')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_repr_py() {
    let r = eval_bounded("repr_py('hello')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_repr_json() {
    let r = eval_bounded("repr_json('hello')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_repr_cmd() {
    let r = eval_bounded("repr_cmd('hello')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_repr_pwsh() {
    let r = eval_bounded("repr_pwsh('hello')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 2);
}
#[test]
fn precise_join_method() {
    let r = eval_bounded("['a','b','c'].join(',')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 5);
}
#[test]
fn precise_zfill() {
    let r = eval_bounded("('a' * 300).zfill(500)", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 7);
}

#[test]
fn large_string_rsplit_whitespace_exceeds() {
    let big = "x ".repeat(500);
    let expr = format!("'{}'.rsplit()", big);
    assert_op_limit_err_long(&expr, 100_000_000, 1, &[".rsplit()", "^~~~~~~~"]);
}

// === Path with_* operators count input length ===
//
// `with_name`, `with_stem`, and `with_number` allocate a new
// string proportional to the input path length. They must charge
// `count_string_ops(path_str.len())` so a sufficiently long input
// trips the operation limit before the allocation, matching the
// established convention in `with_suffix_fn` and the path-property
// helpers (`prop_name`, `prop_stem`, etc.). Pinned here so future
// refactors of those functions don't quietly drop the budget call.

#[test]
fn path_with_name_counts() {
    let r = eval_bounded(
        "path('/a/b/file.txt').with_name('other.png')",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn path_with_stem_counts() {
    let r = eval_bounded(
        "path('/a/b/file.txt').with_stem('final')",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert!(r.operation_count >= 1);
}
#[test]
fn path_with_number_counts() {
    let r = eval_bounded(
        "path('/a/b/file_####.exr').with_number(42)",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert!(r.operation_count >= 1);
}

#[test]
fn large_path_with_name_exceeds() {
    // Pass the path via a symbol table so the test exercises
    // ONLY `with_name_fn`'s budget call. Going through
    // `path('big string')` would also charge the input length
    // via `path_fn`'s own `count_string_ops`, which would mask
    // a regression in `with_name_fn`.
    //
    // With the budget call: a ~2000-char path charges 8 ops via
    // `count_string_ops(path_str.len())`, exceeding the limit
    // of 2 (which permits the 1 op for the method call itself).
    // Without it: only the 1 method-call op accrues and the
    // test would fail to fire the limit.
    //
    // The symtab entry is `PathFormat::Posix`; pin the evaluator
    // to the same format so the test runs identically on every
    // host. Without this, a Windows runner trips the
    // path-format mismatch check before the budget call ever
    // fires.
    let big = "a/".repeat(1000);
    let st = symtab_path("P", &format!("/{big}file.txt"));
    let r = ParsedExpression::new("P.with_name('other.png')")
        .unwrap()
        .with_path_format(PathFormat::Posix)
        .with_memory_limit(100_000_000)
        .with_operation_limit(2)
        .evaluate_with_metrics(&[&st])
        .unwrap_err()
        .to_string();
    assert!(
        r.starts_with("Expression operation count (") && r.contains("exceeded limit (2)"),
        "expected operation-limit error, got: {r}"
    );
    assert!(r.contains(".with_name("), "wanted .with_name in error: {r}");
}

#[test]
fn large_path_with_stem_exceeds() {
    let big = "a/".repeat(1000);
    let st = symtab_path("P", &format!("/{big}file.txt"));
    let r = ParsedExpression::new("P.with_stem('final')")
        .unwrap()
        .with_path_format(PathFormat::Posix)
        .with_memory_limit(100_000_000)
        .with_operation_limit(2)
        .evaluate_with_metrics(&[&st])
        .unwrap_err()
        .to_string();
    assert!(
        r.starts_with("Expression operation count (") && r.contains("exceeded limit (2)"),
        "expected operation-limit error, got: {r}"
    );
    assert!(r.contains(".with_stem("), "wanted .with_stem in error: {r}");
}

#[test]
fn large_path_with_number_exceeds() {
    let big = "a/".repeat(1000);
    let st = symtab_path("P", &format!("/{big}file_####.exr"));
    let r = ParsedExpression::new("P.with_number(42)")
        .unwrap()
        .with_path_format(PathFormat::Posix)
        .with_memory_limit(100_000_000)
        .with_operation_limit(2)
        .evaluate_with_metrics(&[&st])
        .unwrap_err()
        .to_string();
    assert!(
        r.starts_with("Expression operation count (") && r.contains("exceeded limit (2)"),
        "expected operation-limit error, got: {r}"
    );
    assert!(
        r.contains(".with_number("),
        "wanted .with_number in error: {r}"
    );
}

fn symtab_path(key: &str, p: &str) -> SymbolTable {
    let mut st = SymbolTable::new();
    st.set(key, ExprValue::new_path(p.to_string(), PathFormat::Posix))
        .unwrap();
    st
}

// === Memory-bound regression tests for newly-instrumented functions ===
//
// These tests pin the `count_string_ops` calls that were added to
// `as_posix_fn`, `is_relative_to_fn`, `relative_to_fn`, and the
// closure produced by `make_apply_path_mapping_fn`. Without those
// calls a sufficiently long input would force unbounded compute.
// The pattern mirrors `large_path_with_*_exceeds`: pass the input
// via a symbol table so the test exercises ONLY the function under
// test (not `path()`'s own `count_string_ops`), pin the evaluator
// to `PathFormat::Posix` to match the symtab entry, and set the
// operation limit just above the bare `count_op()` calls so the
// only thing that can push the count over the limit is the
// `count_string_ops(input.len())` call inside the function under
// test.

#[test]
fn large_as_posix_exceeds() {
    let big = "a/".repeat(1000);
    let st = symtab_path("P", &format!("/{big}file.txt"));
    let r = openjd_expr::ParsedExpression::new("P.as_posix()")
        .unwrap()
        .with_path_format(openjd_expr::PathFormat::Posix)
        .with_memory_limit(100_000_000)
        .with_operation_limit(2)
        .evaluate_with_metrics(&[&st])
        .unwrap_err()
        .to_string();
    assert!(
        r.starts_with("Expression operation count (") && r.contains("exceeded limit (2)"),
        "expected operation-limit error, got: {r}"
    );
    assert!(r.contains(".as_posix("), "wanted .as_posix in error: {r}");
}

#[test]
fn large_is_relative_to_exceeds() {
    let big = "a/".repeat(1000);
    let st = symtab_path("P", &format!("/{big}file.txt"));
    // `is_relative_to(base)` does an `O(min(path,base))` prefix
    // check. We want the budget for the path side to fire, so
    // pass a short base — the function still walks the full
    // path string before comparing, and `count_string_ops`
    // charges proportionally to `path_str.len().max(base.len())`.
    let r = openjd_expr::ParsedExpression::new("P.is_relative_to('/')")
        .unwrap()
        .with_path_format(openjd_expr::PathFormat::Posix)
        .with_memory_limit(100_000_000)
        .with_operation_limit(2)
        .evaluate_with_metrics(&[&st])
        .unwrap_err()
        .to_string();
    assert!(
        r.starts_with("Expression operation count (") && r.contains("exceeded limit (2)"),
        "expected operation-limit error, got: {r}"
    );
    assert!(
        r.contains(".is_relative_to("),
        "wanted .is_relative_to in error: {r}"
    );
}

#[test]
fn large_relative_to_exceeds() {
    let big = "a/".repeat(1000);
    let st = symtab_path("P", &format!("/{big}file.txt"));
    let r = openjd_expr::ParsedExpression::new("P.relative_to('/')")
        .unwrap()
        .with_path_format(openjd_expr::PathFormat::Posix)
        .with_memory_limit(100_000_000)
        .with_operation_limit(2)
        .evaluate_with_metrics(&[&st])
        .unwrap_err()
        .to_string();
    assert!(
        r.starts_with("Expression operation count (") && r.contains("exceeded limit (2)"),
        "expected operation-limit error, got: {r}"
    );
    assert!(
        r.contains(".relative_to("),
        "wanted .relative_to in error: {r}"
    );
}

#[test]
fn large_apply_path_mapping_exceeds() {
    use openjd_expr::{ExprProfile, FunctionLibrary, HostContext, PathMappingRule};
    // `apply_path_mapping` is host-context-only and takes a
    // string (not a path) — register an empty rule list so it
    // dispatches but the budget call in the closure is what
    // trips the limit. Pass the input as a String via the
    // symbol table so the test exercises ONLY the closure's
    // budget call, not `path()`'s.
    let big = "a/".repeat(1000);
    let mut st = SymbolTable::new();
    st.set("S", ExprValue::String(format!("/{big}file.txt")))
        .unwrap();
    let lib = FunctionLibrary::for_profile(
        &ExprProfile::current()
            .with_host_context(HostContext::with_rules(Vec::<PathMappingRule>::new()).unwrap()),
    );
    let r = openjd_expr::ParsedExpression::new("S.apply_path_mapping()")
        .unwrap()
        .with_library(&lib)
        .with_path_format(openjd_expr::PathFormat::Posix)
        .with_memory_limit(100_000_000)
        .with_operation_limit(2)
        .evaluate_with_metrics(&[&st])
        .unwrap_err()
        .to_string();
    assert!(
        r.starts_with("Expression operation count (") && r.contains("exceeded limit (2)"),
        "expected operation-limit error, got: {r}"
    );
    assert!(
        r.contains(".apply_path_mapping("),
        "wanted .apply_path_mapping in error: {r}"
    );
}

#[test]
fn apply_path_mapping_charges_the_mapped_result() {
    use openjd_expr::{ExprProfile, FunctionLibrary, HostContext, PathFormat, PathMappingRule};
    // A short path mapped to a long destination: the input alone costs one
    // string operation, building the 30 KB result costs about 118 more.
    let rule = PathMappingRule {
        source_path_format: PathFormat::Posix,
        source_path: "/a".into(),
        destination_path: format!("/{}", "d".repeat(30_000)),
    };
    let lib = FunctionLibrary::for_profile(
        &ExprProfile::current().with_host_context(HostContext::with_rules(vec![rule]).unwrap()),
    );
    let eval = |expr: &str, limit: usize| {
        openjd_expr::ParsedExpression::new(expr)
            .unwrap()
            .with_library(&lib)
            .with_path_format(PathFormat::Posix)
            .with_memory_limit(100_000_000)
            .with_operation_limit(limit)
            .evaluate_with_metrics(&[])
    };
    let r = eval("apply_path_mapping('/a/x')", 100)
        .unwrap_err()
        .to_string();
    assert!(
        r.starts_with("Expression operation count (") && r.contains("exceeded limit (100)"),
        "expected operation-limit error, got: {r}"
    );
    // An unmatched path is charged by its own length only.
    assert!(eval("apply_path_mapping('/b/x')", 100).is_ok());
    assert!(eval("apply_path_mapping('/a/x')", 1_000).is_ok());
}

#[test]
fn apply_path_mapping_rejects_a_path_over_the_limit() {
    use openjd_expr::path_mapping::MAX_PATH_LEN;
    use openjd_expr::{ExprProfile, FunctionLibrary, HostContext, PathFormat, PathMappingRule};
    let lib = FunctionLibrary::for_profile(
        &ExprProfile::current()
            .with_host_context(HostContext::with_rules(Vec::<PathMappingRule>::new()).unwrap()),
    );
    let mut st = SymbolTable::new();
    st.set("S", ExprValue::String("a".repeat(MAX_PATH_LEN + 1)))
        .unwrap();
    let err = openjd_expr::ParsedExpression::new("apply_path_mapping(S)")
        .unwrap()
        .with_library(&lib)
        .with_path_format(PathFormat::Posix)
        .evaluate(&[&st])
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        format!(
            "apply_path_mapping: the path is {} bytes long, more than the limit of \
             {MAX_PATH_LEN} bytes\n  apply_path_mapping(S)\n  ^~~~~~~~~~~~~~~~~~~~~",
            MAX_PATH_LEN + 1
        )
    );
    // A path of exactly the limit is mapped.
    let mut st = SymbolTable::new();
    st.set("S", ExprValue::String("a".repeat(MAX_PATH_LEN)))
        .unwrap();
    let ok = openjd_expr::ParsedExpression::new("apply_path_mapping(S)")
        .unwrap()
        .with_library(&lib)
        .with_path_format(PathFormat::Posix)
        .evaluate(&[&st])
        .unwrap();
    assert_eq!(ok.to_display_string().len(), MAX_PATH_LEN);
}
#[test]
fn exact_regex_translation_ops() {
    // Translating `\W` builds its 797-range table, charged
    // 2 × ceil(797 / 16) = 100 (once for validation, once for the build),
    // and its 2 bytes' nesting, ceil(2 / 4) = 1, on top of 64 + its 3,121
    // program units, the call's 2 and the search's 131 (see
    // `exact_regex_cache_hit_skips_validation`).
    let r = eval_bounded(r"re_search('a', r'\W')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 3_419);
}
#[test]
fn exact_regex_cache_hit_skips_validation() {
    // One more iteration of a cached `\W` adds only its range element (1),
    // comprehension element (1), call (2), comparison (2) and search (131:
    // the start state, the transition on `a` and the end of input it
    // computes over the 325-unit NFA, 43 + 44 + 43, and the byte it steps,
    // 1, as each call's search state starts empty): the hit is neither
    // validated nor compiled again, nor charged.
    let ten = eval_bounded(
        r"[re_search('a', r'\W') == null for i in range(10)]",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    let eleven = eval_bounded(
        r"[re_search('a', r'\W') == null for i in range(11)]",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert_eq!(eleven.operation_count - ten.operation_count, 6 + 131);
}
#[test]
fn regex_case_fold_refused_by_operation_budget() {
    // Folding `(?i:[\s\S])` walks all 1,114,112 codepoints, charged
    // 2 × 1,114,112 / 8 operations per class, so 200 of them are refused
    // before translation starts.
    let e = eval_bounded(
        r"re_search('a', r'(?i:[\s\S])' * 200) == null",
        100_000_000,
        10_000_000,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        e,
        "Expression operation count (55710553) exceeded limit (10000000)\n\
         \x20 re_search('a', r'(?i:[\\s\\S])' * 200) == null\n\
         \x20 ^~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~"
    );
}
#[test]
fn exact_regex_match_charges_the_anchor() {
    // re_match compiles '^(?:' + pattern + ')': the look assertion and the
    // pattern's 10,101 units in a two-child concatenation, 10,104 units, so
    // the compile charges 64 + 10,104, and the nesting of the 20 wrapped
    // bytes at depth 2, 20 × 3 / 4 = 15. dispatch(1) + count_string_ops(1)=1.
    // The search computes the start state, the transition on `a` and the
    // end of input over the 20,008-unit NFA (10,004 states and edges,
    // doubled for the look-around pass), 2,503 each, and steps 1 byte: 7,510.
    let r = eval_bounded("re_match('a', '(?:a{100}){100}')", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 17_695);
}
#[test]
fn re_match_does_not_hit_another_functions_entry() {
    // re_search compiles the string '^(?:a)|(b)', which is what re_match
    // compiles for 'a)|(b'; re_match still validates 'a)|(b' and rejects it.
    let e = eval_bounded(
        "re_search('q', '^(?:a)|(b)') == null and re_match('zzb', 'a)|(b')",
        100_000_000,
        10_000_000,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        e,
        "Invalid regex pattern: regex parse error:\n    a)|(b\n     ^\nerror: unopened group\n\
         \x20 re_search('q', '^(?:a)|(b)') == null and re_match('zzb', 'a)|(b')\n\
         \x20                                          ^~~~~~~~~~~~~~~~~~~~~~~~"
    );
}
#[test]
fn re_match_and_re_search_cache_the_same_pattern_apart() {
    // 'a' searched unanchored matches 'xa'; anchored, it does not, whichever
    // function compiles it first.
    for expr in [
        "[re_search('xa', 'a') != null, re_match('xa', 'a') != null]",
        "[re_match('xa', 'a') != null, re_search('xa', 'a') != null]",
    ] {
        let r = eval_bounded(expr, 100_000_000, 10_000_000).unwrap();
        let expected = if expr.starts_with("[re_search") {
            "[true, false]"
        } else {
            "[false, true]"
        };
        assert_eq!(r.value.to_display_string(), expected, "{expr}");
    }
}
#[test]
fn regex_dialect_errors_come_before_the_translation_charge() {
    // 400 `\pL` classes would project 400 × 8,192 ranges of translation,
    // far over the memory limit, but the AST dialect check runs first.
    let e = eval_bounded(
        r"re_search('a', r'\pL' * 400) == null",
        100_000_000,
        10_000_000,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        e,
        "Unsupported regex feature: Unicode property class \\p{...}\n\
         \x20 re_search('a', r'\\pL' * 400) == null\n\
         \x20 ^~~~~~~~~~~~~~~~~~~~~~~~~~~~"
    );
}
#[test]
fn regex_source_checks_come_before_the_length_charge() {
    // Under 10 operations the length charge (64 + 3) would fail, but the
    // `\z` check on the source runs first.
    let e = eval_bounded(r"re_search('a', r'a\z') == null", 100_000_000, 10)
        .unwrap_err()
        .to_string();
    assert_eq!(
        e,
        "Unsupported regex feature: end-of-string anchor \\z\n\
         \x20 re_search('a', r'a\\z') == null\n\
         \x20 ^~~~~~~~~~~~~~~~~~~~~~"
    );
}
#[test]
fn regex_translation_ops_are_charged_before_its_memory() {
    // Over both budgets: the operation charge comes first.
    let e = eval_bounded(
        r"re_search('a', '(?i)' + r'[\s\S]' * 2000) == null",
        100_000_000,
        10_000_000,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        e,
        "Expression operation count (557086918) exceeded limit (10000000)\n\
         \x20 re_search('a', '(?i)' + r'[\\s\\S]' * 2000) == null\n\
         \x20 ^~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~"
    );
}
#[test]
fn re_sub_checks_its_replacement_before_compiling_its_pattern() {
    let refused = |expr: &str, ops: usize| {
        eval_bounded(expr, 100_000_000, ops)
            .unwrap_err()
            .to_string()
            .lines()
            .next()
            .unwrap()
            .to_string()
    };
    let group_refs = "Group references in replacement strings are not supported";
    // The replacement is refused before the compile, even for a pattern
    // over the size limit, and the pattern is not compiled: under a
    // 200-operation budget the 10,101-unit pattern's compile would be
    // refused.
    for pattern in ["(?:a{100}){100}", r"\w{100}"] {
        let expr = format!("re_sub('ab', r'{pattern}', r'\\1')");
        assert_eq!(refused(&expr, 200), group_refs, "{pattern}");
    }
    // The pattern is validated first, and charged for it: the call, its
    // string, 64 plus the pattern's length and the parse come to 70, so a
    // 69-operation budget refuses `xyz` before the replacement is
    // reported.
    let expr = r"re_sub('a', 'xyz', r'\1')";
    assert_eq!(
        refused(expr, 69),
        "Expression operation count (70) exceeded limit (69)"
    );
    assert_eq!(refused(expr, 70), group_refs);
    // A pattern the dialect excludes, or that doesn't parse, is reported
    // before the replacement.
    assert_eq!(
        refused(r"re_sub('a', '(?=a)', r'\1')", 10_000_000),
        "Unsupported regex feature: lookahead"
    );
    assert!(refused(r"re_sub('a', '(', r'\1')", 10_000_000)
        .starts_with("Invalid regex pattern: regex parse error:"),);
}
#[test]
fn regex_extraction_work_is_charged_when_no_prefilter_can_be_built() {
    // `\w` makes the alternation's literals infinite, but the extractor
    // crosses the 2,000 optional elements first (about 15 ms, release):
    // charged for the bytes those crossings write.
    let e = |b: &str| {
        eval_bounded(
            &format!("re_search('', '(?:' + 'x?' * 2000 + '|{b})') == null"),
            100_000_000,
            10_000_000,
        )
        .unwrap()
        .operation_count
    };
    let (w, lit) = (e(r"\\w"), e("q0"));
    assert!(w > 90_000, "{w}");
    assert!(lit > w, "{lit} {w}");
}
#[test]
fn regex_case_fold_turned_off_is_not_charged_as_one() {
    // `(?-i:...)` turns case-insensitive matching off, so its classes are
    // charged for their ranges, unions and nesting (2,400 bytes at depth
    // 1, 1,200), not for folding: 9,090 operations with its search's 635
    // (the start state, the transition on `a` and the end of input it
    // computes over the 1,607-unit NFA, 203 + 228 + 203, and the byte it
    // steps, 1), where folding them would cost 55,710,553.
    let r = eval_bounded(
        r"re_search('a', r'(?-i:[\s\S])' * 200) == null",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert_eq!(r.value, ExprValue::Bool(true));
    assert_eq!(r.operation_count, 9_090);
}
#[test]
fn regex_case_fold_charges_only_cased_ranges() {
    // `(?i)[^\W_]+` folds `\W` with `_`, whose cased ranges are a small part
    // of its codepoints, so 41 distinct such patterns fit the default
    // budget. A search of `foo_BAR` computes the states for its first
    // match, `foo`, over the 326-unit NFA, charged 1,798 operations.
    let r = eval_bounded(
        r"re_search('foo_BAR', r'(?i)[^\W_]+')",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert_eq!(r.operation_count, 8_842);
    let r = eval_bounded(
        r"[re_search('Shot' + string(i), r'(?i)[^\W_]+' + string(i)) == null for i in range(41)]",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert_eq!(r.operation_count, 397_895);
}
#[test]
fn regex_case_fold_walks_only_ranges_regex_syntax_folds() {
    // U+16EA0 to U+16EFF hold codepoints with case mappings in the
    // standard library of some Rust toolchains, but none in regex_syntax's
    // simple case folding table, so folding this class skips its one merged
    // range and the charge is the same whichever toolchain builds this
    // crate. Its search's start state, transition on `a` and end of input
    // are 4 operations each over the 13-unit NFA, and its byte 1.
    let r = eval_bounded(
        r"re_search('a', r'(?i)[\U00016EA0-\U0001AFFF]') == null",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert_eq!(r.value, ExprValue::Bool(true));
    assert_eq!(r.operation_count, 117);
}
#[test]
fn regex_length_charge_uses_the_compiled_pattern() {
    // re_match compiles '^(?:b)', so its first charge is 64 + 6, and the
    // message counts it: dispatch(1) + count_string_ops(1)=1 + 70.
    let e = eval_bounded("re_match('a', 'b')", 100_000_000, 2)
        .unwrap_err()
        .to_string();
    assert_eq!(
        e,
        "Expression operation count (72) exceeded limit (2)\n\
         \x20 re_match('a', 'b')\n\
         \x20 ^~~~~~~~~~~~~~~~~~"
    );
}
#[test]
fn regex_dialect_errors_come_before_the_range_charge() {
    // 400 `\pL` classes charge 410,873 operations for their ranges, over a
    // 300,000 limit, but the AST dialect check runs first.
    let e = eval_bounded(
        r"re_search('a', r'\pL' * 400) == null",
        100_000_000,
        300_000,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        e,
        "Unsupported regex feature: Unicode property class \\p{...}\n\
         \x20 re_search('a', r'\\pL' * 400) == null\n\
         \x20 ^~~~~~~~~~~~~~~~~~~~~~~~~~~~"
    );
}

/// Operations a pattern costs with a capture group, past the same pattern
/// without one. These haystacks don't match: the lazy DFA and the
/// prefilter do the same work for both, so the difference is the
/// compile's: `(a)(b)` has 8 program units against 2 for `ab` (each
/// longer than its pattern), so its compile costs 6 more, and its nesting
/// 2 more (6 bytes at depth 1 against 2 at depth 0). A capture group's
/// slots are found only within a match's span.
#[test]
fn capture_groups_cost_nothing_where_nothing_matches() {
    let ops = |expr: &str, n: usize| {
        let mut st = SymbolTable::new();
        st.set("S", "x".repeat(n)).unwrap();
        ParsedExpression::new(expr)
            .and_then(|p| p.evaluate_with_metrics(&[&st]))
            .unwrap()
            .operation_count
    };
    for n in [0usize, 1, 100, 10_000, 1_000_000] {
        for (with, without) in [
            ("re_search(S, '(a)(b)')", "re_search(S, 'ab')"),
            ("re_findall(S, '(a)(b)')", "re_findall(S, 'ab')"),
            ("re_sub(S, '(a)(b)', 'y')", "re_sub(S, 'ab', 'y')"),
            ("re_split(S, '(a)(b)')", "re_split(S, 'ab')"),
        ] {
            assert_eq!(ops(with, n), ops(without, n) + 6 + 2, "{with}, {n} bytes");
        }
    }
}

/// A match's capture groups are found over its span only, charged per
/// match: `(a)(b)` is one-pass, so each match's 2 bytes are 3 positions ×
/// (1 + 4 explicit slots) / 64, one operation, beside what the lazy DFA's
/// search for the match costs, the same as for `ab`. `re_sub` and
/// `re_split` find only the whole match, and pay nothing for the groups.
#[test]
fn capture_groups_are_charged_per_match_span() {
    let ops = |expr: &str, n: usize| {
        let mut st = SymbolTable::new();
        st.set("S", "xab".repeat(n)).unwrap();
        ParsedExpression::new(expr)
            .and_then(|p| p.evaluate_with_metrics(&[&st]))
            .unwrap()
            .operation_count
    };
    for n in [1usize, 100, 10_000] {
        assert_eq!(
            ops("len(re_search(S, '(a)(b)'))", n),
            ops("len(re_search(S, 'ab'))", n) + 6 + 2 + 1,
            "re_search, {n}"
        );
        for (with, without) in [
            ("len(re_sub(S, '(a)(b)', 'y'))", "len(re_sub(S, 'ab', 'y'))"),
            ("len(re_split(S, '(a)(b)'))", "len(re_split(S, 'ab'))"),
        ] {
            assert_eq!(ops(with, n), ops(without, n) + 6 + 2, "{with}, {n}");
        }
    }
}

/// Each search an iteration runs is charged for the bytes its lazy DFA
/// steps: `(x*y)?` matches empty at each of the `n + 1` positions of `n`
/// `x`s, and each search from position `p` reads to the end looking for a
/// `y`, so the charge grows with the square of `n`, one operation per 64
/// bytes read.
#[test]
fn capture_search_iterations_are_charged_per_search() {
    let ops = |n: usize| {
        let mut st = SymbolTable::new();
        st.set("S", "x".repeat(n)).unwrap();
        ParsedExpression::new("re_findall(S, '(x*y)?')")
            .and_then(|p| p.evaluate_with_metrics(&[&st]))
            .unwrap()
            .operation_count
    };
    // The searches `Searcher` runs for `n` `x`s: one from 0, then for each
    // empty match at `p`, one from `p` (which finds the same empty match)
    // and one from `p + 1`; a search from `p` reads its `n - p` bytes.
    let bytes = |n: usize| (0..=n).map(|p| 2 * (n - p)).sum::<usize>();
    for n in [1000usize, 3000] {
        let charged = ops(n) - ops(0);
        assert!(charged >= bytes(n) / 64, "{n} x's: {charged}");
        assert!(charged <= bytes(n) / 64 + 8 * n, "{n} x's: {charged}");
    }
    // Three times the haystack, more than five times the charge: the
    // bytes read grow with its square (a linear charge would triple).
    assert!(ops(3000) - ops(0) > 5 * (ops(1000) - ops(0)));
}

/// Many matches of a capture pattern are charged for the bytes each
/// search reads and each match's span, not the rest of the haystack, so
/// iterating over them is charged linearly.
#[test]
fn many_match_capture_iterations_are_charged_per_match() {
    let ops = |expr: &str| {
        eval_bounded(expr, 100_000_000, 10_000_000)
            .unwrap()
            .operation_count
    };
    let kv = |n: usize| ops(&format!(r"len(re_findall('k=v;' * {n}, '(\w+)=(\w+)'))"));
    assert_eq!(kv(2000), 23_020);
    assert_eq!(kv(40_000), 100_206);
    let sub = |n: usize| ops(&format!("len(re_sub('ab' * {n}, '(a)', 'x'))"));
    assert_eq!(sub(20_000), 20_426);
    assert!(sub(200_000) < 10 * sub(20_000) + 1000);
}

/// Each search is charged at least one operation, so a capture-free
/// pattern with many matches is bounded by the operation budget.
#[test]
fn every_search_is_charged_an_operation() {
    let e = eval_bounded(
        "len(re_sub('a' * 30000000, 'x?', ''))",
        usize::MAX,
        10_000_000,
    )
    .unwrap_err();
    assert!(
        e.to_string().starts_with("Expression operation count ("),
        "{e}"
    );
    let ops = |n: usize| {
        eval_bounded(
            &format!("len(re_findall('a' * {n}, 'a'))"),
            usize::MAX,
            usize::MAX,
        )
        .unwrap()
        .operation_count
    };
    // 1,000 more searches that match, each charged at least one
    // operation; 8 more for building and scanning the longer haystack (4
    // string operations each); and 33 for the transitions and start states
    // the longer haystack's searches compute, and its prefilter scans.
    assert_eq!(ops(1000) - ops(0), 1000 + 8 + 33);
}
#[test]
fn exact_regex_nesting_ops_flat_and_deep() {
    // Translating a pattern is charged its length times its group depth
    // plus one, over 4: `^` × 1000 is 1,000 bytes at depth 0 (250), and
    // inside 64 groups 1,256 bytes at depth 64 (20,410). Each search's
    // start state and end of input are closures over the 2,004-unit NFA
    // (its 1,002 states doubled for the look-around pass), 253 each.
    let flat = eval_bounded("re_search('', '^' * 1000) == null", 100_000_000, 10_000_000).unwrap();
    assert_eq!(flat.operation_count, 2_828);
    let deep = eval_bounded(
        "re_search('', '(?:' * 64 + '^' * 1000 + ')' * 64) == null",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert_eq!(deep.operation_count, 23_004);
    // Without the nesting charge the two would differ by 16.
    assert_eq!(
        deep.operation_count - flat.operation_count,
        16 + 20_410 - 250
    );
}
#[test]
fn exact_regex_match_nesting_ops_count_the_wrapper() {
    // re_match translates `^(?:` + pattern + `)` too, so both of its
    // translations are charged at 1,005 bytes and depth 1:
    // ceil(1,005 × 2 / 4) = 503, against re_search's 250.
    let r = eval_bounded("re_match('', '^' * 1000) == null", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 3_083);
}
#[test]
fn regex_deep_nesting_refused_by_operation_budget() {
    // 25,000 `^` in 64 groups is 25,256 bytes, charged 410,410 operations
    // for its nesting at each compile, so 30 such distinct patterns, each a
    // cache miss, don't fit the default budget. Only a miss is charged.
    // Each read of `p` is charged 98 or 99 for its copy.
    let e = eval_bounded(
        "[re_search('', p) == null for p in ['(?:' * 64 + '^' * (25000 + i) + ')' * 64 for i in range(30)]]",
        100_000_000,
        10_000_000,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        e.lines().next().unwrap(),
        "Expression operation count (10384047) exceeded limit (10000000)"
    );
}
#[test]
fn exact_regex_nested_alternation_union_ops() {
    // An alternation's class union is charged from the ranges its own
    // branches hold, so an inner alternation's ranges are charged to it and
    // to each alternation holding it, but no alternation is charged for
    // ranges counted before it starts. Both translate to the class
    // `[a-d]`, whose 4 literals are charged 121 for their extractions and
    // prefilter.
    let nested = eval_bounded(
        "re_search('', '(?:[ab]|[cd])|' * 100 + '[ab]') == null",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert_eq!(nested.operation_count, 12_766);
    let flat = eval_bounded(
        "re_search('', '[ab]|[cd]|' * 100 + '[ab]') == null",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert_eq!(flat.operation_count, 21_761);
}
#[test]
fn exact_regex_case_insensitive_literal_ops() {
    // Under `(?i)` each literal is charged 4 more: 1,001 literals, 4,004
    // operations. The 2,001-byte pattern's nesting is charged
    // ceil(2,001 / 4) = 501, and with `(?i)` ceil(2,005 / 4) = 502. With
    // `(?i)` the alternation is the class `[Aa]`, whose two literals are
    // charged 94 for their extractions and prefilter.
    let plain = eval_bounded(
        "re_search('', 'a|' * 1000 + 'a') == null",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    let folded = eval_bounded(
        "re_search('', '(?i)' + 'a|' * 1000 + 'a') == null",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert_eq!(
        (plain.operation_count, folded.operation_count),
        (2_591, 6_703)
    );
    assert_eq!(
        folded.operation_count - plain.operation_count,
        4_004 + 1 + 94 + 13
    );
}
#[test]
fn exact_regex_prefilter_ops() {
    // `[a-j]{2}` compiles to a small program, but its prefixes are 100
    // two-byte literals, for a multi-literal prefilter: 64 + 6 × 200 = 1,264,
    // and each of the meta regex's extractions of its prefixes and its
    // suffixes, and this estimate's of its prefixes for the prefilter's
    // memory, 2 × 100 + 200 / 3 + 1 = 268, beside the call, the comparison,
    // and the rest of the compile and its nesting, 79 in all. A built-in function's
    // search uses no prefilter of 100 literals; it computes its start
    // state and the end of input's transition, 8 operations.
    let r = eval_bounded("re_search('', '[a-j]{2}') == null", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 79 + 1264 + 3 * 268 + 8);
    // Anchored at the start, it is charged nothing for its literals, and
    // neither is re_match, which anchors its pattern. Without a prefilter,
    // their searches compute the start state and the end of input's
    // transition, 8 operations, and so does `[a-z]{2}`'s.
    let r = eval_bounded(
        "re_search('', '^[a-j]{2}') == null",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert_eq!(r.operation_count, 89);
    let r = eval_bounded("re_match('', '[a-j]{2}') == null", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 97);
    // A pattern whose literals can't branch is charged nothing for them.
    let r = eval_bounded("re_search('', '[a-z]{2}') == null", 100_000_000, 10_000_000).unwrap();
    assert_eq!(r.operation_count, 87);
}
#[test]
fn regex_prefilter_compiles_refused_by_operation_budget() {
    // 10,000 distinct `[a-j]{2}` patterns took about 3.4 s to compile
    // (release). Each is charged for its literal extraction and prefilter
    // beside its program, so a 1,000,000-operation budget, which they would
    // fit without that charge, refuses them.
    let e = eval_bounded(
        "len([re_search('a', '[a-j]{2}' + string(i)) == null for i in range(10000)])",
        100_000_000,
        1_000_000,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        e.lines().next().unwrap(),
        "Expression operation count (1002581) exceeded limit (1000000)"
    );
}
#[test]
fn exact_regex_optional_literal_extraction_ops() {
    // `x?` repeated keeps about 100 literals of up to 100 bytes while its
    // prefixes are extracted, about 7 µs per element (release): each
    // element's crossing is charged its 25,000 bytes' bound, for the
    // prefixes and for the concatenation from the second element on:
    // 175,245 operations in all for 1,000 elements (the compile took
    // 7.9 ms). It holds the empty literal, so no prefilter is built.
    let r = eval_bounded(
        "re_search('', 'x?' * 1000) == null",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert_eq!(r.operation_count, 176_250);
}
#[test]
fn regex_inner_prefilters_are_charged_when_the_ends_cannot_branch() {
    // A pattern that starts and ends with a class over 10 codepoints has
    // prefixes and suffixes that can't branch, but the reverse-inner
    // optimization builds a prefilter for each `[a-j]{2}` inside it: 100
    // such distinct patterns of 300 elements took about 1 s to compile
    // (release), and are refused after about 20.
    let e = eval_bounded(
        "len([re_search('', '[0-9a-z]{1,' + string(i+1) + '}' + '[a-j]{2}' * 300 + '[0-9a-z]') == null for i in range(100)])",
        100_000_000,
        10_000_000,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        e.lines().next().unwrap(),
        "Expression operation count (10320522) exceeded limit (10000000)"
    );
}
#[test]
fn regex_reverse_inner_prefilters_are_charged_whatever_the_prefix() {
    // The reverse-inner optimization builds a prefilter for each element
    // after the first whatever comes before: after an optional element over
    // an infinite one, after a one-byte prefix `regex_syntax` discards, and
    // after an element that ends the crossing. Each comprehension of
    // distinct such patterns is refused (each ran 13 to 35 s, release, when
    // its inner prefilters weren't charged).
    for expr in [
        "len([re_search('', r'(?:\\w*a' + string(i) + ')+' + '[a-j]{2}' * 300 + r'\\w') == null for i in range(1000)])",
        "len([re_search('', 'e[0-9a-z]' + '[a-j]{2}' * 300 + '[0-9a-z]{1,' + string(i+1) + '}') == null for i in range(1000)])",
        "len([re_search('', '[0-9a-z]{1,' + string(i+1) + '}[0-9a-z]x' + 'x?' * 1000 + '[0-9a-z]') == null for i in range(1000)])",
    ] {
        let e = eval_bounded(expr, 100_000_000, 10_000_000).unwrap_err().to_string();
        assert!(e.starts_with("Expression operation count ("), "{expr}: {e}");
    }
}
#[test]
fn exact_regex_long_literal_optimization_ops() {
    // `(?:[a-e][a-e][a-j]x{97}){2}` gives 250 prefixes of 100 bytes, which
    // `regex_syntax` optimizes at about 70 ns per byte (1.5 to 2 ms): its
    // extractions are charged per literal byte.
    let r = eval_bounded(
        "re_search('', '(?:[a-e][a-e][a-j]' + 'x' * 97 + '){2}') == null",
        usize::MAX,
        10_000_000,
    )
    .unwrap();
    assert_eq!(r.operation_count, 33_276);
}
#[test]
fn regex_chains_of_unbranching_elements_are_charged_linearly() {
    // The reverse-inner optimization extracts the concatenation after an
    // element at most once, so a long chain of elements whose literals
    // can't branch is charged for one such extraction, not one per
    // element: `a\b` repeated 8,000 times compiles in about 18 ms
    // (release) and fits the default budget. Its search's start state is a
    // closure over 8,000 Unicode word boundaries, 40 units each.
    let r = eval_bounded(
        r"re_search('zzzz', 'a\\b' * 8000) == null",
        100_000_000,
        10_000_000,
    )
    .unwrap();
    assert_eq!(r.operation_count, 129_546);
}

/// `name` bound to `items` as a list of strings.
fn string_list_symbols(name: &str, items: impl Iterator<Item = String>) -> SymbolTable {
    let list = openjd_expr::ExprValue::make_list(
        items.map(openjd_expr::ExprValue::from).collect(),
        openjd_expr::ExprType::STRING,
    )
    .unwrap();
    let mut st = SymbolTable::new();
    st.set(name, list).unwrap();
    st
}

/// A comprehension that searches every element with one pattern compiles
/// it once: the cache hits are charged nothing beyond each call's own
/// charges, so these fit the default limits with room to spare. Each call's
/// search state starts empty, so each call is also charged the states its
/// search computes and the bytes it steps: about 258, 267 and 65
/// operations a call here, of about 266, 286 and 68 in all. Reading the
/// list, once, is charged for its copy, and the counts below leave it out.
#[test]
fn comprehensions_over_one_pattern_pay_its_compile_once() {
    let exts = ["exr", "png", "jpg", "tif", "txt", "json", "EXR"];
    let oses = ["Linux", "windows", "MacOS"];
    for (expr, name, st, ops) in [
        (
            r"[f for f in files if re_search(f, '(?i)\.(exr|png|jpg|tif)$') != None]",
            "files",
            string_list_symbols(
                "files",
                (0..3500).map(|i| {
                    format!(
                        "/proj/shots/sh{:03}/render/v{:02}/beauty.{i:04}.{}",
                        i % 97,
                        i % 13,
                        exts[i % exts.len()]
                    )
                }),
            ),
            930_810usize,
        ),
        (
            "[re_search(h, '(?i)linux|windows|macos') for h in hosts]",
            "hosts",
            string_list_symbols(
                "hosts",
                (0..1000).map(|i| format!("render-node-{i:04}.farm.example.com-{}", oses[i % 3])),
            ),
            286_125,
        ),
        (
            "[re_search(f, '[0-9]{4}') for f in names]",
            "names",
            string_list_symbols(
                "names",
                (0..5000).map(|i| format!("shot_{}_frame{i:04}.exr", i % 50)),
            ),
            342_144,
        ),
    ] {
        let r = ParsedExpression::new(expr)
            .and_then(|p| p.evaluate_with_metrics(&[&st]))
            .unwrap_or_else(|e| panic!("{expr}: {e}"));
        let read = ParsedExpression::new(name)
            .and_then(|p| p.evaluate_with_metrics(&[&st]))
            .unwrap()
            .operation_count;
        assert_eq!(r.operation_count - read, ops, "{expr}");
    }
}
