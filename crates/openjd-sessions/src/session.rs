// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Session management — core state machine.
//!
//! # Session identifiers
//!
//! A [`Session`] is identified by an opaque `session_id: String` supplied by
//! the caller (see [`SessionConfig::session_id`]). This identifier is **a
//! correlation key for log messages**, not a credential:
//!
//! - It is deliberately included in log output so operators can trace which
//!   log lines belong to which session, as both a formatted message component
//!   and a structured log field (`session_id = ...`).
//! - It does not authenticate or authorize anything. The OpenJD sessions
//!   runtime does not consume session IDs as bearer tokens or secrets.
//! - It has no meaning outside the process that created the session; the
//!   runtime does not persist it to any shared store.
//! - It is not part of the session working directory's name, which is random
//!   (see [`Session::working_directory`]).
//! - Auto-generated values (when the runtime needs to fabricate one) are
//!   `<caller-id>:<uuid>` — random, but not secret.
//!
//! Static analyzers that flag "session_id" under a "cleartext logging of
//! sensitive information" rule are producing false positives for this crate.
//! The rule's heuristic assumes web-application session cookies, which is not
//! the concept modeled here.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use openjd_expr::function_library::FunctionLibrary;
use openjd_expr::path_mapping::{PathMapper, PathMappingRule};
use openjd_model::job::{Environment, StepScript};
use openjd_model::symbol_table::SymbolTable;
use openjd_model::types::JobParameterValues;
use tokio_util::sync::CancellationToken;

use crate::action::{ActionMessage, ActionResult, ActionState};
use crate::action_status::ActionStatus;
use crate::cross_user_helper::run_via_helper;
use crate::embedded_files::{EmbeddedFiles, EmbeddedFilesScope};

/// Notify period (in seconds) of the cross-user helper cancel command that
/// [`Session::cancel_action`] or [`SessionCancelHandle::cancel`] sends after
/// the helper has the action's Run command, when the action's cancel method
/// failed to resolve and no `time_limit` is given. A cancel before Run uses
/// the runner's resolved method instead. An action's own default grace comes from its
/// runner (120 s for `onRun`, 30 s for environment actions), not from this.
pub const DEFAULT_CANCEL_NOTIFY_PERIOD_SECS: u64 = 5;

/// Maximum characters in a resolved environment variable value (Template
/// Schemas §4.4.2). The session runtime is the enforcement stage for
/// interpolated values, which are unknown at template validation; kept in
/// sync with the model's `EffectiveLimits::max_env_var_value_len`.
const ENV_VAR_VALUE_MAX_LEN: usize = 2048;
#[cfg(unix)]
use crate::cross_user_helper::CrossUserHelper;
#[cfg(windows)]
use crate::cross_user_helper::CrossUserHelperWin;
use crate::error::SessionError;
use crate::logging::{log_section_banner, LogContent};
use crate::runner::env_script::EnvironmentScriptRunner;
use crate::runner::step_script::StepScriptRunner;
use crate::session_log;
use crate::session_user::SessionUser;

/// Session lifecycle state.
///
/// ```
/// use openjd_sessions::SessionState;
///
/// let state = SessionState::Ready;
/// assert_eq!(format!("{state}"), "READY");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub enum SessionState {
    Ready,
    Running,
    Canceling,
    ReadyEnding,
    Ended,
}

impl std::fmt::Display for SessionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionState::Ready => write!(f, "READY"),
            SessionState::Running => write!(f, "RUNNING"),
            SessionState::Canceling => write!(f, "CANCELING"),
            SessionState::ReadyEnding => write!(f, "READY_ENDING"),
            SessionState::Ended => write!(f, "ENDED"),
        }
    }
}

/// The lifecycle state a [`Session`] stores. It is [`SessionState`] without
/// `ReadyEnding`.
///
/// Ending-only mode is stored only in `Session::ending_only`, the one source
/// of truth for it (spec § Brittle Sessions). `ReadyEnding` is derived from
/// `Ready` plus the flag in [`Session::state`]. Leaving the variant out of
/// the stored type means no write can store it, so the two can't disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoredState {
    Ready,
    Running,
    Canceling,
    Ended,
}

/// Identifier for an environment within a session.
pub type EnvironmentIdentifier = String;

/// Callback invoked when action status changes.
pub type SessionCallbackType = Box<dyn Fn(&str, &ActionStatus) + Send + Sync>;

/// Configuration for creating a new Session.
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct SessionConfig {
    pub session_id: String,
    pub job_parameter_values: JobParameterValues,
    /// Path mapping rules for the session, in the order given. Between
    /// rules for the same location, the one given last wins.
    /// [`Session::with_config`] fails with
    /// [`SessionError::InvalidPathMappingRule`] when a rule is invalid (see
    /// [`PathMappingRule::validate`]) or the rules' trie would pass
    /// [`SessionLimits::max_path_mapping_trie_bytes`](crate::SessionLimits::max_path_mapping_trie_bytes).
    pub path_mapping_rules: Option<Vec<PathMappingRule>>,
    pub retain_working_dir: bool,
    pub callback: Option<SessionCallbackType>,
    pub os_env_vars: Option<HashMap<String, String>>,
    /// Root directory under which the session's working and embedded-files
    /// directories are created. If `None`, the platform-specific OpenJD
    /// directory is used ([`openjd_temp_dir`](crate::tempdir::openjd_temp_dir)):
    /// `<std::env::temp_dir()>/OpenJD` on POSIX, and
    /// `%PROGRAMDATA%\Amazon\OpenJD` on Windows (falling back to
    /// `C:\ProgramData\Amazon\OpenJD` when `PROGRAMDATA` is unset). The
    /// working directory is created directly under this root (see
    /// [`Session::working_directory`]).
    ///
    /// A relative root, whether configured here or derived from a relative
    /// `TMPDIR` on POSIX (or a relative `PROGRAMDATA` value on Windows), is
    /// resolved to an absolute path against the process current working
    /// directory when the session is created. All derived paths are therefore
    /// rooted, as the embedded-file containment check requires.
    pub session_root_directory: Option<PathBuf>,
    pub user: Option<Arc<dyn SessionUser>>,
    /// Revision + extensions profile that drives expression-function
    /// availability and redaction behaviour. Sessions do not use
    /// caller-policy limits, so a [`ModelProfile`](openjd_model::ModelProfile)
    /// is the right shape here — not a full
    /// [`ValidationContext`](openjd_model::ValidationContext).
    pub profile: Option<openjd_model::ModelProfile>,
    /// Optional external cancellation token. When cancelled, all running and
    /// future actions will be cancelled via the spec's cancellation sequence.
    pub cancel_token: Option<CancellationToken>,
    /// Controls behavior when a parent directory of the session root is
    /// world-writable without the sticky bit set (POSIX only).
    /// Defaults to `Strict` (fail-closed). Has no effect on Windows.
    pub sticky_bit_policy: crate::tempdir::StickyBitPolicy,
    /// Whether to accumulate subprocess stdout into result strings.
    /// Intended for debugging only — production callers should leave this
    /// `false` and observe output through the real-time callback instead.
    /// Default is `false` — output is still streamed through the callback in
    /// real time, but `ActionResult.stdout` and similar fields stay empty.
    pub debug_collect_stdout: bool,
    /// Whether to echo `openjd_*` directive lines (e.g. `openjd_progress`,
    /// `openjd_status`, `openjd_env`, `openjd_redacted_env`, …) from
    /// subprocess stdout to the session log.
    ///
    /// Default is `true`, matching the Python `openjd-sessions` reference
    /// implementation. When `false`, recognised directives are still parsed
    /// and acted on (progress, status, env-var changes, redacted-value
    /// registration, …) but the directive lines themselves are filtered
    /// out of the log stream.
    ///
    /// **Redaction interaction**: regardless of this flag, values from
    /// `openjd_redacted_env` directives are added to the session's redaction
    /// set *before* the originating line would be passed through, so when
    /// `echo_openjd_directives = true` the directive line that introduces a
    /// secret is still redacted (`NAME=********`) before reaching the log.
    /// Subsequent occurrences of the secret in any log line are also
    /// redacted. Setting this flag to `false` does not improve security —
    /// it just removes the directive lines from operator-facing output.
    pub echo_openjd_directives: bool,
    /// Caller-policy caps and evaluation budgets enforced by this session
    /// — the enforcement boundary for resolved-value limits, since a
    /// worker can run a job that never passed through this client's
    /// template validation or job creation. Mirrors the corresponding
    /// `openjd_model::CallerLimits` fields a submitting service would
    /// set. Defaults to no limits beyond the OpenJD specification.
    pub limits: crate::limits::SessionLimits,
}

fn format_exit_code(code: Option<i32>) -> String {
    match code {
        Some(c) => format!("exit code: {c}"),
        None => "exit code: N/A".to_string(),
    }
}

/// Log a temporary directory that `Session::cleanup` could not delete. Cleanup
/// continues, so without this the directory is left on disk with no trace.
fn log_cleanup_failure(session_id: &str, path: &Path, err: &SessionError) {
    crate::tempdir::emit_cleanup_log(Some(session_id), &cleanup_failure_log(path, err));
}

/// The error line for a directory `Session::cleanup` gave up on.
fn cleanup_failure_log(path: &Path, err: &SessionError) -> crate::tempdir::CleanupLog {
    let reason = match err {
        SessionError::TempDir { source, .. } => crate::tempdir::os_error_text(source),
        other => other.to_string(),
    };
    crate::tempdir::CleanupLog {
        level: log::Level::Error,
        content: LogContent::EXCEPTION_INFO | LogContent::FILE_PATH,
        message: format!(
            "Files within temporary directory {} could not be deleted: {}",
            path.display(),
            reason
        ),
    }
}

/// Normalize an environment variable name for the current platform.
/// On Windows, env vars are case-insensitive, so we uppercase all keys
/// to avoid undefined behavior from mixed-case duplicates in the Win32 API.
fn normalize_env_key(name: &str) -> String {
    #[cfg(windows)]
    {
        name.to_uppercase()
    }
    #[cfg(not(windows))]
    {
        name.to_string()
    }
}

/// Tracks env var changes made during an environment's lifecycle.
/// Uses a HashMap for automatic deduplication — last write wins,
/// matching Python's SimplifiedEnvironmentVariableChanges dict.
/// `None` value means "unset this variable".
type EnvVarChanges = HashMap<String, Option<String>>;

/// Tracks the status of the currently running (or most recently completed) action.
struct ActionStatusFields {
    state: Option<ActionState>,
    progress: Option<f64>,
    status_message: Option<String>,
    fail_message: Option<String>,
    exit_code: Option<i32>,
    started_at: Option<std::time::SystemTime>,
    ended_at: Option<std::time::SystemTime>,
}

impl ActionStatusFields {
    fn new() -> Self {
        Self {
            state: None,
            progress: None,
            status_message: None,
            fail_message: None,
            exit_code: None,
            started_at: None,
            ended_at: None,
        }
    }

    /// Reset all fields for a new action.
    fn reset(&mut self) {
        self.state = Some(ActionState::Running);
        self.started_at = Some(std::time::SystemTime::now());
        self.ended_at = None;
        self.progress = None;
        self.status_message = None;
        self.fail_message = None;
        self.exit_code = None;
    }
}

/// Cancellation state for the current action, shared with any
/// [`SessionCancelHandle`]s so cancellation can be requested from another
/// thread while the `Session` itself is owned by an action-running thread.
struct CancelShared {
    /// Token for the current action (cancelled to abort the subprocess).
    token: Option<CancellationToken>,
    /// Channel to send cancel requests (with optional time limit) to the subprocess.
    request_tx: Option<tokio::sync::watch::Sender<Option<Duration>>>,
    /// The running action's cancel method, resolved by
    /// [`crate::runner::cancel_method_for_action`] and recorded once the
    /// effective action is known, so a helper-pipe cancel command follows
    /// the method the same-user path applies (see `subprocess.rs`). It is
    /// resolved against the action's symbol table before the script's `let`
    /// bindings, while the runner resolves after them; the two agree for
    /// any cancelation a template can declare (template scope only).
    /// `None` until it is recorded, or when resolution failed.
    cancel_method: Option<crate::runner::CancelMethod>,
    /// The current action's gate, which holds a helper-pipe cancel until
    /// the helper's Run command is written. See
    /// [`crate::cross_user_helper::HelperRunGate`]. `None` with no action.
    run_gate: Option<Arc<crate::cross_user_helper::HelperRunGate>>,
    /// When true, a Canceled action result is reported as Failed.
    mark_failed: bool,
}

/// Cancellation state for the current action and external cancellation support.
struct CancelFields {
    /// Per-action cancellation state, shared with `SessionCancelHandle`s.
    shared: Arc<StdMutex<CancelShared>>,
    /// External cancellation token from the caller; action tokens are children of this.
    parent_token: Option<CancellationToken>,
    /// Whether actions run through a cross-user helper, so a helper-pipe
    /// cancel goes through each action's
    /// [`crate::cross_user_helper::HelperRunGate`]. Without a helper (a
    /// same-user session, or a test that injects the cancel pipe) the
    /// command is written at once.
    helper_routed: bool,
    /// Test-only hook given to each action's
    /// [`crate::cross_user_helper::HelperRunGate`].
    #[cfg(any(test, feature = "test-utils"))]
    before_helper_run_hook: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl CancelFields {
    fn new(parent_token: Option<CancellationToken>, helper_routed: bool) -> Self {
        Self {
            shared: Arc::new(StdMutex::new(CancelShared {
                token: None,
                request_tx: None,
                cancel_method: None,
                run_gate: None,
                mark_failed: false,
            })),
            parent_token,
            helper_routed,
            #[cfg(any(test, feature = "test-utils"))]
            before_helper_run_hook: None,
        }
    }

    /// Lock the shared state, recovering from a poisoned mutex. The state is
    /// plain data (no invariants across fields), so recovery is safe.
    fn lock(&self) -> std::sync::MutexGuard<'_, CancelShared> {
        self.shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Register a new action. Returns its helper Run gate, which a
    /// cross-user runner takes with its cancel writer. Cancels go through
    /// the gate only on a helper-routed session.
    fn set_action(
        &self,
        token: CancellationToken,
        request_tx: tokio::sync::watch::Sender<Option<Duration>>,
    ) -> Arc<crate::cross_user_helper::HelperRunGate> {
        #[cfg(any(test, feature = "test-utils"))]
        let run_gate = Arc::new(
            crate::cross_user_helper::HelperRunGate::with_before_run_hook(
                self.before_helper_run_hook.clone(),
            ),
        );
        #[cfg(not(any(test, feature = "test-utils")))]
        let run_gate = Arc::new(crate::cross_user_helper::HelperRunGate::new());
        let mut shared = self.lock();
        shared.token = Some(token);
        shared.request_tx = Some(request_tx);
        shared.run_gate = self.helper_routed.then(|| run_gate.clone());
        // The effective action (and hence its cancel method) is not known
        // yet at registration time — an RFC 0008 wrap hook may still
        // substitute the action. Cleared here; recorded by
        // `set_cancel_method` once the action to run is resolved.
        shared.cancel_method = None;
        run_gate
    }

    /// Record the effective action's cancel method. Called after
    /// `set_action`, once any wrap-hook substitution has resolved which
    /// action will actually run.
    fn set_cancel_method(&self, method: Option<crate::runner::CancelMethod>) {
        self.lock().cancel_method = method;
    }

    fn reset(&self) {
        let mut shared = self.lock();
        shared.token = None;
        shared.request_tx = None;
        shared.cancel_method = None;
        shared.run_gate = None;
        shared.mark_failed = false;
    }
}

/// A thread-safe handle for cancelling a `Session`'s currently running
/// action from another thread — including while the `Session` value itself
/// is exclusively borrowed (or owned) by the thread driving the action.
///
/// Obtain one via [`Session::cancel_handle`]. The handle stays valid for the
/// life of the session and can be used repeatedly: each action installs its
/// own cancellation token, and [`SessionCancelHandle::cancel`] cancels
/// whichever action is running at the time of the call.
///
/// Cancellation delivered through this handle follows the action's own
/// cancelation method (e.g. NOTIFY_THEN_TERMINATE), exactly like
/// [`Session::cancel_action`]. One difference: the handle cannot update the
/// session's `state` field (the `Session` is owned elsewhere), so the
/// `Running` → `Canceling` transition that `cancel_action` performs is not
/// reflected; the state moves directly to the terminal value when the
/// canceled action finishes. Callers tracking a Canceling phase must do so
/// themselves.
pub struct SessionCancelHandle {
    shared: Arc<StdMutex<CancelShared>>,
    /// The session's cancel-command pipe to the cross-user helper, when one
    /// exists, shared with the session.
    cancel_writer: Option<Arc<std::fs::File>>,
    helper_auth_token: Option<String>,
}

impl SessionCancelHandle {
    /// Request cancellation of the currently running action.
    ///
    /// * `time_limit` — same semantics as [`Session::cancel_action`]: an
    ///   urgent bound on the cancel; `Some(0)` turns a notify-then-terminate
    ///   cancel into an immediate terminate.
    /// * `mark_action_failed` — report the canceled action as Failed
    ///   instead of Canceled.
    ///
    /// Returns `true` if a running action was found and cancellation was
    /// delivered; `false` if no action was running.
    pub fn cancel(&self, time_limit: Option<Duration>, mark_action_failed: bool) -> bool {
        // Hold the lock across the whole delivery so the target cannot
        // change out from under us: `set_action`/`reset` (start/end of an
        // action on the session thread) take the same lock, so the helper
        // pipe command, the time-limit send, and the token cancel are all
        // guaranteed to refer to the same action.
        let mut shared = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(token) = shared.token.clone() else {
            return false;
        };
        if mark_action_failed {
            shared.mark_failed = true;
        }

        // The watch value goes first: once the pipe command is written the
        // helper can kill the process and report its exit, and the run loop
        // classifies that exit Canceled only if the watch channel has fired
        // or the token is cancelled.
        if let Some(tx) = &shared.request_tx {
            let _ = tx.send(time_limit);
        }

        // Cross-user sessions: also deliver the cancel command to the helper
        // process over the session's cancel pipe, which the handle shares,
        // mirroring Session::cancel_action.
        deliver_helper_cancel(
            &shared,
            self.cancel_writer.as_deref(),
            self.helper_auth_token.as_deref(),
            time_limit,
        );

        // The token goes last: the run loop's token branch skips its own
        // command when the watch channel has fired.
        token.cancel();
        true
    }
}

/// Deliver a cancel to the cross-user helper through the current action's
/// [`crate::cross_user_helper::HelperRunGate`]. Shared by
/// [`Session::cancel_action`] and [`SessionCancelHandle::cancel`], which
/// call it with the [`CancelShared`] lock held.
///
/// Once the helper's Run command is written, it writes the command now with
/// [`send_helper_cancel_command`]. Before that, the gate holds the
/// `time_limit` and `run_via_helper` writes the command right after Run,
/// from the runner's cancel method, because the Unix helper drops a cancel
/// when no command is running. A session without a helper (only a test that
/// injects the pipe writes one) has no gate, and the command is written
/// now.
///
/// With no `writer` (a same-user session) nothing is written. A session
/// with a helper always has one: it is made at setup, and handles share
/// it.
fn deliver_helper_cancel(
    shared: &CancelShared,
    writer: Option<&std::fs::File>,
    auth_token: Option<&str>,
    time_limit: Option<Duration>,
) {
    let write = || {
        if let Some(writer) = writer {
            send_helper_cancel_command(
                writer,
                auth_token,
                time_limit,
                shared.cancel_method.as_ref(),
            )
        }
    };
    match &shared.run_gate {
        Some(gate) => gate.deliver_cancel(time_limit, write),
        None => write(),
    }
}

/// Write a tokenized cancel command to the cross-user helper's cancel pipe,
/// for [`deliver_helper_cancel`].
///
/// The command comes from [`crate::cross_user_helper::helper_cancel_line`],
/// the same builder `run_via_helper` uses for a timeout or a bare token
/// cancel, from the action's recorded cancel method and the caller's
/// `time_limit`. So a `Terminate` action gets `TERMINATE`, and a
/// `NotifyThenTerminate` action gets its declared grace capped at
/// `time_limit`, as on the same-user path (`subprocess.rs`).
///
/// `cancel_method` is `None` when no method was recorded: resolution
/// failed (a cancel before the method is recorded is also before Run, so
/// [`deliver_helper_cancel`] holds it instead). The builder then gets a `NotifyThenTerminate`
/// whose grace is the `time_limit`, or [`DEFAULT_CANCEL_NOTIFY_PERIOD_SECS`]
/// without one, so a `time_limit` under one second gives `TERMINATE`. The
/// method isn't known, so there is no same-user answer to match.
pub(crate) fn send_helper_cancel_command(
    mut writer: &std::fs::File,
    auth_token: Option<&str>,
    time_limit: Option<Duration>,
    cancel_method: Option<&crate::runner::CancelMethod>,
) {
    use std::io::Write;
    let unknown_method;
    let method = match cancel_method {
        Some(method) => method,
        None => {
            unknown_method = crate::runner::CancelMethod::NotifyThenTerminate {
                terminate_delay: time_limit
                    .unwrap_or(Duration::from_secs(DEFAULT_CANCEL_NOTIFY_PERIOD_SECS)),
            };
            &unknown_method
        }
    };
    // One write of the whole line, so it can't interleave with a cancel line
    // the run loop writes at the same moment (on Unix a write under
    // PIPE_BUF is atomic; both are).
    let line = format!(
        "{}\n",
        crate::cross_user_helper::helper_cancel_line(auth_token, method, time_limit)
    );
    let _ = writer.write_all(line.as_bytes());
    let _ = writer.flush();
}

/// Cross-user execution state.
struct CrossUserFields {
    user: Option<Arc<dyn SessionUser>>,
    /// Process-user-only directory for helper binary and wrapper scripts.
    helpers_dir: Option<PathBuf>,
    #[cfg(unix)]
    helper: Option<CrossUserHelper>,
    #[cfg(windows)]
    helper: Option<CrossUserHelperWin>,
    /// The session's write end of the helper's stdin, a dup made when the
    /// helper is spawned. `cancel_action` and every [`SessionCancelHandle`]
    /// write cancel commands through it while the helper itself is owned
    /// by a runner. Handles share this one `File` rather than each holding
    /// a dup, so getting a handle can't fail.
    cancel_writer: Option<Arc<std::fs::File>>,
    /// Shared auth token for the helper process. `Some` whenever `helper` is
    /// `Some`; `None` for same-user sessions. Kept separate from the helper
    /// struct because the cancel path needs to access it even when the
    /// helper has been moved into a runner.
    helper_auth_token: Option<String>,
    /// Test-only: make every later dup of the cancel pipe fail.
    #[cfg(any(test, feature = "test-utils"))]
    fail_cancel_pipe_dup_for_test: bool,
}

/// Build the session's function library from the session's
/// [`ModelProfile`](openjd_model::ModelProfile) (or the current default
/// expr profile when none is set), with the current path-mapping `rules`
/// registered as host context.
///
/// Called whenever either the profile or the rules change so that
/// `apply_path_mapping` always reflects the session's current rules.
fn derive_library(
    profile: Option<&openjd_model::ModelProfile>,
    mapper: &Arc<PathMapper>,
) -> Arc<FunctionLibrary> {
    let host = openjd_expr::HostContext::WithRules(mapper.clone());
    let expr_profile = match profile {
        Some(p) => p.to_expr_profile(host),
        None => openjd_expr::ExprProfile::current().with_host_context(host),
    };
    openjd_expr::FunctionLibrary::for_profile(&expr_profile)
}

/// The error [`Session::with_config`] returns when it cannot open the files
/// directory anchor for `files_directory`, which `TempDir` created just
/// before: [`SessionError::TempDir`] for that directory, whose source has
/// the kind of `source`, says that the anchor open failed, and has `source`
/// as its own source. Each entry of `cleanup_failures` names a directory
/// that [`remove_session_directories_after_a_failed_anchor_open`] could not
/// remove, and is added to the source's message.
#[cfg(unix)]
fn files_directory_anchor_error(
    files_directory: &Path,
    source: std::io::Error,
    cleanup_failures: &[String],
) -> SessionError {
    let mut context = String::from("could not open the embedded-files directory");
    if !cleanup_failures.is_empty() {
        context.push_str(&format!(
            " (cleanup after the failure could not remove {})",
            cleanup_failures.join("; ")
        ));
    }
    SessionError::TempDir {
        path: files_directory.to_path_buf(),
        source: crate::error::io_error_with_context(context, source),
    }
}

/// Remove the two directories [`Session::with_config`] has just created,
/// `files_dir` and then `working_dir`, after the files directory anchor
/// open failed with `source`, and return the [`files_directory_anchor_error`]
/// for `source`.
///
/// Each removal is `std::fs::remove_dir`, a plain `rmdir` that needs no
/// descriptor, so it works even when the open failed for want of one
/// (`EMFILE`). A plain `rmdir` is enough because each directory is empty:
/// `Session::with_config` creates nothing in the files directory before the
/// anchor open, and nothing in the working directory but the files
/// directory, which goes first (the helpers directory is created after the
/// anchor open). A removal that fails is logged with `log_cleanup_failure`
/// and named in the returned error's message; the anchor error stays the
/// source.
///
/// Both guards are disarmed with [`TempDir::mark_cleaned_up`] before their
/// removal is tried, so neither `Drop` repeats the removal: its
/// `remove_dir_all` drops any error, which would hide a directory that
/// remains, and needs descriptors that the failure may have used up.
///
/// A directly built `EmbeddedFiles` whose own anchor open fails leaves the
/// directories it created (see `EmbeddedFiles::prepare_files_directory_anchor` in
/// embedded_files.rs): its caller named the directory, while the two
/// directories removed here have random names that the caller of
/// `Session::with_config` never receives.
///
/// [`TempDir::mark_cleaned_up`]: crate::tempdir::TempDir::mark_cleaned_up
#[cfg(unix)]
fn remove_session_directories_after_a_failed_anchor_open(
    session_id: &str,
    mut working_dir: crate::tempdir::TempDir,
    mut files_dir: crate::tempdir::TempDir,
    source: std::io::Error,
) -> SessionError {
    let mut cleanup_failures = Vec::new();
    for directory in [&mut files_dir, &mut working_dir] {
        directory.mark_cleaned_up();
        if let Err(error) = std::fs::remove_dir(directory.path()) {
            cleanup_failures.push(format!("{}: {error}", directory.path().display()));
            let error = SessionError::TempDir {
                path: directory.path().to_path_buf(),
                source: error,
            };
            log_cleanup_failure(session_id, directory.path(), &error);
        }
    }
    files_directory_anchor_error(files_dir.path(), source, &cleanup_failures)
}

#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct Session {
    session_id: String,
    /// The stored lifecycle state. Read it through [`Session::state`], which
    /// derives `ReadyEnding` from `ending_only`.
    state: StoredState,
    /// Whether the session is ending-only. The only record of ending-only
    /// mode: it persists through `Running` and `Canceling`, and
    /// [`Session::state`] reports `Ready` with it set as `ReadyEnding`.
    ending_only: bool,
    working_directory: PathBuf,
    files_directory: PathBuf,
    /// The files directory anchor: a long-lived descriptor for
    /// `files_directory`, opened by [`Session::with_config`] before the
    /// session runs any action. POSIX embedded-file writes resolve beneath
    /// it, so replacing the directory's pathname cannot redirect them. If the
    /// directory is removed, operations fail rather than reopening a pathname
    /// that may have been replaced. `None` on other platforms and in sessions
    /// built by `Session::new_for_test`.
    files_directory_anchor: Option<Arc<File>>,
    retain_working_dir: bool,
    cleanup_called: bool,
    // TempDir ownership (only when created via with_config)
    _working_dir: Option<crate::tempdir::TempDir>,
    _files_dir: Option<crate::tempdir::TempDir>,
    // Environment tracking
    environments: HashMap<EnvironmentIdentifier, Environment>,
    environments_entered: Vec<EnvironmentIdentifier>,
    /// Cached embedded-file records for wrap environments. Paths are allocated
    /// once per wrap environment and reused for every subsequent wrap-hook
    /// invocation so `Env.File.*` paths stay stable across tasks and unnamed
    /// files do not accumulate on disk; contents are re-written per invocation
    /// so each invocation starts from the authored content.
    wrap_env_file_records: HashMap<EnvironmentIdentifier, EmbeddedFiles>,
    // Env var tracking
    env_vars: HashMap<String, String>,
    process_env: HashMap<String, String>,
    created_env_vars: HashMap<EnvironmentIdentifier, EnvVarChanges>,
    // Expression evaluation
    //
    // `library` is the cached derived library, built from the session's
    // `library` is the cached derived library, built from the session's
    // `profile` (an optional `ModelProfile`) plus the current
    // `path_mapper`. Whenever either input changes, the library
    // must be rebuilt via `derive_library`.
    library: Arc<FunctionLibrary>,
    path_mapper: Arc<PathMapper>,
    job_parameter_values: JobParameterValues,
    // Grouped fields
    action: ActionStatusFields,
    cancel: CancelFields,
    cross_user: CrossUserFields,
    // Callback
    callback: Option<SessionCallbackType>,
    // Redaction
    redacted_values: HashSet<String>,
    profile: Option<openjd_model::ModelProfile>,
    debug_collect_stdout: bool,
    /// Whether to echo `openjd_*` directive lines to the log. See
    /// [`SessionConfig::echo_openjd_directives`].
    echo_openjd_directives: bool,
    /// Caller-policy caps and evaluation budgets (see
    /// [`SessionConfig::limits`]).
    limits: crate::limits::SessionLimits,
}

