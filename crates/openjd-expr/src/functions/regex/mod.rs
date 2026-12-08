// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Regex function implementations.

use crate::error::ExpressionError;
use crate::function_library::{EvalContext, PortableRegex};
use crate::types::ExprType;
use crate::value::ExprValue;

mod cost;
mod portable;
mod prefilter;
mod translate;

use cost::{
    regex_compile_cost, regex_search_cost, Holding, RegexCompileCost, Searches,
    REGEX_COMPILE_BASE_OPS,
};
pub(crate) use cost::{PortableEntry, RegexSearchCost};
use portable::validate_regex_source;
use prefilter::charge_prefilters;
use translate::parse_charged;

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
    use cost::{
        MAX_REGEX_COMPILE_OPS, MAX_REGEX_ONEPASS_BYTES, MAX_REGEX_PROGRAM_BYTES,
        PIKEVM_BYTES_PER_STATE_SLOT, REGEX_BYTES_PER_COST_UNIT, REGEX_ONEPASS_BYTES_PER_UNIT_CLASS,
        REGEX_SLOT_COPIES_PER_OP,
    };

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

    /// A context that records the operations it is charged.
    #[derive(Default)]
    pub(super) struct OpsCtx {
        pub(super) ops: usize,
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

    /// A context that records the holds and checks it is asked for.
    #[derive(Default)]
    pub(super) struct Recorder {
        holds: Vec<usize>,
        checks: std::cell::RefCell<Vec<usize>>,
        /// `count_op` calls as 1, `count_ops(n)` as `n`, and
        /// `count_string_ops(len)` as `len` with the high bit set.
        pub(super) ops: Vec<usize>,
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
}
