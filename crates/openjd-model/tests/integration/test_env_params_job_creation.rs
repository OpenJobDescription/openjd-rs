// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` at job creation: the context `create_job` needs, what it
//! does with a Step's `environment:` entries (Template Schemas §3.2,
//! §7.4.1), the effective values it computes for the Job Template's
//! `jobEnvironments` (§3.2.2, §4.5), and the §3.2.2 equality rule.

use openjd_expr::path_mapping::PathFormat;
use openjd_expr::FormatString;
use openjd_model::job::{Document, Job, Step};
use openjd_model::template::{EnvironmentParameterValue, JobTemplate};
use openjd_model::{create_job, JobParameterValues};

use crate::env_params_common::{
    assert_errors, create_err, create_ok, job_ok, job_params, jt, missing_parameters_message,
    not_allowed, rendered_values, table, template_ctx, undeclared, STEP,
};

/// A Job created from `src` with Job Parameter values `params`, and the
/// [`rendered_values`] each listed Step must have.
struct Rendered<'a> {
    src: String,
    params: &'a [(&'a str, &'a str)],
    steps: &'a [(usize, &'a [&'a str])],
}

impl Rendered<'_> {
    /// Create the Job and check each listed Step's values.
    fn check(&self) {
        let job = create_ok(&self.src, self.params);
        for (step, expected) in self.steps {
            assert_eq!(rendered_values(&job.steps[*step]), *expected, "step {step}");
        }
    }
}

/// A Job Template (after [`crate::env_params_common::HEAD`]) whose Job
/// Environment `License` reads two Job Parameters in its defaults; Step A
/// supplies `SeatCount`, Step B nothing.
const SEATS: &str = r#"parameterDefinitions:
- {name: Seats, type: INT, default: 2}
- {name: Edition, type: STRING, default: pro}
jobEnvironments:
- name: License
  envParameterDefinitions:
  - {name: SeatCount, type: INT, default: "{{Param.Seats}}"}
  - {name: Edition, type: STRING, default: "{{Param.Edition}}-x"}
  - {name: Server, type: STRING, default: lic.example}
  variables: {V: v}
steps:
- name: A
  dependencies: [{environment: License, parameters: {SeatCount: 3}}]
  script: {actions: {onRun: {command: x}}}
- name: B
  script: {actions: {onRun: {command: x}}}
"#;

/// A Job Template (after `HEAD`) whose Job Environment `E` has a parameter
/// of each type, with expression defaults.
const TYPES_EXPR: &str = r#"parameterDefinitions:
- {name: Seats, type: INT, default: 2}
- {name: Dir, type: PATH, default: data/in}
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: N, type: INT, default: "{{ Param.Seats * 10 }}"}
  - {name: F, type: FLOAT, default: 1.5}
  - {name: B, type: BOOL, default: "yes"}
  - {name: L, type: "LIST[INT]", default: "{{ [Param.Seats, 3] }}"}
  - {name: P, type: PATH, default: "{{RawParam.Dir}}"}
  - {name: Mounts, type: "LIST[PATH]", default: "{{ [RawParam.Dir, '/opt'] }}"}
  - {name: Tag, type: STRING, default: "s{{Param.Seats}}"}
  variables: {V: v}
steps:
- name: S
  let: ["tag = Step.Name.lower() + '-' + Job.Name"]
  dependencies: [{environment: E, parameters: {Tag: "{{ tag }}", L: [4, "5"]}}]
  script: {actions: {onRun: {command: x}}}
- name: T
  script: {actions: {onRun: {command: x}}}
"#;

/// A Job Template (after `HEAD`) whose INT default does not convert, and
/// whose one Step supplies the value.
const UNUSED_DEFAULT: &str = r#"parameterDefinitions: [{name: Word, type: STRING, default: abc}]
jobEnvironments:
- name: E
  envParameterDefinitions: [{name: N, type: INT, default: "{{Param.Word}}"}]
  variables: {V: v}
steps:
- name: A
  dependencies: [{environment: E, parameters: {N: 1}}]
  script: {actions: {onRun: {command: x}}}
"#;

/// A Job Template (after `HEAD`) whose Step A supplies `VALUE_P` and
/// `VALUE_L` for a PATH and a LIST[PATH] parameter.
const PATHS: &str = r#"parameterDefinitions: [{name: Opt, type: PATH, default: ""}]
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: P, type: PATH}
  - {name: L, type: "LIST[PATH]", default: []}
  variables: {V: v}
steps:
- name: A
  dependencies: [{environment: E, parameters: {P: VALUE_P, L: VALUE_L}}]
  script: {actions: {onRun: {command: x}}}
"#;

fn paths(p: &str, l: &str) -> String {
    jt(&PATHS.replace("VALUE_P", p).replace("VALUE_L", l))
}

/// Every form a PATH value can be written in, as a YAML single-quoted
/// value and the text it stands for: absolute in POSIX, in WINDOWS (drive
/// with either separator, UNC with either separator), relative in either
/// style, drive-relative, drive-less rooted, and a URI.
const FORMS: [(&str, &str); 13] = [
    ("'/mnt/proj'", "/mnt/proj"),
    (r"'C:\proj'", r"C:\proj"),
    ("'C:/proj'", "C:/proj"),
    (r"'\\server\share\proj'", r"\\server\share\proj"),
    ("'//server/share'", "//server/share"),
    ("'rel/dir'", "rel/dir"),
    (r"'relative\dir'", r"relative\dir"),
    ("'C:dir'", "C:dir"),
    (r"'\dir'", r"\dir"),
    ("'./x'", "./x"),
    ("'~/x'", "~/x"),
    ("'s3://bucket/key'", "s3://bucket/key"),
    ("''", ""),
];

/// Job Parameter values `params` and list values `lists` preprocessed in
/// `format`, with directories of that format, so a value absolute in that
/// format is kept as given.
fn params_in_with(
    jt: &JobTemplate,
    params: &[(&str, &str)],
    lists: &[(&str, &[&str])],
    format: PathFormat,
) -> openjd_model::JobParameterValues {
    let input: openjd_model::JobParameterInputValues = params
        .iter()
        .map(|(k, v)| (k.to_string(), openjd_expr::ExprValue::String(v.to_string())))
        .chain(lists.iter().map(|(k, v)| {
            (
                k.to_string(),
                openjd_expr::ExprValue::ListString(v.iter().map(|s| s.to_string()).collect(), 0),
            )
        }))
        .collect();
    let (dir, cwd) = match format {
        PathFormat::Windows => (r"C:\templates", r"C:\work"),
        _ => ("/templates", "/work"),
    };
    let mut opts = openjd_model::PathParameterOptions::new(dir, cwd);
    opts.path_format = format;
    openjd_model::preprocess_job_parameters(jt, &input, &[], &opts)
        .unwrap_or_else(|e| panic!("preprocess_job_parameters failed:\n{e}"))
}

/// A Job Template (after `HEAD`) whose Step A supplies the PATH and
/// LIST[PATH] Job Parameters' RawParam, and whose `Lit` default is
/// `LITERAL`.
const RAW: &str = r#"parameterDefinitions:
- {name: Dir, type: PATH}
- {name: Mounts, type: "LIST[PATH]"}
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: P, type: PATH}
  - {name: L, type: "LIST[PATH]"}
  - {name: Lit, type: PATH, default: LITERAL}
  - {name: Multi, type: PATH, default: "{{RawParam.Dir}}{{ '' }}"}
  variables: {V: v}
steps:
- name: A
  dependencies: [{environment: E, parameters: {P: "{{RawParam.Dir}}", L: "{{RawParam.Mounts}}"}}]
  script: {actions: {onRun: {command: x}}}
"#;

/// A Job Template (after `HEAD`) whose Steps A and B supply `VALUES_A` and
/// `VALUES_B` for a parameter of each type.
const EQUALITY: &str = r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: N, type: INT, default: 0}
  - {name: F, type: FLOAT, default: 0}
  - {name: Fs, type: "LIST[FLOAT]", default: []}
  - {name: P, type: PATH, default: /p}
  - {name: B, type: BOOL, default: false}
  - {name: S, type: STRING, default: s}
  - {name: Ls, type: "LIST[LIST[INT]]", default: []}
  variables: {V: v}
steps:
- name: A
  dependencies: [{environment: E, parameters: VALUES_A}]
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies: [{environment: E, parameters: VALUES_B}]
  script: {actions: {onRun: {command: x}}}
"#;

fn pair(a: &str, b: &str) -> Job {
    create_ok(
        &jt(&EQUALITY.replace("VALUES_A", a).replace("VALUES_B", b)),
        &[],
    )
}

fn hash_of<T: std::hash::Hash>(v: &T) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// Steps from two Jobs whose Environment `E` has the given definitions,
/// with every value from the defaults.
fn step_with_defs(defs: &str) -> Step {
    let job = create_ok(
        &jt(&format!(
            r#"jobEnvironments:
- name: E
  envParameterDefinitions: {defs}
  variables: {{V: v}}
{STEP}"#
        )),
        &[],
    );
    job.steps[0].clone()
}

/// How two Steps' values must compare (§3.2.2).
enum Cmp {
    /// `a` equals `b`.
    Equal,
    /// `a` equals `b`, and their values have one transport form.
    EqualSameForm,
    /// `a` does not equal `b`.
    Unequal,
    /// `a` does not equal `b`, nor `b` `a`.
    UnequalBothWays,
}

