// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` schema, extension gating, and structural checks.
//!
//! Covers: the `ENV_PARAMS` extension name, its gate, and its `EXPR`
//! prerequisite (§1.1 item 3, §1.2 item 3); the `<Environment>` fields
//! `envParameterDefinitions` (§4 item 3 constraints 1–3 and the paragraph
//! after item 10), `activation` (§4 item 4), `hostRequirements` (§4 item
//! 5), `enableIf` (§4 item 6) and `exclusiveGroup` (§4 item 7), and
//! `<EnvironmentParameterDefinition>` (§4.5) without its `default`; the
//! `step:` and `environment:` forms of `<StepDependency>` and its
//! constraint 1 (§3.2); and that `environment:` entries never reach the
//! job's Step dependency graph (§3.2 item 3).
//!
//! These tests decode with `CallerLimits::accept_unreleased_env_params`
//! set ([`limits`]); without it `ENV_PARAMS` is an unsupported extension
//! name.

use super::env_params_common::*;
use openjd_model::template::{EnvironmentActivation, EnvironmentParameterValue, StepDependency};
use openjd_model::{
    create_job, decode_environment_template, decode_job_template, CallerLimits, JobParameterValues,
    ModelExtension, StepDependencyGraph, ValidationContext,
};
use std::str::FromStr;

const JT_NEEDS_EXPR: &str = "extensions:\n\tENV_PARAMS requires EXPR; both must be listed in the \
                             template's `extensions` (Template Schemas §1.1 item 3).";
const ET_NEEDS_EXPR: &str = "extensions:\n\tENV_PARAMS requires EXPR; both must be listed in the \
                             template's `extensions` (Template Schemas §1.2 item 3).";
const WRAP_NEEDS_EXPR: &str = "extensions:\n\tWRAP_ACTIONS requires EXPR; both must be listed in \
                               the template's `extensions` (RFC 0008).";

/// A Job Template that lists `exts`, with a Job Environment that declares
/// one parameter of each of STRING, INT, FLOAT and PATH, and `extra`
/// appended at the root.
fn base_types_job(exts: &str, extra: &str) -> String {
    format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [{exts}]\nname: J\n\
         jobEnvironments:\n- name: E\n  envParameterDefinitions:\n  \
         - {{name: S, type: STRING, default: a}}\n  - {{name: I, type: INT, default: 1}}\n  \
         - {{name: F, type: FLOAT, default: 1.5}}\n  - {{name: P, type: PATH, default: x}}\n  \
         variables: {{V: v}}\n\
         steps:\n- name: S\n  script: {{actions: {{onRun: {{command: x}}}}}}\n{extra}"
    )
}

/// An Environment Template that lists `exts` and declares one STRING.
fn base_types_env(exts: &str) -> String {
    format!(
        "specificationVersion: environment-2023-09\nextensions: [{exts}]\n\
         environment:\n  name: E\n  envParameterDefinitions: [{{name: S, type: STRING, \
         default: a}}]\n  variables: {{V: v}}\n"
    )
}

/// The §3.2 constraint 1 error at `path` for an entry with both
/// `dependsOn` and `environment`.
fn depends_on_and_environment(path: &str) -> String {
    format!(
        "{path}:\n\tmust have exactly one of 'dependsOn', 'step', or 'environment', not both \
         'dependsOn' and 'environment'."
    )
}

/// A Job Template with Steps `A` and `B`, `B` having `deps` as its
/// `dependencies`, listing `exts`.
fn two_steps(exts: &str, deps: &str) -> String {
    format!(
        "specificationVersion: jobtemplate-2023-09\n{exts}name: J\nsteps:\n\
         - name: A\n  script: {{actions: {{onRun: {{command: x}}}}}}\n\
         - name: B\n  dependencies: {deps}\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
    )
}

// ── §1.1 and §1.2: the extension name, its gate, and its EXPR prerequisite ───

/// The gate: `ENV_PARAMS` is not in `ModelExtension::ALL`, `FromStr` does
/// not parse it, and decoding reports it as unsupported, with main's
/// message, unless the caller sets `accept_unreleased_env_params`, even when
/// `supported_extensions` lists it.
#[test]
fn env_params_is_rejected_unless_the_caller_opts_in() {
    assert_eq!(ModelExtension::EnvParams.as_str(), "ENV_PARAMS");
    assert!(!ModelExtension::ALL.contains(&ModelExtension::EnvParams));
    assert_eq!(
        ModelExtension::from_str("ENV_PARAMS"),
        Err("Unknown extension: ENV_PARAMS".to_string())
    );
    let all: Vec<&str> = ModelExtension::ALL.iter().map(|e| e.as_str()).collect();
    let jt = yaml(&jt_step(""));
    let et = yaml(&env("name: E"));
    let unsupported = "extensions:\n\tUnsupported extension names: ENV_PARAMS";
    for (allow, limits) in [
        (ALLOW, CallerLimits::default()),
        (all.as_slice(), CallerLimits::default()),
        (all.as_slice(), limits()),
    ] {
        let err = decode_job_template(jt.clone(), Some(allow), &limits)
            .expect_err("ENV_PARAMS is rejected");
        assert_errors(&err.to_string(), "JobTemplate", &[unsupported]);
        let err = decode_environment_template(et.clone(), Some(allow), &limits)
            .expect_err("ENV_PARAMS is rejected");
        assert_errors(&err.to_string(), "EnvironmentTemplate", &[unsupported]);
    }
    // With the opt-in and an allowlist that names it, both decode.
    decode_job_template(jt, Some(ALLOW), &limits()).expect("accepted with the opt-in");
    decode_environment_template(et, Some(ALLOW), &limits()).expect("accepted with the opt-in");
}

/// §1.1 item 3: each `ENV_PARAMS` field and dependency form needs the
/// extension, and without it a dependency's only form is `dependsOn`.
#[test]
fn extension_gates() {
    let fields = "envParameterDefinitions: [{name: A, type: STRING}], activation: ALWAYS, \
                  hostRequirements: {amounts: [{name: amount.worker.vcpu, min: 1}]}, \
                  enableIf: true, exclusiveGroup: G";
    let env_gates = |path: &str| -> Vec<String> {
        [
            "enableIf",
            "activation",
            "hostRequirements",
            "exclusiveGroup",
            "envParameterDefinitions",
        ]
        .iter()
        .map(|f| gate(&format!("{path} -> {f}"), f))
        .collect()
    };
    fn refs(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }
    let (job_env, template_env, step_env) = (
        env_gates("jobEnvironments[0]"),
        env_gates("environment"),
        env_gates("steps[0] -> stepEnvironments[0]"),
    );
    decode_table(&[
        (
            "every field on a Job Environment",
            decoding(
                &format!("{PLAIN_HEAD}jobEnvironments:\n- {{name: E, {fields}, {VARS}}}\n{STEP}"),
                &refs(&job_env),
            ),
        ),
        (
            "every field on an Environment Template",
            decoding(
                &format!(
                    "specificationVersion: environment-2023-09\nenvironment: {{name: E, {fields}, \
                     {VARS}}}\n"
                ),
                &refs(&template_env),
            ),
        ),
        (
            "every field on a Step Environment",
            decoding(
                &format!(
                    "{PLAIN_HEAD}steps:\n- name: S\n  stepEnvironments: [{{name: SE, {fields}, \
                     {VARS}}}]\n  {RUN}\n"
                ),
                &refs(&step_env),
            ),
        ),
        (
            "the environment form",
            decoding(
                r#"
specificationVersion: jobtemplate-2023-09
name: J
steps:
- name: S
  dependencies:
  - environment: Conda
    required: false
    parameters: {Packages: x}
  script: {actions: {onRun: {command: x}}}
"#,
                &[&form_gate("steps[0] -> dependencies[0]", "environment")],
            ),
        ),
        // Without ENV_PARAMS the only form is `dependsOn`, and the message
        // says so instead of naming a form the template cannot use.
        (
            "without it, a dependency needs dependsOn",
            decoding(
                r#"
specificationVersion: jobtemplate-2023-09
name: J
steps:
- name: S
  dependencies: [{required: true}]
  script: {actions: {onRun: {command: x}}}
"#,
                &[
                    "steps[0] -> dependencies[0]:\n\tmust have 'dependsOn'.",
                    "steps[0] -> dependencies[0] -> required:\n\t'required' is permitted only with 'environment', which requires the ENV_PARAMS extension.",
                ],
            ),
        ),
        (
            "without it, parameters and enableIf need the environment form",
            decoding(
                r#"
specificationVersion: jobtemplate-2023-09
name: J
steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: S
  dependencies: [{dependsOn: A, enableIf: true, parameters: {X: 1}}]
  script: {actions: {onRun: {command: x}}}
"#,
                &[
                    "steps[1] -> dependencies[0] -> enableIf:\n\t'enableIf' is permitted only with 'environment', which requires the ENV_PARAMS extension.",
                    "steps[1] -> dependencies[0] -> parameters:\n\t'parameters' is permitted only with 'environment', which requires the ENV_PARAMS extension.",
                ],
            ),
        ),
    ]);
}

