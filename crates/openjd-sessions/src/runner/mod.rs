// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Script runners for environment and step actions.

pub mod env_script;
pub mod step_script;

use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use openjd_expr::function_library::FunctionLibrary;
use openjd_expr::ExprValue;
use openjd_model::job::Action;
use openjd_model::job::CancelationMode;
use openjd_model::symbol_table::SymbolTable;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::action::ActionMessage;
use crate::action::ActionState;
use crate::action_filter::ActionFilter;
use crate::error::SessionError;
use crate::logging::log_subsection_banner;
use crate::session_user::SessionUser;
use crate::subprocess::{run_subprocess, SubprocessConfig, SubprocessResult};

/// Method for canceling a running action.
///
/// ```
/// use openjd_sessions::CancelMethod;
/// use std::time::Duration;
///
/// let method = CancelMethod::NotifyThenTerminate {
///     terminate_delay: Duration::from_secs(30),
/// };
/// assert!(matches!(method, CancelMethod::NotifyThenTerminate { .. }));
/// ```
#[derive(Debug, Clone)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub enum CancelMethod {
    /// Immediately terminate via SIGKILL.
    Terminate,
    /// Send SIGTERM, wait for grace period, then SIGKILL.
    NotifyThenTerminate { terminate_delay: Duration },
}

impl std::fmt::Display for CancelMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Terminate => write!(f, "Terminate"),
            Self::NotifyThenTerminate { terminate_delay } => {
                write!(f, "NotifyThenTerminate({}s)", terminate_delay.as_secs())
            }
        }
    }
}

/// State of a script runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub enum ScriptRunnerState {
    Ready,
    Running,
    Canceling,
    Canceled,
    Timeout,
    Failed,
    Success,
}

impl std::fmt::Display for ScriptRunnerState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ready => write!(f, "Ready"),
            Self::Running => write!(f, "Running"),
            Self::Canceling => write!(f, "Canceling"),
            Self::Canceled => write!(f, "Canceled"),
            Self::Timeout => write!(f, "Timeout"),
            Self::Failed => write!(f, "Failed"),
            Self::Success => write!(f, "Success"),
        }
    }
}

/// Shared infrastructure for script runners.
///
/// Both `EnvironmentScriptRunner` and `StepScriptRunner` compose this struct
/// to avoid duplicating constructor, builder, cancel/state, and subprocess
/// execution logic.
pub(crate) struct ScriptRunnerBase {
    pub state: ScriptRunnerState,
    pub cancel_token: CancellationToken,
    pub cancel_request_rx: Option<tokio::sync::watch::Receiver<Option<Duration>>>,
    pub session_id: String,
    pub working_directory: PathBuf,
    pub files_directory: PathBuf,
    /// The files directory anchor for `files_directory`, which
    /// [`crate::Session::with_config`] opens on POSIX and passes to the
    /// runners it builds. `None` on other platforms, in sessions built by
    /// `Session::new_for_test`, and for runners built with the public
    /// `EnvironmentScriptRunner::new` or `StepScriptRunner::new`. A
    /// materializer without an anchor opens its own when it allocates its
    /// first file.
    pub files_directory_anchor: Option<Arc<File>>,
    pub helpers_directory: Option<PathBuf>,
    pub user: Option<Arc<dyn SessionUser>>,
    pub redactions_enabled: bool,
    pub initial_redacted_values: Vec<String>,
    pub debug_collect_stdout: bool,
    /// Whether to echo `openjd_*` directive lines to the log. See
    /// [`crate::session::SessionConfig::echo_openjd_directives`]. Defaults
    /// to `true` to match the Python reference implementation.
    pub echo_openjd_directives: bool,
    /// Caller-policy caps and evaluation budgets enforced during action
    /// resolution. See [`crate::session::SessionConfig::limits`].
    pub limits: crate::limits::SessionLimits,
    #[cfg(unix)]
    pub helper: Option<crate::cross_user_helper::CrossUserHelper>,
    #[cfg(windows)]
    pub helper: Option<crate::cross_user_helper::CrossUserHelperWin>,
    /// The action's [`crate::cross_user_helper::HelperRunGate`], set with
    /// `helper`, so a cancel that arrives before the helper's Run command is
    /// written right after it.
    pub helper_run_gate: Option<Arc<crate::cross_user_helper::HelperRunGate>>,
}

