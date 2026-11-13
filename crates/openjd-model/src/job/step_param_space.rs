// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Step parameter space iteration.
//!
//! Provides `StepParameterSpaceIterator` for lazily iterating over the
//! multidimensional space of task parameter values. Operates on resolved
//! `job::StepParameterSpace` types (no SymbolTable needed).
//!
//! Uses a tree of `Node` objects for lazy evaluation:
//! - `RangeExprNode`: computes values on demand via index arithmetic
//! - `ProductNode`: divmod indexing (rightmost moves fastest)
//! - `AssociationNode`: lockstep indexing
//! - `StaticChunkNode`: NONCONTIGUOUS chunk boundaries by index arithmetic
//! - `ContiguousChunkNode`: CONTIGUOUS chunks of the range's interval groups
//! - `AdaptiveChunkNode`: chunks whose size can change during iteration
//!
//! No chunking path lists a range expression's values: a NONCONTIGUOUS
//! chunk is a `RangeExpr::slice`, and CONTIGUOUS chunks come from at most
//! three interval groups per run of the range.
//!
//! Every count and index of values, chunks, and tasks is a `u64`, never a
//! `usize`: a range expression is symbolic, so on a 32-bit target such as
//! wasm32 it can hold more values than a `usize` can count. Only an index
//! into a list held in memory is converted to `usize`, and it is below the
//! list's length.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use openjd_expr::{ExprValue, RangeExpr, MAX_RANGE_EXPR_CHUNKS};

use crate::error::ModelError;
use crate::job;
use crate::template::RangeConstraint;
use crate::types::{TaskParameterSet, TaskParameterType, TaskParameterValue};

// ── Shared utilities ──

/// Compute the product of child node lengths with overflow checking.
fn checked_product_len(children: &[Box<dyn Node>]) -> Result<u64, ModelError> {
    children.iter().try_fold(1u64, |acc, c| {
        acc.checked_mul(c.len()).ok_or_else(|| {
            ModelError::DecodeValidation(
                "Total parameter space size overflow: the product of parameter dimensions is too large.".into(),
            )
        })
    })
}

