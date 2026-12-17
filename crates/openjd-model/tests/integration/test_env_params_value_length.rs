// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: a STRING or PATH effective value, and each element of a
//! LIST[STRING] or LIST[PATH] one, is at most 1024 characters (Template
//! Schemas §4.5 item 5). The limit is one of the parameter's constraints, so
//! a literal is checked at template validation, and a resolved value when
//! the Job is created.

use crate::env_params_common::{
    check_attached_err_same_as_create, create_err, create_ok, doc_expect, env, table, HEAD,
};

/// A Job Template whose Job Environment `E` has the parameter `V` of type
/// `ty` and `enableIf: "true"`, and whose Step A supplies `value` (YAML)
/// for it. The Job Parameter `Half` defaults to 600 `y`s.
fn template(ty: &str, value: &str) -> String {
    let half = "y".repeat(600);
    format!(
        "{HEAD}parameterDefinitions:\n  - {{name: Half, type: STRING, default: \"{half}\"}}\n  \
         - {{name: F, type: BOOL, default: false}}\n\
         jobEnvironments:\n  - name: E\n    enableIf: \"true\"\n    \
         envParameterDefinitions:\n      - {{name: V, type: \"{ty}\"}}\n    \
         script:\n      actions:\n        onEnter: {{command: echo, args: [ENTER, E]}}\n\
         steps:\n  - name: A\n    dependencies:\n      - environment: E\n        \
         parameters:\n          V: {value}\n    script:\n      actions:\n        \
         onRun: {{command: echo, args: [TASK, A]}}\n"
    )
}

fn value_err(path: &str, n: usize) -> String {
    format!(
        "{path}:\n\tParameter 'V': value has {n} characters, more than the 1024 an Environment \
         parameter value may have (Template Schemas §4.5 item 5)"
    )
}

fn item_err(path: &str, i: usize, n: usize) -> String {
    format!(
        "{path}:\n\tParameter 'V': item[{i}] has {n} characters, more than the 1024 an element \
         of an Environment parameter value may have (Template Schemas §4.5 item 5)"
    )
}

const ENTRY: &str = "steps[0] -> dependencies[0] -> parameters -> V";

/// §4.5 item 5 at template validation: a literal STRING or PATH value and
/// each element of a LIST[STRING] or LIST[PATH] literal, at an entry or as
/// a `default`, is at most 1024 characters, counted as characters. INT and
/// RANGE_EXPR values are not under this limit. A row with no expected
/// errors decodes.
#[test]
fn a_literal_value_is_limited_at_template_validation() {
    // JT-208. 'é' is two bytes in UTF-8, so a byte count would reject 1024
    // of them.
    let wide = format!("\"{}\"", "é".repeat(1024));
    // JT-209.
    let long = format!("\"{}\"", "x".repeat(1025));
    let ok_item = format!("[\"a\", \"{}\"]", "x".repeat(1024));
    let long_item = format!("[\"a\", \"{}\"]", "x".repeat(1025));
    let long_default = "x".repeat(1025);
    let default = format!(
        "{HEAD}jobEnvironments:\n  - name: E\n    envParameterDefinitions:\n      \
         - {{name: V, type: STRING, default: \"{long_default}\"}}\n      \
         - {{name: L, type: \"LIST[STRING]\", default: [\"{long_default}\"]}}\n    \
         variables: {{A: b}}\nsteps:\n  - name: A\n    script:\n      actions:\n        \
         onRun: {{command: echo, args: [TASK, A]}}\n"
    );
    // An INT value has no length; a RANGE_EXPR's is its maxLength
    // (default 1024, §2.10), which this limit does not add to.
    let long_range = (1..=300)
        .map(|i| (i * 2).to_string())
        .collect::<Vec<_>>()
        .join(",");
    assert!(long_range.chars().count() > 1024);
    let range_expr = template("RANGE_EXPR", &format!("\"{long_range}\"")).replace(
        "type: \"RANGE_EXPR\"}",
        "type: \"RANGE_EXPR\", maxLength: 2000}",
    );
    let rows: Vec<(&str, (String, Vec<String>))> = vec![
        (
            "1024 characters, STRING",
            (template("STRING", &wide), vec![]),
        ),
        ("1024 characters, PATH", (template("PATH", &wide), vec![])),
        (
            "1025 characters, STRING",
            (template("STRING", &long), vec![value_err(ENTRY, 1025)]),
        ),
        (
            "1025 characters, PATH",
            (template("PATH", &long), vec![value_err(ENTRY, 1025)]),
        ),
        (
            "an element of 1024, LIST[STRING]",
            (template("LIST[STRING]", &ok_item), vec![]),
        ),
        (
            "an element of 1025, LIST[STRING]",
            (
                template("LIST[STRING]", &long_item),
                vec![item_err(ENTRY, 1, 1025)],
            ),
        ),
        (
            "an element of 1024, LIST[PATH]",
            (template("LIST[PATH]", &ok_item), vec![]),
        ),
        (
            "an element of 1025, LIST[PATH]",
            (
                template("LIST[PATH]", &long_item),
                vec![item_err(ENTRY, 1, 1025)],
            ),
        ),
        (
            "a default and a default's element",
            (
                default,
                vec![
                    value_err(
                        "jobEnvironments[0] -> envParameterDefinitions[0] -> default",
                        1025,
                    ),
                    item_err(
                        "jobEnvironments[0] -> envParameterDefinitions[1] -> default",
                        0,
                        1025,
                    )
                    .replace("'V'", "'L'"),
                ],
            ),
        ),
        ("INT is not limited", (template("INT", "7"), vec![])),
        ("RANGE_EXPR is not limited", (range_expr, vec![])),
    ];
    table(&rows, |(jt, expected)| doc_expect(jt, expected));
}

#[test]
fn a_resolved_value_is_limited_when_the_job_is_created() {
    // Two copies of the 600-character Job Parameter.
    create_err(
        &template("STRING", "\"{{Param.Half}}{{Param.Half}}\""),
        &[],
        &[&value_err(ENTRY, 1200)],
    );
    create_err(
        &template("LIST[STRING]", "\"{{ ['a', Param.Half + Param.Half] }}\""),
        &[],
        &[&item_err(ENTRY, 1, 1200)],
    );
    // A resolved value of exactly 1024 characters is accepted.
    create_ok(
        &template("STRING", "\"{{Param.Half}}{{Param.Half}}\""),
        &[("Half", &"y".repeat(512))],
    );
}

/// A value for an attached Environment's parameter is limited to 1024
/// characters too: checked at job creation, and by
/// `check_environment_templates`, which is given the Environment Template.
#[test]
fn a_value_for_an_attached_environment_is_limited() {
    let long = "x".repeat(1025);
    let jt = format!(
        "{HEAD}steps:\n  - name: A\n    dependencies:\n      - environment: Ext\n        \
         parameters: {{V: \"{long}\"}}\n    script:\n      actions:\n        \
         onRun: {{command: echo, args: [TASK, A]}}\n"
    );
    let expected = value_err(&format!("JobTemplate -> {ENTRY}"), 1025);
    check_attached_err_same_as_create(
        &jt,
        &[&env(
            "name: Ext, envParameterDefinitions: [{name: V, type: STRING}]",
        )],
        &[&expected],
    );
}
