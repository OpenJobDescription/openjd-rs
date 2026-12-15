// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` Environment `hostRequirements` (Template Schemas §4 item 5)
//! and a Step's combined host requirements (§3.3.3): where the field is
//! permitted, the per-source §3.3 checks, the format-string scopes of
//! §7.3.2, resolution per entering Step at job creation, and the
//! §3.3.3 normalization and conflicts.

use openjd_model::job::{AttributeRequirement, HostRequirementKind, HostRequirements, Job};

use crate::env_params_common::{
    all_of, amount, amount_conflict, any_of, assert_errors, at, attribute_conflict, create_err,
    create_ok, decode_table, decoding, decoding_with, discarded, gate, jt, jt_with, reqs,
    submission, table, template_ctx, ENV_HEAD, PLAIN_HEAD, RUN, VARS,
};

/// Create the Job from `jt_src`.
fn job(jt_src: &str) -> Job {
    create_ok(jt_src, &[])
}

/// An Environment Template with `ENV_PARAMS` and `EXPR` whose Environment
/// `name` has [`VARS`] and the further block lines `body`.
fn et(name: &str, body: &str) -> String {
    format!("{ENV_HEAD}environment:\n  name: {name}\n  {VARS}\n{body}")
}

/// A [`combine_table`] row: a Job Template and the combined host
/// requirements of each Step from the first.
type Combines = (String, Vec<Option<HostRequirements>>);

/// A [`Combines`] row.
fn combines(jt_src: &str, steps: Vec<Option<HostRequirements>>) -> Combines {
    (jt_src.to_string(), steps)
}

/// [`table`] of [`Combines`] rows.
fn combine_table(rows: &[(&str, Combines)]) {
    table(rows, |(jt_src, steps)| {
        let job = job(jt_src);
        for (i, expected) in steps.iter().enumerate() {
            assert_eq!(&job.steps[i].host_requirements, expected, "Step {i}");
        }
    });
}

/// A [`reject_table`] row: a Job Template and job creation's errors.
type Rejected = (String, Vec<String>);

/// A [`Rejected`] row.
fn rejected(jt_src: &str, expected: &[&str]) -> Rejected {
    (
        jt_src.to_string(),
        expected.iter().map(|s| s.to_string()).collect(),
    )
}

