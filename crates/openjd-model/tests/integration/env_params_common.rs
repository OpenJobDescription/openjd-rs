// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Helpers shared by the `ENV_PARAMS` integration tests.
//!
//! Every failure assertion checks the error count and each error's full
//! `path:\n\tmessage` text, per AGENTS.md "Test Quality Standard": an
//! expectation must equal one whole error, from the start of its path to
//! the end of its message, and the errors are matched in order.

use openjd_model::job::{
    AmountRequirement, AttributeRequirement, DiscardedHostRequirement, Document, EnvironmentRef,
    HostRequirementKind, HostRequirements, Job,
};
use openjd_model::template::parse::{document_string_to_object, DocumentType};
use openjd_model::template::{EnvironmentTemplate, JobTemplate};
use openjd_model::{
    check_environment_templates, create_job, decode_environment_template, decode_job_template,
    known_environment_statuses, AttachedEnvironmentTemplate, CallerLimits, ModelError,
    ValidationContext,
};

// ---------------------------------------------------------------------
// Template validation (decoding)
// ---------------------------------------------------------------------

/// The extension allowlist the tests decode with, named so they do not change when `ModelExtension::ALL` grows.
pub const ALLOW: &[&str] = &[
    "ENV_PARAMS",
    "EXPR",
    "WRAP_ACTIONS",
    "FEATURE_BUNDLE_1",
    "TASK_CHUNKING",
];

/// Parse YAML as `openjd check` does (strict booleans, so a key such as `N` stays a string).
pub fn yaml(s: &str) -> serde_json::Value {
    document_string_to_object(s, DocumentType::Yaml, &CallerLimits::default()).unwrap()
}

/// Decode a Job Template that must be valid.
pub fn job_ok(s: &str) -> JobTemplate {
    decode_job_template(yaml(s), Some(ALLOW), &CallerLimits::default())
        .unwrap_or_else(|e| panic!("expected a valid Job Template, got:\n{e}"))
}

/// Decode an Environment Template that must be valid.
pub fn env_ok(s: &str) -> EnvironmentTemplate {
    decode_environment_template(yaml(s), Some(ALLOW), &CallerLimits::default())
        .unwrap_or_else(|e| panic!("expected a valid Environment Template, got:\n{e}"))
}

/// `msg` reports exactly the errors `expected` for `model`, each a whole `path:\n\tmessage`, in the order given.
pub fn assert_errors(msg: &str, model: &str, expected: &[&str]) {
    let n = expected.len();
    // Anchored on the ": " that precedes the count, so that an expected 2
    // does not match "12 validation errors".
    let header = format!(
        ": {n} validation error{} for {model}",
        if n == 1 { "" } else { "s" }
    );
    let Some((first, rest)) = msg.split_once('\n') else {
        panic!("expected {header:?} and {n} errors in error output:\n{msg}");
    };
    assert!(
        first.ends_with(&header),
        "expected {header:?} in error output:\n{msg}"
    );
    // Split the errors apart: each starts on a line that does not begin
    // with whitespace (`path:` or `Model: message`); the `\t` message line
    // and an interpolation error's indented expression and caret lines
    // continue it.
    let mut blocks: Vec<String> = Vec::new();
    for line in rest.split('\n') {
        match blocks.last_mut() {
            Some(b) if line.starts_with(char::is_whitespace) => {
                b.push('\n');
                b.push_str(line);
            }
            _ => blocks.push(line.to_string()),
        }
    }
    // Each expectation must equal the error in its position, so a
    // truncated path or message, a repeated expectation, or a change in
    // the order the errors are reported fails. An interpolation error's
    // indented expression and caret lines may be left out of the
    // expectation.
    let matches = |b: &str, line: &str| {
        b == line
            || b.strip_prefix(line)
                .is_some_and(|tail| tail.starts_with("\n  "))
    };
    for (i, line) in expected.iter().enumerate() {
        let Some(b) = blocks.get(i) else {
            panic!("missing {line:?} (error {i}) in error output:\n{msg}");
        };
        assert!(
            matches(b, line),
            "missing {line:?} (error {i}), found {b:?}, in error output:\n{msg}"
        );
    }
    assert!(
        blocks.len() == n,
        "unexpected errors {:?} in error output:\n{msg}",
        &blocks[n.min(blocks.len())..]
    );
}

/// Decode a Job Template that must fail with exactly `expected` errors.
pub fn job_err(s: &str, expected: &[&str]) {
    job_err_with(s, ALLOW, expected);
}

/// [`job_err`] with an explicit extension allowlist.
pub fn job_err_with(s: &str, allow: &[&str], expected: &[&str]) {
    let err = decode_job_template(yaml(s), Some(allow), &CallerLimits::default())
        .expect_err("expected a validation error");
    assert_errors(&err.to_string(), "JobTemplate", expected);
}

/// Decode an Environment Template that must fail with exactly `expected` errors.
pub fn env_err(s: &str, expected: &[&str]) {
    let err = decode_environment_template(yaml(s), Some(ALLOW), &CallerLimits::default())
        .expect_err("expected a validation error");
    assert_errors(&err.to_string(), "EnvironmentTemplate", expected);
}

/// Whether `doc` is an Environment Template rather than a Job Template.
fn is_env_template(doc: &str) -> bool {
    doc.trim_start()
        .starts_with("specificationVersion: environment-2023-09")
}

/// Decode `doc`, a Job or Environment Template: valid when `expected` is empty, else failing with exactly `expected`.
pub fn doc_expect(doc: &str, expected: &[String]) {
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    match (is_env_template(doc), expected.is_empty()) {
        (true, true) => {
            env_ok(doc);
        }
        (false, true) => {
            job_ok(doc);
        }
        (true, false) => env_err(doc, &expected),
        (false, false) => job_err(doc, &expected),
    }
}

// ---------------------------------------------------------------------
// Template text
// ---------------------------------------------------------------------

/// The head of a Job Template named `J` with `ENV_PARAMS` and `EXPR`.
pub const HEAD: &str =
    "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR]\n\
                        name: J\n";

/// The head of a Job Template named `J` with no extensions.
pub const PLAIN_HEAD: &str = "specificationVersion: jobtemplate-2023-09\nname: J\n";

/// The head of a Job Template named `J` with `ENV_PARAMS`, `EXPR` and `WRAP_ACTIONS`.
pub const WRAP_HEAD: &str = "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, \
                             EXPR, WRAP_ACTIONS]\nname: J\n";

/// The head of an Environment Template with `ENV_PARAMS` and `EXPR`.
pub const ENV_HEAD: &str =
    "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR]\n";

