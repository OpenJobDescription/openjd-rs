// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` in the Session runtime: entering an Environment with its
//! effective parameter values (the `Env.RawParam.*` / `Env.Param.*` entries
//! of the symbol table given to `Session::enter_environment` and
//! `Session::enter_environment_with_output`, as
//! `EnvironmentParameterValues::environment_symbol_table` writes them)
//! binds `Env.Param.*` (path-mapped) and `Env.RawParam.*` (unmapped) for that
//! Environment's own `variables`, `let` bindings, actions, embedded files,
//! and wrap hooks, and for nothing else (Template Schemas §3.2.2, §4.5,
//! §7.3.1; How Jobs Are Run, Environment Parameters).
//!
//! Most tests go end to end: decode a Job Template (and any attached
//! Environment Templates), run `create_job` to get the combined Job, then
//! enter its Environments with each Step's values and run the Step,
//! collecting every action's stdout.

#![cfg(unix)] // actions run `sh -c "echo ..."`

use openjd_expr::format_string::FormatString;
use openjd_expr::SerializedSymbolTable;
use openjd_model::job::{
    Action, Document, Environment, EnvironmentActions, EnvironmentParameterValues,
    EnvironmentScript, Job, Step, StepActions, StepScript,
};
use openjd_model::template::parse::{document_string_to_object, DocumentType};
use openjd_model::template::{EnvironmentTemplate, JobTemplate};
use openjd_model::{
    create_job, decode_environment_template, decode_job_template, AttachedEnvironmentTemplate,
    CallerLimits, JobParameterValues, ModelExtension, ModelProfile, ValidationContext,
};
use openjd_sessions::action::ActionState;
use openjd_sessions::error::SessionError;
use openjd_sessions::path_mapping::{PathFormat, PathMappingRule};
use openjd_sessions::session::{Session, SessionState};
use tempfile::TempDir;

use crate::test_env_params_portable::{block_on, entry_table, table};

// ────────────────────────────────────────────────────────────────────
// Helpers
// ────────────────────────────────────────────────────────────────────

/// The extensions every decode allows, named explicitly so the tests do
/// not change when `ModelExtension::ALL` grows.
const ALLOW: &[&str] = &["ENV_PARAMS", "EXPR", "WRAP_ACTIONS"];

fn yaml(s: &str) -> serde_json::Value {
    document_string_to_object(s, DocumentType::Yaml, &CallerLimits::default()).unwrap()
}

fn job_template(s: &str) -> JobTemplate {
    decode_job_template(yaml(s), Some(ALLOW), &CallerLimits::default())
        .unwrap_or_else(|e| panic!("expected a valid Job Template, got:\n{e}"))
}

fn environment_template(s: &str) -> EnvironmentTemplate {
    decode_environment_template(yaml(s), Some(ALLOW), &CallerLimits::default())
        .unwrap_or_else(|e| panic!("expected a valid Environment Template, got:\n{e}"))
}

fn ctx(jt: &JobTemplate) -> ValidationContext {
    jt.default_validation_context()
}

fn job_parameters(
    jt: &JobTemplate,
    envs: &[AttachedEnvironmentTemplate<'_>],
) -> JobParameterValues {
    let mut opts = openjd_model::PathParameterOptions::new("/templates", "/work");
    opts.path_format = openjd_expr::path_mapping::PathFormat::Posix;
    openjd_model::preprocess_job_parameters(jt, &Default::default(), envs, &opts)
        .unwrap_or_else(|e| panic!("preprocess_job_parameters failed:\n{e}"))
}

/// A submitted Job: the combined Job, the document of each of its
/// `job_environments`, and the merged Job Parameter values.
struct Submitted {
    job: Job,
    documents: Vec<Document>,
    params: JobParameterValues,
}

/// Run job creation and submission for `jt_src` with `env_srcs` attached,
/// as a scheduler would before starting any Session.
fn submit(jt_src: &str, env_srcs: &[&str]) -> Result<Submitted, String> {
    let jt = job_template(jt_src);
    let envs: Vec<EnvironmentTemplate> = env_srcs.iter().map(|s| environment_template(s)).collect();
    let attached: Vec<AttachedEnvironmentTemplate<'_>> =
        envs.iter().map(AttachedEnvironmentTemplate::new).collect();
    let params = job_parameters(&jt, &attached);
    let ctx = ctx(&jt);
    let created = create_job(&jt, &attached, &params, &ctx).map_err(|e| e.to_string())?;
    let documents = created
        .job_environment_documents
        .clone()
        .unwrap_or_else(|| {
            vec![Document::JobTemplate; created.job_environments.iter().flatten().count()]
        });
    Ok(Submitted {
        job: created,
        documents,
        params,
    })
}

fn submit_ok(jt_src: &str, env_srcs: &[&str]) -> Submitted {
    submit(jt_src, env_srcs).unwrap_or_else(|e| panic!("submission failed:\n{e}"))
}

fn step<'a>(job: &'a Job, name: &str) -> &'a Step {
    job.steps.iter().find(|s| s.name == name).unwrap()
}

fn session(tmp: &TempDir, params: &JobParameterValues, rules: Vec<PathMappingRule>) -> Session {
    // `new_for_test` does not create its embedded-files directory.
    std::fs::create_dir_all(tmp.path().join("embedded_files")).unwrap();
    let mut s = Session::new_for_test(tmp.path().to_path_buf()).with_profile(
        ModelProfile::new(openjd_model::types::SpecificationRevision::V2023_09).with_extensions(
            [
                ModelExtension::EnvParams,
                ModelExtension::Expr,
                ModelExtension::WrapActions,
            ]
            .into_iter()
            .collect(),
        ),
    );
    s.set_job_parameter_values_for_test(params.clone());
    s.with_path_mapping(rules).unwrap()
}

/// A Session with no profile, Job Parameter values or path mapping rules,
/// and the directory it runs in, which must outlive it.
fn bare_session() -> (TempDir, Session) {
    let tmp = TempDir::new().unwrap();
    let session = Session::new_for_test(tmp.path().to_path_buf());
    (tmp, session)
}

fn rule(src: &str, dst: &str) -> PathMappingRule {
    PathMappingRule {
        source_path_format: PathFormat::Posix,
        source_path: src.to_string(),
        destination_path: dst.to_string(),
    }
}

