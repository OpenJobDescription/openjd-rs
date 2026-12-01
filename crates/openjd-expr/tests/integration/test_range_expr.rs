// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Tests ported from Python test_range_expr.py

use openjd_expr::{ExprValue, ParsedExpression, RangeExpr, SymbolTable};
use std::time::Duration;

use crate::test_range_expr_canonical::within_deadline;

fn eval(expr: &str) -> ExprValue {
    ParsedExpression::new(expr)
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap()
}
fn eval_with(expr: &str, st: &SymbolTable) -> ExprValue {
    ParsedExpression::new(expr)
        .and_then(|p| p.evaluate(st))
        .unwrap()
}

fn assert_err(expr: &str, expected: &[&str]) {
    let e = ParsedExpression::new(expr)
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap_err()
        .to_string();
    let joined = expected.concat();
    assert!(e.contains(&joined), "got:\n{e}\nexpected:\n{joined}");
}

#[test]
fn range_expr_from_string() {
    assert!(matches!(
        eval("range_expr('1-10')"),
        ExprValue::RangeExpr(_)
    ));
}
#[test]
fn range_expr_len() {
    assert_eq!(eval("len(range_expr('1-10'))").to_display_string(), "10");
}
#[test]
fn range_expr_subscript_0() {
    assert_eq!(eval("range_expr('1-10')[0]").to_display_string(), "1");
}
#[test]
fn range_expr_subscript_9() {
    assert_eq!(eval("range_expr('1-10')[9]").to_display_string(), "10");
}
#[test]
fn range_expr_subscript_neg() {
    assert_eq!(eval("range_expr('1-10')[-1]").to_display_string(), "10");
}
#[test]
fn range_expr_subscript_oob() {
    assert_err(
        "range_expr('1-10')[100]",
        &[
            "Index 100 out of bounds for range_expr of length 10\n",
            "  range_expr('1-10')[100]\n",
            "  ~~~~~~~~~~~~~~~~~~^~~~~",
        ],
    );
}
#[test]
fn range_expr_to_list() {
    assert_eq!(
        eval("list(range_expr('1-5'))").to_display_string(),
        "[1, 2, 3, 4, 5]"
    );
}
#[test]
fn range_expr_to_string() {
    assert_eq!(
        eval("string(range_expr('1-5,10-15'))").to_display_string(),
        "1-5,10-15"
    );
}
#[test]
fn range_expr_with_step() {
    assert_eq!(
        eval("list(range_expr('1-10:2'))").to_display_string(),
        "[1, 3, 5, 7, 9]"
    );
}

#[test]
fn range_expr_from_symtab() {
    let mut st = SymbolTable::new();
    st.set(
        "Param.Frames",
        ExprValue::RangeExpr("1-100:10".parse::<RangeExpr>().unwrap()),
    )
    .unwrap();
    assert_eq!(eval_with("Param.Frames[0]", &st).to_display_string(), "1");
    assert_eq!(
        eval_with("len(Param.Frames)", &st).to_display_string(),
        "10"
    );
}

#[test]
fn range_expr_invalid() {
    assert_err(
        "range_expr('not-a-range')",
        &[
            "Expected integer in 'not-a-range'\n",
            "  range_expr('not-a-range')\n",
            "  ^~~~~~~~~~~~~~~~~~~~~~~~~",
        ],
    );
}
#[test]
fn range_expr_empty() {
    assert_err(
        "range_expr('')",
        &[
            "Empty expression\n",
            "  range_expr('')\n",
            "  ^~~~~~~~~~~~~~",
        ],
    );
}
#[test]
fn range_expr_from_list() {
    assert!(matches!(
        eval("range_expr([1, 2, 3])"),
        ExprValue::RangeExpr(_)
    ));
}
#[test]
fn range_expr_empty_list() {
    assert_err(
        "range_expr([])",
        &[
            "range_expr() requires at least one value\n",
            "  range_expr([])\n",
            "  ^~~~~~~~~~~~~~",
        ],
    );
}

