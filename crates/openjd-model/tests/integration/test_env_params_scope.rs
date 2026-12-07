// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` value-reference scopes and the template-validation checks
//! of entries that name a Job Environment.
//!
//! Covers: `Env.Param.*` / `Env.RawParam.*` within the declaring
//! Environment only (§4 `Env.*` scope, §7.3.1, RFC Value references),
//! with their EXPR types (§7.3.1); the scope of a `default`
//! (§4.5 item 1) and of an `environment:` entry value (§3.2); the EXPR
//! target-type check of single-expression values (§7.4);
//! §3.2 constraints 5–7 for `jobEnvironments` entries; the carried-forward
//! checks at job creation; and the spec samples and RFC examples.

use super::env_params_common::*;

/// A Job Template whose one Job Environment `E` declares `I` (INT), `S`
/// (STRING), and `P` (PATH), all with defaults, and whose `variables` hold
/// `vars` (YAML flow-map body).
fn job_env_with_vars(vars: &str) -> String {
    jt_step(&format!(
        "jobEnvironments:
- name: E
  envParameterDefinitions:
  - {{name: I, type: INT, default: 1}}
  - {{name: S, type: STRING, default: s}}
  - {{name: P, type: PATH, default: /p}}
  variables: {{{vars}}}
"
    ))
}

