// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` PATH and LIST[PATH] values written with a backslash, or of
//! any form, are read as written: checked against their constraints as
//! written at template validation and by `check_environment_templates`,
//! read as written by an Environment's `enableIf` and `hostRequirements`,
//! and compared as written by §3.2.2 equality (Template Schemas §4.5 item
//! 3; Expression Language §1.2.1). A
//! conversion between path formats, or a re-added form check, changes a
//! result these tests pin.

use openjd_model::job::EnvironmentRef;

use crate::env_params_common::{
    assert_errors, at, attached_document, check_attached, create_attached_ok, create_ok,
    entered_own, entered_unless_every, env_ok, must_supply, rendered_values, ENV_HEAD, HEAD, RUN,
};

/// One Step `S` with an entry for `E` and nothing else.
const STEP_E: &str =
    "steps:\n- name: S\n  dependencies: [{environment: E}]\n  script: {actions: {onRun: {command: x}}}\n";

/// An `ON_REQUEST` Environment's body with `defs` and `enableIf: enable_if`.
fn eif_env(enable_if: &str, defs: &str) -> String {
    format!(
        "  activation: ON_REQUEST\n  envParameterDefinitions: {defs}\n  enableIf: \"{enable_if}\"\n  variables: {{V: x}}\n"
    )
}

/// The constraint 7 reason for attached Environments (§3.2.1).
const EVERY_ATTACHED_ENVIRONMENT: &str = "every attached Environment with activation ALWAYS, \
     each one with activation BY_DEFAULT that the Step does not decline, and each one with \
     activation ON_REQUEST that the Step requests; Template Schemas §3.2.1";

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

