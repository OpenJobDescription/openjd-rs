# Error Handling

## Overview

`SessionError` in `error.rs` is the crate's error type, derived via `thiserror`. All
public session methods return `Result<_, SessionError>`.

## SessionError

```rust
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SessionError {
    #[error("Session must be in {} state, current: {current}", format_expected(.expected))]
    InvalidState {
        expected: Vec<SessionState>,
        current: SessionState,
    },

    #[error("Environment '{name}' {action} failed: {reason}")]
    EnvironmentScriptFailed { name: String, action: String, reason: String },

    #[error("Failed to resolve {context}: {reason}")]
    FormatString { context: String, reason: String },

    #[error("Failed to write embedded file '{name}': {source}")]
    EmbeddedFile { name: String, #[source] source: std::io::Error },

    #[error("Failed to create working directory {path}: {source}")]
    WorkingDirectory { path: PathBuf, #[source] source: std::io::Error },

    #[error("Failed to start subprocess '{command}': {source}")]
    SubprocessStart { command: String, #[source] source: std::io::Error },

    #[error("Failed to create temp directory in {path}: {source}")]
    TempDir { path: PathBuf, #[source] source: std::io::Error },

    #[error("{0}")]
    Runtime(String),

    #[error("Environment {id} has already been entered in this Session.")]
    DuplicateEnvironment { id: String },

    #[error("Unknown environment identifier: {identifier}")]
    UnknownEnvironment { identifier: String },

    #[error("Failed to set permissions on '{path}': {reason}")]
    PathPermissions { path: String, reason: String },

    #[error("Cross-user helper error: {0}")]
    HelperCommunication(String),

    #[error("Must exit the most recently entered environment first. Expected {expected}, got {got}")]
    LifoViolation { expected: String, got: String },

    #[error("The session was canceled through its session-wide cancel token and cannot be continued.")]
    SessionCanceled,
}
```

The enum is `#[non_exhaustive]`, allowing new variants to be added without breaking
consumers.

## Variant Design Rationale

### InvalidState

Guards every state transition. The `expected` field is `Vec<SessionState>` because some
operations accept multiple valid states (e.g., `exit_environment` accepts both `Ready`
and `ReadyEnding`). A `format_expected()` helper joins the variants with `" or "` for
display:

```rust
fn format_expected(states: &[SessionState]) -> String {
    match states {
        [single] => single.to_string(),
        _ => states.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(" or "),
    }
}
```

This produces messages like `"Session must be in READY state"` or
`"Session must be in READY or READY_ENDING state"`.

### EnvironmentScriptFailed

Captures the environment name and action (`"enter"` or `"exit"`) for diagnostics.
The `reason` is typically the subprocess exit code or a format string resolution error.

### FormatString

Wraps errors from `openjd_model::resolve_format_string()` and
`openjd_expr::evaluate_expression()`. The `context` field describes what was being
resolved (e.g., `"action command"`, `"embedded file data for 'MyScript'"`) to help
users locate the problem in their template.

### EmbeddedFile

Wraps `std::io::Error` when an embedded file cannot be materialized. The `name` field is
the embedded file's `name` from the template, not the filesystem path. The variant
reports:

- a target directory that allocation rejects at its first file: one that is not
  absolute, and on POSIX one that contains a NUL byte or whose final component is `..`;
  the source is then `InvalidInput`;