/// A Step script that runs one command, as a YAML flow mapping entry.
pub const RUN: &str = "script: {actions: {onRun: {command: x}}}";

/// One Step `S` with nothing but [`RUN`].
pub const STEP: &str = "steps:\n- name: S\n  script: {actions: {onRun: {command: x}}}\n";

/// The wrap hooks that make an Environment a layer (RFC 0008), as a YAML flow mapping entry.
pub const WRAP: &str = "script: {actions: {onWrapEnvEnter: {command: x}, onWrapTaskRun: {command: \
                        x}, onWrapEnvExit: {command: x}}}";

/// An Environment's `variables`, as a YAML flow mapping entry.
pub const VARS: &str = "variables: {V: v}";

/// The RFC's Conda Environment Template sample.
pub const CONDA: &str = include_str!("../fixtures/env_params/conda-env-params.yaml");

/// The RFC's Docker Environment Template sample.
pub const DOCKER: &str = include_str!("../fixtures/env_params/docker-env-params.yaml");

/// The RFC's video Job Template sample.
pub const VIDEO: &str = include_str!("../fixtures/env_params/video-sfm-composite.yaml");

/// [`HEAD`] followed by `body`, a Job Template's text after its name.
pub fn jt(body: &str) -> String {
    [HEAD, body].concat()
}

/// [`HEAD`], `body`, and [`STEP`].
pub fn jt_step(body: &str) -> String {
    format!("{HEAD}{body}{STEP}")
}

/// A Job Template named `J` with `extensions` (for example `ENV_PARAMS, EXPR`), then `body`.
pub fn jt_with(extensions: &str, body: &str) -> String {
    format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [{extensions}]\nname: J\n{body}"
    )
}

/// [`ENV_HEAD`] followed by `body`.
pub fn et_head(body: &str) -> String {
    format!("{ENV_HEAD}{body}")
}

/// An Environment Template with `ENV_PARAMS` and `EXPR` whose Environment is `body` (flow mapping contents) plus `variables: {V: x}`.
pub fn env(body: &str) -> String {
    format!(
        "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR]\n\
         environment: {{{body}, variables: {{V: x}}}}\n"
    )
}

/// Job Environment `E` with `X` without a default, and a Step with no entry.
pub fn job_environment_without_default_and_plain_step(enable_if: &str) -> String {
    format!(
        "{HEAD}parameterDefinitions:\n  - {{name: F, type: BOOL, default: true}}\n\
         jobEnvironments:\n  - name: E\n    enableIf: \"{enable_if}\"\n    \
         envParameterDefinitions:\n      - {{name: X, type: STRING}}\n    \
         script:\n      actions:\n        onEnter: {{command: echo, args: [ENTER, E]}}\n\
         steps:\n  - name: A\n    script:\n      actions:\n        \
         onRun: {{command: echo, args: [TASK, A]}}\n"
    )
}

/// A `jobEnvironments` entry `name` with the line `scope` (for example `activation: ALWAYS`) and wrap hooks.
pub fn wrap_env(name: &str, scope: &str) -> String {
    format!(
        "- name: {name}\n  {scope}\n  script:\n    actions:\n      onWrapEnvEnter: {{command: x}}\n      \
         onWrapTaskRun: {{command: x}}\n      onWrapEnvExit: {{command: x}}\n"
    )
}

/// A Job Template with `WRAP_ACTIONS`, the Job Environments `envs`, and the Steps `steps`.
pub fn wrap_job(envs: &[String], steps: &str) -> String {
    format!(
        "{WRAP_HEAD}jobEnvironments:\n{}steps:\n{steps}",
        envs.concat()
    )
}

/// `result` is an error whose whole message is exactly `expected`.
pub fn assert_message<T: std::fmt::Debug>(result: Result<T, ModelError>, expected: &str) {
    let err = result.expect_err("expected an error");
    assert_eq!(err.to_string(), expected);
}

/// One error as reported: `message` at `path`.
pub fn at(path: &str, message: &str) -> String {
    format!("{path}:\n\t{message}")
}

/// The constraint 7 reason for `jobEnvironments` entries.
pub const EVERY_JOB_ENVIRONMENT: &str = "every jobEnvironments entry with activation ALWAYS, each \
     one with activation BY_DEFAULT that the Step does not decline, and each one with activation \
     ON_REQUEST that the Step requests; Template Schemas §3.2 constraint 7";

/// The constraint 7 message for Step `step` and the reason `why`, listing
/// `missing` (for example `'P' of Environment 'E'`): "parameter" when it
/// names one parameter (no ", " or "; " outside [`DISABLED_NOTE`]), else
/// "parameters".
pub fn must_supply(step: &str, why: &str, missing: &str) -> String {
    let names = missing.replace(DISABLED_NOTE, "");
    let one = !names.contains(", ") && !names.contains("; ");
    let parameters = if one { "parameter" } else { "parameters" };
    format!(
        "Step '{step}' does not supply required {parameters} {missing}. In an 'environment:' \
         dependency, a Step must supply every parameter without a default of each Environment \
         that applies to it ({why}), whatever that Environment's own enableIf is."
    )
}

/// [`must_supply`] for the Job Template's own Environments.
pub fn missing_parameters_message(step: &str, missing: &str) -> String {
    must_supply(step, EVERY_JOB_ENVIRONMENT, missing)
}

/// The note the constraint 7 message adds to an Environment whose entry the Step has disabled.
pub const DISABLED_NOTE: &str = " (the Step's 'environment:' dependency for it is disabled by its \
     enableIf, so it supplies nothing; Template Schemas §3.2 item 3.2)";

/// The §3.2 item 3.2 error at `path` (an entry's `enableIf`) for Step `step`, whose disabled entry names the `ALWAYS` Environment `label`.
pub fn always_disabled(path: &str, step: &str, label: &str) -> String {
    format!(
        "{path}:\n\tis false, so Step '{step}' would decline Environment {label}, whose \
         activation is ALWAYS: no Step can leave out an ALWAYS Environment (Template Schemas §3.2 \
         item 3.2)."
    )
}

/// The §4 item 4 error at `path` for the `ALWAYS` Environment `env` whose `enableIf` is false for `steps`.
pub fn always_false(path: &str, env: &str, steps: &str) -> String {
    format!(
        "{path} -> enableIf:\n\tEnvironment '{env}' has activation ALWAYS, so it cannot be \
         disabled, but its enableIf is false for {steps} (Template Schemas §4 item 4)."
    )
}

