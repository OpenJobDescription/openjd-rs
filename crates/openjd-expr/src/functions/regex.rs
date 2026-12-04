// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Regex function implementations.

use crate::error::ExpressionError;
use crate::function_library::{EvalContext, PortableRegex};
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
/// section of `specs/expr/regex.md`). On the x86-64 host these constants were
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
    /// The program-size units the estimate counted (see [`CostWalk`]).
    pub(crate) units: usize,
    /// Memory projected before the regex is built: `entry_bytes` plus
    /// [`REGEX_BUILD_BYTES_PER_COST_UNIT`] per unit, for the compiler's
    /// working state, which is live beside the finished programs during
    /// the build.
    pub(crate) build_bytes: usize,
}

/// Heap bytes per program unit a build holds beyond what the finished
/// regex keeps: the Thompson builder's states beside the forward and
/// reverse NFAs. Builds measured up to about 180 per unit past their
/// `entry_bytes` (`[ab]{0,8193}` peaked at 2,812,869 bytes for 8,195 units
/// and a 1,311,052-byte entry; `([ab]{0,8193})` at 3,075,501 for a
/// 1,901,486-byte entry).
pub(crate) const REGEX_BUILD_BYTES_PER_COST_UNIT: usize = 200;

/// Bytes in a PikeVM capture slot (`Option<NonMaxUsize>`), in a sparse-set
/// entry pair (two `StateID`s), and in a stack frame (`FollowEpsilon`),
/// rounded up to one figure: see [`RegexSearchCost::of`].
pub(crate) const PIKEVM_BYTES_PER_STATE_SLOT: usize = 16;

/// Capture-slot copies charged as one operation. The PikeVM copies at most
/// one row of capture slots per automaton state per haystack byte, so a
/// search of `n` bytes copies at most `n` × states × slots slots. A copy is
/// an 8-byte move; an aarch64 Linux host measured 0.073 ns per copy for a search that
/// copied 3.8 × 10¹¹ slots, and the evaluator spends 0.2 to 0.3 µs per
/// operation, so one operation is worth about 3,400 copies. The constant
/// is the next power of two below, leaving room for slower hosts.
pub(crate) const REGEX_SLOT_COPIES_PER_OP: usize = 2048;

/// What one search with a compiled regex can cost, beyond the operations
/// its haystack's length is charged.
///
/// A pattern with an explicit capture group can need the PikeVM's capture
/// slots: [`PIKEVM_BYTES_PER_STATE_SLOT`] per automaton state per slot, and
/// a slot-row copy per state per haystack byte. Both are charged from the
/// exact state and slot counts of the automaton the regex crate searches
/// with (see [`regex_search_cost`]). A pattern without one has only the
/// two slots of the whole match, and its slot table is bounded by the
/// automaton's size limit, as the regex crate's other search caches are by
/// their fixed capacities; it is charged nothing here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct RegexSearchCost {
    /// Memory a search can allocate for its capture slots, projected with
    /// `check_memory` before the search.
    pub(crate) slot_table_bytes: usize,
    /// Capture slots a search can copy per haystack position.
    pub(crate) slot_copies_per_byte: usize,
}

impl RegexSearchCost {
    /// The cost when the automaton cannot be built, which the regex build
    /// that follows reports: saturated, so nothing can search with it.
    const SATURATED: RegexSearchCost = RegexSearchCost {
        slot_table_bytes: usize::MAX,
        slot_copies_per_byte: usize::MAX,
    };

    /// The cost of an automaton of `states` states with `slots` capture
    /// slots per state and `edges` epsilon edges that push a search stack
    /// frame (each union alternate and each capture state), saturating.
    ///
    /// The search state is [`PIKEVM_BYTES_PER_STATE_SLOT`] × ((`states` +
    /// 3) × (`slots` + 2) + 2 × (`edges` + 2)) bytes: the PikeVM's two slot
    /// tables of (`states` + 1) × `slots` 8-byte slots and its two sparse
    /// sets of 8 bytes per state, a stack of at most `edges` + 1 16-byte
    /// frames whose capacity may double, and the meta engine's and the
    /// one-pass DFA's capture slots, `slots` each. The copies are
    /// (`states` + 1) × `slots` per haystack position. The Capture Search
    /// section of `specs/expr/regex.md` derives both.
    pub(crate) fn of(states: usize, slots: usize, edges: usize) -> RegexSearchCost {
        let rows = states.saturating_add(1);
        let units = rows
            .saturating_add(2)
            .saturating_mul(slots.saturating_add(2))
            .saturating_add(edges.saturating_add(2).saturating_mul(2));
        RegexSearchCost {
            slot_table_bytes: units.saturating_mul(PIKEVM_BYTES_PER_STATE_SLOT),
            slot_copies_per_byte: rows.saturating_mul(slots),
        }
    }

    /// The operations a search over `haystack_len` bytes is charged: its
    /// `haystack_len` + 1 positions × [`Self::slot_copies_per_byte`] /
    /// [`REGEX_SLOT_COPIES_PER_OP`], rounded up. The product is computed in
    /// `u128`, which holds it for any `usize` operands, so only a quotient
    /// past `usize::MAX` saturates. 0 for a cost with no slot copies.
    pub(crate) fn ops(&self, haystack_len: usize) -> usize {
        let wide = |n: usize| u128::try_from(n).unwrap_or(u128::MAX);
        let copies = wide(haystack_len)
            .saturating_add(1)
            .saturating_mul(wide(self.slot_copies_per_byte));
        usize::try_from(copies.div_ceil(wide(REGEX_SLOT_COPIES_PER_OP))).unwrap_or(usize::MAX)
    }
}

/// What a [`PortableRegex`] holds and the evaluator's cache keeps for a
/// built-in function's pattern: the compiled regex and its search cost.
///
/// The built-in functions search with their own [`Searches`], whose cache
/// is dropped when the call ends, so `regex`'s own search caches stay
/// empty; and while a function holds the [`PortableRegex`], the evaluator
/// keeps the entry, and its charge, in its cache.
#[derive(Debug)]
pub(crate) struct PortableEntry {
    /// The pattern `regex` was compiled from.
    pub(crate) pattern: String,
    pub(crate) regex: regex_automata::meta::Regex,
    pub(crate) search: RegexSearchCost,
    /// The memory a cache holding the entry is charged for it
    /// ([`RegexCompileCost::entry_bytes`]).
    pub(crate) entry_bytes: usize,
    /// What its compile charged, which each lookup that returns it charges
    /// again.
    pub(crate) charges: CompileCharges,
}

/// The searches of one built-in function call over `haystack`, each
/// charged before it runs. The matches are those of the regex crate's
/// `Regex::captures_iter` and `Regex::find_iter`: both are this
/// `Searcher` loop over the same engine (`regex_automata::meta::Regex`'s
/// `CapturesMatches` and `FindMatches`), here with the charge inside it,
/// so each search the iteration runs, including the one after an empty
/// match, is charged for the positions it can visit.
struct Searches<'r, 'h> {
    entry: &'r PortableEntry,
    cache: regex_automata::meta::Cache,
    caps: regex_automata::util::captures::Captures,
    it: regex_automata::util::iter::Searcher<'h>,
}

impl<'r, 'h> Searches<'r, 'h> {
    /// Searches with `re` over `haystack`, after charging `check_memory`
    /// the search state they can allocate.
    fn new(
        ctx: Ctx,
        re: &'r PortableRegex,
        haystack: &'h str,
    ) -> Result<Searches<'r, 'h>, ExpressionError> {
        let entry = re.entry().as_ref();
        ctx.check_memory(entry.search.slot_table_bytes)?;
        Ok(Searches {
            entry,
            cache: entry.regex.create_cache(),
            caps: entry.regex.create_captures(),
            it: regex_automata::util::iter::Searcher::new(regex_automata::Input::new(haystack)),
        })
    }

    /// The next match's capture groups, if any.
    fn next_captures(
        &mut self,
        ctx: Ctx,
    ) -> Result<Option<&regex_automata::util::captures::Captures>, ExpressionError> {
        Ok(self.advance(ctx, true)?.map(|_| &self.caps))
    }

    /// The next match's span, if any.
    fn next_match(&mut self, ctx: Ctx) -> Result<Option<regex_automata::Span>, ExpressionError> {
        Ok(self.advance(ctx, false)?.map(|m| m.span()))
    }

    fn advance(
        &mut self,
        ctx: Ctx,
        captures: bool,
    ) -> Result<Option<regex_automata::Match>, ExpressionError> {
        let Searches {
            entry,
            cache,
            caps,
            it,
        } = self;
        let mut charged = Ok(());
        let found = it.try_advance(|input| {
            // Each search is charged at least one operation, so the
            // operation budget bounds how many an iteration runs.
            let ops = entry
                .search
                .ops(input.end().saturating_sub(input.start()))
                .max(1);
            if let Err(e) = ctx.count_ops(ops) {
                charged = Err(e);
                return Ok(None);
            }
            if captures {
                entry.regex.search_captures_with(cache, input, caps);
                Ok(caps.get_match())
            } else {
                Ok(entry.regex.search_with(cache, input))
            }
        });
        charged?;
        // The closure never returns an error, and the regex has no search
        // limits that could stop a search, so this error is not expected;
        // it is reported rather than dropped.
        found.map_err(|e| ExpressionError::new(format!("Regex search failed: {e}")))
    }
}

/// A context that adds `held` bytes, the state a call's searches keep
/// alive, to every memory check it forwards, so the call's output is
/// charged beside that state for as long as the call runs.
struct Holding<'a> {
    ctx: &'a mut dyn EvalContext,
    held: usize,
}

impl EvalContext for Holding<'_> {
    fn path_format(&self) -> crate::path_mapping::PathFormat {
        self.ctx.path_format()
    }
    fn count_op(&mut self) -> Result<(), ExpressionError> {
        self.ctx.count_op()
    }
    fn count_ops(&mut self, n: usize) -> Result<(), ExpressionError> {
        self.ctx.count_ops(n)
    }
    fn count_string_ops(&mut self, len: usize) -> Result<(), ExpressionError> {
        self.ctx.count_string_ops(len)
    }
    fn check_memory(&self, bytes: usize) -> Result<(), ExpressionError> {
        self.ctx.check_memory(bytes.saturating_add(self.held))
    }
    fn hold_call_memory(&mut self, bytes: usize) -> Result<(), ExpressionError> {
        self.ctx.check_memory(bytes.saturating_add(self.held))?;
        self.ctx.hold_call_memory(bytes)
    }
    fn get_or_compile_regex(&mut self, pattern: &str) -> Result<regex::Regex, ExpressionError> {
        self.ctx.get_or_compile_regex(pattern)
    }
    fn get_or_compile_portable_regex(
        &mut self,
        pattern: &str,
        anchored: bool,
    ) -> Result<PortableRegex, ExpressionError> {
        self.ctx.get_or_compile_portable_regex(pattern, anchored)
    }
}

/// The search cost of the regex compiled from `hir`, which has `units`
/// program-size units (see [`regex_compile_cost`]).
///
/// For a pattern with an explicit capture group, this builds the forward
/// Thompson NFA the regex crate's searches run on, with the configuration
/// its `RegexBuilder` gives it (UTF-8 empty matches, no shrinking, every
/// capture group, the per-regex size limit), and reads its state and slot
/// counts. The build is bounded by the size limit and charged `units`
/// operations first, the same as each program unit of the compile. It
/// is not kept.
pub(crate) fn regex_search_cost<C: EvalContext + ?Sized>(
    ctx: &mut C,
    hir: &regex_syntax::hir::Hir,
    units: usize,
) -> Result<RegexSearchCost, ExpressionError> {
    if hir.properties().explicit_captures_len() == 0 {
        return Ok(RegexSearchCost::default());
    }
    ctx.count_ops(units)?;
    let config = regex_automata::nfa::thompson::Config::new()
        .utf8(true)
        .reverse(false)
        .nfa_size_limit(Some(crate::eval::evaluator::REGEX_SIZE_LIMIT))
        .shrink(false)
        .which_captures(regex_automata::nfa::thompson::WhichCaptures::All);
    Ok(
        match regex_automata::nfa::thompson::Compiler::new()
            .configure(config)
            .build_from_hir(hir)
        {
            Ok(nfa) => {
                use regex_automata::nfa::thompson::State;
                let edges = nfa.states().iter().fold(0usize, |n, state| {
                    n.saturating_add(match state {
                        State::Union { alternates } => alternates.len(),
                        State::BinaryUnion { .. } => 2,
                        State::Capture { .. } => 1,
                        _ => 0,
                    })
                });
                RegexSearchCost::of(nfa.states().len(), nfa.group_info().slot_len(), edges)
            }
            Err(_) => RegexSearchCost::SATURATED,
        },
    )
}

