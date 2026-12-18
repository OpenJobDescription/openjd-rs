# openjd-cli Architecture

## Crate Position in the Workspace

The `openjd-cli` crate is the binary entry point that depends on all three library crates:

```
openjd-cli
├── openjd-model      # Template parsing, validation, job creation, parameter spaces
├── openjd-sessions   # Session runtime, subprocess execution, environment lifecycle
└── openjd-expr       # Expression evaluation, symbol tables (used directly for run-time eval)
```

The CLI is a thin orchestration layer. It parses user arguments, delegates to the library
crates for all domain logic, and formats output. No template parsing, validation, or
session management logic lives in the CLI crate itself.

## Module Layout

```
src/
├── main.rs       # Entry point: Cli/Commands structs, SessionLogger, the run runtime
├── check.rs      # CheckArgs + execute(): template validation
├── summary.rs    # SummaryArgs + execute(): job/step summary output
├── run/
│   ├── mod.rs    # RunArgs, RunContext, lifecycle primitives
│   ├── execution.rs # Preflight, step/task execution, reporting phases
│   ├── params.rs # Job/task parameter and path mapping parsing
│   └── result.rs # Structured run result
└── help.rs       # Context-aware help: template-driven --help for run command
```

Each command module exports an `Args` struct (clap derive) and an `execute()` function.
`main.rs` dispatches to the appropriate `execute()` based on the parsed subcommand.

## Dependencies

| Dependency | Purpose |
|------------|---------|
| `openjd-model` | `parse::*` (template, job parameter file and task file parsing and template decoding), `create_job`, `preprocess_job_parameters`, `check_environment_templates` and `known_environment_statuses` (`ENV_PARAMS`), `StepParameterSpaceIterator`, job/template types |
| `openjd-sessions` | `Session`, `SessionConfig`, `ActionState`, `PathMappingRule` |
| `openjd-expr` | `ExprValue`, `SymbolTable`, serialized symbol tables, host path format |
| `clap` | Argument parsing via derive macros (`Parser`, `Subcommand`, `Args`) |
| `serde_json` | JSON output formatting, inline JSON parameter parsing, path mapping rule loading |
| `serde-saphyr` | YAML output formatting and YAML parameter/task file loading |
| `tokio` | Async runtime (`rt-multi-thread`, `macros`, `signal`) for session execution |
| `log` | Logging facade; custom `Log` impl that prints subprocess output and `EXCEPTION_INFO` warnings and errors |
| `jiff` | Timestamp formatting (local, UTC) for session logs |

## Public API Surface

The crate is a binary (`[[bin]] name = "openjd"`), so it has no library API. However,
`run/mod.rs` is `pub mod` because `summary.rs` reuses parameter parsing and Windows path
normalization from the run module.

