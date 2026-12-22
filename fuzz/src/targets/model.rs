// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! openjd-model targets: decode → preprocess → create_job → parameter-space
//! iteration → dependency graph → run-time format-string resolution, the
//! path `openjd check` / `openjd run` and the worker agent take on an
//! untrusted template.
//!
//! Oracles beyond "never panics":
//! - **Validation implies runnable**: a
//!   template that decodes and instantiates must not fail at run time with
//!   an error no value can cause (an undefined symbol, unknown function,
//!   unknown member, or unsupported syntax), or refuse to order operands the
//!   library orders, when its actions, `let` bindings, and embedded files are
//!   resolved the way the session resolves them. A type error that depends
//!   on the parameter values is allowed, and a value the static pass folded
//!   is not compared with the run.
//! - **Preprocess idempotence**: feeding
//!   `preprocess_job_parameters` its own output yields the same values.
//! - **Determinism and Eq/Hash agreement** on created jobs.
//! - **Parameter-space consistency**: `len` matches
//!   iteration, `get(i)` equals the i-th iterated set, and every iterated set
//!   passes `contains` / `validate_containment`.
//! - **Topological order** respects every declared dependency.
//! - **Serde round trips**: every job task parameter and cancelation mode
//!   survives a serde round trip unchanged.
//! - **Attachments**: labels rename only the documents, and the Job names
//!   each Environment's document, the attachments first.

use crate::gen::template::{environment_template, job_template, ParamInfo};
use crate::gen::{self, one_in, pick, upto};
use crate::targets::text_and_control;
use crate::{known_issue, oracle};
use arbitrary::Unstructured;
use openjd_expr::{
    ExprValue, ExpressionError, FormatString, FormatStringOptions, FunctionLibrary, HostContext,
    PathFormat, SerializedSymbolTable, SymbolTable,
};
use openjd_model::job::{Document, EnvironmentStatus, Job, Step};
use openjd_model::template::{EnvironmentTemplate, JobTemplate};
use openjd_model::{
    capabilities, check_environment_templates, create_job, decode_environment_template,
    decode_job_template, decode_template, evaluate_let_bindings, known_environment_statuses,
    merge_job_parameter_definitions, preprocess_job_parameters,
    template::parse::{document_string_to_object, document_string_to_value},
    AttachedEnvironmentTemplate, CallerLimits, DocumentType, JobParameterInputValues,
    JobParameterType, JobParameterValues, ModelError, ModelExtension, PathElement,
    PathParameterOptions, StepDependencyGraph, StepParameterSpaceIterator, SubmissionWarning,
    TaskParameterSet, TemplateSpecificationVersion,
};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::str::FromStr;

fn all_extensions() -> Vec<&'static str> {
    ModelExtension::ALL.iter().map(|e| e.as_str()).collect()
}

fn limits() -> CallerLimits {
    CallerLimits {
        max_eval_memory_bytes: Some(8 << 20),
        max_eval_operations: Some(200_000),
        max_task_count: Some(100_000),
        ..Default::default()
    }
}

fn hash_of<T: Hash>(v: &T) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// An error template validation should have caught: one no parameter
/// value can cause. Static typing may accept an expression that fails with
/// particular values, so a type error or dispatch miss is not one of them
/// (see `check_accepted_then_fails`).
fn is_static_error(e: &ExpressionError) -> bool {
    crate::targets::expr::is_static_miss(e)
}

/// The static `ExpressionError` behind a model error, if any: an
/// expression error, or the source of a `create_job` format-string failure
/// (job name, host-requirement names, range values).
pub fn model_static_error(e: &ModelError) -> Option<&ExpressionError> {
    match e {
        ModelError::Expression(x) if is_static_error(x) => Some(x),
        ModelError::FormatStringError {
            source: Some(x), ..
        } if is_static_error(x) => Some(x),
        _ => None,
    }
}

/// Input values for a template's parameters: CLI-style strings, typed
/// values, or absent.
fn inputs(u: &mut Unstructured<'_>, params: &[ParamInfo]) -> JobParameterInputValues {
    let mut out = JobParameterInputValues::new();
    for p in params {
        match upto(u, 3) {
            0 => {}
            1 => {
                let v = crate::gen::template::json_value_of(u, &p.ty);
                let s = match v {
                    serde_json::Value::String(s) => s,
                    other => other.to_string(),
                };
                out.insert(p.name.clone(), ExprValue::String(s));
            }
            _ => {
                let v = crate::gen::value::value_of(u, &p.ty, PathFormat::Posix);
                out.insert(p.name.clone(), v);
            }
        }
    }
    if one_in(u, 8) {
        out.insert("Unknown".into(), ExprValue::Int(1));
    }
    out
}

