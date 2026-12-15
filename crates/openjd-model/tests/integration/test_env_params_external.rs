// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` at submission: `create_job` with attached Environment Templates
//! resolving `environment:` entries against attached Environment Templates
//! (Template Schemas §3.2.1), deciding their status for each Step (§4,
//! §7.4.1), computing their effective values (§3.2.2), and checking
//! constraints 5–7 over the combined Job.

use openjd_model::job::{
    AttributeRequirement, Document, EnvironmentRef, EnvironmentScope, EnvironmentStatus,
    HostRequirements, Job,
};
use openjd_model::{AttachedEnvironmentTemplate, CallerLimits};

use crate::env_params_common::{
    amount_conflict, assert_errors, at, attached, attached_document, below_minimum,
    create_attached_err, create_attached_ok, env, env_ok, et_head, job_ok, jt, jt_step, jt_with,
    missing_parameters_message, must_supply, not_allowed, rendered_values, table, template_ctx,
    two_wrap_layers, undeclared, CONDA, DOCKER, ENV_HEAD, HEAD, PLAIN_HEAD, STEP, WRAP,
};

// ---------------------------------------------------------------------
// Templates and messages
// ---------------------------------------------------------------------

/// Step `Solve`'s optional entry for `Conda` supplies `Packages`; Step
/// `Plain` has no entries.
fn steps_for_conda() -> String {
    jt(r#"steps:
- name: Solve
  dependencies:
  - environment: Conda
    required: false
    parameters: {Packages: "colmap=3.11"}
  script: {actions: {onRun: {command: x}}}
- name: Plain
  script: {actions: {onRun: {command: x}}}
"#)
}

/// An Environment Template written before ENV_PARAMS: an Environment
/// named `Conda` that declares no parameters, configured by a Job
/// Parameter.
const OLD_CONDA: &str = r#"
specificationVersion: environment-2023-09
parameterDefinitions:
- {name: CondaPackages, type: STRING, default: ""}
environment:
  name: Conda
  script: {actions: {onEnter: {command: x, args: ["{{Param.CondaPackages}}"]}}}
"#;

/// The Environment Template `Ext`, of `activation` `scope`, whose `Product`
/// has no default.
fn ext_attachment(scope: &str) -> String {
    format!(
        "{ENV_HEAD}environment:\n  name: Ext\n  activation: {scope}\n  envParameterDefinitions: \
         [{{name: Product, type: STRING}}]\n  variables: {{V: v}}\n"
    )
}

/// Job Environment `Own`; Step `Requests` supplies `Ext`'s `Product`; Step
/// `Plain` does not.
fn requests_ext() -> String {
    jt(
        "jobEnvironments:\n- {name: Own, variables: {V: v}}\nsteps:\n- name: Requests\n  \
        dependencies: [{environment: Ext, parameters: {Product: maya}}]\n  \
        script: {actions: {onRun: {command: x}}}\n- name: Plain\n  \
        script: {actions: {onRun: {command: x}}}\n",
    )
}

/// An Environment Template whose Environment `name` declares `P`, of type
/// STRING, without a default.
fn required_env(name: &str) -> String {
    format!(
        "{ENV_HEAD}environment:\n  name: {name}\n  envParameterDefinitions: [{{name: P, type: \
         STRING}}]\n  variables: {{V: v}}\n"
    )
}

/// The constraint 7 reason for attached Environments (§3.2.1).
const EVERY_ATTACHED_ENVIRONMENT: &str = "every attached Environment with activation ALWAYS, \
     each one with activation BY_DEFAULT that the Step does not decline, and each one with \
     activation ON_REQUEST that the Step requests; Template Schemas §3.2.1";

/// The constraint 7 error at `path` for Step `step`'s missing attached
/// parameters `missing`.
fn missing_attached(path: &str, step: &str, missing: &str) -> String {
    at(
        path,
        &must_supply(step, EVERY_ATTACHED_ENVIRONMENT, missing),
    )
}

/// The §3.2.1 item 2 error at `path` for an entry naming `name`, which none
/// of the attached `documents` defines.
fn missing_entry(path: &str, name: &str, documents: &str) -> String {
    format!(
        "{path}:\n\tnames Environment '{name}', which is not a jobEnvironments entry of the Job \
         Template, and none of the attached Environment Templates ({documents}) defines it. The \
         entry is required; set 'required: false' if the Step can run without the Environment \
         (Template Schemas §3.2.1 item 2)."
    )
}

/// The §3.2.1 item 3 error at `path` for `name`, which the `n` attached
/// `documents` define.
fn ambiguous(path: &str, name: &str, n: usize, documents: &str) -> String {
    format!(
        "{path}:\n\tnames Environment '{name}', which {n} attached Environment Templates define \
         ({documents}); an entry must match exactly one (Template Schemas §3.2.1 item 3)."
    )
}

/// The constraint 5 error at `entry` for Step `step`'s `keys`, which
/// Environment `label` takes none of.
fn none_declared(entry: &str, step: &str, label: &str, keys: &str) -> String {
    let parameters = if keys.contains(", ") {
        "parameters"
    } else {
        "parameter"
    };
    format!(
        "{entry} -> parameters:\n\tStep '{step}' supplies {parameters} {keys} to Environment \
         {label}, which declares no parameters, so this entry must not supply any."
    )
}

/// The failure of [`FAILING`]'s `enableIf` at `path`, evaluated for `steps`.
fn failing(path: &str, steps: &str) -> String {
    format!(
        "{path} -> enableIf:\n\tcould not be evaluated: Cannot convert 'abc' to int. Evaluated \
         for {steps}.\n  int(Env.Param.S) > 0\n  ^~~~~~~~~~~~~~~~"
    )
}

/// An Environment body whose `enableIf` fails: `int` cannot convert its
/// `S` default, `abc`.
const FAILING: &str = "envParameterDefinitions: [{name: S, type: STRING, default: abc}], \
                       enableIf: \"int(Env.Param.S) > 0\"";

/// The Environments of the Job that Step `step` enters, as `Name` for the
/// Job Template's and `Name@i` for attachment `i`'s.
fn entered(job: &Job, step: usize) -> Vec<String> {
    job.entered_job_environments(&job.steps[step])
        .iter()
        .map(name_of)
        .collect()
}

/// The Environments of the Job that Step `step` considers but does not
/// enter, named as by [`entered`].
fn left_out(job: &Job, step: usize) -> Vec<String> {
    job.steps[step]
        .environment_statuses
        .iter()
        .flat_map(|s| &s.environments)
        .filter(|r| r.scope != EnvironmentScope::Step && r.status != EnvironmentStatus::Entered)
        .map(|r| {
            name_of(&EnvironmentRef {
                document: r.document.clone(),
                environment: r.environment.clone(),
            })
        })
        .collect()
}

fn name_of(r: &EnvironmentRef) -> String {
    match &r.document {
        Document::JobTemplate => r.environment.clone(),
        Document::EnvironmentTemplate { index, .. } => format!("{}@{index}", r.environment),
    }
}

// ---------------------------------------------------------------------
// §3.2.1 items 1 and 2: one match, no match
// ---------------------------------------------------------------------

#[test]
fn an_entry_resolves_to_the_attached_environment_of_its_name() {
    let job = create_attached_ok(
        &steps_for_conda(),
        &[CONDA],
        &[("CondaChannels", "bioconda")],
    );
    assert_eq!(
        job.job_environment_documents,
        Some(vec![attached_document(0)])
    );
    assert_eq!(job.job_environments.as_ref().unwrap()[0].name, "Conda");
    assert_eq!(
        rendered_values(&job.steps[0]),
        ["EnvironmentTemplate[0]/Conda: Channels=string:bioconda, Packages=string:colmap=3.11"]
    );
    // A Step that names the Environment in no entry takes the defaults,
    // and with the empty default Packages the sample's enableIf disables
    // the Environment for it (§4 item 6), so it has no values for it.
    assert_eq!(rendered_values(&job.steps[1]), Vec::<String>::new());
    assert!(!job.steps[1].enters_job_environment(&attached_document(0), "Conda"));
    assert_eq!(left_out(&job, 1), ["Conda@0"]);
}

#[test]
fn an_attached_on_request_environment_is_entered_by_requesting_steps() {
    let job = create_attached_ok(&requests_ext(), &[&ext_attachment("ON_REQUEST")], &[]);
    assert_eq!(
        job.job_environment_documents,
        Some(vec![attached_document(0), Document::JobTemplate])
    );
    assert_eq!(entered(&job, 0), ["Ext@0", "Own"]);
    assert_eq!(
        rendered_values(&job.steps[0]),
        ["EnvironmentTemplate[0]/Ext: Product=string:maya"]
    );
    // The non-requesting Step neither enters it nor has to supply its
    // parameter without a default (§3.2.1, last paragraph).
    assert_eq!(entered(&job, 1), ["Own"]);
    assert_eq!(job.steps[1].environment_parameters, None);
}

#[test]
fn attached_values_precede_the_job_environments_values() {
    let jt = &jt(r#"jobEnvironments:
- name: Own
  envParameterDefinitions: [{name: X, type: STRING, default: own}]
  variables: {V: v}
steps:
- name: S
  dependencies: [{environment: Conda, parameters: {Packages: p}}]
  script: {actions: {onRun: {command: x}}}
"#);
    let job = create_attached_ok(jt, &[CONDA], &[]);
    assert_eq!(
        rendered_values(&job.steps[0]),
        [
            "EnvironmentTemplate[0]/Conda: Channels=string:conda-forge, Packages=string:p",
            "JobTemplate/Own: X=string:own",
        ]
    );
}

#[test]
fn an_optional_entrys_parameters_are_rejected_by_an_environment_that_declares_none() {
    // §3.2 constraint 5, whatever `required` says and whether or not the
    // attachment lists ENV_PARAMS: one error naming the entry, the
    // Environment and the keys. The values are not resolved or checked
    // (constraint 6), so an index out of range and a list for what would be
    // a STRING add no errors.
    let jt = steps_for_conda().replace(
        "name: J\n",
        "name: J\nparameterDefinitions:\n- {name: L, type: \"LIST[INT]\", default: [1]}\n",
    );
    let jt = jt.replace(
        "{Packages: \"colmap=3.11\"}",
        "{Packages: \"{{ Param.L[5] }}\", Channels: [a, b], Zzz: 3}",
    );
    create_attached_err(
        &jt,
        &[OLD_CONDA],
        &[],
        &[&none_declared(
            "JobTemplate -> steps[0] -> dependencies[0]",
            "Solve",
            "'Conda' (EnvironmentTemplate[0])",
            "Channels, Packages, Zzz",
        )],
    );
    // Without parameters, the entry is accepted, and the attachment, which
    // does not list ENV_PARAMS, is entered by every Step (§4 item 4).
    let jt = steps_for_conda().replace("    parameters: {Packages: \"colmap=3.11\"}\n", "");
    let job = create_attached_ok(&jt, &[OLD_CONDA], &[]);
    assert_eq!(job.steps[0].environment_parameters, None);
    assert_eq!(entered(&job, 0), ["Conda@0"]);
    assert_eq!(entered(&job, 1), ["Conda@0"]);
}

#[test]
fn a_disabled_entry_has_no_effect_on_an_attachment_without_env_params() {
    // An Environment from a document that does not list ENV_PARAMS behaves
    // as ALWAYS, but a disabled entry for it has no effect and is not an
    // error (§4 item 4, §3.2 item 3.2).
    let jt = steps_for_conda().replace(
        "    required: false\n    parameters: {Packages: \"colmap=3.11\"}\n",
        "    enableIf: false\n",
    );
    let job = create_attached_ok(&jt, &[OLD_CONDA], &[]);
    assert_eq!(entered(&job, 0), ["Conda@0"]);
}

#[test]
fn an_optional_entry_enabled_by_an_expression_is_rejected_at_job_creation() {
    // The entry's `enableIf` is decided when the Job is created; once it is
    // `true`, constraint 5 applies as for an entry without one.
    let jt = steps_for_conda().replace(
        "    required: false\n",
        "    required: false\n    enableIf: \"Job.Name == 'J'\"\n",
    );
    create_attached_err(
        &jt,
        &[OLD_CONDA],
        &[],
        &[&none_declared(
            "JobTemplate -> steps[0] -> dependencies[0]",
            "Solve",
            "'Conda' (EnvironmentTemplate[0])",
            "Packages",
        )],
    );
    // Once it is `false`, it supplies nothing.
    let jt = jt.replace("Job.Name == 'J'", "Job.Name == 'K'");
    let job = create_attached_ok(&jt, &[OLD_CONDA], &[]);
    assert_eq!(job.steps[0].environment_parameters, None);
}

#[test]
fn an_optional_entry_naming_no_attachment_is_recorded() {
    // §3.2.1 item 2: an optional entry that names neither a Job Environment
    // nor an attachment has no effect; job creation reports no warning and
    // records it in the Step's statuses.
    let jt = steps_for_conda().replace("environment: Conda", "environment: Gpu");
    let job = create_attached_ok(
        &jt.replace("    parameters: {Packages: \"colmap=3.11\"}\n", ""),
        &[CONDA],
        &[],
    );
    let not_found = &job.steps[0]
        .environment_statuses
        .as_ref()
        .unwrap()
        .optional_entries_not_found;
    assert_eq!(not_found.len(), 1);
    assert_eq!(not_found[0].environment, "Gpu");
    assert_eq!(not_found[0].step_template_dependency_index, 0);
}

// ---------------------------------------------------------------------
// §3.2.1 items 2 to 5: missing, ambiguous and unreachable names
// ---------------------------------------------------------------------

/// §3.2.1 items 2 to 5: the names job creation rejects, each reported once,
/// with the attached documents named by their labels. The rows: a required
/// entry naming no Environment lists the attachments; an entry naming an
/// Environment two attachments define gets only the ambiguity, not "must
/// supply" errors for each copy, because the ambiguity stops the Step; two
/// attachments of one name that no entry names (item 3) each get their
/// parameter without a default reported at the attachment, not as "must
/// supply" advice; an attachment named like a Job Environment (item 4) is
/// reported at the attachment too; a Step whose own Step Environment X
/// hides the attachment X (item 5), which constraint 2 forbids an entry to
/// name, is told it cannot reach it, while Step B gets the usual message;
/// and three 300-character labels, which are caller-supplied, do not fit in
/// a 512-character list.
#[test]
fn names_job_creation_rejects() {
    let unreachable = |doc: &str| {
        format!(
            "{doc} -> environment -> envParameterDefinitions:\n\tEnvironment 'X' is defined by \
             2 attached Environment Templates (a.yaml, b.yaml), so no enabled 'environment:' \
             dependency can reach it (Template Schemas §3.2.1 item 3), and it has parameters \
             without a default that no Step can supply: P. Its activation is BY_DEFAULT, so it \
             applies to every Step that does not decline it with a disabled entry, and at least \
             one Step does not decline it, and the submission is rejected (§3.2.1)."
        )
    };
    let hidden_at = |i: usize| {
        format!(
            "JobTemplate -> steps[{i}]:\n\tcannot supply the parameters without a default of \
             Environment 'X' (EnvironmentTemplate[0]): P. It has the same name as a \
             stepEnvironments entry of this Step, so no 'environment:' dependency of this Step \
             can reach it (Template Schemas §3.2.1 item 5), and its activation is BY_DEFAULT, so \
             it applies to this Step (§3.2 constraint 7)."
        )
    };
    let long: Vec<String> = (0..3).map(|i| format!("{i}{}", "x".repeat(299))).collect();
    let plain_step = jt("steps:\n- name: A\n  script: {actions: {onRun: {command: x}}}\n");
    // The Job Template, the attachments, their labels, and the errors.
    type Row<'a> = (String, Vec<String>, Vec<Option<&'a str>>, Vec<String>);
    let rows: [(&str, Row); 6] = [
        (
            "a missing environment names the attached documents",
            (
                jt(
                    "steps:\n- name: S\n  dependencies: [{environment: Conda}, {environment: \
                    Docker, required: true}, {environment: Gpu, required: false}]\n  \
                    script: {actions: {onRun: {command: x}}}\n",
                ),
                vec![
                    CONDA.to_string(),
                    CONDA.replace("  name: Conda\n", "  name: Other\n"),
                ],
                vec![None, Some("queue/other.yaml")],
                vec![missing_entry(
                    "JobTemplate -> steps[0] -> dependencies[1] -> environment",
                    "Docker",
                    "EnvironmentTemplate[0], queue/other.yaml",
                )],
            ),
        ),
        (
            "an ambiguous entry is reported once",
            (
                jt(
                    "steps:\n- name: A\n  dependencies: [{environment: Q, parameters: {P: x}}]\n  \
                    script: {actions: {onRun: {command: x}}}\n",
                ),
                vec![required_env("Q"), required_env("Q")],
                vec![],
                vec![ambiguous(
                    "JobTemplate -> steps[0] -> dependencies[0] -> environment",
                    "Q",
                    2,
                    "EnvironmentTemplate[0], EnvironmentTemplate[1]",
                )],
            ),
        ),
        (
            "ambiguous attachments with a required parameter",
            (
                plain_step.clone(),
                vec![required_env("X"), required_env("X")],
                vec![Some("a.yaml"), Some("b.yaml")],
                vec![unreachable("a.yaml"), unreachable("b.yaml")],
            ),
        ),
        (
            "an attachment named like a job environment with a required parameter",
            (
                jt(
                    "jobEnvironments:\n- {name: X, variables: {V: v}}\nsteps:\n- name: A\n  \
                    dependencies: [{environment: X}]\n  script: {actions: {onRun: {command: \
                    x}}}\n",
                ),
                vec![required_env("X")],
                vec![],
                vec![
                    "EnvironmentTemplate[0] -> environment -> envParameterDefinitions:\n\t\
                      Environment 'X' has the same name as a jobEnvironments entry of the Job \
                      Template, so no 'environment:' dependency can reach it (Template Schemas \
                      §3.2.1 item 4), and it has parameters without a default that no Step can \
                      supply: P. Its activation is BY_DEFAULT, so every Session enters it, and \
                      the submission is rejected (§3.2.1)."
                        .to_string(),
                ],
            ),
        ),
        (
            "a step that cannot reach an attachment is told why",
            (
                jt(r#"steps:
- name: A
  stepEnvironments: [{name: X, variables: {Q: r}}]
  script: {actions: {onRun: {command: x}}}
- name: B
  script: {actions: {onRun: {command: x}}}
- name: C
  stepEnvironments: [{name: X, enableIf: false, variables: {Q: r}}]
  script: {actions: {onRun: {command: x}}}
"#),
                vec![required_env("X")],
                vec![],
                vec![
                    hidden_at(0),
                    missing_attached(
                        "JobTemplate -> steps[1]",
                        "B",
                        "'P' of Environment 'X' (EnvironmentTemplate[0])",
                    ),
                    hidden_at(2),
                ],
            ),
        ),
        (
            "lists of attachments are capped",
            (
                jt(
                    "steps:\n- name: S\n  dependencies: [{environment: Missing}, {environment: \
                    Conda}]\n  script: {actions: {onRun: {command: x}}}\n",
                ),
                vec![CONDA.to_string(), CONDA.to_string(), CONDA.to_string()],
                long.iter().map(|l| Some(l.as_str())).collect(),
                vec![
                    missing_entry(
                        "JobTemplate -> steps[0] -> dependencies[0] -> environment",
                        "Missing",
                        &format!("{}, and 2 more", long[0]),
                    ),
                    ambiguous(
                        "JobTemplate -> steps[0] -> dependencies[1] -> environment",
                        "Conda",
                        3,
                        &format!("{}, and 2 more", long[0]),
                    ),
                ],
            ),
        ),
    ];
    table(&rows, |(jt, envs, labels, expected)| {
        let envs: Vec<&str> = envs.iter().map(String::as_str).collect();
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        attached(jt, &envs, &[])
            .labelled(labels)
            .create_err(&expected);
    });
}

#[test]
fn an_ambiguous_entry_in_a_later_step_gets_no_values_there() {
    // Only S1 names the ambiguous Gpu. The ambiguity stops S1, so its
    // Sessions get no values or host requirements for the copies: the
    // copies' GPU minimum does not conflict with S1's maximum, and only the
    // ambiguity is reported. S0 has no entry; it enters both copies.
    let jt = format!(
        "{HEAD}steps:\n- name: S0\n  script: {{actions: {{onRun: {{command: x}}}}}}\n\
         - name: S1\n  dependencies: [{{environment: Gpu}}]\n  hostRequirements: {{amounts: \
         [{{name: amount.worker.gpu, max: 1}}]}}\n  script: {{actions: {{onRun: {{command: \
         x}}}}}}\n"
    );
    let gpu = env(
        "name: Gpu, envParameterDefinitions: [{name: N, type: INT, default: 2}], \
         hostRequirements: {amounts: [{name: amount.worker.gpu, min: 2}]}",
    );
    create_attached_err(
        &jt,
        &[&gpu, &gpu],
        &[],
        &[&ambiguous(
            "JobTemplate -> steps[1] -> dependencies[0] -> environment",
            "Gpu",
            2,
            "EnvironmentTemplate[0], EnvironmentTemplate[1]",
        )],
    );
}

#[test]
fn a_disabled_entry_naming_an_ambiguous_name_declines_each_attachment() {
    // §3.2.1 item 3: a disabled entry refers to every attachment of its
    // name, so it declines each BY_DEFAULT copy; their parameters without a
    // default are then reported for no Step, since they apply to none.
    let jt = jt(
        "steps:\n- name: A\n  dependencies: [{environment: X, enableIf: false}]\n  \
                 script: {actions: {onRun: {command: x}}}\n",
    );
    let job = create_attached_ok(&jt, &[&required_env("X"), &required_env("X")], &[]);
    assert_eq!(entered(&job, 0), Vec::<String>::new());
    assert_eq!(left_out(&job, 0), ["X@0", "X@1"]);
    let rows = &job.steps[0]
        .environment_statuses
        .as_ref()
        .unwrap()
        .environments;
    assert!(rows.iter().all(|r| r.status == EnvironmentStatus::Declined));
}

#[test]
fn an_attached_environment_named_like_a_job_environment_is_unreachable() {
    let jt = &jt(r#"jobEnvironments:
- name: Conda
  envParameterDefinitions: [{name: Mine, type: STRING, default: m}]
  variables: {V: v}
steps:
- name: S
  dependencies: [{environment: Conda, parameters: {Mine: s}}]
  script: {actions: {onRun: {command: x}}}
"#);
    // Non-empty Packages, so the sample's enableIf enters the attachment.
    // Job creation reports no warning for the shared name (§3.2.1 item 4).
    let job = create_attached_ok(jt, &[CONDA], &[("CondaPackages", "p")]);
    // The entry goes to the Job Environment; the attachment keeps its
    // defaults.
    assert_eq!(
        rendered_values(&job.steps[0]),
        [
            "EnvironmentTemplate[0]/Conda: Channels=string:conda-forge, Packages=string:p",
            "JobTemplate/Conda: Mine=string:s",
        ]
    );
    assert_eq!(entered(&job, 0), ["Conda@0", "Conda"]);
    // `Job.EnvNames` lists both.
    let names = job.job_environments.as_ref().unwrap();
    assert_eq!(names.len(), 2);
}

#[test]
fn an_unreachable_on_request_attachment_is_not_an_error() {
    // Named like a Job Environment, so no entry can request it; no Session
    // enters it, so its parameter without a default needs no value.
    let jt = requests_ext().replace(
        "environment: Ext, parameters: {Product: maya}",
        "environment: Own",
    );
    let env = ext_attachment("ON_REQUEST").replace("name: Ext", "name: Own");
    let job = create_attached_ok(&jt, &[&env], &[]);
    assert_eq!(entered(&job, 0), ["Own"]);
}

// ---------------------------------------------------------------------
// §3.2 constraints 5 to 7 over the combined Job
// ---------------------------------------------------------------------

/// §3.2 constraints 5 to 7 over the combined Job (§3.2.1, last
/// paragraph). The rows: every Step must supply an attached parameter
/// without a default, and a Step supplying some is told only the rest; an
/// `ALWAYS` attachment applies to every Step, so one that does not request
/// it must supply it too; a Step missing parameters of both an attachment
/// and a Job Environment gets one error for each; and external values are
/// checked against the definitions, reported Step by Step and within an
/// entry in the Environment's definition order, where a relative `Dir` is
/// no error (§4.5 item 3).
#[test]
fn constraints_5_to_7_over_the_combined_job() {
    let seats = format!(
        "{ENV_HEAD}environment:\n  name: License\n  envParameterDefinitions:\n  - {{name: Seats, \
         type: INT}}\n  - {{name: Server, type: STRING}}\n  - {{name: Region, type: STRING, \
         default: us}}\n  variables: {{V: v}}\n"
    );
    let typed = format!(
        "{ENV_HEAD}environment:\n  name: Typed\n  envParameterDefinitions:\n  - {{name: N, type: \
         INT, minValue: 1, default: 1}}\n  - {{name: On, type: BOOL, default: false}}\n  - {{name: \
         Mounts, type: \"LIST[PATH]\", default: []}}\n  - {{name: Dir, type: PATH, default: \
         /opt/tool}}\n  variables: {{V: v}}\n"
    );
    let rows = [
        (
            "every step must supply",
            (
                jt(r#"steps:
- name: A
  dependencies: [{environment: License, parameters: {Seats: 2, Server: s}}]
  script: {actions: {onRun: {command: x}}}
- name: B
  dependencies: [{environment: License, parameters: {Seats: 2}}]
  script: {actions: {onRun: {command: x}}}
- name: C
  script: {actions: {onRun: {command: x}}}
"#),
                vec![seats],
                vec![
                    missing_attached(
                        "JobTemplate -> steps[1]",
                        "B",
                        "'Server' of Environment 'License' (EnvironmentTemplate[0])",
                    ),
                    missing_attached(
                        "JobTemplate -> steps[2]",
                        "C",
                        "'Seats', 'Server' of Environment 'License' (EnvironmentTemplate[0])",
                    ),
                ],
            ),
        ),
        (
            "an ALWAYS attachment applies to every Step",
            (
                requests_ext(),
                vec![ext_attachment("ALWAYS")],
                vec![missing_attached(
                    "JobTemplate -> steps[1]",
                    "Plain",
                    "'Product' of Environment 'Ext' (EnvironmentTemplate[0])",
                )],
            ),
        ),
        (
            "an attachment's and a job environment's missing parameters",
            (
                jt(
                    "jobEnvironments:\n- {name: Own, envParameterDefinitions: [{name: Q, type: \
                    STRING}], variables: {V: v}}\nsteps:\n- name: S\n  dependencies: \
                    [{environment: Own, enableIf: \"Job.Name == 'J'\"}]\n  script: {actions: \
                    {onRun: {command: x}}}\n",
                ),
                vec![ext_attachment("ALWAYS")],
                vec![
                    missing_attached(
                        "JobTemplate -> steps[0]",
                        "S",
                        "'Product' of Environment 'Ext' (EnvironmentTemplate[0])",
                    ),
                    at(
                        "JobTemplate -> steps[0]",
                        &missing_parameters_message("S", "'Q' of Environment 'Own'"),
                    ),
                ],
            ),
        ),
        (
            "external values are checked against the definitions",
            (
                jt(r#"steps:
- name: S
  dependencies:
  - environment: Typed
    parameters: {N: 0, On: maybe, Mounts: "x{{ 1 }}", Dir: relative}
  script: {actions: {onRun: {command: x}}}
- name: T
  dependencies:
  - environment: Typed
    parameters: {Mounts: ["{{RawParam.X}}"], N: "{{ 'abc' }}"}
  script: {actions: {onRun: {command: x}}}
"#),
                vec![typed],
                vec![
                    below_minimum(
                        "JobTemplate -> steps[0] -> dependencies[0] -> parameters -> N",
                        "N",
                        0,
                        1,
                    ),
                    "JobTemplate -> steps[0] -> dependencies[0] -> parameters -> On:\n\tis not \
                     a valid BOOL value: Invalid bool value: 'maybe'"
                        .to_string(),
                    "JobTemplate -> steps[0] -> dependencies[0] -> parameters -> Mounts:\n\ta \
                     LIST[PATH] parameter has no string form, so a format-string value for it \
                     must be a single '{{ }}' expression."
                        .to_string(),
                    "JobTemplate -> steps[1] -> dependencies[0] -> parameters -> N:\n\tcould \
                     not be resolved as a value of type INT: Cannot convert 'abc' to int: \
                     invalid digit found in string"
                        .to_string(),
                    "JobTemplate -> steps[1] -> dependencies[0] -> parameters -> Mounts[0]:\n\t\
                     the elements of a list literal are literals, not format strings. Write the \
                     whole value as one '{{ }}' expression, for example '{{ [RawParam.Dir] }}'."
                        .to_string(),
                ],
            ),
        ),
    ];
    table(&rows, |(jt, envs, expected)| {
        let envs: Vec<&str> = envs.iter().map(String::as_str).collect();
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        create_attached_err(jt, &envs, &[], &expected);
    });
}

#[test]
fn an_attached_environment_applies_whatever_its_enable_if() {
    // An attached BY_DEFAULT Environment whose enableIf is false still
    // applies to A, which must supply Product (§3.2 constraint 7).
    let env = format!(
        "{ENV_HEAD}parameterDefinitions: [{{name: F, type: BOOL, default: true}}]\n\
         environment:\n  name: Lic\n  enableIf: \"Param.F and false\"\n  envParameterDefinitions: \
         [{{name: Product, type: STRING}}]\n  variables: {{V: x}}\n"
    );
    let jt = &jt("steps:\n- name: A\n  script: {actions: {onRun: {command: x}}}\n");
    create_attached_err(
        jt,
        &[&env],
        &[],
        &[&missing_attached(
            "JobTemplate -> steps[0]",
            "A",
            "'Product' of Environment 'Lic' (EnvironmentTemplate[0])",
        )],
    );
}

// ---------------------------------------------------------------------
// §3.2.2: the attached Environments' effective values
// ---------------------------------------------------------------------

/// §3.2.1 items 1, 3 and 5 and §3.2.2: each Step's effective values of the
/// attached Environments. The rows: a Job Template without `ENV_PARAMS`
/// takes every default (the extension applies to its own document); an
/// entry resolves to the attachment it names, not the first; two
/// same-named attachments that no entry names are both kept, the second
/// without the sample's exclusiveGroup, which would supersede it; an
/// attachment named like one Step's Step Environment is reached by the
/// other Steps; external values resolve in the Step's template scope
/// (`let`, a relative PATH joined with the template directory); a default
/// uses its own document's extensions and a URI PATH value is used as given
/// (§4.5 item 3); a default may read `Job.Name` (§4.5 item 1, §7.3.2); and
/// path operations use POSIX rules because these are TEMPLATE-scope fields
/// (Expression Language §1.2.1).
#[test]
fn the_effective_values_of_attached_environments() {
    let named = |name: &str, param: &str, default: i64| {
        format!(
            "{ENV_HEAD}environment:\n  name: {name}\n  envParameterDefinitions: [{{name: \
             {param}, type: INT, default: {default}}}]\n  variables: {{V: v}}\n"
        )
    };
    let ungrouped = CONDA.replace("  exclusiveGroup: SoftwareProvider\n", "");
    assert_ne!(ungrouped, CONDA);
    let typed = format!(
        "{ENV_HEAD}environment:\n  name: Typed\n  envParameterDefinitions:\n  - {{name: N, type: \
         INT, minValue: 1, default: 1}}\n  - {{name: On, type: BOOL, default: false}}\n  - {{name: \
         Mounts, type: \"LIST[PATH]\", default: []}}\n  - {{name: Dir, type: PATH, default: \
         /opt/tool}}\n  variables: {{V: v}}\n"
    );
    // The Job Template, the attachments, the Job Parameter values, and each
    // Step's expected values.
    type Row<'a> = (
        String,
        Vec<String>,
        &'a [(&'a str, &'a str)],
        &'a [&'a [&'a str]],
    );
    let rows: [(&str, Row); 8] = [
        (
            "a job template without ENV_PARAMS takes every default",
            (
                [PLAIN_HEAD, STEP].concat(),
                vec![CONDA.to_string()],
                &[("CondaPackages", "numpy")],
                &[&["EnvironmentTemplate[0]/Conda: Channels=string:conda-forge, Packages=string:numpy"]],
            ),
        ),
        (
            "an entry resolves to the attachment it names",
            (
                jt("steps:\n- name: S\n  dependencies: [{environment: B, parameters: {Y: \"5\"}}]\
                    \n  script: {actions: {onRun: {command: x}}}\n"),
                vec![named("A", "X", 1), named("B", "Y", 2)],
                &[],
                &[&["EnvironmentTemplate[0]/A: X=int:1", "EnvironmentTemplate[1]/B: Y=int:5"]],
            ),
        ),
        (
            "two same-named attachments no entry names",
            (
                [HEAD, STEP].concat(),
                vec![CONDA.to_string(), ungrouped],
                &[("CondaPackages", "p")],
                &[&[
                    "EnvironmentTemplate[0]/Conda: Channels=string:conda-forge, Packages=string:p",
                    "EnvironmentTemplate[1]/Conda: Channels=string:conda-forge, Packages=string:p",
                ]],
            ),
        ),
        (
            "an attachment named like a step environment",
            (
                jt(r#"steps:
- name: Own
  stepEnvironments:
  - {name: Conda, variables: {V: v}}
  script: {actions: {onRun: {command: x}}}
- name: Other
  dependencies: [{environment: Conda, parameters: {Packages: other}}]
  script: {actions: {onRun: {command: x}}}
"#),
                vec![CONDA.to_string()],
                &[("CondaPackages", "p")],
                &[
                    &["EnvironmentTemplate[0]/Conda: Channels=string:conda-forge, Packages=string:p"],
                    &["EnvironmentTemplate[0]/Conda: Channels=string:conda-forge, Packages=string:other"],
                ],
            ),
        ),
        (
            "the frozen step scope",
            (
                jt(r#"parameterDefinitions:
- {name: Work, type: PATH, default: work}
- {name: Count, type: INT, default: 3}
steps:
- name: S
  let: ["n = Param.Count * 2"]
  dependencies:
  - environment: Typed
    parameters: {N: "{{ n }}", On: "yes", Mounts: "{{ [RawParam.Work, '/scratch'] }}", Dir: "{{RawParam.Work}}/bin"}
  script: {actions: {onRun: {command: x}}}
"#),
                vec![typed],
                &[],
                &[&["EnvironmentTemplate[0]/Typed: Dir=path:/templates/work/bin, Mounts=list[path]:[\"/templates/work\",\"/scratch\"], N=int:6, On=bool:true"]],
            ),
        ),
        (
            "a default uses its own document's extensions",
            (
                [PLAIN_HEAD, STEP].concat(),
                vec![format!(
                    "{ENV_HEAD}parameterDefinitions: [{{name: Base, type: INT, default: 4}}]\n\
                     environment:\n  name: E\n  envParameterDefinitions:\n  - {{name: Twice, \
                     type: INT, default: \"{{{{ Param.Base * 2 }}}}\"}}\n  - {{name: Uri, type: \
                     PATH, default: \"s3://b/k\"}}\n  variables: {{V: v}}\n"
                )],
                &[],
                &[&["EnvironmentTemplate[0]/E: Twice=int:8, Uri=path:s3://b/k"]],
            ),
        ),
        (
            "a default reads Job.Name",
            (
                "specificationVersion: jobtemplate-2023-09\nextensions: [EXPR]\nname: \
                 \"J{{Param.N}}\"\nparameterDefinitions: [{name: N, type: INT, default: 7}]\n\
                 steps:\n- name: S\n  script: {actions: {onRun: {command: x}}}\n"
                    .to_string(),
                vec![format!(
                    "{ENV_HEAD}environment:\n  name: E\n  envParameterDefinitions: [{{name: T, \
                     type: STRING, default: \"job-{{{{Job.Name}}}}\"}}]\n  variables: {{V: \
                     \"{{{{Env.Param.T}}}}\"}}\n"
                )],
                &[],
                &[&["EnvironmentTemplate[0]/E: T=string:job-J7"]],
            ),
        ),
        (
            "posix path operations",
            (
                jt(r#"parameterDefinitions: [{name: Base, type: STRING, default: 'D:\out'}]
steps:
- name: S
  dependencies: [{environment: Ext, parameters: {Given: "{{ path(Param.Base) / 'run' }}"}}]
  script: {actions: {onRun: {command: x}}}
"#),
                vec![format!(
                    "{ENV_HEAD}parameterDefinitions: [{{name: Root, type: STRING, default: \
                     'C:\\data\\proj'}}]\nenvironment:\n  name: Ext\n  envParameterDefinitions:\n  \
                     - {{name: Sub, type: PATH, default: \"{{{{ path(Param.Root) / 'sub' }}}}\"}}\n  \
                     - {{name: Given, type: PATH, default: 'C:\\x'}}\n  variables: {{V: v}}\n"
                )],
                &[],
                &[&[r"EnvironmentTemplate[0]/Ext: Given=path:D:\out/run, Sub=path:C:\data\proj/sub"]],
            ),
        ),
    ];
    table(&rows, |(jt, envs, params, steps)| {
        let envs: Vec<&str> = envs.iter().map(String::as_str).collect();
        let job = create_attached_ok(jt, &envs, params);
        for (i, want) in steps.iter().enumerate() {
            assert_eq!(rendered_values(&job.steps[i]), *want, "step {i}");
        }
    });
}

#[test]
fn an_attached_environment_keeps_the_symbols_it_references() {
    let env = |exts: &str, vars: &str| {
        format!(
            "specificationVersion: environment-2023-09\nextensions: [{exts}]\n\
             parameterDefinitions: [{{name: Q, type: STRING, default: q}}]\n\
             environment:\n  name: E\n  variables: {{{vars}}}\n"
        )
    };
    let jt = "specificationVersion: jobtemplate-2023-09\nname: TheJob\nsteps:\n- name: S\n  \
              script: {actions: {onRun: {command: x}}}\n";
    let names = |e: &str| -> Vec<String> {
        let job = create_attached_ok(jt, &[e], &[]);
        job.job_environments.as_ref().unwrap()[0]
            .resolved_symtab
            .as_ref()
            .unwrap()
            .as_value()
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                let value = &e["value"];
                format!(
                    "{}={}",
                    e["name"].as_str().unwrap(),
                    value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_string)
                )
            })
            .collect()
    };
    assert_eq!(
        names(&env("EXPR", r#"A: "{{Param.Q}}", B: "{{Job.Name}}""#)),
        ["Job.Name=TheJob", "Param.Q=q"]
    );
    // Only the symbols the Environment references are kept.
    assert_eq!(
        names(&env("ENV_PARAMS, EXPR", r#"A: "{{Param.Q}}""#)),
        ["Param.Q=q"]
    );
    // The attachment lists ENV_PARAMS, so `Job.EnvNames` is bound for it,
    // though the Job Template lists neither extension.
    assert_eq!(
        names(&env("ENV_PARAMS, EXPR", r#"A: "{{Job.EnvNames[0]}}""#)),
        [r#"Job.EnvNames=["E"]"#]
    );
}

#[test]
fn an_attachment_is_evaluated_under_the_callers_limits() {
    let env = &format!(
        "{ENV_HEAD}environment:\n  name: E\n  envParameterDefinitions:\n  - {{name: Big, type: \
         STRING, default: \"{{{{ 'ab' * 50 }}}}\"}}\n  - {{name: P, type: PATH, default: \
         \"{{{{ path('C:/tools') / 'bin' }}}}\"}}\n  variables: {{V: v}}\n"
    );
    let jt = &[PLAIN_HEAD, STEP].concat();
    let s = attached(jt, &[env], &[]);
    let job = s.create_ok();
    assert_eq!(
        rendered_values(&job.steps[0]),
        [format!(
            "EnvironmentTemplate[0]/E: Big=string:{}, P=path:C:/tools/bin",
            "ab".repeat(50)
        )]
    );
    // The caller's evaluation budget applies to the attachment.
    let limits = CallerLimits {
        max_eval_memory_bytes: Some(10),
        ..Default::default()
    };
    let err = s
        .create_with(&template_ctx(&s.jt).with_caller_limits(limits))
        .unwrap_err();
    assert_errors(
        &err.to_string(),
        "Submission",
        &[
            "EnvironmentTemplate[0] -> environment -> envParameterDefinitions[0] -> default:\n\t\
             for Step 'S', which does not supply this parameter: could not be resolved as a value \
             of type STRING: Expression memory usage (72 bytes) exceeded limit (10 bytes)\n  'ab' \
             * 50\n  ^~~~",
            "EnvironmentTemplate[0] -> environment -> envParameterDefinitions[1] -> default:\n\t\
             for Step 'S', which does not supply this parameter: could not be resolved as a value \
             of type PATH: Expression memory usage (72 bytes) exceeded limit (10 bytes)\n  \
             path('C:/tools') / 'bin'\n       ^~~~~~~~~~",
        ],
    );
}

// ---------------------------------------------------------------------
// §4 items 6 and 7, §7.4.1 step 6: enableIf and exclusiveGroup
// ---------------------------------------------------------------------

/// A Step with optional entries for Conda (with `packages`) and Docker.
fn conda_and_docker(packages: &str) -> String {
    format!(
        "{HEAD}steps:\n- name: S\n  dependencies:\n  - {{environment: Conda, required: false, \
         parameters: {{Packages: '{packages}'}}}}\n  - {{environment: Docker, required: false, \
         parameters: {{Image: img}}}}\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"
    )
}

/// §4 item 7 and §7.4.1 step 6 with attached Environments: the attached
/// Environments come first in the Job's Environment order (§1.1 item 7),
/// so the first of a group, in the order of attachment, supersedes the
/// later ones and the Job Environments of its group, without their values
/// being checked or their host requirements combined. Only a `false`
/// `enableIf` lets the next one in.
#[test]
fn the_first_attached_environment_of_a_group_is_entered() {
    let job = create_attached_ok(&conda_and_docker("colmap"), &[CONDA, DOCKER], &[]);
    assert_eq!(entered(&job, 0), ["Conda@0"]);
    assert_eq!(left_out(&job, 0), ["Docker@1"]);
    assert_eq!(
        rendered_values(&job.steps[0]),
        ["EnvironmentTemplate[0]/Conda: Channels=string:conda-forge, Packages=string:colmap"]
    );
    let row = &job.steps[0]
        .environment_statuses
        .as_ref()
        .unwrap()
        .environments[1];
    assert_eq!(row.status, EnvironmentStatus::Superseded);
    assert_eq!(row.exclusive_group.as_deref(), Some("SoftwareProvider"));
    let winner = row.superseded_by.as_ref().unwrap();
    assert_eq!(
        (&winner.document, winner.environment.as_str(), winner.scope),
        (&attached_document(0), "Conda", EnvironmentScope::Attached)
    );
    // A superseded attachment's host requirements are not combined.
    assert_eq!(job.steps[0].host_requirements, None);
    // The order of attachment decides, and an entered one's requirements
    // are combined.
    let job = create_attached_ok(&conda_and_docker("colmap"), &[DOCKER, CONDA], &[]);
    assert_eq!(entered(&job, 0), ["Docker@0"]);
    assert_eq!(left_out(&job, 0), ["Conda@1"]);
    assert_eq!(
        job.steps[0].host_requirements,
        Some(HostRequirements {
            amounts: None,
            attributes: Some(vec![AttributeRequirement {
                name: "attr.worker.os.family".to_string(),
                any_of: Some(vec!["linux".to_string()]),
                all_of: None,
            }]),
        })
    );
    assert_eq!(job.steps[0].discarded_host_requirements.len(), 1);
    // Conda's enableIf is false for the Step, so Docker takes the group.
    let job = create_attached_ok(&conda_and_docker(""), &[CONDA, DOCKER], &[]);
    assert_eq!(entered(&job, 0), ["Docker@1"]);
    assert_eq!(left_out(&job, 0), ["Conda@0"]);
}

#[test]
fn a_superseded_attachments_value_is_not_checked_but_an_entered_ones_is() {
    let jt = conda_and_docker("p").replace("Image: img", "Image: bad");
    let docker = DOCKER.replace("    minLength: 1\n", "    allowedValues: [ok]\n");
    assert_ne!(docker, DOCKER);
    let job = create_attached_ok(&jt, &[CONDA, &docker], &[]);
    assert_eq!(left_out(&job, 0), ["Docker@1"]);
    create_attached_err(
        &jt,
        &[&docker, CONDA],
        &[],
        &[&not_allowed(
            "JobTemplate -> steps[0] -> dependencies[1] -> parameters -> Image",
            "Image",
            "bad",
        )],
    );
    // A superseded one's entry keys are still checked (constraint 5).
    let jt = conda_and_docker("p").replace("Image: img", "Tag: img");
    create_attached_err(
        &jt,
        &[CONDA, DOCKER],
        &[],
        &[&undeclared(
            "JobTemplate -> steps[0] -> dependencies[1]",
            "S",
            "Tag",
            "'Docker' (EnvironmentTemplate[1])",
            "Image, Mounts, Gpus",
        )],
    );
}

#[test]
fn an_attachment_and_a_job_environment_share_a_group() {
    // B has a parameter without a default, which the Step supplies.
    let jt = format!(
        "{HEAD}jobEnvironments:\n- {{name: B, exclusiveGroup: G, envParameterDefinitions: \
         [{{name: P, type: STRING}}], variables: {{V: b}}}}\nsteps:\n- name: S\n  dependencies: \
         [{{environment: B, parameters: {{P: p}}}}]\n  script: {{actions: {{onRun: {{command: \
         x}}}}}}\n"
    );
    let x = |enable_if: &str| {
        env(&format!(
            "name: X, exclusiveGroup: G, enableIf: {enable_if}"
        ))
    };
    let rows: [(&str, String, &[&str], &[&str]); 4] = [
        ("an attachment supersedes", x("true"), &["X@0"], &["B"]),
        (
            "a disabled attachment does not",
            x("false"),
            &["B"],
            &["X@0"],
        ),
        (
            "an attachment disabled by an expression does not",
            x("\"Job.Name == 'other'\""),
            &["B"],
            &["X@0"],
        ),
        (
            "an attachment of another group does not",
            env("name: X, exclusiveGroup: H"),
            &["X@0", "B"],
            &[],
        ),
    ];
    for (name, x, enters, leaves) in rows {
        let job = create_attached_ok(&jt, &[&x], &[]);
        assert_eq!(entered(&job, 0), enters, "{name}");
        assert_eq!(left_out(&job, 0), leaves, "{name}");
    }
    // B applies to the Step whichever is entered, so its missing P is
    // reported, at the Job Template's path.
    let deferred = jt.replace(", parameters: {P: p}", ", enableIf: \"Job.Name == 'J'\"");
    for x in [x("true"), x("false")] {
        create_attached_err(
            &deferred,
            &[&x],
            &[],
            &[&at(
                "JobTemplate -> steps[0]",
                &missing_parameters_message("S", "'P' of Environment 'B'"),
            )],
        );
    }
}

#[test]
fn a_superseded_or_failing_attachments_enable_if_is_reported() {
    // §4 item 7: a superseded Environment's enableIf is still evaluated, so
    // its error is reported, at its own document's path.
    let x = |enable_if: &str| {
        env(&format!(
            "name: X, exclusiveGroup: G, enableIf: {enable_if}"
        ))
    };
    let y = env(&format!("name: Y, exclusiveGroup: G, {FAILING}"));
    let jt = format!("{HEAD}{STEP}");
    for x in [x("true"), x("false")] {
        create_attached_err(
            &jt,
            &[&x, &y],
            &[],
            &[&failing(
                "EnvironmentTemplate[1] -> environment",
                "Step 'S'",
            )],
        );
    }
    // A Job Environment it supersedes reports at the Job Template's path.
    let jt = format!(
        "{HEAD}jobEnvironments:\n- {{name: B, exclusiveGroup: G, {FAILING}, variables: {{V: \
         b}}}}\n{STEP}"
    );
    create_attached_err(
        &jt,
        &[&x("true")],
        &[],
        &[&failing("JobTemplate -> jobEnvironments[0]", "Step 'S'")],
    );
    // An ALWAYS attachment whose enableIf is false for a Step is an error
    // (§4 item 4, §3.2.2 item 6).
    let always = format!(
        "{ENV_HEAD}parameterDefinitions: [{{name: F, type: BOOL, default: false}}]\n\
         environment: {{name: Lic, activation: ALWAYS, enableIf: \"Param.F\", variables: {{V: \
         x}}}}\n"
    );
    create_attached_err(
        &[HEAD, STEP].concat(),
        &[&always],
        &[],
        &[
            "EnvironmentTemplate[0] -> environment -> enableIf:\n\tEnvironment 'Lic' \
             (EnvironmentTemplate[0]) has activation ALWAYS, so it cannot be disabled, but its \
             enableIf is false for Step 'S' (Template Schemas §4 item 4).",
        ],
    );
}

#[test]
fn an_attachments_enable_if_with_no_step_is_evaluated_for_the_job() {
    // An ON_REQUEST attachment no Step requests: its enableIf is evaluated
    // once for the Job (§4 item 6), with its own document's profile.
    let env = format!(
        "{ENV_HEAD}parameterDefinitions: [{{name: Z, type: INT, default: 0}}]\nenvironment: \
         {{name: X, activation: ON_REQUEST, enableIf: \"1 // Param.Z == 0\", variables: {{V: \
         x}}}}\n"
    );
    create_attached_err(
        &[HEAD, STEP].concat(),
        &[&env],
        &[],
        &[
            "EnvironmentTemplate[0] -> environment -> enableIf:\n\tcould not be evaluated: \
           Division by zero. Evaluated once for the Job, since no Step evaluated it, with every \
           Env.Param.* and Env.RawParam.* unresolved.\n  1 // Param.Z == 0\n  ~~^~~~~~~~~~",
        ],
    );
}

#[test]
fn an_attachments_host_requirements_are_resolved_with_its_values() {
    // The Docker sample's GPU amount is resolved with each Step's Gpus.
    let jt = jt(r#"steps:
- name: Gpu
  dependencies: [{environment: Docker, parameters: {Gpus: all}}]
  script: {actions: {onRun: {command: x}}}
- name: Cpu
  dependencies: [{environment: Docker}]
  script: {actions: {onRun: {command: x}}}
"#);
    let job = create_attached_ok(&jt, &[DOCKER], &[]);
    let amounts = |s: usize| {
        job.steps[s]
            .host_requirements
            .as_ref()
            .unwrap()
            .amounts
            .clone()
            .unwrap_or_default()
    };
    assert_eq!(amounts(0).len(), 1);
    assert_eq!(amounts(0)[0].name, "amount.worker.gpu");
    assert_eq!(amounts(1), []);
    let discarded = &job.steps[1].discarded_host_requirements;
    assert_eq!(discarded.len(), 1);
    assert_eq!(
        discarded[0].environment.as_ref().unwrap().document,
        attached_document(0)
    );
    // A failure is reported at the attachment's path, naming the Steps.
    let broken = DOCKER.replace(
        "min: \"{{ 1 if Env.Param.Gpus != '' else None }}\"",
        "min: \"{{ 1 // len(Env.Param.Gpus) }}\"",
    );
    assert_ne!(broken, DOCKER);
    create_attached_err(
        &jt,
        &[&broken],
        &[],
        &[
            "EnvironmentTemplate[0] -> environment -> hostRequirements -> amounts[0] -> min:\n\t\
           Format string error: hostRequirements amount min: Division by zero. Resolved for \
           Step 'Cpu'.\n  1 // len(Env.Param.Gpus)\n  ~~^~~~~~~~~~~~~~~~~~~~~~",
        ],
    );
}

#[test]
fn a_wrap_layer_clash_that_exists_only_with_an_attachment() {
    // §7.4.1 step 7: the single-layer rule counts the attached layers,
    // named with their document.
    let wrapping = format!(
        "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, WRAP_ACTIONS, \
         EXPR]\nenvironment: {{name: W, {WRAP}}}\n"
    );
    let jt = format!(
        "specificationVersion: jobtemplate-2023-09\nextensions: [ENV_PARAMS, EXPR, \
         WRAP_ACTIONS]\nname: J\njobEnvironments:\n- {{name: Own, {WRAP}}}\n{STEP}"
    );
    // Alone, the Job Template has one layer.
    assert!(openjd_model::create_job(
        &job_ok(&jt),
        &[],
        &crate::env_params_common::job_params(&job_ok(&jt), &[]),
        &template_ctx(&job_ok(&jt)),
    )
    .is_ok());
    create_attached_err(
        &jt,
        &[&wrapping],
        &[],
        &[&two_wrap_layers(
            "JobTemplate -> steps[0]",
            &["'W' (EnvironmentTemplate[0])", "'Own'"],
        )],
    );
}

// ---------------------------------------------------------------------
// The combined Job
// ---------------------------------------------------------------------

#[test]
fn combined_job_environments_are_attachments_then_the_jobs_own() {
    let jt = &[
        PLAIN_HEAD,
        "jobEnvironments:\n- {name: Own1, variables: {V: v}}\n- {name: Own2, variables: {V: v}}\n",
        STEP,
    ]
    .concat();
    let job = create_attached_ok(jt, &[CONDA], &[]);
    assert_eq!(
        job.job_environment_documents,
        Some(vec![
            attached_document(0),
            Document::JobTemplate,
            Document::JobTemplate
        ])
    );
    let names: Vec<&str> = job
        .job_environments
        .iter()
        .flatten()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(names, ["Conda", "Own1", "Own2"]);
    // A Job Template without ENV_PARAMS and an attachment that lists it:
    // the Steps get statuses, and the Job Environments are entered as ALWAYS.
    assert_eq!(entered(&job, 0), ["Own1", "Own2"]);
    assert_eq!(left_out(&job, 0), ["Conda@0"]);
    // `Job.EnvNames` lists the attached Environments first.
    let jt = jt.replace(PLAIN_HEAD, HEAD).replace(
        "- name: S\n",
        "- name: S\n  let: [\"names = Job.EnvNames\"]\n",
    );
    let job = create_attached_ok(&jt, &[CONDA], &[]);
    let symtab = job.steps[0]
        .resolved_symtab
        .as_ref()
        .unwrap()
        .as_value()
        .to_string();
    assert!(symtab.contains(r#"["Conda","Own1","Own2"]"#), "{symtab}");
}

#[test]
fn with_nothing_attached_the_job_is_create_jobs() {
    let jt = &steps_for_conda().replace("    required: false\n", "");
    let s = attached(jt, &[], &[]);
    let err = s.create().unwrap_err();
    // The same error, for `JobTemplate`, at the Job Template's paths.
    let plain = openjd_model::create_job(&s.jt, &[], &s.params, &template_ctx(&s.jt)).unwrap_err();
    assert_eq!(err.to_string(), plain.to_string());
    assert!(
        err.to_string().contains("for JobTemplate\nsteps[0]"),
        "{err}"
    );
    let jt = &[HEAD, STEP].concat();
    let s = attached(jt, &[], &[]);
    let job = s.create_ok();
    assert_eq!(job.job_environment_documents, None);
    assert_eq!(
        job,
        openjd_model::create_job(&s.jt, &[], &s.params, &template_ctx(&s.jt)).unwrap()
    );
    assert!(!serde_json::to_string(&job)
        .unwrap()
        .contains("jobEnvironmentDocuments"));
}

#[test]
fn an_attachments_label_names_its_document_everywhere() {
    let jt = steps_for_conda().replace("{Packages: \"colmap=3.11\"}", "{Nope: x}");
    attached(&jt, &[CONDA], &[])
        .labelled(&[Some("q.yaml")])
        .create_err(&[&undeclared(
            "JobTemplate -> steps[0] -> dependencies[0]",
            "Solve",
            "Nope",
            "'Conda' (q.yaml)",
            "Packages, Channels",
        )]);
    let job = attached(&steps_for_conda(), &[CONDA], &[])
        .labelled(&[Some("q.yaml")])
        .create_ok();
    let labelled = Document::EnvironmentTemplate {
        index: 0,
        label: Some("q.yaml".to_string()),
    };
    assert_eq!(
        job.job_environment_documents.as_deref(),
        Some(std::slice::from_ref(&labelled))
    );
    assert_eq!(
        job.steps[0].environment_parameters.as_ref().unwrap()[0].document,
        labelled
    );
    let json = serde_json::to_value(&job).unwrap();
    assert_eq!(
        json["jobEnvironmentDocuments"],
        serde_json::json!([{"kind": "EnvironmentTemplate", "index": 0, "label": "q.yaml"}])
    );
    assert_eq!(
        json["steps"][0]["environmentStatuses"]["environments"][0]["scope"],
        "ATTACHED"
    );
}

#[test]
fn attaching_by_from_has_no_label() {
    let env = env_ok(CONDA);
    let attached: AttachedEnvironmentTemplate<'_> = (&env).into();
    assert_eq!(attached.label, None);
    assert_eq!(attached.with_label("l").label, Some("l"));
}

#[test]
fn a_step_with_attached_rows_round_trips_through_serde() {
    let job = create_attached_ok(&steps_for_conda(), &[CONDA], &[]);
    let json = serde_json::to_string(&job.steps[0]).unwrap();
    let back: openjd_model::job::Step = serde_json::from_str(&json).unwrap();
    assert_eq!(back, job.steps[0]);
}

#[test]
fn entered_job_environments_reads_the_documents_without_statuses() {
    // No document lists ENV_PARAMS, so there are no statuses, and every
    // Environment of the Job is entered, named by its document.
    let jt = &[
        PLAIN_HEAD,
        "jobEnvironments:\n- {name: Own, variables: {V: v}}\n",
        STEP,
    ]
    .concat();
    let job = create_attached_ok(jt, &[OLD_CONDA], &[]);
    assert_eq!(job.steps[0].environment_statuses, None);
    assert_eq!(entered(&job, 0), ["Conda@0", "Own"]);
}

#[test]
fn many_attachments_and_steps_bind_job_env_names_only_where_read() {
    // 100 attachments and 40 Steps: every Step decides every attachment, and
    // only the one attachment whose fields read `Job.EnvNames` keeps the
    // list of every Environment's name.
    let n = 100;
    let reads = format!(
        "{ENV_HEAD}environment: {{name: Reads, enableIf: \"len(Job.EnvNames) > 0\", variables: \
         {{V: \"{{{{ Job.EnvNames[0] }}}}\"}}}}\n"
    );
    let mut envs: Vec<String> = (0..n)
        .map(|i| {
            env(&format!(
                "name: E{i}, envParameterDefinitions: [{{name: P, type: INT, default: {i}}}], \
                 enableIf: \"Env.Param.P >= 0\""
            ))
        })
        .collect();
    envs.push(reads);
    let steps: String = (0..40)
        .map(|i| format!("- name: S{i}\n  script: {{actions: {{onRun: {{command: x}}}}}}\n"))
        .collect();
    let envs: Vec<&str> = envs.iter().map(String::as_str).collect();
    let job = create_attached_ok(&jt(&format!("steps:\n{steps}")), &envs, &[]);
    let environments = job.job_environments.as_ref().unwrap();
    assert_eq!(environments.len(), n + 1);
    let keeps_names = |e: &openjd_model::job::Environment| {
        e.resolved_symtab
            .as_ref()
            .is_some_and(|t| t.as_value().to_string().contains("Job.EnvNames"))
    };
    assert!(environments[..n].iter().all(|e| !keeps_names(e)));
    assert!(keeps_names(&environments[n]));
    for step in 0..40 {
        assert_eq!(entered(&job, step).len(), n + 1);
        assert_eq!(
            job.steps[step]
                .environment_parameters
                .as_ref()
                .unwrap()
                .len(),
            n
        );
    }
}

/// With attachments the errors keep the §7.4.1 order of "Error order":
/// the Validation checks (an attachment's literal `default`), step 3 (an
/// ambiguous entry, which stops its Step), step 5 for each Step (the
/// attachments' constraint 7 error before the Job Environments'), the
/// unreachable attachments after every Step's, then step 6 (a failed
/// `enableIf`), each with its document's path.
#[test]
fn errors_with_attachments_follow_the_steps_of_job_creation() {
    let jt = jt("jobEnvironments:\n- {name: Own, activation: ON_REQUEST, \
                 envParameterDefinitions: [{name: Q, type: STRING}], variables: {V: v}}\n\
                 steps:\n- name: S0\n  dependencies: \
                 [{environment: Dup}]\n  script: {actions: {onRun: {command: x}}}\n- name: S1\n  \
                 dependencies: [{environment: Own, enableIf: \"Job.Name == 'J'\"}]\n  script: \
                 {actions: {onRun: {command: x}}}\n");
    let fails = env(&format!("name: Fails, {FAILING}"));
    let mut s = attached(
        &jt,
        &[
            &ext_attachment("ALWAYS"),
            &required_env("Dup"),
            &required_env("Dup"),
            &fails,
        ],
        &[],
    );
    // Template validation rejects a literal default that does not convert,
    // so the attachment is edited after decoding.
    let bad = env_ok(&env(
        "name: Bad, envParameterDefinitions: [{name: N, type: INT, default: 1}]",
    ));
    let mut bad = bad;
    bad.environment.env_parameter_definitions.as_mut().unwrap()[0].default = env_ok(&env(
        "name: T, envParameterDefinitions: [{name: N, type: STRING, default: abc}]",
    ))
    .environment
    .env_parameter_definitions
    .unwrap()[0]
        .default
        .clone();
    s = crate::env_params_common::Attached::of(
        s.jt,
        s.envs.into_iter().chain([bad]).collect(),
        &[],
    );
    s.create_err(&[
        "EnvironmentTemplate[4] -> environment -> envParameterDefinitions[0] -> default:\n\t\
         is not a valid INT value: Cannot parse 'abc' as integer",
        &ambiguous(
            "JobTemplate -> steps[0] -> dependencies[0] -> environment",
            "Dup",
            2,
            "EnvironmentTemplate[1], EnvironmentTemplate[2]",
        ),
        &missing_attached(
            "JobTemplate -> steps[1]",
            "S1",
            "'Product' of Environment 'Ext' (EnvironmentTemplate[0])",
        ),
        &at(
            "JobTemplate -> steps[1]",
            &missing_parameters_message("S1", "'Q' of Environment 'Own'"),
        ),
        "EnvironmentTemplate[1] -> environment -> envParameterDefinitions:\n\tEnvironment 'Dup' \
         is defined by 2 attached Environment Templates (EnvironmentTemplate[1], \
         EnvironmentTemplate[2]), so no enabled 'environment:' dependency can reach it (Template \
         Schemas §3.2.1 item 3), and it has parameters without a default that no Step can \
         supply: P. Its activation is BY_DEFAULT, so it applies to every Step that does not \
         decline it with a disabled entry, and at least one Step does not decline it, and the \
         submission is rejected (§3.2.1).",
        "EnvironmentTemplate[2] -> environment -> envParameterDefinitions:\n\tEnvironment 'Dup' \
         is defined by 2 attached Environment Templates (EnvironmentTemplate[1], \
         EnvironmentTemplate[2]), so no enabled 'environment:' dependency can reach it (Template \
         Schemas §3.2.1 item 3), and it has parameters without a default that no Step can \
         supply: P. Its activation is BY_DEFAULT, so it applies to every Step that does not \
         decline it with a disabled entry, and at least one Step does not decline it, and the \
         submission is rejected (§3.2.1).",
        &failing("EnvironmentTemplate[3] -> environment", "Step 'S1'"),
    ]);
}

// ---------------------------------------------------------------------
// Error forms and aborts
// ---------------------------------------------------------------------

/// `values` as Job Parameter values of type INT, built directly, as a
/// caller that does not run `preprocess_job_parameters` would.
fn int_values(values: &[(&str, i64)]) -> openjd_model::JobParameterValues {
    values
        .iter()
        .map(|(name, v)| {
            (
                (*name).to_string(),
                openjd_model::JobParameterValue {
                    param_type: openjd_model::JobParameterType::Int,
                    value: openjd_expr::ExprValue::Int(*v),
                },
            )
        })
        .collect()
}

/// A submission of `jt_src` with `env_srcs` attached, unlabelled, and the
/// Job Parameter values `params` as given.
fn with_values(
    jt_src: &str,
    env_srcs: &[&str],
    params: openjd_model::JobParameterValues,
) -> crate::env_params_common::Attached {
    let mut s = attached(jt_src, &[], &[]);
    s.envs = env_srcs.iter().map(|e| env_ok(e)).collect();
    s.labels = vec![None; env_srcs.len()];
    s.params = params;
    s
}

/// The message of job creation's error for `s` under its Job Template's
/// context.
fn abort(s: &crate::env_params_common::Attached) -> String {
    s.create()
        .expect_err("expected job creation to fail")
        .to_string()
}

/// The name of `e`'s variant.
fn variant(e: &openjd_model::ModelError) -> &'static str {
    use openjd_model::ModelError as E;
    match e {
        E::DecodeValidation(_) => "DecodeValidation",
        E::ModelValidation(_) => "ModelValidation",
        E::FormatStringError { .. } => "FormatStringError",
        E::Expression(_) => "Expression",
        E::Compatibility(_) => "Compatibility",
        _ => "another variant",
    }
}

/// A submission and the context to create it under.
type Created = Option<(
    crate::env_params_common::Attached,
    openjd_model::ValidationContext,
)>;

/// One abort site of job creation, for [`every_error_has_the_documented_form`].
struct Site<'a> {
    /// The submission without or with an Environment Template attached;
    /// `None` where the site needs an attachment.
    submission: Box<dyn Fn(bool) -> Created + 'a>,
    /// The error's variant.
    variant: &'static str,
    /// The error's message without and with an attachment; more than one
    /// where the order of a HashMap decides which.
    messages: Box<dyn Fn(bool) -> Vec<String> + 'a>,
}

/// Every error job creation returns has the form `specs/model/job-creation.md`,
/// "Error order", gives it: a check failure is one `ModelValidation` for
/// `JobTemplate` without an attachment, with paths relative to the Job
/// Template, and for `Submission` with one, every path starting with its
/// document (a Step's own host requirements that break one or two rules once
/// resolved, here); a caller limit's is a `ModelValidation` for
/// `Template` with no path; and every other abort is its check's own error,
/// which is not `ModelValidation`. Each site is tried without and with an
/// attachment where both apply, and without one `create_job` gives the same
/// error. The internal invariants the spec lists (check symbol-table seeds,
/// `Step.Name`, a Step without a script) have no input that reaches them.
#[test]
fn every_error_has_the_documented_form() {
    use openjd_model::ModelError;
    let a = env("name: A");
    let docs = |with: bool| if with { vec![a.as_str()] } else { Vec::new() };
    // A submission of `jt_src` with the Job Parameter values `params` as
    // given, under the Job Template's context.
    let plain = move |jt_src: String, with: bool, params| -> Created {
        let s = with_values(&jt_src, &docs(with), params);
        let ctx = template_ctx(&s.jt);
        Some((s, ctx))
    };
    // A submission of `jt_src` with `params` preprocessed, likewise.
    let preprocessed = move |jt_src: String, with: bool, params: &[(&str, &str)]| -> Created {
        let s = attached(&jt_src, &docs(with), params);
        let ctx = template_ctx(&s.jt);
        Some((s, ctx))
    };
    let same = |m: &str| {
        let m = m.to_string();
        Box::new(move |_with: bool| vec![m.clone()]) as Box<dyn Fn(bool) -> Vec<String>>
    };
    // A Job Template with ENV_PARAMS, EXPR and FEATURE_BUNDLE_1 whose Step
    // `S` has `body`, and the Job Parameters G = "two", K = 3 and L = [a, b].
    let step = |body: &str| {
        jt_with(
            "ENV_PARAMS, EXPR, FEATURE_BUNDLE_1",
            &format!(
                "parameterDefinitions: [{{name: G, type: STRING, default: two}}, {{name: K, type: \
                 INT, default: 3}}, {{name: L, type: \"LIST[STRING]\", default: [a, b]}}]\n\
                 steps:\n- name: S\n{body}  script: {{actions: {{onRun: {{command: x}}}}}}\n"
            ),
        )
    };
    // A Job Template named `name`, with the Job Parameters N (STRING) and Z (INT).
    let named = |name: &str| {
        jt_with(
            "ENV_PARAMS, EXPR",
            &format!(
                "parameterDefinitions: [{{name: N, type: STRING, default: x}}, {{name: Z, type: \
                 INT, default: 0}}]\n{STEP}"
            ),
        )
        .replace("name: J\n", &format!("name: \"{name}\"\n"))
    };
    let long_name = "n".repeat(200);
    let rows: Vec<(&str, Site)> = vec![
        (
            "a label that cannot name its document",
            Site {
                submission: Box::new(move |with| {
                    with.then(|| {
                        let s = attached(&[HEAD, STEP].concat(), &[&env("name: A")], &[])
                            .labelled(&[Some("")]);
                        let ctx = template_ctx(&s.jt);
                        (s, ctx)
                    })
                }),
                variant: "DecodeValidation",
                messages: same(
                    "Validation error: The label of attached Environment Template 0 is empty.",
                ),
            },
        ),
        (
            "a context that does not enable the template's extensions",
            Site {
                submission: Box::new(move |with| {
                    let (s, _) = preprocessed([HEAD, STEP].concat(), with, &[])?;
                    let mut exts = openjd_model::Extensions::new();
                    exts.insert(openjd_model::ModelExtension::Expr);
                    let ctx = openjd_model::ValidationContext::with_extensions(
                        openjd_model::SpecificationRevision::V2023_09,
                        exts,
                    );
                    Some((s, ctx))
                }),
                variant: "Compatibility",
                messages: Box::new(|_| {
                    vec![
                        "Compatibility error: create_job requires a context enabling every \
                          extension the template declares: missing ENV_PARAMS. An application \
                          that does not support an extension should reject the template at \
                          decode via its supported-extensions list."
                            .to_string(),
                    ]
                }),
            },
        ),
        (
            "a Job Parameter two documents define with different types",
            Site {
                submission: Box::new(move |with| {
                    with.then(|| {
                        let n_int =
                            jt_step("parameterDefinitions: [{name: N, type: INT, default: 7}]\n");
                        let n_string = et_head(
                            "parameterDefinitions: [{name: N, type: STRING, default: x}]\n\
                             environment: {name: A, variables: {V: v}}\n",
                        );
                        let s = with_values(&n_int, &[&n_string], int_values(&[("N", 7)]));
                        let ctx = template_ctx(&s.jt);
                        (s, ctx)
                    })
                }),
                variant: "Compatibility",
                messages: same(
                    "Compatibility error: Parameter 'N' has conflicting types: 'STRING' in \
                     EnvironmentTemplate[0] and 'INT' in JobTemplate",
                ),
            },
        ),
        (
            "a value that breaks its definition's constraints",
            Site {
                submission: Box::new(move |with| {
                    plain(
                        jt_step(
                            "parameterDefinitions: [{name: N, type: INT, minValue: 5, default: 7}]\n",
                        ),
                        with,
                        int_values(&[("N", 1)]),
                    )
                }),
                variant: "DecodeValidation",
                messages: same("Validation error: Parameter 'N': value 1 is less than minimum 5"),
            },
        ),
        (
            "values whose names cannot all be bound",
            Site {
                submission: Box::new(move |with| {
                    plain(
                        [HEAD, STEP].concat(),
                        with,
                        int_values(&[("X", 1), ("X.Y", 2)]),
                    )
                }),
                variant: "Expression",
                messages: Box::new(|_| {
                    vec![
                        "Expression error: Cannot set 'Param.X.Y': 'X' is not a table".to_string(),
                        "Expression error: Cannot set 'Param.X': 'X' is not a table".to_string(),
                    ]
                }),
            },
        ),
        (
            "a Job name that fails to resolve",
            Site {
                submission: Box::new(move |with| {
                    preprocessed(named("{{ 1 // Param.Z }}"), with, &[])
                }),
                variant: "FormatStringError",
                messages: same(
                    "Format string error: Failed to resolve job name: Division by zero\n  1 // \
                     Param.Z\n  ~~^~~~~~~~~~",
                ),
            },
        ),
        (
            "a Job name that resolves empty",
            Site {
                submission: Box::new(move |with| {
                    preprocessed(named("{{Param.N}}"), with, &[("N", "")])
                }),
                variant: "DecodeValidation",
                messages: same("Validation error: Job name must not resolve to an empty string"),
            },
        ),
        (
            "a Job name that resolves too long",
            Site {
                submission: Box::new({
                    let long_name = long_name.clone();
                    move |with| preprocessed(named("{{Param.N}}"), with, &[("N", &long_name)])
                }),
                variant: "DecodeValidation",
                messages: same(
                    "Validation error: Job name exceeds maximum length of 128 characters (got 200)",
                ),
            },
        ),
        (
            "a Job name that resolves with a control character",
            Site {
                submission: Box::new(move |with| {
                    preprocessed(named("{{Param.N}}"), with, &[("N", "a\u{7}b")])
                }),
                variant: "DecodeValidation",
                messages: same("Validation error: Job name must not contain control characters"),
            },
        ),
        (
            "a Step's own host requirement that fails to resolve",
            Site {
                submission: Box::new(move |with| {
                    preprocessed(
                        step(
                            "  hostRequirements: {amounts: [{name: amount.worker.gpu, min: \
                             \"{{Param.G}}\"}]}\n",
                        ),
                        with,
                        &[],
                    )
                }),
                variant: "FormatStringError",
                messages: same(
                    "Format string error: hostRequirements amount min: Cannot coerce string to \
                     float?\n  Param.G\n  ~~~~~~^",
                ),
            },
        ),
        (
            "a Step's own host requirement that resolves to no number",
            Site {
                submission: Box::new(move |with| {
                    preprocessed(
                        step(
                            "  hostRequirements: {amounts: [{name: amount.worker.gpu, min: \
                             \"a{{Param.G}}\"}]}\n",
                        ),
                        with,
                        &[],
                    )
                }),
                variant: "Expression",
                messages: same(
                    "Expression error: hostRequirements amount min: 'atwo' is not a valid number",
                ),
            },
        ),
        (
            "a Step's own host requirement that resolves to too many values",
            Site {
                submission: Box::new(move |with| {
                    preprocessed(
                        step(
                            "  hostRequirements: {attributes: [{name: attr.worker.os.family, \
                             allOf: \"{{Param.L}}\"}]}\n",
                        ),
                        with,
                        &[],
                    )
                }),
                variant: "DecodeValidation",
                messages: same(
                    "Validation error: steps[0] -> hostRequirements -> attributes[0] -> allOf: \
                     single-valued attribute cannot have more than 1 element after resolution",
                ),
            },
        ),
        (
            "a Step's own host requirements that break a rule once resolved",
            Site {
                submission: Box::new(move |with| {
                    preprocessed(
                        step(
                            "  hostRequirements: {amounts: [{name: amount.worker.gpu, min: \
                             \"{{Param.K}}\", max: 1}]}\n",
                        ),
                        with,
                        &[],
                    )
                }),
                variant: "ModelValidation",
                messages: Box::new(|with| {
                    let (model, doc) = if with {
                        ("Submission", "JobTemplate -> ")
                    } else {
                        ("JobTemplate", "")
                    };
                    vec![format!(
                        "Model validation error: 1 validation error for {model}\n{doc}steps[0] \
                         -> hostRequirements -> amounts[0]:\n\tmin (3) > max (1)."
                    )]
                }),
            },
        ),
        (
            "a Step's own host requirements that break two rules once resolved",
            Site {
                submission: Box::new(move |with| {
                    preprocessed(
                        step(
                            "  hostRequirements: {amounts: [{name: amount.worker.gpu, min: \
                             \"{{Param.K}}\", max: \"{{Param.K}}\"}]}\n",
                        ),
                        with,
                        &[("K", "-1")],
                    )
                }),
                variant: "ModelValidation",
                messages: Box::new(|with| {
                    let (model, doc) = if with {
                        ("Submission", "JobTemplate -> ")
                    } else {
                        ("JobTemplate", "")
                    };
                    vec![format!(
                        "Model validation error: 2 validation errors for {model}\n{doc}steps[0] \
                         -> hostRequirements -> amounts[0] -> min:\n\tmust be non-negative.\n\
                         {doc}steps[0] -> hostRequirements -> amounts[0] -> max:\n\tmust be \
                         positive."
                    )]
                }),
            },
        ),
        (
            "a Step's parameter space that resolves to no integer",
            Site {
                submission: Box::new(move |with| {
                    preprocessed(
                        step(
                            "  parameterSpace:\n    taskParameterDefinitions:\n    - {name: A, \
                             type: INT, range: \"{{Param.G}}\"}\n",
                        ),
                        with,
                        &[],
                    )
                }),
                variant: "Expression",
                messages: same("Expression error: Expected integer in 'two'"),
            },
        ),
        (
            "a Step's parameter space whose association lengths differ",
            Site {
                submission: Box::new(move |with| {
                    preprocessed(
                        step(
                            "  parameterSpace:\n    taskParameterDefinitions:\n    - {name: A, \
                             type: INT, range: \"1-{{Param.K}}\"}\n    - {name: B, type: INT, \
                             range: [1, 2]}\n    combination: \"(A, B)\"\n",
                        ),
                        with,
                        &[],
                    )
                }),
                variant: "DecodeValidation",
                messages: same(
                    "Validation error: Associative combination: all members must have the same \
                     number of values, got 3 and 2",
                ),
            },
        ),
        (
            "a caller limit",
            Site {
                submission: Box::new(move |with| {
                    let (s, ctx) = preprocessed(
                        step(
                            "  parameterSpace:\n    taskParameterDefinitions:\n    - {name: A, \
                             type: INT, range: \"1-{{Param.K}}\"}\n",
                        ),
                        with,
                        &[],
                    )?;
                    let ctx = ctx.with_caller_limits(CallerLimits {
                        max_task_count: Some(2),
                        ..Default::default()
                    });
                    Some((s, ctx))
                }),
                variant: "ModelValidation",
                messages: same(
                    "Model validation error: 1 validation error for Template\nTemplate: Total \
                     task count (3) exceeds caller limit of 2.",
                ),
            },
        ),
    ];
    table(&rows, |site| {
        let mut tried = 0;
        for with in [false, true] {
            let Some((s, ctx)) = (site.submission)(with) else {
                continue;
            };
            tried += 1;
            let e = s
                .create_with(&ctx)
                .expect_err("expected job creation to fail");
            assert_eq!(variant(&e), site.variant, "with an attachment: {with}");
            let expected = (site.messages)(with);
            assert!(
                expected.contains(&e.to_string()),
                "with an attachment: {with}: {e}\nexpected one of {expected:#?}"
            );
            if let ModelError::ModelValidation(errors) = &e {
                // A caller limit's error has no path; every other one's
                // starts with its document when one is attached.
                let first: Vec<_> = errors.errors.iter().map(|err| err.path.first()).collect();
                let job_template = openjd_model::PathElement::Field("JobTemplate".to_string());
                if first.iter().all(Option::is_none) {
                    assert!(e.to_string().contains(" for Template\n"), "{e}");
                } else {
                    assert!(
                        first.iter().all(|p| (*p == Some(&job_template)) == with),
                        "{e}"
                    );
                }
            }
            if !with {
                let base = openjd_model::create_job(&s.jt, &[], &s.params, &ctx)
                    .expect_err("expected create_job to fail");
                assert_eq!(base.to_string(), e.to_string(), "create_job");
            }
        }
        assert!(tried > 0);
    });
}

/// Two aborts of one submission at once: the earlier in
/// `specs/model/job-creation.md`, "Error order", wins. That order is the
/// label, the context, conflicting parameter definitions, a parameter
/// constraint, binding the values' names, then the Job name. Each row also
/// creates the submission without the earlier abort, to show the later one
/// is there.
#[test]
fn of_two_aborts_the_earlier_in_the_documented_order_wins() {
    // A context with every extension `HEAD` lists but ENV_PARAMS.
    let without_env_params = || {
        let mut exts = openjd_model::Extensions::new();
        exts.insert(openjd_model::ModelExtension::Expr);
        openjd_model::ValidationContext::with_extensions(
            openjd_model::SpecificationRevision::V2023_09,
            exts,
        )
        .with_caller_limits(CallerLimits::default())
    };
    let missing_env_params = "Compatibility error: create_job \
                              requires a context enabling every extension the template \
                              declares: missing ENV_PARAMS. An \
                              application that does not support an extension should reject \
                              the template at decode via its supported-extensions list.";
    let a = env("name: A");
    let docs = |with: bool| if with { vec![a.as_str()] } else { Vec::new() };
    // `N` as an INT of at least 5, defined by the Job Template.
    let n_at_least_5 =
        jt_step("parameterDefinitions: [{name: N, type: INT, minValue: 5, default: 7}]\n");
    // An Environment Template defining `N` as a STRING.
    let n_string = et_head(
        "parameterDefinitions: [{name: N, type: STRING, default: x}]\n\
         environment: {name: A, variables: {V: v}}\n",
    );
    // A Job Template named `{{ 1 // Param.Z }}`, which fails for Z = 0.
    let divided_name = jt_with(
        "ENV_PARAMS, EXPR",
        &format!("parameterDefinitions: [{{name: Z, type: INT, default: 1}}]\n{STEP}"),
    )
    .replace("name: J\n", "name: \"{{ 1 // Param.Z }}\"\n");
    let unbindable = [
        "Expression error: Cannot set 'Param.X.Y': 'X' is not a table".to_string(),
        "Expression error: Cannot set 'Param.X': 'X' is not a table".to_string(),
    ];
    let ctx_of = |s: crate::env_params_common::Attached| -> Created {
        let ctx = template_ctx(&s.jt);
        Some((s, ctx))
    };
    struct Pair<'a> {
        /// The submission with both aborts, without and with an
        /// attachment; `None` where the pair needs an attachment.
        both: Box<dyn Fn(bool) -> Created + 'a>,
        /// The same submission without the earlier abort.
        later_only: Box<dyn Fn(bool) -> Created + 'a>,
        /// The earlier abort's message (one of these).
        earlier: Vec<String>,
        /// The later abort's message (one of these).
        later: Vec<String>,
    }
    let rows: Vec<(&str, Pair)> = vec![
        (
            "a label that cannot name its document, then the context",
            Pair {
                both: Box::new(|with| {
                    with.then(|| {
                        let s = attached(&[HEAD, STEP].concat(), &[&a], &[]).labelled(&[Some("")]);
                        (s, without_env_params())
                    })
                }),
                later_only: Box::new(|with| {
                    with.then(|| {
                        (
                            attached(&[HEAD, STEP].concat(), &[&a], &[]),
                            without_env_params(),
                        )
                    })
                }),
                earlier: vec![
                    "Validation error: The label of attached Environment Template 0 is empty."
                        .to_string(),
                ],
                later: vec![missing_env_params.to_string()],
            },
        ),
        (
            "the context, then conflicting parameter definitions",
            Pair {
                both: Box::new(|with| {
                    with.then(|| {
                        let s = with_values(&n_at_least_5, &[&n_string], int_values(&[("N", 7)]));
                        (s, without_env_params())
                    })
                }),
                later_only: Box::new(|with| {
                    with.then(|| with_values(&n_at_least_5, &[&n_string], int_values(&[("N", 7)])))
                        .and_then(ctx_of)
                }),
                earlier: vec![missing_env_params.to_string()],
                later: vec![
                    "Compatibility error: Parameter 'N' has conflicting types: 'STRING' in \
                     EnvironmentTemplate[0] and 'INT' in JobTemplate"
                        .to_string(),
                ],
            },
        ),
        (
            "conflicting parameter definitions, then a parameter constraint",
            Pair {
                both: Box::new(|with| {
                    with.then(|| with_values(&n_at_least_5, &[&n_string], int_values(&[("N", 1)])))
                        .and_then(ctx_of)
                }),
                later_only: Box::new(|with| {
                    with.then(|| with_values(&n_at_least_5, &[&a], int_values(&[("N", 1)])))
                        .and_then(ctx_of)
                }),
                earlier: vec![
                    "Compatibility error: Parameter 'N' has conflicting types: 'STRING' in \
                     EnvironmentTemplate[0] and 'INT' in JobTemplate"
                        .to_string(),
                ],
                later: vec![
                    "Validation error: Parameter 'N': value 1 is less than minimum 5".to_string(),
                ],
            },
        ),
        (
            "a parameter constraint, then values whose names cannot all be bound",
            Pair {
                both: Box::new(|with| {
                    ctx_of(with_values(
                        &n_at_least_5,
                        &docs(with),
                        int_values(&[("N", 1), ("X", 1), ("X.Y", 2)]),
                    ))
                }),
                later_only: Box::new(|with| {
                    ctx_of(with_values(
                        &n_at_least_5,
                        &docs(with),
                        int_values(&[("N", 7), ("X", 1), ("X.Y", 2)]),
                    ))
                }),
                earlier: vec![
                    "Validation error: Parameter 'N': value 1 is less than minimum 5".to_string(),
                ],
                later: unbindable.to_vec(),
            },
        ),
        (
            "values whose names cannot all be bound, then a Job name that fails to resolve",
            Pair {
                both: Box::new(|with| {
                    ctx_of(with_values(
                        &divided_name,
                        &docs(with),
                        int_values(&[("Z", 0), ("X", 1), ("X.Y", 2)]),
                    ))
                }),
                later_only: Box::new(|with| {
                    ctx_of(with_values(
                        &divided_name,
                        &docs(with),
                        int_values(&[("Z", 0)]),
                    ))
                }),
                earlier: unbindable.to_vec(),
                later: vec![
                    "Format string error: Failed to resolve job name: Division by zero\n  1 // \
                     Param.Z\n  ~~^~~~~~~~~~"
                        .to_string(),
                ],
            },
        ),
    ];
    table(&rows, |pair| {
        let mut tried = 0;
        for with in [false, true] {
            let (Some((both, both_ctx)), Some((later, later_ctx))) =
                ((pair.both)(with), (pair.later_only)(with))
            else {
                continue;
            };
            tried += 1;
            let e = both
                .create_with(&both_ctx)
                .expect_err("expected job creation to fail")
                .to_string();
            assert!(
                pair.earlier.contains(&e),
                "with an attachment: {with}: {e}\nexpected one of {:#?}",
                pair.earlier
            );
            let e = later
                .create_with(&later_ctx)
                .expect_err("expected job creation to fail")
                .to_string();
            assert!(
                pair.later.contains(&e),
                "without the earlier abort, with an attachment: {with}: {e}\nexpected one of {:#?}",
                pair.later
            );
        }
        assert!(tried > 0);
    });
}

/// A value for a parameter an attachment defines is checked against the
/// definitions of every document, merged (Template Schemas §1.2.1), as for
/// one the Job Template defines.
#[test]
fn a_value_is_checked_against_every_documents_definitions() {
    let at_least = |min: i64| {
        et_head(&format!(
            "parameterDefinitions: [{{name: N, type: INT, minValue: {min}, default: 7}}]\n\
             environment: {{name: A, variables: {{V: v}}}}\n"
        ))
    };
    let plain = [HEAD, STEP].concat();
    assert_eq!(
        abort(&with_values(
            &plain,
            &[&at_least(5)],
            int_values(&[("N", 1)])
        )),
        "Validation error: Parameter 'N': value 1 is less than minimum 5"
    );
    // The merged minimum is the larger.
    assert_eq!(
        abort(&with_values(
            &plain,
            &[&at_least(2), &at_least(6)],
            int_values(&[("N", 5)])
        )),
        "Validation error: Parameter 'N': value 5 is less than minimum 6"
    );
    assert!(
        with_values(&plain, &[&at_least(5)], int_values(&[("N", 5)]))
            .create()
            .is_ok()
    );
}

/// A conflict between documents names each attachment by its document, its
/// label or `EnvironmentTemplate[i]`, so two attachments whose Environments
/// share a name read apart, and job creation, `preprocess_job_parameters`
/// and `merge_job_parameter_definitions` name it alike: for a conflicting
/// type, `objectType` and `dataFlow`, without labels and with them.
#[test]
fn a_conflict_names_each_attachment_by_its_document() {
    let def = |d: &str| {
        et_head(&format!(
            "parameterDefinitions: [{{name: N, {d}}}]\nenvironment: {{name: A, variables: {{V: \
             v}}}}\n"
        ))
    };
    let plain = [HEAD, STEP].concat();
    let rows: Vec<(&str, (&str, &str, &str))> = vec![
        (
            "type",
            (
                "type: STRING",
                "type: INT",
                "Parameter 'N' has conflicting types: 'STRING' in {0} and 'INT' in {1}",
            ),
        ),
        (
            "objectType",
            (
                "type: PATH, objectType: FILE",
                "type: PATH, objectType: DIRECTORY",
                "Parameter 'N' has conflicting objectType: 'FILE' in {0} and 'DIRECTORY' in {1}",
            ),
        ),
        (
            "dataFlow",
            (
                "type: PATH, dataFlow: IN",
                "type: PATH, dataFlow: OUT",
                "Parameter 'N' has conflicting dataFlow: 'IN' in {0} and 'OUT' in {1}",
            ),
        ),
    ];
    table(&rows, |(first, second, message)| {
        for (labels, names) in [
            (
                [None, None],
                ["EnvironmentTemplate[0]", "EnvironmentTemplate[1]"],
            ),
            ([Some("a.yaml"), Some("b.yaml")], ["a.yaml", "b.yaml"]),
        ] {
            let s = with_values(&plain, &[&def(first), &def(second)], int_values(&[]))
                .labelled(&labels);
            let expected = format!(
                "Compatibility error: {}",
                message.replace("{0}", names[0]).replace("{1}", names[1])
            );
            assert_eq!(abort(&s), expected, "job creation");
            assert_eq!(
                s.preprocess(&[("N", "x")]).unwrap_err().to_string(),
                expected,
                "preprocess_job_parameters"
            );
            assert_eq!(
                s.merge().unwrap_err().to_string(),
                expected,
                "merge_job_parameter_definitions"
            );
        }
    });
}

/// A merged definition's `source` names the document that last defined it
/// as a conflict does: `JobTemplate`, or the attachment's label or
/// `EnvironmentTemplate[i]`.
#[test]
fn a_merged_definitions_source_is_its_document() {
    let def = |name: &str| {
        et_head(&format!(
            "parameterDefinitions: [{{name: {name}, type: INT, default: 1}}]\nenvironment: \
             {{name: E{name}, variables: {{V: v}}}}\n"
        ))
    };
    let jt_src = jt_step("parameterDefinitions: [{name: Q, type: INT, default: 3}]\n");
    let sources = |labels: &[Option<&str>]| {
        let merged = with_values(&jt_src, &[&def("P"), &def("R")], int_values(&[]))
            .labelled(labels)
            .merge()
            .unwrap();
        merged
            .iter()
            .map(|m| (m.name.clone(), m.source.clone()))
            .collect::<Vec<_>>()
    };
    let pairs = |p: &str, r: &str| {
        vec![
            ("P".to_string(), p.to_string()),
            ("R".to_string(), r.to_string()),
            ("Q".to_string(), "JobTemplate".to_string()),
        ]
    };
    assert_eq!(
        sources(&[None, None]),
        pairs("EnvironmentTemplate[0]", "EnvironmentTemplate[1]")
    );
    assert_eq!(
        sources(&[Some("p.yaml"), None]),
        pairs("p.yaml", "EnvironmentTemplate[1]")
    );
}

/// A parameter several documents define has the last of them as its
/// `source`, and a conflict names the last document that defined it before
/// the one that conflicts.
#[test]
fn a_merged_definitions_source_is_the_last_document_to_define_it() {
    let def = |ty: &str, env: &str| {
        et_head(&format!(
            "parameterDefinitions: [{{name: P, type: {ty}}}, {{name: Q, type: INT, default: \
             1}}]\nenvironment: {{name: {env}, variables: {{V: v}}}}\n"
        ))
    };
    let jt_src = jt_step("parameterDefinitions: [{name: Q, type: INT, default: 3}]\n");
    let labels = [Some("a.yaml"), Some("a2.yaml"), Some("b.yaml")];
    let merged = with_values(
        &jt_src,
        &[&def("INT", "A"), &def("INT", "A2")],
        int_values(&[]),
    )
    .labelled(&labels[..2])
    .merge()
    .unwrap();
    let sources: Vec<_> = merged
        .iter()
        .map(|m| (m.name.as_str(), m.source.as_str()))
        .collect();
    assert_eq!(sources, [("P", "a2.yaml"), ("Q", "JobTemplate")]);
    let s = with_values(
        &jt_src,
        &[&def("INT", "A"), &def("INT", "A2"), &def("STRING", "B")],
        int_values(&[]),
    )
    .labelled(&labels);
    let expected = "Compatibility error: Parameter 'P' has conflicting types: 'INT' in a2.yaml \
                    and 'STRING' in b.yaml";
    assert_eq!(abort(&s), expected, "job creation");
    assert_eq!(
        s.preprocess(&[("P", "1")]).unwrap_err().to_string(),
        expected,
        "preprocess_job_parameters"
    );
    assert_eq!(
        s.merge().unwrap_err().to_string(),
        expected,
        "merge_job_parameter_definitions"
    );
}

/// `Job.parameters` lists the Job Template's parameters in definition
/// order, then those only an attachment defines, in byte-wise name order,
/// whatever order the attachment defines them in.
#[test]
fn job_parameters_list_the_job_templates_first() {
    let za = et_head(
        "parameterDefinitions: [{name: Z, type: INT, default: 1}, {name: A, type: INT, default: \
         2}]\nenvironment: {name: E, variables: {V: v}}\n",
    );
    let jt_src = jt_step("parameterDefinitions: [{name: Q, type: INT, default: 3}]\n");
    let job = create_attached_ok(&jt_src, &[&za], &[]);
    assert_eq!(job.parameters.keys().collect::<Vec<_>>(), ["Q", "A", "Z"]);
}

// ---------------------------------------------------------------------
// Labels
// ---------------------------------------------------------------------

/// An attachment's label is checked before anything else: it names its
/// document in every path, status row and message, so it is capped,
/// non-empty, made of printable characters (`openjd_expr::is_printable`)
/// with spaces only between others, free of `->` where it could read as a
/// path separator, and names one document only.
#[test]
fn an_attachments_label_is_checked_first() {
    let cap = AttachedEnvironmentTemplate::MAX_LABEL_LEN;
    assert_eq!(cap, 1024);
    let longest = "l".repeat(cap);
    let too_long = "l".repeat(cap + 1);
    // `é` is two bytes in UTF-8, so these are 1,024 and 1,025 bytes long.
    let longest_multibyte = format!("{}é", "a".repeat(cap - 2));
    let too_long_multibyte = format!("{}é", "a".repeat(cap - 1));
    // U+200B is three bytes, so this is 1,025 bytes long.
    let too_long_non_printable = format!("\u{200b}{}", "l".repeat(cap - 2));
    let label = |i: usize, reason: &str| {
        format!("Validation error: The label of attached Environment Template {i} {reason}.")
    };
    let character =
        |kind: &str, code: &str| Some(label(0, &format!("contains the {kind} character U+{code}")));
    let path_separator = Some(label(
        0,
        "starts or ends with '->', which separates the elements of an error path",
    ));
    let space = Some(label(0, "starts or ends with a space"));
    // The labels, and the message, if they are rejected.
    type Row<'a> = (Vec<Option<&'a str>>, Option<String>);
    let rows: Vec<(&str, Row)> = vec![
        ("the cap", (vec![Some(&*longest), None], None)),
        (
            "over the cap",
            (
                vec![None, Some(&*too_long)],
                Some(label(
                    1,
                    "is 1025 bytes long, more than the limit of 1024 bytes",
                )),
            ),
        ),
        (
            "the cap in bytes, with a multi-byte character",
            (vec![Some(&*longest_multibyte)], None),
        ),
        (
            "over the cap in bytes, with a multi-byte character",
            (
                vec![Some(&*too_long_multibyte)],
                Some(label(
                    0,
                    "is 1025 bytes long, more than the limit of 1024 bytes",
                )),
            ),
        ),
        ("empty", (vec![Some("")], Some(label(0, "is empty")))),
        (
            "a control character",
            (vec![Some("a\nb")], character("control", "000A")),
        ),
        (
            "a C1 control character",
            (vec![Some("a\u{85}b")], character("control", "0085")),
        ),
        (
            "a right-to-left override",
            (vec![Some("a\u{202e}b")], character("non-printable", "202E")),
        ),
        (
            "a zero-width space",
            (vec![Some("a\u{200b}b")], character("non-printable", "200B")),
        ),
        (
            "a line separator",
            (vec![Some("a\u{2028}b")], character("separator", "2028")),
        ),
        (
            "a no-break space",
            (vec![Some("a\u{a0}b")], character("separator", "00A0")),
        ),
        (
            "a private-use character",
            (vec![Some("a\u{e000}b")], character("non-printable", "E000")),
        ),
        (
            "an unassigned code point",
            (vec![Some("a\u{378}b")], character("non-printable", "0378")),
        ),
        (
            "a supplementary-plane private-use character",
            (
                vec![Some("a\u{f0000}b")],
                character("non-printable", "F0000"),
            ),
        ),
        (
            "the first of several, a format character before a separator",
            (
                vec![Some("a\u{200b}b\u{a0}c")],
                character("non-printable", "200B"),
            ),
        ),
        (
            "the first of several, a separator before a format character",
            (
                vec![Some("a\u{a0}b\u{200b}")],
                character("separator", "00A0"),
            ),
        ),
        (
            "a non-printable first character, a byte order mark",
            (vec![Some("\u{feff}a")], character("non-printable", "FEFF")),
        ),
        (
            "a non-printable last character",
            (vec![Some("a\u{1}")], character("control", "0001")),
        ),
        (
            "over the cap, with a non-printable character: the length first",
            (
                vec![Some(&*too_long_non_printable)],
                Some(label(
                    0,
                    "is 1025 bytes long, more than the limit of 1024 bytes",
                )),
            ),
        ),
        (
            "a printable look-alike filler",
            (vec![Some("a\u{3164}b")], None),
        ),
        ("a space between others", (vec![Some("my env.yaml")], None)),
        ("a leading space", (vec![Some(" a")], space.clone())),
        ("a trailing space", (vec![Some("a ")], space)),
        (
            "a path separator",
            (
                vec![Some("a -> environment")],
                Some(label(
                    0,
                    "contains ' -> ', which separates the elements of an error path",
                )),
            ),
        ),
        (
            "a leading '->'",
            (vec![Some("->a")], path_separator.clone()),
        ),
        ("a trailing '->'", (vec![Some("a->")], path_separator)),
        ("an inner '->'", (vec![Some("a->b")], None)),
        (
            "the Job Template's name",
            (
                vec![Some("JobTemplate")],
                Some(label(
                    0,
                    "is 'JobTemplate', the name of the Job Template in error paths",
                )),
            ),
        ),
        (
            "another attachment's label",
            (
                vec![Some("q.yaml"), Some("q.yaml")],
                Some(label(
                    1,
                    "is 'q.yaml', the label of attached Environment Template 0",
                )),
            ),
        ),
        (
            "a later unlabelled attachment's positional name",
            (
                vec![Some("EnvironmentTemplate[1]"), None],
                Some(label(
                    0,
                    "is 'EnvironmentTemplate[1]', the name of attached Environment Template 1 \
                     without a label",
                )),
            ),
        ),
        (
            "an earlier unlabelled attachment's positional name",
            (
                vec![None, Some("EnvironmentTemplate[0]")],
                Some(label(
                    1,
                    "is 'EnvironmentTemplate[0]', the name of attached Environment Template 0 \
                     without a label",
                )),
            ),
        ),
        (
            "a labelled attachment's positional name",
            (vec![Some("EnvironmentTemplate[1]"), Some("b.yaml")], None),
        ),
        (
            "its own positional name",
            (vec![Some("EnvironmentTemplate[0]"), None], None),
        ),
        (
            "no attachment's positional name",
            (vec![Some("EnvironmentTemplate[2]"), None], None),
        ),
        (
            "a positional name with a leading zero",
            (vec![Some("EnvironmentTemplate[01]"), None], None),
        ),
        (
            "a positional name with a sign",
            (vec![Some("EnvironmentTemplate[+1]"), None], None),
        ),
    ];
    let a = env("name: A");
    let b = env("name: B");
    let docs = [a.as_str(), b.as_str()];
    // `check_environment_templates`, `preprocess_job_parameters` and
    // `merge_job_parameter_definitions` check the labels with the same rule,
    // so each label fails the same way in all four.
    table(&rows, |(labels, expected)| {
        let s = attached(&[HEAD, STEP].concat(), &docs[..labels.len()], &[]).labelled(labels);
        match expected {
            None => {
                s.create_ok();
                s.preprocess(&[]).unwrap();
                s.merge().unwrap();
                openjd_model::check_environment_templates(
                    &s.jt,
                    &s.attachments(),
                    &template_ctx(&s.jt),
                )
                .unwrap();
            }
            Some(expected) => {
                assert_eq!(abort(&s), *expected, "job creation");
                assert_eq!(
                    s.preprocess(&[]).unwrap_err().to_string(),
                    *expected,
                    "preprocess_job_parameters"
                );
                assert_eq!(
                    s.merge().unwrap_err().to_string(),
                    *expected,
                    "merge_job_parameter_definitions"
                );
                assert_eq!(
                    openjd_model::check_environment_templates(
                        &s.jt,
                        &s.attachments(),
                        &template_ctx(&s.jt),
                    )
                    .unwrap_err()
                    .to_string(),
                    *expected,
                    "check_environment_templates"
                );
            }
        }
        // `is_valid_label` is the same rule without the other attachments:
        // it rejects a label exactly when job creation does for a reason
        // that is not another attachment's label or positional name.
        let depends_on_others = expected.as_deref().is_some_and(|e| {
            e.contains("the label of attached Environment Template")
                || e.contains("without a label")
        });
        let rejected_alone = expected.is_some() && !depends_on_others;
        assert_eq!(
            labels
                .iter()
                .flatten()
                .any(|l| !AttachedEnvironmentTemplate::is_valid_label(l)),
            rejected_alone,
            "{labels:?}"
        );
    });
    // Before the context is checked.
    let s = attached(&[HEAD, STEP].concat(), &[&a], &[]).labelled(&[Some("")]);
    let ctx = openjd_model::ValidationContext::with_extensions(
        openjd_model::SpecificationRevision::V2023_09,
        openjd_model::Extensions::new(),
    );
    assert_eq!(
        s.create_with(&ctx).unwrap_err().to_string(),
        label(0, "is empty")
    );
    // Before `preprocess_job_parameters` checks the template directory, and
    // before `merge_job_parameter_definitions`, `check_environment_templates`
    // and it check a conflict.
    let n = |ty: &str| {
        et_head(&format!("parameterDefinitions: [{{name: N, type: {ty}}}]\nenvironment: {{name: A, variables: {{V: v}}}}\n"))
    };
    let conflicting = with_values(
        &[HEAD, STEP].concat(),
        &[&n("STRING"), &n("INT")],
        int_values(&[]),
    )
    .labelled(&[Some(""), None]);
    let attachments = conflicting.attachments();
    let opts = openjd_model::PathParameterOptions::new("relative", "/work");
    assert_eq!(
        openjd_model::preprocess_job_parameters(
            &conflicting.jt,
            &openjd_model::JobParameterInputValues::new(),
            &attachments,
            &opts,
        )
        .unwrap_err()
        .to_string(),
        label(0, "is empty")
    );
    assert_eq!(
        conflicting.merge().unwrap_err().to_string(),
        label(0, "is empty")
    );
    assert_eq!(
        openjd_model::check_environment_templates(
            &conflicting.jt,
            &attachments,
            &template_ctx(&conflicting.jt),
        )
        .unwrap_err()
        .to_string(),
        label(0, "is empty")
    );
}

// ---------------------------------------------------------------------
// Unreachable attachments
// ---------------------------------------------------------------------

/// The error of an unreachable attachment `doc` whose Environment `name`
/// is unreachable because `why`, and applies to the Steps because
/// `applies`.
fn unreachable(doc: &str, name: &str, why: &str, applies: &str) -> String {
    format!(
        "{doc} -> environment -> envParameterDefinitions:\n\tEnvironment '{name}' {why}, and it \
         has parameters without a default that no Step can supply: P. {applies}, and the \
         submission is rejected (§3.2.1)."
    )
}

/// Why an attachment named like a Job Environment is unreachable.
const ITEM_4: &str = "has the same name as a jobEnvironments entry of the Job Template, so no \
                      'environment:' dependency can reach it (Template Schemas §3.2.1 item 4)";

/// How an undeclinable `BY_DEFAULT` attachment with an `enableIf` or a
/// group applies.
const APPLIES_WHATEVER: &str = "Its activation is BY_DEFAULT, so it applies to every Step \
                                whatever its enableIf and exclusiveGroup (§3.2 constraint 7)";

/// Why each of two attachments of one name is unreachable.
const ITEM_3: &str = "is defined by 2 attached Environment Templates (EnvironmentTemplate[0], \
                      EnvironmentTemplate[1]), so no enabled 'environment:' dependency can \
                      reach it (Template Schemas §3.2.1 item 3)";

/// How a declinable `BY_DEFAULT` attachment with an `enableIf` or a group
/// applies.
const APPLIES_UNLESS_DECLINED: &str = "Its activation is BY_DEFAULT, so it applies to every Step \
     that does not decline it with a disabled entry, whatever its enableIf and exclusiveGroup \
     (§3.2 constraint 7), and at least one Step does not decline it";

/// An attachment superseded for every Step still applies to them (§3.2
/// constraint 7), so an unreachable one is reported.
#[test]
fn an_unreachable_superseded_attachment_is_reported() {
    let g1 = env("name: G1, exclusiveGroup: g");
    let own = env("name: Own, exclusiveGroup: g, envParameterDefinitions: [{name: P, type: INT}]");
    let jt = jt_step("jobEnvironments:\n- {name: Own, variables: {V: v}}\n");
    create_attached_err(
        &jt,
        &[&g1, &own],
        &[],
        &[&unreachable(
            "EnvironmentTemplate[1]",
            "Own",
            ITEM_4,
            APPLIES_WHATEVER,
        )],
    );
}

/// The unreachable messages say an attachment applies whatever its
/// `enableIf` when it has only an `enableIf`, and whatever its group when
/// it has only a group.
#[test]
fn an_unreachable_attachment_applies_whatever_its_enable_if_or_group() {
    let required = |extra: &str| {
        env(&format!(
            "name: X, envParameterDefinitions: [{{name: P, type: INT}}], {extra}"
        ))
    };
    let named_like_job = jt_step("jobEnvironments:\n- {name: X, variables: {V: v}}\n");
    let plain = [HEAD, STEP].concat();
    for extra in ["enableIf: \"Job.Name == 'J'\"", "exclusiveGroup: g"] {
        create_attached_err(
            &named_like_job,
            &[&required(extra)],
            &[],
            &[&unreachable(
                "EnvironmentTemplate[0]",
                "X",
                ITEM_4,
                APPLIES_WHATEVER,
            )],
        );
        let x = required(extra);
        create_attached_err(
            &plain,
            &[&x, &x],
            &[],
            &[
                &unreachable(
                    "EnvironmentTemplate[0]",
                    "X",
                    ITEM_3,
                    APPLIES_UNLESS_DECLINED,
                ),
                &unreachable(
                    "EnvironmentTemplate[1]",
                    "X",
                    ITEM_3,
                    APPLIES_UNLESS_DECLINED,
                ),
            ],
        );
    }
}

/// A Job Template that does not list `ENV_PARAMS` has no `environment:`
/// entries (Template Schemas §3.2 item 3), so no Step can supply an
/// attachment's parameters: each attachment that applies with parameters
/// without a default is one error, at the attachment, whatever its name.
#[test]
fn an_attachment_to_a_job_template_without_env_params_is_unreachable() {
    let why = "is attached to a Job Template that does not list ENV_PARAMS, so no \
               'environment:' dependency can reach it (Template Schemas §3.2 item 3)";
    let two_steps = [
        PLAIN_HEAD,
        "steps:\n- name: A\n  script: {actions: {onRun: {command: x}}}\n- name: B\n  script: \
         {actions: {onRun: {command: x}}}\n",
    ]
    .concat();
    let by_default = "Its activation is BY_DEFAULT, so every Session enters it";
    create_attached_err(
        &two_steps,
        &[&required_env("X")],
        &[],
        &[&unreachable("EnvironmentTemplate[0]", "X", why, by_default)],
    );
    // Named like a Job Environment, or like another attachment, too.
    let named_like_job = [
        PLAIN_HEAD,
        "jobEnvironments:\n- {name: X, variables: {V: v}}\n",
        STEP,
    ]
    .concat();
    create_attached_err(
        &named_like_job,
        &[&required_env("X")],
        &[],
        &[&unreachable("EnvironmentTemplate[0]", "X", why, by_default)],
    );
    create_attached_err(
        &two_steps,
        &[&required_env("X"), &required_env("X")],
        &[],
        &[
            &unreachable("EnvironmentTemplate[0]", "X", why, by_default),
            &unreachable("EnvironmentTemplate[1]", "X", why, by_default),
        ],
    );
    // An ON_REQUEST one applies to no Step.
    let on_request = ext_attachment("ON_REQUEST");
    create_attached_ok(&two_steps, &[&on_request], &[]);
}

// ---------------------------------------------------------------------
// A Job Template without ENV_PARAMS, an attachment that lists it
// ---------------------------------------------------------------------

/// The Step's statuses as JSON, for an exact comparison.
fn statuses_json(job: &Job, step: usize) -> serde_json::Value {
    serde_json::to_value(&job.steps[step].environment_statuses).unwrap()
}

/// The statuses of a Step that considers only attachment 0's `E`, `status`.
fn attached_e(status: &str) -> serde_json::Value {
    serde_json::json!({"environments": [{"document": {"kind": "EnvironmentTemplate", "index": 0},
        "environment": "E", "scope": "ATTACHED", "status": status}]})
}

// Each rule that depends on ENV_PARAMS is read per declaring document
// (`specs/model/job-creation.md`, "Environments and their values"), so an
// attachment that lists it keeps its own fields under a Job Template that
// does not.

/// The reverse: an attachment from a template that does not list
/// ENV_PARAMS, with an `activation: BY_DEFAULT` and an `exclusiveGroup` set
/// in code (template validation rejects both), behaves as ALWAYS with no
/// group under a Job Template that lists it (§4 item 4), so its row is
/// entered and records no group.
#[test]
fn a_plain_attachments_exclusive_group_set_in_code_is_not_recorded() {
    let mut plain = env_ok(
        "specificationVersion: environment-2023-09\nenvironment: {name: E, variables: {V: x}}\n",
    );
    plain.environment.activation = Some(openjd_model::template::EnvironmentActivation::ByDefault);
    plain.environment.exclusive_group = Some("g".to_string());
    let job =
        crate::env_params_common::Attached::of(job_ok(&jt_step("")), vec![plain], &[]).create_ok();
    assert_eq!(statuses_json(&job, 0), attached_e("ENTERED"));
}

/// Step 8: the attachment's `min: 1` combines with the Step's own `max: 4`.
#[test]
fn a_plain_job_templates_step_combines_an_attachments_host_requirements() {
    let jt = [
        PLAIN_HEAD,
        "steps:\n- name: S\n  hostRequirements: {amounts: [{name: amount.worker.gpu, max: 4}]}\n  \
         script: {actions: {onRun: {command: x}}}\n",
    ]
    .concat();
    let gpu = env("name: E, hostRequirements: {amounts: [{name: amount.worker.gpu, min: 1}]}");
    let job = create_attached_ok(&jt, &[&gpu], &[]);
    let gpu_1_to_4 = vec![crate::env_params_common::amount(
        "amount.worker.gpu",
        Some(1.0),
        Some(4.0),
    )];
    assert_eq!(
        job.steps[0].host_requirements,
        crate::env_params_common::reqs(gpu_1_to_4, vec![])
    );
    assert_eq!(statuses_json(&job, 0), attached_e("ENTERED"));
}

/// Step 6: the attachment's own `enableIf`, false here, is read.
#[test]
fn a_plain_job_templates_attachment_is_disabled_by_its_own_enable_if() {
    let off = env("name: E, activation: BY_DEFAULT, enableIf: \"Job.Name == 'x'\"");
    let job = create_attached_ok(&[PLAIN_HEAD, STEP].concat(), &[&off], &[]);
    assert_eq!(statuses_json(&job, 0), attached_e("DISABLED"));
    assert!(entered(&job, 0).is_empty());
}

/// Step 4: an ON_REQUEST attachment applies to no Step, so it has no row.
#[test]
fn a_plain_job_templates_on_request_attachment_applies_to_no_step() {
    let on_request = env("name: E, activation: ON_REQUEST");
    let job = create_attached_ok(&[PLAIN_HEAD, STEP].concat(), &[&on_request], &[]);
    assert_eq!(
        statuses_json(&job, 0),
        serde_json::json!({"environments": []})
    );
    assert!(entered(&job, 0).is_empty());
}

/// Steps 5 and 6 file the attachment's errors, for Submission: its required
/// parameter no entry can reach, and its failing `enableIf`.
#[test]
fn a_plain_job_templates_attachment_reports_its_own_errors() {
    let failing_env = env(
        "name: E, envParameterDefinitions: [{name: S, type: STRING, default: \
                           abc}, {name: P, type: STRING}], enableIf: \"int(Env.Param.S) > 0\"",
    );
    let why = "is attached to a Job Template that does not list ENV_PARAMS, so no 'environment:' \
               dependency can reach it (Template Schemas §3.2 item 3)";
    create_attached_err(
        &[PLAIN_HEAD, STEP].concat(),
        &[&failing_env],
        &[],
        &[
            &unreachable("EnvironmentTemplate[0]", "E", why, APPLIES_WHATEVER),
            &failing("EnvironmentTemplate[0] -> environment", "Step 'S'"),
        ],
    );
}

// ---------------------------------------------------------------------
// Step 8 with attachments
// ---------------------------------------------------------------------

/// A conflict between a Step's own host requirements and an attachment's
/// is reported at the Step, naming both sources.
#[test]
fn a_host_requirements_conflict_with_an_attachment_is_at_the_step() {
    let gpu = env("name: Gpu, hostRequirements: {amounts: [{name: amount.worker.gpu, min: 4}]}");
    let jt = jt(
        "steps:\n- name: S\n  hostRequirements: {amounts: [{name: amount.worker.gpu, max: 1}]}\n  \
         script: {actions: {onRun: {command: x}}}\n",
    );
    create_attached_err(
        &jt,
        &[&gpu],
        &[],
        &[&amount_conflict(
            "JobTemplate -> steps[0]",
            "S",
            "amount.worker.gpu",
            "EnvironmentTemplate[0] -> environment -> hostRequirements (Environment 'Gpu') \
             requires min 4, and JobTemplate -> steps[0] -> hostRequirements requires max 1",
        )],
    );
}

/// A Step that enters an attachment and a Step for which it is superseded,
/// with equal values, resolve its `hostRequirements` once: one error names
/// both Steps.
#[test]
fn equal_values_of_an_entered_and_a_superseded_attachment_resolve_once() {
    let w = env("name: W, activation: ON_REQUEST, exclusiveGroup: g");
    let x = "specificationVersion: environment-2023-09\nextensions: [ENV_PARAMS, EXPR, \
             FEATURE_BUNDLE_1]\nenvironment: {name: X, activation: ON_REQUEST, exclusiveGroup: \
             g, envParameterDefinitions: [{name: N, type: INT}], hostRequirements: {amounts: \
             [{name: amount.worker.gpu, min: \"{{ 1 // (Env.Param.N - 1) }}\"}]}, variables: \
             {V: x}}\n";
    let jt = jt(
        "steps:\n- name: A\n  dependencies: [{environment: X, parameters: {N: 1}}]\n  script: \
         {actions: {onRun: {command: x}}}\n- name: B\n  dependencies: [{environment: W}, \
         {environment: X, parameters: {N: 1}}]\n  script: {actions: {onRun: {command: x}}}\n",
    );
    create_attached_err(
        &jt,
        &[&w, x],
        &[],
        &[
            "EnvironmentTemplate[1] -> environment -> hostRequirements -> amounts[0] -> min:\n\t\
           Format string error: hostRequirements amount min: Division by zero. Resolved for Steps \
           'A' and 'B'.\n  1 // (Env.Param.N - 1)\n  ~~^~~~~~~~~~~~~~~~~~~~",
        ],
    );
}

// ---------------------------------------------------------------------
// Capped name lists in attachment messages
// ---------------------------------------------------------------------

/// The first `shown` of `names`, then ", and N more" for the rest: what a
/// capped list of `names` gives when only `shown` fit.
fn capped(names: &[String], shown: usize) -> String {
    format!(
        "{}, and {} more",
        names[..shown].join(", "),
        names.len() - shown
    )
}

/// The 50 parameter names `R00000000000000000000` to
/// `R00000000000000000049`, 21 bytes each, so 22 fit in a capped list.
fn fifty_names() -> Vec<String> {
    (0..50).map(|i| format!("R{i:020}")).collect()
}

/// An Environment named `name` that declares each of `names` as a STRING
/// without a default.
fn env_with_required(name: &str, names: &[String]) -> String {
    let definitions: Vec<String> = names
        .iter()
        .map(|n| format!("{{name: {n}, type: STRING}}"))
        .collect();
    env(&format!(
        "name: {name}, envParameterDefinitions: [{}]",
        definitions.join(", ")
    ))
}

/// §3.2.1 item 3: 60 attachments of one name, none of which an entry
/// names, each report the other documents in a capped list with its full
/// count: 20 of the 60 positional names fit in 512 bytes.
#[test]
fn an_item_3_unreachable_attachment_lists_its_documents_capped() {
    let x = env("name: X, envParameterDefinitions: [{name: P, type: INT}]");
    let envs = vec![x.as_str(); 60];
    let docs: Vec<String> = (0..60)
        .map(|i| format!("EnvironmentTemplate[{i}]"))
        .collect();
    let why = format!(
        "is defined by 60 attached Environment Templates ({}), so no enabled 'environment:' \
         dependency can reach it (Template Schemas §3.2.1 item 3)",
        capped(&docs, 20)
    );
    let applies = "Its activation is BY_DEFAULT, so it applies to every Step that does not \
                   decline it with a disabled entry, and at least one Step does not decline it";
    let expected: Vec<String> = docs
        .iter()
        .map(|doc| unreachable(doc, "X", &why, applies))
        .collect();
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    create_attached_err(&[HEAD, STEP].concat(), &envs, &[], &expected);
}

/// §3.2.1 item 4: an attachment named like a Job Environment with 50
/// parameters without a default lists them capped, with the full count.
#[test]
fn an_item_4_unreachable_attachment_lists_its_parameters_capped() {
    let names = fifty_names();
    let x = env_with_required("X", &names);
    let jt = jt_step("jobEnvironments:\n- {name: X, variables: {V: v}}\n");
    let expected = format!(
        "EnvironmentTemplate[0] -> environment -> envParameterDefinitions:\n\tEnvironment 'X' \
         {ITEM_4}, and it has parameters without a default that no Step can supply: {}. Its \
         activation is BY_DEFAULT, so every Session enters it, and the submission is rejected \
         (§3.2.1).",
        capped(&names, 22)
    );
    create_attached_err(&jt, &[&x], &[], &[&expected]);
}

/// §3.2.1 item 5: an attachment named like the Step's `stepEnvironments`
/// entry, with 50 parameters without a default, is reported at the Step
/// with them capped and the full count.
#[test]
fn an_item_5_attachment_lists_its_parameters_capped() {
    let names = fifty_names();
    let x = env_with_required("X", &names);
    let jt = jt(
        "steps:\n- name: A\n  stepEnvironments: [{name: X, variables: {Q: r}}]\n  \
                 script: {actions: {onRun: {command: x}}}\n",
    );
    let expected = format!(
        "JobTemplate -> steps[0]:\n\tcannot supply the parameters without a default of \
         Environment 'X' (EnvironmentTemplate[0]): {}. It has the same name as a \
         stepEnvironments entry of this Step, so no 'environment:' dependency of this Step can \
         reach it (Template Schemas §3.2.1 item 5), and its activation is BY_DEFAULT, so it \
         applies to this Step (§3.2 constraint 7).",
        capped(&names, 22)
    );
    create_attached_err(&jt, &[&x], &[], &[&expected]);
}