#[test]
fn range_expr_in_comp() {
    assert_eq!(
        eval("[x * 2 for x in range_expr('1-5')]").to_display_string(),
        "[2, 4, 6, 8, 10]"
    );
}
#[test]
fn range_expr_comp_filter() {
    assert_eq!(
        eval("[x for x in range_expr('1-10') if x > 5]").to_display_string(),
        "[6, 7, 8, 9, 10]"
    );
}

#[test]
fn range_expr_min() {
    assert_eq!(eval("min(range_expr('5-10'))").to_display_string(), "5");
}
#[test]
fn range_expr_max() {
    assert_eq!(eval("max(range_expr('5-10'))").to_display_string(), "10");
}
#[test]
fn range_expr_sum() {
    assert_eq!(eval("sum(range_expr('1-5'))").to_display_string(), "15");
}

#[test]
fn range_expr_sum_negative_overflow_is_error() {
    // Opposite-sign branch of the checked accumulation: summing large
    // negative values must underflow to a clean error, not a panic.
    assert_err(
        "sum(range_expr('-4611686018427387900--4611686018427387000'))",
        &["Integer overflow: result is outside the 64-bit signed range"],
    );
}

#[test]
fn range_expr_sum_overflow_is_error() {
    // Regression: the RangeExpr branch of sum() used an unchecked
    // `r.iter().sum::<i64>()` (debug panic "attempt to add with overflow").
    // 901 values near 2^62 sum far past i64::MAX; must be a clean error.
    assert_err(
        "sum(range_expr('4611686018427387000-4611686018427387900'))",
        &[
            "Integer overflow: result is outside the 64-bit signed range\n",
            "  sum(range_expr('4611686018427387000-4611686018427387900'))\n",
            "  ^~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
        ],
    );
}

// === Additional range_expr tests ===
#[test]
fn range_expr_from_list_v2() {
    let r = ParsedExpression::new("range_expr([1, 2, 3])")
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap();
    assert!(matches!(r, ExprValue::RangeExpr(_)));
}
#[test]
fn range_expr_min_v2() {
    let mut st = SymbolTable::new();
    st.set(
        "R",
        ExprValue::RangeExpr("3-7".parse::<RangeExpr>().unwrap()),
    )
    .unwrap();
    assert_eq!(
        ParsedExpression::new("min(R)")
            .and_then(|p| p.evaluate(&st))
            .unwrap()
            .to_display_string(),
        "3"
    );
}
#[test]
fn range_expr_max_v2() {
    let mut st = SymbolTable::new();
    st.set(
        "R",
        ExprValue::RangeExpr("3-7".parse::<RangeExpr>().unwrap()),
    )
    .unwrap();
    assert_eq!(
        ParsedExpression::new("max(R)")
            .and_then(|p| p.evaluate(&st))
            .unwrap()
            .to_display_string(),
        "7"
    );
}
#[test]
fn range_expr_sum_v2() {
    let mut st = SymbolTable::new();
    st.set(
        "R",
        ExprValue::RangeExpr("1-3".parse::<RangeExpr>().unwrap()),
    )
    .unwrap();
    let r = ParsedExpression::new("sum(R)")
        .and_then(|p| p.evaluate(&st))
        .unwrap();
    assert_eq!(r.to_display_string(), "6");
}

// === RangeExpr::get() with negative indexing ===
#[test]
fn range_get_positive() {
    let r = "1-5,10-15".parse::<RangeExpr>().unwrap();
    assert_eq!(r.get(0), Some(1));
    assert_eq!(r.get(4), Some(5));
    assert_eq!(r.get(5), Some(10));
    assert_eq!(r.get(10), Some(15));
}
#[test]
fn range_get_negative() {
    let r = "1-5,10-15".parse::<RangeExpr>().unwrap();
    assert_eq!(r.get(-1), Some(15));
    assert_eq!(r.get(-6), Some(10));
    assert_eq!(r.get(-7), Some(5));
    assert_eq!(r.get(-11), Some(1));
}
#[test]
fn range_get_oob() {
    let r = "1-5".parse::<RangeExpr>().unwrap();
    assert_eq!(r.get(5), None);
    assert_eq!(r.get(-6), None);
}

