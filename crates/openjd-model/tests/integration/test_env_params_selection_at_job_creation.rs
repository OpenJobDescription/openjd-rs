// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` Step-side selection at job creation (Template Schemas §7.4.1):
//! each Step's Environment set from `activation` and its enabled entries
//! (§4 item 4, §3.2.2), `enableIf` (§3.2 item 3.2), `Job.EnvNames` (§7.3.1),
//! constraint 7 over the set (§3.2 constraint 7), and the `WRAP_ACTIONS`
//! single-layer rule over each Step's set.

use openjd_model::job::{Document, EnvironmentRef, Job};
use openjd_model::{create_job, decode_job_template, CallerLimits};

use crate::env_params_common::{
    always_disabled, assert_errors, create_err, create_ok, entered_own, job_env_ref, job_ok,
    job_params, missing_entry, missing_parameters_message, rendered_values, table, template_ctx,
    two_wrap_layers, yaml, Created, ValidationThenCreation, ALLOW, HEAD, RUN, STEP, WRAP,
};

fn scopes() -> String {
    [
        HEAD,
        r#"jobEnvironments:
- {name: All, variables: {V: v}}
- {name: Only, activation: ON_REQUEST, variables: {V: v}}
- {name: Last, activation: ALWAYS, variables: {V: v}}
steps:
- name: Requests
  dependencies: [{environment: Only}]
  script: {actions: {onRun: {command: x}}}
- name: Plain
  script: {actions: {onRun: {command: x}}}
- name: AlsoRequests
  dependencies: [{environment: Only}]
  script: {actions: {onRun: {command: x}}}
"#,
    ]
    .concat()
}

/// A Job Template whose Step `S` has an entry for the Job Environment
/// `Conda`, of `activation` `SCOPE`, enabled when `Param.Mode` is `on`.
fn enable_if_src() -> String {
    [
        HEAD,
        r#"parameterDefinitions: [{name: Mode, type: STRING, default: "on"}]
jobEnvironments:
- name: Conda
  activation: SCOPE
  envParameterDefinitions: [{name: Packages, type: STRING, default: numpy}]
  variables: {V: v}
steps:
- name: S
  let: ["on = Param.Mode == 'on'"]
  dependencies:
  - environment: Conda
    enableIf: "on"
    parameters: {Packages: ffmpeg}
  script: {actions: {onRun: {command: x}}}
"#,
    ]
    .concat()
}

/// The §3.2 item 3.2 error for Step `S`'s disabled entry `dependencies[0]`
/// naming the `ALWAYS` Job Environment `Conda`.
fn conda_disabled() -> String {
    always_disabled("steps[0] -> dependencies[0] -> enableIf", "S", "'Conda'")
}

/// The constraint 7 error for Step `S` missing the Job Environment
/// `Conda`'s `Packages`.
fn conda_missing() -> String {
    format!(
        "steps[0]:\n\t{}",
        missing_parameters_message("S", "'Packages' of Environment 'Conda'")
    )
}

/// A Job Template whose Step `S` has an entry for the `ON_REQUEST` Job
/// Environment `E` with the `enableIf` `ENABLE`.
fn enable_if_context() -> String {
    [
        HEAD,
        r#"parameterDefinitions: [{name: P, type: STRING, default: 'C:\a\b.txt'}]
jobEnvironments:
- {name: E, activation: ON_REQUEST, variables: {V: v}}
steps:
- name: S
  dependencies: [{environment: E, enableIf: ENABLE}]
  script: {actions: {onRun: {command: x}}}
"#,
    ]
    .concat()
}

fn env_names_of(job: &Job, step: usize, binding: &str) -> serde_json::Value {
    let table = job.steps[step].resolved_symtab.as_ref().unwrap().as_value();
    table
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == binding)
        .map(|e| e["value"].clone())
        .unwrap_or(serde_json::Value::Null)
}

fn env_names() -> String {
    [
        HEAD,
        r#"jobEnvironments:
- {name: J1, variables: {V: v}}
- {name: J2, activation: ON_REQUEST, variables: {V: v}}
steps:
- name: S
  let: ["names = Job.EnvNames.join(',')"]
  stepEnvironments:
  - {name: StepEnv, variables: {V: v}}
  script: {actions: {onRun: {command: x, args: ["{{ names }}"]}}}
"#,
    ]
    .concat()
}

fn wrap(name: &str) -> String {
    format!("- name: {name}\n  activation: ON_REQUEST\n  {WRAP}\n")
}

