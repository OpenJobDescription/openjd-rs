// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! A reference enumerator for step parameter spaces, and a generator of
//! spaces from a byte string, shared by the property test
//! (`tests/integration/test_expansion_order_prop.rs`) and the fuzz target
//! (`fuzz/fuzz_targets/expansion_order.rs`).
//!
//! The reference writes the expansion rule out directly, by listing every
//! task, with none of the library's index arithmetic:
//!
//! - A list range takes its values in written order. A range expression
//!   takes its values in increasing order (Template Schemas 3.4.1.1.1).
//! - A product `A * B` is row-major: the right-most factor varies fastest.
//!   An adaptive CHUNK[INT] factor moves to the end of its product.
//! - An association `(A, B)` takes the i-th value of every member together.
//! - Static CONTIGUOUS chunks split each interval of consecutive values (in
//!   range order) by the Python reference's `divide_chunk_sizes`; static
//!   NONCONTIGUOUS chunks split the whole value list the same way. Adaptive
//!   chunks take values greedily, up to the chunk size (CONTIGUOUS: while
//!   the values stay consecutive). A chunk size override makes chunking
//!   static.

#![allow(dead_code)]

use indexmap::IndexMap;
use openjd_expr::RangeExpr;
use openjd_model::job::{ResolvedChunks, StepParameterSpace, TaskParamRange, TaskParameter};
use openjd_model::step_param_space::StepParameterSpaceIterator;
use openjd_model::template::RangeConstraint;
use openjd_model::types::TaskParameterSet;

/// Reads generator choices from a byte string; past its end every choice is 0.
pub struct Choices<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Choices<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn byte(&mut self) -> u8 {
        let b = self.data.get(self.pos).copied().unwrap_or(0);
        self.pos += 1;
        b
    }

    /// A value in `lo..=hi`.
    fn int(&mut self, lo: i64, hi: i64) -> i64 {
        lo + i64::from(self.byte()) % (hi - lo + 1)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::from(self.byte()) % n
    }

    fn chance(&mut self, percent: u8) -> bool {
        self.byte() % 100 < percent
    }
}

/// One generated task parameter.
#[derive(Clone, Debug)]
pub enum Leaf {
    IntList(Vec<i64>),
    /// Progressions `(first, last, step)` as written: `first > last` is a
    /// descending progression (written with a negative step).
    IntExpr(Vec<(i64, i64, i64)>),
    Str(Vec<String>),
    Chunk {
        /// Written values (a list) or progressions (a range expression).
        list: Option<Vec<i64>>,
        expr: Vec<(i64, i64, i64)>,
        default_task_count: u64,
        contiguous: bool,
        adaptive: bool,
    },
}

/// A combination expression tree over leaf indices.
#[derive(Clone, Debug)]
pub enum Node {
    Leaf(usize),
    Product(Vec<Node>),
    Association(Vec<Node>),
}

#[derive(Clone, Debug)]
pub struct Space {
    pub leaves: Vec<Leaf>,
    pub root: Node,
    /// No combination expression: the root is a product of every leaf in
    /// definition order (or a single leaf).
    pub default_combination: bool,
}

fn name(i: usize) -> String {
    format!("P{i}")
}

