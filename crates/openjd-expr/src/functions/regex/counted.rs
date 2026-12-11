// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! The built-in regex functions' search engine: a leftmost-first search
//! driven one transition at a time over regex-automata's lazy DFA, so the
//! bytes it steps, the transitions and start states it computes, and the
//! cache clears it causes are each charged as they happen.
//!
//! The loops follow regex-automata 0.4.19's meta regex with the
//! configuration the regex crate's `RegexBuilder` gives it, its core
//! strategy and no literal strategies: `hybrid/search.rs` (`find_fwd_imp`, `find_rev_imp`,
//! `eoi_fwd`, `eoi_rev`, `prefilter_restart`), `hybrid/regex.rs`
//! (`Regex::try_search`), `hybrid/dfa.rs` (`try_search_fwd` and
//! `try_search_rev`, with `util/empty.rs`'s `skip_splits_fwd` and
//! `skip_splits_rev`), and `meta/strategy.rs` (`Core::search`,
//! `Core::search_slots`, `Core::search_nofail`). The Search Cost section of
//! `specs/expr/regex.md` derives the charges.

use regex_automata::hybrid::dfa::{Cache as DfaCache, DFA};
use regex_automata::hybrid::LazyStateID;
use regex_automata::nfa::thompson::{self, pikevm::PikeVM, WhichCaptures, NFA};
use regex_automata::util::captures::Captures;
use regex_automata::util::prefilter::Prefilter;
use regex_automata::util::primitives::NonMaxUsize;
use regex_automata::{Anchored, Input, Match, MatchKind, PatternID, Span};

use crate::error::ExpressionError;
use crate::function_library::EvalContext;

/// Haystack bytes the lazy DFA steps per operation, forward or reverse.
/// The step loop ran at 2.2 to 2.4 ns per byte on the aarch64 host the
/// rates were measured on (see the Search Cost section of
/// `specs/expr/regex.md`), within 10% of meta's lazy-DFA search over the
/// same bytes, so 64 bytes take about 0.15 µs, against the evaluator's 0.2
/// to 0.3 µs per operation.
pub(crate) const DFA_BYTES_PER_OP: usize = 64;

/// Haystack bytes a memchr scan reads per operation: the string rule
/// (`count_string_ops`), since it runs well under 1 ns per byte. A memmem
/// or Aho-Corasick scan is charged more per byte (see
/// `CountedRegex::scan_units` and [`LITERAL_SCAN_PARTS`]).
pub(crate) const SCAN_BYTES_PER_OP: usize = 256;

/// The bytes a step from a tagged state (a match state) is charged as: it
/// goes through `next_state` and the record of computed transitions, and
/// took up to 31 ns, against about 2.4 ns for a step between untagged
/// states, so 4 of them, an operation's worth, take about 0.12 µs.
pub(crate) const TAGGED_STEP_BYTES: usize = 16;

/// Parts of an operation ([`SCAN_BYTES_PER_OP`] to one) charged per byte an
/// Aho-Corasick search reads, for a pattern that is an alternation of at
/// least [`MIN_ALTERNATION_LITERALS`] literals: it took up to 18 ns a byte
/// (10,000 literals of 10 bytes), and 64 parts are about 62 ns.
pub(crate) const LITERAL_SCAN_PARTS: usize = 64;

/// A PikeVM search state (its slot tables, sparse sets and stack, as
/// projected) of more than this many bytes has its slot copies charged
/// [`LARGE_SLOT_TABLE_COPY_FACTOR`] times over: past the CPU's
/// caches, a copy took 0.15 to 1.2 ns (tables of 10 to 40 MB, with
/// thousands of active states), against the 0.073 ns
/// `REGEX_SLOT_COPIES_PER_OP` is calibrated on.
pub(crate) const LARGE_SLOT_TABLE_BYTES: usize = 1 << 20;

/// See [`LARGE_SLOT_TABLE_BYTES`]: 2,048 copies at 1.2 ns are 2.5 µs, and
/// an eighth of that 0.3 µs.
pub(crate) const LARGE_SLOT_TABLE_COPY_FACTOR: usize = 8;

/// The fewest literals an alternation of plain literals has for meta to
/// search it with Aho-Corasick alone (`meta/literal.rs`,
/// `alternation_literals`). The compile's prefilter charge
/// (`prefilter::charge_prefilters`) charges that automaton's build for the
/// same alternations.
pub(crate) const MIN_ALTERNATION_LITERALS: usize = 3000;

/// NFA units ([`Work`]) one operation pays for when a transition or
/// a start state is computed, beside [`CLOSURE_BASE_OPS`]: the
/// computation is an epsilon closure over the NFA states the DFA state
/// holds, at most every state, alternate and sparse transition of the
/// NFA. The costliest computations measured, each building a DFA state
/// that held most of the NFA, took up to 25 ns per unit (for NFAs of 25 to
/// 333 units, on a loaded host), so 8 units take at most about 0.2 µs.
pub(crate) const CLOSURE_UNITS_PER_OP: usize = 8;

/// Operations every computed transition or start state is charged beside
/// its units: building and looking up a DFA state took 0.22 to 0.47 µs for
/// NFAs of 22 to 137 units, against 0.25 µs per operation charged.
pub(crate) const CLOSURE_BASE_OPS: usize = 2;

/// PikeVM positions × NFA units per operation (see
/// [`CountedRegex::search`]): the PikeVM steps every active NFA state at
/// every position, and follows each epsilon edge at most once per
/// position. It took up to 7.5 ns per unit per position, for NFAs of 9 to
/// 110 units, so 32 take at most about 0.24 µs.
pub(crate) const PIKEVM_UNITS_PER_OP: usize = 32;

/// One-pass DFA positions × units per operation, where a step's units are
/// 1, its explicit capture slots, and its look-around assertions (see
/// [`look_units`]): a one-pass step reads one transition, checks its
/// look-around, and writes at most every explicit slot. It took at most
/// 1.8 ns per position per unit, so 64 take about 0.12 µs.
pub(crate) const ONEPASS_UNITS_PER_OP: usize = 64;

/// Operations charged for each clear of a lazy-DFA cache: a clear frees
/// and rebuilds the cache's tables, at most [`LAZY_DFA_CACHE_CAPACITY`]
/// bytes, which is the string rule's cost of that many bytes.
pub(crate) const CACHE_CLEAR_OPS: usize = LAZY_DFA_CACHE_CAPACITY / SCAN_BYTES_PER_OP;

/// The one-pass DFA size limit, the regex crate's default.
pub(crate) const ONEPASS_SIZE_LIMIT: usize = 1 << 20;

/// The capacity of each lazy-DFA cache, as the regex crate's
/// `RegexBuilder` gives the meta regex.
pub(crate) const LAZY_DFA_CACHE_CAPACITY: usize = 2 << 20;

/// The work units of checking `look` at a position: 1, or
/// [`UNICODE_WORD_LOOK_UNITS`] for a Unicode word boundary, which decodes
/// the codepoints on each side and looks each up in the word table
/// (`util/look.rs`, `LookMatcher::is_word_unicode` and its kin).
fn look_units(look: regex_automata::util::look::Look) -> usize {
    use regex_automata::util::look::Look;
    match look {
        Look::WordUnicode
        | Look::WordUnicodeNegate
        | Look::WordStartUnicode
        | Look::WordEndUnicode
        | Look::WordStartHalfUnicode
        | Look::WordEndHalfUnicode => UNICODE_WORD_LOOK_UNITS,
        _ => 1,
    }
}

/// The units a Unicode word boundary check counts as. The one-pass DFA
/// took about 70 ns a position checking one such boundary at each, about
/// 39 units at its 1.8 ns per unit.
pub(crate) const UNICODE_WORD_LOOK_UNITS: usize = 40;

/// Bytes every prefilter call is charged beside the bytes it reads, for its
/// fixed cost: a memchr call took about 19 ns.
pub(crate) const PREFILTER_CALL_BYTES: usize = 32;

/// The most work a transition computation or a PikeVM step on one input
/// unit can do over an NFA, by unit: [`Work::at`] gives it for a byte, and
/// [`Work::eoi`] for the end of input.
///
/// A computation (`util/determinize/mod.rs`, `next`) visits each NFA state
/// of the DFA state at most once to match the unit, follows each epsilon
/// edge at most once into the next set (`epsilon_closure`), and, when the
/// NFA has look-around, makes a second closure pass first; a PikeVM step
/// (`nfa/thompson/pikevm.rs`, `nexts`) is the same over its active states.
/// Matching a byte against a sparse state scans its ranges in order and
/// stops at the first that starts past the byte (`SparseTransitions::
/// matches_byte`), so a byte `b` scans only the ranges that start at or
/// below `b`; the end of input scans none.
#[derive(Debug, Clone)]
pub(crate) struct Work {
    /// The states and epsilon edges (each union alternate, 2 per binary
    /// union), doubled when the NFA has look-around.
    base: usize,
    /// `ranges[b]`: the sparse ranges, over all states, that start at or
    /// below byte `b`.
    ranges: Box<[usize; 256]>,
}

impl Work {
    pub(crate) fn of(nfa: &NFA) -> Work {
        use regex_automata::nfa::thompson::State;
        let mut base = 0usize;
        let mut starts = [0usize; 256];
        for state in nfa.states() {
            base = base.saturating_add(1).saturating_add(match state {
                State::Union { alternates } => alternates.len(),
                State::BinaryUnion { .. } => 2,
                State::Look { look, .. } => look_units(*look) - 1,
                _ => 0,
            });
            if let State::Sparse(sparse) = state {
                for t in sparse.transitions.iter() {
                    starts[usize::from(t.start)] += 1;
                }
            }
        }
        if !nfa.look_set_any().is_empty() {
            base = base.saturating_mul(2);
        }
        let mut ranges = Box::new([0usize; 256]);
        let mut sum = 0usize;
        for (b, n) in starts.iter().enumerate() {
            sum = sum.saturating_add(*n);
            ranges[b] = sum;
        }
        Work { base, ranges }
    }

    /// The work of a step on byte `b`.
    pub(crate) fn at(&self, b: u8) -> usize {
        self.base.saturating_add(self.ranges[usize::from(b)])
    }

    /// The work of a step on the end of input, and of a start state's
    /// closure.
    pub(crate) fn eoi(&self) -> usize {
        self.base
    }

    /// The work of a PikeVM search over `input`: a step on each byte of its
    /// span and one on the unit after it (the next byte, or the end of
    /// input), saturating.
    fn pikevm(&self, input: &Input<'_>) -> usize {
        let hay = input.haystack();
        let after = hay.get(input.end()).map_or(self.eoi(), |&b| self.at(b));
        hay.get(input.start()..input.end())
            .unwrap_or_default()
            .iter()
            .fold(after, |n, &b| n.saturating_add(self.at(b)))
    }
}

/// The operations a closure over `units` NFA units is charged:
/// [`CLOSURE_BASE_OPS`] plus one per [`CLOSURE_UNITS_PER_OP`] units.
fn closure_ops(units: usize) -> usize {
    units
        .div_ceil(CLOSURE_UNITS_PER_OP)
        .saturating_add(CLOSURE_BASE_OPS)
}

/// The raw value of a lazy state ID, tag bits included, or `None` if it
/// can't be read. regex-automata 0.4.19's `LazyStateID` (`hybrid/id.rs`)
/// is a `u32` with a derived `Hash`, which writes that `u32` and nothing
/// else; the ID's low 27 bits, below its tag bits, are its offset in the
/// cache's transition table, a multiple of the DFA's stride.
fn raw_id(sid: LazyStateID) -> Option<u32> {
    only_u32(&sid)
}

/// The `u32` `value`'s `Hash` writes, when it writes exactly one `u32` and
/// nothing else.
fn only_u32<T: std::hash::Hash>(value: &T) -> Option<u32> {
    /// The first `u32` a `Hash` writes, and whether it wrote anything else.
    struct Grab {
        first: Option<u32>,
        other: bool,
    }
    impl std::hash::Hasher for Grab {
        fn finish(&self) -> u64 {
            0
        }
        fn write(&mut self, _: &[u8]) {
            self.other = true;
        }
        fn write_u32(&mut self, n: u32) {
            if self.first.is_some() {
                self.other = true;
            } else {
                self.first = Some(n);
            }
        }
    }
    let mut grab = Grab {
        first: None,
        other: false,
    };
    value.hash(&mut grab);
    match grab {
        Grab {
            first: Some(raw),
            other: false,
        } => Some(raw),
        _ => None,
    }
}

/// The bits of a raw lazy state ID below its tags: `LazyStateID::MAX`.
const LAZY_ID_UNTAGGED: u32 = (1 << 27) - 1;

/// The transitions out of tagged states, and the end-of-input transitions,
/// a lazy-DFA cache has computed since it was last cleared, by transition
/// table offset (untagged state ID plus class). `next_state_untagged`
/// reads whether an untagged state's byte transition is known; these
/// can't be read, so the search records each one it makes the cache
/// compute.
#[derive(Debug, Default)]
struct Computed {
    bits: Vec<u64>,
    clears: usize,
}