// === RangeExpr::contains() via binary search ===
#[test]
fn range_contains_hit() {
    let r = "1-5,10-15,100-200".parse::<RangeExpr>().unwrap();
    assert!(r.contains(1));
    assert!(r.contains(5));
    assert!(r.contains(12));
    assert!(r.contains(100));
    assert!(r.contains(200));
}
#[test]
fn range_contains_miss() {
    let r = "1-5,10-15,100-200".parse::<RangeExpr>().unwrap();
    assert!(!r.contains(0));
    assert!(!r.contains(6));
    assert!(!r.contains(99));
    assert!(!r.contains(201));
}
#[test]
fn range_contains_stepped() {
    let r = "1-10:2".parse::<RangeExpr>().unwrap(); // 1,3,5,7,9
    assert!(r.contains(1));
    assert!(r.contains(9));
    assert!(!r.contains(2));
    assert!(!r.contains(10));
}

// === RangeExprError ===
use openjd_expr::RangeExprError;

#[test]
fn range_expr_error_display() {
    let e = RangeExprError::new("1-5,bad", "Unexpected 'b'");
    assert_eq!(e.to_string(), "Unexpected 'b': '1-5,bad'");
}
#[test]
fn range_expr_error_with_position() {
    let e = RangeExprError::at("1-5,bad", "Unexpected 'b'", 4);
    assert_eq!(e.to_string(), "Unexpected 'b' in '1-5,bad' after '1-5,'");
}

// === Display format tests ===

#[test]
fn display_single_value() {
    assert_eq!("5".parse::<RangeExpr>().unwrap().to_string(), "5");
}

#[test]
fn display_two_consecutive_as_comma() {
    // Two consecutive integers with step 1 display as "7,8" (matching Python: len==2 → comma form)
    assert_eq!("7-8".parse::<RangeExpr>().unwrap().to_string(), "7,8");
}

#[test]
fn display_two_nonconsecutive_as_comma() {
    // Two non-consecutive integers should display as "3,7"
    assert_eq!("3,7".parse::<RangeExpr>().unwrap().to_string(), "3,7");
}

#[test]
fn display_contiguous_range() {
    assert_eq!("1-10".parse::<RangeExpr>().unwrap().to_string(), "1-10");
}

#[test]
fn display_stepped_range() {
    assert_eq!("1-10:2".parse::<RangeExpr>().unwrap().to_string(), "1-9:2");
}

#[test]
fn display_multi_range() {
    assert_eq!(
        "1-3,5,7-9".parse::<RangeExpr>().unwrap().to_string(),
        "1-3,5,7-9"
    );
}

// === Tests ported from Python that were missing in Rust ===

#[test]
fn range_expr_subscript_neg2() {
    assert_eq!(eval("range_expr('1-10')[-2]").to_display_string(), "9");
}

#[test]
fn range_expr_from_list_non_contiguous() {
    assert_eq!(
        eval("list(range_expr([1, 3, 5, 10]))").to_display_string(),
        "[1, 3, 5, 10]"
    );
}

#[test]
fn range_expr_from_list_duplicates() {
    assert_eq!(
        eval("string(range_expr([1, 1, 1]))").to_display_string(),
        "1"
    );
}

#[test]
fn range_expr_from_list_reverse() {
    assert_eq!(
        eval("string(range_expr([9, 8, 7, 6]))").to_display_string(),
        "6-9"
    );
}

#[test]
fn range_expr_comp_from_symtab() {
    let mut st = SymbolTable::new();
    st.set(
        "Frames",
        ExprValue::RangeExpr("1-100:10".parse::<RangeExpr>().unwrap()),
    )
    .unwrap();
    let result = eval_with("[f + 1000 for f in Frames]", &st);
    assert_eq!(
        result.to_display_string(),
        "[1001, 1011, 1021, 1031, 1041, 1051, 1061, 1071, 1081, 1091]"
    );
}