/// Check that `a` and `b` compare as `cmp` says.
fn assert_compares(a: &Step, b: &Step, cmp: &Cmp) {
    match cmp {
        Cmp::Equal => assert!(a.environment_parameters_equal(b)),
        Cmp::EqualSameForm => {
            assert!(a.environment_parameters_equal(b));
            assert_eq!(a.environment_parameters, b.environment_parameters);
        }
        Cmp::Unequal => assert!(!a.environment_parameters_equal(b)),
        Cmp::UnequalBothWays => {
            assert!(!a.environment_parameters_equal(b));
            assert!(!b.environment_parameters_equal(a));
        }
    }
}

/// A Job Template (after `HEAD`) whose Step `let` bindings do path
/// operations, read by its entry.
const PATH_LET: &str = r#"parameterDefinitions: [{name: Root, type: STRING, default: 'C:\data\proj'}]
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: PATH, default: 'C:\a'}
  - {name: B, type: PATH, default: 'C:\b'}
  - {name: N, type: STRING, default: n}
  variables: {V: v}
steps:
- name: S
  let: ["p = path(Param.Root) / 'sub'", "q = p.parent"]
  dependencies: [{environment: E, parameters: {A: "{{ p }}", B: "{{ q / 'x' }}", N: "{{ q.name }}"}}]
  script: {actions: {onRun: {command: x}}}
"#;

// ── §1.1: job creation needs a context that enables ENV_PARAMS ───────

#[test]
fn create_job_rejects_a_context_without_env_params() {
    let jt = job_ok(&jt(STEP));
    let mut exts = openjd_model::Extensions::new();
    exts.insert(openjd_model::ModelExtension::Expr);
    let ctx = openjd_model::ValidationContext::with_extensions(
        openjd_model::SpecificationRevision::V2023_09,
        exts,
    );
    let err = create_job(&jt, &[], &JobParameterValues::new(), &ctx)
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        "Compatibility error: create_job requires a context enabling every extension the \
         template declares: missing ENV_PARAMS. An application that does not support an \
         extension should reject the template at decode via its supported-extensions list."
    );
}

// ── §3.2.2: effective values ─────────────────────────────────────────

#[test]
fn a_supplied_value_wins_and_others_take_the_resolved_default() {
    let job = create_ok(&jt(SEATS), &[]);
    assert_eq!(
        rendered_values(&job.steps[0]),
        ["JobTemplate/License: Edition=string:pro-x, SeatCount=int:3, Server=string:lic.example"]
    );
    assert_eq!(
        rendered_values(&job.steps[1]),
        ["JobTemplate/License: Edition=string:pro-x, SeatCount=int:2, Server=string:lic.example"]
    );
    assert_eq!(
        job.steps[0].environment_parameters.as_ref().unwrap()[0].document,
        Document::JobTemplate
    );
}

/// §3.2.2 and §1.2.1: a default reads the merged Job Parameter values and
/// the resolved `Job.Name`, and every Step gets values for every Job
/// Environment that declares parameters.
/// `environment_parameters_for` finds a Step's values by its document and
/// the Environment's name, and nothing for another name or document.
#[test]
fn a_steps_values_are_found_by_document_and_environment() {
    let job = create_ok(&jt(SEATS), &[]);
    let a = &job.steps[0];
    let found = a
        .environment_parameters_for(&Document::JobTemplate, "License")
        .unwrap();
    assert_eq!(found, &a.environment_parameters.as_ref().unwrap()[0]);
    assert!(a
        .environment_parameters_for(&Document::JobTemplate, "Other")
        .is_none());
    let attached = Document::EnvironmentTemplate {
        index: 0,
        label: None,
    };
    assert!(a.environment_parameters_for(&attached, "License").is_none());
}

#[test]
fn defaults_resolve_for_every_step() {
    let rows = [
        (
            // §1.2.1: the submitted value of a Job Parameter changes the
            // default.
            "defaults read the merged Job Parameter values",
            Rendered {
                src: jt(SEATS),
                params: &[("Seats", "7"), ("Edition", "lite")],
                steps: &[(
                    1,
                    &[
                        "JobTemplate/License: Edition=string:lite-x, SeatCount=int:7, \
                       Server=string:lic.example",
                    ],
                )],
            },
        ),
        (
            // §4.5 item 1, §7.3.2: a `default` may read `Job.Name`, which
            // job creation resolves before the defaults.
            "a default reads the resolved Job.Name",
            Rendered {
                src: r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: "Shot {{Param.Shot}}"
parameterDefinitions: [{name: Shot, type: STRING, default: "010"}]
jobEnvironments:
- name: E
  envParameterDefinitions: [{name: T, type: STRING, default: "{{ Job.Name.upper() }}"}]
  variables: {V: "{{Env.Param.T}}"}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
- name: R
  dependencies: [{environment: E, parameters: {T: "{{Job.Name}}-r"}}]
  script: {actions: {onRun: {command: x}}}
"#
                .to_string(),
                params: &[("Shot", "020")],
                steps: &[
                    (0, &["JobTemplate/E: T=string:SHOT 020"]),
                    (1, &["JobTemplate/E: T=string:Shot 020-r"]),
                ],
            },
        ),
        (
            // A Step that names no Environment still gets its defaults; a
            // Job Environment without parameters gets no entry.
            "every Step gets values for every declaring Job Environment",
            Rendered {
                src: jt(r#"jobEnvironments:
- name: Plain
  script: {actions: {onEnter: {command: x}}}
- name: E1
  envParameterDefinitions: [{name: X, type: STRING, default: a}]
  variables: {V: v}
- name: E2
  envParameterDefinitions: [{name: Y, type: INT, default: 1}]
  variables: {V: v}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
"#),
                params: &[],
                steps: &[(
                    0,
                    &["JobTemplate/E1: X=string:a", "JobTemplate/E2: Y=int:1"],
                )],
            },
        ),
    ];
    table(&rows, Rendered::check);
}

#[test]
fn environment_parameters_do_not_become_job_parameters() {
    // §1.2.1 last paragraph: never merged with Job Parameters.
    let job = create_ok(&jt(SEATS), &[]);
    let mut names: Vec<&str> = job.parameters.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(names, ["Edition", "Seats"]);
}

#[test]
fn a_job_without_environment_parameters_has_no_environment_parameters_key() {
    let job = create_ok(
        r#"
specificationVersion: jobtemplate-2023-09
name: J
jobEnvironments:
- name: Plain
  script: {actions: {onEnter: {command: x}}}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
"#,
        &[],
    );
    assert_eq!(job.steps[0].environment_parameters, None);
    assert_eq!(job.steps[0].environment_statuses, None);
    assert!(job.steps[0].enters_job_environment(&Document::JobTemplate, "Plain"));
    let json = serde_json::to_value(&job).unwrap();
    let step = json["steps"][0].as_object().unwrap();
    assert!(!step.contains_key("environmentParameters"));
    assert!(!step.contains_key("enteredJobEnvironments"));
}

#[test]
fn environment_entries_are_not_step_dependencies() {
    // §3.2 item 3: an entry does not delay scheduling.
    let job = create_ok(
        &jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: X, type: STRING, default: a}]
  variables: {V: v}
steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies: [{environment: E, parameters: {X: b}}, {dependsOn: A}]
  script: {actions: {onRun: {command: x}}}
- name: C
  dependencies: [{environment: E, parameters: {X: c}}]
  script: {actions: {onRun: {command: x}}}
"#),
        &[],
    );
    let deps: Vec<_> = job.steps[1]
        .dependencies
        .iter()
        .flatten()
        .map(|d| d.depends_on.as_str())
        .collect();
    assert_eq!(deps, ["A"]);
    assert_eq!(job.steps[2].dependencies, None);
    let graph = openjd_model::StepDependencyGraph::new(&job).unwrap();
    assert_eq!(graph.topo_sorted_names().unwrap(), ["A", "B", "C"]);
}

#[test]
fn create_job_accepts_env_param_references_in_job_environments() {
    let jt = job_ok(&jt(
        r#"parameterDefinitions: [{name: Seats, type: INT, default: 2}]
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: N, type: INT, default: "{{Param.Seats}}"}
  - {name: P, type: PATH, default: /p}
  variables: {V: "{{Env.Param.N}}"}
  script:
    let: ["twice = Env.Param.N * 2"]
    actions:
      onEnter: {command: echo, args: ["{{ twice }}", "{{Env.Param.P}}", "{{Env.RawParam.P}}"]}
      onExit: {command: echo, args: ["{{Env.Param.N}}"]}
    embeddedFiles: [{name: F, type: TEXT, data: "{{Env.Param.N}}"}]
steps:
- name: S
  dependencies: [{environment: E, parameters: {N: 3}}]
  script: {actions: {onRun: {command: x}}}
"#,
    ));
    let job = create_job(
        &jt,
        &[],
        &JobParameterValues::new(),
        &jt.default_validation_context(),
    )
    .unwrap_or_else(|e| panic!("create_job failed:\n{e}"));
    assert_eq!(job.job_environments.as_ref().unwrap()[0].name, "E");
    // The Step's entry supplies N; P takes its default.
    assert_eq!(
        rendered_values(&job.steps[0]),
        ["JobTemplate/E: N=int:3, P=path:/p"]
    );
}

// ── §3.2 and §4.5 item 1: conversion and constraints ─────────────────

