// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `job::Step::environment_statuses`: for each Step, every Environment it
//! considered, in the Job's Environment order (the attached Environments,
//! then `jobEnvironments`, then the Step's `stepEnvironments`), with
//! whether its Sessions enter it or which Template Schemas §7.4.1 decision
//! left it out, and the Step's `required: false` entries that named no
//! Environment. Job creation fills it exactly when the Job Template or an
//! attached Environment Template lists `ENV_PARAMS`. The tests here create
//! Jobs with `create_job`, so only the Job Template's extensions decide;
//! test_env_params_external.rs covers attachments.
//!
//! - `Declined`: a `BY_DEFAULT` Environment a disabled `environment:` entry
//!   of the Step declines (§3.2 item 3.2, step 4).
//!
//! An `ON_REQUEST` Environment the Step does not request is not listed.

use openjd_model::job::{
    Document, EnvironmentScope, EnvironmentStatus, Job, Step, StepEnvironmentStatus,
    StepEnvironmentStatuses,
};

use crate::env_params_common::{
    assert_errors, assert_statuses_agree, job_env_ref, job_params, submission, table,
    two_wrap_layers, HEAD, PLAIN_HEAD, RUN, STEP, WRAP, WRAP_HEAD,
};

/// Create the Job from `jt_src`; the common helper checks
/// [`assert_statuses_agree`].
fn create(jt_src: &str) -> Job {
    submission(jt_src, &[])
        .create()
        .unwrap_or_else(|e| panic!("job creation failed:\n{e}"))
}

fn scope_name(scope: EnvironmentScope) -> &'static str {
    match scope {
        EnvironmentScope::Job => "job",
        EnvironmentScope::Step => "step",
        other => panic!("unexpected scope {other:?}"),
    }
}

/// Step `step`'s statuses, which job creation must have filled.
fn step_statuses(created: &Job, step: usize) -> &StepEnvironmentStatuses {
    created.steps[step]
        .environment_statuses
        .as_ref()
        .unwrap_or_else(|| panic!("Step {step} has no environment_statuses"))
}

/// Step `step`'s statuses, one `scope name@document: status` string each.
fn statuses(created: &Job, step: usize) -> Vec<String> {
    lines(&step_statuses(created, step).environments)
}

/// [`statuses`] of one Step's `environments`.
fn lines(environments: &[StepEnvironmentStatus]) -> Vec<String> {
    environments
        .iter()
        .map(|s| {
            let status = match s.status {
                EnvironmentStatus::Entered => "entered",
                EnvironmentStatus::Declined => "declined",
                EnvironmentStatus::Disabled => "disabled",
                other => panic!("unexpected status {other:?}"),
            };
            format!(
                "{} {}@{}: {status}",
                scope_name(s.scope),
                s.environment,
                s.document
            )
        })
        .collect()
}

fn not_found(created: &Job, step: usize) -> Vec<(usize, &str)> {
    step_statuses(created, step)
        .optional_entries_not_found
        .iter()
        .map(|n| (n.step_template_dependency_index, n.environment.as_str()))
        .collect()
}

/// Every Step of a Job from a Job Template without `ENV_PARAMS`: no
/// statuses, every Job Environment entered, and no `environmentStatuses`
/// key in its JSON.
fn assert_no_statuses(job: &Job) {
    for step in &job.steps {
        assert_eq!(step.environment_statuses, None, "Step {}", step.name);
        let every: Vec<&str> = job
            .job_environments
            .iter()
            .flatten()
            .map(|e| e.name.as_str())
            .collect();
        let entered: Vec<String> = job
            .entered_job_environments(step)
            .into_iter()
            .map(|r| r.environment)
            .collect();
        assert_eq!(entered, every, "Step {}", step.name);
    }
    let json = serde_json::to_string(job).unwrap();
    assert!(!json.contains("environmentStatuses"), "{json}");
}

/// A Job Template and the [`statuses`] of each Step from the first.
type StatusesRow<'a> = (String, Vec<Vec<&'a str>>);