impl Session {
    /// Test-only constructor that accepts a pre-existing working directory.
    /// Production code should use `Session::with_config`.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn new_for_test(working_directory: PathBuf) -> Self {
        let files_directory = working_directory.join("embedded_files");
        Self {
            session_id: String::new(),
            state: StoredState::Ready,
            ending_only: false,
            working_directory,
            files_directory,
            files_directory_anchor: None,
            retain_working_dir: false,
            cleanup_called: false,
            _working_dir: None,
            _files_dir: None,
            environments: HashMap::new(),
            environments_entered: Vec::new(),
            wrap_env_file_records: HashMap::new(),
            env_vars: HashMap::new(),
            process_env: HashMap::new(),
            created_env_vars: HashMap::new(),
            library: derive_library(None, &Arc::new(PathMapper::default())),
            path_mapper: Arc::new(PathMapper::default()),
            job_parameter_values: HashMap::new(),
            action: ActionStatusFields::new(),
            cancel: CancelFields::new(None, false),
            cross_user: CrossUserFields {
                user: None,
                helpers_dir: None,
                helper: None,
                cancel_writer: None,
                helper_auth_token: None,
                #[cfg(any(test, feature = "test-utils"))]
                fail_cancel_pipe_dup_for_test: false,
            },
            callback: None,
            redacted_values: HashSet::new(),
            profile: None,
            debug_collect_stdout: true, // test constructor — tests need captured stdout
            limits: crate::limits::SessionLimits::default(),
            echo_openjd_directives: true, // matches default in production config
        }
    }

    /// Test-only: inject a cancel_writer (e.g. the write end of a pipe) so a test
    /// can observe what `cancel_action` writes.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn set_cancel_writer_for_test(&mut self, writer: std::fs::File) {
        self.cross_user.cancel_writer = Some(Arc::new(writer));
    }

    /// Test-only: set a hook that each action calls on the session thread
    /// after it is registered for cancellation and right before its Run
    /// command is written to the cross-user helper. A test can cancel from
    /// the hook to land a cancel in that window deterministically. Applies
    /// to actions registered after the call; same-user actions never call
    /// it.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn set_before_helper_run_hook_for_test(&mut self, hook: Arc<dyn Fn() + Send + Sync>) {
        self.cancel.before_helper_run_hook = Some(hook);
    }

    /// Test-only: make every later dup of the cross-user cancel pipe fail,
    /// as if the process were out of file descriptors.
    /// [`clone_cancel_writer`](Self::clone_cancel_writer) then returns
    /// `None`.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn fail_cancel_pipe_dup_for_test(&mut self) {
        self.cross_user.fail_cancel_pipe_dup_for_test = true;
    }

    /// Test-only: override the session's caller-policy limits (caps and
    /// evaluation budgets) without going through `SessionConfig`.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn set_limits_for_test(&mut self, limits: crate::limits::SessionLimits) {
        self.limits = limits;
    }

    /// Test-only: inject a `helper_auth_token` so `cancel_action` writes a
    /// tokenized cancel JSON object. Pairs with `set_cancel_writer_for_test`
    /// to exercise the token-in-cancel-JSON path without a real helper.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn set_helper_auth_token_for_test(&mut self, token: String) {
        self.cross_user.helper_auth_token = Some(token);
    }

    /// Test-only: force the session state (typically to `Running`) so `cancel_action`
    /// will proceed without needing a full action run.
    ///
    /// It never clears ending-only mode. `ReadyEnding` stores `Ready` and
    /// turns ending-only mode on. `Ready`, `Running`, `Canceling` and `Ended`
    /// store that state and leave ending-only mode as it was, so on an
    /// ending-only session `set_state_for_test(Ready)` makes
    /// [`state`](Self::state) report `ReadyEnding`. As for every caller, the
    /// only way back to `Ready` is
    /// [`clear_ending_only`](Self::clear_ending_only).
    #[cfg(any(test, feature = "test-utils"))]
    pub fn set_state_for_test(&mut self, state: SessionState) {
        self.state = match state {
            SessionState::ReadyEnding => {
                self.ending_only = true;
                StoredState::Ready
            }
            SessionState::Ready => StoredState::Ready,
            SessionState::Running => StoredState::Running,
            SessionState::Canceling => StoredState::Canceling,
            SessionState::Ended => StoredState::Ended,
        };
    }

    /// Test-only: inject job parameter values for unit-testing `build_symbol_table`.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn set_job_parameter_values_for_test(&mut self, values: JobParameterValues) {
        self.job_parameter_values = values;
    }

    /// Full constructor from SessionConfig.
    ///
    /// On POSIX, a `user` that is not the process user gets group access to
    /// the session's directories through the group and mode changes that
    /// [`TempDir::new`](crate::TempDir::new) describes. On Linux those mode
    /// changes go through `/proc/self/fd`, so the call fails with
    /// [`SessionError::PathPermissions`] when the proc filesystem is not
    /// mounted. On POSIX, a failure to open the embedded-files directory that
    /// the call has just created is [`SessionError::TempDir`] for that
    /// directory, and the call removes the embedded-files directory and the
    /// working directory before it returns; a directory it cannot remove is
    /// logged and named in the error's message.
    pub fn with_config(mut config: SessionConfig) -> Result<Self, SessionError> {
        // Validate the rules before creating any directory for a session
        // that would be rejected.
        let path_mapper = Arc::new(PathMapper::with_max_trie_bytes(
            config.path_mapping_rules.take().unwrap_or_default(),
            config.limits.path_mapping_trie_bytes(),
        )?);
        // Absolutize the root, whether the caller supplied it or it comes from
        // `openjd_temp_dir`. On POSIX the default follows the system temporary
        // directory and can be relative when `TMPDIR` is relative. On Windows
        // it comes from `PROGRAMDATA` (or the `C:\ProgramData` fallback).
        // Absolutizing either platform's result roots every path derived from
        // it (the working and embedded-files directories). Without this, a
        // relative root would fail every embedded file:
        // `validated_target_directory` in embedded_files.rs rejects a
        // relative embedded-files directory at the first file with "the
        // embedded-files directory '<path>' must be an absolute path",
        // because the embedded-file containment check (`ensure_within`) is
        // only sound for rooted paths. This is a purely lexical operation
        // (`std::path::absolute` joins onto the current directory and does
        // not touch the filesystem or resolve symlinks).
        let root_dir = match &config.session_root_directory {
            Some(d) => d.clone(),
            None => crate::tempdir::openjd_temp_dir(None)?,
        };
        let root_dir =
            std::path::absolute(&root_dir).map_err(|source| SessionError::WorkingDirectory {
                path: root_dir.clone(),
                source,
            })?;

        #[cfg(unix)]
        {
            use crate::tempdir::StickyBitPolicy;
            match config.sticky_bit_policy {
                StickyBitPolicy::Strict => {
                    if let Some(path) = crate::tempdir::find_missing_sticky_bit(&root_dir) {
                        return Err(SessionError::PathPermissions {
                            path: path.display().to_string(),
                            reason: format!(
                                "Directory is world-writable without the sticky bit set. \
                                 This allows other users to modify or delete session files. \
                                 Set the sticky bit (chmod +t {}) or use \
                                 StickyBitPolicy::Warn to override.",
                                path.display()
                            ),
                        });
                    }
                }
                StickyBitPolicy::Warn => {
                    if let Some(path) = crate::tempdir::find_missing_sticky_bit(&root_dir) {
                        log::warn!(
                            target: "openjd.sessions",
                            "Sticky bit is not set on {}. This may pose a risk when running \
                             work on this host as users may modify or delete files in this \
                             directory which do not belong to them.",
                            path.display()
                        );
                    }
                }
                StickyBitPolicy::Disabled => {}
            }
        }

        // The name carries no part of the session ID; the ID is logged
        // beside the path below.
        let working_dir =
            crate::tempdir::TempDir::new_session_working_dir(&root_dir, config.user.as_deref())?;
        let files_dir = crate::tempdir::TempDir::new(
            Some(working_dir.path()),
            Some("embedded_files"),
            config.user.as_deref(),
        )?;

        let working_directory = working_dir.path().to_path_buf();
        let files_directory = files_dir.path().to_path_buf();

        // Anchor the embedded-files directory right after creating it, before
        // the session runs any action. Cross-user sessions give the session
        // user write access to the working directory, so the directory's
        // pathname is not a stable identity; the open descriptor is. When the
        // open fails, the two directories just created are removed, because
        // the caller gets no session through which to clean them up.
        #[cfg(unix)]
        let files_directory_anchor = {
            #[cfg(test)]
            crate::embedded_files::test_support::run_before_session_anchor_open_for_test(
                &files_directory,
            );
            match crate::embedded_files::open_files_directory_anchor(&files_directory) {
                Ok(anchor) => Some(anchor),
                Err(source) => {
                    return Err(remove_session_directories_after_a_failed_anchor_open(
                        &config.session_id,
                        working_dir,
                        files_dir,
                        source,
                    ));
                }
            }
        };
        #[cfg(not(unix))]
        let files_directory_anchor = None;

        let profile = config.profile.take();
        let library = derive_library(profile.as_ref(), &path_mapper);
        let process_env = config.os_env_vars.unwrap_or_default();

        // Create helpers directory and spawn cross-user helper if needed.
        // The helpers directory is 0o750 (owner rwx, group r-x) so the job user
        // can traverse and execute but cannot create or modify files.
        let mut helpers_dir = None;

        #[cfg(unix)]
        let (helper, cancel_writer, helper_auth_token) = if let Some(ref user) = config.user {
            if !user.is_process_user() {
                let hdir = crate::helper_binary::create_helpers_dir(
                    &working_directory,
                    Some(user.as_ref()),
                )?;
                let helper_path = crate::helper_binary::write_helper(&hdir, user.as_ref())?;
                let (h, cw) = CrossUserHelper::spawn(&helper_path, user.as_ref())?;
                let token = h.auth_token().to_string();
                helpers_dir = Some(hdir);
                (Some(h), Some(cw), Some(token))
            } else {
                (None, None, None)
            }
        } else {
            (None, None, None)
        };

        #[cfg(windows)]
        let (helper, cancel_writer, helper_auth_token) = if let Some(ref user) = config.user {
            if !user.is_process_user() {
                let hdir = crate::helper_binary::create_helpers_dir(
                    &working_directory,
                    Some(user.as_ref()),
                )?;
                let helper_path = crate::helper_binary::write_helper(&hdir, user.as_ref())?;
                let (h, cw) = CrossUserHelperWin::spawn(&helper_path, user.as_ref())?;
                let token = h.auth_token().to_string();
                helpers_dir = Some(hdir);
                (Some(h), Some(cw), Some(token))
            } else {
                (None, None, None)
            }
        } else {
            (None, None, None)
        };

        // Log host info (mirrors Python Session.__init__)
        session_log!(
            info,
            &config.session_id,
            LogContent::HOST_INFO,
            "openjd-sessions Library Version: {}",
            env!("CARGO_PKG_VERSION")
        );
        session_log!(
            info,
            &config.session_id,
            LogContent::HOST_INFO,
            "Platform: {}",
            std::env::consts::OS
        );
        session_log!(
            info,
            &config.session_id,
            LogContent::HOST_INFO,
            "Architecture: {}",
            std::env::consts::ARCH
        );
        // `session_id` is an opaque correlation identifier, not a secret —
        // it is emitted both as a structured field and in the message text so
        // log consumers can associate this line with the rest of the session.
        // See the module-level docs for rationale.
        log::info!(target: "openjd.sessions", session_id = config.session_id.as_str(); "Initializing Open Job Description Session: {}", config.session_id);
        session_log!(
            info,
            &config.session_id,
            LogContent::FILE_PATH,
            "Session Working Directory: {}",
            working_directory.display()
        );
        session_log!(
            info,
            &config.session_id,
            LogContent::FILE_PATH,
            "Session's Embedded Files Directory: {}",
            files_directory.display()
        );

        Ok(Self {
            session_id: config.session_id,
            state: StoredState::Ready,
            ending_only: false,
            working_directory,
            files_directory,
            files_directory_anchor,
            retain_working_dir: config.retain_working_dir,
            cleanup_called: false,
            _working_dir: Some(working_dir),
            _files_dir: Some(files_dir),
            environments: HashMap::new(),
            environments_entered: Vec::new(),
            wrap_env_file_records: HashMap::new(),
            env_vars: HashMap::new(),
            process_env,
            created_env_vars: HashMap::new(),
            library,
            path_mapper,
            job_parameter_values: config.job_parameter_values,
            action: ActionStatusFields::new(),
            cancel: CancelFields::new(config.cancel_token, helper.is_some()),
            cross_user: CrossUserFields {
                user: config.user,
                helpers_dir,
                helper,
                cancel_writer: cancel_writer.map(Arc::new),
                helper_auth_token,
                #[cfg(any(test, feature = "test-utils"))]
                fail_cancel_pipe_dup_for_test: false,
            },
            callback: config.callback,
            redacted_values: HashSet::new(),
            profile,
            debug_collect_stdout: config.debug_collect_stdout,
            echo_openjd_directives: config.echo_openjd_directives,
            limits: config.limits,
        })
    }

    /// Replace the session's path mapping rules, keeping the order given.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::InvalidPathMappingRule`] when a rule is
    /// invalid (see [`PathMappingRule::validate`]) or the rules' trie would
    /// pass [`SessionLimits::max_path_mapping_trie_bytes`](crate::SessionLimits::max_path_mapping_trie_bytes).
    pub fn with_path_mapping(mut self, rules: Vec<PathMappingRule>) -> Result<Self, SessionError> {
        self.path_mapper = Arc::new(PathMapper::with_max_trie_bytes(
            rules,
            self.limits.path_mapping_trie_bytes(),
        )?);
        self.library = derive_library(self.profile.as_ref(), &self.path_mapper);
        Ok(self)
    }

    /// Extend the session's path mapping rules with additional rules,
    /// appended after the existing ones. Between rules for the same
    /// location, the one given last wins, so an added rule takes precedence
    /// over an existing rule for the same location; [`path_mapping_rules`]
    /// still returns both.
    ///
    /// [`path_mapping_rules`]: Session::path_mapping_rules
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::InvalidPathMappingRule`], and leaves the
    /// rules unchanged, when an added rule is invalid (see
    /// [`PathMappingRule::validate`]) or the rules' trie would pass
    /// [`SessionLimits::max_path_mapping_trie_bytes`](crate::SessionLimits::max_path_mapping_trie_bytes). The error's index
    /// counts from the
    /// first existing rule, so `additional[0]` is index
    /// `path_mapping_rules().len()`.
    pub fn extend_path_mapping_rules(
        &mut self,
        additional: Vec<PathMappingRule>,
    ) -> Result<(), SessionError> {
        let mut rules = self.path_mapper.rules().to_vec();
        rules.extend(additional);
        self.path_mapper = Arc::new(PathMapper::with_max_trie_bytes(
            rules,
            self.limits.path_mapping_trie_bytes(),
        )?);
        self.library = derive_library(self.profile.as_ref(), &self.path_mapper);
        Ok(())
    }

    /// Get the current path mapping rules, in the order given.
    pub fn path_mapping_rules(&self) -> &[PathMappingRule] {
        self.path_mapper.rules()
    }

    /// Set the [`ModelProfile`](openjd_model::ModelProfile) that drives
    /// which expression functions and signatures are available to this
    /// session and which redaction rules apply. Rebuilds the session's
    /// derived function library so subsequent expression evaluation
    /// sees the new profile.
    pub fn with_profile(mut self, profile: openjd_model::ModelProfile) -> Self {
        self.profile = Some(profile);
        self.library = derive_library(self.profile.as_ref(), &self.path_mapper);
        self
    }

    /// Check whether redacted env vars are enabled, mirroring Python's `_redactions_enabled()`.
    /// True if spec revision > v2023_09 OR "REDACTED_ENV_VARS" extension is present.
    fn redactions_enabled(&self) -> bool {
        match &self.profile {
            Some(p) => {
                p.revision() > openjd_model::types::SpecificationRevision::V2023_09
                    || p.has_extension(openjd_model::types::ModelExtension::RedactedEnvVars)
            }
            None => false,
        }
    }

    fn lib(&self) -> Option<&FunctionLibrary> {
        Some(&self.library)
    }

    /// Fire the callback with the current action status.
    /// Called when transitioning to RUNNING so callers see the state change immediately.
    fn notify_callback(&self) {
        if let Some(cb) = &self.callback {
            if let Some(status) = self.action_status() {
                cb(&self.session_id, &status);
            }
        }
    }

    // --- Properties ---

    /// Returns the list of enabled extensions for this session.
    /// If no profile is set, returns an empty vec.
    pub fn get_enabled_extensions(&self) -> Vec<String> {
        match &self.profile {
            Some(p) => {
                let mut exts: Vec<String> = p
                    .extensions()
                    .iter()
                    .map(|e| e.as_str().to_string())
                    .collect();
                exts.sort();
                exts
            }
            None => Vec::new(),
        }
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
    /// The session's lifecycle state.
    ///
    /// `ReadyEnding` is derived: it is the stored `Ready` state while the
    /// session is ending-only (spec § Brittle Sessions). Every state check
    /// in this type goes through here, so ending-only mode has one source of
    /// truth.
    pub fn state(&self) -> SessionState {
        match self.state {
            StoredState::Ready if self.ending_only => SessionState::ReadyEnding,
            StoredState::Ready => SessionState::Ready,
            StoredState::Running => SessionState::Running,
            StoredState::Canceling => SessionState::Canceling,
            StoredState::Ended => SessionState::Ended,
        }
    }
    /// The session working directory.
    ///
    /// It is created directly under the session root, named with 8 random
    /// characters from `[a-z0-9_]`. The name carries no part of the session
    /// ID; the session log records this path beside the ID.
    pub fn working_directory(&self) -> &Path {
        &self.working_directory
    }
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn files_directory(&self) -> &Path {
        &self.files_directory
    }

    /// Build an environment-script runner wired to this session's files
    /// directory anchor.
    fn new_environment_script_runner(&self) -> EnvironmentScriptRunner {
        EnvironmentScriptRunner::new(
            &self.session_id,
            self.working_directory.clone(),
            self.files_directory.clone(),
            self.cross_user.user.clone(),
        )
        .with_files_directory_anchor(self.files_directory_anchor.clone())
    }

    /// Build a step-script runner wired to this session's files directory
    /// anchor.
    fn new_step_script_runner(&self) -> StepScriptRunner {
        StepScriptRunner::new(
            &self.session_id,
            self.working_directory.clone(),
            self.files_directory.clone(),
            self.cross_user.user.clone(),
        )
        .with_files_directory_anchor(self.files_directory_anchor.clone())
    }

    /// Build a new embedded-file materializer for `scope`, wired to this
    /// session's user, limits, and files directory anchor.
    fn new_embedded_files_materializer(&self, scope: EmbeddedFilesScope) -> EmbeddedFiles {
        EmbeddedFiles::for_session(
            scope,
            self.files_directory.clone(),
            &self.session_id,
            self.cross_user.user.clone(),
            self.limits,
            self.files_directory_anchor.clone(),
        )
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn environments_entered(&self) -> &[EnvironmentIdentifier] {
        &self.environments_entered
    }

    /// Clone the cancel_writer file handle (a new dup of the cross-user
    /// helper's stdin), if one exists. `None` if there is none or the dup
    /// fails. The session's own cancel paths don't use it:
    /// [`Session::cancel_handle`] shares the session's pipe instead, so it
    /// can't fail. A caller that writes to the clone directly bypasses the
    /// session's cancel command builder, and the ordering against the
    /// action's Run command: the Unix helper drops a cancel written before
    /// Run. Prefer [`Session::cancel_handle`].
    pub fn clone_cancel_writer(&self) -> Option<std::fs::File> {
        #[cfg(any(test, feature = "test-utils"))]
        if self.cross_user.fail_cancel_pipe_dup_for_test {
            return None;
        }
        self.cross_user
            .cancel_writer
            .as_ref()
            .and_then(|f| f.try_clone().ok())
    }

    /// Get the current action status, if any action has been run.
    pub fn action_status(&self) -> Option<ActionStatus> {
        self.action.state.map(|state| ActionStatus {
            state,
            progress: self.action.progress,
            status_message: self.action.status_message.clone(),
            fail_message: self.action.fail_message.clone(),
            exit_code: self.action.exit_code,
            started_at: self.action.started_at,
            ended_at: self.action.ended_at,
        })
    }

    /// Override the action state. Used by the pyo3 binding to convert
    /// Failed → Canceled when cancel was requested externally.
    pub fn override_action_state(&mut self, state: ActionState) {
        self.action.state = Some(state);
    }

    /// Redact sensitive values from output text.
    pub fn redact(&self, text: &str) -> String {
        // Sort by length descending so longer matches are replaced first,
        // preventing partial replacements when values overlap (e.g. "FOOBAR" and "BAR").
        let mut vals: Vec<&str> = self.redacted_values.iter().map(|s| s.as_str()).collect();
        vals.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let mut result = text.to_string();
        for val in vals {
            result = result.replace(val, "********");
        }
        result
    }

    /// Create a cancellation token for an action. If a parent token was
    /// provided at session construction, the action token is a child of it
    /// so that cancelling the parent cascades to all actions.
    fn new_action_cancel_token(&self) -> CancellationToken {
        match &self.cancel.parent_token {
            Some(parent) => parent.child_token(),
            None => CancellationToken::new(),
        }
    }

    /// Cancel the currently running async action, with the action's own
    /// cancel method on same-user and cross-user sessions alike.
    ///
    /// A `TERMINATE` action (including one that declares no cancelation)
    /// is killed at once, whatever `time_limit` is. A `NOTIFY_THEN_TERMINATE`
    /// action is notified and killed after its declared grace, capped at
    /// `time_limit`; `Some(Duration::ZERO)` kills it at once. On a
    /// cross-user session the grace is sent to the helper in whole seconds,
    /// truncated, so a grace under one second kills at once without the
    /// notify signal. `mark_action_failed` reports the canceled action as
    /// Failed.
    pub fn cancel_action(
        &mut self,
        time_limit: Option<Duration>,
        mark_action_failed: bool,
    ) -> Result<(), SessionError> {
        if self.state() != SessionState::Running {
            return Err(SessionError::InvalidState {
                expected: vec![SessionState::Running],
                current: self.state(),
            });
        }
        self.state = StoredState::Canceling;
        if mark_action_failed {
            self.cancel.lock().mark_failed = true;
        }

        // Send cancel to the helper process via the session's cancel pipe
        // (the dup of the helper's stdin made at setup).
        //
        // Same-user sessions have no helper, so cancel_writer is None — in
        // those sessions there's nothing to write. When a cancel_writer is
        // present but no helper token is stored (e.g. an in-test injection
        // via `set_cancel_writer_for_test`), the test is responsible for
        // asserting whatever framing it expects; we still write a valid
        // tokenized command if we have a token.
        //
        // The order is the handle's (`SessionCancelHandle::cancel`): the
        // watch value, then the helper command, then the token.
        let token = {
            let shared = self.cancel.lock();
            if let Some(tx) = &shared.request_tx {
                let _ = tx.send(time_limit);
            }
            deliver_helper_cancel(
                &shared,
                self.cross_user.cancel_writer.as_deref(),
                self.cross_user.helper_auth_token.as_deref(),
                time_limit,
            );
            shared.token.clone()
        };
        if let Some(token) = token {
            token.cancel();
        }
        Ok(())
    }

    /// Get a thread-safe handle for cancelling this session's running action
    /// from another thread, e.g. while the `Session` value is owned by the
    /// thread driving the action. See [`SessionCancelHandle`].
    pub fn cancel_handle(&self) -> SessionCancelHandle {
        SessionCancelHandle {
            shared: self.cancel.shared.clone(),
            cancel_writer: self.cross_user.cancel_writer.clone(),
            helper_auth_token: self.cross_user.helper_auth_token.clone(),
        }
    }

    /// Take the session out of ending-only mode, moving it from
    /// `ReadyEnding` back to `Ready` so that it accepts `run_task`,
    /// `enter_environment` and `run_subprocess` again (spec § Brittle
    /// Sessions).
    ///
    /// **Use with care.** By default a session is brittle: once an action
    /// ends `Failed`, `Canceled` or `Timeout`, or `exit_environment` is
    /// called with `keep_session_running = false`, the session only allows
    /// exiting the environments it entered and `cleanup()`. This method is
    /// for callers that deliberately want to keep running work after that.
    /// The caller takes responsibility for the session's state: a failed or
    /// canceled action can leave its work half done, and the session
    /// neither checks nor undoes any of it.
    ///
    /// This is the only way from `ReadyEnding` back to `Ready`.
    /// `exit_environment(.., keep_session_running = true, ..)` never does
    /// it. The method clears ending-only mode whatever set it. It runs no
    /// action and changes nothing else: the entered environments, the last
    /// action's status and the environment variables stay as they were.
    ///
    /// It refuses, and leaves the session unchanged, when the session-wide
    /// [`SessionConfig::cancel_token`] exists and has been canceled. That
    /// cancellation is permanent — a tokio token can't be reset — so every
    /// later action would end `Canceled` and make the session ending-only
    /// again; the method won't return the session to `Ready` under a
    /// cancellation it can't undo. Per-action cancels
    /// ([`cancel_action`](Self::cancel_action) and
    /// [`SessionCancelHandle`]) don't block it: only the session-wide token
    /// does.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::InvalidState`] if the session isn't
    /// `ReadyEnding`, or [`SessionError::SessionCanceled`] if the
    /// session-wide [`SessionConfig::cancel_token`] has been canceled.
    pub fn clear_ending_only(&mut self) -> Result<(), SessionError> {
        if self.state() != SessionState::ReadyEnding {
            return Err(SessionError::InvalidState {
                expected: vec![SessionState::ReadyEnding],
                current: self.state(),
            });
        }
        if let Some(token) = &self.cancel.parent_token {
            if token.is_cancelled() {
                return Err(SessionError::SessionCanceled);
            }
        }
        // The stored state is already `Ready`: clearing the flag is all
        // that takes the session from `ReadyEnding` to `Ready`.
        self.ending_only = false;
        Ok(())
    }

    /// Leave `Running`/`Canceling` once an action has reached the terminal
    /// state `final_state` (spec § Brittle Sessions).
    ///
    /// A `Failed`, `Canceled` or `Timeout` action makes the session
    /// ending-only until the caller calls
    /// [`clear_ending_only`](Self::clear_ending_only). The stored state goes
    /// back to `Ready` either way. `ending_only` is the only record of
    /// ending-only mode, and [`state`](Self::state) derives `ReadyEnding`
    /// from it, so `Ready` is reported only while the session isn't
    /// ending-only. Every path that ends an action goes through here, which
    /// is what lets the `state() == Ready` checks in `run_task`,
    /// `enter_environment` and `run_subprocess` enforce the contract on
    /// their own.
    fn settle_after_action(&mut self, final_state: ActionState) {
        if final_state != ActionState::Success {
            self.ending_only = true;
        }
        self.state = StoredState::Ready;
    }

    /// Record a failure that occurred after a call was accepted but before
    /// its action's subprocess started (e.g. the symbol table failing to
    /// build, wrap-symbol seeding or path mapping materialization failing
    /// before the subprocess dispatch). Such a failure fails the action,
    /// as in the Python runtime (spec § Failures before an action starts).
    ///
    /// Without this, an early `?` return would leave the session state
    /// `Running` with no terminal `ActionStatus` — callers polling for
    /// completion (notably the Python bindings) would hang — or leave it
    /// `Ready` with the previous action's status, and nothing about the
    /// failure would appear in the session log.
    ///
    /// Marks the action Failed with the error message, resets cancellation
    /// state, drops out of Running, logs the failure, and notifies the
    /// callback. Returns the error so call sites can use it in `map_err`.
    fn fail_action_setup(&mut self, e: SessionError) -> SessionError {
        session_log!(
            error,
            &self.session_id,
            LogContent::EXCEPTION_INFO,
            "Action failed to run: {e}"
        );
        self.action.state = Some(ActionState::Failed);
        self.action.fail_message = Some(e.to_string());
        self.action.ended_at = Some(std::time::SystemTime::now());
        self.action.exit_code = None;
        self.cancel.reset();
        self.settle_after_action(ActionState::Failed);
        self.notify_callback();
        e
    }

    /// [`fail_action_setup`](Self::fail_action_setup) for a failure before
    /// the action was reported as `Running`: starts a new action status (so
    /// the previous action's doesn't linger) and logs the call's section
    /// `banner` first, so the failure appears under it in the session log.
    fn fail_action_before_start(&mut self, banner: &str, e: SessionError) -> SessionError {
        self.action.reset();
        log_section_banner(&self.session_id, banner);
        self.fail_action_setup(e)
    }

    /// Clean up the session. Deletes working directory if not retained.
    pub fn cleanup(&mut self) {
        self.cleanup_with_delays(crate::tempdir::CLEANUP_RETRY_DELAYS);
    }

    /// [`Self::cleanup`], retrying a failed removal after each of `delays`, so
    /// tests can shorten them.
    fn cleanup_with_delays(&mut self, delays: &[Duration]) {
        if self.cleanup_called {
            return;
        }
        self.cleanup_called = true;

        if !self.retain_working_dir {
            log_section_banner(&self.session_id, "Session Cleanup");

            // Shut down the cross-user helper before deleting the working directory
            if let Some(ref mut helper) = self.cross_user.helper {
                helper.shutdown();
            }

            session_log!(
                info,
                &self.session_id,
                LogContent::FILE_PATH,
                "Deleting working directory: {}",
                self.working_directory.display()
            );

            // Cross-user cleanup: delete files owned by session user first,
            // since files created via sudo may not be deletable by the process owner.
            #[cfg(unix)]
            if let Some(ref user) = self.cross_user.user {
                if !user.is_process_user() {
                    if let Ok(entries) = std::fs::read_dir(&self.working_directory) {
                        let files: Vec<String> = entries
                            .filter_map(|e| e.ok())
                            .map(|e| e.path().to_string_lossy().to_string())
                            .collect();
                        if !files.is_empty() {
                            let mut args = vec![
                                "-u".to_string(),
                                user.user().to_string(),
                                "-i".to_string(),
                                "rm".to_string(),
                                "-rf".to_string(),
                                "--".to_string(),
                            ];
                            args.extend(files);
                            let _ = std::process::Command::new("sudo")
                                .args(&args)
                                .stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .status();
                        }
                    }
                }
            }

            // `_working_dir` and `_files_dir` are set together (both `Some` for
            // a real session, both `None` only in unit tests), so the files
            // directory is cleaned as part of the working directory it lives
            // in. Removing it separately first would wait out the retries twice
            // when it is the one holding a locked file.
            if let Some(ref mut working_dir) = self._working_dir {
                if let Some(ref mut files_dir) = self._files_dir {
                    files_dir.mark_cleaned_up();
                }
                if let Err(e) = working_dir.cleanup_with_delays(Some(&self.session_id), delays) {
                    log_cleanup_failure(&self.session_id, working_dir.path(), &e);
                }
            } else {
                // No owned TempDirs: the test constructor. Best-effort removal.
                let _ = std::fs::remove_dir_all(&self.working_directory);
            }
        }
        self.state = StoredState::Ended;
    }

    /// Enter an environment asynchronously (non-blocking).
    /// Returns the environment identifier on success.
    ///
    /// `resolved_symtab` is optional, and supplying it here is equivalent to
    /// setting [`Environment::resolved_symtab`]. The environment's `variables`,
    /// script `let` bindings and actions resolve against the argument when it
    /// is given, and against `env.resolved_symtab` otherwise; with neither, the
    /// session builds the table from its job parameter values. If both are
    /// supplied, the argument wins. The table used is folded onto the stored
    /// environment, so readers that run after this call returns, such as
    /// [`exit_environment`](Self::exit_environment) and the RFC 0008 wrap
    /// hooks, see the same table either way.
    ///
    /// # Errors
    ///
    /// [`SessionError::InvalidState`] if the session isn't `Ready`,
    /// [`SessionError::DuplicateEnvironment`] if `identifier` is already
    /// entered, or [`SessionError::MultipleWrapEnvironments`] under the RFC
    /// 0008 single-layer rule. These change nothing.
    ///
    /// Any other error fails the action and makes the session ending-only;
    /// the environment stays entered, so the caller must still exit it (it
    /// is the last entry of
    /// [`environments_entered`](Self::environments_entered)). For a failure
    /// before the `onEnter` subprocess starts — an undeserializable
    /// `resolved_symtab`, a `variables` value that can't be resolved, a path
    /// mapping or wrap-hook setup error — the action status is `Failed` with
    /// the error's message, as in the Python runtime; this is the only kind
    /// of failure possible when the environment has no `onEnter`. If the
    /// `onEnter` runs and ends non-`Success`, the error is
    /// [`SessionError::EnvironmentScriptFailed`] and the action status is
    /// that terminal state (`Failed`, `Canceled` or `Timeout`).
    pub async fn enter_environment(
        &mut self,
        env: &Environment,
        resolved_symtab: Option<&openjd_expr::SerializedSymbolTable>,
        identifier: Option<&str>,
        os_env_vars: Option<&HashMap<String, String>>,
    ) -> Result<String, SessionError> {
        let (id, _stdout) = self
            .enter_environment_with_output(env, resolved_symtab, identifier, os_env_vars)
            .await?;
        Ok(id)
    }

    /// Enter an environment, returning both the identifier and the stdout from the onEnter script.
    ///
    /// # Errors
    ///
    /// As for [`enter_environment`](Self::enter_environment).
    pub async fn enter_environment_with_output(
        &mut self,
        env: &Environment,
        resolved_symtab: Option<&openjd_expr::SerializedSymbolTable>,
        identifier: Option<&str>,
        os_env_vars: Option<&HashMap<String, String>>,
    ) -> Result<(String, String), SessionError> {
        if self.state() != SessionState::Ready {
            return Err(SessionError::InvalidState {
                expected: vec![SessionState::Ready],
                current: self.state(),
            });
        }
        if let Some(id) = identifier {
            if self.environments.contains_key(id) {
                return Err(SessionError::DuplicateEnvironment { id: id.to_string() });
            }
        }

        // RFC 0008 single-layer rule: at most one environment in the session
        // stack may define any wrap hook. The model-level validator enforces
        // this within a single job template, but environments supplied
        // separately (external environment templates, worker-agent-injected
        // environments) can only be checked here — at enter time, before any
        // state for the new environment is recorded, so the session stays
        // Ready and no cleanup is owed for the rejected environment. This
        // mirrors the Python runtime's check in Session.enter_environment.
        if env_has_any_wrap_hook(env) {
            for entered_id in &self.environments_entered {
                if let Some(existing) = self.environments.get(entered_id) {
                    if env_has_any_wrap_hook(existing) {
                        return Err(SessionError::MultipleWrapEnvironments {
                            existing: existing.name.clone(),
                            entering: env.name.clone(),
                        });
                    }
                }
            }
        }

        let identifier = match identifier {
            Some(id) => id.to_string(),
            None => format!("{}:{}", self.session_id, uuid::Uuid::new_v4().simple()),
        };
        // A caller may supply an environment's resolved symbol table either on
        // `Environment::resolved_symtab` or through the `resolved_symtab`
        // argument. Both must survive for the lifetime of the environment,
        // because RFC 0008 wrap hooks read the wrap environment's own scope off
        // the *stored* `Environment` long after this call returns. Fold the
        // argument onto our own copy so there is exactly one place to read
        // from. The argument wins on conflict: it is the more specific input
        // for this particular entry.
        let mut stored_env = env.clone();
        if let Some(st) = resolved_symtab {
            stored_env.resolved_symtab = Some(st.clone());
        }
        self.environments.insert(identifier.clone(), stored_env);
        self.environments_entered.push(identifier.clone());
        self.created_env_vars
            .insert(identifier.clone(), HashMap::new());

        // From here on the call has been accepted and the environment is on
        // the stack, so a failure fails the action (spec § Enter): the
        // caller learns of it from the error and the action status, and
        // exits the environment as usual.
        let banner = format!("Entering Environment: {}", env.name);
        // The stored copy's table is the argument when one was given, and
        // the environment's own `resolved_symtab` otherwise.
        let stored_symtab = self
            .environments
            .get(&identifier)
            .and_then(|stored| stored.resolved_symtab.as_ref());
        let symtab = match self.build_symbol_table(None, stored_symtab) {
            Ok(symtab) => symtab,
            Err(e) => return Err(self.fail_action_before_start(&banner, e)),
        };

        // Set static variables. All of them resolve before any is set, so a
        // failure sets none of them, as in the Python runtime.
        let variables = match self.resolve_env_variables(env, &symtab) {
            Ok(variables) => variables,
            Err(e) => return Err(self.fail_action_before_start(&banner, e)),
        };
        for (norm_key, value) in variables {
            self.env_vars.insert(norm_key.clone(), value.clone());
            if let Some(changes) = self.created_env_vars.get_mut(&identifier) {
                changes.insert(norm_key, Some(value));
            }
        }

        let output = if env
            .script
            .as_ref()
            .and_then(|s| s.actions.on_enter.as_ref())
            .is_some()
        {
            self.action.reset();
            self.state = StoredState::Running;
            self.notify_callback();

            log_section_banner(
                &self.session_id,
                &format!("Entering Environment: {}", env.name),
            );

            let cancel_token = self.new_action_cancel_token();
            let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None);
            let run_gate = self.cancel.set_action(cancel_token.clone(), cancel_tx);

            let env_vars = self.evaluate_env_vars(os_env_vars);
            let mut action_symtab = symtab.clone();
            self.materialize_path_mapping(&mut action_symtab)
                .map_err(|e| self.fail_action_setup(e))?;

            // RFC 0008: if an outer active wrap env (not including this
            // one — which isn't on the stack yet but the helper guards
            // against it anyway) defines onWrapEnvEnter, substitute that
            // action and seed WrappedAction.* / WrappedEnv.* with the
            // inner onEnter's resolved command/args/timeout.
            let inner_on_enter = env
                .script
                .as_ref()
                .and_then(|s| s.actions.on_enter.as_ref())
                .expect("outer branch guard");
            let wrap_action = self.wrap_env_excluding(&identifier).and_then(|outer| {
                outer
                    .script
                    .as_ref()
                    .and_then(|s| s.actions.on_wrap_env_enter.as_ref())
                    .cloned()
                    .map(|action| (WrapEnvironmentScope::from(outer), action))
            });

            let lib = self.library.clone();
            if let Some((wrap_env, _)) = wrap_action.as_ref() {
                // Build inner_symtab BEFORE registering wrap env files so the
                // inner scope is derived from a symtab that does NOT contain
                // the wrapper's Env.File.* entries — preventing scope leak.
                let inner_symtab = self
                    .build_wrapped_inner_scope(
                        EmbeddedFilesScope::Env,
                        env.script.as_ref().and_then(|s| s.let_bindings.as_deref()),
                        env.script
                            .as_ref()
                            .and_then(|s| s.embedded_files.as_deref()),
                        &action_symtab,
                        Some(&lib),
                    )
                    .map_err(|e| self.fail_action_setup(e))?;

                // Register wrap env's embedded file paths BEFORE seed so the
                // wrap env's let bindings can reference Env.File.*.
                let wrap_env_id = self.wrap_env_id_excluding(&identifier).cloned();
                if let Some(ref wid) = wrap_env_id {
                    let files = self
                        .environments
                        .get(wid)
                        .and_then(|e| e.script.as_ref())
                        .and_then(|s| s.embedded_files.clone());
                    self.ensure_wrap_env_files(wid, files.as_deref(), &mut action_symtab)
                        .map_err(|e| self.fail_action_setup(e))?;
                }
                seed_wrapped_action_symbols(
                    &mut action_symtab,
                    wrap_env,
                    &inner_symtab,
                    inner_on_enter,
                    WrappedContext::Env(&env.name),
                    &self.live_session_env_vars(),
                    Some(&lib),
                    &self.limits,
                    "onEnter",
                )
                .map_err(|e| self.fail_action_setup(e))?;

                // Write wrap env file contents AFTER seed (so data resolves
                // against the post-lets symbol table).
                if let Some(ref wid) = wrap_env_id {
                    self.write_wrap_env_file_contents(wid, &action_symtab, Some(&lib))
                        .map_err(|e| self.fail_action_setup(e))?;
                }
            }

            // The effective action is now resolved (wrap hook or the env's
            // own onEnter); record its cancel method so a helper-pipe cancel
            // command follows it. The default matches
            // EnvironmentScriptRunner's default_cancel_period.
            self.cancel.set_cancel_method(
                crate::runner::cancel_method_for_action(
                    &wrap_action
                        .as_ref()
                        .map(|(_, a)| a)
                        .unwrap_or(inner_on_enter)
                        .cancelation,
                    &action_symtab,
                    Some(&lib),
                    &self.limits,
                    Duration::from_secs(30),
                )
                .ok(),
            );

            // Box large locals — see run_task for rationale.
            let action_symtab = Box::new(action_symtab);
            let env_vars = Box::new(env_vars);
            #[allow(unused_mut)]
            let mut runner = self
                .new_environment_script_runner()
                .with_redactions(self.redactions_enabled())
                .with_debug_collect_stdout(self.debug_collect_stdout)
                .with_echo_openjd_directives(self.echo_openjd_directives)
                .with_limits(self.limits)
                .with_initial_redacted_values(self.redacted_values.iter().cloned().collect())
                .with_cancel_token(cancel_token)
                .with_cancel_request_rx(cancel_rx);
            if let Some(ref hdir) = self.cross_user.helpers_dir {
                runner = runner.with_helpers_directory(hdir.clone());
            }
            let mut runner = match self.cross_user.helper.take() {
                Some(h) => runner.with_helper(h).with_helper_run_gate(run_gate),
                None => runner,
            };

            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

            // Box::pin keeps the inner subprocess/select! state machine off the
            // outer future's stack. Without this, the combined future exceeds
            // Windows' default 1 MB thread stack in release builds. The boxed
            // type unifies the two match arms; it is intentionally NOT `+ Send`
            // because on Windows the subprocess future holds a non-Send
            // `Option<HANDLE>` across an await (and `drive_action` does not
            // require `Send`), matching the plain `enter`/`exit`/`run` paths.
            let runner_fut: std::pin::Pin<Box<dyn std::future::Future<Output = _>>> =
                match wrap_action.as_ref() {
                    Some((_, action)) => Box::pin(runner.run_wrap_action(
                        action,
                        &action_symtab,
                        Some(&lib),
                        &env_vars,
                        tx,
                        None,
                    )),
                    None => Box::pin(runner.enter(env, &action_symtab, Some(&lib), &env_vars, tx)),
                };
            let result = self.drive_action(runner_fut, &mut rx, &identifier).await;
            self.cross_user.helper = runner.take_helper();
            let result = result?;

            if result.state != ActionState::Success {
                return Err(SessionError::EnvironmentScriptFailed {
                    name: env.name.clone(),
                    action: "onEnter".into(),
                    reason: format_exit_code(result.exit_code),
                });
            }
            result.stdout.clone()
        } else {
            let now = std::time::SystemTime::now();
            self.action.state = Some(ActionState::Success);
            self.action.started_at = Some(now);
            self.action.progress = None;
            self.action.status_message = None;
            self.action.fail_message = None;
            self.action.exit_code = None;

            log_section_banner(
                &self.session_id,
                &format!("Entering Environment: {}", env.name),
            );

            self.action.ended_at = Some(std::time::SystemTime::now());

            if let Some(cb) = &self.callback {
                if let Some(status) = self.action_status() {
                    cb(&self.session_id, &status);
                }
            }

            String::new()
        };

        Ok((identifier, output))
    }

    /// Resolve the values of `env`'s `variables` against `symtab`,
    /// returning each as a `(normalized name, value)` pair. Nothing is set
    /// here, so the caller can set all of them or, on an error, none.
    fn resolve_env_variables(
        &self,
        env: &Environment,
        symtab: &SymbolTable,
    ) -> Result<Vec<(String, String)>, SessionError> {
        let Some(vars) = &env.variables else {
            return Ok(Vec::new());
        };
        // Resolve in sorted key order so that, when more than one variable
        // is invalid, the error reported is deterministic rather than
        // dependent on `HashMap` iteration order. Nothing observable depends
        // on the order the valid ones are returned in (they go into a map).
        let mut entries: Vec<(&String, &openjd_model::FormatString)> = vars.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        let mut resolved = Vec::with_capacity(entries.len());
        for (key, fmt_str) in entries {
            // Required string values (§4.4.2): a single whole-field
            // expression resolves with target type `string`
            // (Expression Language §1.3.2), so `null` and list values
            // are errors rather than display renderings.
            let value = fmt_str
                .resolve_with(
                    symtab,
                    &crate::limits::fs_options(self.lib(), &self.limits)
                        .with_target_type(&openjd_expr::ExprType::STRING),
                )
                .map(|v| match v {
                    openjd_expr::ExprValue::String(s) => s,
                    other => other.to_display_string(),
                })
                .map_err(|e| SessionError::FormatString {
                    context: format!("env var '{key}'"),
                    reason: e.to_string(),
                })?;
            // A NUL in the resolved value would poison every subsequent
            // Command::spawn in the session. Reject it here so the
            // environment entry fails cleanly rather than bricking later
            // actions — including the environment's own onExit teardown.
            if value.contains('\0') {
                return Err(SessionError::FormatString {
                    context: format!("env var '{key}'"),
                    reason: "resolved value contains a NUL byte, which cannot be represented in a process environment.".to_string(),
                });
            }
            // Template Schemas §4.4.2: at most 2048 characters. This is
            // the enforcement stage — template validation only catches
            // statically knowable violations (an interpolation of an
            // unresolved symbol contributes 0 to its lower bound), so a
            // value that only becomes long here must be rejected here.
            // Kept in sync with the model's
            // EffectiveLimits::max_env_var_value_len.
            let char_count = value.chars().count();
            if char_count > ENV_VAR_VALUE_MAX_LEN {
                return Err(SessionError::FormatString {
                    context: format!("env var '{key}'"),
                    reason: format!(
                        "resolved value is {char_count} characters, exceeding the maximum of {ENV_VAR_VALUE_MAX_LEN}."
                    ),
                });
            }
            resolved.push((normalize_env_key(key), value));
        }
        Ok(resolved)
    }

    /// Exit an environment asynchronously, identified by its environment identifier.
    ///
    /// Environments must be exited in LIFO order (last entered, first exited).
    /// If `keep_session_running` is `false`, the session becomes ending-only and
    /// is `ReadyEnding` after the exit. If it is `true`, the exit itself
    /// doesn't make the session ending-only, though an `onExit` that ends
    /// `Failed`, `Canceled` or `Timeout` still does, like any other action.
    /// It never brings an ending-only session
    /// back to `Ready`. A session that is already
    /// ending-only, for example because an action ended `Failed`, `Canceled` or
    /// `Timeout`, stays `ReadyEnding` until the caller calls
    /// [`clear_ending_only`](Self::clear_ending_only).
    ///
    /// The `onExit` resolves against `resolved_symtab` when it is given, and
    /// against the table the environment was entered with otherwise (see
    /// [`enter_environment`](Self::enter_environment)).
    ///
    /// # Errors
    ///
    /// [`SessionError::InvalidState`] if the session isn't `Ready` or
    /// `ReadyEnding`, [`SessionError::UnknownEnvironment`], or
    /// [`SessionError::LifoViolation`]. These change nothing.
    ///
    /// If the symbol table can't be built from `resolved_symtab` (for
    /// example it can't be deserialized), it is built from the table the
    /// environment was entered with instead, and the `onExit` runs with it;
    /// the session log records the exit-time error as a warning, and the
    /// call succeeds or fails on the `onExit` alone.
    ///
    /// Any other error fails the action and makes the session ending-only.
    /// The environment has already been removed, so the failed exit still
    /// counts as an exit. For a failure before the `onExit` subprocess
    /// starts — a symbol table that can't be built from either table, a
    /// path mapping or wrap-hook setup error — the action status is
    /// `Failed` with the error's message, and the `onExit` doesn't run;
    /// this is the only kind possible when there is no `onExit`. If the
    /// `onExit` runs and ends non-`Success`, the error is
    /// [`SessionError::EnvironmentScriptFailed`] and the action status is
    /// that terminal state (`Failed`, `Canceled` or `Timeout`).
    pub async fn exit_environment(
        &mut self,
        identifier: &EnvironmentIdentifier,
        resolved_symtab: Option<&openjd_expr::SerializedSymbolTable>,
        keep_session_running: bool,
        os_env_vars: Option<&HashMap<String, String>>,
    ) -> Result<String, SessionError> {
        if !matches!(
            self.state(),
            SessionState::Ready | SessionState::ReadyEnding
        ) {
            return Err(SessionError::InvalidState {
                expected: vec![SessionState::Ready, SessionState::ReadyEnding],
                current: self.state(),
            });
        }

        // Validate identifier exists before doing any setup work.
        if !self.environments.contains_key(identifier) {
            return Err(SessionError::UnknownEnvironment {
                identifier: identifier.to_string(),
            });
        }

        // Validate LIFO order
        if self.environments_entered.last() != Some(identifier) {
            return Err(SessionError::LifoViolation {
                expected: self
                    .environments_entered
                    .last()
                    .cloned()
                    .unwrap_or_default(),
                got: identifier.clone(),
            });
        }

        // Evaluate env vars BEFORE removing from tracking (matching Python)
        // Box to keep off the async state machine — see run_task for rationale.
        let env_vars = Box::new(self.evaluate_env_vars(os_env_vars));

        // Unless overridden by the caller, once we've started exiting environments
        // we can only exit environments.
        if !keep_session_running {
            self.ending_only = true;
        }

        // Remove environment from tracking BEFORE running the exit script.
        // This matches the Python session behavior — a failed exit is still an exit,
        // and subsequent exits must be able to proceed in LIFO order.
        let env = self.environments.remove(identifier).ok_or_else(|| {
            SessionError::UnknownEnvironment {
                identifier: identifier.to_string(),
            }
        })?;
        self.environments_entered.pop();

        // Evict the wrap-env file cache unconditionally alongside other
        // environment teardown. This runs before the exit script so the
        // cache is cleared even when the exit script fails — a re-entered
        // environment always gets fresh allocations.
        if env_has_any_wrap_hook(&env) {
            self.wrap_env_file_records.remove(identifier);
        }

        // As in the Python runtime, the symbol table is built only once the
        // environment is off the stack: a failure here fails the action, and
        // the failed exit still counts as an exit.
        //
        // The exit-time input is the `resolved_symtab` argument, or the
        // table the environment was entered with when there is none. If the
        // exit-time input can't build the table, build it from the
        // table the environment was entered with instead, so the onExit
        // still runs and stops whatever the onEnter started (How Jobs Are
        // Run: a Session exits every Environment it entered). The stored
        // table is skipped when it is the same input, which would fail the
        // same way. Only when neither builds does the exit fail here, with
        // the exit-time error. The bad exit-time input is logged as a
        // warning after the banner; the action is the onExit's own.
        let resolved_symtab = resolved_symtab.or(env.resolved_symtab.as_ref());
        let built = match self.build_symbol_table(None, resolved_symtab) {
            Ok(symtab) => Ok((symtab, None)),
            Err(e) if env.resolved_symtab.as_ref() != resolved_symtab => {
                match self.build_symbol_table(None, env.resolved_symtab.as_ref()) {
                    Ok(symtab) => Ok((symtab, Some(e))),
                    Err(_) => Err(e),
                }
            }
            Err(e) => Err(e),
        };
        let (symtab, fallback_cause) = match built {
            Ok(built) => built,
            Err(e) => {
                let banner = format!("Exiting Environment: {}", env.name);
                return Err(self.fail_action_before_start(&banner, e));
            }
        };
        let log_exit_banner = |session_id: &str| {
            log_section_banner(session_id, &format!("Exiting Environment: {}", env.name));
            if let Some(e) = &fallback_cause {
                session_log!(
                    warn,
                    session_id,
                    LogContent::EXCEPTION_INFO,
                    "The symbol table for exiting environment '{}' could not be built \
                     ({e}); using the symbol table it was entered with.",
                    env.name
                );
            }
        };

        let output = if env
            .script
            .as_ref()
            .and_then(|s| s.actions.on_exit.as_ref())
            .is_some()
        {
            self.action.reset();
            self.state = StoredState::Running;
            self.notify_callback();

            log_exit_banner(&self.session_id);

            let cancel_token = self.new_action_cancel_token();
            let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None);
            let run_gate = self.cancel.set_action(cancel_token.clone(), cancel_tx);

            let mut action_symtab = symtab.clone();
            self.materialize_path_mapping(&mut action_symtab)
                .map_err(|e| self.fail_action_setup(e))?;

            // RFC 0008: does an outer active wrap env wrap this onExit?
            // The env being exited has already been popped from the stack
            // by this point, so `active_wrap_env` correctly returns only
            // the remaining envs — which is what we want.
            let inner_on_exit = env
                .script
                .as_ref()
                .and_then(|s| s.actions.on_exit.as_ref())
                .expect("outer branch guard");
            let wrap_action = self.active_wrap_env().and_then(|outer| {
                outer
                    .script
                    .as_ref()
                    .and_then(|s| s.actions.on_wrap_env_exit.as_ref())
                    .cloned()
                    .map(|action| (WrapEnvironmentScope::from(outer), action))
            });

            let lib = self.library.clone();
            if let Some((wrap_env, _)) = wrap_action.as_ref() {
                // Build inner_symtab BEFORE registering wrap env files so the
                // inner scope is derived from a symtab that does NOT contain
                // the wrapper's Env.File.* entries — preventing scope leak.
                let inner_symtab = self
                    .build_wrapped_inner_scope(
                        EmbeddedFilesScope::Env,
                        env.script.as_ref().and_then(|s| s.let_bindings.as_deref()),
                        env.script
                            .as_ref()
                            .and_then(|s| s.embedded_files.as_deref()),
                        &action_symtab,
                        Some(&lib),
                    )
                    .map_err(|e| self.fail_action_setup(e))?;

                // Register wrap env's embedded file paths BEFORE seed so the
                // wrap env's let bindings can reference Env.File.*.
                let wrap_env_id = self.active_wrap_env_id().cloned();
                if let Some(ref wid) = wrap_env_id {
                    let files = self
                        .environments
                        .get(wid)
                        .and_then(|e| e.script.as_ref())
                        .and_then(|s| s.embedded_files.clone());
                    self.ensure_wrap_env_files(wid, files.as_deref(), &mut action_symtab)
                        .map_err(|e| self.fail_action_setup(e))?;
                }
                seed_wrapped_action_symbols(
                    &mut action_symtab,
                    wrap_env,
                    &inner_symtab,
                    inner_on_exit,
                    WrappedContext::Env(&env.name),
                    &self.live_session_env_vars(),
                    Some(&lib),
                    &self.limits,
                    "onExit",
                )
                .map_err(|e| self.fail_action_setup(e))?;

                // Write wrap env file contents AFTER seed (so data resolves
                // against the post-lets symbol table).
                if let Some(ref wid) = wrap_env_id {
                    self.write_wrap_env_file_contents(wid, &action_symtab, Some(&lib))
                        .map_err(|e| self.fail_action_setup(e))?;
                }
            }

            // See the onEnter path: record the effective action's cancel
            // method once the wrap decision is made.
            self.cancel.set_cancel_method(
                crate::runner::cancel_method_for_action(
                    &wrap_action
                        .as_ref()
                        .map(|(_, a)| a)
                        .unwrap_or(inner_on_exit)
                        .cancelation,
                    &action_symtab,
                    Some(&lib),
                    &self.limits,
                    Duration::from_secs(30),
                )
                .ok(),
            );

            // Box large locals — see run_task for rationale.
            let action_symtab = Box::new(action_symtab);
            #[allow(unused_mut)]
            let mut runner = self
                .new_environment_script_runner()
                .with_redactions(self.redactions_enabled())
                .with_debug_collect_stdout(self.debug_collect_stdout)
                .with_echo_openjd_directives(self.echo_openjd_directives)
                .with_limits(self.limits)
                .with_initial_redacted_values(self.redacted_values.iter().cloned().collect())
                .with_cancel_token(cancel_token)
                .with_cancel_request_rx(cancel_rx);
            if let Some(ref hdir) = self.cross_user.helpers_dir {
                runner = runner.with_helpers_directory(hdir.clone());
            }
            let mut runner = match self.cross_user.helper.take() {
                Some(h) => runner.with_helper(h).with_helper_run_gate(run_gate),
                None => runner,
            };

            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

            // See the note in the onEnter path about Box::pin and the Windows
            // 1 MB thread-stack limit on release builds. As there, the boxed
            // type is intentionally NOT `+ Send` (the subprocess future holds a
            // non-Send `Option<HANDLE>` across an await on Windows).
            let runner_fut: std::pin::Pin<Box<dyn std::future::Future<Output = _>>> =
                match wrap_action.as_ref() {
                    // RFC 0008 / Template Schemas §5 defaults table: the
                    // substituted onWrapEnvExit gets the same 300-second
                    // default timeout as the onExit it replaces, so a hung
                    // wrap-exit script cannot block session teardown
                    // indefinitely. (The enter path correctly passes None —
                    // onEnter/onWrapEnvEnter have no default timeout.)
                    Some((_, action)) => Box::pin(runner.run_wrap_action(
                        action,
                        &action_symtab,
                        Some(&lib),
                        &env_vars,
                        tx,
                        Some(crate::runner::env_script::ENV_EXIT_DEFAULT_TIMEOUT),
                    )),
                    None => Box::pin(runner.exit(&env, &action_symtab, Some(&lib), &env_vars, tx)),
                };
            let result = self.drive_action(runner_fut, &mut rx, identifier).await;
            self.cross_user.helper = runner.take_helper();
            let result = result?;

            if result.state != ActionState::Success {
                return Err(SessionError::EnvironmentScriptFailed {
                    name: env.name.clone(),
                    action: "onExit".into(),
                    reason: format_exit_code(result.exit_code),
                });
            }
            result.stdout.clone()
        } else {
            // No exit script, so drive_action is not called: settle here.
            let now = std::time::SystemTime::now();
            self.action.state = Some(ActionState::Success);
            self.action.started_at = Some(now);
            self.action.progress = None;
            self.action.status_message = None;
            self.action.fail_message = None;
            self.action.exit_code = None;
            self.settle_after_action(ActionState::Success);

            log_exit_banner(&self.session_id);

            self.action.ended_at = Some(std::time::SystemTime::now());

            if let Some(cb) = &self.callback {
                if let Some(status) = self.action_status() {
                    cb(&self.session_id, &status);
                }
            }

            String::new()
        };

        Ok(output)
    }

    /// Run a step action asynchronously.
    ///
    /// `step_name` is the name of the step whose task is being run; it is
    /// surfaced as `WrappedStep.Name` to a wrapping environment's
    /// `onWrapTaskRun` hook (RFC 0008).
    ///
    /// # Errors
    ///
    /// [`SessionError::InvalidState`] if the session isn't `Ready`, which
    /// changes nothing. Any other error is a failed action: the action
    /// status is `Failed` with the error's message and the session is
    /// ending-only. That covers both a failure before the subprocess starts
    /// (an undeserializable `resolved_symtab`, a task parameter value that
    /// can't be coerced to its type) and one from dispatching it (a command
    /// that can't be started). An action that runs to a non-`Success` state
    /// returns `Ok` with that state.
    pub async fn run_task(
        &mut self,
        step_name: &str,
        script: &StepScript,
        task_parameter_values: Option<&openjd_model::types::TaskParameterSet>,
        resolved_symtab: Option<&openjd_expr::SerializedSymbolTable>,
        os_env_vars: Option<&HashMap<String, String>>,
    ) -> Result<ActionResult, SessionError> {
        if self.state() != SessionState::Ready {
            return Err(SessionError::InvalidState {
                expected: vec![SessionState::Ready],
                current: self.state(),
            });
        }

        self.action.reset();
        self.state = StoredState::Running;
        self.notify_callback();

        log_section_banner(&self.session_id, "Running Task");

        let symtab = self
            .build_symbol_table(task_parameter_values, resolved_symtab)
            .map_err(|e| self.fail_action_setup(e))?;

        let cancel_token = self.new_action_cancel_token();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None);
        let run_gate = self.cancel.set_action(cancel_token.clone(), cancel_tx);

        let env_vars = self.evaluate_env_vars(os_env_vars);
        let mut action_symtab = symtab.clone();
        self.materialize_path_mapping(&mut action_symtab)
            .map_err(|e| self.fail_action_setup(e))?;

        // RFC 0008: decide whether this task's onRun should be wrapped by
        // an active environment's onWrapTaskRun. The decision is:
        //   - If an active wrap env defines onWrapTaskRun, we substitute
        //     the wrap action and seed WrappedAction.* into the symbol
        //     table so the wrap script can forward the original command
        //     and args.
        //
        // If neither condition routes us into the wrap path, the original
        // step script runs exactly as before — this keeps the non-WRAP_ACTIONS
        // path a zero-cost addition.
        //
        // Wrap environment embedded files: paths are allocated once per wrap
        // env (on the first hook invocation that triggers a cache miss) and
        // reused for every subsequent invocation. File contents are re-written
        // per invocation so each hook execution starts from the authored data.
        // Registration happens BEFORE seed_wrapped_action_symbols so the wrap
        // env's let bindings can reference `{{Env.File.*}}`; writing happens
        // AFTER so file data resolves against the post-lets symbol table.
        let lib = self.library.clone();

        // Hoist wrap-env identity and embedded files BEFORE the closure that
        // borrows `self` immutably, so we can call `&mut self` methods for
        // the embedded-file cache.
        let wrap_env_id_and_files: Option<(
            EnvironmentIdentifier,
            Option<Vec<openjd_model::job::EmbeddedFile>>,
        )> = self.active_wrap_env_id().and_then(|id| {
            let env = self.environments.get(id)?;
            if env.script.as_ref()?.actions.on_wrap_task_run.is_some() {
                let files = env.script.as_ref().and_then(|s| s.embedded_files.clone());
                Some((id.clone(), files))
            } else {
                None
            }
        });

        // Snapshot the symtab BEFORE registering wrap env files so that the
        // inner scope (WrappedAction.* resolution) does not see the wrapper's
        // Env.File.* entries — preventing scope leak. Only cloned when a wrap
        // env is active; when `None` the original action_symtab is used
        // directly at the call site, keeping the non-wrap path zero-cost.
        let pre_registration_symtab = wrap_env_id_and_files
            .as_ref()
            .map(|_| action_symtab.clone());

        // Register wrap env file paths BEFORE seed (so lets can reference Env.File.*).
        if let Some((ref wrap_id, ref files)) = wrap_env_id_and_files {
            self.ensure_wrap_env_files(wrap_id, files.as_deref(), &mut action_symtab)
                .map_err(|e| self.fail_action_setup(e))?;
        }

        let wrap_action: Option<openjd_model::job::Action> = self
            .active_wrap_env()
            .and_then(|wrap_env| {
                wrap_env
                    .script
                    .as_ref()
                    .and_then(|s| s.actions.on_wrap_task_run.clone())
                    .map(|action| (WrapEnvironmentScope::from(wrap_env), action))
            })
            .map(|(wrap_env, action)| {
                // Seed WrappedAction.* / WrappedStep.Name from the step's own
                // onRun. The wrapped onRun resolves against the STEP's own
                // scope — its embedded files and script-level lets, the same
                // scope StepScriptRunner::run would have built unwrapped —
                // while the hook resolves against the wrap env's scope built
                // in seed_wrapped_action_symbols. Shared with the
                // onEnter/onExit hooks so all three behave identically.
                let inner_symtab = self.build_wrapped_inner_scope(
                    EmbeddedFilesScope::Step,
                    script.let_bindings.as_deref(),
                    script.embedded_files.as_deref(),
                    pre_registration_symtab.as_ref().unwrap_or(&action_symtab),
                    Some(&lib),
                )?;
                seed_wrapped_action_symbols(
                    &mut action_symtab,
                    &wrap_env,
                    &inner_symtab,
                    &script.actions.on_run,
                    WrappedContext::Step(step_name),
                    &self.live_session_env_vars(),
                    Some(&lib),
                    &self.limits,
                    "task",
                )?;
                Ok::<_, SessionError>(action)
            })
            .transpose()
            .map_err(|e| self.fail_action_setup(e))?;

        // Write wrap env file contents AFTER seed (so data resolves against post-lets symtab).
        if let Some((ref wrap_id, _)) = wrap_env_id_and_files {
            self.write_wrap_env_file_contents(wrap_id, &action_symtab, Some(&lib))
                .map_err(|e| self.fail_action_setup(e))?;
        }

        // Box large locals so they live on the heap instead of inflating
        // this async fn's state machine. Without this, the combined future
        // (run_task → drive_action → select!) exceeds Windows' default
        // 1 MB thread stack in release builds.
        let action_symtab = Box::new(action_symtab);
        let env_vars = Box::new(env_vars);
        #[allow(unused_mut)]
        let mut runner = self
            .new_step_script_runner()
            .with_redactions(self.redactions_enabled())
            .with_debug_collect_stdout(self.debug_collect_stdout)
            .with_echo_openjd_directives(self.echo_openjd_directives)
            .with_limits(self.limits)
            .with_initial_redacted_values(self.redacted_values.iter().cloned().collect())
            .with_cancel_token(cancel_token)
            .with_cancel_request_rx(cancel_rx);
        if let Some(ref hdir) = self.cross_user.helpers_dir {
            runner = runner.with_helpers_directory(hdir.clone());
        }
        let mut runner = match self.cross_user.helper.take() {
            Some(h) => runner.with_helper(h).with_helper_run_gate(run_gate),
            None => runner,
        };

        let step_identifier = format!("{}:step:{}", self.session_id, uuid::Uuid::new_v4().simple());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

        // Build the script the runner actually executes. When a wrap hook
        // is in play, the step's own onRun is replaced by the wrap action,
        // and the step's let_bindings/embedded_files are dropped from the
        // runner's script: they belong to the WRAPPED (inner) scope, which
        // build_wrapped_inner_scope already materialized when resolving
        // WrappedAction.* above. Re-applying them here would overwrite the
        // wrap environment's own let bindings in the hook's scope — a
        // same-named binding would make the hook see the step's value
        // while WrappedAction.* carried the wrapper's (or vice versa).
        let effective_script: std::borrow::Cow<'_, StepScript> = match wrap_action {
            Some(action) => std::borrow::Cow::Owned(StepScript {
                let_bindings: None,
                actions: openjd_model::job::StepActions { on_run: action },
                embedded_files: None,
            }),
            None => std::borrow::Cow::Borrowed(script),
        };

        // The effective action is now resolved (wrap hook or the step's own
        // onRun); record its cancel method so a helper-pipe cancel command
        // follows it. The default matches StepScriptRunner's
        // default_cancel_period.
        self.cancel.set_cancel_method(
            crate::runner::cancel_method_for_action(
                &effective_script.actions.on_run.cancelation,
                &action_symtab,
                Some(&lib),
                &self.limits,
                Duration::from_secs(120),
            )
            .ok(),
        );

        // See the note in the onEnter path about Box::pin and the Windows
        // 1 MB thread-stack limit on release builds.
        let runner_fut = Box::pin(runner.run(
            effective_script.as_ref(),
            &action_symtab,
            Some(&lib),
            &env_vars,
            tx,
        ));
        let result = self
            .drive_action(runner_fut, &mut rx, &step_identifier)
            .await;
        self.cross_user.helper = runner.take_helper();
        let result = result?;

        Ok(ActionResult {
            state: result.state,
            exit_code: result.exit_code,
            stdout: result.stdout,
        })
    }

    /// Run an ad-hoc subprocess within the Session.
    ///
    /// Unlike `run_task`, this runs a raw command without format string
    /// evaluation, embedded file materialization, or path mapping. Used by the
    /// worker agent for install/sync operations.
    pub async fn run_subprocess(
        &mut self,
        command: &str,
        args: Option<&[String]>,
        timeout: Option<Duration>,
        os_env_vars: Option<&HashMap<String, String>>,
        use_session_env_vars: bool,
        log_banner_message: Option<&str>,
    ) -> Result<crate::subprocess::SubprocessResult, SessionError> {
        if self.state() != SessionState::Ready {
            return Err(SessionError::InvalidState {
                expected: vec![SessionState::Ready],
                current: self.state(),
            });
        }
        if command.is_empty() || command.trim().is_empty() {
            return Err(SessionError::Runtime(
                "command must be a non-empty string".into(),
            ));
        }
        if let Some(t) = timeout {
            if t.is_zero() {
                return Err(SessionError::Runtime("timeout must be positive".into()));
            }
        }

        if let Some(msg) = log_banner_message {
            log_section_banner(&self.session_id, msg);
        }

        self.action.reset();
        self.state = StoredState::Running;
        self.notify_callback();

        let env_vars = if use_session_env_vars {
            self.evaluate_env_vars(os_env_vars)
        } else {
            let mut result: HashMap<String, Option<String>> = self
                .process_env
                .iter()
                .map(|(k, v)| (k.clone(), Some(v.clone())))
                .collect();
            if let Some(extra) = os_env_vars {
                for (k, v) in extra {
                    result.insert(k.clone(), Some(v.clone()));
                }
            }
            result
        };

        let mut cmd_args = vec![command.to_string()];
        if let Some(a) = args {
            cmd_args.extend(a.iter().cloned());
        }

        // Route through the persistent helper process when cross-user helper is active.
        if self.cross_user.helper.is_some() {
            return self
                .run_subprocess_via_helper(&cmd_args, env_vars, timeout)
                .await;
        }

        let cancel_token = self.new_action_cancel_token();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None);
        self.cancel.set_action(cancel_token.clone(), cancel_tx);
        // A bare subprocess has no cancelation field: it is a TERMINATE
        // action. Record it as the task and environment paths do.
        let cancel_method = crate::runner::CancelMethod::Terminate;
        self.cancel.set_cancel_method(Some(cancel_method.clone()));

        let config = crate::subprocess::SubprocessConfig {
            args: cmd_args,
            env_vars,
            working_dir: Some(self.working_directory.clone()),
            timeout,
            user: self.cross_user.user.clone(),
            cancel_method,
            cancel_request_rx: Some(cancel_rx),
            debug_collect_stdout: self.debug_collect_stdout,
        };
        let mut filter = crate::action_filter::ActionFilter::new(
            &self.session_id,
            self.echo_openjd_directives,
            false,
        );
        let subprocess_identifier = format!(
            "{}:subprocess:{}",
            self.session_id,
            uuid::Uuid::new_v4().simple()
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sid = self.session_id.clone();
        // See the note in the onEnter path about Box::pin and the Windows
        // 1 MB thread-stack limit on release builds.
        let runner_fut = Box::pin(crate::subprocess::run_subprocess(
            config,
            &mut filter,
            &sid,
            tx,
            cancel_token,
        ));
        self.drive_action(runner_fut, &mut rx, &subprocess_identifier)
            .await
    }

    /// Execute a subprocess via the persistent cross-user helper process.
    ///
    /// Instead of spawning `sudo` (POSIX) or `CreateProcessAsUserW` (Windows)
    /// per action, sends a run command over the helper's stdin and reads
    /// streamed responses from its stdout.
    async fn run_subprocess_via_helper(
        &mut self,
        args: &[String],
        env_vars: std::collections::HashMap<String, Option<String>>,
        _timeout: Option<Duration>,
    ) -> Result<crate::subprocess::SubprocessResult, SessionError> {
        // Register per-action cancel state even though the helper protocol —
        // not the token — carries the cancel to the subprocess: the token's
        // presence is what tells a `SessionCancelHandle` that an action is
        // in flight, so `cancel()` proceeds to write the helper pipe command
        // (and returns true) instead of reporting "nothing running".
        //
        // The watch receiver goes into the SubprocessConfig: run_via_helper
        // classifies the exit as Canceled only when the cancel-request
        // channel has fired (rx.has_changed()), so without it a canceled
        // helper subprocess would be misreported as Failed.
        let cancel_token = self.new_action_cancel_token();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None);
        let run_gate = self.cancel.set_action(cancel_token.clone(), cancel_tx);
        // A bare subprocess is a TERMINATE action. Recording it makes a
        // `cancel_action` / `SessionCancelHandle` cancel send the helper
        // TERMINATE, as the same-user path kills at once.
        let cancel_method = crate::runner::CancelMethod::Terminate;
        self.cancel.set_cancel_method(Some(cancel_method.clone()));

        let mut filter = crate::action_filter::ActionFilter::new(
            &self.session_id,
            self.echo_openjd_directives,
            false,
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let subprocess_identifier = format!(
            "{}:subprocess:{}",
            self.session_id,
            uuid::Uuid::new_v4().simple()
        );

        let config = crate::subprocess::SubprocessConfig {
            args: args.to_vec(),
            env_vars,
            working_dir: Some(self.working_directory.clone()),
            timeout: _timeout,
            user: self.cross_user.user.clone(),
            cancel_method,
            cancel_request_rx: Some(cancel_rx),
            debug_collect_stdout: self.debug_collect_stdout,
        };

        let helper = self
            .cross_user
            .helper
            .as_mut()
            .expect("caller checked helper.is_some()");
        let result = run_via_helper(
            helper,
            &config,
            &mut filter,
            &self.session_id,
            tx,
            Some(&run_gate),
            &cancel_token,
        )
        .await;

        // Process any remaining messages.
        while let Ok(msg) = rx.try_recv() {
            self.apply_message(msg, &subprocess_identifier);
        }

        // A helper-run failure must not leave the session wedged in Running
        // with no terminal ActionStatus — same contract as drive_action's
        // error branch.
        let r = result.map_err(|e| self.fail_action_setup(e))?;

        // Same mark_failed conversion as drive_action: a cancel requested
        // with mark_action_failed=true (e.g. via SessionCancelHandle) must
        // report the canceled action as Failed, not Canceled.
        let final_state = if self.cancel.lock().mark_failed && r.state == ActionState::Canceled {
            ActionState::Failed
        } else {
            r.state
        };

        self.action.state = Some(final_state);
        self.action.ended_at = Some(std::time::SystemTime::now());
        self.action.exit_code = r.exit_code;
        self.cancel.reset();
        self.settle_after_action(final_state);
        self.notify_callback();
        Ok(crate::subprocess::SubprocessResult {
            state: final_state,
            ..r
        })
    }

    // --- Internal helpers ---

    /// Run an action future while concurrently processing messages from the channel
    /// in real-time. This ensures callbacks fire as stdout lines are parsed, not
    /// after the action completes.
    async fn drive_action<F>(
        &mut self,
        action_fut: F,
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<ActionMessage>,
        identifier: &str,
    ) -> Result<crate::subprocess::SubprocessResult, SessionError>
    where
        F: std::future::Future<Output = Result<crate::subprocess::SubprocessResult, SessionError>>,
    {
        tokio::pin!(action_fut);
        let mut result = None;

        loop {
            tokio::select! {
                biased;
                msg = rx.recv(), if result.is_none() => {
                    // Channel returns None when closed; runner will finish soon.
                    if let Some(msg) = msg { self.apply_message(msg, identifier) }
                }
                r = &mut action_fut, if result.is_none() => {
                    result = Some(r);
                }
                else => break,
            }
            if result.is_some() {
                // Drain any remaining messages after the runner completes
                while let Ok(msg) = rx.try_recv() {
                    self.apply_message(msg, identifier);
                }
                break;
            }
        }

        let r = match result.expect("loop guarantees result is Some") {
            Ok(r) => r,
            Err(e) => {
                // The subprocess failed to start or the runner encountered an error.
                // Update session state so callers see Failed instead of stuck Running,
                // record the reason on the action status, and log it — otherwise the
                // failure is invisible to log-followers and status pollers alike.
                session_log!(
                    error,
                    &self.session_id,
                    LogContent::EXCEPTION_INFO,
                    "Action failed to run: {e}"
                );
                self.action.state = Some(ActionState::Failed);
                self.action.fail_message = Some(e.to_string());
                self.action.ended_at = Some(std::time::SystemTime::now());
                self.action.exit_code = None;
                self.cancel.reset();
                self.settle_after_action(ActionState::Failed);

                if let Some(cb) = &self.callback {
                    if let Some(status) = self.action_status() {
                        cb(&self.session_id, &status);
                    }
                }

                return Err(e);
            }
        };

        // If the action was canceled but mark_action_failed is set,
        // report it as Failed instead of Canceled (matches Python behavior)
        let final_state = if self.cancel.lock().mark_failed && r.state == ActionState::Canceled {
            ActionState::Failed
        } else {
            r.state
        };

        self.action.state = Some(final_state);
        self.action.ended_at = Some(std::time::SystemTime::now());
        self.action.exit_code = r.exit_code;
        self.cancel.reset();
        self.settle_after_action(final_state);

        if let Some(cb) = &self.callback {
            if let Some(status) = self.action_status() {
                cb(&self.session_id, &status);
            }
        }

        Ok(crate::subprocess::SubprocessResult {
            state: final_state,
            exit_code: r.exit_code,
            stdout: r.stdout,
        })
    }

    /// Apply a single ActionMessage to session state.
    fn apply_message(&mut self, msg: ActionMessage, identifier: &str) {
        match msg {
            ActionMessage::Progress(v) => {
                self.action.progress = Some(v);
            }
            ActionMessage::Status(s) => {
                self.action.status_message = Some(s);
            }
            ActionMessage::Fail(s) => {
                self.action.fail_message = Some(s);
            }
            ActionMessage::SetEnv { name, value } => {
                let key = normalize_env_key(&name);
                self.env_vars.insert(key.clone(), value.clone());
                if let Some(changes) = self.created_env_vars.get_mut(identifier) {
                    changes.insert(key, Some(value));
                }
            }
            ActionMessage::UnsetEnv { name } => {
                let key = normalize_env_key(&name);
                self.env_vars.remove(&key);
                if let Some(changes) = self.created_env_vars.get_mut(identifier) {
                    changes.insert(key, None);
                }
            }
            ActionMessage::RedactedEnv { name, value } => {
                if self.redactions_enabled() {
                    let key = normalize_env_key(&name);
                    self.env_vars.insert(key.clone(), value.clone());
                    if let Some(changes) = self.created_env_vars.get_mut(identifier) {
                        changes.insert(key, Some(value.clone()));
                    }
                }
                self.redacted_values.insert(value);
            }
            ActionMessage::CancelMarkFailed { fail_message } => {
                self.action.fail_message = Some(fail_message);
                let _ = self.cancel_action(None, true);
            }
        }
        if let Some(cb) = &self.callback {
            if let Some(status) = self.action_status() {
                cb(&self.session_id, &status);
            }
        }
    }

    /// Materialize path mapping rules to a JSON file and set symbol table entries.
    fn materialize_path_mapping(&self, symtab: &mut SymbolTable) -> Result<(), SessionError> {
        let has_rules = !self.path_mapper.is_empty();
        let rules_json = if has_rules {
            // In precedence order, so a reader that applies the first
            // matching rule gets the same result as the session.
            let rules: Vec<serde_json::Value> = self
                .path_mapper
                .rules_by_precedence()
                .map(|rule| {
                    serde_json::json!({
                        "source_path_format": match rule.source_path_format {
                            openjd_expr::path_mapping::PathFormat::Posix => "POSIX",
                            openjd_expr::path_mapping::PathFormat::Windows => "WINDOWS",
                            openjd_expr::path_mapping::PathFormat::Uri => "URI",
                        },
                        "source_path": &rule.source_path,
                        "destination_path": &rule.destination_path,
                    })
                })
                .collect();
            serde_json::json!({"version": "pathmapping-1.0", "path_mapping_rules": rules})
                .to_string()
        } else {
            serde_json::json!({}).to_string()
        };

        symtab
            .set(
                "Session.HasPathMappingRules",
                openjd_expr::ExprValue::Bool(has_rules),
            )
            .map_err(|e| {
                SessionError::Runtime(format!("Failed to set HasPathMappingRules: {e}"))
            })?;

        let filename = self.working_directory.join(format!(
            "pathmapping_{}.json",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&filename, &rules_json).map_err(|e| SessionError::WorkingDirectory {
            path: filename.clone(),
            source: e,
        })?;

        symtab
            .set(
                "Session.PathMappingRulesFile",
                openjd_expr::ExprValue::new_path(
                    filename.to_string_lossy().to_string(),
                    openjd_expr::path_mapping::PathFormat::host(),
                ),
            )
            .map_err(|e| {
                SessionError::Runtime(format!("Failed to set PathMappingRulesFile: {e}"))
            })?;

        Ok(())
    }

    /// Evaluate the cumulative env vars from process_env + extra + per-environment changes.
    /// Mirrors Python `_evaluate_current_session_env_vars`.
    pub fn evaluate_env_vars(
        &self,
        extra: Option<&HashMap<String, String>>,
    ) -> HashMap<String, Option<String>> {
        let mut result: HashMap<String, Option<String>> = self
            .process_env
            .iter()
            .map(|(k, v)| (normalize_env_key(k), Some(v.clone())))
            .collect();
        // Per spec: expose the session working directory as an environment variable
        // so nested subprocesses can access it without template variable syntax.
        result.insert(
            "OPENJD_SESSION_WORKING_DIR".to_string(),
            Some(self.working_directory.to_string_lossy().into_owned()),
        );
        if let Some(extra) = extra {
            for (k, v) in extra {
                result.insert(normalize_env_key(k), Some(v.clone()));
            }
        }
        for id in &self.environments_entered {
            if let Some(changes) = self.created_env_vars.get(id) {
                for (name, value) in changes {
                    result.insert(name.clone(), value.clone());
                }
            }
        }
        result
    }

    /// Compute the live session-defined env vars — only variables from
    /// environments that are still on the `environments_entered` stack.
    ///
    /// Unlike `evaluate_env_vars`, this excludes `process_env` (host-inherited)
    /// and `extra` (caller-supplied overrides), producing only the session's own
    /// `openjd_env` exports and declarative `variables:` maps. This is the
    /// correct input for `WrappedAction.Environment` per RFC 0008.
    fn live_session_env_vars(&self) -> HashMap<String, String> {
        let mut result = HashMap::new();
        for id in &self.environments_entered {
            if let Some(changes) = self.created_env_vars.get(id) {
                for (name, value) in changes {
                    match value {
                        Some(v) => {
                            result.insert(name.clone(), v.clone());
                        }
                        None => {
                            result.remove(name);
                        }
                    }
                }
            }
        }
        result
    }

    /// Get the job parameter values.
    pub fn job_parameter_values(&self) -> &JobParameterValues {
        &self.job_parameter_values
    }

    /// Build a SymbolTable for running actions, mirroring Python's Session._symbol_table().
    /// Populates job parameters (Param.* and RawParam.*), task parameters (Task.Param.* and Task.RawParam.*),
    /// and Session.WorkingDirectory.
    ///
    /// If `base` is provided, clones it as the starting point (it already contains RawParam.*,
    /// Param.* for parameters other than `PATH` and `LIST[PATH]`, Job.Name, Step.Name, and let
    /// bindings), sets Param.* for the `PATH` and `LIST[PATH]` job parameters, path-mapped, from
    /// self.job_parameter_values, and layers Session.WorkingDirectory and Task.* on top.
    /// If `base` is None, builds from scratch using self.job_parameter_values.
    /// `specs/sessions/public-api.md` lists the errors.
    pub fn build_symbol_table(
        &self,
        task_parameter_values: Option<&openjd_model::types::TaskParameterSet>,
        base: Option<&openjd_expr::SerializedSymbolTable>,
    ) -> Result<SymbolTable, SessionError> {
        use openjd_model::types::TaskParameterType;

        let host_path_format = openjd_expr::path_mapping::PathFormat::host();
        // Parameters are seeded in byte-wise name order, so that when
        // several values are invalid the error names the same one every
        // time.
        let mut job_params: Vec<_> = self.job_parameter_values.iter().collect();
        job_params.sort_unstable_by(|a, b| a.0.cmp(b.0));
        let mut symtab = if let Some(base) = base {
            // Deserialize with host path format — this is the template→session boundary.
            // Path values stored as Posix in template scope get normalized to host format.
            let mut s = base
                .to_symtab(openjd_expr::path_mapping::PathFormat::host())
                .map_err(|e| {
                    SessionError::Runtime(format!("Failed to deserialize resolved_symtab: {e}"))
                })?;
            // Re-apply path mapping to Param.* PATH values from the base symtab.
            // The base (resolved_symtab from create_job) has unmapped paths; the session
            // knows the worker's path mapping rules.
            for &(name, param) in &job_params {
                use openjd_model::types::JobParameterType;
                match param.param_type {
                    JobParameterType::Path => {
                        let key = format!("Param.{name}");
                        let raw = Self::path_param_text(&param.value, &key)?;
                        let mapped = self.apply_path_mapping_to_string(&key, raw)?;
                        s.set(
                            &key,
                            openjd_expr::ExprValue::new_path(
                                mapped,
                                openjd_expr::path_mapping::PathFormat::host(),
                            ),
                        )
                        .map_err(|e| SessionError::Runtime(format!("Failed to set {key}: {e}")))?;
                    }
                    JobParameterType::ListPath => {
                        let key = format!("Param.{name}");
                        let mapped = self.map_list_path_param(&key, &param.value)?;
                        s.set(&key, mapped).map_err(|e| {
                            SessionError::Runtime(format!("Failed to set {key}: {e}"))
                        })?;
                    }
                    _ => {}
                }
            }
            s
        } else {
            let mut s = SymbolTable::new();
            for &(name, param) in &job_params {
                use openjd_model::types::JobParameterType;
                // RawParam.* — coerced to declared type so expressions like
                // {{ RawParam.N + 1 }} work correctly with typed arithmetic.
                let raw_key = format!("RawParam.{name}");
                let raw_value = match param.param_type {
                    JobParameterType::Path | JobParameterType::ListPath => param.value.clone(),
                    _ => Self::coerce_param_value(
                        &param.value,
                        &param.param_type.expr_type(),
                        host_path_format,
                        &raw_key,
                    )?,
                };
                s.set(&raw_key, raw_value)
                    .map_err(|e| SessionError::Runtime(format!("Failed to set {raw_key}: {e}")))?;
                let key = format!("Param.{name}");
                let mapped_value = match param.param_type {
                    JobParameterType::Path => {
                        let raw = Self::path_param_text(&param.value, &key)?;
                        let mapped = self.apply_path_mapping_to_string(&key, raw)?;
                        openjd_expr::ExprValue::new_path(
                            mapped,
                            openjd_expr::path_mapping::PathFormat::host(),
                        )
                    }
                    JobParameterType::ListPath => self.map_list_path_param(&key, &param.value)?,
                    _ => Self::coerce_param_value(
                        &param.value,
                        &param.param_type.expr_type(),
                        host_path_format,
                        &key,
                    )?,
                };
                s.set(&key, mapped_value)
                    .map_err(|e| SessionError::Runtime(format!("Failed to set {key}: {e}")))?;
            }
            s
        };

        symtab
            .set(
                "Session.WorkingDirectory",
                openjd_expr::ExprValue::new_path(
                    self.working_directory.to_string_lossy().to_string(),
                    host_path_format,
                ),
            )
            .map_err(|e| SessionError::Runtime(format!("Failed to set WorkingDirectory: {e}")))?;

        if let Some(task_params) = task_parameter_values {
            // Name order too, like the job parameters, rather than the
            // caller's insertion order.
            let mut task_params: Vec<_> = task_params.iter().collect();
            task_params.sort_unstable_by(|a, b| a.0.cmp(b.0));
            for (name, tv) in task_params {
                // Task.RawParam.* — coerced to the type template validation
                // gives it (`raw_expr_type`; for CHUNK[INT], `chunk_param_value`), so expressions like
                // {{ Task.RawParam.Frame + 1 }} work and a PATH's raw value is
                // the unmapped string, whether it arrives as a string or a
                // path.
                let raw_key = format!("Task.RawParam.{name}");
                let raw_value = match tv.param_type {
                    TaskParameterType::ChunkInt => Self::chunk_param_value(&tv.value, &raw_key)?,
                    _ => Self::coerce_param_value(
                        &tv.value,
                        &tv.param_type.raw_expr_type(),
                        host_path_format,
                        &raw_key,
                    )?,
                };
                symtab
                    .set(&raw_key, raw_value)
                    .map_err(|e| SessionError::Runtime(format!("Failed to set {raw_key}: {e}")))?;

                // Task.Param.* — typed value with path mapping applied for PATH types
                let key = format!("Task.Param.{name}");
                let param_value = match tv.param_type {
                    TaskParameterType::Path => {
                        let s = Self::path_param_text(&tv.value, &key)?;
                        let mapped = self.apply_path_mapping_to_string(&key, s)?;
                        openjd_expr::ExprValue::new_path(
                            mapped,
                            openjd_expr::path_mapping::PathFormat::host(),
                        )
                    }
                    TaskParameterType::ChunkInt => Self::chunk_param_value(&tv.value, &key)?,
                    _ => Self::coerce_param_value(
                        &tv.value,
                        &tv.param_type.expr_type(),
                        host_path_format,
                        &key,
                    )?,
                };
                symtab
                    .set(&key, param_value)
                    .map_err(|e| SessionError::Runtime(format!("Failed to set {key}: {e}")))?;
            }
        }

        Ok(symtab)
    }

    /// The text of a PATH parameter's value, before path mapping.
    ///
    /// A PATH value arrives as a string or a path, and its text is mapped
    /// as given. Any other value fails, naming the parameter (see
    /// [`Session::non_path_value_error`]).
    fn path_param_text<'v>(
        value: &'v openjd_expr::ExprValue,
        param_key: &str,
    ) -> Result<&'v str, SessionError> {
        match value {
            openjd_expr::ExprValue::String(s) => Ok(s.as_str()),
            openjd_expr::ExprValue::Path { value, .. } => Ok(value.as_str()),
            other => Err(Self::non_path_value_error(
                other,
                &openjd_expr::ExprType::PATH,
                param_key,
            )),
        }
    }

    /// The error for a PATH or LIST[PATH] parameter value that path mapping
    /// cannot take. When `ExprValue::coerce` refuses the value for `target`,
    /// its error is the one returned. A value it accepts without producing
    /// text to map gets a message of the same form here: an unresolved
    /// value, or a ListList whose elements don't match its element type
    /// hint (which only direct construction of the variant gives).
    fn non_path_value_error(
        value: &openjd_expr::ExprValue,
        target: &openjd_expr::ExprType,
        param_key: &str,
    ) -> SessionError {
        let host = openjd_expr::path_mapping::PathFormat::host();
        match Self::coerce_param_value(value, target, host, param_key) {
            Err(e) => e,
            Ok(_) => SessionError::Runtime(format!(
                "Failed to coerce parameter '{param_key}': Cannot coerce {} to {target}",
                value.expr_type()
            )),
        }
    }

    /// Coerce a parameter value to its declared type using `ExprValue::coerce`.
    ///
    /// This ensures that string values arriving from the PyO3 boundary are
    /// properly typed in the symbol table so that expression evaluation
    /// (arithmetic, comparisons) works correctly on the Rust runtime.
    fn coerce_param_value(
        value: &openjd_expr::ExprValue,
        target_type: &openjd_expr::ExprType,
        path_format: openjd_expr::path_mapping::PathFormat,
        param_key: &str,
    ) -> Result<openjd_expr::ExprValue, SessionError> {
        value.clone().coerce(target_type, path_format).map_err(|e| {
            SessionError::Runtime(format!("Failed to coerce parameter '{param_key}': {e}"))
        })
    }

    /// The value of a CHUNK[INT] task parameter as a `range_expr`, its
    /// `TaskParameterType::expr_type`. A `range_expr` value is kept as given,
    /// with its display form. A string, as a chunk crosses the language
    /// boundary, is parsed and written in canonical form, except that a
    /// string written `<N>-<M>` (white space around it aside), the form of a
    /// `CONTIGUOUS` chunk, is marked contiguous
    /// ([`RangeExpr::with_contiguous`](openjd_expr::RangeExpr::with_contiguous))
    /// and keeps that form: `"5-6"` is written `5-6`, and `"5,6"` and
    /// `"5-6:1"` are written `5,6`. Any other value fails, naming the
    /// parameter.
    fn chunk_param_value(
        value: &openjd_expr::ExprValue,
        param_key: &str,
    ) -> Result<openjd_expr::ExprValue, SessionError> {
        use openjd_expr::ExprValue;
        let ExprValue::String(text) = value else {
            return Self::coerce_param_value(
                value,
                &openjd_expr::ExprType::RANGE_EXPR,
                openjd_expr::path_mapping::PathFormat::host(),
                param_key,
            );
        };
        let r: openjd_expr::RangeExpr = text.parse().map_err(|e| {
            SessionError::Runtime(format!("Failed to coerce parameter '{param_key}': {e}"))
        })?;
        let contiguous = r.clone().with_contiguous(true);
        Ok(ExprValue::RangeExpr(
            if contiguous.to_string() == text.trim() {
                contiguous
            } else {
                r
            },
        ))
    }

    /// Apply path mapping rules to the value of parameter `key`, returning
    /// the mapped result.
    ///
    /// A path longer than [`MAX_PATH_LEN`](openjd_expr::path_mapping::MAX_PATH_LEN)
    /// is an error, as it is for `apply_path_mapping`.
    fn apply_path_mapping_to_string(&self, key: &str, path: &str) -> Result<String, SessionError> {
        let max = openjd_expr::path_mapping::MAX_PATH_LEN;
        if path.len() > max {
            return Err(SessionError::Runtime(format!(
                "Failed to apply path mapping to {key}: the path is {} bytes long, more than \
                 the limit of {max} bytes",
                path.len()
            )));
        }
        Ok(self.path_mapper.map(path))
    }

    /// Map the value of the LIST[PATH] job parameter `key`. A list of
    /// strings becomes a list of host-format paths; a Path or ListPath
    /// value is mapped in place. Any other value is coerced to `list[path]`
    /// and mapped, which takes an empty list of any element type; a coerce
    /// error, an unresolved value, or a ListList whose elements don't match
    /// its element type hint fails, naming the parameter (see
    /// [`Session::non_path_value_error`]). Both
    /// branches of [`build_symbol_table`](Session::build_symbol_table) use
    /// this, so a value maps the same way with or without a base symbol
    /// table.
    fn map_list_path_param(
        &self,
        key: &str,
        value: &openjd_expr::ExprValue,
    ) -> Result<openjd_expr::ExprValue, SessionError> {
        use openjd_expr::ExprValue;
        let elements = match value {
            ExprValue::ListString(elements, _) => elements,
            ExprValue::ListPath(..) | ExprValue::Path { .. } => {
                return self.apply_path_mapping_to_value(key, value);
            }
            other => {
                // Any other list that `ExprValue::coerce` takes to
                // `list[path]` (an empty list of any element type, as the
                // Python bindings give for `[]`) is mapped like a ListPath.
                // Coerce returns a value whose type already satisfies the
                // target as it is, so a ListList (of paths, say) is rebuilt
                // as a typed list first.
                let target = openjd_expr::ExprType::list(openjd_expr::ExprType::PATH)
                    .map_err(|e| SessionError::Runtime(e.message()))?;
                let host = openjd_expr::path_mapping::PathFormat::host();
                let coerced = match Self::coerce_param_value(other, &target, host, key)? {
                    ExprValue::ListList(elements, _, _) => {
                        ExprValue::make_list(elements, openjd_expr::ExprType::PATH).map_err(
                            |e| {
                                SessionError::Runtime(format!(
                                    "Failed to coerce parameter '{key}': {}",
                                    e.message()
                                ))
                            },
                        )?
                    }
                    v => v,
                };
                if matches!(coerced, ExprValue::ListString(..) | ExprValue::ListPath(..)) {
                    return self.map_list_path_param(key, &coerced);
                }
                return Err(Self::non_path_value_error(other, &target, key));
            }
        };
        let mapped = elements
            .iter()
            .map(|s| {
                let m = self.apply_path_mapping_to_string(key, s)?;
                Ok(openjd_expr::ExprValue::new_path(
                    m,
                    openjd_expr::path_mapping::PathFormat::host(),
                ))
            })
            .collect::<Result<Vec<_>, SessionError>>()?;
        openjd_expr::ExprValue::make_list(mapped, openjd_expr::ExprType::PATH)
            .map_err(|e| SessionError::Runtime(format!("Failed to set {key}: {e}")))
    }

    /// Apply path mapping rules to the value of parameter `key` if it is a
    /// Path or ListPath value. The result is in the host's path format, as
    /// every other `Param.*` path value is, whether or not a rule applied.
    fn apply_path_mapping_to_value(
        &self,
        key: &str,
        value: &openjd_expr::ExprValue,
    ) -> Result<openjd_expr::ExprValue, SessionError> {
        let host = openjd_expr::path_mapping::PathFormat::host();
        Ok(match value {
            openjd_expr::ExprValue::Path {
                value: path_str, ..
            } => openjd_expr::ExprValue::new_path(
                self.apply_path_mapping_to_string(key, path_str)?,
                host,
            ),
            openjd_expr::ExprValue::ListPath(elements, _, _) => {
                let mapped = elements
                    .iter()
                    .map(|s| {
                        Ok(openjd_expr::ExprValue::new_path(
                            self.apply_path_mapping_to_string(key, s)?,
                            host,
                        ))
                    })
                    .collect::<Result<Vec<_>, SessionError>>()?;
                openjd_expr::ExprValue::make_list(mapped, openjd_expr::ExprType::PATH).unwrap()
            }
            _ => value.clone(),
        })
    }

    // ────────────────────────────────────────────────────────────────
    // RFC 0008: wrap-hook routing
    // ────────────────────────────────────────────────────────────────

    /// Build the scope a wrapped action would have resolved against had it
    /// run unwrapped: `base` (the inner entity's own symbol table) plus its
    /// embedded files and script-level `let` bindings, in the same order
    /// the runners use (allocate file paths → evaluate lets → write file
    /// contents, so `data` expressions can reference let-bound values).
    ///
    /// `WrappedAction.*` values are resolved against this table so that
    /// names defined by the WRAPPING environment (its `Param.*`, its lets)
    /// can never leak into the wrapped action's resolved command/args —
    /// and, symmetrically, the inner entity's lets never apply to the
    /// hook's own resolution scope.
    fn build_wrapped_inner_scope(
        &self,
        scope: EmbeddedFilesScope,
        let_bindings: Option<&[String]>,
        embedded_files: Option<&[openjd_model::job::EmbeddedFile]>,
        base: &SymbolTable,
        lib: Option<&FunctionLibrary>,
    ) -> Result<SymbolTable, SessionError> {
        let mut st = base.clone();
        let ef = if let Some(files) = embedded_files {
            let mut ef = self.new_embedded_files_materializer(scope);
            ef.allocate_file_paths(files, &mut st)?;
            Some(ef)
        } else {
            None
        };
        if let Some(bindings) = let_bindings {
            st = crate::let_bindings::evaluate_let_bindings(
                bindings,
                &st,
                lib,
                openjd_expr::PathFormat::host(),
                self.limits.max_eval_memory_bytes,
                self.limits.max_eval_operations,
            )
            .map_err(|e| SessionError::FormatString {
                context: "let bindings".into(),
                reason: e.to_string(),
            })?;
        }
        if let Some(ef) = ef {
            ef.write_file_contents(&st, lib)?;
        }
        Ok(st)
    }

    /// Return the innermost currently-active environment that defines *any*
    /// wrap hook, if one exists.
    ///
    /// The model-level validator rejects templates with two or more wrap
    /// layers in a single session, so this is effectively "the wrap env"
    /// at runtime. The innermost-wins traversal defends against templates
    /// that slipped past validation (e.g. if a future extension ever
    /// permits nested composition) by picking the behavior closest to
    /// the task and keeping the dispatch deterministic.
    fn active_wrap_env(&self) -> Option<&Environment> {
        for id in self.environments_entered.iter().rev() {
            if let Some(env) = self.environments.get(id) {
                if env_has_any_wrap_hook(env) {
                    return Some(env);
                }
            }
        }
        None
    }

    /// Return the active wrap environment *excluding* the environment
    /// currently entering or exiting (referenced by `self_id`). This is
    /// what `onWrapEnvEnter` / `onWrapEnvExit` dispatch needs: an environment's
    /// own lifecycle actions are never wrapped by its own wrap hooks.
    fn wrap_env_excluding(&self, self_id: &str) -> Option<&Environment> {
        for id in self.environments_entered.iter().rev() {
            if id == self_id {
                continue;
            }
            if let Some(env) = self.environments.get(id) {
                if env_has_any_wrap_hook(env) {
                    return Some(env);
                }
            }
        }
        None
    }

    /// Like `wrap_env_excluding` but returns the identifier instead of a
    /// reference to the environment, avoiding borrow conflicts when `&mut self`
    /// is needed after the lookup.
    fn wrap_env_id_excluding(&self, self_id: &str) -> Option<&EnvironmentIdentifier> {
        for id in self.environments_entered.iter().rev() {
            if id == self_id {
                continue;
            }
            if let Some(env) = self.environments.get(id) {
                if env_has_any_wrap_hook(env) {
                    return Some(id);
                }
            }
        }
        None
    }

    /// Return the `EnvironmentIdentifier` of the active wrap environment, if
    /// one exists. Like `active_wrap_env` but returns the id rather than a
    /// reference, avoiding borrow conflicts when mutation is needed.
    fn active_wrap_env_id(&self) -> Option<&EnvironmentIdentifier> {
        for id in self.environments_entered.iter().rev() {
            if let Some(env) = self.environments.get(id) {
                if env_has_any_wrap_hook(env) {
                    return Some(id);
                }
            }
        }
        None
    }

    /// Ensure the wrap environment's embedded file paths are allocated and
    /// registered in `symtab`. On the first call for a given wrap env
    /// (cache miss), allocates paths and creates the cache entry. On
    /// subsequent calls (cache hit), re-registers the previously allocated
    /// paths without allocating new ones.
    ///
    /// No-op when `files` is `None` or empty.
    fn ensure_wrap_env_files(
        &mut self,
        wrap_env_id: &EnvironmentIdentifier,
        files: Option<&[openjd_model::job::EmbeddedFile]>,
        symtab: &mut SymbolTable,
    ) -> Result<(), SessionError> {
        let files = match files {
            Some(f) if !f.is_empty() => f,
            _ => return Ok(()),
        };
        if let Some(cached) = self.wrap_env_file_records.get(wrap_env_id) {
            // Cache hit: re-register paths without allocating.
            cached.register_file_paths(symtab)?;
        } else {
            // Cache miss: allocate paths and insert into cache.
            let mut ef = self.new_embedded_files_materializer(EmbeddedFilesScope::Env);
            ef.allocate_file_paths(files, symtab)?;
            self.wrap_env_file_records.insert(wrap_env_id.clone(), ef);
        }
        Ok(())
    }

    /// Write the cached wrap environment's embedded file contents into the
    /// symtab's resolved scope. No-op if no cache entry exists for the id.
    fn write_wrap_env_file_contents(
        &self,
        wrap_env_id: &EnvironmentIdentifier,
        symtab: &SymbolTable,
        lib: Option<&FunctionLibrary>,
    ) -> Result<(), SessionError> {
        if let Some(cached) = self.wrap_env_file_records.get(wrap_env_id) {
            cached.write_file_contents(symtab, lib)?;
        }
        Ok(())
    }
}

