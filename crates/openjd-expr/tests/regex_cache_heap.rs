// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Heap measurements of the evaluator's regex cache and of a capture
//! search, through a counting global allocator. They are one test, run in
//! sequence, so no other test's allocations reach the counters.

use openjd_expr::function_library::PortableRegex;
use openjd_expr::function_library::{EvalContext, FunctionLibrary};
use openjd_expr::path_mapping::PathFormat;
use openjd_expr::profile::ExprProfile;
use openjd_expr::{ExprValue, ExpressionError, ParsedExpression, SymbolTable};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

struct Counting;
static CUR: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
/// Every byte allocated, never decreased.
static TOTAL: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every method forwards to `System` with the same arguments and
// only adds bookkeeping on the counters.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        // SAFETY: as for `System.alloc`; the caller upholds its contract.
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            TOTAL.fetch_add(l.size(), Relaxed);
            PEAK.fetch_max(CUR.fetch_add(l.size(), Relaxed) + l.size(), Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: as for `System.dealloc`; the caller upholds its contract.
        unsafe { System.dealloc(p, l) };
        CUR.fetch_sub(l.size(), Relaxed);
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        // SAFETY: as for `System.realloc`; the caller upholds its contract.
        let q = unsafe { System.realloc(p, l, n) };
        if !q.is_null() {
            TOTAL.fetch_add(n.saturating_sub(l.size()), Relaxed);
            if n >= l.size() {
                PEAK.fetch_max(CUR.fetch_add(n - l.size(), Relaxed) + n - l.size(), Relaxed);
            } else {
                CUR.fetch_sub(l.size() - n, Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// The heap a host function saw: before and after its memory check.
static BEFORE: AtomicUsize = AtomicUsize::new(0);
static AFTER: AtomicUsize = AtomicUsize::new(0);

const LIMIT: usize = 8 << 20;

fn string_arg(args: &[ExprValue]) -> Result<&str, ExpressionError> {
    match &args[0] {
        ExprValue::String(p) => Ok(p),
        _ => Err(ExpressionError::new("requires a string")),
    }
}

/// `check(P, lease)`: with `lease`, hold the portable regex for `P`; then
/// ask for all but 1,000 bytes of the limit, recording the heap around the
/// check. Returns whether the check passed.
fn check(ctx: &mut dyn EvalContext, args: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
    let pattern = string_arg(args)?;
    let lease = match &args[1] {
        ExprValue::Bool(true) => Some(ctx.get_or_compile_portable_regex(pattern, false)?),
        _ => None,
    };
    BEFORE.store(CUR.load(Relaxed), Relaxed);
    let passed = ctx.check_memory(LIMIT - 1000).is_ok();
    AFTER.store(CUR.load(Relaxed), Relaxed);
    drop(lease);
    Ok(ExprValue::Bool(passed))
}

/// `host(P, hold)`: compile `P` through the host path, which caches it,
/// and with `hold`, run the check of `check` while holding the clone.
fn host(ctx: &mut dyn EvalContext, args: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
    let clone = ctx.get_or_compile_regex(string_arg(args)?)?;
    if args[1] != ExprValue::Bool(true) {
        return Ok(ExprValue::Bool(true));
    }
    BEFORE.store(CUR.load(Relaxed), Relaxed);
    let passed = ctx.check_memory(LIMIT - 1000).is_ok();
    AFTER.store(CUR.load(Relaxed), Relaxed);
    drop(clone);
    Ok(ExprValue::Bool(passed))
}

/// `heap()`: the heap now, net of the value it returns.
fn heap(_ctx: &mut dyn EvalContext, _args: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
    Ok(ExprValue::Int(i64::try_from(CUR.load(Relaxed)).unwrap()))
}

/// Bytes allocated by 20 cache hits in `hits`: portable, then host.
static HIT_BYTES: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

/// `hits(P)`: look `P` up once through each hook, then 20 times more,
/// recording what the 20 hits allocated in `HIT_BYTES`.
fn hits(ctx: &mut dyn EvalContext, args: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
    let p = string_arg(args)?;
    drop(ctx.get_or_compile_portable_regex(p, false)?);
    let before = TOTAL.load(Relaxed);
    for _ in 0..20 {
        drop(ctx.get_or_compile_portable_regex(p, false)?);
    }
    HIT_BYTES[0].store(TOTAL.load(Relaxed) - before, Relaxed);
    drop(ctx.get_or_compile_regex(p)?);
    let before = TOTAL.load(Relaxed);
    for _ in 0..20 {
        drop(ctx.get_or_compile_regex(p)?);
    }
    HIT_BYTES[1].store(TOTAL.load(Relaxed) - before, Relaxed);
    Ok(ExprValue::Bool(true))
}

fn library() -> FunctionLibrary {
    let mut lib = (*FunctionLibrary::for_profile(&ExprProfile::current())).clone();
    lib.register_sig("check", "(string, bool) -> bool", check)
        .unwrap();
    lib.register_sig("host", "(string, bool) -> bool", host)
        .unwrap();
    lib.register_sig("heap", "() -> int", heap).unwrap();
    lib.register_sig("hits", "(string) -> bool", hits).unwrap();
    lib
}

fn run(lib: &FunctionLibrary, expr: &str, mem: usize) -> Result<ExprValue, ExpressionError> {
    let st = SymbolTable::new();
    ParsedExpression::new(expr).and_then(|p| {
        p.with_library(lib)
            .with_memory_limit(mem)
            .evaluate_with_metrics(&[&st])
            .map(|r| r.value)
    })
}

/// A context that measures each built-in call's search: the first memory
/// check after the compile is the search state's projection, and the heap
/// the search allocates is measured from there to the next check.
struct SearchHeapCtx;
static ARMED: AtomicBool = AtomicBool::new(false);
static MEASURING: AtomicBool = AtomicBool::new(false);
static SEARCH_BASE: AtomicUsize = AtomicUsize::new(0);
static SEARCH_BYTES: AtomicUsize = AtomicUsize::new(0);
static SEARCH_PEAK: AtomicUsize = AtomicUsize::new(0);
/// `SearchHeapCtx` refuses a memory check of more than this many bytes.
static FAIL_ABOVE: AtomicUsize = AtomicUsize::new(usize::MAX);
impl EvalContext for SearchHeapCtx {
    fn path_format(&self) -> PathFormat {
        PathFormat::Posix
    }
    fn count_op(&mut self) -> Result<(), ExpressionError> {
        Ok(())
    }
    fn count_ops(&mut self, _n: usize) -> Result<(), ExpressionError> {
        Ok(())
    }
    fn count_string_ops(&mut self, _len: usize) -> Result<(), ExpressionError> {
        Ok(())
    }
    fn check_memory(&self, bytes: usize) -> Result<(), ExpressionError> {
        if MEASURING.swap(false, Relaxed) {
            SEARCH_PEAK.store(PEAK.load(Relaxed) - SEARCH_BASE.load(Relaxed), Relaxed);
        }
        if ARMED.swap(false, Relaxed) {
            let now = CUR.load(Relaxed);
            SEARCH_BASE.store(now, Relaxed);
            SEARCH_BYTES.store(bytes, Relaxed);
            PEAK.store(now, Relaxed);
            MEASURING.store(true, Relaxed);
        }
        if bytes > FAIL_ABOVE.load(Relaxed) {
            return Err(ExpressionError::new("over the test limit"));
        }
        Ok(())
    }
    fn get_or_compile_portable_regex(
        &mut self,
        pattern: &str,
        anchored: bool,
    ) -> Result<PortableRegex, ExpressionError> {
        let re = PortableRegex::compile(self, pattern, anchored);
        ARMED.store(true, Relaxed);
        re
    }
}

/// The search state a call holds that the projection leaves out: two
/// lazy-DFA caches of 2 MiB, each of whose heap can be up to twice that,
/// and a record of computed transitions of at most 64 KiB beside each.
const LAZY_DFA_CACHES: usize = (8 << 20) + (128 << 10);

/// A deterministic generator of capture patterns.
fn capture_patterns() -> Vec<String> {
    let atoms = ["a", "b", "[ab]", ".", r"\w", "a*", "(?:a|ab)", "b?"];
    let mut state = 0x0644_u64;
    let mut next = |n: usize| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        usize::try_from(state >> 33).unwrap() % n
    };
    (0..60)
        .map(|_| {
            let groups = 1 + next(40);
            (0..groups)
                .map(|_| {
                    let body: String = (0..1 + next(3)).map(|_| atoms[next(atoms.len())]).collect();
                    match next(3) {
                        0 => format!("({body})"),
                        1 => format!("({body})*"),
                        _ => format!("({body}|)"),
                    }
                })
                .collect()
        })
        .collect()
}

/// A pattern whose compiled program holds hundreds of kilobytes.
const BIG: &str = "(?:a{100}){100}";

#[test]
fn regex_cache_and_search_heap() {
    let lib = library();
    // Warm the allocations made once per process (Unicode tables, the
    // library), so they don't land between the measurements.
    run(
        &lib,
        &format!("[re_search('a', '{BIG}') == null, host('{BIG}', false)]"),
        LIMIT,
    )
    .unwrap();

    // An unleased portable entry is evicted by the check, and its program
    // is freed: the heap falls by most of it.
    let freed_unleased = |lease: bool| {
        let v = run(
            &lib,
            &format!(
                "[re_search('b', '{BIG}') == null, check('{BIG}', {})]",
                if lease { "true" } else { "false" }
            ),
            LIMIT,
        )
        .unwrap();
        (
            v.to_display_string(),
            BEFORE.load(Relaxed).saturating_sub(AFTER.load(Relaxed)),
        )
    };
    let (value, freed) = freed_unleased(false);
    assert_eq!(value, "[true, true]");
    assert!(
        freed > 100_000,
        "an unleased eviction frees the program: {freed} bytes"
    );

    // A leased entry is not evicted, so the check fails and nothing is freed.
    let (value, freed_leased) = freed_unleased(true);
    assert_eq!(value, "[true, false]");
    assert_eq!(freed_leased, 0, "a leased entry stays");

    // A host entry is not evicted while the function given its clone runs,
    // but is by a later function's check.
    let v = run(
        &lib,
        &format!("[host('{BIG}', true), check('x', false)]"),
        LIMIT,
    )
    .unwrap();
    assert_eq!(v.to_display_string(), "[false, true]");
    let v = run(&lib, &format!("host('{BIG}', true)"), LIMIT).unwrap();
    assert_eq!(v, ExprValue::Bool(false));
    assert_eq!(
        BEFORE.load(Relaxed),
        AFTER.load(Relaxed),
        "the lent host entry stays"
    );
    run(
        &lib,
        &format!("[host('{BIG}', false), check('x', false)]"),
        LIMIT,
    )
    .unwrap();
    let freed = BEFORE.load(Relaxed).saturating_sub(AFTER.load(Relaxed));
    assert!(
        freed > 100_000,
        "a later check frees the host entry's program: {freed} bytes"
    );

    // The capture search's slot table: `(a)` 1,000 times on 1,000 `a`s runs
    // the PikeVM, whose table for 3,005 states and 2,002 slots is about
    // 96.2 MB. The projection covers what the
    // search allocates beyond the compiled program and the strings.
    let st = SymbolTable::new();
    let pattern = "(a)".repeat(1000);
    let expr = format!("re_search('{}', '{pattern}') != null", "a".repeat(1000));
    let parsed = ParsedExpression::new(&expr).unwrap();
    let base = CUR.load(Relaxed);
    PEAK.store(base, Relaxed);
    let r = parsed
        .with_memory_limit(usize::MAX)
        .with_operation_limit(usize::MAX)
        .evaluate_with_metrics(&[&st])
        .unwrap();
    let peak = PEAK.load(Relaxed) - base;
    assert_eq!(r.value, ExprValue::Bool(true));
    let table = 16 * 3005 * 2002;
    // 16 × ((3,005 + 3) × (2,002 + 2) + 2 × (2,004 + 2)) bytes.
    let projection = 16 * (3008 * 2004 + 2 * 2006);
    assert!(
        peak >= table,
        "the search allocates its slot table: peak {peak}"
    );
    assert!(
        peak <= projection + LAZY_DFA_CACHES,
        "the projection and the regex's fixed caches cover the search: peak {peak}"
    );

    // A search the operation budget can't pay for never runs: with room
    // for the compile but not the slot copies, the 96.2 MB table is not
    // allocated.
    let base = CUR.load(Relaxed);
    PEAK.store(base, Relaxed);
    let e = ParsedExpression::new(&expr)
        .unwrap()
        .with_memory_limit(usize::MAX)
        .with_operation_limit(r.operation_count / 2)
        .evaluate_with_metrics(&[&st])
        .unwrap_err();
    assert!(
        e.to_string().starts_with("Expression operation count ("),
        "{e}"
    );
    let peak = PEAK.load(Relaxed) - base;
    assert!(peak < table / 10, "a refused search allocated {peak} bytes");

    // Output is charged before it is built: under a 4 MB limit these fail
    // without allocating the output (41 MB for the `re_sub`, 20 MB for the
    // nested groups' copies).
    let nested = format!("{}a*{}", "(".repeat(50), ")".repeat(50));
    for expr in [
        "re_sub('a' * 5000, 'x?', 'y' * 5000)".to_string(),
        "re_findall('a' * 400000, 'x?')".to_string(),
        "re_split('a' * 400000, 'x?')".to_string(),
        format!("re_search('a' * 400000, '{nested}')"),
        format!("re_findall('a' * 400000, '{nested}')"),
    ] {
        let base = CUR.load(Relaxed);
        PEAK.store(base, Relaxed);
        let e = ParsedExpression::new(&expr)
            .unwrap()
            .with_memory_limit(4_000_000)
            .evaluate_with_metrics(&[&st])
            .unwrap_err();
        assert!(
            e.to_string().starts_with("Expression memory usage ("),
            "{expr}: {e}"
        );
        let peak = PEAK.load(Relaxed) - base;
        assert!(
            peak <= 4_000_000 + LAZY_DFA_CACHES,
            "{expr}: {peak} bytes before failing"
        );
    }

    // A piece is checked before it is copied: with checks over 4 MB refused,
    // a 16 MB match (or an 8 MB replacement) is refused without being copied.
    let lib = FunctionLibrary::for_profile(&ExprProfile::current());
    FAIL_ABOVE.store(4 << 20, Relaxed);
    for f in ["re_findall", "re_split", "re_search", "re_sub"] {
        let hay = if f == "re_split" {
            format!("{}b", "a".repeat(16 << 20))
        } else {
            "a".repeat(16 << 20)
        };
        let pattern = match f {
            "re_split" => "b",
            "re_search" => "(a+)",
            _ => "a+",
        };
        let mut args = vec![ExprValue::String(hay), ExprValue::String(pattern.into())];
        if f == "re_sub" {
            args.push(ExprValue::String("x".repeat(8 << 20)));
        }
        MEASURING.store(false, Relaxed);
        ARMED.store(false, Relaxed);
        let e = lib.call(f, &args, &mut SearchHeapCtx).unwrap_err();
        assert_eq!(e.message(), "over the test limit", "{f}");
        let peak = PEAK.load(Relaxed) - SEARCH_BASE.load(Relaxed);
        assert!(peak < 8 << 20, "{f} copied {peak} bytes before its check");
    }
    FAIL_ABOVE.store(usize::MAX, Relaxed);

    // The search state stays charged while the output grows: `(a)?` 450
    // times holds a 19.6 MB slot table, and the matches' list is charged
    // beside it.
    let base = CUR.load(Relaxed);
    PEAK.store(base, Relaxed);
    let e = ParsedExpression::new(&format!(
        "len(re_findall('b' * 4000, '{}'))",
        "(a)?".repeat(450)
    ))
    .unwrap()
    .with_memory_limit(30_000_000)
    .with_operation_limit(usize::MAX)
    .evaluate_with_metrics(&[&st])
    .unwrap_err();
    assert!(
        e.to_string().starts_with("Expression memory usage ("),
        "{e}"
    );
    let peak = PEAK.load(Relaxed) - base;
    assert!(
        peak <= 30_000_000 + LAZY_DFA_CACHES,
        "{peak} bytes under a 30 MB limit"
    );

    // `re_sub` reserves only the capacity it charges: building a 20 MB
    // result holds no more heap than the charged peak, the call's two
    // uncharged copies of its 5 MB haystack argument, and the lazy-DFA
    // caches.
    let base = CUR.load(Relaxed);
    PEAK.store(base, Relaxed);
    let r = ParsedExpression::new("len(re_sub('a' * 5000000, 'a', 'bbbb'))")
        .unwrap()
        .with_memory_limit(usize::MAX)
        .with_operation_limit(usize::MAX)
        .evaluate_with_metrics(&[&st])
        .unwrap();
    assert_eq!(r.value, ExprValue::Int(20_000_000));
    let peak = PEAK.load(Relaxed) - base;
    assert!(
        peak <= r.peak_memory + 2 * 5_000_000 + LAZY_DFA_CACHES,
        "re_sub held {peak} bytes, charged {}",
        r.peak_memory
    );

    // A cache hit copies nothing the size of its pattern: after the first
    // lookup, 20 more of a 40,000-byte pattern, through the built-in
    // functions' hook and through `get_or_compile_regex`, allocate less
    // than one copy more than 20 hits of a one-byte pattern do (a host hit
    // clones a `regex::Regex`, which allocates its own search pool).
    {
        let lib = library();
        let hit_bytes = |pattern: String| {
            let mut st = SymbolTable::new();
            st.set("P", pattern).unwrap();
            let done = ParsedExpression::new("hits(P)")
                .unwrap()
                .with_library(&lib)
                .with_memory_limit(usize::MAX)
                .with_operation_limit(usize::MAX)
                .evaluate(&[&st])
                .unwrap();
            assert_eq!(done, ExprValue::Bool(true));
            (HIT_BYTES[0].load(Relaxed), HIT_BYTES[1].load(Relaxed))
        };
        // Verbose mode ignores the spaces: a long pattern, a small program.
        let long = hit_bytes(format!("(?x)a{}", " ".repeat(40_000)));
        let short = hit_bytes("a".to_string());
        for (path, long, short) in [("portable", long.0, short.0), ("host", long.1, short.1)] {
            assert!(
                long < short + 40_000,
                "20 {path} hits of a 40,000-byte pattern allocated {long} bytes, of a 1-byte one {short}"
            );
        }
    }

    // An alternation of 12,000 short literals over about 130 byte classes
    // keeps a contiguous Aho-Corasick NFA of about 12 MB; charged for it, 10
    // distinct ones in a comprehension stay within the 100 MB default
    // (charged 64 bytes per literal byte alone, they held 121 MB).
    {
        // 400 words of a two-byte character and `A`, then two-byte words
        // over 128 byte values: about 130 byte classes in all.
        let mut words: Vec<String> = (0..400)
            .map(|i| format!("{}\\x41", char::from_u32(0x400 + i).unwrap()))
            .collect();
        words.extend((0..11_600).map(|i| format!("\\x{:02x}\\x{:02x}", i / 128, i % 128)));
        let mut st = SymbolTable::new();
        st.set("P", words.join("|")).unwrap();
        let base = CUR.load(Relaxed);
        PEAK.store(base, Relaxed);
        ParsedExpression::new(
            "len([re_search('a', P + '|zz' + string(i)) == null for i in range(10)])",
        )
        .unwrap()
        .with_memory_limit(100_000_000)
        .with_operation_limit(usize::MAX)
        .evaluate_with_metrics(&[&st])
        .unwrap();
        let peak = PEAK.load(Relaxed) - base;
        assert!(
            peak <= 100_000_000,
            "{peak} bytes of heap under a 100 MB limit"
        );
    }

    // Each of 40 distinct patterns keeps a 20.3 MB Aho-Corasick prefilter;
    // charged with their entries, they stay within the 100 MB default
    // (charged only the 1 MiB floor each, they would hold about 830 MB).
    let base = CUR.load(Relaxed);
    PEAK.store(base, Relaxed);
    ParsedExpression::new(
        "len([re_search('', '(?:[a-e][a-e][a-j]ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!#%&,-/:;<=>@_~GHIJKLMNOPQRSTUVW' + string(100 + i) + ')') == null for i in range(40)])",
    )
    .unwrap()
    .with_memory_limit(100_000_000)
    .with_operation_limit(usize::MAX)
    .evaluate_with_metrics(&[&st])
    .unwrap();
    let peak = PEAK.load(Relaxed) - base;
    assert!(
        peak <= 100_000_000,
        "{peak} bytes of heap under a 100 MB limit"
    );

    // At each expression's first passing limit, the real heap stays within
    // the limit: a compile's build (projected before it runs), and nested
    // lists of strings (charged for their buffers).
    for (expr, slack) in [
        ("re_search('x', '[ab]{0,8193}') == null", 0),
        ("re_search('x', '([ab]{0,8193})') == null", 0),
        ("len([['a' for i in range(20000)] for j in range(30)])", 0),
        (
            "len([re_split('ab' * 20000, 'b') for i in range(30)])",
            LAZY_DFA_CACHES,
        ),
    ] {
        let parsed = ParsedExpression::new(expr).unwrap();
        let run = |mem: usize| {
            parsed
                .with_memory_limit(mem)
                .with_operation_limit(usize::MAX)
                .evaluate_with_metrics(&[&st])
        };
        let (mut lo, mut hi) = (1usize << 16, 1usize << 30);
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            if run(mid).is_ok() {
                hi = mid
            } else {
                lo = mid
            }
        }
        let base = CUR.load(Relaxed);
        PEAK.store(base, Relaxed);
        run(hi).unwrap();
        let peak = PEAK.load(Relaxed) - base;
        // 4 KiB for allocations no charge sees, such as the evaluator's
        // own bookkeeping.
        assert!(
            peak <= hi + slack + 4096,
            "{expr}: {peak} bytes of heap at its first passing limit {hi}"
        );
    }

    // An unresolved filter drops the elements built so far before the body
    // is typed, so the typing run's 8 MB string doesn't sit beside them.
    let mut unresolved = SymbolTable::new();
    unresolved
        .set("Task.N", ExprValue::unresolved(openjd_expr::ExprType::INT))
        .unwrap();
    let base = CUR.load(Relaxed);
    PEAK.store(base, Relaxed);
    ParsedExpression::new(
        "[('a' * 1000000) if i < 10 else ('x' * 8000000) for i in range(20) if i < 10 or Task.N > 0]",
    )
    .unwrap()
    .with_memory_limit(11_000_000)
    .evaluate_with_metrics(&[&unresolved])
    .unwrap();
    let peak = PEAK.load(Relaxed) - base;
    assert!(peak <= 11_000_000, "{peak} bytes under an 11 MB limit");

    // A comprehension's iterable is dropped with its charge, before an
    // unresolved filter's typing run: a list iterable doesn't sit beside it.
    unresolved
        .set(
            "Task.S",
            ExprValue::unresolved(openjd_expr::ExprType::STRING),
        )
        .unwrap();
    let parsed = ParsedExpression::new(
        "[x + 'y' * 3000000 for x in ['a' * 1000 for i in range(3000)] if x == Task.S]",
    )
    .unwrap();
    let run = |mem: usize| {
        parsed
            .with_memory_limit(mem)
            .evaluate_with_metrics(&[&unresolved])
    };
    let (mut lo, mut hi) = (1usize << 16, 1usize << 28);
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if run(mid).is_ok() {
            hi = mid
        } else {
            lo = mid
        }
    }
    let base = CUR.load(Relaxed);
    PEAK.store(base, Relaxed);
    run(hi).unwrap();
    let peak = PEAK.load(Relaxed) - base;
    assert!(
        peak <= hi + 4096,
        "{peak} bytes at its first passing limit {hi}"
    );

    // Generated capture patterns: each built-in search's heap stays within
    // its projection plus the lazy-DFA caches.
    let lib = FunctionLibrary::for_profile(&ExprProfile::current());
    let subjects = [
        "a".repeat(500),
        "ab".repeat(300),
        format!("{}c", "a".repeat(400)),
        String::new(),
    ];
    let mut measured = 0;
    for pattern in capture_patterns() {
        for subject in &subjects {
            for f in ["re_search", "re_match", "re_findall", "re_sub", "re_split"] {
                let mut args = vec![
                    ExprValue::String(subject.clone()),
                    ExprValue::String(pattern.clone()),
                ];
                if f == "re_sub" {
                    args.push(ExprValue::String("x".into()));
                }
                MEASURING.store(false, Relaxed);
                if lib.call(f, &args, &mut SearchHeapCtx).is_err() {
                    ARMED.store(false, Relaxed);
                    continue;
                }
                if MEASURING.swap(false, Relaxed) {
                    SEARCH_PEAK.store(PEAK.load(Relaxed) - SEARCH_BASE.load(Relaxed), Relaxed);
                }
                let (peak, bytes) = (SEARCH_PEAK.load(Relaxed), SEARCH_BYTES.load(Relaxed));
                assert!(
                    peak <= bytes + LAZY_DFA_CACHES + (64 << 10),
                    "{f}({subject:?}, {pattern:?}): searched with {peak} bytes, projected {bytes}"
                );
                measured += 1;
            }
        }
    }
    assert!(measured > 800, "{measured} searches measured");
}
