// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

use super::{CompileCharges, Ctx};
use crate::error::ExpressionError;
use crate::function_library::{EvalContext, PortableRegex};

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
    /// What its compile charged. A cache hit that returns it makes its
    /// largest memory check again, and charges nothing.
    pub(crate) charges: CompileCharges,
}

/// The searches of one built-in function call over `haystack`, each
/// charged before it runs. The matches are those of the regex crate's
/// `Regex::captures_iter` and `Regex::find_iter`: both are this
/// `Searcher` loop over the same engine (`regex_automata::meta::Regex`'s
/// `CapturesMatches` and `FindMatches`), here with the charge inside it,
/// so each search the iteration runs, including the one after an empty
/// match, is charged for the positions it can visit.
pub(super) struct Searches<'r, 'h> {
    entry: &'r PortableEntry,
    cache: regex_automata::meta::Cache,
    caps: regex_automata::util::captures::Captures,
    it: regex_automata::util::iter::Searcher<'h>,
}

impl<'r, 'h> Searches<'r, 'h> {
    /// Searches with `re` over `haystack`, after charging `check_memory`
    /// the search state they can allocate.
    pub(super) fn new(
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
    pub(super) fn next_captures(
        &mut self,
        ctx: Ctx,
    ) -> Result<Option<&regex_automata::util::captures::Captures>, ExpressionError> {
        Ok(self.advance(ctx, true)?.map(|_| &self.caps))
    }

    /// The next match's span, if any.
    pub(super) fn next_match(
        &mut self,
        ctx: Ctx,
    ) -> Result<Option<regex_automata::Span>, ExpressionError> {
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
pub(super) struct Holding<'a> {
    pub(super) ctx: &'a mut dyn EvalContext,
    pub(super) held: usize,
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
/// [`charge_compile`](super::charge_compile) (see
/// [`charge_prefilters`](super::prefilter::charge_prefilters)).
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

#[cfg(test)]
mod tests {
    use super::super::tests::OpsCtx;
    use super::*;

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

    /// The workspace requires regex-syntax and regex-automata as minimum
    /// versions, not exact ones, so a crate that depends on openjd-expr
    /// can resolve newer releases; `Cargo.lock` holds the proved versions.
    #[test]
    fn regex_crates_are_required_as_minimum_versions() {
        let manifest =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml"))
                .expect("the workspace manifest");
        for (name, version) in [("regex-syntax", "0.8.12"), ("regex-automata", "0.4.19")] {
            let line = manifest
                .lines()
                .find(|l| l.starts_with(&format!("{name} = ")))
                .unwrap_or_else(|| panic!("{name} in the workspace manifest"));
            assert!(line.contains(&format!("\"{version}\"")), "{line}");
        }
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
