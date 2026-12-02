// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Regex function implementations.

use crate::error::ExpressionError;
use crate::function_library::EvalContext;
use crate::types::ExprType;
use crate::value::ExprValue;

type R = Result<ExprValue, ExpressionError>;
type Ctx<'a> = &'a mut dyn EvalContext;

fn get_two_strings(a: &[ExprValue], name: &str) -> Result<(String, String), ExpressionError> {
    let s = match &a[0] {
        ExprValue::String(s) => s.clone(),
        _ => {
            return Err(ExpressionError::new(format!(
                "{name}() requires string arguments"
            )))
        }
    };
    let p = match &a[1] {
        ExprValue::String(s) => s.clone(),
        _ => {
            return Err(ExpressionError::new(format!(
                "{name}() requires string arguments"
            )))
        }
    };
    Ok((s, p))
}

/// Ceiling on the operations [`regex_compile_cost`] charges for the
/// pattern's estimated program size, and the most program units the
/// estimate counts.
///
/// The regex crate stops compiling a program once it passes
/// `REGEX_SIZE_LIMIT`, so the compile work a pattern can cause is bounded
/// however large its estimate is, except for an alternation of many
/// literals, which it can match without a program (see the Compile Cost
/// section of `specs/expr/evaluator.md`). On the x86-64 host these constants were
/// measured on, compiles that hit the limit took 0.7 to 13 ms, and the
/// evaluator spent 0.2 to 0.3 µs per operation, so a compile at the limit
/// is worth about 65,536 operations. The ceiling keeps a pattern whose
/// estimate is far past the limit, such as `(?:a{65535}){65535}` (about
/// 4.3 billion units), failing with the size-limit error instead of the
/// operation limit.
pub(crate) const MAX_REGEX_COMPILE_OPS: usize = 1 << 16;

/// Operations every compile charges whatever the pattern's size: building
/// a regex for `b`, `abcdefghijkl`, `^(?:x)`, `[a-z]+` and `(?i)abc` took
/// 2 to 33 µs, about 8 to 130 operations' worth. Some short patterns take
/// longer, for the prefilter or class work the units don't count:
/// `[^a]` took 79 µs and `(?i)aiqvznyo` 156 µs. This bounds the number of compiles an
/// evaluation can run, cached or not, by the operation budget: with at
/// least 65 operations each, at most 153,846 under the default limit of
/// 10,000,000.
pub(crate) const REGEX_COMPILE_BASE_OPS: usize = 64;

/// Heap bytes charged per unit of estimated program size. A compiled regex
/// without a one-pass DFA or a multi-literal prefilter, for a pattern of
/// 1,000 units or more, held up to 96.7 bytes of heap per unit for one
/// forward and one reverse program (the most for optional repetition such
/// as `a{0,10000}`, which compiles two states per copy), and up to about
/// 145 when it also keeps a reverse program of the part before an inner
/// literal (`[a-z]{0,9000}X[a-z]` held about 1.3 MB for 9,006 units).
///
/// The cache keeps a clone of the compiled regex, and a clone starts with
/// empty search caches, so what an entry holds is the heap measured right
/// after the build. The lazy-DFA and other search caches a call grows are
/// dropped when the call's clone is.
pub(crate) const REGEX_BYTES_PER_COST_UNIT: usize = 160;

/// Ceiling on the program part of a cached regex's memory charge: the
/// forward and reverse programs and the reverse program of the part before
/// an inner literal, at most `REGEX_SIZE_LIMIT` (1 MiB) each.
pub(crate) const MAX_REGEX_PROGRAM_BYTES: usize = 3 << 20;

/// One-pass DFA bytes charged per program unit per byte class. The regex
/// crate tries to build a one-pass DFA, of about one transition per state
/// per byte class, when a pattern has an explicit capture group or a
/// Unicode word boundary; the build fails, and keeps nothing, when the
/// program isn't one-pass. Such patterns held up to 16.3 bytes per unit per class (an
/// anchored capture of 127 distinct bytes held 278,208 bytes for 132 units
/// and 129 classes).
pub(crate) const REGEX_ONEPASS_BYTES_PER_UNIT_CLASS: usize = 24;

/// Ceiling on the one-pass part of a cached regex's memory charge: the
/// regex crate's default one-pass DFA size limit.
pub(crate) const MAX_REGEX_ONEPASS_BYTES: usize = 1 << 20;

/// What compiling a regex pattern costs the evaluation budgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RegexCompileCost {
    /// Operations charged for each compile, cached or not.
    pub(crate) ops: usize,
    /// Memory charged while the compiled regex is cached, including the
    /// pattern string the cache keeps as its key.
    pub(crate) entry_bytes: usize,
}

/// Estimate what compiling `pattern` costs, from its `regex_syntax` HIR.
///
/// The estimate is in units of compiled program size, counted by
/// [`CostWalk`] up to [`MAX_REGEX_COMPILE_OPS`]: it multiplies out counted
/// repetition, so `(?:a{100}){100}` is 10,101 units though it is 15
/// characters long.
///
/// - The operation charge is [`REGEX_COMPILE_BASE_OPS`] plus the units, but
///   never less than that base plus the pattern's length, which pays for
///   parsing it.
/// - The memory charge is the larger of `REGEX_SIZE_LIMIT` (1 MiB) and the
///   estimated size, plus the pattern's length. The estimated size is
///   [`REGEX_BYTES_PER_COST_UNIT`] per unit up to [`MAX_REGEX_PROGRAM_BYTES`],
///   plus, when the HIR has an explicit capture group or a Unicode word
///   boundary, [`REGEX_ONEPASS_BYTES_PER_UNIT_CLASS`] per unit per estimated
///   byte class up to [`MAX_REGEX_ONEPASS_BYTES`].
///
/// The charge has a 1 MiB floor because the HIR doesn't show everything a
/// compiled regex keeps: a multi-literal prefilter, which the regex crate
/// builds for an alternation of literals or a case-insensitive literal, can
/// hold more than the program (`(?i)hello|world` held 26,736 bytes for 32
/// units, and an alternation of 65 eight-byte literals 532,484 bytes for
/// 585 units), and the floor covers those up to 1 MiB.
///
/// A pattern that does not parse is charged one unit: compiling it fails
/// at once, and the compile reports the error.
pub(crate) fn regex_compile_cost(pattern: &str) -> RegexCompileCost {
    let (units, onepass_bytes) = match regex_syntax::Parser::new().parse(pattern) {
        Ok(hir) => {
            let mut walk = CostWalk::default();
            let units = walk.units(&hir, MAX_REGEX_COMPILE_OPS);
            let props = hir.properties();
            let onepass =
                props.explicit_captures_len() > 0 || props.look_set().contains_word_unicode();
            let onepass_bytes = if onepass {
                units
                    .saturating_mul(walk.byte_classes())
                    .saturating_mul(REGEX_ONEPASS_BYTES_PER_UNIT_CLASS)
                    .min(MAX_REGEX_ONEPASS_BYTES)
            } else {
                0
            };
            (units, onepass_bytes)
        }
        Err(_) => (1, 0),
    };
    let ops = REGEX_COMPILE_BASE_OPS.saturating_add(units.max(pattern.len()));
    let program_bytes = units
        .saturating_mul(REGEX_BYTES_PER_COST_UNIT)
        .min(MAX_REGEX_PROGRAM_BYTES);
    let entry_bytes = program_bytes
        .saturating_add(onepass_bytes)
        .max(crate::eval::evaluator::REGEX_SIZE_LIMIT)
        .saturating_add(pattern.len());
    RegexCompileCost { ops, entry_bytes }
}