// ── §4 item 4: each Step's Environment set ───────────────────────────

#[test]
fn a_step_enters_its_always_and_by_default_environments_and_the_on_request_ones_it_requests() {
    let job = create_ok(&scopes(), &[]);
    assert_eq!(
        job.entered_job_environments(&job.steps[0]),
        [job_env_ref("All"), job_env_ref("Only"), job_env_ref("Last")]
    );
    assert_eq!(entered_own(&job, 0), ["All", "Only", "Last"]);
    // The others keep their Job order.
    assert_eq!(
        job.entered_job_environments(&job.steps[1]),
        [job_env_ref("All"), job_env_ref("Last")]
    );
    assert!(job.steps[1].enters_job_environment(&Document::JobTemplate, "All"));
    assert!(!job.steps[1].enters_job_environment(&Document::JobTemplate, "Only"));
    assert!(job.steps[0].enters_job_environment(&Document::JobTemplate, "Only"));
    // An attached Environment of the same name is another Environment.
    assert!(!job.steps[1].enters_job_environment(
        &Document::EnvironmentTemplate {
            index: 0,
            label: None,
        },
        "All"
    ));
    // Equal Job Environment sets (§3.2.2; How Jobs Are Run, Environment
    // Parameters): a Session can go from one Step to the other without exiting
    // or entering a Job Environment.
    assert!(job.steps[0].enters_same_job_environments(&job.steps[2]));
    assert!(!job.steps[0].enters_same_job_environments(&job.steps[1]));
}

/// The statuses are the only record of a Step's Job Environments: no
/// Step serializes an entered list, and a Step read back from its JSON
/// enters the same Job Environments.
#[test]
fn the_steps_environments_serialize_only_as_their_statuses() {
    let job = create_ok(&scopes(), &[]);
    let json = serde_json::to_value(&job).unwrap();
    for (i, step) in job.steps.iter().enumerate() {
        let step_json = json["steps"][i].as_object().unwrap();
        assert!(
            !step_json.contains_key("enteredJobEnvironments"),
            "Step {i}"
        );
        assert!(step_json.contains_key("environmentStatuses"), "Step {i}");
        let back: openjd_model::job::Step =
            serde_json::from_value(json["steps"][i].clone()).unwrap();
        assert_eq!(back, *step, "Step {i}");
        assert_eq!(
            job.entered_job_environments(&back),
            job.entered_job_environments(step),
            "Step {i}"
        );
    }
    assert_eq!(
        job.entered_job_environments(&job.steps[1]),
        [job_env_ref("All"), job_env_ref("Last")]
    );
}

#[test]
fn an_on_request_environments_values_exist_only_for_requesting_steps() {
    let jt = [
        HEAD,
        r#"jobEnvironments:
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
"#,
    ]
    .concat();
    let job = create_ok(&jt, &[]);
    assert_eq!(
        rendered_values(&job.steps[0]),
        ["JobTemplate/Lic: Product=string:maya"]
    );
    assert_eq!(job.steps[1].environment_parameters, None);
    assert_eq!(job.entered_job_environments(&job.steps[1]), []);
}

// ── §3.2 item 3.2: an entry's enableIf at job creation ───────────────

/// §3.2 item 3.2: what Step `S` enters and gets from its entry for the Job
/// Environment `Conda` at job creation. Enabled, the entry requests the
/// `ON_REQUEST` Environment and supplies its value. Disabled, it requests
/// an `ON_REQUEST` one and declines a `BY_DEFAULT` one, so the Step enters
/// neither and gets no values; a literal `false` entry requests nothing.
#[test]
fn what_a_step_enters_and_gets_from_its_entry() {
    /// The Step's values: none at all, or these rendered ones.
    enum Gets {
        Nothing,
        Values(&'static [&'static str]),
    }
    struct Case {
        src: String,
        params: &'static [(&'static str, &'static str)],
        entered_job_environments: Vec<EnvironmentRef>,
        /// Also check that the Step does not enter `Conda`.
        not_entered: bool,
        gets: Gets,
    }
    let scope = |scope: &str| enable_if_src().replace("SCOPE", scope);
    table(
        &[
            (
                "enabled: requests and supplies",
                Case {
                    src: scope("ON_REQUEST"),
                    params: &[],
                    entered_job_environments: vec![job_env_ref("Conda")],
                    not_entered: false,
                    gets: Gets::Values(&["JobTemplate/Conda: Packages=string:ffmpeg"]),
                },
            ),
            (
                "disabled: on request is not requested",
                Case {
                    src: scope("ON_REQUEST"),
                    params: &[("Mode", "off")],
                    entered_job_environments: vec![],
                    not_entered: false,
                    gets: Gets::Nothing,
                },
            ),
            (
                "disabled: by default is declined",
                Case {
                    src: scope("BY_DEFAULT"),
                    params: &[("Mode", "off")],
                    entered_job_environments: vec![],
                    not_entered: false,
                    gets: Gets::Nothing,
                },
            ),
            (
                "literal false requests nothing",
                Case {
                    src: scope("ON_REQUEST").replace("enableIf: \"on\"\n", "enableIf: false\n"),
                    params: &[],
                    entered_job_environments: vec![],
                    not_entered: true,
                    gets: Gets::Nothing,
                },
            ),
        ],
        |case| {
            let job = create_ok(&case.src, case.params);
            assert_eq!(
                job.entered_job_environments(&job.steps[0]),
                case.entered_job_environments
            );
            if case.not_entered {
                assert!(!job.steps[0].enters_job_environment(&Document::JobTemplate, "Conda"));
            }
            match case.gets {
                Gets::Nothing => assert_eq!(job.steps[0].environment_parameters, None),
                Gets::Values(values) => assert_eq!(rendered_values(&job.steps[0]), values),
            }
        },
    );
}

