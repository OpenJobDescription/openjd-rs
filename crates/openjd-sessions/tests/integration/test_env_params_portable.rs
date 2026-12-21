// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` Session tests that start no process, so they run on every
//! platform (the end-to-end tests in `test_env_params_session.rs` are
//! Unix-only). Values are observed through an Environment's `variables`,
//! which resolve during `enter_environment`.

use std::collections::HashMap;

use openjd_expr::format_string::FormatString;
use openjd_expr::SerializedSymbolTable;
use openjd_model::job::{Document, Environment, EnvironmentParameterValues};
use openjd_sessions::error::SessionError;
use openjd_sessions::session::Session;
use tempfile::TempDir;

/// An Environment with no script whose `variables` are `vars`.
fn env_with_variables(vars: &[(&str, &str)]) -> Environment {
    Environment {
        name: "E".to_string(),
        description: None,
        script: None,
        variables: Some(
            vars.iter()
                .map(|(k, v)| (k.to_string(), FormatString::new(v).unwrap()))
                .collect(),
        ),
        resolved_symtab: crate::symbol_tables::empty_symbol_table(),
    }
}

/// Enter `E` with `table` as its values and return the session's
/// variables named in `vars`, or the error entering it.
async fn variables(
    table: serde_json::Value,
    vars: &[(&str, &str)],
) -> Result<HashMap<String, String>, SessionError> {
    let tmp = TempDir::new().unwrap();
    let mut session = Session::new_for_test(tmp.path().to_path_buf());
    let values = EnvironmentParameterValues {
        document: Document::JobTemplate,
        environment: "E".to_string(),
        values: SerializedSymbolTable::from_value(table),
    };
    let env = env_with_variables(vars);
    session
        .enter_environment(&env, &entry_table(&env, None, Some(&values)), None, None)
        .await?;
    let all = session.evaluate_env_vars(None);
    Ok(vars
        .iter()
        .map(|(k, _)| (k.to_string(), all[*k].clone().unwrap()))
        .collect())
}

/// The symbol table `env` is entered with for `values`: the symbol table a caller
/// passes, or the Environment's own when it passes none, with the values
/// added as `Env.RawParam.*` / `Env.Param.*`
/// ([`EnvironmentParameterValues::environment_symbol_table`]). Without values, the
/// symbol table the caller passes.
pub(crate) fn entry_table(
    env: &Environment,
    symtab: Option<&SerializedSymbolTable>,
    values: Option<&EnvironmentParameterValues>,
) -> SerializedSymbolTable {
    let symtab = symtab.unwrap_or(&env.resolved_symtab);
    match values {
        None => symtab.clone(),
        Some(values) => values.environment_symbol_table(symtab).unwrap(),
    }
}

/// Run `test` on every `(name, case)` row, and fail naming every row that
/// failed, with its panic message.
pub(crate) fn table<T>(rows: &[(&str, T)], test: impl Fn(&T)) {
    let failed: Vec<String> = rows
        .iter()
        .filter_map(|(name, case)| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(case)))
                .err()
                .map(|p| {
                    let msg = p
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default();
                    format!("case '{name}' failed: {msg}")
                })
        })
        .collect();
    assert!(
        failed.is_empty(),
        "{} of {} cases failed:\n{}",
        failed.len(),
        rows.len(),
        failed.join("\n")
    );
}

/// Run `future` to completion on a new current-thread runtime, as
/// `#[tokio::test]` does, so that a [`table`] row can run async code.
pub(crate) fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

