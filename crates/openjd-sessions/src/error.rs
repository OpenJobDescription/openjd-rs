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

    /// An embedded file could not be materialized. `name` is the embedded
    /// file's `name` from the template. The variant reports:
    ///
    /// - a target directory that [`EmbeddedFiles::allocate_file_paths`]
    ///   rejects at its first file: one that is not absolute, and on POSIX
    ///   one that contains a NUL byte or whose final component is `..`;
    /// - on POSIX, an [`EmbeddedFiles`] without a session anchor that cannot
    ///   create or open its target directory at the first file it
    ///   allocates; the source's message then names the directory;
    /// - a failure to reserve an unnamed file, or to create, open, write, or
    ///   set the owner-only mode of an embedded file, including a path there
    ///   that is not a regular file and, on POSIX, the existence check of a
    ///   file without `data`. An unnamed-reservation mode failure's source
    ///   reads `could not set owner-only mode 0o600 on unnamed embedded-file
    ///   reservation '<path>': <error>`. On Linux, when a removed anchor
    ///   causes `ENOENT`, the source names the intended file and anchored
    ///   directory and explains that the pathname was not reopened; on other
    ///   POSIX platforms the runtime does not check for the removal, and the
    ///   source is the `ENOENT`. A content-write failure's
    ///   source reads `could not write contents to '<path>': <error>`; a
    ///   later owner-only mode failure reads `could not set owner-only mode
    ///   0o600 on '<path>' after writing its contents: <error>` (or `0o700`
    ///   for a runnable file). These contextual sources keep the original
    ///   error's kind and source;
    /// - on POSIX, in a cross-user materialization, a failure to open a file
    ///   without `data` again for its group and mode change, or a path there
    ///   that is not a regular file; the source's message then reads
    ///   `could not open '<path>' for the cross-user group and mode change:
    ///   <error>`. On Linux, when the anchor was removed, the message inserts
    ///   the anchored directory and refusal-to-reopen policy before
    ///   `<error>`.
    ///
    /// For the first two, `name` is the first file's name. A failed group
    /// lookup, group change, or mode change of a cross-user file is
    /// [`SessionError::PathPermissions`] instead.
    ///
    /// [`EmbeddedFiles`]: crate::embedded_files::EmbeddedFiles
    /// [`EmbeddedFiles::allocate_file_paths`]: crate::embedded_files::EmbeddedFiles::allocate_file_paths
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

    /// Failed to create or remove a temp directory.
    ///
    /// On POSIX it is also the error when
    /// [`Session::with_config`](crate::Session::with_config) cannot open the
    /// embedded-files directory it just created as the session's anchor;
    /// `path` is then that directory, and the source's message also names
    /// any of the session's new directories that could not be removed
    /// afterwards.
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

    /// A permission problem with the file or directory at `path`. It reports
    /// a failed cross-user group or mode change: the group lookup, the group
    /// or mode change itself, and for [`chown_for_user`] and the other
    /// path-based callers, the check and open of the path before it (on
    /// Windows, the DACL change). On POSIX it also reports, from
    /// [`Session::with_config`](crate::Session::with_config) under
    /// [`StickyBitPolicy::Strict`](crate::StickyBitPolicy::Strict), a session
    /// root beneath a directory that is world-writable without the sticky
    /// bit; `path` is then that directory.
    ///
    /// [`chown_for_user`]: crate::embedded_files::chown_for_user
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

/// The payload of an `std::io::Error` built by [`io_error_with_context`]: a
/// context string and the error it describes.
#[derive(Debug)]
struct IoErrorWithContext {
    context: String,
    source: std::io::Error,
}

impl std::fmt::Display for IoErrorWithContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.context, self.source)
    }
}

impl std::error::Error for IoErrorWithContext {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Wrap `source` in an `std::io::Error` of the same kind whose message is
/// `<context>: <source>`.
///
/// `std::io::Error::source` on the result returns `source` itself, so a
/// caller that walks the error chain can still read `source`'s
/// `raw_os_error()`.
pub(crate) fn io_error_with_context(context: String, source: std::io::Error) -> std::io::Error {
    std::io::Error::new(source.kind(), IoErrorWithContext { context, source })
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::error::Error as _;

    #[test]
    fn io_error_with_context_keeps_the_kind_message_and_source() {
        let error = io_error_with_context(
            String::from("could not open the thing"),
            std::io::Error::from_raw_os_error(nix::libc::ENOTDIR),
        );

        assert_eq!(error.kind(), std::io::ErrorKind::NotADirectory);
        assert_eq!(
            error.to_string(),
            format!(
                "could not open the thing: {}",
                std::io::Error::from_raw_os_error(nix::libc::ENOTDIR)
            )
        );
        let source = error
            .source()
            .and_then(|source| source.downcast_ref::<std::io::Error>())
            .expect("the source is the original error");
        assert_eq!(source.raw_os_error(), Some(nix::libc::ENOTDIR));
    }
}