impl ScriptRunnerBase {
    pub fn new(
        session_id: &str,
        working_directory: PathBuf,
        files_directory: PathBuf,
        user: Option<Arc<dyn SessionUser>>,
    ) -> Self {
        Self {
            state: ScriptRunnerState::Ready,
            cancel_token: CancellationToken::new(),
            cancel_request_rx: None,
            session_id: session_id.to_string(),
            working_directory,
            files_directory,
            files_directory_anchor: None,
            helpers_directory: None,
            user,
            redactions_enabled: false,
            initial_redacted_values: Vec::new(),
            debug_collect_stdout: false,
            echo_openjd_directives: true,
            limits: crate::limits::SessionLimits::default(),
            helper: None,
            helper_run_gate: None,
        }
    }

    /// Use the session's files directory anchor.
    pub(crate) fn with_files_directory_anchor(mut self, anchor: Option<Arc<File>>) -> Self {
        self.files_directory_anchor = anchor;
        self
    }

    /// Build a new embedded-file materializer for `scope`, wired to this
    /// runner's user, limits, and files directory anchor.
    pub(crate) fn new_embedded_files_materializer(
        &self,
        scope: crate::embedded_files::EmbeddedFilesScope,
    ) -> crate::embedded_files::EmbeddedFiles {
        crate::embedded_files::EmbeddedFiles::for_session(
            scope,
            self.files_directory.clone(),
            &self.session_id,
            self.user.clone(),
            self.limits,
            self.files_directory_anchor.clone(),
        )
    }

    /// Run a resolved action as a subprocess, updating runner state.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_action(
        &mut self,
        action: &Action,
        symtab: &SymbolTable,
        library: Option<&FunctionLibrary>,
        env_vars: &HashMap<String, Option<String>>,
        message_tx: mpsc::UnboundedSender<ActionMessage>,
        default_timeout: Option<Duration>,
        default_cancel_period: Duration,
    ) -> Result<SubprocessResult, SessionError> {
        self.state = ScriptRunnerState::Running;
        log_subsection_banner(&self.session_id, "Phase: Running action");
        let args = resolve_action_args(action, symtab, library, &self.limits)?;
        let timeout =
            resolve_action_timeout(action, symtab, library, &self.limits, default_timeout)?;
        let cancel_method = cancel_method_for_action(
            &action.cancelation,
            symtab,
            library,
            &self.limits,
            default_cancel_period,
        )?;
        let config = SubprocessConfig {
            args,
            env_vars: env_vars.clone(),
            working_dir: Some(self.working_directory.clone()),
            timeout,
            user: self.user.clone(),
            cancel_method,
            cancel_request_rx: self.cancel_request_rx.clone(),
            debug_collect_stdout: self.debug_collect_stdout,
        };
        let mut filter = ActionFilter::new(
            &self.session_id,
            self.echo_openjd_directives,
            self.redactions_enabled,
        );
        filter.add_redacted_values(&self.initial_redacted_values);

        if let Some(ref mut helper) = self.helper {
            let result = crate::cross_user_helper::run_via_helper(
                helper,
                &config,
                &mut filter,
                &self.session_id,
                message_tx,
                self.helper_run_gate.as_deref(),
                &self.cancel_token,
            )
            .await?;
            self.state = state_from_action(result.state);
            return Ok(result);
        }

        let result = run_subprocess(
            config,
            &mut filter,
            &self.session_id,
            message_tx,
            self.cancel_token.clone(),
        )
        .await?;

        self.state = state_from_action(result.state);
        Ok(result)
    }
}

/// The target type `t?` (`t | nulltype`) of an optional field, for a
/// scalar `t`.
///
/// `t?` is 2 deep, far below
/// [`MAX_TYPE_DEPTH`](openjd_expr::MAX_TYPE_DEPTH), so the union cannot
/// fail and the panic is unreachable.
fn nullable(t: openjd_expr::ExprType) -> openjd_expr::ExprType {
    openjd_expr::ExprType::union(vec![t, openjd_expr::ExprType::NULLTYPE])
        .expect("a scalar's `t | nulltype` is 2 deep, far below MAX_TYPE_DEPTH")
}