/// The error at Step `step`'s `entry` for its `key`, which the Environment `label` (declaring `declared`) lacks.
pub fn undeclared(entry: &str, step: &str, key: &str, label: &str, declared: &str) -> String {
    format!(
        "{entry} -> parameters -> {key}:\n\tStep '{step}' supplies parameter '{key}' to \
         Environment {label}, which declares no such parameter. Declared: {declared}."
    )
}

/// The §3.2.1 item 2 error at `path` for a required entry naming `name`, which is not a Job Environment.
pub fn missing_entry(path: &str, name: &str) -> String {
    format!(
        "{path}:\n\tnames Environment '{name}', which is not a jobEnvironments entry of the Job \
         Template, and no Environment Template is attached. The entry is required; set \
         'required: false' if the Step can run without the Environment (Template Schemas §3.2.1 \
         item 2)."
    )
}

/// The error at `path` for the parameter `name`'s `value`, below `min`.
pub fn below_minimum(path: &str, name: &str, value: i64, min: i64) -> String {
    format!("{path}:\n\tParameter '{name}': value {value} is less than minimum {min}")
}

/// The error at `path` for the parameter `name`'s `value`, not one of its `allowedValues`.
pub fn not_allowed(path: &str, name: &str, value: &str) -> String {
    format!("{path}:\n\tParameter '{name}': value '{value}' is not in allowed values")
}

/// The §1.1 item 3 gate error at `path` for the Environment field `field`.
pub fn gate(path: &str, field: &str) -> String {
    format!("{path}:\n\t{field} on an Environment requires the ENV_PARAMS extension.")
}

/// The gate error at `path` (a dependency) for its `form` (`environment` or `step`).
pub fn form_gate(path: &str, form: &str) -> String {
    format!("{path}:\n\tthe '{form}' form of a dependency requires the ENV_PARAMS extension.")
}

/// The single-layer rule's error at `path` (a Step) for the wrapping Environments `layers`, quoted and labelled, at every stage.
pub fn two_wrap_layers(path: &str, layers: &[&str]) -> String {
    format!(
        "{path}:\n\tits Sessions would enter {} Environments that define wrap hooks \
         (onWrapEnvEnter, onWrapTaskRun, onWrapEnvExit): {}. A Session may have at most one \
         Environment defining wrap hooks (RFC 0008).",
        layers.len(),
        layers.join(", ")
    )
}

/// The `WRAP_ACTIONS` single-layer error at `path` for the Steps `steps`
/// (two or more), whose Sessions all enter the layers `layers`.
pub fn wrap_layers_for_steps(path: &str, steps: &str, layers: &[&str]) -> String {
    two_wrap_layers(path, layers).replacen(
        "its Sessions",
        &format!("the Sessions of Steps {steps}"),
        1,
    )
}

// ---------------------------------------------------------------------
// Job creation
// ---------------------------------------------------------------------

/// Merged Job Parameter values for `jt` from `params`, as `openjd run` computes them.
pub fn job_params(jt: &JobTemplate, params: &[(&str, &str)]) -> openjd_model::JobParameterValues {
    job_params_with(jt, params, &[])
}

