// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `job::Step::environment_statuses`: for each Step, every Environment it
//! considered, in the Job's Environment order (`jobEnvironments`, then the
//! Step's `stepEnvironments`), with whether its Sessions enter it or which
//! Template Schemas §7.4.1 decision left it out, and the Step's
//! `required: false` entries that named no Environment. Job creation fills
//! it exactly when the Job Template lists `ENV_PARAMS`.
//!
//! - `Declined`: a `BY_DEFAULT` Environment a disabled `environment:` entry
//!   of the Step declines (§3.2 item 3.2, step 4).
//!
//! An `ON_REQUEST` Environment the Step does not request is not listed.

use openjd_model::job::{
    EnvironmentScope, EnvironmentStatus, Job, Step, StepEnvironmentStatus, StepEnvironmentStatuses,
};

use crate::env_params_common::{
    assert_errors, assert_statuses_agree, job_params, submission, table, two_wrap_layers, HEAD,
    PLAIN_HEAD, RUN, STEP, WRAP, WRAP_HEAD,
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
        .map(|n| (n.dependency_index, n.environment.as_str()))
        .collect()
}

/// Every Step of a Job from a Job Template without `ENV_PARAMS`: no
/// statuses, every Job Environment entered, and no `environmentStatuses`
/// key in its JSON.
fn assert_no_statuses(job: &Job) {
    for step in &job.steps {
        assert_eq!(step.environment_statuses, None, "Step {}", step.name);
        assert_eq!(step.entered_job_environments, None, "Step {}", step.name);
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
/// only the first, so a disabled one declines both (§7.4.1 step 4), and the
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
    assert_eq!(created.steps[0].entered_job_environments, None);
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

/// A Step's `entered_job_environments` is its `Entered` Job-scope statuses,
/// in order, built in the same place (`None` when that is every Job
/// Environment). Every Job the common helpers create is checked the same
/// way; this names the rule and pins one Step of each kind.
#[test]
fn entered_job_environments_are_the_entered_statuses() {
    let created = create(&job());
    let jt = submission(&job(), &[]).jt;
    assert_statuses_agree(&jt, &created);
    let names = |step: &Step| -> Option<Vec<String>> {
        step.entered_job_environments
            .as_ref()
            .map(|refs| refs.iter().map(|r| r.environment.clone()).collect())
    };
    // S declines Def and requests Req; T does not request Req.
    assert_eq!(
        names(&created.steps[0]),
        Some(vec!["Req".to_string(), "All".to_string()])
    );
    assert_eq!(
        names(&created.steps[1]),
        Some(vec!["Def".to_string(), "All".to_string()])
    );
    // A Step that enters every Job Environment has `None`.
    let every = create(&format!(
        "{HEAD}jobEnvironments:\n- {{name: A, variables: {{V: a}}}}\n{STEP}"
    ));
    assert_eq!(names(&every.steps[0]), None);
    assert_eq!(statuses(&every, 0), ["job A@JobTemplate: entered"]);
}

/// The statuses follow the Job Template's extensions, not the context's:
/// a Job Template without `ENV_PARAMS` created under a context that
/// enables it gets none.
#[test]
fn a_context_enabling_env_params_adds_no_statuses() {
    let jt = submission(&plain(), &[]).jt;
    let ctx = openjd_model::ValidationContext::from_profile(openjd_model::ModelProfile::latest());
    let job = openjd_model::create_job(&jt, &job_params(&jt, &[]), &ctx).unwrap();
    assert_no_statuses(&job);
}