/// A walk of a pattern's HIR that counts its program units and the byte
/// boundaries its literals and classes split the input alphabet at.
#[derive(Debug)]
struct CostWalk {
    /// `boundaries[b]` is set when some literal byte or class byte range
    /// starts at `b` or ends just before it.
    boundaries: [bool; 257],
    /// Nodes visited plus UTF-8 sequences enumerated: the walk's work.
    steps: usize,
}

impl Default for CostWalk {
    fn default() -> Self {
        CostWalk {
            boundaries: [false; 257],
            steps: 0,
        }
    }
}

impl CostWalk {
    fn mark(&mut self, start: u8, end: u8) {
        self.boundaries[usize::from(start)] = true;
        self.boundaries[usize::from(end) + 1] = true;
    }

    /// The number of byte classes the marked boundaries split the 256
    /// byte values into.
    fn byte_classes(&self) -> usize {
        1 + self.boundaries[1..256].iter().filter(|&&b| b).count()
    }

    /// The size of the program `hir` compiles to, in units of roughly one
    /// automaton state, or `limit` if that is smaller: one per literal byte,
    /// one per UTF-8 byte of each sequence a Unicode class expands to, one
    /// per range of a byte class (at least one, for an empty class), 2 for a
    /// capture group, 1 for an assertion or an empty node, and one per child
    /// of a concatenation or alternation. A repetition with an upper bound
    /// compiles a copy of its body for each count up to that bound, and an
    /// unbounded one a copy per required count plus one for the loop, so the
    /// body's units are multiplied by that copy count, plus 1.
    ///
    /// Each child of a concatenation or alternation is counted only up to
    /// what is left of `limit`, so the walk's steps are bounded by about
    /// twice `limit` plus the nesting depth, whatever the pattern. The
    /// arithmetic saturates: on a 32-bit target, a body of `limit` units
    /// times a count of up to `u32::MAX` overflows `usize`.
    ///
    /// Measured against the regex crate's compiles of patterns of 1,000
    /// units or more, other than alternations of many literals (see the
    /// Compile Cost section of `specs/expr/evaluator.md`), a unit took 0.05
    /// to 0.7 µs to compile, against 0.2 to 0.3 µs per evaluator operation,
    /// so the units are charged as operations one for one.
    fn units(&mut self, hir: &regex_syntax::hir::Hir, limit: usize) -> usize {
        use regex_syntax::hir::{Class, HirKind};
        self.steps = self.steps.saturating_add(1);
        let units = match hir.kind() {
            HirKind::Empty => 1,
            HirKind::Look(look) => {
                if regex_syntax::hir::LookSet::singleton(*look).contains_word() {
                    // A word boundary tests whether the bytes around it
                    // are word bytes.
                    for (start, end) in [(b'0', b'9'), (b'A', b'Z'), (b'_', b'_'), (b'a', b'z')] {
                        self.mark(start, end);
                    }
                    self.mark(0x80, 0xFF);
                }
                1
            }
            HirKind::Literal(lit) => {
                for &b in lit.0.iter() {
                    self.mark(b, b);
                }
                lit.0.len()
            }
            HirKind::Class(Class::Unicode(class)) => {
                let mut units = 0usize;
                let sequences = class
                    .ranges()
                    .iter()
                    .flat_map(|r| regex_syntax::utf8::Utf8Sequences::new(r.start(), r.end()));
                for seq in sequences {
                    self.steps = self.steps.saturating_add(1);
                    for range in seq.as_slice() {
                        self.mark(range.start, range.end);
                    }
                    units = units.saturating_add(seq.len());
                    if units >= limit {
                        break;
                    }
                }
                units
            }
            // An empty class (`Hir::fail()`, such as `[^\s\S]`) is a byte class.
            HirKind::Class(Class::Bytes(class)) => {
                for range in class.ranges() {
                    self.mark(range.start(), range.end());
                }
                class.ranges().len().max(1)
            }
            HirKind::Repetition(rep) => {
                let count = |n: u32| usize::try_from(n).unwrap_or(usize::MAX);
                let copies = match rep.max {
                    Some(max) => count(max),
                    None => count(rep.min).saturating_add(1),
                };
                self.units(&rep.sub, limit)
                    .saturating_mul(copies)
                    .saturating_add(1)
            }
            HirKind::Capture(cap) => self.units(&cap.sub, limit).saturating_add(2),
            HirKind::Concat(subs) | HirKind::Alternation(subs) => {
                let mut units = subs.len();
                for sub in subs {
                    if units >= limit {
                        break;
                    }
                    units = units.saturating_add(self.units(sub, limit - units));
                }
                units
            }
        };
        units.min(limit)
    }
}

