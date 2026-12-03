// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` Step-side selection at template validation: `activation`
//! (Template Schemas §4 item 4), the `environment:` entry's `enableIf`
//! (§3.2 item 3.2, constraint 9, the checked-at paragraph), constraint 7 over
//! each Step's Environment set, `Job.EnvNames` (§7.3.1), the `WRAP_ACTIONS`
//! single-layer rule over each Step's set, and the
//! `<nonnegativefloatstring>` erratum (§3.3.1).
//!
//! Job creation of the same features is in
//! `test_env_params_selection_at_job_creation.rs`.

use openjd_model::template::{EnvironmentActivation, ExprField};
use openjd_model::{decode_job_template, CallerLimits};

use crate::env_params_common::{
    always_disabled, at, decode_table, decoding, doc_expect, gate, job_ok, jt,
    missing_parameters_message, table, two_wrap_layers, wrap_env, wrap_job, yaml, ALLOW,
    DISABLED_NOTE, HEAD, PLAIN_HEAD, RUN,
};

/// Job Environment `Lic`, `ON_REQUEST` with `Product` without a default;
/// Step `Render` requests it and supplies `Product`, Step `Encode` does not.
fn on_request_license() -> String {
    jt(r#"jobEnvironments:
- name: Lic
  activation: ON_REQUEST
  envParameterDefinitions: [{name: Product, type: STRING}]
  variables: {V: v}
steps:
- name: Render
  dependencies: [{environment: Lic, parameters: {Product: maya}}]
  script: {actions: {onRun: {command: x}}}
- name: Encode
  script: {actions: {onRun: {command: x}}}
"#)
}

/// The body of a Job Template whose Step S has an entry for `Conda`
/// with `enableIf: ENABLE`.
const ENABLE_IF: &str = r#"parameterDefinitions:
- {name: Mode, type: STRING, default: "on"}
- {name: Count, type: INT, default: 1}
- {name: Dir, type: PATH, default: d}
jobEnvironments:
- name: Conda
  envParameterDefinitions: [{name: Packages, type: STRING, default: numpy}]
  variables: {V: v}
steps:
- name: S
  let: ["wanted = Param.Mode == 'on' and 'Docker' not in Job.EnvNames"]
  parameterSpace:
    taskParameterDefinitions: [{name: F, type: INT, range: "1-2"}]
  dependencies:
  - environment: Conda
    enableIf: ENABLE
  script: {actions: {onRun: {command: x}}}
"#;

/// [`ENABLE_IF`] with `from` replaced by `to`, as a Job Template.
fn enable_if_with(from: &str, to: &str) -> String {
    jt(&ENABLE_IF.replace(from, to))
}

fn enable_if(value: &str) -> String {
    enable_if_with("ENABLE", value)
}

/// The path of [`ENABLE_IF`]'s entry's `enableIf`.
const ENTRY_ENABLE_IF: &str = "steps[0] -> dependencies[0] -> enableIf";

fn env_names_in(field_yaml: &str, exts: &str) -> String {
    format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [{exts}]\nname: J\n\
         jobEnvironments:\n- {{name: E, variables: {{V: v}}}}\nsteps:\n- name: S\n{field_yaml}\n  \
         script: {{actions: {{onRun: {{command: x, args: [\"{{{{ Job.EnvNames }}}}\"]}}}}}}\n"
    )
}

// ── §4 item 4: activation ────────────────────────────────────────────

#[test]
fn activation_decodes_and_defaults_to_by_default() {
    let jt = job_ok(&jt(r#"jobEnvironments:
- {name: A, variables: {V: v}}
- {name: B, activation: ALWAYS, variables: {V: v}}
- {name: C, activation: ON_REQUEST, variables: {V: v}}
- {name: D, activation: BY_DEFAULT, variables: {V: v}}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
"#));
    let envs = jt.job_environments.as_ref().unwrap();
    // §4 item 4: an omitted activation is BY_DEFAULT.
    assert_eq!(envs[0].activation, None);
    assert_eq!(envs[0].activation(), EnvironmentActivation::ByDefault);
    assert_eq!(envs[1].activation, Some(EnvironmentActivation::Always));
    assert_eq!(envs[2].activation(), EnvironmentActivation::OnRequest);
    assert_eq!(envs[3].activation, Some(EnvironmentActivation::ByDefault));
    assert_eq!(EnvironmentActivation::Always.as_str(), "ALWAYS");
    assert_eq!(EnvironmentActivation::ByDefault.as_str(), "BY_DEFAULT");
    assert_eq!(EnvironmentActivation::OnRequest.as_str(), "ON_REQUEST");
    assert_eq!(
        EnvironmentActivation::default(),
        EnvironmentActivation::ByDefault
    );
}
#[test]
fn an_unrecognized_activation_is_rejected() {
    // Constraint 1; the enum is case-sensitive, as other 2023-09 enums are,
    // and `ALL` and `ONLY_REQUESTED` are not recognized.
    for value in [
        "SOMETIMES",
        "always",
        "by_default",
        "By_Default",
        "BYDEFAULT",
        "on_request",
        "ALL",
        "ONLY_REQUESTED",
    ] {
        let src = format!(
            "{HEAD}jobEnvironments:\n- {{name: A, activation: {value}, variables: {{V: v}}}}\n\
             steps:\n- name: S\n  {RUN}\n"
        );
        let err = decode_job_template(yaml(&src), Some(ALLOW), &CallerLimits::default())
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            format!(
                "Validation error: 'jobtemplate-2023-09' failed checks: jobEnvironments[0] \
                 -> activation: unknown variant `{value}`, expected one of `ALWAYS`, `BY_DEFAULT`, `ON_REQUEST`"
            )
        );
    }
}
/// §4 item 4: `activation` requires `ENV_PARAMS`, in a Job Template and in
/// an Environment Template, and is not permitted on a Step Environment.
#[test]
fn activation_is_rejected_where_not_permitted() {
    decode_table(&[
        (
            "job template without ENV_PARAMS",
            decoding(
                &format!(
                    "{PLAIN_HEAD}jobEnvironments:\n\
                     - {{name: A, activation: ON_REQUEST, variables: {{V: v}}}}\nsteps:\n- name: S\n  \
                     {RUN}\n"
                ),
                &[&gate("jobEnvironments[0] -> activation", "activation")],
            ),
        ),
        (
            "environment template without ENV_PARAMS",
            decoding(
                "specificationVersion: environment-2023-09\n\
                 environment: {name: A, activation: ALWAYS, variables: {V: v}}\n",
                &[&gate("environment -> activation", "activation")],
            ),
        ),
        (
            "on a step environment",
            decoding(
                &jt(&format!(
                    "steps:\n- name: S\n  stepEnvironments:\n  \
                     - {{name: A, activation: ALWAYS, variables: {{V: v}}}}\n  {RUN}\n"
                )),
                &[
                    "steps[0] -> stepEnvironments[0] -> activation:\n\tis not permitted on a \
                   stepEnvironments entry, which only its own Step's Sessions enter.",
                ],
            ),
        ),
    ]);
}

// ── §3.2 constraint 7 over each Step's Environment set ───────────────

/// §3.2 constraint 7 over each Step's set: only a requesting Step supplies
/// an `ON_REQUEST` Environment's parameters, and a requesting Step that
/// does not supply them is still rejected; every Step supplies an `ALWAYS`
/// one's; one list names the `BY_DEFAULT` and the requested Environments
/// together; an Environment whose entry's `enableIf` is unknown at template
/// validation is not listed; and the first of duplicate entries supplies.
#[test]
fn constraint_7_over_each_steps_set() {
    let missing = |path: &str, step: &str, list: &str| {
        vec![at(path, &missing_parameters_message(step, list))]
    };
    table(
        &[
            (
                "only requesting steps supply",
                (on_request_license(), vec![]),
            ),
            (
                "a requesting step that does not supply",
                (
                    on_request_license().replace(", parameters: {Product: maya}", ""),
                    missing("steps[0]", "Render", "'Product' of Environment 'Lic'"),
                ),
            ),
            (
                "every step supplies an always environment",
                (
                    on_request_license().replace("activation: ON_REQUEST", "activation: ALWAYS"),
                    missing("steps[1]", "Encode", "'Product' of Environment 'Lic'"),
                ),
            ),
            (
                "by default and requested together",
                (
                    jt(r#"jobEnvironments:
- {name: A, envParameterDefinitions: [{name: X, type: STRING}], variables: {V: v}}
- {name: O, activation: ON_REQUEST, envParameterDefinitions: [{name: Y, type: STRING}], variables: {V: v}}
- {name: P, activation: ON_REQUEST, envParameterDefinitions: [{name: Z, type: STRING}], variables: {V: v}}
steps:
- name: S
  dependencies: [{environment: O}]
  script: {actions: {onRun: {command: x}}}
"#),
                    missing("steps[0]", "S", "'X' of Environment 'A'; 'Y' of Environment 'O'"),
                ),
            ),
            // The Step's entry for A has an `enableIf` that reads
            // `Job.Name`, unknown at template validation, so A is not
            // checked and only B's parameter is reported (§7.6 rule 6).
            (
                "a deferred environment is not listed as missing",
                (
                    jt(r#"jobEnvironments:
- {name: A, envParameterDefinitions: [{name: a, type: STRING}], variables: {V: v}}
- {name: B, envParameterDefinitions: [{name: b, type: STRING}], variables: {V: v}}
steps:
- name: S
  dependencies: [{environment: A, enableIf: "Job.Name == 'J'"}]
  script: {actions: {onRun: {command: x}}}
"#),
                    missing("steps[0]", "S", "'b' of Environment 'B'"),
                ),
            ),
            // The duplicate is reported (constraint 3); the first entry
            // supplies the parameter, so constraint 7 adds nothing.
            (
                "the first of duplicate entries supplies",
                (
                    jt(r#"jobEnvironments:
- {name: A, envParameterDefinitions: [{name: a, type: STRING}], variables: {V: v}}
steps:
- name: S
  dependencies: [{environment: A, parameters: {a: x}}, {environment: A}]
  script: {actions: {onRun: {command: x}}}
"#),
                    vec!["steps[0] -> dependencies[1] -> environment:\n\tduplicate environment dependency 'A'.".to_string()],
                ),
            ),
        ],
        |(doc, expected)| doc_expect(doc, expected),
    );
}

// ── §3.2 item 3.2 and constraint 9: an entry's enableIf ──────────────

#[test]
fn enable_if_decodes_as_an_expression_field() {
    let dep_of = |jt: &openjd_model::template::JobTemplate| {
        jt.steps[0].dependencies.as_ref().unwrap()[0].clone()
    };
    let dep = dep_of(&job_ok(&enable_if("false")));
    assert_eq!(dep.enable_if, Some(ExprField::Bool(false)));
    let dep = dep_of(&job_ok(&enable_if("true")));
    assert_eq!(dep.enable_if, Some(ExprField::Bool(true)));
    let dep = dep_of(&job_ok(&enable_if(r#""wanted and Step.Name == 'S'""#)));
    assert_eq!(
        dep.enable_if,
        Some(ExprField::Expression("wanted and Step.Name == 'S'".into()))
    );
    // A string is never read as a scalar (§7.6 item 1): "true" is the
    // expression `true`, whose value is known only at job creation.
    let dep = dep_of(&job_ok(&enable_if(r#""true""#)));
    assert_eq!(dep.enable_if, Some(ExprField::Expression("true".into())));
    assert_eq!(dep.enable_if.as_ref().unwrap().as_bool(), None);
    let dep = dep_of(&job_ok(&enable_if_with("    enableIf: ENABLE\n", "")));
    assert_eq!(dep.enable_if, None);
}
#[test]
fn an_enable_if_that_is_not_a_scalar_or_a_string_is_a_decode_error() {
    for value in ["[true]", "{a: 1}"] {
        let err = decode_job_template(
            yaml(&enable_if(value)),
            Some(ALLOW),
            &CallerLimits::default(),
        )
        .unwrap_err()
        .to_string();
        assert_eq!(
            err,
            "Validation error: 'jobtemplate-2023-09' failed checks: steps[0] -> dependencies[0] \
             -> enableIf: enableIf must be a boolean, integer, float, or string (an expression field, Template Schemas §7.6)"
        );
    }
}
/// §7.6 and constraint 9: the `enableIf` values template validation
/// rejects, each at its own entry, and the ones it accepts. A scalar must
/// be a boolean, and null is an error, not an omitted field. Rule 1: a
/// format string is a parse error with the hint that an expression field
/// takes no `{{ }}`, but a `{{` inside a string literal is text, and an
/// unrelated parse error gets no hint. Rule 2: no conversion to `bool`;
/// `nulltype` is an error, while `bool?` passes (job creation rejects a
/// `null` result) and a constant `bool` expression is accepted. The scope
/// is a parameter value's (§7.3.2), with the template-scope library, and
/// POSIX path rules whatever the host, where a backslash is an ordinary
/// name character.
#[test]
fn an_entrys_enable_if_at_template_validation() {
    let err = |message: &str| vec![at(ENTRY_ENABLE_IF, message)];
    let not_bool = |kind: &str| {
        err(&format!(
            "the {kind} does not fit type bool: an expression field of type bool takes a \
             boolean scalar or a string holding one expression (Template Schemas §7.6)."
        ))
    };
    let not_null = || {
        err(
            "must not be null: an expression field of type bool takes a boolean scalar or a \
             string holding one expression (Template Schemas §7.6).",
        )
    };
    let has_type = |ty: &str| {
        err(&format!(
            "has type {ty}, which does not fit type bool; an expression field converts no type \
             except int to float (Template Schemas §7.6)."
        ))
    };
    table(&[
        (
            "integer scalar",
            (enable_if("1"), not_bool("integer scalar 1")),
        ),
        (
            "float scalar",
            (enable_if("1.0"), not_bool("float scalar 1.0")),
        ),
        ("null", (enable_if("null"), not_null())),
        ("tilde", (enable_if("~"), not_null())),
        (
            "empty",
            (
                enable_if("").replace("enableIf: \n", "enableIf:\n"),
                not_null(),
            ),
        ),
        (
            "format string",
            (
                enable_if(r#""{{ true }}""#),
                err(
                    "Invalid expression: Set literals are not supported. An expression field \
                     takes an expression without '{{ }}' (Template Schemas §7.6).\n  {{ true \
                     }}\n  ^~~~~~~~~~",
                ),
            ),
        ),
        (
            "text before a format string",
            (
                enable_if(r#""x{{ true }}""#),
                err(
                    "Invalid expression: Syntax error: Unexpected token at the end of an \
                     expression. An expression field takes an expression without '{{ }}' \
                     (Template Schemas §7.6).\n  x{{ true }}\n   ^",
                ),
            ),
        ),
        (
            "braces inside a string literal",
            (enable_if(r#""Param.Mode != '{{x}}'""#), vec![]),
        ),
        (
            "unrelated parse error",
            (
                enable_if(r#""Param.Mode =""#),
                err(
                    "Invalid expression: Syntax error: Unexpected token at the end of an \
                     expression\n  Param.Mode =\n             ^",
                ),
            ),
        ),
        (
            "reported at its own entry",
            (
                jt(&format!(
                    "jobEnvironments:\n- {{name: A, variables: {{V: v}}}}\n\
                     - {{name: B, variables: {{V: v}}}}\nsteps:\n- name: S\n  \
                     dependencies: [{{environment: A}}, {{environment: B, enableIf: \"1\"}}]\n  \
                     {RUN}\n"
                )),
                vec![at(
                    "steps[0] -> dependencies[1] -> enableIf",
                    "has type int, which does not fit type bool; an expression field converts \
                     no type except int to float (Template Schemas §7.6).",
                )],
            ),
        ),
        ("int", (enable_if(r#""Param.Count""#), has_type("int"))),
        ("string", (enable_if(r#""Param.Mode""#), has_type("string"))),
        (
            "bool or string",
            (
                enable_if(r#""Param.Mode if Param.Count > 0 else true""#),
                has_type("bool | string"),
            ),
        ),
        (
            "nulltype",
            (
                enable_if(r#""null""#),
                err("has type nulltype, which does not fit type bool (Template Schemas §7.6)."),
            ),
        ),
        (
            "optional bool",
            (enable_if(r#""null if Param.Count > 5 else true""#), vec![]),
        ),
        ("constant bool", (enable_if(r#""false""#), vec![])),
        (
            "task parameter",
            (
                enable_if(r#""Task.Param.F > 1""#),
                err(
                    "Invalid expression: Undefined variable: 'Task.Param.F'.\n  Task.Param.F > \
                     1\n  ~~~~~~~~~~~^",
                ),
            ),
        ),
        (
            "path parameter",
            (
                enable_if(r#""len(Param.Dir) > 0""#),
                err(
                    "Invalid expression: Undefined variable: 'Param.Dir'. Did you mean: \
                     RawParam.Dir\n  len(Param.Dir) > 0\n      ~~~~~~^~~",
                ),
            ),
        ),
        (
            "parameter value scope",
            (
                enable_if(
                    r#""wanted and Step.Name == 'S' and Job.Name == 'J' and len(RawParam.Dir) > 0""#,
                ),
                vec![],
            ),
        ),
        (
            "host-only function",
            (
                enable_if(r#""apply_path_mapping('/a') == '/a'""#),
                err(
                    "Invalid expression: Unknown function: 'apply_path_mapping'\n  \
                     apply_path_mapping('/a') == '/a'\n  ^~~~~~~~~~~~~~~~~~~~~~~~",
                ),
            ),
        ),
        (
            "posix paths",
            (
                enable_if(r#""path('a/b').with_name('x\\y') == path('q')""#),
                vec![],
            ),
        ),
        // Its value is not checked as well, so an int expression adds no
        // second error.
        (
            "on a dependsOn entry, reported once",
            (
                jt(r#"steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: S
  dependencies: [{dependsOn: A, enableIf: "1"}]
  script: {actions: {onRun: {command: x}}}
"#),
                vec!["steps[1] -> dependencies[0] -> enableIf:\n\t'enableIf' is permitted only with 'environment'.".to_string()],
            ),
        ),
    ], |(doc, expected)| doc_expect(doc, expected));
}

/// §3.2 constraints 3 to 5 apply to an entry as written, whatever its
/// `enableIf`, and a literal `false` entry supplies nothing (§3.2 item
/// 3.2): constraint 5 does not apply to its parameters; it declines a
/// `BY_DEFAULT` Environment, so constraint 7 does not apply to the Step; for
/// an `ALWAYS` Environment it is an error, and the Environment is still
/// checked as entered, with every default; and it requests an `ON_REQUEST`
/// one nothing.
#[test]
fn an_entry_as_written_and_a_literal_false_one() {
    let src = jt(&ENABLE_IF
        .replace(
            "{name: Packages, type: STRING, default: numpy}",
            "{name: Packages, type: STRING}",
        )
        .replace(
            "    enableIf: ENABLE\n",
            "    enableIf: false\n    parameters: {Packages: x}\n",
        ));
    table(
        &[
            (
                "constraint 5 does not apply to a literal false entry",
                (
                    enable_if_with(
                        "    enableIf: ENABLE\n",
                        "    enableIf: false\n    parameters: {Nope: x}\n",
                    ),
                    vec![],
                ),
            ),
            (
                "a literal false entry declines a by default environment",
                (src.clone(), vec![]),
            ),
            (
                "a literal false entry for an always environment",
                (
                    src.replace("- name: Conda\n", "- name: Conda\n  activation: ALWAYS\n"),
                    vec![
                        always_disabled(ENTRY_ENABLE_IF, "S", "'Conda'"),
                        at(
                            "steps[0]",
                            &missing_parameters_message("S", &format!("'Packages' of Environment 'Conda'{DISABLED_NOTE}")),
                        ),
                    ],
                ),
            ),
            (
                "a literal false entry requests nothing",
                (
                    src.replace("- name: Conda\n", "- name: Conda\n  activation: ON_REQUEST\n"),
                    vec![],
                ),
            ),
            (
                "constraint 4 applies to a literal false entry",
                (
                    enable_if_with(
                        "    enableIf: ENABLE\n",
                        "    enableIf: false\n    parameters: {}\n",
                    ),
                    vec!["steps[0] -> dependencies[0] -> parameters:\n\tif provided, must contain at least one entry.".to_string()],
                ),
            ),
            (
                "constraint 3 applies to entries as written",
                (
                    enable_if_with(
                        "    enableIf: ENABLE\n",
                        "    enableIf: \"wanted\"\n  - environment: Conda\n    enableIf: \"not wanted\"\n",
                    ),
                    vec!["steps[0] -> dependencies[1] -> environment:\n\tduplicate environment dependency 'Conda'.".to_string()],
                ),
            ),
        ],
        |(doc, expected)| doc_expect(doc, expected),
    );
}

// ── §7.3.1: Job.EnvNames ─────────────────────────────────────────────

/// §7.3.1: `Job.EnvNames` is a `list[string]`, requires `ENV_PARAMS`, is
/// not in a `default` or the Job's name, and is in every other job-creation
/// and Session scope, of a Job Template and of an Environment Template.
#[test]
fn job_env_names_scope() {
    let et = |exts: &str| {
        format!(
            "specificationVersion: environment-2023-09\nextensions: [{exts}]\nenvironment:\n  \
             name: A\n  script:\n    actions:\n      onEnter: {{command: x, args: [\"{{{{ Job.EnvNames }}}}\"]}}\n"
        )
    };
    let undefined = "Undefined variable: 'Job.EnvNames'.";
    table(&[
        (
            "a list of strings",
            (
                env_names_in(
                    "  let: [\"n = len(Job.EnvNames)\", \"s = Job.EnvNames.join(',')\"]",
                    "ENV_PARAMS, EXPR",
                ),
                vec![],
            ),
        ),
        (
            "no string methods",
            (
                env_names_in("  let: [\"u = Job.EnvNames.upper()\"]", "ENV_PARAMS, EXPR"),
                vec![at(
                    "steps[0] -> let[0]",
                    "Invalid expression in let binding 'u': upper() is not available for \
                     list[string]. Available for: string",
                )],
            ),
        ),
        (
            "requires ENV_PARAMS",
            (
                env_names_in("  let: [\"n = len(Job.EnvNames)\"]", "EXPR"),
                vec![
                    at(
                        "steps[0] -> let[0]",
                        &format!(
                            "Invalid expression in let binding 'n': {undefined} Did you mean: \
                             Job.Name"
                        ),
                    ),
                    at(
                        "steps[0] -> script -> actions -> onRun -> args[0]",
                        &format!(
                            "Failed to parse interpolation expression at [0, 18]. {undefined} \
                             Did you mean: Job.Name"
                        ),
                    ),
                ],
            ),
        ),
        (
            "not in a default or the job name",
            (
                [
                    "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR]\n",
                    r#"name: "J{{ len(Job.EnvNames) }}"
jobEnvironments:
- name: E
  envParameterDefinitions: [{name: N, type: "LIST[STRING]", default: "{{ Job.EnvNames }}"}]
  variables: {V: v}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
"#,
                ]
                .concat(),
                vec![
                    at(
                        "name",
                        &format!(
                            "Failed to parse interpolation expression at [1, 24]. {undefined}"
                        ),
                    ),
                    at(
                        "jobEnvironments[0] -> envParameterDefinitions[0] -> default",
                        &format!(
                            "Failed to parse interpolation expression at [0, 18]. {undefined} \
                             Did you mean: Job.Name"
                        ),
                    ),
                ],
            ),
        ),
        (
            "every other job template scope",
            (
                r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR, FEATURE_BUNDLE_1]
name: J
jobEnvironments:
- name: E
  script:
    let: ["n = Job.EnvNames"]
    actions:
      onEnter: {command: x, args: ["{{ Job.EnvNames }}"], timeout: "{{ len(Job.EnvNames) + 1 }}"}
  variables: {V: "{{ Job.EnvNames.join(',') }}"}
steps:
- name: S
  let: ["k = len(Job.EnvNames)"]
  hostRequirements:
    amounts: [{name: amount.worker.vcpu, min: "{{ len(Job.EnvNames) }}"}]
  parameterSpace:
    taskParameterDefinitions: [{name: F, type: INT, range: "{{ [len(Job.EnvNames)] }}"}]
  dependencies:
  - {environment: E, enableIf: "'E' in Job.EnvNames"}
  stepEnvironments:
  - name: SE
    variables: {V: "{{ Job.EnvNames.join(',') }}"}
  script: {actions: {onRun: {command: x, args: ["{{ Job.EnvNames }}"]}}}
"#
                .to_string(),
                vec![],
            ),
        ),
        ("an environment template", (et("ENV_PARAMS, EXPR"), vec![])),
        (
            "an environment template's job-creation fields",
            (
                [
                    "specificationVersion: environment-2023-09\n\
                     extensions: [ENV_PARAMS, EXPR, FEATURE_BUNDLE_1]\n",
                    r#"environment:
  name: A
  script:
    actions:
      onEnter: {command: x, timeout: "{{ len(Job.EnvNames) + 1 }}"}
"#,
                ]
                .concat(),
                vec![],
            ),
        ),
        (
            "an environment template without ENV_PARAMS",
            (
                et("EXPR"),
                vec![at(
                    "environment -> script -> actions -> onEnter -> args[0]",
                    &format!(
                        "Failed to parse interpolation expression at [0, 18]. {undefined} Did \
                         you mean: Job.Name"
                    ),
                )],
            ),
        ),
    ], |(doc, expected)| doc_expect(doc, expected));
}

// ── RFC 0008: the single-layer rule over each Step's set ─────────────

/// RFC 0008: the single-layer rule over each Step's set, reported at the
/// Step, naming its layers. `ON_REQUEST` wrappers requested by different
/// Steps are one layer each, but two for a Step requesting both. A
/// requested wrapper adds to an `ALWAYS` wrapper, whatever Step
/// Environments that add no layer the Step has, and to a Step Environment
/// wrapper. A literal `false` entry requests nothing, and one whose
/// expression reads a value unknown at template validation (`Job.Name`) is
/// checked at job creation (§7.6 rule 5), while a constant expression is
/// known: the `"true"` entry requests W2. Two `ALWAYS` wrappers are one
/// error for the Step, whatever Step Environments that add none it has.
#[test]
fn the_single_layer_rule_over_each_steps_set() {
    let on_request = [
        wrap_env("W1", "activation: ON_REQUEST"),
        wrap_env("W2", "activation: ON_REQUEST"),
    ];
    let always_and_only = [
        wrap_env("All", "activation: ALWAYS"),
        wrap_env("Only", "activation: ON_REQUEST"),
    ];
    let step_wrap = wrap_env("SW", "description: step").replace('\n', "\n  ");
    let layer = |path: &str, layers: &[&str]| vec![two_wrap_layers(path, layers)];
    table(&[
        (
            "on request wrappers for different steps",
            (
                wrap_job(
                    &on_request,
                    &format!(
                        "- name: A\n  dependencies: [{{environment: W1}}]\n  {RUN}\n\
                         - name: B\n  dependencies: [{{environment: W2}}]\n  {RUN}\n\
                         - name: C\n  {RUN}\n"
                    ),
                ),
                vec![],
            ),
        ),
        (
            "one step requesting both",
            (
                wrap_job(
                    &on_request,
                    &format!(
                        "- name: A\n  dependencies: [{{environment: W1}}, {{environment: W2}}]\n  \
                         {RUN}\n"
                    ),
                ),
                layer("steps[0]", &["'W1'", "'W2'"]),
            ),
        ),
        (
            "always and requested",
            (
                wrap_job(
                    &always_and_only,
                    &format!(
                        "- name: A\n  dependencies: [{{environment: Only}}]\n  {RUN}\n\
                         - name: B\n  {RUN}\n"
                    ),
                ),
                layer("steps[0]", &["'All'", "'Only'"]),
            ),
        ),
        (
            "always and requested with a plain step environment",
            (
                wrap_job(
                    &always_and_only,
                    &format!(
                        "- name: A\n  dependencies: [{{environment: Only}}]\n  stepEnvironments:\n  \
                         - {{name: Plain, variables: {{V: v}}}}\n  {RUN}\n"
                    ),
                ),
                layer("steps[0]", &["'All'", "'Only'"]),
            ),
        ),
        (
            "requested and a step environment wrapper",
            (
                wrap_job(
                    &always_and_only[1..],
                    &format!(
                        "- name: A\n  dependencies: [{{environment: Only}}]\n  stepEnvironments:\n  \
                         {}\n  {RUN}\n",
                        step_wrap.trim_end()
                    ),
                ),
                layer("steps[0]", &["'Only'", "'SW' (stepEnvironments)"]),
            ),
        ),
        (
            "entries not definitely requesting",
            (
                wrap_job(
                    &on_request,
                    &format!(
                        "- name: A\n  dependencies: [{{environment: W1}}, {{environment: W2, \
                         enableIf: false}}]\n  {RUN}\n\
                         - name: B\n  dependencies: [{{environment: W1}}, {{environment: W2, \
                         enableIf: \"Job.Name == 'J'\"}}]\n  {RUN}\n"
                    ),
                ),
                vec![],
            ),
        ),
        (
            "a constant expression requests",
            (
                wrap_job(
                    &on_request,
                    &format!(
                        "- name: A\n  dependencies: [{{environment: W1}}, {{environment: W2, \
                         enableIf: false}}]\n  {RUN}\n\
                         - name: B\n  dependencies: [{{environment: W1}}, {{environment: W2, \
                         enableIf: \"true\"}}]\n  {RUN}\n"
                    ),
                ),
                layer("steps[1]", &["'W1'", "'W2'"]),
            ),
        ),
        (
            "two always wrappers",
            (
                wrap_job(
                    &[
                        wrap_env("W1", "activation: ALWAYS"),
                        wrap_env("W2", "activation: ALWAYS"),
                    ],
                    &format!(
                        "- name: A\n  stepEnvironments:\n  - {{name: Plain, variables: {{V: v}}}}\n  \
                         {RUN}\n"
                    ),
                ),
                layer("steps[0]", &["'W1'", "'W2'"]),
            ),
        ),
    ], |(doc, expected)| doc_expect(doc, expected));
}