fn state_from_action(action_state: ActionState) -> ScriptRunnerState {
    match action_state {
        ActionState::Success => ScriptRunnerState::Success,
        ActionState::Canceled => ScriptRunnerState::Canceled,
        ActionState::Timeout => ScriptRunnerState::Timeout,
        _ => ScriptRunnerState::Failed,
    }
}

/// An action's `<Cancelation>` with every format string resolved — the
/// run-time counterpart of [`CancelationMode`].
///
/// # What is the problem this solves?
///
/// Format strings are normally delay-processed: the parser stores "this is
/// a format string" and the value resolves right before the action runs.
/// But a cancelation's `mode` is the *schema selector* — the parser needs
/// it to know which object shape it is reading — while a forwarded value
/// like `mode: "{{WrappedAction.Cancelation.Mode}}"` (RFC 0008 round-trip
/// forwarding) only exists at run time. The model therefore carries such a
/// mode as [`CancelationMode::DeferredMode`], and *this* type is where the
/// deferred decision finally lands: right before the action launches, when
/// the symbol table has the `WrappedAction.*` values, the mode expression
/// resolves to `"TERMINATE"`, `"NOTIFY_THEN_TERMINATE"`, or null — and a
/// null mode means the whole cancelation object is treated as never
/// declared (the runtime default applies).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EffectiveCancelation {
    /// No `<Cancelation>` declared, or a deferred mode that resolved to
    /// null. Canceled with the runtime default (terminate).
    Undeclared,
    Terminate,
    NotifyThenTerminate {
        /// `None` when the field was omitted or its whole-field expression
        /// resolved to null — the caller applies the positional schema
        /// default (120 for a task's onRun, 30 otherwise).
        notify_period_seconds: Option<i64>,
    },
}

/// Resolve an action's cancelation config against the symbol table,
/// deciding a deferred (format-string) mode and resolving any
/// notifyPeriodInSeconds format string to its numeric value.
pub(crate) fn resolve_effective_cancelation(
    cancelation: &Option<CancelationMode>,
    symtab: &SymbolTable,
    library: Option<&FunctionLibrary>,
    limits: &crate::limits::SessionLimits,
) -> Result<EffectiveCancelation, SessionError> {
    match cancelation {
        None => Ok(EffectiveCancelation::Undeclared),
        Some(CancelationMode::Terminate) => Ok(EffectiveCancelation::Terminate),
        Some(CancelationMode::NotifyThenTerminate {
            notify_period_in_seconds,
        }) => Ok(EffectiveCancelation::NotifyThenTerminate {
            notify_period_seconds: resolve_notify_period_seconds(
                notify_period_in_seconds.as_ref(),
                symtab,
                library,
                limits,
            )?,
        }),
        Some(CancelationMode::DeferredMode {
            mode,
            notify_period_in_seconds,
        }) => {
            // Single whole-field expressions resolve with target type
            // `string?` (Template Schemas §5.3, FEATURE_BUNDLE_1 deferred
            // mode): a null result drops the whole cancelation object.
            let target = nullable(openjd_expr::ExprType::STRING);
            let value = mode
                .resolve_with(
                    symtab,
                    &crate::limits::fs_options(library, limits).with_target_type(&target),
                )
                .map_err(|e| SessionError::FormatString {
                    context: "cancelation mode".into(),
                    reason: e.to_string(),
                })?;
            match value {
                openjd_expr::ExprValue::Null => {
                    // Null mode drops the ENTIRE cancelation object: mode is
                    // the object's required discriminator, so an "omitted"
                    // mode cannot leave a partial object behind. The action
                    // behaves exactly as if no <Cancelation> were declared.
                    Ok(EffectiveCancelation::Undeclared)
                }
                openjd_expr::ExprValue::String(s) if s == "TERMINATE" => {
                    // Post-resolution the object must validate against the
                    // resolved variant's shape: TERMINATE admits no notify
                    // period, so a non-null period is an error.
                    let period = resolve_notify_period_seconds(
                        notify_period_in_seconds.as_ref(),
                        symtab,
                        library,
                        limits,
                    )?;
                    if period.is_some() {
                        return Err(SessionError::FormatString {
                            context: "cancelation mode".into(),
                            reason: "mode resolved to TERMINATE, which does not accept \
                                     notifyPeriodInSeconds"
                                .into(),
                        });
                    }
                    Ok(EffectiveCancelation::Terminate)
                }
                openjd_expr::ExprValue::String(s) if s == "NOTIFY_THEN_TERMINATE" => {
                    Ok(EffectiveCancelation::NotifyThenTerminate {
                        notify_period_seconds: resolve_notify_period_seconds(
                            notify_period_in_seconds.as_ref(),
                            symtab,
                            library,
                            limits,
                        )?,
                    })
                }
                other => Err(SessionError::FormatString {
                    context: "cancelation mode".into(),
                    reason: format!(
                        "must resolve to TERMINATE, NOTIFY_THEN_TERMINATE, or null; got {other:?}"
                    ),
                }),
            }
        }
    }
}