/// Estimate what compiling a pattern of `pattern_len` bytes costs, from its
/// `regex_syntax` HIR (`None` for a pattern that does not parse). Callers
/// pass the compiled pattern's length, which for `re_match` includes its
/// `^(?:...)` wrapper.
///
/// The estimate is in units of compiled program size, counted by
/// [`CostWalk`] up to [`MAX_REGEX_COMPILE_OPS`]: it multiplies out counted
/// repetition, so `(?:a{100}){100}` is 10,101 units though it is 15
/// characters long.
///
/// - The operation charge is [`REGEX_COMPILE_BASE_OPS`] plus the units, but
///   never less than that base plus `pattern_len`, which pays for parsing
///   the pattern.
/// - The memory charge is the larger of `REGEX_SIZE_LIMIT` (1 MiB) and the
///   estimated size, plus `pattern_len`. The estimated size is
///   [`REGEX_BYTES_PER_COST_UNIT`] per unit up to [`MAX_REGEX_PROGRAM_BYTES`],
///   plus, when the HIR has an explicit capture group or a Unicode word
///   boundary, [`REGEX_ONEPASS_BYTES_PER_UNIT_CLASS`] per unit per estimated
///   byte class up to [`MAX_REGEX_ONEPASS_BYTES`].
///
/// The charge has a 1 MiB floor for what a small compiled regex keeps
/// beside its program; the prefilters it may keep are charged on top by
/// [`charge_compile`] (see [`charge_prefilters`]).
///
/// A pattern that does not parse is charged one unit: compiling it fails
/// at once, and the compile reports the error.
pub(crate) fn regex_compile_cost(
    hir: Option<&regex_syntax::hir::Hir>,
    pattern_len: usize,
) -> RegexCompileCost {
    let (units, onepass_bytes) = match hir {
        Some(hir) => {
            let mut walk = CostWalk::default();
            let units = walk.units(hir, MAX_REGEX_COMPILE_OPS);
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
        None => (1, 0),
    };
    let ops = REGEX_COMPILE_BASE_OPS.saturating_add(units.max(pattern_len));
    let program_bytes = units
        .saturating_mul(REGEX_BYTES_PER_COST_UNIT)
        .min(MAX_REGEX_PROGRAM_BYTES);
    let entry_bytes = program_bytes
        .saturating_add(onepass_bytes)
        .max(crate::eval::evaluator::REGEX_SIZE_LIMIT)
        .saturating_add(pattern_len);
    RegexCompileCost {
        ops,
        entry_bytes,
        units,
        build_bytes: entry_bytes
            .saturating_add(units.saturating_mul(REGEX_BUILD_BYTES_PER_COST_UNIT)),
    }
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
    /// Compile Cost section of `specs/expr/regex.md`), a unit took 0.05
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

/// Heap bytes charged, as a projection, per pattern byte for the AST a
/// parse builds: `regex_syntax`'s AST held 41 to 220 bytes per pattern
/// byte (`\w` repeated at the low end, `[ab]` at the high end).
pub(crate) const REGEX_AST_BYTES_PER_PATTERN_BYTE: usize = 256;

/// Heap bytes charged, as a projection, per pattern byte for the HIR a
/// translation builds, before its classes: a repeated `.` held 190 bytes
/// per pattern byte after translating, and repeated `|` peaked at 363 while
/// translating. With [`REGEX_AST_BYTES_PER_PATTERN_BYTE`], 512 covers the
/// AST and the translation's peak together, which reached at most 437.
pub(crate) const REGEX_HIR_BYTES_PER_PATTERN_BYTE: usize = 256;

/// Heap bytes charged, as a projection, per class range a translation
/// builds: `\W`'s 797 ranges held 25,630 bytes (32 per range).
pub(crate) const REGEX_HIR_BYTES_PER_CLASS_RANGE: usize = 40;

/// Class ranges a translation builds per operation it is charged: `\W`
/// (797 ranges) took 8.1 µs and `[\w\W]` (1,593) 22 µs to translate, about
/// 16 ranges per 0.25 µs operation.
pub(crate) const REGEX_CLASS_RANGES_PER_OP: usize = 16;

/// Codepoints a case-insensitive translation folds per operation it is
/// charged. Folding a class walks every codepoint of each of its merged
/// ranges that has any codepoint in the case folding table, and skips the
/// others (see [`fold_walk`]): `(?i:[\x00-\uFFFF])` took 1.14 ms (17 ns per
/// codepoint) and `(?i:[\s\S])` 4.4 ms (4 ns per codepoint). At 0.25 µs
/// per operation those are 15 and 62 codepoints' worth; 8 leaves a margin
/// of about 2 times over those. On a loaded host, `(?i)[\w]` folded at
/// 41 ns per codepoint, about 6 codepoints' worth per operation, so the
/// charge can fall short of the fold alone by about a quarter; a whole
/// compile is still charged within its time, as its program units
/// dominate.
pub(crate) const REGEX_FOLD_CODEPOINTS_PER_OP: usize = 8;

/// Heap bytes charged, as a projection, per folded codepoint, up to
/// [`MAX_REGEX_FOLD_CODEPOINTS_PER_CLASS`] times the number of classes: folding
/// adds one range per case variant it finds (`(?i:[\s\S])` held 43,149
/// bytes).
pub(crate) const REGEX_HIR_BYTES_PER_FOLDED_CODEPOINT: usize = 16;

/// The most codepoints per class charged for fold memory: the simple case
/// folding table has under 4,096 entries, so a fold adds at most that many
/// ranges to one class.
pub(crate) const MAX_REGEX_FOLD_CODEPOINTS_PER_CLASS: usize = 4096;

/// Pattern bytes times group nesting levels (see [`TranslationCost::nest_ops`])
/// charged per operation, for a lookup's two translations together.
/// `regex_syntax` flattens a concatenation or alternation into the one
/// holding it one level at a time, and recomputes the result's properties,
/// so a group nested `d` deep touches what it holds about `d` times. In a
/// release build `(?:^` nested 8 to 124 times around 25,000 `^` took 35 to
/// 43 ns per pattern byte per level to translate once (111 ms at 124), so a
/// lookup's two translations take 70 to 86 ns per unit. At 4 units per
/// 0.25 µs operation, a whole `re_search` of that pattern nested 64 deep
/// (119 to 133 ms) is charged 0.26 to 0.29 µs of work per operation. With
/// `a^` in place of `^`, literals between looks, which each level copies
/// again, it is about 0.35 µs (161 ms).
pub(crate) const REGEX_NEST_UNITS_PER_OP: usize = 4;

/// The deepest a portable pattern may nest groups (capturing,
/// non-capturing and flag groups). Deeper patterns are refused by
/// validation, as an implementation limit: Python's `re` has none below its
/// own parser's.
pub(crate) const MAX_REGEX_GROUP_DEPTH: usize = 64;

/// Operations charged, for a lookup's two translations together, per
/// literal of a pattern that turns on case-insensitive matching: each cased
/// literal becomes a class of its case variants, and an alternation of
/// such classes is unioned into one class branch by branch. In a release
/// build a `re_search` of `(?i)` followed by `a|b|...|z` repeated, 2,600 to
/// 41,600 branches, took about 1 µs per branch, linear in the branches,
/// where the pattern's length and nesting charge about 2.5 operations per
/// branch; with these 4 more, 0.16 to 0.19 µs per operation.
pub(crate) const REGEX_CASE_INSENSITIVE_LITERAL_OPS: usize = 4;

/// The class ranges and codepoints assumed for a Unicode property class
/// (`\p{...}`), whose table the AST does not show. Validation rejects these,
/// so only `get_or_compile_regex` callers can reach them.
const UNICODE_CLASS_RANGES: usize = 8192;
const UNICODE_CODEPOINTS: usize = 0x11_0000;

/// What translating an AST to HIR will cost, estimated from the AST before
/// translating it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct TranslationCost {
    /// Class ranges the translation builds: each Perl class's table, 2 per
    /// `.`, and each item of a bracketed class counted twice (for the union
    /// and the negation or fold that follow it) at each level of class
    /// nesting or set operation it is inside, since each level builds its
    /// class again from what it holds.
    ranges: usize,
    /// For each bracketed class, its table items (Perl, ASCII and Unicode
    /// classes, and nested classes) after the first, times the ranges it
    /// holds: the translation unions each such item into the class built so
    /// far, which sorts the whole class again. For each alternation, its
    /// branches times the ranges they hold, for the same union when the
    /// branches are classes.
    union_ranges: usize,
    /// The open classes' (table items, ranges) during the walk.
    open: Vec<(usize, usize)>,
    /// The open alternations' ranges counted before them, during the walk.
    alternations: Vec<usize>,
    /// Open classes and set operations during the walk.
    depth: usize,
    /// Codepoints a case-insensitive translation walks to fold the
    /// pattern's classes: set by [`Self::with_fold_walk`], 0 until then.
    fold_codepoints: usize,
    /// Classes a case-insensitive translation may fold: bracketed classes,
    /// nested ones included, and Unicode property classes outside brackets.
    classes: usize,
    /// Whether any flag group turns on case-insensitive matching (an `i`
    /// before any `-`).
    case_insensitive: bool,
    /// Open groups during the walk.
    groups: usize,
    /// The deepest the pattern nests groups.
    group_depth: usize,
    /// The pattern's literals, outside classes.
    literals: usize,
}

impl TranslationCost {
    /// Walk `ast` (iteratively, through `regex_syntax::ast::visit`).
    fn of(ast: &regex_syntax::ast::Ast) -> TranslationCost {
        regex_syntax::ast::visit(ast, TranslationCost::default())
            .unwrap_or_else(|never| match never {})
    }

    fn fold_codepoints(&self) -> usize {
        if self.case_insensitive {
            self.fold_codepoints
        } else {
            0
        }
    }

    /// With `case_insensitive`, set the fold walk (see
    /// [`class_set_fold_walk`]). It gathers and sorts each bracketed class's
    /// ranges, so its work is O(n log n) in [`Self::ranges`], which
    /// [`Self::range_ops`] charges first.
    fn with_fold_walk(mut self, ast: &regex_syntax::ast::Ast) -> TranslationCost {
        if self.case_insensitive {
            #[cfg(test)]
            tests::FOLD_WALKS.with(|n| n.set(n.get() + 1));
            self.fold_codepoints =
                regex_syntax::ast::visit(ast, FoldWalk(0)).unwrap_or_else(|never| match never {});
        }
        self
    }

    /// Operations to charge for the ranges and the class unions, at each
    /// charged parse: the translation runs twice per charged parse on an
    /// evaluator cache miss, once here and once in `RegexBuilder`.
    fn range_ops(&self) -> usize {
        self.ranges
            .saturating_add(self.union_ranges)
            .div_ceil(REGEX_CLASS_RANGES_PER_OP)
            .saturating_mul(2)
    }

    /// Operations to charge, at each charged parse, for the nesting of a
    /// `pattern_len`-byte pattern in both of a lookup's translations:
    /// `pattern_len × (group depth + 1)` over [`REGEX_NEST_UNITS_PER_OP`].
    /// With `wrapped`, the second translation is of the pattern inside one
    /// more group, `wrapper_len` bytes longer (`re_match`'s `^(?:...)`), and
    /// both are charged at that length and depth.
    fn nest_ops(&self, pattern_len: usize, wrapper_len: Option<usize>) -> usize {
        let (len, depth) = match wrapper_len {
            Some(extra) => (
                pattern_len.saturating_add(extra),
                self.group_depth.saturating_add(1),
            ),
            None => (pattern_len, self.group_depth),
        };
        len.saturating_mul(depth.saturating_add(1))
            .div_ceil(REGEX_NEST_UNITS_PER_OP)
    }

    /// Operations to charge, at each charged parse, for the literals of a
    /// case-insensitive pattern in both of a lookup's translations.
    fn literal_ops(&self) -> usize {
        if self.case_insensitive {
            self.literals
                .saturating_mul(REGEX_CASE_INSENSITIVE_LITERAL_OPS)
        } else {
            0
        }
    }

    /// Operations to charge for the fold walk, likewise twice.
    fn fold_ops(&self) -> usize {
        self.fold_codepoints()
            .div_ceil(REGEX_FOLD_CODEPOINTS_PER_OP)
            .saturating_mul(2)
    }

    /// All the operations to charge at each charged parse.
    #[cfg(test)]
    fn ops(&self) -> usize {
        self.range_ops().saturating_add(self.fold_ops())
    }

    /// Heap the HIR of a `pattern_len`-byte pattern may take while the AST
    /// is still live, to project against the memory budget.
    fn parse_bytes(&self, pattern_len: usize) -> usize {
        let folded = self.fold_codepoints().min(
            self.classes
                .saturating_mul(MAX_REGEX_FOLD_CODEPOINTS_PER_CLASS),
        );
        pattern_len
            .saturating_mul(REGEX_AST_BYTES_PER_PATTERN_BYTE + REGEX_HIR_BYTES_PER_PATTERN_BYTE)
            .saturating_add(self.ranges.saturating_mul(REGEX_HIR_BYTES_PER_CLASS_RANGE))
            .saturating_add(folded.saturating_mul(REGEX_HIR_BYTES_PER_FOLDED_CODEPOINT))
    }
}

/// The table of a Perl class (`\d`, `\s`, `\w`, plain or negated), read
/// once from `regex_syntax`.
fn perl_class(
    kind: &regex_syntax::ast::ClassPerlKind,
    negated: bool,
) -> &'static regex_syntax::hir::ClassUnicode {
    use regex_syntax::ast::ClassPerlKind;
    use regex_syntax::hir::{Class, ClassUnicode, ClassUnicodeRange, HirKind};
    static TABLES: std::sync::LazyLock<[ClassUnicode; 6]> = std::sync::LazyLock::new(|| {
        let table = |p: &str| match regex_syntax::Parser::new().parse(p).map(|h| h.into_kind()) {
            Ok(HirKind::Class(Class::Unicode(c))) => c,
            _ => ClassUnicode::new([ClassUnicodeRange::new('\0', char::MAX)]),
        };
        [
            table(r"\d"),
            table(r"\D"),
            table(r"\s"),
            table(r"\S"),
            table(r"\w"),
            table(r"\W"),
        ]
    });
    let i = match kind {
        ClassPerlKind::Digit => 0,
        ClassPerlKind::Space => 2,
        ClassPerlKind::Word => 4,
    };
    &TABLES[i + usize::from(negated)]
}

/// The ranges and codepoints of a Perl class table.
fn perl_class_table(kind: &regex_syntax::ast::ClassPerlKind, negated: bool) -> (usize, usize) {
    let class = perl_class(kind, negated);
    (class.ranges().len(), class_codepoints(class))
}

fn class_codepoints(class: &regex_syntax::hir::ClassUnicode) -> usize {
    class
        .ranges()
        .iter()
        .map(|r| (u32::from(r.end()) - u32::from(r.start())) as usize + 1)
        .sum()
}

/// The codepoints in `regex_syntax`'s simple case folding table, sorted:
/// the codepoints that, folded as a one-codepoint class, add to it. The
/// table comes from `regex_syntax` itself rather than the standard
/// library's case mappings, which name other codepoints and follow the
/// Unicode version of the toolchain that builds this crate.
fn foldable_codepoints() -> &'static [u32] {
    use regex_syntax::hir::{ClassUnicode, ClassUnicodeRange};
    static FOLDABLE: std::sync::LazyLock<Vec<u32>> = std::sync::LazyLock::new(|| {
        (0..=u32::from(char::MAX))
            .filter_map(char::from_u32)
            .filter(|&c| {
                let one = ClassUnicode::new([ClassUnicodeRange::new(c, c)]);
                let mut folded = one.clone();
                folded.case_fold_simple();
                folded != one
            })
            .map(u32::from)
            .collect()
    });
    &FOLDABLE
}

/// Codepoints `regex_syntax` walks to fold `class`: it skips a range with no
/// codepoint in the case folding table and walks every codepoint of one
/// with any.
fn fold_walk(class: &regex_syntax::hir::ClassUnicode) -> usize {
    let foldable = foldable_codepoints();
    class
        .ranges()
        .iter()
        .filter(|r| {
            let i = foldable.partition_point(|&c| c < u32::from(r.start()));
            foldable.get(i).is_some_and(|&c| c <= u32::from(r.end()))
        })
        .map(|r| (u32::from(r.end()) - u32::from(r.start())) as usize + 1)
        .sum()
}

/// Codepoints `regex_syntax` walks to fold a case-insensitive bracketed
/// class with this set (see [`fold_walk`]).
///
/// The translation folds a class and then negates it, so the outer class's
/// own negation doesn't change its walk. It folds each nested class, and
/// each side of a set operation, on its own first, then the class holding
/// them; a class built only from folded classes is marked folded and isn't
/// walked again (negation, union and intersection keep the mark). A nested
/// class's negation applies before the outer class sees it. The result of a
/// set operation is taken as the union of its sides, a superset of what it
/// is. Each level gathers and sorts what it holds, which
/// [`TranslationCost::ranges`] charges per level.
fn class_set_fold_walk(set: &regex_syntax::ast::ClassSet) -> usize {
    let (class, folded, bridged, walk) = fold_class_set(set);
    walk.saturating_add(own_fold_walk(&class, folded, bridged))
}

/// The walk of a class's own fold: none if it is folded already; every
/// codepoint of every range if it holds a folded class with cased
/// codepoints, whose case variants (which the estimate doesn't compute)
/// can join any of its ranges to a cased one; otherwise [`fold_walk`].
fn own_fold_walk(class: &regex_syntax::hir::ClassUnicode, folded: bool, bridged: bool) -> usize {
    if folded {
        0
    } else if bridged {
        class_codepoints(class)
    } else {
        fold_walk(class)
    }
}

/// The ranges `set` names, whether they are all from folded classes,
/// whether any of them comes from a folded class with cased codepoints
/// (see [`own_fold_walk`]), and the walks of the classes folded on their
/// own inside it.
fn fold_class_set(
    set: &regex_syntax::ast::ClassSet,
) -> (regex_syntax::hir::ClassUnicode, bool, bool, usize) {
    use regex_syntax::ast::ClassSet;
    use regex_syntax::hir::ClassUnicode;
    let mut walk = 0usize;
    let mut bridged = false;
    let mut ranges = Vec::new();
    let folded = match set {
        ClassSet::Item(item) => collect_class_set_item(item, &mut ranges, &mut bridged, &mut walk),
        ClassSet::BinaryOp(op) => {
            for side in [&op.lhs, &op.rhs] {
                let (class, folded, side_bridged, side_walk) = fold_class_set(side);
                walk = walk.saturating_add(side_walk).saturating_add(own_fold_walk(
                    &class,
                    folded,
                    side_bridged,
                ));
                ranges.extend(class.ranges().iter().copied());
            }
            true
        }
    };
    (ClassUnicode::new(ranges), folded, bridged, walk)
}

/// Add the ranges `item` names to `out` and the walks of the classes folded
/// on their own inside it to `walk`; returns whether it is made only of
/// folded classes.
fn collect_class_set_item(
    item: &regex_syntax::ast::ClassSetItem,
    out: &mut Vec<regex_syntax::hir::ClassUnicodeRange>,
    bridged: &mut bool,
    walk: &mut usize,
) -> bool {
    use regex_syntax::ast::ClassSetItem;
    use regex_syntax::hir::ClassUnicodeRange;
    match item {
        ClassSetItem::Empty(_) => true,
        ClassSetItem::Literal(lit) => {
            out.push(ClassUnicodeRange::new(lit.c, lit.c));
            false
        }
        ClassSetItem::Range(range) => {
            out.push(ClassUnicodeRange::new(range.start.c, range.end.c));
            false
        }
        // A negated ASCII class is the complement over all of Unicode, as
        // regex_syntax builds it.
        ClassSetItem::Ascii(ascii) if ascii.negated => {
            out.push(ClassUnicodeRange::new('\0', char::MAX));
            false
        }
        ClassSetItem::Ascii(_) => {
            out.push(ClassUnicodeRange::new('\0', '\x7f'));
            false
        }
        ClassSetItem::Unicode(_) => {
            out.push(ClassUnicodeRange::new('\0', char::MAX));
            false
        }
        ClassSetItem::Perl(perl) => {
            out.extend(
                perl_class(&perl.kind, perl.negated)
                    .ranges()
                    .iter()
                    .copied(),
            );
            false
        }
        ClassSetItem::Bracketed(inner) => {
            let (mut class, folded, inner_bridged, inner_walk) = fold_class_set(&inner.kind);
            *walk = walk
                .saturating_add(inner_walk)
                .saturating_add(own_fold_walk(&class, folded, inner_bridged));
            *bridged |= fold_walk(&class) > 0;
            if inner.negated {
                class.negate();
            }
            out.extend(class.ranges().iter().copied());
            true
        }
        ClassSetItem::Union(union) => {
            let mut folded = true;
            for item in &union.items {
                folded &= collect_class_set_item(item, out, bridged, walk);
            }
            folded
        }
    }
}

