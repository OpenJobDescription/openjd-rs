// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! String functions charge for every string argument they read in full,
//! and their work to read those arguments stays within a small factor of
//! what they charge.
//!
//! `strip`, `lstrip` and `rstrip` with a `chars` argument test each
//! character of the string against `chars`; the substring functions
//! (`find`, `rfind`, `index`, `rindex`, `count`, `split`, `rsplit`) prepare
//! their search over the whole substring, even one longer than the string.
//! Each charges `ceil((len(s) + len(arg)) / 256)` string operations, plus
//! the call's own operation. `replace` charges
//! `ceil(max(len(s) + len(old), len(output)) / 256)`.

use openjd_expr::*;
use std::time::Duration;

/// Evaluate `expr` with `S` and `CH` bound to the given strings.
fn eval_with(expr: &str, s: &str, ch: &str) -> Result<EvalResult, ExpressionError> {
    let mut st = SymbolTable::new();
    st.set("S", ExprValue::String(s.to_string())).unwrap();
    st.set("CH", ExprValue::String(ch.to_string())).unwrap();
    ParsedExpression::new(expr)?.evaluate_with_metrics(&[&st])
}

fn ops(expr: &str, s: &str, ch: &str) -> usize {
    eval_with(expr, s, ch)
        .unwrap_or_else(|e| panic!("{expr}: {e}"))
        .operation_count
}

/// One call reading `s` and `arg`: the call plus their string operations.
fn charge(s: &str, arg: &str) -> usize {
    1 + (s.len() + arg.len()).div_ceil(256)
}

// ── Exact operation counts ──

#[test]
fn strip_family_charges_the_chars_argument() {
    // 1,000 bytes of string and 1,001 bytes of chars: 8 string operations
    // for both together, where the string alone is 4.
    let s = "a".repeat(1000);
    let ch = format!("{}a", "b".repeat(1000));
    for f in ["strip", "lstrip", "rstrip"] {
        let expr = format!("{f}(S, CH)");
        assert_eq!(ops(&expr, &s, &ch), charge(&s, &ch), "{expr}");
        assert_eq!(ops(&expr, &s, &ch), 9, "{expr}");
        // The method form is the same call.
        let method = format!("S.{f}(CH)");
        assert_eq!(ops(&method, &s, &ch), 9, "{method}");
    }
}

#[test]
fn strip_family_without_chars_charges_the_string_only() {
    let s = format!("  {}  ", "a".repeat(1000));
    for f in ["strip", "lstrip", "rstrip"] {
        let expr = format!("{f}(S)");
        assert_eq!(ops(&expr, &s, ""), 1 + s.len().div_ceil(256), "{expr}");
        // Exactly one 256-byte block, and one byte more.
        assert_eq!(ops(&expr, &" ".repeat(256), ""), 2, "{expr}");
        assert_eq!(ops(&expr, &" ".repeat(257), ""), 3, "{expr}");
    }
}

#[test]
fn strip_family_charges_each_argument_once_together() {
    // 256 + 256 bytes is 2 string operations, not 1 + 1 rounded up apart
    // and not the string's 1 alone.
    let s = "a".repeat(256);
    let ch = "b".repeat(256);
    assert_eq!(ops("strip(S, CH)", &s, &ch), 3);
    // 1 + 1 byte rounds up to one operation.
    assert_eq!(ops("strip(S, CH)", "a", "a"), 2);
    // An empty chars charges the string alone and trims nothing.
    assert_eq!(ops("strip(S, CH)", &s, ""), 2);
}

#[test]
fn substring_functions_charge_the_substring() {
    // A substring far longer than the string: on its own, the string is one
    // string operation.
    let s = "a";
    let long = "b".repeat(10_000);
    let want = charge(s, &long);
    assert_eq!(want, 41);
    for expr in [
        "find(S, CH)",
        "rfind(S, CH)",
        "count(S, CH)",
        "split(S, CH)",
        "rsplit(S, CH)",
        "split(S, CH, 1)",
        "rsplit(S, CH, 1)",
        "S.find(CH)",
        "S.count(CH)",
        "S.split(CH)",
    ] {
        assert_eq!(ops(expr, s, &long), want, "{expr}");
    }
    // replace reads `old`; the output is the string, unchanged.
    assert_eq!(ops("replace(S, CH, 'x')", s, &long), want);
    // index and rindex charge before reporting the substring missing.
    for f in ["index", "rindex"] {
        let mut st = SymbolTable::new();
        st.set("S", ExprValue::String(s.to_string())).unwrap();
        st.set("CH", ExprValue::String(long.clone())).unwrap();
        let limit = want - 1;
        let e = ParsedExpression::new(&format!("{f}(S, CH)"))
            .unwrap()
            .with_operation_limit(limit)
            .evaluate_with_metrics(&[&st])
            .unwrap_err();
        assert!(
            e.to_string().starts_with(&format!(
                "Expression operation count ({}) exceeded limit ({limit})",
                want
            )),
            "{f}: {e}"
        );
    }
}