/// A Job Template whose Job Environment `E` declares the LIST[PATH] `LP`
/// and has a variable that is the expression `expr`.
fn list_path_var(expr: &str) -> String {
    jt_step(&format!(
        "jobEnvironments:
- name: E
  envParameterDefinitions: [{{name: LP, type: \"LIST[PATH]\", default: []}}]
  variables: {{V: \"{{{{ {expr} }}}}\"}}
"
    ))
}

// ── Env.Param.* / Env.RawParam.* scope ─────────────────────────────

/// §7.3.1: `Env.Param.*` and `Env.RawParam.*` are in scope in every field
/// of the declaring Environment, with the parameter's type; they are not
/// in scope outside the declaring Environment, in job-creation fields, or
/// for a parameter it does not declare.
#[test]
fn env_param_scope() {
    decode_table(&[
        (
            "every field of the declaring Job Environment",
            decoding(
                r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR, WRAP_ACTIONS]
name: J
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: I, type: INT, default: 1}
  - {name: S, type: STRING, default: s}
  - {name: P, type: PATH, default: /p}
  variables:
    V: "{{Env.Param.S}} {{Env.RawParam.P}}"
  script:
    let: ["n = Env.Param.I * 2"]
    actions:
      onEnter: {command: echo, args: ["{{ n }}", "{{Env.Param.P}}"]}
      onWrapEnvEnter: {command: "{{WrappedAction.Command}}", args: ["{{Env.Param.S}}"]}
      onWrapTaskRun: {command: "{{WrappedAction.Command}}", args: ["{{Env.Param.S}}"]}
      onWrapEnvExit: {command: "{{WrappedAction.Command}}", args: ["{{Env.Param.S}}"]}
      onExit: {command: echo, args: ["{{Env.RawParam.I}}"]}
    embeddedFiles:
    - {name: F, type: TEXT, data: "{{Env.Param.S}}"}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
"#,
                &[],
            ),
        ),
        (
            "every field of an Environment Template's environment",
            decoding(
                &et_head(
                    r#"environment:
  name: E
  envParameterDefinitions: [{name: S, type: STRING, default: s}]
  variables: {V: "{{Env.Param.S}}"}
  script:
    actions:
      onEnter: {command: echo, args: ["{{Env.RawParam.S}}"]}
"#,
                ),
                &[],
            ),
        ),
        (
            "Env.Param has the parameter type, accepted",
            decoding(
                &job_env_with_vars(
                    r#"A: "{{ Env.Param.I + 1 }}", B: "{{ Env.Param.P.name }}", C: "{{ Env.RawParam.P.upper() }}""#,
                ),
                &[],
            ),
        ),
        (
            "Env.RawParam of LIST[PATH] is LIST[STRING]",
            decoding(&list_path_var("Env.RawParam.LP[0].upper()"), &[]),
        ),
        (
            "Env.Param of LIST[PATH] is LIST[PATH], accepted",
            decoding(&list_path_var("Env.Param.LP[0].name"), &[]),
        ),
        (
            "in steps and other environments",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: A, type: STRING, default: a}]
  variables: {V: "{{Env.Param.A}}"}
- name: Other
  variables: {V: "{{Env.Param.A}}"}
steps:
- name: S
  stepEnvironments: [{name: SE, variables: {V: "{{Env.RawParam.A}}"}}]
  script:
    actions: {onRun: {command: "{{Env.Param.A}}"}}
    embeddedFiles: [{name: F, type: TEXT, data: "{{Env.Param.A}}"}]
"#,
                ),
                &[
                    "jobEnvironments[1] -> variables -> V:\n\tFailed to parse interpolation expression at [0, 15]. Undefined variable: 'Env.Param.A'.",
                    "steps[0] -> script -> actions -> onRun -> command:\n\tFailed to parse interpolation expression at [0, 15]. Undefined variable: 'Env.Param.A'.",
                    "steps[0] -> script -> embeddedFiles[0] -> data:\n\tFailed to parse interpolation expression at [0, 15]. Undefined variable: 'Env.Param.A'.",
                    "steps[0] -> stepEnvironments[0] -> variables -> V:\n\tFailed to parse interpolation expression at [0, 18]. Undefined variable: 'Env.RawParam.A'.",
                ],
            ),
        ),
        (
            "naming no parameter",
            decoding(
                &job_env_with_vars(r#"V: "{{Env.Param.Nope}}""#),
                &["jobEnvironments[0] -> variables -> V:\n\tFailed to parse interpolation expression at [0, 18]. Undefined variable: 'Env.Param.Nope'. Did you mean one of: Env.Param.I, Env.Param.P, Env.Param.S"],
            ),
        ),
        // An action `timeout` is resolved at job creation, before any
        // Session enters the Environment.
        (
            "in job creation fields",
            decoding(
                r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR, FEATURE_BUNDLE_1]
name: J
jobEnvironments:
- name: E
  envParameterDefinitions: [{name: T, type: INT, default: 5}]
  script:
    actions:
      onEnter: {command: echo, timeout: "{{Env.Param.T}}"}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
"#,
                &["jobEnvironments[0] -> script -> actions -> onEnter -> timeout:\n\tFailed to parse interpolation expression at [0, 15]. Undefined variable: 'Env.Param.T'."],
            ),
        ),
        // One variable per case: `variables` is a map whose errors are
        // reported in hash order.
        (
            "Env.Param has the parameter type, rejected",
            decoding(
                &job_env_with_vars(r#"A: "{{ Env.Param.S + 1 }}""#),
                &["jobEnvironments[0] -> variables -> A:\n\tFailed to parse interpolation expression at [0, 21]. Cannot use '+' operator with string and int"],
            ),
        ),
        (
            "Env.RawParam of a PATH is a string",
            decoding(
                &job_env_with_vars(r#"B: "{{ Env.RawParam.P.name }}""#),
                &["jobEnvironments[0] -> variables -> B:\n\tFailed to parse interpolation expression at [0, 25]. 'name' property is not available for string. Available for: path"],
            ),
        ),
        (
            "Env.Param of LIST[PATH] is LIST[PATH], rejected",
            decoding(
                &list_path_var("Env.Param.LP[0].upper()"),
                &["jobEnvironments[0] -> variables -> V:\n\tFailed to parse interpolation expression at [0, 29]. upper() is not available for path. Available for: string"],
            ),
        ),
        (
            "wrap hooks see the wrapping Environment's parameters only",
            decoding(
                r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR, WRAP_ACTIONS]
name: J
jobEnvironments:
- name: Inner
  envParameterDefinitions: [{name: X, type: STRING, default: x}]
  variables: {V: "{{Env.Param.X}}"}
- name: Wrapper
  envParameterDefinitions: [{name: W, type: STRING, default: w}]
  script:
    actions:
      onWrapEnvEnter: {command: "{{WrappedAction.Command}}", args: ["{{Env.Param.W}}"]}
      onWrapTaskRun: {command: "{{WrappedAction.Command}}", args: ["{{Env.Param.X}}"]}
      onWrapEnvExit: {command: "{{WrappedAction.Command}}"}
steps:
- name: S
  script: {actions: {onRun: {command: x}}}
"#,
                &["jobEnvironments[1] -> script -> actions -> onWrapTaskRun -> args[0]:\n\tFailed to parse interpolation expression at [0, 15]. Undefined variable: 'Env.Param.X'. Did you mean: Env.Param.W"],
            ),
        ),
    ]);
}

// ── Scope of a `default` (§4.5 item 1, §7.3.2) ─────────────────────