/// Run the whole instantiation pipeline and its oracles.
pub fn pipeline(
    template: &JobTemplate,
    env_templates: &[EnvironmentTemplate],
    input: &JobParameterInputValues,
    u: &mut Unstructured<'_>,
    source: &str,
) {
    param_def_surface(template);
    let _ = template.profile();
    let _ = template.description();
    let _ = template.name().raw();
    for d in template.parameter_definitions_list() {
        let _ = (
            d.default_value(),
            d.min_length(),
            d.allowed_values_strings(),
        );
        let _ = (
            d.description(),
            d.type_name(),
            d.path_properties(),
            d.max_length(),
        );
        let _ = (
            d.min_value_i64(),
            d.max_value_i64(),
            d.min_value_f64(),
            d.max_value_f64(),
        );
        let _ = (d.allowed_values_i64(), d.allowed_values_f64());
        // Constraint checks on a value of the parameter's own type.
        let v = crate::gen::value::value_of(u, &d.job_param_type().expr_type(), PathFormat::Posix);
        let _ = d.check_constraints(&v);
    }
    for env in template.job_environments.iter().flatten() {
        if let Some(s) = &env.script {
            let _ = s.actions.iter_named().count();
        }
    }
    // A fresh context for the template's revision has no extensions, and
    // path options keep the directories they are given.
    let rev = template.default_validation_context().profile.revision();
    let fresh = openjd_model::ValidationContext::new(rev);
    oracle!(
        fresh.profile.revision() == rev && fresh.profile.extensions().is_empty(),
        "ValidationContext::new({rev}) is not a bare {rev} context"
    );
    // (Derived from the template rather than drawn, so later draws stay put.)
    let (tdir, cwd) = (
        format!("/t/{}", template.steps.len()),
        format!("/c/{}", source.len()),
    );
    let opts = PathParameterOptions::new(&tdir, &cwd);
    oracle!(
        opts.job_template_dir == tdir && opts.current_working_dir == cwd,
        "PathParameterOptions::new({tdir:?}, {cwd:?}) does not keep them"
    );
    // Attached without labels, so each is named `EnvironmentTemplate[i]`.
    let plain: Vec<AttachedEnvironmentTemplate<'_>> = env_templates
        .iter()
        .map(AttachedEnvironmentTemplate::from)
        .collect();
    if let Ok(merged) = merge_job_parameter_definitions(template, &plain) {
        for m in &merged {
            let _ = m.validate_satisfiable();
        }
    }

    let fmt = *pick(u, &[PathFormat::Posix, PathFormat::Windows]);
    let (tdir, cwd) = match fmt {
        PathFormat::Windows => ("C:\\tmpl", "C:\\cwd"),
        _ => ("/tmpl", "/cwd"),
    };
    let path_options = PathParameterOptions {
        job_template_dir: tdir,
        current_working_dir: cwd,
        path_format: fmt,
        allow_template_dir_walk_up: one_in(u, 2),
        allow_uri_path_values: one_in(u, 2),
    };
    let Ok(values) = preprocess_job_parameters(template, input, &plain, &path_options) else {
        return;
    };

    // Idempotence: preprocessing its own output changes nothing.
    let again_input: JobParameterInputValues = values
        .iter()
        .map(|(k, v)| (k.clone(), v.value.clone()))
        .collect();
    match preprocess_job_parameters(template, &again_input, &plain, &path_options) {
        Ok(again) => {
            for (k, v) in &values {
                let a = again.get(k);
                let same = a.is_some_and(|a| a.value.equals(&v.value));
                let path_typed = v.value.expr_type().to_string().contains("path")
                    || matches!(
                        v.param_type,
                        JobParameterType::Path | JobParameterType::ListPath
                    );
                // The known issue is a URI value (`s3://b/x`) re-normalized
                // as a relative path; any other PATH change is a failure.
                let uri = path_strings(&v.value).iter().any(|s| looks_like_uri(s));
                if path_typed && uri {
                    known_issue!(
                        "model-preprocess-path-idempotence",
                        same,
                        "preprocess not idempotent for {k:?}: {:?} -> {:?}",
                        v.value,
                        a.map(|a| &a.value)
                    );
                } else {
                    oracle!(
                        same,
                        "preprocess not idempotent for {k:?}: {:?} -> {:?}",
                        v.value,
                        a.map(|a| &a.value)
                    );
                }
            }
        }
        Err(e) => oracle!(
            false,
            "preprocess_job_parameters rejects its own output: {e}\n{again_input:?}"
        ),
    }

    let ctx = template
        .default_validation_context()
        .with_caller_limits(limits());
    if !env_templates.is_empty() {
        attached(template, env_templates, &values, &ctx, source);
    }
    let job = match create_job(template, &[], &values, &ctx) {
        Ok(j) => j,
        Err(e) => {
            if let Some(x) = model_static_error(&e) {
                oracle!(
                    false,
                    "template validated but create_job fails with an error no value can cause: {x}"
                );
            }
            return;
        }
    };
    match create_job(template, &[], &values, &ctx) {
        Ok(j2) => {
            oracle!(j2 == job, "create_job is nondeterministic");
            oracle!(hash_of(&j2) == hash_of(&job), "equal jobs hash differently");
        }
        Err(e) => oracle!(false, "create_job succeeded once then failed: {e}"),
    }

    // Nothing is attached here, so job creation names no Environment's
    // document, and records statuses exactly for a Job Template that lists
    // ENV_PARAMS. Without ENV_PARAMS the Job has no `environment:` entries
    // and no Environment parameters, every Step enters every Environment
    // of the Job, and job creation discards no host requirements.
    oracle!(
        job.job_environment_documents.is_none(),
        "a Job with nothing attached names its Environments' documents"
    );
    let lists_env_params = template.profile().has_extension(ModelExtension::EnvParams);
    for step in &job.steps {
        oracle!(
            step.environment_statuses.is_some() == lists_env_params,
            "step {:?}: environment statuses present is not the template listing ENV_PARAMS",
            step.name
        );
        // The statuses are the one record of what a Step enters, and the
        // list and the per-Environment answer read them alike.
        let entered = job.entered_job_environments(step);
        for r in &entered {
            oracle!(
                step.enters_job_environment(&r.document, &r.environment),
                "step {:?} lists {:?} but does not enter it",
                step.name,
                r.environment
            );
        }
        for v in step.environment_parameters.iter().flatten() {
            oracle!(
                step.environment_parameters_for(&v.document, &v.environment)
                    .is_some_and(|found| found.values_equal(v)),
                "step {:?}: environment_parameters_for does not find its values for {:?}",
                step.name,
                v.environment
            );
            check_environment_parameter_table(&job, step, v);
        }
        if lists_env_params {
            continue;
        }
        oracle!(
            step.discarded_host_requirements.is_empty(),
            "step {:?} without ENV_PARAMS discards host requirements",
            step.name
        );
        oracle!(
            step.environment_parameters.is_none(),
            "step {:?} without ENV_PARAMS has Environment parameter values",
            step.name
        );
        oracle!(
            step.environment_parameters_equal(&job.steps[0]),
            "steps without ENV_PARAMS have different Environment parameter values"
        );
        oracle!(
            entered.len() == job.job_environments.as_ref().map_or(0, Vec::len),
            "step {:?} without ENV_PARAMS leaves out an Environment of the Job",
            step.name
        );
        for env in job.job_environments.iter().flatten() {
            oracle!(
                step.enters_job_environment(&Document::JobTemplate, &env.name),
                "step {:?} does not enter {:?}",
                step.name,
                env.name
            );
            oracle!(
                step.environment_parameters_for(&Document::JobTemplate, &env.name)
                    .is_none(),
                "step {:?} has values for {:?} without ENV_PARAMS",
                step.name,
                env.name
            );
        }
        oracle!(
            step.enters_same_job_environments(&job.steps[0]),
            "steps without ENV_PARAMS enter different Environments of the Job"
        );
    }
    surface(template, &job, &ctx);
    bind_job_parameters_as_environment_parameters(&values);
    check_dependencies(&job);
    for step in &job.steps {
        let tasks = check_param_space(step);
        run_time_resolution(template, &job, step, &values, &tasks, u);
    }
}