/// [`table`] of [`StatusesRow`]s.
fn statuses_table(rows: &[(&str, StatusesRow<'_>)]) {
    table(rows, |(jt_src, steps)| {
        let created = create(jt_src);
        for (i, expected) in steps.iter().enumerate() {
            assert_eq!(statuses(&created, i), *expected, "Step {i}");
        }
    });
}

// ── Without ENV_PARAMS ─────────────────────────────────────────────

/// Job Environments `A` and `B`; Step S with the Step Environment `L`,
/// and Step T.
fn plain() -> String {
    format!(
        "{PLAIN_HEAD}jobEnvironments:\n- {{name: A, variables: {{V: a}}}}\n\
         - {{name: B, variables: {{V: b}}}}\n\
         steps:\n- name: S\n  stepEnvironments:\n  - {{name: L, variables: {{V: l}}}}\n  {RUN}\n\
         - name: T\n  {RUN}\n"
    )
}

#[test]
fn without_env_params_no_step_has_statuses() {
    // A Job Template without ENV_PARAMS has no activation, enableIf or
    // exclusiveGroup, so every Environment of each Step is entered, and
    // job creation records no statuses.
    let created = create(&plain());
    assert_no_statuses(&created);
}

// ── Job Environments and Step Environments ─────────────────────────

/// Job Environments: `Def` (BY_DEFAULT), `Req` (ON_REQUEST), and `All`
/// (ALWAYS). Step S declines `Def` and requests `Req`, and has the Step
/// Environment `L`; Step T has no entries and the Step Environments `L` and
/// `M`.
fn job() -> String {
    format!(
        "{HEAD}jobEnvironments:\n\
         - {{name: Def, variables: {{V: d}}}}\n\
         - {{name: Req, activation: ON_REQUEST, variables: {{V: r}}}}\n\
         - {{name: All, activation: ALWAYS, variables: {{V: a}}}}\n\
         steps:\n\
         - name: S\n  dependencies:\n  - {{environment: Def, enableIf: false}}\n  \
         - {{environment: Req}}\n  \
         stepEnvironments:\n  - {{name: L, variables: {{V: l}}}}\n  \
         {RUN}\n\
         - name: T\n  stepEnvironments:\n  \
         - {{name: L, variables: {{V: l}}}}\n  \
         - {{name: M, variables: {{V: m}}}}\n  \
         {RUN}\n"
    )
}

/// §7.4.1 step 4: each status for [`job`]'s Steps. S: Def declined, Req
/// requested, All entered. T: Req is ON_REQUEST and not requested, so it is
/// not listed. A disabled entry for an ON_REQUEST Environment has no
/// effect: it is neither requested nor declined, so it is not listed.
#[test]
fn job_and_step_environments_get_each_status() {
    let s = vec![
        "job Def@JobTemplate: declined",
        "job Req@JobTemplate: entered",
        "job All@JobTemplate: entered",
        "step L@JobTemplate: entered",
    ];
    let t = vec![
        "job Def@JobTemplate: entered",
        "job All@JobTemplate: entered",
        "step L@JobTemplate: entered",
        "step M@JobTemplate: entered",
    ];
    let on_request = format!(
        "{HEAD}jobEnvironments:\n\
         - {{name: R, activation: ON_REQUEST, variables: {{V: a}}}}\n\
         - {{name: A, activation: ALWAYS, variables: {{V: b}}}}\n\
         steps:\n\
         - name: S\n  dependencies:\n  - {{environment: R, enableIf: false}}\n  \
         {RUN}\n\
         - name: T\n  dependencies:\n  - {{environment: R}}\n  \
         {RUN}\n\
         - name: U\n  {RUN}\n"
    );
    statuses_table(&[
        ("each status", (job(), vec![s, t])),
        (
            "an ON_REQUEST Environment is listed only when requested",
            (
                on_request,
                vec![
                    vec!["job A@JobTemplate: entered"],
                    vec!["job R@JobTemplate: entered", "job A@JobTemplate: entered"],
                    vec!["job A@JobTemplate: entered"],
                ],
            ),
        ),
    ]);
}

// ── Optional entries that name nothing ─────────────────────────────

#[test]
fn an_optional_entry_that_names_nothing_is_not_found() {
    // An enabled optional entry naming no Job Environment has no effect
    // (§3.2.1 item 2) and is recorded as not found, with its position in
    // `dependencies`; a disabled one that names nothing has no effect at
    // all, so it is not listed. Job creation reports no warning.
    let jt = format!(
        "{HEAD}jobEnvironments:\n- {{name: A, activation: ON_REQUEST, variables: {{V: a}}}}\n\
         steps:\n- name: S\n  dependencies:\n  - {{environment: A}}\n  \
         - {{environment: Gpu, required: false}}\n  \
         - {{environment: Licenses, required: false, enableIf: false}}\n  \
         {RUN}\n"
    );
    let created = create(&jt);
    assert_eq!(not_found(&created, 0), [(1, "Gpu")]);
    assert_eq!(statuses(&created, 0), ["job A@JobTemplate: entered"]);
}

// ── A Job Template edited after decoding ───────────────────────────

/// Two `jobEnvironments` entries with one name (a template-validation
/// error, reachable only by editing a decoded template): an entry reaches
/// only the first, so a disabled one declines both and an enabled one
/// requests both (§7.4.1 step 4), and the
/// second gets no values and no decision of its own (steps 5 and 6), and
/// the single-layer rule counts the Environments by name.
#[test]
fn a_duplicated_job_environment_name_gets_no_decision_of_its_own() {
    let duplicated = |src: &str| {
        let mut s = submission(src, &[]);
        let first = s.jt.job_environments.as_ref().unwrap()[0].clone();
        s.jt.job_environments.as_mut().unwrap().push(first);
        s.create()
    };
    let declined = format!(
        "{HEAD}jobEnvironments:\n- {{name: A, variables: {{V: v}}}}\nsteps:\n- name: S\n  \
         dependencies: [{{environment: A, enableIf: false}}]\n  {RUN}\n"
    );
    let created = duplicated(&declined).unwrap();
    assert_eq!(
        statuses(&created, 0),
        ["job A@JobTemplate: declined", "job A@JobTemplate: declined"]
    );
    let entered = format!("{HEAD}jobEnvironments:\n- {{name: A, variables: {{V: v}}}}\n{STEP}");
    let created = duplicated(&entered).unwrap();
    assert_eq!(
        statuses(&created, 0),
        ["job A@JobTemplate: entered", "job A@JobTemplate: entered"]
    );
    assert_eq!(
        created.entered_job_environments(&created.steps[0]),
        [job_env_ref("A"), job_env_ref("A")]
    );
    // An entry that requests an ON_REQUEST one reaches only the first, and
    // the second follows it: both are entered, with an entry that has no
    // enableIf, with one whose enableIf is true for the Job `J`, and with
    // the Environment's own enableIf true for `J`.
    for (own, dependency) in [
        ("", "{environment: A}"),
        ("", "{environment: A, enableIf: \"Job.Name == 'J'\"}"),
        (", enableIf: \"Job.Name == 'J'\"", "{environment: A}"),
    ] {
        let requested = format!(
            "{HEAD}jobEnvironments:\n- {{name: A, activation: ON_REQUEST{own}, variables: {{V: \
             v}}}}\nsteps:\n- name: S\n  dependencies: [{dependency}]\n  {RUN}\n"
        );
        let created = duplicated(&requested).unwrap();
        assert_eq!(
            statuses(&created, 0),
            ["job A@JobTemplate: entered", "job A@JobTemplate: entered"],
            "{own} {dependency}"
        );
        assert_eq!(
            created.entered_job_environments(&created.steps[0]),
            [job_env_ref("A"), job_env_ref("A")],
            "{own} {dependency}"
        );
    }
    // The first's own enableIf disables it, and the second follows it.
    let disabled = format!(
        "{HEAD}parameterDefinitions: [{{name: U, type: STRING, default: 'no'}}]\n\
         jobEnvironments:\n- {{name: A, enableIf: \"Param.U == 'yes'\", variables: {{V: v}}}}\n{STEP}"
    );
    let created = duplicated(&disabled).unwrap();
    assert_eq!(
        statuses(&created, 0),
        ["job A@JobTemplate: disabled", "job A@JobTemplate: disabled"]
    );
    assert!(!created.steps[0].enters_job_environment(&Document::JobTemplate, "A"));
    let wrapping_disabled = format!(
        "{WRAP_HEAD}parameterDefinitions: [{{name: U, type: STRING, default: 'no'}}]\n\
         jobEnvironments:\n- {{name: JG, enableIf: \"Param.U == 'yes'\", {WRAP}}}\n{STEP}"
    );
    duplicated(&wrapping_disabled).unwrap();
    // A second one that the Step does not consider, by its own activation,
    // stays out whatever the first's decision.
    let mut s = submission(&entered, &[]);
    let mut second = s.jt.job_environments.as_ref().unwrap()[0].clone();
    second.activation = Some(openjd_model::template::EnvironmentActivation::OnRequest);
    s.jt.job_environments.as_mut().unwrap().push(second);
    let created = s.create().unwrap();
    assert_eq!(statuses(&created, 0), ["job A@JobTemplate: entered"]);
    // The single-layer rule counts what the statuses say is entered: a
    // second wrapping one the Step does not consider is no layer.
    let mut s = submission(
        &wrapping_disabled.replace("enableIf: \"Param.U == 'yes'\", ", ""),
        &[],
    );
    let mut second = s.jt.job_environments.as_ref().unwrap()[0].clone();
    second.activation = Some(openjd_model::template::EnvironmentActivation::OnRequest);
    s.jt.job_environments.as_mut().unwrap().push(second);
    let created = s.create().unwrap();
    assert_eq!(statuses(&created, 0), ["job JG@JobTemplate: entered"]);
    let wrapping = format!("{WRAP_HEAD}jobEnvironments:\n- {{name: JG, {WRAP}}}\n{STEP}");
    let err = duplicated(&wrapping).unwrap_err();
    assert_errors(
        &err.to_string(),
        "JobTemplate",
        &[&two_wrap_layers("steps[0]", &["'JG'", "'JG'"])],
    );
}

/// §4 item 4, §7.4.1 step 4: in a Job Template that does not list
/// ENV_PARAMS every Job Environment behaves as ALWAYS, and a disabled entry
/// has no effect on it, so an edited template's disabled entries neither
/// decline an Environment nor are an error, whatever its `activation`. (With
/// ENV_PARAMS, A's entry, `false` at job creation for the Job `J`, would be
/// an error.)
#[test]
fn without_env_params_a_disabled_entry_has_no_effect() {
    let src = format!(
        "{HEAD}jobEnvironments:\n- {{name: B, variables: {{V: b}}}}\n\
         - {{name: A, activation: ALWAYS, variables: {{V: a}}}}\n\
         - {{name: R, activation: ON_REQUEST, variables: {{V: r}}}}\n\
         steps:\n- name: S\n  dependencies:\n  - {{environment: B, enableIf: false}}\n  \
         - {{environment: A, enableIf: \"Job.Name == 'K'\"}}\n  {RUN}\n"
    );
    let mut s = submission(&src, &[]);
    s.jt.extensions
        .as_mut()
        .unwrap()
        .retain(|x| x.as_str() != "ENV_PARAMS");
    let created = s.create().unwrap();
    assert_no_statuses(&created);
}

// ── Persisted on the Job ───────────────────────────────────────────

/// The statuses are part of each Step's JSON, as `environmentStatuses`,
/// and survive a round trip through it.
#[test]
fn statuses_survive_a_json_round_trip() {
    let created = create(&job());
    let job_json: serde_json::Value = serde_json::to_value(&created).unwrap();
    let steps = job_json["steps"].as_array().unwrap();
    assert_eq!(steps.len(), created.steps.len());
    for (step, step_json) in created.steps.iter().zip(steps) {
        assert!(
            step_json.get("environmentStatuses").is_some(),
            "{step_json}"
        );
        let round_tripped: Step = serde_json::from_value(step_json.clone()).unwrap();
        assert_eq!(&round_tripped, step);
    }
    assert_eq!(
        steps[0]["environmentStatuses"],
        serde_json::json!({"environments": [
            {"document": {"kind": "JobTemplate"}, "environment": "Def", "scope": "JOB", "status": "DECLINED"},
            {"document": {"kind": "JobTemplate"}, "environment": "Req", "scope": "JOB", "status": "ENTERED"},
            {"document": {"kind": "JobTemplate"}, "environment": "All", "scope": "JOB", "status": "ENTERED"},
            {"document": {"kind": "JobTemplate"}, "environment": "L", "scope": "STEP", "status": "ENTERED"},
        ]})
    );
}

/// A Step of a Job Template with `ENV_PARAMS` that considers no
/// Environment has empty statuses, not `None`, and keeps them through JSON.
#[test]
fn a_step_that_considers_nothing_has_empty_statuses() {
    let created = create(&format!("{HEAD}{STEP}"));
    assert_eq!(
        created.steps[0].environment_statuses,
        Some(StepEnvironmentStatuses::default())
    );
    let json = serde_json::to_value(&created.steps[0]).unwrap();
    assert_eq!(
        json["environmentStatuses"],
        serde_json::json!({"environments": []})
    );
    let round_tripped: Step = serde_json::from_value(json).unwrap();
    assert_eq!(round_tripped, created.steps[0]);
}

/// The Job Environments a Step of a created Job enters are its `Entered`
/// Job-scope statuses, in order. Every Job the common helpers create is
/// checked the same way; this names the rule and pins one Step of each
/// kind.
#[test]
fn entered_job_environments_are_the_entered_statuses() {
    let created = create(&job());
    let jt = submission(&job(), &[]).jt;
    assert_statuses_agree(&jt, &created);
    let names = |step: &Step| -> Vec<String> {
        created
            .entered_job_environments(step)
            .into_iter()
            .map(|r| r.environment)
            .collect()
    };
    // S declines Def and requests Req; T does not request Req.
    assert_eq!(names(&created.steps[0]), ["Req", "All"]);
    assert_eq!(names(&created.steps[1]), ["Def", "All"]);
    // A Step that enters every Job Environment lists each.
    let every = create(&format!(
        "{HEAD}jobEnvironments:\n- {{name: A, variables: {{V: a}}}}\n{STEP}"
    ));
    assert_eq!(
        every.entered_job_environments(&every.steps[0]),
        [job_env_ref("A")]
    );
    assert_eq!(statuses(&every, 0), ["job A@JobTemplate: entered"]);
}

/// One row of a hand-built or decoded Step's statuses.
fn row(name: &str, scope: &str, status: &str) -> serde_json::Value {
    serde_json::json!({
        "document": {"kind": "JobTemplate"},
        "environment": name,
        "scope": scope,
        "status": status,
    })
}

/// A Step decoded from JSON with these statuses rows (`None`: no
/// `environmentStatuses` key), as a scheduler that stored it reads it.
fn decoded_step(rows: Option<Vec<serde_json::Value>>) -> Step {
    let mut created = create(&format!(
        "{HEAD}jobEnvironments:\n- {{name: A, variables: {{V: a}}}}\n{STEP}"
    ));
    let mut json = serde_json::to_value(created.steps.remove(0)).unwrap();
    let obj = json.as_object_mut().unwrap();
    match rows {
        None => {
            obj.remove("environmentStatuses");
        }
        Some(rows) => {
            obj.insert(
                "environmentStatuses".to_string(),
                serde_json::json!({ "environments": rows }),
            );
        }
    }
    serde_json::from_value(json).unwrap()
}

/// A Job with Job Environments `names` and no Steps.
fn job_with_environments(names: &[&str]) -> Job {
    let mut created = create(&format!(
        "{HEAD}jobEnvironments:\n- {{name: A, variables: {{V: a}}}}\n{STEP}"
    ));
    let template = created.job_environments.take().unwrap().remove(0);
    created.steps.clear();
    created.job_environments = (!names.is_empty()).then(|| {
        names
            .iter()
            .map(|n| openjd_model::job::Environment {
                name: (*n).to_string(),
                ..template.clone()
            })
            .collect()
    });
    created
}

/// Every source of a Step's statuses (job creation, a decoded Step, a
/// hand-built one) × every kind of row a reader can meet: the statuses
/// alone decide what the Step enters. `None` statuses enter every Job
/// Environment, even with none; a `DECLINED`, `DISABLED`, unknown or Step-scope row,
/// or no row at all, is not entered; and a Step whose `ON_REQUEST`
/// Environments are all requested lists every one.
#[test]
fn what_a_step_enters_comes_from_its_statuses_alone() {
    struct Case {
        job_environments: &'static [&'static str],
        rows: Option<Vec<serde_json::Value>>,
        entered: &'static [&'static str],
    }
    let two: &[&str] = &["A", "B"];
    table(
        &[
            (
                "no statuses, no Job Environments",
                Case {
                    job_environments: &[],
                    rows: None,
                    entered: &[],
                },
            ),
            (
                "no statuses: every Job Environment",
                Case {
                    job_environments: two,
                    rows: None,
                    entered: &["A", "B"],
                },
            ),
            (
                "empty statuses: none",
                Case {
                    job_environments: two,
                    rows: Some(vec![]),
                    entered: &[],
                },
            ),
            (
                "declined, disabled and missing rows are not entered",
                Case {
                    job_environments: two,
                    rows: Some(vec![
                        row("A", "JOB", "DECLINED"),
                        row("A", "JOB", "DISABLED"),
                    ]),
                    entered: &[],
                },
            ),
            (
                "a superseded row is not entered",
                Case {
                    job_environments: two,
                    rows: Some(vec![
                        row("A", "JOB", "ENTERED"),
                        row("B", "JOB", "SUPERSEDED"),
                    ]),
                    entered: &["A"],
                },
            ),
            (
                "an unknown status is not entered",
                Case {
                    job_environments: two,
                    rows: Some(vec![row("A", "JOB", "LATER"), row("B", "JOB", "ENTERED")]),
                    entered: &["B"],
                },
            ),
            (
                "a Step-scope row of the same name is not a Job Environment",
                Case {
                    job_environments: two,
                    rows: Some(vec![row("A", "STEP", "ENTERED")]),
                    entered: &[],
                },
            ),
            (
                "every ON_REQUEST Environment requested: each is listed",
                Case {
                    job_environments: two,
                    rows: Some(vec![row("A", "JOB", "ENTERED"), row("B", "JOB", "ENTERED")]),
                    entered: &["A", "B"],
                },
            ),
        ],
        |case| {
            let job = job_with_environments(case.job_environments);
            let step = decoded_step(case.rows.clone());
            let entered: Vec<String> = job
                .entered_job_environments(&step)
                .into_iter()
                .map(|r| r.environment)
                .collect();
            assert_eq!(entered, case.entered);
            for name in case.job_environments {
                assert_eq!(
                    step.enters_job_environment(&Document::JobTemplate, name),
                    case.entered.contains(name),
                    "{name}"
                );
            }
            // Without statuses a Step cannot tell a Job Environment from any
            // other name, so it answers true for every name.
            if case.rows.is_none() {
                assert!(step.enters_job_environment(&Document::JobTemplate, "NotInTheJob"));
            }
            // A hand-built Step with the same statuses agrees.
            let mut built = decoded_step(None);
            built.environment_statuses = step.environment_statuses.clone();
            assert_eq!(
                job.entered_job_environments(&built),
                job.entered_job_environments(&step)
            );
            assert!(built.enters_same_job_environments(&step));
        },
    );
}