#[test]
fn range_expr_min_descending() {
    assert_eq!(eval("min(range_expr('10-5:-1'))").to_display_string(), "5");
}

#[test]
fn range_expr_min_comma_separated() {
    assert_eq!(eval("min(range_expr('1,5,10,3'))").to_display_string(), "1");
}

#[test]
fn range_expr_max_descending() {
    assert_eq!(eval("max(range_expr('10-5:-1'))").to_display_string(), "10");
}

#[test]
fn range_expr_max_comma_separated() {
    assert_eq!(
        eval("max(range_expr('1,5,10,3'))").to_display_string(),
        "10"
    );
}

#[test]
fn range_expr_sum_stepped() {
    assert_eq!(eval("sum(range_expr('1-10:2'))").to_display_string(), "25"); // 1+3+5+7+9
}

#[test]
fn range_expr_min_max_from_symtab() {
    let mut st = SymbolTable::new();
    st.set(
        "Frames",
        ExprValue::RangeExpr("10-50:5".parse::<RangeExpr>().unwrap()),
    )
    .unwrap();
    assert_eq!(eval_with("min(Frames)", &st).to_display_string(), "10");
    assert_eq!(eval_with("max(Frames)", &st).to_display_string(), "50");
}

#[test]
fn range_expr_max_correctness() {
    assert_eq!(eval("max(range_expr('1-10'))").to_display_string(), "10");
}

#[test]
fn range_expr_max_large_range_perf() {
    let start = std::time::Instant::now();
    assert_eq!(
        eval("max(range_expr('1-1000000000'))").to_display_string(),
        "1000000000"
    );
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_secs() < 1,
        "max(range_expr('1-1000000000')) took {elapsed:?}, expected < 1s"
    );
}

// === Value bounds: every i64 value, at most i64::MAX values ===
// A range accepts every i64 value, i64::MIN included, and at most
// MAX_RANGE_EXPR_LEN (i64::MAX) values so that len() and every index fit
// an int. Spans between values can exceed i64 (up to 2^64 - 1); the
// arithmetic over them must be exact. A step of -2^63 is rejected.

#[test]
fn i64_min_value_and_endpoint_accepted() {
    // (text, canonical form, values); openjd-model-for-python 0.14 writes
    // the same canonical text for each.
    let min = i64::MIN;
    let max = i64::MAX;
    let cases: &[(&str, &str, &[i64])] = &[
        ("-9223372036854775808", "-9223372036854775808", &[min]),
        (
            "-9223372036854775808--9223372036854775806",
            "-9223372036854775808--9223372036854775806",
            &[min, min + 1, min + 2],
        ),
        (
            "-9223372036854775806--9223372036854775808:-1",
            "-9223372036854775808--9223372036854775806",
            &[min, min + 1, min + 2],
        ),
        (
            "-9223372036854775808-9223372036854775807:9223372036854775807",
            "-9223372036854775808-9223372036854775806:9223372036854775807",
            &[min, -1, max - 1],
        ),
        // Two values 2^64 - 1 apart, the widest span.
        (
            "-9223372036854775808,9223372036854775807",
            "-9223372036854775808,9223372036854775807",
            &[min, max],
        ),
    ];
    for &(text, canonical, values) in cases {
        let r: RangeExpr = text.parse().unwrap();
        assert_eq!(r.to_vec(), values, "{text}");
        assert_eq!(r.to_string(), canonical, "{text}");
        // The canonical form parses back to the same value.
        assert_eq!(canonical.parse::<RangeExpr>().unwrap(), r, "{text}");
        assert_eq!(r.get(0), Some(min), "{text}");
        assert_eq!(r.get(-(values.len() as i64)), Some(min), "{text}");
        assert!(r.contains(min), "{text}");
    }
    assert_eq!(
        eval("range_expr([1, -9223372036854775807 - 1])").to_display_string(),
        "-9223372036854775808,1"
    );
    assert_eq!(
        eval("min(range_expr('-9223372036854775808-0:4611686018427387904'))").to_display_string(),
        "-9223372036854775808"
    );
    assert_eq!(
        eval("-9223372036854775807 - 1 in range_expr('-9223372036854775808,5')")
            .to_display_string(),
        "true"
    );
    assert_eq!(
        eval("sum(range_expr('-9223372036854775808,1'))").to_display_string(),
        "-9223372036854775807"
    );
    assert_err(
        "sum(range_expr('-9223372036854775808,-1'))",
        &[
            "Integer overflow: result is outside the 64-bit signed range\n",
            "  sum(range_expr('-9223372036854775808,-1'))\n",
            "  ^~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
        ],
    );
    // A slice whose two values are more than i64::MAX apart.
    assert_eq!(
        eval("range_expr('-9223372036854775808-9223372036854775807:9223372036854775807')[::2]")
            .to_display_string(),
        "-9223372036854775808,9223372036854775806"
    );
}