/// Enter every Job Environment of `sub` with `step_name`'s values, run the
/// Step once, and exit the Environments in reverse. Returns every action's
/// stdout, in order, one trimmed line per action that printed.
async fn run_step(sub: &Submitted, step_name: &str, rules: Vec<PathMappingRule>) -> Vec<String> {
    let tmp = TempDir::new().unwrap();
    let mut session = session(&tmp, &sub.params, rules);
    let step = step(&sub.job, step_name);
    let mut out = Vec::new();
    let mut ids = Vec::new();
    for (env, doc) in sub
        .job
        .job_environments
        .iter()
        .flatten()
        .zip(&sub.documents)
    {
        let values = step.environment_parameters_for(doc, &env.name);
        let (id, stdout) = session
            .enter_environment_with_output(env, &entry_table(env, None, values), None, None)
            .await
            .unwrap_or_else(|e| panic!("entering '{}' failed: {e}", env.name));
        out.push(stdout);
        ids.push(id);
    }
    let result = session
        .run_task(&step.name, &step.script, None, &step.resolved_symtab, None)
        .await
        .unwrap();
    out.push(result.stdout);
    for id in ids.iter().rev() {
        out.push(
            session
                .exit_environment(id, None, false, None)
                .await
                .unwrap(),
        );
    }
    out.iter()
        .flat_map(|s| s.lines())
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// One Job Environment that uses its parameters in every place a
/// declaring Environment may: `variables`, script `let`, `onEnter`,
/// `onExit`, and an embedded file.
const LICENSE: &str = r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: J
parameterDefinitions:
- {name: Seats, type: INT, default: 4}
jobEnvironments:
- name: License
  envParameterDefinitions:
  - {name: Count, type: INT, default: "{{Param.Seats}}"}
  - {name: Server, type: STRING, default: lic.example.com}
  variables:
    LIC_COUNT: "{{Env.Param.Count}}"
  script:
    let: ["twice = Env.Param.Count * 2"]
    embeddedFiles:
    - name: Cfg
      type: TEXT
      data: "server={{Env.Param.Server}}"
    actions:
      onEnter:
        command: sh
        args: ["-c", "echo enter count={{Env.Param.Count}} raw={{Env.RawParam.Count}} twice={{twice}} var=$LIC_COUNT file=$(cat {{Env.File.Cfg}})"]
      onExit:
        command: sh
        args: ["-c", "echo exit count={{Env.Param.Count}} server={{Env.Param.Server}}"]
steps:
- name: Default
  script: {actions: {onRun: {command: sh, args: ["-c", "echo task var=$LIC_COUNT"]}}}
- name: Override
  dependencies:
  - environment: License
    parameters: {Count: 9, Server: other.example.com}
  script: {actions: {onRun: {command: sh, args: ["-c", "echo task var=$LIC_COUNT"]}}}
"#;

/// `maxLength: 13` fits the unmapped `/mnt/src/data` but not the mapped
/// `/mnt/destination/data`; path mapping on the Worker Host does not
/// re-check constraints (§4.5 item 3). Every LIST[PATH] element is mapped
/// on its own.
const PATHS: &str = r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: J
jobEnvironments:
- name: Mounts
  envParameterDefinitions:
  - {name: Dir, type: PATH, maxLength: 13, default: /mnt/src/data}
  - {name: Dirs, type: "LIST[PATH]", default: [/mnt/src/a, /other/b, /mnt/src/c]}
  script:
    actions:
      onEnter:
        command: sh
        args:
        - "-c"
        - "echo dir={{Env.Param.Dir}} raw={{Env.RawParam.Dir}} dirs={{ Env.Param.Dirs[0] }},{{ Env.Param.Dirs[1] }},{{ Env.Param.Dirs[2] }} rawdirs={{ Env.RawParam.Dirs[0] }},{{ Env.RawParam.Dirs[1] }},{{ Env.RawParam.Dirs[2] }} n={{ len(Env.Param.Dirs) }}"
steps:
- name: S
  script: {actions: {onRun: {command: "true"}}}
"#;

/// A Job Template whose Job Environment `Mounts` echoes `Env.Param` and
/// `Env.RawParam` of its PATH `Dir` and LIST[PATH] `Dirs` through
/// operations only one of `path` and `string` has.
const PATH_TYPES: &str = r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: J
jobEnvironments:
- name: Mounts
  envParameterDefinitions:
  - {name: Dir, type: PATH, default: /mnt/src/data}
  - {name: Dirs, type: "LIST[PATH]", default: [/mnt/src/a]}
  script:
    actions:
      onEnter:
        command: sh
        args: ["-c", "echo {{ Env.Param.Dir / 'x' }} {{ Env.RawParam.Dir.upper() }} {{ Env.RawParam.Dirs[0].upper() }} {{ Env.Param.Dirs[0] / 'z' }}"]
steps:
- name: S
  script: {actions: {onRun: {command: "true"}}}
"#;

const CONDA_ENV: &str = r#"
specificationVersion: environment-2023-09
extensions: [ENV_PARAMS, EXPR]
environment:
  name: Conda
  envParameterDefinitions:
  - {name: Packages, type: STRING, default: "python=3.11"}
  - {name: Channel, type: STRING, default: conda-forge}
  script:
    actions:
      onEnter:
        command: sh
        args: ["-c", "echo conda packages={{Env.Param.Packages}} channel={{Env.Param.Channel}}"]
"#;

const USES_CONDA: &str = r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: J
steps:
- name: Solve
  dependencies:
  - environment: Conda
    required: false
    parameters: {Packages: "colmap=3.11"}
  script: {actions: {onRun: {command: sh, args: ["-c", "echo solve"]}}}
- name: Plain
  script: {actions: {onRun: {command: sh, args: ["-c", "echo plain"]}}}
"#;

fn fs(s: &str) -> FormatString {
    FormatString::new(s).unwrap()
}

fn echo(text: &str) -> Action {
    Action {
        command: fs("sh"),
        args: Some(vec![fs("-c"), fs(&format!("echo {text}"))]),
        timeout: None,
        cancelation: None,
    }
}

/// An action that exits with `code`.
fn exits(code: u8) -> Action {
    Action {
        command: fs("sh"),
        args: Some(vec![fs("-c"), fs(&format!("exit {code}"))]),
        timeout: None,
        cancelation: None,
    }
}

fn env(name: &str, actions: EnvironmentActions) -> Environment {
    Environment {
        name: name.to_string(),
        description: None,
        script: Some(EnvironmentScript {
            let_bindings: None,
            actions,
            embedded_files: None,
        }),
        variables: None,
        resolved_symtab: crate::symbol_tables::empty_symbol_table(),
    }
}

fn on_enter(action: Action) -> EnvironmentActions {
    EnvironmentActions {
        on_enter: Some(action),
        on_wrap_env_enter: None,
        on_wrap_task_run: None,
        on_wrap_env_exit: None,
        on_exit: None,
    }
}

/// Hand-built values: one STRING parameter `name` with value `value`.
fn string_values(environment: &str, name: &str, value: &str) -> EnvironmentParameterValues {
    EnvironmentParameterValues {
        document: Document::JobTemplate,
        environment: environment.to_string(),
        values: SerializedSymbolTable::from_value(serde_json::json!([
            {"name": name, "type": "string", "value": value}
        ])),
    }
}

/// The error for a reference to `Env.Param.Tag` where it is not bound.
const TAG_UNDEFINED: &str =
    "argument: Undefined variable: 'Env.Param.Tag'.\n  Env.Param.Tag\n  ~~~~~~~~~~^~~";

fn format_error(err: SessionError) -> String {
    match err {
        SessionError::FormatString { context, reason } => format!("{context}: {reason}"),
        other => panic!("expected a FormatString error, got {other:?}"),
    }
}

/// Template validation rejects these references, so the runtime checks
/// below use hand-built Environments: a Task, and a later Environment,
/// cannot read an entered Environment's `Env.Param.*` (§4 `Env.*` scope).
async fn neither_a_task_nor_another_environment_sees_an_environments_values() {
    let (_tmp, mut session) = bare_session();
    let a = env("A", on_enter(echo("A={{Env.Param.Tag}}")));
    let values = string_values("A", "Tag", "a");
    let (_, out) = session
        .enter_environment_with_output(&a, &entry_table(&a, None, Some(&values)), None, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "A=a");

    let err = session
        .run_task(
            "S",
            &task("{{Env.Param.Tag}}"),
            None,
            &crate::symbol_tables::empty_symbol_table(),
            None,
        )
        .await
        .expect_err("a Task must not see Env.Param.*");
    assert_eq!(format_error(err), TAG_UNDEFINED);
    session.clear_ending_only().unwrap();

    let b = env("B", on_enter(echo("{{Env.RawParam.Tag}}")));
    let err = session
        .enter_environment(&b, &b.resolved_symtab, None, None)
        .await
        .expect_err("another Environment must not see A's Env.RawParam.*");
    assert_eq!(
        format_error(err),
        "argument: Undefined variable: 'Env.RawParam.Tag'.\n  Env.RawParam.Tag\n  ~~~~~~~~~~~~~^~~"
    );
}

/// A wrap hook does not see the wrapped Environment's values, even when it
/// names them (template validation rejects that; this pins the runtime).
async fn a_wrap_hook_does_not_see_the_wrapped_environments_values() {
    let (_tmp, mut session) = bare_session();
    let wrap = env(
        "Wrap",
        actions(None, Some(echo("hook {{Env.Param.Tag}}")), None, None, None),
    );
    session
        .enter_environment(&wrap, &wrap.resolved_symtab, None, None)
        .await
        .unwrap();
    let inner = env("Inner", on_enter(echo("inner {{Env.Param.Tag}}")));
    let values = string_values("Inner", "Tag", "t");
    let err = session
        .enter_environment(
            &inner,
            &entry_table(&inner, None, Some(&values)),
            None,
            None,
        )
        .await
        .expect_err("the hook must not see Inner's Env.Param.Tag");
    assert_eq!(format_error(err), TAG_UNDEFINED);
}

/// Enter `E` with `table`, a transport symbol table holding Environment
/// parameter entries, and return the rejection's message.
async fn enter_err(table: serde_json::Value) -> String {
    let (_tmp, mut session) = bare_session();
    let e = env("E", on_enter(echo("x")));
    let err = session
        .enter_environment(
            &e,
            &SerializedSymbolTable::from_value(table),
            Some("e"),
            None,
        )
        .await
        .expect_err("expected the values to be rejected");
    // Rejected before any state is recorded.
    assert_eq!(session.state(), SessionState::Ready);
    assert!(session.environments_entered().is_empty());
    assert!(
        matches!(err, SessionError::InvalidEnvironmentParameters { .. }),
        "unexpected error {err:?}"
    );
    assert_identifier_is_free(&mut session, &e, "rejected values").await;
    err.to_string()
}

/// The identifier `e` is not recorded: entering `env` under it again
/// without values succeeds.
async fn assert_identifier_is_free(session: &mut Session, env: &Environment, case: &str) {
    let again = session
        .enter_environment(env, &env.resolved_symtab, Some("e"), None)
        .await;
    assert!(again.is_ok(), "{case}: re-entering under 'e': {again:?}");
}

/// The onWrapTaskRun and onWrapEnvExit hooks, like onWrapEnvEnter, do not
/// see the wrapped Environment's values.
async fn the_task_and_exit_wrap_hooks_do_not_see_the_wrapped_environments_values() {
    let (_tmp, mut session) = bare_session();
    let wrap = env(
        "Wrap",
        actions(
            None,
            None,
            Some(echo("task-hook {{Env.Param.Tag}}")),
            Some(echo("exit-hook {{Env.Param.Tag}}")),
            None,
        ),
    );
    session
        .enter_environment(&wrap, &wrap.resolved_symtab, None, None)
        .await
        .unwrap();
    let mut inner = env("Inner", on_enter(echo("inner {{Env.Param.Tag}}")));
    inner.script.as_mut().unwrap().actions.on_exit = Some(echo("inner-exit {{Env.Param.Tag}}"));
    let values = string_values("Inner", "Tag", "t");
    let (inner_id, out) = session
        .enter_environment_with_output(
            &inner,
            &entry_table(&inner, None, Some(&values)),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.trim(), "inner t");

    let err = session
        .run_task(
            "S",
            &task("task"),
            None,
            &crate::symbol_tables::empty_symbol_table(),
            None,
        )
        .await
        .expect_err("onWrapTaskRun must not see Inner's Env.Param.Tag");
    assert_eq!(format_error(err), TAG_UNDEFINED);
    session.clear_ending_only().unwrap();

    let err = session
        .exit_environment(&inner_id, None, true, None)
        .await
        .expect_err("onWrapEnvExit must not see Inner's Env.Param.Tag");
    assert_eq!(format_error(err), TAG_UNDEFINED);
}

fn values(environment: &str, table: serde_json::Value) -> EnvironmentParameterValues {
    EnvironmentParameterValues {
        document: Document::JobTemplate,
        environment: environment.to_string(),
        values: SerializedSymbolTable::from_value(table),
    }
}

const INVALID: &str = "Environment 'E': invalid Environment parameter values: ";

fn actions(
    on_enter: Option<Action>,
    on_wrap_env_enter: Option<Action>,
    on_wrap_task_run: Option<Action>,
    on_wrap_env_exit: Option<Action>,
    on_exit: Option<Action>,
) -> EnvironmentActions {
    EnvironmentActions {
        on_enter,
        on_wrap_env_enter,
        on_wrap_task_run,
        on_wrap_env_exit,
        on_exit,
    }
}

/// Enter a wrapping Environment `W` with `Mode=w` and the given hooks.
async fn enter_wrapper(session: &mut Session, hooks: EnvironmentActions) {
    let w = env("W", hooks);
    let values = string_values("W", "Mode", "w");
    session
        .enter_environment(&w, &entry_table(&w, None, Some(&values)), None, None)
        .await
        .unwrap();
}

fn task(text: &str) -> StepScript {
    StepScript {
        let_bindings: None,
        actions: StepActions { on_run: echo(text) },
        embedded_files: None,
    }
}

const MODE_UNDEFINED: &str =
    "Undefined variable: 'Env.Param.Mode'.\n  Env.Param.Mode\n  ~~~~~~~~~~^~~~";
const MODE_UNDEFINED_TAG: &str = "Undefined variable: 'Env.Param.Mode'. Did you mean: \
                                  Env.Param.Tag\n  Env.Param.Mode\n  ~~~~~~~~~~^~~~";

/// While a wrapping Environment with values is entered, a Task's onRun,
/// whether wrapped or not, does not see the wrapper's values.
async fn a_task_does_not_see_an_active_wrappers_values() {
    for (hooks, prefix) in [
        (
            actions(
                None,
                None,
                Some(echo("hook {{Env.Param.Mode}}")),
                None,
                None,
            ),
            "Failed to resolve wrapped task command: Failed to resolve argument: ",
        ),
        (
            actions(None, Some(echo("hook")), None, None, None),
            "Failed to resolve argument: ",
        ),
    ] {
        let (_tmp, mut session) = bare_session();
        enter_wrapper(&mut session, hooks).await;
        let err = session
            .run_task(
                "S",
                &task("{{Env.Param.Mode}}"),
                None,
                &crate::symbol_tables::empty_symbol_table(),
                None,
            )
            .await
            .expect_err("a Task must not see W's Env.Param.Mode");
        assert_eq!(err.to_string(), format!("{prefix}{MODE_UNDEFINED}"));
    }
}

/// While a wrapping Environment with values is entered, an inner
/// Environment's own onEnter, onExit, and `variables`, wrapped or not, do
/// not see the wrapper's values.
async fn an_inner_environment_does_not_see_an_active_wrappers_values() {
    let inner_values = string_values("Inner", "Tag", "t");
    let reads_mode = echo("{{Env.Param.Mode}}");

    // onEnter, wrapped by onWrapEnvEnter and unwrapped.
    for (hooks, prefix) in [
        (
            actions(
                None,
                Some(echo("hook {{Env.Param.Mode}}")),
                None,
                None,
                None,
            ),
            "Failed to resolve wrapped onEnter command: Failed to resolve argument: ",
        ),
        (
            actions(None, None, Some(echo("hook")), None, None),
            "Failed to resolve argument: ",
        ),
    ] {
        let (_tmp, mut session) = bare_session();
        enter_wrapper(&mut session, hooks).await;
        let inner = env("Inner", on_enter(reads_mode.clone()));
        let err = session
            .enter_environment(
                &inner,
                &entry_table(&inner, None, Some(&inner_values)),
                None,
                None,
            )
            .await
            .expect_err("an inner onEnter must not see W's values");
        assert_eq!(err.to_string(), format!("{prefix}{MODE_UNDEFINED_TAG}"));
    }

    // onExit, wrapped by onWrapEnvExit and unwrapped.
    for (hooks, prefix) in [
        (
            actions(
                None,
                None,
                None,
                Some(echo("hook {{Env.Param.Mode}}")),
                None,
            ),
            "Failed to resolve wrapped onExit command: Failed to resolve argument: ",
        ),
        (
            actions(None, None, Some(echo("hook")), None, None),
            "Failed to resolve argument: ",
        ),
    ] {
        let (_tmp, mut session) = bare_session();
        enter_wrapper(&mut session, hooks).await;
        let inner = env(
            "Inner",
            actions(Some(echo("in")), None, None, None, Some(reads_mode.clone())),
        );
        let (id, _) = session
            .enter_environment_with_output(
                &inner,
                &entry_table(&inner, None, Some(&inner_values)),
                None,
                None,
            )
            .await
            .unwrap();
        let err = session
            .exit_environment(&id, None, false, None)
            .await
            .expect_err("an inner onExit must not see W's values");
        assert_eq!(err.to_string(), format!("{prefix}{MODE_UNDEFINED_TAG}"));
    }

    // variables.
    let (_tmp, mut session) = bare_session();
    enter_wrapper(
        &mut session,
        actions(None, None, Some(echo("hook")), None, None),
    )
    .await;
    let mut inner = env("Inner", on_enter(echo("in")));
    inner.variables = Some(std::collections::HashMap::from([(
        "X".to_string(),
        fs("{{Env.Param.Mode}}"),
    )]));
    let err = session
        .enter_environment(
            &inner,
            &entry_table(&inner, None, Some(&inner_values)),
            None,
            None,
        )
        .await
        .expect_err("inner variables must not see W's values");
    assert_eq!(
        err.to_string(),
        format!("Failed to resolve env var 'X': {MODE_UNDEFINED_TAG}")
    );
}

// ────────────────────────────────────────────────────────────────────
// Defaults, per-Step values, and the values stored at entry
// ────────────────────────────────────────────────────────────────────

/// A Step that names no entry takes every default; a Step's entry overrides
/// them for that Step only.
#[tokio::test]
async fn a_steps_entry_overrides_the_defaults_for_that_step_only() {
    let sub = submit_ok(LICENSE, &[]);
    assert_eq!(
        run_step(&sub, "Default", vec![]).await,
        [
            "enter count=4 raw=4 twice=8 var=4 file=server=lic.example.com",
            "task var=4",
            "exit count=4 server=lic.example.com",
        ]
    );
    assert_eq!(
        run_step(&sub, "Override", vec![]).await,
        [
            "enter count=9 raw=9 twice=18 var=9 file=server=other.example.com",
            "task var=9",
            "exit count=9 server=other.example.com",
        ]
    );
}

/// One Session runs two Steps whose values for the same Environment differ:
/// it exits the Environment entered with the first Step's values and enters
/// it again with the second's, and each entry binds only its own values,
/// through its `onEnter`, the Task and its `onExit` (Template Schemas
/// §3.2.2: values that differ mean the Environment is entered again).
#[tokio::test]
async fn one_session_reenters_an_environment_with_each_steps_values() {
    let sub = submit_ok(LICENSE, &[]);
    let (first, second) = (step(&sub.job, "Default"), step(&sub.job, "Override"));
    assert!(
        !first.environment_parameters_equal(second),
        "the Steps' values differ, so a scheduler enters License again"
    );
    let tmp = TempDir::new().unwrap();
    let mut session = session(&tmp, &sub.params, vec![]);
    let env = sub.job.job_environments.iter().flatten().next().unwrap();
    let mut out = Vec::new();
    for step in [first, second, first] {
        let values = step.environment_parameters_for(&sub.documents[0], &env.name);
        let (id, stdout) = session
            .enter_environment_with_output(env, &entry_table(env, None, values), None, None)
            .await
            .unwrap();
        out.push(stdout);
        let result = session
            .run_task(&step.name, &step.script, None, &step.resolved_symtab, None)
            .await
            .unwrap();
        out.push(result.stdout);
        // Keep the Session running, as a worker does between Steps.
        out.push(
            session
                .exit_environment(&id, None, true, None)
                .await
                .unwrap(),
        );
    }
    let lines: Vec<&str> = out.iter().flat_map(|s| s.lines()).map(str::trim).collect();
    assert_eq!(
        lines,
        [
            "enter count=4 raw=4 twice=8 var=4 file=server=lic.example.com",
            "task var=4",
            "exit count=4 server=lic.example.com",
            "enter count=9 raw=9 twice=18 var=9 file=server=other.example.com",
            "task var=9",
            "exit count=9 server=other.example.com",
            "enter count=4 raw=4 twice=8 var=4 file=server=lic.example.com",
            "task var=4",
            "exit count=4 server=lic.example.com",
        ]
    );
}

/// The onExit binds the values the Environment was entered with, even
/// though `exit_environment` takes no values and the caller passes no
/// table (How Jobs Are Run, Environment Parameters: the Session keeps the
/// values until it exits).
#[tokio::test]
async fn on_exit_reuses_the_values_stored_at_entry() {
    let sub = submit_ok(LICENSE, &[]);
    let tmp = TempDir::new().unwrap();
    let mut session = session(&tmp, &sub.params, vec![]);
    let env = &sub.job.job_environments.as_ref().unwrap()[0];
    let values =
        step(&sub.job, "Override").environment_parameters_for(&Document::JobTemplate, "License");
    let (id, _) = session
        .enter_environment_with_output(env, &entry_table(env, None, values), Some("lic"), None)
        .await
        .unwrap();
    assert_eq!(id, "lic");
    let out = session
        .exit_environment(&id, None, false, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "exit count=9 server=other.example.com");
}

/// The onExit binds the values the Environment was entered with, not the
/// Environment parameter symbols of a symbol table `exit_environment` is given;
/// the symbol table's other symbols are used.
#[tokio::test]
async fn on_exit_ignores_the_environment_parameter_symbols_of_the_exit_symbol_table() {
    let (_tmp, mut session) = bare_session();
    let e = env(
        "E",
        actions(
            None,
            None,
            None,
            None,
            Some(echo(
                "exit {{Env.Param.Tag}} {{Env.RawParam.Tag}} {{Job.Name}}",
            )),
        ),
    );
    let values = string_values("E", "Tag", "entered");
    session
        .enter_environment(&e, &entry_table(&e, None, Some(&values)), Some("e"), None)
        .await
        .unwrap();
    let exit_table = SerializedSymbolTable::from_value(serde_json::json!([
        {"name": "Env.Param.Tag", "type": "string", "value": "other"},
        {"name": "Env.RawParam.Tag", "type": "string", "value": "other"},
        {"name": "Job.Name", "type": "string", "value": "J"},
    ]));
    let out = session
        .exit_environment(&"e".to_string(), Some(&exit_table), false, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "exit entered entered J");
}

/// An exit-time symbol table cannot add an Environment parameter symbol the
/// Environment was not entered with: a stored value would hide one of the
/// same name, so this uses a name that was never entered.
#[tokio::test]
async fn on_exit_does_not_bind_an_environment_parameter_symbol_of_the_exit_symbol_table() {
    for (case, entered, hint) in [
        ("entered with values", true, " Did you mean: Env.Param.Tag"),
        ("entered without values", false, ""),
    ] {
        let (_tmp, mut session) = bare_session();
        let e = env(
            "E",
            actions(
                None,
                None,
                None,
                None,
                Some(echo("exit {{Env.Param.Other}}")),
            ),
        );
        let values = string_values("E", "Tag", "t");
        let table = if entered {
            entry_table(&e, None, Some(&values))
        } else {
            e.resolved_symtab.clone()
        };
        session
            .enter_environment(&e, &table, Some("e"), None)
            .await
            .unwrap();
        let exit_table = SerializedSymbolTable::from_value(serde_json::json!([
            {"name": "Env.RawParam.Other", "type": "string", "value": "injected"},
            {"name": "Env.Param.Other", "type": "string", "value": "injected"},
        ]));
        let err = session
            .exit_environment(&"e".to_string(), Some(&exit_table), false, None)
            .await
            .expect_err(case);
        assert_eq!(
            format_error(err),
            format!(
                "argument: Undefined variable: 'Env.Param.Other'.{hint}\n  Env.Param.Other\n  \
                 ~~~~~~~~~~^~~~~"
            ),
            "{case}"
        );
    }
}

/// The stored values go with the exited Environment: an Environment entered
/// again under the same identifier without values binds none, in its
/// `onEnter` or its `onExit`.
#[tokio::test]
async fn an_identifier_entered_again_without_values_binds_none() {
    let (_tmp, mut session) = bare_session();
    let e = env(
        "E",
        actions(None, None, None, None, Some(echo("exit {{Env.Param.Tag}}"))),
    );
    let values = string_values("E", "Tag", "t");
    session
        .enter_environment(&e, &entry_table(&e, None, Some(&values)), Some("e"), None)
        .await
        .unwrap();
    let out = session
        .exit_environment(&"e".to_string(), None, true, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "exit t");
    session
        .enter_environment(&e, &e.resolved_symtab, Some("e"), None)
        .await
        .unwrap();
    let err = session
        .exit_environment(&"e".to_string(), None, false, None)
        .await
        .expect_err("no values are stored for the second entry");
    assert_eq!(
        format_error(err),
        "argument: Undefined variable: 'Env.Param.Tag'.\n  Env.Param.Tag\n  ~~~~~~~~~~^~~"
    );
}

/// An Environment entered with no Environment parameter symbols in its
/// symbol table binds none, and does not drop those of another entered
/// Environment: each keeps its own.
#[tokio::test]
async fn an_environment_with_no_parameters_binds_none_and_keeps_the_others_values() {
    let (_tmp, mut session) = bare_session();
    let a = env(
        "A",
        actions(None, None, None, None, Some(echo("A {{Env.Param.Tag}}"))),
    );
    let values = string_values("A", "Tag", "a");
    session
        .enter_environment(&a, &entry_table(&a, None, Some(&values)), Some("a"), None)
        .await
        .unwrap();
    let plain = env(
        "Plain",
        actions(None, None, None, None, Some(echo("plain {{Job.Name}}"))),
    );
    let job_table = SerializedSymbolTable::from_value(serde_json::json!([
        {"name": "Job.Name", "type": "string", "value": "J"},
    ]));
    session
        .enter_environment(&plain, &job_table, Some("plain"), None)
        .await
        .unwrap();
    let uses = env("Uses", on_enter(echo("{{Env.RawParam.Tag}}")));
    let err = session
        .enter_environment(&uses, &job_table, None, None)
        .await
        .expect_err("no Environment parameter symbols are bound");
    assert_eq!(
        format_error(err),
        "argument: Undefined variable: 'Env.RawParam.Tag'.\n  Env.RawParam.Tag\n  ~~~~~~~~~~~~~^~~"
    );
    session.clear_ending_only().unwrap();
    // `Uses` failed its action and stays entered; exit it first.
    let uses_id = session.environments_entered().last().unwrap().clone();
    session
        .exit_environment(&uses_id, None, true, None)
        .await
        .unwrap();
    let out = session
        .exit_environment(&"plain".to_string(), None, true, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "plain J");
    let out = session
        .exit_environment(&"a".to_string(), None, true, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "A a");
}

/// A failed onEnter leaves the Environment entered (as before ENV_PARAMS),
/// with its values stored, and its onExit binds them.
#[tokio::test]
async fn after_a_failed_on_enter_the_on_exit_still_binds_the_values() {
    let (_tmp, mut session) = bare_session();
    let e = env(
        "E",
        actions(
            Some(exits(3)),
            None,
            None,
            None,
            Some(echo("exit {{Env.Param.Tag}}")),
        ),
    );
    let values = string_values("E", "Tag", "t");
    let err = session
        .enter_environment(&e, &entry_table(&e, None, Some(&values)), Some("e"), None)
        .await
        .expect_err("onEnter fails");
    assert!(
        matches!(err, SessionError::EnvironmentScriptFailed { .. }),
        "unexpected error {err:?}"
    );
    let out = session
        .exit_environment(&"e".to_string(), None, false, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "exit t");
}

/// A resolved symbol table whose other entries do not deserialize fails
/// the action after the Environment is recorded with its values, and its
/// onExit binds them. The exit passes a symbol table that deserializes: one with
/// no symbol table would resolve against the bad symbol table stored at enter and fail
/// too.
#[tokio::test]
async fn after_a_bad_symbol_table_the_on_exit_still_binds_the_values() {
    let (_tmp, mut session) = bare_session();
    let e = env(
        "E",
        actions(
            Some(echo("enter")),
            None,
            None,
            None,
            Some(echo("exit {{Env.Param.Tag}}")),
        ),
    );
    let values = string_values("E", "Tag", "t");
    let bad_symtab = SerializedSymbolTable::from_value(serde_json::json!([
        {"name": "Param.N", "type": "int", "value": "x"}
    ]));
    let err = session
        .enter_environment(
            &e,
            &entry_table(&e, Some(&bad_symtab), Some(&values)),
            Some("e"),
            None,
        )
        .await
        .expect_err("the symbol table does not deserialize");
    assert_eq!(
        err.to_string(),
        "Failed to deserialize resolved_symtab: SerializedSymbolTable: Cannot convert 'x' to \
         int: invalid digit found in string"
    );
    assert_eq!(session.environments_entered(), ["e"]);
    let empty_symtab = SerializedSymbolTable::from_symtab(&openjd_expr::SymbolTable::new());
    let out = session
        .exit_environment(&"e".to_string(), Some(&empty_symtab), false, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "exit t");
}

/// Stored values are dropped when the Environment is exited, even when its
/// onExit fails; a failure resolving `variables` after the Environment is
/// recorded fails the action and leaves it entered, with its values, for the
/// caller to exit.
#[tokio::test]
async fn stored_values_follow_the_environment_through_failures() {
    let (_tmp, mut session) = bare_session();
    let e = env(
        "E",
        actions(Some(echo("in")), None, None, None, Some(exits(2))),
    );
    let values = string_values("E", "Tag", "t");
    session
        .enter_environment(&e, &entry_table(&e, None, Some(&values)), Some("e"), None)
        .await
        .unwrap();
    session
        .exit_environment(&"e".to_string(), None, true, None)
        .await
        .expect_err("onExit fails");
    assert!(session.environments_entered().is_empty());

    let (_tmp, mut session) = bare_session();
    let mut v = env("V", on_enter(echo("in")));
    v.variables = Some(std::collections::HashMap::from([(
        "X".to_string(),
        fs("{{Env.Param.Missing}}"),
    )]));
    let values = string_values("V", "Tag", "t");
    let err = session
        .enter_environment(&v, &entry_table(&v, None, Some(&values)), Some("v"), None)
        .await
        .expect_err("variables fail");
    assert_eq!(
        err.to_string(),
        "Failed to resolve env var 'X': Undefined variable: 'Env.Param.Missing'.\n  \
         Env.Param.Missing\n  ~~~~~~~~~~^~~~~~~"
    );
    assert_eq!(session.state(), SessionState::ReadyEnding);
    assert_eq!(
        session.action_status().map(|s| s.state),
        Some(ActionState::Failed)
    );
    assert_eq!(session.environments_entered(), ["v".to_string()]);
}

/// `enter_environment` and `enter_environment_with_output` with `None` for
/// the values behave alike, and neither binds `Env.Param.*`.
#[tokio::test]
async fn entering_without_values_binds_no_env_param_symbols() {
    let (_tmp, mut session) = bare_session();
    let plain = env("Plain", on_enter(echo("plain")));
    session
        .enter_environment(&plain, &plain.resolved_symtab, None, None)
        .await
        .unwrap();
    let (_, out) = session
        .enter_environment_with_output(&plain, &plain.resolved_symtab, None, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "plain");

    let uses = env("Uses", on_enter(echo("{{Env.Param.X}}")));
    let err = session
        .enter_environment(&uses, &uses.resolved_symtab, None, None)
        .await
        .expect_err("Env.Param.X is unbound without values");
    assert_eq!(
        format_error(err),
        "argument: Undefined variable: 'Env.Param.X'.\n  Env.Param.X\n  ~~~~~~~~~~^"
    );
}

/// `enter_environment_with_output` and `enter_environment` take the same
/// values: each binds `Env.Param.*` and `Env.RawParam.*` for the
/// Environment's `variables` and `onEnter` and stores the values, and
/// `enter_environment_with_output` also returns the `onEnter` stdout.
#[tokio::test]
async fn both_enter_functions_bind_the_values_and_only_with_output_returns_stdout() {
    let tagged = |name: &str| {
        let mut e = env(
            name,
            on_enter(echo("enter {{Env.Param.Tag}} {{Env.RawParam.Tag}}")),
        );
        e.variables = Some(std::collections::HashMap::from([(
            format!("{name}_TAG"),
            fs("{{Env.Param.Tag}}"),
        )]));
        e
    };
    let (_tmp, mut session) = bare_session();

    let with_output = tagged("WithOutput");
    let with_output_values = string_values("WithOutput", "Tag", "o");
    let (_, out) = session
        .enter_environment_with_output(
            &with_output,
            &entry_table(&with_output, None, Some(&with_output_values)),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.trim(), "enter o o");

    let plain = tagged("Plain");
    let plain_values = string_values("Plain", "Tag", "p");
    session
        .enter_environment(
            &plain,
            &entry_table(&plain, None, Some(&plain_values)),
            None,
            None,
        )
        .await
        .unwrap();

    let vars = session.evaluate_env_vars(None);
    assert_eq!(vars["WithOutput_TAG"].as_deref(), Some("o"));
    assert_eq!(vars["Plain_TAG"].as_deref(), Some("p"));
}

// ────────────────────────────────────────────────────────────────────
// PATH and LIST[PATH] (§4.5 item 3): mapped in Env.Param, raw in Env.RawParam
// ────────────────────────────────────────────────────────────────────

/// `Env.Param` of a PATH or LIST[PATH] value is mapped with the Session's
/// rules, and `Env.RawParam` is the value as given; `Env.Param` of a PATH is
/// a `path` and `Env.RawParam` a `string`, and for a LIST[PATH] a
/// `list[path]` and a `list[string]` (§7.3.1). Each row submits a Job
/// Template, runs its Step `S` with one rule, and expects the actions'
/// output.
#[test]
fn path_values_are_mapped_in_env_param_and_raw_in_env_raw_param() {
    type Row<'a> = (&'a str, PathMappingRule, Vec<&'a str>);
    let rows: Vec<(&str, Row)> = vec![
        (
            "mapped in Env.Param, raw in Env.RawParam",
            (
                PATHS,
                rule("/mnt/src", "/mnt/destination"),
                vec![
                    "dir=/mnt/destination/data raw=/mnt/src/data \
                      dirs=/mnt/destination/a,/other/b,/mnt/destination/c \
                      rawdirs=/mnt/src/a,/other/b,/mnt/src/c n=3",
                ],
            ),
        ),
        // `upper()` exists only for a string, and `/` only for a path, so
        // each type is pinned.
        (
            "Env.Param of a PATH is a path and Env.RawParam a string",
            (
                PATH_TYPES,
                rule("/mnt/src", "/dst"),
                vec!["/dst/data/x /MNT/SRC/DATA /MNT/SRC/A /dst/a/z"],
            ),
        ),
    ];
    table(&rows, |(jt, mapping, expected)| {
        let sub = submit_ok(jt, &[]);
        assert_eq!(
            block_on(run_step(&sub, "S", vec![mapping.clone()])),
            *expected
        );
    });
}

/// A Job Environment with one parameter of each type an Environment
/// parameter may have (Template Schemas §4.5: every Job Parameter type
/// available with EXPR), each echoed through `Env.Param` and the
/// LIST[LIST[INT]] and LIST[PATH] ones through `Env.RawParam` at exit.
const EVERY_TYPE: &str = r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: J
jobEnvironments:
- name: All
  envParameterDefinitions:
  - {name: S, type: STRING, default: s}
  - {name: I, type: INT, default: 3}
  - {name: F, type: FLOAT, default: 1.5}
  - {name: B, type: BOOL, default: true}
  - {name: R, type: RANGE_EXPR, default: "1-3"}
  - {name: P, type: PATH, default: /mnt/src/p}
  - {name: LS, type: "LIST[STRING]", default: [a, b]}
  - {name: LI, type: "LIST[INT]", default: [1, 2]}
  - {name: LF, type: "LIST[FLOAT]", default: [1.5]}
  - {name: LB, type: "LIST[BOOL]", default: [true, false]}
  - {name: LP, type: "LIST[PATH]", default: [/mnt/src/q]}
  - {name: LLI, type: "LIST[LIST[INT]]", default: [[1, 2], [3]]}
  script:
    actions:
      onEnter:
        command: sh
        args: ["-c", "echo enter {{Env.Param.S}} {{Env.Param.I}} {{Env.Param.F}} {{Env.Param.B}} {{Env.Param.R}} {{Env.Param.P}} {{Env.Param.LS}} {{Env.Param.LI}} {{Env.Param.LF}} {{Env.Param.LB}} {{Env.Param.LP}} {{Env.Param.LLI}}"]
      onExit:
        command: sh
        args: ["-c", "echo exit {{Env.RawParam.LLI}} {{Env.RawParam.LP}}"]
steps:
- name: S
  script: {actions: {onRun: {command: "true"}}}
"#;

/// A value of every Environment parameter type is accepted and bound, with
/// PATH and LIST[PATH] mapped in `Env.Param` only.
#[tokio::test]
async fn a_value_of_every_parameter_type_is_bound() {
    let sub = submit_ok(EVERY_TYPE, &[]);
    assert_eq!(
        run_step(&sub, "S", vec![rule("/mnt/src", "/mnt/dst")]).await,
        vec![
            "enter s 3 1.5 true 1-3 /mnt/dst/p [a, b] [1, 2] [1.5] [true, false] [/mnt/dst/q] \
             [[1, 2], [3]]",
            "exit [[1, 2], [3]] [/mnt/src/q]",
        ]
    );
}

/// Path mapping is applied at each use with the Session's current rules,
/// as for `Param.*`: rules added after entry map the onExit's value, and
/// `Env.RawParam` is unchanged.
#[tokio::test]
async fn path_mapping_uses_the_rules_current_at_each_use() {
    let (_tmp, mut session) = bare_session();
    let mut e = env(
        "E",
        on_enter(echo("enter {{Env.Param.D}} {{Env.RawParam.D}}")),
    );
    e.script.as_mut().unwrap().actions.on_exit =
        Some(echo("exit {{Env.Param.D}} {{Env.RawParam.D}}"));
    let values = values(
        "E",
        serde_json::json!([{"name": "D", "type": "path", "value": "/src/x"}]),
    );
    let (id, out) = session
        .enter_environment_with_output(&e, &entry_table(&e, None, Some(&values)), None, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "enter /src/x /src/x");
    session
        .extend_path_mapping_rules(vec![rule("/src", "/dst")])
        .unwrap();
    let out = session
        .exit_environment(&id, None, false, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "exit /dst/x /src/x");
}

/// How `Env.Param` and `Env.RawParam` bind a PATH or LIST[PATH] value that
/// a rule matches or does not (Template Schemas §4.5 item 3). Each row
/// enters `E`, whose onEnter echoes the row's references, with the row's
/// path mapping rules and values table, and expects the row's output.
///
/// - `a_windows_submitted_path_is_mapped_by_a_windows_rule`: a PATH value is
///   stored as resolved, so a Windows path value reaches a POSIX worker
///   unchanged: mapped by a WINDOWS-source rule in `Env.Param`, unchanged in
///   `Env.RawParam`.
/// - `an_unmatched_value_with_a_backslash_is_bound_as_given`: a value is used
///   as given: a LIST[PATH] element and a PATH value that no rule matches, a
///   relative one or one with a backslash, are bound unchanged in
///   `Env.RawParam`, and the `string` text of each is kept (its
///   `count('\\')` is pinned, so a separator rewrite would show).
/// - `a_join_onto_an_empty_or_relative_value_follows_pathlib`: an empty or
///   relative PATH value is bound as given, so a path join onto it follows
///   pathlib (Expression Language §2.1.5): an empty operand gives the other
///   operand, and two give `.` (checked for the PATH value). Empty and
///   relative LIST[PATH] elements join the same way. A rule that matches
///   neither leaves them unmapped, while the element it matches is mapped,
///   and `Env.RawParam` keeps the empty value empty.
#[tokio::test]
async fn a_path_value_is_mapped_or_bound_as_given() {
    let windows_rule = PathMappingRule {
        source_path_format: PathFormat::Windows,
        source_path: r"C:\src".to_string(),
        destination_path: "/mnt/src".to_string(),
    };
    for (name, rules, text, table, expected) in [
        (
            "a_windows_submitted_path_is_mapped_by_a_windows_rule",
            vec![windows_rule],
            "'{{Env.Param.Dir}}' '{{Env.RawParam.Dir}}'",
            serde_json::json!([
                {"name": "Dir", "type": "path", "value": r"C:\src\data"},
            ]),
            r"/mnt/src/data C:\src\data",
        ),
        (
            "an_unmatched_value_with_a_backslash_is_bound_as_given",
            vec![rule("/mnt/src", "/dst")],
            "{{ Env.RawParam.Dirs[1].count('\\\\') }} {{ Env.RawParam.Dirs[2].count('\\\\') }} \
             {{ Env.RawParam.Dir.count('\\\\') }} {{ string(Env.Param.Dir).count('\\\\') }} \
             {{ Env.Param.Dirs[0] }} {{ Env.RawParam.Dirs[2] }}",
            serde_json::json!([
                {"name": "Dir", "type": "path", "value": "C:\\a\\b"},
                {"name": "Dirs", "type": "list[path]", "value": ["/mnt/src/a", "C:\\x\\y", "rel/z"]}
            ]),
            "2 0 2 2 /dst/a rel/z",
        ),
        (
            "a_join_onto_an_empty_or_relative_value_follows_pathlib",
            vec![rule("/mnt/src", "/dst")],
            "[{{ Env.Param.Dir / 'k' }}] [{{ path('k') / Env.Param.Dir }}] \
             [{{ Env.Param.Dir / '' }}] [{{ Env.Param.Rel / 'k' }}] \
             [{{ path('k') / Env.Param.Rel }}] [{{ Env.Param.Dirs[0] / 'k' }}] \
             [{{ path('k') / Env.Param.Dirs[0] }}] [{{ Env.Param.Dirs[1] / 'k' }}] \
             [{{ Env.Param.Dirs[2] / 'k' }}] [{{ Env.RawParam.Dir }}]",
            serde_json::json!([
                {"name": "Dir", "type": "path", "value": ""},
                {"name": "Rel", "type": "path", "value": "rel"},
                {"name": "Dirs", "type": "list[path]", "value": ["", "rel", "/mnt/src/a"]}
            ]),
            "[k] [k] [.] [rel/k] [k/rel] [k] [k] [rel/k] [/dst/a/k] []",
        ),
    ] {
        let (_tmp, session) = bare_session();
        let mut session = session.with_path_mapping(rules).unwrap();
        let (_, out) = session
            .enter_environment_with_output(
                &env("E", on_enter(echo(text))),
                &entry_table(
                    &env("E", on_enter(echo(text))),
                    None,
                    Some(&values("E", table)),
                ),
                None,
                None,
            )
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(out.trim(), expected, "{name}");
    }
}

// ────────────────────────────────────────────────────────────────────
// Attached Environments (§3.2.1)
// ────────────────────────────────────────────────────────────────────

/// An attached Environment takes the value its named entry supplies, and its
/// defaults for a Step that names no entry.
#[tokio::test]
async fn an_attached_environment_takes_the_value_its_named_entry_supplies() {
    let sub = submit_ok(USES_CONDA, &[CONDA_ENV]);
    assert_eq!(
        sub.documents,
        [Document::EnvironmentTemplate {
            index: 0,
            label: None
        }],
        "the combined Job holds the attachment"
    );
    assert_eq!(
        run_step(&sub, "Solve", vec![]).await,
        ["conda packages=colmap=3.11 channel=conda-forge", "solve"],
    );
    assert_eq!(
        run_step(&sub, "Plain", vec![]).await,
        ["conda packages=python=3.11 channel=conda-forge", "plain"],
    );
}

// ────────────────────────────────────────────────────────────────────
// Scope (§4, Env.*): each Environment sees only its own values
// ────────────────────────────────────────────────────────────────────

/// Two Environments that declare a parameter of the same name keep
/// separate values, each bound only in its own scope.
#[tokio::test]
async fn same_named_parameters_of_two_environments_stay_separate() {
    let jt = r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR]
name: J
jobEnvironments:
- name: A
  envParameterDefinitions: [{name: Tag, type: STRING, default: a-default}]
  script: {actions: {onEnter: {command: sh, args: ["-c", "echo A={{Env.Param.Tag}}"]}}}
- name: B
  envParameterDefinitions: [{name: Tag, type: STRING, default: b-default}]
  script: {actions: {onEnter: {command: sh, args: ["-c", "echo B={{Env.Param.Tag}}"]}}}
steps:
- name: S
  dependencies:
  - environment: B
    parameters: {Tag: b-step}
  script: {actions: {onRun: {command: "true"}}}
"#;
    let sub = submit_ok(jt, &[]);
    assert_eq!(
        run_step(&sub, "S", vec![]).await,
        ["A=a-default", "B=b-step"]
    );
}

