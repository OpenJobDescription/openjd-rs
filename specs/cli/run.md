# run Command

## Purpose

`openjd run <path>` executes a job template locally in an OpenJD session. It is the
most complex command in the CLI, orchestrating the full session lifecycle: template parsing,
parameter resolution, job creation, environment enter/exit, task iteration with adaptive
chunking, embedded file materialization, let binding evaluation, and structured result output.

## Interface

```
openjd run <PATH> [--step <STEP>] [-p <KEY=VALUE>]... [-t <KEY=VALUE>]...
    [--tasks <JSON|file://path>] [--maximum-tasks <N>]
    [--environment <PATH>]... [--path-mapping-rules <JSON|file://path>]
    [--run-dependencies] [--no-run-dependencies]
    [--extensions <EXT>] [--preserve] [--verbose]
    [--timestamp-format <FMT>] [--output <FMT>]
```

### Arguments

| Argument | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `path` | `PathBuf` | Yes | — | Path to the job template file |
| `--step` | `Option<String>` | No | — | Step to run (auto-selects if single step; runs all if omitted with multi-step job) |
| `-p`, `--parameter` | `Vec<String>` | No | — | Job parameters |
| `-t`, `--task-param` | `Vec<String>` | No | — | Explicit task parameter values for a single task |
| `--tasks` | `Option<String>` | No | — | JSON array or file of task parameter sets |
| `--maximum-tasks` | `i64` | No | `-1` | Max tasks to run (-1 = all) |
| `--environment` (alias `--env`) | `Vec<PathBuf>` | No | — | Environment Template files, attached in the order given (see [Environment Templates](#environment-templates-and-environment-parameters-env_params)) |
| `--path-mapping-rules` | `Option<String>` | No | — | Path mapping rules (JSON or file://) |
| `--run-dependencies` | `bool` | No | `false` | Run transitive dependency steps first |
| `--no-run-dependencies` | `bool` | No | — | Explicit opt-out (default behavior) |
| `--extensions` | `Option<String>` | No | all | Comma-separated extension names |
| `--preserve` | `bool` | No | `false` | Keep the session working directory, with the files the run wrote there and its embedded files directory, after the run ends, and print its path |
| `--verbose` | `bool` | No | `false` | Enable DEBUG-level logging |
| `--timestamp-format` | `String` | No | `relative` | Log timestamp format: `relative`, `local`, `utc` |
| `--output` | `String` | No | `human-readable` | Output format: `human-readable`, `json`, `yaml` |

### Mutual Exclusivity

Three task selection modes are mutually exclusive (enforced by clap `conflicts_with_all`):

- `--task-param` — Run a single task with explicit parameter values
- `--tasks` — Run specific tasks from a JSON array
- `--maximum-tasks` — Run up to N tasks from the parameter space

### RunArgs Struct

```rust
#[derive(Args)]
pub struct RunArgs {
    pub path: PathBuf,
    #[arg(long)]
    pub step: Option<String>,
    #[arg(short = 'p', long = "parameter")]
    pub parameters: Vec<String>,
    #[arg(long = "task-param", short = 't', action = clap::ArgAction::Append,
          conflicts_with_all = ["tasks", "maximum_tasks"])]
    pub task_params: Vec<String>,
    #[arg(long = "tasks", conflicts_with_all = ["task_params", "maximum_tasks"])]
    pub tasks: Option<String>,
    #[arg(long = "environment", alias = "env")]
    pub environments: Vec<PathBuf>,
    #[arg(long = "path-mapping-rules")]
    pub path_mapping_rules: Option<String>,
    #[arg(long = "run-dependencies")]
    pub run_dependencies: bool,
    #[arg(long = "no-run-dependencies")]
    pub no_run_dependencies: bool,
    #[arg(long = "maximum-tasks", default_value = "-1")]
    pub maximum_tasks: i64,
    #[arg(long = "extensions")]
    pub extensions: Option<String>,
    #[arg(long)]
    pub preserve: bool,
    #[arg(long)]
    pub verbose: bool,
    #[arg(long = "timestamp-format", value_parser = ["relative", "local", "utc"],
          default_value = "relative")]
    pub timestamp_format: String,
    #[arg(long = "output", value_parser = ["human-readable", "json", "yaml"],
          default_value = "human-readable")]
    pub output: String,
}
```

## Execution Pipeline

The async `execute()` entry point delegates to cohesive execution phases. A
`RunContext` owns the run's one `Session`, entered-environment ledger, failure state,
interruption flag, task count, run start time, and the Session's working directory once
it has ended with `--preserve`.

```
execute(args).await
  │
  ├── 1. SETUP
  │   ├── Enable verbose logging if --verbose
  │   ├── Initialize SESSION_START and TIMESTAMP_FORMAT globals
  │   ├── Read and parse job template
  │   ├── Read and parse environment templates (--environment)
  │   ├── Parse CLI parameters → input_values
  │   ├── Load path mapping rules
  │   ├── preprocess_job_parameters() with the --environment templates
  │   │   → param_values
  │   └── create_job() with the --environment
  │       templates → Job, whose job_environments start with the attached
  │       Environments
  │
  ├── 2. SELECTION AND PREFLIGHT
  │   ├── Resolve step selection (explicit / auto-select / all)
  │   ├── Parse explicit task params and require a parameter space
  │   └── Determine step execution order
  │
  ├── 3. SESSION CREATION
  │   ├── Create SessionConfig from parameters, path rules, and model profile
  │   └── Session::with_config()
  │
  ├── 4. STEP EXECUTION
  │   └── For each step, in order (stopping after a failure or an interruption):
  │       ├── Move to the step's job environments: exit entered ones (LIFO)
  │       │   down to the longest prefix the step also enters with equal
  │       │   Environment parameter values, then enter the rest with its values
  │       ├── Enter step environments
  │       ├── Execute tasks (explicit, lazy iteration, or no-param single task)
  │       └── Exit step environments (reverse order)
  │
  ├── 5. ENVIRONMENT EXIT
  │   └── Exit every entered environment (LIFO), including any whose
  │       enter action failed (cleanup guarantee)
  │
  └── 6. RESULTS
      ├── Treat any observed interruption as a failed run
      ├── Capture run duration (before filesystem cleanup)
      ├── Cleanup session; with --preserve it keeps the working directory and
      │   only shuts down the cross-user helper. Otherwise, on Windows it can
      │   block and print per-pass warnings while it waits for open files
      ├── Print session summary (format depends on --output)
      └── Exit with code 1 if any action failed
```

The environment ledger is manipulated only through `RunContext` methods.
Each step unwinds to its pre-step baseline before propagating an error, and
the outer execution phase always unwinds the remaining environments. Thus a
`Session::run_task()` error cannot bypass environment cleanup.

Job creation (with the RFC 0008 single-layer check) and selection happen before session
creation. Invalid runs therefore do not create a working directory or print session-start
banners.

## Step Selection Logic

The step selection has three modes:

1. **Explicit `--step`** — Run the named step. Error if the name doesn't match any step.
2. **Auto-select** — If the job has exactly one step and no `--step` is provided, that
   step is selected automatically.
3. **All steps** — If the job has multiple steps and no `--step` is provided, all steps
   run in topological order (`StepDependencyGraph`). Explicit task params (`--task-param`, `--tasks`) are not allowed
   in this mode because they're ambiguous across steps.

When `--run-dependencies` is set with an explicit step, `resolve_step_dependencies()`
computes the transitive closure of dependencies and returns them in topological order
(dependencies before dependents) via recursive DFS.

Selection does not change which Environments a Step's Tasks run with: before each Step the
Session moves to that Step's Environments ([Moving between Steps](#moving-between-steps)), so
`--step C` for a Step that does not request an `ON_REQUEST` Environment does not enter it,
even if another Step of the Job does.

## Task Execution Modes

Within a selected step, tasks execute in one of three modes:

### No Parameter Space

If the step has no `parameterSpace`, a single task runs with no task parameters.
Supplying `--task-param` or `--tasks` for such a step is rejected during preflight.

### Explicit Task Parameters

When `--task-param` or `--tasks` is provided, the CLI runs exactly the specified tasks.
Task parameter values are injected as `Task.Param.<name>` and `Task.RawParam.<name>` in
the symbol table. Each value is coerced to the type the step's parameter space declares
for it (`coerce_task_params` in `run/params.rs`): `INT` and `FLOAT` values are parsed, ignoring
white space around the number as for a template's numeric strings (Template Schemas §7.5), so
`--tasks '[{"Frame": " 7 "}]'` is `7`, and a `CHUNK[INT]` value is parsed as a range expression.
The error for a value that does not parse quotes it as given
(`Task parameter 'Frame': expected INT, got '7 0'`). For a `CONTIGUOUS` `CHUNK[INT]` parameter
the value carries the contiguous display flag, so it is written `<N>-<M>` even with one or
two values (`-t Frame=5-6` is written `5-6`, not `5,6`), as Template Schemas §3.4.1.5
requires and as the chunks the CLI computes itself are.

The value is accepted when it has the same values as one of the step's chunks
(`RangeExpr` equality is by value), however it is spelled, and the parameter-space error
quotes it in the form the chunk is written. **Divergence from openjd-cli (Python):** for a
`CONTIGUOUS` parameter, Python rejects a value not spelled `<N>-<M>` (`-t Frame=5,6` gives
`... is not a contiguous interval like '1-5' as required by the chunk range constraint`),
while openjd-rs accepts it when `5-6` is a chunk and writes it `5-6`; and for `-t Frame=5`
when `5` is not a chunk, openjd-rs's error quotes the value as `'5-5'`.

### Lazy Parameter Space Iteration

The default mode iterates the step's parameter space lazily via
`StepParameterSpaceIterator`. The iterator is never collected into a `Vec` — tasks are
consumed one at a time, which is critical for large parameter spaces (e.g., 100,000 frames)
that would exhaust memory if materialized.

For each task:
1. Get the next parameter set from the iterator
2. Copy it into a `TaskParameterSet`
3. Call `Session::run_task()`; the sessions crate builds symbols and materializes the script
4. Check the result and stop on failure

`--maximum-tasks` limits the iteration count. A value of -1 (default) means no limit.

## Adaptive Chunking

When a step uses `CHUNK[INT]` task parameters (from the TASK_CHUNKING extension), the
iterator produces chunks of varying size. The CLI implements adaptive chunking to
dynamically adjust chunk sizes toward a target runtime:

```
For each completed task:
1. Count items in the chunk (from the RangeExpr value)
2. Accumulate total items and total duration
3. If the cumulative duration is zero or non-finite, keep the current chunk size and wait
   for a measurable sample
4. Compute duration_per_task = total_duration / total_items
5. Compute ideal_chunk_size = target_runtime_seconds / duration_per_task
6. For the first 10 tasks, blend: 75% current + 25% ideal (conservative ramp)
7. Clamp to minimum of 1
8. Update iterator's default task count if changed
```

Deferring adjustment when elapsed time is not measurable prevents a zero duration from
producing an infinite ideal size that would saturate to `u64::MAX`. Item counts and chunk
sizes are `u64`, matching `StepParameterSpaceIterator`, so they are exact on 32-bit targets too. The blending in step 6
prevents wild oscillation when early tasks have atypical durations. After 10 tasks, the
estimate stabilizes and the ideal size is used directly.

`target_runtime_seconds` comes from the step's CHUNK[INT] parameter definition. If not
specified or zero, the model layer's `StepParameterSpaceIterator` sets `chunks_adaptive()`
to `false` (it requires `target_runtime_seconds > 0`), so `is_adaptive` is `false` in the
CLI and the entire adaptive adjustment block is skipped. The iterator uses its
`defaultTaskCount` as-is throughout execution.

## Environment Lifecycle

`openjd run` runs every selected Step in one Session, with session ID `cli-<pid>` and one
working directory. The combined Job's `job_environments` (`job_envs` below) list the
attached Environments first, then the Job Template's own. Before each Step the Session moves
to the Job Environments that Step enters (see [Moving between
Steps](#moving-between-steps)):

```
For each step:
  Exit:   the entered job_envs the step does not keep, most recent first
  Enter:  the step's job_envs not yet entered, in Job order
  Enter:  step_envs[0], step_envs[1], ...
  (run tasks)
  Exit:   step_envs[N], ..., step_envs[1], step_envs[0]
Exit:   every entered job_env, most recent first
```

When every Step enters the same Job Environments with equal values, as in every Job whose
documents do not list `ENV_PARAMS`, the Session enters them once before the first step and
exits them once after the last.

Job creation gives each Job Environment, attached or the Job Template's own, a
`resolved_symtab` holding the TEMPLATE-scope values it was resolved with (see
[job-creation.md](../model/job-creation.md#the-result)). The CLI passes that symbol table when it
enters or exits the Environment (the Session takes an Environment's full symbol table and builds
no job-scope symbol itself, see [session.md § Enter](../sessions/session.md#enter)), so its
`onEnter`, `onExit`, and `variables` see `Job.Name`
and `Job.EnvNames` (with `EXPR`), and the session's RFC 0008 wrap-hook dispatch merges it into hook scope,
so a wrap hook sees an Environment Template's own `Param.*`/`RawParam.*` values.

A Step Environment is entered with its own `resolved_symtab`, which job creation writes from
its Step's scope, and each Task runs with the Step's `resolved_symtab`.

**Single-wrap-layer check (RFC 0008).** Job creation applies the single-layer rule to every
Step's Environment set and rejects the Job if more than one environment in a set defines a
wrap hook (see [job-creation.md](../model/job-creation.md#step-7-value-checks-and-the-single-layer-rule)).
It checks every Step of the Job, so `--step` does not exempt the Steps a run does not select.
The RFC requires rejection "before entering any Environment", so this happens before the
first wrapper's own `onEnter` can run. The session's enter-time check
(`SessionError::MultipleWrapEnvironments`) remains as defense in depth for library callers.

Every entered environment — template, job, and step scoped — is tracked in an
`entered_envs` list of `EnteredEnvironment` values containing its identifier,
name, symbol table, and, for a Job Environment, its index in the combined Job's
`job_environments` and the Environment parameter values it was entered with. A failed
enter action marks the session
failed but still records the environment (the session keeps a failed-enter environment on its stack),
prints the failing action's `Process exited with code: N` line when it has an
exit code (a failure before the action starts, such as a symbol table that can't
be built, has none), and skips
entering further environments and running tasks. Step environments are
unwound to the pre-step baseline at the end of each step (or after a step-env
enter failure); before the next step, Job Environments are unwound to the prefix that step
keeps; final cleanup then exits every remaining recorded environment in LIFO order. This is
the OpenJD cleanup guarantee (extended to wrapped
exits by RFC 0008 "Lifecycle and cleanup guarantees"): every environment
entered or attempted has its `onExit` (or substituted `onWrapEnvExit`) run
before the session ends, unless the exit call itself fails before its action
starts (for example when the exit's symbol table can't be built), which the
session counts as the exit. An environment rejected before entry is not recorded
and not exited.

## Environment Templates and Environment Parameters (ENV_PARAMS)

Each `--environment` file is an Environment Template that the scheduler attaches, in the
order given (§3.2.1), labeled with its path as given when job creation accepts that as a
label (`AttachedEnvironmentTemplate::is_valid_label`), the path does not repeat an earlier
one, and it does not start with `EnvironmentTemplate[`; otherwise it is named by its
position, `EnvironmentTemplate[i]`, so any path works and one file may be given twice. A
file that does not parse or validate fails the run with `Environment Template '<path>':
<error>`. The CLI merges the Job Parameter definitions of all the documents
(`preprocess_job_parameters`, §1.2.1, with the attached templates, so its messages name each
document by its label too), then calls `openjd_model::create_job` with the attached templates,
the merged values, and the Job Template's default validation context with the CLI's caller
limits. It does so for every Job Template, whether or not a document lists `ENV_PARAMS`. Job
creation resolves the `environment:` entries against the attached Environments, fixes each
Step's Environment set, and computes each Step's effective values (Template Schemas §7.4.1;
see [job-creation.md](../model/job-creation.md#environments-and-their-values-env_params)).

What the CLI adds:

- Job creation reports no warnings, so `openjd run` prints none; `openjd check` with the same
  `--environment` templates prints the submission's warnings.
- A job-creation error fails the run with exit code 1 before any Session starts. With
  `--environment` it is one `Submission` validation error whose paths start with the
  document, and without it a `JobTemplate` validation error with the Job Template's own
  paths. Like every job-creation error it is followed by the Job Template's help text:

  ```
  ERROR: Model validation error: 1 validation error for Submission
  JobTemplate -> steps[0] -> dependencies[0] -> parameters -> Seats:
  	is not a valid INT value: Cannot parse 'abc' as integer
  ```

  Errors are listed in job creation's order (see
  [job-creation.md](../model/job-creation.md#error-order)).
- `openjd run` does not match host requirements against the local host. Job creation still
  combines each Step's (§3.3.3) and rejects a conflict, and `openjd summary` shows the
  combined set.

### Moving between Steps

A Session may run a Step's Tasks only when the Environments it has entered are exactly the
Step's, entered with equal values (§3.2.2, How Jobs Are Run). Before each selected Step, in
the order they run, `openjd run` moves its Session:

1. It lists the combined Job's Environments that the Step enters
   (`job::Step::enters_job_environment`), in Job order, each with the Step's values for it
   (`job::Step::environment_parameters_for`). Both look an Environment up by document and
   name, since an attached Environment may share its name with a Job Environment (§3.2.1
   item 4).
2. It keeps the longest prefix of the entered Job Environments in which every entry is the
   same Environment (the same index in `job_environments`) entered with values equal to the
   Step's (`EnvironmentParameterValues::values_equal`, §3.2.2), or with no values on both
   sides.
3. It exits the rest, most recently entered first, and then enters the Step's remaining
   Environments in order.

An environment above the first difference is exited and entered again even when its own
values are unchanged, because exits follow the reverse of entry order. For example, if Step
A enters `First`, the `ON_REQUEST` `Middle`, and `Last`, and Step B enters only `First` and
`Last`, the Session exits `Last` and `Middle` and enters `Last` again before B. Steps are
never reordered to reduce re-entries.

The run prints no message of its own for a move. The `Exiting Environment: <name>` and
`Entering Environment: <name>` banners, which precede the Step's `Running step '<name>'`
line, show it. A move exits environments the way the end of the run does, so an Environment
entered under an RFC 0008 wrapper is exited through the wrapper's `onWrapEnvExit` while the
wrapper is still entered, and entered again through its `onWrapEnvEnter`. A failed action or
an interruption stops the run before the next Step's move. A failed `onExit` or `onEnter`
during a move stops it too: the Session enters no further environment and does not run the
Step, then exits every entered environment (including one whose enter failed), and the run
fails.

### Environment parameter values

Each Job Environment is entered through `Session::enter_environment` with the Step's
values for it in the symbol table it enters with: `EnvironmentParameterValues::environment_symbol_table` on the
Environment's own `resolved_symtab`, which adds them as `Env.RawParam.*` and, for values other
than PATH and LIST[PATH], `Env.Param.*`. An Environment that declares no parameters, and every
Step Environment, is entered with its symbol table unchanged. `run` gets its Job only from `create_job`,
whose values `environment_symbol_table` accepts: they are a JSON array of at most 50 entries per
Environment (the `envParameterDefinitions` limit), and the fuzz crate's model target checks every
Job it creates, on the Environment's own symbol table. Were it to refuse them, the enter would fail
with `ERROR: Environment setup failed: <error>` before the Session is called. After the `Entering Environment` banner the values are
printed before path mapping, in parameter-name order (not declaration order), in the display
form `Param.*` values use (`ExprValue::to_display_string`):

```
Environment parameter values:
Channels(STRING) = conda-forge
Packages(STRING) = ffmpeg=7
```

A RANGE_EXPR value prints in canonical form (`1,2,3` as `1-3`), a FLOAT with the text it was
written with (`3.10`), a list as `[1, 2]` or `["/a", "/b"]`, and a PATH value or LIST[PATH]
element as stored, on every host (`/in.mp4` stays `/in.mp4` on Windows). The Session binds
the values as `Env.Param.*` and `Env.RawParam.*` for that Environment only, and reuses them for
its `onExit` and wrap hooks (see
[session.md](../sessions/session.md#enter-with-environment-parameter-values-env_params)).

## Script Runtime Delegation

The CLI passes the instantiated `StepScript`, task parameter values, and the step's
serialized symbol table to `Session::run_task()`. The sessions crate owns script-level
`let` evaluation, embedded-file allocation and materialization, action format-string
resolution, subprocess execution, and path-mapping symbol materialization. The CLI only
selects and sequences tasks.

## Host-Context Function Library

The CLI passes the instantiated job's `ModelProfile` and path-mapping rules through
`SessionConfig`. `Session::with_config()` derives the matching expression profile and
host-context function library used by environment and task actions.

## Session Configuration

The `SessionConfig` struct is populated with:

| Field | Source |
|-------|--------|
| `session_id` | `"cli-{pid}"` where pid is the current process ID |
| `job_parameter_values` | From `preprocess_job_parameters()` |
| `path_mapping_rules` | From `--path-mapping-rules` (None if empty) |
| `retain_working_dir` | From `--preserve` |
| `callback` | `None` (CLI doesn't use action callbacks) |
| `os_env_vars` | `None` (inherit current environment) |
| `session_root_directory` | `None` (use system temp) |
| `user` | `None` (run as current user) |
| `profile` | `ModelProfile` built from the job template's declared extensions |
| `limits` | `SessionLimits` with `max_resolved_arg_len = common::DEFAULT_MAX_ARG_LEN` (the CLI's uniform 32K-character default — see [check.md § Caller-Limits Policy](check.md#caller-limits-policy)); everything else `None` |

The same OS-max cap applies at every enforcing stage the CLI drives:
template decode uses `common::caller_limits()` (early failure on the
lower bound), `create_job` carries the same limits on its
`ValidationContext` (early failure once parameter values are bound),
and the session mirrors them via `SessionConfig::limits` (the
authoritative check on final values). As its job-creation context the CLI passes
`job_template.default_validation_context()` with those caller limits.

## Result Output

After all steps complete (or on failure), the command prints a summary:

### Human-Readable

```
--- Results of local session ---

Session ended successfully
Working directory preserved at: /tmp/OpenJD/k3x9_q2m

Job: MyJob
Step: Render
Duration: 42.123 seconds
Chunks run: 100
```

With `--preserve`, the directory that line names exists after `openjd run` exits,
whether the run succeeded, a Task failed, or it ended with an error before the
summary, which still prints the `Working directory preserved at:` line. The CLI
never removes it; the user does.

### JSON

```json
{
  "status": "success",
  "message": "Session ended successfully",
  "job_name": "MyJob",
  "step_name": "Render",
  "duration": 42.123,
  "chunks_run": 100
}
```

### YAML

```yaml
status: success
message: Session ended successfully
job_name: MyJob
step_name: Render
duration: 42.123
chunks_run: 100
```

## Error Handling and Exit Codes

- Exit code 0: All actions completed successfully
- Exit code 1: Any action failed, setup failed, or interruption was observed

On action failure, the session continues to exit environments (cleanup) but skips
remaining tasks. The `session_failed` flag tracks whether any action returned a
non-`Success` state.

An interruption signal cancels the active session action. On Unix the handled
signals are SIGINT and SIGTERM; on Windows they are Ctrl+C and Ctrl+Break
(Ctrl+Break matters because a process started with CREATE_NEW_PROCESS_GROUP —
as worker tooling typically does — cannot receive Ctrl+C, making
CTRL_BREAK_EVENT the only console event another process can deliver to the
CLI alone). An interruption observed between actions also marks the run
failed, so stopping between environment entries cannot produce a successful
zero-task result. The run prints "Interruption signal received.", reports the
session as failed, and exits with code 1.

Setup errors (file not found, parse failure, invalid parameters) return immediately
via `Result::Err`, which `main()` prints to stderr before exiting with code 1.

## Differences from Python CLI

| Aspect | Python | Rust |
|--------|--------|------|
| Session wrapper | `LocalSession` context manager | Direct `Session` API calls |
| Signal handling | SIGINT/SIGTERM handlers with `cancel()` | Tokio signal task cancels the session token |
| Adaptive chunking | In `LocalSession._run_tasks_adaptive_chunking()` | Inline in task iteration loop |
| Step ordering | `StepDependencyGraph` topological sort for all-steps mode | `StepDependencyGraph` topological sort |
| Environment conversion | Implicit (Python sessions accept template types) | Done by job creation (`create_job`) |
| Callback | `LocalSession._action_callback()` handles states | No callback; result checked after each await |
