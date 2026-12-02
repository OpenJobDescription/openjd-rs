// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` Environment `hostRequirements` at template validation
//! (Template Schemas §4 item 5, RFC 0010): where they are permitted, the checks
//! each one gets on its own (§3.3.3), and their format-string scope (§7.3.2).

use crate::env_params_common::{
    at, decode_table, decoding, decoding_with, gate, jt, ENV_HEAD, PLAIN_HEAD, RUN, VARS,
};

/// An Environment Template with `ENV_PARAMS` and `EXPR` whose Environment
/// `name` has [`VARS`] and the further block lines `body`.
fn et(name: &str, body: &str) -> String {
    format!("{ENV_HEAD}environment:\n  name: {name}\n  {VARS}\n{body}")
}

/// A Job Template whose one Job Environment has parameters `P` (INT),
/// `D` (PATH) and `L` (LIST[PATH]), another Environment `O` with parameter
/// `Q`, Job Parameters `N` (STRING) and `Dir` (PATH), and an attribute
/// requirement whose value is `{{<expr>}}`.
fn scope_template(expr: &str) -> String {
    jt(&format!(
        "parameterDefinitions:\n- {{name: N, type: STRING, default: n}}\n- {{name: Dir, type: PATH, default: d}}\n\
         jobEnvironments:\n- name: O\n  {VARS}\n  envParameterDefinitions:\n  - {{name: Q, type: STRING, default: q}}\n\
         - name: E\n  {VARS}\n  envParameterDefinitions:\n  - {{name: P, type: INT, default: 1}}\n  \
         - {{name: D, type: PATH, default: /d}}\n  - {{name: L, type: \"LIST[PATH]\", default: [/l]}}\n  \
         hostRequirements:\n    attributes: [{{name: custom:attr.x, anyOf: [\"v{{{{{expr}}}}}\"]}}]\n\
         steps:\n- name: A\n  {RUN}\n"
    ))
}

/// An Environment Template with Job Parameter `T` whose Environment `E`
/// has parameters `P` (INT) and `D` (PATH), and an attribute requirement
/// whose value is `{{<expr>}}`.
fn env_scope_template(expr: &str) -> String {
    format!(
        "{ENV_HEAD}parameterDefinitions:\n- {{name: T, type: STRING, default: t}}\nenvironment:\n  name: E\n  {VARS}\n  \
         envParameterDefinitions:\n  - {{name: P, type: INT, default: 1}}\n  - {{name: D, type: PATH, default: /d}}\n  \
         hostRequirements:\n    attributes: [{{name: custom:attr.x, anyOf: [\"v{{{{{expr}}}}}\"]}}]\n"
    )
}

// ── §4, after item 10: where the field is permitted ──────────────────

/// §4: an Environment's `hostRequirements` needs `ENV_PARAMS`, and is not
/// permitted on a `stepEnvironments` entry.
#[test]
fn where_an_environments_host_requirements_are_permitted() {
    decode_table(&[
        (
            "Job Template without ENV_PARAMS",
            decoding_with(
                &format!(
                    "{PLAIN_HEAD}jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    \
                     attributes: [{{name: \"attr.{{{{Param.Nope}}}}\", anyOf: []}}]\n\
                     steps:\n- name: A\n  {RUN}\n"
                ),
                &["ENV_PARAMS"],
                &[&gate("jobEnvironments[0] -> hostRequirements", "hostRequirements")],
            ),
        ),
        (
            "Environment Template without ENV_PARAMS",
            decoding(
                &format!(
                    "specificationVersion: environment-2023-09\nenvironment:\n  name: E\n  {VARS}\n  \
                     hostRequirements:\n    attributes: [{{name: \"attr.{{{{Param.Nope}}}}\", anyOf: []}}]\n"
                ),
                &[&gate("environment -> hostRequirements", "hostRequirements")],
            ),
        ),
        (
            "rejected on a step environment",
            decoding(
                &jt(&format!(
                    "steps:\n- name: A\n  {RUN}\n  stepEnvironments:\n  - name: S\n    {VARS}\n    \
                     hostRequirements:\n      amounts: [{{name: amount.worker.vcpu, min: 1}}]\n"
                )),
                &["steps[0] -> stepEnvironments[0] -> hostRequirements:\n\tis not permitted on a stepEnvironments entry, whose Step has hostRequirements of its own."],
            ),
        ),
    ]);
}