/// Compile `pattern` with the per-regex `REGEX_SIZE_LIMIT`, charging the
/// operations [`regex_compile_cost`] estimates to `ctx` first, so a
/// compile the operation budget can't pay for never starts. Every
/// `get_or_compile_regex` compiles through here.
///
/// The charge comes in two parts: [`REGEX_COMPILE_BASE_OPS`] plus the
/// pattern's length before the estimate parses the pattern, so a pattern
/// the budget can't pay to parse is refused before the estimate parses it,
/// and the rest of the estimate after.
pub(crate) fn compile_regex<C: EvalContext + ?Sized>(
    ctx: &mut C,
    pattern: &str,
) -> Result<(regex::Regex, RegexCompileCost), ExpressionError> {
    let length_ops = REGEX_COMPILE_BASE_OPS.saturating_add(pattern.len());
    ctx.count_ops(length_ops)?;
    let cost = regex_compile_cost(pattern);
    ctx.count_ops(cost.ops.saturating_sub(length_ops))?;
    let re = regex::RegexBuilder::new(pattern)
        .size_limit(crate::eval::evaluator::REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| ExpressionError::new(format!("Invalid regex: {e}")))?;
    Ok((re, cost))
}

fn validate_regex_pattern(pattern: &str) -> Result<(), ExpressionError> {
    if pattern.is_empty() {
        return Err(ExpressionError::new("Empty regex pattern is not allowed"));
    }

    // Reject Rust-only constructs that `regex_syntax` happily parses but
    // that the spec (§2.2.5) forbids for Python/Rust cross-engine
    // compatibility:
    //   - `\z`           — Rust-only end-of-string anchor
    //   - `\x{HHHH}`     — Rust-only Unicode brace syntax
    //   - `\u{HHHH}`     — Rust-only Unicode brace syntax
    //   - `\U{HHHH}`     — Rust-only Unicode brace syntax
    //
    // The source scan walks the pattern character by character, tracking
    // whether a backslash is active (i.e., the previous char was an
    // unescaped `\`). This correctly handles escape parity — e.g.,
    // `\\z` contains a literal backslash followed by a `z`, not the `\z`
    // anchor — without re-implementing the full regex grammar.
    reject_rust_only_features(pattern)?;

    // Parse the pattern into its AST first and walk it. Several Rust-only
    // constructs are erased (or normalized away) by the AST→HIR translation
    // — `(?<name>...)` vs `(?P<name>...)`, POSIX classes, `\p{...}`, and
    // character class set operators all become plain captures/classes in
    // HIR — so they can only be rejected at the AST level. Using
    // `regex_syntax` (instead of a pure substring scan) means we correctly
    // ignore lookaround-shaped sequences inside character classes, escapes,
    // or regex comments. `regex_syntax` rejects lookaround, backreferences,
    // and `\Z` at parse time.
    let ast = regex_syntax::ast::parse::Parser::new()
        .parse(pattern)
        .map_err(|e| translate_parse_error(e.into()))?;
    check_ast_portability(pattern, &ast)?;

    // Translate the already-parsed AST to HIR (equivalent to
    // `regex_syntax::Parser::new().parse(pattern)` but without re-parsing)
    // for the belt-and-braces HIR walk below.
    let hir = regex_syntax::hir::translate::Translator::new()
        .translate(pattern, &ast)
        .map_err(|e| translate_parse_error(e.into()))?;
    check_hir_portability(&hir)
}