#[test]
fn i64_min_step_rejected_with_overflow_error() {
    // The step's positive magnitude, 2^63, does not fit an int.
    assert_err(
        "range_expr('0--9223372036854775808:-9223372036854775808')",
        &[
            "Integer overflow: result is outside the 64-bit signed range\n",
            "  range_expr('0--9223372036854775808:-9223372036854775808')\n",
            "  ^~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
        ],
    );
    assert_err(
        "range_expr('5-5:-9223372036854775808')",
        &[
            "Integer overflow: result is outside the 64-bit signed range\n",
            "  range_expr('5-5:-9223372036854775808')\n",
            "  ^~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
        ],
    );
}

#[test]
fn largest_count_from_i64_min_parses_and_indexes() {
    // i64::MAX values starting at i64::MIN end at -2: an implementation that
    // lists them never finishes.
    within_deadline(Duration::from_secs(10), || {
        let range: RangeExpr = "-9223372036854775808--2".parse().unwrap();
        assert_eq!(range.len(), openjd_expr::MAX_RANGE_EXPR_LEN);
        assert_eq!(range.get(0), Some(i64::MIN));
        assert_eq!(range.get(-1), Some(-2));
        assert_eq!(range.to_string(), "-9223372036854775808--2");
        // One more is too many, and so is the whole domain (2^64 values).
        for text in [
            "-9223372036854775808--1",
            "-9223372036854775808-9223372036854775807",
        ] {
            assert_eq!(
                text.parse::<RangeExpr>().unwrap_err().to_string(),
                "Range expression has too many values; the maximum is 9223372036854775807",
                "{text}"
            );
        }
    });
}

#[test]
fn more_than_max_len_values_rejected() {
    // 2^64 - 1 values in one element.
    assert_err(
        "range_expr('-9223372036854775807-9223372036854775807')",
        &[
            "Range expression has too many values; the maximum is 9223372036854775807\n",
            "  range_expr('-9223372036854775807-9223372036854775807')\n",
            "  ^~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
        ],
    );
    // 2^63 values in one element, one past the limit.
    assert_err(
        "range_expr('-9223372036854775807-0')",
        &["Range expression has too many values; the maximum is 9223372036854775807\n"],
    );
    // Each element is within the limit; together they are not.
    assert_err(
        "range_expr('-9223372036854775807--1,0')",
        &["Range expression has too many values; the maximum is 9223372036854775807\n"],
    );
}

#[test]
fn accept_single_huge_chunk() {
    // A single chunk with a very large logical length is allowed —
    // `RangeExpr` stores chunks symbolically, so the heap cost is O(1)
    // regardless of `end - start`. Only chunk count is capped. Under a
    // deadline: an implementation that lists the values never finishes.
    within_deadline(Duration::from_secs(10), || {
        let expr = "1-100000000000";
        let r = expr.parse::<RangeExpr>().unwrap();
        assert_eq!(r.ranges().len(), 1);
        assert_eq!(r.len(), 100_000_000_000);
    });
}