/// [`job_params`] with the attached Environment Templates `envs` merged in.
pub fn job_params_with(
    jt: &JobTemplate,
    params: &[(&str, &str)],
    envs: &[AttachedEnvironmentTemplate<'_>],
) -> openjd_model::JobParameterValues {
    let input: openjd_model::JobParameterInputValues = params
        .iter()
        .map(|(k, v)| (k.to_string(), openjd_expr::ExprValue::String(v.to_string())))
        .collect();
    let mut opts = openjd_model::PathParameterOptions::new("/templates", "/work");
    opts.path_format = openjd_expr::path_mapping::PathFormat::Posix;
    openjd_model::preprocess_job_parameters(jt, &input, envs, &opts)
        .unwrap_or_else(|e| panic!("preprocess_job_parameters failed:\n{e}"))
}

/// The context the job-creation tests use: the template's own profile.
pub fn template_ctx(jt: &JobTemplate) -> openjd_model::ValidationContext {
    jt.default_validation_context()
}

/// A decoded submission: a Job Template and its merged Job Parameter values.
pub struct Submission {
    pub jt: JobTemplate,
    pub params: openjd_model::JobParameterValues,
}

/// Decode a submission.
pub fn submission(jt_src: &str, params: &[(&str, &str)]) -> Submission {
    Submission::of(job_ok(jt_src), params)
}

impl Submission {
    /// A submission of an already decoded (and maybe edited) template.
    pub fn of(jt: JobTemplate, params: &[(&str, &str)]) -> Self {
        let params = job_params(&jt, params);
        Submission { jt, params }
    }

    /// Create the Job under `ctx`, and check [`assert_statuses_agree`] on
    /// it.
    pub fn create_with(&self, ctx: &ValidationContext) -> Result<Job, ModelError> {
        let job = create_job(&self.jt, &[], &self.params, ctx)?;
        assert_statuses_agree(&self.jt, &job);
        Ok(job)
    }

    /// Create the Job under the Job Template's own context.
    pub fn create(&self) -> Result<Job, ModelError> {
        self.create_with(&template_ctx(&self.jt))
    }
}

/// That each Step of `job`, created from `jt`, records its Environments
/// consistently ([`assert_statuses_agree_with`] with nothing attached).
pub fn assert_statuses_agree(jt: &JobTemplate, job: &Job) {
    assert_statuses_agree_with(jt, &[], job);
}

/// That each Step of `job`, created from `jt` with `envs` attached, records
/// its Environments consistently: `job_environment_documents` is `Some`
/// exactly when an Environment Template is attached; `environment_statuses`
/// is `Some` exactly when a document lists `ENV_PARAMS`; its `Entered` rows
/// of a scope other than Step, in order, are what
/// `Job::entered_job_environments` lists and what
/// `Step::enters_job_environment` answers for each Environment of the Job;
/// its Step-scope entries are `Entered` or `Disabled`, and the `Entered`
/// ones, in order, are the Step's `step_environments`; a row's scope is
/// `Attached` exactly when its document is an Environment Template; and a
/// row names who superseded it exactly when it is superseded. Without
/// statuses, every Environment of the Job is entered. And
/// `check_environment_templates` accepts the submission, whose Job is
/// created, with what it knows agreeing with job creation
/// ([`assert_known_statuses_agree`]).
pub fn assert_statuses_agree_with(jt: &JobTemplate, envs: &[EnvironmentTemplate], job: &Job) {
    assert_known_statuses_agree(jt, envs, job);
    use openjd_model::job::{EnvironmentScope, EnvironmentStatus};
    let env_params = openjd_model::ModelExtension::EnvParams;
    let lists_env_params = jt.profile().has_extension(env_params)
        || envs.iter().any(|e| e.profile().has_extension(env_params));
    assert_eq!(job.job_environment_documents.is_some(), !envs.is_empty());
    let every_job_environment: Vec<EnvironmentRef> = job
        .job_environments
        .iter()
        .flatten()
        .enumerate()
        .map(|(i, e)| EnvironmentRef {
            document: job
                .job_environment_documents
                .as_ref()
                .map_or(Document::JobTemplate, |d| d[i].clone()),
            environment: e.name.clone(),
        })
        .collect();
    for step in &job.steps {
        let Some(statuses) = &step.environment_statuses else {
            assert!(!lists_env_params, "Step {} has no statuses", step.name);
            assert_eq!(
                job.entered_job_environments(step),
                every_job_environment,
                "Step {}",
                step.name
            );
            assert_enters_any(job, step, &every_job_environment, &every_job_environment);
            continue;
        };
        assert!(lists_env_params, "Step {} has statuses", step.name);
        let entered_by_status: Vec<EnvironmentRef> = statuses
            .environments
            .iter()
            .filter(|s| s.scope != EnvironmentScope::Step && s.status == EnvironmentStatus::Entered)
            .map(|s| EnvironmentRef {
                document: s.document.clone(),
                environment: s.environment.clone(),
            })
            .collect();
        assert_eq!(
            job.entered_job_environments(step),
            entered_by_status,
            "Step {}",
            step.name
        );
        assert_enters_any(job, step, &every_job_environment, &entered_by_status);
        let step_rows = statuses
            .environments
            .iter()
            .filter(|s| s.scope == EnvironmentScope::Step);
        assert!(
            step_rows.clone().all(|s| matches!(
                s.status,
                EnvironmentStatus::Entered | EnvironmentStatus::Disabled
            )),
            "{statuses:?}"
        );
        let step_envs: Vec<&str> = step_rows
            .filter(|s| s.status == EnvironmentStatus::Entered)
            .map(|s| s.environment.as_str())
            .collect();
        let expected: Vec<&str> = step
            .step_environments
            .iter()
            .flatten()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(step_envs, expected, "Step {}", step.name);
        assert!(
            statuses
                .environments
                .iter()
                .all(|s| (s.scope == EnvironmentScope::Attached)
                    == matches!(s.document, Document::EnvironmentTemplate { .. })),
            "{statuses:?}"
        );
        // A row names the member of its group that superseded it exactly
        // when it is superseded: an earlier Entered Job row of its group.
        for (k, row) in statuses.environments.iter().enumerate() {
            assert_eq!(
                row.superseded_by.is_some(),
                row.status == EnvironmentStatus::Superseded,
                "{statuses:?}"
            );
            if let Some(winner) = &row.superseded_by {
                assert!(
                    statuses.environments[..k].iter().any(|w| {
                        w.environment == winner.environment
                            && w.document == winner.document
                            && w.scope == winner.scope
                            && w.status == EnvironmentStatus::Entered
                    }),
                    "{statuses:?}"
                );
            }
        }
    }
}

/// That `check_environment_templates` accepts `jt` with `envs` attached,
/// labelled as `job`'s documents name them, since `job` was created from
/// them, and that what `known_environment_statuses` knows of each Step is
/// what job creation decided: each row it gives a status other than
/// `NotKnown` is the created Step's row for that Environment, its
/// `superseded_by` too when it names one; each created row is one it lists;
/// and each optional entry it knows names nothing is one job creation
/// records. The check runs under the Job Template's own context, whose
/// caller limits are the defaults, so it is no stricter than the context
/// the Job was created with.
pub fn assert_known_statuses_agree(jt: &JobTemplate, envs: &[EnvironmentTemplate], job: &Job) {
    use openjd_model::job::EnvironmentStatus;
    let labels: Vec<Option<&str>> = (0..envs.len())
        .map(|i| {
            match job
                .job_environment_documents
                .as_deref()
                .and_then(|d| d.get(i))
            {
                Some(Document::EnvironmentTemplate { label, .. }) => label.as_deref(),
                _ => None,
            }
        })
        .collect();
    let attached: Vec<AttachedEnvironmentTemplate<'_>> = envs
        .iter()
        .zip(&labels)
        .map(|(t, l)| match l {
            Some(l) => AttachedEnvironmentTemplate::new(t).with_label(l),
            None => AttachedEnvironmentTemplate::new(t),
        })
        .collect();
    let ctx = jt.default_validation_context();
    if let Err(e) = check_environment_templates(jt, &attached, &ctx) {
        panic!("check_environment_templates rejects a submission whose Job is created:\n{e}");
    }
    let known = known_environment_statuses(jt, &attached, &ctx);
    assert_eq!(known.len(), job.steps.len());
    let key = |r: &openjd_model::job::StepEnvironmentStatus| {
        (r.document.clone(), r.environment.clone(), r.scope)
    };
    for (step, known) in job.steps.iter().zip(&known) {
        let Some(created) = &step.environment_statuses else {
            continue;
        };
        for row in &known.environments {
            let found = created.environments.iter().find(|c| key(c) == key(row));
            if row.status == EnvironmentStatus::NotKnown {
                continue;
            }
            let found = found.unwrap_or_else(|| {
                panic!(
                    "Step {}: known row {row:?} is not in {created:?}",
                    step.name
                )
            });
            assert_eq!(found.status, row.status, "Step {}: {row:?}", step.name);
            assert_eq!(
                found.exclusive_group, row.exclusive_group,
                "Step {}",
                step.name
            );
            if row.superseded_by.is_some() {
                assert_eq!(found.superseded_by, row.superseded_by, "Step {}", step.name);
            }
        }
        for row in &created.environments {
            assert!(
                known.environments.iter().any(|k| key(k) == key(row)),
                "Step {}: created row {row:?} is not in {known:?}",
                step.name
            );
        }
        for entry in &known.optional_entries_not_found {
            assert!(
                created.optional_entries_not_found.contains(entry),
                "Step {}: {entry:?}",
                step.name
            );
        }
    }
}

/// That `step.enters_job_environment` is true for each Environment of
/// `job`, `every`, in `entered` and false for each other one.
fn assert_enters_any(
    job: &Job,
    step: &openjd_model::job::Step,
    every: &[EnvironmentRef],
    entered: &[EnvironmentRef],
) {
    assert_eq!(every.len(), job.job_environments.iter().flatten().count());
    for env in every {
        assert_eq!(
            step.enters_job_environment(&env.document, &env.environment),
            entered.contains(env),
            "Step {}, Environment {env:?}",
            step.name,
        );
    }
}

/// Create the Job from `jt_src` with Job Parameter values `params`.
pub fn create(jt_src: &str, params: &[(&str, &str)]) -> Result<Job, ModelError> {
    submission(jt_src, params).create()
}

/// [`create`], which must succeed.
pub fn create_ok(jt_src: &str, params: &[(&str, &str)]) -> Job {
    create(jt_src, params).unwrap_or_else(|e| panic!("job creation failed:\n{e}"))
}

/// [`create`], which must fail with exactly `expected`.
pub fn create_err(jt_src: &str, params: &[(&str, &str)], expected: &[&str]) {
    let err = create(jt_src, params).expect_err("expected job creation to fail");
    assert_errors(&err.to_string(), "JobTemplate", expected);
}

// ---------------------------------------------------------------------
// Job creation with attached Environment Templates
// ---------------------------------------------------------------------

/// A decoded submission with attached Environment Templates: the Job
/// Template, the attachments in order, each with its label, and the Job
/// Parameter values merged with them.
pub struct Attached {
    pub jt: JobTemplate,
    pub envs: Vec<EnvironmentTemplate>,
    pub labels: Vec<Option<String>>,
    pub params: openjd_model::JobParameterValues,
}

/// Decode `jt_src` with `env_srcs` attached, in order, unlabelled.
pub fn attached(jt_src: &str, env_srcs: &[&str], params: &[(&str, &str)]) -> Attached {
    let jt = job_ok(jt_src);
    let envs: Vec<EnvironmentTemplate> = env_srcs.iter().map(|s| env_ok(s)).collect();
    Attached::of(jt, envs, params)
}

impl Attached {
    /// A submission of already decoded (and maybe edited) templates.
    pub fn of(jt: JobTemplate, envs: Vec<EnvironmentTemplate>, params: &[(&str, &str)]) -> Self {
        let unlabelled: Vec<_> = envs.iter().map(AttachedEnvironmentTemplate::new).collect();
        let params = job_params_with(&jt, params, &unlabelled);
        let labels = vec![None; envs.len()];
        Attached {
            jt,
            envs,
            labels,
            params,
        }
    }

    /// Label attachment `i` `labels[i]` where that is `Some`.
    #[must_use]
    pub fn labelled(mut self, labels: &[Option<&str>]) -> Self {
        for (i, l) in labels.iter().enumerate() {
            self.labels[i] = l.map(str::to_string);
        }
        self
    }

    /// The attachments, as the job creation API takes them.
    pub fn attachments(&self) -> Vec<AttachedEnvironmentTemplate<'_>> {
        self.envs
            .iter()
            .zip(&self.labels)
            .map(|(t, l)| match l {
                Some(l) => AttachedEnvironmentTemplate::new(t).with_label(l),
                None => AttachedEnvironmentTemplate::new(t),
            })
            .collect()
    }

    /// `preprocess_job_parameters` over the submission's attachments, with
    /// their labels, and the submitted values `params`, under the options
    /// [`job_params_with`] uses.
    pub fn preprocess(
        &self,
        params: &[(&str, &str)],
    ) -> Result<openjd_model::JobParameterValues, ModelError> {
        let input: openjd_model::JobParameterInputValues = params
            .iter()
            .map(|(k, v)| (k.to_string(), openjd_expr::ExprValue::String(v.to_string())))
            .collect();
        let mut opts = openjd_model::PathParameterOptions::new("/templates", "/work");
        opts.path_format = openjd_expr::path_mapping::PathFormat::Posix;
        openjd_model::preprocess_job_parameters(&self.jt, &input, &self.attachments(), &opts)
    }

    /// `merge_job_parameter_definitions` over the submission's attachments,
    /// with their labels.
    pub fn merge(&self) -> Result<Vec<openjd_model::MergedParameterDefinition>, ModelError> {
        openjd_model::merge_job_parameter_definitions(&self.jt, &self.attachments())
    }

    /// Create the Job under `ctx`, and check [`assert_statuses_agree_with`]
    /// on it.
    pub fn create_with(&self, ctx: &ValidationContext) -> Result<Job, ModelError> {
        let job = create_job(&self.jt, &self.attachments(), &self.params, ctx)?;
        assert_statuses_agree_with(&self.jt, &self.envs, &job);
        Ok(job)
    }

    /// Create the Job under the Job Template's own context.
    pub fn create(&self) -> Result<Job, ModelError> {
        self.create_with(&template_ctx(&self.jt))
    }

    /// [`create`](Self::create), which must succeed.
    pub fn create_ok(&self) -> Job {
        self.create()
            .unwrap_or_else(|e| panic!("job creation failed:\n{e}"))
    }

    /// [`create`](Self::create), which must fail with exactly `expected`,
    /// for `Submission`.
    pub fn create_err(&self, expected: &[&str]) {
        let err = self.create().expect_err("expected job creation to fail");
        assert_errors(&err.to_string(), "Submission", expected);
    }
}