#[test]
fn substring_functions_charge_nothing_extra_for_a_substring_in_the_last_block() {
    // A substring within the string's last 256-byte block adds nothing.
    let s = "a".repeat(1000);
    assert_eq!(ops("find(S, CH)", &s, "aa"), 1 + 1000usize.div_ceil(256));
    assert_eq!(ops("count(S, CH)", &s, "aa"), 5);
    assert_eq!(ops("split(S, CH)", &s, "aa"), 5);
}

#[test]
fn substring_functions_charge_the_sum_of_both_lengths() {
    // 256 + 256 bytes is 2 string operations; either length alone, or the
    // larger of the two, is 1.
    let s = "a".repeat(256);
    for expr in [
        "find(S, CH)",
        "rfind(S, CH)",
        "index(S, CH)",
        "rindex(S, CH)",
        "count(S, CH)",
        "split(S, CH)",
        "rsplit(S, CH)",
        "split(S, CH, 1)",
        "rsplit(S, CH, 1)",
        "replace(S, CH, 'x')",
    ] {
        assert_eq!(ops(expr, &s, &s), 3, "{expr}");
    }
}

#[test]
fn replace_charges_the_output_when_it_is_larger() {
    // 256 replacements of 1 byte by 4: the output is 1,024 bytes, 4 string
    // operations, more than the 257 bytes read.
    let s = "a".repeat(256);
    assert_eq!(ops("replace(S, CH, 'bbbb')", &s, "a"), 5);
}

// ── The chars set's memory ──

fn strip_with_limits(ch: &str, ops: usize, mem: usize) -> Result<EvalResult, ExpressionError> {
    let mut st = SymbolTable::new();
    st.set("S", ExprValue::String("x".to_string())).unwrap();
    st.set("CH", ExprValue::String(ch.to_string())).unwrap();
    ParsedExpression::new("strip(S, CH)")?
        .with_operation_limit(ops)
        .with_memory_limit(mem)
        .evaluate_with_metrics(&[&st])
}

#[test]
fn strip_chars_set_checks_memory_for_its_non_ascii_characters() {
    // 1,000 non-ASCII characters are held as 4,000 bytes of `char`.
    let non_ascii = "é".repeat(1000);
    let e = strip_with_limits(&non_ascii, 1_000_000, 3_000).unwrap_err();
    assert_eq!(
        e.to_string().lines().next(),
        Some("Expression memory usage (4000 bytes) exceeded limit (3000 bytes)"),
        "{e}"
    );
    assert!(strip_with_limits(&non_ascii, 1_000_000, 4_000).is_ok());
    // ASCII characters take the table, which needs no allocation: 2,000 of
    // them, 8,000 bytes as `char`, fit under the same limit.
    let ascii = "b".repeat(2000);
    assert_eq!(
        strip_with_limits(&ascii, 1_000_000, 3_000)
            .unwrap()
            .value
            .to_display_string(),
        "x"
    );
}

#[test]
fn strip_charges_operations_before_building_the_chars_set() {
    // Over both limits: the operation limit is reported, because the call
    // charges for reading chars before it allocates the set.
    let e = strip_with_limits(&"é".repeat(1000), 2, 3_000).unwrap_err();
    assert_eq!(
        e.to_string().lines().next(),
        Some("Expression operation count (9) exceeded limit (2)"),
        "{e}"
    );
}

// ── Results match Python's str methods ──

#[test]
fn strip_family_results_match_python() {
    // (s, chars, strip, lstrip, rstrip), each checked with CPython 3.12.
    let cases: &[(&str, &str, &str, &str, &str)] = &[
        ("xxhelloxx", "x", "hello", "helloxx", "xxhello"),
        ("abcHELLOcba", "cab", "HELLO", "HELLOcba", "abcHELLO"),
        ("aaaa", "a", "", "", ""),
        ("hello", "", "hello", "hello", "hello"),
        ("", "abc", "", "", ""),
        ("ééaéé", "é", "a", "aéé", "ééa"),
        (
            "日本語テキスト日本",
            "日本",
            "語テキスト",
            "語テキスト日本",
            "日本語テキスト",
        ),
        ("🎉a🎉", "🎉", "a", "a🎉", "🎉a"),
        ("abéba", "aébb", "", "", ""),
        ("\u{7f}x\u{80}", "\u{7f}\u{80}", "x", "x\u{80}", "\u{7f}x"),
        ("  hi  ", "  ", "hi", "hi  ", "  hi"),
        // Non-ASCII chars out of code-point order.
        ("本x本", "本日", "x", "x本", "本x"),
        ("🎉x🎉", "🎉é", "x", "x🎉", "🎉x"),
        ("éxé", "é\u{100}a", "x", "xé", "éx"),
    ];
    for &(s, ch, both, left, right) in cases {
        for (f, want) in [("strip", both), ("lstrip", left), ("rstrip", right)] {
            let got = eval_with(&format!("{f}(S, CH)"), s, ch)
                .unwrap()
                .value
                .to_display_string();
            assert_eq!(got, want, "{f}({s:?}, {ch:?})");
        }
    }
}