/// Walk the pattern AST and reject constructs that Rust's `regex` crate
/// accepts but that fall outside the spec's Python/Rust intersection dialect
/// (§2.2.5). These are invisible after AST→HIR translation, so they must be
/// caught here:
///
/// - `\p{...}` / `\P{...}` — Unicode property classes (Rust-only; Python
///   `re` rejects them as a bad escape)
/// - `(?<name>...)` — Rust's capture group name spelling (Python requires
///   `(?P<name>...)`)
/// - `[[:alpha:]]` — POSIX character classes (Python parses these as
///   ordinary bracket expressions with silently different semantics)
/// - `--` / `&&` / `~~` — character class set operators (Python parses
///   these as ordinary ranges/literals with silently different semantics)
/// - `[a[b]]` — nested character classes (the enabling construct behind the
///   set operators; Python treats the inner `[` as a literal)
/// - `(?U)` / `(?R)` — Rust-only inline flags (swap greed, CRLF mode);
///   Python rejects them as unknown flags. Negated Unicode mode (`-u`) and
///   bare global negation `(?-...)` are likewise Rust-only. Shared flags
///   `i`, `m`, `s`, `x` (and positive `u`) stay allowed.
/// - `a(?i)b` — bare inline flags anywhere but the start of the pattern.
///   Python 3.11+ rejects "global flags not at the start of the
///   expression" (3.6–3.10 applied them to the whole pattern, unlike
///   Rust's forward-only application). Consecutive leading flag groups
///   (`(?i)(?s)ab`) are accepted by both engines and stay allowed.
/// - `(?x)[a b]` — verbose mode combined with unescaped whitespace or `#`
///   inside a character class. Rust strips whitespace/comments inside
///   classes under `x`; Python's VERBOSE mode explicitly keeps them as
///   literals, so such patterns match differently with no error on either
///   side.
/// - `(?P<a.b>...)` — capture group names that are not valid Python
///   identifiers. `regex_syntax` also permits `.`, `[`, and `]` in names;
///   Python raises "bad character in group name".
/// - `\b{start}`, `\b{end}`, `\b{start-half}`, `\b{end-half}`, `\<`, `\>` —
///   Rust-only word boundary spellings (Python reads `\b{start}` as `\b`
///   followed by the literal `{start}`, silently diverging)
fn check_ast_portability(
    pattern: &str,
    ast: &regex_syntax::ast::Ast,
) -> Result<(), ExpressionError> {
    use regex_syntax::ast;

    struct PortabilityVisitor<'a> {
        /// The pattern source, for inspecting character class bodies.
        pattern: &'a str,
        /// True if any positive `x` (verbose / ignore-whitespace) flag
        /// appears anywhere in the pattern, bare or scoped. Scope is not
        /// tracked: a class outside an `(?x:...)` group's scope may be
        /// flagged too, which over-rejects but never diverges silently.
        uses_verbose: bool,
        /// Source spans of every bracketed character class.
        class_spans: Vec<ast::Span>,
        /// Source spans of every bare `(?flags)` group.
        bare_flag_spans: Vec<ast::Span>,
    }

    impl ast::Visitor for PortabilityVisitor<'_> {
        type Output = ();
        type Err = ExpressionError;

        fn finish(self) -> Result<(), ExpressionError> {
            // Bare `(?flags)` groups must form a contiguous run from the
            // start of the pattern. Python 3.11+ rejects global flags
            // anywhere else, and pre-3.11 Pythons applied them to the whole
            // pattern where Rust applies them only forward.
            let mut spans = self.bare_flag_spans;
            spans.sort_by_key(|s| s.start.offset);
            let mut expected = 0;
            for s in &spans {
                if s.start.offset != expected {
                    return Err(ExpressionError::new(
                        "Unsupported regex feature: bare inline flags not at the start \
                         of the pattern; use a scoped group like (?i:...)",
                    ));
                }
                expected = s.end.offset;
            }

            // Under verbose mode, Rust strips unescaped whitespace and `#`
            // comments inside character classes while Python keeps them as
            // literals — a silent divergence.
            if self.uses_verbose {
                for span in &self.class_spans {
                    let body = &self.pattern[span.start.offset..span.end.offset];
                    let mut escaped = false;
                    for c in body.chars() {
                        if escaped {
                            escaped = false;
                        } else if c == '\\' {
                            escaped = true;
                        } else if c.is_whitespace() || c == '#' {
                            return Err(ExpressionError::new(
                                "Unsupported regex feature: verbose mode (?x) with \
                                 whitespace or '#' in a character class; Python treats \
                                 them as literals",
                            ));
                        }
                    }
                }
            }
            Ok(())
        }

        fn visit_pre(&mut self, node: &ast::Ast) -> Result<(), ExpressionError> {
            match node {
                ast::Ast::ClassUnicode(_) => Err(unicode_property_error()),
                ast::Ast::ClassBracketed(c) => {
                    self.class_spans.push(c.span);
                    Ok(())
                }
                ast::Ast::Flags(set) => {
                    self.bare_flag_spans.push(set.span);
                    self.uses_verbose |= check_flags(&set.flags, false)?;
                    Ok(())
                }
                ast::Ast::Assertion(a) => check_assertion(&a.kind),
                ast::Ast::Group(g) => match &g.kind {
                    ast::GroupKind::CaptureName {
                        starts_with_p: false,
                        ..
                    } => Err(ExpressionError::new(
                        "Unsupported regex feature: (?<name>...) capture group; use (?P<name>...)",
                    )),
                    ast::GroupKind::CaptureName { name, .. } => check_capture_name(&name.name),
                    ast::GroupKind::NonCapturing(flags) => {
                        self.uses_verbose |= check_flags(flags, true)?;
                        Ok(())
                    }
                    _ => Ok(()),
                },
                _ => Ok(()),
            }
        }

        fn visit_class_set_item_pre(
            &mut self,
            item: &ast::ClassSetItem,
        ) -> Result<(), ExpressionError> {
            match item {
                ast::ClassSetItem::Ascii(c) => Err(ExpressionError::new(format!(
                    "Unsupported regex feature: POSIX character class [[:{}{}:]]",
                    if c.negated { "^" } else { "" },
                    posix_class_name(&c.kind),
                ))),
                ast::ClassSetItem::Unicode(_) => Err(unicode_property_error()),
                ast::ClassSetItem::Bracketed(_) => Err(ExpressionError::new(
                    "Unsupported regex feature: nested character class",
                )),
                _ => Ok(()),
            }
        }

        fn visit_class_set_binary_op_pre(
            &mut self,
            op: &ast::ClassSetBinaryOp,
        ) -> Result<(), ExpressionError> {
            let feature = match op.kind {
                ast::ClassSetBinaryOpKind::Difference => "character class difference --",
                ast::ClassSetBinaryOpKind::Intersection => "character class intersection &&",
                ast::ClassSetBinaryOpKind::SymmetricDifference => {
                    "character class symmetric difference ~~"
                }
            };
            Err(ExpressionError::new(format!(
                "Unsupported regex feature: {feature}"
            )))
        }
    }

    fn unicode_property_error() -> ExpressionError {
        ExpressionError::new("Unsupported regex feature: Unicode property class \\p{...}")
    }

    /// Validate an inline flag sequence against the Python/Rust
    /// intersection. `scoped` is true for `(?flags:...)` groups and false
    /// for bare `(?flags)` settings. Returns true if a positive `x`
    /// (verbose / ignore-whitespace) flag is present, so the caller can run
    /// the whitespace-in-class check.
    ///
    /// - `i`, `m`, `s`, `x` are shared by both engines and always allowed.
    /// - Positive `u` is allowed: both engines accept it and both default
    ///   to Unicode mode.
    /// - `U` (swap greed) and `R` (CRLF mode) are Rust-only; Python rejects
    ///   them as unknown flags.
    /// - Negation is only allowed in the scoped form `(?-imsx:...)`; Python
    ///   has no bare `(?-...)` global negation.
    /// - Negated `u` is Rust-only: Python never allows negating Unicode
    ///   mode, and in Rust it silently changes `\w`/`\d`/`.` semantics.
    fn check_flags(flags: &ast::Flags, scoped: bool) -> Result<bool, ExpressionError> {
        let mut negated = false;
        let mut verbose = false;
        for item in &flags.items {
            match &item.kind {
                ast::FlagsItemKind::Negation => {
                    if !scoped {
                        return Err(ExpressionError::new(
                            "Unsupported regex feature: global flag negation (?-...); \
                             use a scoped group (?-i:...)",
                        ));
                    }
                    negated = true;
                }
                ast::FlagsItemKind::Flag(f) => match f {
                    ast::Flag::CaseInsensitive
                    | ast::Flag::MultiLine
                    | ast::Flag::DotMatchesNewLine => {}
                    ast::Flag::IgnoreWhitespace => {
                        if !negated {
                            verbose = true;
                        }
                    }
                    ast::Flag::Unicode => {
                        if negated {
                            return Err(ExpressionError::new(
                                "Unsupported regex feature: negated Unicode flag -u",
                            ));
                        }
                    }
                    ast::Flag::SwapGreed => {
                        return Err(ExpressionError::new(
                            "Unsupported regex feature: inline flag U (swap greed)",
                        ));
                    }
                    ast::Flag::CRLF => {
                        return Err(ExpressionError::new(
                            "Unsupported regex feature: inline flag R (CRLF mode)",
                        ));
                    }
                },
            }
        }
        Ok(verbose)
    }

    /// Require capture group names to be valid Python identifiers.
    /// `regex_syntax` is more permissive: it allows `.`, `[`, and `]` in
    /// names (non-first position) and, more broadly, checks Rust's
    /// `char::is_alphanumeric` (general categories) rather than Python's
    /// XID_Start/XID_Continue — e.g. `²` (category No) is alphanumeric but
    /// not XID_Continue. CPython's `re` validates names with
    /// `str.isidentifier()` and raises "bad character in group name", so a
    /// pattern accepted here with a looser rule would fail outright under
    /// the Python implementation. The IDENT_START/IDENT_CONTINUE tables are
    /// generated from CPython's `str.isidentifier()` itself.
    fn check_capture_name(name: &str) -> Result<(), ExpressionError> {
        use super::unicode_tables::{in_table, IDENT_CONTINUE, IDENT_START};
        let valid = name.chars().enumerate().all(|(i, c)| {
            if i == 0 {
                in_table(IDENT_START, c)
            } else {
                in_table(IDENT_CONTINUE, c)
            }
        });
        if valid {
            Ok(())
        } else {
            Err(ExpressionError::new(format!(
                "Unsupported regex feature: capture group name '{name}' is not a valid \
                 Python identifier"
            )))
        }
    }

    /// Reject the Rust-only word boundary spellings. Python's `re` does not
    /// error on these — it reads `\b{start}` as `\b` followed by the
    /// literal characters `{start}` — so they diverge silently.
    fn check_assertion(kind: &ast::AssertionKind) -> Result<(), ExpressionError> {
        use ast::AssertionKind::*;
        let spelling = match kind {
            WordBoundaryStart => "\\b{start}",
            WordBoundaryEnd => "\\b{end}",
            WordBoundaryStartAngle => "\\<",
            WordBoundaryEndAngle => "\\>",
            WordBoundaryStartHalf => "\\b{start-half}",
            WordBoundaryEndHalf => "\\b{end-half}",
            _ => return Ok(()),
        };
        Err(ExpressionError::new(format!(
            "Unsupported regex feature: word boundary assertion {spelling}"
        )))
    }

    fn posix_class_name(kind: &regex_syntax::ast::ClassAsciiKind) -> &'static str {
        use regex_syntax::ast::ClassAsciiKind::*;
        match kind {
            Alnum => "alnum",
            Alpha => "alpha",
            Ascii => "ascii",
            Blank => "blank",
            Cntrl => "cntrl",
            Digit => "digit",
            Graph => "graph",
            Lower => "lower",
            Print => "print",
            Punct => "punct",
            Space => "space",
            Upper => "upper",
            Word => "word",
            Xdigit => "xdigit",
        }
    }

    ast::visit(
        ast,
        PortabilityVisitor {
            pattern,
            uses_verbose: false,
            class_spans: Vec::new(),
            bare_flag_spans: Vec::new(),
        },
    )
}

