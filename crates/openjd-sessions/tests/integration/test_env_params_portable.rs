// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! `ENV_PARAMS` Session tests that start no process, so they run on every
//! platform (the end-to-end tests in `test_env_params_session.rs` are
//! Unix-only). Values are observed through an Environment's `variables`,
//! which resolve during `enter_environment_with_parameters`.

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
        resolved_symtab: None,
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
    session
        .enter_environment_with_parameters(
            &env_with_variables(vars),
            None,
            Some(&values),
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