/// §1.1 item 3, §1.2 item 3: a document that lists ENV_PARAMS and EXPR
/// is valid, and one that lists neither, or only EXPR, keeps its meaning.
/// A document that lists ENV_PARAMS must also list EXPR, even when it uses
/// only the types available without EXPR. Every other ENV_PARAMS rule
/// assumes EXPR, so the prerequisite is checked before any validation pass
/// and is reported alone.
#[test]
fn expr_prerequisite() {
    // An undefined parameter and two definitions with one name.
    let extra = "- name: T\n  stepEnvironments:\n  - name: SE\n    \
                 envParameterDefinitions: [{name: A, type: STRING}]\n    variables: {V: v}\n  \
                 script: {actions: {onRun: {command: \"{{Param.Nope}}\"}}}\n";
    decode_table(&[
        (
            "Job Template with EXPR",
            decoding(&base_types_job("ENV_PARAMS, EXPR", ""), &[]),
        ),
        (
            "Environment Template with EXPR",
            decoding(&base_types_env("ENV_PARAMS, EXPR"), &[]),
        ),
        (
            "neither extension",
            decoding(&format!("{PLAIN_HEAD}{STEP}"), &[]),
        ),
        (
            "EXPR only",
            decoding(&jt_with("EXPR", STEP), &[]),
        ),
        (
            "Job Template",
            decoding(&base_types_job("ENV_PARAMS", ""), &[JT_NEEDS_EXPR]),
        ),
        (
            "Job Template with FEATURE_BUNDLE_1",
            decoding(
                &base_types_job("ENV_PARAMS, FEATURE_BUNDLE_1", ""),
                &[JT_NEEDS_EXPR],
            ),
        ),
        // The rule is on listing the extension: it holds with no
        // ENV_PARAMS field in use.
        (
            "listed but not used",
            decoding(&jt_with("ENV_PARAMS", STEP), &[JT_NEEDS_EXPR]),
        ),
        (
            "Environment Template",
            decoding(&base_types_env("ENV_PARAMS"), &[ET_NEEDS_EXPR]),
        ),
        (
            "the document's other mistakes are not reported with it",
            decoding(&base_types_job("ENV_PARAMS", extra), &[JT_NEEDS_EXPR]),
        ),
        // With EXPR the same document reports those mistakes.
        (
            "with EXPR, the other mistakes are reported",
            decoding(
                &base_types_job("ENV_PARAMS, EXPR", extra),
                &[
                    "steps[1] -> script -> actions -> onRun -> command:\n\tFailed to parse interpolation \
                     expression at [0, 14]. Undefined variable: 'Param.Nope'.",
                    "steps[1] -> stepEnvironments[0] -> envParameterDefinitions:\n\tis not permitted on a \
                     stepEnvironments entry; only a jobEnvironments entry or an Environment Template's \
                     environment may declare parameters.",
                ],
            ),
        ),
        (
            "an Environment Template's other mistakes are not reported with it",
            decoding(
                "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS]\n\
                 environment: {name: E, exclusiveGroup: '9', variables: {V: v}}\n",
                &[ET_NEEDS_EXPR],
            ),
        ),
        // WRAP_ACTIONS has the same prerequisite, about the same list, so
        // both errors are reported.
        (
            "with WRAP_ACTIONS, a Job Template",
            decoding(
                &base_types_job("ENV_PARAMS, WRAP_ACTIONS", ""),
                &[JT_NEEDS_EXPR, WRAP_NEEDS_EXPR],
            ),
        ),
        (
            "with WRAP_ACTIONS, an Environment Template",
            decoding(
                "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, WRAP_ACTIONS]\n\
                 environment: {name: E, variables: {V: v}}\n",
                &[ET_NEEDS_EXPR, WRAP_NEEDS_EXPR],
            ),
        ),
    ]);
}

// ── §4 items 3–7: the <Environment> fields ───────────────────────────

/// The fields decode as written, and `activation` defaults to
/// `BY_DEFAULT` (§4 item 4).
#[test]
fn environment_fields_decode() {
    let jt = job_ok(&jt_step(
        r#"jobEnvironments:
- name: A
  activation: ALWAYS
  hostRequirements: {amounts: [{name: amount.worker.vcpu, min: 2}]}
  variables: {V: v}
- name: B
  enableIf: "Param.X == 1"
  exclusiveGroup: G
  envParameterDefinitions: [{name: N, type: INT, default: 3}, {name: S, type: STRING, default: "{{Param.X}}"}]
  variables: {V: v}
- name: C
  activation: ON_REQUEST
  enableIf: false
  variables: {V: v}
parameterDefinitions: [{name: X, type: INT, default: 1}]
"#,
    ));
    let envs = jt.job_environments.as_ref().unwrap();
    assert_eq!(envs[0].activation, Some(EnvironmentActivation::Always));
    assert_eq!(envs[1].activation, None);
    assert_eq!(envs[1].activation(), EnvironmentActivation::ByDefault);
    assert_eq!(envs[2].activation(), EnvironmentActivation::OnRequest);
    assert!(envs[0].host_requirements.is_some());
    assert_eq!(envs[1].exclusive_group.as_deref(), Some("G"));
    assert_eq!(
        envs[1].enable_if,
        Some(openjd_model::template::ExprField::Expression(
            "Param.X == 1".into()
        ))
    );
    assert_eq!(
        envs[2].enable_if.as_ref().and_then(|e| e.as_bool()),
        Some(false)
    );
    let defs = envs[1].env_parameter_definitions.as_ref().unwrap();
    assert_eq!(defs[0].name(), "N");
    assert_eq!(defs[0].type_name(), "INT");
    assert_eq!(
        defs[0].default,
        Some(EnvironmentParameterValue::Literal(serde_json::json!(3)))
    );
    assert!(matches!(
        &defs[1].default,
        Some(EnvironmentParameterValue::FormatString(f)) if f.raw() == "{{Param.X}}"
    ));
}

/// §4 item 4 constraint 1: `activation` is one of three case-sensitive
/// values, checked at decode.
#[test]
fn an_unknown_activation_is_a_decode_error() {
    let err = decode_job_template(
        yaml(&jt_step(
            "jobEnvironments:\n- {name: E, activation: always, variables: {V: v}}\n",
        )),
        Some(ALLOW),
        &limits(),
    )
    .expect_err("activation values are case-sensitive");
    assert!(
        err.to_string().contains(
            "jobEnvironments[0] -> activation: unknown variant `always`, expected one of \
             `ALWAYS`, `BY_DEFAULT`, `ON_REQUEST`"
        ),
        "{err}"
    );
}

/// The paragraph after §4 item 10: `activation`, `hostRequirements`,
/// `exclusiveGroup` and `envParameterDefinitions` are not permitted on a
/// `stepEnvironments` entry, and `enableIf` is.
#[test]
fn step_environment_placement() {
    let own_step = "is not permitted on a stepEnvironments entry, which only its own Step's \
                    Sessions enter.";
    decode_table(&[
        (
            "four fields are not permitted",
            decoding(
                &jt(
                    r#"steps:
- name: S
  stepEnvironments:
  - name: SE
    activation: ALWAYS
    hostRequirements: {amounts: [{name: amount.worker.vcpu, min: 1}]}
    exclusiveGroup: G
    envParameterDefinitions: [{name: A, type: STRING, default: a}]
    variables: {V: x}
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    &at("steps[0] -> stepEnvironments[0] -> activation", own_step),
                    "steps[0] -> stepEnvironments[0] -> hostRequirements:\n\tis not permitted on a stepEnvironments entry, whose Step has hostRequirements of its own.",
                    &at("steps[0] -> stepEnvironments[0] -> exclusiveGroup", own_step),
                    "steps[0] -> stepEnvironments[0] -> envParameterDefinitions:\n\tis not permitted on a stepEnvironments entry; only a jobEnvironments entry or an Environment Template's environment may declare parameters.",
                ],
            ),
        ),
        (
            "enableIf is permitted",
            decoding(
                &jt("steps:\n- name: S\n  stepEnvironments: [{name: SE, enableIf: true, variables: {V: x}}]\n  script: {actions: {onRun: {command: x}}}\n"),
                &[],
            ),
        ),
    ]);
}

/// §4 item 5: an Environment's `hostRequirements` has the §3.3 checks of
/// a Step's, on its own.
#[test]
fn environment_host_requirements_are_checked_as_a_steps() {
    decode_table(&[
        (
            "on a Job Environment",
            decoding(
                &jt_step(
                    "jobEnvironments:\n- {name: E, hostRequirements: {amounts: [{name: amount.worker.bogus, \
                     min: 1}]}, variables: {V: v}}\n",
                ),
                &["jobEnvironments[0] -> hostRequirements -> amounts[0]:\n\tcapability 'amount.worker.bogus' uses reserved scope 'worker'. Only spec-defined capabilities may use this scope."],
            ),
        ),
        (
            "on an Environment Template",
            decoding(
                &env("name: E, hostRequirements: {attributes: [{name: attr.worker.os.family, anyOf: [plan9]}]}"),
                &["environment -> hostRequirements -> attributes[0] -> anyOf:\n\tvalue 'plan9' is not valid for attr.worker.os.family."],
            ),
        ),
        (
            "not on a Step Environment, where only the placement is reported",
            decoding(
                &jt(
                    "steps:\n- name: S\n  stepEnvironments:\n  - {name: SE, hostRequirements: {amounts: \
                     [{name: amount.worker.bogus, min: 1}]}, variables: {V: x}}\n  script: \
                     {actions: {onRun: {command: x}}}\n",
                ),
                &["steps[0] -> stepEnvironments[0] -> hostRequirements:\n\tis not permitted on a stepEnvironments entry, whose Step has hostRequirements of its own."],
            ),
        ),
    ]);
}