/// Scan the pattern source for Rust-only escape sequences that
/// `regex_syntax` accepts but the spec forbids. Respects backslash-escape
/// parity so `\\z` (literal backslash + `z`) isn't mistaken for the `\z`
/// anchor.
fn reject_rust_only_features(pattern: &str) -> Result<(), ExpressionError> {
    let bytes = pattern.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            // Consume the backslash; the next byte (if any) is escaped.
            let next = match bytes.get(i + 1) {
                Some(&b) => b,
                None => break, // trailing backslash — let regex_syntax diagnose
            };
            match next {
                b'z' => {
                    return Err(ExpressionError::new(
                        "Unsupported regex feature: end-of-string anchor \\z",
                    ));
                }
                // `\x{`, `\u{`, `\U{` are the Rust-only Unicode brace
                // escapes. Plain `\xHH`, `\uHHHH`, `\UHHHHHHHH` without
                // braces are portable and must still pass.
                b'x' | b'u' | b'U' => {
                    if matches!(bytes.get(i + 2), Some(b'{')) {
                        return Err(ExpressionError::new(format!(
                            "Unsupported regex feature: Unicode brace syntax \\{}{{...}}",
                            next as char
                        )));
                    }
                }
                _ => {}
            }
            // Skip the backslash *and* the escaped character so a later
            // `\` in this iteration's tail isn't mistaken for a fresh
            // escape introducer.
            i += 2;
        } else {
            i += 1;
        }
    }
    Ok(())
}

/// Translate a `regex_syntax` parse error into a stable user-facing message
/// that names the offending feature where possible.
fn translate_parse_error(err: regex_syntax::Error) -> ExpressionError {
    let msg = err.to_string();
    let lower = msg.to_lowercase();
    // Detect specific unsupported features and use canonical names. The
    // substring checks are on the formatted error message; message text is
    // stable given the regex-syntax version pin in Cargo.toml.
    let feature = if lower.contains("look-around") || lower.contains("lookaround") {
        // regex-syntax reports all four lookaround variants as "look-around";
        // distinguish via the pattern flavor surfaced in the message.
        if lower.contains("negative lookahead") || lower.contains("(?!") {
            "negative lookahead"
        } else if lower.contains("positive lookahead") || lower.contains("(?=") {
            "lookahead"
        } else if lower.contains("negative lookbehind") || lower.contains("(?<!") {
            "negative lookbehind"
        } else if lower.contains("positive lookbehind") || lower.contains("(?<=") {
            "lookbehind"
        } else {
            "look-around"
        }
    } else if lower.contains("backreference") || lower.contains("back reference") {
        "backreferences"
    } else if lower.contains("unrecognized escape") && msg.contains("\\Z") {
        // `\Z` is a Python-style end-of-string anchor. The Rust regex
        // grammar does not support it and reports it as an unknown escape.
        // (The complementary `\z` case is rejected earlier by
        // `reject_rust_only_features`.)
        "end-of-string anchor \\Z"
    } else {
        return ExpressionError::new(format!("Invalid regex pattern: {msg}"));
    };
    ExpressionError::new(format!("Unsupported regex feature: {feature}"))
}

