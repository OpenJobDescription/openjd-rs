// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Helpers shared by the `ENV_PARAMS` integration tests.
//!
//! Every failure assertion checks the error count and each error's full
//! `path:\n\tmessage` text, per AGENTS.md "Test Quality Standard": an
//! expectation must equal one whole error, from the start of its path to
//! the end of its message, and the errors are matched in order.

use openjd_model::template::parse::{document_string_to_object, DocumentType};
use openjd_model::template::{EnvironmentTemplate, JobTemplate};
use openjd_model::{decode_environment_template, decode_job_template, CallerLimits};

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

/// The caller limits the tests decode with: the defaults, and
/// `accept_unreleased_env_params`, without which decoding rejects
/// `ENV_PARAMS`.
pub fn limits() -> CallerLimits {
    CallerLimits {
        accept_unreleased_env_params: true,
        ..CallerLimits::default()
    }
}

/// Parse YAML as `openjd check` does (strict booleans, so a key such as `N` stays a string).
pub fn yaml(s: &str) -> serde_json::Value {
    document_string_to_object(s, DocumentType::Yaml, &CallerLimits::default()).unwrap()
}

/// Decode a Job Template that must be valid.
pub fn job_ok(s: &str) -> JobTemplate {
    decode_job_template(yaml(s), Some(ALLOW), &limits())
        .unwrap_or_else(|e| panic!("expected a valid Job Template, got:\n{e}"))
}

/// Decode an Environment Template that must be valid.
pub fn env_ok(s: &str) -> EnvironmentTemplate {
    decode_environment_template(yaml(s), Some(ALLOW), &limits())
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
    let err = decode_job_template(yaml(s), Some(allow), &limits())
        .expect_err("expected a validation error");
    assert_errors(&err.to_string(), "JobTemplate", expected);
}

/// Decode an Environment Template that must fail with exactly `expected` errors.
pub fn env_err(s: &str, expected: &[&str]) {
    let err = decode_environment_template(yaml(s), Some(ALLOW), &limits())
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

// ---------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------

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

/// A Job Template (or an Environment Template) and what template
/// validation gives for it.
pub struct Stages {
    doc: String,
    validation: Option<Vec<String>>,
}

impl Stages {
    /// `doc`, with nothing to check yet.
    pub fn of(doc: impl Into<String>) -> Self {
        Stages {
            doc: doc.into(),
            validation: None,
        }
    }

    /// Template validation accepts the document.
    pub fn valid(mut self) -> Self {
        self.validation = Some(Vec::new());
        self
    }

    /// Template validation rejects the document with exactly `errors`.
    pub fn rejects(mut self, errors: &[&str]) -> Self {
        self.validation = Some(errors.iter().map(|e| e.to_string()).collect());
        self
    }

    /// Check every expectation.
    pub fn run(&self) {
        if let Some(expected) = &self.validation {
            doc_expect(&self.doc, expected);
        }
    }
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