impl Computed {
    /// Whether the transition on `class` from `sid` is unknown to a cache
    /// that has been cleared `clears` times, marking it known. An ID that
    /// can't be read is always unknown.
    fn first(&mut self, clears: usize, sid: LazyStateID, class: usize) -> bool {
        if clears != self.clears {
            self.bits.clear();
            self.clears = clears;
        }
        let Some(raw) = raw_id(sid) else {
            return true;
        };
        let Some(i) = usize::try_from(raw & LAZY_ID_UNTAGGED)
            .ok()
            .and_then(|id| id.checked_add(class))
        else {
            return true;
        };
        let (word, bit) = (i / 64, 1u64 << (i % 64));
        if word >= self.bits.len() {
            // Exactly as long as the table up to the entry, so the record
            // stays a bit per table entry.
            self.bits.reserve_exact(word + 1 - self.bits.len());
            self.bits.resize(word + 1, 0);
        }
        let first = self.bits[word] & bit == 0;
        self.bits[word] |= bit;
        first
    }

    /// Forgets the transition on `class` from `sid`, which the cache
    /// failed to compute (it gave up before storing it), so a later
    /// computation of it is charged again.
    fn forget(&mut self, clears: usize, sid: LazyStateID, class: usize) {
        if clears != self.clears {
            return;
        }
        let i = raw_id(sid)
            .and_then(|raw| usize::try_from(raw & LAZY_ID_UNTAGGED).ok())
            .and_then(|id| id.checked_add(class));
        if let Some(word) = i.and_then(|i| self.bits.get_mut(i / 64).map(|w| (w, i % 64))) {
            *word.0 &= !(1u64 << word.1);
        }
    }
}

/// The lazy-DFA calls a search makes. The engine is generic over it so the
/// under-charge test can count, beside the charges, what each call did.
pub(crate) trait Lazy {
    /// The DFA itself.
    fn dfa(&self) -> &DFA;
    /// `DFA::next_state_untagged`.
    fn next_untagged(&self, cache: &DfaCache, sid: LazyStateID, byte: u8) -> LazyStateID {
        self.dfa().next_state_untagged(cache, sid, byte)
    }
    /// `DFA::next_state`.
    fn next(&self, cache: &mut DfaCache, sid: LazyStateID, byte: u8) -> Option<LazyStateID> {
        self.dfa().next_state(cache, sid, byte).ok()
    }
    /// `DFA::next_eoi_state`.
    fn next_eoi(&self, cache: &mut DfaCache, sid: LazyStateID) -> Option<LazyStateID> {
        self.dfa().next_eoi_state(cache, sid).ok()
    }
    /// `DFA::start_state_forward` or, with `reverse`, `start_state_reverse`.
    fn start(&self, cache: &mut DfaCache, input: &Input<'_>, reverse: bool) -> Option<LazyStateID> {
        if reverse {
            self.dfa().start_state_reverse(cache, input).ok()
        } else {
            self.dfa().start_state_forward(cache, input).ok()
        }
    }
}

impl Lazy for DFA {
    fn dfa(&self) -> &DFA {
        self
    }
}

/// Why a search stopped before its answer.
#[derive(Debug)]
pub(crate) enum Stop {
    /// A budget refused a charge, or the search failed.
    Error(ExpressionError),
    /// The lazy DFA quit (a Unicode word boundary next to a non-ASCII
    /// byte) or gave up (its cache cleared too often for the bytes it
    /// searched): the PikeVM searches instead, as meta's `search_nofail`.
    Fallback,
}

/// What a search was charged, by kind. The charge tests read it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tally {
    /// Bytes the lazy DFA stepped, both directions.
    pub(crate) dfa_bytes: usize,
    /// Of them, the steps from tagged states.
    pub(crate) tagged_steps: usize,
    /// Bytes prefilter scans read.
    pub(crate) scan_bytes: usize,
    /// Closures charged for transitions from untagged states the cache
    /// reported unknown.
    pub(crate) transitions: usize,
    /// Closures charged for transitions out of match states, and for
    /// end-of-input transitions, the first time each was computed.
    pub(crate) tagged: usize,
    /// Closures charged for start states.
    pub(crate) starts: usize,
    /// Lazy-DFA cache clears.
    pub(crate) clears: usize,
    /// One-pass and PikeVM searches, and the positions they were charged
    /// for.
    pub(crate) slot_searches: usize,
    pub(crate) slot_positions: usize,
    /// Operations charged in all.
    pub(crate) ops: usize,
}

/// Charges a search's work to its context as the work happens. Bytes are
/// kept in 1/[`SCAN_BYTES_PER_OP`]-operation parts and charged in whole
/// operations as they add up, so a search stops at the budget within an
/// operation of the work that passed it.
pub(crate) struct Meter<'c> {
    ctx: &'c mut dyn EvalContext,
    /// Byte parts not yet charged: [`SCAN_BYTES_PER_OP`] /
    /// [`DFA_BYTES_PER_OP`] per DFA byte, 1 per scanned byte.
    parts: usize,
    /// DFA bytes stepped and not yet added to `parts`.
    dfa_pending: usize,
    /// Operations charged since [`Meter::begin`].
    search_ops: usize,
    pub(crate) tally: Tally,
}

/// What a closure charge pays for, for the tally.
#[derive(Debug, Clone, Copy)]
enum Closure {
    Transition,
    Tagged,
    Start,
}

/// Parts of an operation per DFA byte.
const PARTS_PER_DFA_BYTE: usize = SCAN_BYTES_PER_OP / DFA_BYTES_PER_OP;

impl<'c> Meter<'c> {
    pub(crate) fn new(ctx: &'c mut dyn EvalContext) -> Meter<'c> {
        Meter {
            ctx,
            parts: 0,
            dfa_pending: 0,
            search_ops: 0,
            tally: Tally::default(),
        }
    }

    fn ops(&mut self, n: usize) -> Result<(), Stop> {
        self.search_ops = self.search_ops.saturating_add(n);
        self.tally.ops = self.tally.ops.saturating_add(n);
        self.ctx.count_ops(n).map_err(Stop::Error)
    }

    fn parts(&mut self, n: usize) -> Result<(), Stop> {
        self.parts = self.parts.saturating_add(n);
        if self.parts >= SCAN_BYTES_PER_OP {
            let whole = self.parts / SCAN_BYTES_PER_OP;
            self.parts %= SCAN_BYTES_PER_OP;
            self.ops(whole)?;
        }
        Ok(())
    }

    /// One byte the lazy DFA stepped, charged with the bytes before it
    /// every [`DFA_BYTES_PER_OP`] bytes.
    #[inline]
    fn dfa_byte(&mut self) -> Result<(), Stop> {
        self.dfa_pending += 1;
        if self.dfa_pending == DFA_BYTES_PER_OP {
            self.flush_dfa()?;
        }
        Ok(())
    }

    /// `n` bytes the lazy DFA stepped.
    #[inline]
    fn dfa_bytes(&mut self, n: usize) -> Result<(), Stop> {
        self.dfa_pending += n;
        if self.dfa_pending >= DFA_BYTES_PER_OP {
            self.flush_dfa()?;
        }
        Ok(())
    }

    /// One byte the lazy DFA stepped from a tagged state, charged as
    /// [`TAGGED_STEP_BYTES`] bytes.
    fn tagged_byte(&mut self) -> Result<(), Stop> {
        self.flush_dfa()?;
        self.tally.dfa_bytes = self.tally.dfa_bytes.saturating_add(1);
        self.tally.tagged_steps = self.tally.tagged_steps.saturating_add(1);
        self.parts(TAGGED_STEP_BYTES * PARTS_PER_DFA_BYTE)
    }

    /// Adds the DFA bytes stepped so far to the charge.
    fn flush_dfa(&mut self) -> Result<(), Stop> {
        let n = std::mem::take(&mut self.dfa_pending);
        self.tally.dfa_bytes = self.tally.dfa_bytes.saturating_add(n);
        self.parts(n.saturating_mul(PARTS_PER_DFA_BYTE))
    }

    fn scan_bytes(&mut self, n: usize) -> Result<(), Stop> {
        self.tally.scan_bytes = self.tally.scan_bytes.saturating_add(n);
        self.parts(n)
    }

    fn closures(&mut self, kind: Closure, count: usize, units: usize) -> Result<(), Stop> {
        let tally = match kind {
            Closure::Transition => &mut self.tally.transitions,
            Closure::Tagged => &mut self.tally.tagged,
            Closure::Start => &mut self.tally.starts,
        };
        *tally = tally.saturating_add(count);
        self.ops(count.saturating_mul(closure_ops(units)))
    }

    fn clear(&mut self) -> Result<(), Stop> {
        self.tally.clears = self.tally.clears.saturating_add(1);
        self.ops(CACHE_CLEAR_OPS)
    }

    /// Starts a search's charge.
    fn begin(&mut self) {
        self.search_ops = 0;
    }

    /// Ends a search's charge: the parts left over as one more operation,
    /// and at least one operation for the search, so the operation budget
    /// bounds how many searches an iteration runs.
    fn end(&mut self) -> Result<(), Stop> {
        self.flush_dfa()?;
        if self.parts > 0 {
            self.parts = 0;
            self.ops(1)?;
        }
        if self.search_ops == 0 {
            self.ops(1)?;
        }
        Ok(())
    }
}

/// The two lazy DFAs of a pattern whose lazy DFA builds.
#[derive(Debug)]
struct Hybrid {
    fwd: DFA,
    rev: DFA,
}

/// One direction's facts the charges use.
#[derive(Debug, Clone)]
struct Dir {
    /// The work of a step over the direction's NFA.
    work: Work,
    /// Whether an empty match must be checked for splitting a codepoint.
    utf8_empty: bool,
    reverse: bool,
}

/// The engines a built-in function's pattern searches with: the lazy
/// DFAs, the PikeVM over the forward NFA, and the prefix prefilter.
#[derive(Debug)]
pub(crate) struct CountedRegex {
    pikevm: PikeVM,
    /// The one-pass DFA, for a pattern with an explicit capture group or
    /// a Unicode word boundary whose NFA is one-pass, as meta builds it.
    onepass: Option<regex_automata::dfa::onepass::DFA>,
    hybrid: Option<Hybrid>,
    pre: Option<Prefilter>,
    /// The parts of an operation each byte a prefilter scan reads is
    /// charged: 1 for up to three single bytes (memchr, memchr2, memchr3),
    /// and 1 + min(n, 32) / 2 for one literal of n bytes (memmem, which for
    /// a needle of up to 32 bytes compares the needle at each position its
    /// rare pair of bytes matches: a 32-byte needle over a haystack of its
    /// own bytes took 5 to 14 ns a byte).
    scan_units: usize,
    /// For an alternation of at least [`MIN_ALTERNATION_LITERALS`] plain
    /// literals, the Aho-Corasick searcher of its literals, which searches
    /// alone, as meta's `Pre` strategy does; the NFAs are then those of the
    /// empty pattern, which has the same groups.
    literals: Option<Prefilter>,
    /// The heap a PikeVM cache allocates and fills when it is created.
    pikevm_cache_bytes: usize,
    /// Work units of a one-pass step: 1, its explicit slots, and the
    /// look-around it may check.
    onepass_units: usize,
    fwd: Dir,
    rev: Dir,
    /// Whether the forward NFA can only match at the search's start.
    always_anchored: bool,
    /// Whether a forward start state is the same at every position, so a
    /// prefilter jump needn't compute it again.
    universal_start: bool,
}

/// The per-call search state of a [`CountedRegex`].
pub(crate) struct CountedCache {
    fwd: Option<Side>,
    rev: Option<Side>,
    /// Created at the PikeVM's first search, after it is charged: its slot
    /// tables are the capture search state.
    pikevm: Option<regex_automata::nfa::thompson::pikevm::Cache>,
    onepass: Option<regex_automata::dfa::onepass::Cache>,
}

/// One lazy DFA's search state: its cache, and what the search has
/// charged it for computing since the cache was last cleared.
struct Side {
    cache: DfaCache,
    starts: StartsSeen,
    computed: Computed,
}

impl Side {
    fn new(dfa: &DFA) -> Side {
        Side {
            cache: dfa.create_cache(),
            starts: StartsSeen::new(),
            computed: Computed::default(),
        }
    }
}

/// The start-state lookups a lazy-DFA cache has charged since it was
/// last cleared, by anchoring and look-behind byte (256 for none). The
/// cache computes a start state at most once per anchoring and
/// look-behind class between clears, so charging the first lookup of each
/// byte charges every computation.
#[derive(Debug)]
struct StartsSeen {
    seen: [u64; 9],
    clears: usize,
}

impl StartsSeen {
    fn new() -> StartsSeen {
        StartsSeen {
            seen: [0; 9],
            clears: 0,
        }
    }