/// [`table`] of [`Rejected`] rows: job creation fails with exactly the
/// errors.
fn reject_table(rows: &[(&str, Rejected)]) {
    table(rows, |(jt_src, expected)| {
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        create_err(jt_src, &[], &expected);
    });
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

/// A Job Template whose Step and two Job Environments each require one of
/// `lists` (a YAML `anyOf: [...]` or `allOf: [...]` fragment) of attribute
/// `name`, in that order.
fn three_sources(name: &str, lists: [&str; 3]) -> String {
    let [step, e1, e2] = lists;
    jt(&format!(
        "jobEnvironments:\n\
         - name: E1\n  {VARS}\n  hostRequirements:\n    attributes: [{{name: {name}, {e1}}}]\n\
         - name: E2\n  {VARS}\n  hostRequirements:\n    attributes: [{{name: {name}, {e2}}}]\n\
         steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    attributes: [{{name: {name}, {step}}}]\n"
    ))
}

/// The sources of [`three_sources`] as a conflict names them.
const THREE_SOURCES: &str = "steps[0] -> hostRequirements, jobEnvironments[0] -> \
                             hostRequirements (Environment 'E1'), jobEnvironments[1] -> \
                             hostRequirements (Environment 'E2')";

/// Every order of `lists`.
fn orders(lists: [&str; 3]) -> Vec<[&str; 3]> {
    let [a, b, c] = lists;
    vec![
        [a, b, c],
        [a, c, b],
        [b, a, c],
        [b, c, a],
        [c, a, b],
        [c, b, a],
    ]
}

/// `hr`'s attribute requirements as sets of lowercased values, sorted, so
/// two combinations compare as conjunctions whatever their order.
fn as_sets(hr: &Option<HostRequirements>) -> Vec<(bool, Vec<String>)> {
    let mut sets: Vec<(bool, Vec<String>)> = hr
        .iter()
        .flat_map(|h| h.attributes.iter().flatten())
        .flat_map(|a| {
            [(true, &a.any_of), (false, &a.all_of)]
                .into_iter()
                .filter_map(|(is_any, v)| v.as_ref().map(|v| (is_any, v)))
                .map(|(is_any, v)| {
                    let mut v: Vec<String> = v.iter().map(|s| s.to_lowercase()).collect();
                    v.sort();
                    (is_any, v)
                })
                .collect::<Vec<_>>()
        })
        .collect();
    sets.sort();
    sets
}

/// One `BY_DEFAULT` (activation omitted) Job Environment whose `attr.worker.os.family` requirement
/// reads its parameter `F` (default `linux`), and Steps `A` (supplies `F:
/// windows`), `B` and `C` (take the default), each requiring `anyOf:
/// [windows]` itself when `step_any_of` is set.
fn per_step_template(step_any_of: bool) -> String {
    let own = if step_any_of {
        "\n  hostRequirements:\n    attributes: [{name: attr.worker.os.family, anyOf: [windows]}]"
    } else {
        ""
    };
    jt(&format!(
        "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  - {{name: F, type: STRING, default: linux}}\n  \
         hostRequirements:\n    attributes: [{{name: attr.worker.os.family, anyOf: [\"{{{{Env.Param.F}}}}\"]}}]\n\
         steps:\n\
         - name: A\n  {RUN}\n  dependencies: [{{environment: E, parameters: {{F: windows}}}}]{own}\n\
         - name: B\n  {RUN}{own}\n\
         - name: C\n  {RUN}{own}\n"
    ))
}

/// A Job Template whose Job Environment `E`'s amount has `min` its INT
/// parameter `N` (default `n`) and `max: 2`.
fn min_from_n_max_2(n: i32) -> String {
    jt_with(
        "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
        &format!(
            "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  - {{name: N, type: INT, default: {n}}}\n  \
             hostRequirements:\n    amounts: [{{name: amount.custom, min: \"{{{{Env.Param.N}}}}\", max: 2}}]\n\
             steps:\n- name: A\n  {RUN}\n"
        ),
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
            // `Empty` is valid.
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
                    "jobEnvironments[1] -> hostRequirements -> amounts[1]:\n\tduplicate amount name 'AMOUNT.Custom'.",
                    "jobEnvironments[2] -> hostRequirements -> amounts[0] -> min:\n\tmust be non-negative.",
                    "jobEnvironments[2] -> hostRequirements -> amounts[1]:\n\tmin (3) > max (2).",
                    "jobEnvironments[3] -> hostRequirements -> attributes[0]:\n\tname 'bad' does not match capability name pattern.",
                ],
            ),
        ),
        (
            "Environment Template empty object",
            decoding(&et("E", "  hostRequirements: {}\n"), &[]),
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

/// A Job Template whose Step requires `allOf: [linux]` of attribute
/// `name` and whose Job Environment `E` requires `anyOf: [windows, macos]`
/// of it.
fn linux_and_windows_or_macos(name: &str) -> String {
    jt(&format!(
        "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    \
         attributes: [{{name: {name}, anyOf: [windows, macos]}}]\n\
         steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    \
         attributes: [{{name: {name}, allOf: [linux]}}]\n"
    ))
}

// ── §3.3.3: the combination ──────────────────────────────────────────

/// §3.3.3 items 1 and 2: amounts take the greatest min and the least max,
/// compare names ignoring case, keep the first spelling, and do not add;
/// attributes combine to one allOf and the anyOfs it does not imply (item
/// 2.2), and a single-valued attribute to the values in every list (item
/// 2.1), which keep their first appearance, a source's anyOf before its
/// allOf.
#[test]
fn requirements_combine() {
    let disjoint = jt(&format!(
        "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    \
         attributes: [{{name: custom:attr.f, anyOf: [a, b]}}]\n\
         steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    \
         attributes: [{{name: custom:attr.f, anyOf: [c, d]}}]\n"
    ));
    combine_table(&[
        (
            "greatest min and least max, not added",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n\
                     - name: E1\n  {VARS}\n  hostRequirements:\n    amounts:\n    \
                     - {{name: amount.worker.GPU, min: 1}}\n    - {{name: amount.custom.a, min: 2, max: 10}}\n    \
                     - {{name: amount.custom.b, max: 8}}\n\
                     - name: E2\n  {VARS}\n  hostRequirements:\n    amounts:\n    \
                     - {{name: AMOUNT.CUSTOM.A, min: 4, max: 6}}\n    - {{name: amount.custom.c, min: 1}}\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    amounts:\n    \
                     - {{name: amount.worker.gpu, min: 1}}\n    - {{name: amount.custom.b, min: 3}}\n"
                )),
                vec![reqs(
                    vec![
                        // One GPU from the Step and one from E1 reserve one.
                        amount("amount.worker.gpu", Some(1.0), None),
                        amount("amount.custom.b", Some(3.0), Some(8.0)),
                        amount("amount.custom.a", Some(4.0), Some(6.0)),
                        amount("amount.custom.c", Some(1.0), None),
                    ],
                    vec![],
                )],
            ),
        ),
        (
            "the tighter bound wins whichever source comes first",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    amounts:\n    \
                     - {{name: amount.custom.a, min: 2, max: 10}}\n    - {{name: amount.custom.b, min: 2}}\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    amounts:\n    \
                     - {{name: amount.custom.a, min: 4, max: 6}}\n    - {{name: amount.custom.b, max: 4}}\n"
                )),
                vec![reqs(
                    vec![
                        amount("amount.custom.a", Some(4.0), Some(6.0)),
                        amount("amount.custom.b", Some(2.0), Some(4.0)),
                    ],
                    vec![],
                )],
            ),
        ),
        (
            "equal combined bounds are accepted",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    amounts: [{{name: amount.custom, max: 4}}]\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    amounts: [{{name: amount.custom, min: 4}}]\n"
                )),
                vec![reqs(vec![amount("amount.custom", Some(4.0), Some(4.0))], vec![])],
            ),
        ),
        (
            "a min every source omits stays missing",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    amounts: [{{name: amount.custom, max: 8}}]\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    amounts: [{{name: amount.custom, max: 4}}]\n"
                )),
                vec![reqs(vec![amount("amount.custom", None, Some(4.0))], vec![])],
            ),
        ),
        (
            // B, the union of every allOf, is one allOf; each anyOf of two
            // or more values stays unless it has a value of B. Two anyOfs
            // never intersect, since a host may have values of both.
            "one allOf and the anyOfs it does not imply",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n\
                     - name: E1\n  {VARS}\n  hostRequirements:\n    attributes:\n    \
                     - {{name: CUSTOM:attr.any, anyOf: [B, c, d]}}\n    - {{name: custom:ATTR.ALL, allOf: [Y, z]}}\n    \
                     - {{name: custom:attr.mixed, allOf: [m]}}\n    - {{name: custom:attr.solo, anyOf: [s], allOf: [t]}}\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    attributes:\n    \
                     - {{name: Custom:Attr.Any, anyOf: [a, b, C]}}\n    - {{name: custom:attr.all, allOf: [x, y]}}\n    \
                     - {{name: custom:attr.mixed, anyOf: [m, n]}}\n"
                )),
                vec![reqs(
                    vec![],
                    vec![
                        // B is empty: both anyOfs stay, as written, with the first
                        // source's name spelling.
                        any_of("Custom:Attr.Any", &["a", "b", "C"]),
                        any_of("Custom:Attr.Any", &["B", "c", "d"]),
                        // The union ignoring case, in first-appearance order.
                        all_of("custom:attr.all", &["x", "y", "z"]),
                        // anyOf [m, n] has m, a value of B, so the allOf implies it.
                        all_of("custom:attr.mixed", &["m"]),
                        // Named by one source only: kept as written.
                        AttributeRequirement {
                            name: "custom:attr.solo".to_string(),
                            any_of: Some(vec!["s".to_string()]),
                            all_of: Some(vec!["t".to_string()]),
                        },
                    ],
                )],
            ),
        ),
        (
            // An anyOf with one value is the allOf of that value, so its
            // value is in B, in first-appearance order (a source's anyOf
            // before its allOf) and ignoring case. An anyOf with more
            // values that has no value of B stays separate, however many
            // other sources there are.
            "a one-value anyOf joins the allOf",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n\
                     - name: E1\n  {VARS}\n  hostRequirements:\n    attributes:\n    \
                     - {{name: custom:attr.one, allOf: [h]}}\n    - {{name: custom:attr.cut, anyOf: [B, c]}}\n    \
                     - {{name: custom:attr.case, allOf: [X]}}\n    - {{name: custom:attr.two, allOf: [t]}}\n    \
                     - {{name: custom:attr.lower, allOf: [x, B]}}\n    - {{name: custom:attr.SPELL, allOf: [b]}}\n    \
                     - {{name: custom:attr.dup, allOf: [p]}}\n    - {{name: custom:attr.both, allOf: [z]}}\n    \
                     - {{name: custom:attr.implied, anyOf: [X, y]}}\n\
                     - name: E2\n  {VARS}\n  hostRequirements:\n    attributes:\n    \
                     - {{name: custom:attr.cut, allOf: [y]}}\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    attributes:\n    \
                     - {{name: custom:attr.one, anyOf: [g]}}\n    - {{name: custom:attr.cut, anyOf: [a, b]}}\n    \
                     - {{name: custom:attr.case, anyOf: [x]}}\n    - {{name: custom:attr.two, anyOf: [t, u]}}\n    \
                     - {{name: custom:attr.lower, anyOf: [X]}}\n    - {{name: Custom:Attr.Spell, anyOf: [a]}}\n    \
                     - {{name: custom:attr.dup, anyOf: [q, Q]}}\n    \
                     - {{name: custom:attr.both, anyOf: [q], allOf: [r]}}\n    \
                     - {{name: custom:attr.implied, allOf: [x]}}\n"
                )),
                vec![reqs(
                    vec![],
                    vec![
                        all_of("custom:attr.one", &["g", "h"]),
                        // Whatever the order, allOf [y] and the
                        // two anyOfs, neither of which has y.
                        all_of("custom:attr.cut", &["y"]),
                        any_of("custom:attr.cut", &["a", "b"]),
                        any_of("custom:attr.cut", &["B", "c"]),
                        all_of("custom:attr.case", &["x"]),
                        // anyOf [t, u] has t, so allOf [t] implies it.
                        all_of("custom:attr.two", &["t"]),
                        // Values compare ignoring case, and the combined entry
                        // keeps the first source's name spelling (the Step's).
                        all_of("custom:attr.lower", &["X", "B"]),
                        all_of("Custom:Attr.Spell", &["a", "b"]),
                        // `[q, Q]` is one value, compared ignoring case (§3.3.2).
                        all_of("custom:attr.dup", &["q", "p"]),
                        // A source's one-value anyOf comes before its allOf in B.
                        all_of("custom:attr.both", &["q", "r", "z"]),
                        // anyOf [X, y] has x, ignoring case, so allOf [x] implies it.
                        all_of("custom:attr.implied", &["x"]),
                    ],
                )],
            ),
        ),
        (
            // Item 2.2 keeps "each anyOf" with no value of B, including one
            // equal to, or a superset of, another.
            "equal and superset anyOfs are each kept",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n\
                     - name: E1\n  {VARS}\n  hostRequirements:\n    attributes: [{{name: custom:attr.f, anyOf: [a, b, c]}}]\n\
                     - name: E2\n  {VARS}\n  hostRequirements:\n    attributes: [{{name: custom:attr.f, anyOf: [A, B]}}]\n\
                     - name: E3\n  {VARS}\n  hostRequirements:\n    attributes: [{{name: custom:attr.f, anyOf: [a, b]}}]\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    attributes: [{{name: custom:attr.f, anyOf: [a, b]}}]\n"
                )),
                vec![reqs(
                    vec![],
                    vec![
                        any_of("custom:attr.f", &["a", "b"]),
                        any_of("custom:attr.f", &["a", "b", "c"]),
                        any_of("custom:attr.f", &["A", "B"]),
                        any_of("custom:attr.f", &["a", "b"]),
                    ],
                )],
            ),
        ),
        (
            // Item 2.2 (JB-119): a host may have both values, so anyOf [a]
            // and anyOf [b] are allOf [a, b], not a conflict.
            "disjoint one-value anyOfs on a custom attribute",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    \
                     attributes: [{{name: custom:attr.f, anyOf: [b]}}]\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    \
                     attributes: [{{name: custom:attr.f, anyOf: [a]}}]\n"
                )),
                vec![reqs(vec![], vec![all_of("custom:attr.f", &["a", "b"])])],
            ),
        ),
        (
            // Nor are anyOfs of two or more values with no value in common:
            // each is kept, in source order.
            "disjoint anyOfs from the Step and a Job Environment",
            combines(
                &disjoint,
                vec![reqs(
                    vec![],
                    vec![
                        any_of("custom:attr.f", &["c", "d"]),
                        any_of("custom:attr.f", &["a", "b"]),
                    ],
                )],
            ),
        ),
        (
            // A single-valued attribute only one source names is kept as
            // written, both lists in one entry, like any other.
            "single-valued attribute of one source",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    \
                     amounts: [{{name: amount.custom, min: 1}}]\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    \
                     attributes: [{{name: attr.worker.os.family, anyOf: [linux, macos], allOf: [linux]}}]\n"
                )),
                vec![reqs(
                    vec![amount("amount.custom", Some(1.0), None)],
                    vec![AttributeRequirement {
                        name: "attr.worker.os.family".to_string(),
                        any_of: Some(vec!["linux".to_string(), "macos".to_string()]),
                        all_of: Some(vec!["linux".to_string()]),
                    }],
                )],
            ),
        ),
        (
            // Item 2.1: a host has one os.family and one cpu.arch, so the
            // combination is one anyOf of the values every anyOf and allOf
            // allows, in first-appearance order, even when it is one value.
            "single-valued attributes to the values in every list",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    attributes:\n    \
                     - {{name: attr.worker.os.family, anyOf: [macos, linux, windows]}}\n    \
                     - {{name: ATTR.WORKER.CPU.ARCH, anyOf: [arm64, x86_64]}}\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    attributes:\n    \
                     - {{name: attr.worker.OS.family, anyOf: [Windows, Linux]}}\n    \
                     - {{name: attr.worker.cpu.arch, allOf: [x86_64]}}\n\
                     - name: B\n  {RUN}\n"
                )),
                vec![
                    reqs(
                        vec![],
                        vec![
                            // The first appearance's order and spelling, not sorted.
                            any_of("attr.worker.OS.family", &["Windows", "Linux"]),
                            any_of("attr.worker.cpu.arch", &["x86_64"]),
                        ],
                    ),
                    // B has E's only, so they are kept as written.
                    reqs(
                        vec![],
                        vec![
                            any_of("attr.worker.os.family", &["macos", "linux", "windows"]),
                            any_of("ATTR.WORKER.CPU.ARCH", &["arm64", "x86_64"]),
                        ],
                    ),
                ],
            ),
        ),
        (
            "a single-valued attribute's values keep their first appearance",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    \
                     attributes: [{{name: attr.worker.os.family, anyOf: [Linux]}}]\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    \
                     attributes: [{{name: attr.worker.os.family, anyOf: [linux, windows], allOf: [LINUX]}}]\n"
                )),
                vec![reqs(vec![], vec![any_of("attr.worker.os.family", &["linux"])])],
            ),
        ),
        (
            // Item 2.2: on a custom attribute, not a conflict.
            "a custom attribute's allOf and an anyOf without its value",
            combines(
                &linux_and_windows_or_macos("custom:attr.os"),
                vec![reqs(
                    vec![],
                    vec![
                        all_of("custom:attr.os", &["linux"]),
                        any_of("custom:attr.os", &["windows", "macos"]),
                    ],
                )],
            ),
        ),
    ]);
}

