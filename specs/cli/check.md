# check Command

## Purpose

`openjd check <path>` validates a job template or environment template file against the
OpenJD 2023-09 specification. It reports whether the template passes all validation checks
or prints the error it found.

This is the simplest command — it parses, detects the template type, validates, and prints
a success or error message. No job instantiation occurs, and Job Parameter definitions are
merged only with `--environment`. With
`ENV_PARAMS`, the success message follows lines naming the Environments that each Step
certainly leaves out ([Disabled Environments](#disabled-environments)), and `--environment`
checks a Job Template against the Environment Templates a queue would attach ([Checking
against Environment Templates](#checking-against-environment-templates)).

## Interface

```
openjd check <PATH> [--extensions <EXTENSIONS>] [--environment <PATH>]...
```

### Arguments

| Argument | Type | Required | Description |
|----------|------|----------|-------------|
| `path` | `PathBuf` | Yes | Path to the template file (YAML or JSON) |
| `--extensions` | `Option<String>` | No | Comma-separated extension names. Defaults to all supported. Empty string disables all. |
| `--environment` (alias `--env`) | `Vec<PathBuf>` | No | Environment Template files to check a Job Template against, in attachment order (repeatable). Rejected when `path` is an Environment Template. |

### CheckArgs Struct

```rust
#[derive(Args)]
pub struct CheckArgs {
    pub path: PathBuf,
    #[arg(long = "extensions")]
    pub extensions: Option<String>,
    #[arg(long = "environment", alias = "env")]
    pub environments: Vec<PathBuf>,
}
```

The struct uses clap's `Args` derive. `path` is a positional argument. `--extensions` is
optional with no default value at the clap level — the default is applied in `execute()`.

## Execution Pipeline

```
execute(args)
  │
  ├── Read file content via common::read_input_file()
  │   (single read that maps errors to:
  │    "does not exist" / "is not a file" / "Cannot read ...")
  │
  ├── Detect document type from file extension
  │   └── .json → DocumentType::Json, anything else → DocumentType::Yaml
  │
  ├── Parse to serde_json::Value via parse::document_string_to_object()
  │
  ├── Extract specificationVersion string from the parsed value
  │
  ├── Resolve extensions list
  │   ├── --extensions "" → empty vec (no extensions)
  │   ├── --extensions "A,B" → vec!["A", "B"]
  │   └── (not provided) → every name in ModelExtension::ALL
  │
  ├── Parse specificationVersion into TemplateSpecificationVersion
  │
  ├── Dispatch on template type
  │   ├── Job template → parse::decode_job_template(value, extensions, caller_limits)
  │   │   └── With --environment: decode each Environment Template (an error
  │   │       names the file), openjd_model::merge_job_parameter_definitions and each
  │   │       merged definition's validate_satisfiable(),
  │   │       then openjd_model::check_environment_templates(job_template, attached, ctx);
  │   │       print its warnings to stderr as "WARNING: <path>: <message>"
  │   │   └── When the Job Template or an attachment lists ENV_PARAMS:
  │   │       openjd_model::known_environment_statuses(job_template, attached, ctx);
  │   │       print the Environments each Step certainly leaves out (see
  │   │       [Disabled Environments](#disabled-environments))
  │   └── Environment template → reject --environment, then
  │       parse::decode_environment_template(value, extensions, caller_limits)
  │
  └── Print "Template at '<path>' passes validation checks."
```

## Disabled Environments

With `ENV_PARAMS`, an Environment's own `enableIf` (§4 item 6) and its `exclusiveGroup` (§4
item 7) can keep a Step's Sessions out of it. For a valid Job Template, `check` prints to
stdout, before the success line, what `openjd_model::known_environment_statuses` knows of
this for certain before the Job is created, given the `--environment` attachments (none
without it). When neither the Job Template nor any attachment lists `ENV_PARAMS`, no
Environment can be left out this way, and `check` does not compute the statuses. For each Step, in order, it prints one line naming the Environments its
`enableIf` disables, then one line for each Environment that an earlier one of its
`exclusiveGroup` supersedes, naming the winner when it is known:

```
Step 'S': enableIf: false disables Environments 'Off' (jobEnvironments), 'Scratch' (stepEnvironments) for its Sessions.
Step 'S': exclusiveGroup 'G' supersedes Environment 'B' (jobEnvironments) with 'A' (jobEnvironments) for its Sessions.
```

Environments are named in Session order and labeled by where they come from: an attached one
with its document's name (its path, or `EnvironmentTemplate[i]`), then `jobEnvironments`,
then the Step's `stepEnvironments`. An Environment whose state is not certain is not listed,
nor is one that the Step declines with a disabled entry (§3.2 item 3.2). A Job Template with
no such Environment prints only the success line. The lines are informational: a listed
Environment still applies to the Step (§3.2 constraint 7). `openjd summary` shows each
Step's Environments with the Job Parameter values (see [summary.md](summary.md)).

## Checking against Environment Templates

§3.2 lets a validator that is given the Environment Templates a queue will attach check
constraints 5–7 before the Job is created. `--environment` does that for a Job Template. The
templates are attached in the order given, each labeled with its path as given when job
creation accepts that as a label (`AttachedEnvironmentTemplate::is_valid_label`), the path
does not repeat an earlier one, and it does not start with `EnvironmentTemplate[`; otherwise
it is named by its position, `EnvironmentTemplate[i]`, so any path works and one file may be
given twice (as for `openjd run`, see [run.md](run.md)), and a file that does not parse or
validate is named in the error (`Environment Template '<path>': ...`). `check` then:

1. merges the Job Parameter definitions of the Job Template and the Environment Templates
   (`openjd_model::merge_job_parameter_definitions`, §1.2.1), so a conflicting definition is
   reported as `openjd run` reports it, and checks that each merged definition's constraints
   can be met (`MergedParameterDefinition::validate_satisfiable`: a range with no values, no
   common `allowedValues`, or a STRING default outside them). It reports every such
   definition, one line each, as one `Validation error`, the lines `openjd run` prints first;
   `openjd run` then adds what it finds checking each value. A default that breaks another
   merged constraint, such as a list default longer than the merged `maxLength`, is checked
   only by `openjd run`, as a value;
2. runs `openjd_model::check_environment_templates`, the checks of job creation that need
   no Job Parameter values (see
   [job-creation.md](../model/job-creation.md#check_environment_templates)), and prints its
   warnings to stderr as `WARNING: <path>: <message>`.

An error is one `Submission` validation error whose paths start with the document
(`JobTemplate`, or the Environment Template's path or positional name), with the messages
`openjd run` reports for the same submission. As in `openjd run`, a Step with an error from
§7.4.1 steps 2–4 is stopped: its value, constraint 7, single-layer and host-requirement
errors, and the errors of attachments that only it applies, are reported once that error is
fixed. A single-layer or host-requirement error names only what is certain without Job
Parameter values, so `openjd run` can name more. Format-string values, non-literal
`default`s and host requirements, and `enableIf`s not known before the Job is created need
Job Parameter values, so only `openjd run` checks them. Without `--environment`, `check`
makes no assumption about which Environments a queue attaches and runs none of these checks.

## Caller-Limits Policy

Every decode call passes `common::caller_limits()` — the library defaults
plus `max_resolved_arg_len` set to `common::DEFAULT_MAX_ARG_LEN` (32K
characters, uniform across platforms). Template Schemas §5.1/§5.2 set no
maximum of their own but note the OS imposes one; the CLI surfaces
hopeless values at `check` time whenever an action `command`/`args` value
is *guaranteed* to exceed the cap (the lower bound of every possible
resolution is over it). 32K is an opinionated *reasonable default*, not
an encoding of any particular OS limit — the real OS limits are measured
in different units (Linux `MAX_ARG_STRLEN` is bytes; the Windows command
line is UTF-16 code units), so no character count maps exactly onto
them. 32K characters is at most 128 KiB of UTF-8 (within Linux's
per-string limit) and approximately the Windows command-line capacity;
the OS itself and the worker's run-time enforcement remain
authoritative. The cap bounds each single argument — nothing bounds the
argv element count or the argv total (`ARG_MAX`-style budgets are
possible future work). Library users of `openjd-model` get no cap by
default — this is CLI policy.

## Template Type Detection

The command determines whether the file is a job template or environment template by
parsing the `specificationVersion` field and calling `is_job_template()` or
`is_environment_template()` on the parsed version enum. This mirrors the Python CLI's
approach of inspecting the version string prefix (`jobtemplate-` vs `environment-`).

If the version string doesn't match any known pattern, the command reports an error with
the unrecognized version string.

## Error Handling

The function returns `Result<(), Box<dyn std::error::Error>>`. Errors propagate to `main()`
which prints them to stderr and exits with code 1. Error sources:

- File not found or not a regular file (checked explicitly before reading)
- File read failure (I/O error from `read_to_string`)
- Parse failure (malformed YAML/JSON)
- Missing `specificationVersion` field
- Unknown specification version
- Validation errors from `decode_job_template` or `decode_environment_template`
- `--environment` given with an Environment Template (`--environment applies only when
  checking a Job Template; this is an Environment Template.`)
- With `--environment`: an Environment Template that fails to read, parse, or validate, a
  Job Parameter merge conflict, and errors from `check_environment_templates`

Validation errors from the model crate include structured paths (e.g.,
`steps[0] -> script -> actions -> onRun -> command`) that help users locate the problem
in their template file.

## Differences from Python CLI

| Aspect | Python | Rust |
|--------|--------|------|
| Output formatting | `@print_cli_result` decorator, supports `--output` (human/json/yaml) | Plain `println!`, no `--output` flag |
| Return type | `OpenJDCliResult` dataclass with status/message | `Result<(), Box<dyn Error>>` |
| Common args | Uses `CommonArgument.PATH` for shared path argument | Defines `path` directly in `CheckArgs` |

The Rust `check` command does not support `--output` for structured output. The Python CLI
wraps the result in an `OpenJDCliResult` dataclass and formats it according to `--output`,
but for a simple pass/fail validation command, the structured output adds little value.
Adding `--output` support would be straightforward if needed for tooling integration.
