// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Symbol tables the integration tests pass to `Session::run_task` and
//! `Session::enter_environment`, which take an action's full symbol table.

use openjd_expr::SerializedSymbolTable;

/// The symbol table with no entries: the full symbol table of an action
/// that reads no Job-scope symbol, in a Session with no PATH or
/// `LIST[PATH]` Job Parameters.
pub(crate) fn empty_symbol_table() -> SerializedSymbolTable {
    SerializedSymbolTable::from_value(serde_json::Value::Array(Vec::new()))
}

/// The symbol table job creation gives an action that reads the Job
/// Parameters `values`: `RawParam.<name>` for each value, and
/// `Param.<name>` for each one that is not a PATH or `LIST[PATH]`
/// (`openjd_model::build_symbol_table`). The Session adds the mapped
/// `Param.<name>` of a PATH or `LIST[PATH]` value from its own Job
/// Parameter values. Each value must have its declared type, as
/// `preprocess_job_parameters` gives it.
pub(crate) fn job_parameter_symbol_table(
    values: &openjd_model::types::JobParameterValues,
) -> SerializedSymbolTable {
    SerializedSymbolTable::from_symtab(
        &openjd_model::build_symbol_table(values).expect("the values build a symbol table"),
    )
}