/// No other scope sees an entered Environment's `Env.Param.*` and
/// `Env.RawParam.*` (§4 `Env.*` scope): not a Task, another Environment, the
/// wrap hooks of an outer Environment, or a Task and an inner Environment
/// while a wrapping Environment with values is entered. Template validation
/// rejects these references, so the cases use hand-built Environments.
#[tokio::test]
async fn no_other_scope_sees_an_environments_values() {
    neither_a_task_nor_another_environment_sees_an_environments_values().await;
    a_wrap_hook_does_not_see_the_wrapped_environments_values().await;
    the_task_and_exit_wrap_hooks_do_not_see_the_wrapped_environments_values().await;
    a_task_does_not_see_an_active_wrappers_values().await;
    an_inner_environment_does_not_see_an_active_wrappers_values().await;
}

/// A Task's own symbol table binds no Environment parameter symbols: every
/// `Env.Param.*` and `Env.RawParam.*` entry of the symbol table `run_task`
/// is given is dropped, whatever its form, as `exit_environment` drops
/// them, and the rest of the symbol table is bound as usual. A caller that
/// reuses an Environment's symbol table for a Task, values and all, puts
/// none of them in the Task's scope.
#[tokio::test]
async fn a_tasks_symbol_table_binds_no_environment_parameter_symbols() {
    let a = env("A", on_enter(echo("A={{Env.Param.Tag}}")));
    let base = SerializedSymbolTable::from_value(serde_json::json!([
        {"name": "Job.Name", "type": "string", "value": "J"},
    ]));
    let reused = string_values("A", "Tag", "a")
        .environment_symbol_table(&base)
        .unwrap();
    // A form `enter_environment` would reject is dropped the same way.
    let malformed = SerializedSymbolTable::from_value(serde_json::json!([
        {"name": "Env.Param.Tag", "type": "path", "value": "/a"},
        {"name": "Env.RawParam.Tag.X", "value": "no type"},
        {"name": "Job.Name", "type": "string", "value": "J"},
    ]));
    for (case, table) in [("reused", &reused), ("malformed", &malformed)] {
        let (_tmp, mut session) = bare_session();
        if case == "reused" {
            session
                .enter_environment(&a, &reused, None, None)
                .await
                .unwrap();
        }
        let result = session
            .run_task("S", &task("{{Job.Name}}"), None, table, None)
            .await
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        assert_eq!(result.stdout.trim(), "J", "{case}");
        for symbol in ["Env.Param.Tag", "Env.RawParam.Tag"] {
            let err = session
                .run_task("S", &task(&format!("{{{{{symbol}}}}}")), None, table, None)
                .await
                .expect_err("a Task must not see an Environment parameter symbol");
            let caret = format!("{}^~~", "~".repeat(symbol.len() - 3));
            assert_eq!(
                format_error(err),
                format!("argument: Undefined variable: '{symbol}'.\n  {symbol}\n  {caret}"),
                "{case}"
            );
            session.clear_ending_only().unwrap();
        }
    }
}

