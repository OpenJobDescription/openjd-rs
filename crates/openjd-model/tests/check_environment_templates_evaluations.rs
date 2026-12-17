// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! How many times `check_environment_templates` and
//! `known_environment_statuses` evaluate a format string, measured with a
//! counting global allocator as the bytes they allocate for an expression
//! that builds a large list: once for each stage of the check that needs
//! the field (its re-run of template validation, or the §7.4.1 step that
//! resolves it, and a Step's known scope for its `let` bindings), and not
//! at all where neither an error nor a status depends on it.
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

/// Where the submission of [`submission`] evaluates [`costly`].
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
    /// The Job name, which the check's re-run leaves to template
    /// validation.
    JobName,
    /// A Step's `let` binding, in a Step with `hostRequirements`, which
    /// the re-run evaluates once with the Step and the Step's known scope
    /// once more.
    StepLetWithHostRequirements,
    /// As [`Field::StepLetWithHostRequirements`], with a binding that fails
    /// once `Job.EnvNames` is known.
    FailingStepLetWithHostRequirements,
    /// As [`Field::FailingStepLetWithHostRequirements`], in a Step with a
    /// `parameterSpace` and no `hostRequirements`.
    FailingStepLetWithParameterSpace,
    /// The attachment's `enableIf`, which the check decides at §7.4.1 step
    /// 6 and leaves out of the re-run of the attachment.
    AttachmentEnableIf,
    /// An attribute of the attachment's `hostRequirements`, which the check
    /// resolves at §7.4.1 step 8 and leaves out of the re-run.
    AttachmentHostRequirements,
    /// The `default` of the attachment's Environment parameter, which the
    /// check evaluates for the Steps' effective values and leaves out of
    /// the re-run.
    AttachmentDefault,
}

impl Field {
    /// Every field, in declaration order.
    const ALL: [Field; 10] = [
        Field::Argument,
        Field::EntryValue,
        Field::StepEnvironmentEnableIf,
        Field::JobName,
        Field::StepLetWithHostRequirements,
        Field::FailingStepLetWithHostRequirements,
        Field::FailingStepLetWithParameterSpace,
        Field::AttachmentEnableIf,
        Field::AttachmentHostRequirements,
        Field::AttachmentDefault,
    ];

    /// Whether [`costly`] is in the attachment, not the Job Template.
    fn in_attachment(self) -> bool {
        matches!(
            self,
            Field::AttachmentEnableIf
                | Field::AttachmentHostRequirements
                | Field::AttachmentDefault
        )
    }
}

/// A Job Template and the Environment Templates attached to it.
struct Submission {
    job_template: JobTemplate,
    attached: Vec<EnvironmentTemplate>,
}