/// §4.5 item 1, §7.3.2: a `default` reads `RawParam.*`, non-PATH
/// `Param.*`, and `Job.Name` (typed `unresolved[string]`) of its own
/// document; `Job.EnvNames` is not in it (see test_env_params_selection_at_validation).
/// Also what a `default` may not read, and the form and target type of a
/// single-expression `default` that a Step takes.
#[test]
fn default_scope() {
    decode_table(&[
        (
            "Job Environment: RawParam, non-PATH Param and Job.Name",
            decoding(
                &jt_step(
                    r#"parameterDefinitions:
- {name: Seats, type: INT, default: 2}
- {name: Dir, type: PATH, default: d}
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: INT, default: "{{Param.Seats}}"}
  - {name: B, type: PATH, default: "{{RawParam.Dir}}"}
  - {name: C, type: STRING, default: "seats={{RawParam.Seats}}"}
  - {name: D, type: STRING, default: "job={{Job.Name}}"}
  variables: {V: x}
"#,
                ),
                &[],
            ),
        ),
        (
            "Environment Template: its own document's parameters",
            decoding(
                &et_head(
                    r#"parameterDefinitions: [{name: DockerImage, type: STRING, default: ubuntu}]
environment:
  name: Docker
  envParameterDefinitions: [{name: Image, type: STRING, default: "{{Param.DockerImage}}"}]
  variables: {V: "{{Env.Param.Image}}"}
"#,
                ),
                &[],
            ),
        ),
        (
            "Environment Template: Job.Name is a string",
            decoding(
                &et_head(
                    r#"environment:
  name: E
  envParameterDefinitions:
  - {name: A, type: STRING, default: "{{ Job.Name.upper() }}"}
  variables: {V: x}
"#,
                ),
                &[],
            ),
        ),
        (
            "Job Environment: PATH Param, Env and Session",
            decoding(
                &jt_step(
                    r#"parameterDefinitions: [{name: Dir, type: PATH, default: d}]
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: PATH, default: "{{Param.Dir}}"}
  - {name: B, type: STRING, default: "{{Job.Name}}"}
  - {name: C, type: STRING, default: "{{Env.Param.B}}"}
  - {name: D, type: STRING, default: "{{Session.WorkingDirectory}}"}
  variables: {V: x}
"#,
                ),
                &[
                    "jobEnvironments[0] -> envParameterDefinitions[0] -> default:\n\tFailed to parse interpolation expression at [0, 13]. Undefined variable: 'Param.Dir'. Did you mean: RawParam.Dir",
                    "jobEnvironments[0] -> envParameterDefinitions[2] -> default:\n\tFailed to parse interpolation expression at [0, 15]. Undefined variable: 'Env.Param.B'.",
                    "jobEnvironments[0] -> envParameterDefinitions[3] -> default:\n\tFailed to parse interpolation expression at [0, 28]. Undefined variable: 'Session.WorkingDirectory'.",
                ],
            ),
        ),
        (
            "Environment Template: no Job Parameters",
            decoding(
                &et_head(
                    r#"environment:
  name: Docker
  envParameterDefinitions: [{name: Image, type: STRING, default: "{{Param.JobImage}}"}]
  variables: {V: x}
"#,
                ),
                &["environment -> envParameterDefinitions[0] -> default:\n\tFailed to parse interpolation expression at [0, 18]. Undefined variable: 'Param.JobImage'."],
            ),
        ),
        // `Job.Name` is in the scope (C), as for a Job Environment.
        (
            "Environment Template: Session and Env",
            decoding(
                &et_head(
                    r#"parameterDefinitions: [{name: Img, type: STRING, default: u}]
environment:
  name: E
  envParameterDefinitions:
  - {name: A, type: STRING, default: "{{Session.WorkingDirectory}}"}
  - {name: B, type: STRING, default: "{{Env.Param.A}}"}
  - {name: C, type: STRING, default: "{{Job.Name}}"}
  - {name: D, type: STRING, default: "{{Param.Img}}"}
  variables: {V: x}
"#,
                ),
                &[
                    "environment -> envParameterDefinitions[0] -> default:\n\tFailed to parse interpolation expression at [0, 28]. Undefined variable: 'Session.WorkingDirectory'.",
                    "environment -> envParameterDefinitions[1] -> default:\n\tFailed to parse interpolation expression at [0, 15]. Undefined variable: 'Env.Param.A'.",
                ],
            ),
        ),
        // The Step takes A's `default`, so it is checked in full.
        (
            "Job Environment: Job.Name plus an int",
            decoding(
                &jt_step(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: STRING, default: "{{ Job.Name + 1 }}"}
  variables: {V: x}
"#,
                ),
                &["jobEnvironments[0] -> envParameterDefinitions[0] -> default:\n\tFailed to parse interpolation expression at [0, 18]. Cannot use '+' operator with string and int"],
            ),
        ),
        (
            "a LIST format-string default is one expression",
            decoding(
                &jt_step(
                    r#"parameterDefinitions: [{name: Dir, type: PATH, default: d}]
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: "LIST[PATH]", default: "{{ [RawParam.Dir] }}"}
  - {name: B, type: "LIST[PATH]", default: "{{RawParam.Dir}} more"}
  variables: {V: x}
"#,
                ),
                &["jobEnvironments[0] -> envParameterDefinitions[1] -> default:\n\ta LIST[PATH] parameter has no string form, so a format-string value for it must be a single '{{ }}' expression."],
            ),
        ),
        // A static type that can never convert is an error in a `default`
        // that a Step takes (C). A string that might parse as an INT (B) is
        // not reported, and neither is a `default` that every Step supplies
        // (A; §4.5 item 2).
        (
            "a single-expression default is type checked",
            decoding(
                &jt(
                    r#"parameterDefinitions: [{name: Name, type: STRING, default: n}]
jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: INT, default: "{{ [1] }}"}
  - {name: B, type: INT, default: "{{ Param.Name }}"}
  - {name: C, type: "LIST[STRING]", default: "{{ Param.Name }}"}
  variables: {V: x}
steps:
- name: S
  dependencies: [{environment: E, parameters: {A: 1}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &["jobEnvironments[0] -> envParameterDefinitions[2] -> default:\n\tFailed to parse interpolation expression at [0, 16]. Cannot coerce string to list[string]"],
            ),
        ),
    ]);
}

