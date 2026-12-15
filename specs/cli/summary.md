# summary Command

## Purpose

`openjd summary <path>` prints summary information about a job template: its parameters,
steps, task counts, environments, and dependencies. It can summarize the entire job or a
single step. The command instantiates the job (resolving parameters and creating the job
object) to produce accurate task counts that reflect parameter space expansion.

## Interface

```
openjd summary <PATH> [--step <STEP>] [-p <KEY=VALUE>]... [--extensions <EXT>]
    [--environment <PATH>]... [--output <FMT>]
```

### Arguments

| Argument | Type | Required | Description |
|----------|------|----------|-------------|
| `path` | `PathBuf` | Yes | Path to the job template file |
| `--step` | `Option<String>` | No | Print summary for this step only |
| `-p`, `--parameter` | `Vec<String>` | No | Job parameters (`Key=Value`, `file://path`, or inline JSON) |
| `--extensions` | `Option<String>` | No | Comma-separated extension names |
| `--environment` (alias `--env`) | `Vec<PathBuf>` | No | Environment Template files, attached in the order given, as for `openjd run` |
| `--output` | `String` | No | Output format: `human-readable` (default), `json`, `yaml` |

### SummaryArgs Struct

```rust
#[derive(Args)]
pub struct SummaryArgs {
    pub path: PathBuf,
    #[arg(long)]
    pub step: Option<String>,
    #[arg(short = 'p', long = "parameter")]
    pub parameters: Vec<String>,
    #[arg(long = "extensions")]
    pub extensions: Option<String>,
    #[arg(long = "environment", alias = "env")]
    pub environments: Vec<PathBuf>,
    #[arg(long = "output", value_parser = ["human-readable", "json", "yaml"], default_value = "human-readable")]
    pub output: String,
}
```

## Execution Pipeline

```
execute(args)
  │
  ├── Read and parse template (same pattern as check: common::read_input_file)
  ├── Resolve extensions list
  ├── decode_job_template()
  ├── Read and decode the --environment templates
  │
  ├── Preserve parameter definition order from template
  │   └── param_order: Vec<String> from job_template.parameter_definitions_list()
  │
  ├── Parse CLI parameters via run::parse_cli_parameters()
  ├── Resolve job_template_dir and current_working_dir
  ├── preprocess_job_parameters() → param_values (merging the Environment
  │     Templates' Job Parameters)
  ├── create_job() with the --environment
  │     templates, as `openjd run` does → Job (job creation reports no
  │     warnings; `openjd check` with the templates shows them).
  │     context: job_template.default_validation_context() with
  │     common::caller_limits() layered on, as for `openjd run` (see
  │     run.md § Session Configuration / check.md § Caller-Limits Policy).
  │     The Job's job_environments are filtered back to the Job Template's
  │     own (by Job::job_environment_documents)
  │
  └── Dispatch on --step
      ├── Some(step_name) → output_step_summary(&job, step_name, output_format)
      └── None → output_job_summary(&job, &param_order, output_format)
```

## Parameter Definition Order

The summary preserves the order in which parameters are defined in the template file. This
is important for human-readable output — users expect to see parameters in the order they
wrote them, not sorted alphabetically or in hash map iteration order.

The implementation captures the parameter names from `job_template.parameter_definitions_list()`
before job creation, then looks each one up in `job.parameters` for display. `job.parameters`
lists the job template's parameters in the same order, but after them it also holds, in
byte-wise name order, the parameters that only an `--environment` template defines, which the
summary does not show.

## Task Count Calculation

`step_total_tasks()` computes the total number of tasks for a step by constructing a
`StepParameterSpaceIterator` with a chunk override of 1. The chunk override ensures that
chunked parameters (CHUNK[INT]) are counted as individual tasks rather than chunks, giving
the true task count.

```rust
fn step_total_tasks(step: &job::Step) -> Result<u64, String> {
    match &step.parameter_space {
        None => Ok(1),
        Some(ps) => StepParameterSpaceIterator::new_with_chunk_override(ps, Some(1))
            .map(|it| it.len())
            .map_err(|e| format!("Step '{}': {e}", step.name)),
    }
}
```

Steps with no parameter space have exactly 1 task (the implicit single task).