/// Create the Job from `jt_src` with `env_srcs` attached; it must succeed.
pub fn create_attached_ok(jt_src: &str, env_srcs: &[&str], params: &[(&str, &str)]) -> Job {
    attached(jt_src, env_srcs, params).create_ok()
}

/// Create the Job from `jt_src` with `env_srcs` attached; it must fail with
/// exactly `expected`, for `Submission`.
pub fn create_attached_err(
    jt_src: &str,
    env_srcs: &[&str],
    params: &[(&str, &str)],
    expected: &[&str],
) {
    attached(jt_src, env_srcs, params).create_err(expected);
}

/// `check_environment_templates` on `jt_src` with `env_srcs` attached, in
/// order, under the Job Template's own context: its warnings as text, or
/// its error.
pub fn check_attached(jt_src: &str, env_srcs: &[&str]) -> Result<Vec<String>, ModelError> {
    let s = attached(jt_src, env_srcs, &[]);
    check_environment_templates(&s.jt, &s.attachments(), &template_ctx(&s.jt))
        .map(|w| w.iter().map(ToString::to_string).collect())
}

/// [`check_attached`] fails, and job creation with no Job Parameter values
/// fails with the same text, for `Submission`: exactly `expected`.
pub fn check_attached_err_same_as_create(jt_src: &str, env_srcs: &[&str], expected: &[&str]) {
    let checked = check_attached(jt_src, env_srcs).expect_err("expected check to fail");
    assert_errors(&checked.to_string(), "Submission", expected);
    let created = attached(jt_src, env_srcs, &[])
        .create()
        .expect_err("expected job creation to fail");
    assert_eq!(checked.to_string(), created.to_string());
}