/// The fold walk of a case-insensitive pattern's classes (see
/// [`fold_walk`]): each top-level bracketed class, and each Unicode
/// property class, taken as every codepoint.
struct FoldWalk(usize);

impl regex_syntax::ast::Visitor for FoldWalk {
    type Output = usize;
    type Err = std::convert::Infallible;

    fn finish(self) -> Result<usize, Self::Err> {
        Ok(self.0)
    }

    fn visit_pre(&mut self, ast: &regex_syntax::ast::Ast) -> Result<(), Self::Err> {
        use regex_syntax::ast::Ast;
        let walk = match ast {
            Ast::ClassBracketed(class) => class_set_fold_walk(&class.kind),
            Ast::ClassUnicode(_) => UNICODE_CODEPOINTS,
            _ => 0,
        };
        self.0 = self.0.saturating_add(walk);
        Ok(())
    }
}

impl TranslationCost {
    fn open_class(&mut self) {
        self.open.push((0, 0));
        self.depth = self.depth.saturating_add(1);
    }

    /// Close the innermost class: charge its unions, and pass its ranges to
    /// the class holding it.
    fn close_class(&mut self) {
        if let Some((tables, ranges)) = self.open.pop() {
            self.union_ranges = self
                .union_ranges
                .saturating_add(tables.saturating_sub(1).saturating_mul(ranges));
            if let Some(parent) = self.open.last_mut() {
                parent.1 = parent.1.saturating_add(ranges);
            }
        }
        self.depth = self.depth.saturating_sub(1);
    }
}

impl regex_syntax::ast::Visitor for TranslationCost {
    type Output = TranslationCost;
    type Err = std::convert::Infallible;

    fn finish(self) -> Result<TranslationCost, Self::Err> {
        Ok(self)
    }

    fn visit_post(&mut self, ast: &regex_syntax::ast::Ast) -> Result<(), Self::Err> {
        match ast {
            regex_syntax::ast::Ast::ClassBracketed(_) => self.close_class(),
            regex_syntax::ast::Ast::Group(_) => self.groups = self.groups.saturating_sub(1),
            // An alternation whose branches are classes is translated into
            // one class, by unioning each branch into the class built so
            // far, which sorts it again: about branches × ranges. Charged
            // for every alternation, from the ranges its branches hold.
            regex_syntax::ast::Ast::Alternation(alt) => {
                let before = self.alternations.pop().unwrap_or(self.ranges);
                let inside = self.ranges.saturating_sub(before);
                self.union_ranges = self
                    .union_ranges
                    .saturating_add(alt.asts.len().saturating_mul(inside));
            }
            _ => {}
        }
        Ok(())
    }

    fn visit_class_set_item_post(
        &mut self,
        item: &regex_syntax::ast::ClassSetItem,
    ) -> Result<(), Self::Err> {
        if let regex_syntax::ast::ClassSetItem::Bracketed(_) = item {
            self.close_class();
        }
        Ok(())
    }

    fn visit_class_set_binary_op_pre(
        &mut self,
        _op: &regex_syntax::ast::ClassSetBinaryOp,
    ) -> Result<(), Self::Err> {
        self.depth = self.depth.saturating_add(1);
        Ok(())
    }

    fn visit_class_set_binary_op_post(
        &mut self,
        _op: &regex_syntax::ast::ClassSetBinaryOp,
    ) -> Result<(), Self::Err> {
        self.depth = self.depth.saturating_sub(1);
        Ok(())
    }

    fn visit_pre(&mut self, ast: &regex_syntax::ast::Ast) -> Result<(), Self::Err> {
        use regex_syntax::ast::{Ast, Flag, FlagsItemKind, GroupKind};
        // `i` turns case-insensitive matching on only before a `-`.
        let sets_case_insensitive = |flags: &regex_syntax::ast::Flags| {
            flags
                .items
                .iter()
                .take_while(|item| !matches!(item.kind, FlagsItemKind::Negation))
                .any(|item| matches!(item.kind, FlagsItemKind::Flag(Flag::CaseInsensitive)))
        };
        match ast {
            Ast::Flags(set) => self.case_insensitive |= sets_case_insensitive(&set.flags),
            Ast::Group(group) => {
                if let GroupKind::NonCapturing(flags) = &group.kind {
                    self.case_insensitive |= sets_case_insensitive(flags);
                }
                self.groups = self.groups.saturating_add(1);
                self.group_depth = self.group_depth.max(self.groups);
            }
            Ast::Literal(_) => self.literals = self.literals.saturating_add(1),
            Ast::ClassPerl(perl) => {
                let (ranges, _) = perl_class_table(&perl.kind, perl.negated);
                self.ranges = self.ranges.saturating_add(ranges);
            }
            Ast::ClassUnicode(_) => {
                self.ranges = self.ranges.saturating_add(UNICODE_CLASS_RANGES);
                self.classes = self.classes.saturating_add(1);
            }
            Ast::Dot(_) => self.ranges = self.ranges.saturating_add(2),
            Ast::ClassBracketed(_) => {
                self.classes = self.classes.saturating_add(1);
                self.open_class();
            }
            Ast::Alternation(_) => self.alternations.push(self.ranges),
            _ => {}
        }
        Ok(())
    }

    fn visit_class_set_item_pre(
        &mut self,
        item: &regex_syntax::ast::ClassSetItem,
    ) -> Result<(), Self::Err> {
        use regex_syntax::ast::ClassSetItem;
        let ranges = match item {
            ClassSetItem::Literal(_) | ClassSetItem::Range(_) => 1,
            ClassSetItem::Ascii(_) => 8,
            ClassSetItem::Perl(perl) => perl_class(&perl.kind, perl.negated).ranges().len(),
            // A nested class is counted as a class of its own for fold
            // memory, and is unioned into its parent like a table.
            ClassSetItem::Bracketed(_) => {
                self.classes = self.classes.saturating_add(1);
                if let Some(parent) = self.open.last_mut() {
                    parent.0 = parent.0.saturating_add(1);
                }
                self.open_class();
                return Ok(());
            }
            ClassSetItem::Unicode(_) => UNICODE_CLASS_RANGES,
            ClassSetItem::Empty(_) | ClassSetItem::Union(_) => 0,
        };
        if matches!(
            item,
            ClassSetItem::Ascii(_) | ClassSetItem::Perl(_) | ClassSetItem::Unicode(_)
        ) {
            if let Some(class) = self.open.last_mut() {
                class.0 = class.0.saturating_add(1);
            }
        }
        if let Some(class) = self.open.last_mut() {
            class.1 = class.1.saturating_add(ranges);
        }
        self.ranges = self
            .ranges
            .saturating_add(ranges.saturating_mul(2).saturating_mul(self.depth.max(1)));
        Ok(())
    }
}

/// Parse `pattern` to HIR, charging `ctx` before each step whose cost the
/// pattern's length doesn't bound: the AST's memory is projected before
/// parsing, and the translation's operations and memory, estimated from the
/// AST by [`TranslationCost`], before translating.
///
/// With `portable`, this is validation: it also rejects what the
/// expression language's regex dialect excludes (see
/// [`check_ast_portability`] and [`check_hir_portability`]), and parse
/// errors are reported in its terms. Without it, a pattern that does not
/// parse gives `None`, and the compile reports the error.
fn parse_charged<C: EvalContext + ?Sized>(
    ctx: &mut C,
    pattern: &str,
    portable: bool,
    wrapper_len: Option<usize>,
) -> Result<Option<regex_syntax::hir::Hir>, ExpressionError> {
    #[cfg(test)]
    tests::PARSES.with(|n| n.set(n.get() + 1));
    ctx.check_memory(
        pattern
            .len()
            .saturating_mul(REGEX_AST_BYTES_PER_PATTERN_BYTE),
    )?;
    let names = capture_name_ops(pattern);
    if names > 0 {
        ctx.count_ops(names)?;
    }
    // Parse the pattern into its AST first and walk it. Several Rust-only
    // constructs are erased (or normalized away) by the AST→HIR translation
    // — `(?<name>...)` vs `(?P<name>...)`, POSIX classes, `\p{...}`, and
    // character class set operators all become plain captures/classes in
    // HIR — so they can only be rejected at the AST level. Using
    // `regex_syntax` (instead of a pure substring scan) means we correctly
    // ignore lookaround-shaped sequences inside character classes, escapes,
    // or regex comments. `regex_syntax` rejects lookaround, backreferences,
    // and `\Z` at parse time.
    let ast = match regex_syntax::ast::parse::Parser::new().parse(pattern) {
        Ok(ast) => {
            #[cfg(test)]
            tests::ASTS.with(|n| n.set(n.get() + 1));
            ast
        }
        Err(e) if portable => return Err(translate_parse_error(e.into())),
        Err(_) => return Ok(None),
    };
    if portable {
        check_ast_portability(pattern, &ast)?;
    }
    let cost = TranslationCost::of(&ast);
    ctx.count_ops(
        cost.range_ops()
            .saturating_add(cost.nest_ops(pattern.len(), wrapper_len))
            .saturating_add(cost.literal_ops()),
    )?;
    // The fold walk gathers the classes' ranges, which this projection
    // covers, so it comes first.
    ctx.check_memory(cost.parse_bytes(pattern.len()))?;
    let cost = cost.with_fold_walk(&ast);
    ctx.count_ops(cost.fold_ops())?;
    ctx.check_memory(cost.parse_bytes(pattern.len()))?;
    // Translate the already-parsed AST to HIR (equivalent to
    // `regex_syntax::Parser::new().parse(pattern)` but without re-parsing).
    #[cfg(test)]
    tests::TRANSLATIONS.with(|n| n.set(n.get() + 1));
    let hir = match regex_syntax::hir::translate::Translator::new().translate(pattern, &ast) {
        Ok(hir) => hir,
        Err(e) if portable => return Err(translate_parse_error(e.into())),
        Err(_) => return Ok(None),
    };
    if portable {
        check_hir_portability(&hir)?;
    }
    Ok(Some(hir))
}

/// Named capture groups the parser keeps per operation charged, squared:
/// regex_syntax keeps the names in a sorted `Vec` and inserts each one,
/// so `k` names given in descending order move about k²/2 entries. 27,000
/// such names took 0.93 s to parse (about 3.7 million operations' worth at
/// 0.25 µs each, k²/196).
pub(crate) const REGEX_CAPTURE_NAMES_SQUARED_PER_OP: usize = 128;

/// Operations charged before parsing for the pattern's named capture
/// groups: `k`², for the `k` places a name can start (`(?P<` or `(?<`),
/// over [`REGEX_CAPTURE_NAMES_SQUARED_PER_OP`]. Counting the openings in
/// the source over-counts escaped or bracketed ones, which is
/// conservative. The square is taken in `u64`, so a 32-bit target doesn't
/// saturate it below the real cost.
fn capture_name_ops(pattern: &str) -> usize {
    let k = (pattern.matches("(?P<").count() + pattern.matches("(?<").count()) as u64;
    let ops = k.saturating_mul(k) / REGEX_CAPTURE_NAMES_SQUARED_PER_OP as u64;
    usize::try_from(ops).unwrap_or(usize::MAX)
}

/// Operations charged for each multi-literal prefilter a compile may build,
/// beside [`REGEX_PREFILTER_OPS_PER_LITERAL_BYTE`] per byte of its
/// literals. In a release build, `regex_automata`'s prefilter for 2 to 500
/// literals of 2 to 100 bytes took 14 µs plus 0.33 to 0.4 µs per literal
/// byte over a narrow alphabet (250 two-byte literals: 196 µs; 250 of 100
/// bytes: 8.2 ms), and an Aho-Corasick DFA over a wide alphabet (200
/// literals of 96 bytes, about 140 byte classes) about 1.5 µs per literal
/// byte. At 0.25 µs per operation, 64 plus 6 per byte covers the DFA and
/// charges the narrow-alphabet builds about 4 times their time. Whole
/// compiles of 65 to 500 alternated literals of 8 to 96 bytes over about
/// 128 byte classes took at most 0.70 of their charge, and of 180 to 250
/// literals of 40 to 48 bytes over about 220 (all of ASCII and two-byte
/// UTF-8), timed with the charge's own estimate, up to about 0.9.
pub(crate) const REGEX_PREFILTER_BASE_OPS: usize = 64;

/// Operations charged per literal byte of a multi-literal prefilter; see
/// [`REGEX_PREFILTER_BASE_OPS`].
pub(crate) const REGEX_PREFILTER_OPS_PER_LITERAL_BYTE: usize = 6;

/// Heap bytes charged, as a projection, per literal byte of a prefilter
/// the compiled regex keeps. In a release build, Teddy over 10 literals of
/// 100 bytes kept about 1,000 bytes per literal byte, and an Aho-Corasick
/// DFA (built for at most 500 literals) up to about 2,050 (250 literals of
/// 100 bytes: 51 MB; `(?:[a-e][a-e][a-j]` and 97 more bytes`)`, 250
/// literals of 100 bytes, kept 20.3 MB).
pub(crate) const REGEX_PREFILTER_BYTES_PER_LITERAL_BYTE: usize = 2048;

/// Heap bytes charged per literal byte of the Aho-Corasick automaton of an
/// alternation of at least 3,000 plain literals, which `regex_automata`
/// builds as a contiguous NFA (more than 500 literals), beside
/// [`REGEX_LARGE_ALTERNATION_BYTES_PER_LITERAL`] per literal. In a release
/// build, its states took about 4 bytes per byte class plus 16 per literal
/// and a few bytes per literal byte: 12,000 two-byte literals over 129
/// classes kept 6.4 MB, 3,000 to 30,000 literals of 2 to 30 bytes over up
/// to 256 classes at most 0.97 of these two charges together, and 3,000
/// thirty-byte words 1.2 to 3.1 MB.
pub(crate) const REGEX_LARGE_ALTERNATION_BYTES_PER_LITERAL_BYTE: usize = 64;

/// Heap bytes charged per literal of the large alternation's automaton; see
/// [`REGEX_LARGE_ALTERNATION_BYTES_PER_LITERAL_BYTE`].
pub(crate) const REGEX_LARGE_ALTERNATION_BYTES_PER_LITERAL: usize = 1152;

/// Operations to charge for building a prefilter from the literals `bound`
/// bounds: none when [`prefilter_bytes`] is (one literal or none, a memchr
/// or memmem prefilter or none; or no literals after optimization), and
/// otherwise [`REGEX_PREFILTER_BASE_OPS`] plus
/// [`REGEX_PREFILTER_OPS_PER_LITERAL_BYTE`] per byte of
/// [`prefilter_bytes`].
fn prefilter_build_ops(bound: &ExtractBound) -> usize {
    if prefilter_bytes(bound) > 0 {
        prefilter_bytes(bound)
            .saturating_mul(REGEX_PREFILTER_OPS_PER_LITERAL_BYTE)
            .saturating_add(REGEX_PREFILTER_BASE_OPS)
    } else {
        0
    }
}

/// The literal bytes of a prefilter built from what `bound` bounds: none
/// when it can't have more than one literal or certainly holds the empty
/// literal, and otherwise
/// [`ExtractBound::bytes`], or for a sequence whose literals are all
/// inexact at most [`MAX_INEXACT_PREFILTER_BYTES`].
fn prefilter_bytes(bound: &ExtractBound) -> usize {
    match (bound.may_branch() && !bound.empty, bound.inexact) {
        (false, _) => 0,
        (true, true) => bound.bytes().min(MAX_INEXACT_PREFILTER_BYTES),
        (true, false) => bound.bytes(),
    }
}

/// The most literal bytes `regex_syntax`'s `optimize_by_preference` keeps
/// from a sequence whose literals are all inexact: it keeps a sequence of
/// at most 10 literals (of at most 100 bytes) as it is, and trims a longer
/// one to literals of 5, 4, 3, 2 and then 1 byte while it has more than
/// 10, 10, 64, 64 and 10, so at most 10 × 100 bytes. Only an exact
/// sequence can be restored to its untrimmed literals.
const MAX_INEXACT_PREFILTER_BYTES: usize = 1000;

/// `hir` with every capture group replaced by what it holds, as
/// `regex_automata` 0.4.19's reverse-inner optimization flattens it.
fn without_captures(hir: &regex_syntax::hir::Hir) -> regex_syntax::hir::Hir {
    use regex_syntax::hir::{Hir, HirKind, Repetition};
    match hir.kind() {
        HirKind::Empty => Hir::empty(),
        HirKind::Literal(lit) => Hir::literal(lit.0.clone()),
        HirKind::Class(class) => Hir::class(class.clone()),
        HirKind::Look(look) => Hir::look(*look),
        HirKind::Repetition(rep) => Hir::repetition(Repetition {
            min: rep.min,
            max: rep.max,
            greedy: rep.greedy,
            sub: Box::new(without_captures(&rep.sub)),
        }),
        HirKind::Capture(cap) => without_captures(&cap.sub),
        HirKind::Concat(subs) => Hir::concat(subs.iter().map(without_captures).collect()),
        HirKind::Alternation(subs) => Hir::alternation(subs.iter().map(without_captures).collect()),
    }
}