// ── §3.3: the per-source checks at template validation ───────────────

/// §3.3: an Environment's requirements get a Step's checks at template
/// validation, except constraint 1, which does not apply with
/// `ENV_PARAMS` (so `{}` is valid, ET-46), and names and values use the
/// standard capability tables.
#[test]
fn an_environments_requirements_get_the_per_source_checks() {
    let et_hr = |hr: &str| et("E", &format!("  hostRequirements:\n    {hr}\n"));
    decode_table(&[
        (
            // §3.3 constraint 1 holds for an Environment's requirements.
            "Job Environment structural checks",
            decoding(
                &jt(&format!(
                    "jobEnvironments:\n\
                     - name: Empty\n  {VARS}\n  hostRequirements: {{}}\n\
                     - name: Dup\n  {VARS}\n  hostRequirements:\n    amounts:\n    \
                     - {{name: amount.custom, min: 1}}\n    - {{name: AMOUNT.Custom, min: 2}}\n\
                     - name: Bounds\n  {VARS}\n  hostRequirements:\n    amounts:\n    \
                     - {{name: amount.a, min: -1}}\n    - {{name: amount.b, min: 3, max: 2}}\n\
                     - name: Name\n  {VARS}\n  hostRequirements:\n    attributes: [{{name: bad, anyOf: [x]}}]\n\
                     steps:\n- name: A\n  {RUN}\n"
                )),
                &[
                    "jobEnvironments[0] -> hostRequirements:\n\tmust have at least one of amounts or attributes.",
                    "jobEnvironments[1] -> hostRequirements -> amounts[1]:\n\tduplicate amount name 'AMOUNT.Custom'.",
                    "jobEnvironments[2] -> hostRequirements -> amounts[0] -> min:\n\tmust be non-negative.",
                    "jobEnvironments[2] -> hostRequirements -> amounts[1]:\n\tmin (3) > max (2).",
                    "jobEnvironments[3] -> hostRequirements -> attributes[0]:\n\tname 'bad' does not match capability name pattern.",
                ],
            ),
        ),
        (
            "Environment Template empty object",
            decoding(
                &et("E", "  hostRequirements: {}\n"),
                &["environment -> hostRequirements:\n\tmust have at least one of amounts or attributes."],
            ),
        ),
        (
            "Environment Template amount without a bound",
            decoding(
                &et_hr("amounts: [{name: amount.custom}]"),
                &["environment -> hostRequirements -> amounts[0]:\n\tmust have at least one of min or max."],
            ),
        ),
        (
            "standard amount name as an expression",
            decoding(
                &et_hr("amounts: [{name: \"{{ 'amount.worker.vcpu' }}\", min: 1}]"),
                &[],
            ),
        ),
        (
            "standard attribute name as an expression",
            decoding(
                &et_hr("attributes: [{name: \"{{ 'attr.worker.os.family' }}\", anyOf: [linux]}]"),
                &[],
            ),
        ),
        (
            "standard attribute value as an expression",
            decoding(
                &et_hr("attributes: [{name: attr.worker.os.family, anyOf: [\"{{ 'beos' }}\"]}]"),
                &["environment -> hostRequirements -> attributes[0] -> anyOf[0]:\n\tvalue 'beos' is not valid for attr.worker.os.family."],
            ),
        ),
    ]);
}

// ── §7.3.2: the format-string scopes ─────────────────────────────────