#[test]
fn the_combination_does_not_depend_on_the_order_of_the_sources() {
    // §3.3.3: "Each form depends only on the set of requirements". JB-120's
    // custom attribute: allOf [a, x] and anyOf [b, c] in every order.
    let expected = vec![
        (false, vec!["a".to_string(), "x".to_string()]),
        (true, vec!["b".to_string(), "c".to_string()]),
    ];
    for order in orders(["anyOf: [a]", "anyOf: [b, c]", "allOf: [x]"]) {
        let job = job(&three_sources("custom:attr.f", order));
        assert_eq!(
            as_sets(&job.steps[0].host_requirements),
            expected,
            "{order:?}"
        );
    }
    // Item 2.1: the values in every list, in every order.
    for order in orders([
        "anyOf: [linux, windows]",
        "anyOf: [windows, macos]",
        "allOf: [windows]",
    ]) {
        let job = job(&three_sources("attr.worker.os.family", order));
        assert_eq!(
            job.steps[0].host_requirements,
            reqs(vec![], vec![any_of("attr.worker.os.family", &["windows"])]),
            "{order:?}"
        );
    }
    // A conflict is a conflict in every order, naming every source.
    for order in orders([
        "anyOf: [linux, windows]",
        "anyOf: [windows, macos]",
        "allOf: [macos]",
    ]) {
        create_err(
            &three_sources("attr.worker.os.family", order),
            &[],
            &[&attribute_conflict(
                "steps[0]",
                "A",
                "attr.worker.os.family",
                THREE_SOURCES,
            )],
        );
    }
}

