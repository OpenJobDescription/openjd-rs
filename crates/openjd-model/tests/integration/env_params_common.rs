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

/// The head of an Environment Template with `ENV_PARAMS` and `EXPR`.
pub const ENV_HEAD: &str =
    "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR]\n";

/// A Step script that runs one command, as a YAML flow mapping entry.
pub const RUN: &str = "script: {actions: {onRun: {command: x}}}";

/// One Step `S` with nothing but [`RUN`].
pub const STEP: &str = "steps:\n- name: S\n  script: {actions: {onRun: {command: x}}}\n";

/// An Environment's `variables`, as a YAML flow mapping entry.
pub const VARS: &str = "variables: {V: v}";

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

/// One whole error: `path`, then `message` on a `\t` line.
pub fn at(path: &str, message: &str) -> String {
    format!("{path}:\n\t{message}")
}

/// The §1.1 item 3 gate error at `path` for the Environment field `field`.
pub fn gate(path: &str, field: &str) -> String {
    format!("{path}:\n\t{field} on an Environment requires the ENV_PARAMS extension.")
}

/// The gate error at `path` (a dependency) for its `form` (`environment` or `step`).
pub fn form_gate(path: &str, form: &str) -> String {
    format!("{path}:\n\tthe '{form}' form of a dependency requires the ENV_PARAMS extension.")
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