/// The document of attachment `index`, unlabelled.
pub fn attached_document(index: usize) -> Document {
    Document::EnvironmentTemplate { index, label: None }
}

/// What one job creation of a [`ValidationThenCreation`] gives.
pub enum Created<'a> {
    /// It succeeds.
    Ok,
    /// It succeeds, the Job has Job Environments, and Step 0 enters none of
    /// them.
    NothingEntered,
    /// It succeeds, and Step 0 enters every Job Environment.
    Entered,
    /// It fails with exactly these errors.
    Err(&'a [&'a str]),
}

/// A Job Template's template validation, then its job creations.
pub struct ValidationThenCreation<'a> {
    jt: String,
    validation: Option<&'a [&'a str]>,
    created: Vec<(&'a [(&'a str, &'a str)], Created<'a>)>,
}

impl<'a> ValidationThenCreation<'a> {
    /// `jt`, with nothing to check yet.
    pub fn of(jt: impl Into<String>) -> Self {
        ValidationThenCreation {
            jt: jt.into(),
            validation: None,
            created: Vec::new(),
        }
    }

    /// Template validation accepts `jt`.
    pub fn valid(mut self) -> Self {
        self.validation = Some(&[]);
        self
    }

    /// Template validation rejects `jt` with exactly `errors`.
    pub fn rejects(mut self, errors: &'a [&'a str]) -> Self {
        self.validation = Some(errors);
        self
    }

    /// Then job creation with Job Parameter values `params` gives `outcome`.
    pub fn creates(mut self, params: &'a [(&'a str, &'a str)], outcome: Created<'a>) -> Self {
        self.created.push((params, outcome));
        self
    }

    /// Check every expectation, in order.
    pub fn run(&self) {
        match self.validation {
            Some([]) => {
                job_ok(&self.jt);
            }
            Some(errors) => job_err(&self.jt, errors),
            None => {}
        }
        for (params, outcome) in &self.created {
            if let Created::Err(expected) = outcome {
                create_err(&self.jt, params, expected);
                continue;
            }
            let created = create_ok(&self.jt, params);
            match outcome {
                Created::NothingEntered => {
                    assert!(created.job_environments.iter().flatten().next().is_some());
                    assert_eq!(created.entered_job_environments(&created.steps[0]), vec![])
                }
                Created::Entered => {
                    assert_eq!(entered_unless_every(&created, &created.steps[0]), None)
                }
                Created::Ok | Created::Err(_) => {}
            }
        }
    }
}

/// A Step's effective Environment parameter values, one
/// `document/environment: name=type:value, ...` line each.
pub fn rendered_values(step: &openjd_model::job::Step) -> Vec<String> {
    step.environment_parameters
        .iter()
        .flatten()
        .map(|v| {
            let entries: Vec<String> = v
                .values
                .as_value()
                .as_array()
                .unwrap()
                .iter()
                .map(|e| {
                    let value = match &e["value"] {
                        serde_json::Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    format!(
                        "{}={}:{}",
                        e["name"].as_str().unwrap(),
                        e["type"].as_str().unwrap(),
                        value
                    )
                })
                .collect();
            format!("{}/{}: {}", v.document, v.environment, entries.join(", "))
        })
        .collect()
}

/// The Job Environments Step `step` of `job` enters, by name.
pub fn entered_own(job: &Job, step: usize) -> Vec<String> {
    job.job_environments
        .iter()
        .flatten()
        .filter(|e| job.steps[step].enters_job_environment(&Document::JobTemplate, &e.name))
        .map(|e| e.name.clone())
        .collect()
}

/// The Job Environments `step` of `job` enters, as
/// `Job::entered_job_environments` lists them, or `None` when that is every
/// Job Environment of the Job, in its order.
pub fn entered_unless_every(
    job: &Job,
    step: &openjd_model::job::Step,
) -> Option<Vec<EnvironmentRef>> {
    let every: Vec<EnvironmentRef> = job
        .job_environments
        .iter()
        .flatten()
        .map(|e| job_env_ref(&e.name))
        .collect();
    let entered = job.entered_job_environments(step);
    (entered != every).then_some(entered)
}

/// The Job Environments job creation disabled for Step `step` of `job`
/// (`Disabled`), in the Job's Environment order.
pub fn left_out_refs(job: &Job, step: usize) -> Vec<EnvironmentRef> {
    disabled_rows(job, step, false)
        .map(|s| job_env_ref(&s.environment))
        .collect()
}

/// The Step Environments job creation disabled for Step `step` of `job`.
pub fn left_out_step_environments(job: &Job, step: usize) -> Vec<String> {
    disabled_rows(job, step, true)
        .map(|s| s.environment.clone())
        .collect()
}

/// The `Disabled` rows of Step `step` of `job`: of Step Environments when
/// `step_scope`, else of Job Environments.
fn disabled_rows(
    job: &Job,
    step: usize,
    step_scope: bool,
) -> impl Iterator<Item = &openjd_model::job::StepEnvironmentStatus> {
    use openjd_model::job::{EnvironmentScope, EnvironmentStatus};
    job.steps[step]
        .environment_statuses
        .iter()
        .flat_map(|s| &s.environments)
        .filter(move |s| {
            (s.scope == EnvironmentScope::Step) == step_scope
                && s.status == EnvironmentStatus::Disabled
        })
}

/// A reference to the Job Template's own Environment `name`.
pub fn job_env_ref(name: &str) -> EnvironmentRef {
    EnvironmentRef {
        document: Document::JobTemplate,
        environment: name.to_string(),
    }
}

// ---------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------

/// Run `test` on every `(name, case)` row, and fail naming every row that failed, with its panic message.
pub fn table<T>(rows: &[(&str, T)], test: impl Fn(&T)) {
    let failed: Vec<String> = rows
        .iter()
        .filter_map(|(name, case)| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(case)))
                .err()
                .map(|p| {
                    let msg = p
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default();
                    format!("case '{name}' failed: {msg}")
                })
        })
        .collect();
    assert!(
        failed.is_empty(),
        "{} of {} cases failed:\n{}",
        failed.len(),
        rows.len(),
        failed.join("\n")
    );
}