/// Returns true iff the environment defines any of the three wrap hooks
/// from RFC 0008. The model-level validator enforces that this is either
/// zero or one environment per session; this check gates runtime dispatch.
fn env_has_any_wrap_hook(env: &Environment) -> bool {
    env.script
        .as_ref()
        .map(|s| s.actions.has_any_wrap_hook())
        .unwrap_or(false)
}

/// The wrapper-owned data needed after wrap dispatch releases its borrow of
/// the Session environment stack. Deliberately excludes embedded files and
/// other potentially large Environment fields.
struct WrapEnvironmentScope {
    name: String,
    resolved_symtab: Option<openjd_expr::SerializedSymbolTable>,
    let_bindings: Option<Vec<String>>,
}

impl From<&Environment> for WrapEnvironmentScope {
    fn from(env: &Environment) -> Self {
        Self {
            name: env.name.clone(),
            resolved_symtab: env.resolved_symtab.clone(),
            let_bindings: env
                .script
                .as_ref()
                .and_then(|script| script.let_bindings.clone()),
        }
    }
}

/// The wrap-hook context variable available in addition to
/// `WrappedAction.*` (RFC 0008).
pub(crate) enum WrappedContext<'a> {
    /// Within `onWrapEnvEnter` / `onWrapEnvExit`: sets `WrappedEnv.Name`.
    Env(&'a str),
    /// Within `onWrapTaskRun`: sets `WrappedStep.Name`.
    Step(&'a str),
}

/// Build the wrap hook's resolution scope on `action_symtab` and resolve
/// the wrapped action's command/args/timeout/cancelation, overlaying the
/// RFC 0008 `WrappedAction.*` (plus the companion `WrappedEnv`/`WrappedStep`
/// variable) onto the hook's table.
///
/// Two distinct scopes are in play and MUST NOT be conflated:
///
/// - **Inner scope** (`inner_symtab`) — the scope the WRAPPED action would
///   have resolved against had it run unwrapped (the inner entity's own
///   symbols, including its `let` bindings where the caller evaluates
///   them). `WrappedAction.Command`/`Args`/`Timeout`/`Cancelation.*` are
///   resolved against this table, so a wrapper-defined name can never
///   leak into the wrapped action's resolved values.
/// - **Hook scope** (`action_symtab`, mutated in place) — the wrap
///   environment's own scope: its frozen `resolved_symtab` (its `Param.*`)
///   and its script-level `let` bindings (Template Schemas §4.2: an
///   environment script's `let` names "are available in actions" — the
///   wrap hooks are actions of the wrap environment's script), plus the
///   `WrappedAction.*` overlay. The hook action resolves against this
///   table only; the inner entity's `let` bindings are NOT applied to it.
///
/// This is the single implementation shared by the three wrap-hook call
/// sites (`onWrapEnvEnter`, `onWrapTaskRun`, `onWrapEnvExit`), guaranteeing
/// the hooks see identical `WrappedAction.*` semantics as the RFC requires.
/// `phase` names the wrapped lifecycle action for error messages
/// ("onEnter", "onExit", or "task").
///
/// `session_env_vars` MUST be the session's **live** session-defined variables
/// — only `openjd_env` exports and declarative `variables:` maps from
/// environments that are still on the `environments_entered` stack.
/// Host-inherited variables and exited environments' variables are
/// intentionally excluded per RFC 0008. Use `live_session_env_vars()`
/// rather than the cumulative `self.env_vars`.
#[allow(clippy::too_many_arguments)]
fn seed_wrapped_action_symbols(
    action_symtab: &mut SymbolTable,
    wrap_env: &WrapEnvironmentScope,
    inner_symtab: &SymbolTable,
    wrapped_action: &openjd_model::job::Action,
    context: WrappedContext<'_>,
    session_env_vars: &HashMap<String, String>,
    lib: Option<&FunctionLibrary>,
    limits: &crate::limits::SessionLimits,
    phase: &str,
) -> Result<(), SessionError> {
    // Layer the wrap env's frozen symtab on top of the hook's table so the
    // wrap action can reference symbols only it knows about (its own
    // `Param.*`). A deserialize failure is logged and skipped rather than
    // failing the action — resolution will surface later only if a missing
    // symbol is actually referenced.
    if let Some(ser) = wrap_env.resolved_symtab.as_ref() {
        match ser.to_symtab(openjd_expr::path_mapping::PathFormat::host()) {
            Ok(st) => action_symtab.merge_from(&st),
            Err(e) => {
                log::warn!(
                    target: "openjd.sessions",
                    "wrap env resolved_symtab deserialize failed: {e}; \
                     WrappedAction.* continues without it"
                );
            }
        }
    }

    // The wrap env's own script-level `let` bindings are part of the scope
    // its hooks resolve against. They are evaluated here — against the wrap
    // env's frozen symtab merged above — rather than carried from enter
    // time, because the session does not persist per-environment evaluated
    // let scopes. The bindings only reference environment-scope symbols
    // (Param.*, Session.*), so re-evaluation is deterministic.
    if let Some(bindings) = wrap_env.let_bindings.as_deref() {
        let with_lets = crate::let_bindings::evaluate_let_bindings(
            bindings,
            action_symtab,
            lib,
            openjd_expr::PathFormat::host(),
            limits.max_eval_memory_bytes,
            limits.max_eval_operations,
        )
        .map_err(|e| SessionError::FormatString {
            context: format!("wrap environment '{}' let bindings", wrap_env.name),
            reason: e.to_string(),
        })?;
        *action_symtab = with_lets;
    }

    // Resolve the wrapped action's command/args against the INNER scope.
    // These seed WrappedAction.Command/Args.
    let resolved_cmd =
        crate::runner::resolve_action_args(wrapped_action, inner_symtab, lib, limits).map_err(
            |e| SessionError::FormatString {
                context: format!("wrapped {phase} command"),
                reason: e.to_string(),
            },
        )?;
    let (cmd, args) = match resolved_cmd.split_first() {
        Some((head, tail)) => (head.clone(), tail.to_vec()),
        None => (String::new(), Vec::new()),
    };
    let wrapped_env: Vec<String> = session_env_vars
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    // WrappedAction.Timeout carries the ORIGINAL wrapped action's timeout
    // (RFC 0008), not the wrap action's. `None` (null) means the wrapped
    // action specified no timeout — int? per the EXPR optional-data
    // semantics, so whole-field forwarding drops the field.
    let wrapped_timeout_secs: Option<i64> =
        crate::runner::resolve_action_timeout(wrapped_action, inner_symtab, lib, limits, None)
            .map_err(|e| SessionError::FormatString {
                context: format!("wrapped {phase} timeout"),
                reason: e.to_string(),
            })?
            .map(|d| d.as_secs() as i64);

    // WrappedAction.Cancelation.{Mode, NotifyPeriodInSeconds} carry the
    // wrapped action's cancelation config (RFC 0008). The mode is null
    // (`None` here) when no <Cancelation> is defined; the notify period
    // is null unless the mode is NOTIFY_THEN_TERMINATE.
    //
    // When the wrapped action requests NOTIFY_THEN_TERMINATE without an
    // explicit notifyPeriodInSeconds, the runtime supplies the schema
    // default for the action's position (Template Schemas §5.3.2:
    // 120 seconds for a task's onRun, 30 seconds otherwise). This mirrors
    // the value the runtime would have enforced if the action ran
    // unwrapped.
    // Resolution goes through the same helper the enforcement path uses
    // (`resolve_effective_cancelation`) — including a wrapped action whose
    // own mode is deferred (a format string) — so the value a wrap script
    // sees is always the value the runtime would enforce.
    let (wrapped_cancelation_mode, wrapped_cancelation_notify_period): (Option<&str>, Option<i64>) =
        match crate::runner::resolve_effective_cancelation(
            &wrapped_action.cancelation,
            inner_symtab,
            lib,
            limits,
        )? {
            crate::runner::EffectiveCancelation::Undeclared => (None, None),
            crate::runner::EffectiveCancelation::Terminate => (Some("TERMINATE"), None),
            crate::runner::EffectiveCancelation::NotifyThenTerminate {
                notify_period_seconds,
            } => {
                let default_period_secs: i64 = if phase == "task" { 120 } else { 30 };
                (
                    Some("NOTIFY_THEN_TERMINATE"),
                    Some(notify_period_seconds.unwrap_or(default_period_secs)),
                )
            }
        };

    overlay_wrapped_action_symbols(
        action_symtab,
        Some(context),
        &cmd,
        &args,
        &wrapped_env,
        wrapped_timeout_secs,
        wrapped_cancelation_mode,
        wrapped_cancelation_notify_period,
    )
}

/// Overlay the `WrappedAction.*` variables defined in RFC 0008 onto a
/// symbol table in place. Used by all three wrap hooks:
///
/// - `WrappedAction.Command` — the wrapped action's resolved command string.
/// - `WrappedAction.Args` — the wrapped action's resolved argument list.
/// - `WrappedAction.Environment` — `"KEY=value"` entries for every
///   session-defined variable captured so far: `openjd_env` exports and
///   entered environments' declarative `variables:` maps.
/// - `WrappedAction.Timeout` — the timeout in seconds of the wrapped
///   action, or `null` when the wrapped action specified no timeout.
/// - `WrappedAction.Cancelation.Mode` — `"TERMINATE"`,
///   `"NOTIFY_THEN_TERMINATE"`, or `null` when the wrapped action defines
///   no `<Cancelation>`.
/// - `WrappedAction.Cancelation.NotifyPeriodInSeconds` — the effective
///   grace period in seconds when the wrapped mode is
///   `NOTIFY_THEN_TERMINATE` (with schema defaults applied when the
///   wrapped action omits the field), or `null` otherwise.
///
/// `wrapped` selects the per-hook companion variable: `WrappedEnv.Name`
/// for env hooks, `WrappedStep.Name` for `onWrapTaskRun`. `None` is used
/// only by tests that exercise the `WrappedAction.*` portion in isolation.
///
/// Errors from `SymbolTable::set` are reported as `SessionError::Runtime`.
#[allow(clippy::too_many_arguments)]
fn overlay_wrapped_action_symbols(
    symtab: &mut SymbolTable,
    wrapped: Option<WrappedContext<'_>>,
    wrapped_command: &str,
    wrapped_args: &[String],
    wrapped_environment: &[String],
    wrapped_timeout_secs: Option<i64>,
    wrapped_cancelation_mode: Option<&str>,
    wrapped_cancelation_notify_period: Option<i64>,
) -> Result<(), SessionError> {
    match wrapped {
        Some(WrappedContext::Env(name)) => {
            set_string_symbol(symtab, "WrappedEnv.Name", name)?;
        }
        Some(WrappedContext::Step(name)) => {
            set_string_symbol(symtab, "WrappedStep.Name", name)?;
        }
        None => {}
    }
    set_string_symbol(symtab, "WrappedAction.Command", wrapped_command)?;
    set_string_list_symbol(symtab, "WrappedAction.Args", wrapped_args)?;
    set_string_list_symbol(symtab, "WrappedAction.Environment", wrapped_environment)?;
    set_optional_int_symbol(symtab, "WrappedAction.Timeout", wrapped_timeout_secs)?;
    set_optional_string_symbol(
        symtab,
        "WrappedAction.Cancelation.Mode",
        wrapped_cancelation_mode,
    )?;
    set_optional_int_symbol(
        symtab,
        "WrappedAction.Cancelation.NotifyPeriodInSeconds",
        wrapped_cancelation_notify_period,
    )?;
    Ok(())
}

fn set_string_symbol(
    symtab: &mut SymbolTable,
    name: &str,
    value: &str,
) -> Result<(), SessionError> {
    symtab
        .set(name, openjd_expr::ExprValue::String(value.into()))
        .map_err(|e| SessionError::Runtime(format!("Failed to set {name}: {e}")))
}

fn set_optional_string_symbol(
    symtab: &mut SymbolTable,
    name: &str,
    value: Option<&str>,
) -> Result<(), SessionError> {
    let expr = match value {
        Some(v) => openjd_expr::ExprValue::String(v.into()),
        None => openjd_expr::ExprValue::Null,
    };
    symtab
        .set(name, expr)
        .map_err(|e| SessionError::Runtime(format!("Failed to set {name}: {e}")))
}

fn set_string_list_symbol(
    symtab: &mut SymbolTable,
    name: &str,
    values: &[String],
) -> Result<(), SessionError> {
    let list: Vec<openjd_expr::ExprValue> = values
        .iter()
        .map(|s| openjd_expr::ExprValue::String(s.clone()))
        .collect();
    let value = openjd_expr::ExprValue::make_list(list, openjd_expr::ExprType::STRING)
        .map_err(|e| SessionError::Runtime(format!("make_list({name}): {e}")))?;
    symtab
        .set(name, value)
        .map_err(|e| SessionError::Runtime(format!("Failed to set {name}: {e}")))
}

/// Set a symbol with type `int?`: an integer when `Some`, `null` when
/// `None`. Used for `WrappedAction.Cancelation.NotifyPeriodInSeconds`,
/// where `null` is the RFC 0008 sentinel for "not applicable" (the mode
/// is `TERMINATE` or the wrapped action defined no `<Cancelation>`).
fn set_optional_int_symbol(
    symtab: &mut SymbolTable,
    name: &str,
    value: Option<i64>,
) -> Result<(), SessionError> {
    let expr = match value {
        Some(v) => openjd_expr::ExprValue::Int(v),
        None => openjd_expr::ExprValue::Null,
    };
    symtab
        .set(name, expr)
        .map_err(|e| SessionError::Runtime(format!("Failed to set {name}: {e}")))
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.cleanup_called {
            // `session_id` is an opaque correlation identifier, not a secret.
            // Including it in this warning is essential for diagnosing which
            // session leaked its working directory. See the module-level docs
            // for rationale.
            log::warn!(
                target: "openjd.sessions",
                "Session '{}' was dropped without calling cleanup(). \
                 Working directory may not have been cleaned up.",
                self.session_id
            );
            if !self.retain_working_dir {
                let _ = std::fs::remove_dir_all(&self.working_directory);
            }
        }
    }
}