fn check_dependencies(job: &Job) {
    let Ok(graph) = StepDependencyGraph::new(job) else {
        return;
    };
    let _ = (
        graph.max_indegree(),
        graph.max_outdegree(),
        graph.node_count(),
    );
    for (i, step) in job.steps.iter().enumerate() {
        let node = graph.step_node(&step.name);
        oracle!(node.is_some(), "graph has no node for step {:?}", step.name);
        if let Some(n) = graph.node(i) {
            for &e in n.in_edges.iter().chain(&n.out_edges) {
                oracle!(graph.edge(e).is_some(), "node {i} lists missing edge {e}");
            }
        }
    }
    for env in job.job_environments.iter().flatten() {
        if let Some(s) = &env.script {
            let a = &s.actions;
            let named = a.iter_named().count();
            oracle!(
                named == a.iter_actions().count() && a.has_any_action() == (named > 0),
                "Environment of the Job action helpers disagree: {named} named actions"
            );
            // The wrap hooks are a subset of the named actions.
            let hooks = a
                .wrap_hooks()
                .iter()
                .filter(|(_, h, _)| h.is_some())
                .count();
            oracle!(
                a.has_any_wrap_hook() == (hooks > 0) && hooks <= named,
                "Environment of the Job wrap hooks: {hooks} of {named} named actions"
            );
        }
    }
    if let Ok(order) = graph.topo_sorted() {
        oracle!(order.len() == job.steps.len(), "topo sort dropped steps");
        let pos = |name: &str| order.iter().position(|&i| job.steps[i].name == name);
        for step in &job.steps {
            for dep in step.dependencies.iter().flatten() {
                let (a, b) = (pos(&dep.depends_on), pos(&step.name));
                oracle!(
                    a < b,
                    "topo order puts {:?} before its dependency {:?}",
                    step.name,
                    dep.depends_on
                );
            }
        }
        let names = graph.topo_sorted_names();
        oracle!(
            names.is_ok(),
            "topo_sorted succeeded but topo_sorted_names failed"
        );
    }
}

/// Task parameter sets are equal by name, regardless of insertion order.
/// A spec enum's `Display` is its template spelling, which is also its
/// serde form.
fn display_is_serde<T: std::fmt::Display + serde::Serialize>(x: &T, what: &str) {
    let ser = serde_json::to_value(x).ok();
    oracle!(
        ser == Some(serde_json::Value::String(x.to_string())),
        "{what}: displays as {:?} but serializes as {ser:?}",
        x.to_string()
    );
}

/// The document name every attachment gets when labelled, by its index. It
/// contains no `EnvironmentTemplate[`, so a message can be renamed back.
/// The label of attachment `i`: as many bytes as its positional name
/// `EnvironmentTemplate[i]`, so a message's name list, which is capped in
/// bytes, lists as many names with labels as without.
fn attachment_label(i: usize) -> String {
    format!("attached-environment-{i}")
}

/// The submission with `env_templates` attached, in order: `values` came
/// from `preprocess_job_parameters` with the same Environment Templates.
///
/// - Labels rename the documents and nothing else: job creation succeeds
///   with them exactly when it does without, and an error is the same, with
///   each `EnvironmentTemplate[i]` named by its label.
/// - Job creation is deterministic.
/// - The Job lists the attached Environments first, and names each
///   Environment of the Job's document, the attachments by their labels.
/// - Labels rename the documents of `check_environment_templates`'
///   warnings and errors and nothing else; a warning displays as its path,
///   starting with its document, then its message.
/// - `known_environment_statuses` has one entry per Step, and a status it
///   knows is the status job creation gives.
/// - A Job that job creation creates is one `check_environment_templates`
///   reports no error for, since it reports only violations that are
///   certain before any value is known.
fn attached(
    template: &JobTemplate,
    env_templates: &[EnvironmentTemplate],
    values: &JobParameterValues,
    ctx: &openjd_model::ValidationContext,
    source: &str,
) {
    let labels: Vec<String> = (0..env_templates.len()).map(attachment_label).collect();
    let plain: Vec<AttachedEnvironmentTemplate<'_>> = env_templates
        .iter()
        .map(AttachedEnvironmentTemplate::from)
        .collect();
    let labelled: Vec<AttachedEnvironmentTemplate<'_>> = env_templates
        .iter()
        .zip(&labels)
        .map(|(t, l)| AttachedEnvironmentTemplate::new(t).with_label(l))
        .collect();
    for ((p, l), t) in plain.iter().zip(&labelled).zip(env_templates) {
        oracle!(
            std::ptr::eq(p.template, t)
                && std::ptr::eq(l.template, t)
                && p.label.is_none()
                && l.label.is_some(),
            "AttachedEnvironmentTemplate does not keep its template and label"
        );
    }
    // Skipped when the submission's own text has a positional name, which
    // a message could quote.
    let renamable = !source.contains("EnvironmentTemplate[");
    let rename = |s: &str| {
        (0..labels.len()).fold(s.to_string(), |s, i| {
            s.replace(&format!("EnvironmentTemplate[{i}]"), &labels[i])
        })
    };
    let checked = check_environment_templates(template, &plain, ctx);
    let checked_labelled = check_environment_templates(template, &labelled, ctx);
    match (&checked, &checked_labelled) {
        (Ok(ws), Ok(wls)) => {
            oracle!(
                ws.len() == wls.len(),
                "labels change the warnings: {ws:?} vs {wls:?}"
            );
            for (w, wl) in ws.iter().zip(wls) {
                warning_display(w, &labels);
                warning_display(wl, &labels);
                oracle!(
                    relabel_path(&w.path, &labels) == wl.path,
                    "labels change a warning's path beyond its document: {:?} vs {:?}",
                    w.path,
                    wl.path
                );
                oracle!(
                    !renamable || rename(&w.message) == wl.message,
                    "labels change a warning's message beyond its document names: {:?} vs {:?}",
                    w.message,
                    wl.message
                );
            }
        }
        (Err(e), Err(el)) => oracle!(
            !renamable || rename(&e.to_string()) == el.to_string(),
            "labels change a check error beyond its document names: {e} vs {el}"
        ),
        _ => oracle!(
            false,
            "labels change whether check_environment_templates accepts: {checked:?} vs \
             {checked_labelled:?}"
        ),
    }
    let known = known_environment_statuses(template, &labelled, ctx);
    oracle!(
        known.len() == template.steps.len(),
        "known_environment_statuses has {} entries for {} Steps",
        known.len(),
        template.steps.len()
    );
    let created = create_job(template, &plain, values, ctx);
    let job = match (created, create_job(template, &labelled, values, ctx)) {
        (Ok(_), Ok(job)) => job,
        (Err(e), Err(el)) => {
            oracle!(
                !renamable || rename(&e.to_string()) == el.to_string(),
                "labels change an error beyond its document names: {e} vs {el}"
            );
            return;
        }
        (a, b) => {
            oracle!(
                false,
                "labels change whether job creation accepts: {:?} vs {:?}",
                a.err(),
                b.err()
            );
            return;
        }
    };
    if let Err(e) = &checked_labelled {
        oracle!(
            false,
            "check_environment_templates reports an error for a submission whose Job is created: \
             {e}"
        );
    }
    for (step, known) in job.steps.iter().zip(&known) {
        for k in known
            .environments
            .iter()
            .filter(|k| k.status != EnvironmentStatus::NotKnown)
        {
            // Without statuses (no document lists ENV_PARAMS), the Step's
            // Sessions enter every Environment of the Job.
            let agrees = match &step.environment_statuses {
                None => k.status == EnvironmentStatus::Entered,
                Some(s) => s.environments.iter().any(|r| {
                    r.document == k.document
                        && r.environment == k.environment
                        && r.scope == k.scope
                        && r.status == k.status
                }),
            };
            oracle!(
                agrees,
                "step {:?}: known status {k:?} is not job creation's {:?}",
                step.name,
                step.environment_statuses
            );
        }
    }
    match create_job(template, &labelled, values, ctx) {
        Ok(again) => oracle!(
            again == job,
            "create_job with attachments is nondeterministic"
        ),
        Err(e) => oracle!(
            false,
            "create_job with attachments succeeded once then failed: {e}"
        ),
    }
    let environments = job.job_environments.as_deref().unwrap_or_default();
    let documents = job.job_environment_documents.as_deref().unwrap_or_default();
    oracle!(
        documents.len() == environments.len()
            && environments.len()
                == env_templates.len() + template.job_environments.iter().flatten().count(),
        "a Job with {} attachments has {} Environments and {} documents",
        env_templates.len(),
        environments.len(),
        documents.len()
    );
    for (i, (env, d)) in environments.iter().zip(documents).enumerate() {
        let attached = env_templates.get(i);
        let shown = d.to_string();
        let as_expected = match (d, attached) {
            (Document::EnvironmentTemplate { index, label }, Some(t)) => {
                *index == i
                    && label.as_ref() == Some(&labels[i])
                    && shown == labels[i]
                    && env.name == t.environment().name
            }
            (Document::JobTemplate, None) => shown == "JobTemplate",
            _ => false,
        };
        oracle!(
            as_expected,
            "Environment {i} ({:?}) is named by document {d:?}, shown {shown:?}",
            env.name
        );
    }
    for step in &job.steps {
        for r in job.entered_job_environments(step) {
            oracle!(
                step.enters_job_environment(&r.document, &r.environment),
                "step {:?} lists {:?} of {} but does not enter it",
                step.name,
                r.environment,
                r.document
            );
        }
    }
}