/// A [`decode_table`] row: a template, an allowlist other than [`ALLOW`], and its errors (none if valid).
pub type Decoding = (String, Option<&'static [&'static str]>, Vec<String>);

/// A [`Decoding`] of `doc` with [`ALLOW`]: valid when `expected` is empty, else failing with it.
pub fn decoding(doc: &str, expected: &[&str]) -> Decoding {
    let expected = expected.iter().map(|e| e.to_string()).collect();
    (doc.to_string(), None, expected)
}

/// A [`Decoding`] of the Job Template `doc` with `allow`, failing with exactly `expected`.
pub fn decoding_with(doc: &str, allow: &'static [&'static str], expected: &[&str]) -> Decoding {
    let (doc, _, expected) = decoding(doc, expected);
    (doc, Some(allow), expected)
}

/// [`table`] of [`Decoding`] rows, each checked by [`doc_expect`] or, with an allowlist, [`job_err_with`].
pub fn decode_table(rows: &[(&str, Decoding)]) {
    table(rows, |(doc, allow, expected)| match allow {
        Some(allow) => {
            let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
            job_err_with(doc, allow, &expected)
        }
        None => doc_expect(doc, expected),
    });
}

/// One thing a [`Stages`] row checks of a Job it creates; each `usize` is a Step index.
pub enum Expect {
    /// Whether the Step's Sessions enter the Job Environment of this name.
    Enters(usize, &'static str, bool),
    /// [`entered_own`] of the Step is exactly these names.
    EnteredOwn(usize, &'static [&'static str]),
    /// What `Job::entered_job_environments` gives for the Step, with `None`
    /// for every Job Environment ([`entered_unless_every`]).
    Environments(usize, Option<Vec<EnvironmentRef>>),
    /// [`left_out_refs`] of the Step is exactly this.
    LeftOut(usize, Vec<EnvironmentRef>),
    /// [`rendered_values`] of the Step is exactly this.
    Rendered(usize, Vec<String>),
    /// The Step has no `environmentParameters`.
    NoValues(usize),
    /// The Step has no `stepEnvironments`.
    NoStepEnvironments(usize),
    /// The statuses of the Step's Environments are exactly these, in order.
    Statuses(usize, Vec<openjd_model::job::EnvironmentStatus>),
}

impl Expect {
    /// Assert this of `created`.
    fn check(&self, created: &Job) {
        let steps = &created.steps;
        match self {
            Expect::Enters(s, name, true) => {
                assert!(steps[*s].enters_job_environment(&Document::JobTemplate, name))
            }
            Expect::Enters(s, name, false) => {
                assert!(!steps[*s].enters_job_environment(&Document::JobTemplate, name))
            }
            Expect::EnteredOwn(s, names) => assert_eq!(entered_own(created, *s), *names),
            Expect::Environments(s, refs) => {
                assert_eq!(entered_unless_every(created, &steps[*s]), *refs)
            }
            Expect::LeftOut(s, refs) => assert_eq!(left_out_refs(created, *s), *refs),
            Expect::Rendered(s, values) => assert_eq!(rendered_values(&steps[*s]), *values),
            Expect::NoValues(s) => assert_eq!(steps[*s].environment_parameters, None),
            Expect::NoStepEnvironments(s) => assert_eq!(steps[*s].step_environments, None),
            Expect::Statuses(s, statuses) => {
                let found: Vec<_> = steps[*s]
                    .environment_statuses
                    .iter()
                    .flat_map(|st| &st.environments)
                    .map(|e| e.status)
                    .collect();
                assert_eq!(found, *statuses);
            }
        }
    }
}

/// A Job Template (or, for template validation alone, an Environment
/// Template) and what each stage gives for it: template validation, then
/// each job creation, in that order.
pub struct Stages {
    doc: String,
    validation: Option<Vec<String>>,
    created: Vec<Creation>,
}

/// One job creation of a [`Stages`] row: its Job Parameter values, and
/// what it must give (the checks of a success, or exactly these errors).
type Creation = (Vec<(String, String)>, Result<Vec<Expect>, Vec<String>>);

/// `strs` as owned strings.
fn owned(strs: &[&str]) -> Vec<String> {
    strs.iter().map(|s| s.to_string()).collect()
}

impl Stages {
    /// `doc`, with nothing to check yet.
    pub fn of(doc: impl Into<String>) -> Self {
        Stages {
            doc: doc.into(),
            validation: None,
            created: Vec::new(),
        }
    }

    /// Template validation accepts the document.
    pub fn valid(mut self) -> Self {
        self.validation = Some(Vec::new());
        self
    }

    /// Template validation rejects the document with exactly `errors`.
    pub fn rejects(mut self, errors: &[&str]) -> Self {
        self.validation = Some(owned(errors));
        self
    }

    /// Then job creation with Job Parameter values `params` succeeds, and each of `expects` holds.
    pub fn creates(mut self, params: &[(&str, &str)], expects: Vec<Expect>) -> Self {
        self.created.push((pairs(params), Ok(expects)));
        self
    }

    /// Then job creation with Job Parameter values `params` fails with exactly `errors`.
    pub fn fails(mut self, params: &[(&str, &str)], errors: &[&str]) -> Self {
        self.created.push((pairs(params), Err(owned(errors))));
        self
    }

    /// Check every expectation, in order.
    pub fn run(&self) {
        if let Some(expected) = &self.validation {
            doc_expect(&self.doc, expected);
        }
        for (params, outcome) in &self.created {
            let params: Vec<(&str, &str)> = params
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            match outcome {
                Ok(expects) => {
                    let created = create_ok(&self.doc, &params);
                    for e in expects {
                        e.check(&created);
                    }
                }
                Err(errors) => {
                    let errors: Vec<&str> = errors.iter().map(String::as_str).collect();
                    create_err(&self.doc, &params, &errors);
                }
            }
        }
    }
}

/// `params` as owned pairs.
fn pairs(params: &[(&str, &str)]) -> Vec<(String, String)> {
    params
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[cfg(test)]
mod table_self_tests {
    use super::table;

    #[test]
    #[should_panic(
        expected = "1 of 2 cases failed:\ncase 'two' failed: assertion `left == right` failed: two\n"
    )]
    fn a_failing_row_is_named() {
        table(&[("one", 1), ("two", 2)], |n| assert_eq!(*n, 1, "two"));
    }
}

#[cfg(test)]
mod assert_errors_self_tests {
    use super::assert_errors;

    const MSG: &str = "Model validation error: 2 validation errors for JobTemplate\n\
                       steps[0] -> dependencies[0] -> parameters -> N:\n\tbad value.\n\
                       steps[1]:\n\tFailed to parse.\n  Param.X\n  ~~~~~~^";