/// `regex_syntax`'s literal extractor limits, which `regex_automata`
/// 0.4.19 uses unchanged: at most 250 literals, of at most 100 bytes, from
/// classes of at most 10 codepoints, with repetitions crossed at most 10
/// times.
const EXTRACT_LIMIT_TOTAL: usize = 250;
const EXTRACT_LIMIT_LITERAL_LEN: usize = 100;
const EXTRACT_LIMIT_CLASS: usize = 10;
const EXTRACT_LIMIT_REPEAT: u32 = 10;

/// Operations charged per literal a literal extraction gives, before it is
/// optimized. In a release build, extracting and optimizing the prefixes
/// of `[a-j]{2}` (100 literals) took 35 µs, of `[a-c]{5}` (243) 89 µs and
/// of `(?:[a-c]{8}){5}` (243) 101 µs, about 0.4 µs per literal, and 2
/// operations are 0.5 µs.
pub(crate) const REGEX_EXTRACT_OPS_PER_LITERAL: usize = 2;

/// Literal bytes an extraction's crossings write per operation charged:
/// crossing a sequence of up to 250 literals of up to 100 bytes with the
/// next element of a concatenation writes up to 25,000 bytes. `x?`
/// repeated 5,000 times, whose sequence stays at that size, took about
/// 7 µs per element to extract (35 ms in all), about 28 operations' worth,
/// and 25,000 / 512 charges 49.
pub(crate) const REGEX_EXTRACT_BYTES_PER_OP: usize = 512;

/// Literal bytes an extraction's optimization handles per operation
/// charged: `optimize_for_prefix_by_preference` builds a trie of every
/// literal before trimming them, about 60 to 80 ns per literal byte in a
/// release build (250 literals of 100 bytes from
/// `(?:[a-e][a-e][a-j]x{97}){2}`: 1.5 to 2.0 ms), about a third of an
/// operation's 0.25 µs.
pub(crate) const REGEX_EXTRACT_LITERAL_BYTES_PER_OP: usize = 3;

/// An upper bound, from the HIR alone, on what extracting `regex_syntax`
/// literals from a node gives and costs: the literals' count and longest
/// length (`None` when the extractor gives up, for a class over its
/// limit), and the bytes its crossings and unions write. `uniform` is set
/// when the count is exact (a literal, a class, or a crossing of them
/// within the limit), so crossing two such sequences gives exactly the
/// product of their counts; `inexact` when every literal is certainly
/// inexact, which ends a concatenation's crossing; `empty` when the
/// sequence certainly holds the empty literal, which makes
/// `optimize_by_preference` give no literals, so no prefilter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExtractBound {
    lits: Option<(usize, usize)>,
    work: usize,
    uniform: bool,
    inexact: bool,
    empty: bool,
}

impl ExtractBound {
    const INFINITE: ExtractBound = ExtractBound {
        lits: None,
        work: 0,
        uniform: false,
        inexact: false,
        empty: false,
    };

    fn finite(count: usize, len: usize, work: usize) -> ExtractBound {
        ExtractBound {
            lits: Some((
                count.min(EXTRACT_LIMIT_TOTAL),
                len.min(EXTRACT_LIMIT_LITERAL_LEN),
            )),
            work,
            uniform: false,
            inexact: false,
            empty: false,
        }
    }

    /// The bytes of the node's literals: their count times their longest
    /// length, 0 when there are none.
    fn bytes(&self) -> usize {
        self.lits.map_or(0, |(c, l)| c.saturating_mul(l))
    }

    /// The operations to charge for one extraction of the node's literals,
    /// optimization included: [`REGEX_EXTRACT_OPS_PER_LITERAL`] per literal,
    /// one per [`REGEX_EXTRACT_LITERAL_BYTES_PER_OP`] of their bytes, and
    /// one per [`REGEX_EXTRACT_BYTES_PER_OP`] of the bytes the crossings
    /// write.
    fn ops(&self) -> usize {
        let count = self.lits.map_or(0, |(c, _)| c);
        count
            .saturating_mul(REGEX_EXTRACT_OPS_PER_LITERAL)
            .saturating_add(self.bytes().div_ceil(REGEX_EXTRACT_LITERAL_BYTES_PER_OP))
            .saturating_add(self.work.div_ceil(REGEX_EXTRACT_BYTES_PER_OP))
    }

    /// Whether extracting the node's literals may give more than one; when
    /// it can't, its sequence is one literal or none, which no prefilter
    /// charge applies to (a part of the node may still branch).
    fn may_branch(&self) -> bool {
        self.lits.is_some_and(|(c, _)| c > 1)
    }
}

/// A sequence being crossed with the elements of a concatenation (or the
/// copies of a repetition), for [`extract_bound`].
struct Crossing {
    count: usize,
    len: usize,
    work: usize,
    uniform: bool,
    inexact: bool,
    infinite: bool,
    empty: bool,
}

impl Crossing {
    fn new() -> Crossing {
        Crossing {
            count: 1,
            len: 0,
            work: 0,
            uniform: true,
            inexact: false,
            infinite: false,
            empty: true,
        }
    }

    /// Cross with the next element's bound; false when the crossing ends
    /// here. The extractor ends it after an infinite element (which makes
    /// every literal inexact), after one whose literals are all inexact,
    /// and when the product of the counts would pass its limit, which it
    /// handles as an infinite element. That last is known only when both
    /// counts are exact.
    fn cross(&mut self, next: &ExtractBound) -> bool {
        self.work = self.work.saturating_add(next.work);
        let Some((count, len)) = next.lits else {
            // Crossing a sequence holding the empty literal with an
            // infinite one gives an infinite sequence; it holds only the
            // empty literal while no element has added a byte.
            self.infinite |= self.len == 0;
            self.inexact = true;
            return false;
        };
        let product = self.count.saturating_mul(count);
        if self.uniform && next.uniform && product > EXTRACT_LIMIT_TOTAL {
            self.inexact = true;
            self.uniform = false;
            return false;
        }
        self.count = product.min(EXTRACT_LIMIT_TOTAL);
        self.len = self.len.saturating_add(len).min(EXTRACT_LIMIT_LITERAL_LEN);
        self.uniform &= next.uniform && product <= EXTRACT_LIMIT_TOTAL;
        self.empty &= next.empty;
        self.work = self
            .work
            .saturating_add(self.count.saturating_mul(self.len));
        if next.inexact {
            self.inexact = true;
            return false;
        }
        true
    }

    fn bound(self) -> ExtractBound {
        if self.infinite {
            return ExtractBound {
                work: self.work,
                ..ExtractBound::INFINITE
            };
        }
        ExtractBound {
            uniform: self.uniform,
            inexact: self.inexact,
            empty: self.empty,
            ..ExtractBound::finite(self.count, self.len, self.work)
        }
    }
}

/// The bound of [`ExtractBound`] for `hir`, crossing concatenations left to
/// right (`reverse` false, for prefixes) or right to left (for suffixes),
/// following `regex_syntax`'s extractor: counts multiply and lengths add
/// under a crossing, up to the limits, and counts add under a union. Where
/// the extractor would deduplicate literals or stop early in ways the HIR
/// alone doesn't show, the bound assumes it doesn't. Recursive over the
/// HIR, as the extractor is.
fn extract_bound(hir: &regex_syntax::hir::Hir, reverse: bool) -> ExtractBound {
    use regex_syntax::hir::{Class, HirKind};
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => ExtractBound {
            uniform: true,
            empty: true,
            ..ExtractBound::finite(1, 0, 0)
        },
        HirKind::Literal(lit) => ExtractBound {
            uniform: true,
            ..ExtractBound::finite(1, lit.0.len(), lit.0.len())
        },
        HirKind::Class(class) => {
            let (count, longest) = match class {
                Class::Unicode(c) => (
                    c.ranges()
                        .iter()
                        .fold(0usize, |n, r| n.saturating_add(r.len())),
                    c.ranges().last().map_or(0, |r| r.end().len_utf8()),
                ),
                Class::Bytes(c) => (
                    c.ranges()
                        .iter()
                        .fold(0usize, |n, r| n.saturating_add(r.len())),
                    1,
                ),
            };
            if count > EXTRACT_LIMIT_CLASS {
                ExtractBound::INFINITE
            } else {
                // One literal per codepoint, whatever their lengths.
                ExtractBound {
                    uniform: true,
                    ..ExtractBound::finite(count, longest, count.saturating_mul(longest))
                }
            }
        }
        HirKind::Capture(cap) => extract_bound(&cap.sub, reverse),
        HirKind::Repetition(rep) => {
            let sub = extract_bound(&rep.sub, reverse);
            if rep.min == 0 {
                // The sub-sequence, unioned with the empty literal: infinite
                // when the sub-sequence is.
                let Some((count, len)) = sub.lits else {
                    return ExtractBound {
                        work: sub.work,
                        ..ExtractBound::INFINITE
                    };
                };
                let union = count.saturating_add(1);
                return ExtractBound {
                    empty: true,
                    ..ExtractBound::finite(
                        union,
                        len,
                        sub.work.saturating_add(union.saturating_mul(len)),
                    )
                };
            }
            if sub.lits.is_none() {
                return ExtractBound {
                    work: sub.work,
                    ..ExtractBound::INFINITE
                };
            }
            let mut crossing = Crossing::new();
            for _ in 0..rep.min.min(EXTRACT_LIMIT_REPEAT) {
                if !crossing.cross(&ExtractBound { work: 0, ..sub }) {
                    break;
                }
            }
            crossing.work = crossing.work.saturating_add(sub.work);
            if rep.max != Some(rep.min) || rep.min > EXTRACT_LIMIT_REPEAT {
                crossing.inexact = true;
                crossing.uniform = false;
            }
            crossing.bound()
        }
        HirKind::Concat(subs) => {
            let mut crossing = Crossing::new();
            if reverse {
                for sub in subs.iter().rev() {
                    if !crossing.cross(&extract_bound(sub, reverse)) {
                        break;
                    }
                }
            } else {
                for sub in subs {
                    if !crossing.cross(&extract_bound(sub, reverse)) {
                        break;
                    }
                }
            }
            crossing.bound()
        }
        HirKind::Alternation(subs) => {
            let (mut c, mut l, mut work) = (0usize, 0usize, 0usize);
            let (mut inexact, mut empty) = (true, false);
            for sub in subs {
                let b = extract_bound(sub, reverse);
                work = work.saturating_add(b.work);
                let Some((count, len)) = b.lits else {
                    return ExtractBound {
                        work,
                        ..ExtractBound::INFINITE
                    };
                };
                c = c.saturating_add(count);
                l = l.max(len);
                inexact &= b.inexact;
                empty |= b.empty;
                work = work.saturating_add(c.min(EXTRACT_LIMIT_TOTAL).saturating_mul(l));
            }
            ExtractBound {
                inexact,
                empty,
                ..ExtractBound::finite(c, l, work)
            }
        }
    }
}

/// Charge `ctx`, before compiling `hir`, for the literal extraction and
/// the prefilters `regex_automata` 0.4.19's meta regex may build for it
/// (the regex crate's `Regex` uses it too), and return a projection of the
/// heap the prefilters the compiled regex may keep hold. A short
/// pattern can compile to a small program and still get a multi-literal
/// prefilter costing far more: `[a-j]{2}` (100 two-byte literals) took
/// 128 µs to compile, 18 without its prefilter.
///
/// The charge is an upper bound from the HIR alone, by [`extract_bound`],
/// of every extraction and build the meta regex can make, whatever its
/// heuristics choose. A pattern anchored at the start is charged nothing:
/// the meta regex extracts no literals for one. When no sequence below can
/// have more than one literal, no prefilter is built and only the bytes the
/// extractions' crossings write are charged, one per
/// [`REGEX_EXTRACT_BYTES_PER_OP`], rounded down. Otherwise:
///
/// - the pattern's prefixes: an extraction and a prefilter build;
/// - its suffixes, for the reverse-suffix optimization: an extraction (that
///   optimization builds a memmem prefilter of one literal);
/// - an alternation of at least 3,000 plain literals: an Aho-Corasick
///   automaton of every literal;
/// - for the reverse-inner optimization, each element after the first of
///   the top-level concatenation, with captures flattened: the extraction
///   and the prefilter build of its prefixes; and the extraction and build
///   of the prefixes of the concatenation from one of them on, bounded
///   right to left, at the costliest. The optimization extracts those only
///   at the first element whose prefilter is fast, and then stops, so it
///   does that at most once.
///
/// Each extraction is charged [`ExtractBound::ops`] and each build
/// [`prefilter_build_ops`]. The kept prefilters are at most the prefixes',
/// the Aho-Corasick automaton and one reverse-inner candidate's, so the
/// projection is [`REGEX_PREFILTER_BYTES_PER_LITERAL_BYTE`] per literal byte
/// of the prefixes' (extracted and optimized here, after their extraction
/// is charged, by [`prefix_prefilter_bytes`]) and of the largest
/// candidate's (bounded, at most [`MAX_INEXACT_PREFILTER_BYTES`]), and
/// [`REGEX_LARGE_ALTERNATION_BYTES_PER_LITERAL_BYTE`] per literal byte and
/// [`REGEX_LARGE_ALTERNATION_BYTES_PER_LITERAL`] per literal of the
/// alternation's.
fn charge_prefilters<C: EvalContext + ?Sized>(
    ctx: &mut C,
    hir: &regex_syntax::hir::Hir,
) -> Result<usize, ExpressionError> {
    use regex_syntax::hir::{HirKind, Look};
    let props = hir.properties();
    if props.look_set_prefix().contains(Look::Start) {
        return Ok(0);
    }
    let prefixes = extract_bound(hir, false);
    let suffixes = extract_bound(hir, true);
    let mut top = hir;
    while let HirKind::Capture(cap) = top.kind() {
        top = &cap.sub;
    }
    // Flattened only when a capture could change the elements.
    let flat = match top.kind() {
        HirKind::Concat(_) if top.properties().explicit_captures_len() > 0 => {
            Some(without_captures(top))
        }
        _ => None,
    };
    let children: &[regex_syntax::hir::Hir] = match (flat.as_ref(), top.kind()) {
        (Some(flat), _) => match flat.kind() {
            HirKind::Concat(children) => children,
            _ => &[],
        },
        (None, HirKind::Concat(children)) => children,
        _ => &[],
    };
    // Each element's prefixes, and those of the concatenation from it on,
    // from the last element back.
    let elements: Vec<ExtractBound> = children.iter().map(|c| extract_bound(c, false)).collect();
    let mut rests = vec![ExtractBound::INFINITE; elements.len()];
    let mut next: Option<ExtractBound> = None;
    for i in (0..elements.len()).rev() {
        let rest = cross_rest(&elements[i], next.as_ref());
        rests[i] = rest;
        next = Some(rest);
    }
    let candidates: Vec<(&ExtractBound, &ExtractBound)> =
        elements.iter().zip(&rests).skip(1).collect();
    let alternation = props.is_alternation_literal()
        && matches!(hir.kind(), HirKind::Alternation(subs) if subs.len() >= 3000);
    if !prefixes.may_branch()
        && !suffixes.may_branch()
        && !alternation
        && candidates
            .iter()
            .all(|(e, r)| !e.may_branch() && !r.may_branch())
    {
        // No prefilter can be built, but the extractions still run, and
        // can cross long sequences before they give up: charge the bytes
        // their crossings write, rounded down, so a short pattern is
        // charged nothing.
        // The reverse-inner optimization extracts each element after the
        // first, and the concatenation from one of them on at most once.
        let rest_work = candidates.iter().map(|(_, r)| r.work).max().unwrap_or(0);
        let work = candidates
            .iter()
            .fold(prefixes.work.saturating_add(suffixes.work), |n, (e, _)| {
                n.saturating_add(e.work)
            })
            .saturating_add(rest_work);
        let ops = work / REGEX_EXTRACT_BYTES_PER_OP;
        if ops > 0 {
            ctx.count_ops(ops)?;
        }
        return Ok(0);
    }
    ctx.count_ops(
        prefixes
            .ops()
            .saturating_add(prefilter_build_ops(&prefixes))
            .saturating_add(suffixes.ops()),
    )?;
    // The prefix prefilter is built from the pattern's prefixes, extracted
    // and optimized as the meta regex does (`util::prefilter::prefixes`);
    // that extraction, charged above as the meta regex's, is run here once
    // more, charged again, for the prefilter's exact literal bytes.
    let kept = if prefilter_bytes(&prefixes) > 0 {
        ctx.count_ops(prefixes.ops())?;
        prefix_prefilter_bytes(hir)
    } else {
        0
    };
    let mut bytes = kept.saturating_mul(REGEX_PREFILTER_BYTES_PER_LITERAL_BYTE);
    if alternation {
        let literal_bytes = alternation_literal_bytes(hir);
        ctx.count_ops(
            literal_bytes
                .saturating_mul(REGEX_PREFILTER_OPS_PER_LITERAL_BYTE)
                .saturating_add(REGEX_PREFILTER_BASE_OPS),
        )?;
        let literals = match hir.kind() {
            HirKind::Alternation(subs) => subs.len(),
            _ => 0,
        };
        bytes = bytes
            .saturating_add(
                literal_bytes.saturating_mul(REGEX_LARGE_ALTERNATION_BYTES_PER_LITERAL_BYTE),
            )
            .saturating_add(literals.saturating_mul(REGEX_LARGE_ALTERNATION_BYTES_PER_LITERAL));
    }
    let (mut elements_ops, mut rest_ops, mut largest) = (0usize, 0usize, 0usize);
    for (element, rest) in candidates {
        elements_ops = elements_ops
            .saturating_add(element.ops())
            .saturating_add(prefilter_build_ops(element));
        rest_ops = rest_ops.max(rest.ops().saturating_add(prefilter_build_ops(rest)));
        // The reverse-inner optimization makes a candidate's literals
        // inexact before optimizing them (`prefilter_with_literals`), so its
        // prefilter keeps at most [`MAX_INEXACT_PREFILTER_BYTES`].
        largest = largest
            .max(prefilter_bytes(element))
            .max(prefilter_bytes(rest))
            .min(MAX_INEXACT_PREFILTER_BYTES);
    }
    ctx.count_ops(elements_ops.saturating_add(rest_ops))?;
    Ok(bytes.saturating_add(largest.saturating_mul(REGEX_PREFILTER_BYTES_PER_LITERAL_BYTE)))
}

