# Public API

[README](README.md) · Public API

This document is the reference for the `openjd-sessions` crate's public API.
It describes the public types, functions, traits, and constants and their
signatures, organized by module role. The generated, CI-checked listings
[`public-api.txt`](public-api.txt) (Unix) and
[`public-api.windows.txt`](public-api.windows.txt) (Windows) are the complete
lists of public items and the authority on their exact signatures. Where they
disagree with this document, this document is wrong.

The crate is the Rust-side runtime for executing OpenJD sessions as defined in
the [How Jobs Are Run][spec-how-run] specification: a session is a worker-host
environment created to run a set of tasks from the same job, with zero or more
named environments (with `onEnter` / `onExit` actions and environment variables)
entered in order at the start and exited in reverse LIFO order at the end.

A typical caller (e.g. the Deadline Cloud worker agent) flow is:

1. Build a [`SessionConfig`] with the job parameters, path-mapping rules, and
   (optionally) a cross-user [`SessionUser`].
2. `Session::with_config(config)?` to create the session.
3. For each job/step environment, `session.enter_environment(env, resolved_symtab, …).await?`.
4. For each task, `session.run_task(script, task_params, resolved_symtab, …).await?`.
5. For each environment in reverse LIFO order, `session.exit_environment(id, …).await?`.
6. `session.cleanup()` when done.

Real-time progress, status, and env-var updates surface through the
`SessionConfig.callback` closure, which is invoked on every `openjd_*`
directive emitted to stdout by a running action and on every action state
transition.

[spec-how-run]: https://github.com/OpenJobDescription/openjd-specifications/wiki/How-Jobs-Are-Run

## Module Structure

```
openjd_sessions                 — crate root (most public items re-exported here)
├── action                      — ActionState, ActionMessage, ActionResult
├── action_status               — ActionStatus
├── embedded_files              — EmbeddedFiles, EndOfLine re-export
├── error                       — SessionError
├── let_bindings                — re-exports openjd_model::evaluate_let_bindings
├── logging                     — LogContent, session_log!, banner helpers
├── limits                      — SessionLimits (caps + evaluation budgets)
├── path_mapping                — re-exported from openjd_expr
├── runner                      — CancelMethod, ScriptRunnerState, runner modules
│   ├── env_script              — EnvironmentScriptRunner
│   └── step_script             — StepScriptRunner
├── session                     — Session, SessionConfig, SessionState, EnvironmentIdentifier
├── session_user                — SessionUser trait, PosixSessionUser, WindowsSessionUser
├── tempdir                     — TempDir, StickyBitPolicy, openjd_temp_dir
├── win32 (Windows only)        — Windows helpers (mostly crate-internal; get_process_user is public)
├── win32_permissions (feature = "test-utils")
│                               — DACL helpers for integration tests
└── fuzzing (feature = "fuzzing", #[doc(hidden)])
                                — crate-internal parsers re-exported for fuzz/
```

The `fuzzing` feature exists only for the out-of-tree fuzz harness in
`fuzz/` and is not part of the stable API. It exposes the subprocess-output
parsers, which are the most attacker-controlled input the runtime sees but
are otherwise crate-private:

```rust
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing {
    pub use crate::action_filter::{
        redact_openjd_redacted_env_requests, ActionFilter, ActionMessageKind,
        ActionMessageValue, FilterCallback,
    };
    pub const LOG_LINE_MAX_LENGTH: usize;
    pub fn decode_backslashreplace(bytes: &[u8]) -> Cow<'_, str>;
    pub fn truncate_line(line: &str) -> &str;
    /// One output line through the filter, as the subprocess reader runs it:
    /// (display line, passes through to the log, messages, saw openjd_fail).
    pub fn process_line(
        line: &str, filter: &mut ActionFilter, session_id: &str,
    ) -> (String, bool, Vec<ActionMessage>, bool);
}
```

SubprocessResult is re-exported at the crate root. The `subprocess`,
`action_filter`, `cross_user_helper`, `helper_binary`, `win32_file_locks`,
`win32_locate`, `win32_remove`,
and (outside `test-utils`) `win32_permissions` modules are
crate-internal.

The `subprocess` module is crate-internal. Its result type
([`SubprocessResult`]) is re-exported at the crate root so it can
appear in public return types, but the entry-point function
(`run_subprocess`) and configuration struct (`SubprocessConfig`) are
not part of the public API. Callers drive subprocess execution via
[`Session::run_task`] or [`Session::run_subprocess`] rather than
calling subprocess primitives directly.

## Constants

```rust
/// Notify period a cross-user cancel command uses after the helper has
/// the action's Run command, when the action's cancel method failed to
/// resolve and the caller gave no `time_limit` (see
/// embedded-cross-user-helper.md § Choosing the cancel command). Not the default grace of an action: that is 120 s for
/// `onRun` and 30 s for environment actions (runners.md).
pub const session::DEFAULT_CANCEL_NOTIFY_PERIOD_SECS: u64 = 5;
```

## Entry Points

### `Session`

The top-level type. A session owns a working directory, an optional
files directory, a symbol table, the entered-environments stack, and
(for cross-user work) a single long-lived helper subprocess.

