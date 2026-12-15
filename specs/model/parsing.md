# Template Parsing

The `parse` module handles decoding YAML/JSON template documents into typed Rust structs.
Parsing is the entry point to the crate — all other operations work on the parsed types.

## Public API

```rust
pub fn decode_job_template(
    template: serde_json::Value,
    supported_extensions: Option<&[&str]>,
    caller_limits: &CallerLimits,
) -> Result<JobTemplate, ModelError>

pub fn decode_environment_template(
    template: serde_json::Value,
    supported_extensions: Option<&[&str]>,
    caller_limits: &CallerLimits,
) -> Result<EnvironmentTemplate, ModelError>

pub fn decode_template(
    template: serde_json::Value,
    supported_extensions: Option<&[&str]>,
    caller_limits: &CallerLimits,
) -> Result<DecodedTemplate, ModelError>

pub fn document_string_to_value(
    document: &str,
    doc_type: DocumentType,
    caller_limits: &CallerLimits,
) -> Result<serde_json::Value, ModelError>

pub fn document_string_to_object(
    document: &str,
    doc_type: DocumentType,
    caller_limits: &CallerLimits,
) -> Result<serde_json::Value, ModelError>
```

### Types

```rust
pub enum DocumentType {
    Json,
    Yaml,
}

pub enum DecodedTemplate {
    Job(JobTemplate),
    Environment(EnvironmentTemplate),
}
```

## Decode Pipeline

The `decode_*` functions run passes 1–11 of the template processing pipeline. Passes 1–4
live in the `parse` module; passes 5–11 live in the `validate_v2023_09` module (see
[validation.md](validation.md)).

### Pass 1: Raw Parsing

`document_string_to_value` parses a raw string into a `serde_json::Value` tree of any
shape, and `document_string_to_object` parses it the same way and then requires a mapping.
Both call one private parser, `parse_document`, so every OpenJD document file, templates,
job parameter files and the CLI's `--tasks` files, gets the same settings and budgets. (The
CLI parses inline `-p '{...}'` and `--tasks '[...]'` JSON and `--path-mapping-rules` JSON
with `serde_json::from_str` directly; JSON has no aliases, and the recursion limit is the
same.) The `DocumentType` parameter selects the parser: `serde_json::from_str` for JSON,
whose recursion limit lets a document nest 127 levels, or
`serde_saphyr::from_str_with_options` for YAML, which deserializes YAML straight into a
`serde_json::Value` with the options `yaml_parser_options` builds. This pass catches syntax
errors (malformed YAML, invalid JSON) and budget breaches.

YAML aliases and merge keys are expanded while the document is parsed, and each replayed
event is charged to the budget as an event read from the text. The budgets are serde-saphyr's
default `Budget` and `AliasLimits`, except that `yaml_parser_options` sets `max_depth` and
turns off `enforce_alias_anchor_ratio` (below):

| Budget | Value | Breach |
|---|---|---|
| Nesting depth of the source, including an alias's content at the depth where the alias is used and each nested merged mapping | `MAX_DOCUMENT_DEPTH` (128) | `Depth { depth: 129 }` |
| Nodes (mappings, sequences and scalars), replayed ones included | 250,000 | `Nodes { nodes: 250001 }` |
| Events, comments and replayed events included | 1,000,000 | `Events { events: 1000001 }` |
| Scalar text, replayed scalars included | 64 MiB | `ScalarBytes { total_scalar_bytes: ... }` |
| Events copied into open anchors, in total for the document, counted once per enclosing anchor | 1,000,000 | `RecordedAnchorEvents { recorded_anchor_events: 1000001 }` |
| Bytes of scalars the parser copies into open anchors, in total for the document | 64 MiB | `RecordedAnchorBytes { recorded_anchor_bytes: ... }` |
| Aliases (`*a` in the text) | 50,000 | `Aliases { aliases: 50001 }` |
| Anchors (`&a` in the text) | 50,000 | `Anchors { anchors: 50001 }` |
| Merge keys (`<<`), replayed ones included | 10,000 | `MergeKeys { merge_keys: 10001 }` |
| Comment text | 64 MiB | `CommentBytes { total_comment_bytes: ... }` |
| Documents in the stream | 1,024 | `Documents { documents: 1025 }` |
| Replayed alias events | 1,000,000 | `alias replay limit exceeded: total_replayed_events=1000001 > 1000000` |