/// A Job Template listing `ENV_PARAMS`, with one ON_REQUEST Job
/// Environment `E` of one STRING parameter and three Steps that each
/// request it, and, for a field in the attachment or when `attach` is set,
/// one attached Environment Template, evaluating [`costly`] of `n` in
/// `field`.
fn submission(field: Field, n: usize, attach: bool) -> Submission {
    let (args, value) = match field {
        Field::Argument => (vec![costly(n)], "v".to_string()),
        Field::EntryValue => (vec!["a".to_string()], costly(n)),
        _ => (vec!["a".to_string()], "v".to_string()),
    };
    let binding = match field {
        Field::StepLetWithHostRequirements => Some(format!("m = len([x * 2 for x in range({n})])")),
        Field::FailingStepLetWithHostRequirements | Field::FailingStepLetWithParameterSpace => {
            Some(format!(
                "m = [x * 2 for x in range({n})][len(Job.EnvNames) + {n}]"
            ))
        }
        _ => None,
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
            if let Some(binding) = &binding {
                step["let"] = serde_json::json!([binding]);
                if let Field::FailingStepLetWithParameterSpace = field {
                    step["parameterSpace"] = serde_json::json!({"taskParameterDefinitions": [
                        {"name": "T", "type": "INT", "range": [1, 2]},
                    ]});
                } else {
                    step["hostRequirements"] =
                        serde_json::json!({"amounts": [{"name": "amount.worker.vcpu", "min": 1}]});
                }
            }
            step
        })
        .collect();
    let name = match field {
        Field::JobName => costly(n),
        _ => "J".to_string(),
    };
    let job_template = decode_job_template(
        serde_json::json!({
            "specificationVersion": "jobtemplate-2023-09",
            "extensions": EXTENSIONS,
            "name": name,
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
    .unwrap();
    let attached = if field.in_attachment() {
        vec![attachment(field, n)]
    } else if attach {
        vec![unrelated()]
    } else {
        Vec::new()
    };
    Submission {
        job_template,
        attached,
    }
}

/// An Environment Template `A`, entered by every Step, evaluating
/// [`costly`] of `n` in `field`.
fn attachment(field: Field, n: usize) -> EnvironmentTemplate {
    let mut env = serde_json::json!({
        "name": "A",
        "envParameterDefinitions": [{"name": "Q", "type": "STRING", "default": "q"}],
        "script": {"actions": {"onEnter": {"command": "true"}}},
    });
    match field {
        Field::AttachmentEnableIf => {
            env["enableIf"] = serde_json::json!(format!("len([x * 2 for x in range({n})]) > 0"));
        }
        Field::AttachmentHostRequirements => {
            env["hostRequirements"] = serde_json::json!({"attributes": [{
                "name": "attr.custom.a",
                "anyOf": [format!("v{}", costly(n))],
            }]});
        }
        Field::AttachmentDefault => {
            env["envParameterDefinitions"][0]["default"] = serde_json::json!(costly(n));
        }
        _ => unreachable!("{field:?} is not in the attachment"),
    }
    decode_environment_template(
        serde_json::json!({
            "specificationVersion": "environment-2023-09",
            "extensions": EXTENSIONS,
            "environment": env,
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

/// The extra bytes `f` allocates for a submission whose [`costly`] fields
/// build a list of 20,000 integers rather than 1, in units of what
/// decoding it allocates extra, which evaluates each field once: about
/// the number of times `f` evaluates each.
fn evaluations(
    field: Field,
    attach: bool,
    f: impl Fn(&JobTemplate, &[AttachedEnvironmentTemplate<'_>]),
) -> f64 {
    let (small, large) = (1, 20_000);
    let decoded = |n| allocated(|| drop(submission(field, n, attach)));
    let unit = decoded(large) - decoded(small);
    let run = |sub: &Submission| {
        let attached: Vec<_> = sub
            .attached
            .iter()
            .map(AttachedEnvironmentTemplate::from)
            .collect();
        allocated(|| f(&sub.job_template, &attached))
    };
    let (small, large) = (
        submission(field, small, attach),
        submission(field, large, attach),
    );
    let extra = run(&large) as f64 - run(&small) as f64;
    extra / unit as f64
}

impl Field {
    /// About how many times `check_environment_templates` and
    /// `known_environment_statuses` evaluate the field.
    fn expected(self) -> (f64, f64) {
        match self {
            // Once in the re-run; the statuses depend on no action.
            Field::Argument => (1.0, 0.0),
            // Once at step 5, for the Step's effective values, which an
            // `enableIf` may read.
            Field::EntryValue | Field::AttachmentDefault => (1.0, 1.0),
            // Once at step 6, for the Environment's status.
            Field::StepEnvironmentEnableIf | Field::AttachmentEnableIf => (1.0, 1.0),
            // Only template validation checks it.
            Field::JobName => (0.0, 0.0),
            // Once in the re-run with the Step, and once for the Step's
            // known scope, which the statuses read too.
            Field::StepLetWithHostRequirements
            | Field::FailingStepLetWithHostRequirements
            | Field::FailingStepLetWithParameterSpace => (2.0, 1.0),
            // Once at step 8; no status depends on it.
            Field::AttachmentHostRequirements => (1.0, 0.0),
        }
    }
}

#[test]
fn check_environment_templates_evaluates_each_reported_field_once() {
    for field in Field::ALL {
        // A field in the attachment always has one; any other is measured
        // with no attachment and with one no entry requests.
        let attach: &[bool] = if field.in_attachment() {
            &[true]
        } else {
            &[false, true]
        };
        let (want_check, want_statuses) = field.expected();
        for &attach in attach {
            let check = evaluations(field, attach, |jt, attached| {
                let ctx = jt.default_validation_context();
                // A failing binding fails the check; only the cost is read.
                let _ = check_environment_templates(jt, attached, &ctx);
            });
            assert!(
                (check - want_check).abs() < 0.25,
                "{field:?} (attached: {attach}): check_environment_templates evaluates it \
                 about {check:.2} times, not {want_check}"
            );
            let statuses = evaluations(field, attach, |jt, attached| {
                let ctx = jt.default_validation_context();
                drop(known_environment_statuses(jt, attached, &ctx));
            });
            assert!(
                (statuses - want_statuses).abs() < 0.25,
                "{field:?} (attached: {attach}): known_environment_statuses evaluates it \
                 about {statuses:.2} times, not {want_statuses}"
            );
        }
    }
}
