# Session State Machine

## Overview

The `Session` struct in `session.rs` is the central type of the crate. It manages the
full lifecycle of an OpenJD session: creating a working directory, entering/exiting
environments, running tasks, tracking environment variable changes, and cleaning up.

## SessionState

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Ready,        // Can start any action
    Running,      // An action is in progress
    Canceling,    // Cancel requested, waiting for subprocess to exit
    ReadyEnding,  // Ending-only — only exit_environment, cleanup and clear_ending_only allowed
    Ended,        // cleanup() called, session is done
}
```

`Session` never stores `ReadyEnding`. Its private `state` field is a `StoredState`, which
has only `Ready`, `Running`, `Canceling` and `Ended`, and ending-only mode lives only in
the private `ending_only` flag. `Session::state()` derives `ReadyEnding`: it reports a
stored `Ready` as `ReadyEnding` while `ending_only` is set, and reports every other state
as stored. The flag is the one source of truth for ending-only mode, so the state and
the flag can't disagree. The flag has to exist anyway, because it is what remembers
ending-only mode through `Running` and `Canceling`. Every state check in `Session`, and
the `current` state in every `SessionError::InvalidState`, uses `state()`.

### Transitions

```
Ready ──────────► Running         (enter_environment / exit_environment / run_task / run_subprocess)
Running ────────► Ready           (action succeeded, session not in ending-only mode)
Running ────────► ReadyEnding     (action failed/canceled/timed out, OR session is in ending-only mode)
Running ────────► Canceling       (cancel_action called)
Canceling ──────► Ready           (action finished Success before the cancel reached it, session not in ending-only mode)
Canceling ──────► ReadyEnding     (action ended Canceled/Failed/Timeout, OR session is in ending-only mode)
Ready ──────────► ReadyEnding     (enter_environment / exit_environment failed building the symbol table or resolving variables, before Running)
ReadyEnding ───► Running          (exit_environment started)
ReadyEnding ───► Ready            (clear_ending_only)
Ready ──────────► Ended           (cleanup)
ReadyEnding ───► Ended            (cleanup)
```

These are the states `state()` reports. Going to `ReadyEnding` stores `Ready` with
`ending_only` set, and `ReadyEnding ───► Ready` clears the flag and leaves the stored
state alone. The per-operation steps in the rest of this document use the same
convention: "state" means what `state()` reports, so "state → `ReadyEnding`" means the
stored state becomes `Ready` with `ending_only` set.

### Brittle Sessions

After any action failure or cancelation, the session transitions to `ReadyEnding`. In
this state, only `exit_environment()`, `cleanup()` and `clear_ending_only()` are allowed.
This prevents running new tasks or entering new environments after a failure unless the
caller explicitly asks for it. The Python library follows the same rule, except in the
case described in
[architecture.md § Python-vs-Rust Design Comparison](architecture.md#python-vs-rust-design-comparison).

The `ending_only` flag is set when:
- An action completes with `ActionState::Failed`, `Canceled`, or `Timeout`. This covers
  every way an action can end that way: a non-zero exit or `openjd_fail`, a cancel
  (including one with `mark_action_failed`, which reports `Failed`), a timeout, a runner
  error such as a command that can't be started, a failure while setting up the action
  before its subprocess starts, and the same outcomes for `run_subprocess` through the
  cross-user helper
- `exit_environment()` is called without `keep_session_running` (the default)

`keep_session_running = true` means only "don't make the session ending-only on this
exit". An `onExit` that ends `Failed`, `Canceled` or `Timeout` still makes it ending-only,
like any other action, and
`keep_session_running` never clears `ending_only`. When an action ends, the stored state
goes back to `Ready`, and `state()` reports `ReadyEnding` if `ending_only` is set and
`Ready` otherwise, so `keep_session_running` can't bring an ending-only session back to
`Ready`. All of these paths settle the state through one private helper,
`settle_after_action`, which sets the flag for a `Failed`, `Canceled` or `Timeout` action
and then stores `Ready`. Because `ReadyEnding` is derived from the flag rather than
stored beside it, `state() == Ready` means the session isn't ending-only, and the `Ready`
checks in `run_task`, `enter_environment` and `run_subprocess` enforce the contract
without checking `ending_only` themselves.

This design reflects the worker agent's pattern: after a task fails, the agent exits all
environments in reverse order and cleans up.

The only way back to `Ready` is an explicit call to the public method
`clear_ending_only()`:

- It's allowed only in `ReadyEnding`. In any other state (`Ready`, `Running`, `Canceling`,
  `Ended`) it returns `SessionError::InvalidState` with `expected: [ReadyEnding]` and
  changes nothing.
- It clears `ending_only` whatever set it (a failed, canceled or timed-out action, or a
  default `exit_environment`). That is all it changes: the stored state is already
  `Ready`, so `state()` then reports `Ready`.
- It runs no action and changes nothing else: the entered environments, the last action's
  status and the session's environment variables stay as they were. A later failure
  makes the session ending-only again.
- It refuses, and changes nothing, when the session-wide
  `SessionConfig::cancel_token` exists and has been canceled: it returns
  `SessionError::SessionCanceled` and leaves the session `ReadyEnding`. That cancellation
  is permanent — a tokio token can't be reset — so every later action would end `Canceled`
  and make the session ending-only again; `clear_ending_only()` won't return the session to
  `Ready` under a cancellation it can't undo, so what the method does matches what it says.
  Only `exit_environment()` and `cleanup()` remain. A per-action cancel (`cancel_action()`
  or a `SessionCancelHandle`) does not block it — only the session-wide token does.

It's for callers that deliberately want to keep running work after a failure or an
ending exit, and they take responsibility for the session's state. A failed or canceled
action can leave its work half done, and the session neither checks nor undoes it.

### Failures before an action starts

`enter_environment`, `exit_environment` and `run_task` first check that the call can be
accepted. A call that fails one of these checks is **rejected**: it returns the error and
changes nothing (state, entered environments, the last action's status), and no callback
fires. The rejections are:

| Call | Rejections |
|------|------------|
| `enter_environment`, `enter_environment_with_output` | `InvalidState` (not `Ready`), `DuplicateEnvironment` (an explicit `identifier` already entered), `MultipleWrapEnvironments` (RFC 0008 single wrap layer) |
| `enter_environment` and `enter_environment_with_output` with Environment parameter entries in the symbol table (ENV_PARAMS) | as above, and `InvalidEnvironmentParameters` (entries that cannot be bound) and `Runtime` for a PATH or `LIST[PATH]` element value over the path mapping limit (`MAX_PATH_LEN`). The Python library has no ENV_PARAMS, so these two are Rust-only |
| `exit_environment` | `InvalidState` (not `Ready` or `ReadyEnding`), `UnknownEnvironment`, `LifoViolation` |
| `run_task` | `InvalidState` (not `Ready`), then `EnvironmentParameterInTaskSymbolTable` (an `Env.Param.*` or `Env.RawParam.*` entry in the symbol table, ENV_PARAMS; Rust-only, as the Python library has no ENV_PARAMS) |
| `run_subprocess` | `InvalidState` (not `Ready`), and `Runtime` for an empty command or a zero timeout |

These are the checks the Python library also makes before it touches the session, and
they run before anything that could fail an action, so a rejected call is rejected even
if its other input would also fail.

Once a call is accepted, any failure before its action's subprocess starts **fails the
action**, as in the Python library (`Session._fail_action_before_start`). The action
status becomes `Failed`, with the error's message as its `fail_message` and no exit code;
the callback reports it; and the session settles through `settle_after_action(Failed)`,
so it is ending-only (`ReadyEnding`). Two of these run before the action is reported
`Running`, so they occur even for an environment with no `onEnter`/`onExit`: building the
symbol table (an undeserializable `resolved_symtab`, a `PATH` or `LIST[PATH]` job parameter
value with no path to map or over the path mapping limit)
and resolving an environment's `variables`. The rest run after `Running`: writing the path mapping rules file and resolving or
writing an RFC 0008 wrap hook's symbols and embedded files (in the `onEnter`/`onExit`
action branch), and, in `run_task` only, building the symbol table and coercing task
parameter values (`run_task` reports `Running` before it builds the table). (The Python
runtime writes the path mapping rules file unconditionally, so it can fail that write for
an environment with no `onEnter`/`onExit` where Rust does not — a pre-existing
divergence.) Failures after the subprocess is dispatched,
such as an embedded file that can't be written or a command that can't be started, were
already failed actions (see [drive_action](#drive_action)).

The call still returns the error. That is how every failed action in
`enter_environment` and `exit_environment` already reports itself
(`EnvironmentScriptFailed` for a failed `onEnter`/`onExit`), and how `run_task` already
reports a setup failure. The Python methods are non-blocking and report every outcome
through `action_status`, so they return normally instead (`enter_environment` returns the
identifier). A Rust caller that reads `action_status()` sees what a Python caller sees. To
tell a rejection from a failed action, check `state()` or `action_status()`, or the
variant: only the rejection variants above leave the session unchanged.

A failed `enter_environment` leaves the environment on `environments_entered`, as in
Python, and the caller must still exit it. When the caller didn't pass an `identifier`,
the environment is `environments_entered().last()`. A failed `exit_environment` has
already removed the environment, so it still counts as an exit. When it failed before
its action started, its `onExit` has not run. `exit_environment` doesn't fail when the
symbol table can't be built from its `resolved_symtab` argument while the table the
environment was entered with still builds; it runs the `onExit` with that one (see
[Exit](#exit) step 5).

Which callbacks a pre-start failure fires depends on when it happens relative to the
`Running` notification. `enter_environment` and `exit_environment` report only a `Failed`
callback for a failure while building the symbol table, and `enter_environment` also for
resolving an environment's `variables` — these run before the action is reported
`Running`. Their later setup steps (writing the path mapping rules file, resolving or
writing an RFC 0008 wrap hook's symbols and embedded files) run after `Running`, so they
report `Running` and then `Failed`. `run_task` reports `Running` and then `Failed` for
every pre-start failure, because it reports `Running` before it builds the symbol table.
The terminal outcome is the same in every case, and the Python runtime reports only the
`Failed` callback for all of them. The `fail_message` is the error's own text — Rust's
wording, not identical to the Python runtime's for the same input.

When the resolved action runs and ends non-`Success` (a failed, canceled or timed-out
`onEnter`/`onExit`), `enter_environment` and `exit_environment` return
`SessionError::EnvironmentScriptFailed`, and the action status is the script's own
terminal state rather than `Failed` with an error message. The session is ending-only
either way.

## SessionConfig

```rust
pub struct SessionConfig {
    pub session_id: String,
    pub job_parameter_values: JobParameterValues,
    /// In the order given; between rules for the same location, the last wins.
    pub path_mapping_rules: Option<Vec<PathMappingRule>>,
    pub retain_working_dir: bool,
    /// `SessionCallbackType`, `Box<dyn Fn(&str, &ActionStatus) + Send + Sync>`.
    pub callback: Option<SessionCallbackType>,
    pub os_env_vars: Option<HashMap<String, String>>,
    pub session_root_directory: Option<PathBuf>,
    pub user: Option<Arc<dyn SessionUser>>,
    /// The revision and extensions that decide which expression functions
    /// are available and whether redaction is active. `None` is the current
    /// revision with no extensions.
    pub profile: Option<ModelProfile>,
    pub cancel_token: Option<CancellationToken>,
    /// What to do when a parent of the session root is world-writable
    /// without the sticky bit (POSIX only). Default: `Strict`, which fails.
    pub sticky_bit_policy: StickyBitPolicy,
    /// Whether to accumulate subprocess stdout into result strings.
    /// Intended for debugging only. Default is `false`.
    pub debug_collect_stdout: bool,
    /// Whether to echo `openjd_*` directive lines (e.g. `openjd_progress`,
    /// `openjd_status`, `openjd_env`, `openjd_redacted_env`, …) from
    /// subprocess stdout to the session log. Default: `true`, matching
    /// the Python reference implementation. See [`echo_openjd_directives`](#echo_openjd_directives).
    pub echo_openjd_directives: bool,
    /// Caller-policy caps and evaluation budgets enforced by this session
    /// (see [limits](#limits)). Default: no limits beyond the spec.
    pub limits: SessionLimits,
}
```

### `limits` — run-time enforcement of caller policy

Of the spec's three processing stages (Template Schemas §7.4: template
validation, job creation, task execution on the worker host), task
execution is the **enforcement boundary** for resolved-value limits
(`SessionLimits`, from `openjd_sessions::limits`): a worker can receive
a job that never passed through this client's template validation or
job creation, so the checks must hold here on the final resolved values
regardless of what earlier stages did. The first four fields mirror the
corresponding `openjd_model::CallerLimits` fields a submitting service
would set:

- `max_resolved_arg_len` — the resolved action `command` and every final
  argv entry (after null-skip and list-flatten) — see
  [runners.md](runners.md);
- `max_resolved_data_len` — every resolved embedded-file `data` value —
  see [embedded-files.md](embedded-files.md);
- `max_eval_memory_bytes` / `max_eval_operations` — bound every
  format-string expression evaluation the session performs (env var
  values, command/args, timeout/cancelation fields, embedded data),
  defaulting to the Expression Language spec's 100 MB / 10 M.
- `max_path_mapping_trie_bytes` — limits the estimated size of the session's
  path mapping trie (`PathMapper::with_max_trie_bytes`); `None` uses 30 MiB.
  Any number of rules is allowed. It has no `CallerLimits` counterpart, and a
  violation is `SessionError::InvalidPathMappingRule` naming the rule that passed
  the limit.

All default to `None`. That means no restriction beyond the spec (§5.1/§5.2/§6.1.2
set no maxima of their own), except that the path mapping trie uses its 30 MiB
default. Violations of the first two surface as
`SessionError::FormatString` with reason
`resolved value is {n} characters, exceeding the maximum of {max}.`,
following the `notifyPeriodInSeconds ≤ 600` and env-var §4.4.2
precedents. (The §4.4.2 2048-char env-value cap is spec-mandated and
always on — it is not part of `SessionLimits`.)

### Why `session_root_directory` instead of `working_directory`

The Python library accepts `session_root_directory` and creates the actual working
directory internally via `TempDir`. This is important because:

1. The session needs to control the directory name (8 random characters, retried on
   collision; see [tempdir.md](tempdir.md#session-working-directory-name))
2. The session needs to set permissions (0o700, or 0o770 for cross-user)
3. The session creates both a working directory and a files subdirectory within it

Accepting a pre-created directory would require the caller to know these details.

### Why `callback` is `Option<Box<dyn Fn>>` not a trait

The Python library uses `Callable[[str, ActionStatus], None]`. A boxed closure is the
closest Rust equivalent and avoids forcing consumers to define a named type. The callback
must be `Send + Sync` because it's invoked from the async task processing `ActionMessage`
values.

The callback fires on:
- Action start (state = Running) — but not for an `enter_environment`/`exit_environment`
  action that has no `onEnter`/`onExit` (it records `Success` without a `Running`
  callback), nor for a failure before that action is reported `Running` (building the
  symbol table, or resolving an environment's `variables`), which reports only the
  `Failed` state. `run_task` always reports `Running` first (see
  [Failures before an action starts](#failures-before-an-action-starts))
- Every `openjd_*` directive (progress, status, fail)
- Action completion (state = Success/Failed/Canceled/Timeout)

The worker agent uses this to forward real-time progress to the Deadline service. The
callback must be fast — it runs inline with stdout processing, so delays block message
delivery.

### Why `cancel_token` is `Option<CancellationToken>`

The optional `cancel_token` provides external cancellation support. When provided, all
action cancel tokens are created as children of this token via `parent.child_token()`.
Canceling the parent cascades to all current and future actions in the session. This
applies to cross-user sessions too: `run_via_helper` awaits the action's token and,
when it fires, sends the helper a cancel command through the helper's own stdin unless
the responses already queued show the command has exited or the helper's stdout has
closed ([embedded-cross-user-helper.md § Timeout](embedded-cross-user-helper.md#timeout)), so a bare
`cancel_token.cancel()` (not routed through `cancel_action` / `SessionCancelHandle`)
cancels a helper-run action and reports it `Canceled`.

This enables the worker agent to cancel an entire session from outside the session's
async context (e.g., when the Deadline service sends a cancel request). Without this,
the agent would need to track and cancel each action individually.

A tokio `CancellationToken` can't be reset once canceled, so this cancellation is
permanent: every action after it ends `Canceled`. Because of that, once the session-wide
token is canceled, `clear_ending_only()` refuses with `SessionError::SessionCanceled`
rather than return the session to `Ready` (see [Brittle Sessions](#brittle-sessions)).
A per-action cancel (`cancel_action()` or a `SessionCancelHandle`) installs a fresh token
per action and does not have this effect.

## Session Construction

`Session::with_config(config: SessionConfig) -> Result<Self, SessionError>`:

1. Builds the session's `PathMapper` from `config.path_mapping_rules`, failing with
   `SessionError::InvalidPathMappingRule` before any directory is created when
   a rule is invalid (a relative source path, or a path longer than 32 KiB) or the rules' trie would pass its size limit
2. Creates the session root directory via `custom_gettempdir()` if not provided
3. Creates the working directory via `TempDir::new_session_working_dir()` with the
   session user for cross-user permissions. Its name is 8 random characters from
   `[a-z0-9_]` and carries no part of the session ID (see
   [tempdir.md](tempdir.md#session-working-directory-name))
4. Creates the files subdirectory within the working directory
5. Validates sticky bit on parent directories (POSIX security check)
6. Logs host info (version, platform, architecture)
7. Stores job parameter values, the path mapper, and other config for later use

A `Session::new_for_test(working_directory)` constructor is available when the
`test-utils` feature is enabled or in `#[cfg(test)]` builds. It creates a minimal
session with an empty session ID, no callback, no path mapping, and `debug_collect_stdout`
set to `true`. Production code should always use `Session::with_config`.