```rust
pub struct Session { /* private fields */ }

impl Session {
    /// Primary constructor. Builds the session's `PathMapper` first,
    /// failing with `SessionError::InvalidPathMappingRule` before any
    /// directory is created when a rule is invalid (a relative source path, or a path longer than 32 KiB) or the rules' trie would pass its size limit.
    /// Then validates paths, creates a working directory (via a `TempDir`
    /// that gets cleaned up on drop), and, for cross-user sessions, spawns
    /// the embedded helper process. Path mapping rules are written to the
    /// JSON file behind `Session.PathMappingRulesFile` before each action.
    /// For a cross-user `user` on Linux, the directories' mode changes go
    /// through `/proc/self/fd` (see `TempDir::new`), so it fails with
    /// `SessionError::PathPermissions` when the proc filesystem is not
    /// mounted. On POSIX, a failure to open the embedded-files directory it
    /// just created is `SessionError::TempDir` for that directory, and the
    /// call removes that directory and the working directory before it
    /// returns; a directory it cannot remove is logged and named in the
    /// error's message.
    pub fn with_config(config: SessionConfig) -> Result<Self, SessionError>;

    // ── Accessors ──

    pub fn session_id(&self) -> &str;
    /// The lifecycle state. `ReadyEnding` is derived, not stored: it is
    /// `Ready` while the session is ending-only (session.md § Brittle
    /// Sessions).
    pub fn state(&self) -> SessionState;
    /// The session working directory: a new directory directly under the
    /// session root, named with 8 random characters from `[a-z0-9_]`.
    /// The name carries no part of the session ID; the session log records
    /// this path beside the session ID.
    pub fn working_directory(&self) -> &Path;
    pub fn files_directory(&self) -> &Path;
    pub fn environments_entered(&self) -> &[EnvironmentIdentifier];
    pub fn job_parameter_values(&self) -> &JobParameterValues;
    pub fn path_mapping_rules(&self) -> &[PathMappingRule];

    /// Latest action status — `None` before the first action runs.
    /// The `Session` calls the `SessionConfig.callback` on every update;
    /// this method lets callers poll the status at will.
    pub fn action_status(&self) -> Option<ActionStatus>;

    // ── Lifecycle actions (async) ──
    //
    // An error from these methods is either a rejection from the
    // up-front checks (wrong state, an unknown or duplicate environment,
    // LIFO order, the wrap-layer rule, run_subprocess's argument checks),
    // which changes nothing, or a failed action, which makes the session
    // ending-only. For a failure before the subprocess starts the action
    // status is Failed with the error's message; for an onEnter/onExit
    // that runs and ends non-Success the error is EnvironmentScriptFailed
    // and the status is the script's own terminal state (Failed, Canceled
    // or Timeout). A failed enter_environment leaves the environment
    // entered. See session.md § Failures before an action starts.

    /// Enter an environment (runs its `onEnter` action, if any).
    /// Returns the identifier used to later `exit_environment`.
    ///
    /// `resolved_symtab` is the filtered symbol table produced by
    /// `openjd_model::convert_environment_with_symtab`; it carries
    /// only the symbols this environment references. Passing it here is
    /// equivalent to setting `Environment::resolved_symtab`: the
    /// environment resolves against the argument when it is given and
    /// against `env.resolved_symtab` otherwise, and the table used is
    /// folded onto the stored environment, so later readers
    /// (`exit_environment`, the RFC 0008 wrap hooks) see it either way.
    /// If both are supplied, the argument wins. With neither, the
    /// session builds the table from its job parameter values.
    ///
    /// `os_env_vars` supplements the session-level env var map for
    /// this action only.
    pub async fn enter_environment(
        &mut self,
        env: &Environment,
        resolved_symtab: Option<&SerializedSymbolTable>,
        identifier: Option<&str>,
        os_env_vars: Option<&HashMap<String, String>>,
    ) -> Result<String, SessionError>;

    /// Same, but also returns the stdout captured from the onEnter
    /// script. Use when the caller needs to inspect or log the full
    /// output stream (e.g. openjd_cli's debug mode).
    pub async fn enter_environment_with_output(
        &mut self,
        env: &Environment,
        resolved_symtab: Option<&SerializedSymbolTable>,
        identifier: Option<&str>,
        os_env_vars: Option<&HashMap<String, String>>,
    ) -> Result<(String, String), SessionError>;

    /// Exit an environment. Must be called in LIFO order — the
    /// last-entered environment first. Fails with
    /// `SessionError::LifoViolation` if called out of order.
    ///
    /// `keep_session_running: false` makes the session ending-only,
    /// so it is ReadyEnding after this exit completes, blocking
    /// further work. `true` only means "don't make the session
    /// ending-only on this exit", so a session that was Ready stays
    /// Ready for later `run_task` / `enter_environment` calls unless
    /// the exit fails — either before its action starts (building the
    /// symbol table, path mapping, wrap-hook setup) or with an `onExit`
    /// that ends Failed, Canceled or Timeout — like any other action.
    /// The `onExit` resolves against `resolved_symtab` when it is given
    /// and against the table the environment was entered with when it is
    /// `None`. A `resolved_symtab` that can't build the symbol table
    /// doesn't fail the exit while the table the environment was entered
    /// with still builds: the `onExit` runs with that one and the session
    /// log records a warning (session.md § Exit).
    /// It never brings an ending-only session back to Ready, for example
    /// after an earlier action ended Failed, Canceled or Timeout;
    /// only `clear_ending_only` does that.
    pub async fn exit_environment(
        &mut self,
        identifier: &EnvironmentIdentifier,
        resolved_symtab: Option<&SerializedSymbolTable>,
        keep_session_running: bool,
        os_env_vars: Option<&HashMap<String, String>>,
    ) -> Result<String, SessionError>;

    /// Run a step's `onRun` action.
    ///
    /// `task_parameter_values` supplies `Task.Param.*` / `Task.RawParam.*`
    /// for this task's symbol table. `resolved_symtab` is the step-scope
    /// symbol table from `Step::resolved_symtab` (the session layers
    /// Task.* and Session.* over this base).
    pub async fn run_task(
        &mut self,
        script: &StepScript,
        task_parameter_values: Option<&TaskParameterSet>,
        resolved_symtab: Option<&SerializedSymbolTable>,
        os_env_vars: Option<&HashMap<String, String>>,
    ) -> Result<ActionResult, SessionError>;

    /// Run an ad-hoc subprocess within the session's environment.
    /// Unlike `run_task`, does not evaluate format strings, materialize
    /// embedded files, or apply path mapping. Used by the worker agent
    /// for install/sync operations.
    pub async fn run_subprocess(
        &mut self,
        command: &str,
        args: Option<&[String]>,
        timeout: Option<Duration>,
        os_env_vars: Option<&HashMap<String, String>>,
        use_session_env_vars: bool,
        log_banner_message: Option<&str>,
    ) -> Result<SubprocessResult, SessionError>;

    // ── Cancellation and cleanup ──

    /// Cancel the currently running action with its own cancel
    /// method. A `TERMINATE` action (including one that declares no
    /// cancelation) is killed at once. A `NOTIFY_THEN_TERMINATE` action
    /// is notified and killed after its declared grace, capped at
    /// `time_limit`; `Some(zero)` kills at once. Same-user and
    /// cross-user sessions follow the same rule, except that cross-user
    /// sends the grace in whole seconds, truncated: a grace under one
    /// second kills at once without the notify signal.
    ///
    /// `mark_action_failed: true` reports a cancelled action as
    /// Failed rather than Canceled in the final `ActionResult`. This
    /// matches the spec's "openjd_fail from stdout → cancel + mark
    /// failed" behavior.
    pub fn cancel_action(
        &mut self,
        time_limit: Option<Duration>,
        mark_action_failed: bool,
    ) -> Result<(), SessionError>;

    /// Thread-safe handle for cancelling the running action while the
    /// `Session` value is owned by the thread driving it. Reusable for
    /// the life of the session; see session.md § SessionCancelHandle.
    pub fn cancel_handle(&self) -> SessionCancelHandle;

    /// Take the session out of ending-only mode: ReadyEnding → Ready.
    /// The only way back to Ready after a Failed, Canceled or Timeout
    /// action or an ending `exit_environment`, whatever set it. Fails
    /// with `SessionError::InvalidState` in any other state. Runs no
    /// action and leaves the entered environments, the last action
    /// status and the environment variables as they were. Fails with
    /// `SessionError::SessionCanceled`, changing nothing, when the
    /// session-wide `SessionConfig.cancel_token` has been canceled — that
    /// cancellation is permanent, so the session can't return to Ready.
    /// A per-action cancel doesn't block it.
    ///
    /// Use with care: by default a session only allows shutdown after
    /// a failure. This is for callers that deliberately keep running
    /// work after that, and they take responsibility for the
    /// session's state (session.md § Brittle Sessions).
    pub fn clear_ending_only(&mut self) -> Result<(), SessionError>;

    /// Remove the working directory and associated temp files.
    /// Called automatically on drop as a safety net, but callers
    /// should call it explicitly at the end of a session to surface
    /// cleanup errors. On Windows it can block for 31 s or more per
    /// directory while it waits for other processes to release files
    /// (see `TempDir::cleanup`). A directory it cannot remove is logged
    /// at error level, not returned.
    pub fn cleanup(&mut self);

    // ── Builder-style configuration (post-construction) ──

    /// Replace the session's path-mapping rules, keeping the order given.
    /// Rebuilds the session's `PathMapper` and the derived
    /// `FunctionLibrary` used for evaluating `apply_path_mapping`. Fails
    /// with `SessionError::InvalidPathMappingRule` when a rule is invalid (a relative source path, or a path longer than 32 KiB) or the rules' trie would pass its size limit.
    pub fn with_path_mapping(self, rules: Vec<PathMappingRule>) -> Result<Self, SessionError>;

    /// Append to the existing rules (in-place). Between rules for the
    /// same location the one given last wins, so an added rule takes
    /// precedence over an existing one (`path_mapping_rules()` keeps both).
    /// On `SessionError::InvalidPathMappingRule` the rules are unchanged;
    /// its index counts from the first existing rule.
    pub fn extend_path_mapping_rules(
        &mut self, additional: Vec<PathMappingRule>,
    ) -> Result<(), SessionError>;

    /// Replace the session's profile (revision + extensions).
    /// Rebuilds the derived `FunctionLibrary`.
    pub fn with_profile(self, profile: openjd_model::ModelProfile) -> Self;

    /// The profile's enabled extensions as their spec-string names.
    pub fn get_enabled_extensions(&self) -> Vec<String>;

    // ── Miscellaneous ──

    /// Apply the session's redaction rules to a piece of text. Used
    /// by callers who generate log output themselves (rather than
    /// receiving it through the callback) and want to redact secrets.
    pub fn redact(&self, text: &str) -> String;

    /// Overwrite the current action's state — intended for the
    /// worker agent's mark-as-failed bookkeeping, not general use.
    pub fn override_action_state(&mut self, state: ActionState);

    /// Compute the cumulative env var map: process env + session
    /// env var changes (set by entered environments) + optional
    /// extras. Includes `OPENJD_SESSION_WORKING_DIR` automatically.
    pub fn evaluate_env_vars(
        &self,
        extra: Option<&HashMap<String, String>>,
    ) -> HashMap<String, Option<String>>;

    /// Build the action-time symbol table: Param.*, RawParam.*,
    /// Task.Param.*, Task.RawParam.*, Session.WorkingDirectory, and
    /// (if base is provided) everything already in the resolved
    /// step-scope symbol table. Fails with `SessionError::Runtime` when
    /// `base` cannot be deserialized; when, with no base, a job parameter
    /// value cannot be coerced to its declared type (a LIST[PATH] value may
    /// also be a single path); when a task parameter
    /// value other than CHUNK[INT] cannot be coerced to its declared type;
    /// when a PATH value, with or without a base, is not a string or path,
    /// or a LIST[PATH] value is not a list of them or a single path (see
    /// session.md); when a path is longer than
    /// `openjd_expr::path_mapping::MAX_PATH_LEN`; or when two keys
    /// conflict. Every error but the first names the symbol key.
    pub fn build_symbol_table(
        &self,
        task_parameter_values: Option<&TaskParameterSet>,
        base: Option<&SerializedSymbolTable>,
    ) -> Result<SymbolTable, SessionError>;
}
```