/// §4 item 7: an `exclusiveGroup` is an `<Identifier>` of at most 64
/// characters, and not on an `ALWAYS` Environment (constraint 1).
#[test]
fn exclusive_group() {
    let long = "G".repeat(65);
    let invalid = |path: &str, group: &str| {
        at(
            path,
            &format!(
                "'{group}' is not a valid exclusiveGroup: it must match [A-Za-z_][A-Za-z0-9_]* \
                 and be at most 64 characters (Template Schemas §7.1)."
            ),
        )
    };
    decode_table(&[
        (
            "an identifier",
            decoding(&env("name: E, exclusiveGroup: _G9"), &[]),
        ),
        (
            "not an identifier",
            decoding(
                &env("name: E, exclusiveGroup: 9G"),
                &[&invalid("environment -> exclusiveGroup", "9G")],
            ),
        ),
        (
            "too long",
            decoding(
                &env(&format!("name: E, exclusiveGroup: {long}")),
                &[&invalid("environment -> exclusiveGroup", &long)],
            ),
        ),
        (
            "64 characters",
            decoding(&env(&format!("name: E, exclusiveGroup: {}", &long[1..])), &[]),
        ),
        (
            "c1: not on an ALWAYS Environment",
            decoding(
                &jt_step("jobEnvironments:\n- {name: E, activation: ALWAYS, exclusiveGroup: G, variables: {V: v}}\n"),
                &["jobEnvironments[0] -> exclusiveGroup:\n\tEnvironment 'E' has activation ALWAYS, which cannot be disabled, so it must not have an exclusiveGroup (Template Schemas §4 item 7 constraint 1)."],
            ),
        ),
    ]);
}

/// §4 item 3 constraints 1–3, the paragraph after item 10, and the name
/// length: at least one and at most 50 definitions (FEATURE_BUNDLE_1
/// raises neither), unique names of at most 64 characters, and none on a
/// `stepEnvironments` entry. At their limits: fifty definitions and a
/// 64-character name are valid, and a parameter name may match a Job
/// Parameter's or another Environment's (§4 item 3 constraint 3).
#[test]
fn parameter_definitions() {
    let defs = |prefix: &str, n: usize| -> String {
        (0..n)
            .map(|i| format!("  - {{name: {prefix}{i}, type: STRING, default: a}}\n"))
            .collect()
    };
    let long = "A".repeat(65);
    let name = "A".repeat(64);
    decode_table(&[
        (
            "c1: must not be empty",
            decoding(
                &et_head("environment: {name: E, envParameterDefinitions: [], variables: {V: x}}\n"),
                &["environment -> envParameterDefinitions:\n\tif provided, must contain at least one element."],
            ),
        ),
        (
            "c2: at most fifty",
            decoding(
                &et_head(&format!(
                    "environment:\n  name: E\n  variables: {{V: x}}\n  envParameterDefinitions:\n{}",
                    defs("P", 51)
                )),
                &["environment -> envParameterDefinitions:\n\tmust not contain more than 50 elements."],
            ),
        ),
        // FEATURE_BUNDLE_1 raises the Job Template's own parameter limit to
        // 200, but not this one (§4 item 3 constraint 2).
        (
            "c2: FEATURE_BUNDLE_1 does not raise the cap",
            decoding(
                &format!(
                    "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, FEATURE_BUNDLE_1]\nname: J\njobEnvironments:\n- name: E\n  variables: {{V: x}}\n  envParameterDefinitions:\n{}{STEP}",
                    defs("D", 51),
                ),
                &["jobEnvironments[0] -> envParameterDefinitions:\n\tmust not contain more than 50 elements."],
            ),
        ),
        (
            "c3: names are unique",
            decoding(
                &jt_step(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: STRING, default: a}
  - {name: A, type: INT, default: 1}
  variables: {V: x}
"#,
                ),
                &["jobEnvironments[0] -> envParameterDefinitions[1]:\n\tduplicate parameter name: 'A'"],
            ),
        ),
        (
            "a name follows the identifier length limit",
            decoding(
                &jt_step(&format!(
                    "jobEnvironments:\n- name: E\n  envParameterDefinitions: [{{name: {long}, type: STRING, default: a}}]\n  variables: {{V: x}}\n"
                )),
                &["jobEnvironments[0] -> envParameterDefinitions[0]:\n\tname exceeds 64 characters."],
            ),
        ),
        (
            "fifty definitions",
            decoding(
                &et_head(&format!(
                    "environment:\n  name: E\n  variables: {{V: x}}\n  envParameterDefinitions:\n{}",
                    defs("P", 50)
                )),
                &[],
            ),
        ),
        (
            "a 64-character name",
            decoding(
                &jt_step(&format!(
                    "jobEnvironments:\n- name: E\n  envParameterDefinitions: [{{name: {name}, type: STRING, default: a}}]\n  variables: {{V: x}}\n"
                )),
                &[],
            ),
        ),
        (
            "c3: a name may match a Job Parameter's and another Environment's",
            decoding(
                &jt_step(
                    r#"parameterDefinitions: [{name: A, type: STRING, default: j}]
jobEnvironments:
- name: E1
  envParameterDefinitions: [{name: A, type: STRING, default: "{{Param.A}}"}]
  variables: {V: v}
- name: E2
  envParameterDefinitions: [{name: A, type: INT, default: 1}]
  variables: {V: v}
"#,
                ),
                &[],
            ),
        ),
    ]);
}

// ── §4.5: <EnvironmentParameterDefinition> ───────────────────────────

/// §4.5: `userInterface`, `objectType` and `dataFlow` are permitted, with
/// the shape and constraints of the Job Parameter of the same type, and
/// every type is available, `RANGE_EXPR` and the list types included.
#[test]
fn a_definition_has_the_job_parameter_shape() {
    job_ok(&jt_step(
        r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: STRING, default: a, userInterface: {control: LINE_EDIT, label: Name}}
  - {name: P, type: PATH, default: a, objectType: FILE, dataFlow: IN}
  - {name: LP, type: "LIST[PATH]", default: [], objectType: DIRECTORY, dataFlow: OUT}
  - {name: R, type: RANGE_EXPR, default: "1-3"}
  - {name: B, type: BOOL, default: true}
  - {name: LL, type: "LIST[LIST[INT]]", default: [[1]]}
  variables: {V: x}
"#,
    ));
    env_ok(&et_head(
        r#"environment:
  name: E
  envParameterDefinitions:
  - {name: A, type: STRING, default: a, userInterface: {control: HIDDEN}}
  - {name: P, type: PATH, default: a, objectType: DIRECTORY, dataFlow: INOUT}
  variables: {V: x}
"#,
    ));
    decode_table(&[
        (
            "a control that needs allowedValues",
            decoding(
                &jt_step(
                    "jobEnvironments:\n- name: E\n  envParameterDefinitions:\n  - {name: A, type: STRING, \
                     default: a, userInterface: {control: DROPDOWN_LIST}}\n  variables: {V: x}\n",
                ),
                &["jobEnvironments[0] -> envParameterDefinitions[0]:\n\tParameter 'A': DROPDOWN_LIST requires allowedValues."],
            ),
        ),
        (
            "definition constraints",
            decoding(
                &jt_step(
                    r#"jobEnvironments:
- name: E
  activation: ON_REQUEST
  envParameterDefinitions:
  - {name: A, type: STRING, minLength: 5, maxLength: 2}
  - {name: I, type: INT, minValue: 5, maxValue: 2}
  variables: {V: x}
"#,
                ),
                &[
                    "jobEnvironments[0] -> envParameterDefinitions[0]:\n\tParameter 'A': minLength (5) > maxLength (2).",
                    "jobEnvironments[0] -> envParameterDefinitions[1]:\n\tParameter 'I': minValue (5) > maxValue (2).",
                ],
            ),
        ),
    ]);
}

/// §4.5: with EXPR, which ENV_PARAMS requires, type names are
/// case-insensitive (§2), for Environment parameters as for Job
/// Parameters.
#[test]
fn type_names_are_case_insensitive_with_expr() {
    // Without EXPR the document cannot list ENV_PARAMS, so a lowercase
    // name gets the prerequisite error, not a case error, and without
    // ENV_PARAMS the definitions are rejected outright.
    let doc = |exts: &str| {
        format!(
            "specificationVersion: environment-2023-09\n{exts}environment:\n  name: E\n  \
             envParameterDefinitions: [{{name: A, type: Path, default: a}}]\n  variables: {{V: x}}\n"
        )
    };
    decode_table(&[
        (
            "a lowercase type name",
            decoding(
                &jt_step(
                    "jobEnvironments:\n- name: E\n  envParameterDefinitions: [{name: A, type: string, \
                     default: a}]\n  variables: {V: x}\n",
                ),
                &[],
            ),
        ),
        (
            "a mixed-case type name in an Environment Template",
            decoding(&doc("extensions: [ENV_PARAMS, EXPR]\n"), &[]),
        ),
        (
            "a mixed-case type name without EXPR",
            decoding(&doc("extensions: [ENV_PARAMS]\n"), &[ET_NEEDS_EXPR]),
        ),
        (
            "a mixed-case type name without ENV_PARAMS",
            decoding(
                &doc(""),
                &[&gate(
                    "environment -> envParameterDefinitions",
                    "envParameterDefinitions",
                )],
            ),
        ),
    ]);
}

// ── §3.2: the environment: form of <StepDependency> ──────────────────