/// Walk the parsed HIR and reject forbidden constructs that `regex_syntax`
/// itself accepts.
///
/// `regex_syntax` already rejects lookaround, backreferences, and `\Z`/`\z`
/// at parse time, so in practice this walker is a belt-and-braces guard for
/// any future grammar additions that expose these constructs via HIR.
///
/// **Known divergence — `$` (`Look::End`):** without MULTILINE, Python's
/// `$` matches at end of string *or immediately before a trailing newline*
/// (`re.search(r"a$", "a\n")` matches), while Rust's `$` is end-of-haystack
/// only (Python's `$` is closer to Rust's `(?:\n?\z)`). The spec's
/// intersection dialect allows `$`, so it stays accepted here even though
/// results differ on newline-terminated input. This is the same divergence
/// family as `\Z` vs `\z`, both of which are rejected outright.
fn check_hir_portability(hir: &regex_syntax::hir::Hir) -> Result<(), ExpressionError> {
    use regex_syntax::hir::{HirKind, Look};
    match hir.kind() {
        HirKind::Look(l) => match l {
            // These anchors are in the spec's allowed subset.
            Look::Start
            | Look::End
            | Look::StartLF
            | Look::EndLF
            | Look::StartCRLF
            | Look::EndCRLF
            | Look::WordAscii
            | Look::WordAsciiNegate
            | Look::WordUnicode
            | Look::WordUnicodeNegate => Ok(()),
            // Rust-only word boundary spellings (`\b{start}`, `\<`, ...)
            // lower to these. They are rejected with precise messages by
            // `check_ast_portability`; this arm is the belt-and-braces
            // backstop.
            Look::WordStartAscii
            | Look::WordEndAscii
            | Look::WordStartUnicode
            | Look::WordEndUnicode
            | Look::WordStartHalfAscii
            | Look::WordEndHalfAscii
            | Look::WordStartHalfUnicode
            | Look::WordEndHalfUnicode => Err(ExpressionError::new(
                "Unsupported regex feature: Rust-only word boundary assertion",
            )),
        },
        HirKind::Capture(c) => check_hir_portability(&c.sub),
        HirKind::Repetition(r) => check_hir_portability(&r.sub),
        HirKind::Concat(parts) | HirKind::Alternation(parts) => {
            for p in parts {
                check_hir_portability(p)?;
            }
            Ok(())
        }
        HirKind::Empty | HirKind::Literal(_) | HirKind::Class(_) => Ok(()),
    }
}

#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub fn re_escape_fn(ctx: Ctx, a: &[ExprValue]) -> R {
    let s = match &a[0] {
        ExprValue::String(s) => s.clone(),
        _ => return Err(ExpressionError::new("re_escape() requires string")),
    };
    ctx.count_string_ops(s.len())?;
    Ok(ExprValue::String(regex::escape(&s)))
}

#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub fn re_match_fn(ctx: Ctx, a: &[ExprValue]) -> R {
    let (s, pat) = get_two_strings(a, "re_match")?;
    ctx.count_string_ops(s.len())?;
    validate_regex_pattern(&pat)?;
    let re = ctx.get_or_compile_regex(&format!("^(?:{})", pat))?;
    match re.captures(&s) {
        None => Ok(ExprValue::Null),
        Some(caps) => {
            let groups: Vec<ExprValue> = (0..caps.len())
                .map(|i| {
                    ExprValue::String(
                        caps.get(i)
                            .map(|m| m.as_str().to_string())
                            .unwrap_or_default(),
                    )
                })
                .collect();
            Ok(ExprValue::make_list_checked(ctx, groups, ExprType::STRING)?)
        }
    }
}

#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub fn re_search_fn(ctx: Ctx, a: &[ExprValue]) -> R {
    let (s, pat) = get_two_strings(a, "re_search")?;
    ctx.count_string_ops(s.len())?;
    validate_regex_pattern(&pat)?;
    let re = ctx.get_or_compile_regex(&pat)?;
    match re.captures(&s) {
        None => Ok(ExprValue::Null),
        Some(caps) => {
            let groups: Vec<ExprValue> = (0..caps.len())
                .map(|i| {
                    ExprValue::String(
                        caps.get(i)
                            .map(|m| m.as_str().to_string())
                            .unwrap_or_default(),
                    )
                })
                .collect();
            Ok(ExprValue::make_list_checked(ctx, groups, ExprType::STRING)?)
        }
    }
}

#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub fn re_findall_fn(ctx: Ctx, a: &[ExprValue]) -> R {
    let (s, pat) = get_two_strings(a, "re_findall")?;
    ctx.count_string_ops(s.len())?;
    validate_regex_pattern(&pat)?;
    let re = ctx.get_or_compile_regex(&pat)?;
    let num_groups = re.captures_len() - 1;
    if num_groups == 0 {
        let matches: Vec<ExprValue> = re
            .find_iter(&s)
            .map(|m| ExprValue::String(m.as_str().to_string()))
            .collect();
        Ok(ExprValue::make_list_checked(
            ctx,
            matches,
            ExprType::STRING,
        )?)
    } else if num_groups == 1 {
        let matches: Vec<ExprValue> = re
            .captures_iter(&s)
            .map(|c| {
                ExprValue::String(c.get(1).map(|m| m.as_str().to_string()).unwrap_or_default())
            })
            .collect();
        Ok(ExprValue::make_list_checked(
            ctx,
            matches,
            ExprType::STRING,
        )?)
    } else {
        // Build inner lists without per-element ctx-checking: each captures
        // row has a bounded number of groups (num_groups, fixed by the
        // pattern), so the inner allocations are small. The outer list is
        // the one that scales with the input; check memory on it.
        let matches: Result<Vec<ExprValue>, _> = re
            .captures_iter(&s)
            .map(|c| {
                let groups: Vec<ExprValue> = (1..=num_groups)
                    .map(|i| {
                        ExprValue::String(
                            c.get(i).map(|m| m.as_str().to_string()).unwrap_or_default(),
                        )
                    })
                    .collect();
                ExprValue::make_list(groups, ExprType::STRING)
            })
            .collect();
        Ok(ExprValue::make_list_checked(
            ctx,
            matches?,
            ExprType::fixed(ExprType::list(ExprType::STRING)),
        )?)
    }
}

#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub fn re_replace_fn(ctx: Ctx, a: &[ExprValue]) -> R {
    if a.len() != 3 {
        return Err(ExpressionError::new("re_replace() takes 3 arguments"));
    }
    let s = match &a[0] {
        ExprValue::String(s) => s.clone(),
        _ => return Err(ExpressionError::new("re_replace() requires strings")),
    };
    ctx.count_string_ops(s.len())?;
    let pat = match &a[1] {
        ExprValue::String(s) => s.clone(),
        _ => return Err(ExpressionError::new("re_replace() requires strings")),
    };
    let repl = match &a[2] {
        ExprValue::String(s) => s.clone(),
        _ => return Err(ExpressionError::new("re_replace() requires strings")),
    };
    validate_regex_pattern(&pat)?;
    validate_regex_replacement(&repl)?;
    let re = ctx.get_or_compile_regex(&pat)?;
    let result = re.replace_all(&s, regex::NoExpand(&repl));
    Ok(ExprValue::String(result.into_owned()))
}