/// `enters_same_job_environments` compares the entered rows only, in
/// order; a Step without statuses equals only another without them.
#[test]
fn steps_enter_the_same_job_environments_by_their_entered_rows() {
    let a = decoded_step(Some(vec![
        row("A", "JOB", "ENTERED"),
        row("B", "JOB", "DECLINED"),
    ]));
    let b = decoded_step(Some(vec![
        row("A", "JOB", "ENTERED"),
        row("B", "JOB", "SUPERSEDED"),
    ]));
    let c = decoded_step(Some(vec![row("A", "JOB", "ENTERED")]));
    let d = decoded_step(Some(vec![
        row("A", "JOB", "ENTERED"),
        row("A", "STEP", "ENTERED"),
    ]));
    let e = decoded_step(Some(vec![
        row("A", "JOB", "ENTERED"),
        row("B", "JOB", "LATER"),
    ]));
    let ab = decoded_step(Some(vec![
        row("A", "JOB", "ENTERED"),
        row("B", "JOB", "ENTERED"),
    ]));
    let ba = decoded_step(Some(vec![
        row("B", "JOB", "ENTERED"),
        row("A", "JOB", "ENTERED"),
    ]));
    let none = decoded_step(None);
    for other in [&b, &c, &d, &e] {
        assert!(a.enters_same_job_environments(other));
        assert!(other.enters_same_job_environments(&a));
    }
    assert!(!a.enters_same_job_environments(&ab));
    assert!(!ab.enters_same_job_environments(&ba));
    assert!(none.enters_same_job_environments(&decoded_step(None)));
    // Without the Job, a Step with statuses that enters every Job
    // Environment is not known to equal one without statuses.
    assert!(!none.enters_same_job_environments(&ab));
    assert!(!ab.enters_same_job_environments(&none));
}