// ── Scope of an environment: entry value (§3.2) ────────────────────

/// §3.2, §7.3.2, §7.4: what an entry value may not read, and the form and
/// target type of a Job Environment entry's value (an external one's
/// type is not checked).
#[test]
fn entry_value_rejects() {
    decode_table(&[
        (
            "Task, Session, Env and PATH Param",
            decoding(
                &jt(
                    r#"parameterDefinitions: [{name: Dir, type: PATH, default: d}]
steps:
- name: S
  parameterSpace:
    taskParameterDefinitions: [{name: F, type: INT, range: "1-2"}]
  dependencies:
  - environment: Ext
    parameters:
      A: "{{Task.Param.F}}"
      B: "{{Session.WorkingDirectory}}"
      C: "{{Env.Param.X}}"
      D: "{{Param.Dir}}"
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    "steps[0] -> dependencies[0] -> parameters -> A:\n\tFailed to parse interpolation expression at [0, 16]. Undefined variable: 'Task.Param.F'.",
                    "steps[0] -> dependencies[0] -> parameters -> B:\n\tFailed to parse interpolation expression at [0, 28]. Undefined variable: 'Session.WorkingDirectory'.",
                    "steps[0] -> dependencies[0] -> parameters -> C:\n\tFailed to parse interpolation expression at [0, 15]. Undefined variable: 'Env.Param.X'.",
                    "steps[0] -> dependencies[0] -> parameters -> D:\n\tFailed to parse interpolation expression at [0, 13]. Undefined variable: 'Param.Dir'. Did you mean: RawParam.Dir",
                ],
            ),
        ),
        // A step-level `let` is template scope, where PATH `Param.*` does
        // not exist, so the existing `let` check already prevents it.
        (
            "a Step let cannot carry a PATH Param",
            decoding(
                &jt(
                    r#"parameterDefinitions: [{name: Dir, type: PATH, default: d}]
steps:
- name: S
  let: ["p = Param.Dir"]
  dependencies: [{environment: Ext, parameters: {M: "{{ p }}"}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &["steps[0] -> let[0]:\n\tInvalid expression in let binding 'p': Undefined variable: 'Param.Dir'. Did you mean: RawParam.Dir"],
            ),
        ),
        (
            "Job Environment values are type checked, external ones are not",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: M, type: "LIST[PATH]", default: []}
  - {name: I, type: INT, default: 1}
  variables: {V: x}
steps:
- name: S
  dependencies:
  - environment: E
    parameters: {M: "{{ ['a', 1] }}", I: "{{ [1] }}"}
  - environment: Ext
    parameters: {M: "{{ [1] }}", I: "{{ [1] }}"}
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    "steps[0] -> dependencies[0] -> parameters -> I:\n\tFailed to parse interpolation expression at [0, 9]. Cannot coerce list[int] to int",
                    "steps[0] -> dependencies[0] -> parameters -> M:\n\tFailed to parse interpolation expression at [0, 14]. Cannot coerce int to path",
                ],
            ),
        ),
        (
            "a LIST Job Environment value is one expression",
            decoding(
                &jt(
                    r#"parameterDefinitions: [{name: Dir, type: PATH, default: d}]
jobEnvironments:
- name: E
  envParameterDefinitions: [{name: M, type: "LIST[PATH]", default: []}]
  variables: {V: x}
steps:
- name: S
  dependencies: [{environment: E, parameters: {M: "{{RawParam.Dir}},/b"}}]
  script: {actions: {onRun: {command: x}}}
- name: T
  dependencies: [{environment: E, parameters: {M: ["{{RawParam.Dir}}"]}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    "steps[0] -> dependencies[0] -> parameters -> M:\n\ta LIST[PATH] parameter has no string form, so a format-string value for it must be a single '{{ }}' expression.",
                    "steps[1] -> dependencies[0] -> parameters -> M[0]:\n\tthe elements of a list literal are literals, not format strings. Write the whole value as one '{{ }}' expression, for example '{{ [RawParam.Dir] }}'.",
                ],
            ),
        ),
    ]);
}

// ── Constraints 5–7 for jobEnvironments entries ────────────────────

/// §3.2 constraints 5–7 for entries that name a Job Environment: keys
/// must be declared (the declared names are listed once per entry, at most
/// 50), literal values must fit the definition, and every Step supplies
/// the parameters without a default (one error per Step, listing at most
/// 50).
#[test]
fn constraints_5_to_7() {
    let fifty_one: Vec<String> = (0..51)
        .map(|i| format!("  - {{name: D{i}, type: STRING, default: a}}"))
        .collect();
    let first_50: Vec<String> = (0..50).map(|i| format!("D{i}")).collect();
    let capped_c5 = format!(
        "steps[0] -> dependencies[0] -> parameters -> Q:\n\tStep 'S' supplies parameter 'Q' to Environment 'E', which declares no such parameter. Declared: {}, and 1 more.",
        first_50.join(", ")
    );
    let missing = |index: usize, step: &str, what: &str| {
        format!(
            "steps[{index}]:\n\t{}",
            missing_parameters_message(step, what)
        )
    };
    let twenty_each: Vec<String> = (0..3)
        .map(|e| {
            let defs: Vec<String> = (0..20)
                .map(|d| format!("{{name: P{d}, type: STRING}}"))
                .collect();
            format!(
                "- {{name: E{e}, envParameterDefinitions: [{}], variables: {{V: x}}}}",
                defs.join(", ")
            )
        })
        .collect();
    let list = |e: usize, n: usize| {
        (0..n)
            .map(|d| format!("'P{d}'"))
            .collect::<Vec<_>>()
            .join(", ")
            + &format!(" of Environment 'E{e}'")
    };
    let capped_c7 = format!(
        "{}; {}; {}; and 10 more",
        list(0, 20),
        list(1, 20),
        list(2, 10)
    );
    decode_table(&[
        (
            "c5: keys must be declared",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions:
  - {name: A, type: STRING, default: a}
  - {name: B, type: STRING, default: b}
  variables: {V: x}
- name: Plain
  variables: {V: x}
steps:
- name: S
  dependencies:
  - {environment: E, parameters: {A: x, Zed: 1}}
  - {environment: Plain, parameters: {A: x, B: y}}
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    &undeclared("steps[0] -> dependencies[0]", "S", "Zed", "'E'", "A, B"),
                    "steps[0] -> dependencies[1] -> parameters:\n\tStep 'S' supplies parameters A, B to Environment 'Plain', which declares no parameters, so this entry must not supply any.",
                ],
            ),
        ),
        // 51 definitions is itself an error; the constraint 5 message lists
        // the first 50 names only.
        (
            "c5: the list of declared names is capped",
            decoding(
                &jt(&format!(
                    "jobEnvironments:\n- name: E\n  variables: {{V: x}}\n  envParameterDefinitions:\n{}\nsteps:\n- name: S\n  dependencies: [{{environment: E, parameters: {{Q: x}}}}]\n  {RUN}\n",
                    fifty_one.join("\n")
                )),
                &[
                    "jobEnvironments[0] -> envParameterDefinitions:\n\tmust not contain more than 50 elements.",
                    &capped_c5,
                ],
            ),
        ),
        (
            "c5: the declared names are listed once per entry",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: A, type: STRING, default: a}, {name: B, type: STRING, default: b}]
  variables: {V: x}
steps:
- name: S
  dependencies: [{environment: E, parameters: {X: 1, Y: 2, Z: 3}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    &undeclared("steps[0] -> dependencies[0]", "S", "X", "'E'", "A, B"),
                    "steps[0] -> dependencies[0] -> parameters -> Y:\n\tStep 'S' supplies parameter 'Y' to Environment 'E', which declares no such parameter.",
                    "steps[0] -> dependencies[0] -> parameters -> Z:\n\tStep 'S' supplies parameter 'Z' to Environment 'E', which declares no such parameter.",
                ],
            ),
        ),
        (
            "c6: literal values against the definition",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: L
  envParameterDefinitions:
  - {name: Product, type: STRING, allowedValues: [arnold, redshift]}
  - {name: Seats, type: INT, default: 1, minValue: 1}
  - {name: Ratio, type: FLOAT, default: 1.0}
  variables: {V: x}
steps:
- name: A
  dependencies: [{environment: L, parameters: {Product: vray, Seats: 0}}]
  script: {actions: {onRun: {command: x}}}
- name: B
  # A Job Parameter STRING default must be a string, so 7 is not
  # a STRING literal; INT and FLOAT accept numeric strings.
  dependencies: [{environment: L, parameters: {Product: 7, Seats: "2", Ratio: "x"}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    &not_allowed("steps[0] -> dependencies[0] -> parameters -> Product", "Product", "vray"),
                    &below_minimum("steps[0] -> dependencies[0] -> parameters -> Seats", "Seats", 0, 1),
                    "steps[1] -> dependencies[0] -> parameters -> Product:\n\tis not a valid STRING value: invalid type: integer `7`, expected a string",
                    "steps[1] -> dependencies[0] -> parameters -> Ratio:\n\tis not a valid FLOAT value: Cannot parse 'x' as float",
                ],
            ),
        ),
        (
            "c7: every Step supplies parameters without a default",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: L
  envParameterDefinitions:
  - {name: Product, type: STRING}
  - {name: Seats, type: INT, default: 1}
  variables: {V: "{{Env.Param.Product}}"}
steps:
- name: Supplies
  dependencies: [{environment: L, parameters: {Product: arnold}}]
  script: {actions: {onRun: {command: x}}}
- name: NoEntry
  script: {actions: {onRun: {command: x}}}
- name: EntryWithoutIt
  dependencies: [{environment: L, parameters: {Seats: 2}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    &missing(1, "NoEntry", "'Product' of Environment 'L'"),
                    &missing(2, "EntryWithoutIt", "'Product' of Environment 'L'"),
                ],
            ),
        ),
        (
            "c7: counts only entries naming that Environment",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: A
  envParameterDefinitions: [{name: P, type: STRING}]
  variables: {V: x}
- name: B
  envParameterDefinitions: [{name: P, type: STRING, default: b}]
  variables: {V: x}
steps:
- name: S
  dependencies: [{environment: B, parameters: {P: x}}, {environment: Ext, parameters: {P: y}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[&missing(0, "S", "'P' of Environment 'A'")],
            ),
        ),
        // Two Environments with required parameters; the Step supplies one.
        (
            "c7: one error per Step",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: L
  envParameterDefinitions: [{name: A, type: STRING}, {name: B, type: STRING}]
  variables: {V: x}
- name: M
  envParameterDefinitions: [{name: C, type: STRING}]
  variables: {V: x}
steps:
- name: S
  dependencies: [{environment: L, parameters: {B: b}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[&missing(
                    0,
                    "S",
                    "'A' of Environment 'L'; 'C' of Environment 'M'",
                )],
            ),
        ),
        // Many missing parameters: one error per Step, listing 50.
        (
            "c7: the list is capped",
            decoding(
                &jt(&format!(
                    "jobEnvironments:\n{}\nsteps:\n- name: S\n  {RUN}\n- name: T\n  {RUN}\n",
                    twenty_each.join("\n")
                )),
                &[&missing(0, "S", &capped_c7), &missing(1, "T", &capped_c7)],
            ),
        ),
    ]);
}