/// §3.2 and §4.5 item 1: a literal, a single expression and a format
/// string, at an entry or as a `default`, convert to the parameter's type.
#[test]
fn values_convert_to_the_parameter_type() {
    let rows = [
        (
            "every type, literal and single expression",
            Rendered {
                src: jt(TYPES_EXPR),
                params: &[],
                steps: &[
                    (
                        0,
                        &[
                            "JobTemplate/E: B=bool:true, F=float:1.5, L=list[int]:[\"4\",\"5\"], \
                           Mounts=list[path]:[\"/templates/data/in\",\"/opt\"], N=int:20, \
                           P=path:/templates/data/in, Tag=string:s-J",
                        ],
                    ),
                    (
                        1,
                        &[
                            "JobTemplate/E: B=bool:true, F=float:1.5, L=list[int]:[\"2\",\"3\"], \
                           Mounts=list[path]:[\"/templates/data/in\",\"/opt\"], N=int:20, \
                           P=path:/templates/data/in, Tag=string:s2",
                        ],
                    ),
                ],
            },
        ),
        (
            "format string values and defaults",
            Rendered {
                src: jt(r#"parameterDefinitions:
- {name: Seats, type: INT, default: 4}
- {name: Ratio, type: FLOAT, default: "2.50"}
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: N, type: INT, default: "{{Param.Seats}}"}
  - {name: R, type: FLOAT, default: "{{Param.Ratio}}"}
  - {name: Text, type: STRING, default: "n={{Param.Seats}}"}
  variables: {V: v}
steps:
- name: S
  dependencies: [{environment: E, parameters: {N: "1{{Param.Seats}}"}}]
  script: {actions: {onRun: {command: x}}}
"#),
                params: &[],
                steps: &[(
                    0,
                    &["JobTemplate/E: N=int:14, R=float:2.50, Text=string:n=4"],
                )],
            },
        ),
        (
            "an empty list expression for a LIST[PATH]",
            Rendered {
                src: jt(r#"parameterDefinitions:
- {name: LP, type: "LIST[PATH]", default: []}
- {name: N, type: INT, default: 1}
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: "LIST[PATH]", default: "{{ [] }}"}
  - {name: B, type: "LIST[PATH]", default: "{{ [x for x in RawParam.LP] }}"}
  - {name: C, type: "LIST[PATH]", default: "{{ RawParam.LP if Param.N > 5 else [] }}"}
  variables: {V: v}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
"#),
                params: &[],
                steps: &[(
                    0,
                    &["JobTemplate/E: A=list[path]:[], B=list[path]:[], C=list[path]:[]"],
                )],
            },
        ),
    ];
    table(&rows, Rendered::check);
}

