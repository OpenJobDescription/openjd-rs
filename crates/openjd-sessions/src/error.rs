// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Error types for openjd-sessions.

use std::path::PathBuf;

use crate::session::SessionState;

/// Errors that can occur during session operations.
///
/// ```
/// use openjd_sessions::SessionError;
///
/// let err = SessionError::Runtime("something went wrong".into());
/// assert_eq!(err.to_string(), "something went wrong");
/// ```
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub enum SessionError {
    /// Session is not in the expected state for the requested operation.
    #[error("Session must be in {} state, current: {current}", format_expected(.expected))]
    InvalidState {
        expected: Vec<SessionState>,
        current: SessionState,
    },

    /// An environment's onEnter or onExit script failed.
    #[error("Environment '{name}' {action} failed: {reason}")]
    EnvironmentScriptFailed {
        name: String,
        action: String,
        reason: String,
    },

    /// Failed to resolve a format string expression.
    #[error("Failed to resolve {context}: {reason}")]
    FormatString { context: String, reason: String },

    /// Failed to write an embedded file.
    #[error("Failed to write embedded file '{name}': {source}")]
    EmbeddedFile {
        name: String,
        #[source]
        source: std::io::Error,
    },

    /// An embedded file's filename is not a safe single path component.
    ///
    /// Raised when a `filename` field's value contains path separators,
    /// parent-directory components, null bytes, or is otherwise unsafe.
    /// This is a defense-in-depth check; `openjd-model` also rejects
    /// path separators in filenames at template validation time per the
    /// 2023-09 spec (§6.1.1 `<Filename>`).
    #[error("Embedded file '{name}' has unsafe filename '{filename}': {reason}")]
    EmbeddedFilePath {
        name: String,
        filename: String,
        reason: String,
    },

    /// Failed to create or access the working directory.
    #[error("Failed to create working directory {path}: {source}")]
    WorkingDirectory {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// Subprocess failed to start.
    #[error("Failed to start subprocess '{command}': {source}")]
    SubprocessStart {
        command: String,
        #[source]
        source: std::io::Error,
    },

    /// Failed to create or manage a temp directory.
    #[error("Failed to create temp directory in {path}: {source}")]
    TempDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// A generic runtime error.
    #[error("{0}")]
    Runtime(String),

    /// Attempted to enter an environment that is already active in this session.
    #[error("Environment {id} has already been entered in this Session.")]
    DuplicateEnvironment { id: String },

    /// Referenced an environment identifier that does not exist in this session.
    #[error("Unknown environment identifier: {identifier}")]
    UnknownEnvironment { identifier: String },

    /// Failed to set file ownership or permissions (chown/chmod).
    #[error("Failed to set permissions on '{path}': {reason}")]
    PathPermissions { path: String, reason: String },

    /// Cross-user helper IPC communication failure.
    #[error("Cross-user helper error: {0}")]
    HelperCommunication(String),

    /// Attempted to exit an environment out of LIFO order.
    #[error(
        "Must exit the most recently entered environment first. Expected {expected}, got {got}"
    )]
    LifoViolation { expected: String, got: String },

    /// RFC 0008 single-layer rule: a session may contain at most one
    /// environment that defines wrap hooks. Raised when entering an
    /// environment with wrap hooks while another wrap-defining environment
    /// is already active. The message mirrors the Python runtime's wording.
    #[error(
        "RFC 0008: a session may have at most one Environment defining wrap hooks \
         (onWrapEnvEnter / onWrapTaskRun / onWrapEnvExit). Environment '{existing}' \
         already defines wrap hooks; cannot also enter '{entering}'."
    )]
    MultipleWrapEnvironments { existing: String, entering: String },

    /// A path mapping rule is invalid (its source path is not absolute for
    /// its format, or a path is longer than
    /// [`MAX_PATH_LEN`](openjd_expr::path_mapping::MAX_PATH_LEN) bytes), or
    /// the rules' trie would pass its size limit
    /// ([`SessionLimits::max_path_mapping_trie_bytes`](crate::SessionLimits::max_path_mapping_trie_bytes)).
    #[error("Invalid path mapping rules: {0}")]
    InvalidPathMappingRule(#[from] openjd_expr::InvalidPathMappingRule),

    /// The session's session-wide
    /// [`cancel_token`](crate::SessionConfig::cancel_token) has been
    /// canceled, so the session can no longer be continued. A tokio
    /// [`CancellationToken`](tokio_util::sync::CancellationToken) can't be
    /// reset once canceled, so every later action would end `Canceled`;
    /// [`clear_ending_only`](crate::Session::clear_ending_only) refuses
    /// rather than return the session to `Ready` under a cancellation it
    /// can't undo. Only `exit_environment` and `cleanup` remain.
    #[error(
        "The session was canceled through its session-wide cancel token and cannot be continued."
    )]
    SessionCanceled,

    /// `ENV_PARAMS`: the Environment parameter values in the symbol table passed
    /// to
    /// [`Session::enter_environment`](crate::session::Session::enter_environment)
    /// or
    /// [`Session::enter_environment_with_output`](crate::session::Session::enter_environment_with_output),
    /// its `Env.RawParam.*` and `Env.Param.*` entries, cannot be bound for
    /// the Environment being entered (Template Schemas §4.5); the
    /// `enter_environment` documentation lists the reasons. Raised before any state for the Environment
    /// is recorded, so the Session stays `Ready`. `reason` quotes each name,
    /// type, value or error text it repeats from the values whole when it
    /// has at most 100 characters, and otherwise as its first and last 50
    /// characters with `...` between.
    #[error("Environment '{environment}': invalid Environment parameter values: {reason}")]
    InvalidEnvironmentParameters { environment: String, reason: String },

    /// `ENV_PARAMS`: the symbol table passed to
    /// [`Session::run_task`](crate::session::Session::run_task) has an
    /// Environment parameter entry, one named `Env.Param.<...>` or
    /// `Env.RawParam.<...>`
    /// ([`is_environment_parameter_symbol`](openjd_model::job::is_environment_parameter_symbol)).
    /// A Task's symbol table must not contain these entries: an
    /// Environment's parameter values are bound only in that Environment's
    /// own scope (Template Schemas §4.5). `symbol` is the name of the first
    /// such entry in the symbol table's order, whole when it has at most 100
    /// characters, and otherwise as its first and last 50 characters with
    /// `...` between. Raised before the action starts, so the call changes
    /// nothing and the Session stays `Ready`.
    #[error(
        "The symbol table for a Task contains the Environment parameter symbol '{symbol}'; \
         a Task's symbol table must not contain Env.Param.* or Env.RawParam.* entries."
    )]
    EnvironmentParameterInTaskSymbolTable { symbol: String },
}

fn format_expected(states: &[SessionState]) -> String {
    match states {
        [single] => single.to_string(),
        _ => states
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join(" or "),
    }
}