- on POSIX, an `EmbeddedFiles` without a session anchor that cannot create or open its
  directory when it allocates its first file (see
  [embedded-files.md § Phase 1](embedded-files.md#phase-1-allocate_file_paths)); the
  source then keeps the original error kind, its message gives the directory and the
  step that failed, and its own source is the original error, so the original
  `raw_os_error()` can still be read through the source chain;
- a failure to reserve an unnamed file, or to create, open, write, or set the
  owner-only mode of an embedded file, including a path there that is not a
  regular file and, on POSIX, the existence check of a file without `data`.
  An unnamed-reservation mode failure reads `could not set owner-only mode
  0o600 on unnamed embedded-file reservation '<path>': <error>`. On Linux,
  when a removed anchor causes `ENOENT`, the source includes the intended
  file and anchored directory and says the pathname was not reopened; on
  other POSIX platforms the source is the `ENOENT`. A
  content-write source reads `could not write contents to '<path>': <error>`.
  A later mode failure reads `could not set owner-only mode 0o600 on '<path>'
  after writing its contents: <error>` (or `0o700` for a runnable file). Each
  contextual source keeps the original error kind and source;
- on POSIX, in a cross-user materialization, a failure to open a file without `data`
  again for its group and mode change, or a path there that is not a regular file; the
  source's message then reads `could not open '<path>' for the cross-user group and mode
  change: <error>`, and the source keeps the original error kind and has the original
  error as its own source. On Linux, when the anchor was removed, the message inserts the
  anchored directory and refusal-to-reopen policy before `<error>`.

For the first two, `name` is the first file's name. The group lookup, the group change,
and the mode change of a cross-user embedded file report `PathPermissions` instead.

### WorkingDirectory and TempDir

Both wrap `std::io::Error` with the path that failed. `WorkingDirectory` reports a session
root that cannot be made absolute, and a failed create or write of a session file outside
the temporary-directory code: the helpers directory, the helper binary, and the file that
stores the path mapping rules. `TempDir` reports creating or removing a temporary
directory, which includes the session working directory and the embedded-files
directory. On POSIX it also reports `Session::with_config` failing to open the
embedded-files directory as the files directory anchor right after creating it. The
source then keeps the original error kind, reads
`could not open the embedded-files directory: <error>`, and has the original error as its
own source. `Session::with_config` then removes the two directories it created; a
directory it cannot remove is logged and named in that message, which reads
`could not open the embedded-files directory (cleanup after the failure could not remove
<path>: <error>): <error>`.

### SubprocessStart

Wraps `std::io::Error` from `tokio::process::Command::spawn()`. The `command` field is
the resolved command string, helping diagnose "command not found" errors.

### Runtime

Catch-all for errors that don't fit other variants. Used sparingly — most errors should
have a specific variant. Several former `Runtime` uses have been promoted to structured
variants (`DuplicateEnvironment`, `UnknownEnvironment`, `LifoViolation`,
`PathPermissions`, `HelperCommunication`). Remaining uses cover:
- Unexpected internal state
- Validation errors not yet promoted to structured variants

### DuplicateEnvironment

Returned when `enter_environment` is called with an identifier that is already in the
session's entered-environments stack. Prevents corrupting the LIFO stack.

### UnknownEnvironment

Returned when an operation references an environment identifier that doesn't exist in
the session.

### PathPermissions

Reports a failed cross-user group or mode change: the `chown`/`chmod` step itself, the
group lookup, or, for `chown_for_user` and the other path-based callers, the check and
open of the path before it (on Windows, the DACL change). The open of an embedded file
without `data` for its change reports `EmbeddedFile` instead. On POSIX,
`Session::with_config` under `StickyBitPolicy::Strict` also reports it for a session root
beneath a directory that is world-writable without the sticky bit. `path` is then that
directory, and the reason begins `Directory is world-writable without the sticky bit set.`
The `path` field is the filesystem path. `reason` contains the operating system error when
a system call failed, and otherwise a validation or file-type message, such as
`Invalid path (error: path '<path>' has '..' as its final component)`,
`Group '<group>' not found`, or `The path is neither a regular file nor a directory`.

A group change that the system refuses with `EPERM` has one of two reasons, chosen by the
owner of the path, which is read from the descriptor the change used. When the path's owner
is another user, such as for a file the session user put at the name of an embedded file
without `data`, or a directory it made, the reason gives both uids:
`Could not change ownership (error: EPERM: Operation not permitted): the path is owned by
uid <owner>, not by the process user (uid <euid>), so only its owner or a privileged process
can change its group.` Otherwise, and for every other error, the reason is the
group-membership hint: `Could not change ownership (error: <error>). Please ensure that uid
<euid> is a member of group <group>.` When the owner cannot be read, that text is followed by
`The path's owner could not be read (error: <error>).`

### HelperCommunication

Wraps IPC failures between the session and the embedded cross-user helper binary.
Covers protocol errors, unexpected helper exit, and stdin/stdout pipe failures.

### LifoViolation

Returned when `exit_environment` is called out of LIFO order. The `expected` field is
the identifier that should be exited next; `got` is the identifier that was requested.

### SessionCanceled

Returned by `clear_ending_only()` when the session-wide
`SessionConfig::cancel_token` has been canceled. A tokio `CancellationToken` can't be
reset once canceled, so every later action would end `Canceled` and make the session
ending-only again. Rather than return the session to `Ready` under a cancellation it
can't undo, `clear_ending_only()` refuses and leaves the session `ReadyEnding`; only
`exit_environment()` and `cleanup()` remain. Per-action cancels (`cancel_action()` and
`SessionCancelHandle`) don't raise this — they install a fresh token per action.

## Error Propagation Patterns

### Runner → Session

Runners return `Result<SubprocessResult, SessionError>`. The session maps these to
state transitions:
- `Ok(result)` with `result.state == Success` → `Ready` (or `ReadyEnding` if the session
  is ending-only)
- `Ok(result)` with `result.state` `Failed`, `Canceled` or `Timeout` → ending-only,
  `ReadyEnding`
- `Err(e)` → ending-only, `ReadyEnding` + error logged

See [session.md § Brittle Sessions](session.md#brittle-sessions).

### Rejections and failed actions

An error from `enter_environment`, `exit_environment`, `run_task` or `run_subprocess` is
one of two kinds:

- **A rejection**, from the up-front checks: `InvalidState`, `DuplicateEnvironment`,
  `MultipleWrapEnvironments`, `UnknownEnvironment`, `LifoViolation`, and `run_subprocess`'s
  `Runtime` argument checks. It changes nothing: the state, the entered environments and
  the last action's status are as they were, and no callback fires.
- **A failed action**, for any error once the call is accepted. For a failure before the
  subprocess starts (building the symbol table, resolving an environment's `variables`,
  path mapping, wrap-hook setup) the action status is `Failed` with the error's message;
  this matches the Python library, which reports these through `action_status` without
  raising. For an `onEnter`/`onExit` that runs and ends non-`Success`, the error is
  `EnvironmentScriptFailed` and the action status is the script's own terminal state
  (`Failed`, `Canceled` or `Timeout`); `run_task` instead returns `Ok` with that state.
  Either way the session is ending-only. One exception: `exit_environment` doesn't fail
  when only its `resolved_symtab` argument can't build the symbol table. It falls back
  to the table the environment was entered with, logs a warning, and runs the `onExit`
  ([session.md § Exit](session.md#exit) step 5).

The table in
[session.md § Failures before an action starts](session.md#failures-before-an-action-starts)
lists the rejections per call.

### Format string errors

Format string resolution can fail at multiple points:
- `resolve_action_args()` — command/args resolution
- environment `variables` resolution in `enter_environment`
- `write_file_contents()` — embedded file data resolution

All are wrapped in `SessionError::FormatString` with context describing the operation.

### I/O errors

File system operations (temp dir creation, embedded file writes, cleanup) produce
`std::io::Error` values wrapped in the appropriate `SessionError` variant with the
relevant path or name for diagnostics.

## Why thiserror

The `thiserror` crate provides derive macros for `std::error::Error` with `Display`
and `source()` implementations. This is the standard approach in the Rust ecosystem
for library error types — it's zero-cost at runtime and produces clean error messages.

The alternative (`anyhow`) is designed for applications, not libraries, and erases
type information that consumers need for error handling.