// ────────────────────────────────────────────────────────────────────
// RFC 0008 wrap hooks see the wrapping Environment's values
// ────────────────────────────────────────────────────────────────────

/// A wrapping Environment's hooks bind its own stored values, while the
/// wrapped action itself (`WrappedAction.*`) resolves in the wrapped
/// Environment's scope with that Environment's values. A mapped PATH
/// reaches the hooks and the wrapper's `variables` mapped, and a FLOAT
/// renders as written.
#[tokio::test]
async fn wrap_hooks_see_the_wrapping_environments_own_values() {
    let jt = r#"
specificationVersion: jobtemplate-2023-09
extensions: [ENV_PARAMS, EXPR, WRAP_ACTIONS]
name: J
jobEnvironments:
- name: Wrap
  envParameterDefinitions:
  - {name: Mode, type: STRING, default: wrap-default}
  - {name: Root, type: PATH, default: /mnt/src/root}
  - {name: Scale, type: FLOAT, default: "1.50"}
  variables:
    WRAP_ROOT: "{{Env.Param.Root}}|{{Env.RawParam.Root}}"
  script:
    actions:
      onEnter: {command: sh, args: ["-c", "echo wrap-enter {{Env.Param.Mode}} $WRAP_ROOT {{Env.Param.Scale}}"]}
      onWrapEnvEnter:
        command: sh
        args: ["-c", "echo hook-enter {{Env.Param.Mode}}; {{ WrappedAction.Command }} \"$@\"", "sh", "{{ WrappedAction.Args }}"]
      onWrapTaskRun:
        command: sh
        args: ["-c", "echo hook-task {{Env.RawParam.Mode}} {{Env.Param.Root}} {{Env.RawParam.Root}} {{Env.Param.Scale}}; {{ WrappedAction.Command }} \"$@\"", "sh", "{{ WrappedAction.Args }}"]
      onWrapEnvExit:
        command: sh
        args: ["-c", "echo hook-exit {{Env.Param.Mode}}; {{ WrappedAction.Command }} \"$@\"", "sh", "{{ WrappedAction.Args }}"]
- name: Inner
  envParameterDefinitions: [{name: Tag, type: STRING, default: inner-default}]
  script:
    actions:
      onEnter: {command: sh, args: ["-c", "echo inner-enter {{Env.Param.Tag}}"]}
      onExit: {command: sh, args: ["-c", "echo inner-exit {{Env.Param.Tag}}"]}
steps:
- name: S
  dependencies:
  - environment: Wrap
    parameters: {Mode: wrap-step}
  - environment: Inner
    parameters: {Tag: inner-step}
  script: {actions: {onRun: {command: sh, args: ["-c", "echo task"]}}}
"#;
    let sub = submit_ok(jt, &[]);
    assert_eq!(
        run_step(&sub, "S", vec![rule("/mnt/src", "/dst")]).await,
        [
            "wrap-enter wrap-step /dst/root|/mnt/src/root 1.50",
            "hook-enter wrap-step",
            "inner-enter inner-step",
            "hook-task wrap-step /dst/root /mnt/src/root 1.50",
            "task",
            "hook-exit wrap-step",
            "inner-exit inner-step",
        ]
    );
}

