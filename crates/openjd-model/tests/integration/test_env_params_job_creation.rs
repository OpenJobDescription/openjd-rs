// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` at job creation: the context `create_job` needs, and what
//! it does with a Step's `environment:` entries (Template Schemas §3.2,
//! §7.4.1).

use openjd_model::{create_job, JobParameterValues};

use crate::env_params_common::{create_ok, job_ok, job_params, jt, table, template_ctx, STEP};

#[test]
fn create_job_rejects_a_context_without_env_params() {
    let jt = job_ok(&jt(STEP));
    let mut exts = openjd_model::Extensions::new();
    exts.insert(openjd_model::ModelExtension::Expr);
    let ctx = openjd_model::ValidationContext::with_extensions(
        openjd_model::SpecificationRevision::V2023_09,
        exts,
    );
    let err = create_job(&jt, &JobParameterValues::new(), &ctx)
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        "Compatibility error: create_job requires a context enabling every extension the \
         template declares: missing ENV_PARAMS. An application that does not support an \
         extension should reject the template at decode via its supported-extensions list."
    );
}

#[test]
fn environment_entries_are_not_step_dependencies() {
    // §3.2 item 3: an entry does not delay scheduling.
    let job = create_ok(
        &jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: X, type: STRING, default: a}]
  variables: {V: v}
steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies: [{environment: E, parameters: {X: b}}, {dependsOn: A}]
  script: {actions: {onRun: {command: x}}}
- name: C
  dependencies: [{environment: E, parameters: {X: c}}]
  script: {actions: {onRun: {command: x}}}
"#),
        &[],
    )
    .job;
    let deps: Vec<_> = job.steps[1]
        .dependencies
        .iter()
        .flatten()
        .map(|d| d.depends_on.as_str())
        .collect();
    assert_eq!(deps, ["A"]);
    assert_eq!(job.steps[2].dependencies, None);
    let graph = openjd_model::StepDependencyGraph::new(&job).unwrap();
    assert_eq!(graph.topo_sorted_names().unwrap(), ["A", "B", "C"]);
}

#[test]
fn create_job_rejects_a_second_entry_for_an_environment_in_an_edited_template() {
    let mut jt = job_ok(&jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: N, type: INT, default: 0}]
  variables: {V: v}
steps:
- name: S
  dependencies: [{environment: E, parameters: {N: 1}}, {environment: Ext, parameters: {I: 1}}]
  script: {actions: {onRun: {command: x}}}
"#));
    let params = job_params(&jt, &[]);
    let deps = jt.steps[0].dependencies.as_mut().unwrap();
    let (e, x) = (deps[0].clone(), deps[1].clone());
    deps.push(e);
    deps.push(x);
    // The duplicates are §7.4.1 step 2 errors; the first Ext entry is still
    // resolved, in step 3, and names no Environment.
    let err = create_job(&jt, &params, &template_ctx(&jt)).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Model validation error: 3 validation errors for JobTemplate\n\
         steps[0] -> dependencies[2] -> environment:\n\tduplicate environment dependency 'E'.\n\
         steps[0] -> dependencies[3] -> environment:\n\tduplicate environment dependency 'Ext'.\n\
         steps[0] -> dependencies[1] -> environment:\n\tnames Environment 'Ext', which is not a \
         jobEnvironments entry of the Job Template, and no Environment Template is attached. The \
         entry is required; set 'required: false' if the Step can run without the Environment \
         (Template Schemas §3.2.1 item 2)."
    );
}

// ── Cost ─────────────────────────────────────────────────────────────

/// Run `f` on its own thread and fail if it does not finish within `limit`,
/// as `test_chunk_scaling::within_deadline` does for huge ranges.
fn within_deadline<F: FnOnce() + Send + 'static>(limit: std::time::Duration, f: F) {
    let (done, finished) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        f();
        let _ = done.send(());
    });
    match finished.recv_timeout(limit) {
        Ok(()) => worker.join().unwrap(),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            std::panic::resume_unwind(worker.join().unwrap_err())
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("did not finish within {limit:?}: is job creation quadratic in the Job Environments?")
        }
    }
}

/// A Job Template with `head`, `count` Job Environments `E0`, `E1`, ...
/// each written as `env` with `NAME` for its name, and `steps` Steps.
fn many_job_environments(head: &str, env: &str, count: usize, steps: usize) -> String {
    let mut src = format!("{head}jobEnvironments:\n");
    for i in 0..count {
        src.push_str(&env.replace("NAME", &format!("E{i}")));
    }
    src.push_str("steps:\n");
    for k in 0..steps {
        src.push_str(&format!(
            "- name: S{k}\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
        ));
    }
    src
}

/// Create the Job from `src` within `limit`; decoding is not timed.
fn creates_within(src: &str, limit: std::time::Duration) {
    let jt = job_ok(src);
    let params = job_params(&jt, &[]);
    within_deadline(limit, move || {
        create_job(&jt, &params, &template_ctx(&jt)).unwrap();
    });
}

/// `Job.EnvNames` holds every Job Environment's name, so job creation binds
/// it only for a Job Template that lists `ENV_PARAMS`, and gives a Job
/// Environment's carried-forward checks the list only when the Environment
/// reads it. Otherwise each of `count` Environments' checks would copy a
/// list of `count` names: in a debug build, 12,000 Job Environments take
/// about 0.3 s, and about 12 s with the copy.
#[test]
fn job_creation_is_linear_in_job_environments_that_do_not_read_job_env_names() {
    let env = "- {name: NAME, variables: {V: v}}\n";
    let rows = [
        (
            "EXPR only",
            "specificationVersion: jobtemplate-2023-09\nextensions: [EXPR]\nname: J\n",
        ),
        ("ENV_PARAMS", crate::env_params_common::HEAD),
    ];
    table(&rows, |head| {
        creates_within(
            &many_job_environments(head, env, 12_000, 1),
            std::time::Duration::from_secs(4),
        )
    });
}

/// The `WRAP_ACTIONS` single-layer rule looks up each wrapping Environment
/// in a set of the Step's entered names, so it is linear in the Job
/// Environments per Step: in a debug build, 3,000 wrapping Job Environments
/// and 50 Steps take about 0.7 s, and about 19 s with a scan of every Job
/// Environment per wrapping one.
#[test]
fn the_single_layer_check_is_linear_in_job_environments_per_step() {
    let env =
        "- {name: NAME, activation: ON_REQUEST, script: {actions: {onWrapEnvEnter: {command: x}, \
               onWrapTaskRun: {command: x}, onWrapEnvExit: {command: x}}}}\n";
    creates_within(
        &many_job_environments(crate::env_params_common::WRAP_HEAD, env, 3_000, 50),
        std::time::Duration::from_secs(5),
    );
}