#[cfg(test)]
mod wrap_actions_tests {
    //! Unit tests for the small pure helpers that back RFC 0008 wrap-hook
    //! dispatch. Behavioral end-to-end coverage lives in
    //! `tests/integration/test_wrap_actions.rs`.
    use super::*;
    use openjd_expr::ExprValue;
    use openjd_model::format_string::FormatString;
    use openjd_model::job::{Action, EnvironmentActions, EnvironmentScript};

    fn fs(s: &str) -> FormatString {
        FormatString::new(s).unwrap()
    }

    fn echo() -> Action {
        Action {
            command: fs("echo"),
            args: None,
            timeout: None,
            cancelation: None,
        }
    }

    fn env_with_actions(name: &str, actions: EnvironmentActions) -> Environment {
        Environment {
            name: name.to_string(),
            description: None,
            script: Some(EnvironmentScript {
                let_bindings: None,
                actions,
                embedded_files: None,
            }),
            variables: None,
            resolved_symtab: None,
        }
    }

    fn empty_actions() -> EnvironmentActions {
        EnvironmentActions {
            on_enter: None,
            on_wrap_env_enter: None,
            on_wrap_task_run: None,
            on_wrap_env_exit: None,
            on_exit: None,
        }
    }

    #[test]
    fn env_has_any_wrap_hook_returns_false_for_plain_env() {
        let env = env_with_actions(
            "Plain",
            EnvironmentActions {
                on_enter: Some(echo()),
                on_exit: Some(echo()),
                ..empty_actions()
            },
        );
        assert!(!env_has_any_wrap_hook(&env));
    }