/// `Env.Param` of a PATH is a path in the host format, so path operations
/// follow the host's separators; `Env.RawParam` is the string as given. An
/// empty LIST[PATH] value keeps its element types: `Env.RawParam` is a
/// `list[string]` (which `path()` joins) and `Env.Param` a `list[path]`
/// (which `path()` does not accept). Each row enters `E` with a values
/// table and expects the given variables, or the error entering it.
#[test]
fn path_values_keep_their_types() {
    type Row = (
        serde_json::Value,
        Vec<(&'static str, &'static str)>,
        Result<Vec<(&'static str, &'static str)>, &'static str>,
    );
    let (value, name, parent) = if cfg!(windows) {
        (r"C:\data\scene.txt", "scene.txt", r"C:\data")
    } else {
        ("/data/scene.txt", "scene.txt", "/data")
    };
    let empty = serde_json::json!([{"name": "Dirs", "type": "list[path]", "value": []}]);
    let rows: Vec<(&str, Row)> = vec![
        (
            "a PATH uses the host path format",
            (
                serde_json::json!([{"name": "P", "type": "path", "value": value}]),
                vec![
                    ("NAME", "{{ Env.Param.P.name }}"),
                    ("PARENT", "{{ Env.Param.P.parent }}"),
                    ("RAW", "{{ Env.RawParam.P }}"),
                ],
                Ok(vec![("NAME", name), ("PARENT", parent), ("RAW", value)]),
            ),
        ),
        (
            "an empty LIST[PATH]'s Env.RawParam is a list[string]",
            (
                empty.clone(),
                vec![("RAW", "{{ path(Env.RawParam.Dirs) }}")],
                Ok(vec![("RAW", ".")]),
            ),
        ),
        (
            "an empty LIST[PATH]'s Env.Param is a list[path]",
            (
                empty,
                vec![("MAPPED", "{{ path(Env.Param.Dirs) }}")],
                Err("Failed to resolve env var 'MAPPED': No matching signature for path(list[path])\n  \
                     path(Env.Param.Dirs)\n  ^~~~~~~~~~~~~~~~~~~~"),
            ),
        ),
    ];
    table(&rows, |(values_table, vars, expected)| {
        let got = block_on(variables(values_table.clone(), vars));
        match expected {
            Ok(pairs) => {
                let got = got.unwrap();
                for (k, v) in pairs {
                    assert_eq!(got[*k], *v);
                }
            }
            Err(message) => assert_eq!(
                got.expect_err("path() takes no list[path]").to_string(),
                *message
            ),
        }
    });
}

/// Enter `E`, whose `variables` are `vars`, with `table` as the symbol table it
/// is entered with, and return the variables or the error.
async fn variables_for_table(
    table: serde_json::Value,
    vars: &[(&str, &str)],
    rules: Vec<openjd_sessions::path_mapping::PathMappingRule>,
) -> Result<HashMap<String, String>, SessionError> {
    let tmp = TempDir::new().unwrap();
    let mut session = Session::new_for_test(tmp.path().to_path_buf())
        .with_path_mapping(rules)
        .unwrap();
    session
        .enter_environment(
            &env_with_variables(vars),
            &SerializedSymbolTable::from_value(table),
            None,
            None,
        )
        .await?;
    let all = session.evaluate_env_vars(None);
    Ok(vars
        .iter()
        .map(|(k, _)| (k.to_string(), all[*k].clone().unwrap()))
        .collect())
}