    /// Whether this lookup is the first of its kind since the last clear,
    /// marking it seen.
    fn first(&mut self, clears: usize, anchored: bool, look_behind: Option<u8>) -> bool {
        if clears != self.clears {
            self.seen = [0; 9];
            self.clears = clears;
        }
        let i = usize::from(anchored) * 257 + look_behind.map_or(256, usize::from);
        let (word, bit) = (i / 64, 1u64 << (i % 64));
        let first = self.seen[word] & bit == 0;
        self.seen[word] |= bit;
        first
    }
}

/// The literals of `hir` when it is an alternation of at least
/// [`MIN_ALTERNATION_LITERALS`] plain literals with no look-around or
/// capture group, which meta searches with Aho-Corasick alone
/// (`meta/literal.rs`, `alternation_literals`; `meta/strategy.rs`,
/// `Pre::from_alternation_literals`).
fn alternation_literals(hir: &regex_syntax::hir::Hir) -> Option<Vec<Vec<u8>>> {
    use regex_syntax::hir::{HirKind, Literal};
    let props = hir.properties();
    if !props.look_set().is_empty()
        || props.explicit_captures_len() > 0
        || !props.is_alternation_literal()
    {
        return None;
    }
    let HirKind::Alternation(alts) = hir.kind() else {
        return None;
    };
    if alts.len() < MIN_ALTERNATION_LITERALS {
        return None;
    }
    alts.iter()
        .map(|alt| match alt.kind() {
            HirKind::Literal(Literal(bytes)) => Some(bytes.to_vec()),
            HirKind::Concat(subs) => subs
                .iter()
                .map(|e| match e.kind() {
                    HirKind::Literal(Literal(bytes)) => Some(bytes.to_vec()),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
                .map(|parts| parts.concat()),
            _ => None,
        })
        .collect()
}

/// The lazy-DFA configuration meta's `HybridEngine::new` gives each
/// direction for the regex crate's defaults, without the prefilter, which
/// the search loop runs itself, and without special start states.
fn dfa_config(kind: MatchKind, cache_capacity: usize) -> regex_automata::hybrid::dfa::Config {
    regex_automata::hybrid::dfa::Config::new()
        .match_kind(kind)
        .starts_for_each_pattern(true)
        .byte_classes(true)
        .unicode_word_boundary(true)
        .specialize_start_states(false)
        .cache_capacity(cache_capacity)
        .skip_cache_capacity_check(false)
        .minimum_cache_clear_count(Some(3))
        .minimum_bytes_per_state(Some(10))
}

/// The Thompson NFA configuration meta's `Config::to_thompson_config` gives
/// the forward NFA for the regex crate's defaults with the per-regex size
/// limit.
pub(crate) fn thompson_config() -> thompson::Config {
    thompson::Config::new()
        .utf8(true)
        .reverse(false)
        .nfa_size_limit(Some(crate::eval::evaluator::REGEX_SIZE_LIMIT))
        .shrink(false)
        .which_captures(WhichCaptures::All)
}

fn invalid(message: String) -> ExpressionError {
    ExpressionError::new(format!("Invalid regex: {message}"))
}

fn nfa_error(e: thompson::BuildError) -> ExpressionError {
    invalid(match e.size_limit() {
        Some(limit) => format!("Compiled regex exceeds size limit of {limit} bytes."),
        None => e.to_string(),
    })
}

impl CountedRegex {
    /// Build the engines for `compiled`, uncharged, as meta's `Builder`
    /// builds its core strategy: parse with UTF-8 syntax, then the forward
    /// NFA (every capture group), the reverse NFA (no captures),
    /// the PikeVM, both lazy DFAs (or neither, when one can't fit its
    /// cache), and, unless the pattern is anchored at the start, a
    /// prefilter of its optimized prefixes. Errors read as the regex
    /// crate's do.
    pub(crate) fn build(compiled: &str) -> Result<CountedRegex, ExpressionError> {
        Self::build_with_cache_capacity(compiled, LAZY_DFA_CACHE_CAPACITY)
    }

    /// [`Self::build`] with lazy-DFA caches of `cache_capacity` bytes.
    fn build_with_cache_capacity(
        compiled: &str,
        cache_capacity: usize,
    ) -> Result<CountedRegex, ExpressionError> {
        let hir = regex_automata::util::syntax::parse_with(
            compiled,
            &regex_automata::util::syntax::Config::new().utf8(true),
        )
        .map_err(|e| invalid(e.to_string()))?;
        let literals = alternation_literals(&hir)
            .and_then(|lits| Prefilter::new(MatchKind::LeftmostFirst, &lits));
        let hir = if literals.is_some() {
            regex_syntax::hir::Hir::empty()
        } else {
            hir
        };
        let nfa = thompson::Compiler::new()
            .configure(thompson_config())
            .build_from_hir(&hir)
            .map_err(nfa_error)?;
        let nfa_rev = thompson::Compiler::new()
            .configure(
                thompson_config()
                    .which_captures(WhichCaptures::None)
                    .reverse(true),
            )
            .build_from_hir(&hir)
            .map_err(nfa_error)?;
        let always_anchored = hir
            .properties()
            .look_set_prefix()
            .contains(regex_syntax::hir::Look::Start);
        // meta's prefix prefilter (`Prefilter::from_hir_prefix`), when it is
        // a memchr, memchr2, memchr3 or memmem: one literal, or up to three
        // single bytes. A prefilter over more literals (Teddy, a byte set,
        // Aho-Corasick) can check every literal at each position, so it is
        // not used, and the lazy DFA searches those bytes instead.
        let (pre, scan_units) = if always_anchored {
            (None, 1)
        } else {
            let mut prefixes = regex_syntax::hir::literal::Extractor::new()
                .kind(regex_syntax::hir::literal::ExtractKind::Prefix)
                .extract(&hir);
            prefixes.optimize_for_prefix_by_preference();
            match prefixes.literals() {
                Some([one]) => (
                    Prefilter::new(MatchKind::LeftmostFirst, &[one]),
                    if one.len() == 1 {
                        1
                    } else {
                        1 + one.len().min(32) / 2
                    },
                ),
                Some(lits) if lits.len() <= 3 && lits.iter().all(|l| l.len() == 1) => {
                    (Prefilter::new(MatchKind::LeftmostFirst, lits), 1)
                }
                _ => (None, 1),
            }
        };
        let props = hir.properties();
        let try_onepass =
            props.explicit_captures_len() > 0 || props.look_set().contains_word_unicode();
        drop(hir);
        let pikevm = PikeVM::new_from_nfa(nfa.clone()).map_err(|e| invalid(e.to_string()))?;
        // meta's `OnePassEngine::new`: a one-pass DFA only where it helps,
        // within the regex crate's default 1 MiB one-pass size limit; one
        // that fails to build is not used.
        let onepass = try_onepass
            .then(|| {
                regex_automata::dfa::onepass::Builder::new()
                    .configure(
                        regex_automata::dfa::onepass::Config::new()
                            .match_kind(MatchKind::LeftmostFirst)
                            .starts_for_each_pattern(true)
                            .byte_classes(true)
                            .size_limit(Some(ONEPASS_SIZE_LIMIT)),
                    )
                    .build_from_nfa(nfa.clone())
                    .ok()
            })
            .flatten();
        let pikevm_cache_bytes = super::cost::pikevm_search_state(&nfa).slot_table_bytes;
        let onepass_units = nfa
            .look_set_any()
            .iter()
            .fold(1usize, |n, look| n.saturating_add(look_units(look)))
            .saturating_add(nfa.group_info().explicit_slot_len());
        let fwd = Dir {
            work: Work::of(&nfa),
            utf8_empty: nfa.has_empty() && nfa.is_utf8(),
            reverse: false,
        };
        let rev = Dir {
            work: Work::of(&nfa_rev),
            utf8_empty: nfa_rev.has_empty() && nfa_rev.is_utf8(),
            reverse: true,
        };
        let universal_start = nfa.look_set_prefix_any().is_empty();
        let hybrid = DFA::builder()
            .configure(dfa_config(MatchKind::LeftmostFirst, cache_capacity))
            .build_from_nfa(nfa)
            .ok()
            .and_then(|fwd| {
                DFA::builder()
                    .configure(dfa_config(MatchKind::All, cache_capacity))
                    .build_from_nfa(nfa_rev)
                    .ok()
                    .map(|rev| Hybrid { fwd, rev })
            });
        Ok(CountedRegex {
            fwd,
            rev,
            pikevm,
            onepass,
            hybrid,
            pre,
            scan_units,
            literals,
            pikevm_cache_bytes,
            onepass_units,
            always_anchored,
            universal_start,
        })
    }

    /// The forward NFA, which the PikeVM searches.
    pub(crate) fn nfa(&self) -> &NFA {
        self.pikevm.get_nfa()
    }

    /// A new search state. Its lazy-DFA caches start empty.
    pub(crate) fn create_cache(&self) -> CountedCache {
        CountedCache {
            fwd: self.hybrid.as_ref().map(|h| Side::new(&h.fwd)),
            rev: self.hybrid.as_ref().map(|h| Side::new(&h.rev)),
            pikevm: None,
            onepass: None,
        }
    }

    /// Captures for every group of the pattern.
    pub(crate) fn create_captures(&self) -> Captures {
        Captures::all(self.nfa().group_info().clone())
    }

    /// One search of `input`, charged to `meter` as it runs, as meta's
    /// `Core::search` (with `caps`, `Core::search_slots`): the lazy DFA's
    /// match, then for a pattern with an explicit capture group, the
    /// one-pass DFA (when built) or the PikeVM anchored on the match's span.
    /// If the lazy DFA quits or gives up, or didn't build, the one-pass DFA
    /// (for an anchored search, when built) or the PikeVM searches the
    /// whole input instead.
    ///
    /// `slot_copies_per_byte` is the search cost's (see
    /// [`super::RegexSearchCost`]): the PikeVM is charged it per position
    /// beside [`PIKEVM_UNITS_PER_OP`].
    pub(crate) fn search(
        &self,
        meter: &mut Meter<'_>,
        cache: &mut CountedCache,
        input: &Input<'_>,
        caps: Option<&mut Captures>,
        slot_copies_per_byte: usize,
    ) -> Result<Option<Match>, ExpressionError> {
        if let Some(literals) = &self.literals {
            meter.begin();
            return self.literal_search(literals, meter, input, caps);
        }
        match &self.hybrid {
            Some(h) => self.search_with(
                &h.fwd,
                &h.rev,
                meter,
                cache,
                input,
                caps,
                slot_copies_per_byte,
            ),
            None => {
                meter.begin();
                self.pikevm_search(meter, cache, input, caps, slot_copies_per_byte)
            }
        }
    }

    /// [`Self::search`] with `fwd` and `rev` for the lazy DFAs' calls.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn search_with<F: Lazy, R: Lazy>(
        &self,
        fwd: &F,
        rev: &R,
        meter: &mut Meter<'_>,
        cache: &mut CountedCache,
        input: &Input<'_>,
        caps: Option<&mut Captures>,
        slot_copies_per_byte: usize,
    ) -> Result<Option<Match>, ExpressionError> {
        meter.begin();
        let found = match self.find(fwd, rev, meter, cache, input) {
            Ok(found) => found,
            Err(Stop::Error(e)) => return Err(e),
            Err(Stop::Fallback) => {
                return self.pikevm_search(meter, cache, input, caps, slot_copies_per_byte)
            }
        };
        let explicit = self.nfa().group_info().explicit_slot_len() > 0;
        match (found, caps) {
            (Some(m), Some(caps)) if explicit => {
                // `Core::search_slots`: the groups, found anchored on the
                // match's span.
                let span = input
                    .clone()
                    .span(m.range())
                    .anchored(Anchored::Pattern(m.pattern()));
                if self
                    .slots_nofail(meter, cache, &span, caps, slot_copies_per_byte)?
                    .is_none()
                {
                    return Err(ExpressionError::new(
                        "Regex search failed: the capture search found no match in the match's span",
                    ));
                }
                meter.end().map_err(stop_error)?;
                Ok(caps.get_match())
            }
            (found, caps) => {
                if let Some(caps) = caps {
                    // `Core::search_slots` without explicit groups: the
                    // match's own two slots.
                    caps.set_pattern(None);
                    if let Some(m) = found {
                        let slots = caps.slots_mut();
                        slots[0] = NonMaxUsize::new(m.start());
                        slots[1] = NonMaxUsize::new(m.end());
                        caps.set_pattern(Some(m.pattern()));
                    }
                }
                meter.end().map_err(stop_error)?;
                Ok(found)
            }
        }
    }

    /// meta's `search_slots_nofail`: the one-pass DFA when it is built and
    /// the search is anchored, and otherwise the PikeVM, over `input`, each
    /// charged before it runs: `len` + 1 positions × (1 + the explicit
    /// slots) / [`ONEPASS_UNITS_PER_OP`] for the one-pass DFA, or the
    /// NFA's units / [`PIKEVM_UNITS_PER_OP`] and the slot copies for the
    /// PikeVM. Sets `caps` and returns its pattern.
    fn slots_nofail(
        &self,
        meter: &mut Meter<'_>,
        cache: &mut CountedCache,
        input: &Input<'_>,
        caps: &mut Captures,
        slot_copies_per_byte: usize,
    ) -> Result<Option<PatternID>, ExpressionError> {
        meter.flush_dfa().map_err(stop_error)?;
        let len = input.end().saturating_sub(input.start());
        let positions = len.saturating_add(1);
        meter.tally.slot_searches += 1;
        meter.tally.slot_positions = meter.tally.slot_positions.saturating_add(positions);
        let anchored = input.get_anchored().is_anchored() || self.always_anchored;
        caps.set_pattern(None);
        let pid = match (&self.onepass, anchored) {
            (Some(onepass), true) => {
                meter
                    .ops(ops_for(positions, self.onepass_units, ONEPASS_UNITS_PER_OP))
                    .map_err(stop_error)?;
                let cache = cache.onepass.get_or_insert_with(|| onepass.create_cache());
                onepass
                    .try_search_slots(cache, input, caps.slots_mut())
                    .map_err(|e| ExpressionError::new(format!("Regex search failed: {e}")))?
            }
            _ => {
                let copies = super::RegexSearchCost {
                    slot_table_bytes: 0,
                    slot_copies_per_byte,
                }
                .ops(len);
                // Slot tables past the CPU's cache copy from memory.
                let copies = if self.pikevm_cache_bytes > LARGE_SLOT_TABLE_BYTES {
                    copies.saturating_mul(LARGE_SLOT_TABLE_COPY_FACTOR)
                } else {
                    copies
                };
                meter
                    .ops(
                        self.fwd
                            .work
                            .pikevm(input)
                            .div_ceil(PIKEVM_UNITS_PER_OP)
                            .saturating_add(copies),
                    )
                    .map_err(stop_error)?;
                if cache.pikevm.is_none() {
                    // Creating the cache fills its slot tables.
                    meter
                        .ops(self.pikevm_cache_bytes.div_ceil(SCAN_BYTES_PER_OP))
                        .map_err(stop_error)?;
                }
                let pikevm = cache
                    .pikevm
                    .get_or_insert_with(|| self.pikevm.create_cache());
                self.pikevm.search_slots(pikevm, input, caps.slots_mut())
            }
        };
        caps.set_pattern(pid);
        Ok(pid)
    }

    /// meta's `Pre` strategy for an alternation of literals: Aho-Corasick's
    /// leftmost-first match (anchored at the start for an anchored search),
    /// charged [`LITERAL_SCAN_PARTS`] per byte from the search's start to
    /// the match's end plus the longest literal, or to the input's end,
    /// and the call's [`PREFILTER_CALL_BYTES`], after it runs.
    fn literal_search(
        &self,
        literals: &Prefilter,
        meter: &mut Meter<'_>,
        input: &Input<'_>,
        caps: Option<&mut Captures>,
    ) -> Result<Option<Match>, ExpressionError> {
        let found = if input.is_done() {
            None
        } else if input.get_anchored().is_anchored() {
            literals.prefix(input.haystack(), input.get_span())
        } else {
            literals.find(input.haystack(), input.get_span())
        };
        let read = found
            .map_or(input.end(), |span| {
                span.end
                    .saturating_add(literals.max_needle_len())
                    .min(input.end())
            })
            .saturating_sub(input.start());
        meter
            .scan_bytes(
                read.saturating_mul(LITERAL_SCAN_PARTS)
                    .saturating_add(PREFILTER_CALL_BYTES),
            )
            .map_err(stop_error)?;
        let found = found.map(|span| Match::new(PatternID::ZERO, span.start..span.end));
        if let Some(caps) = caps {
            caps.set_pattern(None);
            if let Some(m) = found {
                let slots = caps.slots_mut();
                slots[0] = NonMaxUsize::new(m.start());
                slots[1] = NonMaxUsize::new(m.end());
                caps.set_pattern(Some(m.pattern()));
            }
        }
        meter.end().map_err(stop_error)?;
        Ok(found)
    }

    /// meta's `search_nofail`: [`Self::slots_nofail`] over the whole input,
    /// with every slot.
    fn pikevm_search(
        &self,
        meter: &mut Meter<'_>,
        cache: &mut CountedCache,
        input: &Input<'_>,
        caps: Option<&mut Captures>,
        slot_copies_per_byte: usize,
    ) -> Result<Option<Match>, ExpressionError> {
        let mut own;
        let caps = match caps {
            Some(caps) => caps,
            None => {
                own = self.create_captures();
                &mut own
            }
        };
        self.slots_nofail(meter, cache, input, caps, slot_copies_per_byte)?;
        meter.end().map_err(stop_error)?;
        Ok(caps.get_match())
    }

    /// `hybrid::regex::Regex::try_search`: the leftmost-first match.
    fn find<F: Lazy, R: Lazy>(
        &self,
        fwd: &F,
        rev: &R,
        meter: &mut Meter<'_>,
        cache: &mut CountedCache,
        input: &Input<'_>,
    ) -> Result<Option<Match>, Stop> {
        let (Some(fside), Some(rside)) = (cache.fwd.as_mut(), cache.rev.as_mut()) else {
            return Err(Stop::Fallback);
        };
        let Some(end) = self.try_search_fwd(fwd, fside, input, meter)? else {
            return Ok(None);
        };
        let pid = PatternID::ZERO;
        if input.start() == end {
            return Ok(Some(Match::new(pid, end..end)));
        }
        if self.always_anchored || input.get_anchored().is_anchored() {
            return Ok(Some(Match::new(pid, input.start()..end)));
        }
        let revsearch = input
            .clone()
            .span(input.start()..end)
            .anchored(Anchored::Yes)
            .earliest(false);
        match self.try_search_rev(rev, rside, &revsearch, meter)? {
            Some(start) => Ok(Some(Match::new(pid, start..end))),
            // meta panics here ("reverse search must match if forward
            // search does"); report it instead.
            None => Err(Stop::Error(ExpressionError::new(
                "Regex search failed: the reverse search found no match",
            ))),
        }
    }

    /// `DFA::try_search_fwd`: the match's end, with an empty match that
    /// splits a codepoint skipped (`skip_splits_fwd`).
    fn try_search_fwd<L: Lazy>(
        &self,
        l: &L,
        side: &mut Side,
        input: &Input<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Option<usize>, Stop> {
        let Some(mut end) = self.find_fwd(l, side, input, meter)? else {
            return Ok(None);
        };
        if !self.fwd.utf8_empty {
            return Ok(Some(end));
        }
        if input.get_anchored().is_anchored() {
            return Ok(input.is_char_boundary(end).then_some(end));
        }
        let mut input = input.clone();
        while !input.is_char_boundary(end) {
            input.set_start(input.start().saturating_add(1));
            match self.find_fwd(l, side, &input, meter)? {
                None => return Ok(None),
                Some(e) => end = e,
            }
        }
        Ok(Some(end))
    }

    /// `DFA::try_search_rev`: the match's start, with an empty match that
    /// splits a codepoint skipped (`skip_splits_rev`). The reverse search
    /// is always anchored, so a split is just rejected.
    fn try_search_rev<L: Lazy>(
        &self,
        l: &L,
        side: &mut Side,
        input: &Input<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Option<usize>, Stop> {
        let Some(start) = self.find_rev(l, side, input, meter)? else {
            return Ok(None);
        };
        if self.rev.utf8_empty && !input.is_char_boundary(start) {
            return Ok(None);
        }
        Ok(Some(start))
    }

    /// A start state, charged a closure when its anchoring and look-behind
    /// byte are the first of their kind since the cache was last cleared.
    fn start<L: Lazy>(
        &self,
        l: &L,
        side: &mut Side,
        dir: &Dir,
        input: &Input<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<LazyStateID, Stop> {
        let look_behind = if dir.reverse {
            input.haystack().get(input.end()).copied()
        } else {
            input.start().checked_sub(1).map(|i| input.haystack()[i])
        };
        let anchored = input.get_anchored().is_anchored();
        let clears = side.cache.clear_count();
        if side.starts.first(clears, anchored, look_behind) {
            meter.closures(Closure::Start, 1, dir.work.eoi())?;
        }
        let sid = l
            .start(&mut side.cache, input, dir.reverse)
            .ok_or(Stop::Fallback)?;
        if side.cache.clear_count() != clears {
            // The lookup cleared the cache to add the state it computed
            // (`cache_start_one`, `add_state`): the clear is charged, and the
            // lookup is recorded under the new clear count.
            meter.clear()?;
            side.starts
                .first(side.cache.clear_count(), anchored, look_behind);
        }
        Ok(sid)
    }

    /// A transition `next_state_untagged` can't read: from a tagged state
    /// (a match state), or on the end of input. It is charged a closure
    /// the first time the search makes the cache compute it since the
    /// cache was last cleared, and then computed (`next_state` or
    /// `next_eoi_state`), with a clear charged if the computation cleared
    /// the cache.
    fn tagged<L: Lazy>(
        &self,
        l: &L,
        side: &mut Side,
        dir: &Dir,
        sid: LazyStateID,
        byte: Option<u8>,
        meter: &mut Meter<'_>,
    ) -> Result<LazyStateID, Stop> {
        let class = match byte {
            Some(b) => usize::from(l.dfa().byte_classes().get(b)),
            None => l.dfa().byte_classes().eoi().as_usize(),
        };
        let clears = side.cache.clear_count();
        if side.computed.first(clears, sid, class) {
            let work = byte.map_or(dir.work.eoi(), |b| dir.work.at(b));
            meter.closures(Closure::Tagged, 1, work)?;
        }
        let next = self.compute(l, side, sid, byte, meter);
        if next.is_err() {
            side.computed.forget(clears, sid, class);
        }
        next
    }

    /// The transition on `byte` (`None` for the end of input) from `sid`,
    /// which the caller has charged; a clear the computation causes is
    /// charged here.
    fn compute<L: Lazy>(
        &self,
        l: &L,
        side: &mut Side,
        sid: LazyStateID,
        byte: Option<u8>,
        meter: &mut Meter<'_>,
    ) -> Result<LazyStateID, Stop> {
        let clears = side.cache.clear_count();
        let next = match byte {
            Some(b) => l.next(&mut side.cache, sid, b),
            None => l.next_eoi(&mut side.cache, sid),
        }
        .ok_or(Stop::Fallback)?;
        if side.cache.clear_count() != clears {
            meter.clear()?;
        }
        Ok(next)
    }

    /// One byte from `sid`, charged: the byte, and a closure when the
    /// cache must compute the transition. With `at`, a transition the
    /// cache computes is reported to its search progress first, as the
    /// search loops do (the end-of-input steps don't).
    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn step<L: Lazy>(
        &self,
        l: &L,
        side: &mut Side,
        dir: &Dir,
        sid: LazyStateID,
        byte: u8,
        at: Option<usize>,
        meter: &mut Meter<'_>,
    ) -> Result<LazyStateID, Stop> {
        if sid.is_tagged() {
            meter.tagged_byte()?;
            if let Some(at) = at {
                side.cache.search_update(at);
            }
            return self.tagged(l, side, dir, sid, Some(byte), meter);
        }
        meter.dfa_byte()?;
        let next = l.next_untagged(&side.cache, sid, byte);
        if !next.is_unknown() {
            return Ok(next);
        }
        meter.closures(Closure::Transition, 1, dir.work.at(byte))?;
        if let Some(at) = at {
            side.cache.search_update(at);
        }
        self.compute(l, side, sid, Some(byte), meter)
    }

    /// `find_fwd_imp`: the leftmost-first match's end, or `None`.
    fn find_fwd<L: Lazy>(
        &self,
        l: &L,
        side: &mut Side,
        input: &Input<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Option<usize>, Stop> {
        if input.is_done() {
            return Ok(None);
        }
        let dir = &self.fwd;
        let pre = if input.get_anchored().is_anchored() {
            None
        } else {
            self.pre.as_ref()
        };
        let hay = input.haystack();
        let end = input.end();
        let mut mat = None;
        let mut sid = self.start(l, side, dir, input, meter)?;
        let mut at = input.start();
        if let Some(pre) = pre {
            match self.prefilter(pre, input, at, meter)? {
                None => return Ok(mat),
                Some(start) => {
                    at = start;
                    if !self.universal_start {
                        sid = self.restart(l, side, input, at, meter)?;
                    }
                }
            }
        }
        // The state a prefilter jump is made from: the search's start
        // state, or the state the last jump restarted in, while the cache
        // hasn't been cleared since. A clear drops every state, so the ID
        // can name another state after it, and no jump is made until the
        // next restart.
        let mut start_sid = pre.map(|_| (sid, side.cache.clear_count()));
        side.cache.search_start(at);
        while at < end {
            if sid.is_tagged() {
                sid = self.step(l, side, dir, sid, hay[at], Some(at), meter)?;
            } else {
                // A run of known transitions between untagged states, at
                // most `DFA_BYTES_PER_OP` bytes, charged when it ends. It
                // ends early at a tagged or unknown state, and, with a
                // prefilter, back at the state a jump starts from.
                let first = at;
                let last = (end - 1).min(at + (DFA_BYTES_PER_OP - 1));
                let jump_from = start_sid.map(|(sid, _)| sid);
                loop {
                    let next = l.next_untagged(&side.cache, sid, hay[at]);
                    if next.is_tagged() {
                        meter.dfa_bytes(at - first + 1)?;
                        if next.is_unknown() {
                            meter.closures(Closure::Transition, 1, dir.work.at(hay[at]))?;
                            side.cache.search_update(at);
                            sid = self.compute(l, side, sid, Some(hay[at]), meter)?;
                        } else {
                            sid = next;
                        }
                        break;
                    }
                    sid = next;
                    if at == last || jump_from == Some(sid) {
                        meter.dfa_bytes(at - first + 1)?;
                        break;
                    }
                    at += 1;
                }
            }
            if start_sid.is_some_and(|(_, clears)| clears != side.cache.clear_count()) {
                start_sid = None;
            }
            if sid.is_tagged() {
                if sid.is_match() {
                    mat = Some(at);
                } else if sid.is_dead() {
                    side.cache.search_finish(at);
                    return Ok(mat);
                } else if sid.is_quit() {
                    side.cache.search_finish(at);
                    return Err(Stop::Fallback);
                }
            } else if let (Some(pre), true, None) =
                (pre, start_sid.is_some_and(|(start, _)| start == sid), mat)
            {
                // A prefilter finds where a new match can start; once a
                // match is pending, the DFA may still be resolving its
                // priority, so it doesn't skip then.
                match self.prefilter(pre, input, at, meter)? {
                    None => {
                        side.cache.search_finish(end);
                        return Ok(mat);
                    }
                    Some(start) if start > at => {
                        at = start;
                        if !self.universal_start {
                            sid = self.restart(l, side, input, at, meter)?;
                        }
                        start_sid = Some((sid, side.cache.clear_count()));
                        continue;
                    }
                    Some(_) => {}
                }
            }
            at += 1;
        }
        // `eoi_fwd`: the byte after the span, or the end of input.
        match hay.get(end) {
            Some(&b) => {
                sid = self.step(l, side, dir, sid, b, None, meter)?;
                if sid.is_match() {
                    mat = Some(end);
                } else if sid.is_quit() {
                    return Err(Stop::Fallback);
                }
            }
            None => {
                sid = self.tagged(l, side, dir, sid, None, meter)?;
                if sid.is_match() {
                    mat = Some(hay.len());
                }
            }
        }
        side.cache.search_finish(end);
        Ok(mat)
    }

    /// A prefilter scan from `at` to the input's end, charged for the bytes
    /// it skips and the longest literal it may check at its candidate.
    /// Returns the candidate's start.
    fn prefilter(
        &self,
        pre: &Prefilter,
        input: &Input<'_>,
        at: usize,
        meter: &mut Meter<'_>,
    ) -> Result<Option<usize>, Stop> {
        let found = pre.find(input.haystack(), Span::from(at..input.end()));
        let read = match found {
            None => input.end() - at,
            Some(span) => (span.start - at).saturating_add(pre.max_needle_len()),
        };
        meter.scan_bytes(
            read.saturating_mul(self.scan_units)
                .saturating_add(PREFILTER_CALL_BYTES),
        )?;
        Ok(found.map(|span| span.start))
    }

    /// `prefilter_restart`: the start state at `at`.
    fn restart<L: Lazy>(
        &self,
        l: &L,
        side: &mut Side,
        input: &Input<'_>,
        at: usize,
        meter: &mut Meter<'_>,
    ) -> Result<LazyStateID, Stop> {
        let mut input = input.clone();
        input.set_start(at);
        self.start(l, side, &self.fwd, &input, meter)
    }

    /// `find_rev_imp`: the start of the match ending at the input's end,
    /// which the search is anchored at.
    fn find_rev<L: Lazy>(
        &self,
        l: &L,
        side: &mut Side,
        input: &Input<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Option<usize>, Stop> {
        if input.is_done() {
            return Ok(None);
        }
        let dir = &self.rev;
        let hay = input.haystack();
        let mut mat = None;
        let mut sid = self.start(l, side, dir, input, meter)?;
        if input.start() < input.end() {
            let mut at = input.end() - 1;
            side.cache.search_start(at);
            loop {
                sid = self.step(l, side, dir, sid, hay[at], Some(at), meter)?;
                if sid.is_tagged() {
                    if sid.is_match() {
                        mat = Some(at + 1);
                    } else if sid.is_dead() {
                        side.cache.search_finish(at);
                        return Ok(mat);
                    } else if sid.is_quit() {
                        side.cache.search_finish(at);
                        return Err(Stop::Fallback);
                    }
                }
                if at == input.start() {
                    break;
                }
                at -= 1;
            }
            side.cache.search_finish(input.start());
        }
        // `eoi_rev`: the byte before the span, or the start of input.
        match input.start().checked_sub(1) {
            Some(before) => {
                sid = self.step(l, side, dir, sid, hay[before], None, meter)?;
                if sid.is_match() {
                    mat = Some(input.start());
                } else if sid.is_quit() {
                    return Err(Stop::Fallback);
                }
            }
            None => {
                sid = self.tagged(l, side, dir, sid, None, meter)?;
                if sid.is_match() {
                    mat = Some(0);
                }
            }
        }
        Ok(mat)
    }
}

/// ⌈`positions` × `units` / `per_op`⌉, computed in 128 bits, saturating.
fn ops_for(positions: usize, units: usize, per_op: usize) -> usize {
    let wide = |n: usize| u128::try_from(n).unwrap_or(u128::MAX);
    usize::try_from(
        wide(positions)
            .saturating_mul(wide(units))
            .div_ceil(wide(per_op).max(1)),
    )
    .unwrap_or(usize::MAX)
}

fn stop_error(stop: Stop) -> ExpressionError {
    match stop {
        Stop::Error(e) => e,
        Stop::Fallback => ExpressionError::new("Regex search failed: the PikeVM fell back"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashSet;

    /// The meta regex the regex crate's `RegexBuilder` builds for a pattern
    /// string, with the per-regex size limit and without the bounded
    /// backtracker: what the counted search must agree with.
    fn meta(pattern: &str) -> Option<regex_automata::meta::Regex> {
        regex_automata::meta::Builder::new()
            .configure(
                regex_automata::meta::Config::new()
                    .nfa_size_limit(Some(crate::eval::evaluator::REGEX_SIZE_LIMIT))
                    .hybrid_cache_capacity(LAZY_DFA_CACHE_CAPACITY)
                    .match_kind(MatchKind::LeftmostFirst)
                    .utf8_empty(true)
                    .backtrack(false),
            )
            .syntax(regex_automata::util::syntax::Config::new().utf8(true))
            .build(pattern)
            .ok()
    }

    /// A context that charges nothing and records the operations.
    #[derive(Default)]
    struct Free {
        ops: usize,
        limit: Option<usize>,
    }
    impl EvalContext for Free {
        fn path_format(&self) -> crate::path_mapping::PathFormat {
            crate::path_mapping::PathFormat::Posix
        }
        fn count_op(&mut self) -> Result<(), ExpressionError> {
            self.count_ops(1)
        }
        fn count_ops(&mut self, n: usize) -> Result<(), ExpressionError> {
            self.ops += n;
            match self.limit {
                Some(limit) if self.ops > limit => Err(ExpressionError::new("over")),
                _ => Ok(()),
            }
        }
        fn count_string_ops(&mut self, len: usize) -> Result<(), ExpressionError> {
            self.count_ops(len.div_ceil(256))
        }
        fn check_memory(&self, _bytes: usize) -> Result<(), ExpressionError> {
            Ok(())
        }
    }

    /// The slots of a search: the match's span and every group's.
    type Found = Option<Vec<Option<usize>>>;

    fn slots(caps: &Captures) -> Found {
        caps.is_match().then(|| {
            (0..caps.group_len())
                .flat_map(|g| {
                    let span = caps.get_group(g);
                    [span.map(|s| s.start), span.map(|s| s.end)]
                })
                .collect()
        })
    }

    fn counted_search(
        re: &CountedRegex,
        cache: &mut CountedCache,
        input: &Input<'_>,
        captures: bool,
    ) -> Found {
        let mut ctx = Free::default();
        let mut meter = Meter::new(&mut ctx);
        let mut caps = re.create_captures();
        let copies = super::super::regex_search_cost(re.nfa()).slot_copies_per_byte;
        if captures {
            re.search(&mut meter, cache, input, Some(&mut caps), copies)
                .unwrap();
            slots(&caps)
        } else {
            re.search(&mut meter, cache, input, None, copies)
                .unwrap()
                .map(|m| vec![Some(m.start()), Some(m.end())])
        }
    }

    fn meta_search(
        re: &regex_automata::meta::Regex,
        cache: &mut regex_automata::meta::Cache,
        input: &Input<'_>,
        captures: bool,
    ) -> Found {
        if captures {
            let mut caps = re.create_captures();
            re.search_captures_with(cache, input, &mut caps);
            slots(&caps)
        } else {
            re.search_with(cache, input)
                .map(|m| vec![Some(m.start()), Some(m.end())])
        }
    }

    /// Patterns for the differential test: atoms over ASCII and
    /// multi-byte characters, anchors and word boundaries, empty and
    /// optional pieces, captures, alternations and literal prefixes the
    /// prefilter jumps to.
    fn patterns() -> Vec<String> {
        let atoms = [
            "a",
            "b",
            "é",
            "☃",
            "ab",
            "[ab]",
            "[^a]",
            ".",
            r"\w",
            r"\W",
            r"\d",
            r"\s",
            "a*",
            "a+?",
            "b?",
            "(?:)",
            "^",
            "$",
            "(?m:^)",
            "(?m:$)",
            r"\b",
            r"\B",
            r"(?-u:\b)",
            "(a)",
            "(a|)",
            "(?:a|ab)",
            "(b*)",
            "é*",
            "(☃|a)",
            "x",
            "foo",
            "(?i:A)",
        ];
        let mut state = 0x504_u64;
        let mut next = |n: usize| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            usize::try_from(state >> 33).unwrap() % n
        };
        let mut out: Vec<String> = atoms.iter().map(|a| a.to_string()).collect();
        for _ in 0..400 {
            let pieces = 1 + next(4);
            let mut p = String::new();
            for _ in 0..pieces {
                let atom = atoms[next(atoms.len())];
                match next(6) {
                    0 => p.push_str(&format!("(?:{atom})*")),
                    1 => p.push_str(&format!("({atom})")),
                    2 => p.push_str(&format!("{atom}|")),
                    _ => p.push_str(atom),
                }
            }
            out.push(p);
        }
        // Literal prefixes, so the prefilter jumps and restarts.
        out.extend(
            [
                "foo|bar",
                r"\bfoo",
                "(?m)^foo",
                "fo+o",
                "(foo)(o*)",
                "a[bc]d|abd",
                r"foo\b|fo",
                "é|☃",
                "(?:foo|f)o",
            ]
            .map(String::from),
        );
        out
    }

    fn haystacks() -> Vec<String> {
        let mut out = vec![String::new()];
        let pieces = ["a", "b", "é", "☃", " ", "\n", "foo", "fo", "x"];
        let mut state = 0x644_u64;
        let mut next = |n: usize| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            usize::try_from(state >> 33).unwrap() % n
        };
        for _ in 0..60 {
            out.push(
                (0..1 + next(8))
                    .map(|_| pieces[next(pieces.len())])
                    .collect(),
            );
        }
        out
    }

    /// Every search the counted engine runs agrees with meta's: from every
    /// start position (including inside a codepoint, as an iteration after
    /// an empty match can start), to every end, anchored and not, with and
    /// without captures, and as `re_match` compiles it (`^(?:P)`).
    #[test]
    fn counted_search_agrees_with_meta() {
        let hays = haystacks();
        let mut compared = 0usize;
        for (i, p) in patterns().into_iter().enumerate() {
            for pattern in [p.clone(), format!("^(?:{p})")] {
                let (Some(m), Ok(mut c)) = (meta(&pattern), CountedRegex::build(&pattern)) else {
                    assert!(
                        meta(&pattern).is_none() && CountedRegex::build(&pattern).is_err(),
                        "{pattern:?} builds in only one engine"
                    );
                    continue;
                };
                // Every fourth pattern searches without its lazy DFA, as
                // when the DFA can't fit its cache: every search falls back.
                if i % 4 == 3 {
                    c.hybrid = None;
                }
                let mut mcache = m.create_cache();
                let mut ccache = c.create_cache();
                for hay in &hays {
                    for start in 0..=hay.len() {
                        for end in [hay.len(), (start + 2).min(hay.len()), start] {
                            for anchored in [Anchored::No, Anchored::Yes] {
                                let input = Input::new(hay).span(start..end).anchored(anchored);
                                for captures in [false, true] {
                                    assert_eq!(
                                        counted_search(&c, &mut ccache, &input, captures),
                                        meta_search(&m, &mut mcache, &input, captures),
                                        "{pattern:?} on {hay:?} at {start}..{end} \
                                         {anchored:?} captures {captures}"
                                    );
                                    compared += 1;
                                }
                            }
                        }
                    }
                    // The iterations the built-in functions run.
                    for captures in [false, true] {
                        let mut ours = regex_automata::util::iter::Searcher::new(Input::new(hay));
                        let mut theirs = regex_automata::util::iter::Searcher::new(Input::new(hay));
                        loop {
                            let a = ours.advance(|i| {
                                Ok(found_match(counted_search(&c, &mut ccache, i, captures)))
                            });
                            let b = theirs.advance(|i| {
                                Ok(found_match(meta_search(&m, &mut mcache, i, captures)))
                            });
                            assert_eq!(a, b, "{pattern:?} iterating {hay:?}");
                            if a.is_none() {
                                break;
                            }
                        }
                    }
                }
            }
        }
        assert!(compared > 1_000_000, "{compared} searches compared");
    }

    /// Runs every search of an iteration of `pattern` over `hay` with one
    /// cache, with captures, returning the tally, the operations, and the
    /// error a limit of `limit` operations gave.
    fn tally_of(
        re: &CountedRegex,
        hay: &str,
        captures: bool,
        limit: Option<usize>,
    ) -> (Tally, usize, Option<String>) {
        let mut ctx = Free { ops: 0, limit };
        let mut meter = Meter::new(&mut ctx);
        let mut cache = re.create_cache();
        let mut caps = re.create_captures();
        let copies = super::super::regex_search_cost(re.nfa()).slot_copies_per_byte;
        let mut error = None;
        let mut it = regex_automata::util::iter::Searcher::new(Input::new(hay));
        while it
            .advance(|input| {
                let caps = captures.then_some(&mut caps);
                match re.search(&mut meter, &mut cache, input, caps, copies) {
                    Ok(m) => Ok(m),
                    Err(e) => {
                        error = Some(e.to_string());
                        Ok(None)
                    }
                }
            })
            .is_some()
        {}
        let tally = meter.tally;
        (tally, ctx.ops, error)
    }

    fn tally(pattern: &str, hay: &str) -> Tally {
        tally_of(&CountedRegex::build(pattern).unwrap(), hay, true, None).0
    }

    /// The tally of an iteration of `pattern` over `hay`, without captures,
    /// with what the counting wrappers saw: the lazy DFAs' bytes stepped,
    /// transitions from untagged states, transitions from tagged states and
    /// on the end of input, and start states.
    fn counted(pattern: &str, hay: &str) -> (Tally, [usize; 4]) {
        let re = CountedRegex::build(pattern).unwrap();
        let h = re.hybrid.as_ref().unwrap();
        let fwd = Counting {
            dfa: &h.fwd,
            done: RefCell::default(),
        };
        let rev = Counting {
            dfa: &h.rev,
            done: RefCell::default(),
        };
        let mut ctx = Free::default();
        let mut meter = Meter::new(&mut ctx);
        let mut cache = re.create_cache();
        let mut it = regex_automata::util::iter::Searcher::new(Input::new(hay));
        while it
            .advance(|i| {
                Ok(re
                    .search_with(&fwd, &rev, &mut meter, &mut cache, i, None, 0)
                    .unwrap())
            })
            .is_some()
        {}
        let (f, r) = (fwd.done.borrow(), rev.done.borrow());
        (
            meter.tally,
            [
                f.bytes + r.bytes,
                f.transitions + r.transitions,
                f.from_match + r.from_match,
                f.starts + r.starts,
            ],
        )
    }

    /// The charged counts in the order [`counted`] gives the work.
    fn charged(t: &Tally) -> [usize; 4] {
        [t.dfa_bytes, t.transitions, t.tagged, t.starts]
    }

    #[test]
    fn bytes_are_charged_as_the_dfa_steps_them() {
        // `[ab]*[cd]*e` over 1,000 `a`s: one search steps every byte and
        // fails at the end of input. It computes the start state, the
        // transition on `a` from it and from the state after it, and the
        // end of input; each charged one closure.
        let hay = "a".repeat(1000);
        let (t, done) = counted("[ab]*[cd]*e", &hay);
        assert_eq!(charged(&t), done);
        assert_eq!(done, [1000, 2, 1, 1]);
        // 1,000 bytes are 15 operations and 40 bytes, so 16 with the rest;
        // the prefilter scan reads nothing, the candidate being at 0; and
        // each closure is 2 + its work / 8.
        let re = CountedRegex::build("[ab]*[cd]*e").unwrap();
        let work = Work::of(re.nfa());
        let closure = |w| closure_ops(w);
        assert_eq!(
            t.ops,
            16 + 2 * closure(work.at(b'a')) + closure(work.eoi()) + closure(work.eoi())
        );
        // A match's reverse search steps its bytes back to its start, and
        // the byte before it.
        let (t, done) = counted("[ab]+c", &format!("x{}c", "a".repeat(100)));
        assert_eq!(charged(&t), done);
        // The prefilter skips the `x`; the forward search steps the 101
        // bytes to the end, the reverse one them and the `x` before them.
        assert_eq!(t.dfa_bytes, 101 + 102, "{t:?}");
        // A search the budget stops stops within an operation of it.
        let re = CountedRegex::build("[ab]*[cd]*e").unwrap();
        let (_, ops, error) = tally_of(&re, &"a".repeat(1_000_000), false, Some(1000));
        assert_eq!(error.as_deref(), Some("over"));
        assert_eq!(ops, 1001);
    }

    #[test]
    fn charges_match_the_work_on_small_inputs() {
        // On these, every transition computed is charged once, and nothing
        // else: the counting wrappers see exactly what is charged.
        for (pattern, hay) in [
            ("a+", "aaaa"),
            ("a+", "baab"),
            ("(?:ab|a)+", "ababab"),
            ("é+", "éé☃é"),
            ("[a-c]{2}", "ab-ab+ab-ab"),
            ("a|", "aba"),
        ] {
            let (t, done) = counted(pattern, hay);
            let [bytes, transitions, tagged, starts] = done;
            assert_eq!(
                [t.dfa_bytes, t.transitions, t.tagged],
                [bytes, transitions, tagged],
                "{pattern:?} on {hay:?}"
            );
            // Start states are charged per look-behind byte, which the
            // wrapper groups by class: never fewer.
            assert!(t.starts >= starts, "{pattern:?} on {hay:?}");
        }
        // `[a-c]{2}` over `ab-ab+ab-ab`: the forward searches start after
        // nothing and after `b`; the reverse searches before `-`, `+` and
        // the end of input.
        let (t, _) = counted("[a-c]{2}", "ab-ab+ab-ab");
        assert_eq!(t.starts, 5, "{t:?}");
    }

    #[test]
    fn prefilter_scans_are_charged_by_the_string_rule() {
        // `zq[ab]` over 10,000 bytes without a candidate: the start state,
        // then one scan of every byte and the call's 32, 40 operations at
        // 256 bytes each with the rest.
        let re = CountedRegex::build("zq[ab]").unwrap();
        let start = closure_ops(Work::of(re.nfa()).eoi());
        let t = tally("zq[ab]", &"x".repeat(10_000));
        assert_eq!(
            (t.scan_bytes, t.dfa_bytes, t.ops),
            (10_000 + PREFILTER_CALL_BYTES, 0, start + 40)
        );
        // With a candidate at 5,000: the bytes skipped and the literal it
        // checks, then the DFA from the candidate, then a scan of the rest.
        let hay = format!("{}zqa{}", "x".repeat(5000), "x".repeat(5000));
        let t = tally("zq[ab]", &hay);
        // The prefilter's literal is `z` (its optimized prefixes are
        // `zq`'s first byte), and the next search, from the match's end,
        // scans the 5,000 bytes after it; each call adds its 32.
        assert_eq!(
            t.scan_bytes,
            (5000 + 1) + 5000 + 2 * PREFILTER_CALL_BYTES,
            "{t:?}"
        );
    }

    #[test]
    fn the_prefilter_jumps_again_from_the_start_state() {
        // 100 failed candidates `zqx`, each followed by 100 `x`s: after each
        // failed candidate the DFA is back in its start state, and the
        // prefilter skips to the next one, so the DFA steps only the
        // candidates' bytes. Each scan reads the bytes it skips and the
        // 2-byte literal, and is charged its call's fixed 32 bytes.
        let hay = format!("{}zqa", format!("zqx{}", "x".repeat(100)).repeat(100));
        let (t, _) = counted("zq[ab]", &hay);
        assert!(t.dfa_bytes <= 100 * 3 + 10, "{t:?}");
        assert!(
            t.scan_bytes < hay.len() + 103 * (2 + PREFILTER_CALL_BYTES),
            "{t:?}"
        );
    }

    #[test]
    fn byte_parts_carry_over_between_charges() {
        // 300 then 220 scanned bytes are 2 operations and 8 parts left,
        // which the search's end charges as a third.
        let mut ctx = Free::default();
        let mut meter = Meter::new(&mut ctx);
        meter.scan_bytes(300).unwrap();
        meter.scan_bytes(220).unwrap();
        assert_eq!(meter.tally.ops, 2);
        meter.end().unwrap();
        assert_eq!(meter.tally.ops, 3);
    }

    #[test]
    fn prefilters_are_single_literals_charged_by_their_length() {
        // Up to three single bytes, and one literal: memchr or memmem,
        // memmem charged 1 + min(n, 32) / 2 parts per byte it reads.
        for (pattern, units) in [
            (r"[xyz]\d", 1),
            ("zq[ab]", 1),
            ("zzzzq[ab]", 1 + 5 / 2),
            (&format!("{}[ab]", "z".repeat(40)), 1 + 16),
        ] {
            let re = CountedRegex::build(pattern).unwrap();
            assert!(re.pre.is_some(), "{pattern}");
            assert_eq!(re.scan_units, units, "{pattern}");
        }
        // More literals (a Teddy, a byte set or Aho-Corasick) give no
        // prefilter: the lazy DFA reads those bytes.
        let lits = [
            "rara", "crar", "sars", "acsa", "rcra", "srca", "arcs", "casr",
        ];
        assert!(CountedRegex::build(&lits.join("|")).unwrap().pre.is_none());
        assert!(CountedRegex::build("[a-j]{2}").unwrap().pre.is_none());
        let t = tally("zzzzq[ab]", &"x".repeat(1000));
        assert_eq!(t.scan_bytes, 1000 * 3 + PREFILTER_CALL_BYTES);
    }

    #[test]
    fn alternations_of_many_literals_search_with_aho_corasick() {
        // 3,000 literals: meta's `Pre` strategy, the same matches, and no
        // NFA past the size limit; 2,999 literals: the lazy DFA.
        let mut state = 9u64;
        let mut word = || -> String {
            (0..10)
                .map(|_| {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                    char::from(b'a' + u8::try_from((state >> 33) % 3).unwrap())
                })
                .collect()
        };
        let words: Vec<String> = (0..10_000).map(|_| word()).collect();
        let hay: String = (0..300).map(|_| word() + " ").collect();
        for n in [2_999, 3_000, 10_000] {
            let pattern = words[..n].join("|");
            let Ok(c) = CountedRegex::build(&pattern) else {
                assert_eq!(n, 10_000, "{n} literals build");
                panic!("10,000 literals don't build");
            };
            assert_eq!(c.literals.is_some(), n >= 3_000, "{n}");
            let m = meta(&pattern).unwrap();
            let mut mcache = m.create_cache();
            let mut ccache = c.create_cache();
            for captures in [false, true] {
                let mut ours = regex_automata::util::iter::Searcher::new(Input::new(&hay));
                let mut theirs = regex_automata::util::iter::Searcher::new(Input::new(&hay));
                loop {
                    let a = ours
                        .advance(|i| Ok(found_match(counted_search(&c, &mut ccache, i, captures))));
                    let b = theirs
                        .advance(|i| Ok(found_match(meta_search(&m, &mut mcache, i, captures))));
                    assert_eq!(a, b, "{n} literals");
                    if a.is_none() {
                        break;
                    }
                }
            }
            for start in [0, 5, 11] {
                for anchored in [Anchored::No, Anchored::Yes] {
                    let input = Input::new(&hay).span(start..hay.len()).anchored(anchored);
                    assert_eq!(
                        counted_search(&c, &mut ccache, &input, false),
                        meta_search(&m, &mut mcache, &input, false),
                        "{n} {start} {anchored:?}"
                    );
                }
            }
        }
        // Charged per byte it reads, 64 parts each, and 32 per call: 1,000
        // bytes without a match, 64,032 parts.
        let c = CountedRegex::build(&words[..3_000].join("|")).unwrap();
        let t = tally_of(&c, &"d".repeat(1000), false, None).0;
        assert_eq!(t.scan_bytes, 64_032);
        // A match at 100 is read to its end and the longest literal past
        // it, 120 bytes; the next search, from 110 to the end, reads 90.
        let hay = format!("{}{}{}", "d".repeat(100), words[7], "d".repeat(90));
        let t = tally_of(&c, &hay, false, None).0;
        assert_eq!(t.scan_bytes, (120 + 90) * 64 + 2 * 32);
        // A match near the end is read to the end only: from 0, 198 bytes;
        // then the empty rest, 0.
        let hay = format!("{}{}", "d".repeat(188), words[7]);
        let t = tally_of(&c, &hay, false, None).0;
        assert_eq!(t.scan_bytes, 198 * 64 + 2 * 32);
    }

    #[test]
    fn steps_from_match_states_are_charged_more() {
        // `a+` over 1,000 `a`s: after the first `a` the DFA is in a match
        // state for the rest, each step charged 16 bytes.
        let (t, done) = counted("a+", &"a".repeat(1000));
        assert_eq!(t.dfa_bytes, done[0], "{t:?}");
        // Forward, the 999 steps after the first `a` and the end of input;
        // reverse, the steps from the match state its first byte reaches.
        assert!(t.tagged_steps >= 998 + 998, "{t:?}");
        let (u, _) = counted("a+b", &"a".repeat(1000));
        assert_eq!(u.tagged_steps, 0, "{u:?}");
        let parts = (t.dfa_bytes - t.tagged_steps) * PARTS_PER_DFA_BYTE
            + t.tagged_steps * TAGGED_STEP_BYTES * PARTS_PER_DFA_BYTE;
        assert!(t.ops * SCAN_BYTES_PER_OP >= parts, "{t:?}");
    }

    #[test]
    fn unicode_word_boundaries_weigh_more() {
        // A one-pass step checks its look-around: 1, `^`'s 1, the Unicode
        // `\B`'s 40 and 2 explicit slots.
        let re = CountedRegex::build(r"^((?:é\B)*)9").unwrap();
        assert!(re.onepass.is_some());
        assert_eq!(re.onepass_units, 1 + 1 + UNICODE_WORD_LOOK_UNITS + 2);
        let ascii = Work::of(CountedRegex::build("^((?:é(?-u:\\B))*)9").unwrap().nfa());
        let unicode = Work::of(re.nfa());
        assert_eq!(
            unicode.eoi() - ascii.eoi(),
            2 * (UNICODE_WORD_LOOK_UNITS - 1)
        );
    }

    #[test]
    fn slot_copies_over_large_tables_are_charged_more() {
        // 300 empty groups in a branch not taken, then a chain: slot tables
        // past 1 MiB, so the PikeVM's copies are charged 8 times over.
        let pattern = format!("(?:{}z)?[ab]*[ab]{{20}}", "()".repeat(300));
        let mut re = CountedRegex::build(&pattern).unwrap();
        re.hybrid = None;
        assert!(re.pikevm_cache_bytes > LARGE_SLOT_TABLE_BYTES);
        let copies_per_byte = super::super::regex_search_cost(re.nfa()).slot_copies_per_byte;
        let hay = "ab".repeat(50);
        let mut ctx = Free::default();
        let mut meter = Meter::new(&mut ctx);
        let mut cache = re.create_cache();
        let mut caps = re.create_captures();
        let search = |meter: &mut Meter<'_>, cache: &mut CountedCache, caps: &mut Captures| {
            re.search(meter, cache, &Input::new(&hay), Some(caps), copies_per_byte)
                .unwrap();
        };
        search(&mut meter, &mut cache, &mut caps);
        meter.tally = Tally::default();
        search(&mut meter, &mut cache, &mut caps);
        let work = Work::of(re.nfa())
            .pikevm(&Input::new(&hay))
            .div_ceil(PIKEVM_UNITS_PER_OP);
        let copies = super::super::RegexSearchCost {
            slot_table_bytes: 0,
            slot_copies_per_byte: copies_per_byte,
        }
        .ops(hay.len());
        assert_eq!(meter.tally.ops, work + 8 * copies);
    }

    #[test]
    fn slot_copies_are_charged_more_only_past_one_mib() {
        // `(a)c?c?[ab]*b{N}`'s search state is exactly 1 MiB at N = 10,901,
        // charged its copies once; at 10,902 it is past it, 8 times over.
        let copy_ops = |n: usize| {
            let mut re = CountedRegex::build(&format!("(a)c?c?[ab]*b{{{n}}}")).unwrap();
            re.hybrid = None;
            re.onepass = None;
            let cost = super::super::regex_search_cost(re.nfa());
            let hay = "ab".repeat(10);
            let mut ctx = Free::default();
            let mut meter = Meter::new(&mut ctx);
            let mut cache = re.create_cache();
            let mut caps = re.create_captures();
            for _ in 0..2 {
                meter.tally = Tally::default();
                re.search(
                    &mut meter,
                    &mut cache,
                    &Input::new(&hay),
                    Some(&mut caps),
                    cost.slot_copies_per_byte,
                )
                .unwrap();
            }
            let work = Work::of(re.nfa())
                .pikevm(&Input::new(&hay))
                .div_ceil(PIKEVM_UNITS_PER_OP);
            (
                re.pikevm_cache_bytes,
                (meter.tally.ops - work) / cost.ops(hay.len()),
            )
        };
        assert_eq!(copy_ops(10_901), (LARGE_SLOT_TABLE_BYTES, 1));
        let (bytes, factor) = copy_ops(10_902);
        assert!(bytes > LARGE_SLOT_TABLE_BYTES);
        assert_eq!(factor, LARGE_SLOT_TABLE_COPY_FACTOR);
    }

    #[test]
    fn creating_the_pikevm_cache_is_charged() {
        // `(a*)` 50 times, searched without its lazy DFA over `b`: the
        // PikeVM cache's slot tables, then its search.
        let mut re = CountedRegex::build(&"(a*)".repeat(50)).unwrap();
        re.hybrid = None;
        let bytes = re.pikevm_cache_bytes;
        assert_eq!(
            bytes,
            super::super::cost::pikevm_search_state(re.nfa()).slot_table_bytes
        );
        let mut ctx = Free::default();
        let mut meter = Meter::new(&mut ctx);
        let mut cache = re.create_cache();
        let mut caps = re.create_captures();
        let copies = super::super::regex_search_cost(re.nfa()).slot_copies_per_byte;
        re.search(
            &mut meter,
            &mut cache,
            &Input::new("b"),
            Some(&mut caps),
            copies,
        )
        .unwrap();
        let first = meter.tally.ops;
        meter.tally = Tally::default();
        re.search(
            &mut meter,
            &mut cache,
            &Input::new("b"),
            Some(&mut caps),
            copies,
        )
        .unwrap();
        assert_eq!(first - meter.tally.ops, bytes.div_ceil(SCAN_BYTES_PER_OP));
    }

    #[test]
    fn transitions_out_of_match_states_are_charged_once() {
        // With the cache warm, the same search computes nothing.
        let re = CountedRegex::build("a+").unwrap();
        let mut ctx = Free::default();
        let mut meter = Meter::new(&mut ctx);
        let mut cache = re.create_cache();
        let hay = "a".repeat(1000);
        for _ in 0..2 {
            meter.tally = Tally::default();
            re.search(&mut meter, &mut cache, &Input::new(&hay), None, 0)
                .unwrap();
        }
        assert_eq!(
            (
                meter.tally.transitions,
                meter.tally.tagged,
                meter.tally.starts
            ),
            (0, 0, 0)
        );
        assert_eq!(meter.tally.dfa_bytes, 2000);
    }

    #[test]
    fn capture_groups_are_charged_over_the_match_span() {
        // `(a)(b)` is one-pass: 2 positions × (1 + 4 slots) / 64.
        let re = CountedRegex::build("(a)(b)").unwrap();
        assert!(re.onepass.is_some());
        let (t, _, _) = tally_of(&re, &"xab".repeat(100), true, None);
        assert_eq!((t.slot_searches, t.slot_positions), (100, 300));
        // `(a*)(a*)` isn't: the PikeVM over each match's span.
        let re = CountedRegex::build("(a*)(a*)b").unwrap();
        assert!(re.onepass.is_none());
        let (t, _, _) = tally_of(&re, "aaab", true, None);
        assert_eq!((t.slot_searches, t.slot_positions), (1, 5));
        // Without captures, the lazy DFA's match alone.
        let (t, _, _) = tally_of(&re, "aaab", false, None);
        assert_eq!(t.slot_searches, 0);
        // The group search's charge, the difference with captures: for the
        // one-pass DFA over a 1,001-byte match, 1,002 positions × (1 + 4
        // explicit slots) / 64.
        let re = CountedRegex::build("(a+)(b)").unwrap();
        let hay = format!("{}b", "a".repeat(1000));
        let (with, _, _) = tally_of(&re, &hay, true, None);
        let (without, _, _) = tally_of(&re, &hay, false, None);
        assert_eq!(with.ops - without.ops, (1002 * 5usize).div_ceil(64));
        // For the PikeVM, its cache's slot tables, then its work over the
        // span / 32 and its slot copies.
        let re = CountedRegex::build("(a*)(a*)b").unwrap();
        let (with, _, _) = tally_of(&re, &hay, true, None);
        let (without, _, _) = tally_of(&re, &hay, false, None);
        let work = Work::of(re.nfa())
            .pikevm(&Input::new(&hay))
            .div_ceil(PIKEVM_UNITS_PER_OP);
        let copies = super::super::regex_search_cost(re.nfa()).ops(hay.len());
        let tables = re.pikevm_cache_bytes.div_ceil(SCAN_BYTES_PER_OP);
        assert_eq!(with.ops - without.ops, tables + work + copies);
    }

    #[test]
    fn a_search_the_dfa_quits_runs_the_pikevm_charged_first() {
        // A Unicode word boundary next to a non-ASCII byte makes the lazy
        // DFA quit: the PikeVM searches the whole input, charged its span
        // + 1 positions.
        let re = CountedRegex::build(r"\bfoo\b").unwrap();
        let hay = "éfoo";
        let (t, ops, _) = tally_of(&re, hay, false, None);
        assert!(t.slot_searches >= 1, "{t:?}");
        assert!(t.slot_positions > hay.len(), "{t:?}");
        assert!(ops >= Work::of(re.nfa()).pikevm(&Input::new(hay)) / PIKEVM_UNITS_PER_OP);
        // The PikeVM is charged its work over the input: each byte's, and
        // the end of input's.
        let work = Work::of(re.nfa());
        let expected = hay.bytes().map(|b| work.at(b)).sum::<usize>() + work.eoi();
        assert_eq!(work.pikevm(&Input::new(hay)), expected);
        assert!(expected > 2 * work.eoi());
        assert_eq!(
            work.pikevm(&Input::new(hay).span(1..3)),
            work.at(0xA9) + work.at(b'f') + work.at(b'o')
        );
        // Without a lazy DFA every search is the PikeVM's.
        let mut re = CountedRegex::build("[ab]*c").unwrap();
        re.hybrid = None;
        let (t, _, _) = tally_of(&re, "abc", false, None);
        assert_eq!(
            (t.slot_searches, t.slot_positions, t.dfa_bytes),
            (2, 4 + 1, 0)
        );
    }

    #[test]
    fn lazy_state_ids_are_read_through_their_hash() {
        assert_eq!(only_u32(&7u32), Some(7));
        // Two `u32`s, or any other write, can't be read as one ID.
        assert_eq!(only_u32(&(7u32, 8u32)), None);
        assert_eq!(only_u32(&7u64), None);
        assert_eq!(only_u32(&(7u32, 8u8)), None);
        assert_eq!(only_u32(&"7"), None);
        // regex-automata's IDs read as one, distinct per state.
        let re = CountedRegex::build("[ab]+c").unwrap();
        let h = re.hybrid.as_ref().unwrap();
        let mut cache = h.fwd.create_cache();
        let start = h
            .fwd
            .start_state_forward(&mut cache, &Input::new("ab"))
            .unwrap();
        let next = h.fwd.next_state(&mut cache, start, b'a').unwrap();
        let (a, b) = (raw_id(start).unwrap(), raw_id(next).unwrap());
        assert_ne!(a & LAZY_ID_UNTAGGED, b & LAZY_ID_UNTAGGED);
        assert_eq!(a % (1u32 << h.fwd.byte_classes().stride2()), 0);
    }

    #[test]
    fn every_search_is_charged_at_least_one_operation() {
        // The first search of `` computes its start state and calls the
        // prefilter (32 parts, one more operation); the second finds the
        // start state computed and calls the prefilter, and is charged 1.
        let re = CountedRegex::build("zq").unwrap();
        let mut ctx = Free::default();
        let mut meter = Meter::new(&mut ctx);
        let mut cache = re.create_cache();
        let start = closure_ops(Work::of(re.nfa()).eoi());
        for ops in [start + 1, start + 2] {
            re.search(&mut meter, &mut cache, &Input::new(""), None, 0)
                .unwrap();
            assert_eq!(meter.tally.ops, ops);
        }
    }

    #[test]
    fn start_lookups_are_charged_once_per_anchoring_and_look_behind_byte() {
        let mut seen = StartsSeen::new();
        let keys: Vec<(bool, Option<u8>)> = [false, true]
            .into_iter()
            .flat_map(|a| (0..=255u8).map(Some).chain([None]).map(move |b| (a, b)))
            .collect();
        assert_eq!(keys.len(), 514);
        for &(a, b) in &keys {
            assert!(seen.first(0, a, b), "{a} {b:?}");
        }
        for &(a, b) in &keys {
            assert!(!seen.first(0, a, b), "{a} {b:?}");
        }
        // A clear forgets them.
        assert!(seen.first(1, false, None));
    }

    #[test]
    fn engines_are_built_as_meta_builds_them() {
        // The one-pass DFA only for an explicit capture group or a Unicode
        // word boundary.
        assert!(CountedRegex::build("ab").unwrap().onepass.is_none());
        assert!(CountedRegex::build("(a)b").unwrap().onepass.is_some());
        assert!(CountedRegex::build(r"\bab").unwrap().onepass.is_some());
        // No prefilter for a pattern anchored at the start.
        assert!(CountedRegex::build("^ab").unwrap().pre.is_none());
        assert!(CountedRegex::build("ab").unwrap().pre.is_some());
        // A pattern always anchored at the start needs no reverse search:
        // `^(?:ab)` over `ab` steps its 2 bytes and the end of input.
        let (t, _) = counted("^(?:ab)", "ab");
        assert_eq!(t.dfa_bytes, 2, "{t:?}");
    }

    #[test]
    fn computed_transitions_are_a_bit_per_table_entry() {
        // `a+` after two `a`s is in a match state, a tagged ID.
        let re = CountedRegex::build("a+").unwrap();
        let h = re.hybrid.as_ref().unwrap();
        let mut cache = h.fwd.create_cache();
        let start = h
            .fwd
            .start_state_forward(&mut cache, &Input::new("aa"))
            .unwrap();
        let one = h.fwd.next_state(&mut cache, start, b'a').unwrap();
        let sid = h.fwd.next_state(&mut cache, one, b'a').unwrap();
        assert!(sid.is_match());
        let class = usize::from(h.fwd.byte_classes().get(b'a'));
        let offset = usize::try_from(raw_id(sid).unwrap() & LAZY_ID_UNTAGGED).unwrap() + class;
        let mut computed = Computed::default();
        assert!(computed.first(0, sid, class));
        assert!(!computed.first(0, sid, class));
        // One bit at the entry's offset: the record is as long as the
        // table up to it, and no longer, nor is its allocation.
        assert_eq!(computed.bits.len(), offset / 64 + 1);
        assert_eq!(computed.bits.capacity(), offset / 64 + 1);
        assert_eq!(computed.bits[offset / 64], 1 << (offset % 64));
        // Another class of the same state is another bit.
        assert!(computed.first(0, sid, class + 1));
        // A clear forgets them.
        assert!(computed.first(1, sid, class));
        assert_eq!(computed.bits.iter().map(|w| w.count_ones()).sum::<u32>(), 1);
    }

    #[test]
    fn cache_clears_are_charged_and_a_thrashing_dfa_gives_up() {
        // `[ab]*a[ab]{16}` over random `a`/`b`: about 2^17 states, past the
        // cache's 2 MiB, so it clears; after 3 clears with few bytes per
        // state, it gives up and the PikeVM searches.
        let mut state = 7u64;
        let hay: String = (0..200_000)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                if state >> 63 == 0 {
                    'a'
                } else {
                    'b'
                }
            })
            .collect();
        let re = CountedRegex::build("[ab]*a[ab]{16}c").unwrap();
        let h = re.hybrid.as_ref().unwrap();
        let fwd = Counting {
            dfa: &h.fwd,
            done: RefCell::default(),
        };
        let mut ctx = Free::default();
        let mut meter = Meter::new(&mut ctx);
        let mut cache = re.create_cache();
        re.search_with(
            &fwd,
            &h.rev,
            &mut meter,
            &mut cache,
            &Input::new(&hay),
            None,
            0,
        )
        .unwrap();
        let done = fwd.done.borrow();
        assert!(done.clears >= 3, "{done:?}");
        assert_eq!(meter.tally.clears, done.clears);
        assert_eq!(meter.tally.slot_searches, 1, "{:?}", meter.tally);
        assert!(meter.tally.transitions >= done.transitions);
        assert!(meter.tally.tagged >= done.from_match);
    }

    /// Iterations over inputs large enough that the lazy DFA's cache
    /// clears during a search, so states built before a clear are gone
    /// and their IDs reused, agree with meta's: random `a`/`b` (and `c`)
    /// text against patterns of about 2^15 to 2^17 DFA states, with and
    /// without a universal start, and with captures.
    #[test]
    fn counted_search_agrees_with_meta_through_cache_clears() {
        let mut state = 0x10ad_u64;
        let mut next = |n: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) % n
        };
        let ab: String = (0..200_000)
            .map(|_| if next(2) == 0 { 'a' } else { 'b' })
            .collect();
        let abc: String = (0..200_000)
            .map(|_| ['a', 'b', 'c'][next(3) as usize])
            .collect();
        let mut clears = 0;
        for (pattern, hay) in [
            ("a[ab]{16}b", &ab),
            ("(?:ab|ba)[ab]{14}a", &ab),
            ("(a)[ab]{15}(b)", &ab),
            (r"\ba[abc]{14}", &abc),
            ("c[abc]{11}a", &abc),
        ] {
            let m = meta(pattern).unwrap();
            let c = CountedRegex::build(pattern).unwrap();
            let mut mcache = m.create_cache();
            let mut ccache = c.create_cache();
            for captures in [false, true] {
                let mut ours = regex_automata::util::iter::Searcher::new(Input::new(hay));
                let mut theirs = regex_automata::util::iter::Searcher::new(Input::new(hay));
                loop {
                    let a = ours
                        .advance(|i| Ok(found_match(counted_search(&c, &mut ccache, i, captures))));
                    let b = theirs
                        .advance(|i| Ok(found_match(meta_search(&m, &mut mcache, i, captures))));
                    assert_eq!(a, b, "{pattern:?} captures {captures}");
                    if a.is_none() {
                        break;
                    }
                }
            }
            clears += ccache.fwd.as_ref().unwrap().cache.clear_count();
        }
        assert!(clears >= 5, "{clears} clears");
    }

    /// With lazy-DFA caches small enough to clear every few hundred bytes,
    /// a search revisits states after a clear, under IDs that named other
    /// states before it, and still agrees with meta, with and without a
    /// prefilter and a universal start.
    #[test]
    fn counted_search_agrees_with_meta_with_small_caches() {
        let mut state = 0x5ca1e_u64;
        let mut next = |n: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) % n
        };
        let hay: String = (0..60_000)
            .map(|_| ['a', 'b', 'c', 'x', 'z', 'q'][next(6) as usize])
            .collect();
        let mut clears = 0;
        let mut compared = 0;
        for pattern in [
            "a[ab]{3}c",
            "zq[abc]{2}",
            "x[abc]{4}a",
            r"\bz[abcq]{3}",
            "(a)[abx]{2}(c)",
            "[abc]{5}x",
            "z(?:a|bc|q)+x",
        ] {
            let m = meta(pattern).unwrap();
            // The smallest capacity that builds, doubled.
            let c = (10..20)
                .map(|k| CountedRegex::build_with_cache_capacity(pattern, 1 << k).unwrap())
                .find(|c| c.hybrid.is_some())
                .unwrap();
            let mut mcache = m.create_cache();
            let mut ccache = c.create_cache();
            for captures in [false, true] {
                let mut ours = regex_automata::util::iter::Searcher::new(Input::new(&hay));
                let mut theirs = regex_automata::util::iter::Searcher::new(Input::new(&hay));
                loop {
                    let a = ours
                        .advance(|i| Ok(found_match(counted_search(&c, &mut ccache, i, captures))));
                    let b = theirs
                        .advance(|i| Ok(found_match(meta_search(&m, &mut mcache, i, captures))));
                    assert_eq!(a, b, "{pattern:?} captures {captures}");
                    compared += 1;
                    if a.is_none() {
                        break;
                    }
                }
            }
            clears += ccache.fwd.as_ref().unwrap().cache.clear_count();
        }
        assert!(clears >= 20, "{clears} clears");
        assert!(compared > 4_000, "{compared}");
    }