#[test]
fn slicing_consecutive_windows_stays_linear() {
    // `slice` visits only the runs its index span overlaps, after a binary
    // search for the first: cutting a range of R runs into R one-value
    // windows is O(R log R). Visiting every run per slice would be about
    // 2.5e9 run visits here.
    within_deadline(Duration::from_secs(10), || {
        let text: Vec<String> = (0..49_999i64).map(|k| (k * k).to_string()).collect();
        let r: RangeExpr = text.join(",").parse().unwrap();
        assert_eq!(r.ranges().len(), 49_999);
        for (i, want) in text.iter().enumerate() {
            let i = i as i64;
            assert_eq!(&r.slice(i, i + 1, 1).unwrap().to_string(), want);
        }
    });
}

#[test]
fn largest_count_parses_and_indexes() {
    // i64::MAX values: an implementation that lists them never finishes.
    within_deadline(Duration::from_secs(10), || {
        let max = i64::MAX;
        let range: RangeExpr = format!("1-{max}").parse().unwrap();
        assert_eq!(range.len(), openjd_expr::MAX_RANGE_EXPR_LEN);
        assert_eq!(range.get(-1), Some(max));
        assert_eq!(range.to_string(), format!("1-{max}"));
        // One more is too many.
        assert_eq!(
            format!("0-{max}")
                .parse::<RangeExpr>()
                .unwrap_err()
                .to_string(),
            "Range expression has too many values; the maximum is 9223372036854775807"
        );
    });
}

#[test]
fn widest_legal_range_exact_everywhere() {
    // i64::MAX values: an implementation that lists them never finishes.
    within_deadline(
        Duration::from_secs(10),
        widest_legal_range_exact_everywhere_body,
    );
}

fn widest_legal_range_exact_everywhere_body() {
    // The most values a range can hold, i64::MAX, spread over the whole
    // domain with step 2 (span 2^64 - 4, beyond i64). Every derived
    // quantity is exact — len, tail indexing, membership, min/max,
    // equality.
    let max = i64::MAX;
    let mut st = SymbolTable::new();
    st.set(
        "R",
        ExprValue::RangeExpr(format!("{}-{}:2", -max, max - 2).parse().unwrap()),
    )
    .unwrap();
    assert_eq!(
        eval_with("len(R)", &st).to_display_string(),
        "9223372036854775807"
    );
    assert_eq!(
        eval_with("R[-1]", &st).to_display_string(),
        (max - 2).to_string()
    );
    assert_eq!(
        eval_with("R[0]", &st).to_display_string(),
        (-max).to_string()
    );
    assert_eq!(eval_with("5 in R", &st).to_display_string(), "true");
    assert_eq!(eval_with("4 in R", &st).to_display_string(), "false");
    assert_eq!(
        eval_with("string(R)", &st).to_display_string(),
        "-9223372036854775807-9223372036854775805:2"
    );
    assert_eq!(
        eval_with("max(R)", &st).to_display_string(),
        (max - 2).to_string()
    );
    assert_eq!(
        eval_with("min(R)", &st).to_display_string(),
        (-max).to_string()
    );
    assert_eq!(eval_with("R == []", &st).to_display_string(), "false");
}

#[test]
fn widest_legal_range_slice_exact() {
    // i64::MAX values: an implementation that lists them never finishes.
    within_deadline(Duration::from_secs(10), widest_legal_range_slice_exact_body);
}

fn widest_legal_range_slice_exact_body() {
    // i64::MAX values ending at i64::MAX.
    let max = i64::MAX;
    let mut st = SymbolTable::new();
    st.set(
        "R",
        ExprValue::RangeExpr(format!("1-{max}").parse().unwrap()),
    )
    .unwrap();
    let sliced = eval_with("R[0:3]", &st).to_display_string();
    assert_eq!(sliced, "1-3");
    // Tail slice resolves against the exact length. (Two-element ranges
    // are written as two values.)
    let tail = eval_with("R[-2:]", &st).to_display_string();
    assert_eq!(tail, format!("{},{}", max - 1, max));
    // A stride whose spacing between the two selected values does not
    // fit i64 is still exact.
    let mut st = SymbolTable::new();
    st.set(
        "R",
        ExprValue::RangeExpr(format!("{}-{max}:{max}", -max).parse().unwrap()),
    )
    .unwrap();
    assert_eq!(
        eval_with("R[::2]", &st).to_display_string(),
        format!("{},{max}", -max)
    );
}