/// A duplicated name is reported by its own check, and everything else
/// resolves it to its first definition: constraint 5's list of declared
/// names and constraint 7 name each parameter once, and an entry value
/// and `Env.Param.*` are typed by the first definition.
#[test]
fn a_duplicated_name_resolves_to_the_first() {
    decode_table(&[
        (
            "parameter: reported once downstream",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: P, type: STRING}, {name: P, type: STRING}]
  variables: {V: x}
steps:
- name: S
  dependencies: [{environment: E, parameters: {Q: x}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    "jobEnvironments[0] -> envParameterDefinitions[1]:\n\tduplicate parameter name: 'P'",
                    &undeclared("steps[0] -> dependencies[0]", "S", "Q", "'E'", "P"),
                    &format!("steps[0]:\n\t{}", missing_parameters_message("S", "'P' of Environment 'E'")),
                ],
            ),
        ),
        (
            "parameter: an entry value is typed by the first",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: A, type: INT, default: 1}, {name: A, type: STRING, default: s}]
  variables: {V: x}
steps:
- name: S
  dependencies: [{environment: E, parameters: {A: "{{ [1] }}"}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &[
                    "steps[0] -> dependencies[0] -> parameters -> A:\n\tFailed to parse interpolation expression at [0, 9]. Cannot coerce list[int] to int",
                    "jobEnvironments[0] -> envParameterDefinitions[1]:\n\tduplicate parameter name: 'A'",
                ],
            ),
        ),
        // `Env.Param.X` is an INT, as for the entry, so `+ 1` is valid and
        // the only error is the duplicate.
        (
            "parameter: Env.Param is typed by the first",
            decoding(
                &jt(
                    r#"jobEnvironments:
- name: E
  envParameterDefinitions: [{name: X, type: INT, default: 1}, {name: X, type: STRING, default: a}]
  variables: {V: "{{ Env.Param.X + 1 }}"}
steps:
- name: S
  dependencies: [{environment: E, parameters: {X: 2}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &["jobEnvironments[0] -> envParameterDefinitions[1]:\n\tduplicate parameter name: 'X'"],
            ),
        ),
        // Only the duplicate is reported: the entry is checked against the
        // first `E`, which declares `P`.
        (
            "Job Environment: an entry is checked against the first",
            decoding(
                &jt(
                    r#"jobEnvironments:
- {name: E, envParameterDefinitions: [{name: P, type: STRING}], variables: {V: x}}
- {name: E, envParameterDefinitions: [{name: Q, type: STRING}], variables: {V: x}}
steps:
- name: S
  dependencies: [{environment: E, parameters: {P: x}}]
  script: {actions: {onRun: {command: x}}}
"#,
                ),
                &["jobEnvironments[1]:\n\tduplicate environment name: 'E'"],
            ),
        ),
    ]);
}