/// Determine the cancel method from an action's cancelation field,
/// resolving format strings (a deferred mode, or a FEATURE_BUNDLE_1
/// notifyPeriodInSeconds) against the symbol table.
pub(crate) fn cancel_method_for_action(
    cancelation: &Option<CancelationMode>,
    symtab: &SymbolTable,
    library: Option<&FunctionLibrary>,
    limits: &crate::limits::SessionLimits,
    default_notify_period: Duration,
) -> Result<CancelMethod, SessionError> {
    Ok(
        match resolve_effective_cancelation(cancelation, symtab, library, limits)? {
            EffectiveCancelation::Undeclared | EffectiveCancelation::Terminate => {
                CancelMethod::Terminate
            }
            EffectiveCancelation::NotifyThenTerminate {
                notify_period_seconds,
            } => CancelMethod::NotifyThenTerminate {
                terminate_delay: notify_period_seconds
                    .map(|n| Duration::from_secs(n as u64))
                    .unwrap_or(default_notify_period),
            },
        },
    )
}

/// Resolve an Action's timeout field to a Duration, falling back to a default.
///
/// A single whole-field expression resolves with target type `int?` per
/// Template Schemas §5 (a `null` result means "not provided", and values
/// like `{{ 120.0 }}` or `{{ '120' }}` coerce to the int they denote). A
/// multi-segment format string concatenates to a string and is parsed as
/// a positive integer.
pub(crate) fn resolve_action_timeout(
    action: &Action,
    symtab: &SymbolTable,
    library: Option<&FunctionLibrary>,
    limits: &crate::limits::SessionLimits,
    default: Option<Duration>,
) -> Result<Option<Duration>, SessionError> {
    match &action.timeout {
        Some(fmt) => {
            let target = nullable(openjd_expr::ExprType::INT);
            let value = fmt
                .resolve_with(
                    symtab,
                    &crate::limits::fs_options(library, limits).with_target_type(&target),
                )
                .map_err(|e| SessionError::FormatString {
                    context: "timeout".into(),
                    reason: e.to_string(),
                })?;
            let secs: u64 = match value {
                // Whole-field expression resolved to null (e.g. forwarding
                // `timeout: "{{WrappedAction.Timeout}}"` when the wrapped
                // action specified no timeout): the field is treated as
                // not provided, so the positional default applies.
                openjd_expr::ExprValue::Null => return Ok(default),
                openjd_expr::ExprValue::Int(n) => {
                    // The `int?` target guarantees an integer, but not a
                    // positive one; reject non-positive values with the
                    // interpolated value, not a Debug rendering.
                    if n <= 0 {
                        return Err(SessionError::FormatString {
                            context: "timeout".into(),
                            reason: format!("timeout must be a positive integer, got '{n}'"),
                        });
                    }
                    n as u64
                }
                // Multi-segment format strings concatenate to a string.
                openjd_expr::ExprValue::String(ref s) => match s.trim().parse::<u64>() {
                    Ok(n) if n > 0 => n,
                    _ => {
                        return Err(SessionError::FormatString {
                            context: "timeout".into(),
                            reason: format!("timeout must be a positive integer, got '{s}'"),
                        })
                    }
                },
                // Unreachable under the `int?` target; kept as a
                // defensive arm for unexpected internal states.
                other => {
                    return Err(SessionError::FormatString {
                        context: "timeout".into(),
                        reason: format!("timeout must be a positive integer, got {other:?}"),
                    })
                }
            };
            Ok(Some(Duration::from_secs(secs)))
        }
        None => Ok(default),
    }
}