/// §3.3.3: only the Environments a Step enters contribute to its
/// requirements.
#[test]
fn which_environments_contribute() {
    combine_table(&[
        (
            // B does not request E, so E contributes nothing and there is
            // no conflict.
            "a requested ON_REQUEST entry, not an unrequested one",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n\
                     - name: E\n  activation: ON_REQUEST\n  {VARS}\n  hostRequirements:\n    \
                     amounts: [{{name: amount.Custom, min: 2}}]\n\
                     steps:\n\
                     - name: A\n  {RUN}\n  dependencies: [{{environment: E}}]\n\
                     - name: B\n  {RUN}\n  hostRequirements:\n    amounts: [{{name: amount.custom, max: 1}}]\n"
                )),
                vec![
                    reqs(vec![amount("amount.Custom", Some(2.0), None)], vec![]),
                    reqs(vec![amount("amount.custom", None, Some(1.0))], vec![]),
                ],
            ),
        ),
        (
            "a disabled entry contributes nothing",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n\
                     - name: E\n  activation: ON_REQUEST\n  {VARS}\n  hostRequirements:\n    \
                     attributes: [{{name: custom:attr.f, anyOf: [b]}}]\n\
                     steps:\n- name: A\n  {RUN}\n  dependencies: [{{environment: E, enableIf: \"'X' in Job.EnvNames\"}}]\n  \
                     hostRequirements:\n    attributes: [{{name: custom:attr.f, anyOf: [a]}}]\n"
                )),
                vec![reqs(vec![], vec![any_of("custom:attr.f", &["a"])])],
            ),
        ),
        (
            "an unresolved optional external entry contributes nothing",
            combines(
                &jt(&format!(
                    "steps:\n- name: A\n  {RUN}\n  dependencies: [{{environment: Missing, required: false}}]\n  \
                     hostRequirements:\n    amounts: [{{name: amount.custom, max: 1}}]\n"
                )),
                vec![reqs(vec![amount("amount.custom", None, Some(1.0))], vec![])],
            ),
        ),
    ]);
}

// ── §3.3.3: conflicts ────────────────────────────────────────────────

/// §3.3.3: a conflict names the Step, every source that takes part (an
/// attachment by its label, a long list capped) and the capability.
#[test]
fn conflict_messages() {
    let ten_envs: String = (0..10)
        .map(|i| {
            let value = if i == 0 { "linux" } else { "windows" };
            format!(
                "- name: E{i}\n  {VARS}\n  hostRequirements:\n    \
                 attributes: [{{name: attr.worker.os.family, anyOf: [{value}]}}]\n"
            )
        })
        .collect();
    let first_eight: Vec<String> = (0..8)
        .map(|i| format!("jobEnvironments[{i}] -> hostRequirements (Environment 'E{i}')"))
        .collect();
    reject_table(&[
        (
            "amount: the Step, the sources and the capability",
            rejected(
                &jt(&format!(
                    "jobEnvironments:\n\
                     - name: E1\n  {VARS}\n  hostRequirements:\n    amounts: [{{name: amount.custom, min: 4}}]\n\
                     - name: E2\n  {VARS}\n  hostRequirements:\n    amounts: [{{name: Amount.Custom, max: 2}}]\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    amounts: [{{name: amount.custom, min: 1, max: 3}}]\n"
                )),
                &[&amount_conflict(
                    "steps[0]",
                    "A",
                    "amount.custom",
                    "jobEnvironments[0] -> hostRequirements (Environment 'E1') requires min 4, \
                     and jobEnvironments[1] -> hostRequirements (Environment 'E2') requires max 2",
                )],
            ),
        ),
        (
            // A: linux, windows / windows, macos / macos have no common
            // value. B's requirements are E1's and E2's only: macos.
            "single-valued: every source that requires the attribute",
            rejected(
                &jt(&format!(
                    "jobEnvironments:\n\
                     - name: E1\n  {VARS}\n  hostRequirements:\n    attributes: [{{name: attr.worker.os.family, anyOf: [windows, macos]}}]\n\
                     - name: E2\n  {VARS}\n  hostRequirements:\n    attributes: [{{name: attr.worker.os.family, anyOf: [macos]}}]\n\
                     steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    attributes: [{{name: attr.worker.os.family, anyOf: [linux, windows]}}]\n\
                     - name: B\n  {RUN}\n"
                )),
                &[&attribute_conflict(
                    "steps[0]",
                    "A",
                    "attr.worker.os.family",
                    THREE_SOURCES,
                )],
            ),
        ),
        (
            // Every source that names the attribute is listed, capped as
            // the other job-creation lists are (512 characters, then "and N
            // more"), so the message stays bounded however many sources
            // conflict.
            "item 2.1: the list of sources is capped",
            rejected(
                &jt(&format!(
                    "jobEnvironments:\n{ten_envs}steps:\n- name: A\n  {RUN}\n"
                )),
                &[&attribute_conflict(
                    "steps[0]",
                    "A",
                    "attr.worker.os.family",
                    &format!("{}, and 2 more", first_eight.join(", ")),
                )],
            ),
        ),
        (
            // The first source with the least max, and the first with the
            // greatest min.
            "a tie names the first source",
            rejected(
                &jt(&format!(
                    "jobEnvironments:\n\
                     - name: E1\n  {VARS}\n  hostRequirements:\n    amounts: [{{name: amount.custom, max: 4}}]\n\
                     - name: E2\n  {VARS}\n  hostRequirements:\n    amounts: [{{name: amount.custom, max: 4}}]\n\
                     - name: E3\n  {VARS}\n  hostRequirements:\n    amounts: [{{name: amount.custom, min: 8}}]\n\
                     - name: E4\n  {VARS}\n  hostRequirements:\n    amounts: [{{name: amount.custom, min: 8}}]\n\
                     steps:\n- name: A\n  {RUN}\n"
                )),
                &[&amount_conflict(
                    "steps[0]",
                    "A",
                    "amount.custom",
                    "jobEnvironments[2] -> hostRequirements (Environment 'E3') requires min 8, and \
                     jobEnvironments[0] -> hostRequirements (Environment 'E1') requires max 4",
                )],
            ),
        ),
        (
            // §3.3.3 item 2.1 (JB-121): allOf [linux] and anyOf [windows,
            // macos] have no common value.
            "a single-valued allOf and an anyOf without its value",
            rejected(
                &linux_and_windows_or_macos("attr.worker.os.family"),
                &[&attribute_conflict(
                    "steps[0]",
                    "A",
                    "attr.worker.os.family",
                    "steps[0] -> hostRequirements and jobEnvironments[0] -> hostRequirements \
                     (Environment 'E')",
                )],
            ),
        ),
    ]);
}