/// The prefix bound of the concatenation of an element with bound
/// `element` and the concatenation after it, with bound `next` (none for
/// the last element). The extractor crosses left to right and stops after
/// an inexact element, after an infinite one, or where an exact product of
/// counts passes its limit, each of which leaves every literal inexact;
/// this gives an upper bound on the count, length and work of that, and
/// sets `inexact` only where the extractor certainly stops.
fn cross_rest(element: &ExtractBound, next: Option<&ExtractBound>) -> ExtractBound {
    let (Some((count, len)), Some(next)) = (element.lits, next) else {
        return *element;
    };
    if element.inexact {
        return *element;
    }
    let work = element.work.saturating_add(next.work);
    let Some((c, l)) = next.lits else {
        return ExtractBound {
            inexact: true,
            empty: element.empty,
            ..ExtractBound::finite(count, len, work)
        };
    };
    let product = count.saturating_mul(c);
    let over = element.uniform && next.uniform && product > EXTRACT_LIMIT_TOTAL;
    let count = product.min(EXTRACT_LIMIT_TOTAL);
    let len = len.saturating_add(l).min(EXTRACT_LIMIT_LITERAL_LEN);
    ExtractBound {
        uniform: element.uniform && next.uniform && !over,
        inexact: over || next.inexact,
        empty: element.empty && (over || next.empty),
        ..ExtractBound::finite(count, len, work.saturating_add(count.saturating_mul(len)))
    }
}

/// The literal bytes of the prefilter `regex_automata` 0.4.19 builds from
/// `hir`'s prefixes: `regex_syntax`'s extractor with its default limits,
/// optimized for leftmost-first matching, as `util::prefilter::prefixes`
/// does; none for one literal or none (a memchr or memmem prefilter, or
/// none).
fn prefix_prefilter_bytes(hir: &regex_syntax::hir::Hir) -> usize {
    use regex_syntax::hir::literal::{ExtractKind, Extractor};
    let mut extractor = Extractor::new();
    extractor.kind(ExtractKind::Prefix);
    let mut seq = extractor.extract(hir);
    seq.optimize_for_prefix_by_preference();
    match seq.literals() {
        Some(lits) if lits.len() > 1 => lits.iter().fold(0usize, |n, l| n.saturating_add(l.len())),
        _ => 0,
    }
}

/// The literal bytes of an alternation of plain literals.
fn alternation_literal_bytes(hir: &regex_syntax::hir::Hir) -> usize {
    use regex_syntax::hir::HirKind;
    match hir.kind() {
        HirKind::Literal(lit) => lit.0.len(),
        HirKind::Concat(subs) | HirKind::Alternation(subs) => subs.iter().fold(0usize, |n, h| {
            n.saturating_add(alternation_literal_bytes(h))
        }),
        _ => 0,
    }
}

/// Charge the rest of a compile's estimated operations, past the
/// `length_ops` already charged, then its literal extraction and
/// prefilters ([`charge_prefilters`]), then project the build's estimated memory
/// ([`RegexCompileCost::build_bytes`], with the kept prefilters' memory
/// added to it and to `entry_bytes`) to `check_memory`, then, with
/// `search`, the search cost's
/// automaton ([`regex_search_cost`]). The HIR is dropped before returning,
/// so it is not live while the regex builder translates the pattern again.
fn charge_compile<C: EvalContext + ?Sized>(
    ctx: &mut C,
    compiled: &str,
    hir: Option<regex_syntax::hir::Hir>,
    length_ops: usize,
    search: bool,
) -> Result<(RegexCompileCost, RegexSearchCost), ExpressionError> {
    let mut cost = regex_compile_cost(hir.as_ref(), compiled.len());
    ctx.count_ops(cost.ops.saturating_sub(length_ops))?;
    if let Some(hir) = &hir {
        let prefilter = charge_prefilters(ctx, hir)?;
        cost.entry_bytes = cost.entry_bytes.saturating_add(prefilter);
        cost.build_bytes = cost.build_bytes.saturating_add(prefilter);
    }
    ctx.check_memory(cost.build_bytes)?;
    let search = match (&hir, search) {
        (Some(hir), true) => regex_search_cost(ctx, hir, cost.units)?,
        _ => RegexSearchCost::default(),
    };
    Ok((cost, search))
}

/// Compile `compiled` with the per-regex `REGEX_SIZE_LIMIT`, uncharged.
fn build_regex(compiled: &str) -> Result<regex::Regex, ExpressionError> {
    regex::RegexBuilder::new(compiled)
        .size_limit(crate::eval::evaluator::REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| ExpressionError::new(format!("Invalid regex: {e}")))
}

/// The configuration the regex crate's `RegexBuilder` gives the meta regex
/// it builds for a pattern string (regex 1.13 `builders.rs`: a 10 MiB NFA
/// size limit, which `size_limit` replaces, a 2 MiB lazy-DFA cache,
/// leftmost-first matching and UTF-8 empty matches), with the per-regex
/// `REGEX_SIZE_LIMIT` and without the bounded backtracker, whose stack is
/// not bounded by the slot table (see the Capture Search section of
/// `specs/expr/regex.md`).
pub(crate) fn portable_meta_config() -> regex_automata::meta::Config {
    regex_automata::meta::Config::new()
        .nfa_size_limit(Some(crate::eval::evaluator::REGEX_SIZE_LIMIT))
        .hybrid_cache_capacity(2 * (1 << 20))
        .match_kind(regex_automata::MatchKind::LeftmostFirst)
        .utf8_empty(true)
        .backtrack(false)
}

/// Compile `compiled` for a built-in function, uncharged, with
/// [`portable_meta_config`] and the syntax configuration `RegexBuilder`
/// uses (UTF-8). Errors read as the regex crate's do.
fn build_portable(compiled: &str) -> Result<regex_automata::meta::Regex, ExpressionError> {
    regex_automata::meta::Builder::new()
        .configure(portable_meta_config())
        .syntax(regex_automata::util::syntax::Config::new().utf8(true))
        .build(compiled)
        .map_err(|e| {
            let message = match (e.size_limit(), e.syntax_error()) {
                (Some(limit), _) => format!("Compiled regex exceeds size limit of {limit} bytes."),
                (None, Some(syntax)) => syntax.to_string(),
                (None, None) => e.to_string(),
            };
            ExpressionError::new(format!("Invalid regex: {message}"))
        })
}

/// Compile `pattern` with the per-regex `REGEX_SIZE_LIMIT`, charging the
/// operations [`regex_compile_cost`] estimates to `ctx` first, so a
/// compile the operation budget can't pay for never starts. The
/// evaluator's `get_or_compile_regex`, the `EvalContext` default, and the
/// public [`crate::function_library::compile_regex`] compile through here.
///
/// The charge comes in parts: [`REGEX_COMPILE_BASE_OPS`] plus the
/// pattern's length before the pattern is parsed, so a pattern the budget
/// can't pay to parse is refused unparsed; then the translation's cost
/// ([`parse_charged`]); then the rest of the estimate, with the literal
/// extraction and prefilters ([`charge_prefilters`]).
pub(crate) fn compile_regex<C: EvalContext + ?Sized>(
    ctx: &mut C,
    pattern: &str,
) -> Result<(regex::Regex, RegexCompileCost, CompileCharges), ExpressionError> {
    let mut ctx = OpTally {
        ctx,
        ops: 0,
        peak: std::cell::Cell::new(0),
    };
    let length_ops = REGEX_COMPILE_BASE_OPS.saturating_add(pattern.len());
    ctx.count_ops(length_ops)?;
    let hir = parse_charged(&mut ctx, pattern, false, None)?;
    let (cost, _) = charge_compile(&mut ctx, pattern, hir, length_ops, false)?;
    let charges = CompileCharges {
        ops: ctx.ops,
        peak_bytes: ctx.peak.get(),
    };
    Ok((build_regex(pattern)?, cost, charges))
}

/// What a compile charged: the operations, and the largest memory check.
/// A cache lookup makes the same charges, so they don't depend on what is
/// cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompileCharges {
    pub(crate) ops: usize,
    pub(crate) peak_bytes: usize,
}

/// An `EvalContext` that forwards to `ctx`, sums the operations it is
/// charged and records its largest memory check: a compile's charges,
/// which a cache lookup makes again.
struct OpTally<'a, C: EvalContext + ?Sized> {
    ctx: &'a mut C,
    ops: usize,
    /// The largest memory check made.
    peak: std::cell::Cell<usize>,
}

impl<C: EvalContext + ?Sized> EvalContext for OpTally<'_, C> {
    fn path_format(&self) -> crate::path_mapping::PathFormat {
        self.ctx.path_format()
    }
    fn count_op(&mut self) -> Result<(), ExpressionError> {
        self.count_ops(1)
    }
    fn count_ops(&mut self, n: usize) -> Result<(), ExpressionError> {
        self.ops = self.ops.saturating_add(n);
        self.ctx.count_ops(n)
    }
    /// The evaluator's rule (its `count_string_ops`, one operation per 256
    /// bytes), through [`Self::count_ops`] so the tally sees it.
    fn count_string_ops(&mut self, len: usize) -> Result<(), ExpressionError> {
        self.count_ops(len.div_ceil(256))
    }
    fn check_memory(&self, bytes: usize) -> Result<(), ExpressionError> {
        self.peak.set(self.peak.get().max(bytes));
        self.ctx.check_memory(bytes)
    }
    fn hold_call_memory(&mut self, bytes: usize) -> Result<(), ExpressionError> {
        self.peak.set(self.peak.get().max(bytes));
        self.ctx.hold_call_memory(bytes)
    }
}

/// The pattern a regex function compiles for `pattern`: with `anchored`
/// (`re_match`), `^(?:pattern)`.
pub(crate) fn compiled_pattern(pattern: &str, anchored: bool) -> std::borrow::Cow<'_, str> {
    if anchored {
        std::borrow::Cow::Owned(format!("^(?:{pattern})"))
    } else {
        std::borrow::Cow::Borrowed(pattern)
    }
}

/// The HIR of [`compiled_pattern`]`(pattern, anchored)`, from `pattern`'s.
fn compiled_hir(
    hir: Option<regex_syntax::hir::Hir>,
    anchored: bool,
) -> Option<regex_syntax::hir::Hir> {
    match (hir, anchored) {
        (Some(hir), true) => Some(regex_syntax::hir::Hir::concat(vec![
            regex_syntax::hir::Hir::look(regex_syntax::hir::Look::Start),
            hir,
        ])),
        (hir, _) => hir,
    }
}

/// Validate and compile `pattern` for a built-in regex function: the
/// source checks, then [`REGEX_COMPILE_BASE_OPS`] plus the compiled
/// pattern's length, then the charged, dialect-checked parse, then the
/// rest of [`regex_compile_cost`]'s estimate and [`charge_prefilters`], then the search cost's
/// automaton ([`regex_search_cost`]), then the compile. The evaluator's
/// `get_or_compile_portable_regex` compiles through here only on a cache
/// miss, so a hit is neither validated nor compiled again (it is charged
/// the miss's operations, as each lookup is); the public
/// [`crate::function_library::PortableRegex::compile`] is this.
///
/// Returns the regex for [`compiled_pattern`]`(pattern, anchored)`, its
/// compile cost and its search cost.
pub(crate) fn compile_portable_regex<C: EvalContext + ?Sized>(
    ctx: &mut C,
    pattern: &str,
    anchored: bool,
) -> Result<(PortableRegex, RegexCompileCost), ExpressionError> {
    let mut ctx = OpTally {
        ctx,
        ops: 0,
        peak: std::cell::Cell::new(0),
    };
    let compiled = compiled_pattern(pattern, anchored);
    let length_ops = REGEX_COMPILE_BASE_OPS.saturating_add(compiled.len());
    let wrapper_len = anchored.then(|| compiled.len().saturating_sub(pattern.len()));
    let hir = compiled_hir(
        validated_hir(&mut ctx, pattern, length_ops, wrapper_len)?,
        anchored,
    );
    let (cost, search) = charge_compile(&mut ctx, &compiled, hir, length_ops, true)?;
    let regex = build_portable(&compiled)?;
    Ok((
        PortableRegex::new(
            compiled.into_owned(),
            regex,
            search,
            cost.entry_bytes,
            CompileCharges {
                ops: ctx.ops,
                peak_bytes: ctx.peak.get(),
            },
        ),
        cost,
    ))
}

/// The validation [`compile_portable_regex`] runs: the source checks, then `length_ops`
/// to `count_ops`, then the charged, dialect-checked parse.
fn validated_hir<C: EvalContext + ?Sized>(
    ctx: &mut C,
    pattern: &str,
    length_ops: usize,
    wrapper_len: Option<usize>,
) -> Result<Option<regex_syntax::hir::Hir>, ExpressionError> {
    validate_regex_source(pattern)?;
    ctx.count_ops(length_ops)?;
    parse_charged(ctx, pattern, true, wrapper_len)
}

/// Validate `pattern` for a built-in regex function, charging its parse
/// as [`compile_portable_regex`] does, without compiling or caching it.
/// `re_sub` calls this when its replacement is invalid, so a pattern the
/// dialect excludes is still reported first.
pub(crate) fn validate_portable_pattern<C: EvalContext + ?Sized>(
    ctx: &mut C,
    pattern: &str,
) -> Result<(), ExpressionError> {
    validated_hir(
        ctx,
        pattern,
        REGEX_COMPILE_BASE_OPS.saturating_add(pattern.len()),
        None,
    )
    .map(drop)
}

/// The checks on the pattern's source that come before parsing it.
fn validate_regex_source(pattern: &str) -> Result<(), ExpressionError> {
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
    reject_rust_only_features(pattern)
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
        /// Open groups during the walk.
        groups: usize,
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
                ast::Ast::Group(g) => {
                    self.groups += 1;
                    if self.groups > MAX_REGEX_GROUP_DEPTH {
                        return Err(ExpressionError::new(format!(
                            "Unsupported regex feature: groups nested more than \
                             {MAX_REGEX_GROUP_DEPTH} deep"
                        )));
                    }
                    match &g.kind {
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
                    }
                }
                _ => Ok(()),
            }
        }

        fn visit_post(&mut self, node: &ast::Ast) -> Result<(), ExpressionError> {
            if let ast::Ast::Group(_) = node {
                self.groups -= 1;
            }
            Ok(())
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
            groups: 0,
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
    // `regex::escape` adds a backslash before each meta character; its
    // output is charged before it is built.
    let escaped = s
        .chars()
        .filter(|&c| regex_syntax::is_meta_character(c))
        .count()
        .saturating_add(s.len());
    ctx.check_memory(escaped)?;
    Ok(ExprValue::String(regex::escape(&s)))
}

