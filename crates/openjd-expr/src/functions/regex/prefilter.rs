// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

use crate::error::ExpressionError;
use crate::function_library::EvalContext;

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
pub(super) fn charge_prefilters<C: EvalContext + ?Sized>(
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
        && matches!(hir.kind(), HirKind::Alternation(subs) if subs.len() >= super::counted::MIN_ALTERNATION_LITERALS);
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

#[cfg(test)]
mod tests {
    use super::super::tests::Recorder;
    use super::*;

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
}
