// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` at job creation: the context `create_job` needs, and what
//! it does with a Step's `environment:` entries (Template Schemas §3.2,
//! §7.4.1).

use openjd_model::{create_job, JobParameterValues};

use crate::env_params_common::{create_ok, job_ok, job_params, jt, template_ctx, STEP};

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
