// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Property test: generated step parameter spaces expand as the reference
//! enumerator in `tests/common/expansion_reference.rs` lists them, by length
//! and random access at every index (spaces without adaptive chunking), and
//! sequential iteration, for the default chunk size and for one task per
//! chunk.

use crate::expansion_reference::{canonical, check, divide_chunk_sizes, gen_space};
use proptest::prelude::*;

proptest! {
    // No failure file: proptest cannot locate one for an integration test
    // module, so a failing input is reported in the test output instead.
    #![proptest_config(ProptestConfig {
        cases: 4096,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn generated_spaces_expand_as_the_reference(data in proptest::collection::vec(any::<u8>(), 0..96)) {
        let space = gen_space(&data);
        for over in [None, Some(1)] {
            if let Err(e) = check(&space, over) {
                return Err(TestCaseError::fail(format!("{e}\noverride {over:?}\n{space:#?}")));
            }
        }
    }
}

/// The reference's own pieces, against the examples the spec and the
/// Python reference give.
#[test]
fn reference_pieces_match_their_sources() {
    // Template Schemas 3.4.1.1.1, canonical form table.
    for (values, text) in [
        (vec![5], "5"),
        (vec![1, 2], "1,2"),
        (vec![1, 2, 3], "1-3"),
        (vec![1, 3, 5, 7, 9], "1-9:2"),
        (vec![1, 3, 4, 5], "1,3-5"),
        (vec![1, 2, 4], "1,2,4"),
        (vec![1, 2, 3, 5, 7, 9], "1-3,5-9:2"),
        (vec![2, 4, 6, 8, 9, 10], "2-8:2,9,10"),
        (vec![-3, -2, -1], "-3--1"),
        (
            vec![-2, -1, 3, 4, 5, 7, 8, 9, 12, 100],
            "-2,-1,3-5,7-9,12,100",
        ),
    ] {
        assert_eq!(canonical(&values), text, "{values:?}");
    }
    // Python `divide_chunk_sizes`.
    assert_eq!(divide_chunk_sizes(3, 10), vec![3, 2, 3, 2]);
    assert_eq!(divide_chunk_sizes(10, 35), vec![9, 9, 9, 8]);
    assert_eq!(divide_chunk_sizes(1, 3), vec![1, 1, 1]);
    assert_eq!(divide_chunk_sizes(5, 3), vec![3]);
}