fn expr_text(expr: &[(i64, i64, i64)]) -> String {
    expr.iter()
        .map(|&(a, b, s)| {
            if a == b {
                a.to_string()
            } else if a < b {
                format!("{a}-{b}:{s}")
            } else {
                format!("{a}-{b}:-{s}")
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// The values of a range expression: increasing order.
fn expr_values(expr: &[(i64, i64, i64)]) -> Vec<i64> {
    let mut v: Vec<i64> = expr
        .iter()
        .flat_map(|&(a, b, s)| {
            let (lo, hi) = (a.min(b), a.max(b));
            (0..).map(move |k| lo + k * s).take_while(move |x| *x <= hi)
        })
        .collect();
    v.sort_unstable();
    v
}

/// Disjoint progressions, some written descending, in shuffled order.
fn gen_expr(c: &mut Choices, max_values: i64) -> Vec<(i64, i64, i64)> {
    let mut out = Vec::new();
    let (mut lo, mut total) = (c.int(-20, 20), 0);
    for _ in 0..c.int(1, 3) {
        let step = c.int(1, 3);
        let count = c.int(1, 5).min(max_values - total);
        if count < 1 {
            break;
        }
        let hi = lo + step * (count - 1);
        out.push(if c.chance(40) {
            (hi, lo, step)
        } else {
            (lo, hi, step)
        });
        total += count;
        lo = hi + c.int(1, 4);
    }
    for i in (1..out.len()).rev() {
        out.swap(i, c.below(i + 1));
    }
    out
}

fn gen_distinct(c: &mut Choices, n: usize) -> Vec<i64> {
    let mut v = Vec::new();
    while v.len() < n {
        let x = c.int(-40, 40) + v.len() as i64 * 100 * i64::from(c.chance(5));
        if !v.contains(&x) {
            v.push(x);
        }
    }
    v
}

fn gen_leaf(c: &mut Choices, len: Option<usize>) -> Leaf {
    let n = len.unwrap_or_else(|| 1 + c.below(5));
    match (len, c.below(3)) {
        (None, 0) => Leaf::IntExpr(gen_expr(c, 8)),
        (_, 1) => Leaf::IntList(gen_distinct(c, n)),
        _ => Leaf::Str((0..n).map(|_| format!("s{}", c.int(0, 9))).collect()),
    }
}

fn gen_chunk(c: &mut Choices) -> Leaf {
    let expr = gen_expr(c, 12);
    let list = c.chance(30).then(|| {
        let mut v = expr_values(&expr);
        // A list keeps its written order, which need not be sorted.
        if c.chance(50) {
            for i in (1..v.len()).rev() {
                v.swap(i, c.below(i + 1));
            }
        }
        v
    });
    Leaf::Chunk {
        list,
        expr,
        default_task_count: c.int(1, 5) as u64,
        contiguous: c.chance(50),
        adaptive: c.chance(30),
    }
}

/// A space of 1 to 4 factors: leaves, associations of equal-length members
/// (a member can be a product of two leaves), and at most one CHUNK[INT]
/// leaf, never in an association.
pub fn gen_space(data: &[u8]) -> Space {
    let mut c = Choices::new(data);
    let mut leaves = Vec::new();
    let mut factors = Vec::new();
    let chunk_at = c.chance(40).then(|| c.below(4));
    for f in 0..c.int(1, 4) as usize {
        if chunk_at == Some(f) {
            leaves.push(gen_chunk(&mut c));
            factors.push(Node::Leaf(leaves.len() - 1));
        } else if c.chance(30) {
            let n = 1 + c.below(4);
            let mut members = Vec::new();
            for _ in 0..2 + c.below(2) {
                if n > 1 && n.is_multiple_of(2) && c.chance(25) {
                    leaves.push(gen_leaf(&mut c, Some(2)));
                    leaves.push(gen_leaf(&mut c, Some(n / 2)));
                    let k = leaves.len();
                    members.push(Node::Product(vec![Node::Leaf(k - 2), Node::Leaf(k - 1)]));
                } else {
                    leaves.push(gen_leaf(&mut c, Some(n)));
                    members.push(Node::Leaf(leaves.len() - 1));
                }
            }
            factors.push(Node::Association(members));
        } else {
            leaves.push(gen_leaf(&mut c, None));
            factors.push(Node::Leaf(leaves.len() - 1));
        }
    }
    let flat = factors.iter().all(|f| matches!(f, Node::Leaf(_)));
    let root = if factors.len() == 1 {
        factors.pop().expect("one factor")
    } else {
        Node::Product(factors)
    };
    // The default combination is a product of the leaves in definition
    // order; leaves are defined in the order they appear in the tree.
    let default_combination = flat && c.chance(50);
    Space {
        leaves,
        root,
        default_combination,
    }
}

fn combination(node: &Node) -> String {
    match node {
        Node::Leaf(i) => name(*i),
        Node::Product(c) => c.iter().map(combination).collect::<Vec<_>>().join(" * "),
        Node::Association(c) => {
            format!(
                "({})",
                c.iter().map(combination).collect::<Vec<_>>().join(", ")
            )
        }
    }
}

fn int_range(list: &Option<Vec<i64>>, expr: &[(i64, i64, i64)]) -> TaskParamRange<i64> {
    match list {
        Some(v) => TaskParamRange::List(v.clone()),
        None => TaskParamRange::RangeExpr(expr_text(expr).parse::<RangeExpr>().expect("valid")),
    }
}

impl Space {
    /// The library's resolved form of the space.
    pub fn resolved(&self) -> StepParameterSpace {
        let mut defs = IndexMap::new();
        for (i, leaf) in self.leaves.iter().enumerate() {
            let p = match leaf {
                Leaf::IntList(v) => TaskParameter::Int {
                    range: TaskParamRange::List(v.clone()),
                },
                Leaf::IntExpr(e) => TaskParameter::Int {
                    range: int_range(&None, e),
                },
                Leaf::Str(v) => TaskParameter::String { range: v.clone() },
                Leaf::Chunk {
                    list,
                    expr,
                    default_task_count,
                    contiguous,
                    adaptive,
                } => TaskParameter::ChunkInt {
                    range: int_range(list, expr),
                    chunks: ResolvedChunks {
                        default_task_count: *default_task_count,
                        target_runtime_seconds: adaptive.then_some(10),
                        range_constraint: if *contiguous {
                            RangeConstraint::Contiguous
                        } else {
                            RangeConstraint::Noncontiguous
                        },
                    },
                },
            };
            defs.insert(name(i), p);
        }
        StepParameterSpace {
            task_parameter_definitions: defs,
            combination: (!self.default_combination).then(|| combination(&self.root)),
        }
    }

    /// Whether the space iterates adaptively under `over`.
    pub fn adaptive(&self, over: Option<u64>) -> bool {
        over.is_none()
            && self
                .leaves
                .iter()
                .any(|l| matches!(l, Leaf::Chunk { adaptive: true, .. }))
    }

    /// Every task, in the reference order, as (name, text) pairs sorted by
    /// name. `over` is the chunk size override.
    pub fn reference(&self, over: Option<u64>) -> Vec<Vec<(String, String)>> {
        let adaptive = self.adaptive(over);
        self.expand(&self.root, over, adaptive)
            .into_iter()
            .map(|mut t| {
                t.sort();
                t
            })
            .collect()
    }

    fn is_adaptive_leaf(&self, node: &Node, adaptive: bool) -> bool {
        adaptive && matches!(node, Node::Leaf(i) if matches!(self.leaves[*i], Leaf::Chunk { .. }))
    }

    fn expand(&self, node: &Node, over: Option<u64>, adaptive: bool) -> Vec<Vec<(String, String)>> {
        match node {
            Node::Leaf(i) => self
                .leaf_values(*i, over, adaptive)
                .into_iter()
                .map(|v| vec![(name(*i), v)])
                .collect(),
            Node::Product(children) => {
                let mut ordered: Vec<&Node> = children.iter().collect();
                if let Some(k) = ordered
                    .iter()
                    .position(|c| self.is_adaptive_leaf(c, adaptive))
                {
                    let c = ordered.remove(k);
                    ordered.push(c);
                }
                ordered.iter().fold(vec![vec![]], |acc, child| {
                    let vals = self.expand(child, over, adaptive);
                    acc.iter()
                        .flat_map(|a| {
                            vals.iter()
                                .map(move |b| a.iter().chain(b).cloned().collect())
                        })
                        .collect()
                })
            }
            Node::Association(children) => {
                let cols: Vec<_> = children
                    .iter()
                    .map(|c| self.expand(c, over, adaptive))
                    .collect();
                (0..cols[0].len())
                    .map(|i| cols.iter().flat_map(|c| c[i].clone()).collect())
                    .collect()
            }
        }
    }

    fn leaf_values(&self, i: usize, over: Option<u64>, adaptive: bool) -> Vec<String> {
        match &self.leaves[i] {
            Leaf::IntList(v) => v.iter().map(i64::to_string).collect(),
            Leaf::IntExpr(e) => expr_values(e).iter().map(i64::to_string).collect(),
            Leaf::Str(v) => v.clone(),
            Leaf::Chunk {
                list,
                expr,
                default_task_count,
                contiguous,
                ..
            } => {
                let values = list.clone().unwrap_or_else(|| expr_values(expr));
                let dtc = over.unwrap_or(*default_task_count) as usize;
                let chunks = match (adaptive, *contiguous) {
                    (false, true) => intervals(&values)
                        .into_iter()
                        .flat_map(|iv| windows(iv, &divide_chunk_sizes(dtc, iv.len())))
                        .collect(),
                    (false, false) => windows(&values, &divide_chunk_sizes(dtc, values.len())),
                    (true, true) => greedy_contiguous(&values, dtc),
                    (true, false) => values.chunks(dtc).collect(),
                };
                chunks
                    .into_iter()
                    .map(|w| {
                        if *contiguous {
                            format!("{}-{}", w[0], w[w.len() - 1])
                        } else {
                            canonical(w)
                        }
                    })
                    .collect()
            }
        }
    }
}

/// The Python reference's `divide_chunk_sizes`.
pub fn divide_chunk_sizes(dtc: usize, n: usize) -> Vec<usize> {
    let count = n.div_ceil(dtc.max(1));
    if count >= n {
        return vec![1; n];
    }
    if count <= 1 {
        return vec![n];
    }
    let (small, leftovers) = (n / count, n % count);
    let mut sizes = vec![small; count];
    for i in 0..leftovers {
        sizes[(i * count) / leftovers] += 1;
    }
    sizes
}

fn windows<'a>(values: &'a [i64], sizes: &[usize]) -> Vec<&'a [i64]> {
    let mut at = 0;
    sizes
        .iter()
        .map(|s| {
            at += s;
            &values[at - s..at]
        })
        .collect()
}

/// Maximal runs of values that are consecutive integers, in range order.
fn intervals(values: &[i64]) -> Vec<&[i64]> {
    let mut out = Vec::new();
    let mut start = 0;
    for i in 1..=values.len() {
        if i == values.len() || values[i] != values[i - 1] + 1 {
            out.push(&values[start..i]);
            start = i;
        }
    }
    out
}

fn greedy_contiguous(values: &[i64], dtc: usize) -> Vec<&[i64]> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < values.len() {
        let mut j = i + 1;
        while j - i < dtc && j < values.len() && values[j] == values[j - 1] + 1 {
            j += 1;
        }
        out.push(&values[i..j]);
        i = j;
    }
    out
}

/// The canonical form of a set of values (Template Schemas 3.4.1.1.1),
/// written out from the spec's rule rather than from the library.
pub fn canonical(values: &[i64]) -> String {
    let mut v = values.to_vec();
    v.sort_unstable();
    let mut runs = Vec::new();
    let mut i = 0;
    while i < v.len() {
        if i + 1 == v.len() {
            runs.push(v[i].to_string());
            break;
        }
        let s = v[i + 1] - v[i];
        let mut j = i + 1;
        while j + 1 < v.len() && v[j + 1] - v[j] == s {
            j += 1;
        }
        if j >= i + 2 {
            runs.push(if s == 1 {
                format!("{}-{}", v[i], v[j])
            } else {
                format!("{}-{}:{s}", v[i], v[j])
            });
            i = j + 1;
        } else {
            runs.push(v[i].to_string());
            i += 1;
        }
    }
    runs.join(",")
}

fn render(set: &TaskParameterSet) -> Vec<(String, String)> {
    let mut t: Vec<(String, String)> = set
        .iter()
        .map(|(k, v)| (k.clone(), v.value.to_display_string()))
        .collect();
    t.sort();
    t
}

/// Compare the library with the reference for one chunk size override:
/// length, random access at every index, and sequential iteration.
pub fn check(space: &Space, over: Option<u64>) -> Result<(), String> {
    let want = space.reference(over);
    let it = StepParameterSpaceIterator::new_with_chunk_override(&space.resolved(), over)
        .map_err(|e| format!("iterator: {e}"))?;
    if space.adaptive(over) != it.chunks_adaptive() {
        return Err(format!("adaptive {}", it.chunks_adaptive()));
    }
    if !it.chunks_adaptive() {
        if it.len() != want.len() as u64 {
            return Err(format!("len {} != {}", it.len(), want.len()));
        }
        for (i, w) in want.iter().enumerate() {
            let got = it.get(i as u64).map(|s| render(&s));
            if got.as_ref() != Some(w) {
                return Err(format!("get({i}) {got:?} != {w:?}"));
            }
        }
        if it.get(want.len() as u64).is_some() {
            return Err("get(len) is Some".into());
        }
    }
    let got: Vec<_> = it.map(|s| render(&s)).take(want.len() + 1).collect();
    if got != want {
        let k = got.iter().zip(&want).take_while(|(g, w)| g == w).count();
        return Err(format!(
            "next() #{k}: {:?} != {:?} ({} items, want {})",
            got.get(k),
            want.get(k),
            got.len(),
            want.len()
        ));
    }
    Ok(())
}