    #[test]
    fn env_has_any_wrap_hook_returns_true_for_each_hook() {
        for actions in [
            EnvironmentActions {
                on_wrap_env_enter: Some(echo()),
                ..empty_actions()
            },
            EnvironmentActions {
                on_wrap_task_run: Some(echo()),
                ..empty_actions()
            },
            EnvironmentActions {
                on_wrap_env_exit: Some(echo()),
                ..empty_actions()
            },
        ] {
            let env = env_with_actions("Wrap", actions);
            assert!(env_has_any_wrap_hook(&env));
        }
    }

    #[test]
    fn env_has_any_wrap_hook_returns_false_when_script_missing() {
        let env = Environment {
            name: "NoScript".into(),
            description: None,
            script: None,
            variables: None,
            resolved_symtab: None,
        };
        assert!(!env_has_any_wrap_hook(&env));
    }

    #[test]
    fn overlay_sets_wrapped_action_symbols_for_task_hook() {
        let mut symtab = SymbolTable::default();
        overlay_wrapped_action_symbols(
            &mut symtab,
            Some(WrappedContext::Step("MyStep")),
            "echo",
            &["a".into(), "b c".into()],
            &["FOO=bar".into()],
            Some(42),
            Some("NOTIFY_THEN_TERMINATE"),
            Some(45),
        )
        .unwrap();

        assert_eq!(
            symtab.get_value("WrappedAction.Command"),
            Some(&ExprValue::String("echo".into()))
        );
        assert_eq!(
            symtab.get_value("WrappedAction.Timeout"),
            Some(&ExprValue::Int(42))
        );
        // WrappedStep.Name is set for task hooks; WrappedEnv.Name is not.
        assert_eq!(
            symtab.get_value("WrappedStep.Name"),
            Some(&ExprValue::String("MyStep".into()))
        );
        assert!(symtab.get_value("WrappedEnv.Name").is_none());
        // Cancelation.* forwarded verbatim from the overlay arguments.
        assert_eq!(
            symtab.get_value("WrappedAction.Cancelation.Mode"),
            Some(&ExprValue::String("NOTIFY_THEN_TERMINATE".into()))
        );
        assert_eq!(
            symtab.get_value("WrappedAction.Cancelation.NotifyPeriodInSeconds"),
            Some(&ExprValue::Int(45))
        );
    }

