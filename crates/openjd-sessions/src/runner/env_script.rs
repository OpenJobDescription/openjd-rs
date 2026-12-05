// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Environment script runner — handles enter/exit actions.

use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use openjd_expr::function_library::FunctionLibrary;
use openjd_model::job::{Action, Environment};
use openjd_model::symbol_table::SymbolTable;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{ScriptRunnerBase, ScriptRunnerState};
use crate::action::ActionMessage;
use crate::action::ActionState;
use crate::embedded_files::{EmbeddedFiles, EmbeddedFilesScope};
use crate::error::SessionError;
use crate::let_bindings::evaluate_let_bindings;
use crate::session_user::SessionUser;
use crate::subprocess::SubprocessResult;

/// Default timeout for environment exit actions (5 minutes), matching Python's _ENV_EXIT_DEFAULT_TIMEOUT.
///
/// `pub(crate)` because the session's RFC 0008 wrap dispatch applies the
/// same default to `onWrapEnvExit` (Template Schemas §5 timeout defaults
/// table assigns the wrap-exit hook the same 300-second default as
/// `onExit`, so sessions always tear down in bounded time).
pub(crate) const ENV_EXIT_DEFAULT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct EnvironmentScriptRunner {
    base: ScriptRunnerBase,
}

impl EnvironmentScriptRunner {
    /// Create a runner for an environment's script in `working_directory`
    /// that writes its embedded files into `files_directory`. The public
    /// runner can execute its actions only as the process user.
    ///
    /// On POSIX, `user` configures the group and mode of embedded files when
    /// it is not the process user. On Windows this low-level runner does not
    /// apply a DACL from `user`; access comes from the caller-supplied files
    /// directory and its inheritance. The public constructor cannot attach
    /// the crate-private cross-user helper, so an action that reaches
    /// subprocess dispatch fails with [`SessionError::Runtime`] and says that
    /// cross-user execution requires the helper. Use
    /// [`Session::with_config`](crate::Session::with_config) to execute actions
    /// as another user. A `user` that represents the process user runs without
    /// a helper.
    ///
    /// Each action allocates the embedded files with
    /// [`EmbeddedFiles::allocate_file_paths`], so `files_directory` must be
    /// absolute: on every platform, a relative one fails the action at the
    /// first embedded file with [`SessionError::EmbeddedFile`]. On POSIX, a
    /// missing `files_directory` is created at the first embedded file, and
    /// a symbolic link at its final component, or a directory the process
    /// cannot read (unless it can bypass permission checks), fails the action
    /// with [`SessionError::EmbeddedFile`] too.
    pub fn new(
        session_id: &str,
        working_directory: PathBuf,
        files_directory: PathBuf,
        user: Option<Arc<dyn SessionUser>>,
    ) -> Self {
        Self {
            base: ScriptRunnerBase::new(session_id, working_directory, files_directory, user),
        }
    }

    /// Use the session's files directory anchor.
    pub(crate) fn with_files_directory_anchor(mut self, anchor: Option<Arc<File>>) -> Self {
        self.base = self.base.with_files_directory_anchor(anchor);
        self
    }

