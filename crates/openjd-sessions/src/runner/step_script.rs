// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Step script runner — handles onRun actions.

use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use openjd_expr::function_library::FunctionLibrary;
use openjd_model::job::StepScript;
use openjd_model::symbol_table::SymbolTable;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{ScriptRunnerBase, ScriptRunnerState};
use crate::action::ActionMessage;
use crate::embedded_files::{EmbeddedFiles, EmbeddedFilesScope};
use crate::error::SessionError;
use crate::let_bindings::evaluate_let_bindings;
use crate::session_user::SessionUser;
use crate::subprocess::SubprocessResult;

#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct StepScriptRunner {
    base: ScriptRunnerBase,
}

impl StepScriptRunner {
    /// Create a runner for a step's script in `working_directory` that writes
    /// the step's embedded files into `files_directory`. The public runner can
    /// execute its action only as the process user.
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
    /// Each run allocates the embedded files with
    /// [`EmbeddedFiles::allocate_file_paths`], so `files_directory` must be
    /// absolute: on every platform, a relative one fails the run at the
    /// first embedded file with [`SessionError::EmbeddedFile`]. On POSIX, a
    /// missing `files_directory` is created at the first embedded file, and
    /// a symbolic link at its final component, or a directory the process
    /// cannot read (unless it can bypass permission checks), fails the run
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

    /// Build a new materializer for this runner's step embedded files.
    pub(crate) fn new_embedded_files_materializer(&self) -> EmbeddedFiles {
        self.base
            .new_embedded_files_materializer(EmbeddedFilesScope::Step)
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

    /// Run the step script's onRun action.
    pub async fn run(
        &mut self,
        script: &StepScript,
        symtab: &SymbolTable,
        library: Option<&FunctionLibrary>,
        env_vars: &HashMap<String, Option<String>>,
        message_tx: mpsc::UnboundedSender<ActionMessage>,
    ) -> Result<SubprocessResult, SessionError> {
        // Step scripts: allocate embedded file paths first — `filename` is a
        // plain string (never an expression) so allocation has no dependency
        // on `let` values, and it defines the `Task.File.*` symbols that
        // `let` bindings may reference. File *contents* are written after
        // `let` evaluation so `data` expressions can use let-bound values.
        // This matches the environment runner's ordering for `Env.File.*`.
        let mut final_symtab = symtab.clone();
        let ef = if let Some(files) = &script.embedded_files {
            let mut ef = self.new_embedded_files_materializer();
            ef.allocate_file_paths(files, &mut final_symtab)?;
            Some(ef)
        } else {
            None
        };

        if let Some(bindings) = &script.let_bindings {
            final_symtab = evaluate_let_bindings(
                bindings,
                &final_symtab,
                library,
                openjd_expr::PathFormat::host(),
                self.base.limits.max_eval_memory_bytes,
                self.base.limits.max_eval_operations,
            )
            .map_err(|e| SessionError::FormatString {
                context: "let bindings".into(),
                reason: e.to_string(),
            })?;
        }

        if let Some(ef) = ef {
            ef.write_file_contents(&final_symtab, library)?;
        }

        self.base
            .run_action(
                &script.actions.on_run,
                &final_symtab,
                library,
                env_vars,
                message_tx,
                None,
                Duration::from_secs(120),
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
}