Task counts are `u64`, the type of `StepParameterSpaceIterator::len`, so they are exact on
every target, including one where `usize` is 32 bits. The job summary's total is their
checked sum: when it passes `u64::MAX` (two steps of 2^63 tasks) the command fails with
`Job '<name>' has more than 18446744073709551615 tasks in total, so the total cannot be
reported.` rather than printing a wrapped total. A single step can have more than
`u64::MAX` tasks too (a chunked step: the job has its chunks, but counting one task per value
overflows); the summary then fails with `Step '<name>': Validation error: Total parameter
space size overflow: the product of parameter dimensions is too large.` rather than reporting
a count.

## Job Summary Output

`output_job_summary()` collects and displays:

1. **Parameters** — Name, type, and resolved value for each job parameter, in template
   definition order.
2. **Totals** — Total steps, total tasks (sum across all steps), total environments
   (root + step environments).
3. **Per-step details** — Name, description, task count, task parameter definitions
   (name and type), environment count, dependency count, and, with `ENV_PARAMS`, the
   sections described in [Environment sections](#environment-sections-env_params).
4. **Environments** — Root (job-level) and step-level environments with names and parent
   context.

The environment totals, each Step's environment count, and the Environments listing come from
the created Job, filtered to the Job Template's own Environments, so `--environment` does not
change them. A Step Environment whose `enableIf` is `false` for its Step is not counted or
listed there, since job creation drops it from `job::Step::step_environments`. A Job
Environment disabled for some or every Step is counted and listed, since the Job keeps it.

### Environment sections (ENV_PARAMS)

When the Job Template or an `--environment` template lists `ENV_PARAMS`, each Step shows
these sections, in this order, from the combined Job's `job::Step::environment_statuses`,
`job::Step::host_requirements`, and `job::Step::discarded_host_requirements`. When no
document lists it, none is shown and the summary is the same as without the extension.
Environments are written `Name (source)`, where the source is the declaring document
(`JobTemplate`, or the `--environment` path, or `EnvironmentTemplate[i]` for one named by
position, see [run.md](run.md)) or `stepEnvironments`, and are listed in the
order a Session enters them: attached ones, then the Job Template's, then the Step's.

| Heading | JSON key | Content | Shown |
|---------|----------|---------|-------|
| `Session environments:` | `session_environments` | The Environments the Step's Sessions enter | Always (`(none)` in text when empty) |
| `Disabled environments:` | `disabled_environments` | Those that their own `enableIf` disables (§4 item 6), each ending `: disabled`, and those that an earlier one of their `exclusiveGroup` supersedes (§4 item 7), each ending `: superseded by Name (source)` | When any |
| `Declined environments:` | `declined_environments` | `BY_DEFAULT` ones the Step declines with a disabled entry (§3.2 item 3.2) | When any |
| `Optional entries not found:` | `optional_entries_not_found` | The Step's enabled `required: false` entries that named no Environment (§3.2.1 item 2), as `dependencies[i]: Name` | When any |
| `Host requirements:` | `host_requirements` | The Step's combined host requirements (§3.3.3), one line each: `name: min 1, max 2`, `name: anyOf a, b`, `name: allOf a, b` | When the Step has any |
| `Discarded host requirements:` | `discarded_host_requirements` | Requirements that resolved to nothing and were discarded (§3.3), the Step's own first: `amount amount.worker.gpu (Step)`, or `amount amount.worker.gpu (Environment Docker, docker-env-params.yaml)` | When any |

An Environment with `activation: ALWAYS` is never disabled: an `enableIf` that is `false`
for a Step makes job creation, and so `summary`, fail (§4 item 4).

Each Step then shows its effective Environment parameter values under `Environment
parameters:`, for every Environment its Sessions enter that declares parameters, whatever
the document lists. Each Environment is written `Name (document):`, and each value
`- name (TYPE): value`, before path mapping, in parameter-name order, in the same display
form as `openjd run` (see [run.md](run.md#environment-parameter-values)).

### Human-Readable Format

```
--- Summary for 'MyJob' ---

Parameters:
  - Frames (INT): 1-100
  - OutputDir (PATH): /output

Total steps: 2
Total tasks: 100
Total environments: 1

--- Steps in 'MyJob' ---

1. 'Render' (100 total Tasks)
  Task parameters:
    - Frame (INT)
  1 environments

2. 'Encode' (1 total Tasks)
  1 dependencies
```

With `ENV_PARAMS` (`openjd summary video-sfm-composite.yaml --environment
conda-env-params.yaml`):

```
2. 'SolveSfM' (1 total Tasks)
  1 dependencies
  Session environments:
    - Conda (conda-env-params.yaml)
  Optional entries not found:
    - dependencies[2]: Docker
  Host requirements:
    - amount.worker.gpu: min 1
  Environment parameters:
    Conda (conda-env-params.yaml):
      - Channels (STRING): conda-forge
      - Packages (STRING): colmap=3.11
```

### JSON Format

The JSON output includes a `status` and `message` field for consistency with the Python
CLI's `OpenJDCliResult` pattern, plus structured data for all summary fields. Step
parameter definitions are arrays of `{"name", "type"}` objects. Optional fields
(`description`, `environments`, `dependencies`, `environment_parameters`) are omitted when
empty.

The `ENV_PARAMS` fields carry the same strings as the human-readable form:

- `environment_parameters`: `{"environment", "document", "values"}` objects, with `values`
  as `{"name", "type", "value"}` objects.
- `session_environments` and `declined_environments`: `{"name", "source"}` objects.
- `disabled_environments`: `{"name", "source", "status"}` objects, with `status`
  `disabled` or `superseded`, `"exclusive_group"` when the Environment has one, and
  `"superseded_by": {"name", "source"}` on a superseded one.
- `optional_entries_not_found`: `{"step_template_dependency_index", "environment"}` objects, where
  `step_template_dependency_index` indexes the Step template's `dependencies`.
- `host_requirements`: `{"amounts": [{"name", "min"?, "max"?}], "attributes": [{"name",
  "anyOf"?, "allOf"?}]}`, each list present when non-empty, with amounts as numbers.
- `discarded_host_requirements`: `{"kind", "name", "environment"?}` objects, where `kind`
  is `amount` or `attribute` and `environment`, a `{"name", "source"}` object, is absent for
  the Step's own.

### YAML Format

The YAML output contains the same structured data as JSON, serialized via
`serde_saphyr::to_string()`. Both formats share the same `serde_json::Value` construction
code, so they are always in sync.

## Step Summary Output

`output_step_summary()` displays details for a single step:

- Total tasks, total task parameters, total environments
- Dependencies (step names)
- Parameter definitions (name and type)
- Environments (name, parent step, description)
- With `ENV_PARAMS`, the [Environment sections](#environment-sections-env_params) and the
  Environment parameters, as in the job summary, under the same headings and JSON keys

The step is looked up by name in `job.steps`. If the step name doesn't match any step,
an error is returned with the job name for context.

## Internal Types

Three private structs organize the collected summary data:

```rust
struct StepInfo<'a> {
    name: String,
    description: Option<String>,
    total_tasks: u64,
    task_params: Vec<(String, String)>,  // (name, type_name)
    envs: Vec<String>,
    deps: Vec<String>,
    // and, borrowed from the created Job, the Step's Environment
    // parameter values and (with ENV_PARAMS) its environment sections
}

struct ParamInfo {
    name: String,
    description: Option<String>,
    param_type: String,
    value: String,
}

struct EnvInfo {
    name: String,
    description: Option<String>,
    parent: String,
}
```

These are display-oriented — they hold string representations ready for output, not the
original model types, except for the borrowed `ENV_PARAMS` data. The environment sections are
built once as a list of headings, lines, and JSON values, and the JSON and text outputs both
walk that list. Task parameters are sorted alphabetically by name for deterministic output.

## Task Parameter Type Names

`task_param_type_name()` maps `job::TaskParameter` variants to their specification string
names:

| Variant | Display Name |
|---------|-------------|
| `Int` | `INT` |
| `Float` | `FLOAT` |
| `String` | `STRING` |
| `Path` | `PATH` |
| `ChunkInt` | `CHUNK[INT]` |

## Differences from Python CLI

| Aspect | Python | Rust |
|--------|--------|------|
| Result type | `OpenJDJobSummaryResult` / `OpenJDStepSummaryResult` dataclasses | `JobSummaryResult` / `StepSummaryResult` structs implementing `CliResult` |
| Output decorator | `@print_cli_result` handles format dispatch | The shared `print_cli_result` function in `src/common.rs` |
| JSON/YAML parity | Identical structured output in both | Identical — same value, different serializer |
| Parameter display | Shows `description` field | Shows `value` field |

The Python CLI's summary shows parameter descriptions (from the template definition) while
the Rust CLI shows resolved parameter values. Both are useful — the Python approach helps
users understand what parameters mean, while the Rust approach shows what values will be
used for job execution.