/// `path` with each attachment's leading `EnvironmentTemplate[i]` replaced
/// by its label.
fn relabel_path(path: &[PathElement], labels: &[String]) -> Vec<PathElement> {
    match path {
        [PathElement::Field(f), PathElement::Index(i), rest @ ..]
            if f == "EnvironmentTemplate" && *i < labels.len() =>
        {
            std::iter::once(PathElement::Field(labels[*i].clone()))
                .chain(rest.iter().cloned())
                .collect()
        }
        _ => path.to_vec(),
    }
}

/// With attachments, a warning's path starts with its document, and it
/// displays as that document's name, then the rest of the path, then its
/// message.
fn warning_display(w: &SubmissionWarning, labels: &[String]) {
    let shown = w.to_string();
    let doc = match w.path.as_slice() {
        [PathElement::Field(f), PathElement::Index(i), ..] if f == "EnvironmentTemplate" => {
            format!("EnvironmentTemplate[{i}]")
        }
        [PathElement::Field(f), ..] if f == "JobTemplate" || labels.contains(f) => f.clone(),
        _ => {
            oracle!(false, "warning {w:?} does not start with its document");
            return;
        }
    };
    oracle!(
        shown.starts_with(&doc) && shown.ends_with(&format!(": {}", w.message)),
        "warning {w:?} displays as {shown:?}"
    );
}

/// Spec spelling and serde agreement of a decoded template's parameter
/// definitions (any decodable template, not only those that instantiate).
fn param_def_surface(template: &JobTemplate) {
    for d in template.parameter_definitions_list() {
        let t = d.job_param_type();
        let ser = serde_json::to_value(t).ok();
        known_issue!(
            "model-param-type-serde-spelling",
            ser == Some(serde_json::Value::String(t.to_string())),
            "JobParameterType displays as {t} but serializes as {ser:?}"
        );
        if let openjd_model::template::JobParameterDefinition::PATH(p) = d {
            if let Some(o) = &p.object_type {
                display_is_serde(o, "ObjectType");
            }
            if let Some(f) = &p.data_flow {
                display_is_serde(f, "DataFlow");
            }
        }
        if let openjd_model::template::JobParameterDefinition::FLOAT(f) = d {
            for x in [&f.default, &f.min_value, &f.max_value]
                .into_iter()
                .flatten()
            {
                // FlexFloat's display parses back to the same value.
                let shown = x.to_string();
                oracle!(
                    shown.parse::<f64>().ok() == Some(x.0),
                    "FlexFloat {} displays as {shown:?}",
                    x.0
                );
            }
        }
    }
}

/// Display / serde agreement and serde round trips for the model types a
/// template and its job carry.
fn surface(template: &JobTemplate, job: &Job, ctx: &openjd_model::ValidationContext) {
    let rev = ctx.profile.revision().to_string();
    oracle!(
        template.specification_version.ends_with(&format!("-{rev}")),
        "revision displays as {rev:?} for specificationVersion {:?}",
        template.specification_version
    );
    for e in ctx.profile.extensions() {
        let v = serde_json::to_value(e).ok();
        oracle!(
            v.as_ref().and_then(|v| v.as_str()) == Some(e.as_str()),
            "ModelExtension {e:?} serializes as {v:?}, not {:?}",
            e.as_str()
        );
    }
    for x in template.extensions.iter().flatten() {
        let v = serde_json::to_value(x).ok();
        oracle!(
            v.as_ref().and_then(|v| v.as_str()) == Some(x.0.as_str()),
            "ExtensionName {:?} serializes as {v:?}",
            x.0
        );
    }
    if let Some(d) = &template.description {
        let v = serde_json::to_value(d).ok();
        oracle!(
            v.as_ref().and_then(|v| v.as_str()) == Some(d.0.as_str()),
            "Description serializes as {v:?}"
        );
    }
    let scripts = job.steps.iter().map(|s| {
        (
            s.script.embedded_files.as_ref(),
            s.script.actions.on_run.cancelation.as_ref(),
        )
    });
    for (files, cancel) in scripts {
        for f in files.into_iter().flatten() {
            display_is_serde(&f.file_type, "FileType");
            if let Some(e) = &f.end_of_line {
                display_is_serde(e, "EndOfLine");
            }
        }
        if let Some(c) = cancel {
            let _ = serde_round_trip(c, "CancelationMode");
        }
    }
    let params = job
        .steps
        .iter()
        .filter_map(|s| s.parameter_space.as_ref())
        .flat_map(|space| space.task_parameter_definitions.values());
    for p in params {
        if let Some(back) = serde_round_trip(p, "TaskParameter") {
            oracle!(
                back == *p,
                "TaskParameter {p:?} reads back from its serde form as {back:?}"
            );
        }
    }
}