/// a Job Environment's and an attachment's own enableIf
/// read Env.RawParam of a backslash PATH and LIST[PATH] value as written.
#[test]
fn an_environments_enable_if_reads_a_backslash_raw_param_as_written() {
    let defs = r#"[{name: D, type: PATH, default: 'C:\d'}, {name: L, type: "LIST[PATH]", default: ['C:\d']}]"#;
    for cond in [
        r"Env.RawParam.D == 'C:\\\\d'",
        r"Env.RawParam.L[0] == 'C:\\\\d'",
    ] {
        let body = eif_env(cond, defs);
        let job = create_ok(
            &format!("{HEAD}jobEnvironments:\n- name: E\n{body}{STEP_E}"),
            &[],
        );
        assert_eq!(entered_own(&job, 0), ["E"], "job env: {cond}");
        let env = format!("{ENV_HEAD}environment:\n  name: E\n{body}");
        let job = create_attached_ok(&format!("{HEAD}{STEP_E}"), &[&env], &[]);
        assert_eq!(
            rendered_values(&job.steps[0]),
            [r#"EnvironmentTemplate[0]/E: D=path:C:\d, L=list[path]:["C:\\d"]"#],
            "attached: {cond}"
        );
    }
}

/// a Job Environment's own
/// enableIf reads an empty, URI and relative PATH / LIST[PATH] value as given:
/// it is `false`, so E is disabled. The Step still supplies Q, since E
/// applies to it and a disabled Environment is held to constraint 7 too
/// (Template Schemas §3.2 constraint 7).
#[test]
fn a_job_environments_enable_if_reads_path_values_of_any_form() {
    for value in ["''", "'s3://b/k'", "'rel/x'"] {
        let job = create_ok(&format!(
                "{HEAD}jobEnvironments:\n- name: E\n  activation: ON_REQUEST\n  envParameterDefinitions: \
             [{{name: P, type: PATH}}, {{name: L, type: \"LIST[PATH]\"}}, {{name: Q, type: STRING}}]\n  \
             enableIf: \"Env.RawParam.P != {value} or Env.RawParam.L != [{value}]\"\n  \
             variables: {{V: \"{{{{Env.Param.Q}}}}\"}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {{P: {value}, L: [{value}], Q: q}}}}]\n  \
             {RUN}\n"
            ), &[]);
        assert_eq!(entered_own(&job, 0), Vec::<String>::new(), "{value}");
    }
}

/// check_environment_templates checks
/// an attachment's literal default and entry, and a grouped Job
/// Environment's entry, against constraints as written.
#[test]
fn check_checks_constraints_against_the_literal_as_written() {
    let env = [
        ENV_HEAD,
        r#"environment:
  name: E
  envParameterDefinitions:
  - {name: P, type: PATH, allowedValues: ['C:\x', /a], default: 'C:\x'}
  - {name: R, type: PATH, allowedValues: [/a], default: /a}
  - {name: Q, type: PATH, allowedValues: ['C:\x', /a]}
  variables: {V: x}
"#,
    ]
    .concat();
    for q in [r"'C:\x'", "/a"] {
        let jt = format!(
            "{HEAD}steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {{Q: {q}}}}}]\n  \
             {RUN}\n"
        );
        check_attached(&jt, &[&env]).unwrap_or_else(|e| panic!("{q}: {e}"));
        let grouped = format!(
            "{HEAD}jobEnvironments:\n- {{name: C, variables: {{V: c}}}}\n- {{name: J, exclusiveGroup: G, \
             envParameterDefinitions: [{{name: D, type: PATH, allowedValues: ['C:\\x', /a]}}], variables: {{V: j}}}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: C}}, {{environment: J, parameters: {{D: {q}}}}}]\n  \
             {RUN}\n"
        );
        check_attached(&grouped, &[]).unwrap_or_else(|e| panic!("grouped {q}: {e}"));
    }
}

/// An attachment's enableIf reads a backslash literal that a Step supplies
/// for a PATH or LIST[PATH] parameter as written (§3.2.2 item 2, §4.5 item
/// 3). The enableIf compares it with the expression string `'C:\\x'`, whose
/// value is `C:\x`: the literal `C:\x` is equal, so E is disabled, and the
/// literal `C:\\x` is not, so E is entered. Without Q,
/// `check_environment_templates` reports it whatever the enableIf (§3.2
/// constraint 7).
#[test]
fn an_attachments_enable_if_reads_a_backslash_literal_as_written() {
    for (defs, cond, supplied) in [
        (
            "{name: P, type: PATH}",
            r"Env.RawParam.P != 'C:\\\\x'",
            r"{P: 'C:\x'}",
        ),
        (
            "{name: P, type: \"LIST[PATH]\"}",
            r"Env.RawParam.P != ['C:\\\\x']",
            r"{P: ['C:\x']}",
        ),
    ] {
        let env = format!(
            "{ENV_HEAD}environment:\n  name: E\n  \
             envParameterDefinitions:\n  - {defs}\n  - {{name: Q, type: STRING}}\n  \
             enableIf: \"{cond} or Env.Param.Q == 'z'\"\n  variables: {{D: \"{{{{Env.Param.Q}}}}\"}}\n"
        );
        let jt = format!(
            "{HEAD}steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {supplied}}}]\n  \
             {RUN}\n"
        );
        let err = check_attached(&jt, &[&env]).expect_err("expected check to fail");
        assert_errors(
            &err.to_string(),
            "Submission",
            &[&at(
                "JobTemplate -> steps[0]",
                &must_supply(
                    "S",
                    EVERY_ATTACHED_ENVIRONMENT,
                    "'Q' of Environment 'E' (EnvironmentTemplate[0])",
                ),
            )],
        );
        // Q supplied: the enableIf is evaluated with P as written, equal to
        // the compared text, so E is disabled.
        let supplied_q = supplied.replacen('{', "{Q: y, ", 1);
        let jt = format!(
            "{HEAD}steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {supplied_q}}}]\n  \
             {RUN}\n"
        );
        assert_eq!(check_attached(&jt, &[&env]).unwrap(), Vec::<String>::new());
        let job = create_attached_ok(&jt, &[&env], &[]);
        assert_eq!(entered_unless_every(&job, &job.steps[0]), Some(vec![]));
        // With a second backslash, P differs, the enableIf is true, and E
        // is entered.
        let jt = format!(
            "{HEAD}steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {}}}]\n  \
             {RUN}\n",
            supplied_q.replace(r"C:\x", r"C:\\x")
        );
        let job = create_attached_ok(&jt, &[&env], &[]);
        assert_eq!(
            job.entered_job_environments(&job.steps[0]),
            [EnvironmentRef {
                document: attached_document(0),
                environment: "E".to_string(),
            }]
        );
    }
}

/// hostRequirements read Env.RawParam of a backslash PATH as written.
#[test]
fn host_requirements_read_a_backslash_raw_param_as_written() {
    let job = create_ok(&format!(
            "{HEAD}jobEnvironments:\n- name: E\n  envParameterDefinitions: [{{name: D, type: PATH, default: 'C:\\d'}}]\n  \
         hostRequirements:\n    attributes: [{{name: attr.custom.dir, anyOf: [\"{{{{ 'bs' if Env.RawParam.D.count('/') == 0 else 'fs' }}}}\"]}}]\n  \
         variables: {{V: x}}\n{STEP_E}"
        ), &[]);
    let attrs = job.steps[0]
        .host_requirements
        .as_ref()
        .and_then(|h| h.attributes.clone())
        .unwrap();
    assert_eq!(attrs[0].any_of, Some(vec!["bs".to_string()]));
}
