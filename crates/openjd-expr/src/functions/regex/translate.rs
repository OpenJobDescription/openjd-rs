// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

use super::portable::{check_ast_portability, check_hir_portability, translate_parse_error};
use crate::error::ExpressionError;
use crate::function_library::EvalContext;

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
pub(super) fn parse_charged<C: EvalContext + ?Sized>(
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

#[cfg(test)]
mod tests {
    use super::super::tests::OpsCtx;
    use super::*;
    use crate::value::ExprValue;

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

    #[test]
    fn capture_name_ops_square_in_u64() {
        let p = "(?P<".repeat(70_000);
        // 70,000² / 128, which a 32-bit `usize` square would saturate.
        assert_eq!(capture_name_ops(&p), 38_281_250);
        assert_eq!(capture_name_ops(&"(?<".repeat(16)), 2);
    }
}
