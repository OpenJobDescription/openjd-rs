// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS`: PATH and LIST[PATH] Job Parameter defaults at template
//! validation (Template Schemas §2.2, §2.12). In a document that lists
//! `ENV_PARAMS`, a literal default, and each element of a LIST[PATH] one,
//! must follow §2.2's default rules with both POSIX and Windows paths. A
//! document without `ENV_PARAMS` keeps the base rule: template validation does
//! not check its defaults.

use crate::env_params_common::{env_err, env_ok, job_err, job_ok, yaml, ALLOW};
use openjd_model::{decode_job_template, CallerLimits, ModelError};

const ABSOLUTE: &str = "is an absolute path. Default paths must be relative, and are joined to \
                        the job template's directory.";
const OUTSIDE: &str = "references a path outside of the template directory. Walking up from the \
                       template directory is not permitted.";

/// The text every rejection ends with, naming the path format the default breaks.
fn every_format(label: &str) -> String {
    format!(
        " With the ENV_PARAMS extension, a default must follow these rules with both POSIX and \
         Windows paths, and this one breaks them with {label} paths."
    )
}

/// A Job Template with `extensions` and the Job Parameter definitions `params` (block list items).
fn job(extensions: &str, params: &str) -> String {
    format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [{extensions}]\nname: J\n\
         parameterDefinitions:\n{params}\
         steps:\n- name: S\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
    )
}

/// One PATH parameter `P` with `default` written as a YAML single-quoted scalar.
fn path_param(default: &str) -> String {
    format!("- {{name: P, type: PATH, default: '{default}'}}\n")
}

/// One LIST[PATH] parameter `L` whose default is `items`, each a YAML single-quoted scalar.
fn list_param(items: &[&str]) -> String {
    let items: Vec<String> = items.iter().map(|i| format!("'{i}'")).collect();
    format!(
        "- {{name: L, type: 'LIST[PATH]', default: [{}]}}\n",
        items.join(", ")
    )
}

#[test]
fn a_path_default_that_breaks_the_rules_with_either_path_format_is_rejected() {
    // (default, which rule, the format named in the message). A default is
    // checked with POSIX paths first, so one that breaks both is named POSIX.
    let cases = [
        // Absolute with POSIX paths; rooted at the drive with Windows ones.
        ("/tmp/output", ABSOLUTE, "POSIX"),
        // Absolute only with Windows paths.
        (r"D:\output", ABSOLUTE, "Windows"),
        ("D:/output", ABSOLUTE, "Windows"),
        // A UNC path is absolute in both formats.
        (r"\\server\share\x", ABSOLUTE, "POSIX"),
        // Walks up only with Windows paths, where `\` separates components.
        (r"a\..\..\b", OUTSIDE, "Windows"),
        (r"a/..\..\b", OUTSIDE, "Windows"),
        // Walks up with both.
        ("../out", OUTSIDE, "POSIX"),
        ("..", OUTSIDE, "POSIX"),
        ("a/../..", OUTSIDE, "POSIX"),
        ("./../b", OUTSIDE, "POSIX"),
        // Back into a directory of the same name as the stand-in: still out.
        ("../a/x", OUTSIDE, "POSIX"),
        ("../b/x", OUTSIDE, "POSIX"),
        (r"..\a\x", OUTSIDE, "Windows"),
    ];
    for (default, rule, label) in cases {
        let message = format!(
            "parameterDefinitions[0]:\n\tThe default value of PATH parameter P {rule}{}",
            every_format(label)
        );
        job_err(&job("ENV_PARAMS, EXPR", &path_param(default)), &[&message]);
    }
}

#[test]
fn the_rejection_is_a_model_validation_error() {
    // An implementation that panicked would also fail `openjd check`,
    // so pin the error kind, not only that decoding fails.
    let err = decode_job_template(
        yaml(&job("ENV_PARAMS, EXPR", &path_param("/tmp/output"))),
        Some(ALLOW),
        &CallerLimits::default(),
    )
    .unwrap_err();
    assert!(
        matches!(err, ModelError::ModelValidation(_)),
        "expected ModelValidation, got {err:?}"
    );
}