#[test]
fn reverse_slice_with_huge_step_single_element() {
    // A reverse step of huge magnitude visits only the start element,
    // and must not overflow the walk arithmetic.
    assert_eq!(
        eval("range_expr('1-5')[::-4611686018427387903]").to_display_string(),
        "[5]"
    );
}

#[test]
fn merge_at_value_bound_no_overflow() {
    // Two singletons adjacent at the top of the domain: canonicalization
    // compares their difference without overflow.
    let max = i64::MAX;
    let r: RangeExpr = format!("{},{}", max - 1, max).parse().unwrap();
    assert_eq!(r.len(), 2);
    assert_eq!(r.get(-1), Some(max));
}

#[test]
fn parse_duplicate_bound_singletons_overlap_error() {
    // Duplicates are an overlap error (and the merge check's end + step
    // stays in i64 at the domain edge).
    let max = i64::MAX;
    let expr = format!("range_expr('{max},{max}')");
    let e = ParsedExpression::new(&expr)
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap_err()
        .to_string();
    assert!(e.contains("overlapping ranges"), "got:\n{e}");
}

// === Regression tests: range containment by value equality ===

#[test]
fn float_in_range_matches_python() {
    assert_eq!(eval("1.0 in range_expr('1-3')").to_display_string(), "true");
    assert_eq!(
        eval("1.5 in range_expr('1-3')").to_display_string(),
        "false"
    );
    // `__contains__(range_expr, int | float)`: a string item has no
    // signature and is refused rather than reported as a non-member.
    let e = ParsedExpression::new("'a' in range_expr('1-3')")
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap_err()
        .message();
    assert!(
        e.contains("Cannot use 'in' operator: item of type string is not compatible with a range_expr container"),
        "got {e}"
    );
    assert_eq!(
        eval("4.0 not in range_expr('1-3')").to_display_string(),
        "true"
    );
}

// === Regression tests: reverse-slice stop clamping ===

#[test]
fn reverse_slice_huge_negative_stop_clamped() {
    // A stop far below -len must clamp to the -1 sentinel ("walk to
    // index 0"), not leave the reverse walk spinning through ~i64::MAX
    // uncharged below-zero indices.
    assert_eq!(
        eval("range_expr('1-5')[:-9223372036854775807:-1]").to_display_string(),
        "[5, 4, 3, 2, 1]"
    );
    // Same for a huge negative start.
    assert_eq!(
        eval("range_expr('1-5')[-9223372036854775807::-1]").to_display_string(),
        "[]"
    );
}

#[test]
fn list_and_string_reverse_slice_huge_negative_stop_clamped() {
    // Same clamp in the shared compute_slice_indices helper: list and
    // string reverse slices must not spin through uncharged
    // below-zero indices for stops far below -len.
    assert_eq!(
        eval("[1, 2, 3][:-9223372036854775807:-1]").to_display_string(),
        "[3, 2, 1]"
    );
    assert_eq!(
        eval("'abc'[:-9223372036854775807:-1]").to_display_string(),
        "cba"
    );
}

// === Regression tests: hashing on boundary values ===

#[test]
fn list_float_hash_consistent_with_exact_equality() {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    fn hash_of(v: &ExprValue) -> u64 {
        let mut h = DefaultHasher::new();
        v.hash(&mut h);
        h.finish()
    }
    // 2^63 as f64 is NOT exactly representable in i64, so it must hash
    // under the float tag in both the top-level Float arm and the
    // ListFloat arm — and a ListFloat must hash identically to the
    // equal ListList of the same floats (a == b requires
    // hash(a) == hash(b)).
    let boundary = 9223372036854775808.0f64; // 2^63
    let f = openjd_expr::value::Float64::with_str(boundary, "x".into()).unwrap();
    let list_float = ExprValue::ListFloat(vec![f.clone()]);
    // Externally constructed ListList holding the same float (ExprValue's
    // variants are public API): equality is generic across list variants,
    // so hashing must agree too.
    let list_list = ExprValue::ListList(
        vec![ExprValue::Float(f)],
        openjd_expr::types::ExprType::FLOAT,
        0,
    );
    assert!(matches!(list_list, ExprValue::ListList(..)));
    assert_eq!(list_float, list_list);
    assert_eq!(hash_of(&list_float), hash_of(&list_list));
}