    fn found_match(found: Found) -> Option<Match> {
        found.map(|s| Match::new(PatternID::ZERO, s[0].unwrap()..s[1].unwrap()))
    }

    /// What the lazy DFA did, counted call by call by [`Counting`].
    #[derive(Default, Debug)]
    struct Done {
        /// Bytes stepped: each `next` call and each `next_untagged` call
        /// that didn't report an unknown transition.
        bytes: usize,
        /// Transitions computed from untagged states, and from match
        /// states.
        transitions: usize,
        from_match: usize,
        /// Start states computed.
        starts: usize,
        clears: usize,
        epoch: usize,
        known: HashSet<(LazyStateID, u16)>,
        starts_known: HashSet<(bool, u8)>,
    }

    /// A counting wrapper of a lazy DFA: it forwards every call, and works
    /// out independently of the engine whether the call made the cache
    /// compute a transition or a start state.
    struct Counting<'a> {
        dfa: &'a DFA,
        done: RefCell<Done>,
    }

    impl Counting<'_> {
        fn epoch(&self, cache: &DfaCache) {
            let mut done = self.done.borrow_mut();
            if cache.clear_count() != done.epoch {
                done.clears += cache.clear_count() - done.epoch;
                done.epoch = cache.clear_count();
                done.known.clear();
                done.starts_known.clear();
            }
        }

        /// Whether the transition on `unit` (256 for the end of input)
        /// from `sid` is unknown to the cache.
        fn unknown(&self, cache: &DfaCache, sid: LazyStateID, unit: u16) -> bool {
            match u8::try_from(unit) {
                Ok(byte) if !sid.is_tagged() => {
                    self.dfa.next_state_untagged(cache, sid, byte).is_unknown()
                }
                _ => !self.done.borrow().known.contains(&(sid, self.class(unit))),
            }
        }

        fn class(&self, unit: u16) -> u16 {
            match u8::try_from(unit) {
                Ok(byte) => u16::from(self.dfa.byte_classes().get(byte)),
                Err(_) => 256,
            }
        }

        fn computed(&self, cache: &DfaCache, sid: LazyStateID, unit: u16, unknown: bool) {
            self.epoch(cache);
            let mut done = self.done.borrow_mut();
            done.bytes += usize::from(unit < 256);
            if unknown && (sid.is_tagged() || unit == 256) {
                done.from_match += 1;
            } else if unknown {
                done.transitions += 1;
            }
            let class = self.class(unit);
            done.known.insert((sid, class));
        }
    }

    impl Lazy for Counting<'_> {
        fn dfa(&self) -> &DFA {
            self.dfa
        }
        fn next_untagged(&self, cache: &DfaCache, sid: LazyStateID, byte: u8) -> LazyStateID {
            let next = self.dfa.next_state_untagged(cache, sid, byte);
            if !next.is_unknown() {
                self.done.borrow_mut().bytes += 1;
            }
            next
        }
        fn next(&self, cache: &mut DfaCache, sid: LazyStateID, byte: u8) -> Option<LazyStateID> {
            self.epoch(cache);
            let unknown = self.unknown(cache, sid, u16::from(byte));
            let next = self.dfa.next_state(cache, sid, byte).ok();
            self.computed(cache, sid, u16::from(byte), unknown);
            next
        }
        fn next_eoi(&self, cache: &mut DfaCache, sid: LazyStateID) -> Option<LazyStateID> {
            self.epoch(cache);
            let unknown = self.unknown(cache, sid, 256);
            let next = self.dfa.next_eoi_state(cache, sid).ok();
            self.computed(cache, sid, 256, unknown);
            next
        }
        fn start(
            &self,
            cache: &mut DfaCache,
            input: &Input<'_>,
            reverse: bool,
        ) -> Option<LazyStateID> {
            self.epoch(cache);
            // regex-automata's start configuration: the look-behind byte's
            // class (`util/start.rs`, `StartByteMap::new`) and anchoring.
            let look_behind = if reverse {
                input.haystack().get(input.end()).copied()
            } else {
                input.start().checked_sub(1).map(|i| input.haystack()[i])
            };
            let kind = match look_behind {
                None => 0,
                Some(b'\n') => 1,
                Some(b'\r') => 2,
                Some(b) if b == b'_' || b.is_ascii_alphanumeric() => 3,
                Some(_) => 4,
            };
            let key = (input.get_anchored().is_anchored(), kind);
            let sid = if reverse {
                self.dfa.start_state_reverse(cache, input).ok()
            } else {
                self.dfa.start_state_forward(cache, input).ok()
            };
            self.epoch(cache);
            let mut done = self.done.borrow_mut();
            if done.starts_known.insert(key) {
                done.starts += 1;
            }
            sid
        }
    }

    /// The charge covers the work: for small patterns over every short
    /// haystack, and iterations over each, the bytes charged are at least
    /// the bytes the lazy DFAs stepped, and the closures charged at least
    /// the transitions and start states they computed, as a counting
    /// wrapper around the lazy-DFA calls sees them.
    #[test]
    fn charges_cover_the_lazy_dfa_work() {
        let alphabet = ["a", "b", "é", "\n"];
        let mut hays = vec![String::new()];
        for len in 1..=5 {
            let mut i = 0usize;
            while i < alphabet.len().pow(len) {
                let mut n = i;
                hays.push(
                    (0..len)
                        .map(|_| {
                            let c = alphabet[n % alphabet.len()];
                            n /= alphabet.len();
                            c
                        })
                        .collect(),
                );
                i += 1;
            }
        }
        let mut checked = 0usize;
        let mut exercised = HashSet::new();
        for pattern in patterns().iter().take(120) {
            let Ok(re) = CountedRegex::build(pattern) else {
                continue;
            };
            let Some(h) = &re.hybrid else { continue };
            let fwd = Counting {
                dfa: &h.fwd,
                done: RefCell::default(),
            };
            let rev = Counting {
                dfa: &h.rev,
                done: RefCell::default(),
            };
            let mut ctx = Free::default();
            let mut meter = Meter::new(&mut ctx);
            let mut caps = re.create_captures();
            let copies = super::super::regex_search_cost(re.nfa()).slot_copies_per_byte;
            // One cache for the whole run: states built for one haystack
            // are reused by the next, as within an iteration.
            let mut cache = re.create_cache();
            for hay in &hays {
                let mut it = regex_automata::util::iter::Searcher::new(Input::new(hay));
                while it
                    .advance(|input| {
                        Ok(re
                            .search_with(
                                &fwd,
                                &rev,
                                &mut meter,
                                &mut cache,
                                input,
                                Some(&mut caps),
                                copies,
                            )
                            .unwrap())
                    })
                    .is_some()
                {}
            }
            let (f, r) = (fwd.done.borrow(), rev.done.borrow());
            let tally = meter.tally;
            assert!(
                tally.dfa_bytes >= f.bytes + r.bytes,
                "{pattern:?}: charged {} bytes, stepped {}",
                tally.dfa_bytes,
                f.bytes + r.bytes
            );
            for (what, charged, done) in [
                (
                    "transitions",
                    tally.transitions,
                    f.transitions + r.transitions,
                ),
                (
                    "tagged and end-of-input transitions",
                    tally.tagged,
                    f.from_match + r.from_match,
                ),
                ("start states", tally.starts, f.starts + r.starts),
            ] {
                assert!(
                    charged >= done,
                    "{pattern:?}: charged {charged} closures for {what}, computed {done}"
                );
                if done > 0 {
                    exercised.insert(what);
                }
            }
            assert!(tally.clears >= f.clears + r.clears, "{pattern:?}");
            checked += 1;
        }
        assert!(checked > 100, "{checked} patterns checked");
        assert_eq!(exercised.len(), 3, "{exercised:?}");
    }
}