#### Test-only constructors

These are technically public but exist only for test instrumentation
(they allow building a `Session` that skips the full `SessionConfig`
pipeline). Production callers should use `with_config`.

```rust
impl Session {
    pub fn new_for_test(working_directory: PathBuf) -> Self;
    /// Never clears ending-only mode: `ReadyEnding` turns it on, and any
    /// other state leaves it as it was, so `Ready` on an ending-only
    /// session reports `ReadyEnding`.
    pub fn set_state_for_test(&mut self, state: SessionState);
    pub fn set_job_parameter_values_for_test(&mut self, values: JobParameterValues);
    pub fn set_cancel_writer_for_test(&mut self, writer: std::fs::File);
    pub fn set_helper_auth_token_for_test(&mut self, token: String);
    /// Called on the session thread after each later action registers for
    /// cancellation and right before its Run command goes to the
    /// cross-user helper, so a test can cancel in that window.
    pub fn set_before_helper_run_hook_for_test(&mut self, hook: Arc<dyn Fn() + Send + Sync>);
    /// Makes every later dup of the cross-user cancel pipe fail, so
    /// `clone_cancel_writer` returns `None`; no cancel path needs a dup.
    pub fn fail_cancel_pipe_dup_for_test(&mut self);
    pub fn clone_cancel_writer(&self) -> Option<std::fs::File>;
}
```

### `SessionConfig`

Every field is public so callers can build a config with struct syntax.
There is no constructor — callers fill in the fields they need and
accept defaults (via `Default` on the field types) for the rest.

```rust
pub struct SessionConfig {
    /// Opaque identifier used as a log correlation key. Not
    /// structurally meaningful to the session runtime.
    pub session_id: String,

    /// Resolved job parameter values. These become `Param.*` in the
    /// session's symbol table. Produce this via
    /// `openjd_model::preprocess_job_parameters`.
    pub job_parameter_values: JobParameterValues,

    /// Path-mapping rules from the spec's Path Mapping JSON object, in
    /// the order given. Registered as `apply_path_mapping(...)` in the session's
    /// function library at construction time. `with_config` fails with
    /// `SessionError::InvalidPathMappingRule` when a rule is invalid (a relative source path, or a path longer than 32 KiB) or the rules' trie would pass its size limit.
    pub path_mapping_rules: Option<Vec<PathMappingRule>>,

    /// If true, `cleanup()` skips the working-directory removal —
    /// useful for post-mortem debugging of a failed job.
    pub retain_working_dir: bool,

    /// Invoked on every action state transition (Running, Success,
    /// Failed, Canceled, Timeout) and on every `openjd_*` directive
    /// parsed from stdout. The first argument is the session_id; the
    /// second is the current ActionStatus.
    pub callback: Option<SessionCallbackType>,

    /// Extra environment variables applied to every action in the
    /// session. Layered under per-environment `openjd_env` changes
    /// and per-action `os_env_vars` overrides.
    pub os_env_vars: Option<HashMap<String, String>>,

    /// Parent directory under which the session working directory
    /// will be created, with an 8-character random name. Defaults to the
    /// platform-specific OpenJD directory: `<std::env::temp_dir()>/OpenJD`
    /// on POSIX, and `%PROGRAMDATA%\Amazon\OpenJD` on Windows, with a
    /// `C:\ProgramData\Amazon\OpenJD` fallback (see `openjd_temp_dir`).
    /// A relative root, configured or derived from a relative `TMPDIR` on
    /// POSIX or `PROGRAMDATA` on Windows, is made absolute against the
    /// current directory when the session is created.
    pub session_root_directory: Option<PathBuf>,

    /// Cross-user execution: when set, actions run as this user via
    /// the embedded cross-user helper process. See [Cross-User Execution](#cross-user-execution).
    pub user: Option<Arc<dyn SessionUser>>,

    /// Revision + extensions profile. Drives which expression
    /// functions are available (via
    /// `profile.to_expr_profile(HostContext::WithRules(rules))`) and
    /// whether redaction is active (REDACTED_ENV_VARS extension).
    /// `None` means "current revision, no extensions."
    pub profile: Option<openjd_model::ModelProfile>,

    /// External cancellation token. When cancelled, cancels the
    /// current action (if any) and prevents new actions from
    /// starting. Action cancel tokens are constructed as child
    /// tokens of this parent, so cancelling the parent cascades.
    pub cancel_token: Option<CancellationToken>,

    /// Policy for parent-directory sticky-bit checks (POSIX only;
    /// ignored on Windows). Default: `Strict` (fail-closed).
    pub sticky_bit_policy: StickyBitPolicy,

    /// Debug aid — accumulate subprocess stdout into result strings.
    /// Production callers should leave this false and observe
    /// output via the real-time callback instead.
    pub debug_collect_stdout: bool,

    /// Whether to echo `openjd_*` directive lines (e.g.
    /// `openjd_progress`, `openjd_status`, `openjd_env`,
    /// `openjd_redacted_env`, …) from subprocess stdout to the
    /// session log. Default: `true`, matching the Python
    /// `openjd-sessions` reference implementation.
    ///
    /// When `false`, recognised directives are still parsed and
    /// acted on (progress updates, env-var changes, redacted-value
    /// registration, …) but the directive lines themselves are
    /// filtered out of the log stream.
    ///
    /// **Redaction interaction**: regardless of this flag, values
    /// from `openjd_redacted_env` directives are added to the
    /// session's redaction set *before* the originating line is
    /// considered for pass-through. So when
    /// `echo_openjd_directives = true`, the directive line that
    /// introduces a secret is logged in its already-redacted form
    /// (`NAME=********`); subsequent occurrences of the secret in
    /// any log line are also redacted. Setting this flag to
    /// `false` does not improve security — it just removes the
    /// directive lines from operator-facing output.
    pub echo_openjd_directives: bool,

    /// Caller-policy caps and evaluation budgets enforced during
    /// action resolution. Task execution is the enforcement boundary
    /// for resolved-value limits — a worker can run a job that never
    /// passed through this client's template validation or job
    /// creation. Mirrors the corresponding
    /// `openjd_model::CallerLimits` fields a submitting service would
    /// set. Default: no limits beyond the spec.
    pub limits: SessionLimits,
}
```

#### `SessionLimits`

