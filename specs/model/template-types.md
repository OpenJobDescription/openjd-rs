# Template Types

The `template` module contains types deserialized directly from YAML/JSON templates. These are
"unresolved" — `FormatString` fields have not been evaluated, parameter values have not been
substituted, and syntax sugar (like `SimpleAction`) has not been expanded.

All types use `#[serde(rename_all = "camelCase", deny_unknown_fields)]` for strict deserialization.
Section references (§) refer to the
[2023-09 Template Schemas](https://github.com/OpenJobDescription/openjd-specifications/wiki/2023-09-Template-Schemas).

## Constrained String Types (§7)

Three string types enforce spec constraints at deserialization time via custom `Deserialize` impls:

| Type | Pattern | Length | Usage |
|------|---------|--------|-------|
| `Identifier` | `[A-Za-z_][A-Za-z0-9_]*` | 1–512 | Parameter names, embedded file names |
| `Description` | Unicode except Cc control chars (allows `\n`, `\r`, `\t`) | 1–2048 | Description fields |
| `ExtensionName` | `[A-Z_0-9]{3,128}` | 3–128 | Extension names in `extensions` list |

These types implement `Deserialize`, `Serialize`, and `Display`. Validation happens during
deserialization — invalid values produce serde errors before the validation pipeline runs.

A `Description` that breaks §7.2 fails to decode with one of these messages. Decoding
reports it inside the template's error, after the field's path, for example
`Validation error: 'jobtemplate-2023-09' failed checks: description: Validation error: Description should have at least 1 character`.
A parameter definition is read whole by a custom deserializer, so a description in one is
located at the definition (`parameterDefinitions[0]: Validation error: ...`).

| Value | Message | Python message |
|-------|---------|----------------|
| Empty | `Description should have at least 1 character` | `String should have at least 1 character` |
| Longer than 2048 characters | `Description exceeds 2048 characters` | `String should have at most 2048 characters` |
| Contains a disallowed control character | `Description contains control characters` | `String should match pattern '...'`, with the regular expression |

**Divergence from openjd-model-for-python.** Both put a field path, such as
`steps[0] -> description:`, before the message, except that openjd-rs locates a
description in a parameter definition at the definition, as above. Each openjd-rs message
names the type instead of the generic `String`. The control-character message names the
rule instead of printing a regular expression.

## Root Templates

### JobTemplate (§1.1)

```rust
pub struct JobTemplate {
    pub specification_version: String,
    pub schema: Option<String>,                              // $schema
    pub extensions: Option<Vec<ExtensionName>>,
    pub name: FormatString,
    pub description: Option<Description>,
    pub parameter_definitions: Option<Vec<JobParameterDefinition>>,
    pub job_environments: Option<Vec<Environment>>,
    pub steps: Vec<StepTemplate>,
}
```

Helper: `parameter_definitions_list()` returns `&[JobParameterDefinition]`, defaulting to
an empty slice when `parameter_definitions` is `None`.

### EnvironmentTemplate (§1.2)

```rust
pub struct EnvironmentTemplate {
    pub specification_version: String,
    pub schema: Option<String>,                              // $schema, ignored (§1.2 item 2)
    pub extensions: Option<Vec<ExtensionName>>,
    pub parameter_definitions: Option<Vec<JobParameterDefinition>>,
    pub environment: Environment,
}
```

`profile()` gives the template's own revision and the extensions it lists, as
`JobTemplate::profile()` does for a Job Template; both are built by one crate-private
`ModelProfile::of_document`. An extension applies to the document that
lists it (§1.2 item 3); `merge_job_parameter_definitions` uses it to apply each template's
RANGE_EXPR length rule (see [parameters.md](parameters.md)).

## StepTemplate (§3)

> **Note:** Step names are plain `String`, not `Identifier` or `FormatString`.
> They accept any Unicode except Cc control characters — unlike parameter names
> and environment names which are constrained to `[A-Za-z_][A-Za-z0-9_]*` via
> the `Identifier` type. This is per the OpenJD specification §3.1 `<StepName>`.

```rust
pub struct StepTemplate {
    pub name: FormatString,
    pub description: Option<Description>,
    pub let_bindings: Option<Vec<String>>,           // "let" field in YAML
    pub dependencies: Option<Vec<StepDependency>>,
    pub step_environments: Option<Vec<Environment>>,
    pub host_requirements: Option<HostRequirements>,
    pub parameter_space: Option<StepParameterSpaceDefinition>,
    pub script: Option<StepScript>,
    // SimpleAction syntax sugar (FEATURE_BUNDLE_1)
    pub bash: Option<SimpleAction>,
    pub python: Option<SimpleAction>,
    pub cmd: Option<SimpleAction>,
    pub powershell: Option<SimpleAction>,
    pub node: Option<SimpleAction>,
}
```

### SimpleAction (FEATURE_BUNDLE_1)

Syntax sugar that expands into a `StepScript` with an embedded file and `onRun` action
(Template Schemas §8). A step must have either `script` or exactly one simple action
field — never both.

```rust
pub struct SimpleAction {
    pub let_bindings: Option<Vec<String>>,
    /// `<DataString>`, `@fmtstring[host]` — parsed at deserialization, so
    /// malformed `{{ ... }}` fails at parse time like any other format string.
    pub script: FormatString,
    pub args: Option<Vec<FormatString>>,
    pub timeout: Option<FormatString>,
    pub cancelation: Option<CancelationMode>,
}

/// Which interpreter key the SimpleAction was written under.
pub enum SimpleActionKind { Python, Bash, Cmd, Powershell, Node }

impl SimpleActionKind {
    pub const ALL: [SimpleActionKind; 5];          // the order resolve_syntax_sugar considers them
    pub fn field_name(self) -> &'static str;       // "bash", … — also the desugared `command`
    pub fn file_extension(self) -> &'static str;   // ".sh", ".py", ".bat", ".ps1", ".js"
    pub fn arg_prefix(self) -> &'static [&'static str]; // ["/C"] for cmd, ["-File"] for powershell, else []
    pub fn synthetic_arg_count(self) -> usize;     // arg_prefix().len() + 1 (the Task.File reference)
    pub fn desugar(self, step_name: &str, sa: &SimpleAction) -> StepScript;
    pub fn remap_desugared_path(self, rel: &[PathElement]) -> Vec<PathElement>;
}

impl StepTemplate {
    pub fn simple_actions(&self) -> impl Iterator<Item = (SimpleActionKind, &SimpleAction)>;
    pub fn simple_action(&self, kind: SimpleActionKind) -> Option<&SimpleAction>;
    /// `script.clone()` if present, else the first SimpleAction desugared; `None` if neither.
    pub fn resolve_syntax_sugar(&self) -> Option<StepScript>;
}
```

`desugar` builds the generated embedded file's name from the step name
(every character outside `[A-Za-z0-9]` → `_`, as in `openjd-model-for-python`;
at most 200 chars; `_`-prefixed if it would start with a digit; suffixed
`_script` — always a valid identifier, so the generated reference always
parses), sets `command` to the interpreter name,
and produces `args = [<arg_prefix>..., "{{Task.File.<name>}}", <authored args>...]`.

`remap_desugared_path` maps a validation-error path on the desugared
`StepScript` (relative to its `script` node) back onto the sugar field the
author wrote, so a diagnostic never names a node that does not exist in the
template — see `specs/model/validation.md` § Reporting on desugared forms
for the table. Validation (passes 6 and 8) and job creation all validate the
desugared form and report through this remap.

### StepDependency (§3.2)

```rust
pub struct StepDependency {
    pub depends_on: Option<String>,                          // dependsOn
    pub step: Option<String>,                                // ENV_PARAMS; synonym of dependsOn
    pub environment: Option<String>,                         // ENV_PARAMS
    pub required: Option<bool>,                              // ENV_PARAMS; absent = true
    pub enable_if: Option<ExprField>,                        // ENV_PARAMS; @expr bool; absent = enabled
    pub parameters: Option<EnvironmentParameterValueMap>,    // ENV_PARAMS
}
```

A key present with `null` is a decode error at the key ("invalid type: null, expected a
string"), so a `null` cannot hide a key that pass 11 rejects or a form that constraint 1
counts; `enableIf` is the exception, kept as `ExprField::Null`. The same holds for the
ENV_PARAMS keys of an `Environment`.

An entry has one of the forms of §3.2: `dependsOn`, or with ENV_PARAMS its synonym `step`
(§3.2 item 2), or `environment` with optional `required`, `enableIf` and `parameters`. Every
key is optional in the struct, so an entry with more than one form or none decodes, and pass 6
reports it at the entry's path (§3.2 constraint 1). `step()` returns the Step name of a
well-formed `dependsOn` or `step` entry, so every check on Step dependencies treats the two
keys alike, and `environment()` returns the Environment name of a well-formed `environment`
entry; both are `None` for a malformed entry. `is_required()` applies the default, and
`on_step(name)` builds a `dependsOn` entry. `enable_if` is an
[expression field](#expression-fields-76). Job creation keeps only the Step entries (see
[step-dependencies.md](step-dependencies.md#construction)).

The struct derives `PartialEq` and `Eq` but not `Hash`: `ExprField` holds an `f64`, and
`EnvironmentParameterValueMap` does not derive it.

### Expression fields (§7.6)

```rust
pub enum ExprField {
    Bool(bool),          // a boolean scalar, used as written
    Int(i64),            // an integer scalar
    Float(f64),          // a number with a fraction or exponent
    Expression(String),  // a string: one expression, without {{ }}
    Null,                // a present null
}
```

`ExprField` is an expression field's value as written. It does not know the field's target
type; each field that uses it passes its target type and scope to the checker below. The
fields that use it are the `enableIf` of an `environment:` entry and of an Environment, both
of type `bool`.

Decoding accepts every scalar and a present `null`, so that template validation, which knows
the target type, reports a scalar that does not fit (`enableIf: 1`) or a `null` at the
field's path. A string is always `Expression`: `"true"` is the expression `true`. A list or a
map is a decode error, and so is an integer above `i64::MAX` that fits `u64`; a larger
integer, or one below `i64::MIN`, arrives from JSON number parsing as a float and decodes as
`Float`. The error names the field as well as its path ("steps[0] -> dependencies[0] ->
enableIf: enableIf must be a boolean, integer, float, or string (an expression field,
Template Schemas §7.6)"; see [parsing.md](parsing.md#pass-3-serde-deserialization)).
serde reads a present `null` as `None` for a plain `Option`, so each optional expression
field decodes through its own deserializer, which keeps it as `Some(ExprField::Null)` and
names the field in errors. `PartialEq` and `Eq` compare a float by its bits (a decoded value
is never NaN; `-0.0` and `0.0` are unequal). `as_bool()` returns the boolean scalar, and
`None` for anything else, a constant expression included.

The crate-private checker applies §7.6 for a target type, given the field's scope (a symbol
table), the document's profile and the caller's evaluation budgets. It evaluates in template
scope with POSIX paths (§7.6, the paragraph after its rules). It is used at three points:

- **Template validation** (rules 1, 2 and 4). A scalar must fit the target type, and a `null`
  is an error. An expression must parse, its names must be in the scope, and its static type
  must fit; a static type of `any`, which a failed `let` binding has, is not checked. Fit is openjd-expr's `ExprType::fit_with_int_widening`
  ([type-system.md](../expr/type-system.md#fitting-with-int-widening)), so an optional type
  `T?` fits a target `T` and only `int` widens to `float`. The messages, as for an
  `enableIf`:
  - "the integer scalar 1 does not fit type bool: an expression field of type bool takes a
    boolean scalar or a string holding one expression (Template Schemas §7.6)." A float
    scalar is quoted with its fraction (`3.0`).
  - "must not be null: an expression field of type bool takes …", with the same tail.
  - "Invalid expression: <error>", with the expression and a caret, for a parse error or an
    unknown name. For a value that contains `{{`, "An expression field takes an expression
    without '{{ }}' (Template Schemas §7.6)." follows the error's first sentence.
  - "has type T, which does not fit type bool; an expression field converts no type except
    int to float (Template Schemas §7.6).", or for `nulltype` "has type nulltype, which does
    not fit type bool (Template Schemas §7.6)."
- **Its stage.** The value is evaluated and checked again: a `null` result is an error unless
  the target type admits `nulltype`, and an `int` result is widened to `float` where only
  that fits.
- **Before its stage** (rule 5). With each value not yet known bound to `unresolved[T]` of its
  type, the field is *known* when it is a scalar that fits, or an expression that parses and
  evaluates to a value that is not unresolved and fits. An absent `bool` field is known to be
  `true`. A parse or evaluation error makes the field not known; template validation reports
  the error separately.

The checker is in openjd-model because which conversions apply is template-field policy; it
uses only openjd-expr's public type API.

### Environment parameters (§4.5, ENV_PARAMS)

```rust
pub struct EnvironmentParameterDefinition {
    pub definition: JobParameterDefinition,      // its `default` is always None
    pub default: Option<EnvironmentParameterValue>,
}

pub enum EnvironmentParameterValue {
    FormatString(FormatString),                  // a string containing `{{`
    Literal(serde_json::Value),                  // anything else, as written
}

pub struct EnvironmentParameterValueMap(pub BTreeMap<String, EnvironmentParameterValue>);
```

An Environment parameter's `default` may be a format string (`"{{Param.Seats}}"` on an INT),
which the Job Parameter types' typed `default` fields cannot hold. So the deserializer removes
`default`, decodes the rest as a `JobParameterDefinition`, and keeps `default` as an
`EnvironmentParameterValue`; an explicit `default: null` is no default. Reusing the Job
Parameter definition gives an Environment parameter every type, field, decoder and
constraint check of the Job Parameter of the same type, `userInterface`, `objectType` and
`dataFlow` included (§4.5).

`EnvironmentParameterValue` holds a `default` and an `environment:` entry value, which §3.2
and §4.5 split the same way. A string containing `{{` is parsed as a `FormatString`, so a
brace mismatch fails decode. Anything else is kept as written, since which literals are valid
depends on the parameter's type: pass 11 checks it. The `parameters` map is a `BTreeMap` keyed
by plain strings, so pass 11 can report a key that is not an `<Identifier>` at its own path;
the workspace's `serde_json` has no
`preserve_order` feature, so written order is not available to keep.

## Environment (§4)

```rust
pub struct Environment {
    pub name: String,
    pub description: Option<Description>,
    pub env_parameter_definitions: Option<Vec<EnvironmentParameterDefinition>>,  // ENV_PARAMS; envParameterDefinitions
    pub activation: Option<EnvironmentActivation>,                              // ENV_PARAMS
    pub host_requirements: Option<HostRequirements>,                            // ENV_PARAMS
    pub enable_if: Option<ExprField>,                                           // ENV_PARAMS; @expr bool; absent = enabled
    pub exclusive_group: Option<String>,                                        // ENV_PARAMS; an <Identifier>
    pub script: Option<EnvironmentScript>,
    pub variables: Option<HashMap<String, FormatString>>,
}

pub enum EnvironmentActivation {  // serde: SCREAMING_SNAKE_CASE
    Always,     // ALWAYS: cannot be disabled
    ByDefault,  // BY_DEFAULT, the default
    OnRequest,  // ON_REQUEST
}
```

The ENV_PARAMS fields have the meaning §4 items 3–7 give them. Pass 11 rejects each without
ENV_PARAMS, and every one but `enableIf` on a `stepEnvironments` entry, and checks them (see
[validation.md](validation.md#pass-11-env_params-gating)). Job creation reads `activation` and
`envParameterDefinitions` (see
[job-creation.md](job-creation.md#environments-and-their-values-env_params)); it does not read
the others.

`activation()` applies the default `BY_DEFAULT` (§4 item 4). An unrecognized value, another
case (`always`) included, is a decode error naming the three values.
`EnvironmentActivation::as_str` gives the value as written.

`host_requirements` is the Step's [`HostRequirements`](#host-requirements-33) type, with pass
6's checks and its own format-string scope in pass 8 (see
[validation.md](validation.md#environment-parameter-scopes-env_params)).

`enable_if` is an [expression field](#expression-fields-76) of type `bool`. Pass 8 checks it
in its scope (see [validation.md](validation.md#environment-parameter-scopes-env_params)).

`exclusive_group` is a plain `String`, so pass 11 reports a value that is not an
`<Identifier>` at its own path.

Template validation reads §4 item 4 and §3.2 item 3.2 through one crate-private reading:
whether an Environment applies to a Step, given the Step's entry for it and whether its
document lists ENV_PARAMS; what a disabled entry does to it (nothing, declines it, or an
error); and, before the Job is created, whether a Step certainly enters it (the bullets after
§4 item 10, without the `exclusiveGroup` bullet).

### EnvironmentScript (§4.1)

```rust
pub struct EnvironmentScript {
    pub let_bindings: Option<Vec<String>>,
    pub actions: EnvironmentActions,
    pub embedded_files: Option<Vec<EmbeddedFile>>,
}
```

### EmbeddedFile (§6)

```rust
pub struct EmbeddedFile {
    pub name: String,
    pub file_type: String,                    // "type" field; must be "TEXT"
    pub filename: Option<String>,             // Plain string (not @fmtstring)
    pub data: Option<FormatString>,
    pub runnable: Option<bool>,
    pub end_of_line: Option<String>,          // FEATURE_BUNDLE_1: "LF", "CRLF", "AUTO"
}
```

## Actions (§5)

```rust
pub struct Action {
    pub command: FormatString,
    pub args: Option<Vec<FormatString>>,
    pub cancelation: Option<CancelationMode>,
    pub timeout: Option<FormatString>,
}

pub struct StepActions {
    pub on_run: Action,
}

pub struct EnvironmentActions {
    pub on_enter: Option<Action>,
    pub on_exit: Option<Action>,
}
```

`command` and each `args` element are format strings (§5, §5.2) and take only a
string. `timeout` is a number or a numeric format string, so it deserializes
from a JSON or YAML number as well as a string, as do a SimpleAction's
`timeout` and a cancelation's `notifyPeriodInSeconds` (see
[parsing.md](parsing.md#pass-3-serde-deserialization)).

### CancelationMode

Discriminated union on the `mode` field, implemented as a Rust enum with a custom
`Deserialize` impl:

```rust
pub enum CancelationMode {
    Terminate,
    NotifyThenTerminate {
        notify_period_in_seconds: Option<FormatString>,
    },
    DeferredMode {
        mode: FormatString,
        notify_period_in_seconds: Option<FormatString>,
    },
}
```

The `Terminate` variant rejects any extra fields. The `NotifyThenTerminate` variant
accepts an optional `notifyPeriodInSeconds` field. An explicit JSON/YAML `null` for
`notifyPeriodInSeconds` is treated the same as omitting the field, matching the
Python implementation (pydantic `Optional`).

#### DeferredMode: why the mode decision can be deferred

Format strings in general are already delay-processed: when a template says
`args: ["{{WrappedAction.Command}}"]`, the parser just stores "this is a format
string" and the value gets resolved much later, inside a running session, right
before the action launches — that's when the runtime seeds the `WrappedAction.*`
variables from the action being wrapped. "Resolve later" is the normal pipeline
for every other field.

`mode` is different because it isn't a normal value field — it's the *schema
selector*. The parser needs to know TERMINATE vs NOTIFY_THEN_TERMINATE at parse
time to decide what shape of object it's even reading (only one of them allows
`notifyPeriodInSeconds`). So the "which shape?" decision happens at parse time,
but a forwarded value like `mode: "{{WrappedAction.Cancelation.Mode}}"` only
exists at run time — that mismatch made round-trip cancelation forwarding in
RFC 0008 wrap hooks impossible (the parser rejected the template with "unknown
variant").

`DeferredMode` resolves the mismatch: the parser accepts a format string in
`mode` as a third, "decided later" state (gated on the FEATURE_BUNDLE_1
extension), and the shape decision moves to resolution time, right before the
action runs:

1. The runtime seeds `WrappedAction.Cancelation.Mode` from the wrapped action
   (`"TERMINATE"`, `"NOTIFY_THEN_TERMINATE"`, or null).
2. It resolves the `mode:` expression against that.
3. `"TERMINATE"`/`"NOTIFY_THEN_TERMINATE"` — the cancelation block now acts as
   that method, and its sibling fields are validated against that shape. Null
   (whole-field expressions only) — the whole `cancelation:` block is treated
   as never written. Anything else — the action fails.

Static validation is *not* deferred: at parse time the validator still checks
the expression is well-formed and that `WrappedAction.*` is only referenced
inside wrap hooks. Any format string is accepted — normal interpolation like
`"{{Prefix}}_THEN_TERMINATE"` is permitted; only the resolved value is
constrained. You just can't know *which* of the two modes it'll be until the
wrapped action is in front of you — which is inherent to forwarding: the same
wrap environment gets reused across many steps whose cancelation settings
differ.

The run-time resolution lives in `openjd-sessions`
(`resolve_effective_cancelation` in `runner/mod.rs`). See openjd-specifications
Template Schemas §5.3 and RFC 0008 "Cancelation behavior" for the normative
rules.

## StepScript (§3.5)

```rust
pub struct StepScript {
    pub let_bindings: Option<Vec<String>>,
    pub actions: StepActions,
    pub embedded_files: Option<Vec<EmbeddedFile>>,
}
```

## Host Requirements (§3.3)

```rust
pub struct HostRequirements {
    pub amounts: Option<Vec<AmountRequirement>>,
    pub attributes: Option<Vec<AttributeRequirement>>,
}

pub struct AmountRequirement {
    pub name: FormatString,
    pub min: Option<FormatString>,
    pub max: Option<FormatString>,
}

pub struct AttributeRequirement {
    pub name: FormatString,
    pub any_of: Option<AttributeValues>,
    pub all_of: Option<AttributeValues>,
}

pub enum AttributeValues {
    List(Vec<FormatString>),   // the list form
    Expression(FormatString),  // ENV_PARAMS: one {{ }} expression, list[string]?
}
```

`name` is `@fmtstring` (§3.3.1 / §3.3.2): it is resolved at job creation, and
the §3.3.1.1 / §3.3.2.1 constraints apply to the resolved name. The job types
carry the resolved name as a `String`.

`min` and `max` are a number or a numeric format string (§3.3.1), so they
deserialize from a JSON or YAML number as well as a string. `name` and each
item of `anyOf` and `allOf` are format strings and take only a string (see
[parsing.md](parsing.md#pass-3-serde-deserialization)).
`anyOf` and `allOf` deserialize as `AttributeValues`: a list is `List`, and a string is
`Expression`, which template validation accepts only in a document that lists ENV_PARAMS and
only when it is exactly one `{{ }}` expression with no other text (a `<ListExpressionString>`,
§3.3.2). Any other JSON type is a decode error ("expected a list of values, or (with
ENV_PARAMS) a string holding one {{ }} expression").

In a document that lists ENV_PARAMS an empty `HostRequirements`, or empty lists, mean no
requirements, and job creation discards a requirement that resolves to nothing (§3.3; see
[job-creation.md](job-creation.md#create_job)), so for the duplicate-name
checks of template validation, an amount whose every bound is a format string
with expressions, and an attribute whose every field is the expression form, may be discarded
(see [validation.md](validation.md#pass-6-structural-validation)).

## Task Parameter Space (§3.4)

### StepParameterSpaceDefinition

```rust
pub struct StepParameterSpaceDefinition {
    pub task_parameter_definitions: Vec<TaskParameterDefinition>,
    pub combination: Option<String>,
}
```

### TaskParameterDefinition

Discriminated union via `#[serde(tag = "type")]`. Variant names use SCREAMING_CASE to
match the serde tag values directly, with `#[serde(rename = "CHUNK[INT]")]` on `CHUNK_INT`
since brackets aren't valid in Rust identifiers:

| Variant | Type Field | Range Type | Extra Fields |
|---------|-----------|------------|-------------|
| `INT` | `"INT"` | `IntRange` | — |
| `FLOAT` | `"FLOAT"` | `FloatRange` | — |
| `STRING` | `"STRING"` | `StringRange` | — |
| `PATH` | `"PATH"` | `StringRange` | — |
| `CHUNK_INT` | `"CHUNK[INT]"` | `IntRange` | `chunks: ChunksDefinition` |

### Range Types

Ranges accept either a list of values or a range expression string:

```rust
pub enum IntRange {
    List(Vec<IntOrFormatString>),
    Expression(FormatString),
}

pub enum StringRange {
    List(Vec<FormatString>),
    Expression(FormatString),
}

pub enum FloatRange {
    List(Vec<FloatRangeItem>),
    Expression(FormatString),
}
```

The `Expression` form of `StringRange` and `FloatRange` is the `<ListExpressionString>`
of Expression Language §1.3.12, so deserialization (passes 1–4) accepts it but pass 8
rejects it in a template without EXPR (see
[validation.md](validation.md#format-string-grammar-without-expr)).
`IntRange::Expression` is an `<IntRangeExpr>` (Template Schemas §3.4.1.1.1) and needs no
extension.

`IntRange::List` holds `IntOrFormatString` elements (Template Schemas §3.4.1.1
`<IntRangeList>`, shared by `CHUNK[INT]`): a YAML integer, an integer-valued float, or a
string that parses as an integer becomes `Int`, unless it is outside the 64-bit signed range,
which is a decode error (see [parameters.md](parameters.md#integers-are-64-bit)); a string containing `{{` becomes a
`FormatString` (a `<TaskParameterStringValue>`), resolved at job creation, and a
malformed one is a decode error. Any other string is a decode error
(`Cannot parse 'abc' as integer`).

`FloatRange::List` uses `FloatRangeItem` — an enum that accepts either a plain `f64` or
a `FormatString` — to handle YAML float edge cases and format string interpolation in
float ranges:

```rust
pub enum FloatRangeItem {
    Float(f64),
    FormatString(FormatString),
}
```

### ChunksDefinition

```rust
pub struct ChunksDefinition {
    pub default_task_count: IntOrFormatString,
    pub target_runtime_seconds: Option<IntOrFormatString>,
    pub range_constraint: RangeConstraint,  // Required field
}

pub enum IntOrFormatString {
    Int(i64),
    FormatString(FormatString),
}

pub enum RangeConstraint {
    Contiguous,
    Noncontiguous,
}
```

## Flexible Deserialization Types

Several wrapper types handle YAML's flexible value representations:

| Type | Accepts | Rejects | Purpose |
|------|---------|---------|--------|
| `FlexInt(i64)` | Integers, floats with `.0`, strings of integers | Bools, nulls | INT parameter defaults/constraints |
| `FlexFloat(f64, Option<String>)` | Numbers, string representations | Bools, nulls | FLOAT parameter defaults/constraints |
| `numeric_format_string` (a deserializer into `Option<FormatString>`) | Numbers, booleans and strings, a number or boolean as its `Display` text; `null` as unset | Lists, objects | Action and SimpleAction `timeout`, `notifyPeriodInSeconds`, amount `min`/`max`; validation checks the text (see [parsing.md](parsing.md#pass-3-serde-deserialization)) |
| `BoolValue(bool)` | `true`/`false`, `0`/`1`, `"yes"`/`"no"`, `"on"`/`"off"` | Other strings | BOOL parameter defaults |
| `NullableVec<T>` | Absent field, list of T | Explicit `null` | INT/FLOAT `allowedValues` |

`FlexFloat` preserves the original string representation when parsed from a string, which
is needed for round-trip fidelity in constraint checking. A number has no spelling, so
`JobParameterDefinition::default_value` writes it with `format_float`, the same text as a
computed float (see [parameters.md](parameters.md)). `FlexFloat`'s own `Display` still writes
an integral value as an integer (`2`, `10000000000000000000`) and other values with Rust's
`{}`; nothing writes a parameter value with it.

`NullableVec` exists because the spec distinguishes between an absent `allowedValues` field
(no constraint) and an explicit `null` (invalid). Serde's `Option<Vec<T>>` would accept both.