/// The wrap hooks bind the wrapping Environment's values even when another
/// Environment with values sits between it and the one being entered or
/// exited.
#[tokio::test]
async fn wrap_hooks_bind_the_wrappers_values_past_an_intermediate_environment() {
    let (_tmp, mut session) = bare_session();
    let wrap = env(
        "W",
        actions(
            None,
            Some(echo("enter-hook {{Env.Param.Tag}}")),
            None,
            Some(echo("exit-hook {{Env.Param.Tag}}")),
            None,
        ),
    );
    session
        .enter_environment(
            &wrap,
            &entry_table(&wrap, None, Some(&string_values("W", "Tag", "w"))),
            None,
            None,
        )
        .await
        .unwrap();
    let a = env("A", on_enter(echo("a")));
    let (_, out) = session
        .enter_environment_with_output(
            &a,
            &entry_table(&a, None, Some(&string_values("A", "Tag", "a"))),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.trim(), "enter-hook w");
    let b = env(
        "B",
        actions(Some(echo("b")), None, None, None, Some(echo("b-exit"))),
    );
    let (b_id, out) = session
        .enter_environment_with_output(&b, &b.resolved_symtab, None, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "enter-hook w");
    let out = session
        .exit_environment(&b_id, None, true, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "exit-hook w");
}