// ── Spec samples and RFC examples ──────────────────────────────────

const RENDER_LICENSE: &str = r#"
specificationVersion: "jobtemplate-2023-09"
extensions: [ENV_PARAMS, EXPR]
name: "Plugin-Selected Renders"
jobEnvironments:
  - name: RenderLicense
    envParameterDefinitions:
      - name: Product
        type: STRING
        allowedValues: ["arnold", "redshift", "vray"]
      - name: Seats
        type: INT
        default: 1
        minValue: 1
    script:
      actions:
        onEnter:
          command: license-checkout
          args: ["--product", "{{Env.Param.Product}}", "--seats", "{{Env.Param.Seats}}"]
        onExit:
          command: license-release
          args: ["--product", "{{Env.Param.Product}}"]
steps:
  - name: BeautyPass
    dependencies:
      - environment: RenderLicense
        parameters: { Product: "arnold" }
    script: {actions: {onRun: {command: render}}}
  - name: VolumePass
    dependencies:
      - environment: RenderLicense
        parameters: { Product: "redshift", Seats: 2 }
    script: {actions: {onRun: {command: render}}}
"#;

/// The spec samples and the RFC's examples are valid, and each variant
/// fails with exactly the errors its row gives. Each row is a document,
/// whether it is an Environment Template, and its errors (none if valid).
#[test]
fn spec_samples_and_rfc_examples() {
    // Remove `- ENV_PARAMS` from each sample's extensions list.
    let strip = |s: &str| s.replace("\n- ENV_PARAMS\n", "\n");
    let env_gate = |field: &str| gate(&format!("environment -> {field}"), field);
    // The sample's Step-to-Step entries are written `step:`, which is gated
    // too (§3.2 item 2).
    let video_gates: Vec<String> = [
        (0, 0, "environment"),
        (0, 1, "environment"),
        (1, 0, "step"),
        (1, 1, "environment"),
        (1, 2, "environment"),
        (2, 0, "step"),
        (2, 1, "environment"),
        (2, 2, "environment"),
        (3, 0, "step"),
        (3, 1, "environment"),
        (3, 2, "environment"),
    ]
    .iter()
    .map(|(step, dep, form)| form_gate(&format!("steps[{step}] -> dependencies[{dep}]"), form))
    .collect();
    // "a Step without a RenderLicense entry is a template validation error"
    let without = RENDER_LICENSE.replace(
        "    dependencies:\n      - environment: RenderLicense\n        parameters: { Product: \"arnold\" }\n",
        "",
    );
    type Row = (String, bool, Vec<String>);
    let rows: Vec<(&str, Row)> = vec![
        ("the Conda sample", (CONDA.to_string(), true, vec![])),
        ("the Docker sample", (DOCKER.to_string(), true, vec![])),
        ("the video sample", (VIDEO.to_string(), false, vec![])),
        // Only the gate fires: the Environment's own `Env.Param.*` references
        // still resolve, so they do not cascade into further errors.
        // The Conda sample's enableIf and exclusiveGroup are gated too (§4
        // items 6 and 7).
        (
            "the Conda sample without the extension",
            (
                strip(CONDA),
                true,
                vec![
                    env_gate("enableIf"),
                    env_gate("exclusiveGroup"),
                    env_gate("envParameterDefinitions"),
                ],
            ),
        ),
        // The Docker sample also has activation and hostRequirements, each gated.
        (
            "the Docker sample without the extension",
            (
                strip(DOCKER),
                true,
                vec![
                    env_gate("activation"),
                    env_gate("hostRequirements"),
                    env_gate("exclusiveGroup"),
                    env_gate("envParameterDefinitions"),
                ],
            ),
        ),
        (
            "the video sample without the extension",
            (strip(VIDEO), false, video_gates),
        ),
        (
            "the RFC's render license example",
            (RENDER_LICENSE.to_string(), false, vec![]),
        ),
        (
            "the render license example without a Step's entry",
            (
                without,
                false,
                vec![format!(
                    "steps[0]:\n\t{}",
                    missing_parameters_message(
                        "BeautyPass",
                        "'Product' of Environment 'RenderLicense'"
                    )
                )],
            ),
        ),
    ];
    table(&rows, |(doc, is_env, expected)| {
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        match (is_env, expected.is_empty()) {
            (true, true) => {
                env_ok(doc);
            }
            (false, true) => {
                job_ok(doc);
            }
            (true, false) => env_err(doc, &expected),
            (false, false) => job_err(doc, &expected),
        }
    });
}