// ── §7.4.1 step 8: resolution for each Step that enters the Environment ───

/// §7.4.1 step 8: each Environment's requirements resolve with the values
/// of each Step that enters it: its own document's parameters and Job
/// names, and each Step's effective values, by their text and type.
#[test]
fn requirements_resolve_with_each_steps_values() {
    let je_n = |name: &str, n: &str, cap: &str| {
        format!(
            "- name: {name}\n  {VARS}\n  envParameterDefinitions:\n  - {{name: N, type: INT, default: {n}}}\n  \
             hostRequirements:\n    amounts: [{{name: amount.custom.{cap}, min: \"{{{{Env.Param.N}}}}\"}}]\n"
        )
    };
    combine_table(&[
        (
            "each Step's effective values",
            combines(
                &per_step_template(false),
                vec![
                    reqs(vec![], vec![any_of("attr.worker.os.family", &["windows"])]),
                    reqs(vec![], vec![any_of("attr.worker.os.family", &["linux"])]),
                ],
            ),
        ),
        (
            "Job Parameters and raw Environment parameters",
            combines(
                &jt(&format!(
                    "parameterDefinitions:\n- {{name: N, type: STRING, default: n}}\n- {{name: Dir, type: PATH, default: d}}\n\
                     jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  - {{name: P, type: STRING, default: p}}\n  \
                     hostRequirements:\n    attributes:\n    - name: custom:attr.x\n      anyOf:\n      \
                     - \"{{{{Param.N}}}}\"\n      - \"r{{{{RawParam.N}}}}\"\n      \
                     - \"{{{{ 'dir' if len(RawParam.Dir) > 0 else 'none' }}}}\"\n      - \"{{{{Env.RawParam.P}}}}\"\n\
                     steps:\n- name: A\n  {RUN}\n"
                )),
                vec![reqs(
                    vec![],
                    vec![
                        any_of("custom:attr.x", &["n", "rn", "dir", "p"]),
                    ],
                )],
            ),
        ),
        (
            // FLOAT 1.0 and 1.00 are different values (§3.2.2: a FLOAT
            // keeps its text), and an expression can read that text, so
            // each Step's requirements come from its own.
            "FLOAT values in different text resolve separately",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  - {{name: F, type: FLOAT, default: 2}}\n  \
                     hostRequirements:\n    attributes: [{{name: custom:attr.f, anyOf: [\"{{{{ 'v' + string(Env.Param.F).replace('.', '_') }}}}\"]}}]\n\
                     steps:\n\
                     - name: A\n  {RUN}\n  dependencies: [{{environment: E, parameters: {{F: \"1.0\"}}}}]\n\
                     - name: B\n  {RUN}\n  dependencies: [{{environment: E, parameters: {{F: \"1.00\"}}}}]\n"
                )),
                vec![
                    reqs(vec![], vec![any_of("custom:attr.f", &["v1_0"])]),
                    reqs(vec![], vec![any_of("custom:attr.f", &["v1_00"])]),
                ],
            ),
        ),
        (
            "a Job Environment reads Job.Name and Job.EnvNames",
            combines(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    \
                     attributes: [{{name: custom:attr.n, anyOf: [\"{{{{Job.Name}}}}\", \"{{{{Job.EnvNames[0]}}}}\"]}}]\n\
                     steps:\n- name: A\n  {RUN}\n"
                )),
                vec![reqs(vec![], vec![any_of("custom:attr.n", &["J", "E"])])],
            ),
        ),
        (
            "two Job Environments each read their own values",
            combines(
                &jt_with(
                    "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
                    &format!(
                        "jobEnvironments:\n{}{}steps:\n- name: A\n  {RUN}\n",
                        je_n("E1", "2", "a"),
                        je_n("E2", "7", "b")
                    ),
                ),
                vec![reqs(
                    vec![
                        amount("amount.custom.a", Some(2.0), None),
                        amount("amount.custom.b", Some(7.0), None),
                    ],
                    vec![],
                )],
            ),
        ),
        (
            // Env.Param and Env.RawParam of an INT are both `int`: `- 1`
            // would be a type error on a string.
            "an Environment parameter has its definition's type",
            combines(
                &jt_with(
                    "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
                    &format!(
                        "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  - {{name: N, type: INT, default: 3}}\n  \
                         hostRequirements:\n    amounts:\n    - {{name: amount.custom.a, min: \"{{{{ Env.Param.N - 1 }}}}\"}}\n    \
                         - {{name: amount.custom.b, min: \"{{{{ Env.RawParam.N - 2 }}}}\"}}\n\
                         steps:\n- name: A\n  {RUN}\n"
                    ),
                ),
                vec![reqs(
                    vec![
                        amount("amount.custom.a", Some(2.0), None),
                        amount("amount.custom.b", Some(1.0), None),
                    ],
                    vec![],
                )],
            ),
        ),
        (
            "a resolved min equal to its own max",
            combines(
                &min_from_n_max_2(2),
                vec![reqs(vec![amount("amount.custom", Some(2.0), Some(2.0))], vec![])],
            ),
        ),
    ]);
}

/// §7.4.1 step 8 and §3.3: the errors resolving an Environment's
/// requirements reveals, reported at the Environment's field for the Steps
/// that resolve them, an attachment named by its label, and only those.
#[test]
fn resolved_requirements_are_checked() {
    let lists = |defs: &str, attr: &str| {
        jt(&format!(
            "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  - {defs}\n  \
             hostRequirements:\n    attributes: [{attr}]\n\
             steps:\n- name: A\n  {RUN}\n"
        ))
    };
    let fifty_one: Vec<String> = (0..51).map(|i| format!("v{i}")).collect();
    let bad_name = |hr: &str| {
        jt(&format!(
            "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  - {{name: N, type: STRING, default: \"bad name!\"}}\n  \
             hostRequirements:\n{hr}\
             steps:\n- name: A\n  {RUN}\n"
        ))
    };
    let mut steps = String::new();
    for i in 0..60 {
        steps.push_str(&format!(
            "- name: S{i}\n  {RUN}\n  dependencies: [{{environment: E, parameters: {{N: -1}}}}]\n"
        ));
    }
    let names: Vec<String> = (0..50).map(|i| format!("'S{i}'")).collect();
    reject_table(&[
        (
            "a conflict only resolution reveals, for each Step",
            rejected(
                &per_step_template(true),
                &[
                    &attribute_conflict(
                        "steps[1]",
                        "B",
                        "attr.worker.os.family",
                        "steps[1] -> hostRequirements and jobEnvironments[0] -> hostRequirements \
                         (Environment 'E')",
                    ),
                    &attribute_conflict(
                        "steps[2]",
                        "C",
                        "attr.worker.os.family",
                        "steps[2] -> hostRequirements and jobEnvironments[0] -> hostRequirements \
                         (Environment 'E')",
                    ),
                ],
            ),
        ),
        (
            "resolved attribute names are unique",
            rejected(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  - {{name: S, type: STRING, default: x}}\n  \
                     hostRequirements:\n    attributes:\n    - {{name: \"custom:attr.{{{{Env.Param.S}}}}\", anyOf: [a]}}\n    \
                     - {{name: custom:attr.X, anyOf: [b]}}\n\
                     steps:\n- name: A\n  {RUN}\n"
                )),
                &["jobEnvironments[0] -> hostRequirements -> attributes[1]:\n\tduplicate attribute name 'custom:attr.X'. Resolved for Step 'A'."],
            ),
        ),
        (
            "resolved amount names are unique",
            rejected(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  - {{name: S, type: STRING, default: x}}\n  \
                     hostRequirements:\n    amounts:\n    - {{name: \"amount.custom.{{{{Env.Param.S}}}}\", min: 1}}\n    \
                     - {{name: amount.custom.X, min: 2}}\n\
                     steps:\n- name: A\n  {RUN}\n"
                )),
                &["jobEnvironments[0] -> hostRequirements -> amounts[1]:\n\tduplicate amount name 'amount.custom.X'. Resolved for Step 'A'."],
            ),
        ),
        (
            // Only the first violation is reported.
            "resolved amount name pattern",
            rejected(
                &bad_name(
                    "    amounts: [{name: \"amount.custom.{{Env.Param.N}}\", min: 1}]\n    \
                     attributes: [{name: \"attr.custom.{{Env.Param.N}}\", anyOf: [a]}]\n",
                ),
                &["jobEnvironments[0] -> hostRequirements -> amounts[0]:\n\tname 'amount.custom.bad name!' does not match capability name pattern. Resolved for Step 'A'."],
            ),
        ),
        (
            "resolved attribute name pattern",
            rejected(
                &bad_name("    attributes: [{name: \"attr.custom.{{Env.Param.N}}\", anyOf: [a]}]\n"),
                &["jobEnvironments[0] -> hostRequirements -> attributes[0]:\n\tname 'attr.custom.bad name!' does not match capability name pattern. Resolved for Step 'A'."],
            ),
        ),
        (
            "resolved list: a single-valued allOf of more than one",
            rejected(
                &lists(
                    "{name: L, type: \"LIST[STRING]\", default: [linux, windows]}",
                    "{name: attr.worker.os.family, allOf: [\"{{Env.Param.L}}\"]}",
                ),
                &["jobEnvironments[0] -> hostRequirements -> attributes[0] -> allOf:\n\tsingle-valued attribute cannot have more than 1 element after resolution. Resolved for Step 'A'."],
            ),
        ),
        (
            "resolved list: more than 50 values",
            rejected(
                &lists(
                    &format!(
                        "{{name: L, type: \"LIST[STRING]\", default: [{}]}}",
                        fifty_one.join(", ")
                    ),
                    "{name: custom:attr.e, anyOf: [\"{{Env.Param.L}}\"]}",
                ),
                &["jobEnvironments[0] -> hostRequirements -> attributes[0] -> anyOf:\n\tattribute 'custom:attr.e' of Environment 'E' has more than 50 anyOf values after resolution, exceeding the maximum of 50 (Template Schemas §3.3.2). Resolved for Step 'A'."],
            ),
        ),
        (
            "resolved list: empty",
            rejected(
                &lists(
                    "{name: L, type: \"LIST[STRING]\", default: [x]}",
                    "{name: custom:attr.e, anyOf: [\"{{ Env.Param.L[1:] }}\"]}",
                ),
                &["jobEnvironments[0] -> hostRequirements -> attributes[0] -> anyOf:\n\tattribute 'custom:attr.e' of Environment 'E' has no anyOf values after resolution. An empty list is not allowed (Template Schemas §3.3.2); to have no requirement, write the field as one expression that resolves to null. Resolved for Step 'A'."],
            ),
        ),
        (
            "the Steps a resolution error names are capped",
            rejected(
                &jt_with(
                    "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
                    &format!(
                        "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  - {{name: N, type: INT, default: 1}}\n  \
                         hostRequirements:\n    amounts: [{{name: amount.custom, min: \"{{{{Env.Param.N}}}}\"}}]\nsteps:\n{steps}"
                    ),
                ),
                &[&format!(
                    "jobEnvironments[0] -> hostRequirements -> amounts[0] -> min:\n\tmust be non-negative. Resolved for Steps {}, and 10 more.",
                    names.join(", ")
                )],
            ),
        ),
        (
            "a resolved min above its own max",
            rejected(
                &min_from_n_max_2(5),
                &["jobEnvironments[0] -> hostRequirements -> amounts[0]:\n\tmin (5) > max (2). Resolved for Step 'A'."],
            ),
        ),
    ]);
}

#[test]
fn list_limits_apply_to_each_source_and_not_to_the_combined_set() {
    // Each source has 20 amounts and 21 attributes (41, within 50); the
    // combined set has 40 and 41. One allOf of 30 values from each source
    // unites to 60.
    let source = |prefix: &str, all_of: &str| {
        let amounts: Vec<String> = (0..20)
            .map(|i| format!("{{name: amount.{prefix}.a{i}, min: 1}}"))
            .collect();
        let mut attributes: Vec<String> = (0..20)
            .map(|i| format!("{{name: custom:attr.{prefix}.a{i}, anyOf: [v]}}"))
            .collect();
        attributes.push(format!("{{name: custom:attr.shared, allOf: [{all_of}]}}"));
        format!(
            "hostRequirements:\n    amounts: [{}]\n    attributes: [{}]",
            amounts.join(", "),
            attributes.join(", ")
        )
    };
    let values = |prefix: &str| (0..30).map(|i| format!("{prefix}{i}")).collect::<Vec<_>>();
    let job = job(&jt(&format!(
        "jobEnvironments:\n- name: E\n  {VARS}\n  {}\nsteps:\n- name: A\n  {RUN}\n  {}\n",
        source("fromenv", &values("e").join(", ")),
        source("fromstep", &values("s").join(", "))
    )));
    let hr = job.steps[0].host_requirements.as_ref().unwrap();
    assert_eq!(hr.amounts.as_ref().unwrap().len(), 40);
    let attributes = hr.attributes.as_ref().unwrap();
    assert_eq!(attributes.len(), 41);
    let shared = attributes
        .iter()
        .find(|a| a.name == "custom:attr.shared")
        .unwrap();
    let mut expected = values("s");
    expected.extend(values("e"));
    assert_eq!(shared.all_of.as_ref(), Some(&expected));
}

#[test]
fn an_environments_resolved_amount_needs_a_positive_max_or_is_discarded() {
    let template = |field: &str| {
        jt_with(
            "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
            &format!(
                "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  - {{name: M, type: INT, default: 0}}\n  \
                 hostRequirements:\n    amounts: [{{name: amount.custom, {field}}}]\n\
                 steps:\n- name: A\n  {RUN}\n"
            ),
        )
    };
    create_err(
        &template("max: \"{{Env.Param.M}}\""),
        &[],
        &["jobEnvironments[0] -> hostRequirements -> amounts[0] -> max:\n\tmust be positive. Resolved for Step 'A'."],
    );
    // An amount with no bound left is discarded, not an error (§3.3), and
    // the Environment then adds no requirements.
    let job = create_ok(
        &template("min: \"{{None if Env.Param.M == 0 else Env.Param.M}}\""),
        &[],
    );
    assert_eq!(job.steps[0].host_requirements, None);
    assert_eq!(
        job.steps[0].discarded_host_requirements,
        [discarded(
            Some("E"),
            HostRequirementKind::Amount,
            "amount.custom"
        )]
    );
}

/// An Environment's `hostRequirements` resolve under the caller's
/// expression budgets (§7.4.1 step 8), as its other fields do.
#[test]
fn an_environments_host_requirements_resolve_under_the_caller_limits() {
    let s = submission(
        &jt(&format!(
            "parameterDefinitions: [{{name: N, type: INT, default: 1000}}]\n\
             jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    attributes: \
             [{{name: custom:attr.x, anyOf: [\"v{{{{sum([1] * Param.N)}}}}\"]}}]\n\
             steps:\n- name: S\n  {RUN}\n"
        )),
        &[],
    );
    let limits = openjd_model::CallerLimits {
        max_eval_operations: Some(50),
        ..Default::default()
    };
    let err = s
        .create_with(&template_ctx(&s.jt).with_caller_limits(limits))
        .unwrap_err();
    assert_errors(
        &err.to_string(),
        "JobTemplate",
        &[&at(
            "jobEnvironments[0] -> hostRequirements -> attributes[0] -> anyOf",
            "Format string error: Expression operation count (1003) exceeded limit (50). Resolved \
             for Step 'S'.\n  sum([1] * Param.N)\n      ~~~~^~~~~~~~~",
        )],
    );
}

// ── §3.3.3: conflicts ────────────────────────────────────────────────

/// A Step's discarded requirements are part of its JSON, as
/// `discardedHostRequirements`, which a Step with none leaves out.
#[test]
fn discarded_requirements_survive_a_json_round_trip() {
    let job = create_ok(
        &jt_with(
            "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
            &format!(
                "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    \
                 amounts: [{{name: amount.custom, min: \"{{{{ None }}}}\"}}]\n\
                 steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    \
                 attributes: [{{name: custom:attr.a, anyOf: \"{{{{ None }}}}\"}}]\n\
                 - name: B\n  {RUN}\n  dependencies: [{{environment: E, enableIf: false}}]\n"
            ),
        ),
        &[],
    );
    let json = serde_json::to_value(&job).unwrap();
    assert_eq!(
        json["steps"][0]["discardedHostRequirements"],
        serde_json::json!([
            {"kind": "ATTRIBUTE", "name": "custom:attr.a"},
            {"environment": {"document": {"kind": "JobTemplate"}, "environment": "E"},
             "kind": "AMOUNT", "name": "amount.custom"},
        ])
    );
    assert!(json["steps"][1].get("discardedHostRequirements").is_none());
    for (step, step_json) in job.steps.iter().zip(json["steps"].as_array().unwrap()) {
        let round_tripped: openjd_model::job::Step =
            serde_json::from_value(step_json.clone()).unwrap();
        assert_eq!(&round_tripped, step);
    }
}

/// Without `ENV_PARAMS` an Environment has no `hostRequirements` (§4), so
/// one that a template edited in code carries is not read: it is not
/// combined, so it does not conflict with the Step's own, which it keeps.
#[test]
fn without_env_params_an_environments_host_requirements_are_not_read() {
    let mut jt = crate::env_params_common::job_ok(&jt(&format!(
        "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    \
         amounts: [{{name: amount.other, min: 4}}]\n\
         steps:\n- name: A\n  {RUN}\n  hostRequirements:\n    \
         amounts: [{{name: amount.other, max: 2}}]\n"
    )));
    jt.extensions
        .as_mut()
        .unwrap()
        .retain(|x| x.as_str() != "ENV_PARAMS");
    let job = crate::env_params_common::Submission::of(jt, &[])
        .create()
        .unwrap_or_else(|e| panic!("job creation failed:\n{e}"));
    assert_eq!(
        job.steps[0].host_requirements,
        reqs(vec![amount("amount.other", None, Some(2.0))], vec![])
    );
    assert!(job.steps[0].discarded_host_requirements.is_empty());
}

/// An Environment's requirements that fail to resolve for some Steps, by
/// their values, are reported for those Steps alone, and the other Steps
/// get their combined set; a Step that is stopped resolves nothing, so an
/// Environment only stopped Steps enter is checked once for the Job.
#[test]
fn requirements_that_fail_for_some_steps_are_reported_for_those() {
    let jt_src = jt(&format!(
        "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  \
         - {{name: I, type: INT, default: 0}}\n  hostRequirements:\n    \
         attributes: [{{name: custom:attr.f, anyOf: [\"{{{{ ['a', 'b'][Env.Param.I] }}}}\"]}}]\n\
         steps:\n\
         - name: A\n  {RUN}\n  dependencies: [{{environment: E, parameters: {{I: 5}}}}]\n\
         - name: B\n  {RUN}\n  dependencies: [{{environment: E, parameters: {{I: 1}}}}]\n\
         - name: C\n  {RUN}\n"
    ));
    create_err(
        &jt_src,
        &[],
        &[
            "jobEnvironments[0] -> hostRequirements -> attributes[0] -> anyOf:\n\tFormat string \
           error: Index 5 out of bounds for list of length 2. Resolved for Step 'A'.",
        ],
    );
    let fixed = jt_src.replace("parameters: {I: 5}", "parameters: {I: 0}");
    let job = job(&fixed);
    assert_eq!(
        [0, 1, 2].map(|s| job.steps[s].host_requirements.clone()),
        [
            reqs(vec![], vec![any_of("custom:attr.f", &["a"])]),
            reqs(vec![], vec![any_of("custom:attr.f", &["b"])]),
            reqs(vec![], vec![any_of("custom:attr.f", &["a"])]),
        ]
    );
    // The only Step that enters E is stopped by a missing entry, so E's
    // requirements are checked for the Job, where `I` is unresolved and
    // only an error that holds whatever it is is reported.
    let stopped = jt(&format!(
        "parameterDefinitions: [{{name: J, type: INT, default: 5}}]\n\
         jobEnvironments:\n- name: E\n  activation: ON_REQUEST\n  {VARS}\n  envParameterDefinitions:\n  \
         - {{name: I, type: INT, default: 0}}\n  hostRequirements:\n    \
         attributes: [{{name: custom:attr.f, anyOf: [\"{{{{ ['a'][Env.Param.I] }}}}\", \
         \"{{{{ ['a'][Param.J] }}}}\"]}}]\n\
         steps:\n- name: A\n  {RUN}\n  dependencies: [{{environment: E}}, {{environment: Missing}}]\n"
    ));
    let err = create_err_message(&stopped);
    assert!(
        err.contains("steps[0] -> dependencies[1] -> environment:"),
        "{err}"
    );
    assert!(
        err.contains(
            "jobEnvironments[0] -> hostRequirements -> attributes[0] -> anyOf[1]:\n\tFormat \
             string error: Index 5 out of bounds for list of length 1. Resolved once for the Job"
        ),
        "{err}"
    );
    assert!(!err.contains("anyOf[0]"), "{err}");
}

/// The message of job creation's error for `jt_src`.
fn create_err_message(jt_src: &str) -> String {
    crate::env_params_common::create(jt_src, &[])
        .expect_err("expected job creation to fail")
        .to_string()
}

/// Each field of an Environment's requirements that reads `Job.EnvNames`
/// resolves it, whichever field it is: a name, a bound, a list item, or an
/// `anyOf` or `allOf` written as one expression.
#[test]
fn every_field_that_reads_job_env_names_resolves_it() {
    let jt_with_hr = |hr: &str| {
        jt_with(
            "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
            &format!(
                "jobEnvironments:\n- name: E\n  {VARS}\n  hostRequirements:\n    {hr}\n\
                 - name: Another\n  {VARS}\n\
                 steps:\n- name: A\n  {RUN}\n"
            ),
        )
    };
    let n = "len(Job.EnvNames)";
    let rows: Vec<(&str, (String, Option<HostRequirements>))> = vec![
        (
            "an amount's name",
            (
                jt_with_hr(&format!(
                    "amounts: [{{name: \"amount.custom.n{{{{{n}}}}}\", min: 1}}]"
                )),
                reqs(vec![amount("amount.custom.n2", Some(1.0), None)], vec![]),
            ),
        ),
        (
            "an amount's min",
            (
                jt_with_hr(&format!(
                    "amounts: [{{name: amount.custom, min: \"{{{{{n}}}}}\"}}]"
                )),
                reqs(vec![amount("amount.custom", Some(2.0), None)], vec![]),
            ),
        ),
        (
            "an amount's max",
            (
                jt_with_hr(&format!(
                    "amounts: [{{name: amount.custom, max: \"{{{{{n}}}}}\"}}]"
                )),
                reqs(vec![amount("amount.custom", None, Some(2.0))], vec![]),
            ),
        ),
        (
            "an attribute's name",
            (
                jt_with_hr(&format!(
                    "attributes: [{{name: \"custom:attr.n{{{{{n}}}}}\", anyOf: [x]}}]"
                )),
                reqs(vec![], vec![any_of("custom:attr.n2", &["x"])]),
            ),
        ),
        (
            "an allOf written as one expression",
            (
                jt_with_hr("attributes: [{name: custom:attr.n, allOf: \"{{Job.EnvNames}}\"}]"),
                reqs(vec![], vec![all_of("custom:attr.n", &["E", "Another"])]),
            ),
        ),
    ];
    table(&rows, |(jt_src, expected)| {
        assert_eq!(&job(jt_src).steps[0].host_requirements, expected);
    });
}

/// An Environment's requirements read each of its parameters, not only
/// the first, in the Step's effective values.
#[test]
fn requirements_read_every_parameter_of_their_environment() {
    let job = job(&jt(&format!(
        "jobEnvironments:\n- name: E\n  {VARS}\n  envParameterDefinitions:\n  \
         - {{name: M, type: STRING}}\n  - {{name: N, type: STRING}}\n  hostRequirements:\n    \
         attributes: [{{name: custom:attr.f, anyOf: [\"{{{{Env.Param.M}}}}\", \"{{{{Env.Param.N}}}}\"]}}]\n\
         steps:\n- name: S\n  {RUN}\n  dependencies: [{{environment: E, parameters: {{M: m, N: n}}}}]\n"
    )));
    assert_eq!(
        job.steps[0].host_requirements,
        reqs(vec![], vec![any_of("custom:attr.f", &["m", "n"])])
    );
}