serde-saphyr also caps the alias replay stack (64), buffered comment events, simple-key
lookahead and flow nesting. `tests/integration/test_yaml_parser_budgets.rs` breaches each
budget in the table with a bounded document and pins its full message, except the comment
text and document budgets, which need a 64 MiB input or a multi-document stream that
`from_str_with_options` refuses first, and the replay budget, which can't be reached. A
replayed event is a mapping or sequence start or a scalar, each charged as a node, or the end
of a replayed mapping or sequence (serde-saphyr `live_events.rs`, the replay branch of
`next_impl`), and the replay count is checked before each node is charged, so the node
budget stops a document after at most about 500,002 replayed events.
`aliases_of_empty_lists_stop_at_the_node_budget` shows it on the document with the most
replayed events per node. Comments are events but
not nodes, so a document of more than a million comment lines reaches the event budget.
Nested anchors record each event once per enclosing anchor, so 100 nested anchored lists
around 10,000 scalars reach the recorded-event budget with about 10,100 nodes. A merge key
replays every alias it merges, so merging many aliases into one mapping reaches the node
budget although the result is small.

An anchor can be aliased any number of times within these budgets: `yaml_parser_options`
turns off serde-saphyr's alias/anchor ratio heuristic (`enforce_alias_anchor_ratio`), which
rejects a document with at least 100 aliases and more than ten aliases per anchor. That check
(serde-saphyr's `check_post_scan_heuristics`, called from `BudgetEnforcer::finalize`) runs
after the document has been parsed and expanded, so it limits no parse work, and YAML
writers such as PyYAML's `safe_dump` emit one anchor for an object that many steps share. The
Python implementation's `document_string_to_object` parses YAML with PyYAML, which has none
of these budgets; its `_v1` decoders call this crate's `document_string_to_object`, so they
have all of them.

The error is `ModelError::DecodeValidation`, `"The document is not a valid YAML document
consisting of key-value pairs. <error>"` from `document_string_to_object` and the same
without `consisting of key-value pairs` from `document_string_to_value`, where `<error>`
is the parser's message with its location, for example `error: line 251 column 3: budget
breached: Nodes { nodes: 250001 }` followed by a source snippet.

The two formats stop at different depths, counting the top-level object as one level:

- YAML parses a document nested up to 128 containers deep. A deeper one fails with
  `... budget breached: Depth { depth: 129 } ...`. Parsing one at the limit takes up to
  about 3.25 MiB of stack in a debug build and up to 512 KiB in a release build, for
  nested mappings (measured on Linux aarch64); nested sequences take somewhat less.
- JSON parses a document nested up to 127 containers deep, the limit of `serde_json`'s own
  recursion check, which `MAX_DOCUMENT_DEPTH` does not set. A deeper one fails with
  `... recursion limit exceeded at line 1 column N`.

`test_parse.rs` pins both limits.

Booleans, nulls and non-finite floats in YAML resolve by the YAML 1.2 Core schema, with
strict booleans:

- `true`, `True`, `TRUE`, `false`, `False` and `FALSE` are booleans.
- `null`, `Null`, `NULL`, `~` and an empty value are null.
- Every Core spelling of a non-finite float (for example `.nan`, `.NaN`, `+.Inf`, `-.INF`)
  becomes a string in lowercase form (`.nan`, `.inf` or `-.inf`), so that field validation
  can report it.
- Any other spelling, such as `yes`, `on`, `tRUE` or `.nAn`, is a string.
- A `!!bool` or `!!float` tag on a value that isn't one of that type's Core spellings, such as
  `!!bool tRUE` or `!!float .NAn`, is a syntax error.

Integers don't strictly follow the Core schema: `1_000` and `0b101` are read as integers, and
`0755` as the float 755.0. Job parameter files and `--tasks` files in the CLI go through the
same parser, so they resolve scalars the same way.

Callers typically handle this pass themselves — the `decode_*` functions accept a
pre-parsed `serde_json::Value`.

### Pass 2: Version Dispatch

The `specificationVersion` field is read from the value tree and mapped to a
`TemplateSpecificationVersion` enum:

| String | Enum Variant |
|--------|-------------|
| `"jobtemplate-2023-09"` | `JobTemplate2023_09` |
| `"environment-2023-09"` | `Environment2023_09` |

Unrecognized versions produce `ModelError::UnsupportedSchema`.

`decode_template` auto-detects the template type from this field.

### Pass 3: Serde Deserialization

The value tree, a `serde_json::Value`, is deserialized into the appropriate struct with
`serde_path_to_error::deserialize`.
All template types use `#[serde(deny_unknown_fields)]`, so unexpected fields produce errors.
A failure is a `ModelError::DecodeValidation` naming where it is, with the path written as
model validation errors write it: `'jobtemplate-2023-09' failed checks: steps[1] -> script ->
actions -> onRun -> bogus: unknown field ...`. An unknown key's path ends at the key (`bogus: unknown field ...` for one at the top), and
a missing key of the document itself has no path (``failed checks: missing field `steps` ``).
A value that a custom deserializer below reads whole, such as a task parameter definition, is
located at that value, not inside it.

Custom deserializers handle:
- **`ExtensionName`** — Validates regex pattern during deserialization
- **`FormatString`** — Parses `{{...}}` interpolation syntax. It takes only a string: a
  format-string field such as the job `name`, an action's `command` and `args`, an
  environment variable value, or embedded-file `data` refuses a number or boolean
  (``name: invalid type: integer `5`, expected a string`` for `name: 5`), as Template Schemas §7.3 makes a
  format string a string. In YAML, a plain scalar is a number or a boolean when Pass 1
  resolves it as one, so `name: 1e3` and `name: 0o17` are refused, while `name: yes` is the
  string `yes`. A non-finite float reaches this pass as its lowercase text (Pass 1), so
  `name: .inf` is the string `.inf`. The Python implementation resolves plain scalars by
  the YAML 1.1 type rules, which differ from Pass 1 in many spellings, so an unquoted scalar
  that the two type differently gives opposite results in a format-string field. Python
  accepts, and openjd-rs refuses, a scalar that is a string in YAML 1.1 and a number for
  Pass 1, for example `1e3`, `1.5e3`, `0o17`, `08` and `+.5`. Python refuses, and openjd-rs
  accepts, a scalar that is a boolean, number or timestamp in YAML 1.1 and a string for
  Pass 1, for example `yes`, `off`, `.inf`, `1_000.5`, `1:30` and `2001-12-14`. These are
  examples, not the full set, which follows from the YAML 1.1 type definitions. A quoted
  value is a string in both, so quoting gives the same result in both
- **`numeric_format_string`** — The fields whose schema is a number or a numeric format
  string: an action `timeout` (§5, and a SimpleAction's in §8), `notifyPeriodInSeconds`
  (§5.3.2), and an amount requirement's `min` and `max` (§3.3.1) on the template types,
  and `timeout` and `notifyPeriodInSeconds` on the job types (a job amount holds a resolved
  `f64`). A string is the format string, and a number or boolean becomes its text as Rust
  renders it (`2.50` becomes `2.5`, `30.0` becomes `30`, `true` becomes `true`), so the
  field's numeric validation reports a value that is not a number with a located message
  (for example `steps[0] -> script -> actions -> onRun: timeout must be a positive
  integer.`)
- **`JobParameterDefinition`** — Case-insensitive `type` field matching, strips `type` before
  delegating to variant-specific deserialization
- **`TaskParameterDefinition`** — Uses serde's `#[serde(tag = "type")]`
- **`IntRange`/`StringRange`/`FloatRange`** — Distinguishes list vs expression string
- **`IntOrFormatString`/`FloatRangeItem`** — A list element that is a number or a
  format string (`IntRange::List`, `FloatRange::List`, and the CHUNK[INT] chunks counts)
- **`FlexInt`/`FlexFloat`** — Accepts multiple YAML value representations. `FlexInt` and
  `IntOrFormatString` read a number through one set of rules in `src/numeric.rs`, which refuse
  a number outside the 64-bit signed range (see
  [parameters.md](parameters.md#integers-are-64-bit))
- **`BoolValue`** — Accepts boolean, numeric, and string representations
- **`EnvironmentParameterDefinition`**, **`EnvironmentParameterValue`** (ENV_PARAMS) — see
  [template-types.md](template-types.md#environment-parameters-45-env_params)
- **`ExprField`** (ENV_PARAMS `enableIf`) — see
  [template-types.md](template-types.md#expression-fields-76)

### Pass 4: Extension Resolution

Each extension the template requests (via its `extensions` field) must be present in the
caller's `supported_extensions` list. If a requested extension is not supported, decoding
fails with `ModelError::DecodeValidation`. When `supported_extensions` is `None`, it
defaults to an empty set — no extensions are supported.

The resulting extension set is stored in a `ValidationContext`.

`ENV_PARAMS` (RFC 0010) is accepted here only when the caller sets
`CallerLimits::accept_unreleased_env_params` and `supported_extensions` lists it. Otherwise a
template that lists it fails here with "Unsupported extension names: ENV_PARAMS", as for an
unknown name (see [README.md](README.md#specification-version-coverage)).

An empty `extensions: []` list is rejected for both job and environment templates during
pass 4 with a `DecodeValidation` error. If a template does not use any extensions, the
`extensions` field should be omitted entirely.

### Passes 5–11: Validation

The deserialized template is passed through the multi-pass validation pipeline
(see [validation.md](validation.md)). Validation errors are accumulated and returned
as a single `ModelError::DecodeValidation` or `ModelError::ModelValidation`.

## Design Decisions

### serde_json::Value as Input Type

The decode functions accept `serde_json::Value` rather than `&str` because:

1. Callers may need to inspect the raw value tree before decoding (e.g., to read
   `specificationVersion` for routing)
2. The same value tree can be used for both JSON and YAML sources
3. It separates syntax parsing (pass 1) from semantic decoding (passes 2–9)

### Comparison with Python

The Python library uses `parse_model()` which calls `model_validate()` (Pydantic v2) for
combined deserialization + validation. The Rust crate separates these because serde
deserialization is stateless and can't accumulate multiple validation errors. The multi-pass
pipeline runs after deserialization to provide comprehensive error reporting.