```rust
/// From the `limits` module; re-exported at the crate root.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionLimits {
    /// Cap on the resolved action `command` (§5.1) and on each final
    /// argv entry an `args` element produces (§5.2, after null-skip
    /// and list-flatten). The spec sets no maximum but notes the OS
    /// imposes one; this surfaces that failure legibly instead of an
    /// opaque spawn error.
    pub max_resolved_arg_len: Option<usize>,
    /// Cap on each resolved embedded-file `data` value (§6.1.2 sets
    /// no spec limit).
    pub max_resolved_data_len: Option<usize>,
    /// Memory budget in bytes for each format-string expression
    /// evaluation. `None` = `openjd_expr::DEFAULT_MEMORY_LIMIT`
    /// (100 MB, the Expression Language spec default).
    pub max_eval_memory_bytes: Option<usize>,
    /// Operation budget per expression evaluation. `None` =
    /// `openjd_expr::DEFAULT_OPERATION_LIMIT` (10 million).
    pub max_eval_operations: Option<usize>,
    /// Limit on the estimated size of the path mapping trie
    /// (`PathMapper::with_max_trie_bytes`). `None` = 30 MiB
    /// (`openjd_expr::path_mapping::DEFAULT_MAX_TRIE_BYTES`). Applies in
    /// `with_config`, `with_path_mapping` and `extend_path_mapping_rules`.
    pub max_path_mapping_trie_bytes: Option<usize>,
}

/// Mirror the run-time-relevant fields of a submitting service's
/// `openjd_model::CallerLimits` (the four fields above); fields with
/// no run-time counterpart are ignored. Lets one policy value drive
/// both the model-side stages and the session runtime without drift.
impl From<&openjd_model::CallerLimits> for SessionLimits;
```

Violations surface as `SessionError::FormatString` with reason
`resolved value is {n} characters, exceeding the maximum of {max}.`
(caps) or the evaluator's budget-exceeded message (budgets). The
runners and `EmbeddedFiles` receive the value via their `with_limits`
builders; `Session::with_config` threads it everywhere automatically.

#### `SessionCallbackType`

```rust
pub type SessionCallbackType =
    Box<dyn Fn(&str, &ActionStatus) + Send + Sync>;
```

Called with `(session_id, action_status)` on every state transition
and every parsed directive. Must be cheap and non-blocking — it runs
on the session's action-driving task. The Deadline Cloud worker agent
uses it to forward updates to the control plane.

### `SessionState`

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// Can start new actions or enter environments.
    Ready,
    /// An action is running.
    Running,
    /// Cancellation has been requested; the subprocess is being torn down.
    Canceling,
    /// Ending-only: environments can still be exited but no new actions
    /// can start until `Session::clear_ending_only` is called.
    ReadyEnding,
    /// All environments exited; `cleanup()` may be called.
    Ended,
}
```

Displays as the SCREAMING_SNAKE_CASE spec name (`Ready` → `"READY"`,
etc.) for interop with the Python reference implementation.

### `EnvironmentIdentifier`

```rust
pub type EnvironmentIdentifier = String;
```

Opaque identifier used to refer to an entered environment. Returned
by `enter_environment`, consumed by `exit_environment`. The caller may
supply its own identifier string or let the session auto-generate one.

## Action Types

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionState {
    Running,
    Success,
    Failed,
    Canceled,
    Timeout,
}

/// Parsed `openjd_*` directive from a running action's stdout.
#[derive(Debug, Clone)]
pub enum ActionMessage {
    /// `openjd_progress: <number>`
    Progress(f64),
    /// `openjd_status: <message>`
    Status(String),
    /// `openjd_fail: <message>`
    Fail(String),
    /// `openjd_env: <var>=<value>` — only valid in onEnter actions.
    SetEnv { name: String, value: String },
    /// `openjd_unset_env: <var>` — only valid in onEnter actions.
    UnsetEnv { name: String },
    /// `openjd_redacted_env: <var>=<value>` — value added to the
    /// redaction set, env var set. REDACTED_ENV_VARS extension.
    RedactedEnv { name: String, value: String },
    /// Internal signal (emitted from ActionFilter when a malformed
    /// env-directive is detected): cancel this action and mark it
    /// failed.
    CancelMarkFailed { fail_message: String },
}

/// Result of a completed action. `stdout` is non-empty only when
/// `SessionConfig.debug_collect_stdout` is true; otherwise output is
/// observable through the callback only.
#[derive(Debug)]
pub struct ActionResult {
    pub state: ActionState,
    pub exit_code: Option<i32>,
    pub stdout: String,
}

#[derive(Debug, Clone)]
pub struct ActionStatus {
    pub state: ActionState,
    pub progress: Option<f64>,
    pub status_message: Option<String>,
    pub fail_message: Option<String>,
    pub exit_code: Option<i32>,
    pub started_at: Option<SystemTime>,
    pub ended_at: Option<SystemTime>,
}
```

All of `ActionState`, `ActionMessage`, and `ActionStatus` implement
`Display` / `Debug`. `ActionStatus` also implements `Default`.

## Subprocess Results

```rust
/// Result of running a subprocess action.
#[derive(Debug)]
pub struct SubprocessResult {
    pub state: ActionState,
    pub exit_code: Option<i32>,
    /// Accumulated stdout. Empty unless
    /// `SessionConfig.debug_collect_stdout` was true.
    pub stdout: String,
}
```

`SubprocessConfig` and `run_subprocess` are **not** part of the public
API — they are crate-internal and subject to change. Callers drive
subprocesses via `Session::run_task` / `Session::run_subprocess`.

## Runners

Two runners exist, one per action kind. Both are primarily internal
(the session calls them), but they are exposed so callers that need
to drive a single action without a full session can do so — for
example, `openjd-cli`'s unit tests and tools that debug a single
action against a mock session.

The public constructors always dispatch actions as the process user. On POSIX,
their `user` argument configures embedded-file group and mode permissions. On
Windows, the low-level runners do not apply a DACL from `user`; access follows
the caller-supplied files directory's ACL and inheritance. When `user`
represents another user, embedded-file setup can run, but execution fails with
`SessionError::Runtime` when it reaches subprocess dispatch: `Cross-user subprocess execution requires
the helper binary. Use run_via_helper instead of run_subprocess for cross-user
actions.` Only `Session::with_config` can attach the crate-private helper, so
callers that need cross-user action execution must use `Session`. A `user`
that represents the process user runs normally without a helper.

### `EnvironmentScriptRunner`

```rust
pub struct EnvironmentScriptRunner { /* private fields */ }

impl EnvironmentScriptRunner {
    pub fn new(
        session_id: &str,
        working_directory: PathBuf,
        files_directory: PathBuf,
        user: Option<Arc<dyn SessionUser>>,
    ) -> Self;

    // Builder-style configuration
    pub fn with_redactions(self, enabled: bool) -> Self;
    pub fn with_debug_collect_stdout(self, collect: bool) -> Self;
    pub fn with_initial_redacted_values(self, values: Vec<String>) -> Self;
    pub fn with_cancel_token(self, token: CancellationToken) -> Self;
    pub fn with_cancel_request_rx(
        self,
        rx: tokio::sync::watch::Receiver<Option<Duration>>,
    ) -> Self;

    /// Run the environment's onEnter action. Returns immediately if
    /// the environment has no `onEnter`.
    pub async fn enter(
        &mut self,
        env: &Environment,
        symtab: &SymbolTable,
        library: Option<&FunctionLibrary>,
        env_vars: &HashMap<String, Option<String>>,
        message_tx: mpsc::UnboundedSender<ActionMessage>,
    ) -> Result<SubprocessResult, SessionError>;

    /// Run the environment's onExit action. Enforces a default timeout
    /// of 5 minutes if `action.timeout` is not specified.
    pub async fn exit(
        &mut self,
        env: &Environment,
        symtab: &SymbolTable,
        library: Option<&FunctionLibrary>,
        env_vars: &HashMap<String, Option<String>>,
        message_tx: mpsc::UnboundedSender<ActionMessage>,
    ) -> Result<SubprocessResult, SessionError>;

    pub fn cancel(&self);
    pub fn state(&self) -> ScriptRunnerState;
}
```