    #[test]
    fn overlay_sets_wrapped_env_name_when_provided() {
        let mut symtab = SymbolTable::default();
        overlay_wrapped_action_symbols(
            &mut symtab,
            Some(WrappedContext::Env("InnerEnv")),
            "true",
            &[],
            &[],
            None,
            None,
            None,
        )
        .unwrap();

        assert_eq!(
            symtab.get_value("WrappedEnv.Name"),
            Some(&ExprValue::String("InnerEnv".into()))
        );
        assert!(symtab.get_value("WrappedStep.Name").is_none());
    }

    #[test]
    fn overlay_handles_empty_args_and_environment() {
        let mut symtab = SymbolTable::default();
        overlay_wrapped_action_symbols(&mut symtab, None, "true", &[], &[], None, None, None)
            .unwrap();
        // Both lists must be set as empty list[string] so iteration in wrap
        // scripts (`for a in {{ ... }}`) sees zero iterations rather than
        // "Undefined variable".
        assert!(symtab.get_value("WrappedAction.Args").is_some());
        assert!(symtab.get_value("WrappedAction.Environment").is_some());
        // int?: null when the wrapped action specified no timeout.
        assert_eq!(
            symtab.get_value("WrappedAction.Timeout"),
            Some(&ExprValue::Null)
        );
        // Cancelation values for "no <Cancelation>": null Mode, null
        // NotifyPeriodInSeconds. This locks in the RFC 0008 string?/int?
        // semantics.
        assert_eq!(
            symtab.get_value("WrappedAction.Cancelation.Mode"),
            Some(&ExprValue::Null)
        );
        assert_eq!(
            symtab.get_value("WrappedAction.Cancelation.NotifyPeriodInSeconds"),
            Some(&ExprValue::Null)
        );
    }
}

#[cfg(test)]
mod cleanup_failure_log_tests {
    use super::*;

    #[test]
    fn cleanup_failure_is_an_error_naming_the_path_and_reason() {
        let err = SessionError::TempDir {
            path: PathBuf::from("session-dir"),
            source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "file in use."),
        };
        let line = cleanup_failure_log(Path::new("session-dir"), &err);
        assert_eq!(line.level, log::Level::Error);
        // Literal so a changed flag fails here: FILE_PATH (2) | EXCEPTION_INFO (16).
        assert_eq!(line.content.bits(), 18);
        assert_eq!(
            line.message,
            "Files within temporary directory session-dir could not be deleted: file in use"
        );
    }

    #[test]
    fn cleanup_failure_is_logged_through_the_session_logger() {
        testing_logger::setup();
        let err = SessionError::TempDir {
            path: PathBuf::from("session-dir"),
            source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "file in use"),
        };
        log_cleanup_failure("session-1", Path::new("session-dir"), &err);
        testing_logger::validate(|logs| {
            assert_eq!(logs.len(), 1);
            assert_eq!(logs[0].level, log::Level::Error);
            assert_eq!(logs[0].target, "openjd.sessions");
            assert_eq!(
                logs[0].body,
                "Files within temporary directory session-dir could not be deleted: file in use"
            );
        });
    }

    /// A file held open in the embedded files directory for the whole cleanup:
    /// only the working directory's removal is retried, each attempt is warned
    /// about, the directory left behind is logged as an error, and the session
    /// ends.
    #[cfg(windows)]
    #[test]
    fn session_cleanup_logs_a_directory_it_cannot_remove() {
        use std::os::windows::fs::OpenOptionsExt;
        testing_logger::setup();
        let root = tempfile::tempdir().unwrap();
        let mut session = Session::with_config(SessionConfig {
            limits: Default::default(),
            session_id: "session-1".into(),
            job_parameter_values: Default::default(),
            session_root_directory: Some(root.path().to_path_buf()),
            path_mapping_rules: None,
            retain_working_dir: false,
            callback: None,
            os_env_vars: None,
            user: None,
            profile: None,
            cancel_token: None,
            debug_collect_stdout: false,
            echo_openjd_directives: true,
            sticky_bit_policy: crate::tempdir::StickyBitPolicy::Disabled,
        })
        .unwrap();
        let wd = session.working_directory().to_path_buf();
        let held_path = session.files_directory().join("locked.bin");
        let held = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(&held_path)
            .unwrap();

        session.cleanup_with_delays(&[Duration::from_millis(10)]);

        assert_eq!(session.state(), SessionState::Ended);
        let exe = std::env::current_exe().unwrap();
        let reason = "The process cannot access the file because it is being used by \
                      another process";
        let warning = |end: &str| {
            format!(
                "Could not delete temporary directory {}: {reason}. 1 file(s) could not be \
                 deleted, including {}. Files are still locked open by: {} (pid {}). {end}",
                wd.display(),
                held_path.strip_prefix(&wd).unwrap().display(),
                exe.file_name().unwrap().to_string_lossy(),
                std::process::id()
            )
        };
        let expected = [
            (log::Level::Warn, warning("Retrying in 0.01 s.")),
            (log::Level::Warn, warning("Giving up.")),
            (
                log::Level::Error,
                format!(
                    "Files within temporary directory {} could not be deleted: {reason}",
                    wd.display()
                ),
            ),
        ];
        testing_logger::validate(|logs| {
            let problems: Vec<_> = logs
                .iter()
                .filter(|l| l.level <= log::Level::Warn)
                .map(|l| (l.level, l.body.clone()))
                .collect();
            assert_eq!(problems, expected);
        });
        drop(held);
        std::fs::remove_dir_all(&wd).unwrap();
    }
}

#[cfg(test)]
mod typed_param_seeding_tests {
    //! RED tests for Gap 11: parameter values arrive as strings across the PyO3
    //! boundary and the session symbol table must coerce them to their declared
    //! types before expression evaluation.
    use super::*;
    use openjd_expr::{ExprType, ExprValue, FormatString, FormatStringOptions};
    use openjd_model::types::{
        JobParameterType, JobParameterValue, TaskParameterType, TaskParameterValue,
    };
    use openjd_model::TaskParameterSet;
    use std::path::PathBuf;

    /// Helper: build a test Session with given job parameters and call
    /// `build_symbol_table` (from-scratch branch, no base/resolved symtab).
    fn build_symtab_from_scratch(
        params: Vec<(&str, JobParameterType, ExprValue)>,
    ) -> Result<openjd_model::symbol_table::SymbolTable, SessionError> {
        let mut session = Session::new_for_test(PathBuf::from("/tmp/test"));
        let mut job_params = HashMap::new();
        for (name, ptype, value) in params {
            job_params.insert(
                name.to_string(),
                JobParameterValue {
                    param_type: ptype,
                    value,
                },
            );
        }
        session.set_job_parameter_values_for_test(job_params);
        session.build_symbol_table(None, None)
    }

    /// Helper: build a test Session with job parameters and task parameters,
    /// then call `build_symbol_table` with the task parameters.
    fn build_symtab_with_task_params(
        job_params: Vec<(&str, JobParameterType, ExprValue)>,
        task_params: Vec<(&str, TaskParameterType, ExprValue)>,
    ) -> Result<openjd_model::symbol_table::SymbolTable, SessionError> {
        let mut session = Session::new_for_test(PathBuf::from("/tmp/test"));
        let mut jp = HashMap::new();
        for (name, ptype, value) in job_params {
            jp.insert(
                name.to_string(),
                JobParameterValue {
                    param_type: ptype,
                    value,
                },
            );
        }
        session.set_job_parameter_values_for_test(jp);

        let mut tp: TaskParameterSet = TaskParameterSet::new();
        for (name, ptype, value) in task_params {
            tp.insert(
                name.to_string(),
                TaskParameterValue {
                    param_type: ptype,
                    value,
                },
            );
        }
        session.build_symbol_table(Some(&tp), None)
    }

    /// Helper: evaluate a format-string expression against a symbol table.
    fn eval_expr(
        symtab: &openjd_model::symbol_table::SymbolTable,
        expr: &str,
    ) -> Result<ExprValue, openjd_expr::ExpressionError> {
        let fs = FormatString::new(expr).expect("invalid format string");
        fs.resolve_with(symtab, &FormatStringOptions::default())
    }

    /// Helper: evaluate a format-string expression as a string.
    fn eval_str(
        symtab: &openjd_model::symbol_table::SymbolTable,
        expr: &str,
    ) -> Result<String, openjd_expr::ExpressionError> {
        let fs = FormatString::new(expr).expect("invalid format string");
        fs.resolve_string_with(symtab, &FormatStringOptions::default())
    }

    // ── Job parameter matrix (12 types) ──

    #[test]
    fn job_int_arithmetic() {
        // INT "5" → {{ Param.N + 1 }} → 6
        let symtab = build_symtab_from_scratch(vec![(
            "N",
            JobParameterType::Int,
            ExprValue::String("5".into()),
        )])
        .unwrap();
        let result = eval_expr(&symtab, "{{Param.N + 1}}").unwrap();
        assert_eq!(result, ExprValue::Int(6));
    }

    #[test]
    fn job_int_equality_comparison() {
        // INT "5" → {{ 'y' if Param.N == 5 else 'n' }} → "y" (silent-branch bug)
        let symtab = build_symtab_from_scratch(vec![(
            "N",
            JobParameterType::Int,
            ExprValue::String("5".into()),
        )])
        .unwrap();
        let result = eval_str(&symtab, "{{'y' if Param.N == 5 else 'n'}}").unwrap();
        assert_eq!(result, "y");
    }

    #[test]
    fn job_float_arithmetic() {
        // FLOAT "2.5" → {{ Param.Scale * 2 }} → 5.0 (NOT "2.52.5")
        let symtab = build_symtab_from_scratch(vec![(
            "Scale",
            JobParameterType::Float,
            ExprValue::String("2.5".into()),
        )])
        .unwrap();
        let result = eval_expr(&symtab, "{{Param.Scale * 2}}").unwrap();
        // Result should be Float(5.0)
        assert_eq!(
            result,
            ExprValue::Float(openjd_expr::value::Float64::new(5.0).unwrap())
        );
    }

    #[test]
    fn job_bool_negation() {
        // BOOL "true" → {{ not Param.B }} → false
        let symtab = build_symtab_from_scratch(vec![(
            "B",
            JobParameterType::Bool,
            ExprValue::String("true".into()),
        )])
        .unwrap();
        let result = eval_expr(&symtab, "{{not Param.B}}").unwrap();
        assert_eq!(result, ExprValue::Bool(false));
    }

    #[test]
    fn job_string_unchanged() {
        // STRING "hello" → stays string
        let symtab = build_symtab_from_scratch(vec![(
            "S",
            JobParameterType::String,
            ExprValue::String("hello".into()),
        )])
        .unwrap();
        let result = eval_expr(&symtab, "{{Param.S}}").unwrap();
        assert_eq!(result, ExprValue::String("hello".into()));
    }

    #[test]
    fn job_range_expr_coercion() {
        // RANGE_EXPR "1-5" → coerces to RangeExpr type
        let symtab = build_symtab_from_scratch(vec![(
            "R",
            JobParameterType::RangeExpr,
            ExprValue::String("1-5".into()),
        )])
        .unwrap();
        let val = symtab.get_value("Param.R").unwrap();
        assert!(
            matches!(val, ExprValue::RangeExpr(_)),
            "expected RangeExpr, got {val:?}"
        );
    }

    #[test]
    fn job_list_string() {
        // LIST[STRING] — stays as-is
        let symtab = build_symtab_from_scratch(vec![(
            "Tags",
            JobParameterType::ListString,
            ExprValue::ListString(vec!["a".into(), "b".into()], 2),
        )])
        .unwrap();
        let result = eval_expr(&symtab, "{{Param.Tags[0]}}").unwrap();
        assert_eq!(result, ExprValue::String("a".into()));
    }

    #[test]
    fn job_list_int_element_arithmetic() {
        // LIST[INT] ["1","2","3"] → {{ Param.Tiles[0] + 1 }} → 2
        let symtab = build_symtab_from_scratch(vec![(
            "Tiles",
            JobParameterType::ListInt,
            ExprValue::ListString(vec!["1".into(), "2".into(), "3".into()], 3),
        )])
        .unwrap();
        let result = eval_expr(&symtab, "{{Param.Tiles[0] + 1}}").unwrap();
        assert_eq!(result, ExprValue::Int(2));
    }

    #[test]
    fn job_list_float_element() {
        // LIST[FLOAT] ["1.5","2.5"] → elements are float
        let symtab = build_symtab_from_scratch(vec![(
            "Weights",
            JobParameterType::ListFloat,
            ExprValue::ListString(vec!["1.5".into(), "2.5".into()], 2),
        )])
        .unwrap();
        let result = eval_expr(&symtab, "{{Param.Weights[0] + 1}}").unwrap();
        assert_eq!(
            result,
            ExprValue::Float(openjd_expr::value::Float64::new(2.5).unwrap())
        );
    }

    #[test]
    fn job_list_bool_element() {
        // LIST[BOOL] ["true","false"] → elements are bool
        let symtab = build_symtab_from_scratch(vec![(
            "Flags",
            JobParameterType::ListBool,
            ExprValue::ListString(vec!["true".into(), "false".into()], 2),
        )])
        .unwrap();
        let result = eval_expr(&symtab, "{{not Param.Flags[0]}}").unwrap();
        assert_eq!(result, ExprValue::Bool(false));
    }

    #[test]
    fn job_list_list_int_nested() {
        // LIST[LIST[INT]] — nested coercion (recursive)
        // Input: a ListList containing ListString elements that should become ListInt
        let inner1 = ExprValue::ListString(vec!["10".into(), "20".into()], 2);
        let inner2 = ExprValue::ListString(vec!["30".into(), "40".into()], 2);
        let outer = ExprValue::ListList(
            vec![inner1, inner2],
            ExprType::list(ExprType::STRING).unwrap(),
            0,
        );
        let symtab =
            build_symtab_from_scratch(vec![("Grid", JobParameterType::ListListInt, outer)])
                .unwrap();
        let val = symtab.get_value("Param.Grid").unwrap();
        // After coercion, should be a ListList of ListInt elements
        if let ExprValue::ListList(elements, _, _) = val {
            assert_eq!(elements.len(), 2);
            assert!(
                matches!(&elements[0], ExprValue::ListInt(v) if v == &[10, 20]),
                "expected ListInt([10, 20]), got {:?}",
                elements[0]
            );
        } else {
            panic!("expected ListList, got {val:?}");
        }
    }

    #[test]
    fn job_path_unchanged() {
        // PATH "C:/projects" → path-mapping applied, value stays path form
        let symtab = build_symtab_from_scratch(vec![(
            "P",
            JobParameterType::Path,
            ExprValue::String("C:/projects".into()),
        )])
        .unwrap();
        let val = symtab.get_value("Param.P").unwrap();
        assert!(
            matches!(val, ExprValue::Path { .. }),
            "expected Path, got {val:?}"
        );
    }

    #[test]
    fn job_list_path_unchanged() {
        // LIST[PATH] — path mapping applied, stays list-path form
        let symtab = build_symtab_from_scratch(vec![(
            "Paths",
            JobParameterType::ListPath,
            ExprValue::ListString(vec!["/a".into(), "/b".into()], 2),
        )])
        .unwrap();
        let val = symtab.get_value("Param.Paths").unwrap();
        assert!(
            matches!(val, ExprValue::ListPath(..)),
            "expected ListPath, got {val:?}"
        );
    }