/// A Step's values for one Environment, written into the symbol table a Session
/// enters it with (`environment_symbol_table`), are exactly what
/// `bind_environment_parameter` binds for each decoded value with no path
/// mapping (`Env.RawParam.*` for every value, `Env.Param.*` for every value
/// other than a PATH or LIST[PATH], with the same types and values), and
/// every entry names an Environment parameter symbol. The two are the two
/// homes of that rule, in transport and in decoded form.
fn check_environment_parameter_table(
    job: &Job,
    step: &openjd_model::job::Step,
    values: &openjd_model::job::EnvironmentParameterValues,
) {
    let empty = SerializedSymbolTable::from_value(serde_json::Value::Array(Vec::new()));
    let table = values.environment_symbol_table(&empty).unwrap_or_else(|e| {
        panic!(
            "ORACLE VIOLATION: step {:?}: environment_symbol_table refuses create_job's values for {:?}: {e}",
            step.name, values.environment
        )
    });
    let names_are_symbols = table
        .as_value()
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("name").and_then(serde_json::Value::as_str))
        .all(openjd_model::job::is_environment_parameter_symbol);
    // A PATH value stays as written in the POSIX format, as a Session reads
    // an unmapped one.
    let posix = PathFormat::Posix;
    let mut bound = SymbolTable::new();
    for entry in values.values.entries().into_iter().flatten().flatten() {
        let value = entry.decode(posix).unwrap_or_else(|e| {
            panic!("ORACLE VIOLATION: create_job's value does not decode: {e}")
        });
        openjd_model::job::bind_environment_parameter(&mut bound, entry.name, &value, None, |e| e)
            .unwrap_or_else(|e| panic!("ORACLE VIOLATION: binding failed: {e}"));
    }
    // The Session's caller writes the values onto the Environment's own
    // symbol table, as `openjd run` does: every other entry of that symbol table is kept
    // as it is, and the values are the same entries.
    let own = job
        .job_environments
        .iter()
        .flatten()
        .enumerate()
        .find(|(i, env)| {
            env.name == values.environment
                && job
                    .job_environment_documents
                    .as_ref()
                    .and_then(|documents| documents.get(*i))
                    .cloned()
                    .unwrap_or_default()
                    == values.document
        })
        .map_or(&empty, |(_, env)| &env.resolved_symtab);
    let on_own = values.environment_symbol_table(own).unwrap_or_else(|e| {
        panic!(
            "ORACLE VIOLATION: step {:?}: environment_symbol_table refuses {:?}'s own symbol table: {e}",
            step.name, values.environment
        )
    });
    let split = |t: &SerializedSymbolTable, parameters: bool| -> Vec<serde_json::Value> {
        t.as_value()
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| {
                e.get("name")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(openjd_model::job::is_environment_parameter_symbol)
                    == parameters
            })
            .cloned()
            .collect()
    };
    let mut kept = split(own, false);
    kept.sort_by_cached_key(|e| {
        e.get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    });
    oracle!(
        split(&on_own, true) == split(&table, true) && split(&on_own, false) == kept,
        "step {:?}: environment_symbol_table on {:?}'s own symbol table gives {:?}",
        step.name,
        values.environment,
        on_own
    );
    let decoded = table
        .to_symtab(posix)
        .map(|t| SerializedSymbolTable::from_symtab(&t));
    oracle!(
        names_are_symbols
            && decoded.as_ref().ok() == Some(&SerializedSymbolTable::from_symtab(&bound)),
        "step {:?}: environment_symbol_table for {:?} gives {:?}, bind_environment_parameter {:?}",
        step.name,
        values.environment,
        decoded,
        SerializedSymbolTable::from_symtab(&bound)
    );
}

/// Each Job Parameter value bound as an Environment parameter of its name
/// (`bind_environment_parameter`): its raw value is the value, a path's or
/// a list of paths' as its unmapped strings; without a path mapping a path
/// type has no `Env.Param`, and with the identity mapping it is the value.
fn bind_job_parameters_as_environment_parameters(values: &JobParameterValues) {
    use openjd_model::job::bind_environment_parameter;
    for (name, v) in values {
        // A Job Parameter name is an identifier, so it binds.
        let mut unmapped = SymbolTable::new();
        let bound = bind_environment_parameter(&mut unmapped, name, &v.value, None, |e| e);
        oracle!(bound.is_ok(), "binding {name:?} failed: {bound:?}");
        let raw = unmapped.get_value(&format!("Env.RawParam.{name}"));
        let param = unmapped.get_value(&format!("Env.Param.{name}"));
        let is_path = matches!(v.value, ExprValue::Path { .. } | ExprValue::ListPath(..));
        if is_path {
            oracle!(
                param.is_none(),
                "{name:?} has an Env.Param without a mapping"
            );
            oracle!(
                raw.map(path_strings) == Some(path_strings(&v.value)),
                "{name:?} binds its raw path as {raw:?}"
            );
        } else {
            oracle!(
                raw == Some(&v.value),
                "{name:?} binds its raw value as {raw:?}"
            );
            oracle!(
                param == Some(&v.value),
                "{name:?} binds its value as {param:?}"
            );
        }
        let mut identity = |s: &str| Ok::<_, String>(ExprValue::new_path(s, PathFormat::Posix));
        let mut mapped = SymbolTable::new();
        let bound =
            bind_environment_parameter(&mut mapped, name, &v.value, Some(&mut identity), |e| e);
        oracle!(
            bound.is_ok(),
            "binding {name:?} with a mapping failed: {bound:?}"
        );
        if is_path {
            let param = mapped.get_value(&format!("Env.Param.{name}"));
            oracle!(
                param.map(path_strings) == Some(path_strings(&v.value)),
                "{name:?} maps its path as {param:?}"
            );
        }
    }
}

/// `x` serializes, deserializes from what it serialized, and serializes the
/// same way again. Returns the deserialized value.
fn serde_round_trip<T>(x: &T, what: &str) -> Option<T>
where
    T: std::fmt::Debug + serde::Serialize + serde::de::DeserializeOwned,
{
    match serde_json::to_value(x).map(serde_json::from_value::<T>) {
        Ok(Ok(back)) => {
            oracle!(
                serde_json::to_value(&back).ok() == serde_json::to_value(x).ok(),
                "{what} serde round trip changed {x:?} to {back:?}"
            );
            Some(back)
        }
        Ok(Err(e)) => {
            oracle!(false, "{what} does not deserialize its own form: {e}");
            None
        }
        Err(e) => {
            oracle!(false, "{what} does not serialize: {e}");
            None
        }
    }
}