#[test]
fn each_bad_list_path_element_is_reported() {
    // The bad elements are not first, so checking only the first misses them;
    // every bad element gets its own error.
    let item = |i: usize, rule: &str, label: &str| {
        format!(
            "parameterDefinitions[0]:\n\tThe default value of LIST[PATH] parameter L at item[{i}] \
             {rule}{}",
            every_format(label)
        )
    };
    job_err(
        &job(
            "ENV_PARAMS, EXPR",
            &list_param(&["renders/a.exr", r"D:\renders\b.exr"]),
        ),
        &[&item(1, ABSOLUTE, "Windows")],
    );
    job_err(
        &job(
            "ENV_PARAMS, EXPR",
            &list_param(&["ok", "/tmp/x", "fine", "../out", r"a\..\..\b"]),
        ),
        &[
            &item(1, ABSOLUTE, "POSIX"),
            &item(3, OUTSIDE, "POSIX"),
            &item(4, OUTSIDE, "Windows"),
        ],
    );
}

#[test]
fn a_default_inside_the_directory_with_both_path_formats_is_valid() {
    for default in [
        "renders/out",
        r"renders\out",
        ".",
        "a/../b",
        r"a\..\b",
        "a/b/../../c",
        // A URI is not joined (EXPR, which ENV_PARAMS requires).
        "s3://bucket/key",
        // An empty default is not resolved.
        "",
    ] {
        job_ok(&job("ENV_PARAMS, EXPR", &path_param(default)));
    }
    job_ok(&job(
        "ENV_PARAMS, EXPR",
        &list_param(&["a", r"b\c", ".", "s3://bucket/key"]),
    ));
    job_ok(&job(
        "ENV_PARAMS, EXPR",
        "- {name: L, type: 'LIST[PATH]', default: []}\n",
    ));
    // A parameter without a default has nothing to check.
    job_ok(&job("ENV_PARAMS, EXPR", "- {name: P, type: PATH}\n"));
}

#[test]
fn without_env_params_template_validation_does_not_check_path_defaults() {
    // The base rule (§2.2): only Job creation applies the default rules.
    for extensions in ["EXPR", "FEATURE_BUNDLE_1"] {
        job_ok(&job(extensions, &path_param("/tmp/output")));
        job_ok(&job(extensions, &path_param(r"D:\output")));
        job_ok(&job(extensions, &path_param("../out")));
    }
    job_ok(&job("EXPR", &list_param(&["/tmp/x", "../out"])));
    job_ok(&format!(
        "specificationVersion: jobtemplate-2023-09\nname: J\nparameterDefinitions:\n{}\
         steps:\n- name: S\n  script: {{actions: {{onRun: {{command: x}}}}}}\n",
        path_param(r"a\..\..\b")
    ));
}

#[test]
fn an_environment_templates_path_defaults_are_checked_when_it_lists_env_params() {
    let et = |extensions: &str, params: &str| {
        format!(
            "specificationVersion: environment-2023-09\nextensions: [{extensions}]\n\
             parameterDefinitions:\n{params}environment: {{name: E, variables: {{V: x}}}}\n"
        )
    };
    env_err(
        &et("ENV_PARAMS, EXPR", &path_param("/tmp/output")),
        &[&format!(
            "parameterDefinitions[0]:\n\tThe default value of PATH parameter P {ABSOLUTE}{}",
            every_format("POSIX")
        )],
    );
    env_err(
        &et(
            "ENV_PARAMS, EXPR",
            &format!("{}{}", path_param("ok"), list_param(&["x", "../y"])),
        ),
        &[&format!(
            "parameterDefinitions[1]:\n\tThe default value of LIST[PATH] parameter L at item[1] \
             {OUTSIDE}{}",
            every_format("POSIX")
        )],
    );
    env_ok(&et("ENV_PARAMS, EXPR", &path_param("ok/x")));
    env_ok(&et("EXPR", &path_param("/tmp/output")));
}

#[test]
fn the_check_is_one_error_among_the_others_at_its_parameter() {
    // It is reported with the definition's other errors, in parameter order.
    job_err(
        &job(
            "ENV_PARAMS, EXPR",
            &format!(
                "- {{name: A, type: PATH, default: '/abs', maxLength: 2}}\n{}",
                path_param("../out")
            ),
        ),
        &[
            "parameterDefinitions[0]:\n\tParameter 'A': default length 4 > maxLength 2.",
            &format!(
                "parameterDefinitions[0]:\n\tThe default value of PATH parameter A {ABSOLUTE}{}",
                every_format("POSIX")
            ),
            &format!(
                "parameterDefinitions[1]:\n\tThe default value of PATH parameter P {OUTSIDE}{}",
                every_format("POSIX")
            ),
        ],
    );
}