    #[test]
    fn whole_errors_match() {
        assert_errors(
            MSG,
            "JobTemplate",
            &[
                "steps[0] -> dependencies[0] -> parameters -> N:\n\tbad value.",
                "steps[1]:\n\tFailed to parse.\n  Param.X\n  ~~~~~~^",
            ],
        );
        // The expression and caret lines may be left out.
        assert_errors(
            MSG,
            "JobTemplate",
            &[
                "steps[0] -> dependencies[0] -> parameters -> N:\n\tbad value.",
                "steps[1]:\n\tFailed to parse.",
            ],
        );
    }

    #[test]
    #[should_panic(expected = "expected \": 1 validation error for JobTemplate\"")]
    fn the_count_is_anchored() {
        assert_errors(MSG.replace(": 2 ", ": 12 ").as_str(), "JobTemplate", &["x"]);
    }

    #[test]
    #[should_panic(expected = "expected \": 2 validation errors for JobTemplate\"")]
    fn the_count_is_anchored_at_the_colon() {
        // "12 validation errors" ends with "2 validation errors".
        assert_errors(
            MSG.replace(": 2 ", ": 12 ").as_str(),
            "JobTemplate",
            &[
                "steps[0] -> dependencies[0] -> parameters -> N:\n\tbad value.",
                "steps[1]:\n\tFailed to parse.",
            ],
        );
    }

    #[test]
    #[should_panic(expected = "missing \"steps[1]:\\n\\tFailed to parse.\" (error 0)")]
    fn the_order_is_checked() {
        assert_errors(
            MSG,
            "JobTemplate",
            &[
                "steps[1]:\n\tFailed to parse.",
                "steps[0] -> dependencies[0] -> parameters -> N:\n\tbad value.",
            ],
        );
    }

    #[test]
    #[should_panic(expected = "missing")]
    fn a_path_without_its_message_fails() {
        assert_errors(
            MSG,
            "JobTemplate",
            &[
                "steps[0] -> dependencies[0] -> parameters -> N:",
                "steps[1]:",
            ],
        );
    }

    #[test]
    #[should_panic(expected = "missing")]
    fn a_truncated_path_fails() {
        assert_errors(
            MSG,
            "JobTemplate",
            &[
                "parameters -> N:\n\tbad value.",
                "steps[1]:\n\tFailed to parse.",
            ],
        );
    }

    #[test]
    #[should_panic(expected = "missing")]
    fn a_truncated_message_fails() {
        assert_errors(
            MSG,
            "JobTemplate",
            &[
                "steps[0] -> dependencies[0] -> parameters -> N:\n\tbad",
                "steps[1]:\n\tFailed to parse.",
            ],
        );
    }

    #[test]
    #[should_panic(expected = "missing")]
    fn trailing_text_fails() {
        assert_errors(
            &MSG.replace("bad value.", "bad value. More."),
            "JobTemplate",
            &[
                "steps[0] -> dependencies[0] -> parameters -> N:\n\tbad value.",
                "steps[1]:\n\tFailed to parse.",
            ],
        );
    }

    #[test]
    #[should_panic(expected = "unexpected errors")]
    fn an_error_beyond_the_expected_ones_fails() {
        // The header says 1, but the output holds two errors.
        assert_errors(
            &MSG.replace(": 2 validation errors", ": 1 validation error"),
            "JobTemplate",
            &["steps[0] -> dependencies[0] -> parameters -> N:\n\tbad value."],
        );
    }

    #[test]
    #[should_panic(expected = "(error 1)")]
    fn a_repeated_expectation_cannot_hide_an_error() {
        assert_errors(
            MSG,
            "JobTemplate",
            &[
                "steps[0] -> dependencies[0] -> parameters -> N:\n\tbad value.",
                "steps[0] -> dependencies[0] -> parameters -> N:\n\tbad value.",
            ],
        );
    }
}

/// The amount requirement `name` with bounds `min` and `max`.
pub fn amount(name: &str, min: Option<f64>, max: Option<f64>) -> AmountRequirement {
    AmountRequirement {
        name: name.to_string(),
        min,
        max,
    }
}

/// The attribute requirement `name` with `anyOf: values` alone.
pub fn any_of(name: &str, values: &[&str]) -> AttributeRequirement {
    AttributeRequirement {
        name: name.to_string(),
        any_of: Some(values.iter().map(|v| v.to_string()).collect()),
        all_of: None,
    }
}

/// The attribute requirement `name` with `allOf: values` alone.
pub fn all_of(name: &str, values: &[&str]) -> AttributeRequirement {
    AttributeRequirement {
        name: name.to_string(),
        any_of: None,
        all_of: Some(values.iter().map(|v| v.to_string()).collect()),
    }
}

/// Host requirements of `amounts` and `attributes`, each list left out
/// when empty.
pub fn reqs(
    amounts: Vec<AmountRequirement>,
    attributes: Vec<AttributeRequirement>,
) -> Option<HostRequirements> {
    Some(HostRequirements {
        amounts: (!amounts.is_empty()).then_some(amounts),
        attributes: (!attributes.is_empty()).then_some(attributes),
    })
}

/// The discarded requirement `name` of `kind`: the Step's own, or Job
/// Environment `environment`'s.
pub fn discarded(
    environment: Option<&str>,
    kind: HostRequirementKind,
    name: &str,
) -> DiscardedHostRequirement {
    DiscardedHostRequirement {
        environment: environment.map(job_env_ref),
        kind,
        name: name.to_string(),
    }
}

/// The §3.3.3 error at `path` for Step `step`, whose combined
/// requirements for the amount `name` conflict: `detail` names the two
/// sources.
pub fn amount_conflict(path: &str, step: &str, name: &str, detail: &str) -> String {
    format!(
        "{path}:\n\tStep '{step}': no host can satisfy the combined host requirements for amount \
         '{name}': {detail}. Template Schemas §3.3.3."
    )
}

/// The §3.3.3 error at `path` for Step `step`, whose `anyOf` and `allOf`
/// values of `sources` for the single-valued attribute `name` share none.
pub fn attribute_conflict(path: &str, step: &str, name: &str, sources: &str) -> String {
    format!(
        "{path}:\n\tStep '{step}': no host can satisfy the combined host requirements for \
         attribute '{name}', of which a host has exactly one value: the anyOf and allOf values of \
         {sources} have no value in common. Template Schemas §3.3.3."
    )
}