/// A Step Environment's `enableIf` is an expression field of type `bool`,
/// checked in the Step template scope (§7.3.2, §7.6).
#[test]
fn a_step_environment_enable_if_is_checked() {
    let doc = |enable_if: &str| {
        format!(
            "{HEAD}steps:\n- name: S\n  stepEnvironments: [{{name: SE, enableIf: {enable_if}, \
             variables: {{V: v}}}}]\n  {RUN}\n"
        )
    };
    let path = "steps[0] -> stepEnvironments[0] -> enableIf";
    let rows: Vec<(&str, (String, Vec<String>))> = vec![
        (
            "Step.Name is in its scope",
            (doc("\"Step.Name == 'S'\""), vec![]),
        ),
        (
            "an undefined name",
            (
                doc("\"Param.Typo\""),
                vec![format!(
                    "{path}:\n\tInvalid expression: Undefined variable: 'Param.Typo'."
                )],
            ),
        ),
        (
            "a string",
            (
                doc("\"'abc'\""),
                vec![format!(
                    "{path}:\n\thas type string, which does not fit type bool; an expression \
                     field converts no type except int to float (Template Schemas §7.6)."
                )],
            ),
        ),
        (
            "null",
            (
                doc("null"),
                vec![format!(
                    "{path}:\n\tmust not be null: an expression field of type bool takes a \
                     boolean scalar or a string holding one expression (Template Schemas §7.6)."
                )],
            ),
        ),
    ];
    table(&rows, |(doc, expected)| doc_expect(doc, expected));
}

/// An `enableIf` that reads a failed `let` binding gets only the binding's
/// error: the binding has type `any`, which is not checked (§7.6 rule 2).
#[test]
fn an_enable_if_reading_a_failed_let_binding_gets_no_type_error() {
    let let_err =
        "steps[0] -> let[0]:\n\tInvalid expression in let binding 'bad': Undefined variable: 'nosuch'.";
    for field in [
        "dependencies: [{environment: E, enableIf: bad}]",
        "stepEnvironments: [{name: SE, enableIf: bad, variables: {V: v}}]",
    ] {
        doc_expect(
            &format!(
                "{HEAD}jobEnvironments: [{{name: E, activation: ON_REQUEST, variables: {{V: v}}}}]\n\
                 steps:\n- name: S\n  let: [\"bad = nosuch\"]\n  {field}\n  {RUN}\n"
            ),
            &[let_err.to_string()],
        );
    }
}