/// Tokenize a combination expression into identifiers and operators.
fn tokenize(expr: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in expr.chars() {
        match ch {
            '*' | '(' | ')' | ',' => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                tokens.push(ch.to_string());
            }
            c if c.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Exclusive bound on the magnitude of a `CHUNK[INT]` task parameter value: 2^62.
///
/// Chunking computes interval lengths and adjacency (`last - first + 1`,
/// `value + 1`) in i64, which is exact for values below this bound. Range
/// expressions accept every i64 value (see
/// `openjd_expr::MAX_RANGE_EXPR_LEN`), so `CHUNK[INT]` keeps its own,
/// narrower bound. 2^62 is about 4.6e18, far beyond any frame range.
pub(crate) const CHUNK_INT_VALUE_BOUND: i64 = 1 << 62;

/// Reject a `CHUNK[INT]` range with a value at or beyond
/// [`CHUNK_INT_VALUE_BOUND`]. A range expression's values are sorted, so
/// checking its first and last values suffices.
pub(crate) fn check_chunk_int_value_bound(
    name: &str,
    range: &job::TaskParamRange<i64>,
) -> Result<(), ModelError> {
    let found = match range {
        job::TaskParamRange::List(values) => {
            values.iter().copied().find(|v| beyond_chunk_int_bound(*v))
        }
        job::TaskParamRange::RangeExpr(r) => chunk_int_range_expr_value_beyond_bound(r),
    };
    match found {
        Some(v) => Err(ModelError::DecodeValidation(format!(
            "Task parameter '{name}': {}",
            chunk_int_value_bound_message(v)
        ))),
        None => Ok(()),
    }
}

fn beyond_chunk_int_bound(v: i64) -> bool {
    v.unsigned_abs() >= CHUNK_INT_VALUE_BOUND as u64
}

/// The first or last value of `r` if it is at or beyond
/// [`CHUNK_INT_VALUE_BOUND`] (the values are sorted, so these suffice).
pub(crate) fn chunk_int_range_expr_value_beyond_bound(r: &RangeExpr) -> Option<i64> {
    [r.get(0), r.get(-1)]
        .into_iter()
        .flatten()
        .find(|v| beyond_chunk_int_bound(*v))
}

/// The error text for a `CHUNK[INT]` value beyond [`CHUNK_INT_VALUE_BOUND`].
pub(crate) fn chunk_int_value_bound_message(v: i64) -> String {
    format!("value {v} exceeds the CHUNK[INT] range value bound (magnitude must be below 2^62)")
}

/// A CONTIGUOUS chunk: the values `first..=last`, flagged with
/// `with_contiguous(true)` so `Display` writes `<first>-<last>`, including a
/// single value (`"3-3"`).
fn contiguous_chunk(first: i64, last: i64) -> RangeExpr {
    format!("{first}-{last}")
        .parse::<RangeExpr>()
        .expect("range string built from valid integers")
        .with_contiguous(true)
}

/// The NONCONTIGUOUS chunk of the values at indices `start..end` of `range`,
/// in the canonical form of Template Schemas §3.4.1.1.1 (e.g. `[1,2,4,6]` →
/// `"1,2-6:2"`, `[1,2,3,5,7,8,9]` → `"1-3,5,7-9"`).
///
/// A range expression is cut with `RangeExpr::slice`, in O(log R + runs the
/// chunk spans), without listing its values; a list is already in memory and
/// goes through `RangeExpr::from_values`. Both fail only when the chunk's
/// canonical form has more than [`MAX_RANGE_EXPR_CHUNKS`] runs. Callers
/// guarantee `start <= end <= len`.
fn noncontiguous_chunk(
    range: &job::TaskParamRange<i64>,
    start: u64,
    end: u64,
) -> Result<RangeExpr, openjd_expr::ExpressionError> {
    match range {
        // A range expression has at most i64::MAX values, so its indices fit i64.
        job::TaskParamRange::RangeExpr(r) => r.slice(start as i64, end as i64, 1),
        job::TaskParamRange::List(values) => {
            RangeExpr::from_values(values[list_index(start)..list_index(end)].to_vec())
        }
    }
}

/// An index into a list held in memory, at most the list's length, as a
/// `usize`. It always fits: the list's length is a `usize`.
fn list_index(index: u64) -> usize {
    usize::try_from(index).expect("an index at most a list's length fits usize")
}

/// The length of a list held in memory, as a `u64` count. Lossless: a
/// `usize` is at most 64 bits on every target Rust supports.
fn list_len<T>(values: &[T]) -> u64 {
    values.len() as u64
}

/// How static NONCONTIGUOUS chunking splits `total` values into `num_chunks`
/// chunks of consecutive indices: `leftovers` chunks take `small + 1` values
/// and the rest take `small`. The larger chunks are spread evenly, as the
/// Python reference's `divide_chunk_sizes` spreads them and as CONTIGUOUS
/// chunking spreads them within an interval: chunk `i` is larger when
/// `ceil((i+1)*leftovers/num_chunks) > ceil(i*leftovers/num_chunks)`.
#[derive(Clone, Copy)]
struct StaticLayout {
    num_chunks: u64,
    small: u64,
    leftovers: u64,
}

impl StaticLayout {
    /// The layout for `total > 0` values and chunks of at most
    /// `default_task_count >= 1` values.
    fn new(total: u64, default_task_count: u64) -> Self {
        let num_chunks = total.div_ceil(default_task_count);
        Self {
            num_chunks,
            small: total / num_chunks,
            leftovers: total % num_chunks,
        }
    }

    /// The largest chunk's size.
    fn largest(&self) -> u64 {
        self.small + u64::from(self.leftovers > 0)
    }

    /// The index of chunk `i`'s first value, for `i <= num_chunks`. At most
    /// the value count, so nothing overflows.
    fn offset(&self, i: u64) -> u64 {
        i * self.small + larger_chunks_before(i, self.leftovers, self.num_chunks)
    }

    /// Chunk `i` covers indices `offset..offset + size`; returns
    /// `(offset, size)`.
    fn bounds(&self, i: u64) -> (u64, u64) {
        let offset = self.offset(i);
        (offset, self.offset(i + 1) - offset)
    }

    /// The chunk that holds the value at `index` (below the value count):
    /// the last chunk that starts at or before it. Chunk offsets increase
    /// with `i` and chunk 0 starts at 0, so a binary search finds it in
    /// O(log num_chunks).
    fn chunk_holding(&self, index: u64) -> u64 {
        let (mut found, mut beyond) = (0, self.num_chunks);
        while beyond - found > 1 {
            let mid = found + (beyond - found) / 2;
            if self.offset(mid) <= index {
                found = mid;
            } else {
                beyond = mid;
            }
        }
        found
    }
}

/// The index of `value` in `r`, or `None` if `r` does not hold it. O(log R).
fn range_expr_index_of(r: &RangeExpr, value: i64) -> Option<u64> {
    let runs = r.ranges();
    let k = runs.partition_point(|run| run.end() < value);
    let run = runs.get(k).filter(|run| run.contains(value))?;
    let before = match k {
        0 => 0,
        k => r.cumulative_lengths()[k - 1],
    };
    // `step > 0`, and `value` is on the run's progression.
    let offset = value.abs_diff(run.start()) / run.step() as u64;
    Some(before + offset)
}

/// Whether every value of `sub` is a value of `sup`, decided on their runs
/// without listing values: O((R_sub + R_sup) log R_sup).
///
/// For each run of `sub`, `x` is its next value still to check. The run of
/// `sup` that could hold `x` is the first that ends at or after it. When
/// that run holds `x` and its step divides the step of `sub`'s run, it also
/// holds every later value of `sub`'s run up to its own end, so those are
/// skipped in one move.
fn range_expr_is_subset(sub: &RangeExpr, sup: &RangeExpr) -> bool {
    let runs = sup.ranges();
    sub.ranges().iter().all(|p| {
        // i128: `x` can step past i64::MAX after `sub`'s last value.
        let (step, last) = (i128::from(p.step()), i128::from(p.end()));
        let mut x = i128::from(p.start());
        let mut k = 0;
        while x <= last {
            // `x` is a value of `p`, so it fits i64.
            let xv = x as i64;
            k += runs[k..].partition_point(|q| q.end() < xv);
            let Some(q) = runs.get(k).filter(|q| q.contains(xv)) else {
                return false;
            };
            let through = last.min(i128::from(q.end()));
            let count = (through - x) / step + 1;
            if count >= 2 && step % i128::from(q.step()) != 0 {
                return false;
            }
            x += count * step;
        }
        true
    })
}

/// The contiguous intervals of a range, which CONTIGUOUS chunking splits
/// into chunks: maximal sets of values that are adjacent in the range and
/// consecutive integers. A run with a step above 1 has one interval per
/// value, so its inner values are kept as one [`IntervalGroup::Singles`]
/// group rather than one group each, which keeps a range of `R` runs to at
/// most `3R` groups however many values it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IntervalGroup {
    /// One interval: the values `first..=last`.
    Interval { first: i64, last: i64 },
    /// `count >= 1` intervals of one value each: `first`, `first + step`,
    /// and so on.
    Singles { first: i64, step: i64, count: u64 },
}

impl IntervalGroup {
    /// The group's largest value.
    fn last_value(&self) -> i64 {
        match *self {
            Self::Interval { last, .. } => last,
            // The values are those of a run, so this is exact.
            Self::Singles { first, step, count } => {
                first.wrapping_add_unsigned((count - 1) * step as u64)
            }
        }
    }

    /// The number of values in the group.
    fn value_count(&self) -> u64 {
        match *self {
            // At most the length of a range, at most i64::MAX, so `+ 1`
            // cannot overflow.
            Self::Interval { first, last } => last.abs_diff(first) + 1,
            Self::Singles { count, .. } => count,
        }
    }

    /// The number of chunks the group splits into.
    fn chunk_count(&self, default_task_count: u64) -> u64 {
        match *self {
            Self::Interval { .. } => interval_chunking(self.value_count(), default_task_count).0,
            Self::Singles { count, .. } => count,
        }
    }

    /// The group's chunk `j` (below its chunk count).
    fn chunk(&self, j: u64, default_task_count: u64) -> RangeExpr {
        match *self {
            Self::Interval { first, .. } => {
                let (cc, small, lo) = interval_chunking(self.value_count(), default_task_count);
                let offset = j * small + larger_chunks_before(j, lo, cc);
                let size =
                    small + (larger_chunks_before(j + 1, lo, cc) - larger_chunks_before(j, lo, cc));
                // Offsets and sizes are within the interval, whose values
                // are below CHUNK_INT_VALUE_BOUND, so these fit i64.
                let start = first + offset as i64;
                contiguous_chunk(start, start + size as i64 - 1)
            }
            Self::Singles { first, step, .. } => {
                let v = first.wrapping_add_unsigned(j * step as u64);
                contiguous_chunk(v, v)
            }
        }
    }

    /// The group's chunk that holds `value`, if any, for `value <= last_value()`.
    fn chunk_holding(&self, value: i64, default_task_count: u64) -> Option<RangeExpr> {
        match *self {
            Self::Interval { first, .. } => {
                if value < first {
                    return None;
                }
                let offset = value.abs_diff(first);
                let (cc, small, lo) = interval_chunking(self.value_count(), default_task_count);
                let start = |j: u64| j * small + larger_chunks_before(j, lo, cc);
                // The last chunk that starts at or before `offset`; chunk
                // starts increase with `j`, and chunk 0 starts at 0.
                let (mut found, mut beyond) = (0, cc);
                while beyond - found > 1 {
                    let mid = found + (beyond - found) / 2;
                    if start(mid) <= offset {
                        found = mid;
                    } else {
                        beyond = mid;
                    }
                }
                Some(self.chunk(found, default_task_count))
            }
            Self::Singles { first, step, .. } => (value >= first
                && value.abs_diff(first).is_multiple_of(step as u64))
            .then(|| contiguous_chunk(value, value)),
        }
    }
}

/// Builds the [`IntervalGroup`]s of a range in order, merging each new
/// interval into the one before it when their values are consecutive.
#[derive(Default)]
struct IntervalGroupBuilder {
    groups: Vec<IntervalGroup>,
    open: Option<(i64, i64)>,
}

impl IntervalGroupBuilder {
    fn push_interval(&mut self, first: i64, last: i64) {
        self.open = match self.open {
            Some((a, b)) if b.checked_add(1) == Some(first) => Some((a, last)),
            open => {
                self.flush(open);
                Some((first, last))
            }
        };
    }

    fn push_singles(&mut self, first: i64, step: i64, count: u64) {
        if count > 0 {
            let open = self.open.take();
            self.flush(open);
            self.groups
                .push(IntervalGroup::Singles { first, step, count });
        }
    }

    fn flush(&mut self, open: Option<(i64, i64)>) {
        if let Some((first, last)) = open {
            self.groups.push(IntervalGroup::Interval { first, last });
        }
    }

    fn finish(mut self) -> Vec<IntervalGroup> {
        let open = self.open.take();
        self.flush(open);
        self.groups
    }
}

/// The [`IntervalGroup`]s of a range, in range order. O(R) for a range
/// expression of `R` runs, O(N) for a list of `N` values.
///
/// A list's intervals follow list order, as in the reference
/// (`divide_int_list_into_contiguous_chunks`): a value joins the interval
/// before it when it is one more than the value before it in the list.
fn interval_groups(range: &job::TaskParamRange<i64>) -> Vec<IntervalGroup> {
    let mut builder = IntervalGroupBuilder::default();
    match range {
        job::TaskParamRange::List(values) => {
            for &v in values {
                builder.push_interval(v, v);
            }
        }
        job::TaskParamRange::RangeExpr(r) => {
            for run in r.ranges() {
                if run.step() == 1 {
                    builder.push_interval(run.start(), run.end());
                } else {
                    // A step above 1 separates every pair of the run's
                    // values; only its first and last values can join a
                    // neighbouring interval.
                    let n = run.len();
                    builder.push_interval(run.start(), run.start());
                    if n > 2 {
                        builder.push_singles(run.start() + run.step(), run.step(), n - 2);
                    }
                    if n >= 2 {
                        builder.push_interval(run.end(), run.end());
                    }
                }
            }
        }
    }
    builder.finish()
}

/// Reject static NONCONTIGUOUS chunking with a chunk whose canonical form
/// has more than [`MAX_RANGE_EXPR_CHUNKS`] runs, which no `RangeExpr` can
/// hold. Chunks are built during iteration, which cannot return an error,
/// so this runs when the node is built.
///
/// A chunk of `n` values has at most `n` runs, so chunks of at most
/// `MAX_RANGE_EXPR_CHUNKS` values always fit. Otherwise:
///
/// - For a range expression with `R` runs, a chunk is a window of its
///   values, and a window has at most two more runs than the runs of the
///   range it intersects (see `specs/model/parameter-space.md`, Noncontiguous
///   Static Chunking). With `R <= MAX_RANGE_EXPR_CHUNKS - 2` every chunk
///   fits. Otherwise a chunk that does not fit intersects at least
///   `MAX_RANGE_EXPR_CHUNKS - 1 >= R - 1` runs, so it contains the first
///   value of run 2; only that chunk is checked, with `RangeExpr::slice`,
///   in O(R) without listing its values.
/// - A list is already held in memory, so every chunk is checked.
fn check_noncontiguous_chunks_fit(
    name: &str,
    range: &job::TaskParamRange<i64>,
    layout: &StaticLayout,
) -> Result<(), ModelError> {
    if layout.largest() <= MAX_RANGE_EXPR_CHUNKS as u64 {
        return Ok(());
    }
    // Names the chunk by its index and its smallest and largest values.
    let chunk_error = |i: u64, first: i64, last: i64, e: openjd_expr::ExpressionError| {
        ModelError::DecodeValidation(format!(
            "Task parameter '{name}': chunk {i} (values {first} to {last}): {e}"
        ))
    };
    match range {
        job::TaskParamRange::RangeExpr(r) => {
            if r.ranges().len() + 2 <= MAX_RANGE_EXPR_CHUNKS {
                return Ok(());
            }
            // Here R >= MAX_RANGE_EXPR_CHUNKS - 1, so run 2 exists.
            let first_of_run_2 = r.cumulative_lengths()[1];
            let i = layout.chunk_holding(first_of_run_2);
            let (offset, size) = layout.bounds(i);
            noncontiguous_chunk(range, offset, offset + size)
                .map(|_| ())
                .map_err(|e| {
                    // Chunk offsets and sizes are within the range's length,
                    // at most i64::MAX.
                    let value = |k: u64| r.get(k as i64).expect("chunk index within the range");
                    chunk_error(i, value(offset), value(offset + size - 1), e)
                })
        }
        job::TaskParamRange::List(values) => (0..layout.num_chunks).try_for_each(|i| {
            let (offset, size) = layout.bounds(i);
            noncontiguous_chunk(range, offset, offset + size)
                .map(|_| ())
                .map_err(|e| {
                    // A list may be unsorted: name its smallest and largest values.
                    let (min, max) = values[list_index(offset)..list_index(offset + size)]
                        .iter()
                        .fold((i64::MAX, i64::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
                    chunk_error(i, min, max, e)
                })
        }),
    }
}

// ── Node trait and implementations ──

/// Internal trait for lazy parameter space tree nodes.
trait Node: Send + Sync {
    fn len(&self) -> u64;
    fn get(&self, index: u64, result: &mut TaskParameterSet);
    /// Validate containment with a detailed error message on failure.
    fn validate_containment(&self, params: &TaskParameterSet) -> Result<(), String>;
    /// Create an iterator over this node's elements.
    fn iter(&self) -> Box<dyn NodeIterator>;
}

/// Iterator trait for node-level iteration (supports adaptive chunking).
trait NodeIterator: Send + Sync {
    fn next(&mut self, result: &mut TaskParameterSet) -> bool;
    fn reset(&mut self);
}

/// Simple index-based iterator for non-adaptive nodes.
/// Tracks only index and length — the caller (ProductIterator/AssociationIterator)
/// is responsible for calling `get()` on the original node to populate results.
struct IndexedNodeIterator {
    len: u64,
    index: u64,
}

impl NodeIterator for IndexedNodeIterator {
    fn next(&mut self, _result: &mut TaskParameterSet) -> bool {
        if self.index >= self.len {
            return false;
        }
        self.index += 1;
        true
    }
    fn reset(&mut self) {
        self.index = 0;
    }
}

/// Value-producing iterator for a single parameter with a list of values.
struct RangeListIterator {
    name: String,
    param_type: TaskParameterType,
    values: Vec<ExprValue>,
    index: usize,
}

impl NodeIterator for RangeListIterator {
    fn next(&mut self, result: &mut TaskParameterSet) -> bool {
        if self.index >= self.values.len() {
            return false;
        }
        result.insert(
            self.name.clone(),
            TaskParameterValue {
                param_type: self.param_type,
                value: self.values[self.index].clone(),
            },
        );
        self.index += 1;
        true
    }
    fn reset(&mut self) {
        self.index = 0;
    }
}

/// Value-producing iterator for a single parameter with a RangeExpr.
struct RangeExprIterator {
    name: String,
    range: RangeExpr,
    index: u64,
}

impl NodeIterator for RangeExprIterator {
    fn next(&mut self, result: &mut TaskParameterSet) -> bool {
        if self.index >= self.range.len() {
            return false;
        }
        result.insert(
            self.name.clone(),
            TaskParameterValue {
                param_type: TaskParameterType::Int,
                value: ExprValue::Int(
                    self.range
                        .get(self.index as i64)
                        .expect("index checked against range.len()"),
                ),
            },
        );
        self.index += 1;
        true
    }
    fn reset(&mut self) {
        self.index = 0;
    }
}

/// Value-producing iterator for static NONCONTIGUOUS chunk nodes.
struct StaticChunkIterator {
    name: String,
    range: job::TaskParamRange<i64>,
    layout: StaticLayout,
    index: u64,
}

impl NodeIterator for StaticChunkIterator {
    fn next(&mut self, result: &mut TaskParameterSet) -> bool {
        if self.index >= self.layout.num_chunks {
            return false;
        }
        result.insert(
            self.name.clone(),
            TaskParameterValue {
                param_type: TaskParameterType::ChunkInt,
                value: ExprValue::RangeExpr(static_chunk(&self.range, &self.layout, self.index)),
            },
        );
        self.index += 1;
        true
    }
    fn reset(&mut self) {
        self.index = 0;
    }
}

/// Static NONCONTIGUOUS chunk `i` of `range`. It fits the run cap: the node
/// was built only after `check_noncontiguous_chunks_fit` passed.
fn static_chunk(range: &job::TaskParamRange<i64>, layout: &StaticLayout, i: u64) -> RangeExpr {
    let (offset, size) = layout.bounds(i);
    noncontiguous_chunk(range, offset, offset + size)
        // Only a CHUNK[INT] range is chunked, and `new_inner` checked it
        // against the value bound, so the only error is the run cap, checked
        // when the node was built.
        .expect("chunks checked against the run cap when the node was built")
}

/// Contiguous chunking node: splits values into chunks that respect gaps.
///
/// The range's contiguous intervals are kept as [`IntervalGroup`]s (at most
/// `3R` for a range expression of `R` runs, however many values it has), and
/// each interval is chunked independently and arithmetically, so for a range
/// expression no path lists values or walks chunks. (A list is already in
/// memory; its containment check compares each chunk.)
struct ContiguousChunkNode {
    name: String,
    groups: Arc<[IntervalGroup]>,
    default_task_count: u64,
    /// Entry `g` is the number of chunks in groups `0..=g`.
    cumulative_chunks: Vec<u64>,
    /// Whether the groups are in increasing order of value, so a value's
    /// group can be found by binary search: true for a range expression.
    /// A list's groups follow list order, which may be unsorted.
    sorted: bool,
}

impl ContiguousChunkNode {
    fn new(name: String, range: &job::TaskParamRange<i64>, default_task_count: u64) -> Self {
        let dtc = default_task_count.max(1);
        let groups: Arc<[IntervalGroup]> = interval_groups(range).into();
        let mut total = 0u64;
        let cumulative_chunks = groups
            .iter()
            .map(|g| {
                // At most one chunk per value, and a range has at most
                // u64::MAX values (a list) or i64::MAX (a range
                // expression), so this cannot overflow.
                total += g.chunk_count(dtc);
                total
            })
            .collect();
        Self {
            name,
            groups,
            default_task_count: dtc,
            cumulative_chunks,
            sorted: matches!(range, job::TaskParamRange::RangeExpr(_)),
        }
    }

    /// The chunk at `index`, in O(log G) for `G` groups.
    fn chunk_at(&self, index: u64) -> Option<RangeExpr> {
        let g = self.cumulative_chunks.partition_point(|&c| c <= index);
        let group = self.groups.get(g)?;
        let before = match g {
            0 => 0,
            g => self.cumulative_chunks[g - 1],
        };
        Some(group.chunk(index - before, self.default_task_count))
    }

    /// Whether `r` is one of the chunks.
    fn is_chunk(&self, r: &RangeExpr) -> bool {
        if !self.sorted {
            // A list: at most one chunk per value, and the values are
            // already in memory.
            return (0..self.len()).any(|i| self.chunk_at(i).as_ref() == Some(r));
        }
        // The chunks are disjoint, so only the one holding `r`'s first value
        // can equal it.
        let Some(first) = r.get(0) else {
            return false;
        };
        let g = self.groups.partition_point(|g| g.last_value() < first);
        self.groups
            .get(g)
            .and_then(|group| group.chunk_holding(first, self.default_task_count))
            .is_some_and(|chunk| chunk == *r)
    }
}

impl Node for ContiguousChunkNode {
    fn len(&self) -> u64 {
        self.cumulative_chunks.last().copied().unwrap_or(0)
    }
    fn get(&self, index: u64, result: &mut TaskParameterSet) {
        if let Some(r) = self.chunk_at(index) {
            result.insert(
                self.name.clone(),
                TaskParameterValue {
                    param_type: TaskParameterType::ChunkInt,
                    value: ExprValue::RangeExpr(r),
                },
            );
        }
    }
    fn validate_containment(&self, params: &TaskParameterSet) -> Result<(), String> {
        let v = params.get(&self.name).ok_or_else(|| {
            format!(
                "Parameter '{}' not found in the provided parameters.",
                self.name
            )
        })?;
        match &v.value {
            ExprValue::RangeExpr(r) => {
                if self.is_chunk(r) {
                    Ok(())
                } else {
                    Err(format!(
                        "Parameter '{}' value '{}' is not a valid chunk in the parameter space.",
                        self.name, r
                    ))
                }
            }
            _ => Err(format!(
                "Parameter '{}' value '{}' is not in the parameter space range.",
                self.name,
                v.value.to_display_string()
            )),
        }
    }
    fn iter(&self) -> Box<dyn NodeIterator> {
        Box::new(ContiguousChunkNodeIterator {
            name: self.name.clone(),
            groups: self.groups.clone(),
            default_task_count: self.default_task_count,
            group: 0,
            chunk: 0,
        })
    }
}

/// Chunk count and even-distribution parameters for one contiguous interval, as
/// `(chunk_count, small, leftovers)`. Shared so sequential iteration and random access
/// cannot drift apart on how an interval is split.
fn interval_chunking(interval_len: u64, default_task_count: u64) -> (u64, u64, u64) {
    let chunk_count = interval_len.div_ceil(default_task_count);
    if chunk_count >= interval_len {
        (chunk_count, 1, 0)
    } else if chunk_count <= 1 {
        (chunk_count, interval_len, 0)
    } else {
        (
            chunk_count,
            interval_len / chunk_count,
            interval_len % chunk_count,
        )
    }
}

/// Number of size-`small + 1` chunks before chunk `j` when `leftovers` of
/// `chunk_count` chunks are one value larger: CONTIGUOUS chunks of an
/// interval, and static NONCONTIGUOUS chunks of the whole value list.
///
/// A chunk takes one extra value when `ceil((j+1)*leftovers/chunk_count)` exceeds
/// `ceil(j*leftovers/chunk_count)`, so summing that over the chunks before `j`
/// telescopes to the single ceiling below. That is what lets a chunk's offset and size be
/// computed without walking the chunks before it.
fn larger_chunks_before(j: u64, leftovers: u64, chunk_count: u64) -> u64 {
    if leftovers == 0 {
        return 0;
    }
    // Widened to u128 for the product only. `j` is bounded by `chunk_count` and
    // `leftovers` is `len % chunk_count` (the interval's or the list's length), so
    // `j * leftovers` approaches `(len/2)^2` and overflows u64 once it passes roughly 8.6e9
    // values — well inside the range sizes this module is built to handle. The quotient
    // is bounded by `leftovers`, so narrowing back is lossless.
    let product = u128::from(j) * u128::from(leftovers);
    (product.div_ceil(u128::from(chunk_count))) as u64
}

/// Sequential iterator for [`ContiguousChunkNode`]: O(1) per chunk.
struct ContiguousChunkNodeIterator {
    name: String,
    groups: Arc<[IntervalGroup]>,
    default_task_count: u64,
    /// The group of the next chunk, and the chunk's index within it.
    group: usize,
    chunk: u64,
}

impl NodeIterator for ContiguousChunkNodeIterator {
    fn next(&mut self, result: &mut TaskParameterSet) -> bool {
        while let Some(group) = self.groups.get(self.group) {
            if self.chunk < group.chunk_count(self.default_task_count) {
                let expr = group.chunk(self.chunk, self.default_task_count);
                self.chunk += 1;
                result.insert(
                    self.name.clone(),
                    TaskParameterValue {
                        param_type: TaskParameterType::ChunkInt,
                        value: ExprValue::RangeExpr(expr),
                    },
                );
                return true;
            }
            self.group += 1;
            self.chunk = 0;
        }
        false
    }
    fn reset(&mut self) {
        self.group = 0;
        self.chunk = 0;
    }
}

/// Zero-dimensional space: produces one empty parameter set.
struct ZeroDimSpaceNode;

impl Node for ZeroDimSpaceNode {
    fn len(&self) -> u64 {
        1
    }
    fn get(&self, _index: u64, _result: &mut TaskParameterSet) {}
    fn validate_containment(&self, _params: &TaskParameterSet) -> Result<(), String> {
        Ok(())
    }
    fn iter(&self) -> Box<dyn NodeIterator> {
        Box::new(IndexedNodeIterator { len: 1, index: 0 })
    }
}

/// Wraps a parameter name + pre-materialized list of values.
struct RangeListNode {
    name: String,
    param_type: TaskParameterType,
    values: Vec<ExprValue>,
}

impl Node for RangeListNode {
    fn len(&self) -> u64 {
        list_len(&self.values)
    }
    fn get(&self, index: u64, result: &mut TaskParameterSet) {
        result.insert(
            self.name.clone(),
            TaskParameterValue {
                param_type: self.param_type,
                value: self.values[list_index(index)].clone(),
            },
        );
    }
    fn validate_containment(&self, params: &TaskParameterSet) -> Result<(), String> {
        let v = params.get(&self.name).ok_or_else(|| {
            format!(
                "Parameter '{}' not found in the provided parameters.",
                self.name
            )
        })?;
        if self.param_type == TaskParameterType::ChunkInt {
            // Chunk: value must be a RangeExpr whose elements are all in our range
            match &v.value {
                ExprValue::RangeExpr(r) => {
                    for val in r.iter() {
                        if !self
                            .values
                            .iter()
                            .any(|ev| matches!(ev, ExprValue::Int(i) if *i == val))
                        {
                            return Err(format!(
                                "Parameter '{}' value '{}' is not a subset of the range in the parameter space.",
                                self.name, r
                            ));
                        }
                    }
                    Ok(())
                }
                _ => Err(format!(
                    "Parameter '{}' value '{}' is not in the parameter space range.",
                    self.name,
                    v.value.to_display_string()
                )),
            }
        } else if !self.values.iter().any(|ev| expr_value_eq(ev, &v.value)) {
            Err(format!(
                "Parameter '{}' value '{}' is not in the parameter space range.",
                self.name,
                v.value.to_display_string()
            ))
        } else {
            Ok(())
        }
    }
    fn iter(&self) -> Box<dyn NodeIterator> {
        Box::new(RangeListIterator {
            name: self.name.clone(),
            param_type: self.param_type,
            values: self.values.clone(),
            index: 0,
        })
    }
}

/// Wraps a parameter name + `RangeExpr`; computes values on demand.
struct RangeExprNode {
    name: String,
    range: RangeExpr,
}

impl Node for RangeExprNode {
    fn len(&self) -> u64 {
        self.range.len()
    }
    fn get(&self, index: u64, result: &mut TaskParameterSet) {
        let val = self
            .range
            .get(index as i64)
            .expect("caller must pass index < self.range.len()");
        result.insert(
            self.name.clone(),
            TaskParameterValue {
                param_type: TaskParameterType::Int,
                value: ExprValue::Int(val),
            },
        );
    }
    fn validate_containment(&self, params: &TaskParameterSet) -> Result<(), String> {
        let v = params.get(&self.name).ok_or_else(|| {
            format!(
                "Parameter '{}' not found in the provided parameters.",
                self.name
            )
        })?;
        match &v.value {
            ExprValue::Int(i) => {
                if self.range.contains(*i) {
                    Ok(())
                } else {
                    Err(format!(
                        "Parameter '{}' value '{}' is not in the parameter space range.",
                        self.name, i
                    ))
                }
            }
            _ => Err(format!(
                "Parameter '{}' value '{}' is not in the parameter space range.",
                self.name,
                v.value.to_display_string()
            )),
        }
    }
    fn iter(&self) -> Box<dyn NodeIterator> {
        Box::new(RangeExprIterator {
            name: self.name.clone(),
            range: self.range.clone(),
            index: 0,
        })
    }
}

/// Static NONCONTIGUOUS chunking: chunk `i` is the values at the indices
/// [`StaticLayout::bounds`] gives, built on demand.
struct StaticChunkNode {
    name: String,
    range: job::TaskParamRange<i64>,
    layout: StaticLayout,
}

impl StaticChunkNode {
    /// Whether `r` is one of the chunks.
    fn is_chunk(&self, r: &RangeExpr) -> bool {
        match &self.range {
            // A range expression's values are distinct, so only the chunk
            // holding `r`'s first value can equal it.
            job::TaskParamRange::RangeExpr(range) => r
                .get(0)
                .and_then(|first| range_expr_index_of(range, first))
                .is_some_and(|index| {
                    static_chunk(&self.range, &self.layout, self.layout.chunk_holding(index)) == *r
                }),
            // A list is already in memory, and may repeat a value.
            job::TaskParamRange::List(_) => (0..self.layout.num_chunks)
                .any(|i| static_chunk(&self.range, &self.layout, i) == *r),
        }
    }
}

impl Node for StaticChunkNode {
    fn len(&self) -> u64 {
        self.layout.num_chunks
    }
    fn get(&self, index: u64, result: &mut TaskParameterSet) {
        result.insert(
            self.name.clone(),
            TaskParameterValue {
                param_type: TaskParameterType::ChunkInt,
                value: ExprValue::RangeExpr(static_chunk(&self.range, &self.layout, index)),
            },
        );
    }
    fn validate_containment(&self, params: &TaskParameterSet) -> Result<(), String> {
        let v = params.get(&self.name).ok_or_else(|| {
            format!(
                "Parameter '{}' not found in the provided parameters.",
                self.name
            )
        })?;
        match &v.value {
            ExprValue::RangeExpr(r) => {
                // RangeExpr equality compares values (its representation is
                // canonical), so a caller handing back a chunk string the
                // iterator printed passes validation, however it was built.
                if self.is_chunk(r) {
                    Ok(())
                } else {
                    Err(format!(
                        "Parameter '{}' value '{}' is not a valid chunk in the parameter space.",
                        self.name, r
                    ))
                }
            }
            _ => Err(format!(
                "Parameter '{}' value '{}' is not in the parameter space range.",
                self.name,
                v.value.to_display_string()
            )),
        }
    }
    fn iter(&self) -> Box<dyn NodeIterator> {
        Box::new(StaticChunkIterator {
            name: self.name.clone(),
            range: self.range.clone(),
            layout: self.layout,
            index: 0,
        })
    }
}

/// Cartesian product of children (rightmost moves fastest).
struct ProductNode {
    children: Vec<Box<dyn Node>>,
    length: u64,
}

impl Node for ProductNode {
    fn len(&self) -> u64 {
        self.length
    }
    fn get(&self, mut index: u64, result: &mut TaskParameterSet) {
        for child in self.children.iter().rev() {
            let (child_index, rest) = product_digit(index, child.len());
            child.get(child_index, result);
            index = rest;
        }
    }
    fn validate_containment(&self, params: &TaskParameterSet) -> Result<(), String> {
        for child in &self.children {
            child.validate_containment(params)?;
        }
        Ok(())
    }
    fn iter(&self) -> Box<dyn NodeIterator> {
        Box::new(ProductIterator::new(&self.children))
    }
}

/// One step of a row-major product index, from the right: the index of a
/// factor of `len` values, and the index left for the factors to its left.
fn product_digit(index: u64, len: u64) -> (u64, u64) {
    (index % len, index / len)
}

/// Iterator for ProductNode that composes child iterators.
/// Children cycle through their values, the rightmost fastest. An adaptive
/// child is always the rightmost (see `parse_node_product`).
struct ProductIterator {
    children: Vec<ChildIterator>,
    started: bool,
}

struct ChildIterator {
    iter: Box<dyn NodeIterator>,
    current: TaskParameterSet,
}

impl ProductIterator {
    fn new(children: &[Box<dyn Node>]) -> Self {
        let children = children
            .iter()
            .map(|child| ChildIterator {
                iter: child.iter(),
                current: TaskParameterSet::new(),
            })
            .collect();
        Self {
            children,
            started: false,
        }
    }

    /// Advance the first value from each child. Returns false if any child is empty.
    fn initialize(&mut self) -> bool {
        for child in &mut self.children {
            if !child.iter.next(&mut child.current) {
                return false;
            }
        }
        true
    }
}

impl NodeIterator for ProductIterator {
    fn next(&mut self, result: &mut TaskParameterSet) -> bool {
        if !self.started {
            self.started = true;
            if !self.initialize() {
                return false;
            }
        } else {
            // Advance rightmost, carry left
            let mut carry = true;
            for child in self.children.iter_mut().rev() {
                if !carry {
                    break;
                }
                child.current.clear();
                if child.iter.next(&mut child.current) {
                    carry = false;
                } else {
                    // Exhausted — reset and advance to first value, carry continues
                    child.iter.reset();
                    if !child.iter.next(&mut child.current) {
                        return false;
                    }
                }
            }
            if carry {
                return false;
            }
        }
        for child in &self.children {
            result.extend(child.current.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        true
    }
    fn reset(&mut self) {
        self.started = false;
        for child in &mut self.children {
            child.iter.reset();
            child.current.clear();
        }
    }
}

/// Association: all children have the same length, indexed in lockstep.
struct AssociationNode {
    children: Vec<Box<dyn Node>>,
    length: u64,
}

impl Node for AssociationNode {
    fn len(&self) -> u64 {
        self.length
    }
    fn get(&self, index: u64, result: &mut TaskParameterSet) {
        for child in &self.children {
            child.get(index, result);
        }
    }
    fn validate_containment(&self, params: &TaskParameterSet) -> Result<(), String> {
        // Project `params` onto just this association's keys, so that
        // when this association is nested inside a parent (e.g. as a
        // child of a Product) the comparison ignores keys belonging to
        // sibling branches of the parent expression. Without this
        // projection, `params_equal` rejects every candidate on the
        // very first length check, since `params` carries the full
        // parameter set while `candidate` carries only this
        // association's children's keys.
        let assoc_keys: std::collections::HashSet<String> = {
            let mut ks = std::collections::HashSet::new();
            for child in &self.children {
                let mut sample = TaskParameterSet::new();
                child.get(0, &mut sample);
                for k in sample.keys() {
                    ks.insert(k.clone());
                }
            }
            ks
        };
        let projected: TaskParameterSet = params
            .iter()
            .filter(|(k, _)| assoc_keys.contains(*k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        // Linear scan: at least one index must match all children simultaneously
        for i in 0..self.length {
            let mut candidate = TaskParameterSet::new();
            for child in &self.children {
                child.get(i, &mut candidate);
            }
            if params_equal(&candidate, &projected) {
                return Ok(());
            }
        }
        // Build a display of the mismatched values
        let values: Vec<String> = projected
            .iter()
            .map(|(k, v)| format!("{}={}", k, v.value.to_display_string()))
            .collect();
        Err(format!(
            "The values {{{}}}, of an association expression in the combination expression, do not appear in the parameter space.",
            values.join(", ")
        ))
    }
    fn iter(&self) -> Box<dyn NodeIterator> {
        Box::new(AssociationIterator::new(&self.children))
    }
}

/// Iterator for AssociationNode: lockstep iteration of children.
struct AssociationIterator {
    children: Vec<ChildIterator>,
}

impl AssociationIterator {
    fn new(children: &[Box<dyn Node>]) -> Self {
        let children = children
            .iter()
            .map(|child| ChildIterator {
                iter: child.iter(),
                current: TaskParameterSet::new(),
            })
            .collect();
        Self { children }
    }
}

impl NodeIterator for AssociationIterator {
    fn next(&mut self, result: &mut TaskParameterSet) -> bool {
        for child in &mut self.children {
            child.current.clear();
            if !child.iter.next(&mut child.current) {
                return false;
            }
            result.extend(child.current.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        true
    }
    fn reset(&mut self) {
        for child in &mut self.children {
            child.iter.reset();
            child.current.clear();
        }
    }
}

/// Adaptive chunk node: produces chunks on the fly based on mutable `default_task_count`.
///
/// Holds the range as given, never its list of values: a NONCONTIGUOUS chunk
/// is a window of indices cut with [`noncontiguous_chunk`], and a CONTIGUOUS
/// chunk is taken from the range's [`IntervalGroup`]s.
struct AdaptiveChunkNode {
    name: String,
    range: job::TaskParamRange<i64>,
    total_len: u64,
    /// The interval groups, for CONTIGUOUS chunking only.
    groups: Option<Arc<[IntervalGroup]>>,
    default_task_count: Arc<AtomicU64>,
}

impl Node for AdaptiveChunkNode {
    fn len(&self) -> u64 {
        // Upper bound: one chunk per value. Actual count depends on runtime chunk size.
        // Used only for association length validation during construction.
        let dtc = self.default_task_count.load(Ordering::Relaxed).max(1);
        self.total_len.div_ceil(dtc)
    }
    fn get(&self, _index: u64, _result: &mut TaskParameterSet) {
        // Random access not supported — use iter() instead.
    }
    fn validate_containment(&self, params: &TaskParameterSet) -> Result<(), String> {
        let v = params.get(&self.name).ok_or_else(|| {
            format!(
                "Parameter '{}' not found in the provided parameters.",
                self.name
            )
        })?;
        match &v.value {
            ExprValue::RangeExpr(r) => {
                let subset = match &self.range {
                    job::TaskParamRange::RangeExpr(range) => range_expr_is_subset(r, range),
                    // `r`'s values are distinct, so this stops by the list's
                    // length plus one, however long `r` is.
                    job::TaskParamRange::List(values) => {
                        let valid: HashSet<i64> = values.iter().copied().collect();
                        r.iter().all(|val| valid.contains(&val))
                    }
                };
                if subset {
                    Ok(())
                } else {
                    Err(format!(
                        "Parameter '{}' value '{}' is not a subset of the range in the parameter space.",
                        self.name, r
                    ))
                }
            }
            _ => Err(format!(
                "Parameter '{}' value '{}' is not in the parameter space range.",
                self.name,
                v.value.to_display_string()
            )),
        }
    }
    fn iter(&self) -> Box<dyn NodeIterator> {
        Box::new(AdaptiveChunkIterator {
            name: self.name.clone(),
            range: self.range.clone(),
            total_len: self.total_len,
            groups: self.groups.clone(),
            default_task_count: self.default_task_count.clone(),
            cursor: 0,
            group: 0,
        })
    }
}

/// Iterator for adaptive chunk nodes.
struct AdaptiveChunkIterator {
    name: String,
    range: job::TaskParamRange<i64>,
    total_len: u64,
    groups: Option<Arc<[IntervalGroup]>>,
    default_task_count: Arc<AtomicU64>,
    /// NONCONTIGUOUS: the index of the next value. CONTIGUOUS: the offset of
    /// the next value within group `group`.
    cursor: u64,
    group: usize,
}

impl AdaptiveChunkIterator {
    /// The next NONCONTIGUOUS chunk: the next `chunk_size` values, or all
    /// that remain.
    fn next_noncontiguous(&mut self, chunk_size: u64) -> Option<RangeExpr> {
        if self.cursor >= self.total_len {
            return None;
        }
        // Saturating: any chunk size, up to u64::MAX, is valid.
        let end = self.cursor.saturating_add(chunk_size).min(self.total_len);
        let chunk = match noncontiguous_chunk(&self.range, self.cursor, end) {
            Ok(chunk) => {
                self.cursor = end;
                chunk
            }
            // CHUNK[INT] values are within the range value bound (checked by
            // `StepParameterSpaceIterator::new_inner`), so the error is the
            // run cap: these values' canonical form has more than
            // MAX_RANGE_EXPR_CHUNKS runs, which takes more than
            // MAX_RANGE_EXPR_CHUNKS values. Shorten the chunk to
            // MAX_RANGE_EXPR_CHUNKS values, which always fit.
            Err(_) => {
                let end = self
                    .cursor
                    .saturating_add(MAX_RANGE_EXPR_CHUNKS as u64)
                    .min(end);
                let chunk = noncontiguous_chunk(&self.range, self.cursor, end)
                    .expect("MAX_RANGE_EXPR_CHUNKS values fit the run cap");
                self.cursor = end;
                chunk
            }
        };
        Some(chunk)
    }

    /// The next CONTIGUOUS chunk: up to `chunk_size` values from the current
    /// interval.
    fn next_contiguous(&mut self, groups: &[IntervalGroup], chunk_size: u64) -> Option<RangeExpr> {
        loop {
            let group = groups.get(self.group)?;
            if self.cursor < group.value_count() {
                let chunk = match *group {
                    IntervalGroup::Interval { first, .. } => {
                        let take = chunk_size.min(group.value_count() - self.cursor);
                        // Within the interval, whose values are below
                        // CHUNK_INT_VALUE_BOUND, so these fit i64.
                        let start = first + self.cursor as i64;
                        self.cursor += take;
                        contiguous_chunk(start, start + (take - 1) as i64)
                    }
                    // Each value is an interval of its own.
                    IntervalGroup::Singles { .. } => {
                        let chunk = group.chunk(self.cursor, 1);
                        self.cursor += 1;
                        chunk
                    }
                };
                return Some(chunk);
            }
            self.group += 1;
            self.cursor = 0;
        }
    }
}

impl NodeIterator for AdaptiveChunkIterator {
    fn next(&mut self, result: &mut TaskParameterSet) -> bool {
        let chunk_size = self.default_task_count.load(Ordering::Relaxed).max(1);
        let chunk = match self.groups.clone() {
            Some(groups) => self.next_contiguous(&groups, chunk_size),
            None => self.next_noncontiguous(chunk_size),
        };
        let Some(chunk) = chunk else {
            return false;
        };
        result.insert(
            self.name.clone(),
            TaskParameterValue {
                param_type: TaskParameterType::ChunkInt,
                value: ExprValue::RangeExpr(chunk),
            },
        );
        true
    }
    fn reset(&mut self) {
        self.cursor = 0;
        self.group = 0;
    }
}

// ── Public API ──

/// Lazy iterator over a resolved step parameter space.
pub struct StepParameterSpaceIterator {
    root: Box<dyn Node>,
    names: HashSet<String>,
    /// The number of items `Iterator::next` has returned since the last
    /// reset; for a random-access walk, also the index of the next one.
    current_index: u64,
    adaptive: bool,
    adaptive_chunk_size: Option<Arc<AtomicU64>>,
    node_iter: Option<Box<dyn NodeIterator>>,
    chunks_param_name: Option<String>,
    /// Effective chunk size for a non-adaptive chunked space. `None` when the space has
    /// no chunked parameter. Adaptive spaces read `adaptive_chunk_size` instead, since
    /// theirs is mutable.
    chunk_size: Option<u64>,
    /// True when iteration must be sequential (adaptive or contiguous chunking).
    sequential: bool,
}

impl StepParameterSpaceIterator {
    /// Construct from a resolved `StepParameterSpace`.
    ///
    /// Among other errors, fails when the space has more than one `CHUNK[INT]`
    /// parameter (`create_job` never builds one; the error names the first
    /// two), and when static `NONCONTIGUOUS` chunking would build a chunk with
    /// more than [`openjd_expr::MAX_RANGE_EXPR_CHUNKS`] runs in canonical form,
    /// which no `RangeExpr` can hold (the error names the parameter and the
    /// chunk).
    pub fn new(space: &job::StepParameterSpace) -> Result<Self, ModelError> {
        Self::new_inner(space, None)
    }

    /// Create with an explicit chunk task count override.
    /// When `Some(1)`, disables adaptive chunking and counts individual tasks.
    pub fn new_with_chunk_override(
        space: &job::StepParameterSpace,
        override_count: Option<u64>,
    ) -> Result<Self, ModelError> {
        Self::new_inner(space, override_count)
    }

    fn new_inner(
        space: &job::StepParameterSpace,
        chunk_override: Option<u64>,
    ) -> Result<Self, ModelError> {
        // `create_job` never emits more than one CHUNK[INT] parameter, nor one with a
        // value of magnitude 2^62 or more (CHUNK_INT_VALUE_BOUND, which keeps the
        // chunking arithmetic exact), but `StepParameterSpace` is publicly constructible
        // and deserializable, so check both here. A second CHUNK[INT] has nowhere to go:
        // the chunk metadata below describes one parameter, so a second would be chunked
        // statically, missing from that metadata, with its `targetRuntimeSeconds`
        // dropped without a signal.
        let mut chunked: Option<(&String, &job::ResolvedChunks)> = None;
        for (name, param) in &space.task_parameter_definitions {
            if let job::TaskParameter::ChunkInt { range, chunks } = param {
                if let Some((first, _)) = chunked {
                    return Err(ModelError::DecodeValidation(format!(
                        "Task parameters '{first}' and '{name}' are both CHUNK[INT]: only one \
                         CHUNK[INT] parameter is allowed per step."
                    )));
                }
                check_chunk_int_value_bound(name, range)?;
                chunked = Some((name, chunks));
            }
        }
        let names: HashSet<String> = space.task_parameter_definitions.keys().cloned().collect();

        if space.task_parameter_definitions.is_empty() {
            return Ok(Self {
                root: Box::new(ZeroDimSpaceNode),
                names,
                current_index: 0,
                adaptive: false,
                adaptive_chunk_size: None,
                node_iter: None,
                chunks_param_name: None,
                chunk_size: None,
                sequential: false,
            });
        }

        let expr = space.combination.as_deref().unwrap_or("*");

        // The chunked parameter (at most one, enforced above), its effective chunk size,
        // and whether it is adaptive. Name and size are reported for any chunked space;
        // only adaptive gets the mutable Arc, because only an adaptive size can change
        // part-way through iteration.
        let mut chunks_param_name: Option<String> = None;
        let mut chunk_size: Option<u64> = None;
        let mut adaptive_info: Option<(String, Arc<AtomicU64>)> = None;
        if let Some((name, chunks)) = chunked {
            let effective = chunk_override.unwrap_or(chunks.default_task_count).max(1);
            chunks_param_name = Some(name.clone());
            chunk_size = Some(effective);
            // An override pins the size, which rules out adaptive.
            if chunk_override.is_none() && chunks.target_runtime_seconds.is_some_and(|t| t > 0) {
                adaptive_info = Some((name.clone(), Arc::new(AtomicU64::new(effective))));
            }
        }

        let root = if expr.trim() == "*" {
            // Default: no explicit combination — product of all params in definition order
            let mut children: Vec<Box<dyn Node>> = Vec::new();
            let mut adaptive_idx = None;
            for (i, name) in space.task_parameter_definitions.keys().enumerate() {
                if adaptive_info.as_ref().is_some_and(|(n, _)| n == name) {
                    adaptive_idx = Some(i);
                }
                children.push(make_leaf_node(name, space, &adaptive_info, chunk_override)?);
            }
            // Move adaptive child to the end (innermost/fastest-varying) to match Python
            if let Some(idx) = adaptive_idx {
                let child = children.remove(idx);
                children.push(child);
            }
            if children.len() == 1 {
                // SAFETY: We just checked len() == 1, so into_iter().next() always
                // returns Some. Using into_iter avoids an unwrap on pop().
                children
                    .into_iter()
                    .next()
                    .expect("non-empty vec with len 1")
            } else {
                let length = checked_product_len(&children)?;
                Box::new(ProductNode { children, length })
            }
        } else {
            let tokens = tokenize(expr);
            parse_node_expr(&tokens, space, &adaptive_info, chunk_override)?
        };

        let adaptive = adaptive_info.is_some();
        let adaptive_chunk_size = adaptive_info.map(|(_, rc)| rc);

        // Which path `Iterator::next` takes. Contiguous chunking stays sequential here
        // even though it supports random access: `get` locates a chunk by binary search
        // over the range's interval groups, O(log G) per index, while the node iterator
        // walks the groups in O(1) per chunk. Random access is gated separately, on
        // `adaptive` alone.
        let contiguous = chunked
            .is_some_and(|(_, chunks)| chunks.range_constraint == RangeConstraint::Contiguous);
        let needs_sequential = adaptive || contiguous;
        let node_iter = if needs_sequential {
            Some(root.iter())
        } else {
            None
        };

        Ok(Self {
            root,
            names,
            current_index: 0,
            adaptive,
            adaptive_chunk_size,
            node_iter,
            chunks_param_name,
            chunk_size,
            sequential: needs_sequential,
        })
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn names(&self) -> &HashSet<String> {
        &self.names
    }

    /// The number of task parameter sets in the space: tasks, or chunks
    /// for a chunked parameter. 0 for adaptive chunking, where the count
    /// depends on chunk sizes chosen during iteration.
    ///
    /// A `u64` rather than a `usize`, so the count is exact on every
    /// target: a range expression is symbolic, and on a 32-bit target such
    /// as wasm32 a space can hold more tasks than a `usize` can count (for
    /// example `"1-5000000000"`). For the same reason the type is not an
    /// [`ExactSizeIterator`]; its `Iterator::size_hint` is exact only when
    /// the remaining count fits a `usize`.
    pub fn len(&self) -> u64 {
        if self.adaptive {
            0
        } else {
            self.root.len()
        }
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn is_empty(&self) -> bool {
        if self.adaptive {
            false
        } else {
            self.root.len() == 0
        }
    }

    /// Random access to a specific task parameter set by index.
    ///
    /// Returns `None` for out-of-bounds, and for adaptive chunking, where the chunk at a
    /// given index is not a function of the index alone. Gated on `adaptive` rather than
    /// `sequential`: contiguous chunking prefers sequential *iteration* for cost reasons
    /// but can still answer for a single index.
    ///
    /// The index is a `u64` like [`len`](Self::len), so every task is
    /// reachable on 32-bit targets too.
    pub fn get(&self, index: u64) -> Option<TaskParameterSet> {
        if self.adaptive {
            return None;
        }
        if index >= self.root.len() {
            return None;
        }
        let mut result = TaskParameterSet::new();
        self.root.get(index, &mut result);
        Some(result)
    }

    /// Check if a parameter set is contained in this space.
    pub fn contains(&self, params: &TaskParameterSet) -> bool {
        self.validate_containment(params).is_ok()
    }

    /// Validate that a parameter set is contained in this space.
    /// Returns a detailed error message if not.
    pub fn validate_containment(&self, params: &TaskParameterSet) -> Result<(), String> {
        let mut params_keys: Vec<&str> = params.keys().map(|s| s.as_str()).collect();
        let mut space_keys: Vec<&str> = self.names.iter().map(|s| s.as_str()).collect();
        params_keys.sort();
        space_keys.sort();
        if params_keys != space_keys {
            return Err(format!(
                "Task parameter names {:?} do not match the parameter space names {:?}.",
                params_keys, space_keys
            ));
        }
        self.root.validate_containment(params)
    }

    /// Whether adaptive chunking is active.
    pub fn chunks_adaptive(&self) -> bool {
        self.adaptive
    }

    /// The parameter name used for chunking, if any.
    pub fn chunks_parameter_name(&self) -> Option<&str> {
        self.chunks_param_name.as_deref()
    }

    /// The chunk size of the chunked parameter, if any: the chunk override, else its
    /// `defaultTaskCount`, raised to at least 1. For adaptive chunking, the current
    /// size as last set by `set_chunks_default_task_count`, which may be 0 (chunking
    /// treats 0 as 1).
    pub fn chunks_default_task_count(&self) -> Option<u64> {
        match &self.adaptive_chunk_size {
            // Adaptive: read the live value, which `set_chunks_default_task_count` may
            // have changed since construction.
            Some(a) => Some(a.load(Ordering::Relaxed)),
            // Non-adaptive: the template's size, or the override that replaced it.
            None => self.chunk_size,
        }
    }

    /// Update the chunk size for adaptive chunking; a no-op for a
    /// non-adaptive space. Any value is accepted: 0 acts as 1, and a size
    /// beyond the values that remain (up to `u64::MAX`) makes the next
    /// chunk take all of them (for CONTIGUOUS, the rest of its interval).
    /// The exception is a NONCONTIGUOUS chunk whose canonical form would
    /// have more than 50,000 runs: it is shortened to 50,000 values.
    pub fn set_chunks_default_task_count(&mut self, value: u64) {
        if let Some(ref a) = self.adaptive_chunk_size {
            a.store(value, Ordering::Relaxed);
            // The Arc<AtomicU64> propagates to the live iterator — no reset needed.
        }
    }

    /// Rewind the iterator to the beginning so a fresh `Iterator::next`
    /// walk yields the same elements again.
    ///
    /// It always resets the count of items returned (which `size_hint`
    /// reads, and which is the random-access cursor `Iterator::next` uses
    /// for a non-sequential iterator) to 0. For sequential (adaptive or
    /// CONTIGUOUS) iterators it also resets the inner node iterator. The
    /// adaptive `Arc<AtomicU64>`
    /// chunk size is preserved across resets — `reset()` does not undo
    /// `set_chunks_default_task_count`.
    pub fn reset(&mut self) {
        self.current_index = 0;
        if let Some(iter) = self.node_iter.as_mut() {
            iter.reset();
        }
    }
}

fn params_equal(a: &TaskParameterSet, b: &TaskParameterSet) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().all(|(k, v)| {
        b.get(k)
            .is_some_and(|bv| expr_value_eq(&v.value, &bv.value))
    })
}

fn expr_value_eq(a: &ExprValue, b: &ExprValue) -> bool {
    match (a, b) {
        (ExprValue::Int(x), ExprValue::Int(y)) => x == y,
        (ExprValue::Float(x), ExprValue::Float(y)) => x.value() == y.value(),
        (ExprValue::String(x), ExprValue::String(y)) => x == y,
        (ExprValue::RangeExpr(x), ExprValue::RangeExpr(y)) => x == y,
        (ExprValue::Path { value: x, .. }, ExprValue::Path { value: y, .. }) => x == y,
        (ExprValue::String(x), ExprValue::Path { value: y, .. }) => x == y,
        (ExprValue::Path { value: x, .. }, ExprValue::String(y)) => x == y,
        _ => false,
    }
}

impl Iterator for StepParameterSpaceIterator {
    type Item = TaskParameterSet;
    fn next(&mut self) -> Option<TaskParameterSet> {
        if self.sequential {
            let iter = self.node_iter.as_mut()?;
            let mut result = TaskParameterSet::new();
            if !iter.next(&mut result) {
                return None;
            }
            // Counted so `size_hint` stays exact on this path too.
            self.current_index += 1;
            Some(result)
        } else {
            let item = self.get(self.current_index)?;
            self.current_index += 1;
            Some(item)
        }
    }

    /// The number of remaining items, exactly, when it fits a `usize`. On
    /// a 32-bit target a larger count gives `(usize::MAX, None)`: a true
    /// bound, never a wrong count. Adaptive chunking gives `(0, None)`.
    /// [`StepParameterSpaceIterator::len`] is the exact count on every
    /// target.
    fn size_hint(&self) -> (usize, Option<usize>) {
        if self.adaptive {
            (0, None)
        } else {
            size_hint_for(self.root.len().saturating_sub(self.current_index))
        }
    }
}

/// The `Iterator::size_hint` for `remaining` items: exact when it fits a
/// `usize`, otherwise the true bound `(usize::MAX, None)`.
fn size_hint_for(remaining: u64) -> (usize, Option<usize>) {
    size_hint_in(remaining, usize::MAX)
}

/// [`size_hint_for`] with the width of `usize` as a parameter (`max` is
/// its largest value), so the 32-bit case can be tested on any host.
fn size_hint_in<T: TryFrom<u64> + Copy>(remaining: u64, max: T) -> (T, Option<T>) {
    match T::try_from(remaining) {
        Ok(n) => (n, Some(n)),
        Err(_) => (max, None),
    }
}

// ── Node construction from combination expression ──

fn parse_node_expr(
    tokens: &[String],
    space: &job::StepParameterSpace,
    adaptive_info: &Option<(String, Arc<AtomicU64>)>,
    chunk_override: Option<u64>,
) -> Result<Box<dyn Node>, ModelError> {
    let mut pos = 0;
    let result = parse_node_product(tokens, &mut pos, space, adaptive_info, chunk_override)?;
    if pos < tokens.len() {
        return Err(ModelError::DecodeValidation(format!(
            "Unexpected token '{}' in combination expression",
            tokens[pos]
        )));
    }
    Ok(result)
}

fn parse_node_product(
    tokens: &[String],
    pos: &mut usize,
    space: &job::StepParameterSpace,
    adaptive_info: &Option<(String, Arc<AtomicU64>)>,
    chunk_override: Option<u64>,
) -> Result<Box<dyn Node>, ModelError> {
    // An adaptive CHUNK[INT] child of a product moves to the end (innermost,
    // fastest-varying), as with no combination expression: its chunk sizes can
    // change during iteration, so every other combination runs before its next
    // chunk. This matches the Python reference.
    let is_adaptive = |pos: usize| {
        adaptive_info
            .as_ref()
            .is_some_and(|(name, _)| tokens.get(pos) == Some(name))
    };
    let mut adaptive_idx = is_adaptive(*pos).then_some(0);
    let mut children = vec![parse_node_element(
        tokens,
        pos,
        space,
        adaptive_info,
        chunk_override,
    )?];
    while *pos < tokens.len() && tokens[*pos] == "*" {
        *pos += 1;
        if is_adaptive(*pos) {
            adaptive_idx = Some(children.len());
        }
        children.push(parse_node_element(
            tokens,
            pos,
            space,
            adaptive_info,
            chunk_override,
        )?);
    }
    if let Some(idx) = adaptive_idx {
        let child = children.remove(idx);
        children.push(child);
    }
    if children.len() == 1 {
        // SAFETY: We just checked len() == 1, so into_iter().next() always
        // returns Some. Using into_iter avoids an unwrap on pop().
        Ok(children
            .into_iter()
            .next()
            .expect("non-empty vec with len 1"))
    } else {
        let length = checked_product_len(&children)?;
        Ok(Box::new(ProductNode { children, length }))
    }
}

fn parse_node_element(
    tokens: &[String],
    pos: &mut usize,
    space: &job::StepParameterSpace,
    adaptive_info: &Option<(String, Arc<AtomicU64>)>,
    chunk_override: Option<u64>,
) -> Result<Box<dyn Node>, ModelError> {
    if *pos >= tokens.len() {
        return Err(ModelError::DecodeValidation(
            "Unexpected end of combination expression".into(),
        ));
    }
    if tokens[*pos] == "(" {
        *pos += 1;
        let mut children = vec![parse_node_product(
            tokens,
            pos,
            space,
            adaptive_info,
            chunk_override,
        )?];
        while *pos < tokens.len() && tokens[*pos] == "," {
            *pos += 1;
            children.push(parse_node_product(
                tokens,
                pos,
                space,
                adaptive_info,
                chunk_override,
            )?);
        }
        if *pos >= tokens.len() || tokens[*pos] != ")" {
            return Err(ModelError::DecodeValidation(
                "Missing closing parenthesis in combination".into(),
            ));
        }
        *pos += 1;
        let length = children[0].len();
        for child in children.iter().skip(1) {
            if child.len() != length {
                return Err(ModelError::DecodeValidation(format!(
                    "Associative combination: all members must have the same number of values, got {} and {}",
                    length, child.len()
                )));
            }
        }
        if children.len() == 1 {
            Err(ModelError::DecodeValidation(
                "Association expression must have more than one term.".into(),
            ))
        } else {
            Ok(Box::new(AssociationNode { children, length }))
        }
    } else {
        let name = &tokens[*pos];
        *pos += 1;
        make_leaf_node(name, space, adaptive_info, chunk_override)
    }
}

/// Create a leaf node for a parameter name from the resolved definitions.
fn make_leaf_node(
    name: &str,
    space: &job::StepParameterSpace,
    adaptive_info: &Option<(String, Arc<AtomicU64>)>,
    chunk_override: Option<u64>,
) -> Result<Box<dyn Node>, ModelError> {
    let param = space.task_parameter_definitions.get(name).ok_or_else(|| {
        ModelError::DecodeValidation(format!(
            "Unknown parameter '{name}' in combination expression"
        ))
    })?;

    match param {
        job::TaskParameter::Int { range } => match range {
            job::TaskParamRange::List(v) => Ok(Box::new(RangeListNode {
                name: name.to_string(),
                param_type: TaskParameterType::Int,
                values: v.iter().map(|&i| ExprValue::Int(i)).collect(),
            })),
            job::TaskParamRange::RangeExpr(r) => Ok(Box::new(RangeExprNode {
                name: name.to_string(),
                range: r.clone(),
            })),
        },
        job::TaskParameter::Float { range } => Ok(Box::new(RangeListNode {
            name: name.to_string(),
            param_type: TaskParameterType::Float,
            // Cloned rather than rebuilt from the f64: the element already carries
            // the spelling §7.5 asks for, and `Float64::new` would drop it.
            values: range.iter().cloned().map(ExprValue::Float).collect(),
        })),
        job::TaskParameter::String { range } => Ok(Box::new(RangeListNode {
            name: name.to_string(),
            param_type: TaskParameterType::String,
            values: range.iter().map(|s| ExprValue::String(s.clone())).collect(),
        })),
        job::TaskParameter::Path { range } => Ok(Box::new(RangeListNode {
            name: name.to_string(),
            param_type: TaskParameterType::Path,
            values: range.iter().map(|s| ExprValue::String(s.clone())).collect(),
        })),
        job::TaskParameter::ChunkInt { range, chunks } => {
            make_chunk_node(name, range, chunks, adaptive_info, chunk_override)
        }
    }
}

/// Build a chunk node from a range and chunk config. Creates `AdaptiveChunkNode` when
/// `target_runtime_seconds > 0`, `ContiguousChunkNode` for contiguous static chunking,
/// or `StaticChunkNode` for noncontiguous static chunking.
fn make_chunk_node(
    name: &str,
    range: &job::TaskParamRange<i64>,
    chunks: &job::ResolvedChunks,
    adaptive_info: &Option<(String, Arc<AtomicU64>)>,
    chunk_override: Option<u64>,
) -> Result<Box<dyn Node>, ModelError> {
    // Check if this parameter should use adaptive chunking
    if let Some((adaptive_name, rc)) = adaptive_info {
        if adaptive_name == name {
            let groups = (chunks.range_constraint == RangeConstraint::Contiguous)
                .then(|| interval_groups(range).into());
            return Ok(Box::new(AdaptiveChunkNode {
                name: name.to_string(),
                range: range.clone(),
                total_len: range_len(range),
                groups,
                default_task_count: rc.clone(),
            }));
        }
    }

    // Use override if provided, otherwise use the template's default
    let default_task_count = chunk_override.unwrap_or(chunks.default_task_count).max(1);

    let total_len = range_len(range);
    if total_len == 0 {
        return Ok(Box::new(RangeListNode {
            name: name.to_string(),
            param_type: TaskParameterType::ChunkInt,
            values: Vec::new(),
        }));
    }

    // Contiguous chunking must respect gaps in the source range
    if chunks.range_constraint == RangeConstraint::Contiguous {
        return Ok(Box::new(ContiguousChunkNode::new(
            name.to_string(),
            range,
            default_task_count,
        )));
    }

    let layout = StaticLayout::new(total_len, default_task_count);
    check_noncontiguous_chunks_fit(name, range, &layout)?;

    Ok(Box::new(StaticChunkNode {
        name: name.to_string(),
        range: range.clone(),
        layout,
    }))
}

/// The number of values in a task parameter range.
fn range_len(range: &job::TaskParamRange<i64>) -> u64 {
    match range {
        job::TaskParamRange::List(v) => list_len(v),
        job::TaskParamRange::RangeExpr(r) => r.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Counts beyond a 32-bit usize ──
    //
    // Counts and indices are u64 on every target, so these exercise on any
    // host the arithmetic a wasm32 build runs. The ranges are built from
    // text, so nothing lists their values.

    #[test]
    fn size_hint_is_a_true_bound_at_a_32_bit_width() {
        // A 32-bit usize cannot hold 2^32 or more: the hint must say "at
        // least u32::MAX, upper bound unknown", never a wrapped count.
        assert_eq!(size_hint_in(1 << 32, u32::MAX), (u32::MAX, None));
        assert_eq!(size_hint_in(5_000_000_000, u32::MAX), (u32::MAX, None));
        assert_eq!(
            size_hint_in(u64::from(u32::MAX), u32::MAX),
            (u32::MAX, Some(u32::MAX))
        );
        assert_eq!(size_hint_in(7, u32::MAX), (7, Some(7)));
        assert_eq!(
            size_hint_in(5_000_000_000, u64::MAX),
            (5_000_000_000, Some(5_000_000_000))
        );
        // And the target's own width.
        #[cfg(target_pointer_width = "32")]
        assert_eq!(size_hint_for(5_000_000_000), (usize::MAX, None));
        #[cfg(target_pointer_width = "64")]
        {
            let n = usize::try_from(5_000_000_000u64).unwrap();
            assert_eq!(size_hint_for(5_000_000_000), (n, Some(n)));
        }
    }

    #[test]
    fn contiguous_counts_and_chunks_beyond_2_pow_32() {
        // 1-5000000000 in chunks of 1e9: five chunks. A usize count on
        // wasm32 truncated the interval to 705032704 values.
        let space = make_space(
            vec![("Frame", static_chunk_param("1-5000000000", 1_000_000_000))],
            None,
        );
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert_eq!(iter.len(), 5);
        let chunks: Vec<String> = (0..5).map(|i| chunk_of(&iter, i)).collect();
        assert_eq!(
            chunks,
            [
                "1-1000000000",
                "1000000001-2000000000",
                "2000000001-3000000000",
                "3000000001-4000000000",
                "4000000001-5000000000",
            ]
        );
        assert_eq!(chunks_via_iteration(&space), chunks);
    }

    #[test]
    fn one_task_per_value_counts_2_pow_32() {
        // 1-4294967296 one value per chunk: 2^32 tasks, which a 32-bit
        // usize count wrapped to 0.
        let space = make_space(vec![("Frame", static_chunk_param("1-4294967296", 1))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert_eq!(iter.len(), 1 << 32);
        assert_eq!(chunk_of(&iter, 0), "1-1");
        assert_eq!(chunk_of(&iter, (1 << 32) - 1), "4294967296-4294967296");
        assert!(iter.get(1 << 32).is_none());
        let noncontiguous = make_space(
            vec![("Frame", noncontiguous_static_chunk_param("1-4294967296", 1))],
            None,
        );
        let iter = StepParameterSpaceIterator::new(&noncontiguous).unwrap();
        assert_eq!(iter.len(), 1 << 32);
        assert_eq!(chunk_of(&iter, (1 << 32) - 1), "4294967296");
    }

    #[test]
    fn a_default_task_count_beyond_2_pow_32_is_kept() {
        // 4294967297 would truncate to 1 as a 32-bit usize.
        let space = make_space(
            vec![("Frame", static_chunk_param("1-5000000000", 4_294_967_297))],
            None,
        );
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert_eq!(iter.len(), 2);
        assert_eq!(iter.chunks_default_task_count(), Some(4_294_967_297));
        assert_eq!(
            chunks_via_iteration(&space),
            ["1-2500000000", "2500000001-5000000000"]
        );
    }

    #[test]
    fn iterator_size_hint_beyond_2_pow_32() {
        // The iterator's own size_hint, not just the helper: on a 32-bit
        // target 5e9 remaining items must be "at least usize::MAX", never a
        // truncated 705032704. Run on wasm32-wasip1 to check the 32-bit arm.
        for (expr, constraint) in [
            ("1-5000000000", "contiguous"),
            ("1-5000000000", "noncontiguous"),
        ] {
            let param = match constraint {
                "contiguous" => static_chunk_param(expr, 1),
                _ => noncontiguous_static_chunk_param(expr, 1),
            };
            let space = make_space(vec![("Frame", param)], None);
            let mut iter = StepParameterSpaceIterator::new(&space).unwrap();
            assert_eq!(iter.len(), 5_000_000_000, "{constraint}");
            for remaining in [5_000_000_000u64, 4_999_999_999] {
                #[cfg(target_pointer_width = "32")]
                {
                    assert!(remaining > u64::from(u32::MAX));
                    assert_eq!(iter.size_hint(), (usize::MAX, None), "{constraint}");
                }
                #[cfg(target_pointer_width = "64")]
                {
                    let n = usize::try_from(remaining).unwrap();
                    assert_eq!(iter.size_hint(), (n, Some(n)), "{constraint}");
                }
                iter.next();
            }
        }
    }

    #[test]
    fn contiguous_containment_and_adaptive_walk_past_2_pow_32() {
        // Interval offsets and the adaptive cursor past 2^32 (they wrapped
        // as 32-bit usizes). Thread-free, so it also runs on wasm32-wasip1.
        let chunk = |s: &str| -> TaskParameterSet {
            let r: RangeExpr = s.parse().unwrap();
            [(
                "Frame".to_string(),
                TaskParameterValue {
                    param_type: TaskParameterType::ChunkInt,
                    value: ExprValue::RangeExpr(r.with_contiguous(true)),
                },
            )]
            .into_iter()
            .collect()
        };
        let space = make_space(vec![("Frame", static_chunk_param("1-5000000000", 1))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert!(iter.contains(&chunk("4294967297-4294967297")));
        assert!(iter.contains(&chunk("5000000000-5000000000")));
        assert!(!iter.contains(&chunk("4294967297-4294967298")));

        let mut adaptive = match static_chunk_param("1-5000000000", 1) {
            job::TaskParameter::ChunkInt { range, mut chunks } => {
                chunks.target_runtime_seconds = Some(60);
                job::TaskParameter::ChunkInt { range, chunks }
            }
            other => other,
        };
        let space = make_space(vec![("Frame", adaptive.clone())], None);
        let mut iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert!(iter.chunks_adaptive());
        iter.set_chunks_default_task_count(1 << 32);
        let mut walked = Vec::new();
        for set in iter.by_ref() {
            match &set["Frame"].value {
                ExprValue::RangeExpr(r) => walked.push(r.to_string()),
                other => panic!("expected a chunk, got {other:?}"),
            }
        }
        assert_eq!(walked, ["1-4294967296", "4294967297-5000000000"]);
        // NONCONTIGUOUS adaptive: the cursor is an index past 2^32.
        if let job::TaskParameter::ChunkInt { chunks, .. } = &mut adaptive {
            chunks.range_constraint = RangeConstraint::Noncontiguous;
        }
        let space = make_space(vec![("Frame", adaptive)], None);
        let mut iter = StepParameterSpaceIterator::new(&space).unwrap();
        iter.set_chunks_default_task_count((1 << 32) + 1);
        let walked: Vec<String> = iter
            .map(|set| set["Frame"].value.to_display_string())
            .collect();
        assert_eq!(walked, ["1-4294967297", "4294967298-5000000000"]);
    }

    #[test]
    fn size_hint_tracks_a_contiguous_walk() {
        let space = make_space(vec![("Frame", static_chunk_param("1-10", 3))], None);
        let mut iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert_eq!(iter.size_hint(), (4, Some(4)));
        iter.next();
        assert_eq!(iter.size_hint(), (3, Some(3)));
        iter.by_ref().for_each(drop);
        assert_eq!(iter.size_hint(), (0, Some(0)));
        iter.reset();
        assert_eq!(iter.size_hint(), (4, Some(4)));
    }

    /// The chunk string at `index`, via random access.
    fn chunk_of(iter: &StepParameterSpaceIterator, index: u64) -> String {
        match &iter.get(index).expect("index within bounds")["Frame"].value {
            ExprValue::RangeExpr(r) => r.to_string(),
            other => panic!("expected a chunk, got {other:?}"),
        }
    }

    /// A NONCONTIGUOUS chunk is written in the canonical form of Template
    /// Schemas §3.4.1.1.1 (§3.4.1.5 rangeConstraint). Where the Python
    /// reference's `IntRangeExpr.from_list` writes a different string, the
    /// case is marked; see `specs/model/parameter-space.md`.
    #[test]
    fn test_noncontiguous_chunk_rendering_is_canonical() {
        // A list chunk goes through `from_values`; a range-expression chunk
        // is a slice, which must write the same string.
        let render = |vals: &[i64]| {
            let list = job::TaskParamRange::List(vals.to_vec());
            let text = noncontiguous_chunk(&list, 0, vals.len() as u64)
                .unwrap()
                .to_string();
            let expr =
                job::TaskParamRange::RangeExpr(RangeExpr::from_values(vals.to_vec()).unwrap());
            let len = range_len(&expr);
            assert_eq!(
                noncontiguous_chunk(&expr, 0, len).unwrap().to_string(),
                text
            );
            text
        };
        assert_eq!(render(&[1]), "1");
        assert_eq!(render(&[5]), "5");
        assert_eq!(render(&[1, 3]), "1,3");
        assert_eq!(render(&[7, 8]), "7,8");
        assert_eq!(render(&[1, 2, 3]), "1-3");
        assert_eq!(render(&[2, 4, 6]), "2-6:2");
        // The from_list table from the Python reference's own test suite
        // (test_range_expr.py); the canonical form agrees with it.
        assert_eq!(render(&[1, 2, 3, 4, 5, 7]), "1-5,7");
        assert_eq!(render(&[9, 0, 3, 2, 8, 10, 1, 4, 7, 6, 5]), "0-10");
        assert_eq!(render(&[1, 3, 5, 6, 7, 8, 10, 13, 16]), "1-5:2,6-8,10-16:3");
        assert_eq!(render(&[1, 3, 5, 10]), "1-5:2,10");
        assert_eq!(render(&[1, 1, 1]), "1");
        assert_eq!(render(&[9, 8, 7, 6]), "6-9");
        // A value that cannot start a run of three is written alone, and the
        // next run starts at the value after it, so the second value of a
        // pair can start a run. (Python's from_list consumes such a pair
        // whole and writes "1,2,4,6", "1,3,4,5", "1-3,5,7,8,9", and
        // "1,2,4-8:2".)
        assert_eq!(render(&[1, 2, 4, 6]), "1,2-6:2");
        assert_eq!(render(&[1, 3, 4, 5]), "1,3-5");
        assert_eq!(render(&[1, 2, 3, 5, 7, 8, 9]), "1-3,5,7-9");
        assert_eq!(render(&[1, 2, 4, 6, 8]), "1,2-8:2");
        // Negative values render with the same rules.
        assert_eq!(render(&[-5, -3, -1]), "-5--1:2");
        assert_eq!(render(&[-3, -2]), "-3,-2");
        assert_eq!(render(&[-5, -3, -1, 0, 1]), "-5--1:2,0,1");
    }

    #[test]
    fn test_contiguous_chunk_rendering_keeps_dash_form() {
        let render = |vals: &[i64]| contiguous_chunk(vals[0], vals[vals.len() - 1]).to_string();
        assert_eq!(render(&[7, 8]), "7-8");
        assert_eq!(render(&[1, 2, 3]), "1-3");
        // A single value keeps the dash form, including negative frames.
        assert_eq!(render(&[5]), "5-5");
        assert_eq!(render(&[1]), "1-1");
        assert_eq!(render(&[-1]), "-1--1");
        assert_eq!(render(&[-3, -2]), "-3--2");
    }

    #[test]
    fn test_tokenize() {
        assert_eq!(tokenize("A * B"), vec!["A", "*", "B"]);
        assert_eq!(
            tokenize("(A, B) * C"),
            vec!["(", "A", ",", "B", ")", "*", "C"]
        );
        assert_eq!(tokenize("A"), vec!["A"]);
    }

    // ── Helper to build test spaces ──

    fn make_space(
        params: Vec<(&str, job::TaskParameter)>,
        combination: Option<&str>,
    ) -> job::StepParameterSpace {
        let mut defs = indexmap::IndexMap::new();
        for (name, param) in params {
            defs.insert(name.to_string(), param);
        }
        job::StepParameterSpace {
            task_parameter_definitions: defs,
            combination: combination.map(|s| s.to_string()),
        }
    }

    fn int_param(values: Vec<i64>) -> job::TaskParameter {
        job::TaskParameter::Int {
            range: job::TaskParamRange::List(values),
        }
    }

    fn adaptive_chunk_param(values: Vec<i64>, default_task_count: u64) -> job::TaskParameter {
        job::TaskParameter::ChunkInt {
            range: job::TaskParamRange::List(values),
            chunks: job::ResolvedChunks {
                default_task_count,
                target_runtime_seconds: Some(60), // >0 triggers adaptive
                range_constraint: RangeConstraint::Noncontiguous,
            },
        }
    }

    fn range_expr_param(expr: &str) -> job::TaskParameter {
        job::TaskParameter::Int {
            range: job::TaskParamRange::RangeExpr(expr.parse::<RangeExpr>().unwrap()),
        }
    }

    fn static_chunk_param(expr: &str, default_task_count: u64) -> job::TaskParameter {
        job::TaskParameter::ChunkInt {
            range: job::TaskParamRange::RangeExpr(expr.parse::<RangeExpr>().unwrap()),
            chunks: job::ResolvedChunks {
                default_task_count,
                target_runtime_seconds: None,
                range_constraint: RangeConstraint::Contiguous,
            },
        }
    }

    // ── Laziness tests ──
    // These use a 100-billion-element RangeExpr. If any code path eagerly
    // materializes the range, the test will OOM or hang — proving non-laziness.

    const HUGE_RANGE: &str = "1-100000000000";

    const DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

    /// Run `f` on its own thread and fail if it does not finish within
    /// `limit`: an implementation that streams a huge range's values
    /// allocates nothing and never finishes, which only a deadline catches.
    /// The same helper as openjd-expr's `test_range_expr_canonical::within_deadline`.
    fn within_deadline<F: FnOnce() + Send + 'static>(limit: std::time::Duration, f: F) {
        let (done, finished) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            f();
            let _ = done.send(());
        });
        match finished.recv_timeout(limit) {
            Ok(()) => worker.join().unwrap(),
            // `f` panicked: report its panic.
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                std::panic::resume_unwind(worker.join().unwrap_err())
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                panic!("did not finish within {limit:?}: is it expanding the values?")
            }
        }
    }

    #[test]
    fn test_lazy_construction_range_expr() {
        within_deadline(DEADLINE, || {
            let space = make_space(vec![("X", range_expr_param(HUGE_RANGE))], None);
            let iter = StepParameterSpaceIterator::new(&space).unwrap();
            assert_eq!(iter.len(), 100_000_000_000);
        });
    }

    #[test]
    fn test_lazy_random_access_range_expr() {
        within_deadline(DEADLINE, || {
            let space = make_space(vec![("X", range_expr_param(HUGE_RANGE))], None);
            let iter = StepParameterSpaceIterator::new(&space).unwrap();
            let first = iter.get(0).unwrap();
            assert_eq!(first["X"].value, ExprValue::Int(1));
            let last = iter.get(99_999_999_999).unwrap();
            assert_eq!(last["X"].value, ExprValue::Int(100_000_000_000));
        });
    }

    #[test]
    fn test_lazy_product_with_huge_range() {
        within_deadline(DEADLINE, || {
            let space = make_space(
                vec![
                    ("A", int_param(vec![1, 2])),
                    ("X", range_expr_param(HUGE_RANGE)),
                ],
                None,
            );
            let iter = StepParameterSpaceIterator::new(&space).unwrap();
            assert_eq!(iter.len(), 200_000_000_000);
            // Random access into the middle
            let mid = iter.get(50_000_000_000).unwrap();
            assert!(mid.contains_key("A"));
            assert!(mid.contains_key("X"));
        });
    }

    #[test]
    fn test_lazy_iterate_first_few_of_huge_range() {
        within_deadline(DEADLINE, || {
            let space = make_space(vec![("X", range_expr_param(HUGE_RANGE))], None);
            let mut iter = StepParameterSpaceIterator::new(&space).unwrap();
            let first = iter.next().unwrap();
            assert_eq!(first["X"].value, ExprValue::Int(1));
            let second = iter.next().unwrap();
            assert_eq!(second["X"].value, ExprValue::Int(2));
        });
    }

    #[test]
    fn test_lazy_product_iterate_first_few() {
        within_deadline(DEADLINE, || {
            let space = make_space(
                vec![
                    ("A", int_param(vec![10, 20])),
                    ("X", range_expr_param(HUGE_RANGE)),
                ],
                None,
            );
            let mut iter = StepParameterSpaceIterator::new(&space).unwrap();
            // First item: A=10, X=1 (or A=20, X=1 depending on HashMap order)
            let first = iter.next().unwrap();
            assert!(first.contains_key("A"));
            assert!(first.contains_key("X"));
            // Just verify we can get a few without hanging
            for _ in 0..10 {
                assert!(iter.next().is_some());
            }
        });
    }

    #[test]
    fn test_lazy_static_chunk_with_huge_range() {
        // 100B items / 1000 per chunk = 100M chunks — construction must be lazy
        within_deadline(DEADLINE, || {
            let space = make_space(vec![("C", static_chunk_param(HUGE_RANGE, 1000))], None);
            let iter = StepParameterSpaceIterator::new(&space).unwrap();
            assert_eq!(iter.len(), 100_000_000);
            // Iterate first few chunks
            let first: Vec<_> = iter.take(3).collect();
            assert_eq!(first.len(), 3);
            assert!(first[0].contains_key("C"));
        });
    }

    #[test]
    fn test_lazy_iter_of_product_with_huge_range() {
        // Tests that ProductNode::iter() doesn't materialize the huge child
        within_deadline(DEADLINE, || {
            let space = make_space(
                vec![
                    ("A", int_param(vec![1, 2])),
                    ("X", range_expr_param(HUGE_RANGE)),
                    ("Chunk", adaptive_chunk_param(vec![10, 20, 30, 40], 2)),
                ],
                None,
            );
            let iter = StepParameterSpaceIterator::new(&space).unwrap();
            assert!(iter.chunks_adaptive());
            // Iterate a few — must not OOM from materializing X's 100B values
            let mut count = 0;
            for params in iter {
                assert!(params.contains_key("A"));
                assert!(params.contains_key("X"));
                assert!(params.contains_key("Chunk"));
                count += 1;
                if count >= 5 {
                    break;
                }
            }
            assert_eq!(count, 5);
        });
    }

    // ── Adaptive chunking tests ──

    #[test]
    fn test_len_returns_zero_for_adaptive_chunking() {
        let space = make_space(
            vec![("Chunk", adaptive_chunk_param(vec![1, 2, 3, 4, 5, 6], 2))],
            None,
        );
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert!(iter.chunks_adaptive());
        assert_eq!(iter.len(), 0);
    }

    #[test]
    fn test_get_returns_none_for_adaptive_chunking() {
        let space = make_space(
            vec![("Chunk", adaptive_chunk_param(vec![1, 2, 3, 4, 5, 6], 2))],
            None,
        );
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert!(iter.chunks_adaptive());
        assert!(iter.get(0).is_none());
    }

    #[test]
    fn test_adaptive_chunking_with_multiple_params_iterates() {
        let space = make_space(
            vec![
                ("Frame", int_param(vec![1, 2])),
                ("Chunk", adaptive_chunk_param(vec![10, 20, 30, 40], 2)),
            ],
            None,
        );
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert!(iter.chunks_adaptive());
        let mut count = 0;
        for params in iter {
            assert!(params.contains_key("Frame"));
            assert!(params.contains_key("Chunk"));
            count += 1;
            if count > 100 {
                break;
            }
        }
        assert_eq!(count, 4);
    }

    #[test]
    fn test_adaptive_chunking_single_param_iterates() {
        let space = make_space(
            vec![("Chunk", adaptive_chunk_param(vec![1, 2, 3, 4, 5, 6], 3))],
            None,
        );
        let results: Vec<_> = StepParameterSpaceIterator::new(&space).unwrap().collect();
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_adaptive_with_association_iterates() {
        let space = make_space(
            vec![
                ("Frame", int_param(vec![1, 2])),
                ("Chunk", adaptive_chunk_param(vec![10, 20], 1)),
            ],
            Some("(Frame, Chunk)"),
        );
        let results: Vec<_> = StepParameterSpaceIterator::new(&space).unwrap().collect();
        assert_eq!(results.len(), 2);
    }

    // ── validate_containment tests ──

    fn tpv(param_type: TaskParameterType, value: ExprValue) -> TaskParameterValue {
        TaskParameterValue { param_type, value }
    }

    #[test]
    fn test_validate_containment_name_mismatch() {
        let space = make_space(vec![("Frame", int_param(vec![1, 2, 3]))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        let mut params = TaskParameterSet::new();
        params.insert(
            "Wrong".into(),
            tpv(TaskParameterType::Int, ExprValue::Int(1)),
        );
        let err = iter.validate_containment(&params).unwrap_err();
        assert!(err.contains("do not match"), "got: {err}");
        assert!(err.contains("Wrong"), "got: {err}");
        assert!(err.contains("Frame"), "got: {err}");
    }

    #[test]
    fn test_validate_containment_value_not_in_range() {
        let space = make_space(vec![("Frame", int_param(vec![1, 2, 3]))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        let mut params = TaskParameterSet::new();
        params.insert(
            "Frame".into(),
            tpv(TaskParameterType::Int, ExprValue::Int(99)),
        );
        let err = iter.validate_containment(&params).unwrap_err();
        assert!(err.contains("Frame"), "got: {err}");
        assert!(err.contains("99"), "got: {err}");
        assert!(
            err.contains("not in the parameter space range"),
            "got: {err}"
        );
    }

    #[test]
    fn test_validate_containment_range_expr_value_not_in_range() {
        let space = make_space(vec![("X", range_expr_param("1-10"))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        let mut params = TaskParameterSet::new();
        params.insert("X".into(), tpv(TaskParameterType::Int, ExprValue::Int(99)));
        let err = iter.validate_containment(&params).unwrap_err();
        assert!(err.contains("X"), "got: {err}");
        assert!(err.contains("99"), "got: {err}");
        assert!(
            err.contains("not in the parameter space range"),
            "got: {err}"
        );
    }

    #[test]
    fn test_validate_containment_success() {
        let space = make_space(vec![("Frame", int_param(vec![1, 2, 3]))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        let mut params = TaskParameterSet::new();
        params.insert(
            "Frame".into(),
            tpv(TaskParameterType::Int, ExprValue::Int(2)),
        );
        assert!(iter.validate_containment(&params).is_ok());
    }

    #[test]
    fn test_validate_containment_association_not_found() {
        let space = make_space(
            vec![("A", int_param(vec![1, 2])), ("B", int_param(vec![10, 20]))],
            Some("(A, B)"),
        );
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        // A=1,B=20 is not a valid association pair (valid: A=1,B=10 and A=2,B=20)
        let mut params = TaskParameterSet::new();
        params.insert("A".into(), tpv(TaskParameterType::Int, ExprValue::Int(1)));
        params.insert("B".into(), tpv(TaskParameterType::Int, ExprValue::Int(20)));
        let err = iter.validate_containment(&params).unwrap_err();
        assert!(err.contains("association"), "got: {err}");
    }

    #[test]
    fn test_validate_containment_chunk_not_subset() {
        let space = make_space(vec![("C", static_chunk_param("1-10", 5))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        // Chunk "1-99" is not a subset of range 1-10
        let mut params = TaskParameterSet::new();
        params.insert(
            "C".into(),
            tpv(
                TaskParameterType::ChunkInt,
                ExprValue::RangeExpr("1-99".parse::<RangeExpr>().unwrap()),
            ),
        );
        let err = iter.validate_containment(&params).unwrap_err();
        assert!(err.contains("C"), "got: {err}");
        assert!(err.contains("not"), "got: {err}");
    }

    // ── F2: get_value with range_expr returns values without panic ──

    #[test]
    fn test_contiguous_chunk_stepped_range_iterates_without_panic() {
        // Stepped range (step=2): every value is its own interval, which
        // `interval_groups` keeps as one `IntervalGroup::Singles` group.
        let space = make_space(vec![("C", static_chunk_param("1-10:2", 2))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        let results: Vec<_> = iter.collect();
        assert!(!results.is_empty(), "should produce at least one chunk");
        for r in &results {
            assert!(r.contains_key("C"));
        }
    }

    #[test]
    fn test_range_expr_random_access_does_not_panic() {
        // Exercises RangeExprNode::get which calls r.get(i as i64)
        let space = make_space(vec![("X", range_expr_param("1-5"))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        for i in 0..5 {
            let set = iter.get(i).unwrap();
            assert_eq!(set["X"].value, ExprValue::Int(i as i64 + 1));
        }
    }

    // ── Chunk metadata for non-adaptive spaces ──
    // The reference implementation reports the chunked parameter's name and chunk size
    // for any CHUNK[INT] parameter. Both getters must report them for a space that is not
    // adaptive too, including an adaptive space that a chunk override made static.

    fn noncontiguous_static_chunk_param(expr: &str, default_task_count: u64) -> job::TaskParameter {
        job::TaskParameter::ChunkInt {
            range: job::TaskParamRange::RangeExpr(expr.parse::<RangeExpr>().unwrap()),
            chunks: job::ResolvedChunks {
                default_task_count,
                target_runtime_seconds: None,
                range_constraint: RangeConstraint::Noncontiguous,
            },
        }
    }

    #[test]
    fn test_static_chunk_metadata_is_reported() {
        for param in [
            static_chunk_param("1-10", 5),
            noncontiguous_static_chunk_param("1-10", 5),
        ] {
            let space = make_space(vec![("Frame", param)], None);
            let iter = StepParameterSpaceIterator::new(&space).unwrap();
            assert!(!iter.chunks_adaptive());
            assert_eq!(iter.chunks_parameter_name(), Some("Frame"));
            assert_eq!(iter.chunks_default_task_count(), Some(5));
        }
    }

    #[test]
    fn test_chunk_metadata_reports_the_override_not_the_template() {
        let space = make_space(vec![("Frame", static_chunk_param("1-10", 5))], None);
        let iter = StepParameterSpaceIterator::new_with_chunk_override(&space, Some(2)).unwrap();
        assert_eq!(iter.chunks_parameter_name(), Some("Frame"));
        assert_eq!(iter.chunks_default_task_count(), Some(2));
    }

    #[test]
    fn test_override_of_an_adaptive_space_reports_metadata_and_is_no_longer_adaptive() {
        let space = make_space(
            vec![("Frame", adaptive_chunk_param((1..=10).collect(), 5))],
            None,
        );
        let adaptive = StepParameterSpaceIterator::new(&space).unwrap();
        assert!(adaptive.chunks_adaptive());
        assert_eq!(adaptive.chunks_default_task_count(), Some(5));

        // The override suppresses adaptive chunking; both getters must still report the
        // parameter and the size the caller just supplied.
        let overridden =
            StepParameterSpaceIterator::new_with_chunk_override(&space, Some(1)).unwrap();
        assert!(!overridden.chunks_adaptive());
        assert_eq!(overridden.chunks_parameter_name(), Some("Frame"));
        assert_eq!(overridden.chunks_default_task_count(), Some(1));
    }

    #[test]
    fn test_no_chunk_metadata_without_a_chunked_parameter() {
        let space = make_space(vec![("X", int_param(vec![1, 2, 3]))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert_eq!(iter.chunks_parameter_name(), None);
        assert_eq!(iter.chunks_default_task_count(), None);
    }

    #[test]
    fn test_adaptive_size_getter_still_tracks_the_live_value() {
        // The mutable Arc must keep winning over the construction-time size, or the
        // setter would appear to do nothing.
        let space = make_space(
            vec![("Frame", adaptive_chunk_param((1..=10).collect(), 5))],
            None,
        );
        let mut iter = StepParameterSpaceIterator::new(&space).unwrap();
        iter.set_chunks_default_task_count(3);
        assert_eq!(iter.chunks_default_task_count(), Some(3));
    }

    // ── Random access for contiguous chunking ──
    // `get` and `__getitem__` must give random access into a contiguous chunked space,
    // consistent with the count `len` reports, rather than forcing sequential iteration.

    /// The chunk string at `index`, via random access.
    fn chunk_via_get(iter: &StepParameterSpaceIterator, index: u64) -> String {
        match &iter.get(index).expect("index within bounds")["Frame"].value {
            ExprValue::RangeExpr(r) => r.to_string(),
            other => panic!("expected a RangeExpr chunk, got {other:?}"),
        }
    }

    /// Every chunk string, via iteration.
    fn chunks_via_iteration(space: &job::StepParameterSpace) -> Vec<String> {
        StepParameterSpaceIterator::new(space)
            .unwrap()
            .map(|s| match &s["Frame"].value {
                ExprValue::RangeExpr(r) => r.to_string(),
                other => panic!("expected a RangeExpr chunk, got {other:?}"),
            })
            .collect()
    }

    #[test]
    fn test_contiguous_random_access_agrees_with_iteration_and_the_reference() {
        // Expected values are the pure-Python reference's output for the same shapes
        // (`divide_int_list_into_contiguous_chunks`), so this pins the values themselves
        // rather than only get-versus-iterate self-consistency.
        //
        // Uneven splits, exact splits, single-chunk, chunk-per-value, and ranges with
        // gaps and steps, since each drives a different branch of `interval_groups`.
        let cases: Vec<(&str, u64, Vec<&str>)> = vec![
            ("1-10", 3, vec!["1-3", "4-5", "6-8", "9-10"]),
            ("1-10", 5, vec!["1-5", "6-10"]),
            ("1-12", 5, vec!["1-4", "5-8", "9-12"]),
            (
                "1-10",
                1,
                vec![
                    "1-1", "2-2", "3-3", "4-4", "5-5", "6-6", "7-7", "8-8", "9-9", "10-10",
                ],
            ),
            ("1-10", 20, vec!["1-10"]),
            ("1-7", 2, vec!["1-2", "3-4", "5-6", "7-7"]),
            ("1-5,8-12", 3, vec!["1-3", "4-5", "8-10", "11-12"]),
            (
                "1-5,8-12",
                2,
                vec!["1-2", "3-4", "5-5", "8-9", "10-11", "12-12"],
            ),
            (
                "1-20:2",
                3,
                vec![
                    "1-1", "3-3", "5-5", "7-7", "9-9", "11-11", "13-13", "15-15", "17-17", "19-19",
                ],
            ),
            (
                "1-3,7,11-15",
                2,
                vec!["1-2", "3-3", "7-7", "11-12", "13-14", "15-15"],
            ),
            // A step > 1 sub-range followed by an adjacent step-1 one: the last value of
            // the stepped sub-range merges into the run that follows it, so `5` and
            // `6-10` form one interval of six values.
            ("1-5:2,6-10", 2, vec!["1-1", "3-3", "5-6", "7-8", "9-10"]),
            ("1-5:2,6-10", 3, vec!["1-1", "3-3", "5-7", "8-10"]),
            ("1-3:2,4-6", 2, vec!["1-1", "3-4", "5-6"]),
            (
                "1-9:2,10-20",
                2,
                vec![
                    "1-1", "3-3", "5-5", "7-7", "9-10", "11-12", "13-14", "15-16", "17-18", "19-20",
                ],
            ),
            // A step-1 run followed by an adjacent stepped sub-range: the follower's
            // first value joins the run, the rest are isolated.
            ("1-3,4-8:2", 2, vec!["1-2", "3-4", "6-6", "8-8"]),
            ("1-3,4-8:2", 3, vec!["1-2", "3-4", "6-6", "8-8"]),
            // Two adjacent stepped sub-ranges.
            ("1-4:3,5-9:2", 2, vec!["1-1", "4-5", "7-7", "9-9"]),
            (
                "2-8:2,9-12",
                2,
                vec!["2-2", "4-4", "6-6", "8-9", "10-11", "12-12"],
            ),
            // A length-1 stepped sub-range between two step-1 runs. Its single value is
            // adjacent on both sides, so the whole range is one contiguous interval and
            // the stepped sub-range must not terminate it.
            ("1-2,3-3:2,4-8", 2, vec!["1-2", "3-4", "5-6", "7-8"]),
        ];
        for (expr, dtc, reference) in cases {
            let space = make_space(vec![("Frame", static_chunk_param(expr, dtc))], None);

            // Iteration matches the reference.
            assert_eq!(
                chunks_via_iteration(&space),
                reference,
                "iteration disagrees with the reference for {expr} dtc={dtc}"
            );

            // Random access matches it too, index for index.
            let iter = StepParameterSpaceIterator::new(&space).unwrap();
            assert_eq!(
                iter.len(),
                reference.len() as u64,
                "len disagrees with the reference for {expr} dtc={dtc}"
            );
            let by_index: Vec<String> = (0..iter.len()).map(|i| chunk_via_get(&iter, i)).collect();
            assert_eq!(
                by_index, reference,
                "get disagrees with the reference for {expr} dtc={dtc}"
            );
        }
    }

    #[test]
    fn test_contiguous_random_access_is_lazy_on_a_huge_range() {
        // One interval of 100 billion values. Indexing near the end must not walk the
        // chunks before it, which is the whole reason the chunk is computed
        // arithmetically rather than by advancing an iterator.
        within_deadline(DEADLINE, || {
            let space = make_space(vec![("Frame", static_chunk_param(HUGE_RANGE, 1000))], None);
            let iter = StepParameterSpaceIterator::new(&space).unwrap();
            assert_eq!(iter.len(), 100_000_000);
            assert_eq!(chunk_via_get(&iter, 0), "1-1000");
            assert_eq!(chunk_via_get(&iter, 1), "1001-2000");
            assert_eq!(chunk_via_get(&iter, 99_999_999), "99999999001-100000000000");
        });
    }

    #[test]
    fn test_chunk_offsets_do_not_overflow_on_a_huge_range() {
        // `j * leftovers` approaches (interval_len/2)^2, which passes u64::MAX once an
        // interval is over roughly 8.6e9 values. A default_task_count that divides the
        // range evenly leaves `leftovers == 0` and never multiplies, so the arithmetic has
        // to be exercised with one that leaves a remainder.
        within_deadline(DEADLINE, || {
            let space = make_space(vec![("Frame", static_chunk_param(HUGE_RANGE, 3))], None);
            let iter = StepParameterSpaceIterator::new(&space).unwrap();
            let n = iter.len();
            assert_eq!(n, 33_333_333_334);

            // Both ends, plus the last index, where the product is largest.
            assert_eq!(chunk_via_get(&iter, 0), "1-3");
            assert_eq!(chunk_via_get(&iter, n - 1), "99999999999-100000000000");

            // Chunks must tile the range without gaps or overlaps. Spot-check adjacency
            // deep into the space, where a wrapped product would show up as a wild offset.
            for i in [1u64, 2, 1_000_000, 30_000_000_000, n - 2] {
                let a = chunk_via_get(&iter, i);
                let b = chunk_via_get(&iter, i + 1);
                let a_end: i64 = a.split('-').next_back().unwrap().parse().unwrap();
                let b_start: i64 = b.split('-').next().unwrap().parse().unwrap();
                assert_eq!(b_start, a_end + 1, "chunks {i} and {} do not tile", i + 1);
            }
        });
    }

    #[test]
    fn test_len_agrees_with_iteration_across_mixed_step_ranges() {
        // `len()` sums the groups' chunk counts while iteration walks the groups. An
        // earlier implementation computed the two separately, and they disagreed
        // whenever an interval began in a step > 1 sub-range and continued into an
        // adjacent step-1 one, which made `len()` under-report and left the last chunk
        // unreachable.
        for (expr, dtc) in [
            ("1-5:2,6-10", 2),
            ("1-5:2,6-10", 3),
            ("1-3:2,4-6", 2),
            ("1-9:2,10-20", 2),
            ("1-20:2", 3),
            ("1-5,8-12", 3),
            ("1-3,4-8:2", 2),
            ("1-4:3,5-9:2", 2),
            ("2-8:2,9-12", 2),
            ("1-2,3-3:2,4-8", 2),
        ] {
            let space = make_space(vec![("Frame", static_chunk_param(expr, dtc))], None);
            let iter = StepParameterSpaceIterator::new(&space).unwrap();
            let walked = chunks_via_iteration(&space);
            assert_eq!(
                iter.len(),
                walked.len() as u64,
                "len disagrees with iteration for {expr} dtc={dtc}"
            );
            // The final chunk must be reachable by index, which it is not when len()
            // under-reports.
            assert!(
                iter.get(walked.len() as u64 - 1).is_some(),
                "last chunk unreachable for {expr} dtc={dtc}"
            );
        }
    }

    #[test]
    fn test_chunk_metadata_and_adaptive_come_from_the_same_parameter() {
        // openjd-cli feeds chunks_parameter_name back into adaptive chunk-size
        // adjustment, so the getters must all describe the one CHUNK[INT] parameter,
        // wherever it sits in definition order and whatever precedes it.
        let space = make_space(
            vec![
                ("A", int_param(vec![1, 2])),
                ("AdaptiveFrame", adaptive_chunk_param((1..=10).collect(), 2)),
                ("B", range_expr_param("1-3")),
            ],
            None,
        );
        let mut iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert_eq!(iter.chunks_parameter_name(), Some("AdaptiveFrame"));
        assert!(iter.chunks_adaptive());
        assert_eq!(iter.chunks_default_task_count(), Some(2));
        iter.set_chunks_default_task_count(3);
        assert_eq!(iter.chunks_default_task_count(), Some(3));
    }

    #[test]
    fn test_static_chunk_node_iterator_agrees_with_get() {
        // A space walks its nodes' own iterators only when it is adaptive or
        // CONTIGUOUS, and it has at most one CHUNK[INT] parameter, so no space reaches
        // a static NONCONTIGUOUS node's iterator; walk it directly. It must yield what
        // `get` gives for each index, and again after `reset`.
        for range in [
            job::TaskParamRange::RangeExpr("1-4,10-13".parse::<RangeExpr>().unwrap()),
            job::TaskParamRange::List(vec![9, 1, 2, 7, 3]),
        ] {
            let chunks = job::ResolvedChunks {
                default_task_count: 2,
                target_runtime_seconds: None,
                range_constraint: RangeConstraint::Noncontiguous,
            };
            let node = make_chunk_node("F", &range, &chunks, &None, None).unwrap();
            // `TaskParameterValue` has no `PartialEq`; compare the chunks' text.
            let text = |set: &TaskParameterSet| match &set["F"].value {
                ExprValue::RangeExpr(r) => r.to_string(),
                other => panic!("expected a chunk, got {other:?}"),
            };
            let by_index: Vec<String> = (0..node.len())
                .map(|i| {
                    let mut set = TaskParameterSet::new();
                    node.get(i, &mut set);
                    text(&set)
                })
                .collect();
            let mut it = node.iter();
            for _ in 0..2 {
                let mut walked = Vec::new();
                let mut set = TaskParameterSet::new();
                while it.next(&mut set) {
                    walked.push(text(&set));
                }
                assert_eq!(walked, by_index, "{range:?}");
                it.reset();
            }
            assert_eq!(by_index.len() as u64, node.len());
            assert!(node.len() >= 3, "{range:?} should give several chunks");
        }
    }

    #[test]
    fn test_zero_target_runtime_is_not_adaptive() {
        // `targetRuntimeSeconds: 0` is valid (§3.4.1.5 allows >= 0) and means static
        // chunking: only a positive target is adaptive.
        let mut param = adaptive_chunk_param((1..=10).collect(), 4);
        if let job::TaskParameter::ChunkInt { chunks, .. } = &mut param {
            chunks.target_runtime_seconds = Some(0);
        }
        let space = make_space(vec![("Frame", param)], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert!(!iter.chunks_adaptive());
        assert_eq!(iter.len(), 3);
        assert_eq!(iter.chunks_default_task_count(), Some(4));
    }

    #[test]
    fn test_chunk_size_is_at_least_one() {
        // A zero override or `defaultTaskCount` is read as 1, in the reported size
        // and in the chunks.
        let space = make_space(vec![("Frame", static_chunk_param("1-3", 0))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert_eq!(iter.chunks_default_task_count(), Some(1));
        assert_eq!(iter.len(), 3);
        let space = make_space(vec![("Frame", static_chunk_param("1-3", 2))], None);
        let iter = StepParameterSpaceIterator::new_with_chunk_override(&space, Some(0)).unwrap();
        assert_eq!(iter.chunks_default_task_count(), Some(1));
        assert_eq!(iter.len(), 3);
    }

    /// The error a space with CHUNK[INT] parameters `first` and `second` gets.
    fn two_chunk_int_error(first: &str, second: &str) -> String {
        format!(
            "Validation error: Task parameters '{first}' and '{second}' are both CHUNK[INT]: only one \
             CHUNK[INT] parameter is allowed per step."
        )
    }

    #[test]
    fn test_second_chunk_int_parameter_is_rejected() {
        // Template validation rejects two CHUNK[INT] parameters per step, and
        // StepParameterSpace is publicly constructible, so the iterator rejects them
        // too. The chunk metadata describes one parameter: a second would be
        // chunked statically and missing from that metadata, with its
        // targetRuntimeSeconds dropped without a signal.
        let space = make_space(
            vec![
                ("StaticFrame", noncontiguous_static_chunk_param("1-10", 5)),
                ("A", int_param(vec![1, 2])),
                ("AdaptiveFrame", adaptive_chunk_param((1..=10).collect(), 2)),
            ],
            None,
        );
        for override_count in [None, Some(1)] {
            let err = StepParameterSpaceIterator::new_with_chunk_override(&space, override_count)
                .err()
                .expect("two CHUNK[INT] parameters should be rejected");
            assert!(
                matches!(err, ModelError::DecodeValidation(_)),
                "expected DecodeValidation, got {err:?}"
            );
            assert_eq!(
                err.to_string(),
                two_chunk_int_error("StaticFrame", "AdaptiveFrame"),
                "override {override_count:?}"
            );
        }
    }

    #[test]
    fn test_second_chunk_int_rejected_with_a_combination_and_before_the_value_bound() {
        // The check runs over the definitions, whatever the combination expression, and
        // before the second parameter's value bound, so the error names the shape even
        // when that parameter's values are also out of bounds.
        let space = make_space(
            vec![
                ("F", static_chunk_param("1-10", 5)),
                ("G", static_chunk_param("1-10", 5)),
            ],
            Some("(F, G)"),
        );
        let err = StepParameterSpaceIterator::new(&space).err().unwrap();
        assert_eq!(err.to_string(), two_chunk_int_error("F", "G"));

        let bad_second = make_space(
            vec![
                ("F", static_chunk_param("1-10", 5)),
                (
                    "G",
                    job::TaskParameter::ChunkInt {
                        range: job::TaskParamRange::List(vec![i64::MIN]),
                        chunks: job::ResolvedChunks {
                            default_task_count: 1,
                            target_runtime_seconds: None,
                            range_constraint: RangeConstraint::Contiguous,
                        },
                    },
                ),
            ],
            None,
        );
        let err = StepParameterSpaceIterator::new(&bad_second).err().unwrap();
        assert_eq!(err.to_string(), two_chunk_int_error("F", "G"));
    }

    #[test]
    fn test_contiguous_random_access_out_of_range_is_none() {
        let space = make_space(vec![("Frame", static_chunk_param("1-10", 5))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert_eq!(iter.len(), 2);
        assert!(iter.get(2).is_none());
        assert!(iter.get(1000).is_none());
    }

    #[test]
    fn test_contiguous_chunking_keeps_sequential_iteration_but_gains_random_access() {
        // The two concerns are deliberately decoupled. Iteration stays on the node
        // iterator, O(1) per chunk where `get` is O(log G) per index. Random access is
        // gated on `adaptive` alone, so `get` answers.
        let space = make_space(vec![("Frame", static_chunk_param("1-10", 3))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert!(
            iter.sequential,
            "iteration should stay on the node iterator"
        );
        assert!(iter.node_iter.is_some());
        assert!(!iter.adaptive);
        assert!(iter.get(0).is_some(), "random access should still work");
    }

    #[test]
    fn test_many_interval_iteration_stays_linear() {
        // A stepped range makes every value its own interval, the shape that went
        // quadratic when locating a chunk walked the intervals before it. Its 20k
        // intervals are three interval groups (the inner values are one
        // `IntervalGroup::Singles` group), so this checks the values, not the cost
        // per group; `test_chunk_scaling` checks that cost over 150,000 groups.
        let space = make_space(vec![("Frame", static_chunk_param("1-40000:2", 1))], None);
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert_eq!(iter.len(), 20_000);
        let chunks: Vec<String> = StepParameterSpaceIterator::new(&space)
            .unwrap()
            .map(|s| match &s["Frame"].value {
                ExprValue::RangeExpr(r) => r.to_string(),
                other => panic!("expected a RangeExpr chunk, got {other:?}"),
            })
            .collect();
        assert_eq!(chunks.len(), 20_000);
        assert_eq!(chunks[0], "1-1");
        assert_eq!(chunks[19_999], "39999-39999");
        // Random access agrees at both ends of the same space.
        assert_eq!(chunk_via_get(&iter, 0), "1-1");
        assert_eq!(chunk_via_get(&iter, 19_999), "39999-39999");
    }

    #[test]
    fn test_contiguous_random_access_within_a_product() {
        // ProductNode::get divides the index across children, so a chunked child has to
        // answer for an index that is not the outer index.
        let space = make_space(
            vec![
                ("A", int_param(vec![1, 2])),
                ("Frame", static_chunk_param("1-10", 5)),
            ],
            None,
        );
        let iter = StepParameterSpaceIterator::new(&space).unwrap();
        assert_eq!(iter.len(), 4); // 2 values x 2 chunks
        let expected: Vec<(i64, String)> = StepParameterSpaceIterator::new(&space)
            .unwrap()
            .map(|s| {
                let a = match &s["A"].value {
                    ExprValue::Int(v) => *v,
                    other => panic!("expected Int, got {other:?}"),
                };
                let f = match &s["Frame"].value {
                    ExprValue::RangeExpr(r) => r.to_string(),
                    other => panic!("expected RangeExpr, got {other:?}"),
                };
                (a, f)
            })
            .collect();
        for (i, want) in (0u64..).zip(expected.iter()) {
            let set = iter.get(i).unwrap();
            let a = match &set["A"].value {
                ExprValue::Int(v) => *v,
                other => panic!("expected Int, got {other:?}"),
            };
            assert_eq!(&(a, chunk_via_get(&iter, i)), want, "product index {i}");
        }
    }
}

#[cfg(kani)]
#[path = "step_param_space_kani.rs"]
mod kani_proofs;