/// Reject what `re_sub` doesn't support in a replacement (Expression
/// Language §2.2.5): a group reference (`\1`, `\g<...>`, `$1`, `${...}`),
/// and then a control character.
///
/// A control character is one in Unicode general category `Cc` (U+0000 to
/// U+001F and U+007F to U+009F) other than tab, newline and carriage return.
/// The point is a group reference written in a non-raw string: `'\1'`
/// decodes to U+0001 before it gets here, so the group-reference scan
/// can't see it (#311). Tab, newline and carriage return are allowed because
/// replacements commonly need them.
fn validate_regex_replacement(repl: &str) -> Result<(), ExpressionError> {
    let bytes = repl.as_bytes();
    for i in 0..bytes.len() {
        // Check for \1-\9 and \g<...> backreferences
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1].is_ascii_digit() {
                return Err(ExpressionError::new(
                    "Group references in replacement strings are not supported",
                ));
            }
            if bytes[i + 1] == b'g' && i + 2 < bytes.len() && bytes[i + 2] == b'<' {
                return Err(ExpressionError::new(
                    "Group references in replacement strings are not supported",
                ));
            }
        }
        // Check for $1, $2, ${1}, ${name} references
        if bytes[i] == b'$'
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_digit() || bytes[i + 1] == b'{')
        {
            return Err(ExpressionError::new(
                "Group references in replacement strings are not supported",
            ));
        }
    }
    if let Some(c) = repl
        .chars()
        .find(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        return Err(ExpressionError::new(format!(
            "Control characters in replacement strings are not supported (U+{:04X})",
            u32::from(c)
        )));
    }
    Ok(())
}