#[test]
fn a_disabled_entry_naming_no_environment_has_no_effect() {
    // A required entry naming no Environment is no error while disabled
    // (§3.2.1: item 2 does not apply to a disabled entry).
    let src = enable_if_src()
        .replace("- name: Conda\n  activation: SCOPE\n", "- name: Other\n")
        .replace("environment: Conda", "environment: Missing");
    let job = create_ok(&src, &[("Mode", "off")]);
    assert_eq!(
        rendered_values(&job.steps[0]),
        ["JobTemplate/Other: Packages=string:numpy"]
    );
    create_err(
        &src,
        &[],
        &[&missing_entry(
            "steps[0] -> dependencies[0] -> environment",
            "Missing",
        )],
    );
}

/// §3.2 item 3.2, §3.2 constraint 7 and §7.6 rule 5: what template
/// validation decides of an entry's `enableIf` and what it leaves to job
/// creation. A disabled entry for an `ALWAYS` Environment is an error at
/// job creation; a `null` result is an error, and a failing `enableIf` is
/// reported once, its Environment getting no values, so its parameter
/// without a default is not also reported as missing. With `Packages`
/// unsupplied, an expression `enableIf` that reads a Job Parameter leaves
/// constraint 7 to job creation: enabled, the requested Environment needs
/// the value; disabled, an `ON_REQUEST` one is not entered and a
/// `BY_DEFAULT` one is declined, so it requires nothing; an `ALWAYS` one
/// lacks `Packages` either way, so template validation reports it. A
/// constant expression is evaluated with every value unknown, and a
/// concrete `bool` result is known: `"true"` is rejected as the boolean
/// scalar is, and `"false"` disables the entry, so the Step needs no value.
#[test]
fn an_entrys_enable_if_at_template_validation_and_job_creation() {
    let unsupplied = enable_if_src()
        .replace("default: numpy", "minLength: 1")
        .replace("    parameters: {Packages: ffmpeg}\n", "");
    let on_request = unsupplied.replace("SCOPE", "ON_REQUEST");
    let enable_if = |value: &str| on_request.replace("enableIf: \"on\"\n", value);
    let missing = conda_missing();
    let disabled = conda_disabled();
    table(
        &[
            (
                "null result",
                ValidationThenCreation::of(
                    enable_if_src()
                        .replace("SCOPE", "ALWAYS")
                        .replace("enableIf: \"on\"\n", "enableIf: \"null if on else true\"\n"),
                )
                .creates(
                    &[],
                    Created::Err(&[
                        "steps[0] -> dependencies[0] -> enableIf:\n\tresolved to null, which \
                         does not fit type bool (Template Schemas §7.6).",
                    ]),
                )
                .creates(&[("Mode", "off")], Created::Ok),
            ),
            (
                "a failing enableIf is reported once",
                ValidationThenCreation::of(
                    enable_if_src()
                        .replace("SCOPE", "ALWAYS")
                        .replace("default: numpy", "minLength: 1")
                        .replace(
                            "enableIf: \"on\"\n",
                            "enableIf: \"[1][0 if on else 5] == 1\"\n",
                        ),
                )
                .creates(
                    &[("Mode", "off")],
                    Created::Err(&[
                        "steps[0] -> dependencies[0] -> enableIf:\n\tcould not be evaluated: \
                         Index 5 out of bounds for list of length 1\n  [1][0 if on else 5] == \
                         1\n  ~~~^~~~~~~~~~~~~~~~",
                    ]),
                ),
            ),
            (
                "unsupplied: on request",
                ValidationThenCreation::of(on_request.clone())
                    .creates(&[], Created::Err(&[&missing]))
                    .creates(&[("Mode", "off")], Created::Ok),
            ),
            (
                "unsupplied: by default, disabled",
                ValidationThenCreation::of(unsupplied.replace("SCOPE", "BY_DEFAULT"))
                    .creates(&[("Mode", "off")], Created::Ok),
            ),
            (
                "unsupplied: always",
                ValidationThenCreation::of(unsupplied.replace("SCOPE", "ALWAYS"))
                    .rejects(&[&missing]),
            ),
            // With Packages supplied, the disabled entry is an error, of
            // §7.4.1 step 4, which stops the Step, so its constraint 7 is
            // not checked.
            (
                "supplied: always, disabled",
                ValidationThenCreation::of(
                    enable_if_src()
                        .replace("default: numpy", "minLength: 1")
                        .replace("SCOPE", "ALWAYS"),
                )
                .creates(&[("Mode", "off")], Created::Err(&[&disabled]))
                .creates(&[], Created::Ok),
            ),
            (
                "constant true",
                ValidationThenCreation::of(enable_if("enableIf: \"true\"\n")).rejects(&[&missing]),
            ),
            (
                "boolean scalar true",
                ValidationThenCreation::of(enable_if("enableIf: true\n")).rejects(&[&missing]),
            ),
            (
                "constant false",
                ValidationThenCreation::of(enable_if("enableIf: \"false\"\n"))
                    .valid()
                    .creates(&[], Created::NothingEntered),
            ),
        ],
        ValidationThenCreation::run,
    );
}