Each action writes the environment's embedded files into `files_directory`,
which it allocates with `EmbeddedFiles::allocate_file_paths` (see
[Embedded Files](#embedded-files)). So `files_directory` must be absolute: on
every platform, a relative one fails the action at the first embedded file
with `SessionError::EmbeddedFile`. On POSIX, a missing `files_directory` is
created at the first embedded file, and a symbolic link at its final
component, or a directory the process cannot read (unless it can bypass
permission checks), fails the action with `SessionError::EmbeddedFile` too.
The runners a `Session` builds write beneath the session's own files
directory.

### `StepScriptRunner`

```rust
pub struct StepScriptRunner { /* private fields */ }

impl StepScriptRunner {
    pub fn new(
        session_id: &str,
        working_directory: PathBuf,
        files_directory: PathBuf,
        user: Option<Arc<dyn SessionUser>>,
    ) -> Self;

    // Same builder methods as EnvironmentScriptRunner
    pub fn with_redactions(self, enabled: bool) -> Self;
    pub fn with_debug_collect_stdout(self, collect: bool) -> Self;
    pub fn with_initial_redacted_values(self, values: Vec<String>) -> Self;
    pub fn with_cancel_token(self, token: CancellationToken) -> Self;
    pub fn with_cancel_request_rx(
        self,
        rx: tokio::sync::watch::Receiver<Option<Duration>>,
    ) -> Self;

    /// Evaluate let bindings, materialize embedded files, then run
    /// the `onRun` action.
    pub async fn run(
        &mut self,
        script: &StepScript,
        symtab: &SymbolTable,
        library: Option<&FunctionLibrary>,
        env_vars: &HashMap<String, Option<String>>,
        message_tx: mpsc::UnboundedSender<ActionMessage>,
    ) -> Result<SubprocessResult, SessionError>;

    pub fn cancel(&self);
    pub fn state(&self) -> ScriptRunnerState;
}
```

`StepScriptRunner::new` takes `files_directory` with the same requirements as
`EnvironmentScriptRunner::new`: each run allocates the step's embedded files
in it, so a relative one, and on POSIX a symbolic link at its final component
or a directory the process cannot read, fails the run at the first embedded
file with `SessionError::EmbeddedFile`, and a missing one is created there.

### `ScriptRunnerState`

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptRunnerState {
    Ready, Running, Canceling, Canceled, Timeout, Failed, Success,
}
```

Implements `Display`.

### `CancelMethod`

```rust
#[derive(Debug, Clone)]
pub enum CancelMethod {
    /// Immediately terminate via SIGKILL / TerminateProcess.
    Terminate,
    /// Send SIGTERM / CTRL_BREAK_EVENT, wait for grace period, then
    /// SIGKILL / TerminateProcess.
    NotifyThenTerminate { terminate_delay: Duration },
}
```

The session derives this from an action's `cancelation` field per
spec §5.3. Displays as `"Terminate"` or `"NotifyThenTerminate(30s)"`.

## Session User (Cross-User Execution)

```rust
pub trait SessionUser: Send + Sync + std::fmt::Debug {
    fn user(&self) -> &str;
    fn group(&self) -> &str;
    fn is_process_user(&self) -> bool;
    fn as_any(&self) -> &dyn std::any::Any;
}
```

Implementations are platform-specific.

### POSIX: `PosixSessionUser`

```rust
#[cfg(unix)]
#[derive(Debug, Clone)]
pub struct PosixSessionUser {
    pub user: String,
    pub group: String,
}

#[cfg(unix)]
impl PosixSessionUser {
    /// Create a PosixSessionUser. If `group` is None, defaults to
    /// the current process's effective group.
    pub fn new(user: &str, group: Option<&str>) -> Self;
}
```

### Windows: `WindowsSessionUser`

Two authentication modes:

- **Password mode** (non-Session 0): `WindowsSessionUser::with_password(user, password)`.
  Credentials are validated immediately via `LogonUserW`.
- **Logon token mode** (Session 0, services, SSH): `WindowsSessionUser::with_logon_token(user, token)`.
  Used when the caller already has a logon token from the OS.
- **Same-user** (no credentials needed): `WindowsSessionUser::for_process_user()`.

```rust
#[cfg(windows)]
pub struct WindowsSessionUser { /* private fields */ }

#[cfg(windows)]
impl WindowsSessionUser {
    pub fn for_process_user() -> Result<Self, String>;

    pub fn with_password(
        user: &str, password: &str,
    ) -> Result<Self, BadCredentialsError>;

    pub fn with_logon_token(
        user: &str,
        token: windows::Win32::Foundation::HANDLE,
    ) -> Result<Self, String>;

    pub fn password(&self) -> Option<&str>;
    pub fn logon_token(&self) -> Option<windows::Win32::Foundation::HANDLE>;
}

#[cfg(windows)]
#[derive(Debug, thiserror::Error)]
pub enum BadCredentialsError {
    #[error("The username or password is incorrect.")]
    LogonFailure,
    #[error("{0}")]
    Other(String),
}
```

`WindowsSessionUser` is `Send + Sync` via explicit `unsafe impl` —
the `HANDLE` it carries is a kernel object that is process-wide and
safe to share across threads, even though `windows-rs` marks `HANDLE`
as `!Send` by convention. See the source for the full safety
argument.

The Windows items name types from the `windows` crate:
`windows::Win32::Foundation::HANDLE` here and on the `win32` module's
`LogonToken`, `SpawnedProcess`, `spawn_as_user*` and
`environment_for_user`, and `windows::core::Error` (the
`windows-result` crate's `Error`) as the error of `get_process_user`,
`logon_user` and `environment_for_user`. These are the types of
`windows` 0.101 (see `crates/openjd-sessions/Cargo.toml`). A caller that
constructs one of these values or names its type must use `windows`
0.101 (or `windows-result` 0.101), because each `0.x` release of these
crates defines distinct types. A bump of the `windows` requirement is a
breaking change for those callers.

## Embedded Files

```rust
pub mod embedded_files {
    /// Scope for embedded file symbol table entries — controls the
    /// variable prefix (`Task.File.*` vs `Env.File.*`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum EmbeddedFilesScope { Step, Env }

    impl EmbeddedFilesScope {
        pub fn prefix(&self) -> &'static str;  // "Task.File" or "Env.File"
    }

    /// Re-exported from openjd_model::types::EndOfLine.
    pub use openjd_model::types::EndOfLine;

    /// Convert line endings in data based on the specified mode.
    /// `EndOfLine::Auto` maps to `Crlf` on Windows, `Lf` elsewhere.
    pub fn convert_line_endings(data: &str, eol: EndOfLine) -> Vec<u8>;

    /// Write raw content to a file, creating parent directories as
    /// needed, with permissions 0o600 on POSIX. POSIX rejects the same
    /// final components as `write_embedded_file_with_options`.
    pub fn write_embedded_file(
        path: &Path, data: &str,
    ) -> Result<(), std::io::Error>;

    /// Write with `runnable` (0o700 on POSIX, else 0o600) and
    /// `end_of_line` options. On POSIX only the final path component is
    /// protected, and these fail without writing:
    /// - a symbolic link there (`ELOOP` on Linux and macOS);
    /// - a FIFO with no reader, without blocking (`ENXIO`, or `EACCES`
    ///   when the process may not write the FIFO);
    /// - a FIFO with a reader (`InvalidInput`);
    /// - any other existing path that is not a regular file, such as a
    ///   directory, a socket, or a device;
    /// - a path whose final component is empty, `.`, or `..`
    ///   (`InvalidInput`);
    /// - a path that contains a NUL byte anywhere (`InvalidInput`, the
    ///   message `file name contained an unexpected NUL byte`, and no raw
    ///   OS error), before any system call.
    /// A symbolic link earlier in the path is followed. The path is opened
    /// as `open(2)` opens it: a relative path is resolved against the
    /// current directory, a path longer than the system allows fails
    /// (`ENAMETOOLONG` on Linux), and creating the file needs write and
    /// search permission on the parent directory, and no read permission
    /// on it.
    pub fn write_embedded_file_with_options(
        path: &Path,
        data: &str,
        runnable: bool,
        end_of_line: Option<EndOfLine>,
    ) -> Result<(), std::io::Error>;

    /// Adjust ownership/permissions on a file for cross-user access.
    /// POSIX opens the path without following a symbolic link in its
    /// final component, then applies the user's group + 0o660/0o770
    /// through that descriptor, widening the mode only after the group
    /// is set. Trailing `/` and `/.` markers are removed first, so a path
    /// such as `link/` cannot bypass the final-component check; `dir/`
    /// and `file/` name a directory and a regular file, and a relative
    /// path of only `.` components, such as `.` or `./`, names the
    /// current directory. On POSIX it fails with
    /// `SessionError::PathPermissions`:
    /// - before any system call, with the reason `Invalid path (error:
    ///   ...)`, for a path that contains a NUL byte (`file name contained
    ///   an unexpected NUL byte`), the empty path (`the path is empty`),
    ///   or a path whose final component, once the markers are removed,
    ///   is `..` (`path '<path>' has '..' as its final component`);
    /// - for a symbolic link in the final component;
    /// - for a path that is neither a regular file nor a directory (a
    ///   FIFO, socket, or device);
    /// - when the group cannot be found or set; when the change is
    ///   refused (`EPERM`) for a path whose owner is another user, the
    ///   reason gives the uids of the owner and of the process user
    ///   instead of the group-membership hint;
    /// - on Linux, when the proc filesystem is not mounted, because the
    ///   mode change goes through `/proc/self/fd`;
    /// - on other POSIX platforms, when the process cannot read the path,
    ///   unless it can bypass permission checks.
    /// Windows sets a DACL granting the session user Modify access.
    pub fn chown_for_user(
        path: &Path,
        user: &dyn SessionUser,
        runnable: bool,
    ) -> Result<(), SessionError>;

    /// Compute the symbol table key for an embedded file:
    /// `{scope.prefix()}.{name}`.
    pub fn symtab_key(scope: EmbeddedFilesScope, name: &str) -> String;

    /// Test-only query used by permission tests that need group 0 to be a
    /// group the process cannot set. Available on POSIX only with the
    /// `test-utils` feature and hidden from generated documentation.
    #[cfg(all(unix, feature = "test-utils"))]
    #[doc(hidden)]
    pub fn process_may_set_group_zero_for_test() -> bool;

    /// Two-phase embedded file materializer.
    ///
    /// Phase 1: `allocate_file_paths()` — allocates paths and sets
    /// `Task.File.X` / `Env.File.X` entries in the symbol table.
    /// This must run before let bindings evaluate, so the bindings
    /// can reference the file paths.
    ///
    /// Phase 2: `write_file_contents()` — evaluates each file's
    /// `data` format string (which may reference let bindings) and
    /// writes the content to disk.
    pub struct EmbeddedFiles { /* private fields */ }

    impl EmbeddedFiles {
        pub fn new(
            scope: EmbeddedFilesScope,
            session_files_directory: PathBuf,
            session_id: &str,
        ) -> Self;

        pub fn with_user(self, user: Option<Arc<dyn SessionUser>>) -> Self;

        pub fn allocate_file_paths(
            &mut self,
            files: &[EmbeddedFile],
            symtab: &mut SymbolTable,
        ) -> Result<(), SessionError>;

        pub fn write_file_contents(
            &self,
            symtab: &SymbolTable,
            library: Option<&FunctionLibrary>,
        ) -> Result<(), SessionError>;
    }
}
```

`EmbeddedFiles::new` takes an absolute directory. Before anything touches the
disk, `allocate_file_paths()` checks the directory, then the `filename` of
each file that has one, so a rejected directory or filename leaves the disk
and the symbol table unchanged. It rejects a directory that is not
absolute, on every platform, and on POSIX one that contains a NUL byte or
whose final component, once trailing `/` and `/.` markers are removed, is
`..`. Each is `SessionError::EmbeddedFile` for the first file, whose source is
`InvalidInput` with no raw OS error and the message
`the embedded-files directory '<path>' must be an absolute path`,
`the embedded-files directory '<path>': file name contained an unexpected NUL
byte`, or `path '<path>' has '..' as its final component`. An unsafe
`filename` is `SessionError::EmbeddedFilePath` for its file.

On POSIX, `write_file_contents()` resolves each destination beneath the files
directory anchor, an open descriptor for the embedded-files directory, using
`openat` with the validated file name. A session supplies an anchor that
`Session::with_config` opens before the session runs any action. For an
`EmbeddedFiles` built directly with `EmbeddedFiles::new`,
`allocate_file_paths()` opens one at the first file, creating the directory if
needed. Allocation with no files leaves the disk unchanged. The directory's final
component must not be a symbolic link, and a trailing `/` or `/.` is removed
before that check so it cannot be bypassed; the directory is created and opened
by the path without those markers, so a missing `<dir>/missing/.` is created as
`<dir>/missing`, while error messages and the registered file paths keep the
caller's spelling. The process needs read permission
on it, unless it can bypass permission checks. A failure to create or open it
fails allocation with `SessionError::EmbeddedFile` for the first file, whose
message names the directory (`could not create the embedded-files directory
<path>: <error>` or `could not open the embedded-files directory <path>:
<error>`). Its source has the kind of the operating-system error, which is the
next error in the source chain. A direct caller sees such a target when it
allocates, before any write. The directories that allocation created stay when
the open fails. Renaming or replacing the directory pathname
after the anchor is open cannot redirect writes, ownership changes, or mode
changes. If the anchored directory is removed, later file operations fail
closed with `ENOENT`. A directory recreated at the same pathname is not
adopted because the runtime does not reopen a pathname the session user may
have replaced. The `SessionError::EmbeddedFile` reports the original
`ENOENT`. On Linux, the only platform where the runtime checks for the
removal, it also includes the intended file and anchored directory and
explains that the directory was removed and the pathname was not reopened. A symbolic link in the final path component is rejected. A FIFO there
fails without blocking: with no reader the open fails at once, with `ENXIO`
when the process may open the FIFO for writing and with `EACCES` when it may
not, such as a FIFO the session user made with mode 0o644, and with a reader
the path is rejected as not a regular file before anything is written.
Writes follow a hard link planted at the final component, which they cannot
detect (see
[embedded-files.md](embedded-files.md#posix-operations-that-reject-symbolic-links-and-directory-replacement)).
A file without `data` keeps any contents it has: a missing one is created
empty, with mode 0o666 less the `umask`, and an existing regular file, such
as an unnamed file's reservation from allocation, keeps its contents and
mode. Any existing path that is not a regular file, including a directory or
special file, is rejected. An unnamed file whose generated name already exists
fails allocation with `SessionError::EmbeddedFile`, and the existing file is
unchanged. If setting an unnamed reservation to mode 0o600 fails, its source
text is `could not set owner-only mode 0o600 on unnamed embedded-file
reservation '<path>': <error>`, and the original error kind and source remain
available. With a user that is not the process user, every file, named or
unnamed and with or without `data`, then gets the user's group and mode 0o660,
or 0o770 when it is runnable, and a file without `data` keeps its contents.
On POSIX other than Linux, that change opens a file without `data` read-only,
which needs read permission on the file, unless the process can bypass
permission checks. Other platforms open each embedded file by its full
path, so the directory-replacement protection is POSIX-only. A path that is
rejected, or that fails to open, is `SessionError::EmbeddedFile` with the
embedded file's name. A content-write failure has source text `could not write
contents to '<path>': <error>`. A later owner-only mode failure has source text
`could not set owner-only mode 0o600 on '<path>' after writing its contents:
<error>` (or mode `0o700` for a runnable file), so callers can tell that the
data was written. Each keeps the original error's kind and source. During a
cross-user change, an absent `data` field requires a reopen that returns
`SessionError::EmbeddedFile` for either an open failure or a non-regular path.
Its source normally reads `could not open '<path>' for the cross-user group and mode
change: <error>`. On Linux, when the anchor was removed, the source inserts
the anchored directory and refusal-to-reopen policy before `<error>`. A failed group
lookup, group change, or mode change of a cross-user file is
`SessionError::PathPermissions` with the file's path. A file without `data`
whose owner is another user, such as one the session user put at its name,
cannot get the group from a process that is not privileged, and the reason
then reads `Could not change ownership (error: EPERM: Operation not permitted):
the path is owned by uid <owner>, not by the process user (uid <euid>), so
only its owner or a privileged process can change its group.` A file with
`data` whose owner is another user fails before that, at the open or at the
owner-only mode change, with `SessionError::EmbeddedFile`. On Linux, cross-user
mode changes go through `/proc/self/fd/<fd>` and require the proc filesystem
to be mounted. On Windows, a file without `data` is handled by path: an
existing path is left alone, and a missing path is created.

The full caller-visible comparison is in
[embedded-files.md § Differences from the Python reference](embedded-files.md#differences-from-the-python-reference).
The main caller-visible differences are:

- Rust keeps operations beneath the opened directory anchor after the pathname
  is replaced; Python follows the replacement. If the anchored directory is
  removed, Rust fails closed even when the pathname is recreated, while Python
  writes into a recreated directory.
- Rust rejects a relative target, a final `..`, and a target that is a
  symbolic link to a directory. Python resolves or follows those paths. Both
  implementations reject a target containing a NUL byte, at different
  operations and with different messages (see the linked table).
- A symbolic link at a named file during allocation fails at allocation in
  Python and at the descriptor-bound write in Rust. Rust also rejects FIFO,
  socket, and device paths instead of blocking on or writing through them.
- Rust checks the complete filename list before creating the directory or
  reserving an unnamed file. Python can leave an earlier unnamed reservation
  when a later unsafe filename fails. Rust creates a missing target directory;
  Python never creates it (a named file fails at the write and an unnamed file
  fails during allocation).
- Rust rejects a generated-name collision instead of retrying, and its
  descriptor-bound group and mode changes can require `/proc/self/fd` on Linux
  or read permission on other POSIX platforms.

See the linked table for exact errors, operation ordering, unchanged paths, and
the remaining direct-caller cases.

## Let Bindings

```rust
pub mod let_bindings {
    /// Re-exported from openjd_model. Evaluates `"name = expr"`
    /// bindings in order against a base symbol table and returns an
    /// extended table with the new entries.
    pub use openjd_model::evaluate_let_bindings;
}
```

## Temp Directory

```rust
/// Platform-specific base dir for OpenJD session working directories:
/// Returns the OpenJD temp directory, creating it if needed.
///
/// `base_dir` is the OpenJD directory itself.
/// - `None` → derive from the environment:
///   - POSIX: `<std::env::temp_dir()>/OpenJD` (typically `/tmp/OpenJD`).
///   - Windows: `%PROGRAMDATA%\Amazon\OpenJD` (with a warning and fallback to
///     `C:\ProgramData\Amazon\OpenJD` if `PROGRAMDATA` is unset).
/// - `Some(p)` → use `p` directly.
///
/// Tests should pass `Some(...)` to avoid mutating process-global env vars.
pub fn tempdir::openjd_temp_dir(base_dir: Option<&Path>) -> Result<PathBuf, SessionError>;

/// Walk ancestors of `root_dir` looking for a world-writable directory
/// missing the sticky bit — a security risk that lets other users
/// rename or delete the session's files. Returns the first offending
/// path, or `None` if all ancestors are safe.
#[cfg(unix)]
pub fn tempdir::find_missing_sticky_bit(root_dir: &Path) -> Option<PathBuf>;

/// Sticky-bit policy: what to do if `find_missing_sticky_bit` returns
/// a path when creating a session working directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StickyBitPolicy {
    #[default]
    /// Refuse to create the session. Default.
    Strict,
    /// Log a warning but proceed.
    Warn,
    /// Skip the check entirely.
    Disabled,
}

/// RAII temp directory. Removes the directory on `cleanup()` — or,
/// best-effort, on drop if `cleanup()` was not called explicitly.
pub struct TempDir { /* private fields */ }

impl TempDir {
    /// `dir`: parent directory (defaults to `openjd_temp_dir(None)`).
    /// `prefix`: name prefix for the new subdirectory.
    /// `user`: if cross-user, sets group ownership and 0o770 perms, and
    /// fails with `SessionError::PathPermissions`, never widening the
    /// mode, when the user's group cannot be resolved or set; on Linux,
    /// when the proc filesystem is not mounted, because the mode change
    /// goes through `/proc/self/fd/<fd>`; and on POSIX other than Linux,
    /// when the process cannot read the new directory (a `umask` that
    /// clears owner read), unless it can bypass permission checks.
    pub fn new(
        dir: Option<&Path>,
        prefix: Option<&str>,
        user: Option<&dyn SessionUser>,
    ) -> Result<Self, SessionError>;

    pub fn path(&self) -> &Path;

    /// Removes the directory and everything in it. A second call returns
    /// `Ok(())` without touching the disk, even if the first call failed.
    ///
    /// On Windows this blocks for at least about 31 s when something in the
    /// directory is held open (longer with many files): each pass deletes what
    /// it can, and a pass that
    /// leaves anything behind is retried after 1, 2, 4, 8 and 16 s. Each failed
    /// pass logs a warning naming the files that could not be deleted and the
    /// processes holding them open. On other platforms a failure returns at
    /// once. Each failed pass also spends time finding the holders: seconds
    /// when hundreds of files are held, up to about 20 s on a slow machine.
    /// Errors with
    /// `SessionError::TempDir`, carrying the first error of the last pass,
    /// including `NotFound` when the directory was gone before the first
    /// pass. See tempdir.md "Cleanup retries on Windows".
    pub fn cleanup(&mut self) -> Result<(), SessionError>;
}

impl AsRef<Path> for TempDir { /* ... */ }
impl Drop for TempDir { /* best-effort cleanup */ }
impl std::fmt::Debug for TempDir { /* ... */ }
```

## Logging

```rust
/// Bitflag set describing the nature of a log record. The worker agent
/// routes records by content: only EXCEPTION_INFO | PROCESS_CONTROL |
/// HOST_INFO go to the worker log; all records go to CloudWatch via
/// the session log stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogContent: u32;

impl LogContent {
    pub const BANNER: LogContent          = 1 << 0;
    pub const FILE_PATH: LogContent       = 1 << 1;
    pub const FILE_CONTENTS: LogContent   = 1 << 2;
    pub const COMMAND_OUTPUT: LogContent  = 1 << 3;
    pub const EXCEPTION_INFO: LogContent  = 1 << 4;
    pub const PROCESS_CONTROL: LogContent = 1 << 5;
    pub const PARAMETER_INFO: LogContent  = 1 << 6;
    pub const HOST_INFO: LogContent       = 1 << 7;
}
```

Implements `log::kv::ToValue` so it can be attached to log records as
the `openjd_log_content` key.

```rust
/// Return the current time as microseconds since the Unix epoch.
/// Used by `session_log!` as the `openjd_timestamp_usec` value.
pub fn logging::timestamp_usec() -> u64;

/// Log a major section banner (surrounded by `=` lines).
pub fn logging::log_section_banner(session_id: &str, title: &str);

/// Log a minor section banner (surrounded by `-` lines).
pub fn logging::log_subsection_banner(session_id: &str, title: &str);
```

```rust
/// Emit a structured log record with session_id, openjd_log_content,
/// and a precise timestamp. Thin wrapper over `log::<level>!` that
/// fills in the structured kv fields openjd-sessions consumers expect.
///
/// Usage:
///   session_log!(info, session_id, LogContent::HOST_INFO, "message {}", arg);
#[macro_export]
macro_rules! session_log { /* ... */ }
```

## Error Type

```rust
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SessionError {
    /// Action requested from the wrong state (e.g. run_task in Ended).
    InvalidState { expected: Vec<SessionState>, current: SessionState },

    /// An onEnter/onExit script failed.
    EnvironmentScriptFailed { name: String, action: String, reason: String },

    /// Failed to resolve a format string.
    FormatString { context: String, reason: String },

    /// An embedded file could not be materialized; `name` is the file's
    /// `name` from the template. Reports a target directory that
    /// allocation rejects at its first file (not absolute; on POSIX, a
    /// NUL byte or a final `..`); on POSIX, an `EmbeddedFiles` without a
    /// session anchor that cannot create or open its directory at the
    /// first file, with the directory named in the source; a failure to
    /// reserve an unnamed file, or to create, open, write, or set the
    /// owner-only mode of an embedded file, including a path that is not
    /// a regular file and the POSIX existence check of a file without
    /// `data`; and, in a POSIX cross-user materialization, a failure to
    /// open a file without `data` again for its group and mode change,
    /// whose source reads `could not open '<path>' for the cross-user
    /// group and mode change: <error>`. An unnamed-reservation mode source
    /// reads `could not set owner-only mode 0o600 on unnamed embedded-file
    /// reservation '<path>': <error>`. On Linux, a removed-anchor source
    /// names the intended file and anchored directory and explains that the
    /// pathname was not reopened; on other POSIX platforms the runtime does
    /// not check for the removal and adds no such explanation, so a failed
    /// open or existence check has the `ENOENT` as its source, and the
    /// cross-user reopen keeps its `could not open` prefix before the
    /// `ENOENT`.
    /// Content-write and owner-only mode sources name the
    /// operation and path; the mode source also says the contents were
    /// already written. Contextual sources retain the original error kind
    /// and source. For the first two, `name` is the first file's name. The
    /// group lookup and the group and mode change of a cross-user file are
    /// `PathPermissions`.
    EmbeddedFile { name: String, source: std::io::Error },

    /// Embedded file's `filename` field resolved to an unsafe value
    /// (path separators, null bytes, `.`/`..`). Defense-in-depth:
    /// the model layer already rejects these at template validation
    /// time per spec §6.1.1, this is a second barrier before the
    /// filename joins the target directory.
    EmbeddedFilePath { name: String, filename: String, reason: String },

    /// Working directory creation failed.
    WorkingDirectory { path: PathBuf, source: std::io::Error },

    /// Subprocess couldn't be spawned.
    SubprocessStart { command: String, source: std::io::Error },

    /// Temp directory creation or cleanup failed. On POSIX also
    /// `Session::with_config` failing to open the embedded-files
    /// directory it just created as the session's anchor; the source's
    /// message then also names any of the session's new directories it
    /// could not remove.
    TempDir { path: PathBuf, source: std::io::Error },

    /// Generic runtime error with a human-readable message.
    Runtime(String),

    /// `enter_environment` called with an identifier already in use.
    DuplicateEnvironment { id: String },

    /// Referenced an environment identifier not in the session.
    UnknownEnvironment { identifier: String },

    /// A permission problem with `path`: a failed cross-user group or mode
    /// change (the group lookup, the group or mode change itself, and for
    /// `chown_for_user` and the other path-based callers the check and open
    /// of the path before it; on Windows, the DACL change), or, on POSIX,
    /// a session root beneath a directory that is world-writable without
    /// the sticky bit under `StickyBitPolicy::Strict`, where `path` is that
    /// directory.
    PathPermissions { path: String, reason: String },

    /// Cross-user helper IPC failed.
    HelperCommunication(String),

    /// Tried to exit an environment that wasn't the most recently
    /// entered one.
    LifoViolation { expected: String, got: String },

    /// RFC 0008 single-layer rule: `enter_environment` called with a
    /// wrap-hook-defining environment while another wrap-defining
    /// environment is already active. Raised before any state is
    /// recorded for the rejected environment; the session stays Ready.
    MultipleWrapEnvironments { existing: String, entering: String },

    /// A path mapping rule is invalid (a relative source path, or a path
    /// longer than 32 KiB), or the rules' trie would pass its size limit
    /// (`SessionLimits::max_path_mapping_trie_bytes`).
    /// From `with_config`, `with_path_mapping` and
    /// `extend_path_mapping_rules`. Display:
    /// "Invalid path mapping rules: path mapping rule <i>: <reason>".
    InvalidPathMappingRule(openjd_expr::InvalidPathMappingRule),

    /// `clear_ending_only()` called after the session-wide
    /// `SessionConfig.cancel_token` was canceled. That cancellation is
    /// permanent (a tokio token can't be reset), so the session can't be
    /// returned to Ready; only `exit_environment` and `cleanup` remain.
    SessionCanceled,
}
```

## Re-exports

```rust
pub use openjd_expr::path_mapping;           // the module
pub use openjd_expr::path_mapping::PathFormat;
pub use openjd_expr::path_mapping::PathMappingRule;
```

`PathFormat` and `PathMappingRule` are the types used on
`SessionConfig.path_mapping_rules`, re-exported so downstream callers
don't need to depend on `openjd-expr` directly. `PathMapper` and
`InvalidPathMappingRule` are reachable through the re-exported
`path_mapping` module.

## Cross-User Execution

The crate supports running actions as a different OS user. This is
backed by an embedded cross-user helper binary:

- POSIX: a single `sudo -i <helper>` is spawned at session creation.
  Subsequent actions are dispatched through the helper's stdin/stdout
  IPC, avoiding the ~1s sudo startup cost per action. Cancel commands
  from `cancel_action` and `SessionCancelHandle` go through
  `cancel_writer`, a dup of the helper's stdin made at setup and shared
  by every handle. A cancel that arrives before the action's Run command,
  a timeout and a bare token cancel go through the helper's own stdin.
- Windows: similar design using `CreateProcessWithLogonW` or
  `CreateProcessAsUserW` depending on which `WindowsSessionUser` mode
  is in use.

The helper binary itself is not part of the public API — it's
embedded at build time by `build.rs`. The public surface is just the
`SessionUser` trait and its implementations.

## Platform Support

Primary target: POSIX / Linux (the main Deadline Cloud worker
platform). Windows support covers same-user execution, cross-user
execution with both password and logon-token `WindowsSessionUser`
modes, temp dir and embedded file permissions via ACLs, and process
tree kill via `CreateToolhelp32Snapshot`. A Windows-specific
`win32::get_process_user()` helper is public for callers that need
to identify the current process's user name; most of the
`win32` / `win32_permissions` module is crate-internal.

Cross-user integration tests run under Docker on Linux CI and with a
temporary test user on Windows CI. Both platforms are exercised by
the workspace's clippy, build, and test jobs.

## Versioning and Stability Conventions

This crate tracks revision 2023-09 of the OpenJD specification.
Revision gating lives in `ModelProfile` (from `openjd-model`), which
is passed in via `SessionConfig.profile` and used to derive the
expression-language profile for each action.

Enums that are `#[non_exhaustive]`:

- `SessionError`

Enums that are intentionally closed (their variant sets map to
finite, well-defined concepts):

- `SessionState`, `ActionState`, `ScriptRunnerState` (state machine
  shapes)
- `CancelMethod` (spec §5.3 defines exactly two cancellation modes)
- `StickyBitPolicy` (a three-valued policy with no room to grow)
- `LogContent` (a `bitflags` type — new variants added at the
  bit-flag level require a new constant, which is a minor/patch
  bump)
- `EmbeddedFilesScope` (step vs env — and spec §6 defines no other
  embedded-file scopes)

`ActionMessage` is not `#[non_exhaustive]` today but probably should
be — `openjd_*` directives are an open-ended spec-extension point.