fn set_eq(a: &TaskParameterSet, b: &TaskParameterSet) -> bool {
    a.len() == b.len()
        && a.iter().all(|(k, va)| {
            b.get(k)
                .is_some_and(|vb| va.param_type == vb.param_type && va.value.equals(&vb.value))
        })
}

/// The strings of a PATH / STRING value or list (as preprocessing sees them).
fn path_strings(v: &ExprValue) -> Vec<String> {
    match v {
        ExprValue::ListString(xs, _) | ExprValue::ListPath(xs, _, _) => xs.clone(),
        _ => vec![v.to_display_string()],
    }
}

/// `scheme:` with a scheme of two or more characters (`s3:`, `https:`), so
/// a drive letter (`C:`) doesn't count.
fn looks_like_uri(s: &str) -> bool {
    s.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() >= 2
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

fn sets_eq(a: &[TaskParameterSet], b: &[TaskParameterSet]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| set_eq(x, y))
}

/// Parameter-space invariants. Returns a few task parameter sets to resolve.
fn check_param_space(step: &Step) -> Vec<TaskParameterSet> {
    let Some(space) = &step.parameter_space else {
        return vec![TaskParameterSet::new()];
    };
    let Ok(mut it) = StepParameterSpaceIterator::new(space) else {
        return vec![];
    };
    let len = it.len();
    let _ = (
        it.names(),
        it.chunks_parameter_name(),
        it.chunks_default_task_count(),
    );
    let adaptive = it.chunks_adaptive();
    // Adaptive chunking reports len 0 (the count is not known up front).
    oracle!(
        adaptive || it.is_empty() == (len == 0),
        "is_empty disagrees with len {len}"
    );
    let walked: Vec<TaskParameterSet> = it.by_ref().take(2001).collect();
    if let Some(first) = walked.first() {
        for (name, v) in first {
            // A task parameter's value has its declared type, and the type
            // displays as its spec spelling.
            let shown = v.param_type.to_string();
            oracle!(
                shown == v.param_type.as_spec_str(),
                "TaskParameterType displays as {shown:?}"
            );
            // PATH values stay strings until the session maps them.
            let path_as_string = v.param_type.expr_type() == openjd_expr::ExprType::PATH
                && matches!(v.value, ExprValue::String(_));
            oracle!(
                path_as_string || v.value.expr_type() == v.param_type.expr_type(),
                "task parameter {name:?} declared {shown} holds {:?}",
                v.value
            );
        }
    }
    if !adaptive && len <= 2000 {
        oracle!(
            walked.len() as u64 == len,
            "step {:?}: len() = {len} but iteration yields {}",
            step.name,
            walked.len()
        );
    }
    it.reset();
    let rewalk: Vec<TaskParameterSet> = it.by_ref().take(walked.len()).collect();
    oracle!(
        sets_eq(&rewalk, &walked),
        "step {:?}: reset() does not replay the walk",
        step.name
    );
    for (i, set) in walked.iter().enumerate().take(64) {
        if !adaptive {
            let got = it.get(i as u64);
            oracle!(
                got.as_ref().is_some_and(|g| set_eq(g, set)),
                "step {:?}: get({i}) = {got:?} but iteration gives {set:?}",
                step.name
            );
        }
        oracle!(
            it.contains(set),
            "step {:?}: contains() rejects iterated set {set:?}",
            step.name
        );
        if let Err(e) = it.validate_containment(set) {
            oracle!(
                false,
                "step {:?}: validate_containment rejects iterated set {set:?}: {e}",
                step.name
            );
        }
    }
    if !adaptive {
        oracle!(
            it.get(len).is_none(),
            "step {:?}: get(len) returned a set",
            step.name
        );
    }
    if let Ok(one) = StepParameterSpaceIterator::new_with_chunk_override(space, Some(1)) {
        let _ = one.len();
    }
    if adaptive {
        // Adaptive chunking: resize mid-walk; the walk still terminates.
        if let Ok(mut it2) = StepParameterSpaceIterator::new(space) {
            let mut n = 0;
            while it2.next().is_some() && n < 2000 {
                it2.set_chunks_default_task_count(1 + n % 7);
                n += 1;
            }
        }
    }
    walked.into_iter().take(3).collect()
}