/// §3.2, §4.5 item 2: a value that does not convert or breaks its
/// constraints is an error at the entry that supplies it, or at the
/// `default` for the first Step that takes it, in the Environment it
/// concerns.
#[test]
fn a_value_error_is_reported_where_the_value_is_written() {
    let rows = [
        (
            "a value that does not convert",
            (
                jt(r#"parameterDefinitions: [{name: Word, type: STRING, default: abc}]
jobEnvironments:
- name: E
  envParameterDefinitions: [{name: N, type: INT, default: 1}]
  variables: {V: v}
steps:
- name: S
  dependencies: [{environment: E, parameters: {N: "{{Param.Word}}"}}]
  script: {actions: {onRun: {command: x}}}
- name: T
  dependencies: [{environment: E, parameters: {N: "{{Param.Word}}1"}}]
  script: {actions: {onRun: {command: x}}}
"#),
                [
                    // A single expression evaluates with the parameter's
                    // type as its target type (§3.2).
                    "steps[0] -> dependencies[0] -> parameters -> N:\n\tcould not be resolved as a value of type INT: Cannot convert 'abc' to int: invalid digit found in string\n  Param.Word\n  ~~~~~~^~~~",
                    // Any other format string resolves to a string, which
                    // converts as a submitted Job Parameter value of the
                    // type would.
                    "steps[1] -> dependencies[0] -> parameters -> N:\n\tcould not be resolved as a value of type INT: Value 'abc1' is not a valid integer or integer string.",
                ],
            ),
        ),
        (
            // Constraint 6 / §4.5 item 2, for a supplied value and a
            // default.
            "a resolved value is checked against the constraints",
            (
                jt(r#"parameterDefinitions: [{name: Seats, type: INT, default: 9}]
jobEnvironments:
- name: E
  envParameterDefinitions: [{name: N, type: INT, maxValue: 4, default: "{{Param.Seats}}"}]
  variables: {V: v}
steps:
- name: A
  dependencies: [{environment: E, parameters: {N: "{{Param.Seats}}"}}]
  script: {actions: {onRun: {command: x}}}
- name: B
  script: {actions: {onRun: {command: x}}}
"#),
                [
                    "steps[0] -> dependencies[0] -> parameters -> N:\n\tParameter 'N': value 9 exceeds maximum 4",
                    "jobEnvironments[0] -> envParameterDefinitions[0] -> default:\n\tfor Step 'B', which does not supply this parameter: Parameter 'N': value 9 exceeds maximum 4",
                ],
            ),
        ),
        (
            "the error names the Environment and entry it concerns",
            (
                jt(r#"jobEnvironments:
- name: E0
  envParameterDefinitions: [{name: X, type: STRING, default: x}]
  variables: {V: v}
- name: E1
  envParameterDefinitions:
  - {name: P, type: PATH, allowedValues: [/p], default: "{{ 'rel' }}"}
  - {name: Q, type: PATH, allowedValues: [/q], default: /q}
  variables: {V: v}
steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies: [{environment: E0, parameters: {X: y}}, {environment: E1, parameters: {Q: "{{ 'also-rel' }}"}}]
  script: {actions: {onRun: {command: x}}}
"#),
                [
                    "jobEnvironments[1] -> envParameterDefinitions[0] -> default:\n\tfor Step 'A', which \
                     does not supply this parameter: Parameter 'P': value 'rel' is not in allowed values",
                    &not_allowed("steps[1] -> dependencies[1] -> parameters -> Q", "Q", "also-rel"),
                ],
            ),
        ),
    ];
    table(&rows, |(src, expected)| create_err(src, &[], expected));
}

#[test]
fn allowed_values_see_the_value_that_is_stored() {
    // §4.5 item 2: every effective value satisfies its constraints. The
    // value checked is the value stored, so a Step's value is accepted
    // exactly when it is one of `allowedValues` as written there.
    let src = jt(
        r#"parameterDefinitions: [{name: D, type: STRING, default: 'C:/a/b'}]
jobEnvironments:
- name: E
  envParameterDefinitions: [{name: P, type: PATH, allowedValues: ['C:/a/b', 'C:\a\b'], default: 'C:/a/b'}]
  variables: {V: v}
steps:
- name: Literal
  dependencies: [{environment: E, parameters: {P: 'C:/a/b'}}]
  script: {actions: {onRun: {command: x}}}
- name: Text
  dependencies: [{environment: E, parameters: {P: '{{Param.D}} '}}]
  script: {actions: {onRun: {command: x}}}
- name: Expr
  dependencies: [{environment: E, parameters: {P: '{{ Param.D }}'}}]
  script: {actions: {onRun: {command: x}}}
"#,
    );
    // `{{Param.D}} ` is the string 'C:/a/b ', which is not allowed.
    create_err(
        &src,
        &[],
        &[&not_allowed(
            "steps[1] -> dependencies[0] -> parameters -> P",
            "P",
            "C:/a/b ",
        )],
    );
    // The single expression `{{ Param.D }}` keeps the string as written,
    // 'C:/a/b', as the literal does.
    let job = create_ok(
        &src.replace("{P: '{{Param.D}} '}", "{P: '{{Param.D}}'}"),
        &[],
    );
    let values: Vec<_> = job.steps.iter().map(rendered_values).collect();
    assert_eq!(
        values,
        [
            ["JobTemplate/E: P=path:C:/a/b"],
            ["JobTemplate/E: P=path:C:/a/b"],
            ["JobTemplate/E: P=path:C:/a/b"]
        ]
    );
}

// ── §4.5 item 2: when a default is checked ───────────────────────────

/// §4.5 item 2: a non-literal `default` is checked only for a Step that
/// takes it, so one no Step takes is never checked, and a failure is
/// reported once, naming the first Step that takes it. Each row is the
/// Job Template and Step 0's values, or the errors.
#[test]
fn a_non_literal_default_is_checked_only_for_a_step_that_takes_it() {
    // Step 0's values, or the errors.
    type Outcome<'a> = Result<&'a [&'a str], &'a [&'a str]>;
    let three_steps = "  script: {actions: {onRun: {command: x}}}\n\
                       - name: B\n  script: {actions: {onRun: {command: x}}}\n\
                       - name: C\n  script: {actions: {onRun: {command: x}}}\n";
    let rows: [(&str, (String, Outcome)); 2] = [
        (
            "no Step takes it",
            (jt(UNUSED_DEFAULT), Ok(&["JobTemplate/E: N=int:1"])),
        ),
        (
            "reported once, naming the first Step",
            (
                jt(UNUSED_DEFAULT)
                    .replace("  script: {actions: {onRun: {command: x}}}\n", three_steps),
                Err(&[
                    "jobEnvironments[0] -> envParameterDefinitions[0] -> default:\n\tfor \
                       Step 'B', which does not supply this parameter: could not be resolved as a \
                       value of type INT: Cannot convert 'abc' to int: invalid digit found in \
                       string\n  Param.Word\n  ~~~~~~^~~~",
                ]),
            ),
        ),
    ];
    table(&rows, |(src, expected)| match expected {
        Ok(values) => {
            let job = create_ok(src, &[]);
            assert_eq!(rendered_values(&job.steps[0]), *values);
        }
        Err(errors) => create_err(src, &[], errors),
    });
}

// ── §4.5 item 3 and Expression Language §1.2.1: PATH values as given, POSIX path operations ───

/// §4.5 items 1 and 3: a Job Environment's PATH and LIST[PATH] `default`s
/// and values, literal or format string, of any form (empty, a URI,
/// relative), that a Step takes or that no Step takes, are used as given,
/// never joined with the current working directory. Each of [`FORMS`],
/// relative and empty included, is the same value whether it is written
/// as a literal, a single `{{ }}` expression whose result is a string, or
/// a multi-segment format string.
#[test]
fn job_environment_path_values_are_used_as_given() {
    // Each form's (row name, Job Template, Step 0's value).
    let mut forms: Vec<(String, String, String)> = Vec::new();
    for (value, text) in FORMS {
        // The text as an expression-language string literal, then each
        // value in a YAML single-quoted scalar, where `'` doubles.
        let expr = format!("'{}'", text.replace('\\', "\\\\"));
        let yaml = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let json = serde_json::to_string(text).unwrap();
        for (how, p, l) in [
            ("literal", value.to_string(), format!("[{value}]")),
            (
                "single expression",
                yaml(&format!("{{{{ {expr} }}}}")),
                yaml(&format!("{{{{ [{expr}] }}}}")),
            ),
            (
                "format string",
                yaml(&format!("{{{{ '' }}}}{text}")),
                format!("[{value}]"),
            ),
        ] {
            forms.push((
                format!("{how} {value}"),
                paths(&p, &l),
                format!("JobTemplate/E: L=list[path]:[{json}], P=path:{text}"),
            ));
        }
    }
    let form_values: Vec<[&str; 1]> = forms.iter().map(|(_, _, v)| [v.as_str()]).collect();
    let form_steps: Vec<[(usize, &[&str]); 1]> =
        form_values.iter().map(|v| [(0, &v[..])]).collect();
    let mut rows: Vec<(&str, Rendered)> = forms
        .iter()
        .zip(&form_steps)
        .map(|((name, src, _), steps)| {
            (
                name.as_str(),
                Rendered {
                    src: src.clone(),
                    params: &[],
                    steps,
                },
            )
        })
        .collect();
    rows.extend([
        (
            // One literal default a Step takes, one no Step takes.
            "literal defaults of any form",
            Rendered {
                src: jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: Taken, type: PATH, default: 'C:\tools'}
  - {name: Unused, type: PATH, default: 'rel\share'}
  - {name: Rel, type: PATH, default: 'tools/bin'}
  - {name: L, type: "LIST[PATH]", default: ['C:\x', 'y', '\\srv\s', 'C:z']}
  variables: {V: v}
steps:
- name: S
  dependencies: [{environment: E, parameters: {Unused: /u}}]
  script: {actions: {onRun: {command: x}}}
"#),
                params: &[],
                steps: &[(
                    0,
                    &[
                        r#"JobTemplate/E: L=list[path]:["C:\\x","y","\\\\srv\\s","C:z"], Rel=path:tools/bin, Taken=path:C:\tools, Unused=path:/u"#,
                    ],
                )],
            },
        ),
        (
            // An empty value and a URI, as a literal and as a format
            // string, a Step takes and no Step takes.
            "empty and URI defaults",
            Rendered {
                src: jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: LitEmpty, type: PATH, default: ''}
  - {name: LitUri, type: PATH, default: 's3://b/lit'}
  - {name: FsEmpty, type: PATH, default: "{{ '' }}"}
  - {name: FsUri, type: PATH, default: "{{ 's3://b/fs' }}"}
  - {name: L, type: "LIST[PATH]", default: ['', 's3://b/l']}
  variables: {V: v}
steps:
- name: Takes
  script: {actions: {onRun: {command: x}}}
- name: Supplies
  dependencies: [{environment: E, parameters: {LitEmpty: /a, LitUri: /b, FsEmpty: /c, FsUri: /d, L: [/e]}}]
  script: {actions: {onRun: {command: x}}}
"#),
                params: &[],
                steps: &[
                    (
                        0,
                        &[
                            r#"JobTemplate/E: FsEmpty=path:, FsUri=path:s3://b/fs, L=list[path]:["","s3://b/l"], LitEmpty=path:, LitUri=path:s3://b/lit"#,
                        ],
                    ),
                    (
                        1,
                        &[
                            r#"JobTemplate/E: FsEmpty=path:/c, FsUri=path:/d, L=list[path]:["/e"], LitEmpty=path:/a, LitUri=path:/b"#,
                        ],
                    ),
                ],
            },
        ),
        (
            // A single expression or text around one.
            "relative format-string defaults are never joined",
            Rendered {
                src: jt(
                    r#"parameterDefinitions: [{name: Sub, type: STRING, default: s}]
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: Single, type: PATH, default: "{{ 'rel' }}"}
  - {name: Text, type: PATH, default: "rel/{{Param.Sub}}"}
  - {name: Dot, type: PATH, default: "./{{Param.Sub}}"}
  variables: {V: v}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                params: &[],
                steps: &[(
                    0,
                    &["JobTemplate/E: Dot=path:./s, Single=path:rel, Text=path:rel/s"],
                )],
            },
        ),
        (
            // An empty, a URI and a relative result of a multi-segment
            // `default`, a single-expression LIST[PATH] `default`, and a
            // multi-segment entry value.
            "format-string values of any form",
            Rendered {
                src: jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: ME, type: PATH, default: "{{ '' }}{{ '' }}"}
  - {name: MU, type: PATH, default: "s3://b/{{ 'k' }}"}
  - {name: MR, type: PATH, default: "rel/{{ 'k' }}"}
  - {name: OL, type: "LIST[PATH]", default: "{{ ['', 's3://b/x', 'rel/y'] }}"}
  - {name: X, type: PATH, default: /x}
  variables: {V: v}
steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies: [{environment: E, parameters: {X: "{{ '' }}{{ '' }}"}}]
  script: {actions: {onRun: {command: x}}}
"#),
                params: &[],
                steps: &[
                    (
                        0,
                        &[
                            r#"JobTemplate/E: ME=path:, MR=path:rel/k, MU=path:s3://b/k, OL=list[path]:["","s3://b/x","rel/y"], X=path:/x"#,
                        ],
                    ),
                    (
                        1,
                        &[
                            r#"JobTemplate/E: ME=path:, MR=path:rel/k, MU=path:s3://b/k, OL=list[path]:["","s3://b/x","rel/y"], X=path:"#,
                        ],
                    ),
                ],
            },
        ),
    ]);
    table(&rows, Rendered::check);
}

/// A [`path_rows`] row: the Job Template, the format, the `Dir` and list
/// values, and Step 0's values.
type PathRow = (
    String,
    PathFormat,
    &'static str,
    Option<&'static [&'static str]>,
    String,
);

/// Create each row's Job with `Dir` (and `Mounts`, when the row has them) in
/// the row's path format, and compare Step 0's values.
fn path_rows(rows: &[(&str, PathRow)]) {
    table(rows, |(src, format, dir, mounts, expected)| {
        let jt = job_ok(src);
        let lists: Vec<(&str, &[&str])> = mounts.iter().map(|m| ("Mounts", *m)).collect();
        let params = params_in_with(&jt, &[("Dir", dir)], &lists, *format);
        let job = create_job(&jt, &[], &params, &template_ctx(&jt))
            .unwrap_or_else(|e| panic!("{dir}: {e}"));
        assert_eq!(rendered_values(&job.steps[0]), [expected.as_str()], "{dir}");
    });
}

/// A PATH Job Parameter given in a path format, read by a Job
/// Environment's values. A PATH or LIST[PATH] value written as a single
/// `{{ }}` expression whose result is a `string` (`RawParam.<PATH>`) or a
/// `list[string]` keeps that text (§4.5 item 3): `{{RawParam.Dir}}` with
/// `/data`, `C:\x` or `\\server\share` is exactly that string, as the
/// literal and a multi-segment format string with the same text are. Job
/// creation has no path format to convert it in.
#[test]
fn a_path_job_parameter_in_a_path_format_is_read_as_written() {
    let raw = |format: PathFormat, dir: &'static str, mounts: &'static [&'static str]| -> PathRow {
        let lit = format!("'{dir}'");
        (
            jt(&RAW.replace("LITERAL", &lit)),
            format,
            dir,
            Some(mounts),
            format!(
                "JobTemplate/E: L=list[path]:{}, Lit=path:{dir}, Multi=path:{dir}, P=path:{dir}",
                serde_json::to_string(mounts).unwrap()
            ),
        )
    };
    path_rows(&[
        (
            "RawParam POSIX /data",
            raw(PathFormat::Posix, "/data", &["/a", "/b/c"]),
        ),
        (
            r"RawParam WINDOWS C:\x",
            raw(PathFormat::Windows, r"C:\x", &[r"C:\a", r"D:\b"]),
        ),
        (
            r"RawParam WINDOWS \\server\share",
            raw(
                PathFormat::Windows,
                r"\\server\share",
                &[r"\\srv\a", r"E:\b"],
            ),
        ),
    ]);
}

/// A `path` result of a PATH Job Parameter given in a path format evaluates
/// with POSIX semantics (Expression Language §1.2.1): `path(RawParam.Dir) /
/// 'x'` joins with `/` and treats `\` as a filename character, whatever
/// format the Job Parameter was given in. Nothing in the context selects
/// another format, so the result is the same on every host (this test has
/// no `cfg`, and CI runs it on Linux, macOS and Windows).
#[test]
fn a_path_result_evaluates_with_posix_semantics_whatever_the_format() {
    let posix_src = jt(PATHS)
        .replace(
            r#"parameterDefinitions: [{name: Opt, type: PATH, default: ""}]"#,
            "parameterDefinitions: [{name: Dir, type: PATH}]",
        )
        .replace("P: VALUE_P", r#"P: "{{ path(RawParam.Dir) / 'x' }}""#)
        .replace(
            "L: VALUE_L",
            r#"L: "{{ [path(RawParam.Dir) / 'y', path(RawParam.Dir).parent] }}""#,
        );
    let posix = |format: PathFormat, dir: &'static str, expected: &str| -> PathRow {
        (posix_src.clone(), format, dir, None, expected.to_string())
    };
    path_rows(&[
        (
            "path() POSIX /data/in",
            posix(
                PathFormat::Posix,
                "/data/in",
                r#"JobTemplate/E: L=list[path]:["/data/in/y","/data"], P=path:/data/in/x"#,
            ),
        ),
        (
            r"path() WINDOWS C:\data\in",
            posix(
                PathFormat::Windows,
                r"C:\data\in",
                r#"JobTemplate/E: L=list[path]:["C:\\data\\in/y","."], P=path:C:\data\in/x"#,
            ),
        ),
        (
            "path() WINDOWS C:/data/in",
            posix(
                PathFormat::Windows,
                "C:/data/in",
                r#"JobTemplate/E: L=list[path]:["C:/data/in/y","C:/data"], P=path:C:/data/in/x"#,
            ),
        ),
    ]);
}

/// Expression Language §1.2.1: TEMPLATE-scope fields (§7.3.2, §7.4) and a
/// Step's `let` bindings evaluate with POSIX semantics, so a path
/// operation joins with `/`, a Windows drive path included, and a
/// Windows-looking string is one POSIX path name. A multi-segment format
/// string's result is a string, but the path operations inside it still
/// use POSIX semantics.
#[test]
fn path_operations_use_posix_semantics() {
    let rows = [
        (
            "a Job Environment's format-string default",
            Rendered {
                src: jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: Win, type: PATH, default: "{{ path('C:/tools') / 'bin' }}"}
  - {name: Posix, type: PATH, default: "{{ '/opt' }}/bin"}
  - {name: L, type: "LIST[PATH]", default: "{{ [path('C:/x') / 'y', path('rel') / 'z'] }}"}
  variables: {V: v}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
"#),
                params: &[],
                steps: &[(
                    0,
                    &[r#"JobTemplate/E: L=list[path]:["C:/x/y","rel/z"], Posix=path:/opt/bin, Win=path:C:/tools/bin"#],
                )],
            },
        ),
        (
            "a multi-segment entry value and default",
            Rendered {
                src: jt(&PATHS
                    .replace(
                        "  - {name: L, type: \"LIST[PATH]\", default: []}",
                        "  - {name: L, type: \"LIST[PATH]\", default: []}\n  - {name: D, type: PATH, default: \"{{ path('C:/d') / 'e' }}/f\"}",
                    )
                    .replace("P: VALUE_P", r#"P: "{{ path('C:/a') / 'b' }}/x""#)
                    .replace("L: VALUE_L", "L: []")),
                params: &[],
                steps: &[(
                    0,
                    &["JobTemplate/E: D=path:C:/d/e/f, L=list[path]:[], P=path:C:/a/b/x"],
                )],
            },
        ),
        (
            // `/` joins a Windows-looking string, and its `name` is the
            // whole string.
            "a Job Environment's default",
            Rendered {
                src: jt(r#"parameterDefinitions: [{name: Root, type: STRING, default: 'C:\data\proj'}]
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: Sub, type: PATH, default: "{{ path(Param.Root) / 'sub' }}"}
  - {name: Name, type: STRING, default: "{{ path(Param.Root).name }}"}
  variables: {V: v}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
"#),
                params: &[],
                steps: &[(
                    0,
                    &[r"JobTemplate/E: Name=string:C:\data\proj, Sub=path:C:\data\proj/sub"],
                )],
            },
        ),
        (
            // The Step's `let` bindings are evaluated once, and the script
            // and the entries read the same values: `D:\out` is one POSIX
            // path name, so `k` evaluates, and `m.parent / 'x'` joins with
            // `/`.
            "the script and the entries read the same let values",
            Rendered {
                src: jt(r#"parameterDefinitions: [{name: Root, type: STRING, default: 'D:\out'}]
jobEnvironments:
- name: E
  envParameterDefinitions: [{name: P, type: PATH, default: 'C:\p'}]
  variables: {V: v}
steps:
- name: S
  let: ["k = [1][len(path(Param.Root).parts) - 1]", "base = path(Param.Root)", "m = base / 'run'"]
  dependencies: [{environment: E, parameters: {P: "{{ m.parent / 'x' }}"}}]
  script: {actions: {onRun: {command: "{{ k }}"}}}
"#),
                params: &[],
                steps: &[(0, &[r"JobTemplate/E: P=path:D:\out/x"])],
            },
        ),
    ];
    table(&rows, Rendered::check);
}

/// §3.2.2 compares PATH values by their unmapped strings, and since the
/// values are kept as written, `C:\x`, `C:/x` and `c:\X` are three
/// different values: neither separators nor letter case are normalized.
#[test]
fn path_values_written_differently_are_different_values() {
    let job = create_ok(
        &jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: P, type: PATH, default: /p}
  - {name: L, type: "LIST[PATH]", default: [/a]}
  variables: {V: v}
steps:
- name: Back
  dependencies: [{environment: E, parameters: {P: 'C:\x'}}]
  script: {actions: {onRun: {command: x}}}
- name: Fwd
  dependencies: [{environment: E, parameters: {P: 'C:/x'}}]
  script: {actions: {onRun: {command: x}}}
- name: Case
  dependencies: [{environment: E, parameters: {P: 'c:\X'}}]
  script: {actions: {onRun: {command: x}}}
- name: List
  dependencies: [{environment: E, parameters: {L: ['\a']}}]
  script: {actions: {onRun: {command: x}}}
- name: Same
  dependencies: [{environment: E, parameters: {P: 'C:\x'}}]
  script: {actions: {onRun: {command: x}}}
- name: Default
  script: {actions: {onRun: {command: x}}}
"#),
        &[],
    );
    let s = &job.steps;
    assert!(!s[0].environment_parameters_equal(&s[1]), "separators");
    assert!(!s[0].environment_parameters_equal(&s[2]), "letter case");
    assert!(
        !s[3].environment_parameters_equal(&s[5]),
        "list element separators"
    );
    assert!(s[0].environment_parameters_equal(&s[4]), "the same text");
}

#[test]
fn a_let_binding_that_fails_with_posix_semantics_is_reported_once() {
    // The Step's `let` bindings are evaluated once, with POSIX semantics, so
    // a failing one is the Step's ordinary `let` error, reported once.
    let src = jt(PATH_LET)
        .replace(
            "parameterDefinitions: [{name: Root, type: STRING, default: 'C:\\data\\proj'}]",
            "parameterDefinitions: [{name: Root, type: STRING}, {name: Base, type: STRING}]",
        )
        .replace(
            r#"let: ["p = path(Param.Root) / 'sub'", "q = p.parent"]"#,
            r#"let: ["r = path(Param.Root).relative_to(Param.Base)"]"#,
        )
        .replace(
            r#"{A: "{{ p }}", B: "{{ q / 'x' }}", N: "{{ q.name }}"}"#,
            r#"{N: "{{ r }}"}"#,
        )
        .replace("  - {name: A, type: PATH, default: 'C:\\a'}\n  - {name: B, type: PATH, default: 'C:\\b'}\n", "");
    let job = create_ok(&src, &[("Root", "/a/b"), ("Base", "/a")]);
    assert_eq!(
        rendered_values(&job.steps[0]),
        ["JobTemplate/E: N=string:b"]
    );
    create_err(
        &src,
        &[("Root", "/a/b"), ("Base", "/c")],
        &[
            "steps[0] -> let[0]:\n\tInvalid expression in let binding 'r': relative_to failed: \
           '/a/b' is not relative to '/c'\n  r = path(Param.Root).relative_to(Param.Base)\n      \
           ~~~~~~~~~~~~~~~~~^~~~~~~~~~~~~~~~~~~~~~~",
        ],
    );
}

// ── §3.2.2: equality ─────────────────────────────────────────────────

/// §3.2.2: values compare by their resolved values. A FLOAT keeps the text
/// it was written with, so the same number written differently is a
/// different value, scalar or element; white space around a FLOAT is not
/// part of its text (§7.5), and an expression that copies a FLOAT keeps its
/// text (Expression Language §1.3.4), and equal values have one transport
/// form. An INT or BOOL resolves to one value whatever its spelling.
/// Strings compare by code points, without Unicode normalization, and
/// PATH values by their unmapped strings. Each row is the values Steps A
/// and B supply, in a table for how they must compare.
#[test]
fn environment_values_equality() {
    let unequal_both_ways = [
        ("3.10, 3.1", (r#"{F: "3.10"}"#, r#"{F: "3.1"}"#)),
        ("1.0, 1.00", (r#"{F: "1.0"}"#, r#"{F: "1.00"}"#)),
        ("[1.50], [1.5]", (r#"{Fs: ["1.50"]}"#, r#"{Fs: ["1.5"]}"#)),
        (
            "[2.5, 1.50]",
            (r#"{Fs: ["2.5", "1.50"]}"#, r#"{Fs: ["2.5", "1.5"]}"#),
        ),
        ("1e2, 100.0", (r#"{F: "1e2"}"#, r#"{F: "100.0"}"#)),
        // A YAML number has no text of its own: 1.50 is written 1.5.
        ("YAML 1.50", (r#"{F: 1.50}"#, r#"{F: "1.50"}"#)),
        ("YAML [1.50]", (r#"{Fs: [1.50]}"#, r#"{Fs: ["1.50"]}"#)),
        ("YAML 2", ("{F: 2}", r#"{F: "2"}"#)),
        // Exponent case and a sign are part of the text.
        ("1E2, 1e2", (r#"{F: "1E2"}"#, r#"{F: "1e2"}"#)),
        ("+3.1, 3.1", (r#"{F: "+3.1"}"#, r#"{F: "3.1"}"#)),
    ];
    let equal_same_form = [
        ("white space", (r#"{F: "3.10"}"#, r#"{F: " 3.10 "}"#)),
        ("a copied FLOAT", (r#"{F: "3.10"}"#, r#"{F: "{{ 3.10 }}"}"#)),
        (
            "element white space",
            (r#"{Fs: ["1.50", "2"]}"#, r#"{Fs: [" 1.50 ", "2"]}"#),
        ),
        ("YAML 1.50, 1.5", (r#"{F: 1.50}"#, r#"{F: "1.5"}"#)),
        ("YAML 2, 2.0", ("{F: 2}", r#"{F: "2.0"}"#)),
    ];
    let equal = [
        ("INT 007", (r#"{N: "007"}"#, "{N: 7}")),
        ("INT ' 7 '", (r#"{N: " 7 "}"#, "{N: 7}")),
        ("BOOL yes", (r#"{B: "yes"}"#, "{B: true}")),
        ("INT element 01", (r#"{Ls: [["01", 2]]}"#, "{Ls: [[1, 2]]}")),
        ("escaped é", (r#"{S: "caf\u00e9"}"#, r#"{S: "café"}"#)),
    ];
    let unequal = [
        ("list shape", ("{Ls: [[1, 2]]}", "{Ls: [[1], [2]]}")),
        // U+00E9 and "e" with U+0301 look alike but are different code
        // points.
        (
            "combining é",
            (r#"{S: "caf\u00e9"}"#, r#"{S: "cafe\u0301"}"#),
        ),
        ("INT 1, 2", ("{N: 1}", "{N: 2}")),
        ("FLOAT 1.5, 1.25", ("{F: 1.5}", "{F: 1.25}")),
        ("list length", ("{Fs: [1.5]}", "{Fs: [1.5, 1.5]}")),
        // PATH values compare by unmapped string: `/a/b` is not `/a//b`.
        ("PATH /a//b", ("{P: /a/b}", "{P: /a//b}")),
    ];
    for (cmp, rows) in [
        (Cmp::UnequalBothWays, &unequal_both_ways[..]),
        (Cmp::EqualSameForm, &equal_same_form[..]),
        (Cmp::Equal, &equal[..]),
        (Cmp::Unequal, &unequal[..]),
    ] {
        table(rows, |(a, b)| {
            let job = pair(a, b);
            assert_compares(&job.steps[0], &job.steps[1], &cmp);
        });
    }
}

/// §3.2.2: values whose definitions differ in name, type or count compare
/// unequal, and a STRING compares by its text even when it looks like a
/// FLOAT. Each row is two Steps' Environment `E` definitions, every value
/// from its default.
#[test]
fn environment_values_equality_follows_the_definitions() {
    let x = "[{name: X, type: INT, default: 1}]";
    let rows = [
        (
            "STRING 1.0 vs 1.00",
            (
                r#"[{name: S, type: STRING, default: "1.0"}]"#,
                r#"[{name: S, type: STRING, default: "1.00"}]"#,
                Cmp::Unequal,
            ),
        ),
        (
            "another name",
            (
                x,
                "[{name: Y, type: INT, default: 1}]",
                Cmp::UnequalBothWays,
            ),
        ),
        (
            "another type",
            (
                x,
                "[{name: X, type: FLOAT, default: 1}]",
                Cmp::UnequalBothWays,
            ),
        ),
        (
            // The same transport text "1" with another type: only the
            // type differs.
            "another type, the same text",
            (
                x,
                r#"[{name: X, type: STRING, default: "1"}]"#,
                Cmp::UnequalBothWays,
            ),
        ),
        (
            "another count",
            (
                x,
                "[{name: X, type: INT, default: 1}, {name: Z, type: INT, default: 1}]",
                Cmp::UnequalBothWays,
            ),
        ),
        ("the same definitions", (x, x, Cmp::Equal)),
    ];
    table(&rows, |(a, b, cmp)| {
        assert_compares(&step_with_defs(a), &step_with_defs(b), cmp)
    });
}

#[test]
fn an_int_value_compares_as_resolved() {
    // An INT value written `0{{ Param.N }}` resolves to the INT 1 (§3.2.2:
    // values are equal when they resolve the same), so it equals a literal
    // `1`.
    let src = jt("parameterDefinitions: [{name: N, type: INT, default: 1}]\n\
              jobEnvironments:\n- name: E\n  envParameterDefinitions: [{name: I, type: INT}]\n  \
              variables: {V: \"{{Env.Param.I}}\"}\n\
              steps:\n\
              - name: A\n  dependencies: [{environment: E, parameters: {I: \"0{{ Param.N }}\"}}]\n  \
              script: {actions: {onRun: {command: x}}}\n\
              - name: B\n  dependencies: [{environment: E, parameters: {I: 1}}]\n  \
              script: {actions: {onRun: {command: x}}}\n");
    let job = create_ok(&src, &[]);
    let [a, b] = [0, 1].map(|n| &job.steps[n]);
    assert_eq!(rendered_values(a), ["JobTemplate/E: I=int:1"]);
    assert!(a.environment_parameters_equal(b));
}

#[test]
fn a_deserialized_job_compares_values_by_their_stored_text() {
    // The comparison assumes values in the form `create_job` writes them
    // (`Step::environment_parameters_equal`). A deserialized Step whose INT or
    // BOOL is spelled another way compares by that text, although a Session
    // renders it alike; a FLOAT respelled renders differently too
    // (RANGE_EXPR, which compares by canonical form, is
    // range_expr_values_compare_by_value).
    let job = pair("{N: 0}", "{N: 0}");
    let respell = |name: &str, text: &str| {
        let mut json = serde_json::to_value(&job.steps[1]).unwrap();
        let entries = json["environmentParameters"][0]["values"]
            .as_array_mut()
            .unwrap();
        let entry = entries.iter_mut().find(|e| e["name"] == name).unwrap();
        entry["value"] = serde_json::Value::String(text.to_string());
        serde_json::from_value::<Step>(json).unwrap()
    };
    let a = &job.steps[0];
    assert!(a.environment_parameters_equal(&respell("N", "0")));
    for (name, text) in [("N", "000"), ("B", "no"), ("F", "0.00")] {
        assert!(
            !a.environment_parameters_equal(&respell(name, text)),
            "{name}={text}"
        );
    }
}

#[test]
fn equality_matches_environments_by_document_and_name() {
    let job = pair("{N: 1}", "{N: 1}");
    let a = &job.steps[0];
    let mut b = job.steps[1].clone();
    assert!(a.environment_parameters_equal(&b));
    // The same values under another document are another Environment.
    b.environment_parameters.as_mut().unwrap()[0].document = Document::EnvironmentTemplate {
        index: 0,
        label: None,
    };
    assert!(!a.environment_parameters_equal(&b));
    // A Step with no values differs from one with values, both ways.
    b.environment_parameters = None;
    assert!(!a.environment_parameters_equal(&b));
    assert!(!b.environment_parameters_equal(a));
    assert!(b.environment_parameters_equal(&b.clone()));
}

#[test]
fn equality_matches_several_environments_of_one_document_in_any_order() {
    let job = create_ok(
        &jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: N, type: INT, default: 0}]
  variables: {V: v}
- name: F
  envParameterDefinitions: [{name: N, type: INT, default: 0}]
  variables: {V: v}
steps:
- name: A
  script: {actions: {onRun: {command: x}}}
- name: B
  script: {actions: {onRun: {command: x}}}
- name: C
  dependencies: [{environment: F, parameters: {N: 1}}]
  script: {actions: {onRun: {command: x}}}
"#),
        &[],
    );
    assert!(job.steps[0].environment_parameters_equal(&job.steps[1]));
    let mut b = job.steps[1].clone();
    b.environment_parameters.as_mut().unwrap().swap(0, 1);
    assert!(job.steps[0].environment_parameters_equal(&b));
    assert!(!job.steps[0].environment_parameters_equal(&job.steps[2]));
}

#[test]
fn equality_is_symmetric_when_a_list_repeats_an_environment() {
    let job = pair("{N: 1}", "{N: 1}");
    let mut a = job.steps[0].clone();
    let b = job.steps[1].clone();
    // `a` lists E twice; `b` lists E and another Environment.
    let e = a.environment_parameters.as_ref().unwrap()[0].clone();
    a.environment_parameters.as_mut().unwrap().push(e.clone());
    let mut b2 = b.clone();
    let mut f = e;
    f.environment = "F".to_string();
    b2.environment_parameters.as_mut().unwrap().push(f);
    assert!(!a.environment_parameters_equal(&b2));
    assert!(!b2.environment_parameters_equal(&a));
    assert!(!a.environment_parameters_equal(&a.clone()));
}

#[test]
fn steps_with_equal_values_hash_equal_and_different_values_differ() {
    let job = pair("{N: 1}", r#"{N: "1"}"#);
    let (a, b) = (&job.steps[0], &job.steps[1]);
    assert_eq!(a.environment_parameters, b.environment_parameters);
    assert_eq!(
        hash_of(&a.environment_parameters),
        hash_of(&b.environment_parameters)
    );
    let other = pair("{N: 2}", "{N: 2}");
    assert_ne!(
        a.environment_parameters,
        other.steps[0].environment_parameters
    );
    assert_ne!(
        hash_of(&a.environment_parameters),
        hash_of(&other.steps[0].environment_parameters)
    );
}

// ── A Job Template built or edited in code ───────────────────────────

#[test]
fn create_job_checks_the_entries_of_an_edited_template() {
    let need = format!(
        "steps[0]:\n\t{}",
        missing_parameters_message("S", "'Need' of Environment 'E'")
    );
    let other = undeclared("steps[0] -> dependencies[0]", "S", "Other", "'E'", "Need");
    type Row<'a> = (&'a str, fn(&mut JobTemplate), Vec<&'a str>);
    let rows: [(&str, Row<'_>); 3] = [
        (
            "an undeclared key and a missing required parameter",
            (
                r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: Need, type: STRING}]
  variables: {V: v}
steps:
- name: S
  dependencies: [{environment: E, parameters: {Need: n}}]
  script: {actions: {onRun: {command: x}}}
"#,
                |jt| {
                    let deps = jt.steps[0].dependencies.as_mut().unwrap();
                    let map = &mut deps[0].parameters.as_mut().unwrap().0;
                    let need = map.remove("Need").unwrap();
                    map.insert("Other".to_string(), need);
                },
                vec![
                    other.as_str(),
                    need.as_str(),
                ],
            ),
        ),
        (
            "keys for a Job Environment without parameters",
            (
                r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: N, type: INT, default: 1}]
  variables: {V: v}
steps:
- name: S
  dependencies: [{environment: E, parameters: {N: 2}}]
  script: {actions: {onRun: {command: x}}}
"#,
                |jt| jt.job_environments.as_mut().unwrap()[0].env_parameter_definitions = None,
                vec!["steps[0] -> dependencies[0] -> parameters:\n\tStep 'S' supplies parameter N to Environment 'E', which declares no parameters, so this entry must not supply any."],
            ),
        ),
        (
            // Template validation rejects the value; job creation reports
            // it once, and does not go on to resolve it.
            "a list-typed value that is not a single expression",
            (
                r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: L, type: "LIST[INT]"}]
  variables: {V: v}
steps:
- name: S
  dependencies: [{environment: E, parameters: {L: "{{ [1] }}"}}]
  script: {actions: {onRun: {command: x}}}
"#,
                |jt| {
                    let deps = jt.steps[0].dependencies.as_mut().unwrap();
                    let map = &mut deps[0].parameters.as_mut().unwrap().0;
                    map.insert(
                        "L".to_string(),
                        EnvironmentParameterValue::FormatString(
                            FormatString::new("a{{ [1] }}").unwrap(),
                        ),
                    );
                },
                vec!["steps[0] -> dependencies[0] -> parameters -> L:\n\ta LIST[INT] parameter has no string form, so a format-string value for it must be a single '{{ }}' expression."],
            ),
        ),
    ];
    table(&rows, |(body, edit, expected)| {
        let mut jt = job_ok(&jt(body));
        let params = job_params(&jt, &[]);
        edit(&mut jt);
        let err = create_job(&jt, &[], &params, &template_ctx(&jt)).unwrap_err();
        assert_errors(&err.to_string(), "JobTemplate", expected);
    });
}

#[test]
fn create_job_rejects_a_second_entry_for_an_environment_in_an_edited_template() {
    let mut jt = job_ok(&jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: N, type: INT, default: 0}]
  variables: {V: v}
steps:
- name: S
  dependencies: [{environment: E, parameters: {N: 1}}, {environment: Ext, parameters: {I: 1}}]
  script: {actions: {onRun: {command: x}}}
"#));
    let params = job_params(&jt, &[]);
    let deps = jt.steps[0].dependencies.as_mut().unwrap();
    let (e, x) = (deps[0].clone(), deps[1].clone());
    deps.push(e);
    deps.push(x);
    // The duplicates are §7.4.1 step 2 errors; the first Ext entry is still
    // resolved, in step 3, and names no Environment.
    let err = create_job(&jt, &[], &params, &template_ctx(&jt)).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Model validation error: 3 validation errors for JobTemplate\n\
         steps[0] -> dependencies[2] -> environment:\n\tduplicate environment dependency 'E'.\n\
         steps[0] -> dependencies[3] -> environment:\n\tduplicate environment dependency 'Ext'.\n\
         steps[0] -> dependencies[1] -> environment:\n\tnames Environment 'Ext', which is not a \
         jobEnvironments entry of the Job Template, and no Environment Template is attached. The \
         entry is required; set 'required: false' if the Step can run without the Environment \
         (Template Schemas §3.2.1 item 2)."
    );
}

/// A later `jobEnvironments` entry with an earlier one's name follows the
/// first, so one that declares parameters is an error rather than having
/// its definitions ignored: here the second `E` has a parameter without a
/// `default` that no Step supplies. Its literal defaults and duplicated
/// parameter names are checked as every other Job Environment's are.
#[test]
fn an_edited_template_with_a_duplicated_job_environment_that_declares_parameters_is_rejected() {
    let mut template = job_ok(&jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: P, type: INT, default: 1}]
  variables: {V: v}
steps:
- name: A
  dependencies: [{environment: E, parameters: {P: 1}}]
  script: {actions: {onRun: {command: x}}}
"#));
    let params = job_params(&template, &[]);
    let second = job_ok(&jt(r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: Q, type: STRING}, {name: R, type: INT, default: 2}]
  variables: {V: v}
steps:
- name: A
  dependencies: [{environment: E, parameters: {Q: q}}]
  script: {actions: {onRun: {command: x}}}
"#))
    .job_environments
    .unwrap()
    .remove(0);
    template
        .job_environments
        .as_mut()
        .unwrap()
        .push(second.clone());
    let err = create_job(&template, &[], &params, &template_ctx(&template)).unwrap_err();
    assert_errors(
        &err.to_string(),
        "JobTemplate",
        &["jobEnvironments[1]:\n\tduplicate environment name: 'E'"],
    );
    // Its literal defaults are still checked, as every other Job
    // Environment's are: here R's, edited to one that does not convert. And
    // its errors keep its place in the Job's Environment order, before those
    // of a third Environment F whose literal default fails too.
    let mut bad = second;
    bad.env_parameter_definitions.as_mut().unwrap()[1].default = Some(
        EnvironmentParameterValue::Literal(serde_json::json!("notint")),
    );
    let mut third = bad.clone();
    third.name = "F".to_string();
    // No Step requests F, so its parameter without a default is no error.
    third.activation = Some(openjd_model::template::EnvironmentActivation::OnRequest);
    third.env_parameter_definitions.as_mut().unwrap()[1].default =
        Some(EnvironmentParameterValue::Literal(serde_json::json!("bad")));
    let envs = template.job_environments.as_mut().unwrap();
    envs[1] = bad;
    envs.push(third);
    let err = create_job(&template, &[], &params, &template_ctx(&template)).unwrap_err();
    assert_errors(
        &err.to_string(),
        "JobTemplate",
        &[
            "jobEnvironments[1]:\n\tduplicate environment name: 'E'",
            "jobEnvironments[1] -> envParameterDefinitions[1] -> default:\n\tis not a valid INT value: Cannot parse 'notint' as integer",
            "jobEnvironments[2] -> envParameterDefinitions[1] -> default:\n\tis not a valid INT value: Cannot parse 'bad' as integer",
        ],
    );
}

/// A duplicated parameter name in one Environment (a template-validation
/// error, reachable by editing a decoded template) is an error at the later
/// definition, with template validation's message, and its literal
/// `default` is checked against its own definition, as there. The first
/// definition is used, so a Step's value is typed by it. The definitions'
/// errors are in written order, and each keeps its path: here a literal
/// `default` before the duplicate, the duplicate's, and, for Step `A`,
/// which takes it, a non-literal one after it.
#[test]
fn an_edited_template_with_a_duplicated_parameter_name_is_rejected() {
    let mut template = job_ok(&jt(
        r#"parameterDefinitions: [{name: W, type: STRING, default: nope}]
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: S, type: INT, default: 2}
  - {name: P, type: INT, default: 1}
  - {name: T, type: INT, default: "{{ Param.W }}"}
  variables: {V: v}
steps:
- name: A
  dependencies: [{environment: E, parameters: {P: 3, S: 4}}]
  script: {actions: {onRun: {command: x}}}
"#,
    ));
    let params = job_params(&template, &[]);
    // `[S, P, P, T]`: the second P a FLOAT with `maxValue: 1`, S's literal
    // default edited to one that does not convert, and the second P's to
    // "1.5", which breaks its own maximum; checked against the first P, an
    // INT, it would give a conversion error instead.
    let other = job_ok(&jt(r#"jobEnvironments:
- name: E
  activation: ON_REQUEST
  envParameterDefinitions: [{name: P, type: FLOAT, maxValue: 1}]
  variables: {V: v}
steps:
- name: A
  script: {actions: {onRun: {command: x}}}
"#));
    let mut duplicate = other.job_environments.unwrap()[0]
        .env_parameter_definitions
        .as_ref()
        .unwrap()[0]
        .clone();
    duplicate.default = Some(EnvironmentParameterValue::Literal(serde_json::json!("1.5")));
    let defs = template.job_environments.as_mut().unwrap()[0]
        .env_parameter_definitions
        .as_mut()
        .unwrap();
    defs.insert(2, duplicate);
    defs[0].default = Some(EnvironmentParameterValue::Literal(serde_json::json!(
        "notint"
    )));
    let err = create_job(&template, &[], &params, &template_ctx(&template)).unwrap_err();
    assert_errors(
        &err.to_string(),
        "JobTemplate",
        &[
            "jobEnvironments[0] -> envParameterDefinitions[0] -> default:\n\tis not a valid INT value: Cannot parse 'notint' as integer",
            "jobEnvironments[0] -> envParameterDefinitions[2]:\n\tduplicate parameter name: 'P'",
            "jobEnvironments[0] -> envParameterDefinitions[2] -> default:\n\tParameter 'P': value 1.5 exceeds maximum 1",
            "jobEnvironments[0] -> envParameterDefinitions[3] -> default:\n\tfor Step 'A', which does not supply this parameter: could not be resolved as a value of type INT: Cannot convert 'nope' to int: invalid digit found in string",
        ],
    );
}

// ── Cost ─────────────────────────────────────────────────────────────

/// Run `f` on its own thread and fail if it does not finish within `limit`,
/// as `test_chunk_scaling::within_deadline` does for huge ranges.
fn within_deadline<F: FnOnce() + Send + 'static>(limit: std::time::Duration, f: F) {
    let (done, finished) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        f();
        let _ = done.send(());
    });
    match finished.recv_timeout(limit) {
        Ok(()) => worker.join().unwrap(),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            std::panic::resume_unwind(worker.join().unwrap_err())
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("did not finish within {limit:?}: is job creation quadratic in the Job Environments?")
        }
    }
}

/// A Job Template with `head`, `count` Job Environments `E0`, `E1`, ...
/// each written as `env` with `NAME` for its name, and `steps` Steps.
fn many_job_environments(head: &str, env: &str, count: usize, steps: usize) -> String {
    let mut src = format!("{head}jobEnvironments:\n");
    for i in 0..count {
        src.push_str(&env.replace("NAME", &format!("E{i}")));
    }
    src.push_str("steps:\n");
    for k in 0..steps {
        src.push_str(&format!(
            "- name: S{k}\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
        ));
    }
    src
}

/// Create the Job from `src` within `limit`; decoding is not timed.
fn creates_within(src: &str, limit: std::time::Duration) {
    let jt = job_ok(src);
    let params = job_params(&jt, &[]);
    within_deadline(limit, move || {
        create_job(&jt, &[], &params, &template_ctx(&jt)).unwrap();
    });
}

/// `Job.EnvNames` holds every Job Environment's name, so job creation binds
/// it only for a Job Template that lists `ENV_PARAMS`, and gives a Job
/// Environment's carried-forward checks the list only when the Environment
/// reads it. Otherwise each of `count` Environments' checks would copy a
/// list of `count` names: in a debug build, 12,000 Job Environments take
/// about 0.3 s, and about 12 s with the copy.
#[test]
fn job_creation_is_linear_in_job_environments_that_do_not_read_job_env_names() {
    let env = "- {name: NAME, variables: {V: v}}\n";
    let rows = [
        (
            "EXPR only",
            "specificationVersion: jobtemplate-2023-09\nextensions: [EXPR]\nname: J\n",
        ),
        ("ENV_PARAMS", crate::env_params_common::HEAD),
    ];
    table(&rows, |head| {
        creates_within(
            &many_job_environments(head, env, 12_000, 1),
            std::time::Duration::from_secs(4),
        )
    });
}

/// The `WRAP_ACTIONS` single-layer rule looks up each wrapping Environment
/// in a set of the Step's entered names, so it is linear in the Job
/// Environments per Step: in a debug build, 3,000 wrapping Job Environments
/// and 50 Steps take about 0.7 s, and about 19 s with a scan of every Job
/// Environment per wrapping one.
#[test]
fn the_single_layer_check_is_linear_in_job_environments_per_step() {
    let env =
        "- {name: NAME, activation: ON_REQUEST, script: {actions: {onWrapEnvEnter: {command: x}, \
               onWrapTaskRun: {command: x}, onWrapEnvExit: {command: x}}}}\n";
    creates_within(
        &many_job_environments(crate::env_params_common::WRAP_HEAD, env, 3_000, 50),
        std::time::Duration::from_secs(5),
    );
}

/// Constraint 5 looks each supplied key up in a set of the declared names,
/// so an entry costs O(its keys): a Job Template built in code (template
/// validation caps both at 50) with 32,000 definitions and an entry that
/// supplies 32,000 keys, half undeclared, takes about 1.4 s for the whole
/// test in a debug build, and more than 4 s with a scan of every definition
/// per key.
#[test]
fn constraint_5_is_linear_in_the_keys_and_definitions() {
    let n = 32_000;
    let defs: Vec<serde_json::Value> = (0..n)
        .map(|i| serde_json::json!({"name": format!("P{i}"), "type": "INT", "default": 1}))
        .collect();
    let keys: serde_json::Map<String, serde_json::Value> = (0..n)
        .map(|i| {
            let name = if i % 2 == 0 {
                format!("P{i}")
            } else {
                format!("Q{i}")
            };
            (name, serde_json::json!(2))
        })
        .collect();
    let jt: JobTemplate = serde_json::from_value(serde_json::json!({
        "specificationVersion": "jobtemplate-2023-09",
        "extensions": ["ENV_PARAMS", "EXPR"],
        "name": "J",
        "jobEnvironments": [{"name": "E", "envParameterDefinitions": defs, "variables": {"V": "v"}}],
        "steps": [{
            "name": "S",
            "dependencies": [{"environment": "E", "parameters": keys}],
            "script": {"actions": {"onRun": {"command": "x"}}}
        }]
    }))
    .unwrap();
    let params = JobParameterValues::new();
    within_deadline(std::time::Duration::from_secs(4), move || {
        let err = create_job(&jt, &[], &params, &jt.default_validation_context()).unwrap_err();
        assert!(err.to_string().contains("which declares no such parameter"));
    });
}

/// One failing format-string value reads the same at template validation,
/// where its value is known there, and at job creation, where only the Job
/// Parameter values make it fail: an `environment:` entry value and a
/// `default`, each worded as job creation resolves it.
#[test]
fn a_failing_value_reads_alike_at_both_stages() {
    let entry = |expr: &str| {
        jt(&format!(
            "parameterDefinitions: [{{name: I, type: INT, default: 0}}]\njobEnvironments:\n\
             - {{name: E, envParameterDefinitions: [{{name: N, type: INT}}], variables: {{V: e}}}}\n\
             steps:\n- name: S\n  dependencies: [{{environment: E, parameters: {{N: \"{{{{ {expr} }}}}\"}}}}]\n  \
             script: {{actions: {{onRun: {{command: x}}}}}}\n"
        ))
    };
    let default = |expr: &str| {
        jt(&format!(
            "parameterDefinitions: [{{name: I, type: INT, default: 0}}]\njobEnvironments:\n\
             - {{name: E, envParameterDefinitions: [{{name: N, type: INT, default: \"{{{{ {expr} }}}}\"}}], \
             variables: {{V: e}}}}\n{STEP}"
        ))
    };
    let error = |path: &str, prefix: &str, expr: &str, caret: &str| {
        format!(
            "{path}:\n\t{prefix}could not be resolved as a value of type INT: Index 5 out of bounds \
             for list of length 1\n  {expr}\n  {caret}"
        )
    };
    let entry_path = "steps[0] -> dependencies[0] -> parameters -> N";
    let default_path = "jobEnvironments[0] -> envParameterDefinitions[0] -> default";
    crate::env_params_common::job_err(
        &entry("[1][5]"),
        &[&error(entry_path, "", "[1][5]", "~~~^~~")],
    );
    create_err(
        &entry("[1][Param.I]"),
        &[("I", "5")],
        &[&error(entry_path, "", "[1][Param.I]", "~~~^~~~~~~~~")],
    );
    crate::env_params_common::job_err(
        &default("[1][5]"),
        &[&error(default_path, "", "[1][5]", "~~~^~~")],
    );
    create_err(
        &default("[1][Param.I]"),
        &[("I", "5")],
        &[&error(
            default_path,
            "for Step 'S', which does not supply this parameter: ",
            "[1][Param.I]",
            "~~~^~~~~~~~~",
        )],
    );
}

/// Every job-creation evaluation has POSIX semantics, a Step's
/// `hostRequirements` expressions included: `a\b` is one POSIX path name,
/// so its `parts` has one element in the `anyOf` expression form and in a
/// capability name (a Windows reading would give 2).
#[test]
fn host_requirement_expressions_evaluate_with_posix_semantics() {
    let job = create_ok(
        &jt(
            r#"parameterDefinitions: [{name: S, type: STRING, default: 'a\b'}]
steps:
- name: A
  hostRequirements:
    attributes:
    - {name: "attr.custom.n{{ len(path(Param.S).parts) }}", anyOf: "{{ ['n' + string(len(path(Param.S).parts))] }}"}
  script: {actions: {onRun: {command: x}}}
"#,
        ),
        &[],
    );
    let attrs = job.steps[0]
        .host_requirements
        .as_ref()
        .and_then(|h| h.attributes.clone())
        .unwrap();
    assert_eq!(attrs.len(), 1);
    assert_eq!(attrs[0].name, "attr.custom.n1");
    assert_eq!(attrs[0].any_of, Some(vec!["n1".to_string()]));
}