/// A wrapping Environment's script `let` bindings read its own values
/// when they are evaluated for its hooks.
#[tokio::test]
async fn a_wrap_environments_let_bindings_read_its_values_in_its_hooks() {
    let (_tmp, mut session) = bare_session();
    let mut wrap = env(
        "W",
        actions(None, Some(echo("hook {{m}}")), None, None, None),
    );
    wrap.script.as_mut().unwrap().let_bindings = Some(vec!["m = Env.Param.Mode".to_string()]);
    session
        .enter_environment(
            &wrap,
            &entry_table(&wrap, None, Some(&string_values("W", "Mode", "w"))),
            None,
            None,
        )
        .await
        .unwrap();
    let inner = env("Inner", on_enter(echo("inner")));
    let (_, out) = session
        .enter_environment_with_output(&inner, &inner.resolved_symtab, None, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "hook w");
}

/// When an outer wrap hook replaces an Environment's onEnter or onExit,
/// that Environment's own `let` bindings and embedded files, which the
/// wrapped action uses, still read its own values.
#[tokio::test]
async fn a_wrapped_environments_let_and_embedded_files_read_its_values() {
    let (_tmp, mut session) = bare_session();
    std::fs::create_dir_all(session.files_directory()).unwrap();
    let pass_through = Action {
        command: fs("{{ WrappedAction.Command }}"),
        args: Some(vec![fs("{{ WrappedAction.Args }}")]),
        timeout: None,
        cancelation: None,
    };
    let wrap = env(
        "W",
        actions(
            None,
            Some(pass_through.clone()),
            None,
            Some(pass_through),
            None,
        ),
    );
    session
        .enter_environment(&wrap, &wrap.resolved_symtab, None, None)
        .await
        .unwrap();
    let mut inner = env(
        "Inner",
        actions(
            Some(echo("enter file=$(cat {{Env.File.F}}) let={{twice}}")),
            None,
            None,
            None,
            Some(echo("exit file=$(cat {{Env.File.F}}) let={{twice}}")),
        ),
    );
    let script = inner.script.as_mut().unwrap();
    script.let_bindings = Some(vec!["twice = Env.Param.N * 2".to_string()]);
    script.embedded_files = Some(vec![openjd_model::job::EmbeddedFile {
        name: "F".to_string(),
        file_type: openjd_model::types::FileType::Text,
        filename: None,
        runnable: None,
        data: Some(fs("{{Env.Param.N}}")),
        end_of_line: None,
    }]);
    let n = values(
        "Inner",
        serde_json::json!([{"name": "N", "type": "int", "value": "21"}]),
    );
    let (id, out) = session
        .enter_environment_with_output(&inner, &entry_table(&inner, None, Some(&n)), None, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "enter file=21 let=42");
    let out = session
        .exit_environment(&id, None, true, None)
        .await
        .unwrap();
    assert_eq!(out.trim(), "exit file=21 let=42");
}

// ────────────────────────────────────────────────────────────────────
// Invalid values
// ────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn names_with_underscores_and_digits_are_accepted() {
    for name in ["_x", "a_b", "A1"] {
        let (_tmp, mut session) = bare_session();
        let e = env("E", on_enter(echo(&format!("{{{{Env.Param.{name}}}}}"))));
        let (_, out) = session
            .enter_environment_with_output(
                &e,
                &entry_table(&e, None, Some(&string_values("E", name, "u"))),
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(out.trim(), "u", "name {name}");
    }
}

/// Every name, type, value or error text from the symbol table that a rejection
/// quotes keeps at most its first and last 50 characters, with `...`
/// between, at each place a message quotes one, on character boundaries.
#[tokio::test]
async fn every_quoted_input_keeps_its_first_and_last_50_characters() {
    use serde_json::json;
    fn cut(s: &str) -> String {
        let n = s.chars().count();
        if n <= 100 {
            return s.to_string();
        }
        let head: String = s.chars().take(50).collect();
        let tail: String = s.chars().skip(n - 50).collect();
        format!("{head}...{tail}")
    }
    let long = "n".repeat(101);
    let raw = format!("Env.RawParam.{long}");
    let param = format!("Env.Param.{long}");
    let long_type = "x".repeat(101);
    // Parses, as a union whose display is 106 characters, and is no
    // Environment parameter type.
    let union = "list[list[string]] | list[list[float]] | list[list[path]] | list[list[bool]] \
                 | list[range_expr] | nulltype";
    let union_shown =
        "list[list[bool]] | list[list[float]] | list[list[path]] | list[list[string]] \
                       | list[range_expr] | nulltype";
    let rows: Vec<(&str, serde_json::Value, String)> = vec![
        (
            "no type",
            json!([{"name": raw, "value": "a"}]),
            format!("'{}' has no string 'type'.", cut(&raw)),
        ),
        (
            "a type that does not parse",
            json!([{"name": raw, "type": long_type, "value": "a"}]),
            format!(
                "'{}': type '{}' is not an expression type ({}).",
                cut(&raw),
                cut(&long_type),
                cut(&format!("Unknown type string: {long_type}"))
            ),
        ),
        (
            "no value",
            json!([{"name": raw, "type": "string"}]),
            format!("'{}' has no 'value'.", cut(&raw)),
        ),
        (
            "a type that is no Environment parameter type",
            json!([{"name": "Env.RawParam.T", "type": union, "value": []}]),
            format!(
                "'Env.RawParam.T': type '{}' is not the type of an Environment parameter.",
                cut(union_shown)
            ),
        ),
        (
            "a repeated symbol",
            json!([
                {"name": raw, "type": "string", "value": "a"},
                {"name": raw, "type": "string", "value": "b"},
            ]),
            format!("'{}' appears more than once.", cut(&raw)),
        ),
        (
            "a value that does not convert, by a long name",
            json!([
                {"name": raw, "type": "int", "value": "9".repeat(200)},
                {"name": param, "type": "int", "value": "9".repeat(200)},
            ]),
            format!(
                "'{}': {}",
                cut(&raw),
                cut(&format!(
                    "Cannot convert '{}' to int: number too large to fit in target type.",
                    "9".repeat(200)
                ))
            ),
        ),
        (
            "an Env.Param with no Env.RawParam, by a long name",
            json!([{"name": param, "type": "string", "value": "a"}]),
            format!("'{}' has no '{}'.", cut(&param), cut(&raw)),
        ),
        (
            "a symbol of exactly 100 characters",
            json!([{"name": format!("Env.Param.A.{}", "b".repeat(88)), "type": "string", "value": "t"}]),
            format!(
                "'Env.Param.A.{b}': 'A.{b}' is not a parameter name; a parameter name is a letter \
                 or '_' followed by letters, digits, or '_'.",
                b = "b".repeat(88)
            ),
        ),
        (
            "cuts next to multi-byte characters",
            json!([{
                "name": format!("Env.Param.{}€x{}", "b".repeat(39), "z".repeat(100)),
                "type": "string",
                "value": "t",
            }]),
            format!(
                "'Env.Param.{}€...{}': '{}€x{}...{}' is not a parameter name; a parameter name is a \
                 letter or '_' followed by letters, digits, or '_'.",
                "b".repeat(39),
                "z".repeat(50),
                "b".repeat(39),
                "z".repeat(9),
                "z".repeat(50)
            ),
        ),
    ];
    for (case, table, expected) in rows {
        assert_eq!(
            enter_err(table).await,
            format!("{INVALID}{expected}"),
            "{case}"
        );
    }
}