// ── Linear work ──

/// How much larger the second size is than the first in [`assert_linear`].
const SCALE: usize = 8;

/// Fail unless `run` on `SCALE * n` takes less than `2 * SCALE` times as
/// long as on `n`, and less than `ceiling` outright. Linear work gives a
/// ratio near `SCALE`; quadratic work gives one near `SCALE * SCALE`. Each
/// size's time is its fastest of three runs, measured by [`thread_time`].
/// The ceiling fails a quadratic implementation on its first large run
/// rather than waiting for three.
fn assert_linear(what: &str, n: usize, ceiling: Duration, run: impl Fn(usize)) {
    let time = |size: usize| {
        let started = thread_time();
        run(size);
        thread_time().saturating_sub(started)
    };
    let (mut t_small, mut t_large) = (Duration::MAX, Duration::MAX);
    for _ in 0..3 {
        t_small = t_small.min(time(n));
        let large = time(SCALE * n);
        assert!(
            large < ceiling,
            "{what}: {} took {large:?}, over {ceiling:?}: is the work quadratic in it?",
            SCALE * n
        );
        t_large = t_large.min(large);
    }
    let ratio = t_large.as_secs_f64() / t_small.as_secs_f64().max(1e-9);
    assert!(
        ratio < (2 * SCALE) as f64,
        "{what}: {SCALE}x the size took {ratio:.1}x the time ({t_small:?} for {n}, {t_large:?} \
         for {}): is the work quadratic in it?",
        SCALE * n
    );
}

/// The CPU time the calling thread has used (`CLOCK_THREAD_CPUTIME_ID`) on
/// Unix, and the wall clock elsewhere. A thread waiting for a CPU on a
/// loaded host uses no CPU time, so the two sizes keep their ratio there.
#[cfg(unix)]
fn thread_time() -> Duration {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a valid, writable timespec for the call to fill in.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
    assert_eq!(rc, 0, "clock_gettime: {}", std::io::Error::last_os_error());
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

/// See the Unix [`thread_time`].
#[cfg(not(unix))]
fn thread_time() -> Duration {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed()
}

#[test]
fn strip_family_with_chars_is_linear() {
    // Every character of S is tested against CH, and the one character of
    // CH that S holds comes last: 160,000 characters take 2 s on a
    // quadratic implementation in an optimized build.
    for f in ["strip", "lstrip", "rstrip"] {
        let expr = ParsedExpression::new(&format!("{f}(S, CH)")).unwrap();
        assert_linear(f, 20_000, Duration::from_secs(2), |n| {
            let mut st = SymbolTable::new();
            st.set("S", ExprValue::String("a".repeat(n))).unwrap();
            st.set("CH", ExprValue::String(format!("{}a", "b".repeat(n))))
                .unwrap();
            let r = expr.evaluate_with_metrics(&[&st]).unwrap();
            assert_eq!(r.value.to_display_string(), "");
        });
    }
}

#[test]
fn strip_family_with_non_ascii_chars_is_linear() {
    // The same with non-ASCII characters, which take the sorted-set path.
    // S repeats the largest character of CH, so it sorts last in the set:
    // a scan of the set from the start costs its whole length per lookup.
    let pool: Vec<char> = (0x4e00u32..0x4e00 + 40_000)
        .filter_map(char::from_u32)
        .collect();
    for f in ["strip", "lstrip", "rstrip"] {
        let expr = ParsedExpression::new(&format!("{f}(S, CH)")).unwrap();
        assert_linear(f, 4_000, Duration::from_secs(2), |n| {
            let ch: String = pool[..n].iter().collect();
            let mut st = SymbolTable::new();
            st.set("S", ExprValue::String(pool[n - 1].to_string().repeat(n)))
                .unwrap();
            st.set("CH", ExprValue::String(ch)).unwrap();
            let r = expr.evaluate_with_metrics(&[&st]).unwrap();
            assert_eq!(r.value.to_display_string(), "");
        });
    }
}