/// Resolve an optional `notifyPeriodInSeconds` FormatString into an
/// optional positive integer number of seconds.
///
/// Full FormatString resolution against the supplied symbol table. The
/// field is `int?` under whole-field expression semantics (Template
/// Schemas §5.3.2): `Ok(None)` means the field was omitted or its
/// whole-field expression resolved to null — the caller applies the
/// positional schema default. Zero and negative values are rejected,
/// matching the schema's `<posinteger>` typing.
///
/// Used by both the WRAP_ACTIONS seed path (populating
/// `WrappedAction.Cancelation.NotifyPeriodInSeconds` per RFC 0008) and the
/// enforcement path (`cancel_method_for_action`), so the value a wrap
/// script *sees* is always the value the runtime *enforces*.
pub(crate) fn resolve_notify_period_seconds(
    fs: Option<&openjd_model::FormatString>,
    symtab: &SymbolTable,
    library: Option<&FunctionLibrary>,
    limits: &crate::limits::SessionLimits,
) -> Result<Option<i64>, SessionError> {
    let Some(fs) = fs else {
        return Ok(None);
    };
    // Single whole-field expressions resolve with target type `int?`
    // (Template Schemas §5.3.2); multi-segment strings concatenate and
    // are parsed below.
    let target = nullable(openjd_expr::ExprType::INT);
    let value = fs
        .resolve_with(
            symtab,
            &crate::limits::fs_options(library, limits).with_target_type(&target),
        )
        .map_err(|e| SessionError::FormatString {
            context: "notifyPeriodInSeconds".into(),
            reason: e.to_string(),
        })?;
    let n: i64 = match value {
        // Whole-field expression resolved to null: the field is treated as
        // not provided (schema defaults apply).
        openjd_expr::ExprValue::Null => return Ok(None),
        openjd_expr::ExprValue::Int(n) => n,
        openjd_expr::ExprValue::String(s) => {
            s.trim().parse().map_err(|_| SessionError::FormatString {
                context: "notifyPeriodInSeconds".into(),
                reason: format!("notifyPeriodInSeconds must be a positive integer, got '{s}'"),
            })?
        }
        other => {
            return Err(SessionError::FormatString {
                context: "notifyPeriodInSeconds".into(),
                reason: format!("notifyPeriodInSeconds must be a positive integer, got {other:?}"),
            })
        }
    };
    if n <= 0 {
        return Err(SessionError::FormatString {
            context: "notifyPeriodInSeconds".into(),
            reason: format!("notifyPeriodInSeconds must be positive, got '{n}'"),
        });
    }
    // Mirror the static validator's cap on literal values (Template
    // Schemas §5.3.2 maximum: 600): format-string values could not be
    // checked at parse time, so the resolved value is bounds-checked here.
    if n > 600 {
        return Err(SessionError::FormatString {
            context: "notifyPeriodInSeconds".into(),
            reason: format!("notifyPeriodInSeconds must not exceed 600, got '{n}'"),
        });
    }
    Ok(Some(n))
}