#[test]
fn an_enable_if_that_resolves_to_another_type_is_an_error() {
    // Template validation rejects it for a decoded template; job creation
    // still checks it, since the template's fields are public.
    let mut jt = job_ok(&enable_if_src().replace("SCOPE", "ALWAYS"));
    jt.steps[0].dependencies.as_mut().unwrap()[0].enable_if =
        Some(openjd_model::template::ExprField::Expression("1".into()));
    let err = create_job(&jt, &[], &job_params(&jt, &[]), &template_ctx(&jt))
        .unwrap_err()
        .to_string();
    assert_errors(
        &err,
        "JobTemplate",
        &["steps[0] -> dependencies[0] -> enableIf:\n\tresolved to a value of type int, which does not fit type bool (Template Schemas §7.6)."],
    );
}

#[test]
fn enable_if_is_evaluated_with_posix_paths() {
    // An `enableIf` is a TEMPLATE-scope expression field, not host
    // context: path operations use POSIX paths, so `.name` never splits on
    // `\` (§7.6), as for an entry's parameter values (Expression Language
    // §1.2.1).
    let jt = job_ok(&enable_if_context().replace("ENABLE", r#""path(Param.P).name == 'b.txt'""#));
    let job = create_job(&jt, &[], &job_params(&jt, &[]), &template_ctx(&jt)).unwrap();
    assert_eq!(job.entered_job_environments(&job.steps[0]), []);
    let jt = job_ok(&enable_if_context().replace("ENABLE", r#""path(Param.P).name == Param.P""#));
    let job = create_job(&jt, &[], &job_params(&jt, &[]), &template_ctx(&jt)).unwrap();
    // Enabled, the entry requests E, the Job's one Job Environment.
    assert_eq!(
        job.entered_job_environments(&job.steps[0]),
        [job_env_ref("E")]
    );
}

/// CallerLimits bound an enableIf's evaluation at template validation and
/// at job creation, as for every other expression: each row's `enableIf`
/// exceeds one budget, and both report the same reason, the expression and
/// the caret.
#[test]
fn enable_if_is_evaluated_within_the_caller_budgets() {
    table(
        &[
            (
                "operation count",
                (
                    r#""sum([1] * 1000) > 0""#,
                    CallerLimits {
                        max_eval_operations: Some(50),
                        ..CallerLimits::default()
                    },
                    "Expression operation count (1003) exceeded limit (50)\n  sum([1] * 1000) > \
                     0\n      ~~~~^~~~~~",
                ),
            ),
            (
                "memory",
                (
                    r#""len('x' * 100000) > 0""#,
                    CallerLimits {
                        max_eval_memory_bytes: Some(1000),
                        ..CallerLimits::default()
                    },
                    "Expression memory usage (100136 bytes) exceeded limit (1000 bytes)\n  \
                     len('x' * 100000) > 0\n      ~~~~^~~~~~~~",
                ),
            ),
        ],
        |(enable_if, limits, reason)| {
            let src = enable_if_context().replace("ENABLE", enable_if);
            let err = decode_job_template(yaml(&src), Some(ALLOW), limits)
                .unwrap_err()
                .to_string();
            assert_errors(
                &err,
                "JobTemplate",
                &[&format!(
                    "steps[0] -> dependencies[0] -> enableIf:\n\tInvalid expression: {reason}"
                )],
            );
            let jt = job_ok(&src);
            let ctx = template_ctx(&jt).with_caller_limits(limits.clone());
            let err = create_job(&jt, &[], &job_params(&jt, &[]), &ctx)
                .unwrap_err()
                .to_string();
            assert_errors(
                &err,
                "JobTemplate",
                &[&format!(
                    "steps[0] -> dependencies[0] -> enableIf:\n\tcould not be evaluated: {reason}"
                )],
            );
        },
    );
}

#[test]
fn job_env_names_lists_the_job_environments() {
    // An unrequested ON_REQUEST Environment is listed; Step Environments
    // are not.
    let job = create_ok(&env_names(), &[]);
    assert_eq!(env_names_of(&job, 0, "names"), "J1,J2");
}

#[test]
fn job_env_names_is_concrete_before_step_let_and_enable_if() {
    // A `let` that reads it feeds an `enableIf` and an entry's value
    // (§7.4.1).
    let src = |docker: &str| {
        [
            HEAD,
            r#"jobEnvironments:
- name: Conda
  activation: ON_REQUEST
  envParameterDefinitions: [{name: Note, type: STRING, default: none}]
  variables: {V: v}
"#,
            docker,
            r#"steps:
- name: S
  let: ["docker = 'Docker' in Job.EnvNames"]
  dependencies:
  - {environment: Conda, enableIf: "not docker", parameters: {Note: "{{ Job.EnvNames.join('+') }}"}}
  - {environment: Docker, enableIf: "docker"}
  script: {actions: {onRun: {command: x}}}
"#,
        ]
        .concat()
    };
    let job = create_ok(&src(""), &[]);
    assert_eq!(
        rendered_values(&job.steps[0]),
        ["JobTemplate/Conda: Note=string:Conda"]
    );
    assert_eq!(
        job.entered_job_environments(&job.steps[0]),
        [job_env_ref("Conda")]
    );
    let job = create_ok(
        &src("- {name: Docker, activation: ON_REQUEST, variables: {V: v}}\n"),
        &[],
    );
    assert_eq!(job.steps[0].environment_parameters, None);
    assert_eq!(
        job.entered_job_environments(&job.steps[0]),
        [job_env_ref("Docker")]
    );
}

#[test]
fn job_env_names_is_frozen_for_environment_scripts() {
    let env_symtab = |job: &Job, i: usize| -> Vec<String> {
        job.job_environments.as_ref().unwrap()[i]
            .resolved_symtab
            .as_ref()
            .unwrap()
            .as_value()
            .as_array()
            .unwrap()
            .iter()
            .map(|e| format!("{}={}", e["name"].as_str().unwrap(), e["value"]))
            .collect()
    };
    let jt = [
        HEAD,
        "jobEnvironments:\n- name: A\n  activation: ALWAYS\n  script: {actions: {onEnter: \
         {command: x, args: [\"{{ Job.EnvNames }}\"]}}}\n- name: Own\n  script: {actions: \
         {onEnter: {command: x, args: [\"{{ Job.EnvNames }}\"]}}}\n",
        STEP,
    ]
    .concat();
    let job = create_ok(&jt, &[]);
    assert_eq!(env_symtab(&job, 0), [r#"Job.EnvNames=["A","Own"]"#]);
    assert_eq!(env_symtab(&job, 1), [r#"Job.EnvNames=["A","Own"]"#]);
}

/// Each field of a Job Environment that job creation carries forward is
/// checked with `Job.EnvNames` bound to its value when only that field
/// reads it: job creation binds the list for an Environment's checks only
/// when one of its fields reads it (§7.3.1), so a field the read is not
/// seen in would be checked with the list unknown and pass, or, for a `let`
/// binding, fail as undefined.
#[test]
fn job_env_names_is_bound_for_the_field_that_reads_it() {
    let out_of_bounds = |path: &str, at: &str, expr: &str| {
        format!(
            "jobEnvironments[0] -> {path}:\n\tFailed to parse interpolation expression at {at}. \
             Index 5 out of bounds for list of length 2\n  {expr}\n  ~~~~~~~~~~~~^~~"
        )
    };
    let rows: [(&str, (&str, Option<String>)); 7] = [
        (
            "variables",
            (
                "  variables: {V: \"{{ Job.EnvNames[5] }}\"}\n",
                Some(out_of_bounds("variables -> V", "[0, 21]", "Job.EnvNames[5]")),
            ),
        ),
        (
            "an action's command",
            (
                "  script: {actions: {onEnter: {command: \"{{ Job.EnvNames[5] }}\"}}}\n",
                Some(out_of_bounds(
                    "script -> actions -> onEnter -> command",
                    "[0, 21]",
                    "Job.EnvNames[5]",
                )),
            ),
        ),
        (
            "an action's args",
            (
                "  script: {actions: {onEnter: {command: x, args: [\"{{ Job.EnvNames[5] }}\"]}}}\n",
                Some(out_of_bounds(
                    "script -> actions -> onEnter -> args[0]",
                    "[0, 21]",
                    "Job.EnvNames[5]",
                )),
            ),
        ),
        (
            "an action's timeout",
            (
                "  script: {actions: {onEnter: {command: x, timeout: \"{{ len(Job.EnvNames) - 5 }}\"}}}\n",
                Some(
                    "jobEnvironments[0] -> script -> actions -> onEnter -> timeout:\n\ttimeout must be > 0."
                        .to_string(),
                ),
            ),
        ),
        (
            "an embedded file's data",
            (
                "  script:\n    actions: {onEnter: {command: x}}\n    embeddedFiles: [{name: F, type: TEXT, \
                 data: \"{{ Job.EnvNames[5] }}\"}]\n",
                Some(out_of_bounds(
                    "script -> embeddedFiles[0] -> data",
                    "[0, 21]",
                    "Job.EnvNames[5]",
                )),
            ),
        ),
        (
            "a let binding",
            (
                "  script:\n    actions: {onEnter: {command: x}}\n    let: [\"n = Job.EnvNames[5]\"]\n",
                Some(
                    "jobEnvironments[0] -> script -> let[0]:\n\tInvalid expression in let binding 'n': \
                     Index 5 out of bounds for list of length 2\n  n = Job.EnvNames[5]\n      \
                     ~~~~~~~~~~~~^~~"
                        .to_string(),
                ),
            ),
        ),
        (
            "a let binding that holds",
            (
                "  script:\n    actions: {onEnter: {command: x, args: [\"{{ n }}\"]}}\n    let: [\"n = \
                 len(Job.EnvNames)\"]\n",
                None,
            ),
        ),
    ];
    let head = HEAD.replace("EXPR]", "EXPR, FEATURE_BUNDLE_1]");
    table(&rows, |(body, expected)| {
        let src = format!(
            "{head}jobEnvironments:\n- name: A\n{body}- {{name: B, variables: {{V: v}}}}\n{STEP}"
        );
        match expected {
            Some(expected) => create_err(&src, &[], &[expected]),
            None => {
                create_ok(&src, &[]);
            }
        }
    });
}

// ── RFC 0008: the single-layer rule over the resolved set ────────────

#[test]
fn wrap_layers_are_checked_over_the_resolved_set() {
    // Template validation does not count entries with an expression
    // `enableIf`; job creation checks the Step's resolved set.
    let src = format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, WRAP_ACTIONS]\n\
         name: J\nparameterDefinitions: [{{name: Both, type: STRING, default: 'no'}}]\n\
         jobEnvironments:\n{}{}steps:\n- name: S\n  dependencies:\n  - {{environment: W1}}\n  \
         - {{environment: W2, enableIf: \"Param.Both == 'yes'\"}}\n  {RUN}\n",
        wrap("W1"),
        wrap("W2")
    );
    let jt = job_ok(&src);
    let ctx = template_ctx(&jt);
    create_job(&jt, &[], &job_params(&jt, &[]), &ctx).unwrap();
    let err = create_job(&jt, &[], &job_params(&jt, &[("Both", "yes")]), &ctx)
        .unwrap_err()
        .to_string();
    assert_errors(
        &err,
        "JobTemplate",
        &[&two_wrap_layers("steps[0]", &["'W1'", "'W2'"])],
    );
}