**Exported from `run/mod.rs` (crate-internal):**
- `parse_cli_parameters(&[String], &HashSet<String>) -> Result<HashMap<String, ExprValue>>` — Parses `-p`/`--parameter` arguments; the set names the FLOAT parameters (see [parameter-parsing.md](parameter-parsing.md#value-coercion))
- `float_parameter_names(&JobTemplate, &[EnvironmentTemplate]) -> HashSet<String>` — The FLOAT parameter names for `parse_cli_parameters`
- `strip_extended_prefix(&Path) -> PathBuf` — Removes Windows extended-length path prefixes

**Shared by the commands, in `common.rs` (crate-internal):** besides file reading,
`caller_limits`, and extension parsing, the helpers that keep `run`, `check`, and `summary`
consistent for `--environment`: the job-creation validation context, reading the
Environment Templates and attaching them as `AttachedEnvironmentTemplate`s labeled with
their paths where a path is a valid label (by position otherwise), printing submission warnings, and formatting one Environment's parameter values
for display.

## Entry Point Flow

```
main()
  │
  ├── Initialize SessionLogger (log::set_boxed_logger)
  ├── Set log level to Info
  │
  ├── Intercept: help::try_context_aware_help(&args)
  │   └── If `run <path> --help`, parse template and print parameter help, exit
  │
  ├── Cli::parse() (clap)
  │
  └── match cli.command
      ├── Commands::Check(args)   → check::execute(args)
      ├── Commands::Summary(args) → summary::execute(args)
      └── Commands::Run(args)     → run::execute(args).await
```

The help interception happens before clap parsing because clap would consume `-h`/`--help`
and print its own generic help text. By intercepting first, the CLI can parse the template
file and generate help that includes job-specific parameter definitions.

## Key Design Decisions

### Clap Derive vs Argparse

The Python CLI uses argparse with manual `add_argument()` calls and a `SubparserGroup`
abstraction for modular subcommand registration. The Rust CLI uses clap's derive macros,
which generate the parser from struct definitions. This eliminates the manual wiring code
and makes the argument structure self-documenting in the type system.

The tradeoff is that clap derive is less flexible for dynamic argument generation. The
shared `common::print_cli_result()` helper provides the JSON/YAML/human-readable rendering
role of Python's `@print_cli_result` decorator, while each command constructs its own result
value.

### Direct Session API vs LocalSession Wrapper

The Python CLI wraps the sessions library in a `LocalSession` context manager that handles
signal registration, environment enter/exit ordering, and cleanup. The Rust CLI calls the
`Session` API directly through `RunContext`, which owns lifecycle state and exposes the
enter, exit, task, and formatting operations used by the execution phases.

This was a deliberate simplification. A Tokio signal task handles SIGINT/SIGTERM
(Unix) or Ctrl+C/Ctrl+Break (Windows) and cancels the session token; `RunContext`
then unwinds the environment ledger. The CLI does
not need a reusable context-manager abstraction around that command-specific flow.

The command-specific orchestration remains in `run/execution.rs`, split into preparation,
preflight, environment lifecycle, step/task execution, adaptive chunking, and reporting
helpers. This keeps cleanup state centralized without introducing a reusable session
abstraction that no other command needs.

### Runtime

`main` is synchronous. Only the `run` command is async (it awaits session actions), so
`main` builds a multi-thread tokio runtime for `run` alone and blocks on it. `check` and
`summary` run without a runtime. Starting one is a fixed cost per process that grows with
the core count, and on a many-core host it exceeds validating a small template.

The `run` runtime has `RUN_WORKER_THREADS` (2) workers rather than one per core, unless
`TOKIO_WORKER_THREADS` sets the count. A session runs one action at a time, and one worker
per core makes every task start slower on a many-core host. When `run` fails, `main`
prints the error and exits while the runtime is still alive, because dropping the runtime
waits for its blocking-pool work. A runtime that cannot be built is reported as
`ERROR: Failed to start the async runtime: <error>` with exit code 1.

### Global State for Logging

`SESSION_START` and `TIMESTAMP_FORMAT` are `OnceLock<T>` globals initialized by the `run`
command. The `SessionLogger` reads these to format timestamps on the lines it prints (see
[logging.md](logging.md)).

This is global state, which is generally undesirable, but it's the pragmatic choice given
`log::Log`'s interface constraint: the `log()` method receives only a `&Record` with no
way to pass additional context. The Python CLI solves this differently — its
`LocalSessionLogHandler` is a class instance that stores the start time and format as
fields. Rust's `log` crate doesn't support stateful loggers as cleanly, so the globals
are the simplest correct approach.

### No Schema Command

The Python CLI's `schema` command uses Pydantic's `model_json_schema()` to generate JSON
Schema from the template model classes. The Rust crate uses serde for deserialization, which
doesn't have a built-in schema generation facility. Adding this would require either:

- Manual schema construction (error-prone, hard to keep in sync)
- Integration with `schemars` crate (would require `JsonSchema` derives on all template types)

This is deferred until there's demand for it.

### Extension Default List

All commands that accept `--extensions` default to enabling all supported extensions,
`openjd_model::ModelExtension::ALL`: `TASK_CHUNKING`, `REDACTED_ENV_VARS`,
`FEATURE_BUNDLE_1`, `EXPR`, `WRAP_ACTIONS`, and `ENV_PARAMS`. The first four match
the Python CLI's `SUPPORTED_EXTENSIONS` list. The shared extension parser in `common.rs`
and the context help in `help.rs` both read `ALL`, so the list is not duplicated.

An empty string (`--extensions ""`) disables all extensions, which is useful for testing
strict base-spec compliance.