/// Resolve a step's script the way the session does at run time and
/// require that no static-class error appears.
///
/// The symbol table is the session's own (`Session::build_symbol_table`);
/// resolution then mirrors what `StepScriptRunner` does with it (let
/// bindings, embedded file data, and `onRun`'s command, args, and timeout
/// through `FormatString::resolve_with`) without spawning the action.
/// Environment actions and `onCancel` are not resolved here.
fn run_time_resolution(
    template: &JobTemplate,
    job: &Job,
    step: &Step,
    values: &JobParameterValues,
    tasks: &[TaskParameterSet],
    u: &mut Unstructured<'_>,
) {
    let profile = template.profile();
    let _ = (
        profile.has_extension(ModelExtension::Expr),
        openjd_model::ModelProfile::current().extensions().len(),
        openjd_model::ModelProfile::latest().revision(),
    );
    let lib = FunctionLibrary::for_profile(
        &profile.to_expr_profile(HostContext::with_rules(vec![]).expect("no rules")),
    );
    let base = || {
        openjd_sessions::Session::new_for_test(PathBuf::from(if cfg!(windows) {
            "C:\\openjd-fuzz-session"
        } else {
            "/openjd-fuzz-session"
        }))
        .with_profile(profile.clone())
    };
    // Worker-supplied path mapping is applied to PATH parameters when the
    // session builds the run-time symbol table. An invalid rule is refused
    // with its index, and `extend_path_mapping_rules` then keeps the rules.
    let first_invalid =
        |rules: &[openjd_expr::PathMappingRule]| rules.iter().position(|r| r.validate().is_err());
    let rules = crate::targets::expr::path_rules(u);
    let bad = first_invalid(&rules);
    let mut session = match base().with_path_mapping(rules.clone()) {
        Ok(s) => {
            oracle!(
                bad.is_none(),
                "with_path_mapping accepted invalid {rules:?}"
            );
            s
        }
        Err(openjd_sessions::SessionError::InvalidPathMappingRule(e)) => {
            oracle!(
                bad.is_some() && e.index == bad,
                "with_path_mapping({rules:?}) failed on rule {:?}: {e}",
                e.index
            );
            base()
        }
        Err(e) => {
            oracle!(false, "with_path_mapping({rules:?}) failed with {e}");
            return;
        }
    };
    let before = session.path_mapping_rules().to_vec();
    let more = crate::targets::expr::path_rules(u);
    let bad = first_invalid(&more);
    match session.extend_path_mapping_rules(more.clone()) {
        Ok(()) => oracle!(
            bad.is_none(),
            "extend_path_mapping_rules accepted invalid {more:?}"
        ),
        Err(openjd_sessions::SessionError::InvalidPathMappingRule(e)) => {
            oracle!(
                bad.is_some() && e.index == bad.map(|i| i + before.len()),
                "extend_path_mapping_rules({more:?}) failed on rule {:?}: {e}",
                e.index
            );
            oracle!(
                session.path_mapping_rules() == before.as_slice(),
                "extend_path_mapping_rules changed the rules on error"
            );
        }
        Err(e) => oracle!(false, "extend_path_mapping_rules({more:?}) failed with {e}"),
    }
    session.set_job_parameter_values_for_test(values.clone());
    let _ = (
        session.session_id(),
        session.state(),
        session.working_directory(),
        session.files_directory(),
        session.environments_entered(),
        session.job_parameter_values().len(),
        session.path_mapping_rules().len(),
        session.get_enabled_extensions(),
        session.action_status(),
    );
    let env = session.evaluate_env_vars(None);
    oracle!(
        env.contains_key("OPENJD_SESSION_WORKING_DIR"),
        "evaluate_env_vars lacks OPENJD_SESSION_WORKING_DIR"
    );
    let opts = FormatStringOptions::new()
        .with_library(&*lib)
        .with_path_format(PathFormat::host())
        .with_memory_limit(8 << 20)
        .with_operation_limit(200_000);
    // The expr targets' rule for an accepted expression that fails at run
    // time: allowed unless no value could cause the failure.
    let check = |what: &str, fs: &FormatString, st: &SymbolTable| {
        if let Err(e) = fs.resolve_with(st, &opts) {
            crate::targets::expr::check_accepted_then_fails(&e, None, || {
                format!(
                    "step {:?}: {what} {:?} validated but fails at run time: {e}",
                    step.name,
                    fs.raw()
                )
            });
        }
    };
    // `Session::run_task` rejects a Task symbol table with an Environment
    // parameter entry, so job creation must write none into a Step's. The
    // scan is the one `run_task` makes (openjd-sessions'
    // `first_environment_parameter_symbol`); change both together.
    let environment_parameter_entry = step
        .resolved_symtab
        .as_value()
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("name").and_then(serde_json::Value::as_str))
        .find(|name| openjd_model::job::is_environment_parameter_symbol(name));
    oracle!(
        environment_parameter_entry.is_none(),
        "step {:?}: create_job wrote the Environment parameter entry {:?} into resolved_symtab",
        step.name,
        environment_parameter_entry
    );
    for task in tasks {
        let mut st = match session.build_symbol_table(Some(task), &step.resolved_symtab) {
            Ok(st) => st,
            Err(e) => {
                oracle!(
                    false,
                    "step {:?}: build_symbol_table fails for a created task: {e}",
                    step.name
                );
                continue;
            }
        };
        // Run-time symbols `Session::run_task` adds on top of
        // build_symbol_table.
        let _ = st.set("Session.HasPathMappingRules", ExprValue::Bool(false));
        let _ = st.set(
            "Session.PathMappingRulesFile",
            ExprValue::new_path("/rules.json", PathFormat::host()),
        );
        for f in step.script.embedded_files.iter().flatten() {
            let _ = st.set(
                &format!("Task.File.{}", f.name),
                ExprValue::new_path("/files/x", PathFormat::host()),
            );
        }
        if let Some(lets) = &step.script.let_bindings {
            match evaluate_let_bindings(
                lets,
                &st,
                Some(&lib),
                PathFormat::host(),
                Some(8 << 20),
                Some(200_000),
            ) {
                Ok(s) => st = s,
                Err(e) => {
                    if let Some(x) = model_static_error(&e) {
                        oracle!(
                            false,
                            "step {:?}: let bindings validated but fail at run time: {x}",
                            step.name
                        );
                    }
                    continue;
                }
            }
        }
        for f in step.script.embedded_files.iter().flatten() {
            if let Some(d) = &f.data {
                check("embedded file data", d, &st);
            }
        }
        let a = &step.script.actions.on_run;
        check("command", &a.command, &st);
        // Redaction of a resolved command never panics and is idempotent.
        if let Ok(cmd) = a.command.resolve_string_with(&st, &opts) {
            let r = session.redact(&cmd);
            oracle!(
                session.redact(&r) == r,
                "Session::redact is not idempotent on {cmd:?}"
            );
        }
        for arg in a.args.iter().flatten() {
            check("arg", arg, &st);
        }
        if let Some(t) = &a.timeout {
            check("timeout", t, &st);
        }
    }
    let _ = job;
}

fn decode_any(value: serde_json::Value, u: &mut Unstructured<'_>) {
    if value.get("template").is_some() {
        decode_submission(&value, u);
        return;
    }
    let exts = all_extensions();
    let supported: Option<&[&str]> = match upto(u, 2) {
        0 => Some(&exts),
        1 => None,
        _ => Some(&exts[..1]),
    };
    let lim = limits();
    let source = value.to_string();
    match decode_template(value.clone(), supported, &lim) {
        Ok(openjd_model::DecodedTemplate::Job(t)) => {
            let again = decode_job_template(value, supported, &lim);
            oracle!(
                again.is_ok(),
                "decode_template accepts a job template decode_job_template rejects"
            );
            let input = JobParameterInputValues::new();
            pipeline(&t, &[], &input, u, &source);
        }
        Ok(openjd_model::DecodedTemplate::Environment(e)) => {
            let again = decode_environment_template(value, supported, &lim);
            oracle!(again.is_ok(), "decode_template accepts an environment template decode_environment_template rejects");
            let _ = openjd_model::convert_environment(e.environment());
        }
        Err(e) => {
            let _ = e.to_string();
            if let ModelError::ModelValidation(v) = &e {
                oracle!(
                    v.is_empty() == v.errors.is_empty() && v.len() == v.errors.len(),
                    "ValidationErrors is_empty/len disagree"
                );
            }
        }
    }
}