## Environment Management

### Enter

`enter_environment(env, resolved_symtab, identifier, os_env_vars) -> Result<String, SessionError>`,
where `resolved_symtab` is required and `identifier` and `os_env_vars` are optional.
`resolved_symtab` is the Environment's full symbol table: every symbol its `variables`,
script `let` bindings and actions read. The Session builds no job-scope symbol from its own
Job Parameter values; it adds only the path-mapped `Param.*` of PATH and `LIST[PATH]` Job
Parameters, which job creation leaves out, and `Session.*` (see
[Symbol Table Construction](#symbol-table-construction)). A symbol the Environment reads
that the symbol table lacks is undefined. For an Environment of a Job from `create_job`, the
caller passes the Environment's own `job::Environment::resolved_symtab`, or, when the Step has
values for it, the symbol table `EnvironmentParameterValues::environment_symbol_table` writes
on it. The Environment's parameter values (ENV_PARAMS) travel in the symbol table as
`Env.RawParam.*` and `Env.Param.*` entries (see
[Enter with Environment parameter values](#enter-with-environment-parameter-values-env_params));
a symbol table with none binds no Environment parameter symbols.
[`enter_environment_with_output`](#enter_environment_with_output) takes the same arguments
and does the same, and also returns the `onEnter` stdout:

1. Validates state is `Ready`, that an explicit `identifier` isn't already entered, and
   the RFC 0008 single wrap layer rule, and (ENV_PARAMS, when the symbol table has Environment
   parameter entries) takes those entries out of the symbol table, checks them and builds this
   environment's `Env.Param.*` / `Env.RawParam.*` symbols (see below). A call
   that fails these is rejected and changes nothing (see
   [Failures before an action starts](#failures-before-an-action-starts))
2. Stores the environment, with the `resolved_symtab` argument replacing the stored copy's
   `Environment::resolved_symtab` field, which this call does not read. This call and the
   readers that run after it returns — `exit_environment` when it is given no symbol table,
   and the RFC 0008 wrap hooks, which resolve a wrap environment's own scope off the stored
   `Environment` — use that symbol table. The stored symbol table has no Environment parameter
   entries; they are stored with the environment on their own (ENV_PARAMS).
3. Pushes the environment onto `environments_entered` (LIFO stack). From here on, a
   failure fails the action and leaves the environment on the stack
4. Builds the symbol table from the stored copy's `resolved_symtab` (see
   [Symbol Table Construction](#symbol-table-construction))
5. Resolves environment `variables` format strings against that symbol table plus this
   environment's `Env.Param.*` / `Env.RawParam.*` (ENV_PARAMS),
   with target type `string` for whole-field expressions (Expression Language §1.3.2),
   and rejects a resolved value that contains a NUL byte or exceeds 2048 characters
   (Template Schemas §4.4.2 — the session is the enforcement stage for values that
   are unknown at template validation; the limit is kept in sync with the model's
   `EffectiveLimits::max_env_var_value_len`). Variables resolve in sorted key order and
   all resolve before any is set, so a failure sets none of them and reports a
   deterministic error when more than one is invalid
6. Without an `onEnter`, records a `Success` action and returns. Otherwise sets state to
   `Running`, creates an `EnvironmentScriptRunner` and calls `enter()` (runs the
   `onEnter` action, or an outer environment's `onWrapEnvEnter` in its place)
7. Processes `ActionMessage` values via `drive_action()` — env var changes from
   `openjd_env`/`openjd_unset_env` are applied to the environment's change set
8. On success: state → `Ready` (or `ReadyEnding` if `ending_only`)
9. On failure the session is ending-only and the call returns the error: a failure
   before the subprocess starts records a `Failed` action with the error's message,
   while an `onEnter` that runs and ends non-`Success` leaves the action in its own
   terminal state (`Failed`, `Canceled` or `Timeout`) and returns
   `EnvironmentScriptFailed`

### Which Environments a Session enters (ENV_PARAMS)

The Session enters exactly the Environments its caller passes, in the order passed; no API
of this crate takes "the Job's Environments". With `ENV_PARAMS` the caller passes a Step's
Environment set: the combined Job Environments the Step enters
(`job::Job::entered_job_environments`, in that order; for a Job from `create_job`, the
`job::Job::job_environments` entries for which `job::Step::enters_job_environment` holds, in Job
order), then the Step's `step_environments`. Job
creation decides that set (see
[job-creation.md](../model/job-creation.md#environments-and-their-values-env_params)); the
Session never sees an Environment that is left out of it. A Session may run a Step's Tasks
only when the Environments it has entered and not exited are the Step's set, each entered
with values equal to the Step's (§3.2.2; How Jobs Are Run, Environment Parameters). The
Session does not enforce that rule, since it does not know which Step a Task belongs to;
the caller checks it with the values it entered each Environment with (see below). Two Steps can run in turn
without exiting or entering anything only when `job::Step::enters_same_job_environments` and
`job::Step::environment_parameters_equal` hold for them. The Session does not read an
Environment's `hostRequirements`; job creation combined them into
`job::Step::host_requirements` (§3.3.3).

### Enter with Environment parameter values (ENV_PARAMS)

An Environment's parameter values travel in the symbol table it is entered with (the
`resolved_symtab` argument), as transport entries, by the rule the symbol table already follows for Job Parameters (`RawParam.X`
for every Job Parameter and `Param.X` for every one that is not PATH or LIST[PATH]; the
Session adds the mapped `Param.X`, see [Symbol Table Construction](#symbol-table-construction)):

| Parameter type | `Env.RawParam.<name>` sent | `Env.Param.<name>` sent | `Env.Param.<name>` the Session binds |
|----------------|----------------------------|-------------------------|--------------------------------------|
| PATH | the unmapped string, as a `string` | none | the string path-mapped with the Session's rules, as a host-format `path` |
| `LIST[PATH]` | the unmapped strings, as a `list[string]` | none | each element mapped, as a `list[path]` |
| any other | the value, with the parameter's type | the same entry | the entry as sent |

`job::EnvironmentParameterValues::environment_symbol_table` (openjd-model) writes these entries from the
entry of the Step's `environment_parameters` for this Environment
(`job::Step::environment_parameters_for`, keyed by document and name, since an attached
Environment can share a Job Environment's name) onto the Environment's own symbol table. Every
entry is then a correct symbol as sent: an expression evaluated against the symbol table gets the
right value. The Session does not know the document; the caller picks the Step's entry.
Unlike `Param.X`, which the Session maps from its own Job Parameter types whatever the symbol table
holds, the Session knows no Environment parameter's type: the symbol table's shape tells it which
values to map. A caller that builds the symbol table without `environment_symbol_table` must
therefore send a PATH or `LIST[PATH]` value under `Env.RawParam` only, and a STRING or
`LIST[STRING]` value under both names. A PATH value sent under both names as a `string` or
`list[string]` reads as a STRING value and is bound without path mapping, and a STRING value
sent under `Env.RawParam` only reads as a PATH value and is path-mapped and bound as a
`path`; the Session cannot detect either.
A symbol table with no `Env.RawParam.*` or `Env.Param.*` entries binds no Environment parameter
symbols, and the call behaves as it does for an Environment that declares no parameters.
Job creation has resolved each value and checked it against its definition, so the Session
does no resolution and no type or constraint check: the `job::Environment` it receives
carries no parameter definitions, and path mapping does not re-check constraints (§4.5
item 3).

Before any state for the Environment is recorded, the Session takes the symbol table's
Environment parameter entries (named `Env.RawParam.<...>` or `Env.Param.<...>`,
`job::is_environment_parameter_symbol`) out of it, reads them through
`SerializedSymbolTable::entries` (openjd-expr), and checks them one parameter at a time, in
byte-wise name order, every check of one before any of the next. It returns
`SessionError::InvalidEnvironmentParameters` and stays `Ready` (see
[error-handling.md](error-handling.md#invalidenvironmentparameters)) at the first of these
that holds, so the error does not depend on the order of the symbol table's entries:

1. the text after the prefix is not a parameter name (`[A-Za-z_][A-Za-z0-9_]*`, the `<Identifier>`
   pattern with no length limit);
2. a symbol appears twice (`Env.RawParam.<name>` checked first);
3. an entry does not read: no string `type`, a `type` that does not parse, or no `value`
   (`Env.RawParam.<name>` first);
4. an `Env.Param.<name>` has type `path` or `list[path]`. Such a value comes from a host that
   cannot know this Session's path mapping, so binding it would skip the mapping; it is
   rejected rather than ignored, so that a producer sending one learns of it at once;
5. an `Env.Param.<name>` has no `Env.RawParam.<name>`;
6. the `Env.RawParam.<name>` type is not the type of an Environment parameter (§4.5: any Job
   Parameter type available with `EXPR`), or is `path` or `list[path]`;
7. the two names have different types, or a value does not decode with its type;
8. an `Env.RawParam.<name>` alone is not a `string` or `list[string]`, which a PATH or
   `LIST[PATH]` value is, or its value is not a JSON string or a JSON list of strings.

A PATH value whose string, or a `LIST[PATH]` element whose string, is longer than
`MAX_PATH_LEN` is refused by path mapping with `SessionError::Runtime`, also before any
state is recorded. The rest of the symbol table is the Environment's symbol table, as for an Environment
without parameters. A symbol table that is not a JSON array, has an entry with no string `name`, or
has more than `MAX_SYMBOL_TABLE_ENTRIES` entries in all is not split, and its Environment
parameter entries are not checked: it fails as any such symbol table does, when the symbol table is
built (a failed action, step 4 of [Enter](#enter)), so the cap holds for the whole symbol table.

The Session binds the Environment parameter symbols with
`openjd_model::job::bind_environment_parameter` for a PATH or `LIST[PATH]` value, as the
table above says. A PATH value is stored as job creation resolved it, of any form (§4.5 item
3). A rule maps it when it matches the rule's `source_path` in its `source_path_format`, as
for `Param.*`. A value that no rule matches, such as a relative one, is bound in
`Env.Param.<name>` as a host-format `path` of the same text, so on a Windows host its `/`
separators become `\` (a URI keeps them); `Env.RawParam.<name>` is unchanged on every host.

**Scope.** The symbols are layered onto this Environment's own scope only: its `variables`,
its script `let` bindings, its `onEnter` and `onExit` actions, its embedded files, and, when
it defines RFC 0008 wrap hooks, those hooks. They are never in a Task's scope or another
Environment's. When an outer wrap hook replaces this Environment's `onEnter` or `onExit`, the
wrapped action (`WrappedAction.*`) resolves in this Environment's scope, with its values, and
the hook resolves in the wrapping Environment's scope, with the wrapping Environment's
values.

The layer is in the action's whole scope, so it is also there when the action's `timeout`
and `cancelation` resolve. Template validation rejects an `Env.Param.*` or `Env.RawParam.*`
reference in either field (§7.3.1), so only a hand-built `job::Environment` can reach this.

**Stored values.** The Session keeps the Environment parameter entries with the entered
Environment until it is exited. `exit_environment` binds the stored values for `onExit`,
ignoring any `Env.Param.*` or `Env.RawParam.*` entry of the symbol table it is given, and every
wrap hook of the Environment binds them, so its `onEnter`, its wrap hooks for every Task,
and its `onExit` see the same unmapped values (§3.2.2). Path mapping is applied at each use
with the Session's current rules, as for `Param.*`, so after `extend_path_mapping_rules` an
`onExit` sees a PATH value mapped by the new rules while `Env.RawParam.*` is unchanged. The
Session does not report the values back: a scheduler that keeps a Session between Steps
records the values it entered each Environment with, and checks with
`EnvironmentParameterValues::values_equal` that a Step's values equal them before running
its Tasks in this Session.

### Exit

`exit_environment(identifier, resolved_symtab, keep_session_running, os_env_vars)`:

1. Validates state is `Ready` or `ReadyEnding`, that the identifier is known, and that it
   is the most recently entered environment (LIFO order). A call that fails these is
   rejected and changes nothing
2. Evaluates the action's environment variables, which still include the exiting
   environment's own
3. Sets `ending_only = true` unless `keep_session_running` is true
4. Pops the environment from `environments_entered` and removes it, with its stored
   Environment parameter values (ENV_PARAMS), so its variable changes no longer apply.
   This happens before anything that can fail, so a failed exit still counts as an exit.
   The symbols of the stored values are rebuilt before this step, but that cannot fail
   once enter succeeded: the only step that reads more than the values is path mapping,
   which reads the current rules, and it fails only on the unmapped value's length.
5. Builds the symbol table from the `resolved_symtab` argument without its Environment
   parameter entries (ENV_PARAMS: the `onExit` binds the stored values instead), or, when
   it is absent, from the one stored on the environment at enter (§ Enter step 2). If the
   argument fails, for example because the symbol table can't be deserialized, it builds the
   symbol table from the stored one and logs the exit-time error as a warning after the
   "Exiting Environment" banner. The `onExit` then runs with the enter-time symbol table,
   so whatever the `onEnter` started is still stopped: How Jobs Are Run says a Session
   exits every Environment it entered. The action and the call's result are the
   `onExit`'s own; the warning is the only trace of the bad input. The stored symbol table
   is not tried when it is the same input as the one that failed. If it also fails, the
   exit-time error fails the action. That error, or any later failure before the
   `onExit` starts (writing the path mapping rules file, or seeding an outer
   environment's `onWrapEnvExit`), fails the action and the `onExit` does not run (see
   [Failures before an action starts](#failures-before-an-action-starts)), so
   anything the `onEnter` started keeps running. Python's `exit_environment` has no
   fallback: it fails the action on an undeserializable table
6. Runs the `onExit` action (or an outer environment's `onWrapEnvExit` in its place) via
   `EnvironmentScriptRunner::exit()`, if there is one, with the `Env.Param.*` /
   `Env.RawParam.*` values the environment was entered with (ENV_PARAMS; see above),
   built from the stored values before step 4
7. On completion: state → `Ready` or `ReadyEnding` as for any other action. With
   `keep_session_running` true, the state is `Ready` only if the session wasn't already
   ending-only; `keep_session_running` never clears ending-only mode, and only
   `clear_ending_only()` does (see [Brittle Sessions](#brittle-sessions))

### Why LIFO enforcement

Environments represent nested scopes — a step environment entered after an Environment of the Job
depends on that Environment's variables. Exiting out of order would leave the session
in an inconsistent state. The Python library enforces this, and the Rust crate matches.

## Task Execution

`run_task(step_name, script, task_parameter_values, resolved_symtab, os_env_vars)`, where
`resolved_symtab` is required: the Task's full symbol table, as job creation writes it for
each Step (`job::Step::resolved_symtab`). As for [Enter](#enter), the Session builds no
job-scope symbol from its own Job Parameter values.

1. Validates state is `Ready`; otherwise the call is rejected and changes nothing
2. Checks that `resolved_symtab` has no Environment parameter entry (ENV_PARAMS): an entry
   named `Env.Param.<...>` or `Env.RawParam.<...>` (`job::is_environment_parameter_symbol`),
   whatever the rest of the entry holds. A Task's symbol table must not contain one, because
   an Environment's parameter values are bound only in that Environment's own scope, never a
   Task's (see
   [Enter with Environment parameter values](#enter-with-environment-parameter-values-env_params)),
   so one is a caller's bug, such as reusing an Environment's symbol table for a Task. The
   call is rejected with `SessionError::EnvironmentParameterInTaskSymbolTable`, naming the
   first such entry in the symbol table's order, and changes nothing. The check reads entry
   names only: an entry with no string `name`, and a symbol table that is not a JSON array,
   are left to step 4 to report. Unlike this step, [Exit](#exit) step 5 ignores these entries,
   because its caller normally passes the Environment's own symbol table, which carries them
3. Sets state to `Running`
4. Builds the symbol table from `resolved_symtab`, and adds `Task.Param.*` and
   `Task.RawParam.*`. A failure here, or anywhere before the subprocess starts, fails the
   action (see [Failures before an action starts](#failures-before-an-action-starts))
5. Creates a `StepScriptRunner` and calls `run()` (runs `onRun` action)
6. Processes `ActionMessage` values via `drive_action()`
7. On completion: state → `Ready` or `ReadyEnding` based on result

When a wrap hook is dispatched, the borrow of the active environment stack is
released by copying only the wrapper data needed for symbol seeding: its name,
frozen resolved symbol table, script `let` bindings, its `Env.Param.*` /
`Env.RawParam.*` symbols built from its stored values (ENV_PARAMS), and selected hook
action. The hook's symbol table starts from the wrapped entity's scope without that
entity's own `Env.Param.*`, then layers the wrapper's frozen symbol table, its Environment
parameter symbols, and its `let` bindings, so the hook sees the wrapper's values only. Each
layer replaces the entries of the same name below it, so an entry of the wrapper's frozen
symbol table replaces the mapped `Param.*` of a PATH Job Parameter of the same name
(`openjd_model::build_symbol_table`, which job creation's symbol tables come from, writes no
`Param.*` entry for a PATH or LIST[PATH] Job Parameter). The frozen symbol table is read off the *stored*
`Environment`, which is why §Enter stores the `resolved_symtab` argument on it: a
wrapper's own `Param.*` reaches its hooks.
The wrapper's embedded files are handled separately via a per-wrap-environment
cache (see [embedded-files.md](embedded-files.md#wrap-environment-file-path-caching)):
file paths are allocated once and reused across invocations; file contents are
re-written each time so `data` expressions resolve against the current scope.

## Ad-hoc Subprocess

```rust
pub async fn run_subprocess(
    &mut self,
    command: &str,
    args: Option<&[String]>,
    timeout: Option<Duration>,
    os_env_vars: Option<&HashMap<String, String>>,
    use_session_env_vars: bool,
    log_banner_message: Option<&str>,
) -> Result<SubprocessResult, SessionError>
```

Runs an arbitrary command within the session context without format string resolution,
embedded file materialization, or path mapping. Used by the worker agent for host
configuration scripts (install, sync, etc.).

### Validation

- State must be `Ready` (returns `InvalidState` otherwise)
- `command` must be non-empty (returns `Runtime` error)
- `timeout`, if provided, must be positive (returns `Runtime` error)

### Environment variable handling

The `use_session_env_vars` flag controls which env vars the subprocess inherits:

- `true`: Full session env vars — process env + `SessionConfig.os_env_vars` + per-action
  `os_env_vars` + cumulative `openjd_env`/`openjd_unset_env` changes from entered
  environments. This is the same env var set that `run_task` uses.
- `false`: Minimal env vars — only process env + `SessionConfig.os_env_vars` + per-action
  `os_env_vars`. No environment script changes are included.

### Cancelation

Always uses `CancelMethod::Terminate` (immediate kill). There is no
`NotifyThenTerminate` option for ad-hoc subprocesses.

### Cross-user routing

When a cross-user helper is active, `run_subprocess` routes through
`run_subprocess_via_helper` instead of spawning a new process directly. This avoids
the per-action `sudo -i` overhead.

### Differences from run_task

| Aspect | `run_task` | `run_subprocess` |
|--------|-----------|-----------------|
| Format strings | Resolved | Not resolved |
| Embedded files | Materialized | Not materialized |
| Path mapping | Materialized to JSON | Not materialized |
| Let bindings | Evaluated | Not evaluated |
| Cancel method | From action template | Always `Terminate` |
| State after failure | `ReadyEnding` | `ReadyEnding` |

## Path Mapping Rules

### extend_path_mapping_rules

```rust
pub fn extend_path_mapping_rules(&mut self, additional: Vec<PathMappingRule>)
    -> Result<(), SessionError>
```

Appends additional path mapping rules after the session's existing rules and
rebuilds the session's `PathMapper` and function library. Rules keep the order
given. The rule whose source path has the most names wins, and between rules for
the same location the one given last wins (see
[expr path-mapping.md § Which rule wins](../expr/path-mapping.md#which-rule-wins)),
so an added rule takes precedence over an existing rule for the same location
(`path_mapping_rules()` still returns both).

Returns `SessionError::InvalidPathMappingRule`, and leaves the rules unchanged,
when an added rule is invalid (a relative source path, or a path longer than 32 KiB) or the rules' trie would pass its size limit. The error's
index counts from the first existing rule.

Used by the worker agent when additional path mapping rules become available after
session creation (e.g., from job attachment manifests).

## Symbol Table Construction

```rust
pub fn build_symbol_table(
    &self,
    task_parameter_values: Option<&TaskParameterSet>,
    base: &SerializedSymbolTable,
) -> Result<SymbolTable, SessionError>
```

`base` is the full symbol table the caller gives the action (`resolved_symtab` of
`enter_environment`, `exit_environment` or `run_task`), normally from `create_job`: it already
holds `RawParam.*`, `Param.*` for Job Parameters other than PATH and LIST[PATH], `Job.Name`,
`Step.Name` and `let` bindings. The method deserializes it via
`base.to_symtab(PathFormat::host())`, which converts path values from the template's storage
format (Posix) to the host's native path format, and adds:

| Symbol | Value | Source |
|--------|-------|--------|
| `Session.WorkingDirectory` | Working dir path (path-mapped) | Session creation |
| `Session.HasPathMappingRules` | `"true"` or `"false"` (bool with EXPR) | Path mapping config |
| `Session.PathMappingRulesFile` | Path to JSON rules file | `materialize_path_mapping()` |
| `Param.<name>` of a PATH or LIST[PATH] Job Parameter | The value, path-mapped | `SessionConfig.job_parameter_values` |
| `Task.Param.<name>` | Task parameter value (path-mapped) | `run_task()` call |
| `Task.RawParam.<name>` | Task parameter value (no path mapping) | `run_task()` call |

It builds no other symbol. In particular it builds no `RawParam.*`, and no `Param.*` of a Job
Parameter that is not PATH or LIST[PATH], from `SessionConfig.job_parameter_values`: those
come from `base`, and an action that reads one `base` lacks fails on an undefined variable.
The PATH and LIST[PATH] `Param.*` values are left out of the symbol tables job creation writes
because their values depend on the Session's path mapping rules; `build_symbol_table` sets
them from its Job Parameter values whether or not `base` holds them, replacing an entry of
`base` of the same name.

`Env.Param.<name>` and `Env.RawParam.<name>` (ENV_PARAMS) are not built here: `enter_environment`
takes them out of the symbol table before it builds the rest, `exit_environment` drops them,
and `run_task` rejects a symbol table that has one ([Task Execution](#task-execution) step 2).
They are layered onto one environment's own scopes from the values it
was entered with; see
[Enter with Environment parameter values](#enter-with-environment-parameter-values-env_params).

PATH-type parameters have path mapping rules applied. A PATH value is a string or a path;
any other value, for `Param.*` or `Task.Param.*`, fails symbol table construction with
`SessionError::Runtime`: `Failed to coerce parameter '<key>': <message>`, where the message
is `ExprValue::coerce`'s for the value and the target `path` (for example `Cannot coerce int
to path`). LIST_PATH parameters have rules applied to each element, whether the value is a
list of strings, a list of paths, or a single path. Any other resolved value that
`ExprValue::coerce` takes to `list[path]`, such as an empty list of another element type (the
Python bindings give `[]` as an empty `list[nulltype]`), is mapped the same way. Any other
LIST_PATH value fails in the same form, with coerce's message for the target `list[path]`
(for example `Cannot coerce int to list[path]`, or `Cannot coerce int to path` for a list of
ints). An unresolved value that coerce accepts has no path to map, so for either type it
fails with `Cannot coerce <value type> to <target>`, the value type as `ExprType` displays it
(such as `unresolved[string]`). A `ListList` built directly with elements that don't match
its element type hint, which `make_list` and the Python bindings never produce, also fails,
naming the parameter. Job parameters are seeded first, then task parameters, each in
byte-wise name order, so when several values are invalid the error names the same one every
time. Values `preprocess_job_parameters` produces always pass these type checks: PATH values
are strings and LIST_PATH values lists of strings. `create_job` copies the values it is given
into `Job.parameters` unchanged, so a job created from other forms (such as LIST_PATH given
as JSON text, or a single string) fails here. A PATH or LIST_PATH value longer than 32 KiB
(`openjd_expr::path_mapping::MAX_PATH_LEN`) fails symbol table construction with
`SessionError::Runtime`: `Failed to apply path mapping to <key>: the path is <n> bytes long,
more than the limit of 32768 bytes`, as `apply_path_mapping` does. The session's path mapping
trie is limited by `SessionLimits::max_path_mapping_trie_bytes` (default 30 MiB).

Task parameter values other than PATH are coerced to their declared parameter type when
seeded, for `Task.Param.*` and `Task.RawParam.*` alike: values cross the language boundary as
strings (an INT parameter arrives as `"5"`), and typed expression evaluation requires typed
symbols, so the value is converted via `ExprValue::coerce` (`"5"` → `Int(5)`, including
element-wise coercion for list types). The string-to-`int` and string-to-`float` coercion
ignores white space around the number (Expression Language §1.2.3, as for the numeric strings
of Template Schemas §7.5): `" 5 "` → `Int(5)`, and `" 2.50 "` → a float that renders `2.50`.
**Divergence from openjd-sessions-for-python:** Python does not parse parameter values, so it
renders `" 5 "` as given. `Task.RawParam.*` of a PATH task parameter is coerced to a string
(its `TaskParameterType::raw_expr_type`, the type template validation checks it against), so
it is the unmapped string whether the value arrives as a string or as a path, as the CLI's
`--task-param` passes it. A `CHUNK_INT` value is bound to both symbols as a `range_expr`, its
`expr_type`: a `range_expr` value as given, and a string parsed and written in canonical
form, except that a string written `<N>-<M>` is marked contiguous, as a `CONTIGUOUS` chunk
is, and keeps that form (`"5-6"` is written `5-6`; `"5,6"` and `"5-6:1"` are written `5,6`).
A string that is not a range expression, or any other value (an int, a list, a path), fails,
naming the parameter. **Divergence from openjd-sessions-for-python:** Python binds a
`CHUNK_INT` value as a string, so an expression template validation accepts, such as
`{{ Task.Param.Frames[0] + 1 }}`, fails there at run time. A value that cannot be coerced to
its declared type (e.g. INT `"abc"`) fails symbol table construction with a
`SessionError::Runtime` naming the parameter.

## Path Mapping Materialization

`materialize_path_mapping()` writes the path mapping rules to a JSON file in the working
directory using the `pathmapping-1.0` format. This file is referenced by
`Session.PathMappingRulesFile` in the symbol table, allowing actions to read and apply
path mapping rules themselves. The rules are written in precedence order
(`PathMapper::rules_by_precedence`): most source path names first, then WINDOWS
before POSIX before URI, then the one given last first. A rule replaced by a later rule
for the same location is left out. A reader that applies the first matching rule, or
one that follows the specification's order (most names, then WINDOWS over POSIX, last
rule for a location), therefore gets the same result as the session, as long as it
splits and compares paths the same way (see
[expr path-mapping.md § Divergence from Python](../expr/path-mapping.md#divergence-from-python)
for where `pathlib` differs).

## Environment Variable Evaluation

`evaluate_env_vars()` computes the cumulative environment variable map:

1. Start with the process environment (`std::env::vars()`)
2. Apply `SessionConfig.os_env_vars` overrides
3. Apply per-action `os_env_vars` overrides
4. For each entered environment (in entry order):
   - Apply `set` changes (from environment `variables` + `openjd_env` directives)
   - Apply `unset` changes (from `openjd_unset_env` directives)

Unset takes precedence over set within the same environment, matching the spec.

## Cancelation

`cancel_action(time_limit, mark_action_failed)`:

1. Validates state is `Running`
2. Sets state to `Canceling`, and records `mark_action_failed` (step 6) before
   anything is delivered, so the result can't be reported first
3. Sends `time_limit` over the watch channel
4. On a cross-user session, writes the cancel command to the helper over the
   session's cancel pipe (the dup of the helper's stdin made at setup). The command
   follows the action's cancel method as the same-user loop does: `TERMINATE` for
   a `TERMINATE` action, and `NOTIFY_THEN_TERMINATE` with the declared grace capped
   at `time_limit` otherwise (see [Choosing the cancel command](embedded-cross-user-helper.md#choosing-the-cancel-command)).
   If the helper doesn't have the action's Run command yet, the action's run gate
   holds the cancel and the run loop writes it right after Run, once, because the
   Unix helper drops a cancel when no command is running (see
   [Cancel before Run](embedded-cross-user-helper.md#cancel-before-run))
5. Cancels the `CancellationToken`; the same-user subprocess loop then applies the
   action's cancel method. The watch value goes first so the run loops classify the
   exit `Canceled` however soon the process ends, and the token last so the
   cross-user token branch knows the command is already handled
6. If `mark_action_failed` is true, the action result is `Failed` instead of `Canceled`

The `time_limit` parameter bounds a `NOTIFY_THEN_TERMINATE` action's grace period:
the process is forcefully killed after the smaller of `time_limit` and the declared
grace, and at once for a zero `time_limit`. A `TERMINATE` action is killed at once
whatever the `time_limit`. Cross-user, the helper command carries the grace in whole
seconds, truncated, so a grace under one second kills at once without the notify
signal.

### SessionCancelHandle

`cancel_action` requires `&mut Session`, which is unavailable while an action-driving
thread owns the `Session` (the embedding pattern used by the Python bindings). For that
case, `Session::cancel_handle()` returns a `SessionCancelHandle` — a thread-safe,
reusable handle over the shared per-action cancel state (token, cancel-request watch
channel, `mark_failed` flag, all behind one `Arc<Mutex<..>>`).

`SessionCancelHandle::cancel(time_limit, mark_action_failed) -> bool`:

- Returns `false` if no action is running (no per-action token installed).
- Otherwise delivers exactly what `cancel_action` delivers, in the same order — the
  `time_limit` over the watch channel, the helper pipe cancel command (cross-user
  sessions; held until the helper has the action's Run command, as for
  `cancel_action`), and the token cancel — while holding the shared lock so the target action cannot change
  mid-delivery.
- On a cross-user session the handle writes the command over the session's own
  cancel pipe, which it shares (an `Arc<File>`) rather than holding a dup of its own.
  So `cancel_handle()` can't fail, and a handle made while the process is out of file
  descriptors still reaches the helper.
- Unlike `cancel_action`, it cannot set the session's transient `Canceling` state
  (the `Session` is owned elsewhere); the state moves directly to the terminal value
  when the canceled action finishes.

Every action installs fresh cancel state, so a cancel never poisons later actions
(contrast with `SessionConfig::cancel_token`, whose cancellation is permanent) and
the same handle works for the life of the session.

## Cleanup

See [Session Lifecycle Contract](#session-lifecycle-contract) for the full cleanup
and teardown guarantees.

`cleanup()` must be called after all environments have been exited. Calling `cleanup()`
while environments are still entered will remove the working directory (unless
`retain_working_dir` is set) but leave the session in an inconsistent state — the
environments' `onExit` scripts will not have run.

## Session Lifecycle Contract

A session manages a stack of environments. After construction, the caller can
enter environments, run tasks, and exit environments in any order — as long as
exits follow LIFO order (most recently entered first). A typical worker agent
pattern is: enter job envs → enter step envs → run tasks → exit step envs →
enter different step envs → run more tasks → exit all → cleanup. This section
collects the cleanup and teardown guarantees in one place.

### Explicit cleanup via `cleanup()`

`cleanup()` is the primary teardown API. It:
1. When `retain_working_dir` is `true`, goes straight to step 5: it removes nothing and
   sends the cross-user helper nothing (§ Drop safety net, item 4, says when the helper
   ends)
2. Shuts down the cross-user helper (if active) via the `"shutdown"` protocol message
3. For cross-user sessions: runs `sudo rm -rf` as the session user to remove files
   owned by that user, then `TempDir::cleanup()` as the process user for any
   remainder, as in step 4
4. For same-user sessions: `TempDir::cleanup()` on the working directory, which
   also removes the embedded files directory inside it. On Windows this can block
   for at least about 31 s while it waits for open files to be released, logging a
   warning after each failed pass (see tempdir.md "Cleanup retries on Windows").
   If it still fails, logs the path and reason at error level and continues
5. Sets state to `Ended`

### Drop safety net

If `cleanup()` is never called, `Session`'s `Drop` impl:
1. Logs a warning ("Session '<id>' was dropped without calling cleanup(). Working
   directory may not have been cleaned up.")
2. Performs a best-effort `remove_dir_all` on the working directory
3. Does **not** perform cross-user cleanup (no async, no sudo)
4. Does **not** shut down the cross-user helper; nor does `cleanup()` of a retained
   Session, which sends the helper nothing. The helper's own `Drop` runs when the
   `Session` is dropped, or earlier, when the future of an environment or Task action
   is dropped mid-run, because that action holds the helper while it runs. What it
   does, and when the helper then ends:
   1. Windows: it terminates the helper, whatever handles to its stdin are open. If the
      helper set up its job object when it started (it continues without one when that
      fails), the job object then ends the action's processes.
   2. Unix: it kills the `sudo` process that started the helper. The helper exits when
      its stdin reaches end of file while it is not running an action.
   3. Unix: its stdin stays open while any write end of it is open: the `Session`'s own,
      until the `Session` is dropped; a `SessionCancelHandle`; a `clone_cancel_writer()`
      dup; or a copy inherited by a process that this process started while the
      `Session` or one of its `SessionCancelHandle`s was alive.
   4. Unix: a helper running an action keeps running until its runner ends the action,
      as embedded-cross-user-helper.md § Runner: poll(2) for concurrent stdin + child
      stdout describes. Then case 2 or 3 applies. The runner ends an action in one of
      two ways:
      1. With no hard kill: at the command's exit, then after at most
         `OUTPUT_DRAIN_AFTER_COMMAND_EXIT` (5 s) while a process the command started
         still holds its output open. That process is not killed.
      2. After a hard kill (a `TERMINATE` cancel, or a `NOTIFY_THEN_TERMINATE` notify
         period that escalates): at the command's exit it kills the command's process
         group with SIGKILL, then drains the output with no deadline. A descendant that
         left the group and still holds the output keeps the helper in the action until
         that descendant exits or closes it.

   The Unix cases hold when `sudo` runs the helper without a pseudo-terminal, as it does
   when it has no controlling terminal.
5. Skips removal if `retain_working_dir` is `true`

Callers should always call `cleanup()` explicitly. The `Drop` safety net exists only
to prevent leaked temp directories during development and debugging.

### retain_working_dir

When `SessionConfig.retain_working_dir` is `true`, the working directory, the
embedded files directory inside it and everything in them stay on disk however the
session ends: `cleanup()`, a drop without `cleanup()`, or an unwind. `with_config`
calls `TempDir::keep()` on both directories after its last step that can fail, just
before it returns the `Session`, so neither `TempDir`'s own `Drop` removes them.
`cleanup()` still transitions the session to `Ended`; it sends the cross-user helper
nothing, and § Drop safety net, item 4, says when the helper ends. The caller removes
the directory when it is done with it. In a cross-user session, files the session user
wrote there may be removable only as that user (for example with `sudo -u <user> rm
-rf`), as the non-retained `cleanup()` does. This is used for debugging — the operator
can inspect the working directory contents after the session.

The cases where the directories go or stay:

1. `with_config` fails after setting up the directories (creating them and setting
   their ownership and permissions), for example when the cross-user helper cannot be
   started: it returns no `Session` and removes them, whatever `retain_working_dir`
   says.
2. `with_config` returns a retained `Session`: from then on the directories stay,
   including when a consuming builder such as `with_path_mapping` returns an error and
   drops the `Session`. The path is in the "Session Working Directory" log line that
   `with_config` writes.

## drive_action

`drive_action()` is the core async loop that runs an action to completion:

```rust
async fn drive_action(&mut self, action_future, message_rx) -> ActionResult {
    tokio::pin!(action_future);
    loop {
        tokio::select! {
            result = &mut action_future => { /* drain remaining messages, return */ }
            Some(msg) = message_rx.recv() => { self.apply_message(msg); }
        }
    }
}
```

This runs the subprocess future concurrently with message processing. When the subprocess
exits, any remaining messages in the channel are drained before returning. The `&mut self`
borrow is safe because the subprocess runs in a separate future — only the channel
connects them.

### apply_message

Handles each `ActionMessage` variant:

| Message | Effect |
|---------|--------|
| `Progress(v)` | Updates `action_status.progress` |
| `Status(s)` | Updates `action_status.status_message` |
| `Fail(s)` | Updates `action_status.fail_message` |
| `SetEnv { name, value }` | Adds to current environment's change set |
| `UnsetEnv { name }` | Adds unset to current environment's change set |
| `RedactedEnv { name, value }` | Same as SetEnv + adds value to redaction set |
| `CancelMarkFailed` | Sets `action_status.fail_message` (replacing any earlier `Fail` text), triggers cancelation with `mark_action_failed = true` |

After each message, the user callback is invoked with the updated `ActionStatus`.


## Builder Methods

After constructing a `Session` via `with_config`, several builder methods configure
optional features before the first action:

### with_path_mapping

```rust
pub fn with_path_mapping(self, rules: Vec<PathMappingRule>) -> Result<Self, SessionError>
```

Replaces the session's path mapping rules, keeping the order given. Fails with
`SessionError::InvalidPathMappingRule` when a rule is invalid (a relative source path, or a path longer than 32 KiB) or the rules' trie would pass its size limit. Called immediately after construction when path mapping rules are
known at session creation time. `Session::with_config` builds the session's
`PathMapper` from `SessionConfig::path_mapping_rules` the same way and fails with
the same error.

### with_profile

```rust
pub fn with_profile(self, profile: ModelProfile) -> Self
```

Replaces the session's `ModelProfile`, the same setting as `SessionConfig::profile`.
The profile controls:
- Whether `openjd_redacted_env` directives are processed (requires `REDACTED_ENV_VARS`
  extension or revision > v2023_09)
- Which expression functions format string evaluation can call. The session builds its
  function library from the profile and its path mapping rules
  (`FunctionLibrary::for_profile`), and rebuilds it whenever either changes.

### get_enabled_extensions

```rust
pub fn get_enabled_extensions(&self) -> Vec<String>
```

Returns the sorted list of enabled extension names for this session. Returns an empty
vec if no profile is set. Used by the worker agent to report which
extensions are active.

## Public Accessors

Read-only accessors on `Session`:

| Accessor | Return type | Description |
|----------|-------------|-------------|
| `session_id()` | `&str` | The session's unique identifier |
| `state()` | `SessionState` | Current lifecycle state |
| `working_directory()` | `&Path` | Path to the session's working directory |
| `files_directory()` | `&Path` | Path to the embedded files subdirectory |
| `environments_entered()` | `&[EnvironmentIdentifier]` | Stack of entered environment IDs (entry order) |
| `path_mapping_rules()` | `&[PathMappingRule]` | Current path mapping rules, in the order given |
| `action_status()` | `Option<ActionStatus>` | Snapshot of the current/most-recent action status. `None` if no action has run. |
| `clone_cancel_writer()` | `Option<std::fs::File>` | Clone the cross-user helper's cancel pipe (a new dup of its stdin); `None` without one or if the dup fails. The session's own cancel paths don't use it (`cancel_handle()` shares the session's pipe). Writing to it directly bypasses the cancel command builder and the ordering against the action's Run command (the Unix helper drops a cancel written before Run), so callers should use `cancel_handle()`. |
| `override_action_state(state)` | `()` | Override the action state. Used by PyO3 bindings to convert Failed → Canceled when cancel was requested externally. |

## enter_environment_with_output

```rust
pub async fn enter_environment_with_output(
    &mut self,
    env: &Environment,
    resolved_symtab: &SerializedSymbolTable,
    identifier: Option<&str>,
    os_env_vars: Option<&HashMap<String, String>>,
) -> Result<(String, String), SessionError>
```

Variant of `enter_environment` that returns both the environment identifier and the
captured stdout from the `onEnter` script as `(identifier, stdout)`. It takes the same
arguments, the Environment's full symbol table included, and reads the Environment parameter values (ENV_PARAMS) from the symbol table the same
way, so whether a caller passes values and whether it gets the stdout back are independent
choices. The regular
`enter_environment` wraps this and discards the stdout.

The CLI's `run` command and the worker agent use the regular `enter_environment`; the
worker agent observes output through the real-time callback.

Note: stdout is only captured when `SessionConfig.debug_collect_stdout` is `true`.

## Redaction

### redact

```rust
pub fn redact(&self, text: &str) -> String
```

Replaces all known redacted values in `text` with `"********"`. Values are sorted by
length descending before replacement so longer matches take precedence over shorter
overlapping ones (e.g., `"FOOBAR"` is replaced before `"BAR"`).

The redacted value set is populated from `openjd_redacted_env` directives processed
during environment entry and task execution.

## Duplicate Environment Identifier Rejection

When `enter_environment` is called with an explicit `identifier` that has already been
entered in the session, it returns `SessionError::DuplicateEnvironment`, whose message is
`"Environment {id} has already been entered in this Session."`, and changes nothing. This
prevents accidentally entering the same environment twice, which would corrupt the LIFO
stack.

## Environment Variable Normalization

On Windows, environment variable names are case-insensitive. The internal
`normalize_env_key()` function uppercases all env var keys on Windows to prevent
mixed-case duplicates from causing undefined behavior in the Win32 API. On POSIX,
keys are passed through unchanged.

## debug_collect_stdout

`SessionConfig.debug_collect_stdout: bool` (default `false`) controls whether subprocess
output is accumulated into `SubprocessResult.stdout` / `ActionResult.stdout`. When
`false`, output is still streamed through the `ActionFilter` and callback in real time,
but the collected `String` stays empty — preventing unbounded memory growth.

Intended for debugging only. Production callers should leave this `false` and observe
output through the real-time callback.

## echo_openjd_directives

`SessionConfig.echo_openjd_directives: bool` (default `true`) controls whether
recognised `openjd_*` directive lines from subprocess stdout are echoed to the
session log. The default matches the Python reference implementation
(`openjd-sessions-for-python`'s `ActionMonitoringFilter` defaults to echoing
directives). Recognised directives are:

| Directive | Effect |
|-----------|--------|
| `openjd_progress: <float>` | Update action progress percentage |
| `openjd_status: <string>` | Update human-readable status |
| `openjd_fail: <string>` | Set failure reason and cancel |
| `openjd_env: NAME=VALUE` | Set environment variable for subsequent actions |
| `openjd_redacted_env: NAME=VALUE` | Set env var and redact value in logs |
| `openjd_unset_env: NAME` | Unset environment variable |
| `openjd_session_runtime_loglevel: LEVEL` | Change runtime log level |

When `true`, the directive line is logged after redaction is applied (so the
secret value in `openjd_redacted_env` is replaced with `********` before reach
the log). When `false`, recognised directives are still parsed and acted on
(progress/status updates, env-var changes, redacted-value registration, …) but
the directive lines themselves are filtered out of the log stream — only
non-directive command output reaches the log.

Implementation: the flag is forwarded down to `ScriptRunnerBase` via
`with_echo_openjd_directives` and passed directly as
`ActionFilter::new`'s `echo_openjd_directives` argument.

### Redaction interaction

Setting `echo_openjd_directives = false` is **not** a security feature. Values
from `openjd_redacted_env` directives are added to the session's redaction set
*before* the originating line is considered for pass-through, so:

* When echoing is on (the default), the directive line itself is rewritten to
  `NAME=********` before it ever reaches the log handler.
* Subsequent occurrences of the secret value in any log line — directive or
  not — are also redacted on the way through `apply_redaction`, regardless of
  this flag.

The flag's purpose is operator UX: removing the noisy directive lines from the
log when a job emits many `openjd_progress` updates per second, for example,
or when an operator wants the log to reflect only the underlying tool's output
and not the OpenJD orchestration metadata. Use redaction (the
`REDACTED_ENV_VARS` extension) to keep secrets out of logs; use this flag to
keep the log readable.