#[test]
fn step_dependency_target_and_required_default() {
    let jt = job_ok(&jt(r#"steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies:
  - dependsOn: A
  - environment: Conda
  - environment: Docker
    required: false
    enableIf: "true"
    parameters: {Image: ubuntu, Tag: "{{Param.T}}"}
  script: {actions: {onRun: {command: x}}}
parameterDefinitions: [{name: T, type: STRING, default: latest}]
"#));
    let deps = jt.steps[1].dependencies.as_ref().unwrap();
    assert_eq!(deps[0], StepDependency::on_step("A"));
    assert_eq!(deps[0].step(), Some("A"));
    assert_eq!(deps[0].environment(), None);
    assert_eq!(deps[1].environment(), Some("Conda"));
    assert_eq!(deps[1].step(), None);
    assert!(deps[1].is_required(), "required defaults to true");
    assert!(deps[1].parameters.is_none());
    assert_eq!(deps[2].environment(), Some("Docker"));
    assert!(!deps[2].is_required());
    assert_eq!(
        deps[2].enable_if,
        Some(openjd_model::template::ExprField::Expression("true".into()))
    );
    let params = &deps[2].parameters.as_ref().unwrap().0;
    assert_eq!(
        params.get("Image"),
        Some(&EnvironmentParameterValue::Literal(serde_json::json!(
            "ubuntu"
        )))
    );
    assert!(matches!(
        params.get("Tag"),
        Some(EnvironmentParameterValue::FormatString(f)) if f.raw() == "{{Param.T}}"
    ));
}

#[test]
fn an_entry_with_two_forms_names_neither() {
    for both in [
        StepDependency {
            environment: Some("E".into()),
            ..StepDependency::on_step("A")
        },
        StepDependency {
            step: Some("A".into()),
            ..StepDependency::on_step("A")
        },
    ] {
        assert_eq!(both.step(), None, "{both:?}");
        assert_eq!(both.environment(), None, "{both:?}");
    }
}

/// §3.2 constraint 1 of an entry, and the `<EnvironmentName>` an
/// `environment:` entry gives (§4.1): not empty, at most 64 characters, or
/// 512 with FEATURE_BUNDLE_1, and no control characters.
#[test]
fn environment_entry_form_and_name() {
    let long_name = "x".repeat(65);
    decode_table(&[
        (
            "c1: exactly one form",
            decoding(
                &jt(
                    r#"steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies:
  - {dependsOn: A, environment: E}
  - {}
  - {dependsOn: A, required: false, parameters: {X: 1}}
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    &depends_on_and_environment("steps[1] -> dependencies[0]"),
                    "steps[1] -> dependencies[1]:\n\tmust have exactly one of 'dependsOn', 'step', or 'environment'.",
                    "steps[1] -> dependencies[2] -> required:\n\t'required' is permitted only with 'environment'.",
                    "steps[1] -> dependencies[2] -> parameters:\n\t'parameters' is permitted only with 'environment'.",
                ],
            ),
        ),
        (
            "the name is checked",
            decoding(
                &jt(&format!(
                    "steps:\n- name: S\n  dependencies:\n  - {{environment: ''}}\n  - {{environment: {long_name}}}\n  - {{environment: \"a\\tb\"}}\n  {RUN}\n"
                )),
                &[
                    "steps[0] -> dependencies[0] -> environment:\n\tmust not be empty.",
                    "steps[0] -> dependencies[1] -> environment:\n\texceeds 64 characters.",
                    "steps[0] -> dependencies[2] -> environment:\n\tcontains control characters.",
                ],
            ),
        ),
        (
            "a 64-character name",
            decoding(
                &jt(&format!(
                    "steps:\n- name: S\n  dependencies: [{{environment: {}}}]\n  {RUN}\n",
                    &long_name[1..]
                )),
                &[],
            ),
        ),
        (
            "FEATURE_BUNDLE_1 raises the name limit",
            decoding(
                &jt_with(
                    "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
                    &format!("steps:\n- name: S\n  dependencies: [{{environment: {long_name}}}]\n  {RUN}\n"),
                ),
                &[],
            ),
        ),
        (
            "a name of a malformed entry is checked too",
            decoding(
                &jt("steps:\n- name: A\n  script: {actions: {onRun: {command: x}}}\n- name: B\n  dependencies: [{dependsOn: A, environment: ''}]\n  script: {actions: {onRun: {command: x}}}\n"),
                &[
                    &depends_on_and_environment("steps[1] -> dependencies[0]"),
                    "steps[1] -> dependencies[0] -> environment:\n\tmust not be empty.",
                ],
            ),
        ),
    ]);
}

// ── §3.2 item 3: environment: entries are not Step dependencies ──────

/// §3.2 item 3: an `environment:` entry is not a Step dependency of the
/// Job. Each row creates the Job and expects each listed Step's
/// `dependsOn` list (`None` when it has none) and, if given, a Step's
/// number of in-edges in the dependency graph.
#[test]
fn environment_entries_are_not_step_dependencies() {
    type Row = (
        String,
        Vec<(usize, Option<Vec<&'static str>>)>,
        Option<(&'static str, usize)>,
    );
    let rows: Vec<(&str, Row)> = vec![
        // A list left empty by dropping `environment:` entries becomes None.
        (
            "in the job",
            (
                jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: A, type: STRING, default: a}]
  variables: {V: v}
steps:
- name: First
  dependencies: [{environment: E, parameters: {A: b}}]
  script: {actions: {onRun: {command: x}}}
- name: Second
  dependencies: [{environment: Conda, required: false}, {dependsOn: First}]
  script: {actions: {onRun: {command: x}}}
"#),
                vec![(0, None), (1, Some(vec!["First"]))],
                Some(("Second", 1)),
            ),
        ),
        // `environment: B` names an (external) Environment, not Step B, so
        // there is no cycle.
        (
            "cycle detection ignores them",
            (
                jt(r#"steps:
- name: A
  dependencies: [{environment: B, required: false}]
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies: [{dependsOn: A}]
  script: {actions: {onRun: {command: x}}}
"#),
                vec![(0, None)],
                None,
            ),
        ),
    ];
    table(&rows, |(src, deps, in_edges)| {
        let jt = job_ok(src);
        let ctx: ValidationContext = jt.default_validation_context();
        let job = create_job(&jt, &[], &JobParameterValues::new(), &ctx).unwrap();
        for (step, expected) in deps {
            match expected {
                None => assert!(job.steps[*step].dependencies.is_none()),
                Some(names) => {
                    let deps = job.steps[*step].dependencies.as_ref().unwrap();
                    assert_eq!(deps.len(), names.len());
                    for (dep, name) in deps.iter().zip(names) {
                        assert_eq!(dep.depends_on, *name);
                    }
                }
            }
        }
        if let Some((step, n)) = in_edges {
            let graph = StepDependencyGraph::new(&job).unwrap();
            assert_eq!(graph.step_node(step).unwrap().in_edges.len(), *n);
        }
    });
}

// ── §3.2 item 2: the step: form of <StepDependency> ──────────────────

#[test]
fn a_step_entry_names_a_step_as_depends_on_does() {
    let jt = job_ok(&two_steps(
        "extensions: [ENV_PARAMS, EXPR]\n",
        "[{step: A}]",
    ));
    let dep = &jt.steps[1].dependencies.as_ref().unwrap()[0];
    assert_eq!(dep.step.as_deref(), Some("A"));
    assert_eq!(dep.depends_on, None);
    assert_eq!(dep.step(), Some("A"));
    assert_eq!(dep.environment(), None);
    // The Job has one dependency graph, and the entry is a `dependsOn`
    // there: the job type has no `step` key.
    let ctx: ValidationContext = jt.default_validation_context();
    let job = create_job(&jt, &[], &JobParameterValues::new(), &ctx).unwrap();
    let deps = job.steps[1].dependencies.as_ref().unwrap();
    assert_eq!(deps.len(), 1);
    assert_eq!(deps[0].depends_on, "A");
    let graph = StepDependencyGraph::new(&job).unwrap();
    assert_eq!(graph.step_node("B").unwrap().in_edges.len(), 1);
    assert_eq!(
        serde_json::to_value(&job.steps[1].dependencies).unwrap(),
        serde_json::json!([{"dependsOn": "A"}])
    );
}

/// §3.2 item 2: the `step` form requires ENV_PARAMS, counts as a form for
/// constraint 1, and has every `dependsOn` rule (pass 6), with or without
/// the extension.
#[test]
fn step_form_rejects() {
    let ext = "extensions: [ENV_PARAMS, EXPR]\n";
    let step_gate = |dep: usize| form_gate(&format!("steps[1] -> dependencies[{dep}]"), "step");
    let (gate_0, gate_1) = (step_gate(0), step_gate(1));
    let env_gate = form_gate("steps[1] -> dependencies[0]", "environment");
    decode_table(&[
        (
            "requires ENV_PARAMS",
            decoding(
                &two_steps("", "[{step: A}]"),
                &[&gate_0],
            ),
        ),
        // The gate does not replace the Step checks of pass 6, which run on
        // a `step` entry as on a `dependsOn` one.
        (
            "without ENV_PARAMS, pass 6 still checks it",
            decoding(
                &two_steps("", "[{step: Z}, {step: B}]"),
                &[
                    "steps[1] -> dependencies[0]:\n\tdependency 'Z' not found.",
                    "steps[1] -> dependencies[1]:\n\tcannot depend on itself.",
                    "JobTemplate: step dependencies contain a cycle.",
                    &gate_0,
                    &gate_1,
                ],
            ),
        ),
        // With another form in the entry, constraint 1 names only the keys
        // the template has, as the `environment` form's does without the
        // extension.
        (
            "without ENV_PARAMS, with dependsOn",
            decoding(
                &two_steps("", "[{step: A, dependsOn: A}]"),
                &[
                    "steps[1] -> dependencies[0]:\n\tmust have exactly one of 'dependsOn' or 'step', not both.",
                    &gate_0,
                ],
            ),
        ),
        // All three keys: the all-forms message, and each form's gate.
        (
            "without ENV_PARAMS, all three forms",
            decoding(
                &two_steps("", "[{step: A, dependsOn: A, environment: E}]"),
                &[
                    "steps[1] -> dependencies[0]:\n\tmust have exactly one of 'dependsOn', 'step', or 'environment', not all three.",
                    &gate_0,
                    &env_gate,
                ],
            ),
        ),
        (
            "c1 counts the step form",
            decoding(
                &two_steps(
                    ext,
                    "\n  - {step: A, dependsOn: A}\n  - {step: A, environment: E}\n  - {step: A, dependsOn: A, environment: E}\n  - {step: A, required: false, enableIf: true, parameters: {X: 1}}",
                ),
                &[
                    "steps[1] -> dependencies[0]:\n\tmust have exactly one of 'dependsOn', 'step', or 'environment', not both 'dependsOn' and 'step'.",
                    "steps[1] -> dependencies[1]:\n\tmust have exactly one of 'dependsOn', 'step', or 'environment', not both 'step' and 'environment'.",
                    "steps[1] -> dependencies[2]:\n\tmust have exactly one of 'dependsOn', 'step', or 'environment', not all three.",
                    "steps[1] -> dependencies[3] -> required:\n\t'required' is permitted only with 'environment'.",
                    "steps[1] -> dependencies[3] -> enableIf:\n\t'enableIf' is permitted only with 'environment'.",
                    "steps[1] -> dependencies[3] -> parameters:\n\t'parameters' is permitted only with 'environment'.",
                ],
            ),
        ),
        // Self (which, as for `dependsOn`, is also a cycle), unknown, and a
        // duplicate across the two forms.
        (
            "self, unknown and a duplicate across the forms",
            decoding(
                &two_steps(ext, "[{step: B}, {step: Z}, {dependsOn: A}, {step: A}]"),
                &[
                    "steps[1] -> dependencies[0]:\n\tcannot depend on itself.",
                    "steps[1] -> dependencies[1]:\n\tdependency 'Z' not found.",
                    "steps[1] -> dependencies[3]:\n\tduplicate dependency 'A'.",
                    "JobTemplate: step dependencies contain a cycle.",
                ],
            ),
        ),
        // Two `step` entries naming one Step are duplicates too.
        (
            "two step entries naming one Step",
            decoding(
                &two_steps(ext, "[{step: A}, {step: A}]"),
                &["steps[1] -> dependencies[1]:\n\tduplicate dependency 'A'."],
            ),
        ),
        // One dependency graph: a cycle through both forms.
        (
            "a cycle through both forms",
            decoding(
                &format!(
                    "specificationVersion: jobtemplate-2023-09\n{ext}name: J\nsteps:\n\
                     - name: A\n  dependencies: [{{step: B}}]\n  script: {{actions: {{onRun: {{command: x}}}}}}\n\
                     - name: B\n  dependencies: [{{dependsOn: A}}]\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
                ),
                &["JobTemplate: step dependencies contain a cycle."],
            ),
        ),
    ]);
}

// ── A present null ───────────────────────────────────────────────────

/// A key present with `null` is a decode error at the key, with or without
/// ENV_PARAMS, so a `null` cannot hide a key that pass 11 rejects or a form
/// that §3.2 constraint 1 counts. `enableIf` keeps its `null` instead
/// (`ExprField::Null`). Each row is the text after the head, the path of
/// the key and the type the error expects.
#[test]
fn a_present_null_is_a_decode_error() {
    let steps = |dep: &str| {
        format!("steps:\n- name: A\n  {RUN}\n- name: B\n  dependencies: [{dep}]\n  {RUN}\n")
    };
    let job_env =
        |field: &str| format!("jobEnvironments:\n- {{name: E, {field}: null, {VARS}}}\n{STEP}");
    let step_env = |field: &str| {
        format!("steps:\n- name: S\n  stepEnvironments: [{{name: SE, {field}: null, {VARS}}}]\n  {RUN}\n")
    };
    let rows: Vec<(String, &str, &str)> = vec![
        (
            steps("{dependsOn: null}"),
            "steps[1] -> dependencies[0] -> dependsOn",
            "a string",
        ),
        (
            steps("{dependsOn: A, step: null}"),
            "steps[1] -> dependencies[0] -> step",
            "a string",
        ),
        (
            steps("{dependsOn: A, environment: null}"),
            "steps[1] -> dependencies[0] -> environment",
            "a string",
        ),
        (
            steps("{dependsOn: A, required: null}"),
            "steps[1] -> dependencies[0] -> required",
            "a boolean",
        ),
        (
            steps("{dependsOn: A, parameters: null}"),
            "steps[1] -> dependencies[0] -> parameters",
            "a map",
        ),
        (
            job_env("activation"),
            "jobEnvironments[0] -> activation",
            "string or map",
        ),
        (
            job_env("envParameterDefinitions"),
            "jobEnvironments[0] -> envParameterDefinitions",
            "a sequence",
        ),
        (
            job_env("hostRequirements"),
            "jobEnvironments[0] -> hostRequirements",
            "struct HostRequirements",
        ),
        (
            job_env("exclusiveGroup"),
            "jobEnvironments[0] -> exclusiveGroup",
            "a string",
        ),
        (
            step_env("activation"),
            "steps[0] -> stepEnvironments[0] -> activation",
            "string or map",
        ),
    ];
    let mut cases = Vec::new();
    for (body, path, expected) in &rows {
        for head in [PLAIN_HEAD, HEAD] {
            cases.push((format!("{head}{body}"), *path, *expected));
        }
    }
    let rows: Vec<(&str, (String, &str, &str))> =
        cases.into_iter().map(|c| ("a present null", c)).collect();
    table(&rows, |(doc, path, expected)| {
        let err = decode_job_template(yaml(doc), Some(ALLOW), &limits())
            .expect_err("a present null is rejected");
        assert_eq!(
            err.to_string(),
            format!(
                "Validation error: 'jobtemplate-2023-09' failed checks: {path}: invalid type: \
                 null, expected {expected}"
            ),
            "{doc}"
        );
    });
    // In an Environment Template too.
    let err = decode_environment_template(
        yaml("specificationVersion: environment-2023-09\nenvironment: {name: E, activation: null, variables: {V: v}}\n"),
        Some(ALLOW),
        &limits(),
    )
    .expect_err("a present null is rejected");
    assert_eq!(
        err.to_string(),
        "Validation error: 'environment-2023-09' failed checks: environment -> activation: \
         invalid type: null, expected string or map"
    );
    // `enableIf: null` decodes, as ExprField::Null, which template
    // validation rejects at the field.
    let doc = jt_step("jobEnvironments:\n- {name: E, enableIf: null, variables: {V: v}}\n");
    let jt: openjd_model::template::JobTemplate =
        serde_json::from_value(yaml(&doc)).expect("deserializes without validation");
    assert_eq!(
        jt.job_environments.unwrap()[0].enable_if,
        Some(openjd_model::template::ExprField::Null)
    );
    job_err(
        &doc,
        &["jobEnvironments[0] -> enableIf:\n\tmust not be null: an expression field of type bool \
           takes a boolean scalar or a string holding one expression (Template Schemas §7.6)."],
    );
}

/// A template's profile is what the document says. Decoding accepts one
/// that lists `ENV_PARAMS` only with the opt-in, so a decoded template has
/// it in its profile only then; a template deserialized directly, without
/// `decode_*`, is not validated, and its profile includes `ENV_PARAMS`.
#[test]
fn a_template_profile_lists_what_the_document_says() {
    let decoded = job_ok(&jt_step(""));
    assert!(decoded.profile().has_extension(ModelExtension::EnvParams));
    let direct: openjd_model::template::JobTemplate =
        serde_json::from_value(yaml(&jt_step(""))).expect("deserializes without validation");
    assert!(direct.profile().has_extension(ModelExtension::EnvParams));
    let et: openjd_model::template::EnvironmentTemplate =
        serde_json::from_value(yaml(&env("name: E"))).expect("deserializes without validation");
    assert!(et.profile().has_extension(ModelExtension::EnvParams));
    let plain = job_ok(&jt_with("EXPR", STEP));
    assert!(!plain.profile().has_extension(ModelExtension::EnvParams));
    assert!(plain.profile().has_extension(ModelExtension::Expr));
}

/// The §3.2 constraint 4 error at `path` for the invalid key `key`.
fn invalid_key(path: &str, key: &str) -> String {
    format!(
        "{path} -> {key}:\n\t'{key}' is not a valid parameter name: it must match \
         [A-Za-z_][A-Za-z0-9_]* and be at most 64 characters (Template Schemas §7.1)."
    )
}

/// The error at `path` for a nested list holding something other than an
/// integer.
fn nested_list(path: &str) -> String {
    format!(
        "{path}:\n\ta nested list may hold only integers or integer strings (LIST[LIST[INT]] is \
         the only nested type)."
    )
}

/// The error at `path` for a list that mixes lists and other values.
fn mixed_list(path: &str) -> String {
    format!(
        "{path}:\n\tmust not mix lists and other values: LIST[LIST[INT]] is the only nested type."
    )
}

#[test]
fn environment_template_accepts_schema() {
    let et = env_ok(
        r#"
specificationVersion: environment-2023-09
$schema: "https://example.com/schema.json"
environment: {name: E, variables: {V: x}}
"#,
    );
    assert_eq!(
        et.schema.as_deref(),
        Some("https://example.com/schema.json")
    );
}

#[test]
fn user_interface_object_type_and_data_flow_are_permitted() {
    // §4.5: permitted, and informational.
    let jt = jt_step(
        r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: STRING, default: a, userInterface: {control: LINE_EDIT, label: Name}}
  - {name: P, type: PATH, default: /a, objectType: FILE, dataFlow: IN}
  - {name: LP, type: "LIST[PATH]", default: [], objectType: DIRECTORY, dataFlow: OUT}
  variables: {V: x}
"#,
    );
    env_ok(&et_head(
        r#"environment:
  name: E
  envParameterDefinitions:
  - {name: A, type: STRING, default: a, userInterface: {control: HIDDEN}}
  - {name: P, type: PATH, default: /a, objectType: DIRECTORY, dataFlow: INOUT}
  variables: {V: x}
"#,
    ));
    job_ok(&jt);
    // They have the shape and constraints of the Job Parameter of the same
    // type: an unknown field, an unknown value, and a control that needs
    // allowedValues are rejected.
    job_err(
        &jt_step(
            r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: STRING, default: a, userInterface: {control: DROPDOWN_LIST}}
  variables: {V: x}
"#,
        ),
        &["jobEnvironments[0] -> envParameterDefinitions[0]:\n\tParameter 'A': DROPDOWN_LIST requires allowedValues."],
    );
}

/// §4.5 item 2: a definition's own constraints, and a literal
/// `default` against its type and constraints, are checked as for a Job
/// Parameter; a list literal's elements are literals, and no type has an
/// object or a null value. A PATH value is used as given and need not be
/// absolute (§4.5 item 3), so a relative literal `default` is no error at
/// any stage.
#[test]
fn definitions_and_literal_defaults() {
    decode_table(&[
        (
            "definition constraints",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: E
  activation: ON_REQUEST
  envParameterDefinitions:
  - {name: A, type: STRING, minLength: 5, maxLength: 2}
  - {name: I, type: INT, minValue: 5, maxValue: 2}
  variables: {V: x}
steps:
- name: S
  dependencies: [{environment: E, parameters: {A: abc, I: 3}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    "jobEnvironments[0] -> envParameterDefinitions[0]:\n\tParameter 'A': minLength (5) > maxLength (2).",
                    "jobEnvironments[0] -> envParameterDefinitions[1]:\n\tParameter 'I': minValue (5) > maxValue (2).",
                    "steps[0] -> dependencies[0] -> parameters -> A:\n\tParameter 'A': value length 3 is less than minimum 5",
                    &below_minimum("steps[0] -> dependencies[0] -> parameters -> I", "I", 3, 5),
                ],
            ),
        ),
        (
            "a literal default against its type and constraints",
            decoding(
                &jt_step(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: S, type: STRING, default: 7}
  - {name: I, type: INT, default: "seven"}
  - {name: Lo, type: INT, default: 0, minValue: 1}
  - {name: Al, type: STRING, default: c, allowedValues: [a, b]}
  - {name: P, type: PATH, default: /toolong, maxLength: 3}
  - {name: L, type: "LIST[INT]", default: [1], minLength: 2}
  - {name: LP, type: "LIST[PATH]", default: [/a/long/path], item: {maxLength: 3}}
  - {name: B, type: BOOL, default: "maybe"}
  variables: {V: x}
"#,
                ),
                &[
                    "jobEnvironments[0] -> envParameterDefinitions[0] -> default:\n\tis not a valid STRING value: invalid type: integer `7`, expected a string",
                    "jobEnvironments[0] -> envParameterDefinitions[1] -> default:\n\tis not a valid INT value: Cannot parse 'seven' as integer",
                    &below_minimum("jobEnvironments[0] -> envParameterDefinitions[2] -> default", "Lo", 0, 1),
                    &not_allowed("jobEnvironments[0] -> envParameterDefinitions[3] -> default", "Al", "c"),
                    "jobEnvironments[0] -> envParameterDefinitions[4] -> default:\n\tParameter 'P': value length 8 exceeds maximum 3",
                    "jobEnvironments[0] -> envParameterDefinitions[5] -> default:\n\tParameter 'L': list length 1 is less than minimum 2",
                    "jobEnvironments[0] -> envParameterDefinitions[6] -> default:\n\tParameter 'LP': item[0] length 12 exceeds maximum 3",
                    "jobEnvironments[0] -> envParameterDefinitions[7] -> default:\n\tis not a valid BOOL value: Invalid bool value: 'maybe'",
                ],
            ),
        ),
        (
            "list literal elements are not format strings",
            decoding(
                &jt_step(
                    r#"parameterDefinitions: [{name: Dir, type: PATH, default: d}]
jobEnvironments:
- name: E
  envParameterDefinitions: [{name: M, type: "LIST[PATH]", default: ["{{RawParam.Dir}}"]}]
  variables: {V: x}
"#,
                ),
                &["jobEnvironments[0] -> envParameterDefinitions[0] -> default[0]:\n\tthe elements of a list literal are literals, not format strings. Write the whole value as one '{{ }}' expression, for example '{{ [RawParam.Dir] }}'."],
            ),
        ),
        (
            "object and null element defaults",
            decoding(
                &jt_step(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: STRING, default: {x: 1}}
  - {name: C, type: "LIST[STRING]", default: [a, null]}
  variables: {V: x}
"#,
                ),
                &[
                    "jobEnvironments[0] -> envParameterDefinitions[0] -> default:\n\tmust not be an object: no parameter type has an object value.",
                    "jobEnvironments[0] -> envParameterDefinitions[1] -> default[1]:\n\tmust not be null: no parameter type has a null value.",
                ],
            ),
        ),
        (
            "a relative literal PATH default",
            decoding(
                &jt_step(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: P, type: PATH, default: relative/dir}]
  variables: {V: "{{Env.Param.P}}"}
"#,
                ),
                &[],
            ),
        ),
    ]);
}

