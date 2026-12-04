// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `CreatedJob::environment_statuses`: for each Step, every Environment it
//! considered, in the Job's Environment order (`jobEnvironments`, then the
//! Step's `stepEnvironments`), with whether its Sessions enter it or which
//! Template Schemas §7.4.1 decision left it out, and the Step's
//! `required: false` entries that named no Environment.
//!
//! - `Declined`: a `BY_DEFAULT` Environment a disabled `environment:` entry
//!   of the Step declines (§3.2 item 3.2, step 4).
//!
//! An `ON_REQUEST` Environment the Step does not request is not listed.

use openjd_model::job::Document;
use openjd_model::{
    create_job, CreatedJob, EnvironmentScope, EnvironmentStatus, StepEnvironmentStatuses,
};

use crate::env_params_common::{
    assert_errors, job_ok, job_params, submission, table, template_ctx, two_wrap_layers, warnings,
    HEAD, PLAIN_HEAD, RUN, STEP, WRAP, WRAP_HEAD,
};

/// Create the Job from `jt_src` and check [`check_invariants`].
fn create(jt_src: &str) -> CreatedJob {
    let created = submission(jt_src, &[])
        .create()
        .unwrap_or_else(|e| panic!("job creation failed:\n{e}"));
    check_invariants(&created);
    created
}

fn scope_name(scope: EnvironmentScope) -> &'static str {
    match scope {
        EnvironmentScope::Job => "job",
        EnvironmentScope::Step => "step",
    }
}

/// Step `step`'s statuses, one `scope name@document: status` string each.
fn statuses(created: &CreatedJob, step: usize) -> Vec<String> {
    lines(&created.environment_statuses[step])
}

/// [`statuses`] of one Step's `s`.
fn lines(s: &StepEnvironmentStatuses) -> Vec<String> {
    s.environments
        .iter()
        .map(|s| {
            let status = match s.status {
                EnvironmentStatus::Entered => "entered",
                EnvironmentStatus::Declined => "declined",
            };
            format!(
                "{} {}@{}: {status}",
                scope_name(s.scope),
                s.name,
                s.document
            )
        })
        .collect()
}

fn not_found(created: &CreatedJob, step: usize) -> Vec<(usize, &str)> {
    created.environment_statuses[step]
        .not_found
        .iter()
        .map(|n| (n.dependency_index, n.environment.as_str()))
        .collect()
}

/// What every result must satisfy: one entry per Step; the `Entered`
/// Job-level ones are exactly the ones each Step's Sessions enter, and its
/// `Entered` Step-level ones its `step_environments`; every document is
/// the Job Template.
fn check_invariants(created: &CreatedJob) {
    let job = &created.job;
    assert_eq!(created.environment_statuses.len(), job.steps.len());
    for (step, s) in job.steps.iter().zip(&created.environment_statuses) {
        let entered: Vec<&str> = job
            .job_environments
            .iter()
            .flatten()
            .zip(&created.environment_documents)
            .filter(|(e, d)| step.enters_job_environment(d, &e.name))
            .map(|(e, _)| e.name.as_str())
            .collect();
        let entered_by_status: Vec<&str> = s
            .environments
            .iter()
            .filter(|s| s.scope == EnvironmentScope::Job)
            .filter(|s| s.status == EnvironmentStatus::Entered)
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(entered, entered_by_status, "Step {}", step.name);
        let step_envs: Vec<&str> = step
            .step_environments
            .iter()
            .flatten()
            .map(|e| e.name.as_str())
            .collect();
        let step_entered: Vec<&str> = s
            .environments
            .iter()
            .filter(|s| s.scope == EnvironmentScope::Step)
            .filter(|s| s.status == EnvironmentStatus::Entered)
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(step_envs, step_entered, "Step {}", step.name);
        assert!(
            s.environments
                .iter()
                .all(|st| st.document == Document::JobTemplate),
            "{s:?}"
        );
    }
    assert!(created
        .environment_documents
        .iter()
        .all(|d| *d == Document::JobTemplate));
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
fn without_env_params_every_environment_is_entered() {
    // A Job Template without ENV_PARAMS has no activation, enableIf or
    // exclusiveGroup, so every Environment of each Step is entered.
    let created = create(&plain());
    assert_eq!(
        statuses(&created, 0),
        [
            "job A@JobTemplate: entered",
            "job B@JobTemplate: entered",
            "step L@JobTemplate: entered",
        ]
    );
    assert_eq!(
        statuses(&created, 1),
        ["job A@JobTemplate: entered", "job B@JobTemplate: entered"]
    );
    assert!(not_found(&created, 0).is_empty());
    // `create_job` is this route returning only the Job: the same Job.
    let jt = job_ok(&plain());
    let job = create_job(&jt, &job_params(&jt, &[]), &template_ctx(&jt)).unwrap();
    assert_eq!(job, created.job);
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
    // An enabled optional entry naming no Job Environment is not found, with
    // a warning; a disabled one that names nothing has no effect at all
    // (§3.2.1), so it is not listed.
    let jt = format!(
        "{HEAD}jobEnvironments:\n- {{name: A, activation: ON_REQUEST, variables: {{V: a}}}}\n\
         steps:\n- name: S\n  dependencies:\n  - {{environment: A}}\n  \
         - {{environment: Gpu, required: false}}\n  \
         - {{environment: Licenses, required: false, enableIf: false}}\n  \
         {RUN}\n"
    );
    let created = create(&jt);
    assert_eq!(not_found(&created, 0), [(1, "Gpu")]);
    assert_eq!(
        warnings(&created),
        [
            "steps[0] -> dependencies[1] -> environment: names Environment 'Gpu', which is not a \
          jobEnvironments entry of the Job Template, and no Environment Template is attached. The \
          entry has 'required: false', so it has no effect."
        ]
    );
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
    assert_eq!(created.job.steps[0].entered_job_environments, None);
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
    check_invariants(&created);
    assert_eq!(
        statuses(&created, 0),
        [
            "job B@JobTemplate: entered",
            "job A@JobTemplate: entered",
            "job R@JobTemplate: entered",
        ]
    );
    assert_eq!(created.job.steps[0].entered_job_environments, None);
}
