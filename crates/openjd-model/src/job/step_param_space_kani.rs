// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Kani harnesses (bounded model checking) for the expansion order.
//!
//! Each harness checks the library code against a direct statement of the
//! rule, for every input up to the bound it states. Run them with
//! `cargo kani -p openjd-model`. They are compiled only under `cfg(kani)`,
//! so a normal build does not see them.
//!
//! The rule (see `tests/common/expansion_reference.rs` for the same rule as
//! a test enumerator):
//!
//! - Chunk sizes follow the Python reference's `divide_chunk_sizes`:
//!   `count = ceil(n / dtc)`; `count >= n` gives chunks of 1, `count <= 1`
//!   one chunk; otherwise every chunk has `small = n / count` values, and
//!   for each `j < leftovers = n % count` chunk `(j * count) / leftovers`
//!   gets one more. Static NONCONTIGUOUS chunking applies it to all values;
//!   static CONTIGUOUS chunking to each interval of consecutive values.
//! - A product is row-major, the right-most factor fastest; an association
//!   takes the same index in every member.
//!
//! Bounds: the chunking harnesses check every value count and chunk size up
//! to 8, and the product harness three factors of up to 6 values each. A
//! harness over the whole iterator (strings, maps and trait objects) did not
//! finish in 15 minutes for factors of 2 values; sequential iteration and
//! whole trees are covered by the golden, property and fuzz tests instead.
//! So is range expression order: a harness over `IntRange::new` spent its
//! 15 minutes unwinding the string formatting of the error paths.

use super::*;

/// Most values or chunk size the chunking harnesses consider. Kept small so
/// that each harness finishes in minutes with a few GB of memory.
const N: u64 = 8;

/// The reference's chunk `i` of `n` values: `(offset, size)`, built the way
/// `divide_chunk_sizes` builds its list of sizes.
fn reference_chunk(n: u64, dtc: u64, i: u64) -> (u64, u64) {
    let count = n.div_ceil(dtc);
    if count >= n {
        return (i, 1);
    }
    if count <= 1 {
        return (0, n);
    }
    let (small, leftovers) = (n / count, n % count);
    let mut sizes = [small; N as usize];
    for j in 0..leftovers {
        sizes[((j * count) / leftovers) as usize] += 1;
    }
    let offset = sizes[..i as usize].iter().sum();
    (offset, sizes[i as usize])
}

#[kani::proof]
#[kani::unwind(10)]
fn noncontiguous_chunks_are_the_reference_sizes() {
    let n: u64 = kani::any();
    let dtc: u64 = kani::any();
    kani::assume((1..=N).contains(&n) && (1..=N).contains(&dtc));
    let layout = StaticLayout::new(n, dtc);
    assert_eq!(layout.num_chunks, n.div_ceil(dtc));
    let i: u64 = kani::any();
    kani::assume(i < layout.num_chunks);
    let (offset, size) = reference_chunk(n, dtc, i);
    assert_eq!(layout.bounds(i), (offset, size));
    // Every index of the chunk maps back to it.
    let k: u64 = kani::any();
    kani::assume(k < size);
    assert_eq!(layout.chunk_holding(offset + k), i);
}

/// `interval_chunking` and `larger_chunks_before`, the two helpers that size
/// the CONTIGUOUS chunks of one interval, give the reference chunk starts
/// and sizes. (The callers compute a chunk's start from them the same way.)
#[kani::proof]
#[kani::unwind(10)]
fn contiguous_interval_chunks_are_the_reference_sizes() {
    let n: u64 = kani::any();
    let dtc: u64 = kani::any();
    kani::assume((1..=N).contains(&n) && (1..=N).contains(&dtc));
    let (count, small, leftovers) = interval_chunking(n, dtc);
    assert_eq!(count, n.div_ceil(dtc));
    let j: u64 = kani::any();
    kani::assume(j < count);
    let start = |j: u64| j * small + larger_chunks_before(j, leftovers, count);
    let (offset, size) = reference_chunk(n, dtc, j);
    assert_eq!(start(j), offset);
    assert_eq!(start(j + 1) - start(j), size);
}

/// `ProductNode::get` gives each factor, right to left, the digit
/// `product_digit` returns. For three factors of 1 to 6 values and every
/// index below their product, those digits are the row-major digits of the
/// index (the right-most factor fastest), each digit is below its factor's
/// length, and the digits give the index back. This checks the arithmetic
/// only; `ProductNode::get` itself is checked by the golden, property and
/// fuzz tests.
#[kani::proof]
fn product_index_is_row_major() {
    let (a, b, c): (u64, u64, u64) = (kani::any(), kani::any(), kani::any());
    kani::assume((1..=6).contains(&a) && (1..=6).contains(&b) && (1..=6).contains(&c));
    let i: u64 = kani::any();
    kani::assume(i < a * b * c);
    let (dc, rest) = product_digit(i, c);
    let (db, rest) = product_digit(rest, b);
    let (da, rest) = product_digit(rest, a);
    assert_eq!(rest, 0);
    assert!(da < a && db < b && dc < c);
    assert_eq!((da, db, dc), (i / (b * c), (i / c) % b, i % c));
    assert_eq!(i, (da * b + db) * c + dc);
}