/// A submission written as the specification's conformance tests write
/// one: a Job Template under `template`, the Environment Templates attached
/// to it, in order, under `environments`, and Job Parameter values under
/// `parameters`, each given as the CLI's `Name=Value` gives it (a string, or
/// the JSON text of any other value). Runs the full pipeline when every
/// document decodes. (The template decoders reject a field they do not
/// know, `template` among them, so no input that decodes as a template
/// takes this path.)
fn decode_submission(value: &serde_json::Value, u: &mut Unstructured<'_>) {
    let exts = all_extensions();
    let lim = limits();
    let Some(Ok(template)) = value
        .get("template")
        .map(|t| decode_job_template(t.clone(), Some(&exts), &lim))
    else {
        return;
    };
    let mut envs = Vec::new();
    for e in value
        .get("environments")
        .and_then(|e| e.as_array())
        .into_iter()
        .flatten()
    {
        match decode_environment_template(e.clone(), Some(&exts), &lim) {
            Ok(t) => envs.push(t),
            Err(_) => return,
        }
    }
    let mut input = JobParameterInputValues::new();
    for (name, v) in value
        .get("parameters")
        .and_then(|p| p.as_object())
        .into_iter()
        .flatten()
    {
        let text = match v {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        input.insert(name.clone(), ExprValue::String(text));
    }
    pipeline(&template, &envs, &input, u, &value.to_string());
}

/// `document_string_to_object` (YAML and JSON) + `decode_template` +
/// the full pipeline, on arbitrary text. `document_string_to_value` must
/// parse the same text to the same value, so the two share one parser.
pub fn decode_text(data: &[u8]) {
    let Some((text, ctl)) = text_and_control(data) else {
        return;
    };
    let mut u = Unstructured::new(ctl);
    let lim = limits();
    for doc_type in [DocumentType::Yaml, DocumentType::Json] {
        let object = document_string_to_object(text, doc_type, &lim);
        let value = document_string_to_value(text, doc_type, &lim);
        oracle!(
            object.as_ref().ok() == value.as_ref().ok().filter(|v| v.is_object()),
            "document_string_to_object and document_string_to_value disagree on {doc_type:?}:\n{text}"
        );
        if let Ok(v) = object {
            decode_any(v, &mut u);
        }
    }
}

/// Generated job templates (plus optional environment templates) through
/// the full pipeline.
pub fn job_gen(data: &[u8]) {
    let mut u = Unstructured::new(data);
    let g = job_template(&mut u);
    let exts = all_extensions();
    let lim = limits();
    let Ok(template) = decode_job_template(g.doc.clone(), Some(&exts), &lim) else {
        return;
    };
    // The same document as YAML text must decode the same way.
    if let Ok(yaml) = serde_saphyr::to_string(&g.doc) {
        if let Ok(v) = document_string_to_object(&yaml, DocumentType::Yaml, &lim) {
            oracle!(
                decode_job_template(v, Some(&exts), &lim).is_ok(),
                "template decodes from JSON but not from its YAML rendering:\n{yaml}"
            );
        }
    }
    let mut envs = Vec::new();
    if one_in(&mut u, 3) {
        let e = environment_template(&mut u);
        if let Ok(t) = decode_environment_template(e.doc, Some(&exts), &lim) {
            envs.push(t);
        }
    }
    let input = inputs(&mut u, &g.params);
    pipeline(&template, &envs, &input, &mut u, &g.doc.to_string());
}

/// Generated environment templates: decode, merge with a job template's
/// parameters, convert with a symbol table.
pub fn env_gen(data: &[u8]) {
    let mut u = Unstructured::new(data);
    let g = environment_template(&mut u);
    let exts = all_extensions();
    let lim = limits();
    let doc_text = g.doc.to_string();
    let Ok(t) = decode_environment_template(g.doc, Some(&exts), &lim) else {
        return;
    };
    // The default context is the template's own profile.
    let (ctx, own) = (t.default_validation_context().profile, t.profile());
    oracle!(
        ctx.revision() == own.revision()
            && ModelExtension::ALL
                .iter()
                .all(|e| ctx.has_extension(*e) == own.has_extension(*e)),
        "EnvironmentTemplate::default_validation_context differs from its profile"
    );
    let mut st = SymbolTable::new();
    for p in &g.params {
        let v = crate::gen::value::value_of(&mut u, &p.ty, PathFormat::Posix);
        let _ = st.set(&format!("Param.{}", p.name), v);
    }
    let env = openjd_model::convert_environment_with_symtab(t.environment(), Some(&st));
    oracle!(
        env.resolved_symtab.to_symtab(PathFormat::Posix).is_ok(),
        "convert_environment_with_symtab produced an undecodable resolved_symtab"
    );
    let jg = job_template(&mut u);
    let jdoc = jg.doc.to_string();
    if let Ok(jt) = decode_job_template(jg.doc, Some(&exts), &lim) {
        let input = inputs(&mut u, &jg.params);
        pipeline(
            &jt,
            std::slice::from_ref(&t),
            &input,
            &mut u,
            &format!("{doc_text}{jdoc}"),
        );
    }
}

/// Small public validators and parsers that take strings.
pub fn misc(data: &[u8]) {
    let Some((text, ctl)) = text_and_control(data) else {
        return;
    };
    let _ = capabilities::validate_amount_capability_name(text);
    let _ = capabilities::validate_attribute_capability_name(text);
    let rev = openjd_model::SpecificationRevision::V2023_09;
    let exts = openjd_model::Extensions::new();
    if let Ok(std) = capabilities::standard_attribute_capabilities(rev, &exts) {
        for (name, _) in std {
            let _ = capabilities::validate_attribute_capability_value(name, text, std);
        }
        let _ = capabilities::validate_attribute_capability_value("attr.custom", text, std);
    }
    let _ = capabilities::standard_amount_capability_names(rev, &exts);
    if let Some(t) = JobParameterType::from_spec_str(text) {
        oracle!(
            JobParameterType::from_spec_str(t.as_spec_str()) == Some(t),
            "JobParameterType {t:?} does not round-trip through as_spec_str"
        );
        let _ = t.expr_type();
    }
    if let Some(t) = openjd_model::TaskParameterType::from_spec_str(text) {
        oracle!(
            openjd_model::TaskParameterType::from_spec_str(t.as_spec_str()) == Some(t),
            "TaskParameterType {t:?} does not round-trip"
        );
    }
    if let Ok(v) = TemplateSpecificationVersion::from_str(text) {
        oracle!(
            TemplateSpecificationVersion::from_str(v.as_str()).ok() == Some(v),
            "TemplateSpecificationVersion {v:?} does not round-trip"
        );
    }

    // let bindings over arbitrary text, with a small typed base table.
    let mut u = Unstructured::new(ctl);
    let mut base = SymbolTable::new();
    for _ in 0..upto(&mut u, 3) {
        let v = crate::gen::value::value(&mut u, PathFormat::Posix);
        let _ = base.set(&format!("Param.{}", gen::ident(&mut u)), v);
    }
    let bindings: Vec<String> = text.lines().take(8).map(str::to_string).collect();
    let _ = evaluate_let_bindings(
        &bindings,
        &base,
        None,
        PathFormat::Posix,
        Some(8 << 20),
        Some(200_000),
    );
}