/// Each malformed set of Environment parameter entries is rejected with
/// its own reason, before any state is recorded (see [`enter_err`]). An
/// `Env.Param.<name>` of type `path` or `list[path]` is one of them: such a
/// value comes from a host that does not know this Session's path mapping,
/// so binding it would skip the mapping (`EnvironmentParameterValues::environment_symbol_table`
/// never writes one).
#[tokio::test]
async fn an_invalid_set_of_environment_parameter_entries_is_rejected_with_its_reason() {
    use serde_json::json;
    let both = |name: &str, ty: &str, value: serde_json::Value| {
        json!([
            {"name": format!("Env.RawParam.{name}"), "type": ty, "value": value},
            {"name": format!("Env.Param.{name}"), "type": ty, "value": value},
        ])
    };
    let mut rows: Vec<(&str, serde_json::Value, String)> = vec![
        (
            "a dotted parameter name",
            json!([{"name": "Env.RawParam.A.B", "type": "string", "value": "t"}]),
            "'Env.RawParam.A.B': 'A.B' is not a parameter name; a parameter name is a letter or \
             '_' followed by letters, digits, or '_'."
                .into(),
        ),
        (
            "an empty parameter name",
            json!([{"name": "Env.Param.", "type": "string", "value": "t"}]),
            "'Env.Param.': '' is not a parameter name; a parameter name is a letter or '_' \
             followed by letters, digits, or '_'."
                .into(),
        ),
        (
            "a repeated symbol",
            json!([
                {"name": "Env.RawParam.T", "type": "string", "value": "a"},
                {"name": "Env.RawParam.T", "type": "string", "value": "b"},
            ]),
            "'Env.RawParam.T' appears more than once.".into(),
        ),
        (
            "an Env.Param with no Env.RawParam",
            json!([{"name": "Env.Param.T", "type": "string", "value": "a"}]),
            "'Env.Param.T' has no 'Env.RawParam.T'.".into(),
        ),
        (
            "an Env.Param of type path",
            json!([
                {"name": "Env.RawParam.D", "type": "string", "value": "/a"},
                {"name": "Env.Param.D", "type": "path", "value": "/a"},
            ]),
            "'Env.Param.D' has type 'path'; a PATH or LIST[PATH] value is sent only as \
             'Env.RawParam.D', a string or a list[string], and the Session path-maps it."
                .into(),
        ),
        (
            "an Env.Param of type path alone",
            json!([{"name": "Env.Param.D", "type": "path", "value": "/a"}]),
            "'Env.Param.D' has type 'path'; a PATH or LIST[PATH] value is sent only as \
             'Env.RawParam.D', a string or a list[string], and the Session path-maps it."
                .into(),
        ),
        (
            "an Env.Param of type list[path]",
            both("D", "list[path]", json!(["/a"])),
            "'Env.Param.D' has type 'list[path]'; a PATH or LIST[PATH] value is sent only as \
             'Env.RawParam.D', a string or a list[string], and the Session path-maps it."
                .into(),
        ),
        (
            "an Env.RawParam of type path",
            json!([{"name": "Env.RawParam.D", "type": "path", "value": "/a"}]),
            "'Env.RawParam.D' has type 'path'; a PATH value is sent as a string and a LIST[PATH] \
             value as a list[string]."
                .into(),
        ),
        (
            "two names whose types differ",
            json!([
                {"name": "Env.RawParam.N", "type": "string", "value": "1"},
                {"name": "Env.Param.N", "type": "int", "value": "1"},
            ]),
            "'Env.Param.N' has type 'int' and 'Env.RawParam.N' type 'string'; they must be the \
             same."
                .into(),
        ),
        (
            "an Env.RawParam alone that is no PATH value",
            json!([{"name": "Env.RawParam.N", "type": "int", "value": "1"}]),
            "'Env.RawParam.N' has type 'int' and there is no 'Env.Param.N'; only a PATH value (a \
             string) or a LIST[PATH] value (a list[string]) is sent without its Env.Param name."
                .into(),
        ),
        (
            "a value that does not decode",
            both("N", "int", json!("x")),
            "'Env.RawParam.N': Cannot convert 'x' to int: invalid digit found in string.".into(),
        ),
        (
            "a PATH value that is not a string",
            json!([{"name": "Env.RawParam.D", "type": "string", "value": 7}]),
            "'Env.RawParam.D': a PATH value must be a JSON string.".into(),
        ),
        (
            "a LIST[PATH] value with an element that is not a string",
            json!([{"name": "Env.RawParam.D", "type": "list[string]", "value": ["/a", 7]}]),
            "'Env.RawParam.D': a LIST[PATH] value must be a JSON list of strings.".into(),
        ),
        (
            "a type that does not parse",
            json!([{"name": "Env.RawParam.D", "type": "PATH", "value": "/a"}]),
            "'Env.RawParam.D': type 'PATH' is not an expression type (Unknown type string: PATH)."
                .into(),
        ),
        (
            "no type",
            json!([{"name": "Env.RawParam.T", "value": "a"}]),
            "'Env.RawParam.T' has no string 'type'.".into(),
        ),
        (
            "a type that is not a string",
            json!([{"name": "Env.RawParam.T", "type": 7, "value": "a"}]),
            "'Env.RawParam.T' has no string 'type'.".into(),
        ),
        (
            "no value",
            json!([{"name": "Env.RawParam.T", "type": "string"}]),
            "'Env.RawParam.T' has no 'value'.".into(),
        ),
        // A parameter's name is checked before its entries are read.
        (
            "no type, under a dotted name",
            json!([{"name": "Env.RawParam.A.B", "type": 7, "value": "a"}]),
            "'Env.RawParam.A.B': 'A.B' is not a parameter name; a parameter name is a letter or \
             '_' followed by letters, digits, or '_'."
                .into(),
        ),
        // A type that parses but is no Environment parameter type is
        // rejected, not bound without path mapping.
        (
            "list[list[path]]",
            both("D", "list[list[string]]", json!([["/a"]])),
            "'Env.RawParam.D': type 'list[list[string]]' is not the type of an Environment \
             parameter."
                .into(),
        ),
        (
            "list[nulltype]",
            both("D", "list[nulltype]", json!([])),
            "'Env.RawParam.D': type 'list[nulltype]' is not the type of an Environment parameter."
                .into(),
        ),
        (
            "nulltype",
            both("D", "nulltype", json!(null)),
            "'Env.RawParam.D': type 'nulltype' is not the type of an Environment parameter.".into(),
        ),
        (
            "a long type",
            json!([{
                "name": "Env.RawParam.T",
                "type": format!("{}int{}", "list[".repeat(100), "]".repeat(100)),
                "value": [],
            }]),
            format!(
                "'Env.RawParam.T': type '{}...{}' is not an expression type (Type nesting depth \
                 exceeded).",
                "list[".repeat(10),
                "]".repeat(50)
            ),
        ),
    ];
    // ASCII only, as the model's `<Identifier>` rule (Template Schemas §7.1).
    for name in ["1A", "a-b", "ab-c", "a_b-", "aé", "éa"] {
        rows.push((
            "not an identifier",
            json!([{"name": format!("Env.Param.{name}"), "type": "string", "value": "t"}]),
            format!(
                "'Env.Param.{name}': '{name}' is not a parameter name; a parameter name is a \
                 letter or '_' followed by letters, digits, or '_'."
            ),
        ));
    }
    for (case, table, reason) in rows {
        assert_eq!(
            enter_err(table).await,
            format!("{INVALID}{reason}"),
            "{case}"
        );
    }
}

/// When several parameters are invalid, the rejection names the first in
/// byte-wise name order, whatever order the symbol table lists them in and
/// whichever check each fails: an entry that does not read, a repeat, or
/// a check of the parameter as a whole. Each row is a parameter `A` with
/// one fault and a parameter `B` with another; `A`'s is reported for both
/// orders of the symbol table.
#[tokio::test]
async fn the_first_invalid_parameter_in_name_order_is_reported() {
    use serde_json::json;
    let no_raw =
        |n: &str| vec![json!({"name": format!("Env.Param.{n}"), "type": "string", "value": "v"})];
    let no_type = |n: &str| vec![json!({"name": format!("Env.RawParam.{n}"), "value": "v"})];
    let repeated = |n: &str| {
        let e = json!({"name": format!("Env.RawParam.{n}"), "type": "string", "value": "v"});
        vec![e.clone(), e]
    };
    type Fault = fn(&str) -> Vec<serde_json::Value>;
    let faults: [(&str, Fault, String); 3] = [
        (
            "no Env.RawParam",
            no_raw,
            "'Env.Param.A' has no 'Env.RawParam.A'.".into(),
        ),
        (
            "no type",
            no_type,
            "'Env.RawParam.A' has no string 'type'.".into(),
        ),
        (
            "a repeat",
            repeated,
            "'Env.RawParam.A' appears more than once.".into(),
        ),
    ];
    for (a_case, a_fault, expected) in &faults {
        for (b_case, b_fault, _) in &faults {
            let (a, b) = (a_fault("A"), b_fault("B"));
            for (order, table) in [
                ("B first", [b.clone(), a.clone()].concat()),
                ("A first", [a.clone(), b.clone()].concat()),
            ] {
                assert_eq!(
                    enter_err(serde_json::Value::Array(table)).await,
                    format!("{INVALID}{expected}"),
                    "A: {a_case}, B: {b_case}, {order}"
                );
            }
        }
    }
}