/// Resolve an Action's command and args into a flat argument list.
///
/// When the caller opted into
/// [`SessionLimits::max_resolved_arg_len`](crate::SessionLimits::max_resolved_arg_len),
/// the resolved command and every final argv entry (after null-skip and
/// list-flatten) are checked against it — task execution is the
/// enforcement boundary for §5.1/§5.2, which set no spec maximum but
/// acknowledge the operating system's own limit.
pub(crate) fn resolve_action_args(
    action: &Action,
    symtab: &SymbolTable,
    library: Option<&FunctionLibrary>,
    limits: &crate::limits::SessionLimits,
) -> Result<Vec<String>, SessionError> {
    let opts = crate::limits::fs_options(library, limits);
    let check_len = |context: String, s: &str| -> Result<(), SessionError> {
        if let Some(max_len) = limits.max_resolved_arg_len {
            let n = s.chars().count();
            if n > max_len {
                return Err(SessionError::FormatString {
                    context,
                    reason: format!(
                        "resolved value is {n} characters, exceeding the maximum of {max_len}."
                    ),
                });
            }
        }
        Ok(())
    };
    let command = action
        .command
        .resolve_string_with(symtab, &opts)
        .map_err(|e| SessionError::FormatString {
            context: "command".into(),
            reason: e.to_string(),
        })?;
    check_len("command".into(), &command)?;
    let mut args = vec![command];
    if let Some(arg_fmts) = &action.args {
        for (j, fs) in arg_fmts.iter().enumerate() {
            if let Ok(val) = fs.resolve_with(symtab, &opts) {
                match val {
                    ExprValue::Null => continue,
                    val if val.is_list() => {
                        if let Some(elements) = val.list_elements() {
                            for elem in &elements {
                                let s = elem.to_display_string();
                                check_len(format!("args[{j}]"), &s)?;
                                args.push(s);
                            }
                        }
                        continue;
                    }
                    val => {
                        let s = val.to_display_string();
                        check_len(format!("args[{j}]"), &s)?;
                        args.push(s);
                    }
                }
            } else {
                let s = fs.resolve_string_with(symtab, &opts).map_err(|e| {
                    SessionError::FormatString {
                        context: "argument".into(),
                        reason: e.to_string(),
                    }
                })?;
                check_len(format!("args[{j}]"), &s)?;
                args.push(s);
            }
        }
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_runner_state_display() {
        assert_eq!(ScriptRunnerState::Ready.to_string(), "Ready");
        assert_eq!(ScriptRunnerState::Running.to_string(), "Running");
        assert_eq!(ScriptRunnerState::Canceling.to_string(), "Canceling");
        assert_eq!(ScriptRunnerState::Canceled.to_string(), "Canceled");
        assert_eq!(ScriptRunnerState::Timeout.to_string(), "Timeout");
        assert_eq!(ScriptRunnerState::Failed.to_string(), "Failed");
        assert_eq!(ScriptRunnerState::Success.to_string(), "Success");
    }

    #[test]
    fn cancel_method_display() {
        assert_eq!(CancelMethod::Terminate.to_string(), "Terminate");
        assert_eq!(
            CancelMethod::NotifyThenTerminate {
                terminate_delay: Duration::from_secs(30)
            }
            .to_string(),
            "NotifyThenTerminate(30s)"
        );
    }

    fn fs(s: &str) -> openjd_model::FormatString {
        openjd_model::FormatString::new(s).unwrap()
    }

    fn action_with_timeout(timeout: &str) -> Action {
        Action {
            command: fs("echo"),
            args: None,
            timeout: Some(fs(timeout)),
            cancelation: None,
        }
    }

    #[test]
    fn timeout_nonpositive_int_reports_the_value() {
        // Under the int? target, `{{ 0 }}`, `{{ '0' }}`, and `{{ 0 - 5 }}`
        // all coerce to Int before the positivity check: the error must
        // interpolate the value, not Debug-render the ExprValue.
        let symtab = SymbolTable::default();
        for (expr, shown) in [
            ("{{ 0 }}", "'0'"),
            ("{{ '0' }}", "'0'"),
            ("{{ 0 - 5 }}", "'-5'"),
        ] {
            let err = resolve_action_timeout(
                &action_with_timeout(expr),
                &symtab,
                None,
                &Default::default(),
                None,
            )
            .unwrap_err();
            assert_eq!(
                err.to_string(),
                format!(
                    "Failed to resolve timeout: timeout must be a positive integer, got {shown}"
                ),
                "expr {expr}"
            );
        }
    }

    #[test]
    fn timeout_positive_and_null_resolve() {
        let symtab = SymbolTable::default();
        assert_eq!(
            resolve_action_timeout(
                &action_with_timeout("{{ 90 }}"),
                &symtab,
                None,
                &Default::default(),
                None
            )
            .unwrap(),
            Some(Duration::from_secs(90))
        );
        // Whole-field null: field treated as not provided, default applies.
        assert_eq!(
            resolve_action_timeout(
                &action_with_timeout("{{ null }}"),
                &symtab,
                None,
                &Default::default(),
                Some(Duration::from_secs(30))
            )
            .unwrap(),
            Some(Duration::from_secs(30))
        );
    }

    #[test]
    fn timeout_and_notify_period_ignore_white_space_around_the_number() {
        // A whole-field string coerces to the `int?` target ignoring the
        // white space around the number (Template Schemas §7.5), and a
        // multi-segment string is trimmed before it is parsed.
        let symtab = SymbolTable::default();
        for field in [
            "{{ ' 90 ' }}",
            "{{ '\\t90\\n' }}",
            " {{ 90 }} ",
            "{{ '\u{a0}90' }}",
            "\u{a0}{{ 90 }}\u{3000}",
        ] {
            assert_eq!(
                resolve_action_timeout(
                    &action_with_timeout(field),
                    &symtab,
                    None,
                    &Default::default(),
                    None
                )
                .unwrap(),
                Some(Duration::from_secs(90)),
                "{field}"
            );
            assert_eq!(
                resolve_notify_period_seconds(Some(&fs(field)), &symtab, None, &Default::default())
                    .unwrap(),
                Some(90),
                "{field}"
            );
        }
    }

    #[test]
    fn notify_period_resolves_literal_and_bounds() {
        let symtab = SymbolTable::default();
        // In-range values resolve.
        assert_eq!(
            resolve_notify_period_seconds(Some(&fs("45")), &symtab, None, &Default::default())
                .unwrap(),
            Some(45)
        );
        // Omitted field is None.
        assert_eq!(
            resolve_notify_period_seconds(None, &symtab, None, &Default::default()).unwrap(),
            None
        );
        // The Template Schemas §5.3.2 cap applies to resolved values just
        // as the static validator applies it to literals: format-string
        // values could not be checked at parse time.
        let err =
            resolve_notify_period_seconds(Some(&fs("9999")), &symtab, None, &Default::default())
                .unwrap_err();
        assert!(
            err.to_string().contains("must not exceed 600"),
            "expected cap error; got: {err}"
        );
        // Non-positive values are rejected.
        assert!(
            resolve_notify_period_seconds(Some(&fs("0")), &symtab, None, &Default::default())
                .is_err()
        );
    }

    #[test]
    fn notify_period_whole_field_null_is_none() {
        let mut symtab = SymbolTable::default();
        symtab
            .set("X", openjd_expr::ExprValue::Null)
            .expect("symtab");
        assert_eq!(
            resolve_notify_period_seconds(Some(&fs("{{X}}")), &symtab, None, &Default::default())
                .unwrap(),
            None
        );
    }

    // === SessionLimits: resolved-argument cap and budgets (run-time enforcement) ===

    fn action_with_args(command: &str, args: &[&str]) -> Action {
        Action {
            command: fs(command),
            args: Some(args.iter().map(|a| fs(a)).collect()),
            timeout: None,
            cancelation: None,
        }
    }

    fn arg_cap(n: usize) -> crate::limits::SessionLimits {
        crate::limits::SessionLimits {
            max_resolved_arg_len: Some(n),
            ..Default::default()
        }
    }

    #[test]
    fn resolved_command_over_arg_cap_rejected() {
        let symtab = SymbolTable::default();
        let action = action_with_args("{{ 'A' * 200 }}", &[]);
        let err = resolve_action_args(&action, &symtab, None, &arg_cap(100)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Failed to resolve command: resolved value is 200 characters, exceeding the maximum of 100."
        );
    }

    #[test]
    fn resolved_arg_over_cap_rejected_with_index() {
        let symtab = SymbolTable::default();
        let action = action_with_args("echo", &["ok", "{{ 'A' * 200 }}"]);
        let err = resolve_action_args(&action, &symtab, None, &arg_cap(100)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Failed to resolve args[1]: resolved value is 200 characters, exceeding the maximum of 100."
        );
    }

    #[test]
    fn flattened_list_arg_elements_each_checked() {
        // A list-valued args element flattens into one argv entry per
        // member (§5.2 / resolve_string_list semantics): the cap applies
        // to each final entry.
        let symtab = SymbolTable::default();
        let action = action_with_args("echo", &["{{ ['A' * 150] * 2 }}"]);
        let err = resolve_action_args(&action, &symtab, None, &arg_cap(100)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Failed to resolve args[0]: resolved value is 150 characters, exceeding the maximum of 100."
        );
        // Elements under the cap pass even though the list's display
        // form is over it.
        let action = action_with_args("echo", &["{{ ['A' * 90] * 3 }}"]);
        let args = resolve_action_args(&action, &symtab, None, &arg_cap(100)).unwrap();
        assert_eq!(args.len(), 4); // command + 3 flattened entries
    }

    #[test]
    fn args_at_cap_and_uncapped_pass() {
        let symtab = SymbolTable::default();
        let action = action_with_args("echo", &["{{ 'A' * 100 }}"]);
        assert!(resolve_action_args(&action, &symtab, None, &arg_cap(100)).is_ok());
        // §5.1/§5.2 set no spec maximum: no cap by default.
        let action = action_with_args("echo", &["{{ 'A' * 200 }}"]);
        assert!(resolve_action_args(&action, &symtab, None, &Default::default()).is_ok());
    }

    #[test]
    fn arg_cap_measures_characters_not_bytes() {
        // The run-time cap counts Unicode scalar values, matching the
        // validation-side checks: 100 three-byte CJK characters satisfy
        // a 100-character cap (300 UTF-8 bytes), 101 fail it.
        let symtab = SymbolTable::default();
        let action = action_with_args("echo", &[&"\u{4e16}".repeat(100)]);
        assert!(resolve_action_args(&action, &symtab, None, &arg_cap(100)).is_ok());
        let action = action_with_args("echo", &[&"\u{4e16}".repeat(101)]);
        let err = resolve_action_args(&action, &symtab, None, &arg_cap(100)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Failed to resolve args[0]: resolved value is 101 characters, exceeding the maximum of 100."
        );
    }

    #[test]
    fn session_limits_from_caller_limits_mirrors_runtime_fields() {
        // One policy value drives both stages: the conversion copies the
        // four run-time-relevant fields and ignores the rest.
        let caller = openjd_model::CallerLimits {
            max_resolved_arg_len: Some(1),
            max_resolved_data_len: Some(2),
            max_eval_memory_bytes: Some(3),
            max_eval_operations: Some(4),
            max_step_count: Some(99), // no run-time counterpart
            ..Default::default()
        };
        let session: crate::limits::SessionLimits = (&caller).into();
        assert_eq!(
            session,
            crate::limits::SessionLimits {
                max_resolved_arg_len: Some(1),
                max_resolved_data_len: Some(2),
                max_eval_memory_bytes: Some(3),
                max_eval_operations: Some(4),
                max_path_mapping_trie_bytes: None,
            }
        );
    }

    #[test]
    fn arg_evaluation_respects_memory_budget() {
        // The evaluation memory budget (the Expression Language spec's
        // lever against `'A' * N` blowups) bounds argument resolution.
        let symtab = SymbolTable::default();
        let limits = crate::limits::SessionLimits {
            max_eval_memory_bytes: Some(1000),
            ..Default::default()
        };
        let action = action_with_args("echo", &["{{ 'A' * 100000 }}"]);
        let err = resolve_action_args(&action, &symtab, None, &limits).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("exceeded limit (1000 bytes)"),
            "expected memory-budget error; got: {msg}"
        );
    }

    #[test]
    fn arg_evaluation_respects_operation_budget() {
        let symtab = SymbolTable::default();
        let limits = crate::limits::SessionLimits {
            max_eval_operations: Some(50),
            ..Default::default()
        };
        let action = action_with_args("echo", &["{{ sum([1] * 1000) }}"]);
        let err = resolve_action_args(&action, &symtab, None, &limits).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("exceeded limit (50)"),
            "expected operation-budget error; got: {msg}"
        );
    }
}
