# Validation Pipeline

The `template::validate_v2023_09` module implements a multi-pass validation pipeline that
runs after serde deserialization. It validates semantic constraints that serde can't express.
The module lives inside `template/` because validation is a template concern, and is
version-scoped to `v2023_09` because validation rules are specific to a spec revision.

## Entry Points

```rust
pub(crate) fn validate_job_template(
    jt: &JobTemplate,
    ctx: &ValidationContext,
) -> Result<(), ModelError>

pub(crate) fn validate_environment_template(
    et: &EnvironmentTemplate,
    ctx: &ValidationContext,
) -> Result<(), ModelError>
```

Both functions are crate-private — external callers use `decode_job_template` and
`decode_environment_template`, which call these internally.

Both functions compute `EffectiveLimits` and `EffectiveRules` from the context, run all
applicable passes, and return accumulated errors as `ModelError::ModelValidation`.

## Pass Architecture

The validation pipeline is passes 5–11 of the overall decode pipeline (passes 1–4 are in
the `parse` module — see [parsing.md](parsing.md)). Passes run sequentially. Each pass
receives the template and the computed limits/rules, and appends errors to a shared
`ValidationErrors` collector. All passes run regardless of earlier errors (no
short-circuiting), so users see all problems at once. The one exception comes first: once
it has decoded (passes 1–4), a document that lists `ENV_PARAMS` without `EXPR` gets only
that error (Template Schemas §1.1 item 3, §1.2 item 3), with `WRAP_ACTIONS`' own
prerequisite error when it lists that too, and no pass runs, since every `ENV_PARAMS` rule
assumes `EXPR`. A decode error, such as an unknown `activation` value, is reported instead,
as for any other document.