/// Within one parameter, which fault is reported does not depend on the
/// symbol table's order either: a name that is not an identifier, then a repeat,
/// then an entry that does not read, `Env.RawParam` before `Env.Param`.
/// Each row is a set of entries for one parameter, entered in every order.
#[tokio::test]
async fn one_parameters_fault_does_not_depend_on_the_symbol_table_order() {
    use serde_json::json;
    let rows: Vec<(&str, Vec<serde_json::Value>, &str)> = vec![
        (
            "a name that is not an identifier, before a missing type",
            vec![
                json!({"name": "Env.RawParam.A-", "value": "v"}),
                json!({"name": "Env.RawParam.A-", "type": "string", "value": "v"}),
            ],
            "'Env.RawParam.A-': 'A-' is not a parameter name; a parameter name is a letter or '_' \
             followed by letters, digits, or '_'.",
        ),
        (
            "a name that is not an identifier, quoting Env.RawParam's symbol",
            vec![
                json!({"name": "Env.Param.A-", "type": "string", "value": "v"}),
                json!({"name": "Env.RawParam.A-", "type": "string", "value": "v"}),
            ],
            "'Env.RawParam.A-': 'A-' is not a parameter name; a parameter name is a letter or '_' \
             followed by letters, digits, or '_'.",
        ),
        (
            "a repeat, before a missing type",
            vec![
                json!({"name": "Env.RawParam.A", "value": "v"}),
                json!({"name": "Env.RawParam.A", "type": "string", "value": "v"}),
            ],
            "'Env.RawParam.A' appears more than once.",
        ),
        (
            "Env.RawParam's repeat before Env.Param's",
            vec![
                json!({"name": "Env.Param.A", "type": "string", "value": "v"}),
                json!({"name": "Env.Param.A", "type": "string", "value": "v"}),
                json!({"name": "Env.RawParam.A", "type": "string", "value": "v"}),
                json!({"name": "Env.RawParam.A", "type": "string", "value": "v"}),
            ],
            "'Env.RawParam.A' appears more than once.",
        ),
        (
            "Env.RawParam's read error before Env.Param's",
            vec![
                json!({"name": "Env.Param.A", "value": "v"}),
                json!({"name": "Env.RawParam.A", "type": "string"}),
            ],
            "'Env.RawParam.A' has no 'value'.",
        ),
    ];
    for (case, entries, expected) in rows {
        let reversed: Vec<_> = entries.iter().rev().cloned().collect();
        for (order, table) in [("as listed", entries.clone()), ("reversed", reversed)] {
            assert_eq!(
                enter_err(serde_json::Value::Array(table)).await,
                format!("{INVALID}{expected}"),
                "{case}, {order}"
            );
        }
    }
}

/// A symbol table with an entry that has no string `name` is not split, as for a
/// symbol table without Environment parameters: it fails when the symbol table is
/// built, after the Environment is recorded, whatever its Environment
/// parameter entries hold.
#[tokio::test]
async fn a_symbol_table_with_a_nameless_entry_is_not_split() {
    use serde_json::json;
    for (case, param) in [
        (
            "a valid entry",
            json!({"name": "Env.RawParam.P", "type": "string", "value": "/a"}),
        ),
        (
            "an invalid entry",
            json!({"name": "Env.Param.P", "type": "path", "value": "/a"}),
        ),
    ] {
        let (_tmp, mut session) = bare_session();
        let e = env("E", on_enter(echo("x")));
        let table = SerializedSymbolTable::from_value(json!([
            {"type": "string", "value": "x"},
            param
        ]));
        let err = session
            .enter_environment(&e, &table, Some("e"), None)
            .await
            .expect_err(case);
        assert_eq!(
            err.to_string(),
            "Failed to deserialize resolved_symtab: SerializedSymbolTable: missing 'name' field",
            "{case}"
        );
        assert_eq!(session.state(), SessionState::ReadyEnding, "{case}");
        assert_eq!(session.environments_entered(), ["e"], "{case}");
    }
}

/// The entry cap holds for the whole symbol table an Environment is entered with,
/// its Environment parameter entries included: one entry over it fails as
/// a symbol table over the cap fails without them (an action that fails before
/// it starts, as for any symbol table that does not deserialize), and nothing is
/// bound.
#[tokio::test]
async fn the_entry_cap_counts_the_whole_symbol_table() {
    use serde_json::json;
    let max = openjd_expr::MAX_SYMBOL_TABLE_ENTRIES;
    let mut entries: Vec<serde_json::Value> = (0..max)
        .map(|i| json!({"name": format!("Job.V{i}"), "type": "string", "value": "v"}))
        .collect();
    entries.push(json!({"name": "Env.RawParam.Tag", "type": "string", "value": "t"}));
    let (_tmp, mut session) = bare_session();
    let e = env("E", on_enter(echo("x")));
    let err = session
        .enter_environment(
            &e,
            &SerializedSymbolTable::from_value(serde_json::Value::Array(entries)),
            Some("e"),
            None,
        )
        .await
        .expect_err("the symbol table is over the cap");
    assert_eq!(
        err.to_string(),
        format!(
            "Failed to deserialize resolved_symtab: SerializedSymbolTable: too many entries \
             ({}); maximum is {max}",
            max + 1
        )
    );
    assert_eq!(session.state(), SessionState::ReadyEnding);
}

/// A symbol table at the entry cap, its Environment parameter entries included,
/// is split and bound as any other: a PATH value sent raw gets its
/// `Env.Param`, which only the split adds.
#[tokio::test]
async fn a_symbol_table_at_the_entry_cap_is_bound() {
    use serde_json::json;
    let max = openjd_expr::MAX_SYMBOL_TABLE_ENTRIES;
    let mut entries: Vec<serde_json::Value> = (0..max - 1)
        .map(|i| json!({"name": format!("Job.V{i}"), "type": "string", "value": "v"}))
        .collect();
    entries.push(json!({"name": "Env.RawParam.Dir", "type": "string", "value": "/src/d"}));
    let (_tmp, session) = bare_session();
    let mut session = session
        .with_path_mapping(vec![rule("/src", "/dst")])
        .unwrap();
    let e = env("E", on_enter(echo("dir={{Env.Param.Dir}}")));
    let (_, out) = session
        .enter_environment_with_output(
            &e,
            &SerializedSymbolTable::from_value(serde_json::Value::Array(entries)),
            Some("e"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.trim(), "dir=/dst/d");
}

/// A PATH value, or a LIST[PATH] element, longer than the path mapping
/// limit is rejected with `Runtime` before any state is recorded: the
/// session stays `Ready`, nothing is entered, and no action status is set.
#[tokio::test]
async fn a_path_value_over_the_path_mapping_limit_is_rejected() {
    let max = openjd_expr::path_mapping::MAX_PATH_LEN;
    let long = format!("/{}", "a".repeat(max));
    for (name, table) in [
        (
            "path",
            serde_json::json!([{"name": "P", "type": "path", "value": long}]),
        ),
        (
            "list[path]",
            serde_json::json!([{"name": "P", "type": "list[path]", "value": ["/ok", long]}]),
        ),
    ] {
        let (_tmp, mut session) = bare_session();
        let e = env("E", on_enter(echo("x")));
        let v = values("E", table);
        let err = session
            .enter_environment(&e, &entry_table(&e, None, Some(&v)), Some("e"), None)
            .await
            .expect_err("expected the value to be rejected");
        assert_eq!(
            err.to_string(),
            format!(
                "Failed to apply path mapping to Env.Param.P: the path is {} bytes long, \
                 more than the limit of {max} bytes",
                max + 1
            ),
            "{name}"
        );
        assert!(
            matches!(err, SessionError::Runtime(_)),
            "{name}: unexpected error {err:?}"
        );
        assert_eq!(session.state(), SessionState::Ready, "{name}");
        assert!(session.environments_entered().is_empty(), "{name}");
        assert!(session.action_status().is_none(), "{name}");
        assert_identifier_is_free(&mut session, &e, name).await;
    }
}

/// The path-length error quotes a long parameter name by its first and
/// last 50 characters, as the other rejections do.
#[tokio::test]
async fn the_path_length_error_shortens_a_long_name() {
    let max = openjd_expr::path_mapping::MAX_PATH_LEN;
    let name = format!("{}{}", "a".repeat(60), "z".repeat(60));
    let (_tmp, mut session) = bare_session();
    let e = env("E", on_enter(echo("x")));
    let v = values(
        "E",
        serde_json::json!([{"name": name, "type": "path", "value": format!("/{}", "p".repeat(max))}]),
    );
    let err = session
        .enter_environment(&e, &entry_table(&e, None, Some(&v)), Some("e"), None)
        .await
        .expect_err("expected the value to be rejected");
    assert_eq!(
        err.to_string(),
        format!(
            "Failed to apply path mapping to Env.Param.{}...{}: the path is {} bytes long, \
             more than the limit of {max} bytes",
            "a".repeat(50),
            "z".repeat(50),
            max + 1
        )
    );
    assert_identifier_is_free(&mut session, &e, "a long name").await;
}

/// A rejected call is rejected even if its other input would also fail
/// (`specs/sessions/session.md`, "Failures before an action starts"):
/// Environment parameter entries that cannot be bound are rejected though
/// the rest of the resolved symbol table does not deserialize, which would
/// fail the action. Between two rejections, the implementation reports an
/// identifier in use first.
#[tokio::test]
async fn a_rejection_comes_before_a_failed_action_and_a_duplicate_before_bad_values() {
    let (_tmp, mut session) = bare_session();
    let e = env("E", on_enter(echo("x")));
    let bad_values = SerializedSymbolTable::from_value(serde_json::json!([
        {"name": "Env.Param.Tag", "type": "string", "value": "t"}
    ]));
    let bad_symtab = SerializedSymbolTable::from_value(serde_json::json!([
        {"name": "Env.Param.Tag", "type": "string", "value": "t"},
        {"name": "Param.N", "type": "int", "value": "x"},
    ]));
    let err = session
        .enter_environment(&e, &bad_symtab, Some("e"), None)
        .await
        .expect_err("the values are rejected");
    assert!(
        matches!(err, SessionError::InvalidEnvironmentParameters { .. }),
        "unexpected error {err:?}"
    );
    assert_eq!(session.state(), SessionState::Ready);
    assert!(session.environments_entered().is_empty());

    session
        .enter_environment(&e, &e.resolved_symtab, Some("e"), None)
        .await
        .unwrap();
    let err = session
        .enter_environment(&e, &bad_values, Some("e"), None)
        .await
        .expect_err("the identifier is in use");
    assert!(
        matches!(err, SessionError::DuplicateEnvironment { .. }),
        "unexpected error {err:?}"
    );
    assert_eq!(session.environments_entered(), ["e"]);
}