    /// Build a new materializer for this runner's environment embedded files.
    pub(crate) fn new_embedded_files_materializer(&self) -> EmbeddedFiles {
        self.base
            .new_embedded_files_materializer(EmbeddedFilesScope::Env)
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn with_redactions(mut self, enabled: bool) -> Self {
        self.base.redactions_enabled = enabled;
        self
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn with_debug_collect_stdout(mut self, collect: bool) -> Self {
        self.base.debug_collect_stdout = collect;
        self
    }

    /// Whether to echo `openjd_*` directive lines (e.g. `openjd_progress`,
    /// `openjd_status`, `openjd_env`, …) to the log. Defaults to `true`.
    /// See [`crate::session::SessionConfig::echo_openjd_directives`].
    pub fn with_echo_openjd_directives(mut self, echo: bool) -> Self {
        self.base.echo_openjd_directives = echo;
        self
    }

    /// Caller-policy caps and evaluation budgets enforced during action
    /// resolution. See [`crate::session::SessionConfig::limits`].
    pub fn with_limits(mut self, limits: crate::limits::SessionLimits) -> Self {
        self.base.limits = limits;
        self
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn with_initial_redacted_values(mut self, values: Vec<String>) -> Self {
        self.base.initial_redacted_values = values;
        self
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn with_cancel_token(mut self, token: CancellationToken) -> Self {
        self.base.cancel_token = token;
        self
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn with_cancel_request_rx(
        mut self,
        rx: tokio::sync::watch::Receiver<Option<Duration>>,
    ) -> Self {
        self.base.cancel_request_rx = Some(rx);
        self
    }

    #[cfg(unix)]
    pub(crate) fn with_helper(mut self, helper: crate::cross_user_helper::CrossUserHelper) -> Self {
        self.base.helper = Some(helper);
        self
    }

    #[cfg(unix)]
    pub(crate) fn take_helper(&mut self) -> Option<crate::cross_user_helper::CrossUserHelper> {
        self.base.helper.take()
    }

    #[cfg(windows)]
    pub(crate) fn with_helper(
        mut self,
        helper: crate::cross_user_helper::CrossUserHelperWin,
    ) -> Self {
        self.base.helper = Some(helper);
        self
    }

    #[cfg(windows)]
    pub(crate) fn take_helper(&mut self) -> Option<crate::cross_user_helper::CrossUserHelperWin> {
        self.base.helper.take()
    }

    /// Attach the action's [`crate::cross_user_helper::HelperRunGate`],
    /// with the helper.
    pub(crate) fn with_helper_run_gate(
        mut self,
        run_gate: std::sync::Arc<crate::cross_user_helper::HelperRunGate>,
    ) -> Self {
        self.base.helper_run_gate = Some(run_gate);
        self
    }

    pub(crate) fn with_helpers_directory(mut self, dir: PathBuf) -> Self {
        self.base.helpers_directory = Some(dir);
        self
    }

    /// Run the environment's onEnter action.
    pub async fn enter(
        &mut self,
        env: &Environment,
        symtab: &SymbolTable,
        library: Option<&FunctionLibrary>,
        env_vars: &HashMap<String, Option<String>>,
        message_tx: mpsc::UnboundedSender<ActionMessage>,
    ) -> Result<SubprocessResult, SessionError> {
        let action = env
            .script
            .as_ref()
            .and_then(|s| s.actions.on_enter.as_ref());
        self.run_env_action(env, action, symtab, library, env_vars, message_tx, None)
            .await
    }

    /// Run the environment's onExit action.
    pub async fn exit(
        &mut self,
        env: &Environment,
        symtab: &SymbolTable,
        library: Option<&FunctionLibrary>,
        env_vars: &HashMap<String, Option<String>>,
        message_tx: mpsc::UnboundedSender<ActionMessage>,
    ) -> Result<SubprocessResult, SessionError> {
        let action = env.script.as_ref().and_then(|s| s.actions.on_exit.as_ref());
        self.run_env_action(
            env,
            action,
            symtab,
            library,
            env_vars,
            message_tx,
            Some(ENV_EXIT_DEFAULT_TIMEOUT),
        )
        .await
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn cancel(&self) {
        self.base.cancel_token.cancel();
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn state(&self) -> ScriptRunnerState {
        self.base.state
    }

    /// Run an arbitrary pre-resolved `Action` against a caller-supplied
    /// symbol table. This is the low-level entry point used by the
    /// session's RFC 0008 wrap-hook dispatch, which chooses the action
    /// (the outer environment's `onWrapEnvEnter` or `onWrapEnvExit`) and the
    /// symbol table (seeded with `WrappedAction.*` / `WrappedEnv.*`) outside the runner.
    ///
    /// Unlike `enter` / `exit`, this method does NOT materialize any
    /// embedded files or evaluate let bindings — the caller is
    /// responsible for preparing the symbol table before calling.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_wrap_action(
        &mut self,
        action: &Action,
        symtab: &SymbolTable,
        library: Option<&FunctionLibrary>,
        env_vars: &HashMap<String, Option<String>>,
        message_tx: mpsc::UnboundedSender<ActionMessage>,
        default_timeout: Option<Duration>,
    ) -> Result<SubprocessResult, SessionError> {
        self.base
            .run_action(
                action,
                symtab,
                library,
                env_vars,
                message_tx,
                default_timeout,
                Duration::from_secs(30),
            )
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_env_action(
        &mut self,
        env: &Environment,
        action: Option<&Action>,
        symtab: &SymbolTable,
        library: Option<&FunctionLibrary>,
        env_vars: &HashMap<String, Option<String>>,
        message_tx: mpsc::UnboundedSender<ActionMessage>,
        default_timeout: Option<Duration>,
    ) -> Result<SubprocessResult, SessionError> {
        let action = match action {
            Some(a) => a,
            None => {
                self.base.state = ScriptRunnerState::Success;
                return Ok(SubprocessResult {
                    state: ActionState::Success,
                    exit_code: None,
                    stdout: String::new(),
                });
            }
        };

        let let_bindings = env.script.as_ref().and_then(|s| s.let_bindings.as_ref());
        let embedded_files = env.script.as_ref().and_then(|s| s.embedded_files.as_ref());

        let final_symtab = match (let_bindings, embedded_files) {
            (Some(bindings), Some(files)) => {
                let mut st = symtab.clone();
                let mut ef = self.new_embedded_files_materializer();
                ef.allocate_file_paths(files, &mut st)?;
                let st = evaluate_let_bindings(
                    bindings,
                    &st,
                    library,
                    openjd_expr::PathFormat::host(),
                    self.base.limits.max_eval_memory_bytes,
                    self.base.limits.max_eval_operations,
                )
                .map_err(|e| SessionError::FormatString {
                    context: "let bindings".into(),
                    reason: e.to_string(),
                })?;
                ef.write_file_contents(&st, library)?;
                st
            }
            (Some(bindings), None) => evaluate_let_bindings(
                bindings,
                symtab,
                library,
                openjd_expr::PathFormat::host(),
                self.base.limits.max_eval_memory_bytes,
                self.base.limits.max_eval_operations,
            )
            .map_err(|e| SessionError::FormatString {
                context: "let bindings".into(),
                reason: e.to_string(),
            })?,
            (None, Some(files)) => {
                let mut st = symtab.clone();
                let mut ef = self.new_embedded_files_materializer();
                ef.allocate_file_paths(files, &mut st)?;
                ef.write_file_contents(&st, library)?;
                st
            }
            (None, None) => symtab.clone(),
        };

        self.base
            .run_action(
                action,
                &final_symtab,
                library,
                env_vars,
                message_tx,
                default_timeout,
                Duration::from_secs(30),
            )
            .await
    }
}