/// The values travel in the symbol table the Environment is entered with: a
/// PATH value as an `Env.RawParam` `string` and a LIST[PATH] value as an
/// `Env.RawParam` `list[string]`, which the Session binds as given and
/// path-maps into `Env.Param` (a `path` and a `list[path]`); any other
/// value under both names, each bound as given, even when they differ.
/// Each row gives a symbol table, variables, and the expected values or error.
#[test]
fn values_in_the_symbol_table_are_bound_by_their_transport_form() {
    use openjd_sessions::path_mapping::{PathFormat, PathMappingRule};
    use serde_json::json;
    type Row = (
        serde_json::Value,
        Vec<(&'static str, &'static str)>,
        Result<Vec<(&'static str, String)>, &'static str>,
    );
    let rules = vec![PathMappingRule {
        source_path_format: PathFormat::Posix,
        source_path: "/src".to_string(),
        destination_path: if cfg!(windows) { r"C:\dst" } else { "/dst" }.to_string(),
    }];
    let (mapped, mapped_b) = if cfg!(windows) {
        (r"C:\dst\a", r"C:\dst\b")
    } else {
        ("/dst/a", "/dst/b")
    };
    let rows: Vec<(&str, Row)> = vec![
        (
            "a PATH sent raw is mapped in Env.Param, a path, and as given in Env.RawParam, a string",
            (
                json!([{"name": "Env.RawParam.P", "type": "string", "value": "/src/a"}]),
                vec![
                    ("MAPPED", "{{ Env.Param.P }}"),
                    ("NAME", "{{ Env.Param.P.name }}"),
                    ("RAW", "{{ Env.RawParam.P.upper() }}"),
                ],
                Ok(vec![
                    ("MAPPED", mapped.to_string()),
                    ("NAME", "a".to_string()),
                    ("RAW", "/SRC/A".to_string()),
                ]),
            ),
        ),
        (
            "a LIST[PATH] sent raw is mapped element by element in Env.Param, a list[path]",
            (
                json!([{"name": "Env.RawParam.L", "type": "list[string]", "value": ["/src/a", "/src/b", "/o"]}]),
                vec![
                    ("FIRST", "{{ Env.Param.L[0] }}"),
                    ("SECOND", "{{ Env.Param.L[1].name }}"),
                    ("RAW", "{{ Env.RawParam.L[2].upper() }}"),
                    ("N", "{{ len(Env.Param.L) }}"),
                ],
                Ok(vec![
                    ("FIRST", mapped.to_string()),
                    ("SECOND", "b".to_string()),
                    ("RAW", "/O".to_string()),
                    ("N", "3".to_string()),
                ]),
            ),
        ),
        (
            "a value with both names is bound as given under each",
            (
                json!([
                    {"name": "Env.RawParam.T", "type": "string", "value": "/src/raw"},
                    {"name": "Env.Param.T", "type": "string", "value": "/src/b"},
                ]),
                vec![("P", "{{ Env.Param.T }}"), ("R", "{{ Env.RawParam.T }}")],
                Ok(vec![("P", "/src/b".to_string()), ("R", "/src/raw".to_string())]),
            ),
        ),
        (
            "an INT with both names keeps its type",
            (
                json!([
                    {"name": "Env.RawParam.N", "type": "int", "value": "2"},
                    {"name": "Env.Param.N", "type": "int", "value": "2"},
                ]),
                vec![("N", "{{ Env.Param.N + Env.RawParam.N }}")],
                Ok(vec![("N", "4".to_string())]),
            ),
        ),
        (
            "the other entries of the symbol table are bound as before",
            (
                json!([
                    {"name": "Job.Name", "type": "string", "value": "J"},
                    {"name": "Env.RawParam.P", "type": "string", "value": "/src/b"},
                ]),
                vec![("V", "{{ Job.Name }} {{ Env.Param.P }}")],
                Ok(vec![("V", format!("J {mapped_b}"))]),
            ),
        ),
        (
            "an Env.Param of type path is rejected",
            (
                json!([
                    {"name": "Env.RawParam.P", "type": "string", "value": "/src/a"},
                    {"name": "Env.Param.P", "type": "path", "value": "/src/a"},
                ]),
                vec![("P", "{{ Env.Param.P }}")],
                Err("Environment 'E': invalid Environment parameter values: 'Env.Param.P' has type \
                     'path'; a PATH or LIST[PATH] value is sent only as 'Env.RawParam.P', a string \
                     or a list[string], and the Session path-maps it."),
            ),
        ),
    ];
    table(&rows, |(values_table, vars, expected)| {
        let got = block_on(variables_for_table(
            values_table.clone(),
            vars,
            rules.clone(),
        ));
        check(got, expected);
    });
    // A rule whose source is a Windows path maps a Windows-form value on
    // every host.
    let windows_rules = vec![PathMappingRule {
        source_path_format: PathFormat::Windows,
        source_path: r"D:\src".to_string(),
        destination_path: if cfg!(windows) { r"C:\dst" } else { "/dst" }.to_string(),
    }];
    let windows_rows: Vec<(&str, Row)> = vec![(
        "a Windows-form PATH and LIST[PATH] sent raw are mapped by a Windows-source rule",
        (
            json!([
                {"name": "Env.RawParam.P", "type": "string", "value": r"D:\src\a"},
                {"name": "Env.RawParam.L", "type": "list[string]", "value": [r"D:\src\b", r"E:\o"]},
            ]),
            vec![
                ("P", "{{ Env.Param.P }}"),
                ("L0", "{{ Env.Param.L[0] }}"),
                ("RAW", "{{ Env.RawParam.L[1] }}"),
            ],
            Ok(vec![
                ("P", mapped.to_string()),
                ("L0", mapped_b.to_string()),
                ("RAW", r"E:\o".to_string()),
            ]),
        ),
    )];
    table(&windows_rows, |(values_table, vars, expected)| {
        let got = block_on(variables_for_table(
            values_table.clone(),
            vars,
            windows_rules.clone(),
        ));
        check(got, expected);
    });
}

/// Compare `got` with a row's expected variables or error.
fn check(
    got: Result<HashMap<String, String>, SessionError>,
    expected: &Result<Vec<(&'static str, String)>, &'static str>,
) {
    match expected {
        Ok(pairs) => {
            let got = got.unwrap();
            for (k, v) in pairs {
                assert_eq!(&got[*k], v, "{k}");
            }
        }
        Err(message) => assert_eq!(got.expect_err("rejected").to_string(), *message),
    }
}

/// The values may also travel on the Environment's own `resolved_symtab`,
/// when the caller enters it with that symbol table: they are taken out of
/// it and bound the same way, a PATH value path-mapped, and only for the
/// Environment's own scope.
#[test]
fn values_on_the_environments_own_symbol_table_are_bound() {
    use openjd_sessions::path_mapping::{PathFormat, PathMappingRule};
    let (destination, mapped) = if cfg!(windows) {
        (r"C:\dst", r"C:\dst\a")
    } else {
        ("/dst", "/dst/a")
    };
    let mut env = env_with_variables(&[
        ("MAPPED", "{{ Env.Param.P }}"),
        ("RAW", "{{ Env.RawParam.P }}"),
        ("JOB", "{{ Job.Name }}"),
    ]);
    env.resolved_symtab = SerializedSymbolTable::from_value(serde_json::json!([
        {"name": "Env.RawParam.P", "type": "string", "value": "/src/a"},
        {"name": "Job.Name", "type": "string", "value": "J"},
    ]));
    let got = block_on(async {
        let tmp = TempDir::new().unwrap();
        let mut session = Session::new_for_test(tmp.path().to_path_buf())
            .with_path_mapping(vec![PathMappingRule {
                source_path_format: PathFormat::Posix,
                source_path: "/src".to_string(),
                destination_path: destination.to_string(),
            }])
            .unwrap();
        session
            .enter_environment(&env, &env.resolved_symtab, None, None)
            .await
            .unwrap();
        session.evaluate_env_vars(None)
    });
    assert_eq!(got["MAPPED"].as_deref(), Some(mapped));
    assert_eq!(got["RAW"].as_deref(), Some("/src/a"));
    assert_eq!(got["JOB"].as_deref(), Some("J"));
}

/// A hand-built Environment whose Session has an INT Job Parameter, entered
/// with values, resolves `Param.*`, `RawParam.*` and its values when it is
/// given its full symbol table: the Job Parameter symbols job creation
/// writes, with the values added by `environment_symbol_table`. Given the
/// values alone, `RawParam.Seats` (the first variable in name order) is
/// undefined, because the Session builds no
/// Job Parameter symbol but the mapped `Param.*` of a PATH or `LIST[PATH]`.
#[test]
fn a_hand_built_environment_with_job_parameters_and_values_takes_its_full_symbol_table() {
    use openjd_model::types::{JobParameterType, JobParameterValue};
    let params = HashMap::from([(
        "Seats".to_string(),
        JobParameterValue {
            param_type: JobParameterType::Int,
            value: openjd_expr::ExprValue::Int(3),
        },
    )]);
    let values = EnvironmentParameterValues {
        document: Document::JobTemplate,
        environment: "E".to_string(),
        values: SerializedSymbolTable::from_value(serde_json::json!([
            {"name": "Tag", "type": "string", "value": "t"},
        ])),
    };
    let env = env_with_variables(&[
        ("SEATS", "{{ Param.Seats + 1 }}"),
        ("RAW", "{{ RawParam.Seats }}"),
        ("TAG", "{{ Env.Param.Tag }}"),
    ]);
    let full = values
        .environment_symbol_table(&crate::symbol_tables::job_parameter_symbol_table(&params))
        .unwrap();
    let values_alone = values
        .environment_symbol_table(&crate::symbol_tables::empty_symbol_table())
        .unwrap();
    let enter = |table: SerializedSymbolTable| {
        block_on(async {
            let tmp = TempDir::new().unwrap();
            let mut session = Session::new_for_test(tmp.path().to_path_buf());
            session.set_job_parameter_values_for_test(params.clone());
            session
                .enter_environment(&env, &table, None, None)
                .await
                .map(|_| session.evaluate_env_vars(None))
        })
    };
    let got = enter(full).unwrap();
    assert_eq!(got["SEATS"].as_deref(), Some("4"));
    assert_eq!(got["RAW"].as_deref(), Some("3"));
    assert_eq!(got["TAG"].as_deref(), Some("t"));
    assert_eq!(
        enter(values_alone).unwrap_err().to_string(),
        "Failed to resolve env var 'RAW': Undefined variable: 'RawParam.Seats'.\n  RawParam.Seats\n  ~~~~~~~~~^~~~~"
    );
}
