// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! How many times `check_environment_templates` and
//! `known_environment_statuses` evaluate a format string, measured with a
//! counting global allocator as the bytes they allocate for an expression
//! that builds a large list: once for a field whose errors the check
//! reports, and not at all for one whose errors it leaves to job creation
//! or that no status depends on.
//!
//! This is its own test binary so the allocator sees nothing but these
//! checks, and it holds a single `#[test]` so no other test allocates
//! concurrently.

use openjd_model::template::{EnvironmentTemplate, JobTemplate};
use openjd_model::{
    check_environment_templates, decode_environment_template, decode_job_template,
    known_environment_statuses, AttachedEnvironmentTemplate, CallerLimits,
};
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

/// The extensions the documents may list.
const EXTENSIONS: &[&str] = &["EXPR", "ENV_PARAMS"];

/// An expression whose evaluation builds a list of `n` integers.
fn costly(n: usize) -> String {
    format!("{{{{ string(len([x * 2 for x in range({n})])) }}}}")
}

/// Where the Job Template of [`job_template`] evaluates [`costly`].
#[derive(Clone, Copy, Debug)]
enum Field {
    /// A Step's action argument, which the check re-runs with
    /// `Job.EnvNames` and `Step.Name` known.
    Argument,
    /// An `environment:` entry's value, which the check resolves when it
    /// decides the Step's Environments (§7.4.1 step 5) and leaves out of
    /// the re-run.
    EntryValue,
    /// A Step Environment's `enableIf`, which reads only `Step.Name`, so
    /// the check decides it at §7.4.1 step 6 and leaves it out of the
    /// re-run.
    StepEnvironmentEnableIf,
}

/// A Job Template listing `ENV_PARAMS`, with one ON_REQUEST Job
/// Environment `E` of one STRING parameter and three Steps that each
/// request it, evaluating [`costly`] of `n` in `field`.
fn job_template(field: Field, n: usize) -> JobTemplate {
    let (args, value) = match field {
        Field::Argument => (vec![costly(n)], "v".to_string()),
        Field::EntryValue => (vec!["a".to_string()], costly(n)),
        Field::StepEnvironmentEnableIf => (vec!["a".to_string()], "v".to_string()),
    };
    let steps: Vec<_> = (0..3)
        .map(|i| {
            let mut step = serde_json::json!({
                "name": format!("S{i}"),
                "dependencies": [{"environment": "E", "parameters": {"P": value}}],
                "script": {"actions": {"onRun": {"command": "echo", "args": args}}},
            });
            if let Field::StepEnvironmentEnableIf = field {
                step["stepEnvironments"] = serde_json::json!([{
                    "name": "Own",
                    "enableIf": format!(
                        "len([x * 2 for x in range({n})]) > 0 and Step.Name != ''"
                    ),
                    "script": {"actions": {"onEnter": {"command": "true"}}},
                }]);
            }
            step
        })
        .collect();
    decode_job_template(
        serde_json::json!({
            "specificationVersion": "jobtemplate-2023-09",
            "extensions": EXTENSIONS,
            "name": "J",
            "jobEnvironments": [{
                "name": "E",
                "activation": "ON_REQUEST",
                "envParameterDefinitions": [{"name": "P", "type": "STRING"}],
                "script": {"actions": {"onEnter": {"command": "true"}}},
            }],
            "steps": steps,
        }),
        Some(EXTENSIONS),
        &CallerLimits::default(),
    )
    .unwrap()
}

/// An Environment Template no entry requests.
fn unrelated() -> EnvironmentTemplate {
    decode_environment_template(
        serde_json::json!({
            "specificationVersion": "environment-2023-09",
            "extensions": EXTENSIONS,
            "environment": {"name": "Other", "script": {"actions": {"onEnter": {"command": "true"}}}},
        }),
        Some(EXTENSIONS),
        &CallerLimits::default(),
    )
    .unwrap()
}

/// Bytes `f` allocates.
fn allocated(f: impl FnOnce()) -> usize {
    let before = TOTAL.load(Relaxed);
    f();
    TOTAL.load(Relaxed) - before
}

/// The extra bytes `f` allocates for a Job Template whose [`costly`] fields
/// build a list of 20,000 integers rather than 1, in units of what
/// decoding it allocates extra, which evaluates each of the three fields
/// once: about the number of times `f` evaluates each.
fn evaluations(field: Field, f: impl Fn(&JobTemplate)) -> f64 {
    let (small, large) = (1, 20_000);
    let decoded = |n| allocated(|| drop(job_template(field, n)));
    let unit = decoded(large) - decoded(small);
    let (small, large) = (job_template(field, small), job_template(field, large));
    let extra = allocated(|| f(&large)) as f64 - allocated(|| f(&small)) as f64;
    extra / unit as f64
}

#[test]
fn check_environment_templates_evaluates_each_reported_field_once() {
    let other = unrelated();
    let attached = [AttachedEnvironmentTemplate::from(&other)];
    for field in [
        Field::Argument,
        Field::EntryValue,
        Field::StepEnvironmentEnableIf,
    ] {
        for attached in [&[][..], &attached[..]] {
            let check = evaluations(field, |jt| {
                let ctx = jt.default_validation_context();
                check_environment_templates(jt, attached, &ctx).unwrap();
            });
            // The argument once, in the re-run; the value once, at step 5;
            // the `enableIf` once, at step 6.
            assert!(
                (0.75..1.25).contains(&check),
                "{field:?} with {} attachments: check_environment_templates evaluates it \
                 about {check:.2} times",
                attached.len()
            );
            let statuses = evaluations(field, |jt| {
                let ctx = jt.default_validation_context();
                drop(known_environment_statuses(jt, attached, &ctx));
            });
            // The argument not at all; the value once, for the Step's
            // effective values, which an `enableIf` may read; the
            // `enableIf` once, for the Step Environment's status.
            let want = match field {
                Field::Argument => 0.0..0.25,
                Field::EntryValue | Field::StepEnvironmentEnableIf => 0.75..1.25,
            };
            assert!(
                want.contains(&statuses),
                "{field:?} with {} attachments: known_environment_statuses evaluates it \
                 about {statuses:.2} times",
                attached.len()
            );
        }
    }
}