/// The capture groups `groups` of `caps` as strings (an empty string for a
/// group that took no part), after charging `check_memory` their total size
/// before copying any: groups can overlap or nest, so their total can pass
/// the haystack's length many times over.
fn group_strings(
    ctx: Ctx,
    haystack: &str,
    caps: &regex_automata::util::captures::Captures,
    groups: std::ops::Range<usize>,
) -> Result<Vec<ExprValue>, ExpressionError> {
    let bytes = group_bytes(caps, groups.clone());
    ctx.check_memory(bytes)?;
    Ok(groups
        .map(|i| {
            ExprValue::String(
                caps.get_group(i)
                    .map_or_else(String::new, |g| haystack[g.range()].to_string()),
            )
        })
        .collect())
}

/// The heap a list of `groups` strings of `caps` will hold, as
/// [`group_strings`] charges it.
fn group_bytes(
    caps: &regex_automata::util::captures::Captures,
    groups: std::ops::Range<usize>,
) -> usize {
    groups.clone().fold(
        groups
            .len()
            .saturating_mul(std::mem::size_of::<ExprValue>()),
        |n, i| n.saturating_add(caps.get_group(i).map_or(0, |g| g.len())),
    )
}

#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub fn re_match_fn(ctx: Ctx, a: &[ExprValue]) -> R {
    let (s, pat) = get_two_strings(a, "re_match")?;
    ctx.count_string_ops(s.len())?;
    let portable = ctx.get_or_compile_portable_regex(&pat, true)?;
    let mut searches = Searches::new(ctx, &portable, &s)?;
    let ctx = &mut Holding {
        ctx,
        held: portable.entry().search.slot_table_bytes,
    };
    match searches.next_captures(ctx)? {
        None => Ok(ExprValue::Null),
        Some(caps) => {
            let groups = group_strings(ctx, &s, caps, 0..caps.group_len())?;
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
    let portable = ctx.get_or_compile_portable_regex(&pat, false)?;
    let mut searches = Searches::new(ctx, &portable, &s)?;
    let ctx = &mut Holding {
        ctx,
        held: portable.entry().search.slot_table_bytes,
    };
    match searches.next_captures(ctx)? {
        None => Ok(ExprValue::Null),
        Some(caps) => {
            let groups = group_strings(ctx, &s, caps, 0..caps.group_len())?;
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
    let portable = ctx.get_or_compile_portable_regex(&pat, false)?;
    let mut searches = Searches::new(ctx, &portable, &s)?;
    let ctx = &mut Holding {
        ctx,
        held: portable.entry().search.slot_table_bytes,
    };
    // The NFA's group count, as `regex::Regex::captures_len` gives it: it
    // keeps a group repeated `{0}`, which the HIR drops.
    let num_groups = portable
        .entry()
        .regex
        .group_info()
        .group_len(regex_automata::PatternID::ZERO)
        .saturating_sub(1);
    // Each match, or row of groups, is charged before it is copied.
    let mut matches = crate::budgeted_vec::BudgetedVec::new();
    if num_groups == 0 {
        while let Some(m) = searches.next_match(ctx)? {
            matches.push_str(ctx, &s[m.range()])?;
        }
        Ok(ExprValue::make_list_checked(
            ctx,
            matches.into_vec(),
            ExprType::STRING,
        )?)
    } else if num_groups == 1 {
        while let Some(caps) = searches.next_captures(ctx)? {
            matches.push_str(ctx, caps.get_group(1).map_or("", |g| &s[g.range()]))?;
        }
        Ok(ExprValue::make_list_checked(
            ctx,
            matches.into_vec(),
            ExprType::STRING,
        )?)
    } else {
        while let Some(caps) = searches.next_captures(ctx)? {
            // The row's slot in `matches`, its group slots and strings.
            let bytes = group_bytes(caps, 1..num_groups + 1)
                .saturating_add(std::mem::size_of::<ExprValue>());
            matches.check_push(ctx, bytes)?;
            let groups = group_strings(ctx, &s, caps, 1..num_groups + 1)?;
            let row = ExprValue::make_list(groups, ExprType::STRING)?;
            let row_bytes = row.memory_size().max(bytes);
            matches.push_checked(row, row_bytes);
        }
        Ok(ExprValue::make_list_checked(
            ctx,
            matches.into_vec(),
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
    // A pattern the dialect excludes is reported first, then an invalid
    // replacement, then the compile's errors. An invalid replacement is
    // reported after the pattern is validated, without compiling or
    // caching it.
    if let Err(e) = validate_regex_replacement(&repl) {
        validate_portable_pattern(ctx, &pat)?;
        return Err(e);
    }
    let portable = ctx.get_or_compile_portable_regex(&pat, false)?;
    // The regex crate's `replace_all` with `NoExpand`, which is
    // `replacen(haystack, 0, ..)`: the text between matches, with `repl`
    // for each match (regex 1.13 `Regex::replacen`).
    let mut searches = Searches::new(ctx, &portable, &s)?;
    let ctx = &mut Holding {
        ctx,
        held: portable.entry().search.slot_table_bytes,
    };
    let mut result = String::new();
    let mut last_match = 0;
    while let Some(m) = searches.next_match(ctx)? {
        push_charged(ctx, &mut result, &s[last_match..m.start])?;
        push_charged(ctx, &mut result, &repl)?;
        last_match = m.end;
    }
    push_charged(ctx, &mut result, &s[last_match..])?;
    Ok(ExprValue::String(result))
}

/// Append `add` to `out`, charging `check_memory` first for the capacity
/// `out` grows to: when it must grow, the larger of what it needs and twice
/// its capacity, as `String` grows, reserved exactly.
fn push_charged(ctx: Ctx, out: &mut String, add: &str) -> Result<(), ExpressionError> {
    let needed = out.len().saturating_add(add.len());
    if needed > out.capacity() {
        let capacity = needed.max(out.capacity().saturating_mul(2));
        ctx.check_memory(capacity)?;
        out.reserve_exact(capacity - out.len());
    }
    out.push_str(add);
    Ok(())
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
    let portable = ctx.get_or_compile_portable_regex(&pat, false)?;
    let maxsplit = a.get(2).and_then(|v| match v {
        ExprValue::Int(n) => Some(*n),
        _ => None,
    });
    // Python re.split semantics (unlike str.split): negative maxsplit means
    // no splits at all; 0 means unlimited.
    // The `i64 -> usize` conversion saturates rather than casting: on 32-bit
    // targets a plain `as` cast would wrap a large maxsplit down to a small one
    // (or to 0) and silently split too few times. See `maxsplit_arg` in
    // `functions/string.rs`.
    if maxsplit.is_some_and(|n| n < 0) {
        return ExprValue::make_list_checked(ctx, vec![ExprValue::String(s)], ExprType::STRING);
    }
    // The regex crate's `split` and `splitn`, which are
    // `regex_automata::meta::Regex`'s `Split` and `SplitN`: the text before
    // each match, then the rest, and with a limit of `n` pieces, the rest
    // after `n - 1` of them.
    let mut limit = match maxsplit {
        Some(n) if n > 0 => Some(usize::try_from(n).unwrap_or(usize::MAX).saturating_add(1)),
        _ => None,
    };
    let mut searches = Searches::new(ctx, &portable, &s)?;
    let ctx = &mut Holding {
        ctx,
        held: portable.entry().search.slot_table_bytes,
    };
    let mut parts = crate::budgeted_vec::BudgetedVec::new();
    let mut last = 0;
    loop {
        if let Some(n) = limit.as_mut() {
            *n -= 1;
            if *n == 0 {
                if last <= s.len() {
                    parts.push_str(ctx, &s[last..])?;
                }
                break;
            }
        }
        match searches.next_match(ctx)? {
            None => {
                if last <= s.len() {
                    parts.push_str(ctx, &s[last..])?;
                }
                break;
            }
            Some(m) => {
                parts.push_str(ctx, &s[last..m.start])?;
                last = m.end;
            }
        }
    }
    ExprValue::make_list_checked(ctx, parts.into_vec(), ExprType::STRING)
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Calls of `parse_charged` on this thread.
        pub(super) static PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// ASTs `parse_charged` built on this thread.
        pub(super) static ASTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// Fold walks `with_fold_walk` ran on this thread.
        pub(super) static FOLD_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// Translations `parse_charged` started on this thread.
        pub(super) static TRANSLATIONS: std::cell::Cell<usize> =
            const { std::cell::Cell::new(0) };
    }

    /// Evaluate `expr`, which must fail, and return its error with the
    /// ASTs built and translations started while evaluating it.
    fn refusal(expr: &str) -> (String, usize, usize) {
        ASTS.with(|n| n.set(0));
        TRANSLATIONS.with(|n| n.set(0));
        let e = crate::ParsedExpression::new(expr)
            .unwrap()
            .evaluate(&crate::SymbolTable::new())
            .unwrap_err()
            .message()
            .to_string();
        (e, ASTS.with(|n| n.get()), TRANSLATIONS.with(|n| n.get()))
    }

    /// Like [`refusal`], through `get_or_compile_regex` (the host path).
    fn host_refusal(pattern: &str) -> (String, usize, usize) {
        let mut lib =
            (*crate::FunctionLibrary::for_profile(&crate::ExprProfile::current())).clone();
        lib.register_sig(
            "compile",
            "(string) -> bool",
            |ctx: &mut dyn EvalContext, args: &[ExprValue]| {
                let ExprValue::String(p) = &args[0] else {
                    return Err(ExpressionError::new("compile requires a string"));
                };
                ctx.get_or_compile_regex(p)?;
                Ok(ExprValue::Bool(true))
            },
        )
        .unwrap();
        ASTS.with(|n| n.set(0));
        TRANSLATIONS.with(|n| n.set(0));
        let e = crate::ParsedExpression::new(&format!("compile({pattern})"))
            .unwrap()
            .with_library(&lib)
            .evaluate(&[&crate::SymbolTable::new()])
            .unwrap_err()
            .to_string();
        (e, ASTS.with(|n| n.get()), TRANSLATIONS.with(|n| n.get()))
    }

    #[test]
    fn host_path_charges_come_before_the_work_they_guard() {
        let (e, asts, translations) = host_refusal(r"r'[\w\W]' * 200000");
        assert_eq!(
            e,
            "Expression memory usage (307200000 bytes) exceeded limit (100000000 bytes)\n\
             \x20 compile(r'[\\w\\W]' * 200000)\n\
             \x20 ^~~~~~~~~~~~~~~~~~~~~~~~~~~"
        );
        assert_eq!((asts, translations), (0, 0));
        let (e, asts, translations) = host_refusal(r"r'[\w\W]' * 2000");
        assert_eq!(
            e,
            "Expression memory usage (261024000 bytes) exceeded limit (100000000 bytes)\n\
             \x20 compile(r'[\\w\\W]' * 2000)\n\
             \x20 ^~~~~~~~~~~~~~~~~~~~~~~~~"
        );
        assert_eq!((asts, translations), (1, 0));
    }

    #[test]
    fn range_charge_comes_before_the_fold_walk() {
        FOLD_WALKS.with(|n| n.set(0));
        let (e, asts, translations) =
            refusal(r"re_search('a', '(?i)' + r'[\w\W]' * 26000) == null");
        assert!(e.starts_with("Expression operation count"), "{e}");
        assert_eq!((asts, translations), (1, 0));
        assert_eq!(FOLD_WALKS.with(|n| n.get()), 0);
        // So is one the ranges' memory projection refuses: 2,000 `[\W]`
        // classes pass the range charge, but project 131,618,048 bytes.
        let (e, asts, translations) = refusal(r"re_search('a', '(?i)' + r'[\W]' * 2000) == null");
        assert!(e.starts_with("Expression memory usage"), "{e}");
        assert_eq!((asts, translations), (1, 0));
        assert_eq!(FOLD_WALKS.with(|n| n.get()), 0);
    }

    #[test]
    fn class_unions_and_nesting_are_charged() {
        // 20,000 `\W` in one class: each after the first re-sorts the class,
        // so the union charge refuses it.
        let (e, asts, translations) =
            refusal(r"re_search('a', '(?i)[' + r'\W' * 20000 + ']') == null");
        assert!(e.starts_with("Expression operation count"), "{e}");
        assert_eq!((asts, translations), (1, 0));
        // Each table item after the first is unioned into the class so far:
        // `[a\sb\s]` holds 1 + 10 + 1 + 10 ranges, and its second `\s`
        // re-sorts them.
        let t = translation(r"[a\sb\s]");
        assert_eq!((t.ranges, t.union_ranges), (2 * 22, 22));
        // A nested class's items are built again at each level.
        assert_eq!(translation("[a]").ranges, 2);
        assert_eq!(translation("[[a]]").ranges, 4);
        assert_eq!(translation("[[[a]]]").ranges, 6);
        assert_eq!(translation("[a-z&&b]").ranges, 2 * 2 * 2);
        // The set operation's level ends with it.
        assert_eq!(translation("[a-z&&b][c]").ranges, 2 * 2 * 2 + 2);
        // A nested class counts as a table item of its parent.
        assert_eq!(translation(r"[[a]\s]").union_ranges, 11);
    }

    #[test]
    fn charges_come_before_the_work_they_guard() {
        // The AST's projection refuses this before the parse.
        let (e, asts, translations) = refusal(r"re_search('a', r'[\w\W]' * 200000) == null");
        assert!(e.starts_with("Expression memory usage"), "{e}");
        assert_eq!((asts, translations), (0, 0));
        // The translation's memory projection refuses this after the parse,
        // before translating.
        let (e, asts, translations) = refusal(r"re_search('a', r'[\w\W]' * 2000) == null");
        assert!(e.starts_with("Expression memory usage"), "{e}");
        assert_eq!((asts, translations), (1, 0));
        // The translation's operation charge refuses the case fold.
        let (e, asts, translations) = refusal(r"re_search('a', r'(?i:[\s\S])' * 200) == null");
        assert!(e.starts_with("Expression operation count"), "{e}");
        assert_eq!((asts, translations), (1, 0));
    }

    fn translation(pattern: &str) -> TranslationCost {
        let ast = regex_syntax::ast::parse::Parser::new()
            .parse(pattern)
            .unwrap();
        TranslationCost::of(&ast).with_fold_walk(&ast)
    }

    #[test]
    fn perl_class_tables() {
        use regex_syntax::ast::ClassPerlKind::{Digit, Space, Word};
        assert_eq!(perl_class_table(&Word, false).0, 796);
        assert_eq!(perl_class_table(&Word, true).0, 797);
        assert_eq!(perl_class_table(&Digit, false), (71, 760));
        assert_eq!(perl_class_table(&Space, false).0, 10);
        // A class and its negation cover every codepoint between them (a
        // range of the negation spans the surrogates).
        for kind in [Digit, Space, Word] {
            let (_, codepoints) = perl_class_table(&kind, false);
            let (_, negated) = perl_class_table(&kind, true);
            assert_eq!(codepoints + negated, 0x11_0000);
        }
    }

    #[test]
    fn fold_walk_follows_the_merged_ranges() {
        let walk = |p: &str| translation(p).fold_codepoints;
        // Ranges with no case mapping are skipped: `[^\W_]` is `\w` minus
        // `_`, folded as `\W` with `_`, most of whose codepoints are in
        // ranges without one.
        let w = walk(r"(?i)[^\W_]");
        assert!(w < 200_000, "{w}");
        // `[\s\S]` merges into one range, which is walked whole.
        assert_eq!(walk(r"(?i)[\s\S]"), 0x11_0000);
        // A negated POSIX class is its complement over all of Unicode.
        assert_eq!(walk(r"(?i)[[:^alpha:]x]"), 0x11_0000);
        assert!(
            walk(r"(?i)[[:alpha:]x]") < 200,
            "{}",
            walk(r"(?i)[[:alpha:]x]")
        );
        // The spec's `(?i)[^\S\n]`: `\S` with `\n` merges into 12 ranges.
        assert_eq!(walk(r"(?i)[^\S\n]"), 1_113_953);
        // A range with no case mapping merged with one that has one is
        // walked whole: Adlam's cased letters (U+1E900 to U+1E943) and the
        // rest of the codepoints after them.
        assert_eq!(
            walk(r"(?i)[\x{1E900}-\x{1E943}\x{1E944}-\x{10FFFF}]"),
            0x11_0000 - 0x1E900
        );
        assert_eq!(walk(r"(?i)[\x{1F000}-\x{10FFFF}]"), 0);
        // A range with case mappings in the standard library but none in
        // regex_syntax's simple case folding table is skipped.
        assert_eq!(walk(r"(?i)[\x{16EA0}-\x{1AFFF}]"), 0);
        // Literals and ranges with a mapping.
        assert_eq!(walk("(?i)[abc]"), 3);
        // A one-codepoint range whose codepoint has a mapping.
        assert_eq!(walk("(?i)[a]"), 1);
        assert_eq!(walk("(?i)[aK]"), 2);
        assert_eq!(walk("(?i)[a-c]"), 3);
        assert_eq!(walk("(?i)[0-9]"), 0);
        // A nested class is folded on its own and then again in an outer
        // class that holds anything else.
        let adlam_on = 0x11_0000 - 0x1E900;
        assert_eq!(walk(r"(?i)[0[\x{1E900}-\x{10FFFF}]]"), 2 * adlam_on + 1);
        // A class or side made only of folded classes is folded already.
        assert_eq!(walk(r"(?i)[0-9&&[\x{1E900}-\x{10FFFF}]]"), adlam_on);
        assert_eq!(walk(r"(?i)[[^b]]"), 1);
        // A nested class's case variants can join the outer class's ranges
        // to a cased one, so an outer class that holds a cased nested class
        // and anything else walks every codepoint it holds: U+1E921 folds to
        // U+1E943, next to U+1E944.
        let outer = 0x11_0000 - 0x1E944;
        assert_eq!(
            walk(r"(?i)[\x{1E944}-\x{10FFFF}[\x{1E921}]]"),
            1 + outer + 1
        );
        // The same bridge through a set operation's side, and through a
        // nested class that is itself the one walking everything.
        assert_eq!(
            walk(r"(?i)[\x{1E944}-\x{10FFFF}[\x{1E921}]&&\x{1E944}-\x{10FFFF}]"),
            1 + outer + 1
        );
        assert_eq!(
            walk(r"(?i)[[\x{1E944}-\x{10FFFF}[\x{1E921}]]]"),
            1 + outer + 1
        );
        // Whether a nested class is cased is judged before its negation:
        // `[^\x{0}-\x{1F000}]` holds no cased codepoint once negated but
        // does before, so it bridges, and the outer class walks all it holds.
        assert_eq!(
            walk(r"(?i)[\x{1E944}-\x{1EFFF}[^\x{0}-\x{1F000}]]"),
            1_115_836
        );
        // An uncased nested class doesn't.
        assert_eq!(walk(r"(?i)[\x{1F000}-\x{10FFFF}[0]]"), 0);
        assert_eq!(walk(r"(?i)[[[[[\s\S]]]]]"), 0x11_0000);
        // A nested class's negation applies before the outer fold: `[^b]`
        // walks `b` alone, then the outer class walks nearly every
        // codepoint.
        assert_eq!(walk("(?i)[a[^b]]"), 1 + 0x11_0000 - 1);
        assert_eq!(walk("(?i)[^ab]"), 2);
    }

    #[test]
    fn fold_table_is_regex_syntax_simple_case_folding() {
        // The table is regex_syntax's: U+0130, U+0149 and U+FB00 have case
        // mappings in the standard library but no simple case folding, and
        // U+16EA0 and U+A7DD have case mappings in the standard library of
        // some toolchains (U+A7DD from Rust 1.100) but none in
        // regex_syntax's tables.
        let foldable = foldable_codepoints();
        for c in [0x130, 0x149, 0xFB00, 0x16EA0, 0xA7DD] {
            assert!(foldable.binary_search(&c).is_err(), "U+{c:04X}");
        }
        for c in ['A', 'a', 'K', '\u{212A}', '\u{1E900}', '\u{1E943}'] {
            let c = u32::from(c);
            assert!(foldable.binary_search(&c).is_ok(), "U+{c:04X}");
        }
        assert!(foldable.is_sorted());
        // Folding any one codepoint outside the table adds nothing, so the
        // fold walk never skips a range regex_syntax walks, and folding any
        // one codepoint in it adds a case variant.
        use regex_syntax::hir::{ClassUnicode, ClassUnicodeRange};
        for c in (0..=u32::from(char::MAX)).filter_map(char::from_u32) {
            let one = ClassUnicode::new([ClassUnicodeRange::new(c, c)]);
            let mut folded = one.clone();
            folded.case_fold_simple();
            let listed = foldable.binary_search(&u32::from(c)).is_ok();
            assert_eq!(folded != one, listed, "U+{:04X}", u32::from(c));
        }
    }

    #[test]
    fn translation_cost_nesting_and_literals() {
        let t = translation("a(?:b(c)(?i:d))(?:e)");
        assert_eq!((t.group_depth, t.groups, t.literals), (2, 0, 5));
        // 20 bytes at depth 2; wrapped, 25 bytes at depth 3.
        assert_eq!(t.nest_ops(20, None), 15);
        assert_eq!(t.nest_ops(20, Some(5)), 25);
        // Case-insensitive somewhere: every literal is charged.
        assert_eq!(t.literal_ops(), 5 * REGEX_CASE_INSENSITIVE_LITERAL_OPS);
        assert_eq!(translation("ab[cd]").literal_ops(), 0);
        let t = translation("ab");
        assert_eq!((t.group_depth, t.nest_ops(2, None)), (0, 1));
        // Literals inside classes are charged as ranges, not here.
        assert_eq!(translation("(?i)[ab]").literals, 0);
    }

    #[test]
    fn translation_cost_from_ast() {
        let t = translation(r"\W");
        assert_eq!((t.ranges, t.classes, t.ops()), (797, 0, 2 * 50));
        // Bracketed items count twice; the class covers every codepoint.
        let t = translation(r"[\w\W]");
        assert_eq!((t.ranges, t.classes), (2 * (796 + 797), 1));
        assert!(!t.case_insensitive);
        assert_eq!(t.fold_codepoints, 0);
        // Under `(?i)`, the class's one merged range (every codepoint)
        // overlaps the fold table and is walked whole.
        assert_eq!(translation(r"(?i:[\w\W])").fold_codepoints, 0x11_0000);
        // Its second table is unioned into the first's 796 ranges and its
        // own 797: 1,593 more.
        assert_eq!(t.union_ranges, 1593);
        assert_eq!(t.ops(), 2 * (3186_usize + 1593).div_ceil(16));
        // Case-insensitive folding is charged by codepoint.
        let t = translation(r"(?i:[a-c])");
        assert!(t.case_insensitive);
        assert_eq!((t.ranges, t.fold_codepoints), (2, 3));
        assert_eq!(t.ops(), 2 * (1 + 1));
        assert!(translation(r"(?i)[a-c]").case_insensitive);
        assert!(translation(r"(?si-x:[a-c])").case_insensitive);
        assert!(!translation(r"[a-c]i").case_insensitive);
        // Turning it off doesn't count.
        assert!(!translation(r"(?-i:[a-c])").case_insensitive);
        assert!(!translation(r"(?s-i)[a-c]").case_insensitive);
        // A literal item, a `.` and a Unicode property class.
        assert_eq!(translation("[a]").ranges, 2);
        assert_eq!(translation(".").ranges, 2);
        assert_eq!(translation(r"\pL").ranges, 8192);
        assert_eq!(translation("[[:alpha:]]").ranges, 16);
        assert_eq!(translation("(?i)[[:alpha:]]").fold_codepoints, 128);
        // Classes for the fold memory cap: nested ones and top-level
        // property classes count, a property class in brackets doesn't
        // add one.
        assert_eq!(translation(r"(?i)[[\s\S][\s\S]]").classes, 3);
        assert_eq!(translation(r"(?i)\pL").classes, 1);
        assert_eq!(translation(r"(?i)[\pL]").classes, 1);
        assert_eq!(translation(r"(?i)[\pL]").fold_codepoints, 0x11_0000);
        assert_eq!(translation(r"(?i)\pL").fold_codepoints, 0x11_0000);
        // The memory projection.
        let t = translation(r"(?i:[\s\S])");
        assert_eq!(
            t.parse_bytes(11),
            11 * (256 + 256) + t.ranges * 40 + 4096 * 16
        );
        assert_eq!(translation("b").parse_bytes(1), 512);
    }

    #[test]
    fn cache_hits_are_not_validated_again() {
        let eval = |expr: &str| {
            crate::ParsedExpression::new(expr)
                .unwrap()
                .evaluate(&crate::SymbolTable::new())
                .unwrap()
        };
        PARSES.with(|n| n.set(0));
        eval(r"[re_search('a', r'\W') == null for i in range(10)]");
        assert_eq!(PARSES.with(|n| n.get()), 1);
        // Past the cache cap a miss evicts the entry cached first, so 40
        // patterns in turn, twice over, miss every time.
        PARSES.with(|n| n.set(0));
        eval(r"[re_search('a', r'\W' + string(i % 40)) == null for i in range(80)]");
        assert_eq!(PARSES.with(|n| n.get()), 80);
        // 32 patterns in turn fit, and hit the second time.
        PARSES.with(|n| n.set(0));
        eval(r"[re_search('a', r'\W' + string(i % 32)) == null for i in range(64)]");
        assert_eq!(PARSES.with(|n| n.get()), 32);
    }

    fn cost(pattern: &str) -> (usize, usize) {
        let hir = regex_syntax::Parser::new().parse(pattern).ok();
        let c = regex_compile_cost(hir.as_ref(), pattern.len());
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
        assert_eq!(PIKEVM_BYTES_PER_STATE_SLOT, 16);
        assert_eq!(REGEX_SLOT_COPIES_PER_OP, 2048);
        let config = portable_meta_config();
        assert_eq!(config.get_hybrid_cache_capacity(), 2 << 20);
        assert_eq!(config.get_nfa_size_limit(), Some(1 << 20));
        assert!(!config.get_backtrack());
        assert!(config.get_utf8_empty());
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

    /// A context that records the operations it is charged.
    #[derive(Default)]
    struct OpsCtx {
        ops: usize,
    }
    impl EvalContext for OpsCtx {
        fn path_format(&self) -> crate::path_mapping::PathFormat {
            crate::path_mapping::PathFormat::Posix
        }
        fn count_op(&mut self) -> Result<(), ExpressionError> {
            self.count_ops(1)
        }
        fn count_ops(&mut self, n: usize) -> Result<(), ExpressionError> {
            self.ops += n;
            Ok(())
        }
        fn count_string_ops(&mut self, len: usize) -> Result<(), ExpressionError> {
            self.count_ops(len.div_ceil(256))
        }
        fn check_memory(&self, _bytes: usize) -> Result<(), ExpressionError> {
            Ok(())
        }
    }

    /// The search cost of `pattern` as `compile_portable_regex` works it
    /// out, with the automaton's state and slot counts.
    fn search(pattern: &str) -> RegexSearchCost {
        let hir = regex_syntax::Parser::new().parse(pattern).unwrap();
        let units = regex_compile_cost(Some(&hir), pattern.len()).units;
        let mut ctx = OpsCtx::default();
        regex_search_cost(&mut ctx, &hir, units).unwrap()
    }

    #[test]
    fn search_cost_counts_the_automaton_states_and_slots() {
        // No explicit capture group: nothing is charged, and no automaton
        // is built.
        assert_eq!(search("a+b"), RegexSearchCost::default());
        assert_eq!(search("(?:a)*"), RegexSearchCost::default());
        // `(a)` repeated: 3 states per group, plus the unanchored prefix,
        // the whole match's capture states and the match state; 2 slots
        // per group plus 2 for the whole match; a stack-frame edge per
        // capture state and 2 for the prefix's binary union.
        for groups in [1usize, 10, 300, 1000] {
            let states = 3 * groups + 5;
            let slots = 2 * groups + 2;
            let edges = 2 * groups + 2 + 2;
            assert_eq!(
                search(&"(a)".repeat(groups)),
                RegexSearchCost {
                    slot_table_bytes: 16 * ((states + 3) * (slots + 2) + 2 * (edges + 2)),
                    slot_copies_per_byte: (states + 1) * slots,
                },
                "{groups} groups"
            );
        }
    }

    #[test]
    fn search_cost_counts_union_alternates_as_stack_edges() {
        let edges = |cost: RegexSearchCost, states: usize, slots: usize| {
            (cost.slot_table_bytes / 16 - (states + 3) * (slots + 2)) / 2 - 2
        };
        // `(a|b|c)` compiles as a class: the unanchored prefix's binary
        // union (2) and 4 capture states.
        let class = search("(a|b|c)");
        assert_eq!(class.slot_copies_per_byte, (8 + 1) * 4);
        assert_eq!(edges(class, 8, 4), 2 + 4);
        // `(a*|b*|c*)`: 4 binary unions (the prefix's and each star's), a
        // union of 3 alternates, and 4 capture states, in 14 states.
        let alternation = search("(a*|b*|c*)");
        assert_eq!(alternation.slot_copies_per_byte, (14 + 1) * 4);
        assert_eq!(edges(alternation, 14, 4), 4 * 2 + 3 + 4);
    }

    #[test]
    fn search_cost_charges_the_automaton_build_as_program_units() {
        let hir = regex_syntax::Parser::new().parse("(a)(b)").unwrap();
        let units = regex_compile_cost(Some(&hir), 6).units;
        let mut ctx = OpsCtx::default();
        regex_search_cost(&mut ctx, &hir, units).unwrap();
        assert_eq!(ctx.ops, units);
        let mut ctx = OpsCtx::default();
        let hir = regex_syntax::Parser::new().parse("ab").unwrap();
        regex_search_cost(&mut ctx, &hir, 2).unwrap();
        assert_eq!(ctx.ops, 0);
    }

    #[test]
    fn search_cost_saturates_past_the_size_limit() {
        // An automaton over the size limit can't be built; the regex build
        // that follows fails, and nothing can search with the cost.
        assert_eq!(search("(a{65535})"), RegexSearchCost::SATURATED);
    }

    #[test]
    fn search_cost_arithmetic_saturates() {
        let max = RegexSearchCost::of(usize::MAX, 2, 0);
        assert_eq!(max, RegexSearchCost::SATURATED);
        // The product is exact past `usize::MAX`: the quotient is charged
        // unless it too passes `usize::MAX`.
        assert_eq!(max.ops(1), usize::MAX.div_ceil(1024));
        assert_eq!(RegexSearchCost::of(0, 2048, 0).ops(usize::MAX), usize::MAX);
        let wide = RegexSearchCost::of(1 << 16, (1 << 16) + 2, 0);
        assert_eq!(
            wide.slot_copies_per_byte,
            ((1usize << 16) + 1).saturating_mul((1 << 16) + 2)
        );
        assert_eq!(wide.ops(usize::MAX / 2), usize::MAX);
        // At 32-bit sizes: 2^16 positions × 2^16 copies is 2^32, which a
        // 32-bit `usize` can't hold, and charges 2^21 operations on any
        // target.
        let copies = RegexSearchCost {
            slot_table_bytes: 0,
            slot_copies_per_byte: 1 << 16,
        };
        assert_eq!(copies.ops((1 << 16) - 1), 1 << 21);
        assert_eq!(
            RegexSearchCost::of(usize::MAX, 0, usize::MAX).slot_table_bytes,
            usize::MAX
        );
        // An empty haystack is one position: (3 + 1) × 4 copies, 1 op.
        assert_eq!(RegexSearchCost::of(3, 4, 0).ops(0), 1);
        assert_eq!(RegexSearchCost::of(0, 1024, 0).ops(1), 1);
        assert_eq!(RegexSearchCost::of(0, 1025, 0).ops(1), 2);
        assert_eq!(
            RegexSearchCost::of(0, 2, 0).slot_table_bytes,
            16 * (3 * 4 + 4)
        );
        assert_eq!(
            RegexSearchCost::default().ops(usize::MAX),
            0,
            "a pattern without capture groups is charged no slot copies"
        );
    }

    /// The capture-search bound (the Capture Search section of
    /// `specs/expr/regex.md`) cites regex-automata 0.4.19's source. An
    /// upgrade must recheck its four lemmas and then update this version.
    #[test]
    fn regex_automata_version_is_the_one_the_search_bound_was_proved_for() {
        let lock =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock"))
                .expect("the workspace lockfile");
        let versions: Vec<&str> = lock
            .split("[[package]]")
            .filter(|p| p.contains("name = \"regex-automata\""))
            .filter_map(|p| p.lines().find_map(|l| l.strip_prefix("version = ")))
            .collect();
        assert_eq!(versions, ["\"0.4.19\""]);
    }

    /// `extract_bound` and [`MAX_INEXACT_PREFILTER_BYTES`] follow this
    /// version's literal extractor and `optimize_by_preference`.
    #[test]
    fn regex_syntax_version_is_the_one_the_prefilter_bound_follows() {
        let lock =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock"))
                .expect("the workspace lockfile");
        let versions: Vec<&str> = lock
            .split("[[package]]")
            .filter(|p| p.contains("name = \"regex-syntax\""))
            .filter_map(|p| p.lines().find_map(|l| l.strip_prefix("version = ")))
            .collect();
        assert_eq!(versions, ["\"0.8.12\""]);
    }

    /// A context that records the holds and checks it is asked for.
    #[derive(Default)]
    struct Recorder {
        holds: Vec<usize>,
        checks: std::cell::RefCell<Vec<usize>>,
        /// `count_op` calls as 1, `count_ops(n)` as `n`, and
        /// `count_string_ops(len)` as `len` with the high bit set.
        ops: Vec<usize>,
    }
    impl EvalContext for Recorder {
        fn path_format(&self) -> crate::path_mapping::PathFormat {
            crate::path_mapping::PathFormat::Posix
        }
        fn count_op(&mut self) -> Result<(), ExpressionError> {
            self.ops.push(1);
            Ok(())
        }
        fn count_ops(&mut self, n: usize) -> Result<(), ExpressionError> {
            self.ops.push(n);
            Ok(())
        }
        fn count_string_ops(&mut self, len: usize) -> Result<(), ExpressionError> {
            self.ops.push(len | STRING_OPS);
            Ok(())
        }
        fn check_memory(&self, bytes: usize) -> Result<(), ExpressionError> {
            self.checks.borrow_mut().push(bytes);
            Ok(())
        }
        fn hold_call_memory(&mut self, bytes: usize) -> Result<(), ExpressionError> {
            self.holds.push(bytes);
            Ok(())
        }
    }

    #[test]
    fn alternations_of_classes_are_charged_for_their_unions() {
        // 2,000 branches of a two-codepoint class: each class's 2 ranges are
        // counted twice, and the alternation's union is branches × those.
        let p: Vec<String> = (0..2000)
            .map(|i| {
                let c = char::from_u32(0x4E00 + 2 * i).unwrap();
                let d = char::from_u32(0x4E01 + 2 * i).unwrap();
                format!("[{c}{d}]")
            })
            .collect();
        let t = translation(&p.join("|"));
        assert!(t.union_ranges >= 2000 * 2000 * 2, "{t:?}");
        // An alternation of literals holds no ranges.
        assert_eq!(translation(&"ab|cd|".repeat(1000)).union_ranges, 0);
    }

    #[test]
    fn named_capture_groups_are_charged_quadratically() {
        assert_eq!(capture_name_ops("(?P<a>x)(?<b>y)"), 0);
        let desc: String = (0..1000).rev().map(|i| format!("(?P<n{i:04}>)")).collect();
        assert_eq!(capture_name_ops(&desc), 1_000_000 / 128);
        let angle: String = (0..1000).rev().map(|i| format!("(?<n{i:04}>)")).collect();
        assert_eq!(capture_name_ops(&angle), 1_000_000 / 128);
        let mixed = format!("{}{}", &desc[..desc.len() / 2], &angle[angle.len() / 2..]);
        assert_eq!(capture_name_ops(&mixed), 1_000_000 / 128);
        let mut ctx = OpsCtx::default();
        parse_charged(&mut ctx, &desc, true, None).unwrap();
        assert!(ctx.ops >= 1_000_000 / 128, "{}", ctx.ops);
    }

    fn bound(pattern: &str, reverse: bool) -> ExtractBound {
        extract_bound(
            &regex_syntax::Parser::new().parse(pattern).unwrap(),
            reverse,
        )
    }

    fn prefilter_charges(pattern: &str) -> (Vec<usize>, usize) {
        let hir = regex_syntax::Parser::new().parse(pattern).unwrap();
        let mut ctx = Recorder::default();
        let bytes = charge_prefilters(&mut ctx, &hir).unwrap();
        (ctx.ops, bytes)
    }

    #[test]
    fn prefilter_charges_bound_every_build() {
        // No sequence can branch: nothing charged.
        for p in ["b", r"\w+=\w+", "[a-z]{2}", "a.|.b"] {
            assert_eq!(prefilter_charges(p), (vec![], 0), "{p}");
        }
        // Anchored at the start: the meta regex extracts nothing.
        assert_eq!(prefilter_charges("^[a-j]{2}x"), (vec![], 0));
        // `[a-j]{2}`, 100 literals of 2 bytes, not a concatenation: the
        // prefixes' extraction (2 × 100 + 200 / 3 + 1 = 268) and build
        // (64 + 6 × 200), and the suffixes' extraction (268); then the
        // prefixes' extraction again (268), run here for the prefilter's
        // exact bytes.
        assert_eq!(
            prefilter_charges("[a-j]{2}"),
            (vec![1800, 268, 0], 200 * 2048)
        );
        // A memmem prefix doesn't stop the reverse-inner charge: each
        // element after the first, and the costliest concatenation from
        // one on (`[a-j]{2}` then `\w+`'s nothing: 268 + 1,264), are
        // charged.
        assert_eq!(
            prefilter_charges(r"abc\w+[a-j]{2}"),
            (vec![272, 3064], 200 * 2048)
        );
        // A poisonous or other one-byte prefix is charged the same as any.
        assert_eq!(
            prefilter_charges("e[0-9a-z][a-j]{2}[0-9a-z]"),
            prefilter_charges("x[0-9a-z][a-j]{2}[0-9a-z]")
        );
        // An optional element over an infinite one is infinite, not an
        // empty literal, and the elements after it are charged.
        assert_eq!(
            prefilter_charges(r"(?:\w*a)+[a-j]{2}[a-j]{2}\w"),
            (vec![0, 9965], 1000 * 2048)
        );
        // The elements are those of the concatenation with captures
        // flattened.
        assert_eq!(
            prefilter_charges(r"\w(y[a-j]{2})\w"),
            (vec![0, 3702], 300 * 2048)
        );
        assert_eq!(
            prefilter_charges(r"\w(y[a-j]{2})\w"),
            prefilter_charges(r"\wy[a-j]{2}\w")
        );
        // A capture around the whole pattern is peeled first, as the meta
        // regex peels it.
        assert_eq!(
            prefilter_charges(r"(\w[a-j]{2}[a-j]{2}\w)"),
            prefilter_charges(r"\w[a-j]{2}[a-j]{2}\w")
        );
        // Every level of it.
        assert_eq!(
            prefilter_charges(r"((\w[a-j]{2}[a-j]{2}\w))"),
            prefilter_charges(r"\w[a-j]{2}[a-j]{2}\w")
        );
        // An element that branches is charged even when the concatenation
        // from it on can't, here because an empty class gives no literal.
        let (ops, bytes) = prefilter_charges(r"x[a-j]{2}[^\s\S]");
        assert!(ops[1] >= 1264, "{ops:?}");
        // Its prefilter is kept, as the largest candidate's: 200 bytes.
        assert_eq!(bytes, 200 * 2048);
        // An alternation over infinite literals is charged only for its
        // extraction's crossings.
        let (ops, bytes) = prefilter_charges(&format!("(?:{}|\\w)", "x?".repeat(2000)));
        assert_eq!((ops, bytes), (vec![190_578], 0));
        // A sequence that holds the empty literal gives no prefilter: its
        // extractions are charged, its builds aren't.
        assert_eq!(prefilter_charges("x?x?x?"), (vec![50, 24], 0));
        // A sequence of inexact literals is trimmed to at most 1,000 bytes
        // before its prefilter is built: `(?i)kkkkkkkkkk`'s 243 prefixes of
        // up to 15 bytes are charged a 1,000-byte build. Its memory is that
        // of the prefixes as optimized (132 bytes) and at most 1,000 bytes
        // of a reverse-inner candidate's.
        let (ops, bytes) = prefilter_charges("(?i)kkkkkkkkkk");
        assert_eq!((ops[0], bytes), (9486, (132 + 1000) * 2048));
        // A reverse-inner element's own exact literals are kept as at most
        // 1,000 inexact bytes too: 200 words of 20 bytes, after `\w`.
        let words: Vec<String> = (0..200).map(|i| format!("w{i:019}")).collect();
        let (_, bytes) = prefilter_charges(&format!(r"\w(?:{})z", words.join("|")));
        assert_eq!(bytes, 1000 * 2048);
        // The prefixes' kept bytes are those of the optimized sequence: 100
        // two-byte literals; none for one literal (memmem) or none.
        let hir = |p: &str| regex_syntax::Parser::new().parse(p).unwrap();
        assert_eq!(prefix_prefilter_bytes(&hir("[a-j]{2}")), 200);
        assert_eq!(prefix_prefilter_bytes(&hir("ab|cd")), 4);
        assert_eq!(prefix_prefilter_bytes(&hir("abc")), 0);
        assert_eq!(
            prefix_prefilter_bytes(&hir(
                "win(?:(((?:linux|windows|macos)))(?:linux|windows|macos)(?:abc){2}){7}"
            )),
            0
        );
        // An alternation of at least 3,000 plain literals gets the
        // Aho-Corasick charge, 64 + 6 × 15,000 for 3,000 five-byte words,
        // and its 15,000 bytes and 3,000 literals are kept, as a contiguous
        // NFA; 2,999 don't.
        let words: Vec<String> = (0..3000).map(|i| format!("w{i:04}")).collect();
        assert_eq!(
            prefilter_charges(&words.join("|")),
            (vec![23498, 7967, 90064, 0], 15_000 * 64 + 3000 * 1152)
        );
        assert_eq!(
            prefilter_charges(&words[1..].join("|")),
            (vec![23494, 7965, 0], 0)
        );
    }

    #[test]
    fn empty_literals_and_rest_bounds() {
        // Looks and empty nodes are the empty literal; so is an optional
        // element, and an alternation with one such branch.
        assert!(bound("^", false).empty);
        assert!(bound("x?", false).empty);
        assert!(bound("a|b?", false).empty);
        assert!(!bound("a|b", false).empty);
        assert!(!bound("[ab]", false).empty);
        // An optional element over an infinite one is infinite, with its
        // work.
        let b = bound(r"(?:ab|\w)*", false);
        assert_eq!((b.lits, b.work), (None, 4));
        // The concatenation from an element on: exact counts multiply up to
        // the limit, and a product of exactly 250 is still exact.
        let rest = |a: &str, b: &str| cross_rest(&bound(a, false), Some(&bound(b, false)));
        let r = rest("[a-e]", "[a-e][a-j]");
        assert_eq!(
            (r.lits, r.uniform, r.inexact),
            (Some((250, 3)), true, false)
        );
        let r = rest("[a-e]", "[a-e][a-j][ab]");
        assert_eq!(
            (r.lits, r.uniform, r.inexact),
            (Some((250, 4)), false, true)
        );
        // A count that isn't exact can't show the limit is passed.
        let r = rest("[a-e]", "x?[a-e][a-j]");
        assert_eq!((r.uniform, r.inexact), (false, false));
        // It holds the empty literal only when both parts do, or when the
        // crossing stops after the element.
        assert!(rest("x?", "y?").empty);
        assert!(!rest("x?", "y").empty);
        assert!(!rest("x", "y?").empty);
        assert!(rest("x?", r"\w").empty);
        // So `x?` then `\w` gives no prefilter: the reverse-inner candidate
        // `x?` is charged its extractions only.
        assert_eq!(prefilter_charges(r"\wx?\w").1, 0);
    }

    #[test]
    fn extract_bounds_follow_the_extractor() {
        // A small class repeated: counts multiply, lengths add.
        let b = bound("[a-j]{2}", false);
        assert_eq!(
            (b.lits, b.work, b.uniform, b.inexact),
            (Some((100, 2)), 220, true, false)
        );
        // A class over 10 codepoints gives no literals.
        assert_eq!(bound("[a-k]", false).lits, None);
        assert!(!bound("[a-k]{2}", false).may_branch());
        // Uniform crossings stop where the product would pass 250: 128
        // literals after seven `[ab]`.
        let b = bound(&"[ab]".repeat(500), false);
        assert_eq!((b.lits, b.inexact), (Some((128, 7)), true));
        // Optional elements aren't uniform, so their crossings go on.
        let b = bound(&"x?".repeat(20), false);
        assert_eq!(b.lits, Some((250, 20)));
        assert!(!b.uniform && !b.inexact);
        // An element whose literals are all inexact ends the crossing.
        assert_eq!(bound("[ab]+[cd]", false).lits, Some((2, 1)));
        assert_eq!(bound("[ab]{2,3}", false).lits, Some((4, 2)));
        // Suffixes cross from the right.
        assert_eq!(bound("[cd][ab]+", false).lits, Some((4, 2)));
        assert_eq!(bound("[cd][ab]+", true).lits, Some((2, 1)));
        assert_eq!(bound("[cd]x[ab]+", true).lits, Some((2, 1)));
        assert_eq!(bound("[cd]x[ab]", true).lits, Some((4, 3)));
        // An alternation adds counts; one infinite branch makes it
        // infinite.
        assert_eq!(bound("ab|cde|[fg]", false).lits, Some((4, 3)));
        assert_eq!(bound(r"ab|\w", false).lits, None);
        // A product of exactly 250 is still crossed.
        assert_eq!(bound("[a-e][a-e][a-j]x", false).lits, Some((250, 4)));
        // Literals and looks are uniform, so the limit stops a crossing
        // that starts with them; an optional element is not, and the
        // crossing goes on past it.
        assert_eq!(
            bound(&format!("a{}", "[ab]".repeat(8)), false).lits,
            Some((128, 8))
        );
        assert_eq!(
            bound(&format!("^{}", "[ab]".repeat(8)), false).lits,
            Some((128, 7))
        );
        assert_eq!(
            bound(&format!("x?{}", "[ab]".repeat(9)), false).lits,
            Some((250, 10))
        );
        // A fixed repetition is exact up to 10 copies.
        assert_eq!(bound("a{10}b", false).lits, Some((1, 11)));
        assert_eq!(bound("a{11}b", false).lits, Some((1, 10)));
        assert_eq!(bound("a{12}b", false).lits, Some((1, 10)));
        // An alternation is inexact only when every branch is.
        assert_eq!(bound("(?:ab+|cd+)e", false).lits, Some((2, 2)));
        assert_eq!(bound("(?:ab+|cd)e", false).lits, Some((2, 3)));
        // The work done before the extractor gives up is still charged.
        assert_eq!(bound(r"ab|\w", false).work, 4);
        assert_eq!(bound(r"(?:ab|\w)+", false).work, 4);
        // An infinite element crossed onto the empty literal makes the
        // crossing infinite, and its work is still charged.
        let b = bound(r"^(?:ab|\w)c", false);
        assert_eq!((b.lits, b.work), (None, 4));
        // Non-ASCII codepoints are counted by their UTF-8 length.
        assert_eq!(bound("[éè]", false).lits, Some((2, 2)));
        // A class's count is exact, whatever its literals' lengths.
        assert!(bound("[aé]", false).lits == Some((2, 2)) && bound("[aé]", false).uniform);
    }

    const STRING_OPS: usize = 1 << (usize::BITS - 1);

    #[test]
    fn wrappers_forward_holds() {
        let mut inner = Recorder::default();
        let mut holding = Holding {
            ctx: &mut inner,
            held: 7,
        };
        holding.hold_call_memory(5).unwrap();
        holding.count_op().unwrap();
        holding.count_ops(3).unwrap();
        holding.count_string_ops(600).unwrap();
        assert_eq!(inner.holds, [5]);
        assert_eq!(
            *inner.checks.borrow(),
            [12],
            "the hold is checked beside the held state"
        );
        assert_eq!(inner.ops, [1, 3, 600 | STRING_OPS]);
        let mut inner = Recorder::default();
        let mut tally = OpTally {
            ctx: &mut inner,
            ops: 0,
            peak: std::cell::Cell::new(0),
        };
        tally.check_memory(3).unwrap();
        tally.hold_call_memory(9).unwrap();
        tally.count_op().unwrap();
        tally.count_string_ops(600).unwrap();
        assert_eq!(tally.peak.get(), 9);
        assert_eq!(tally.ops, 1 + 3);
        assert_eq!(inner.holds, [9]);
        // The tally charges strings by the evaluator's rule, as operations.
        assert_eq!(inner.ops, [1, 3]);
    }

    #[test]
    fn capture_name_ops_square_in_u64() {
        let p = "(?P<".repeat(70_000);
        // 70,000² / 128, which a 32-bit `usize` square would saturate.
        assert_eq!(capture_name_ops(&p), 38_281_250);
        assert_eq!(capture_name_ops(&"(?<".repeat(16)), 2);
    }

    #[test]
    fn build_projection_covers_the_compilers_working_state() {
        // `[ab]{0,8193}` peaked at 2,812,869 bytes in its build.
        let hir = regex_syntax::Parser::new().parse("[ab]{0,8193}").unwrap();
        let cost = regex_compile_cost(Some(&hir), 12);
        assert!(cost.build_bytes >= 2_812_869, "{cost:?}");
        assert_eq!(
            cost.build_bytes,
            cost.entry_bytes + cost.units * REGEX_BUILD_BYTES_PER_COST_UNIT
        );
    }
}
