# Parameter Type System

The crate has two distinct parameter type systems: job parameters (user-provided inputs to a
template) and task parameters (values that vary per task within a step's parameter space).

## Job Parameter Types

### JobParameterType Enum

Maps to the `type` field in `parameterDefinitions` (§2). Variants use PascalCase (Rust
convention) with `as_spec_str()` returning the wire-format name:

| Variant | Spec Name | Extension | ExprType |
|---------|-----------|-----------|----------|
| `String` | `STRING` | Base | `string` |
| `Int` | `INT` | Base | `int` |
| `Float` | `FLOAT` | Base | `float` |
| `Path` | `PATH` | Base | `path` |
| `Bool` | `BOOL` | EXPR | `bool` |
| `RangeExpr` | `RANGE_EXPR` | EXPR | `range_expr` |
| `ListString` | `LIST[STRING]` | EXPR | `list[string]` |
| `ListInt` | `LIST[INT]` | EXPR | `list[int]` |
| `ListFloat` | `LIST[FLOAT]` | EXPR | `list[float]` |
| `ListPath` | `LIST[PATH]` | EXPR | `list[path]` |
| `ListBool` | `LIST[BOOL]` | EXPR | `list[bool]` |
| `ListListInt` | `LIST[LIST[INT]]` | EXPR | `list[list[int]]` |

Methods:
- `from_spec_str(s) -> Option<Self>` — Case-insensitive parse from spec string
- `as_spec_str() -> &str` — Canonical spec string
- `expr_type() -> ExprType` — Corresponding expression type for symbol table

### JobParameterDefinition

Discriminated union deserialized from the `type` field with a custom `Deserialize` impl
that performs case-insensitive type matching and strips the `type` field before delegating
to variant-specific deserialization. Variant names use SCREAMING_SNAKE_CASE to match the
serde tag values (e.g., `STRING`, `INT`, `LIST_STRING`).

Base type variants (§2.1–2.4):

| Variant | Key Constraints |
|---------|----------------|
| `STRING` | `allowedValues`, `minLength`, `maxLength`, `userInterface` (LINE_EDIT, MULTILINE_EDIT, DROPDOWN_LIST, CHECK_BOX, HIDDEN) |
| `INT` | `allowedValues` (NullableVec<FlexInt>), `minValue`, `maxValue`, `userInterface` (SPIN_BOX, DROPDOWN_LIST, HIDDEN) |
| `FLOAT` | `allowedValues` (NullableVec<FlexFloat>), `minValue`, `maxValue`, `userInterface` (SPIN_BOX with decimals, DROPDOWN_LIST, HIDDEN) |
| `PATH` | `allowedValues`, `minLength`, `maxLength`, `objectType` (FILE/DIRECTORY), `dataFlow` (NONE/IN/OUT/INOUT), `userInterface` (CHOOSE_INPUT_FILE, CHOOSE_OUTPUT_FILE, CHOOSE_DIRECTORY, DROPDOWN_LIST, HIDDEN) with `fileFilters` |

EXPR extension variants (§2.9–2.16):

| Variant | Key Constraints |
|---------|----------------|
| `BOOL` | `default` (BoolValue) |
| `RANGE_EXPR` | `default`, `minLength`, `maxLength` |
| `LIST_STRING` | `default`, `minLength`, `maxLength`, `item` constraints |
| `LIST_PATH` | `default`, `objectType`, `dataFlow`, `minLength`, `maxLength`, `item` constraints |
| `LIST_INT` | `default`, `minLength`, `maxLength`, `item` constraints (allowedValues, min/maxValue) |
| `LIST_FLOAT` | `default`, `minLength`, `maxLength`, `item` constraints |
| `LIST_BOOL` | `default`, `minLength`, `maxLength` |
| `LIST_LIST_INT` | `default`, `minLength`, `maxLength`, nested `item` constraints |

Common methods on all variants:
- `name() -> &str`
- `job_param_type() -> JobParameterType`
- `default_value() -> Option<String>` — Returns the default as text job creation parses: the value
  for a scalar, JSON for a list. A `LIST[FLOAT]` item written as a numeric string is a JSON string
  holding the text it renders as (`[1.5,"2.50"]`), so a reader of the JSON must accept a number or
  a string for each item
- `check_constraints(&ExprValue) -> Result<(), String>` — Runtime value validation
- `validate_definition(&EffectiveLimits) -> Result<(), Vec<String>>` — Template-level checks of the definition (accumulates errors)

A FLOAT default given as a string keeps its spelling in `default_value`, without the white space
around it and without the notation §7.5 rule 1 drops, a leading `+` and redundant leading zeros
(Template Schemas §7.5).
One given as a YAML or JSON number is written by `openjd_expr::value::format_float`, CPython's
`repr` (Expression Language §1.3.4), so `default: 2` is `"2.0"` and `default: 1e20` is `"1e+20"`.
A `LIST[FLOAT]` default is JSON, and job creation reads a number item back as the same `f64`
(serde_json's `float_roundtrip` feature), so it too is written as `repr` writes it. This applies
with or without the EXPR extension. **Divergence from openjd-model-for-python:** the pure-Python
model reads a FLOAT number default as a `Decimal` and writes it with `Decimal`'s `str`
(`default: 2` is `2`, `default: 1.0e+20` is `1E+20`, `default: 0.00001` is `0.00001`).

### Constraint Checking vs Definition Validation

> **Length measurement:** All string length checks (minLength, maxLength, allowedValues
> length validation) use **Unicode scalar value count** (Rust's `.chars().count()`), not
> byte length. For example, the string "aéb" has length 3 (three characters), not 4
> (its UTF-8 byte length). This applies to both `check_constraints` (runtime) and
> `validate_definition` (template-time) checks for STRING and PATH parameters.
>
> **RANGE_EXPR lengths:** `check_constraints` checks a RANGE_EXPR string against `minLength`
> and `maxLength` as written, and a `range_expr` value, which has no other spelling, in
> canonical form. Template validation and job creation check a RANGE_EXPR's lengths only
> under the §2.10 rule for a document that lists `ENV_PARAMS`: the value as written and its
> canonical form must both satisfy them, for the `default` of a Job Parameter declared in such
> a document (template validation), and in `preprocess_job_parameters` against the merged
> lengths of the definitions whose document lists `ENV_PARAMS`, since each merged definition
> keeps its own document's rule. Every Environment parameter value that template validation
> checks is checked both ways too (§4.5 item 4). In a document that does not list `ENV_PARAMS`,
> they check no RANGE_EXPR length: `validate_definition` does not check the
> `default`, so an EXPR-only template accepts `default: "1,2,3"` with `maxLength: 3`.
> `preprocess_job_parameters` reads a value submitted as a number as written in the string it
> is parsed from, so `5` is checked as `'5'`. One crate-private function applies the rule for
> a definition and for a merged definition. The messages name the spelling checked:
> "Parameter 'R': value '1,2,3' length 5 exceeds maximum 3", or "... canonical form '1,3'
> length 3 is less than minimum 4", with " (default)" after a `default`'s. openjd-model-for-python's
> RANGE_EXPR definition does not read `minLength` or `maxLength`, so it accepts a `default`
> or a value of any length; openjd-rs follows Template Schemas §2.10 with `ENV_PARAMS`.

These are two distinct operations:

- **`check_constraints`** checks a value against the definition's own constraints: value within
  min/max range, value in allowedValues, string length within bounds. Job creation applies the
  same checks to user-provided values through the merged definition
  (`MergedParameterDefinition::check_constraints`, called by `preprocess_job_parameters` and
  `create_job`).

- **`validate_definition`** runs during template validation (pass 6). For every type it checks
  that the default satisfies the definition's constraints and that the UI control is compatible
  with the other fields. For STRING, PATH, INT and FLOAT it also checks that the constraints are
  consistent: min ≤ max, minLength ≤ maxLength, and allowedValues non-empty. STRING, PATH and
  FLOAT also check each allowed value against those bounds; INT does not.
  For BOOL, RANGE_EXPR and the LIST types it does not check that consistency, so a RANGE_EXPR
  with `minLength: 5`, `maxLength: 3` and no `default` passes template validation.

## Task Parameter Types

### TaskParameterType Enum

Variants use PascalCase (Rust convention):

| Variant | Spec Name | Extension |
|---------|-----------|----------|
| `Int` | `INT` | Base |
| `Float` | `FLOAT` | Base |
| `String` | `STRING` | Base |
| `Path` | `PATH` | Base |
| `ChunkInt` | `CHUNK[INT]` | TASK_CHUNKING |

## Parameter Values

### ExprValue as Universal Runtime Type

Rather than using strings as the universal value type, the crate
uses `ExprValue` from `openjd-expr`. This avoids string round-tripping and preserves type
information throughout the pipeline.

```rust
pub struct JobParameterValue {
    pub param_type: JobParameterType,
    pub value: ExprValue,
}

pub struct TaskParameterValue {
    pub param_type: TaskParameterType,
    pub value: ExprValue,
}
```

### Type Aliases

```rust
pub type JobParameterInputValues = HashMap<String, ExprValue>;   // Raw user input
pub type JobParameterValues = HashMap<String, JobParameterValue>; // Processed/typed
pub type TaskParameterSet = HashMap<String, TaskParameterValue>;  // Single task's params
pub type Extensions = HashSet<KnownExtension>;                    // Enabled extensions
```

## PATH Parameter Handling

PATH parameters have special handling throughout the pipeline:

1. **Stored form and RawParam**: PATH values are stored as `ExprValue::String`, and `RawParam.X`
   holds that string: the value after relative path resolution (item 3), with no path mapping
   applied. Absolute values and URIs are kept as written.

2. **Session/task scope**: In the session and task template contexts, `Param.X` for PATH
   types becomes `ExprValue::Path` (which carries the host path format) after the session
   applies path mapping rules. The `apply_path_mapping` expression function also produces
   `ExprValue::Path`.

3. **Relative path resolution** (Template Schemas §2.2): User-provided relative paths are joined
   to `current_working_dir`; default relative paths are joined to `job_template_dir`, and an
   absolute default or one that resolves outside `job_template_dir` is an error (unless
   `allow_template_dir_walk_up`). Joined paths are lexically normalized. URI paths (`s3://`,
   `https://`) are never joined, and are preserved as-is when the EXPR extension is enabled and
   `allow_uri_path_values` is set. Length and `allowedValues` constraints are checked against a
   default as written at template validation, and against the joined value at job creation. See
   [job-creation.md](job-creation.md) for details.

4. **LIST[PATH]**: Each element is resolved as in item 3 (§2.12). `RawParam.X` for `LIST[PATH]`
   is `list(STRING)` holding the resolved elements, not `list(PATH)`.

5. **Defaults at template validation with `ENV_PARAMS`** (§2.2, §2.12): in a document that lists
   `ENV_PARAMS`, template validation applies item 3's default rules to a literal PATH `default`
   and to each LIST[PATH] `default` element, with both POSIX and Windows paths, through the same
   resolver. The Job Template's directory is not known then, so the resolver is given stand-ins:
   `/a` and `/b` for POSIX, `C:\a` and `C:\b` for Windows, each one component below its root.
   Two per format catch a default that walks up and back into a directory of the stand-in's
   name (`../a/x`). The check does not depend on `allow_template_dir_walk_up`, which keeps its
   effect for documents without `ENV_PARAMS`; a validated `ENV_PARAMS` document has no default
   the option would accept and the rules reject, so for it the option decides only whether a
   relative `job_template_dir` is accepted. The message is job creation's, followed by
   `With the ENV_PARAMS extension, a default must follow these rules with both POSIX and Windows
   paths, and this one breaks them with <POSIX|Windows> paths.`, naming POSIX when the default
   breaks the rules with both.

## Value Coercion

`preprocess_job_parameters` coerces input values to target types. The coercion rules handle
two input modes:

- **CLI input** (string values): Parsed via `coerce_from_str` — handles numeric parsing,
  boolean aliases (`yes`/`no`/`on`/`off`/`1`/`0`), JSON list parsing for list types. An INT or
  FLOAT value is an `<intstring>` or `<floatstring>`, so white space around the number is
  ignored (Template Schemas §7.5): `" 7 "` is `7`, and a FLOAT keeps its text without the white
  space. White space is the Unicode `White_Space` property (what `str::trim` removes). Errors
  quote the value as given (`Value ' 7 x' is not a valid integer or integer string.`). A
  template's own numeric strings (`default`, `minValue`, `maxValue`, `allowedValues`, and a list
  parameter's `default` items and `item` constraints, Template Schemas §2.13, §2.14, §2.16) are
  trimmed the same way when they are decoded (`FlexInt`, `FlexFloat`). A FLOAT default, and a
  `LIST[FLOAT]` default item, written as a string keeps its spelling without the white space and
  without the notation that is redundant to its value, a leading `+` and redundant leading zeros
  (§7.5 rule 1, `numeric::floatstring_text`, the rule a FLOAT range element follows):
  `default: [1.50, " +02.50"]` is `[1.5, 2.50]` (`default_value` writes the string item back as
  a JSON string). A value submitted for a FLOAT parameter keeps its original form where it is
  used as a value (Expression Language §1.3.4): `" +03.10 "` is `+03.10` in `{{ Param.F }}`.
  Once it is an element of a FLOAT task parameter range, through a format string element
  (`['{{ Param.F }}']`) or a whole-field range expression (`{{ Param.LF }}`), it is rendered as
  a range element's `<floatstring>` is, so it renders `3.10` there. **Divergence from
  openjd-model-for-python:** Python writes a FLOAT default given as a string in its `Decimal`
  form, which drops the `+` and redundant zeros but also rewrites the notation the value was
  written in: `'.5'` is `0.5`, `'5.'` is `5`, `'1e-07'` is `1E-7`, `'00e5'` is `0E+5` and
  `'+1E+02'` is `1E+2`. This crate keeps that notation (`.5`, `5.`, `1e-07`, `0e5`, `1E+02`), as
  §7.5 rule 2 asks. Python also keeps a leading `+` on a FLOAT range element (`'+4.25'` renders
  `+4.25`), which this crate drops, as openjd-specifications#180's §7.5 rule 1 asks.

  The string the public `JobIntParameterDefinition::check_constraints` and
  `JobFloatParameterDefinition::check_constraints` parse is trimmed too (job creation itself
  checks the merged definition, which receives the coerced value). A string element of a `LIST[INT]`,
  `LIST[FLOAT]` or `LIST[LIST[INT]]` value goes through the same coercion, so
  `["1", " 2 "]` is `[1, 2]`. **Divergence from openjd-model-for-python:** Python requires
  the elements of a list value, the items of a list parameter's `default`, and the `item`
  constraints of a `LIST[INT]` or `LIST[LIST[INT]]`, to be numbers, and rejects a string
  (`list items must be integers, got str`). It accepts numeric strings in `LIST[FLOAT]` item
  constraints, which it reads as `Decimal`.

- **Library input** (typed ExprValue): Validated via `coerce_to_job_parameter_type` — checks type
  compatibility, performs numeric widening (int → float), validates list element types. A native
  list under `LIST[INT]`, `LIST[FLOAT]` or `LIST[LIST[INT]]` is coerced element by element through
  the same rule as the JSON text form (`coerce_list_elements`), so `[" 1", "2 "]` as a list of
  strings is `[1, 2]`, exactly as the text `'[" 1", "2 "]'` is, and a FLOAT string keeps its
  spelling. A list of lists is always rebuilt this way, so it comes out as `list[list[int]]` even
  when empty. The other list types still need their exact list variant: a `ListPath` value is
  refused for `LIST[STRING]` and `LIST[PATH]` by design. **Known gaps:** a native `LIST[BOOL]`
  value is not coerced element by element, so a native list of `"true"` strings is refused while
  the text `'["true"]'` is accepted. A native path element under an INT or FLOAT element type
  (`LIST[INT]`, `LIST[FLOAT]`, or an inner list of `LIST[LIST[INT]]`) is refused
  (`item[0]: Cannot coerce path to INT`), while the same text in JSON is a number. A JSON number
  is read as an `f64`, so `'[1.50]'` is `[1.5]` while a native float keeps `1.50`; the values are
  equal, but an error quotes each form's text (`'1.50'` against `'1.5'`). A JSON number under an
  INT element type is read by `numeric::json_number_as_i64` (see
  [Integers are 64-bit](#integers-are-64-bit)), so `'[-9223372036854775808.0]'` is refused while a
  native `Float` of -2^63 is read as `i64::MIN`. An element error names the element in either form
  (`item[1]: Value '1 000' is not a valid integer or integer string.`, or `item[1][0]: ...` in a
  `LIST[LIST[INT]]`).

### Integers are 64-bit

Every integer a template writes in an `<integer>` or `<intstring>` field is stored as an `i64`:
an INT parameter's `default`, `minValue`, `maxValue`, `allowedValues` and `userInterface`
`singleStepDelta`, the same fields of a `LIST[INT]` or `LIST[LIST[INT]]` default and `item`
constraints, the elements of an `<IntRangeList>`, and the `CHUNK[INT]` chunk counts. A number
outside `[-2^63, 2^63)` is a decode error in every one of them, whichever form it is written in:
a YAML integer (`9223372036854775808`), a YAML float with no fractional part (`1.0e19`), or a
numeric string (`'9223372036854775808'`). It is never rounded or saturated to another number.

The rules live in `src/numeric.rs`:

- `parse_intstring` reads an `<intstring>` through openjd-expr's `string` to `int` conversion
  (`ExprValue::from_str_coerce`, the conversion a value submitted for an INT parameter goes
  through), and says whether a refused string was an integer out of range or not an integer.
  Template decode (`FlexInt`, `IntOrFormatString`), a resolved format string in an
  `<IntRangeList>` or a chunk count, the static check of a resolved numeric field
  (`validate_v2023_09/format_strings.rs`) and an action's literal `timeout` and
  `notifyPeriodInSeconds` all read through it, each with its own located message.
- `json_number_as_i64` reads a number, and `float_as_exact_i64` an integral float, through
  openjd-expr's `float` to `int` conversion (2026-02 Expression Language §1.2.3). A number in a
  submitted `LIST[INT]` or `LIST[LIST[INT]]` value given as JSON text goes through
  `json_number_as_i64` (`coerce_json_to_job_parameter_type`), so `[-9223372036854775809]` is
  refused (`Value '-9.223372036854776e+18' is not a valid integer or integer string.`, naming the
  `f64` serde_json reads) rather than read as `-2^63`. A native float submitted for an INT
  parameter goes through `float_as_exact_i64` in `coerce_to_job_parameter_type`.

Decode messages: `Cannot convert '9223372036854775808' to int: number too large to fit in target
type` for a string, which is openjd-expr's and openjd-model-for-python's message, and the same
without quotes for a number. The YAML parser (serde-saphyr) reads an integer above `u64::MAX` or
below `i64::MIN` as the nearest `f64`, so such a number is named as that `f64`
(`Cannot convert 1e+20 to int: ...`). An integer just below `i64::MIN` rounds to exactly `-2^63`,
which cannot be told apart from it, so an `f64` of `-2^63` is refused with a message that says to
write `-9223372036854775808` as an integer; the integer itself is read as an `i64` and accepted.
A JSON template is read by serde_json, which does the same. A YAML hexadecimal, octal or binary
integer wider than 64 bits reaches this crate as a string and is refused as
`Cannot parse '0x...' as integer`, since an `<intstring>` is base 10.

The 64-bit range is the Expression Language's `int` (2026-02 §1.2.1). Template Schemas 2023-09
§2.3 states no bound for INT, and this crate cannot hold a wider value with the EXPR extension or
without it, so it refuses one rather than storing a different number.

**Divergence from openjd-model-for-python:** Python accepts any integer when it validates the
template, and refuses one outside the 64-bit range when it creates the job, with the string
message above. It refuses an integral float such as `4.0` for an INT field, which this crate
accepts.

## Validation Context and Extension Effects

### ValidationContext

```rust
pub struct ValidationContext {
    pub revision: SpecificationRevision,
    pub extensions: Extensions,
}
```

Constructed during template decoding from the intersection of template-requested extensions
and caller-supported extensions.

### EffectiveLimits

Numeric limits derived from context. FEATURE_BUNDLE_1 raises many limits:

| Limit | Base | With FEATURE_BUNDLE_1 |
|-------|------|----------------------|
| `max_identifier_len` | 64 | 512 |
| `max_job_name_len` | 128 | 512 |
| `max_step_name_len` | 64 | 512 |
| `max_env_name_len` | 64 | 512 |
| `max_param_count` | 50 | 200 |
| `max_filename_len` | 64 | 256 |
| `max_task_param_range_len` | 1024 | 1024 |
| `max_task_param_string_len` | 1024 | 1024 |
| `max_job_param_string_len` | 1024 | 1024 |

`max_task_param_range_len` applies to the **list** forms of a task parameter
range only — `<IntRangeList>` (§3.4.1.1), `<FloatRangeList>` (§3.4.1.2) and
`<StringRangeList>` (§3.4.1.3). §3.4.1.1.1 `<IntRangeExpr>` states no element
cap, so an expression's expansion is unbounded here; a host that needs to bound
fan-out uses `CallerLimits::max_task_count`.

There is no baseline limit on an action `command`: Template Schemas §5.1
`<CommandString>` imposes no maximum length. A host can bound the final resolved
`command` and each `args` entry with the opt-in
`CallerLimits::max_resolved_arg_len`; for a literal command, that directly caps
its length during template validation.

### EffectiveRules

Structural rules derived from context:

```rust
pub struct EffectiveRules {
    pub allowed_job_param_types: HashSet<JobParameterType>,
    pub allowed_task_param_types: HashSet<TaskParameterType>,
    pub allow_fmtstring_in_numeric_fields: bool,
}
```

The EXPR extension adds `Bool`, `RangeExpr`, and `List*` types to `allowed_job_param_types`.
The TASK_CHUNKING extension adds `ChunkInt` to `allowed_task_param_types`.
FEATURE_BUNDLE_1 sets `allow_fmtstring_in_numeric_fields` to `true`.