| Pass | File | Purpose |
|------|------|---------|
| 5 | `limits.rs` | Enforce numeric limits (name lengths, counts), and every rule of an Environment's name; FEATURE_BUNDLE_1 raises many limits |
| 6 | `structure.rs` | Structural validation (uniqueness, required fields, dependencies) |
| 7 | `feature_bundle_1.rs` | Gate FEATURE_BUNDLE_1 features (simple actions, endOfLine) |
| 8 | `format_strings/` | Validate format string variable references; adapts scopes and expression complexity based on EXPR |
| 9 | `task_chunking.rs` | Gate TASK_CHUNKING features (ChunkInt parameters) |
| 10 | `wrap_actions.rs` | Gate WRAP_ACTIONS features (onWrapEnvEnter, onWrapTaskRun, onWrapEnvExit) and enforce the single-wrap-layer-per-session rule (RFC 0008) |
| 11 | `env_params.rs` | Gate ENV_PARAMS features (RFC 0010) and check their structure: see [Pass 11](#pass-11-env_params-gating) |

### Environment template pipeline

`validate_environment_template` runs the same passes with job-template-only checks
omitted (there are no steps, so passes 9's ChunkInt checks and pass 6's step/dependency
checks have nothing to walk). The checks run in this order, so errors are listed in it:

- **Parameter definitions** — `parameterDefinitions` through `validate_parameter_definitions`
  (see [Shared Helpers](#utility-functions)) with its own cap,
  `max_env_template_param_count`. With `ENV_PARAMS`, each parameter definition is also
  checked by the rules a Job Template's are, since an Environment Template's
  `parameterDefinitions` are `<JobParameterDefinition>`s (Template Schemas §1.2 item 4, §2):
  pass 6's per-definition checks (`validate_job_parameter_definition`: the name length, the
  allowed types, `validate_definition`, and the PATH and LIST[PATH] default check), with the
  same messages and paths. Without `ENV_PARAMS` only the count, the uniqueness, the name
  length (`validate_parameter_name_length`, as for a Job Template) and the default's type are
  checked, so, for example, `minLength` greater than `maxLength`, a `default` that breaks its
  own constraints, or a RANGE_EXPR parameter in a document without `EXPR` passes there.
- **Pass 5** — `enforce_environment_template_limits`: the Environment's name
  (`validate_environment_name`), then its embedded file names and filenames, at
  `environment`, as for a Job or Step Environment.
- **Structure** — `validate_single_environment` for the env body, as for a Job or Step
  Environment: it reports an environment with neither `script` nor `variables` once, and
  with ENV_PARAMS checks its `hostRequirements`.
- **Pass 7** — `validate_feature_bundle_1_environment_template`: `endOfLine` on the
  environment's embedded files requires FEATURE_BUNDLE_1.
- **Pass 8** — `validate_format_strings_environment_template`: the environment body
  (`variables`, action `command`/`args`, embedded files — all `@fmtstring[host]`) is
  validated in **session scope** exactly like an environment inside a job template.
  `Param.*`/`RawParam.*` come from the template's own `parameterDefinitions`;
  `Session.*` and `Env.File.*` are available; with EXPR, `Job.Name` is also in scope
  (the environment runs inside some job's session at runtime) but `Step.Name` is NOT
  (an environment template is not attached to a step). Action `timeout` and
  `notifyPeriodInSeconds` are plain `@fmtstring` (job-creation stage) and validate in
  **template scope** instead — no `Session.*`/`Env.File.*`. `let` bindings require
  EXPR; with EXPR they are validated and type-checked into the symbol table. Complex
  expressions (anything beyond a bare `{{Name.Path}}` reference) require EXPR in
  every format string (see [Format String Grammar Without
  EXPR](#format-string-grammar-without-expr)). Embedded-file
  `filename` is a plain string (not `@fmtstring`) — brace syntax in it is
  literal text and no format-string validation applies.
- With ENV_PARAMS, pass 6's host requirement checks and pass 8's checks of the
  environment's own ENV_PARAMS fields (see
  [Environment parameter scopes](#environment-parameter-scopes-env_params)) apply as for a
  `jobEnvironments` entry.
- **Pass 10** — WRAP_ACTIONS gating (see below).
- **Pass 11** — ENV_PARAMS gating and the structure of the environment's ENV_PARAMS fields
  (see below). With ENV_PARAMS, its `hostRequirements` gets pass 6's host-requirement checks.

## Pass 5: Limits Enforcement

Walks the template tree checking every name length, list count, and string length against
`EffectiveLimits`, with no extension branching. A Job Template's `parameterDefinitions`
count and name lengths are checked with their other rules in pass 6.

Checks include:
- Job name length vs `max_job_name_len`
- Step name lengths vs `max_step_name_len`
- Each Environment's name, through `validate_environment_name`: non-empty, at most
  `max_env_name_len` characters, no control characters
- Embedded file name/filename lengths
- Task parameter name lengths

An Environment's name is checked only here, for Job, Step and Environment Template
Environments alike, and before its embedded files, so its errors come first, as in the
Python reference. So an over-long name gets one error, which
`env_name_too_long_is_reported_once` in `test_error_messages.rs` pins.

## Pass 6: Structural Validation

The largest pass. Validates template structure using `EffectiveRules`. Key checks:

**Template level:**
- At least one step required
- Job name non-empty, no control characters
- Extensions list non-empty if present (enforced early in pass 4)

**Parameter definitions** (through `validate_parameter_definitions`):
- Non-empty if present, at most `max_param_count`
- No duplicate names (case-sensitive)
- Per definition, `validate_job_parameter_definition`, which an Environment Template with
  `ENV_PARAMS` shares (see [Environment template pipeline](#environment-template-pipeline)):
  - Name length vs `max_identifier_len` (`validate_parameter_name_length`)
  - Parameter type in `rules.allowed_job_param_types`
  - Type-specific validation via `validate_definition(limits)`, and in a document that lists
    `ENV_PARAMS` the canonical-form length check of a RANGE_EXPR `default` (§2.10; see
    [parameters.md](parameters.md#constraint-checking-vs-definition-validation))
  - In a document that lists `ENV_PARAMS`, a PATH `default` and each element of a LIST[PATH]
    `default` follow the default rules of §2.2 with both POSIX and Windows paths (§2.2,
    §2.12): `path_default_errors_in_both_path_formats` runs job creation's `PathResolver::resolve`
    with stand-in template directories, walk-up not permitted and URIs exempt, and reports one
    error per bad element (see [parameters.md](parameters.md#path-parameter-handling) item 5).
    Without `ENV_PARAMS`, template validation does not check them.

**Environment uniqueness:**
- Names unique within `jobEnvironments`
- Names unique within each step's `stepEnvironments`
- A `stepEnvironments` name must not match any `jobEnvironments` name
- Different steps may reuse a `stepEnvironments` name (only one step's environments are active in a session at a time)

**Step validation:**
- No duplicate step names
- Step name non-empty, no control characters
- Must have `script` or exactly one simple action field (mutually exclusive)
- Dependencies: each entry has exactly one of `dependsOn`, `step` and `environment`, and
  `required`, `enableIf` and `parameters` only with `environment` (Template Schemas §3.2
  constraint 1). Without ENV_PARAMS an entry with none of the keys is reported as "must
  have 'dependsOn'.", an entry with two names only those two, and a `required`, `enableIf`
  or `parameters` key adds "which requires the ENV_PARAMS extension."; pass 11 rejects the
  `step` and `environment` forms themselves. The Step rules (no self-dependency, target
  must exist, no duplicates) apply to `dependsOn` and `step` entries alike (§3.2 item 2),
  through `StepDependency::step()`, so a `step` and a `dependsOn` entry naming one Step are
  duplicates, and only those entries are edges for cycle detection. An `environment:`
  entry is not a Step dependency (§3.2 item 3).
- Caller limit `CallerLimits::max_step_environment_entries` (opt-in, §3 item 4): the number of
  entries with an `environment` key in one Step's `dependencies`, counted as written, so a
  disabled entry and a `required: false` entry that names no Environment count. The error is
  at `steps[i] -> dependencies`: "exceeds caller limit of N 'environment' entries (M
  entries).". Only this pass checks it, so a caller sets it in the limits passed to decoding;
  job creation does not, even when its context sets it. Entries are counted with or without
  ENV_PARAMS. The limit accepts any value, including one below the 50 entries that §3 item 4
  requires an implementation to accept.
- Host requirements: a Step's, and with ENV_PARAMS a `jobEnvironments` entry's or an Environment
  Template's (§4 item 5), each checked on its own (§3.3.3): amounts/attributes validation,
  capability name patterns, reserved scope checks (reserved scopes: `worker`, `job`, `step`, `task`),
  standard capability value validation. Expression-free amount `min`/`max` values must
  parse as finite numbers; validation of values containing expressions is deferred until
  job creation.

  A capability `name` is `@fmtstring` (§3.3.1 / §3.3.2), and its §3.3.1.1 / §3.3.2.1
  constraints — at most 100 characters, the capability name pattern, and the reserved
  scopes — apply to the resolved name. `helpers::check_capability_name` applies them in
  three places, so the wording matches: here for a literal name, in pass 8 for a name
  that is fully static (see the resolved-value table below), and at job creation for
  the resolved name. Uniqueness within `amounts` and within `attributes` is checked
  here between literal names, in pass 8 for any pair that includes a fully static name,
  and at job creation between the resolved names. Pass 8 does not report a literal name
  again that structure already reported, so each entry gets at most one error. The standard-capability value checks
  and the single-valued rule below key off the name, so they run for a literal name
  here, for a fully static name in pass 8, and for every other name at job creation.

  Two deferrals behave differently, so they are worth stating separately. An
  `attributes[].anyOf` / `.allOf` element that is a format string skips the
  `<AttributeCapabilityValue>` pattern, length and standard-value checks here, and job
  creation resumes all three (see [job-creation.md](job-creation.md)). The single-valued
  standard-attribute rule (`attr.worker.os.family` / `attr.worker.cpu.arch` `allOf` may
  have at most one element, Template Schemas §3.3.2.1) fires at decode when the list has **more than one element
  that certainly contributes exactly one resolved element**: literals, and multi-segment
  format strings, which always concatenate to a single string (Expression Language
  §1.3.2). Only a whole-field single-expression element can null-skip or list-flatten,
  making its resolved count unknowable here. Two or more certain elements violate the
  rule under every possible resolution; lists with at most one defer the count to job
  creation, which re-checks after resolution. An
  amount `min`/`max`
  that is a format string skips the non-negative, positive and `min <= max` bound checks
  here, and job creation re-applies all three on the resolved value
  (`check_resolved_amount_bounds`). With ENV_PARAMS, pass 8 makes the count rules and the
  `min <= max` check earlier where what they need is known, a bound's value or an item's
  count, which an item of type `string` has whatever its value (see "Host requirement
  checks over values known in pass 8" below). The same holds for `chunks.defaultTaskCount` and
  `chunks.targetRuntimeSeconds`: decode reads `as_i64()`, which is `None` for a format
  string, and job creation rejects a resolved value below the §3.4.1.5 minimum rather than
  clamping it.

  Only the first failing group is reported on the job-creation path, for both attributes and
  amounts, because the caller collects through `?`. Decode accumulates every violation.

  **Empty and discarded requirements (ENV_PARAMS).** In a document that lists ENV_PARAMS,
  §3.3 constraint 1 does not apply, so `hostRequirements: {}` and empty `amounts` and
  `attributes` lists are valid. An amount with neither `min` nor `max` ("must have at least
  one of min or max.") and a literal `anyOf: []` or `allOf: []` ("must not be empty.") stay
  errors. Since job creation discards a requirement that resolves to nothing and applies
  constraints 3 and 4 to the requirements left (§3.3), the duplicate-name check here skips a requirement that may be discarded, judged from its text: an amount whose every
  bound is a format string with expressions, or an attribute whose every field is written as
  one expression. Pass 8 also compares such a requirement when one of those fields is
  certainly present: fully static and not `null`, or of a static type, after coercion to the
  field's target type, with no `nulltype` member (`{{Param.F}}` for a FLOAT `F`). Job creation
  compares the rest after discarding. So a duplicate is reported early exactly when it holds
  whatever the unknown values are (§7.6 rule 6). Without ENV_PARAMS nothing is discarded, and
  every literal duplicate is reported.

  **`anyOf` / `allOf` as one expression (ENV_PARAMS, §3.3.2).** A string in place of the list
  (`AttributeValues::Expression`) is rejected without ENV_PARAMS ("must be a list of values,
  not a string. ..."), and with it unless it is exactly one `{{ }}` expression with no other
  text ("... A list has no string form, so the expression cannot be joined with other
  text ..."). Pass 8 checks the expression (see the resolved-value table). The list-form
  checks above apply only to the list form.
- Parameter space: ≤16 task parameters, no duplicate names, type allowed,
  range validation per type, combination expression validation
- Script actions: command non-empty (no length limit, §5.1), no control
  characters, `Task.File.*` references must match embedded file names
- Embedded files: no duplicate names, type must be `TEXT`, valid identifier names,
  data required; `filename` must be a single safe path component — non-empty, no
  path separators (`/` or `\`), no null characters, and not `.` or `..`
- SimpleAction fields (`bash`/`python`/`cmd`/`powershell`/`node`, §8; only
  when FEATURE_BUNDLE_1 is enabled — otherwise pass 7 rejects the field):
  the field is desugared (`SimpleActionKind::desugar`) and the resulting
  `StepScript` runs through the *same* script-action and embedded-file
  checks above, so the sugar and its expansion can never disagree on
  what is valid. Plus one check the desugared form cannot express: an
  authored `args: []` is rejected (the desugared list always holds the
  generated file reference). See
  [Reporting on desugared forms](#reporting-on-desugared-forms) for how
  the paths are reported.

**Cycle detection:**
- Iterative DFS with tri-state marking (Unvisited/Started/Completed) on the step
  dependency graph

**Combination expression validation:**
- Character allowlist, balanced parentheses, tokenization
- All referenced parameters must exist and appear exactly once
- All defined parameters must appear in the expression

## Pass 7: FEATURE_BUNDLE_1 Gating

Validates or rejects features gated behind `FEATURE_BUNDLE_1`:

- **SimpleAction fields** (bash, python, cmd, powershell, node): Rejected without extension;
  mutually exclusive with `script` when enabled. This pass only gates the
  field's presence — its contents are validated by passes 6 and 8 on the
  desugared form (see Pass 8 § Step Scripts and SimpleActions).
- **`endOfLine` on embedded files**: Rejected without extension; must be `LF`, `CRLF`, or
  `AUTO` when enabled

## Pass 8: Format String Validation

The most complex pass. Validates that all format string references resolve to defined
variables by building scope-appropriate symbol tables.

### Format String Grammar Without EXPR

Without EXPR, each interpolation is a `<ValueReference>`, a bare dotted name such as
`{{ Param.Name }}` (Template Schemas §7.3). `validate_fs_with`, which checks every format
string field in every scope except a whole-field STRING, PATH or FLOAT `range` (see below),
reports an interpolation that is more than a bare dotted name
(`FormatString::has_complex_expressions`): an operator, a call or method call, a
subscript, a literal, a name in parentheses, or a name with a comment or line continuation
in it. White space that the expression parser
accepts between the tokens of a name is allowed, as in the reference implementation. This
applies to the template-scope fields (`name`, the `parameterSpace` range elements, the INT
and CHUNK[INT] range string, the `chunks` counts, `hostRequirements`, action `timeout`,
`notifyPeriodInSeconds` and cancelation `mode`) as to the host-resolved ones (`variables`,
action `command` and `args`, embedded-file `data`, and the SimpleAction fields through
their desugared script). The message is `complex expressions require the EXPR extension.`
at the field's path; for `notifyPeriodInSeconds` and `mode`, at the `cancelation` path,
where their other errors are reported too. The
format string is still evaluated against its scope, so an undefined name in the same
interpolation is also reported. The reference implementation also rejects these templates,
with its own messages: mostly a parse error (`Failed to parse interpolation expression ...
Unexpected ...`), and an undefined variable for `{{ True }}` or `{{ None }}`. Its result for
these two depends on the extensions the caller supports, not on the ones the template
declares: with EXPR supported but not declared, it accepts them. This implementation
reports both as a complex expression whatever the caller supports.

A STRING, PATH or FLOAT `range` written as one format string, instead of a list, is the
`<ListExpressionString>` form of Expression Language §1.3.12, so without EXPR it is
reported at the `range` path as `A range expression (format string) requires the EXPR
extension.`, the reference implementation's message. That is the only error reported for
the range: its format string is not evaluated, so an undefined name in it is not reported,
while the reference implementation reports one too. An INT or CHUNK[INT] `range` string
is an `<IntRangeExpr>` (Template Schemas §3.4.1.1.1), which needs no extension.

### Symbol Table Construction

Pass 8 checks, in order, the Job Template's `name`, the `let` bindings and `hostRequirements`
of each Step that has `hostRequirements`, each `jobEnvironments` entry, each Step's other fields, and,
with EXPR, the comprehension-variable rules of every Environment's script. It builds these
symbol tables, all from the document's own `parameterDefinitions`. `Param.<name>` has the
parameter type's expression type, and `RawParam.<name>` the same except `string` for PATH and
`list[string]` for LIST[PATH]. A Job Parameter name defined twice is set by each definition in
turn, so the last one that the scope includes gives its type: in the template scope, which has
no PATH `Param.*`, a PATH definition adds no `Param.<name>`.

1. **Template scope** — `RawParam.*` and the non-PATH `Param.*`. The Job Template's `name`.
2. **Job scope** — the template scope and, with EXPR, `Job.Name` (and `Job.EnvNames`, below).
   The action timing fields of a `jobEnvironments` entry or an Environment Template.
3. **Step template scope** — the job scope and, with EXPR, `Step.Name` and the Step's `let`
   bindings, whose errors are reported once (see [Let Binding Validation](#let-binding-validation)).
   The Step's `hostRequirements`, `parameterSpace` and action timing fields, the ENV_PARAMS
   fields of its `environment:` entries, and its Step Environments' timing fields and
   `enableIf`.
4. **Session scope** — every `Param.*` and `RawParam.*`, `Session.*`, with EXPR `Job.Name` (and
   with ENV_PARAMS `Job.EnvNames`), the environment's `Env.File.*` and its own `Env.Param.*` /
   `Env.RawParam.*` (see [Environment parameter scopes](#environment-parameter-scopes-env_params)),
   and in a Step Environment, with EXPR, `Step.Name` and the Step's `let` values from its Step
   template scope (its script's and SimpleActions' `let` bindings, and a Step `let` with no
   expression, are not in it); then the environment script's `let` bindings. An environment's
   script body, for environments inside a Job Template and for Environment Templates (which
   never get `Step.Name`).
5. **Task scope** — every `Param.*` and `RawParam.*`, `Session.*`, with EXPR `Job.Name` (and
   with ENV_PARAMS `Job.EnvNames`) and `Step.Name`, `Task.Param.*`, `Task.RawParam.*`,
   `Task.File.*` and, with EXPR, the Step's `let` values; then the script's `let` bindings. A
   step script. `Env.File.*` is not in it. A task parameter's two symbols are typed by
   `TaskParameterType::expr_type` and `raw_expr_type` (`string` for PATH's `Task.RawParam.*`),
   which job creation also uses, and the session binds values of those types.

The Step's `let` values are copied into the session and task scopes after the scope's other
symbols, so a binding with a name the naming rule rejects can replace a symbol (a dotted name)
or be dropped (`Session`).

A name that fails its naming rule never makes the scope builders panic.
`Task.File.<name>` and `Env.File.<name>` are bound for every embedded file.
Names that pass `helpers::is_embedded_file_name` (the check pass 6 reports
with) are bound first, and a later binding that conflicts with an earlier one
is dropped. So with files `x` and `x.y`, in either order, `x`
is bound, and a lone `x.y` is bound too, so a reference to it draws no
"Undefined variable" error. A reference to a dropped name (`x.y` beside `x`)
is reported at the reference. A `let` binding is dropped when its name
conflicts with an entry already in the symtab: a scope root (`Session`), a
dotted name under a value (`Session.WorkingDirectory.x`), or an earlier
binding (`a` after `a.b`); each such conflict involves a name the
`<UserIdentifier>` rule reports. The RFC 0008 wrap hook scopes
(`WrappedAction.*`, `WrappedEnv.Name`, `WrappedStep.Name`) are added after the
bindings and merged over them, so in a hook they replace a binding named
`WrappedAction`, `WrappedEnv` or `WrappedStep`, and the hook's references to
the scope resolve.

Scope selection follows the spec's `@fmtstring` stage annotations, not the
container: `timeout` and `notifyPeriodInSeconds` are plain `@fmtstring`
(resolved at job creation, before any session exists), so they validate in
the job scope or the Step template scope — with `Job.Name`/`Step.Name`/step
`let` bindings where applicable, but no `Session.*`, no `Env.File.*`, no `Task.*`, and the
template function library (no `apply_path_mapping`) — even though they sit
on actions whose `command`/`args` are `@fmtstring[host]` and validate in
session/task scope. One helper (`validate_action_timing_fs`, wrapped per
environment by `validate_env_actions_timing_fs`, which adds the
unresolved `WrappedAction.*` scope on the RFC 0008 wrap hooks) applies
the `timeout` / `notifyPeriodInSeconds` / deferred `mode` constraints for
every action; job creation calls the same helpers with the parameters
bound, so a parameter-dependent violation (`timeout: "{{ Param.T }}"`
with `T = 0`) fails at submission at the same path with the same
message (see `specs/model/job-creation.md`).

**`Job.EnvNames`** (ENV_PARAMS, §7.3.1) is `unresolved[list[string]]` in every table that
has `Job.Name` when the document lists ENV_PARAMS, except an Environment parameter `default`'s.
It is not in the Job Template `name`'s table either, so a reference in either place is
"Undefined variable" (§7.3.1); in a `default`, whose table has `Job.Name`, the message suggests
`Job.Name`.

### Environment parameter scopes (ENV_PARAMS)

When the document lists ENV_PARAMS, pass 8 checks each ENV_PARAMS format string and
expression field against the table §7.3.2 gives it. Without the extension pass 11 rejects
those fields and pass 8 does not check them.

| Field | Table |
|---|---|
| `envParameterDefinitions[k] -> default` | the template scope and `Job.Name` |
| an `environment:` entry's `parameters` values and `enableIf` | the Step template scope |
| a Step Environment's `enableIf` | the Step template scope |
| `hostRequirements`, and `enableIf`, of a `jobEnvironments` entry or an Environment Template | the template scope, `Job.Name`, `Job.EnvNames`, and the environment's own `Env.RawParam.*` of every type and `Env.Param.*` of types other than PATH and LIST[PATH] |

A name outside the field's table is "Undefined variable". An Environment Template's tables use
its own `parameterDefinitions`. A Step's own `hostRequirements` keep the Step template scope,
which has no `Env.*`.

`Env.Param.<name>` and `Env.RawParam.<name>` (§4.5, §7.3.1) have the types of `Param.*` and
`RawParam.*` for the same parameter type. Besides the `hostRequirements` and `enableIf` table
above, they are in the environment's session scope, for its own definitions only, so its
`variables`, script `let`, action `command`/`args` (wrap hooks included) and embedded-file
`data` see them, and a Step, another environment or an action timing field does not. A
parameter name defined twice is typed by its first definition. They are added to the session
scope whether or not the document lists ENV_PARAMS, so without it pass 11's error on
`envParameterDefinitions` is not followed by "Undefined variable" errors for the environment's
references.

Both `enableIf` fields are checked with the expression-field checker and its messages (see
[template-types.md](template-types.md#expression-fields-76)), the entry's only on a
well-formed `environment:` entry (pass 6 reports the others). An Environment whose `enableIf`
is known to be `false` is still checked against every scope, and its parameter values get the
checks below, as for any Environment that may be disabled for the Step.

**Target type of a value.** A `default` or entry value that is a single `{{ }}` expression is
checked with the parameter's expression type as its target type (§3.2, §4.5 item 1), so where
it is checked in full, a static type that cannot convert (`{{ [1] }}` for an INT) is an error,
as is a constant that cannot (`{{ 'abc' }}` for an INT), since static evaluation folds constants
as it does for any EXPR-typed field. A value check that depends on what the expression reads is not
made. A `default` has its target type, and so does an entry value for a `jobEnvironments`
entry's parameter. An entry value for an external Environment has none, since that
Environment's definitions are not known before the Job is created.

**Wording of a value's error.** A value with a target type that fails reads as job creation
reports the same failure: "could not be resolved as a value of type INT: Index 5 out of bounds
for list of length 1", followed by the expression and its caret, in place of pass 8's usual
"Failed to parse interpolation expression at [0, 12]. ...". So one failing value, such as
`{{ [1][5] }}` here and `{{ [1][Param.I] }}` with `I` of `5` at job creation, reads alike at both
stages. A name that resolves nowhere (an undefined symbol, an unknown function or a member no
type has) keeps pass 8's wording, since a template with one never reaches job creation, and so
does a value without a target type.

**A value that may not be evaluated** (Template Schemas §7.4.2, as the RFC 0011 change to the
specification proposes it). Job creation may never evaluate a value, or may not
report its failures, and a check before then reports an error only when it holds whatever
the unknown values are (§7.6 rule 6). Such a value is checked as the Expression Language
checks a part of an expression that a run may skip: only a name that resolves nowhere and an
exceeded budget are reported (`ExpressionError::is_independent_of_values`), along with
the parse errors that decode reports for every format string. That is:

- an entry value, unless job creation certainly resolves it: the entry names a `jobEnvironments`
  entry that the Step certainly enters with the entry's values (the entry is absent or
  known to be enabled, the Environment applies to the Step and has no `exclusiveGroup`, and it
  is `ALWAYS` or its `enableIf` is known not to disable it for the Step, see [Known enableIf
  values](#known-enableif-values-env_params)), or the Environment's own `enableIf`
  reads the parameter, the entry is known to be enabled, the Environment applies to the Step, and it has
  no `exclusiveGroup`, since that `enableIf` is then evaluated for the Step with the value
  (§3.2.2 item 2). So an
  entry that is disabled or whose `enableIf` is not known, an entry for an external
  Environment, and an entry for an Environment that may be disabled for the Step (§3.2.2
  item 3) get only these checks;
- a format-string `default`, unless some Step is known to take it (§4.5 item 2): a Step whose
  entry does not supply the parameter, or that has none, and for which job creation certainly
  resolves the value in the same sense, with no entry if it has none. A Step's first entry
  for the Environment is the one that counts. No Step is known to take a `default` of an
  Environment Template validated alone, or of a `jobEnvironments` entry whose name an earlier
  entry already has.

So with an INT parameter, `{{ abs('5') }}` is accepted everywhere, `{{ nosuchfn(1) }}` and
`{{ Param.Typo }}` are rejected everywhere, and `{{ 1 // 0 }}`, `{{ int('x') }}` and
`{{ 'abc' }}` are rejected only in a value that is checked in full. Evaluation stops at the first
failing `{{ }}` part, as it does when the Job is created, so a name in a later part of a value
whose earlier part always fails (`{{ 1 // 0 }}{{ nosuchfn(1) }}`) is not reached and not
reported: no run evaluates it.

### Known enableIf values (ENV_PARAMS)

Every check before job creation that depends on whether an entry is enabled or an Environment
is disabled reads one value per `enableIf`, so they agree. The values are computed once per
Job Template, after pass 7, and read by passes 8, 10 and 11; an Environment Template's own is
computed the same way. Each `enableIf` is evaluated in its table above as §7.6 rule 5
describes: absent is `true`, and an expression is known when it gives `true` or `false` with
every value not known at template validation bound to `unresolved[T]` of its type. The Step's
`let` bindings are evaluated as the Step template scope evaluates them, and one that fails is
`unresolved`. An expression that fails to parse or evaluate is not known; pass 8 reports its
error. These values decide only which errors template validation reports.

An `ALWAYS` Environment cannot be disabled (§4 item 4, §3.2.2 item 6). Pass 11 reports one
whose own `enableIf` is known to be `false`, on a `jobEnvironments` entry or an Environment Template,
at its `enableIf`: "Environment 'Lic' has activation ALWAYS, so it cannot be disabled, but its
enableIf is false for every Step (Template Schemas §4 item 4)." An `enableIf` that is not
known is not reported. Every check that depends on
whether a Step enters an `ALWAYS` Environment treats it as entered (§4 item 4;
`EnvironmentActivation::applies`, `Environment::step_status`).

What a `jobEnvironments` entry's own `enableIf` is known to be for one Step is what job creation would
decide (`known_enable_if_for_step`). Job creation does not evaluate an `enableIf` that reads a
value of the Step's that is missing, fails to resolve or does not convert, and the Environment is
then not disabled (§3.2.2 item 2). So for a Step whose value it reads, supplied or the `default`,
is missing (a constraint 7 error) or a literal that does not convert, it is known not to disable
the Environment; for a Step whose value it reads is a format string, which may fail to resolve,
a known `false` is not known; otherwise it is the known value above. The value checks of the
Step's entry and the single-layer rule both read this.

### Step Scripts and SimpleActions

One helper (`validate_step_script`) validates a `StepScript`
in full — script-level `let` bindings (into the task symtab), the `onRun` action's
`command`/`args` in task scope with the opt-in `max_resolved_arg_len`
bound, `timeout`/`cancelation` in the Step template scope, each embedded file's
`data` in task scope with the opt-in `max_resolved_data_len` bound, and
the comprehension-variable rules (against the step's and the script's
`let` names) on `command`, `args`, and embedded `data`.

An authored `script` runs through it once. Each SimpleAction field the
step sets (§8; only when FEATURE_BUNDLE_1 is enabled and the step has no
`script` — pass 7 rejects both other cases, and validating sugar against
a task symtab whose `Task.File.*` came from an authored `script` would
report the generated file reference as undefined) is desugared and runs
through the **same helper**, so a `bash:` step is validated exactly as
its `script:` equivalent would be — the design goal that job creation
"re-runs exactly the checks pass 8 applies" holds for sugar too. Each
field gets a clone of the task symtab, so its `let` bindings do not leak
into a sibling field. Consequences worth naming: a SimpleAction `let`
without EXPR is rejected, not ignored; undefined
references in `script`/`args`/`timeout`/`notifyPeriodInSeconds` are
checked at decode; a static `script` over an opted-in
`max_resolved_data_len` fails `check`, not only `create_job`; and the
pass-6 structural checks reach the sugar —
`script: ""`, `args: []`, control characters in `args[k]`, literal
`timeout: 0` / `notifyPeriodInSeconds: 700`, and a dangling
`{{Task.File.Other}}` in `args`.

#### Reporting on desugared forms

Every diagnostic must name a node that exists in the template the author
wrote — never `steps[0] -> script -> embeddedFiles[0] -> data` for a step
that has no `script`. Validation of a desugared SimpleAction therefore runs
into a scratch `ValidationErrors` rooted at the synthesized `script` node
(path `[]`), and `ValidationErrors::extend_remapped` re-roots each error
through `SimpleActionKind::remap_desugared_path` before it joins the real
collection (messages and structured detail are carried unchanged):

| Desugared path (relative to `script`)          | Reported path (relative to `steps[i] -> <kind>`) |
|------------------------------------------------|--------------------------------------------------|
| `let[j]`                                       | `let[j]`                                         |
| `actions -> onRun -> args`                     | `args`                                           |
| `actions -> onRun -> args[k]`, `k ≥ offset`    | `args[k − offset]`                               |
| `actions -> onRun -> timeout`                  | `timeout`                                        |
| `actions -> onRun -> cancelation`              | `cancelation`                                    |
| `embeddedFiles[0] -> data`                     | `script`                                         |
| anything synthesized — `command`, the `onRun` node itself, `args[k]` for `k < offset`, the generated file's `name`/`filename` | the `<kind>` field itself |

`offset` is `SimpleActionKind::synthetic_arg_count()`: the interpreter
prefix (`/C` for `cmd`, `-File` for `powershell`, none otherwise) plus the
generated `{{Task.File.<name>}}` reference — `1` for `bash`/`python`/`node`,
`2` for `cmd`/`powershell`. Pass 6 and job creation use the same remap, so
a violation is reported at the same authored path whichever stage finds
it (a dangling `Task.File.*` reference is still reported by both pass 6 —
at the field, as the script node — and pass 8 — at the arg — exactly as
for an authored `script`).

`SimpleAction.script` is a `FormatString` (the spec types it `<DataString>`,
`@fmtstring[host]`), so malformed `{{ ... }}` syntax fails at parse time
like every other format-string field, not at job creation.

### Let Binding Validation

Let bindings are validated with these rules:
- Non-empty if present, ≤50 bindings
- Each binding has `=` separator
- Name: non-empty, starts with lowercase/underscore, alphanumeric+underscore
- No duplicate names
- No shadowing of enclosing scope names
- No self-references (the names the parsed expression reads)
- Expression parsed and type-checked; result type added to symtab for subsequent bindings
- On error, the binding is added as `unresolved(ANY)` to the symbol table to prevent
  cascading type errors in subsequent bindings that reference it. (The `unresolved(ANY)`
  type is from the `openjd-expr` type system — see `specs/expr/type-system.md`.)
- An expression error is reported at `<scope> -> let[j]` as
  `Invalid expression in let binding '<name>': <error>`, the caret aligned to the
  full `name = expr` binding string.

The per-binding parse/evaluate/report step (`evaluate_let_binding`) is shared
with job creation, which re-evaluates every `let` block with the parameters
bound (`check_carried_forward_let_bindings`, without the structural rules
above) — so a value-dependent failure reads identically at both stages,
including the `unresolved(ANY)` continuation. See
`specs/model/job-creation.md`.

A Step's `let` block is read by three sites in pass 8: its host
requirements, its parameterSpace ranges, and its body. Its errors are
reported once, at `steps[i] -> let[j]`: with the host requirements when the
Step has them, otherwise with the body, after the ranges; so are the errors
about the block as a whole, at `steps[i] -> let` (an empty block, more than
50 bindings). A site that does not report evaluates the block into a scratch
collection, so a range reads a failed binding as `unresolved(ANY)`, as the
body does, and an `Undefined variable` error's suggestions there include the
failed binding's name. When evaluating it
reports nothing, the sites share one evaluation. Host requirements run for
every Step before the `jobEnvironments` entries, so sharing with them keeps the
evaluated values until the Step's ranges and body run. Pass 8 keeps at most
`RETAINED_SCOPE_BUDGET` (4 MiB, counted as requested allocation bytes) of
them at once, and only scalar values whose size it can measure; past that
the later sites evaluate again. Apart from the kept values, one Step's
evaluation is alive at a time.

### Function Libraries

Two evaluators, each a profile, its function library and the caller's evaluation budgets,
control the functions available in expressions:
- **Template scope** — built from a profile with `HostContext::None` (no host functions
  registered at all). Expression fields (`enableIf`) use the same profile.
- **Task and session scopes** — built from a profile with `HostContext::Unresolved` so
  `apply_path_mapping` type-checks against its signature (a stub returning
  `Unresolved(path)`) without real rules being available at validation time. In this
  library `path()` and `with_number(string, int)` also return `unresolved[T]` for literal
  arguments, because the worker's path format isn't known either (see Path Format below).

Both evaluators' libraries are obtained from
`openjd_expr::FunctionLibrary::for_profile(&profile)`. The model's
`ModelProfile::to_expr_profile(host_context)` helper produces the
right `ExprProfile` from a model profile.

### Path Format

Every evaluation this pass performs — format-string expressions and
`let` bindings alike — runs under `PathFormat::Posix`. Template
validation happens outside host context, where the model keeps all
paths POSIX (see `preprocess_job_parameters` in
`specs/model/job-creation.md`, which explains why paths stay POSIX
until template evaluation on the host); only `openjd-sessions`
evaluates under
`PathFormat::host()`. This keeps pass 8 consistent with job creation's
re-checks (which read POSIX-format values out of their check symbol
tables) and makes validation outcomes independent of the OS running
them — a template accepted by `check` on Linux is accepted on Windows
and vice versa.

The POSIX format never applies to a path built from a literal in a
host-scope field (step and environment script actions, embedded files,
environment variables, and script-level `let` bindings): `host_lib`
returns `unresolved[path]` from `path()` there, so the path, and everything
computed from it, is checked by type only, as a `PATH` job parameter is.
The same holds for a path that a TEMPLATE-scope step-level `let` binding
computed: the session converts it to the worker's format before host-scope
fields use it (`SerializedSymbolTable::to_symtab(PathFormat::host())`, see
specs/sessions/session.md), so when the step-level bindings are copied into
the task scope and a step environment's session scope (`copy_step_lets`),
`unresolve_template_paths` replaces every value whose type contains `path`
with `unresolved[T]`. Job creation does the same for its host-scope check
tables (`build_task_check_symtab`, `build_env_check_symtab`).
Whether `C:\a\b` has one component or three is decided by the worker's
format when the session runs it (Expression Language "Path Format"). This
is what keeps validation from rejecting an expression that a worker runs:
`int(path('C:\\a\\5').name)` folded under POSIX fails, but a Windows
worker gives `5`. A value error that every worker hits, such as
`path('/a').relative_to(path('/b'))`, is reported by the session instead.
Type errors the function signatures show, such as
`path('/a').startswith('/')`, are still reported at validation.
TEMPLATE-scope expressions (`template_lib`) still build concrete POSIX
paths.

### Spec-Mandated Resolved-Value Constraints

Pass 8 uses the values that static evaluation can resolve: for fields
whose spec constraints apply to the *resolved* value — "after the format
string has been resolved" in the spec's wording — the
`openjd_expr::StaticResolution` returned by `validate_expressions` is
checked against a per-field `ResolvedConstraint`. This makes template
validation the earliest of the spec's three processing stages (Template
Schemas §7.4: template validation, job creation, task execution on the
worker host) to catch a violation that is already knowable, instead of
deferring it to job submission or the worker. Two stages of checking:

1. **Lower bound** — `min_resolved_string_len` holds for every possible
   run-time resolution (unresolved segments contribute 0), so a bound
   past the field's limit is a certain violation and fails `check`
   without knowing the unresolved parts.
2. **Full value check** — when `resolved_value` is present the field is
   fully static, and the same check job creation or the worker would run
   on the resolved value runs here, with matching error messages.

| Field | Target type | Bound | Fully-static check |
|---|---|---|---|
| job `name` (Template Schemas §1.1.1) | `string` | ≤ `max_job_name_len` (128, 512 with FB1) | non-empty (§1.1.1 min 1); no Cc control characters |
| attribute `anyOf`/`allOf` written as one expression (ENV_PARAMS, Template Schemas §3.3.2) | `list[string]?` | — | `null` omits the field; a list must have 1 to 50 elements, each passing `validate_attribute_capability_value` (an error is prefixed "list element i: "), and at most one for the `allOf` of a single-valued standard attribute (§3.3.2.1); a list of more than 50 elements gets only the count error. A static type that is a list of numbers is rejected whether or not the value is static (see below) |
| attribute `anyOf`/`allOf` values (Template Schemas §3.3.2.2) | `string? \| list[string]` | when certainly a string: ≤ 100; for a standard capability, ≤ longest allowed value | `validate_attribute_capability_value` (charset / allowed set) on the value, or on each element when a list flattens; `null` skips the element |
| amount / attribute `name` (Template Schemas §3.3.1.1 / §3.3.2.1) | `string` | ≤ 100 | `helpers::check_capability_name` (length, pattern, reserved scope); then, across the requirements, uniqueness of the known names, and for a standard attribute name the standard-value and single-valued `allOf` checks on literal values |
| task param STRING/PATH range elements (Template Schemas §3.4.2) | `string? \| list[string]` | when certainly a string: ≤ 1024 | ≤ 1024 chars per element (a list flattens); PATH elements additionally must be non-empty (see below); `null` skips the element |
| task param INT/CHUNK[INT]/FLOAT range list elements (Template Schemas §3.4.1.1, §3.4.1.2) | with EXPR `int? \| list[int]`, FLOAT `float? \| int \| list[float]`; without EXPR none, the element resolves to a string (`TaskParameterType::range_list_item_target`) | none | none beyond static typing against the target, which rejects a value that can never coerce (a `bool`, a `list[string]` with a non-numeric member such as `["a"]`). There is no fully-static value check: with EXPR, an element that resolves to a string that does not parse as a number, such as `"a{{ 1 }}"`, passes `check` and fails at job creation even when `check` could know it (without EXPR, `{{ 1 }}` is not a bare reference, see [Format String Grammar Without EXPR](#format-string-grammar-without-expr)). `null` skips the element. The reference implementation does no static typing here, so its `check` accepts these templates and they fail when the job runs |
| environment variable values (Template Schemas §4.4.2) | `string` | ≤ `max_env_var_value_len` (2048) | (length is the whole constraint) |
| action `timeout` (FB1 `<posintstring>`, Template Schemas §5) | `int?` | soft cap: 100 chars, not counting white space | coerced integer > 0; `null` = unset |
| `notifyPeriodInSeconds` (Template Schemas §5.3.2, FB1) | `int?` | soft cap: 100 chars, not counting white space | coerced integer > 0, ≤ 600; `null` = unset |
| cancelation `mode` (FB1 deferred, Template Schemas §5.3) | `string?` | ≤ 21 chars (longest valid value) | `TERMINATE` / `NOTIFY_THEN_TERMINATE`; `null` = cancelation unset |
| chunks `defaultTaskCount` (TASK_CHUNKING, Template Schemas §3.4.1.5) | `int` | soft cap: 100 chars, not counting white space | coerced integer ≥ 1 |
| chunks `targetRuntimeSeconds` (TASK_CHUNKING, Template Schemas §3.4.1.5) | `int?` | soft cap: 100 chars, not counting white space | coerced integer ≥ 0; `null` = unset |
| amount `min` / `max` (FB1 float strings, Template Schemas §3.3.1) | `float?` | soft cap: 100 chars, not counting white space | finite float, ≥ 0 / > 0; `null` = unset |
| action `command` (Template Schemas §5.1) — **opt-in** `CallerLimits::max_resolved_arg_len` | none (resolution is `resolve_string_with`) | ≤ cap, unconditionally (everything renders inline into one string) | (length is the whole constraint) |
| action `args[*]` (Template Schemas §5.2) — **opt-in** `CallerLimits::max_resolved_arg_len` | none (resolution is `resolve_with` with no target) | when certainly a string: ≤ cap | ≤ cap per final argv entry (a list flattens into one entry per element; `null` skips) |
| embedded file `data` (Template Schemas §6.1.2) — **opt-in** `CallerLimits::max_resolved_data_len` | none (resolution is `resolve_string_with`) | ≤ cap, unconditionally | (length is the whole constraint) |

The three opt-in rows are **caller policy, not spec constraints**: §5.1,
§5.2 and §6.1.2 deliberately set no maximum (the OS imposes its own on
process arguments), so the caps default to `None` and impose nothing.
When a caller sets one, this pass fails early on the lower bound — and,
unlike the spec-mandated rows (whose literal cases the raw-text passes
cover), also checks a purely-literal field's exact raw length, since no
other pass length-checks args or data. Job creation re-runs the same
checks with the job parameters bound to real values (see the
Resolved-Value Checks on Carried-Forward Fields section of
`specs/model/job-creation.md`), and the
session runtime enforces the cap on the final resolved values. The
`openjd` CLI sets `max_resolved_arg_len` to an opinionated 32K-character
default on every platform (see `specs/cli/`).

Separately from per-field constraints, pass 8 evaluates every
format-string expression — and every `let` binding, which is the same
expression machinery — under the caller's **evaluation budgets**
(`CallerLimits::max_eval_memory_bytes` / `max_eval_operations`, defaults:
the Expression Language spec's 100 MB / 10 M). These bound each segment's
evaluation here and — when the caller mirrors them into `SessionLimits` —
at run time; they are the spec's own lever against expression blowups
like `'A' * 10000000`. A lowered budget fails at this pass first, as an
ordinary `Failed to parse interpolation expression` error at the field
path. Job creation applies the same budgets to every evaluation it
performs (see `specs/model/job-creation.md`).

Numeric fields have no exact length maximum — leading zeros are legal —
so they use a soft 100-character cap (`MAX_RESOLVED_NUMERIC_LEN`): no
reasonable numeric value is longer, and an i64 needs at most 20
characters. White space around a numeric string is ignored (Template
Schemas §7.5), so the cap does not count it: a format string padded with
white space passes exactly when the same padded literal does. When the
resolved value is known it is measured after trimming; otherwise (a segment
is unresolved, or the value is over `MAX_STATIC_RESOLVED_VALUE_LEN`) the
lower bound subtracts the white space in the literal segments. White space a concrete
expression segment evaluates to (`{{ ' ' * 200 }}{{ Param.X }}`) still
counts, because the static resolution reports only the total length.

#### Target types: the general rule

Expression Language **§1.3.2 "Evaluation Within Template Schemas"** gives
every format-string field a target type for its whole-field expressions,
derived from the schema context:

- a required field of type `T` targets `T`;
- an optional field targets `T?` — a `null` result means "field omitted";
- a list item targets `T? | list[T]` — `null` skips the item, a list
  flattens inline (the spec's worked example is `args`; task parameter
  range list elements and attribute values are list items under the
  same rule, except that INT, CHUNK[INT] and FLOAT range elements of a
  template without EXPR resolve to strings, see
  `specs/model/job-creation.md`);
- a format string with surrounding text always concatenates to a string,
  with each expression evaluated unconstrained.

Every constrained field follows the rule (for
`timeout`/`notifyPeriodInSeconds`/`mode` the Template Schemas doc also
mandates the target explicitly), and **the later processing stages
resolve each field with the same target validation checks it with** —
job name and range elements in `create_job`, attribute values and amounts
in `instantiate`, environment variable values and the action numeric
fields in `openjd-sessions`. A field's validation-time target must
always equal its resolution-time target, or validation rejects values
resolution accepts (or vice versa).

Consequences of the target types worth naming:

- For the scalar `string` fields, there is no `list[T] → string` or
  `null → string` conversion, so a whole-field list or `null` is an
  error. The job name additionally may not resolve to an empty string
  (§1.1.1 minimum length 1; checked statically here, and on the resolved
  value at job creation) and may not contain Cc control characters.
  The control-character rule is enforced three ways: the raw-text pass
  rejects a control character in the name's *literal* text (literal
  runs appear verbatim in every resolution — expression source text is
  exempt, since it never appears in a resolved value); this pass checks
  the resolved value when the name is fully static; and job creation
  re-checks the resolved name, catching a control character introduced
  by an interpolated value. Environment variable values have **no**
  minimum — §4.4.2's minimum length is 0 characters, so an empty
  resolution is legal. Null (and lists) *inside* surrounding text remain
  ordinary interpolation and render their display form.
- For the list-item fields (range elements, attribute values), a
  whole-field `null` skips the element and a list flattens inline —
  `range: ["first", "{{ RawParam.Paths }}", "last"]` yields one element
  per path between the literals. The per-element constraints apply to
  each flattened element. Because null-skips can empty a list whose
  non-emptiness was checked on field presence at decode, job creation
  re-checks after resolution ("... has no anyOf values after resolution", naming the
  attribute and the Step or Environment, with ENV_PARAMS; "has no elements after resolution"
  without it, and for a range). A
  range that is entirely one expression can also, with EXPR, use the whole-field
  `<ListExpressionString>` form (Expression Language §1.3.12 "Task
  Parameter Range Field Extensions").
- **Implementation choice: a list of numbers is rejected at template validation.** An
  `anyOf` or `allOf` written as one expression whose static type, before coercion to the
  target, is a list, or a choice of lists, whose element types are only `int`, `float` and
  `nulltype` with at least one number (`list[int]`, `list[float] | list[int]`, `list[int?]`),
  is rejected with one error for the field: "resolves to a list[int], whose elements can never
  be attribute values: ...". The target type would convert each number to a string that
  starts with a digit or a sign, which is never an `<AttributeCapabilityValue>` (§3.3.2.2),
  and an empty list is an error too, so no value of that type is valid. The specification
  checks the elements at job creation; §7.6 rule 6 allows reporting it earlier. A type that
  may be `null` (`list[int]?`) is accepted, since `null` omits the field, and so is a list of
  `bool`, whose string forms are identifiers. A static `[]` gets the empty-list message.
- **A list of lists in an `anyOf` or `allOf` (`ENV_PARAMS`).** In a document that lists
  `ENV_PARAMS`, an attribute `anyOf` or `allOf` written as one expression, in the
  `hostRequirements` of a Step, a `jobEnvironments` entry or an Environment Template, whose static type
  before coercion is a list of lists of scalars (`list[list[string]]`), or a choice of such
  lists and the empty list's type `list[nulltype]` with at least one list of lists, is
  rejected. The error carries job creation's coercion sentence, "Cannot coerce
  list[list[string]] to list[string]?", in template validation's usual form for a failed format
  string ("Failed to parse interpolation expression at [0, 15]. ..."), followed by the
  expression with a caret under all of it. Job creation gives the same sentence after its own
  "Format string error: <path>: " prefix; where the expression has branches, its caret is under
  the branch it evaluated and its sentence names that branch's type, so the two can differ
  there. The type-level coercion accepts every list for a list target, because the empty list
  converts to any list type, so the check with the target passes it. Job creation resolves
  every Step's `hostRequirements`, and every Environment's: for each Step whose Sessions enter
  the Environment and each Step for which it is superseded, and, when it resolves them for no
  Step (for example when the Environment's `enableIf` is false for every Step), once for the
  Job, where it reports an error that holds whatever the unresolved values are (§4
  `<Environment>` items 5 and 7, §7.4.1 step 8, from openjd-specifications#243). It fails for
  every value of the parameters the expression reads, with this error or, when the list is
  empty, as an empty list, so §7.6 rule 6 lets template validation report it for all three. A
  type that may be `null`, or another kind of value, is accepted. A deeper list
  (`list[list[list[string]]]`) is left to job creation, which stops on it because lists nest at
  most 2 levels deep. A list item of the list form is not checked this way either: one that
  resolves to an empty list of lists flattens to no values, which job creation accepts beside
  other items, so a list item that is a list of lists, with or without `ENV_PARAMS`, passes
  template validation and fails at job creation only when it is not empty. Action `args` are
  not checked: they resolve with no target type, so a list of lists becomes one argument per
  inner list, in its display form. Job creation's check of an Environment's partially resolved
  requirements (`check_partially_resolved_host_requirements`) runs pass 8, so it reports such an
  expression too where it resolves the requirements for a superseded Step or once for the Job.
- **Host requirement checks over values known in pass 8.** Template Schemas §7.6 rule 6
  says an implementation should report an error before the Job is created once it can show
  that Job creation fails with it for every input. With `ENV_PARAMS`, pass 8
  (`validate_host_requirements_fs`) adds four checks that job creation also makes, on a
  Step's and on an Environment's `hostRequirements`, each when what it needs is known here (a
  bound's value, literal or static; an item's count, which an item of type `string` has even
  when its value is not known) and structure has not already made it:
  - `min` greater than `max`, unless both are literals: "min (5) > max (2)." at the amount.
    A bound is known when its text, literal or static, parses as a finite number
    (`known_amount_bound`), as job creation reads it, so `'{{5}}.5'` is 5.5;
  - an `allOf` of a single-valued attribute (`attr.worker.os.family`,
    `attr.worker.cpu.arch`) written as a list whose items add more than one value
    (`helpers::list_item_value_count`, which job creation counts with too: a literal or
    text with interpolations adds one, `null` none, a list its length, and an item whose
    value is not known one when its type is `string`, such as `{{Env.Param.S}}` for a
    STRING `S`, or none here when it may be `null` or a list), unless two or more items
    are literals or text with
    interpolations, which structure reports for a literal name and pass 8's
    `check_values_for_static_name` for a static one: "single-valued attribute cannot have
    more than 1 element.";
  - an `anyOf` or `allOf` written as a list of at most 50 items whose items add more
    than 50 values, counted the same way: "resolves to at least 61 values, exceeding the
    maximum of 50 (Template Schemas §3.3.2)." Structure reports a list of more than 50
    items as written ("exceeds 50 elements.");
  - an `anyOf` or `allOf` written as a non-empty list whose items are each known to
    resolve to `null` or an empty list (`resolves_to_no_values`): "resolves to no values:
    every item resolves to null or an empty list. An empty list is not allowed (Template
    Schemas §3.3.2); to have no requirement, write the field as one expression that
    resolves to null." (Template Schemas §3.3 item 3). A list written as `[]` is reported
    by structure ("must not be empty.").

  A bound whose value is not known, or an item whose count may vary, such as
  `{{Env.Param.P if Env.Param.P != 'x' else null}}`, leaves the check to job creation. Job creation's check of an
  Environment's partially resolved requirements (`check_partially_resolved_host_requirements`)
  runs pass 8 without these four checks and makes them itself (see job-creation.md, "Step 8:
  combined host requirements"). Without `ENV_PARAMS` job creation alone makes them.
- The length bound for list-item fields only applies when the resolution
  is certainly a string (`StaticResolution::resolved_type` is `string`):
  a list-valued resolution distributes its characters across elements,
  so the display-form length says nothing about any single element.
- **Empty range elements are rejected for PATH only.** §3.4.2 sets a
  minimum length of 1 on `<TaskParameterStringValue>` (which the range
  lists of every type share; an empty INT or FLOAT element fails anyway,
  because it does not parse as a number), but the reference
  implementation enforces it only for PATH — its rationale being that an empty string is not a valid
  path on any OS — and accepts empty STRING elements end to end
  (`TaskParameterStringValueAsJob` is explicitly `min_length=0`). We
  match that for compatibility. PATH elements are rejected at every
  stage where they become knowable: a literal `""` at raw-text
  validation (structure), a static resolution here, and an interpolated
  value at job creation (`resolve_string_range`). STRING elements are
  never rejected for emptiness.

One further deliberate exclusion: **literals**. `validate_fs` skips
literal format strings; the raw-text passes (structure/limits) already
check those, and for a literal the raw text and resolved value coincide.

## Pass 9: TASK_CHUNKING Gating

Validates or rejects features gated behind `TASK_CHUNKING`:

- `ChunkInt` task parameters rejected without extension
- With extension: `defaultTaskCount` ≥ 1, `targetRuntimeSeconds` ≥ 0
- Only one `ChunkInt` parameter per step
- `ChunkInt` parameter must not appear inside parentheses in the combination expression
  (must not be in an associative combination)

## Pass 10: WRAP_ACTIONS Gating

Validates or rejects features gated behind `WRAP_ACTIONS` (RFC 0008):

- **Wrap hooks** (`onWrapEnvEnter`, `onWrapTaskRun`, `onWrapEnvExit`): Rejected on any
  environment when the extension is not declared.
- **EXPR prerequisite**: `WRAP_ACTIONS` requires `EXPR` to also be declared (the wrap
  mechanism forwards inner-action bytes through the EXPR function library). Declaring
  `WRAP_ACTIONS` without `EXPR` is an error.
- **All-or-nothing rule**: an environment that defines any one wrap hook must define all
  three. Defining a partial set is an error.
- **Single-wrap-layer rule**: at most one environment reachable in a session may define
  wrap hooks. A session's environment stack is the job's `jobEnvironments` its Sessions enter
  plus exactly one step's `stepEnvironments`, so this is enforced per step: a step's layers
  are the `jobEnvironments` and its own `stepEnvironments` that define a wrap hook, and two or
  more is an error at `steps[i]`, naming them in the order a session enters them, with
  `(stepEnvironments)` after a step environment's name: `its Sessions would enter 2
  Environments that define wrap hooks (onWrapEnvEnter, onWrapTaskRun, onWrapEnvExit):
  'A', 'B'. A Session may have at most one Environment defining wrap hooks (RFC 0008).`
  Steps with the same layers get one error between them, at the first, which names them
  (`the Sessions of Steps 'S1', 'S2', 'S3' would enter ...`); the names are capped as
  `helpers::capped_name_list` caps them (at most 50 names and 512 bytes, then
  `and N more`). The rule needs a Step: a template with no Steps gets only the error for
  having none.

  In a document that lists ENV_PARAMS, a step's layers are the wrapping environments its
  Sessions certainly enter (§4, the bullets after item 10; see
  [Known enableIf values](#known-enableif-values-env_params)):
  - a `jobEnvironments` entry whose `activation` is `ALWAYS`;
  - a `BY_DEFAULT` one for which the step has no entry or an entry known to be enabled, and an
    `ON_REQUEST` one that the step requests with an entry known to be enabled, each only when
    its own `enableIf` is known not to disable it for the step (see [Known enableIf
    values](#known-enableif-values-env_params));
  - but no `jobEnvironments` entry with an `exclusiveGroup`, which an attached Environment of its
    group may supersede (§4 item 7), though one is known to be superseded, so not entered,
    where an earlier one of its group would be known to be entered by the bullets above;
  - and each `stepEnvironments` entry whose `enableIf` is known to be `true`.

  Those layers depend on the step, so none are named once for every step. An environment
  whose entry or `enableIf` is not known here is not counted. Two `ON_REQUEST`
  wrapping environments requested by different steps are valid. Pass 10 decides each
  environment's status for the step with `decide_job_environments`, the rule job creation's
  §7.4.1 steps 4 and 6 decide with, passing that the documents before the Job Template's own
  (the Environment Templates to be attached) are not known, and builds the step's layers from
  those statuses with `wrap_layers`, the function job creation's single-layer check, and
  `check_environment_templates`', build them with, so wherever a status is known here job creation
  decides the same one
  ([job-creation.md](job-creation.md#step-7-value-checks-and-the-single-layer-rule)). So two
  wrapping environments of one group are valid here, and job creation counts only the one it
  enters.

The single-layer rule runs only in the job-template path. An environment template defines
one environment, so the rule is trivially satisfied for an isolated env template; if
separately-validated env templates are composed into a session at assembly time
(worker-side), the cross-layer constraint must be enforced there.

## Pass 11: ENV_PARAMS Gating

Validates or rejects the features of RFC 0010 (`ENV_PARAMS`) that do not involve format
strings; pass 8 checks their format strings and expression fields. A template can list
`ENV_PARAMS` only when its caller sets `CallerLimits::accept_unreleased_env_params` (see
[README.md](README.md#specification-version-coverage)). Job creation reads an Environment's
`activation` and `envParameterDefinitions` and an entry's `enableIf` and `parameters`
([job-creation.md](job-creation.md#environments-and-their-values-env_params)); it does not read
the other ENV_PARAMS fields, except that it resolves an
attribute's `anyOf` or `allOf` written as one expression and accepts an empty
`hostRequirements`.

### Without the extension

Each use is an error at its path: `envParameterDefinitions`, `activation`,
`hostRequirements`, `enableIf` or `exclusiveGroup` on any environment ("<field> on an
Environment requires the ENV_PARAMS extension."), an `environment:` entry ("the 'environment'
form of a dependency requires the ENV_PARAMS extension.") and a `step:` entry ("the 'step' form
of a dependency requires the ENV_PARAMS extension."; pass 6's Step checks still run on it). A
key present with `null` never reaches this pass: decode reports it at the key ("invalid type:
null, expected ..."), except `enableIf`, whose `null` is kept as `ExprField::Null`.

### Environments

With the extension, on a `stepEnvironments` entry (§4, after item 10), `activation` and
`exclusiveGroup` get "is not permitted on a stepEnvironments entry, which only its own Step's
Sessions enter.", `hostRequirements` "… whose Step has hostRequirements of its own.", and
`envParameterDefinitions` "…; only a jobEnvironments entry or an Environment Template's
environment may declare parameters.". `enableIf` is permitted there. On a `jobEnvironments` entry or an
Environment Template's environment:

- `activation` (§4 item 4) is checked at decode: another value, another case included, is a
  decode error naming the three values. An `ALWAYS` Environment whose `enableIf` is known to be
  `false` is an error (see [Known enableIf values](#known-enableif-values-env_params)).
- `exclusiveGroup` (§4 item 7) that is not an `<Identifier>` of at most `max_identifier_len`
  characters gets "'Software Provider' is not a valid exclusiveGroup: it must match
  [A-Za-z_][A-Za-z0-9_]* and be at most 64 characters (Template Schemas §7.1).", and one on an
  `ALWAYS` Environment "Environment 'A' has activation ALWAYS, which cannot be disabled, so it
  must not have an exclusiveGroup (Template Schemas §4 item 7 constraint 1)."; a value can get
  both.
- `hostRequirements` get passes 6 and 8's checks (pass 6's in `validate_single_environment`,
  which skips a `stepEnvironments` entry).
- `envParameterDefinitions` (§4 item 3, §4.5), through `validate_parameter_definitions`: 1 to
  50 definitions, a fixed cap that
  FEATURE_BUNDLE_1 does not raise; unique names ("duplicate parameter name: 'X'"), each at
  most `max_identifier_len` characters. Every type decodes and is allowed, since EXPR is
  listed. `JobParameterDefinition::validate_definition` runs on the definition, which has no
  `default`. A literal `default` is checked as a literal value (below), even when every Step
  supplies the parameter or its Environment's `enableIf` is known to be `false` (§4.5 item 2).
  A format-string `default` of a list type must be a single `{{ }}` expression (§4.5 item 1).

**A literal value**, a `default` or an entry value, is decoded with the decoder of the `default`
field of the Job Parameter of the same type, so a STRING value must be a string and an INT one
an integer or `<intstring>` (`" 3 "` is accepted, trimmed). The decoded value is converted to
the type and checked against the definition's constraints, a RANGE_EXPR also in canonical form
(§4.5 item 4), and against the 1024-character limit of §4.5 item 5. An object or `null` at any
depth is rejected, and so is a list element that contains `{{` (list elements are literals). A
PATH value is used as given (§4.5 item 3).

### `environment:` entries

For each Step's `environment:` entries (§3.2), with constraint 1 checked in pass 6:

- The name is an `<EnvironmentName>` (§4.1), with the messages for an Environment's `name`.
  This is checked for every entry with an `environment` key, a malformed one included.
- Constraints 2, 3, 4 and 8, for every well-formed entry. Constraint 3 counts entries as
  written, enabled or not.
- Each `parameters` key must be an `<Identifier>` of at most `max_identifier_len`
  characters, and each literal value must have a form some parameter type accepts: no object
  or `null` at any depth, no list that mixes lists and other values, no list nested deeper
  than `LIST[LIST[INT]]`, and no inner element that the `LIST[LIST[INT]]` decoder rejects.
- An entry whose `enableIf` is known to be `false` and that names an `ALWAYS` `jobEnvironments` entry
  is an error at its `enableIf` (§3.2 item 3.2): "is false, so Step 'S' would decline
  Environment 'E', whose activation is ALWAYS: no Step can leave out an ALWAYS Environment
  (Template Schemas §3.2 item 3.2)."
- For an entry that names a `jobEnvironments` entry and whose `enableIf` is known to be `true`
  (the paragraphs after §3.2's constraints):
  - Constraint 5. Each message opens with the Step that supplies the parameters and the
    Environment it supplies them to. An Environment that declares no parameters gets one error
    at `parameters`: "Step 'S' supplies parameters A, B to Environment 'E', which declares no
    parameters, so this entry must not supply any." Otherwise each undeclared key gets "Step
    'S' supplies parameter 'K' to Environment 'E', which declares no such parameter.", and the
    entry's first one adds " Declared: P, Q.".
  - Constraint 6 against literal values, as a literal value above, and the rule that a
    format-string value for a list type is a single `{{ }}` expression, for every value of an
    entry for which the Environment is certainly not disabled for the Step
    (`IndexedJobEnvironment::checks_values`, §3.2.2): it has no `exclusiveGroup`, and it is
    certainly entered (`Environment::step_status`: `ALWAYS`, or its `enableIf` known not to
    disable it for the Step, see [Known enableIf values](#known-enableif-values-env_params)).
    An `enableIf` reads every `Env.Param.*` or `Env.RawParam.*` it references, reached or not.
    So a literal that
    converts but breaks a constraint, read by an `enableIf` that may be `false`, is left to job
    creation, which checks it only for a Step the Environment is not disabled for. Pass 8 checks
    an entry's format-string values in full where job creation certainly resolves them
    (`IndexedJobEnvironment::certainly_resolved`): every value under the same condition, and
    otherwise each value the Environment's own `enableIf` reads, which evaluating it needs (see
    [Environment parameter scopes](#environment-parameter-scopes-env_params)).

The other checks of an entry depend on values known only when the Job is created.

### Constraint 7

Every Step must supply every parameter without a `default` of each `jobEnvironments` entry that
applies to it (§3.2 constraint 7): by `activation`, an `ALWAYS` one; a `BY_DEFAULT` one unless
the Step declines it with an entry known to be disabled; and an `ON_REQUEST` one the Step
requests with an entry known to be enabled. An Environment's own `enableIf` and
`exclusiveGroup` do not matter. An entry whose `enableIf` is not known leaves a `BY_DEFAULT` or
`ON_REQUEST` Environment to job creation. For an `ALWAYS` one, a parameter that such an entry
does not supply is missing whether the entry turns out enabled or disabled (a disabled entry
supplies nothing), so it is reported here. An entry counts when its `environment` key names
the Environment, even if pass 6 reports the entry as malformed.

Each Step gets at most one error, at `steps[i]`. It opens with what is wrong, the Step and the
parameters it does not supply ("parameter" for one, "parameters" for more), then gives the rule:

> Step 'S' does not supply required parameters 'X' of Environment 'A'; 'P' of Environment 'B'.
> In an 'environment:' dependency, a Step must supply every parameter without a default of each
> Environment that applies to it (every jobEnvironments entry with activation ALWAYS, each one
> with activation BY_DEFAULT that the Step does not decline, and each one with activation
> ON_REQUEST that the Step requests; Template Schemas §3.2 constraint 7), whatever that
> Environment's own enableIf is.

An Environment whose entry is disabled is followed by "(the Step's 'environment:' dependency
for it is disabled by its enableIf, so it supplies nothing; Template Schemas §3.2 item 3.2)",
which arises only for an `ALWAYS` one.
A duplicated `jobEnvironments` entry or parameter name is checked once.

### Name lists

Every ENV_PARAMS message that lists names (declared parameters, supplied keys, missing
parameters, Steps, wrapping environments) lists at most 50 names and 512 bytes of text,
counting quotes, separators and the " of Environment …" suffixes, then "and N more". The first
name is always listed, however long.

## Error Infrastructure

See [error-handling.md](error-handling.md) for details on `ValidationErrors`, `PathElement`,
and error formatting.

## Shared Helpers

### Regex Patterns

| Pattern | Purpose |
|---------|--------|
| `AMOUNT_CAP_RE` | Amount capability name: `[scope:]amount.name[.sub]` |
| `ATTR_CAP_RE` | Attribute capability name: `[scope:]attr.name[.sub]` |
| `ATTR_VALUE_RE` | Attribute value: `[A-Za-z_][A-Za-z0-9_-]*` |

### Constants

| Constant | Values |
|----------|--------|
| `STANDARD_AMOUNT_CAPABILITIES` | `amount.worker.vcpu`, `amount.worker.memory`, `amount.worker.gpu`, `amount.worker.gpu.memory`, `amount.worker.disk.scratch` |
| `STANDARD_ATTRIBUTE_CAPABILITIES` | `attr.worker.os.family`, `attr.worker.cpu.arch` |
| `RESERVED_SCOPES` | `worker`, `job`, `step`, `task` |

Note: Standard capability names include their `amount.` or `attr.` prefix.

### Utility Functions

- `check_capability_reserved_scope(name, standard, path, errors)` — Errors if non-standard
  capability uses a reserved scope
- `validate_env_var_name(name, path, errors)` — Non-empty, ≤256 chars, no leading digit,
  alphanumeric+underscore only
- `validate_environment_name(name, path, limits, errors)` — §4.1 `<EnvironmentName>`:
  non-empty, at most `max_env_name_len` characters, no control characters. Used for an
  Environment's `name` (pass 5) and the name an `environment:` entry gives (pass 11), so the
  messages match.
- `validate_parameter_name_length(name, path, limits, errors)` — a parameter definition's
  name of at most `max_identifier_len` characters: "name exceeds N characters." at the
  definition, where N is `max_identifier_len`. Used for a Job Template's
  `parameterDefinitions` (pass 6), an Environment Template's, with or without `ENV_PARAMS`,
  and an Environment's `envParameterDefinitions` (pass 11).
- `validate_identifier(value, what, path, limits, errors)` — §7.1 `<Identifier>` of at most
  `max_identifier_len` characters, for an Environment's `exclusiveGroup` and the keys of an
  `environment:` entry's `parameters` (pass 11): "'1x' is not a valid parameter name: it must
  match [A-Za-z_][A-Za-z0-9_]* and be at most 64 characters (Template Schemas §7.1)."
- `validate_parameter_definitions(defs, path, max, name, check, errors)` — a list of
  parameter definitions: at least one element, at most `max`, unique names ("duplicate
  parameter name: 'X'" at the definition), then `check` on each definition. Used for a Job
  Template's `parameterDefinitions` (pass 6), an Environment Template's
  `parameterDefinitions`, and an Environment's `envParameterDefinitions` (pass 11).