/// Errors from decoding, before any validation pass. Like every
/// serde-stage error in this crate, they carry no field path. A string
/// containing `{{` is a format string, so `a{{b` is a format-string error
/// rather than a STRING literal.
#[test]
fn decode_errors() {
    let limits = openjd_model::CallerLimits::default();
    table(
        &[
            (
                "unbalanced braces in a default",
                (
                    jt_step(
                        r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: A, type: STRING, default: "a{{b"}]
  variables: {V: x}
"#,
                    ),
                    "Validation error: 'jobtemplate-2023-09' failed checks: jobEnvironments[0] \
                     -> envParameterDefinitions[0]: Failed to parse interpolation expression at \
                     [1, 4]. Reason: Braces mismatch.\n  a{{b\n   ^~",
                ),
            ),
            (
                "a definition that is not an object",
                (
                    et_head(
                        "environment: {name: E, envParameterDefinitions: [5], variables: {V: x}}\n",
                    ),
                    "Validation error: 'environment-2023-09' failed checks: environment -> \
                     envParameterDefinitions[0]: an Environment parameter definition must be an \
                     object",
                ),
            ),
        ],
        |(doc, expected)| {
            let err = if doc.starts_with(ENV_HEAD) {
                openjd_model::decode_environment_template(yaml(doc), Some(ALLOW), &limits)
                    .unwrap_err()
                    .to_string()
            } else {
                openjd_model::decode_job_template(yaml(doc), Some(ALLOW), &limits)
                    .unwrap_err()
                    .to_string()
            };
            assert_eq!(err, *expected);
        },
    );
}

