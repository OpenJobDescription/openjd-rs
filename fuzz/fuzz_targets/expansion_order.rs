// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Fuzz target: a step parameter space generated from the input expands as
//! the reference enumerator lists it (length and random access for spaces
//! without adaptive chunking, and sequential iteration), for the default
//! chunk size and for one task per chunk.
//!
//! Run: `cargo +nightly fuzz run expansion_order -- -max_total_time=600`

#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../crates/openjd-model/tests/common/expansion_reference.rs"]
mod expansion_reference;

fuzz_target!(|data: &[u8]| {
    let space = expansion_reference::gen_space(data);
    for over in [None, Some(1)] {
        if let Err(e) = expansion_reference::check(&space, over) {
            panic!("{e}\noverride {over:?}\n{space:#?}");
        }
    }
});
