// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` PATH and LIST[PATH] values written with a backslash, or of
//! any form, are read as written: checked against their constraints as
//! written at template validation, and compared as written by §3.2.2
//! equality (Template Schemas §4.5 item 3; Expression Language §1.2.1). A
//! conversion between path formats, or a re-added form check, changes a
//! result these tests pin.

use crate::env_params_common::{create_ok, env_ok, ENV_HEAD, HEAD};

/// template validation checks constraints against
/// the literal as written, backslashes and slashes included.
#[test]
fn template_validation_checks_constraints_against_the_literal_as_written() {
    env_ok(
        &[
            ENV_HEAD,
            r#"environment:
  name: E
  envParameterDefinitions:
  - {name: P, type: PATH, allowedValues: ['C:\x'], default: 'C:\x'}
  - {name: L, type: "LIST[PATH]", item: {allowedValues: [/a, 'C:\b']}, default: [/a, 'C:\b']}
  variables: {V: x}
"#,
        ]
        .concat(),
    );
}

/// PATH values that differ by a trailing separator, or
/// '' and '/', are different values.
#[test]
fn a_trailing_separator_and_an_empty_path_make_different_values() {
    let job = create_ok(
        &[
            HEAD,
            "jobEnvironments:\n- name: E\n  envParameterDefinitions: [{name: P, type: PATH, default: /p}]\n  variables: {V: v}\n\
         steps:\n\
         - name: A\n  dependencies: [{environment: E, parameters: {P: /a/}}]\n  script: {actions: {onRun: {command: x}}}\n\
         - name: B\n  dependencies: [{environment: E, parameters: {P: /a}}]\n  script: {actions: {onRun: {command: x}}}\n\
         - name: C\n  dependencies: [{environment: E, parameters: {P: ''}}]\n  script: {actions: {onRun: {command: x}}}\n\
         - name: D\n  dependencies: [{environment: E, parameters: {P: /}}]\n  script: {actions: {onRun: {command: x}}}\n",
        ]
        .concat(),
        &[],
    );
    let s = &job.steps;
    assert!(
        !s[0].environment_parameters_equal(&s[1]),
        "trailing separator"
    );
    assert!(!s[2].environment_parameters_equal(&s[3]), "empty and root");
}