    // ── Task parameter matrix (5 types) ──

    #[test]
    fn task_int_comparison_and_arithmetic() {
        // Task INT "5" → {{ Task.Param.Frame > 3 }} → true; {{ Task.Param.Frame + 1 }} → 6
        let symtab = build_symtab_with_task_params(
            vec![],
            vec![(
                "Frame",
                TaskParameterType::Int,
                ExprValue::String("5".into()),
            )],
        )
        .unwrap();
        let cmp = eval_expr(&symtab, "{{Task.Param.Frame > 3}}").unwrap();
        assert_eq!(cmp, ExprValue::Bool(true));
        let arith = eval_expr(&symtab, "{{Task.Param.Frame + 1}}").unwrap();
        assert_eq!(arith, ExprValue::Int(6));
    }

    #[test]
    fn task_float_arithmetic() {
        let symtab = build_symtab_with_task_params(
            vec![],
            vec![(
                "Weight",
                TaskParameterType::Float,
                ExprValue::String("3.5".into()),
            )],
        )
        .unwrap();
        let result = eval_expr(&symtab, "{{Task.Param.Weight * 2}}").unwrap();
        assert_eq!(
            result,
            ExprValue::Float(openjd_expr::value::Float64::new(7.0).unwrap())
        );
    }

    #[test]
    fn task_string_unchanged() {
        let symtab = build_symtab_with_task_params(
            vec![],
            vec![(
                "Label",
                TaskParameterType::String,
                ExprValue::String("hello".into()),
            )],
        )
        .unwrap();
        let result = eval_expr(&symtab, "{{Task.Param.Label}}").unwrap();
        assert_eq!(result, ExprValue::String("hello".into()));
    }

    #[test]
    fn task_path_unchanged() {
        let symtab = build_symtab_with_task_params(
            vec![],
            vec![(
                "Out",
                TaskParameterType::Path,
                ExprValue::String("/output".into()),
            )],
        )
        .unwrap();
        let val = symtab.get_value("Task.Param.Out").unwrap();
        assert!(
            matches!(val, ExprValue::Path { .. }),
            "expected Path, got {val:?}"
        );
    }

    /// A CHUNK[INT] value given as a string, as it crosses the language
    /// boundary, is bound to `Task.Param.*` and `Task.RawParam.*` as a
    /// `range_expr`, the type validation checks. It is written in canonical
    /// form, except that a string written `<N>-<M>` keeps that form.
    #[test]
    fn task_chunk_int_string_is_a_range_expr() {
        for (text, written) in [
            ("1-10", "1-10"),
            ("5-6", "5-6"),
            ("5,6", "5,6"),
            (" 1-3 ", "1-3"),
            (" 5-6 ", "5-6"),
            ("5-6:1", "5,6"),
            ("6,5", "5,6"),
        ] {
            let symtab = build_symtab_with_task_params(
                vec![],
                vec![(
                    "Chunk",
                    TaskParameterType::ChunkInt,
                    ExprValue::String(text.into()),
                )],
            )
            .unwrap();
            for key in ["Task.Param.Chunk", "Task.RawParam.Chunk"] {
                let val = symtab.get_value(key).unwrap();
                assert!(
                    matches!(val, ExprValue::RangeExpr(_)),
                    "{key} for {text:?}: expected RangeExpr, got {val:?}"
                );
                let expr = format!("{{{{ {key} }}}}");
                assert_eq!(
                    eval_str(&symtab, &expr).unwrap(),
                    written,
                    "{key} for {text:?}"
                );
            }
            assert_eq!(
                eval_str(&symtab, "{{ Task.Param.Chunk[0] + 1 }}").unwrap(),
                if written.starts_with('5') { "6" } else { "2" }
            );
        }
    }

    /// A CHUNK[INT] value that is a range expression is bound to both
    /// symbols as given, keeping its display form: a contiguous `5-6` stays
    /// `5-6`, and the same values not marked contiguous are written `5,6`.
    #[test]
    fn task_chunk_int_range_expr_keeps_its_display_form() {
        let r: openjd_expr::RangeExpr = "5-6".parse().unwrap();
        for (value, written) in [(r.clone().with_contiguous(true), "5-6"), (r, "5,6")] {
            let symtab = build_symtab_with_task_params(
                vec![],
                vec![(
                    "Chunk",
                    TaskParameterType::ChunkInt,
                    ExprValue::RangeExpr(value),
                )],
            )
            .unwrap();
            for key in ["Task.Param.Chunk", "Task.RawParam.Chunk"] {
                let expr = format!("{{{{ {key} }}}}");
                assert_eq!(eval_str(&symtab, &expr).unwrap(), written, "{key}");
            }
        }
    }

    /// A CHUNK[INT] value that is neither a range expression nor its string
    /// fails symbol table construction, naming the parameter.
    #[test]
    fn task_chunk_int_rejects_other_values() {
        for (value, reason) in [
            (ExprValue::String("1:5".into()), "Unexpected ':' in '1:5'"),
            (ExprValue::Int(5), "Cannot coerce int to range_expr"),
            (
                ExprValue::new_path("/a".to_string(), openjd_expr::PathFormat::host()),
                "Cannot coerce path to range_expr",
            ),
        ] {
            let err = build_symtab_with_task_params(
                vec![],
                vec![("Chunk", TaskParameterType::ChunkInt, value.clone())],
            )
            .unwrap_err();
            assert_eq!(
                err.to_string(),
                SessionError::Runtime(format!(
                    "Failed to coerce parameter 'Task.RawParam.Chunk': {reason}"
                ))
                .to_string(),
                "{value:?}"
            );
        }
    }

    // ── RawParam contract ──

    #[test]
    fn job_raw_param_int_arithmetic() {
        // Job INT "21" → {{ RawParam.N + 1 }} → 22
        let symtab = build_symtab_from_scratch(vec![(
            "N",
            JobParameterType::Int,
            ExprValue::String("21".into()),
        )])
        .unwrap();
        let result = eval_expr(&symtab, "{{RawParam.N + 1}}").unwrap();
        assert_eq!(result, ExprValue::Int(22));
    }

    /// The session binds `Task.Param.<name>` and `Task.RawParam.<name>` to
    /// values of the types template validation checks them against,
    /// `TaskParameterType::expr_type` and `raw_expr_type`, for a value that
    /// arrives as a string (across the language boundary) or already typed
    /// (from the parameter space or the CLI).
    #[test]
    fn task_param_values_have_the_types_validation_checks() {
        let host = openjd_expr::PathFormat::host();
        let range: openjd_expr::RangeExpr = "1-3".parse().unwrap();
        let cases = [
            (TaskParameterType::Int, ExprValue::String("7".into())),
            (TaskParameterType::Int, ExprValue::Int(7)),
            (TaskParameterType::Float, ExprValue::String("1.5".into())),
            (TaskParameterType::String, ExprValue::String("s".into())),
            (
                TaskParameterType::String,
                ExprValue::new_path("/s".to_string(), host),
            ),
            (TaskParameterType::Path, ExprValue::String("/p".into())),
            (
                TaskParameterType::Path,
                ExprValue::new_path("/p".to_string(), host),
            ),
            (TaskParameterType::ChunkInt, ExprValue::RangeExpr(range)),
            (TaskParameterType::ChunkInt, ExprValue::String("1-3".into())),
        ];
        for (t, value) in cases {
            let symtab =
                build_symtab_with_task_params(vec![], vec![("X", t, value.clone())]).unwrap();
            for (key, want) in [
                ("Task.Param.X", t.expr_type()),
                ("Task.RawParam.X", t.raw_expr_type()),
            ] {
                let got = symtab.get_value(key).unwrap().expr_type();
                assert_eq!(got, want, "{key} for {t} given {value:?}");
            }
        }
    }

    /// `Task.RawParam.<name>` of a PATH task parameter is the unmapped
    /// string, whichever variant the value arrives as: the CLI's
    /// `--task-param` passes a path value, the parameter space a string.
    /// Template validation types it `string`
    /// (`TaskParameterType::raw_expr_type`), so a string method such as
    /// `upper()` that `openjd check` accepts must also run. The path value is
    /// in POSIX format, so its text is `/a/b` on every host; a Windows path
    /// value is written with `\` separators.
    #[test]
    fn task_raw_param_path_is_a_string_for_a_path_value() {
        let symtab = build_symtab_with_task_params(
            vec![],
            vec![
                (
                    "P",
                    TaskParameterType::Path,
                    ExprValue::new_path("/a/b".to_string(), openjd_expr::PathFormat::Posix),
                ),
                (
                    "Q",
                    TaskParameterType::Path,
                    ExprValue::String("/c/d".into()),
                ),
            ],
        )
        .unwrap();
        // `ExprValue`'s `==` equates a string and a path with the same
        // text, so match the variant.
        for (key, want) in [("Task.RawParam.P", "/a/b"), ("Task.RawParam.Q", "/c/d")] {
            let val = symtab.get_value(key).unwrap();
            assert!(
                matches!(val, ExprValue::String(s) if s == want),
                "{key}: expected String({want:?}), got {val:?}"
            );
        }
        assert_eq!(
            eval_str(&symtab, "{{ Task.RawParam.P.upper() }}").unwrap(),
            "/A/B"
        );
    }

    #[test]
    fn task_raw_param_int_arithmetic() {
        // Task INT "7" → {{ Task.RawParam.Frame + 1 }} → 8
        let symtab = build_symtab_with_task_params(
            vec![],
            vec![(
                "Frame",
                TaskParameterType::Int,
                ExprValue::String("7".into()),
            )],
        )
        .unwrap();
        let result = eval_expr(&symtab, "{{Task.RawParam.Frame + 1}}").unwrap();
        assert_eq!(result, ExprValue::Int(8));
    }

    #[test]
    fn float_display_compatibility() {
        // A FLOAT coerced value used in string interpolation should render the
        // original string form (Float64::with_str preserves it).
        let symtab = build_symtab_from_scratch(vec![(
            "V",
            JobParameterType::Float,
            ExprValue::String("2.500".into()),
        )])
        .unwrap();
        let result = eval_str(&symtab, "value={{Param.V}}").unwrap();
        // Float64::with_str preserves the original display string "2.500"
        assert_eq!(result, "value=2.500");
    }

    #[test]
    fn padded_numeric_values_ignore_white_space() {
        // Seeding coerces an INT or FLOAT value given as a string, and that
        // coercion ignores white space around the number (Expression Language
        // §1.2.3, as for Template Schemas §7.5 numeric strings), for job and
        // task parameters; a FLOAT keeps its text without the white space.
        let symtab = build_symtab_with_task_params(
            vec![
                ("N", JobParameterType::Int, ExprValue::String(" 5 ".into())),
                (
                    "V",
                    JobParameterType::Float,
                    ExprValue::String("\t2.50\u{3000}".into()),
                ),
            ],
            vec![
                ("I", TaskParameterType::Int, ExprValue::String("7\n".into())),
                (
                    "F",
                    TaskParameterType::Float,
                    ExprValue::String("\u{a0}1.250".into()),
                ),
            ],
        )
        .unwrap();
        let result = eval_str(
            &symtab,
            "{{RawParam.N}} {{Param.V}} {{Task.RawParam.I}} {{Task.Param.F}}",
        )
        .unwrap();
        assert_eq!(result, "5 2.50 7 1.250");
        assert_eq!(
            eval_expr(&symtab, "{{Param.N + Task.Param.I}}").unwrap(),
            ExprValue::Int(12)
        );
        // Other characters, and white space inside the number, are errors.
        for (value, reason) in [
            ("\u{200b}5", "invalid digit found in string"),
            ("5\u{1c}", "invalid digit found in string"),
            ("5 0", "invalid digit found in string"),
        ] {
            let msg = build_symtab_from_scratch(vec![(
                "N",
                JobParameterType::Int,
                ExprValue::String(value.into()),
            )])
            .expect_err("expected an error")
            .to_string();
            assert_eq!(
                msg,
                format!("Failed to coerce parameter 'RawParam.N': Cannot convert '{value}' to int: {reason}")
            );
        }
    }

    // ── Bad values (must produce errors, not panics or silent passthrough) ──

    #[test]
    fn bad_int_value_errors() {
        // INT "abc" → build_symbol_table returns Err
        let result = build_symtab_from_scratch(vec![(
            "N",
            JobParameterType::Int,
            ExprValue::String("abc".into()),
        )]);
        let msg = result
            .expect_err("expected error for bad INT value, got Ok")
            .to_string();
        assert_eq!(
            msg,
            "Failed to coerce parameter 'RawParam.N': \
             Cannot convert 'abc' to int: invalid digit found in string"
        );
    }

    #[test]
    fn bad_bool_value_errors() {
        // BOOL "maybe" → build_symbol_table returns Err
        let result = build_symtab_from_scratch(vec![(
            "B",
            JobParameterType::Bool,
            ExprValue::String("maybe".into()),
        )]);
        let msg = result
            .expect_err("expected error for bad BOOL value, got Ok")
            .to_string();
        assert_eq!(
            msg,
            "Failed to coerce parameter 'RawParam.B': Cannot convert 'maybe' to bool"
        );
    }

    #[test]
    fn bad_list_int_partial_errors() {
        // LIST[INT] ["1","abc","3"] → whole-list Err (no partial coercion)
        let result = build_symtab_from_scratch(vec![(
            "Tiles",
            JobParameterType::ListInt,
            ExprValue::ListString(vec!["1".into(), "abc".into(), "3".into()], 3),
        )]);
        let msg = result
            .expect_err("expected error for bad LIST[INT] element, got Ok")
            .to_string();
        assert_eq!(
            msg,
            "Failed to coerce parameter 'RawParam.Tiles': \
             Cannot convert 'abc' to int: invalid digit found in string"
        );
    }

    // ── A PATH parameter whose value is neither a string nor a path ──
    //
    // Each of `build_symbol_table`'s three PATH arms must fail and name the
    // parameter, rather than bind an empty path or keep an unmapped value.

    #[test]
    fn path_job_param_with_a_non_path_value_errors() {
        let msg = build_symtab_from_scratch(vec![("P", JobParameterType::Path, ExprValue::Int(5))])
            .expect_err("expected an error")
            .to_string();
        assert_eq!(
            msg,
            "Failed to coerce parameter 'Param.P': Cannot coerce int to path"
        );
    }

    #[test]
    fn path_job_param_with_a_non_path_value_errors_with_a_base_symtab() {
        let mut session = Session::new_for_test(PathBuf::from("/tmp/test"));
        session.set_job_parameter_values_for_test(HashMap::from([(
            "P".to_string(),
            JobParameterValue {
                param_type: JobParameterType::Path,
                value: ExprValue::Bool(true),
            },
        )]));
        let mut base = openjd_model::symbol_table::SymbolTable::new();
        base.set("RawParam.P", ExprValue::Bool(true)).unwrap();
        let base = openjd_expr::SerializedSymbolTable::from_symtab(&base);
        let msg = session
            .build_symbol_table(None, Some(&base))
            .expect_err("expected an error")
            .to_string();
        assert_eq!(
            msg,
            "Failed to coerce parameter 'Param.P': Cannot coerce bool to path"
        );
    }

    #[test]
    fn path_task_param_with_a_non_path_value_errors() {
        let msg = build_symtab_with_task_params(
            vec![],
            vec![(
                "F",
                TaskParameterType::Path,
                ExprValue::Float(openjd_expr::value::Float64::new(1.5).unwrap()),
            )],
        )
        .expect_err("expected an error")
        .to_string();
        assert_eq!(
            msg,
            "Failed to coerce parameter 'Task.Param.F': Cannot coerce float to path"
        );
    }

    #[test]
    fn path_job_param_with_an_unresolved_value_errors() {
        let msg = build_symtab_from_scratch(vec![(
            "P",
            JobParameterType::Path,
            ExprValue::Unresolved(ExprType::PATH),
        )])
        .expect_err("expected an error")
        .to_string();
        assert_eq!(
            msg,
            "Failed to coerce parameter 'Param.P': Cannot coerce unresolved[path] to path"
        );
    }

    #[test]
    fn unresolved_values_coerce_accepts_still_fail() {
        for (ptype, value, expected) in [
            (
                JobParameterType::Path,
                ExprValue::Unresolved(ExprType::STRING),
                "Failed to coerce parameter 'Param.X': Cannot coerce unresolved[string] to path",
            ),
            (
                JobParameterType::ListPath,
                ExprValue::Unresolved(ExprType::list(ExprType::STRING).unwrap()),
                "Failed to coerce parameter 'Param.X': \
                 Cannot coerce unresolved[list[string]] to list[path]",
            ),
        ] {
            let msg = build_symtab_from_scratch(vec![("X", ptype, value)])
                .expect_err("expected an error")
                .to_string();
            assert_eq!(msg, expected);
        }
    }

    #[test]
    fn path_job_param_with_an_unresolved_non_path_value_errors_as_coerce_does() {
        let msg = build_symtab_from_scratch(vec![(
            "P",
            JobParameterType::Path,
            ExprValue::Unresolved(ExprType::INT),
        )])
        .expect_err("expected an error")
        .to_string();
        assert_eq!(
            msg,
            "Failed to coerce parameter 'Param.P': Cannot coerce int to path"
        );
    }

    #[test]
    fn list_path_job_param_with_an_empty_list_of_another_type_maps_to_an_empty_list() {
        // The Python bindings give a plain `[]` as an empty list of nulltype.
        for value in [
            ExprValue::make_list(vec![], ExprType::NULLTYPE).unwrap(),
            ExprValue::ListInt(vec![]),
        ] {
            let params = || vec![("L", JobParameterType::ListPath, value.clone())];
            for symtab in [
                build_symtab_from_scratch(params()).unwrap(),
                build_symtab_with_base(params()).unwrap(),
            ] {
                assert_eq!(
                    eval_expr(&symtab, "{{ len(Param.L) }}").unwrap(),
                    ExprValue::Int(0),
                    "{value:?}"
                );
                assert!(
                    matches!(
                        symtab.get_value("Param.L"),
                        Some(ExprValue::ListPath(items, _, _)) if items.is_empty()
                    ),
                    "{value:?}"
                );
            }
        }
    }

    #[test]
    fn list_path_job_param_with_a_list_of_non_paths_errors() {
        let msg = build_symtab_from_scratch(vec![(
            "L",
            JobParameterType::ListPath,
            ExprValue::ListInt(vec![1]),
        )])
        .expect_err("expected an error")
        .to_string();
        assert_eq!(
            msg,
            "Failed to coerce parameter 'Param.L': Cannot coerce int to path"
        );
    }

    /// Build with a base symbol table: the re-apply over `Param.*`.
    fn build_symtab_with_base(
        params: Vec<(&str, JobParameterType, ExprValue)>,
    ) -> Result<openjd_model::symbol_table::SymbolTable, SessionError> {
        let mut session = Session::new_for_test(PathBuf::from("/tmp/test"));
        let mut base = openjd_model::symbol_table::SymbolTable::new();
        let mut job_params = HashMap::new();
        for (name, ptype, value) in params {
            base.set(&format!("RawParam.{name}"), value.clone())
                .unwrap();
            job_params.insert(
                name.to_string(),
                JobParameterValue {
                    param_type: ptype,
                    value,
                },
            );
        }
        session.set_job_parameter_values_for_test(job_params);
        let base = openjd_expr::SerializedSymbolTable::from_symtab(&base);
        session.build_symbol_table(None, Some(&base))
    }

    #[test]
    fn list_path_job_param_with_a_non_list_value_errors() {
        let value = ExprValue::Int(5);
        let expected = "Failed to coerce parameter 'Param.L': Cannot coerce int to list[path]";
        let params = || vec![("L", JobParameterType::ListPath, value.clone())];
        let msg = build_symtab_from_scratch(params())
            .expect_err("from scratch")
            .to_string();
        assert_eq!(msg, expected);
        let msg = build_symtab_with_base(params())
            .expect_err("with a base")
            .to_string();
        assert_eq!(msg, expected);
    }

    #[test]
    fn list_path_job_param_with_an_empty_list_maps_to_an_empty_list() {
        let params = || {
            vec![(
                "L",
                JobParameterType::ListPath,
                ExprValue::ListString(vec![], 0),
            )]
        };
        for symtab in [
            build_symtab_from_scratch(params()).unwrap(),
            build_symtab_with_base(params()).unwrap(),
        ] {
            assert_eq!(
                eval_expr(&symtab, "{{ len(Param.L) }}").unwrap(),
                ExprValue::Int(0)
            );
        }
    }

    #[test]
    fn invalid_parameters_are_reported_in_name_order() {
        // Each run builds a fresh job parameter HashMap, whose iteration
        // order is seeded per map, so it can differ between runs. The error
        // names the first invalid job parameter by name, and among task
        // parameters (checked after every job parameter) the first by name
        // rather than the first inserted.
        for run in 0..32 {
            let params = ["P5", "P3", "p0", "P1", "P4", "P2"]
                .into_iter()
                .map(|n| (n, JobParameterType::Path, ExprValue::Int(1)))
                .collect();
            let msg = build_symtab_from_scratch(params)
                .expect_err("expected an error")
                .to_string();
            assert_eq!(
                msg, "Failed to coerce parameter 'Param.P1': Cannot coerce int to path",
                "run {run}"
            );
            let params = ["P5", "P3", "P1", "P4", "P2"]
                .into_iter()
                .map(|n| (n, JobParameterType::Path, ExprValue::Int(1)))
                .collect();
            let msg = build_symtab_with_base(params)
                .expect_err("expected an error with a base")
                .to_string();
            assert_eq!(
                msg, "Failed to coerce parameter 'Param.P1': Cannot coerce int to path",
                "run {run}, with a base"
            );
            let msg = build_symtab_with_task_params(
                vec![],
                ["T5", "T3", "T1", "T4", "T2"]
                    .into_iter()
                    .map(|n| (n, TaskParameterType::Int, ExprValue::String("x".into())))
                    .collect(),
            )
            .expect_err("expected an error")
            .to_string();
            assert_eq!(
                msg,
                "Failed to coerce parameter 'Task.RawParam.T1': \
                 Cannot convert 'x' to int: invalid digit found in string",
                "run {run}"
            );
        }
    }
}

#[cfg(test)]
mod stored_state_tests {
    //! Ending-only mode is stored only in `Session::ending_only`, and
    //! `ReadyEnding` is derived from it (spec § Brittle Sessions). These
    //! tests pin `state()`'s mapping and `set_state_for_test`'s translation
    //! against the private fields. Behavior is covered end to end in
    //! `tests/integration/test_brittle_session.rs`.
    use super::*;

    fn session(tmp: &tempfile::TempDir) -> Session {
        Session::new_for_test(tmp.path().to_path_buf())
    }

    /// `state()` for every stored state, with and without ending-only mode.
    #[test]
    fn state_derives_ready_ending_from_the_flag() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mut s = session(&tmp);
        for (stored, ending_only, expected) in [
            (StoredState::Ready, false, SessionState::Ready),
            (StoredState::Ready, true, SessionState::ReadyEnding),
            (StoredState::Running, false, SessionState::Running),
            (StoredState::Running, true, SessionState::Running),
            (StoredState::Canceling, false, SessionState::Canceling),
            (StoredState::Canceling, true, SessionState::Canceling),
            (StoredState::Ended, false, SessionState::Ended),
            (StoredState::Ended, true, SessionState::Ended),
        ] {
            s.state = stored;
            s.ending_only = ending_only;
            assert_eq!(
                s.state(),
                expected,
                "{stored:?}, ending_only = {ending_only}"
            );
        }
    }

    /// `set_state_for_test` never clears ending-only mode: `ReadyEnding`
    /// stores `Ready` and sets the flag, and every other state is stored as
    /// given with the flag left as it was.
    #[test]
    fn set_state_for_test_never_clears_ending_only() {
        let tmp = tempfile::TempDir::new().unwrap();
        for ending_only in [false, true] {
            for (requested, stored, flag_after) in [
                (SessionState::ReadyEnding, StoredState::Ready, true),
                (SessionState::Ready, StoredState::Ready, ending_only),
                (SessionState::Running, StoredState::Running, ending_only),
                (SessionState::Canceling, StoredState::Canceling, ending_only),
                (SessionState::Ended, StoredState::Ended, ending_only),
            ] {
                let mut s = session(&tmp);
                s.ending_only = ending_only;
                s.set_state_for_test(requested);
                let what = format!("{requested:?} with ending_only = {ending_only}");
                assert_eq!(s.state, stored, "{what}");
                assert_eq!(s.ending_only, flag_after, "{what}");
            }
        }
    }
}

#[cfg(test)]
mod helper_cancel_command_tests {
    //! `cancel_action` and `SessionCancelHandle::cancel` write the same
    //! helper cancel command as `run_via_helper`'s timeout and bare-token
    //! branches, all through `cross_user_helper::helper_cancel_line`, from
    //! the action's recorded cancel method.
    use super::*;
    use crate::cross_user_helper::helper_cancel_line;
    use crate::runner::CancelMethod;
    use std::io::Read;

    const TOKEN: &str = "AbCdEfGhIjKlMnOpQrStUv";

    /// A Running session with an injected cancel pipe (a file), the helper
    /// token, a registered action whose Run command counts as written and,
    /// if given, its recorded method.
    fn session(
        tmp: &tempfile::TempDir,
        method: Option<CancelMethod>,
    ) -> (Session, std::path::PathBuf) {
        let (s, path, gate) = session_before_run(tmp, method);
        gate.start_run::<(), ()>(&mut (), |_| Ok(()), |_, _| panic!("no cancel is held"))
            .unwrap();
        (s, path)
    }

    /// Like [`session`], but the action's Run command isn't written yet.
    /// Returns the action's gate.
    fn session_before_run(
        tmp: &tempfile::TempDir,
        method: Option<CancelMethod>,
    ) -> (
        Session,
        std::path::PathBuf,
        Arc<crate::cross_user_helper::HelperRunGate>,
    ) {
        let mut s = Session::new_for_test(tmp.path().to_path_buf());
        let path = tmp.path().join("cancel_writer.log");
        let writer = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        s.set_cancel_writer_for_test(writer);
        s.set_helper_auth_token_for_test(TOKEN.into());
        s.set_state_for_test(SessionState::Running);
        // As on a session with a helper, so cancels go through the gate.
        s.cancel.helper_routed = true;
        let (tx, _rx) = tokio::sync::watch::channel(None);
        let gate = s.cancel.set_action(CancellationToken::new(), tx);
        s.cancel.set_cancel_method(method);
        (s, path, gate)
    }

    fn written(path: &std::path::Path) -> String {
        let mut buf = String::new();
        std::fs::File::open(path)
            .unwrap()
            .read_to_string(&mut buf)
            .unwrap();
        buf
    }

    fn methods() -> Vec<CancelMethod> {
        vec![
            CancelMethod::Terminate,
            CancelMethod::NotifyThenTerminate {
                terminate_delay: Duration::from_millis(500),
            },
            CancelMethod::NotifyThenTerminate {
                terminate_delay: Duration::from_secs(10),
            },
        ]
    }

    fn limits() -> Vec<Option<Duration>> {
        vec![
            None,
            Some(Duration::ZERO),
            Some(Duration::from_secs(3)),
            Some(Duration::from_secs(60)),
        ]
    }