/// §7.3.2: an Environment's requirements read its document's parameters,
/// the Job names, `Env.RawParam.*` of any type (a path as its unmapped
/// string) and `Env.Param.*` of non-path types, and nothing else; §7.3.1:
/// a Step's own requirements cannot read Environment parameters.
#[test]
fn host_requirement_scopes() {
    let je = "jobEnvironments[1] -> hostRequirements -> attributes[0] -> anyOf[0]";
    let excluded = |expr: &str, message: &str| decoding(&scope_template(expr), &[&at(je, message)]);
    decode_table(&[
        ("JE Param.N", decoding(&scope_template("Param.N"), &[])),
        ("JE RawParam.N", decoding(&scope_template("RawParam.N"), &[])),
        ("JE RawParam.Dir", decoding(&scope_template("RawParam.Dir"), &[])),
        ("JE Env.Param.P", decoding(&scope_template("Env.Param.P"), &[])),
        ("JE Env.RawParam.P", decoding(&scope_template("Env.RawParam.P"), &[])),
        ("JE Env.RawParam.D", decoding(&scope_template("Env.RawParam.D"), &[])),
        ("JE Env.RawParam.L[0]", decoding(&scope_template("Env.RawParam.L[0]"), &[])),
        ("JE Job.Name", decoding(&scope_template("Job.Name"), &[])),
        ("JE Job.EnvNames[0]", decoding(&scope_template("Job.EnvNames[0]"), &[])),
        (
            "JE not Param.Dir",
            excluded("Param.Dir", "Failed to parse interpolation expression at [1, 14]. Undefined variable: 'Param.Dir'. Did you mean one of: Param.N, RawParam.Dir"),
        ),
        (
            "JE not Env.Param.D",
            excluded("Env.Param.D", "Failed to parse interpolation expression at [1, 16]. Undefined variable: 'Env.Param.D'. Did you mean: Env.Param.P"),
        ),
        (
            "JE not Env.Param.L[0]",
            excluded("Env.Param.L[0]", "Failed to parse interpolation expression at [1, 19]. Undefined variable: 'Env.Param.L'. Did you mean: Env.Param.P"),
        ),
        (
            "JE not another Environment's Env.Param.Q",
            excluded("Env.Param.Q", "Failed to parse interpolation expression at [1, 16]. Undefined variable: 'Env.Param.Q'. Did you mean: Env.Param.P"),
        ),
        (
            "JE not Session.WorkingDirectory",
            excluded("Session.WorkingDirectory", "Failed to parse interpolation expression at [1, 29]. Undefined variable: 'Session.WorkingDirectory'."),
        ),
        (
            "JE not Step.Name",
            excluded("Step.Name", "Failed to parse interpolation expression at [1, 14]. Undefined variable: 'Step.Name'. Did you mean: Job.Name"),
        ),
        ("ET Param.T", decoding(&env_scope_template("Param.T"), &[])),
        ("ET RawParam.T", decoding(&env_scope_template("RawParam.T"), &[])),
        ("ET Env.Param.P", decoding(&env_scope_template("Env.Param.P"), &[])),
        ("ET Env.RawParam.D", decoding(&env_scope_template("Env.RawParam.D"), &[])),
        ("ET Job.Name", decoding(&env_scope_template("Job.Name"), &[])),
        ("ET Job.EnvNames[0]", decoding(&env_scope_template("Job.EnvNames[0]"), &[])),
        (
            "ET not Env.Param.D",
            decoding(
                &env_scope_template("Env.Param.D"),
                &["environment -> hostRequirements -> attributes[0] -> anyOf[0]:\n\tFailed to parse interpolation expression at [1, 16]. Undefined variable: 'Env.Param.D'. Did you mean: Env.Param.P"],
            ),
        ),
        (
            "a Step's own cannot read Env.Param",
            decoding(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  - {{name: P, type: STRING, default: a}}\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    \
                     attributes: [{{name: custom:attr.x, anyOf: [\"{{{{Env.Param.P}}}}\"]}}]\n"
                )),
                &["steps[0] -> hostRequirements -> attributes[0] -> anyOf[0]:\n\tFailed to parse interpolation expression at [0, 15]. Undefined variable: 'Env.Param.P'."],
            ),
        ),
    ]);
}

// ── §3.3.3: conflicts ────────────────────────────────────────────────