/// A stored Step whose statuses hold a status a later version wrote, for an
/// Environment otherwise entered: it decodes, the Environment is not
/// entered, and writing the Step back fails rather than drop the status.
/// An unknown scope or document kind still rejects the whole Step.
#[test]
fn a_stored_step_with_a_later_status_decodes_and_cannot_be_written_back() {
    let job = job_with_environments(&["A"]);
    let step = decoded_step(Some(vec![row("A", "JOB", "LATER")]));
    assert_eq!(
        step.environment_statuses.as_ref().unwrap().environments[0].status,
        EnvironmentStatus::Unrecognized
    );
    assert!(!step.enters_job_environment(&Document::JobTemplate, "A"));
    assert_eq!(job.entered_job_environments(&step), []);
    let err = serde_json::to_value(&step).unwrap_err();
    assert!(err.to_string().contains("Unrecognized"), "{err}");
    let mut base = serde_json::to_value(decoded_step(Some(vec![]))).unwrap();
    for bad in [
        row("A", "LATER_SCOPE", "ENTERED"),
        serde_json::json!({
            "document": {"kind": "ServiceTemplate"},
            "environment": "A",
            "scope": "JOB",
            "status": "ENTERED",
        }),
    ] {
        base["environmentStatuses"] = serde_json::json!({ "environments": [bad] });
        let err = serde_json::from_value::<Step>(base.clone()).unwrap_err();
        assert!(err.to_string().contains("unknown variant"), "{err}");
    }
}

/// The statuses follow the documents' extensions (here only the Job
/// Template's), not the context's: a Job Template without `ENV_PARAMS`
/// created under a context that enables it gets none.
#[test]
fn a_context_enabling_env_params_adds_no_statuses() {
    let jt = submission(&plain(), &[]).jt;
    let ctx = openjd_model::ValidationContext::from_profile(openjd_model::ModelProfile::latest());
    let job = openjd_model::create_job(&jt, &[], &job_params(&jt, &[]), &ctx).unwrap();
    assert_no_statuses(&job);
}