#[test]
fn coerce_large_range_to_list_rejected() {
    // ExprValue::coerce runs outside any evaluation budget; a range
    // larger than the default operation limit must be rejected, not
    // materialized.
    let r: RangeExpr = "1-100000000".parse().unwrap();
    let v = ExprValue::RangeExpr(r);
    let err = v
        .coerce(
            &openjd_expr::types::ExprType::list(openjd_expr::types::ExprType::INT).unwrap(),
            openjd_expr::path_mapping::PathFormat::Posix,
        )
        .unwrap_err();
    assert!(err.contains("Cannot coerce range_expr"), "got: {err}");
    // A small range still coerces.
    let small = ExprValue::RangeExpr("1-3".parse::<RangeExpr>().unwrap());
    assert_eq!(
        small
            .coerce(
                &openjd_expr::types::ExprType::list(openjd_expr::types::ExprType::INT).unwrap(),
                openjd_expr::path_mapping::PathFormat::Posix,
            )
            .unwrap()
            .to_display_string(),
        "[1, 2, 3]"
    );
}

// === Regression tests: seventh review round ===

#[test]
fn from_values_far_apart_values_stay_singletons() {
    // The gap between two values can be up to 2^64 - 1, beyond i64: the
    // pair is two runs of one value, and computing the gap must not
    // overflow.
    let max = i64::MAX;
    for low in [-max, i64::MIN] {
        let r = RangeExpr::from_values(vec![low, max]).unwrap();
        assert_eq!(r.ranges().len(), 2);
        assert_eq!(r.get(0), Some(low));
        assert_eq!(r.get(1), Some(max));
    }
    // Three equally-spaced values form one run, whose step (i64::MAX)
    // always fits i64.
    let r = RangeExpr::from_values(vec![-max, 0, max]).unwrap();
    assert_eq!(r.ranges().len(), 1);
    assert_eq!(r.ranges()[0].step(), max);
    assert_eq!(r.get(-1), Some(max));
}

#[test]
fn i64_min_survives_serde_round_trip() {
    // Deserialization re-validates through IntRange::new, which accepts
    // i64::MIN as an endpoint.
    let r: RangeExpr = "-9223372036854775808,1-5".parse().unwrap();
    let json = serde_json::to_string(&r).unwrap();
    assert!(
        json.contains(r#""start":-9223372036854775808,"end":-9223372036854775808"#),
        "got: {json}"
    );
    assert_eq!(serde_json::from_str::<RangeExpr>(&json).unwrap(), r);
    let ir = openjd_expr::range_expr::IntRange::new(-9223372036854775806, i64::MIN, -2).unwrap();
    let json = serde_json::to_string(&ir).unwrap();
    assert_eq!(
        serde_json::from_str::<openjd_expr::range_expr::IntRange>(&json).unwrap(),
        ir
    );
}

#[test]
fn int_range_deserialize_revalidates_invariants() {
    // Fields are private, and the manual Deserialize implementation
    // re-validates serialized input through IntRange::new.
    let err = serde_json::from_str::<openjd_expr::range_expr::IntRange>(
        r#"{"start": 0, "end": 1, "step": 0}"#,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("step must not be zero"),
        "got: {err}"
    );
    // A descending pair is rejected rather than corrupting invariants.
    assert!(serde_json::from_str::<openjd_expr::range_expr::IntRange>(
        r#"{"start": 5, "end": 1, "step": 1}"#,
    )
    .is_err());
}