#[test]
fn null_default_means_no_default() {
    // As for a <JobParameterDefinition>, `default: null` is no default, so
    // the parameter is required (constraint 7).
    let env = r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: A, type: STRING, default: null}]
  variables: {V: x}
"#;
    let jt = job_ok(&jt(&format!(
        "{env}steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {{A: a}}}}]\n  {RUN}\n"
    )));
    let defs = jt.job_environments.as_ref().unwrap()[0]
        .env_parameter_definitions
        .as_ref()
        .unwrap();
    assert!(defs[0].default.is_none());
    job_err(
        &jt_step(env),
        &[&format!(
            "steps[0]:\n\t{}",
            missing_parameters_message("S", "'A' of Environment 'E'")
        )],
    );
}

/// §3.2 constraints 1–4 and 8 of an `environment:` entry: exactly one
/// form, not the Step's own Step Environment, no duplicate entries, at
/// least one and at most 50 `parameters` entries with identifier keys of
/// at most 64 characters, and no `required: false` on a Job Environment.
/// The entry's `environment` is an Environment name: not empty, at most 64
/// characters, or 512 with FEATURE_BUNDLE_1, and no control characters.
#[test]
fn environment_entry_constraints() {
    let params: Vec<String> = (0..51).map(|i| format!("P{i}: v")).collect();
    let (ok, long) = ("K".repeat(64), "K".repeat(65));
    let long_name = "x".repeat(65);
    decode_table(&[
        (
            "c1: exactly one form",
            decoding(
                &jt(
                    r#"steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies:
  - {dependsOn: A, environment: E}
  - {}
  - {dependsOn: A, required: false, parameters: {X: 1}}
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    &depends_on_and_environment("steps[1] -> dependencies[0]"),
                    "steps[1] -> dependencies[1]:\n\tmust have exactly one of 'dependsOn', 'step', or 'environment'.",
                    "steps[1] -> dependencies[2] -> required:\n\t'required' is permitted only with 'environment'.",
                    "steps[1] -> dependencies[2] -> parameters:\n\t'parameters' is permitted only with 'environment'.",
                ],
            ),
        ),
        (
            "c2: must not name its own Step Environment",
            decoding(
                &jt(
                    r#"steps:
- name: S
  stepEnvironments: [{name: SE, variables: {V: x}}]
  dependencies: [{environment: SE}]
  script: {actions: {onRun: {command: x}}}
- name: T
  # Another Step may name it: there it resolves to an external Environment.
  dependencies: [{environment: SE}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &["steps[0] -> dependencies[0] -> environment:\n\tmust not name 'SE', a stepEnvironments entry of the same Step. A Step Environment cannot declare parameters."],
            ),
        ),
        // Duplicate `dependsOn` entries keep their own rule and message.
        (
            "c3: no duplicate environment entries",
            decoding(
                &jt(
                    r#"steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies:
  - {environment: Conda}
  - {dependsOn: A}
  - {environment: Conda, required: false}
  - {dependsOn: A}
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    "steps[1] -> dependencies[3]:\n\tduplicate dependency 'A'.",
                    "steps[1] -> dependencies[2] -> environment:\n\tduplicate environment dependency 'Conda'.",
                ],
            ),
        ),
        (
            "c4: parameters count and keys",
            decoding(
                &jt(
                    r#"steps:
- name: S
  dependencies:
  - {environment: E1, parameters: {}}
  - {environment: E2, parameters: {"not-an-id": a, "9x": b}}
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    "steps[0] -> dependencies[0] -> parameters:\n\tif provided, must contain at least one entry.",
                    &invalid_key("steps[0] -> dependencies[1] -> parameters", "9x"),
                    &invalid_key("steps[0] -> dependencies[1] -> parameters", "not-an-id"),
                ],
            ),
        ),
        (
            "c4: at most fifty parameters entries",
            decoding(
                &jt(&format!(
                    "steps:\n- name: S\n  dependencies:\n  - environment: Ext\n    parameters: {{{}}}\n  {RUN}\n",
                    params.join(", ")
                )),
                &["steps[0] -> dependencies[0] -> parameters:\n\tmust not contain more than 50 entries."],
            ),
        ),
        (
            "c4: a key is at most 64 characters",
            decoding(
                &jt(&format!(
                    "steps:\n- name: S\n  dependencies: [{{environment: Ext, parameters: {{{ok}: a, {long}: b}}}}]\n  {RUN}\n"
                )),
                &[&invalid_key("steps[0] -> dependencies[0] -> parameters", &long)],
            ),
        ),
        (
            "c8: required false on a Job Environment",
            decoding(
                &jt(
                    r#"jobEnvironments: [{name: E, variables: {V: x}}]
steps:
- name: S
  dependencies: [{environment: E, required: false}]
  script: {actions: {onRun: {command: x}}}
- name: T
  # `required: true` is allowed, and `required: false` on an external
  # Environment is the common case.
  dependencies: [{environment: E, required: true}, {environment: Ext, required: false}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &["steps[0] -> dependencies[0] -> required:\n\tmust not be false: 'E' is a jobEnvironments entry, which is always present."],
            ),
        ),
        (
            "the name is an Environment name",
            decoding(
                &jt(&format!(
                    r#"steps:
- name: S
  dependencies:
  - {{environment: "", required: false}}
  - {{environment: {long_name}, required: false}}
  - {{environment: "a\nb", required: false}}
  - {{environment: "{}", required: false}}
  script: {{actions: {{onRun: {{command: x}}}}}}
"#,
                    "y".repeat(64)
                )),
                &[
                    "steps[0] -> dependencies[0] -> environment:\n\tmust not be empty.",
                    "steps[0] -> dependencies[1] -> environment:\n\texceeds 64 characters.",
                    "steps[0] -> dependencies[2] -> environment:\n\tcontains control characters.",
                ],
            ),
        ),
        // FEATURE_BUNDLE_1 raises the limit to 512, as for an Environment name.
        (
            "FEATURE_BUNDLE_1 raises the name limit",
            decoding(
                &format!(
                    "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, FEATURE_BUNDLE_1]\nname: J\nsteps:\n- name: S\n  dependencies: [{{environment: {long_name}}}]\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
                ),
                &[],
            ),
        ),
    ]);
}

/// §3.2 last paragraph: no parameter type has a null or an object value,
/// a nested list is a LIST[LIST[INT]] (only integers, not mixed with
/// other values), and a list literal `default` is decoded as a Job
/// Parameter's `default` is. The literal forms the Job Parameter `default`
/// decoders accept are accepted for an Environment parameter and an
/// external entry too.
#[test]
fn literal_forms() {
    let entry = "steps[0] -> dependencies[0] -> parameters";
    let at = |key: &str| format!("{entry} -> {key}");
    decode_table(&[
        (
            "null and object",
            decoding(
                &jt(
                    r#"steps:
- name: S
  dependencies:
  - environment: Ext
    parameters: {O: {a: 1}, N: null}
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    "steps[0] -> dependencies[0] -> parameters -> N:\n\tmust not be null: no parameter type has a null value.",
                    "steps[0] -> dependencies[0] -> parameters -> O:\n\tmust not be an object: no parameter type has an object value.",
                ],
            ),
        ),
        // Bools and lists are fine; objects, and lists nested beyond
        // LIST[LIST[INT]], are not.
        (
            "nested beyond LIST[LIST[INT]] and object elements",
            decoding(
                &jt(
                    r#"steps:
- name: S
  dependencies:
  - environment: Ext
    parameters:
      B: true
      L: [a, b]
      LL: [[1, "2"]]
      Deep: [[1, [2]]]
      Mixed: [[a]]
      ObjEl: [{a: 1}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    &nested_list(&at("Deep[0][1]")),
                    &nested_list(&at("Mixed[0][0]")),
                    "steps[0] -> dependencies[0] -> parameters -> ObjEl[0]:\n\tmust not be an object: no parameter type has an object value.",
                ],
            ),
        ),
        (
            "nested list floats",
            decoding(
                &jt(
                    r#"steps:
- name: S
  dependencies: [{environment: Ext, parameters: {P: [[1.5, 2]]}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[&nested_list(&at("P[0][0]"))],
            ),
        ),
        (
            "a list mixing lists and other values",
            decoding(
                &jt(
                    r#"steps:
- name: S
  dependencies: [{environment: Ext, parameters: {A: [1, [2]], B: [[1], "a"]}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[&mixed_list(&at("A")), &mixed_list(&at("B"))],
            ),
        ),
        (
            "list defaults are decoded as a Job Parameter's",
            decoding(
                &jt_step(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: LS, type: "LIST[STRING]", default: [5]}
  - {name: LP, type: "LIST[PATH]", default: [true]}
  - {name: LI, type: "LIST[INT]", default: [1.5]}
  - {name: LF, type: "LIST[FLOAT]", default: ["x"]}
  - {name: LB, type: "LIST[BOOL]", default: ["maybe"]}
  - {name: LL, type: "LIST[LIST[INT]]", default: [[1.5]]}
  - {name: NotList, type: "LIST[STRING]", default: 5}
  variables: {V: x}
"#,
                ),
                &[
                    "jobEnvironments[0] -> envParameterDefinitions[0] -> default:\n\tis not a valid LIST[STRING] value: invalid type: integer `5`, expected a string",
                    "jobEnvironments[0] -> envParameterDefinitions[1] -> default:\n\tis not a valid LIST[PATH] value: invalid type: boolean `true`, expected a string",
                    "jobEnvironments[0] -> envParameterDefinitions[2] -> default:\n\tis not a valid LIST[INT] value: Expected integer, got float: 1.5",
                    "jobEnvironments[0] -> envParameterDefinitions[3] -> default:\n\tis not a valid LIST[FLOAT] value: Cannot parse 'x' as float",
                    "jobEnvironments[0] -> envParameterDefinitions[4] -> default:\n\tis not a valid LIST[BOOL] value: Invalid bool value: 'maybe'",
                    "jobEnvironments[0] -> envParameterDefinitions[5] -> default:\n\tis not a valid LIST[LIST[INT]] value: Expected integer, got float: 1.5",
                    "jobEnvironments[0] -> envParameterDefinitions[6] -> default:\n\tis not a valid LIST[STRING] value: invalid type: integer `5`, expected a sequence",
                ],
            ),
        ),
        // The LIST[LIST[INT]] `default` decoder (FlexInt) accepts an
        // integer, an integer-valued float, and an integer string with
        // surrounding whitespace; template validation accepts the same for
        // an external entry.
        (
            "nested list elements follow the LIST[LIST[INT]] decoder",
            decoding(
                &jt(r#"steps:
- name: S
  dependencies: [{environment: Ext, parameters: {P: [[1, 2.0, " 5", "7"]]}}]
  script: {actions: {onRun: {command: x}}}
"#),
                &[],
            ),
        ),
        // FlexInt and FlexFloat trim, so a Job Parameter `default` of " 3 "
        // is valid; the same literal is valid for an Environment parameter.
        (
            "padded numeric strings",
            decoding(
                &jt(r#"parameterDefinitions:
- {name: N, type: INT, default: " 3 "}
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: N, type: INT, default: " 3 ", minValue: 3}
  - {name: F, type: FLOAT, default: " 1.5 ", maxValue: 1.5}
  - {name: L, type: "LIST[INT]", default: [" 3 "]}
  - {name: LL, type: "LIST[LIST[INT]]", default: [[" 3 "]]}
  - {name: M, type: INT, default: 0}
  variables: {V: x}
steps:
- name: S
  dependencies: [{environment: E, parameters: {M: "3 "}}]
  script: {actions: {onRun: {command: x}}}
"#),
                &[],
            ),
        ),
    ]);
}

/// Each row is one mistake; the checks that would only restate it are
/// skipped, so only that mistake's own errors are reported.
#[test]
fn one_mistake_gives_one_error() {
    decode_table(&[
        // Gated `envParameterDefinitions`: its contents are not checked too.
        (
            "gated envParameterDefinitions",
            decoding(
                &format!(
                    "specificationVersion: jobtemplate-2023-09\nname: J\njobEnvironments: [{{name: E, envParameterDefinitions: [], variables: {{V: x}}}}]\n{STEP}"
                ),
                &[&gate(
                    "jobEnvironments[0] -> envParameterDefinitions",
                    "envParameterDefinitions",
                )],
            ),
        ),
        // Gated `environment:` entry: its name is not checked too.
        (
            "gated environment entry",
            decoding(
                &format!(
                    "specificationVersion: jobtemplate-2023-09\nname: J\nsteps:\n- name: S\n  dependencies: [{{environment: \"\"}}]\n  {RUN}\n"
                ),
                &[&form_gate("steps[0] -> dependencies[0]", "environment")],
            ),
        ),
        // A `stepEnvironments` entry's definitions are not checked too.
        (
            "definitions on a stepEnvironments entry",
            decoding(
                &jt(
                    r#"steps:
- name: S
  stepEnvironments: [{name: SE, envParameterDefinitions: [], variables: {V: x}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &["steps[0] -> stepEnvironments[0] -> envParameterDefinitions:\n\tis not permitted on a stepEnvironments entry; only a jobEnvironments entry or an Environment Template's environment may declare parameters."],
            ),
        ),
        // An invalid key's value is not checked too.
        (
            "an invalid key",
            decoding(
                &jt(
                    r#"steps:
- name: S
  dependencies: [{environment: Ext, parameters: {"9x": null}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[&invalid_key("steps[0] -> dependencies[0] -> parameters", "9x")],
            ),
        ),
        // A null inside a nested list is not also a nested-list type error.
        (
            "a null in a nested list",
            decoding(
                &jt(
                    r#"steps:
- name: S
  dependencies: [{environment: Ext, parameters: {A: [[null]]}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &["steps[0] -> dependencies[0] -> parameters -> A[0][0]:\n\tmust not be null: no parameter type has a null value."],
            ),
        ),
        // A format string inside a list literal is not also a type error.
        (
            "a format string in a list literal",
            decoding(
                &jt_step(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: L, type: "LIST[INT]", default: ["{{x}}"]}]
  variables: {V: x}
"#,
                ),
                &["jobEnvironments[0] -> envParameterDefinitions[0] -> default[0]:\n\tthe elements of a list literal are literals, not format strings. Write the whole value as one '{{ }}' expression, for example '{{ [RawParam.Dir] }}'."],
            ),
        ),
        // An empty map for an Environment that declares nothing is only a
        // constraint 4 error.
        (
            "empty parameters for an Environment that declares none",
            decoding(
                &jt(
                    r#"jobEnvironments: [{name: E, variables: {V: x}}]
steps:
- name: S
  dependencies: [{environment: E, parameters: {}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &["steps[0] -> dependencies[0] -> parameters:\n\tif provided, must contain at least one entry."],
            ),
        ),
        // A malformed entry's values are not checked by pass 8 too.
        (
            "a malformed entry's values",
            decoding(
                &jt(
                    r#"steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies: [{dependsOn: A, environment: X, parameters: {P: "{{Param.Nope}}"}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[&depends_on_and_environment("steps[1] -> dependencies[0]")],
            ),
        ),
        (
            "a malformed entry does not also fail constraint 7",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: R, type: STRING}]
  variables: {V: x}
steps:
- name: A
  dependencies: [{environment: E, parameters: {R: r}}]
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies: [{dependsOn: A, environment: E, parameters: {R: r}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[&depends_on_and_environment("steps[1] -> dependencies[0]")],
            ),
        ),
        // Only constraint 1 is reported; `required: false` (constraint 8)
        // and the undeclared key (constraint 5) are not checked on such an
        // entry.
        (
            "a malformed entry's environment half",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: R, type: STRING, default: r}]
  variables: {V: x}
steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies: [{dependsOn: A, environment: E, required: false, parameters: {Q: x}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[&depends_on_and_environment("steps[1] -> dependencies[0]")],
            ),
        ),
        // Its Environment name is still checked, as its own mistake.
        (
            "a malformed entry's environment name",
            decoding(
                &jt(
                    r#"steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies: [{dependsOn: A, environment: ""}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    &depends_on_and_environment("steps[1] -> dependencies[0]"),
                    "steps[1] -> dependencies[0] -> environment:\n\tmust not be empty.",
                ],
            ),
        ),
        // A null value for a Job Environment parameter fails the form
        // check, which stops the definition check from reporting it again;
        // a RANGE_EXPR definition's literal default is checked as a Job
        // Parameter's is, once.
        (
            "a rejected value",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: STRING, default: a}
  - {name: R, type: RANGE_EXPR, default: "bad"}
  variables: {V: x}
steps:
- name: S
  dependencies: [{environment: E, parameters: {A: null}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    "jobEnvironments[0] -> envParameterDefinitions[1] -> default:\n\tis not a valid RANGE_EXPR value: Value 'bad' is not a valid range expression: Expected integer in 'bad'",
                    "steps[0] -> dependencies[0] -> parameters -> A:\n\tmust not be null: no parameter type has a null value.",
                ],
            ),
        ),
        (
            "a mixed list",
            decoding(
                &jt(
                    r#"steps:
- name: S
  dependencies: [{environment: Ext, parameters: {L: [[1.5], 2]}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[&mixed_list("steps[0] -> dependencies[0] -> parameters -> L")],
            ),
        ),
        // A duplicated Job Environment name: constraint 7 reports once.
        (
            "a duplicated Job Environment name",
            decoding(
                &jt_step(
                    r#"jobEnvironments:
- {name: E, envParameterDefinitions: [{name: X, type: STRING}], variables: {V: x}}
- {name: E, envParameterDefinitions: [{name: X, type: STRING}], variables: {V: x}}
"#,
                ),
                &[
                    "jobEnvironments[1]:\n\tduplicate environment name: 'E'",
                    &format!("steps[0]:\n\t{}", missing_parameters_message("S", "'X' of Environment 'E'")),
                ],
            ),
        ),
        // A malformed entry adds no edge to the Step dependency graph, so
        // no cycle is reported with it.
        (
            "a malformed entry adds no cycle edge",
            decoding(
                &jt(r#"steps:
- name: S1
  dependencies: [{dependsOn: S2, environment: E}]
  script: {actions: {onRun: {command: x}}}
- name: S2
  dependencies: [{dependsOn: S1}]
  script: {actions: {onRun: {command: x}}}
"#),
                &[&depends_on_and_environment("steps[0] -> dependencies[0]")],
            ),
        ),
    ]);
}

/// §3.2 constraint 4: an entry may supply 50 parameters, each for a
/// declared parameter.
#[test]
fn an_entry_may_supply_fifty_parameters() {
    let defs: Vec<String> = (0..50)
        .map(|i| format!("{{name: P{i}, type: STRING, default: x}}"))
        .collect();
    let params: Vec<String> = (0..50).map(|i| format!("P{i}: y")).collect();
    job_ok(&jt(&format!(
        "jobEnvironments:\n- name: E\n  envParameterDefinitions: [{}]\n  variables: {{V: x}}\n\
         steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {{{}}}}}]\n  {RUN}\n",
        defs.join(", "),
        params.join(", ")
    )));
}

/// §4.5 item 4: a literal RANGE_EXPR entry value is checked against
/// `maxLength` as written, not only in canonical form.
#[test]
fn a_literal_range_expr_value_is_checked_as_written() {
    job_err(
        &jt(&format!(
            "jobEnvironments:\n- name: E\n  \
             envParameterDefinitions: [{{name: R, type: RANGE_EXPR, maxLength: 3, default: '1'}}]\n  \
             variables: {{V: x}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {{R: '1,2,3'}}}}]\n  {RUN}\n"
        )),
        &["steps[0] -> dependencies[0] -> parameters -> R:\n\tParameter 'R': value '1,2,3' length 5 exceeds maximum 3"],
    );
}

/// Each `environment:` entry's checks read that entry's own `enableIf`,
/// whatever its index (§3.2 constraints 5 to 7, §7.6 rule 5), and an entry
/// whose `enableIf` is not known gets no constraint 5 or 6 check.
#[test]
fn each_entry_is_checked_with_its_own_enable_if() {
    let envs = "parameterDefinitions: [{name: B, type: BOOL, default: true}]\n\
                jobEnvironments:\n- {name: F, activation: ON_REQUEST, variables: {V: x}}\n\
                - {name: E, activation: ON_REQUEST, envParameterDefinitions: [{name: P, type: STRING}], \
                variables: {V: x}}\n";
    let doc = |deps: &str| {
        jt(&format!(
            "{envs}steps:\n- name: S\n  dependencies: {deps}\n  {RUN}\n"
        ))
    };
    decode_table(&[
        (
            "constraint 7 reads the second entry's enableIf",
            decoding(
                &doc("[{environment: F, enableIf: false}, {environment: E, enableIf: true}]"),
                &[&format!("steps[0]:\n\t{}", missing_parameters_message("S", "'P' of Environment 'E'"))],
            ),
        ),
        (
            "constraint 5 reads the second entry's enableIf",
            decoding(
                &doc("[{environment: F, enableIf: false}, {environment: E, parameters: {P: x, Q: x}}]"),
                &["steps[0] -> dependencies[1] -> parameters -> Q:\n\tStep 'S' supplies parameter 'Q' \
                   to Environment 'E', which declares no such parameter. Declared: P."],
            ),
        ),
        (
            "an entry whose enableIf is not known gets no constraint 5 check",
            decoding(
                &doc("[{environment: E, enableIf: Param.B, parameters: {P: x, Q: x}}]"),
                &[],
            ),
        ),
    ]);
}

/// §4.5: a list literal's elements are literals, so one holding `{{`
/// anywhere is an error.
#[test]
fn a_list_literal_element_with_braces_inside_is_an_error() {
    job_err(
        &jt(&format!(
            "jobEnvironments:\n- name: E\n  envParameterDefinitions: [{{name: L, type: \"LIST[STRING]\", \
             default: [\"a{{{{X}}}}\"]}}]\n  variables: {{V: x}}\n{STEP}"
        )),
        &["jobEnvironments[0] -> envParameterDefinitions[0] -> default[0]:\n\tthe elements of a list \
           literal are literals, not format strings. Write the whole value as one '{{ }}' expression, \
           for example '{{ [RawParam.Dir] }}'."],
    );
}

/// §3.3.2.1: the one-value cap of `attr.worker.os.family` applies to its
/// `allOf` only, so an `anyOf` expression with two values is valid.
#[test]
fn the_single_value_cap_is_for_all_of_only() {
    job_ok(&jt(
        "steps:\n- name: S\n  hostRequirements:\n    attributes: [{name: attr.worker.os.family, \
         anyOf: \"{{ ['linux', 'windows'] }}\"}]\n  script: {actions: {onRun: {command: x}}}\n",
    ));
}
