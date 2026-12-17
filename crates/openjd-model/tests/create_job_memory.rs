// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Bytes `create_job` allocates, measured with a counting global allocator:
//! with attached Environment Templates, the work grows with the number of
//! attachments plus the number of Job Parameters, not with their product.
//!
//! This is its own test binary so the allocator sees nothing but these
//! job creations, and it holds a single `#[test]` so no other test
//! allocates concurrently.

use openjd_model::{
    create_job, decode_environment_template, decode_job_template, preprocess_job_parameters,
    AttachedEnvironmentTemplate, CallerLimits, JobParameterInputValues, PathParameterOptions,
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

/// Job Parameters each attached Environment Template defines.
const PARAMS: usize = 50;

/// Which of job creation's per-Environment evaluations the attachments of
/// [`environment_templates`] exercise.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// No `ENV_PARAMS`: the Environment's carried-forward check evaluates
    /// its `onEnter` argument, which reads a Job Parameter.
    CarriedForward,
    /// As [`Kind::CarriedForward`], with the Job Parameter read a PATH, so
    /// the check reads its `RawParam.*`, which the copy of what it reads
    /// must hold.
    PathParameter,
    /// `ENV_PARAMS`, `activation: ALWAYS`: the Step evaluates the
    /// Environment's `enableIf`, which reads a Job Parameter and its own
    /// parameter (§7.4.1 step 6).
    EnableIfForStep,
    /// `ENV_PARAMS`, `activation: ON_REQUEST` and requested by no Step: its
    /// `enableIf` is evaluated once for the Job (§4 item 6).
    EnableIfForJob,
    /// `ENV_PARAMS`, `activation: ALWAYS`, no `enableIf`: its
    /// `hostRequirements`, which read a Job Parameter, are resolved for the
    /// Step (§7.4.1 step 8).
    HostRequirements,
    /// As [`Kind::HostRequirements`] with `activation: ON_REQUEST` and
    /// requested by no Step: its `hostRequirements` are checked once for the
    /// Job with its own parameters unresolved (§4 item 5).
    HostRequirementsForJob,
    /// As [`Kind::HostRequirements`] with an `enableIf` that reads a Job
    /// Parameter and is false: its `hostRequirements` are checked for the
    /// Step that disables it, with its own parameters unresolved (§4 item 5).
    HostRequirementsDisabled,
}

/// `n` Environment Templates of `kind`, each defining [`PARAMS`] STRING
/// Job Parameters with a `default`.
fn environment_templates(n: usize, kind: Kind) -> Vec<openjd_model::template::EnvironmentTemplate> {
    (0..n)
        .map(|i| {
            let path = matches!(kind, Kind::PathParameter);
            let params: Vec<_> = (0..PARAMS)
                .map(|k| {
                    let t = if path && k == 0 { "PATH" } else { "STRING" };
                    serde_json::json!({"name": format!("E{i}x{k}"), "type": t, "default": "x"})
                })
                .collect();
            let mut env = serde_json::json!({
                "name": format!("A{i}"),
                "script": {"actions": {"onEnter": {
                    "command": "echo", "args": [format!("{{{{ Param.E{i}x0 }}}}")]
                }}}
            });
            let mut et = serde_json::json!({
                "specificationVersion": "environment-2023-09",
                "parameterDefinitions": params,
            });
            let activation = match kind {
                Kind::CarriedForward | Kind::PathParameter => None,
                Kind::EnableIfForStep => Some("ALWAYS"),
                Kind::EnableIfForJob | Kind::HostRequirementsForJob => Some("ON_REQUEST"),
                Kind::HostRequirements => Some("ALWAYS"),
                Kind::HostRequirementsDisabled => Some("BY_DEFAULT"),
            };
            if let Some(activation) = activation {
                et["extensions"] = serde_json::json!(["EXPR", "ENV_PARAMS"]);
                env["activation"] = serde_json::json!(activation);
                env["envParameterDefinitions"] =
                    serde_json::json!([{"name": "P", "type": "STRING", "default": "d"}]);
                if matches!(
                    kind,
                    Kind::HostRequirements
                        | Kind::HostRequirementsForJob
                        | Kind::HostRequirementsDisabled
                ) {
                    env["hostRequirements"] = serde_json::json!({"attributes": [{
                        "name": format!("attr.custom.a{i}"),
                        "anyOf": [format!("{{{{ Param.E{i}x1 }}}}")],
                    }]});
                    if matches!(kind, Kind::HostRequirementsDisabled) {
                        env["enableIf"] = serde_json::json!(format!("Param.E{i}x2 == 'y'"));
                    }
                } else {
                    env["enableIf"] =
                        serde_json::json!(format!("Param.E{i}x1 == 'x' and Env.Param.P == 'd'"));
                }
            }
            et["environment"] = env;
            decode_environment_template(et, Some(EXTENSIONS), &CallerLimits::default()).unwrap()
        })
        .collect()
}

/// Bytes allocated while `create_job` creates a one-Step Job with `n`
/// attachments of `kind` ([`environment_templates`]) and their Job
/// Parameters' defaults.
fn allocated(n: usize, kind: Kind) -> usize {
    let jt = decode_job_template(
        serde_json::json!({
            "specificationVersion": "jobtemplate-2023-09",
            "extensions": ["EXPR", "ENV_PARAMS"],
            "name": "J",
            "steps": [{"name": "S", "script": {"actions": {"onRun": {"command": "true"}}}}],
        }),
        Some(EXTENSIONS),
        &CallerLimits::default(),
    )
    .unwrap();
    let ets = environment_templates(n, kind);
    let attached: Vec<_> = ets.iter().map(AttachedEnvironmentTemplate::from).collect();
    let mut opts = PathParameterOptions::new("/templates", "/work");
    opts.path_format = openjd_expr::path_mapping::PathFormat::Posix;
    let values =
        preprocess_job_parameters(&jt, &JobParameterInputValues::new(), &attached, &opts).unwrap();
    assert_eq!(values.len(), n * PARAMS);
    let ctx = jt.default_validation_context();
    let before = TOTAL.load(Relaxed);
    let job = create_job(&jt, &attached, &values, &ctx).unwrap();
    let after = TOTAL.load(Relaxed);
    assert_eq!(job.parameters.len(), n * PARAMS);
    after - before
}

#[test]
fn create_job_allocates_in_proportion_to_the_attachments_and_job_parameters() {
    // Doubling the attachments doubles the Job Parameters as well, so a
    // cost of attachments plus Job Parameters doubles, and one of
    // attachments times Job Parameters, such as a copy of every Job
    // Parameter for each Environment of the Job, quadruples.
    for kind in [
        Kind::CarriedForward,
        Kind::PathParameter,
        Kind::EnableIfForStep,
        Kind::EnableIfForJob,
        Kind::HostRequirements,
        Kind::HostRequirementsForJob,
        Kind::HostRequirementsDisabled,
    ] {
        let (n, two_n) = (allocated(64, kind), allocated(128, kind));
        assert!(
            two_n < n * 3,
            "{kind:?}: 64 attachments of {PARAMS} Job Parameters allocate {n} bytes, 128 \
             allocate {two_n}: more than 3 times as many"
        );
    }
}