    /// For each method and time limit, `cancel_action` and the handle write
    /// exactly `helper_cancel_line(token, method, time_limit)`. With no time
    /// limit that is also what `run_via_helper`'s `send_cancel_command`
    /// sends for a timeout or a bare token cancel, so one action gets one
    /// command.
    #[test]
    fn cancel_action_and_handle_write_the_shared_builder_line() {
        for method in methods() {
            for limit in limits() {
                let expected = format!("{}\n", helper_cancel_line(Some(TOKEN), &method, limit));

                let tmp = tempfile::TempDir::new().unwrap();
                let (mut s, path) = session(&tmp, Some(method.clone()));
                s.cancel_action(limit, false).unwrap();
                assert_eq!(
                    written(&path),
                    expected,
                    "cancel_action: {method} with time_limit {limit:?}"
                );

                let tmp = tempfile::TempDir::new().unwrap();
                let (s, path) = session(&tmp, Some(method.clone()));
                assert!(s.cancel_handle().cancel(limit, false));
                assert_eq!(
                    written(&path),
                    expected,
                    "handle: {method} with time_limit {limit:?}"
                );
            }
        }
    }

    /// A TERMINATE action cancelled with no time limit gets
    /// TERMINATE, not NOTIFY_THEN_TERMINATE with the 5 s default.
    #[test]
    fn cancel_action_on_terminate_action_writes_terminate() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (mut s, path) = session(&tmp, Some(CancelMethod::Terminate));
        s.cancel_action(None, false).unwrap();
        assert_eq!(
            written(&path),
            format!("{{\"token\":\"{TOKEN}\",\"cancel\":\"TERMINATE\"}}\n")
        );
    }

    /// With no method recorded (it failed to resolve), a cancel after Run
    /// keeps the earlier form of the command:
    /// the time limit as the grace, and the 5 s default without one. A
    /// limit under one second (zero included) gives TERMINATE.
    #[test]
    fn cancel_action_without_recorded_method_keeps_the_legacy_command() {
        for (limit, expected) in [
            (
                None,
                format!(
                    r#"{{"token":"{TOKEN}","cancel":"NOTIFY_THEN_TERMINATE","notifyPeriodInSeconds":{DEFAULT_CANCEL_NOTIFY_PERIOD_SECS}}}"#
                ),
            ),
            (
                Some(Duration::from_secs(60)),
                format!(
                    r#"{{"token":"{TOKEN}","cancel":"NOTIFY_THEN_TERMINATE","notifyPeriodInSeconds":60}}"#
                ),
            ),
            (
                Some(Duration::from_millis(1500)),
                format!(
                    r#"{{"token":"{TOKEN}","cancel":"NOTIFY_THEN_TERMINATE","notifyPeriodInSeconds":1}}"#
                ),
            ),
            (
                Some(Duration::from_millis(500)),
                format!(r#"{{"token":"{TOKEN}","cancel":"TERMINATE"}}"#),
            ),
            (
                Some(Duration::ZERO),
                format!(r#"{{"token":"{TOKEN}","cancel":"TERMINATE"}}"#),
            ),
        ] {
            let tmp = tempfile::TempDir::new().unwrap();
            let (mut s, path) = session(&tmp, None);
            s.cancel_action(limit, false).unwrap();
            assert_eq!(
                written(&path),
                format!("{expected}\n"),
                "time_limit {limit:?}"
            );
        }
    }
    /// A cancel that lands before the helper's Run command is written (the
    /// Unix helper would drop it) writes nothing. The gate holds it, and the Run
    /// writer gets its time limit right after Run, once, from either
    /// `cancel_action` or the handle.
    #[test]
    fn cancel_before_run_is_held_until_run_is_written() {
        for limit in limits() {
            for via_handle in [false, true] {
                let tmp = tempfile::TempDir::new().unwrap();
                let (mut s, path, gate) = session_before_run(&tmp, Some(CancelMethod::Terminate));
                if via_handle {
                    assert!(s.cancel_handle().cancel(limit, false));
                } else {
                    s.cancel_action(limit, false).unwrap();
                }
                assert_eq!(written(&path), "", "handle={via_handle} {limit:?}");
                let mut held = Vec::new();
                gate.start_run::<(), ()>(
                    &mut (),
                    |_| Ok(()),
                    |_, l| {
                        held.push(l);
                        Ok(())
                    },
                )
                .unwrap();
                assert_eq!(held, [limit], "handle={via_handle}");
                // Run is written now: a further cancel goes to the pipe.
                assert!(s.cancel_handle().cancel(limit, false));
                assert_eq!(
                    written(&path),
                    format!(
                        "{}\n",
                        helper_cancel_line(Some(TOKEN), &CancelMethod::Terminate, limit)
                    ),
                );
            }
        }
    }

    /// A handle made while every dup of the cancel pipe fails still writes
    /// a cancel after Run: it shares the session's pipe rather than holding
    /// a dup of its own.
    #[test]
    fn handle_made_while_dups_fail_writes_after_run() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (mut s, path) = session(&tmp, Some(CancelMethod::Terminate));
        s.fail_cancel_pipe_dup_for_test();
        assert!(s.clone_cancel_writer().is_none());
        assert!(s.cancel_handle().cancel(None, false));
        assert_eq!(
            written(&path),
            format!(
                "{}\n",
                helper_cancel_line(Some(TOKEN), &CancelMethod::Terminate, None)
            ),
        );
    }

    /// Each action gets a new gate: a cancel held for one action that never
    /// wrote Run (for example, its setup failed) does not reach the next.
    #[test]
    fn held_cancel_does_not_carry_over_to_the_next_action() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (s, _path, _old_gate) = session_before_run(&tmp, None);
        assert!(s.cancel_handle().cancel(None, false));
        s.cancel.reset();
        let (tx, _rx) = tokio::sync::watch::channel(None);
        let gate = s.cancel.set_action(CancellationToken::new(), tx);
        gate.start_run::<(), ()>(
            &mut (),
            |_| Ok(()),
            |_, _| panic!("the earlier cancel must not carry over"),
        )
        .unwrap();
    }
    /// A pipe whose buffer is full, so the next write to `writer` blocks
    /// until `reader` is drained.
    #[cfg(unix)]
    fn full_pipe() -> (std::io::PipeReader, std::fs::File) {
        use nix::fcntl::{fcntl, FcntlArg, OFlag};
        use std::io::Write;
        let (reader, writer) = std::io::pipe().unwrap();
        let mut writer = std::fs::File::from(std::os::fd::OwnedFd::from(writer));
        fcntl(&writer, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).unwrap();
        let chunk = [b'x'; 4096];
        loop {
            match writer.write(&chunk) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => panic!("{e}"),
            }
        }
        fcntl(&writer, FcntlArg::F_SETFL(OFlag::empty())).unwrap();
        (reader, writer)
    }

    /// `cancel_action` and the handle send the watch value before they write
    /// the helper command: once the command is written the helper can kill
    /// the process and report its exit, and the run loop classifies it
    /// Canceled only if the watch channel fired or the token is cancelled.
    /// The test blocks the command write on a full pipe and checks that the
    /// watch has already fired.
    #[cfg(unix)]
    #[test]
    fn cancel_sends_the_watch_value_before_the_helper_command() {
        use std::io::Read;
        for via_handle in [false, true] {
            let tmp = tempfile::TempDir::new().unwrap();
            let (mut s, _path) = session(&tmp, Some(CancelMethod::Terminate));
            let (mut reader, writer) = full_pipe();
            s.set_cancel_writer_for_test(writer);
            let mut watch = s.cancel.lock().request_tx.as_ref().unwrap().subscribe();
            let token = s.cancel.lock().token.clone().unwrap();
            let canceller = if via_handle {
                let handle = s.cancel_handle();
                std::thread::spawn(move || {
                    assert!(handle.cancel(None, false));
                    s
                })
            } else {
                std::thread::spawn(move || {
                    s.cancel_action(None, false).unwrap();
                    s
                })
            };
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !watch.has_changed().unwrap() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "handle={via_handle}: the watch value must be sent before the \
                     helper command, which is blocked"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                !token.is_cancelled(),
                "handle={via_handle}: the token is cancelled after the command"
            );
            // Drain the pipe so the blocked write finishes.
            let drain = std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = reader.read_to_end(&mut buf);
                buf
            });
            let s = canceller.join().unwrap();
            assert!(token.is_cancelled());
            drop(s);
            let buf = drain.join().unwrap();
            let line = format!(
                "{}\n",
                helper_cancel_line(Some(TOKEN), &CancelMethod::Terminate, None)
            );
            assert!(buf.ends_with(line.as_bytes()), "handle={via_handle}");
            let _ = watch.borrow_and_update();
        }
    }
    /// Two threads writing cancel commands to one pipe at once never mix
    /// their lines: each is one write, under Unix's PIPE_BUF. The helper's runner
    /// skips a line it can't parse, so a mixed line would lose both cancels.
    #[cfg(unix)]
    #[test]
    fn concurrent_cancel_lines_stay_whole() {
        use std::io::BufRead;
        let (reader, writer) = std::io::pipe().unwrap();
        let writer = std::fs::File::from(std::os::fd::OwnedFd::from(writer));
        const N: usize = 5000;
        let writers: Vec<_> = (0..2u64)
            .map(|i| {
                let w = writer.try_clone().unwrap();
                std::thread::spawn(move || {
                    let method = CancelMethod::NotifyThenTerminate {
                        terminate_delay: Duration::from_secs(10 + i),
                    };
                    for _ in 0..N {
                        send_helper_cancel_command(&w, Some(TOKEN), None, Some(&method));
                    }
                })
            })
            .collect();
        drop(writer);
        let lines = std::thread::spawn(move || {
            std::io::BufReader::new(reader)
                .lines()
                .map(Result::unwrap)
                .collect::<Vec<_>>()
        });
        for w in writers {
            w.join().unwrap();
        }
        let lines = lines.join().unwrap();
        assert_eq!(lines.len(), 2 * N);
        for line in &lines {
            serde_json::from_str::<crate::helper_protocol::Command>(line)
                .unwrap_or_else(|e| panic!("mixed cancel line {line:?}: {e}"));
        }
    }

    /// The test seam makes `clone_cancel_writer`'s dup fail.
    #[test]
    fn clone_cancel_writer_honours_the_test_seam() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (mut s, _path) = session(&tmp, None);
        assert!(s.clone_cancel_writer().is_some());
        s.fail_cancel_pipe_dup_for_test();
        assert!(s.clone_cancel_writer().is_none());
    }
}

#[cfg(test)]
mod embedded_files_anchor_tests {
    use super::*;

    fn session_in(tmp: &tempfile::TempDir) -> Session {
        Session::with_config(SessionConfig {
            limits: Default::default(),
            session_id: "anchor-test".into(),
            job_parameter_values: Default::default(),
            session_root_directory: Some(tmp.path().to_path_buf()),
            path_mapping_rules: None,
            retain_working_dir: false,
            callback: None,
            os_env_vars: None,
            user: None,
            profile: None,
            cancel_token: None,
            debug_collect_stdout: false,
            echo_openjd_directives: true,
            sticky_bit_policy: crate::tempdir::StickyBitPolicy::Disabled,
        })
        .unwrap()
    }

    #[test]
    fn session_with_config_opens_the_files_directory_anchor() {
        let tmp = tempfile::TempDir::new().unwrap();
        let session = session_in(&tmp);

        #[cfg(unix)]
        assert!(session.files_directory_anchor.is_some());
        #[cfg(not(unix))]
        assert!(session.files_directory_anchor.is_none());
    }

    /// A session-created materializer keeps the anchor from
    /// `Session::with_config`. Removing that directory, with or without a
    /// replacement at its pathname, fails the task with `ENOENT` instead of
    /// making a runner open the pathname again. On Linux the error also
    /// carries the removed-anchor diagnostic.
    #[cfg(unix)]
    #[tokio::test]
    async fn session_task_fails_closed_after_its_files_directory_is_removed() {
        use openjd_expr::format_string::FormatString;
        use openjd_model::job::{Action, EmbeddedFile, StepActions};
        use openjd_model::types::FileType;

        for recreate_path in [false, true] {
            let root = tempfile::TempDir::new().unwrap();
            let mut session = session_in(&root);
            let files = session.files_directory().to_path_buf();
            let path = files.join("script.sh");
            std::fs::remove_dir(&files).unwrap();
            if recreate_path {
                std::fs::create_dir(&files).unwrap();
            }
            let script = StepScript {
                let_bindings: None,
                actions: StepActions {
                    on_run: Action {
                        command: FormatString::new("true").unwrap(),
                        args: None,
                        timeout: None,
                        cancelation: None,
                    },
                },
                embedded_files: Some(vec![EmbeddedFile {
                    name: "Script".to_string(),
                    file_type: FileType::Text,
                    filename: Some("script.sh".to_string()),
                    data: Some(FormatString::new("safe").unwrap()),
                    runnable: None,
                    end_of_line: None,
                }]),
            };

            let error = session
                .run_task("Step", &script, None, None, None)
                .await
                .unwrap_err();

            let enoent = std::io::Error::from_raw_os_error(nix::libc::ENOENT);
            // Only Linux reports the removal through the anchor, so only
            // there does the error explain it. Elsewhere it is the ENOENT.
            let expected = if cfg!(target_os = "linux") {
                format!(
                    "Failed to write embedded file 'Script': could not open embedded file '{}': the anchored embedded-files directory '{}' was removed; refusing to reopen that pathname because it may have been replaced: {enoent}",
                    path.display(),
                    files.display()
                )
            } else {
                format!("Failed to write embedded file 'Script': {enoent}")
            };
            assert_eq!(error.to_string(), expected, "recreate_path={recreate_path}");
            if recreate_path {
                assert_eq!(std::fs::read_dir(&files).unwrap().count(), 0);
            }
            session.cleanup();
        }
    }

    /// `Session::with_config` reports a failed anchor open as
    /// `SessionError::TempDir` for the embedded-files directory, with the
    /// kind of the original error and a reason that says the open failed.
    #[cfg(unix)]
    #[test]
    fn files_directory_anchor_error_names_the_directory_and_the_failed_open() {
        let files_directory = std::path::Path::new("/session/embedded_files1234");

        let error = files_directory_anchor_error(
            files_directory,
            std::io::Error::from_raw_os_error(nix::libc::EMFILE),
            &[],
        );

        assert_eq!(
            error.to_string(),
            format!(
                "Failed to create temp directory in /session/embedded_files1234: could not open the embedded-files directory: {}",
                std::io::Error::from_raw_os_error(nix::libc::EMFILE)
            )
        );
        match error {
            SessionError::TempDir { path, source } => {
                assert_eq!(path, files_directory);
                assert_eq!(
                    source.kind(),
                    std::io::Error::from_raw_os_error(nix::libc::EMFILE).kind()
                );
                let original = std::error::Error::source(&source)
                    .and_then(|source| source.downcast_ref::<std::io::Error>())
                    .expect("the source chain reaches the original error");
                assert_eq!(original.raw_os_error(), Some(nix::libc::EMFILE));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    /// After a failed anchor open, `Session::with_config` removes the files
    /// directory, then the working directory. A directory it cannot remove,
    /// here because each still holds an entry, is logged as a cleanup
    /// failure and named in the error's message, the anchor error stays the
    /// source, and neither guard's `Drop` removes the directory afterwards.
    #[cfg(unix)]
    #[test]
    fn a_failed_anchor_open_reports_the_session_directories_it_cannot_remove() {
        testing_logger::setup();
        let root = tempfile::TempDir::new().unwrap();
        let working_dir =
            crate::tempdir::TempDir::new(Some(root.path()), Some("w-"), None).unwrap();
        let files_dir =
            crate::tempdir::TempDir::new(Some(working_dir.path()), Some("embedded_files"), None)
                .unwrap();
        let working_path = working_dir.path().to_path_buf();
        let files_path = files_dir.path().to_path_buf();
        std::fs::write(files_path.join("left-behind"), "x").unwrap();
        let emfile = std::io::Error::from_raw_os_error(nix::libc::EMFILE);
        let not_empty = std::io::Error::from_raw_os_error(nix::libc::ENOTEMPTY);

        let error = remove_session_directories_after_a_failed_anchor_open(
            "session-1",
            working_dir,
            files_dir,
            std::io::Error::from_raw_os_error(nix::libc::EMFILE),
        );

        assert_eq!(
            error.to_string(),
            format!(
                "Failed to create temp directory in {files}: could not open the embedded-files directory (cleanup after the failure could not remove {files}: {not_empty}; {working}: {not_empty}): {emfile}",
                files = files_path.display(),
                working = working_path.display(),
            )
        );
        match &error {
            SessionError::TempDir { path, source } => {
                assert_eq!(path, &files_path);
                assert_eq!(source.kind(), emfile.kind());
                let original = std::error::Error::source(source)
                    .and_then(|source| source.downcast_ref::<std::io::Error>())
                    .expect("the source chain reaches the original error");
                assert_eq!(original.raw_os_error(), Some(nix::libc::EMFILE));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        let not_empty_text = crate::tempdir::os_error_text(&not_empty);
        testing_logger::validate(|logs| {
            let bodies: Vec<&str> = logs.iter().map(|log| log.body.as_str()).collect();
            assert_eq!(
                bodies,
                [
                    format!(
                        "Files within temporary directory {} could not be deleted: {not_empty_text}",
                        files_path.display()
                    ),
                    format!(
                        "Files within temporary directory {} could not be deleted: {not_empty_text}",
                        working_path.display()
                    ),
                ]
            );
            assert!(logs.iter().all(|log| log.level == log::Level::Error));
        });
        // The guards were disarmed, so dropping them removed nothing.
        assert!(files_path.join("left-behind").exists());
        std::fs::remove_dir_all(&working_path).unwrap();
    }

    /// One log record as [`KeyValueLogger`] keeps it.
    #[cfg(unix)]
    #[derive(Debug, Clone, PartialEq)]
    struct KeptRecord {
        level: log::Level,
        session_id: Option<String>,
        message: String,
    }

    /// The records [`KeyValueLogger`] has kept.
    #[cfg(unix)]
    static KEPT_RECORDS: std::sync::Mutex<Vec<KeptRecord>> = std::sync::Mutex::new(Vec::new());

    /// A logger that keeps each record's `session_id` key, which
    /// `testing_logger` does not capture.
    #[cfg(unix)]
    struct KeyValueLogger;

    #[cfg(unix)]
    impl log::Log for KeyValueLogger {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }

        fn log(&self, record: &log::Record) {
            /// Reads the `session_id` key of a record.
            struct SessionId(Option<String>);
            impl<'kvs> log::kv::VisitSource<'kvs> for SessionId {
                fn visit_pair(
                    &mut self,
                    key: log::kv::Key<'kvs>,
                    value: log::kv::Value<'kvs>,
                ) -> Result<(), log::kv::Error> {
                    if key.as_str() == "session_id" {
                        self.0 = Some(value.to_string());
                    }
                    Ok(())
                }
            }
            let mut session_id = SessionId(None);
            record
                .key_values()
                .visit(&mut session_id)
                .expect("the visitor accepts every pair");
            KEPT_RECORDS.lock().unwrap().push(KeptRecord {
                level: record.level(),
                session_id: session_id.0,
                message: record.args().to_string(),
            });
        }

        fn flush(&self) {}
    }

    /// After a failed anchor open, `Session::with_config` logs each
    /// directory it cannot remove with the session's id, which every
    /// session log record carries (logging.md). Just before the anchor open,
    /// the test moves the embedded-files directory aside and puts a symbolic
    /// link at its path, so the open fails, the link cannot be removed as a
    /// directory, and the working directory is not empty. A process has one
    /// logger, and this test binary's other tests install `testing_logger`,
    /// which drops key-value pairs, so the test runs itself again as a child
    /// process that installs [`KeyValueLogger`].
    #[cfg(unix)]
    #[test]
    fn a_failed_anchor_open_logs_each_cleanup_failure_with_the_session_id() {
        const CHILD_MARKER: &str =
            "OPENJD_TEST_CHILD_LOGS_CLEANUP_FAILURES_AFTER_A_FAILED_ANCHOR_OPEN";
        const TEST_NAME: &str = "session::embedded_files_anchor_tests::a_failed_anchor_open_logs_each_cleanup_failure_with_the_session_id";

        if std::env::var_os(CHILD_MARKER).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST_NAME, "--nocapture"])
                .env(CHILD_MARKER, "1")
                .status()
                .unwrap();
            assert!(status.success(), "the re-executed child failed: {status}");
            return;
        }

        log::set_logger(&KeyValueLogger).expect("the child process installs the only logger");
        log::set_max_level(log::LevelFilter::Trace);
        let root = tempfile::TempDir::new().unwrap();
        let replace = |files_directory: &Path| {
            let held = files_directory.with_file_name("embedded_files.held");
            std::fs::rename(files_directory, &held).unwrap();
            std::os::unix::fs::symlink(&held, files_directory).unwrap();
        };

        let result = crate::embedded_files::test_support::with_before_session_anchor_open_for_test(
            replace,
            || {
                Session::with_config(SessionConfig {
                    limits: Default::default(),
                    session_id: "session-under-test".into(),
                    job_parameter_values: Default::default(),
                    session_root_directory: Some(root.path().to_path_buf()),
                    path_mapping_rules: None,
                    retain_working_dir: false,
                    callback: None,
                    os_env_vars: None,
                    user: None,
                    profile: None,
                    cancel_token: None,
                    debug_collect_stdout: false,
                    echo_openjd_directives: true,
                    sticky_bit_policy: crate::tempdir::StickyBitPolicy::Disabled,
                })
            },
        );

        let files_directory = match result {
            Ok(_) => panic!("with_config must fail when the anchor open fails"),
            Err(SessionError::TempDir { path, .. }) => path,
            Err(other) => panic!("unexpected error: {other}"),
        };
        let working_directory = files_directory.parent().unwrap().to_path_buf();
        // Each removal fails again the same way, which gives the reasons the
        // records must name.
        let reason = |directory: &Path| {
            let error = std::fs::remove_dir(directory).unwrap_err();
            crate::tempdir::os_error_text(&error)
        };
        let expected = [&files_directory, &working_directory].map(|directory| KeptRecord {
            level: log::Level::Error,
            session_id: Some("session-under-test".to_string()),
            message: format!(
                "Files within temporary directory {} could not be deleted: {}",
                directory.display(),
                reason(directory)
            ),
        });
        let kept: Vec<KeptRecord> = KEPT_RECORDS
            .lock()
            .unwrap()
            .iter()
            .filter(|record| {
                record
                    .message
                    .starts_with("Files within temporary directory")
            })
            .cloned()
            .collect();
        assert_eq!(kept, expected);
    }

    /// A cross-user `Session::with_config` gives the session's directories
    /// their group access through `/proc/self/fd` on Linux, so without the
    /// proc filesystem it fails with `SessionError::PathPermissions` for the
    /// working directory, before it starts a helper.
    #[cfg(target_os = "linux")]
    #[test]
    fn session_with_config_cross_user_fails_without_the_proc_filesystem() {
        let tmp = tempfile::TempDir::new().unwrap();
        let missing_proc_fd_directory = tmp.path().join("no-proc").join("self").join("fd");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
            .unwrap()
            .expect("the process group must have a name");
        let user: Arc<dyn SessionUser> = Arc::new(
            crate::session_user::FakeSessionUser::with_group(&group.name),
        );

        let result = crate::embedded_files::test_support::with_proc_fd_directory_for_test(
            &missing_proc_fd_directory,
            || {
                Session::with_config(SessionConfig {
                    limits: Default::default(),
                    session_id: "anchor-test".into(),
                    job_parameter_values: Default::default(),
                    session_root_directory: Some(root.clone()),
                    path_mapping_rules: None,
                    retain_working_dir: false,
                    callback: None,
                    os_env_vars: None,
                    user: Some(user),
                    profile: None,
                    cancel_token: None,
                    debug_collect_stdout: false,
                    echo_openjd_directives: true,
                    sticky_bit_policy: crate::tempdir::StickyBitPolicy::Disabled,
                })
            },
        );

        let error = match result {
            Ok(_) => panic!("a cross-user session must not start without the proc filesystem"),
            Err(error) => error,
        };
        let working_directories: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(working_directories.len(), 1, "{working_directories:?}");
        assert!(matches!(error, SessionError::PathPermissions { .. }));
        crate::embedded_files::test_support::assert_missing_proc_fd_directory_message(
            &error.to_string(),
            &working_directories[0],
            &missing_proc_fd_directory,
        );
    }

    /// The session's runner-built materializers must use the anchor opened by
    /// `Session::with_config`, not a fresh path lookup at write time.
    #[cfg(unix)]
    #[test]
    fn session_runners_write_through_the_long_lived_anchor() {
        use openjd_expr::format_string::FormatString;
        use openjd_model::job::EmbeddedFile;
        use openjd_model::types::FileType;
        use std::fs;
        use std::os::unix::fs::symlink;

        let tmp = tempfile::TempDir::new().unwrap();
        let session = session_in(&tmp);
        let embedded = session.files_directory().to_path_buf();
        let held = tmp.path().join("embedded_files.held");
        let victim = tmp.path().join("victim");
        fs::create_dir(&victim).unwrap();

        // Replace the directory pathname after the session opened its anchor.
        fs::rename(&embedded, &held).unwrap();
        symlink(&victim, &embedded).unwrap();

        let runners = [
            (
                "step.sh",
                session
                    .new_step_script_runner()
                    .new_embedded_files_materializer(),
            ),
            (
                "env.sh",
                session
                    .new_environment_script_runner()
                    .new_embedded_files_materializer(),
            ),
        ];
        for (filename, mut files) in runners {
            let file = EmbeddedFile {
                name: filename.to_string(),
                file_type: FileType::Text,
                filename: Some(filename.to_string()),
                data: Some(FormatString::new("safe").unwrap()),
                runnable: None,
                end_of_line: None,
            };
            let mut symtab = SymbolTable::new();
            files.allocate_file_paths(&[file], &mut symtab).unwrap();

            files.write_file_contents(&symtab, None).unwrap();

            assert_eq!(fs::read_to_string(held.join(filename)).unwrap(), "safe");
            assert!(!victim.join(filename).exists());
        }
    }

    /// The wrap-environment file cache and the wrapped inner scope build their
    /// own materializers, which must also use the session's anchor.
    #[cfg(unix)]
    #[test]
    fn session_wrap_materializers_write_through_the_long_lived_anchor() {
        use openjd_expr::format_string::FormatString;
        use openjd_model::job::EmbeddedFile;
        use openjd_model::types::FileType;
        use std::fs;

        let tmp = tempfile::TempDir::new().unwrap();
        let mut session = session_in(&tmp);
        let embedded = session.files_directory().to_path_buf();
        let held = tmp.path().join("embedded_files.held");
        let replacement = tmp.path().join("replacement");
        fs::create_dir(&replacement).unwrap();
        let file = |filename: &str| EmbeddedFile {
            name: filename.replace('.', "_"),
            file_type: FileType::Text,
            filename: Some(filename.to_string()),
            data: Some(FormatString::new("safe").unwrap()),
            runnable: None,
            end_of_line: None,
        };

        // Swap a real directory into the pathname after the session opened its
        // anchor. `O_NOFOLLOW` does not reject a directory, so only the anchor
        // keeps the writes in the original directory.
        fs::rename(&embedded, &held).unwrap();
        fs::rename(&replacement, &embedded).unwrap();

        let wrap_env_id = "wrap-env".to_string();
        let mut symtab = SymbolTable::new();
        session
            .ensure_wrap_env_files(&wrap_env_id, Some(&[file("wrap.sh")]), &mut symtab)
            .unwrap();
        session
            .write_wrap_env_file_contents(&wrap_env_id, &symtab, None)
            .unwrap();
        session
            .build_wrapped_inner_scope(
                EmbeddedFilesScope::Step,
                None,
                Some(&[file("inner.sh")]),
                &SymbolTable::new(),
                None,
            )
            .unwrap();

        assert_eq!(fs::read_to_string(held.join("wrap.sh")).unwrap(), "safe");
        assert_eq!(fs::read_to_string(held.join("inner.sh")).unwrap(), "safe");
        assert_eq!(fs::read_dir(&embedded).unwrap().count(), 0);
    }
}
