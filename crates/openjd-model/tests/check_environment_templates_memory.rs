// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Bytes `check_environment_templates` allocates, measured with a counting
//! global allocator: the work it does grows with the template's size, not
//! with the number of Steps times that size.
//!
//! This is its own test binary so the allocator sees nothing but these
//! checks, and it holds a single `#[test]` so no other test allocates
//! concurrently.

use openjd_model::{check_environment_templates, decode_job_template, CallerLimits};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Counting;

/// Every byte allocated or grown into, never reduced by a free.
static TOTAL: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every method forwards to `System` with the caller's arguments, and
// only updates a counter besides.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged; the caller upholds `alloc`'s contract.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            TOTAL.fetch_add(layout.size(), Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded unchanged; the caller upholds `dealloc`'s contract.
        unsafe { System.dealloc(ptr, layout) };
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded unchanged; the caller upholds `realloc`'s contract.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            TOTAL.fetch_add(new_size.saturating_sub(layout.size()), Relaxed);
        }
        p
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Size of each large embedded file, in bytes.
const F: usize = 64 * 1024;

/// A Job Template with `steps` Steps, each with an embedded file of
/// `step_file` bytes, and one Job Environment with an embedded file of
/// `env_file` bytes.
fn template(steps: usize, step_file: usize, env_file: usize) -> serde_json::Value {
    let file =
        |len: usize| serde_json::json!([{"name": "f", "type": "TEXT", "data": "x".repeat(len)}]);
    let steps: Vec<_> = (0..steps)
        .map(|i| {
            serde_json::json!({
                "name": format!("S{i}"),
                "script": {
                    "embeddedFiles": file(step_file),
                    "actions": {"onRun": {"command": "echo", "args": ["{{ Task.File.f }}"]}}
                }
            })
        })
        .collect();
    serde_json::json!({
        "specificationVersion": "jobtemplate-2023-09",
        "name": "M",
        "jobEnvironments": [{
            "name": "J",
            "script": {
                "embeddedFiles": file(env_file),
                "actions": {"onEnter": {"command": "echo", "args": ["{{ Env.File.f }}"]}}
            }
        }],
        "steps": steps,
    })
}

/// Bytes allocated while `check_environment_templates` checks `template`
/// with no attached Environment Templates.
fn allocated(template: serde_json::Value) -> usize {
    let jt = decode_job_template(template, None, &CallerLimits::default()).unwrap();
    let ctx = jt.default_validation_context();
    let before = TOTAL.load(Relaxed);
    let warnings = check_environment_templates(&jt, &[], &ctx).unwrap();
    let after = TOTAL.load(Relaxed);
    assert!(warnings.is_empty(), "{warnings:?}");
    after - before
}

#[test]
fn check_environment_templates_allocates_in_proportion_to_the_template() {
    // Doubling the Steps doubles the bytes: building each Step's one-Step
    // template from a copy of every Step would quadruple them.
    let steps = |n| allocated(template(n, F, 1));
    let (n, two_n) = (steps(16), steps(32));
    // Each Step, its file included, is copied into its one-Step template,
    // so a check that skipped the Steps would fail here rather than pass
    // the ratio below.
    assert!(
        n > 16 * F,
        "16 Steps of {F} bytes allocate {n} bytes: fewer than the Steps hold"
    );
    assert!(
        two_n < n * 3,
        "16 Steps of {F} bytes allocate {n} bytes, 32 allocate {two_n}: more than 3 times as many"
    );
    // A large Job Environment adds at most a few times its size, not its
    // size once per Step, as copying the `jobEnvironments` into each Step's
    // template would.
    let small = allocated(template(32, 1, 1));
    let large = allocated(template(32, 1, 15 * F));
    let extra = large - small;
    assert!(
        extra < 8 * 15 * F,
        "a {} byte Job Environment adds {extra} bytes over 32 Steps: 8 times its size or more",
        15 * F
    );
}