#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub fn re_split_fn(ctx: Ctx, a: &[ExprValue]) -> R {
    if a.len() < 2 || a.len() > 3 {
        return Err(ExpressionError::new("re_split() takes 2-3 arguments"));
    }
    let (s, pat) = get_two_strings(a, "re_split")?;
    ctx.count_string_ops(s.len())?;
    validate_regex_pattern(&pat)?;
    let maxsplit = a.get(2).and_then(|v| match v {
        ExprValue::Int(n) => Some(*n),
        _ => None,
    });
    let re = ctx.get_or_compile_regex(&pat)?;
    // Python re.split semantics (unlike str.split): negative maxsplit means
    // no splits at all; 0 means unlimited.
    // The `i64 -> usize` conversion saturates rather than casting: on 32-bit
    // targets a plain `as` cast would wrap a large maxsplit down to a small one
    // (or to 0) and silently split too few times. See `maxsplit_arg` in
    // `functions/string.rs`.
    let parts: Vec<ExprValue> = match maxsplit {
        Some(n) if n < 0 => vec![ExprValue::String(s.clone())],
        Some(n) if n > 0 => re
            .splitn(
                &s,
                usize::try_from(n).unwrap_or(usize::MAX).saturating_add(1),
            )
            .map(|p| ExprValue::String(p.to_string()))
            .collect(),
        _ => re
            .split(&s)
            .map(|p| ExprValue::String(p.to_string()))
            .collect(),
    };
    ExprValue::make_list_checked(ctx, parts, ExprType::STRING)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cost(pattern: &str) -> (usize, usize) {
        let c = regex_compile_cost(pattern);
        (c.ops, c.entry_bytes)
    }

    /// Entry bytes for an estimated size of `size` bytes and a pattern of
    /// `len` bytes.
    fn bytes(size: usize, len: usize) -> usize {
        size.max(1_048_576) + len
    }

    /// The units, steps and byte classes of a walk of `pattern` with
    /// `limit`.
    fn walk(pattern: &str, limit: usize) -> (usize, usize, usize) {
        let hir = regex_syntax::Parser::new().parse(pattern).unwrap();
        let mut walk = CostWalk::default();
        let units = walk.units(&hir, limit);
        (units, walk.steps, walk.byte_classes())
    }

    #[test]
    fn constants_by_value() {
        assert_eq!(REGEX_COMPILE_BASE_OPS, 64);
        assert_eq!(MAX_REGEX_COMPILE_OPS, 65_536);
        assert_eq!(REGEX_BYTES_PER_COST_UNIT, 160);
        assert_eq!(MAX_REGEX_PROGRAM_BYTES, 3_145_728);
        assert_eq!(REGEX_ONEPASS_BYTES_PER_UNIT_CLASS, 24);
        assert_eq!(MAX_REGEX_ONEPASS_BYTES, 1_048_576);
        assert_eq!(crate::eval::evaluator::REGEX_SIZE_LIMIT, 1_048_576);
    }

    #[test]
    fn compile_cost_per_hir_shape() {
        // (pattern, program units, pattern length); all charge the 1 MiB
        // floor.
        let cases: &[(&str, usize, usize)] = &[
            ("b", 1, 1),                 // one literal byte
            ("abc", 3, 3),               // a literal of three bytes
            ("é", 2, 2),                 // a literal is counted in UTF-8 bytes
            ("a+", 3, 2),                // unbounded: (min 1 + 1) copies + 1
            ("a*", 2, 2),                // unbounded: (min 0 + 1) copies + 1
            ("a{2,5}", 6, 6),            // bounded: max 5 copies + 1
            ("(a)", 3, 3),               // capture: body + 2
            ("ab|cd", 6, 5),             // alternation: 2 branches + 2 + 2
            ("a|", 4, 2),                // an empty branch is one unit
            ("^ab", 5, 3),               // concatenation: 2 nodes + look 1 + literal 2
            ("[é-ê]{10}", 21, 11),       // class: its UTF-8 sequence is 2 bytes; 10 copies + 1
            ("(?-u:[ac]){50}", 101, 14), // byte class: 2 ranges; 50 copies + 1
            ("(?:a{10}){10}", 111, 13),  // counted repetition multiplies
            (r"[^\s\S]", 1, 7),          // an empty class is still one unit
            (r"(?-u:\b)x", 4, 9),        // an ASCII word boundary
        ];
        for &(pattern, units, len) in cases {
            assert_eq!(pattern.len(), len, "{pattern}");
            assert_eq!(walk(pattern, MAX_REGEX_COMPILE_OPS).0, units, "{pattern}");
            assert_eq!(
                cost(pattern),
                (64 + units.max(len), bytes(0, len)),
                "{pattern}"
            );
        }
        // Past the floor, the program size is charged.
        assert_eq!(cost("(?:a{100}){100}"), (10_165, 10_101 * 160 + 15));
    }

    #[test]
    fn compile_cost_charges_one_pass_dfa() {
        // A capture of 1,000 copies of 2 classes: 6,001 units; [ab] and
        // [cd] split the bytes at 97, 99 and 101, so 4 classes.
        assert_eq!(walk("([ab][cd]){1000}", 100_000).2, 4);
        assert_eq!(
            cost("([ab][cd]){1000}"),
            (64 + 6_001, bytes(6_001 * 160 + 6_001 * 4 * 24, 16))
        );
        // A capture of `a`: 3 classes (97 and 98).
        assert_eq!(walk("(a)", 100).2, 3);
        assert_eq!(
            cost("(a{10000})"),
            (64 + 10_003, bytes(10_003 * 160 + 10_003 * 3 * 24, 10))
        );
        // A Unicode word boundary also builds one: the word bytes (0-9, A-Z,
        // _, a-z, and 0x80 up) and `f` and `o` give 14 classes.
        assert_eq!(walk(r"\bfoo\b", 100).2, 14);
        assert_eq!(
            cost(r"\b(?:foo){1000}\b"),
            (64 + 3_006, bytes(3_006 * 160 + 3_006 * 14 * 24, 17))
        );
        // A byte boundary at 0 does not add a class.
        assert_eq!(walk(r"(\x00)", 100).2, 2);
        // Four anchored captures of the 127 bytes 0x01 to 0x7f: 522 units
        // and 129 classes, so the one-pass part is capped at 1 MiB. The
        // regex crate's compiled regex holds 1,078,528 bytes.
        let body: String = (1u8..=127).map(|b| format!("\\x{b:02x}")).collect();
        let pattern = format!("^{}", format!("({body})").repeat(4));
        let (units, _, classes) = walk(&pattern, MAX_REGEX_COMPILE_OPS);
        assert_eq!((units, classes), (522, 129));
        assert_eq!(
            cost(&pattern),
            (64 + 2_041, bytes(522 * 160 + 1_048_576, 2_041))
        );
    }

    #[test]
    fn compile_cost_charges_at_least_the_pattern_length() {
        // Verbose-mode comments add length but no program.
        let pattern = format!("(?x)a#{}", "c".repeat(1000));
        assert_eq!(cost(&pattern), (64 + 1006, bytes(0, 1006)));
        // The length is not capped with the program size.
        let pattern = format!("(?x)a#{}", "c".repeat(70_000));
        assert_eq!(cost(&pattern).0, 64 + 70_006);
    }

    #[test]
    fn compile_cost_caps_huge_estimates() {
        // 65,536 × 65,535 + 1 units: the operation part is capped at 65,536
        // and the program part at 3 MiB.
        assert_eq!(cost("(?:a{65535}){65535}"), (64 + 65_536, 3_145_728 + 19));
        // Nesting far past usize::MAX is capped the same way.
        assert_eq!(
            cost("(?:(?:(?:(?:a{65535}){65535}){65535}){65535}){65535}"),
            (64 + 65_536, 3_145_728 + 52)
        );
        // With a capture, the one-pass part is capped at 1 MiB.
        assert_eq!(
            cost("((?:a{65535}){65535})"),
            (64 + 65_536, 3_145_728 + 1_048_576 + 21)
        );
        // Just under each cap, that part is charged in full.
        assert_eq!(cost("a{19659}"), (64 + 19_660, bytes(19_660 * 160, 8)));
        assert_eq!(cost("a{65534}"), (64 + 65_535, 3_145_728 + 8));
        assert_eq!(
            cost("(a{14560})"),
            (64 + 14_563, bytes(14_563 * 160 + 14_563 * 3 * 24, 10))
        );
    }

    #[test]
    fn cost_walk_stops_at_its_limit() {
        // Below the limit the count is exact, at or past it the limit.
        assert_eq!(walk(r"\w", 1_000_000).0, 3_388);
        assert_eq!(walk(r"\w", 100).0, 100);
        assert_eq!(walk(&r"\w".repeat(1000), 10_000).0, 10_000);
        assert_eq!(walk("abc|def", 5).0, 5);
        assert_eq!(walk("abc|def", 8).0, 8);
        assert_eq!(walk("abc|def", 9).0, 8);
        assert_eq!(walk("(?:a{100}){100}", 500).0, 500);
        assert_eq!(walk("(a{100})", 50).0, 50);
    }

    #[test]
    fn cost_walk_steps_are_bounded_by_its_limit() {
        let limit = MAX_REGEX_COMPILE_OPS;
        // 20,000 `\w` classes of 3,388 units each.
        let (units, steps, _) = walk(&r"\w".repeat(20_000), limit);
        assert_eq!(units, limit);
        assert!(steps <= 2 * limit, "steps {steps}");
        // One `\w` class: its sequences are enumerated only up to the limit.
        let (units, steps, _) = walk(r"\w", 100);
        assert_eq!(units, 100);
        assert!(steps <= 100, "steps {steps}");
        // 125 nested groups, each after 19 `\w` classes (64,372 units), so
        // every level alone comes close to the limit.
        let mut pattern = String::from("x");
        for _ in 0..125 {
            pattern = format!("{}({pattern})", r"\w".repeat(19));
        }
        let (units, steps, _) = walk(&pattern, limit);
        assert_eq!(units, limit);
        assert!(steps <= 2 * limit + 500, "steps {steps}");
    }

    #[test]
    fn cost_walk_counts_its_steps() {
        // One step per node visited and per UTF-8 sequence enumerated.
        assert_eq!(walk("ab|cd", 100).1, 3);
        assert_eq!(walk("[é-ê]", 100).1, 2);
        // A concatenation with at least `limit` children is at the limit
        // before it visits any of them.
        assert_eq!(walk(&r"\w".repeat(200), 100), (100, 1, 1));
        // One that reaches exactly the limit visits no more children:
        // 30,000 `\w{0,1}` reach 65,536 units well before their last one.
        let steps = walk(&r"\w{0,1}".repeat(30_000), MAX_REGEX_COMPILE_OPS).1;
        assert!(steps <= 20_000, "steps {steps}");
    }

    #[test]
    fn compile_cost_of_unparsable_pattern_is_one_unit() {
        assert_eq!(cost("("), (65, bytes(0, 1)));
        assert_eq!(cost("a{2"), (67, bytes(0, 3)));
    }
}
