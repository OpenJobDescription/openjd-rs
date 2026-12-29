# Job Creation Pipeline

The `create_job` module transforms parsed templates into instantiated jobs. This is the core
workflow: templates + user-provided parameter values → a `job::Job` ready for session execution.

## Public API

### merge_job_parameter_definitions

```rust
pub fn merge_job_parameter_definitions(
    job_template: &JobTemplate,
    attached: &[AttachedEnvironmentTemplate<'_>],
) -> Result<Vec<MergedParameterDefinition>, ModelError>
```

Merges parameter definitions from the attached Environment Templates (processed in order) then
the job template (last), per §1.2.1. `attached` is what `create_job` takes, so each document is
named as job creation names it: `JobTemplate`, or the attachment's label or
`EnvironmentTemplate[i]`. Before anything else it checks the labels with job creation's rule
(**Labels** under [Attached Environment Templates](#attached-environment-templates)), so a label
that cannot name its document is the same `DecodeValidation` error here.

Environment templates and job templates share the same parameter namespace. This allows an
environment template to accept a parameter that defines, for example, which software
installation to provide, while the job template defines that parameter's default value for
the software the job needs. The merge rules accommodate this and similar use cases where
multiple templates collaborate on the same parameters.

Returns a list of `MergedParameterDefinition` entries, each containing the merged definition
and, in `source`, the name of the document that last defined it.

**Merge rules:**
- All definitions of the same parameter must have the same type
- `allowedValues`: intersection (must be non-empty after intersection)
- `minLength`/`minValue`: takes the maximum (most restrictive)
- `maxLength`/`maxValue`: takes the minimum (most restrictive)
- PATH-specific: `objectType` and `dataFlow` must be identical across definitions
- Default value: last template to define one wins
- RANGE_EXPR `minLength`/`maxLength`: each definition's lengths keep the rule of the document that
  contains it (Template Schemas §1.2.1 and §2.10). Only the definitions whose document lists
  `ENV_PARAMS` constrain the value, both as written and in canonical form; a definition in any other
  document constrains no length. The merge keeps a second pair of bounds,
  merged from the `ENV_PARAMS` definitions only, for these checks, and the pair merged from every
  definition for the satisfiability check. With an EXPR-only Job Template declaring `minLength: 4`
  and an `ENV_PARAMS` Environment Template supplying the `default` `1-3:2`, the default is accepted;
  with the extensions swapped, it is rejected for its canonical form `1,3`.

Conflicts produce `ModelError::Compatibility` naming the two documents, as job creation does:
"Parameter 'N' has conflicting types: 'STRING' in EnvironmentTemplate[0] and 'INT' in
JobTemplate", with a label in place of `EnvironmentTemplate[0]` when the attachment has one; the
`objectType` and `dataFlow` conflicts take the same form.

### preprocess_job_parameters

```rust
pub fn preprocess_job_parameters(
    job_template: &JobTemplate,
    input_values: &JobParameterInputValues,
    attached: &[AttachedEnvironmentTemplate<'_>],
    path_options: &PathParameterOptions<'_>,
) -> Result<JobParameterValues, ModelError>
```

Validates and coerces user-provided parameter values against merged definitions. `attached` is
what `create_job` takes for the same submission. Its labels are checked first, before the
template directory, with job creation's rule and error, and a conflict between definitions names
each document as [merge_job_parameter_definitions](#merge_job_parameter_definitions) does.

`PathParameterOptions` consolidates path-related options:

```rust
pub struct PathParameterOptions<'a> {
    pub job_template_dir: &'a Path,
    pub current_working_dir: &'a Path,
    pub allow_template_dir_walk_up: bool,
    pub path_format: PathFormat,
    pub allow_uri_path_values: bool,
}
```

**Pipeline:**
1. Merge parameter definitions from all templates
2. Check for extra (undefined) parameters in input
3. Fill defaults for missing parameters
4. Coerce values to target types
5. Validate PATH parameters (relative path resolution, URI handling)
6. Check constraints (allowedValues, min/max, length bounds)
7. Validate merged constraints across multiple definitions
8. Error on still-missing required parameters

**PATH handling** (Template Schemas §2.2; §2.12 applies the same rules to each `LIST[PATH]` element):
- User-provided relative paths joined to `current_working_dir` and lexically normalized (`.` removed,
  `..` applied, no symlink resolution). Absolute user-provided paths are kept as written, and a
  user-provided path may walk up out of `current_working_dir`.
- Default relative paths joined to `job_template_dir` and lexically normalized. An absolute default is
  an error.
- URI paths (`s3://`, `https://`) preserved as-is when EXPR extension is enabled and
  `allow_uri_path_values` is set; rejected otherwise. URIs are never joined.
- `allow_template_dir_walk_up` controls whether paths can traverse above `job_template_dir`. When `false`, a default is rejected unless its normalized form is `job_template_dir` itself or a descendant. Containment is checked per path component, not by raw string prefix. When `true`, absolute and escaping defaults are accepted.
- `LIST[PATH]` errors name the element in the same `item[i]` form `check_constraints` uses
  (`The default value of LIST[PATH] parameter P at item[1] is an absolute path. ...`), and every bad
  element is reported, not just the first.
- Lexical normalization follows the path format: under `PathFormat::Windows` both `/` and `\` separate
  components; under POSIX only `/` does, and a backslash is an ordinary filename character.
  As in `posixpath.normpath` and `ntpath.normpath`, a `..` at the root of a rooted path is dropped,
  while a relative result keeps each `..` that has no earlier component to cancel, and a relative
  result with no components is `.`. A Windows drive-relative result (`C:x`) keeps its drive and is
  otherwise relative, so `C:a\..` gives `C:` and `C:a\..\..\x` gives `C:..\x`. For example, with a
  `current_working_dir` of `.`, the submitted values `.`, `sub/..`, `../x`, and `a/../../x` give `.`,
  `.`, `../x`, and `../x`. An empty `current_working_dir` leaves a relative submitted value as
  written.
- `allowedValues`, `minLength`, and `maxLength` (and `item.*` for `LIST[PATH]`) are checked at two
  stages (Template Schemas §2.2, §2.12). Template validation checks a default as written. Job
  creation checks the joined value, for submitted values and defaults alike, because the join is done
  by the submitting client and the job may be created elsewhere from the joined values. A relative
  default therefore passes both only if `allowedValues` contains both the default as written and its
  joined path. `preprocess_job_parameters` checks every merged parameter, including those contributed
  only by environment templates; `create_job` re-checks every parameter of the Job Template and the
  attached Environment Templates, merged (with none attached, the Job Template's own).

**Value coercion:**
- `coerce_from_str` — Parses string input (CLI): numeric parsing that ignores white space
  around the number (Template Schemas §7.5; see [parameters.md](parameters.md#value-coercion)),
  boolean aliases (`yes`/`no`/`on`/`off`/`1`/`0`), JSON list parsing for list types
- `coerce_to_job_parameter_type` — Validates typed input (library): type compatibility, numeric
  widening (int → float), and for `LIST[INT]`, `LIST[FLOAT]` and `LIST[LIST[INT]]` element-by-element
  coercion through the same rule as JSON text (see [parameters.md](parameters.md#value-coercion))

**Round trip:** a value `preprocess_job_parameters` returns should be a value it accepts as input.
Both its input and output types are public, so a caller can hand its output straight back to it.
`create_job` re-runs `check_constraints` over each value it is given, against the definitions of the Job Template and of the attached Environment
Templates, merged (§1.2.1), before anything but the attachments' labels, the context and a conflict
between the definitions, which holds for every caller. A RANGE_EXPR
value reaches it as a `range_expr`, whose spelling as
submitted is gone, so the re-check tests only its canonical form, and only against the lengths of a
template that lists `ENV_PARAMS`; `preprocess_job_parameters` has already checked the value as
written and in canonical form against the same lengths. For a RANGE_EXPR Job Parameter in a template
that does not list `ENV_PARAMS`, neither pass enforces length bounds.

For `PATH` this holds because both passes check constraints against the same resolved value: the
first pass joins a relative default and checks the joined path, and the second pass receives that
absolute path as a submitted value, leaves it as written, and checks it again. Earlier, the first pass
skipped the check for defaults, so a relative default under a `maxLength` passed the first pass and
failed the second.

For lists it holds by construction, because **a job parameter stores a path as a string.** A path is
context-sensitive: the same value does not denote the same file on a Windows submitter and a Linux
worker, and job parameters are settled before there is a host to ask. OpenJD keeps paths POSIX until
template evaluation on the host -- every `with_path_format` call in this crate passes
`PathFormat::Posix`, and `openjd-sessions` passes `PathFormat::host()` -- and stores `PATH` and
`LIST[PATH]` parameter values as strings. `build_symbol_table` does not bind `Param.*` for those two
types at all, for the same reason.

So a `LIST[PATH]` value is an `ExprValue::ListString` at every length, and `ExprValue::ListPath`, which
carries a `PathFormat`, is not a shape a stored parameter value has. It is refused as input at any
length. An empty list is where that could drift, having no elements to infer a variant from:
`coerce_json_to_job_parameter_type` types it from a hint, and the hint must name `STRING`, the variant
the coerced elements produce, rather than the declared `PATH`. Passing `PATH` gave the empty case a
`ListPath` that `openjd-sessions::build_symbol_table` then dropped, leaving `Param.<name>` unbound at
session scope (issue #387). That was issue #389.

### build_symbol_table

```rust
pub fn build_symbol_table(
    params: &JobParameterValues,
) -> Result<SymbolTable, ModelError>
```

Builds a `SymbolTable` with `Param.*` and `RawParam.*` entries from processed parameter
values. Returns `Result` because symbol table insertion can fail.

PATH types are stored as `Unresolved(PATH)` since the source path format may differ
from the host path format — the value must be preserved exactly as a string until path
mapping is applied at session time. `RawParam.*` for PATH types is forced to STRING.

### create_job

```rust
pub fn create_job(
    job_template: &JobTemplate,
    attached: &[AttachedEnvironmentTemplate<'_>],
    job_parameter_values: &JobParameterValues,
    ctx: &ValidationContext,
) -> Result<job::Job, ModelError>
```

Full template instantiation pipeline. It runs every stage below, including [the §7.4.1
steps](#environments-and-their-values-env_params), and returns the Job
([The result](#the-result)). `attached` lists the Environment Templates a scheduler attaches to
the submission, in its order; `&[]` creates a Job from the Job Template alone. Everything below
holds with or without attachments, and [Attached Environment
Templates](#attached-environment-templates) gives what they change. Environment templates should
already be merged into `job_parameter_values` via `preprocess_job_parameters` before calling this
function. `ctx` carries the model profile and the `CallerLimits` that apply to this job
instance (it has no path policy: every TEMPLATE-scope field evaluates with POSIX semantics,
Expression Language §1.2.1). Its revision must match the template's and its extensions must cover every extension the
template declares — enforced with a `Compatibility` error, since a
context enabling fewer extensions would make every downstream
evaluation ambiguous (template defect vs context artifact). Enabling
more extensions is allowed, as is layering caller policy on top (e.g.
stricter queue-level limits via `with_caller_limits`).

Every expression evaluation this stage performs — the job name, host
requirement values, parameter-space ranges, `let` bindings, and the
carried-forward checks below — runs under the caller's evaluation budgets
(`CallerLimits::max_eval_memory_bytes` / `max_eval_operations`,
defaults: the Expression Language spec's 100 MB / 10 M), the same
budgets template validation and the session runtime apply.

Before any Step, job creation checks the context and the Job Parameter values, resolves the
Job name, builds the symbol tables, and runs the carried-forward checks of the Environments of the
Job. Then
each Step in turn is instantiated, its Environments and their values are decided by §7.4.1
steps 2–7 (see [Environments and their values](#environments-and-their-values-env_params)),
and it is finished, which drops its template scope before the next Step's is built. Once every
Step is decided, step 8 gives each Step its combined host requirements ([Step 8: combined host
requirements](#step-8-combined-host-requirements)).

1. Build symbol table from parameter values
2. Resolve template-scope fields:
   - Job name (evaluate FormatString). The resolved name is checked against §1.1.1:
     length vs `max_job_name_len`, non-empty, and no Cc control characters. Decode
     already rejects an empty literal name, control characters in the name's literal
     text (verbatim in every resolution), and a fully static name resolving to an
     empty or control-character-bearing value — what remains only knowable here is
     an emptiness or control character *introduced by an interpolated value*.
   - Step names
   - Host requirement names. Each amount and attribute `name` is `@fmtstring`
     (§3.3.1 / §3.3.2) and resolves with target type `string`
     (`resolve_capability_name`). The resolved name is checked against
     §3.3.1.1 / §3.3.2.1 — at most 100 characters, the capability name pattern,
     and the reserved scopes — through `helpers::check_capability_name`, the check
     decode applies to a literal name and pass 8 to a fully static one, so the
     wording matches. The resolved names are then checked for uniqueness within
     `amounts` and within `attributes`, case-insensitively
     (`check_resolved_names_unique`, §3.3), and the resolved name is what the
     standard-capability value checks below and the job use. Decode can only
     check a name it knows — a literal, or one that is fully static — so a name
     depending on a job parameter is first checked here.
   - Host requirement values (amounts min/max, attribute values). Resolved amount bounds
     must be finite `f64` values; non-numeric, NaN, and infinite results are rejected.
     White space around the number is ignored (Template Schemas §7.5), in a whole-field
     expression's `float?` coercion and in a multi-segment string alike.
     Resolved `attributes[].anyOf` / `.allOf` elements are re-checked against
     `<AttributeCapabilityValue>` (§3.3.2.2) via
     `capabilities::validate_attribute_capability_value`, because decode skips that check
     when the element is a format string. Errors are reported at
     `steps[i] -> hostRequirements -> attributes[j] -> anyOf[k]` for the list form (with an
     Environment Template attached, `JobTemplate -> steps[i] -> ...`), so they
     read like the decode-time error for a literal value (the expression form is below). Only the first failing `anyOf`/`allOf` group on
     the first failing attribute is reported; decode accumulates every violation instead.
     The amount bound constraints (`min` non-negative, `max` positive, `min <= max`) are
     re-applied on the resolved value by `check_resolved_amount_bounds`, and the
     `chunks.defaultTaskCount` / `targetRuntimeSeconds` minimums are re-applied by
     `resolve_parameter_space` — see [validation.md](validation.md). Chunks fields
     resolve single whole-field expressions with the target type Expression Language
     §1.3.2 derives from the schema: `int` for the required `defaultTaskCount`
     (so `{{ 4.0 }}` coerces to 4) and `int?` for the optional
     `targetRuntimeSeconds` (a whole-field `null` means the field is omitted);
     multi-segment strings concatenate and parse with surrounding whitespace
     tolerated. Both forms ignore the same white space, since string-to-`int`
     coercion trims it too (see `specs/expr/values.md` § from_str_coerce).
   - Parameter space ranges (evaluate range expressions, resolve FormatString ranges).
     A format string element of a range list resolves through one helper
     (`resolve_list_item`) for every task parameter type, with the target from
     `TaskParameterType::range_list_item_target`. Template validation types the
     element with the same target (for STRING and PATH through
     `string_list_item_target`, which that function returns for them).

     STRING and PATH elements are always list items (Expression Language §1.3.2),
     with the target `string? | list[string]`. INT, CHUNK[INT] and FLOAT elements are
     list items when the template enables EXPR, with `int? | list[int]` and
     `float? | int | list[float]`. Whether EXPR is enabled is read from the template,
     as template validation reads it, not from the `create_job` context, which may
     enable extensions the template does not declare. A whole-field list-item expression drops the
     element when it is `null`, and flattens a list inline, one range element per
     member, mixable with literal elements. A range with no elements after resolution
     is rejected (`Task parameter '<name>' range has no elements after resolution`).
     Decode checks the ≥1-element rule on a list as written, but its elements can all
     drop, and a whole-field range expression, whose elements decode does not count,
     can give an empty list or an empty `range_expr` (`{{ range_expr('1-3')[5:9] }}`).
     For the same reason the 1024-element limit is checked again on the resolved list, so a list
     that flattens past it fails (`Task parameter '<name>' range exceeds 1024
     elements (<n> elements)`). Resolution stops at the first element that takes the
     list past the limit, before a flattened element's members are copied, so `<n>`
     counts the elements resolved up to and including that one, not the whole list.
     The work for a single element is bounded by the evaluation budgets, and a
     `range_expr` that coerces to `list[int]` by the expression engine's cap of 10
     million members. A `range_expr` past that cap fails with the generic coercion
     error (`Cannot coerce range_expr to int | list[int] | nulltype`): coercion to a
     union target reports no member's own diagnostic (see `ExprValue::coerce`), so
     the cap's message is not shown. Attribute `anyOf`/`allOf` values get the same
     list-item treatment in `instantiate`, with their §3.3.2 maximum of 50 values
     applied the same way: resolution stops at the element that takes the list past
     50. An `anyOf` or `allOf` written as one expression (`AttributeValues::Expression`,
     which template validation accepts only with ENV_PARAMS) resolves with the target
     type `list[string]?`: a list has the same 50-value maximum, a bad element is
     reported at the field with `list element <k>: `, an evaluation error reads `Format
     string error: <field path>: <error>`, and `null` omits the field (§3.3.2). A list
     item's evaluation error keeps its own form, without the field path. In a Job
     Template without ENV_PARAMS the count rules keep their base messages: `... ->
     anyOf: exceeds 50 elements after resolution` and `... -> anyOf: has no elements
     after resolution`. With it (§3.3 item 3), they name the Step and the attribute:
     "attribute 'X' of Step 'S' has more than 50 anyOf values after resolution,
     exceeding the maximum of 50 (Template Schemas §3.3.2)" (for the expression form,
     which resolves as one value, the count: "has 51 anyOf values"), and "attribute
     'X' of Step 'S' has no anyOf values after resolution. An empty list is not allowed
     (Template Schemas §3.3.2)" followed by a hint: for the list form, that an
     expression resolving to `null` has no requirement; for the expression form, that
     its `null` omits the field.

     With ENV_PARAMS in the Job Template, a requirement that resolves to nothing is
     discarded (§3.3): an amount whose `min` and `max` both resolve to `null`, and an
     attribute left with neither `anyOf` nor `allOf`. The resolved names are then
     compared for uniqueness among the requirements left, and a Step left with no
     requirements has none (`None`). Each discarded requirement is recorded in
     `job::Step::discarded_host_requirements`. Without ENV_PARAMS nothing is discarded:
     the names are compared before any other check, an amount with no bound left is
     `... -> amounts[j]: must have at least one of min or max after resolution.`, and an
     attribute with neither field (only in a template edited in code) is `... ->
     attributes[j]: must have at least one of anyOf or allOf after resolution.`

     Without EXPR an INT, CHUNK[INT] or FLOAT element is the base 2023-09
     `<TaskParameterStringValue>` and resolves to a string. A base format string
     only interpolates value references, so it cannot produce `null` or a list, and
     the string form ignores white space around the number, as an `<intstring>` or
     `<floatstring>` does (Template Schemas §7.5). The same is true with EXPR of any
     format string that is not a single whole-field `{{...}}`: literal text around
     its expressions, two or more expressions (`{{ Param.A }}{{ Param.B }}`), or no
     expressions (a literal FLOAT string such as `"02.50"`). A string is interpreted
     for the element type. In these messages and the ones below, `<k>` is the
     element's index in the list as written. (The STRING and PATH per-element length
     and empty-value checks in `resolve_string_range` count the resolved list
     instead, after flattening.)
     - INT and CHUNK[INT]: read as an `<intstring>` by `numeric::parse_intstring`, the
       rule a template's own numeric strings follow (trimmed; an optional sign and ASCII
       digits; see [parameters.md](parameters.md#integers-are-64-bit)). Otherwise job
       creation fails with `Task
       parameter '<name>' range[<k>]: value '<resolved>' is not an integer`, or `...
       is out of range for a 64-bit integer` for an integer that does not fit.
     - FLOAT: trimmed, and must parse as a finite `f64`, or job creation fails with
       `Task parameter '<name>' range[<k>]: value '<resolved>' is not a number` or
       `... is not finite`. The text is kept as the `<floatstring>` spelling (§7.5).

     For a whole-field list-item expression the target's coercion applies
     (Expression Language §1.2.3), as for the chunks fields above: `{{ 3.0 }}` is 3
     in an INT range, a STRING job parameter `"7"` or `" 7 "` is 7 (coercion ignores
     white space around the number, so the element gives the value it gives without
     EXPR), and a value that cannot coerce, such as a STRING `"abc"` or `"\u200b7"`
     (U+200B is not white space), or a `list[string]` with a
     non-numeric member (`["a"]`; `["1", "2"]` coerces member by member to `[1, 2]`),
     fails with the coercion error, for example `Task parameter '<name>' range[<k>]: Cannot
     coerce string to int | list[int] | nulltype`, followed by the expression and
     its caret. Evaluation errors in INT, CHUNK[INT] and FLOAT elements are reported
     the same way. CHUNK[INT] then applies its value bound to the resolved list.

     A FLOAT element's target accepts `int` so that an integer renders as written:
     an INT job parameter `10` gives the task parameter value `10`, as the
     `<floatstring>` `"10"` would, not `10.0`. A float keeps the spelling it carries,
     alone or as a list member, when that spelling differs from what `format_float`
     gives (an equal one renders the same, and is not stored): a FLOAT job parameter
     given as `2.50` renders `2.50`, and so does `{{ [Param.F] }}` as an element. The
     float members of a whole-field range expression's list go through the same rule
     (`float_range_value`), so `"{{ [Param.F] }}"` also renders `2.50` and
     `"{{ Param.Floats }}"` gives the same tasks as `["{{ Param.Floats }}"]` (Expression
     Language §1.3.4); its integer members are converted to float, as a list member's
     are. A spelling that is not a number, which only an API caller's `Float64` can
     carry, fails in both forms: `Task parameter '<name>' range[<k>]: value '<text>' is
     not a number` for a list element, and `Task parameter '<name>' range expression
     element <i>: ...` for the whole-field form, where `<i>` is the member's index in
     the evaluated list. A float with no spelling, such as a computed one or an
     integer list member converted to float, renders through `format_float`:
     `{{ Param.Ints }}` with `[3, 4]` gives `3.0` and `4.0`. A STRING value that is an integer coerces to `int`
     first (Expression Language §1.2.3 prefers `int` for a string), so it renders as
     that integer: `"+5"` renders `5`, where the same text as a `<floatstring>`, or
     as the element without EXPR, keeps its sign and renders `+5`. A decimal string
     keeps its spelling either way (`"+2.5"` renders `+2.5`).

     The §3.4.2 limit of 1024 characters after resolution is not applied to INT or
     FLOAT elements, only to STRING and PATH ones. An INT element only has to parse,
     and a FLOAT element longer than the limit keeps its value but not its text
     (see `float_range_value`). The reference implementation applies no limit to
     an element that parses as a number either. It does apply the limit to one that
     does not, which openjd-rs rejects at any length.

     **Divergence from the Python reference:** openjd-model-for-python (at commit
     7933315) creates a job with an empty range from a whole-field expression that
     gives an empty list, such as `"{{ [1, 2][5:] }}"`, for every task parameter
     type. openjd-rs rejects it, because it reads the element limits of Template
     Schemas §3.4.1 (at least one, at most 1024) as applying to the list a whole-field
     expression gives. The specification does not say so directly (as of openjd-specifications
     commit 3f0b756). The conformance test
     `3.4--range-from-list-param-too-long` applies the maximum to that list, and the
     minimum is a constraint on the same list. With `ENV_PARAMS`, §3.3 also makes a
     whole-field `anyOf`/`allOf` that gives an empty list an error at job creation. Both
     implementations reject an empty `range_expr`: Expression Language §2.2.1 requires
     at least one value.

     **Divergence from the Python reference:** openjd-model-for-python 0.14 does
     not apply §1.3.2 to range list elements of any type, with or without EXPR. It
     resolves each element to a string, so a `null` becomes an empty element and a
     list becomes its display text (`["b", "c"]`) instead of being dropped or
     flattened, and there is no coercion: with EXPR, Python renders a STRING
     value `"+5"` in a FLOAT element as `+5` where openjd-rs renders `5`. It converts a
     resolved INT or CHUNK[INT] element with Python's `int()`, which accepts
     underscores (`1_10` is 110), non-ASCII decimal digits (`١٠` and fullwidth
     `７`), and integers of any size, all of which openjd-rs rejects. The same
     applies to a literal `<intstring>` element, which openjd-rs rejects at decode
     with `Cannot parse '1_10' as integer`. When `int()` fails, Python keeps the
     text, if at most 1024 characters, as the value of an INT or CHUNK[INT] task
     parameter (`abc`, `2.5`); iterating a CHUNK[INT] parameter space then raises an
     uncaught `ValueError`. §3.4.1.1 requires a base-10
     integer, so openjd-rs rejects a resolved value like these at job creation and
     a literal one at decode. Python reads a FLOAT element with `float()`, which
     likewise accepts underscores (`1_0.5`) and non-ASCII digits, as well as `inf`,
     `nan` and `1e999`, which Python keeps as task parameter values (with EXPR, the
     task then fails when it references the value). §3.4.1.2 requires a base-10
     floating point value, and openjd-rs requires a finite one (as Expression
     Language §1.3.4 does with EXPR), so it rejects such a FLOAT element, literal or
     resolved, at job creation (a literal `<floatstring>` is not parsed at decode). Python's template validation also does no static
     typing of these elements (see [validation.md](validation.md)).
   - Step-level let bindings (template scope; a failure is reported at
     `steps[i] -> let[j]` — see the carried-forward checks below)
3. With EXPR extension: inject `Job.Name` (before step instantiation) and `Step.Name` (per
   step) into the symbol table, and, when the Job Template lists ENV_PARAMS, `Job.EnvNames`
   (Template Schemas §7.3.1; an attached field that reads it gets it too), a `list[string]` of
   the names of the Environments of the Job, in the Job's Environment order
   (the attached ones, then the `jobEnvironments` entries in written order), whatever their
   `activation`; a shared name repeats, and Step Environments are not listed. It is concrete
   before any TEMPLATE-scope expression, including a Step's `let`, but not in the scope of the
   Job name or of an Environment parameter `default`. An Environment's carried-forward
   checks (item 5), its own `enableIf` and its `hostRequirements` are given it only when the
   field reads it, so the checks of Environments that do not read it cost the
   same however many Environments the Job has. Each Environment that reads it is checked
   with, and keeps in its `resolved_symtab`, the whole list. Each of those three, including a
   `hostRequirements` check with values `unresolved` (a superseded Environment's, or the one
   made for the Job when no Step resolves them), is first evaluated with only the entries of the
   table that it reads, and again with the whole table when that fails, whose result is the one
   used, so the cost of one that succeeds does not grow with the number of Job Parameters
   either; one that fails costs a copy of the whole table.
4. Carry forward session/task-scope fields as FormatString (plus action
   `timeout`/`notifyPeriodInSeconds`, which validate in template scope but
   resolve on the worker). A SimpleAction step (§8) is desugared here via
   `StepTemplate::resolve_syntax_sugar` — infallible, since the sugar's
   `script` is already a parsed `FormatString` — so the job's `Step` always
   carries a full `StepScript`.
5. Run the resolved-value checks on the carried-forward fields
   (next section) — the Environments of the Job first, in the Job's Environment order, then
   each step as it is instantiated — accumulating every failure into one collection that
   is reported once, with the errors of the §7.4.1 steps (see [Error
   order](#error-order))
6. Convert environments from template to job types
7. Build step dependency list
8. After the step's `let` bindings, take §7.4.1 steps 2–7 for the Step (step 7 without
   its single-layer rule; see [Environments and their
   values](#environments-and-their-values-env_params)). Errors are filed by §7.4.1 step (see
   [Error order](#error-order))
9. Drop the Step Environments step 6 disabled, give each remaining Step Environment the
   symbols of the step's scope it references as its own resolved symbol table, and attach
   the step's resolved symbol table to the step
10. Once every Step is decided, check the single-layer rule of §7.4.1 step 7 and build the
    result (see [The result](#the-result))

#### Resolved-value checks on carried-forward fields

Of the spec's three processing stages (Template Schemas §7.4: template
validation, job creation, task execution on the worker host), job
creation is the first at which job parameters have real values. The
session/task-scope format strings it carries forward unresolved —
action `command`/`args`, environment `variables` values, embedded-file
`data` — and the template-scope action fields that also resolve on the
worker — `timeout`, cancelation `notifyPeriodInSeconds` and deferred
`mode` — are statically evaluated against a **check symbol table**,
and exactly the resolved-value checks pass 8 applies to those fields
re-run on the result:

| Field | Constraint |
|---|---|
| environment `variables` values | resolved-length bound vs 2048 (§4.4.2, spec-mandated, always on) |
| action `command`, each `args[*]` entry | bound vs `CallerLimits::max_resolved_arg_len`, if set |
| embedded file `data` | bound vs `CallerLimits::max_resolved_data_len`, if set |
| action `timeout` (FB1) | coerced integer > 0; `null` = unset (spec-mandated) |
| cancelation `notifyPeriodInSeconds` (FB1) | coerced integer > 0, ≤ 600; `null` = unset (spec-mandated) |
| deferred cancelation `mode` (FB1) | `TERMINATE` / `NOTIFY_THEN_TERMINATE`; `null` = unset (spec-mandated) |

The last three rows run through the same helper pass 8 uses
(`validate_action_timing_fs`, with `TIMEOUT_CONSTRAINT`,
`NOTIFY_PERIOD_CONSTRAINT`, and `ResolvedConstraint::CancelationMode`),
so `timeout: "{{ Param.T }}"` submitted with `T = 0` fails here with
pass 8's `timeout must be > 0.` instead of on the worker. They evaluate
against the **template-scope** table pass 8 uses for them, with real
values: concrete non-PATH `Param.*`, `RawParam.*`, `Job.Name`, and — for
a step script or step environment — `Step.Name` and the step-level
`let` bindings. On the RFC 0008 wrap hooks the `WrappedAction.*` scope
is seeded unresolved on top, exactly as at pass 8, so round-trip
forwarding (`timeout: "{{ WrappedAction.Timeout }}"`) passes. Every
action is covered: step `onRun`, and environment `onEnter`/`onExit`
plus the three wrap hooks.

At template validation every `Param.*` is unresolved and contributes 0
to the lower bound; here the parameters are bound to real values, so a
violation that depends only on parameter values —
`args: ["{{ 'A' * Param.N }}"]` submitted with a huge `N` — becomes
decidable and fails at submission instead of on every worker (task
execution remains the enforcement boundary). The
walk covers step scripts (`onRun` + embedded files), step environments,
and the Environments of the Job — including the RFC 0008 wrap hooks, with their
`WrappedAction.*` scopes seeded unresolved, exactly as in pass 8.

The check symbol tables mirror what the session runtime binds at run
time, with everything only a session can know left `Unresolved`:

- **Task scope** (step scripts): concrete `Param.*` / `RawParam.*` /
  `Job.Name` / `Step.Name` / step-level `let` bindings; `Unresolved`
  `Session.*`, PATH `Param.*`, `Task.Param.*` / `Task.RawParam.*`
  (typed by `TaskParameterType::expr_type` / `raw_expr_type`, as in
  template validation's task scope), `Task.File.*`. Script-level `let` bindings are evaluated into the
  table (this subsumes the type check job creation has always run on
  them: a binding that fails with the real parameter values fails
  here, deterministically, rather than in every session).
- **Session scope** (job and step environments): as above minus
  `Task.*`, plus this environment's `Env.File.*` and (ENV_PARAMS) its
  `Env.Param.*` / `Env.RawParam.*` (all `Unresolved`, since a Session
  binds them when it enters the environment), and its script-level `let`
  bindings evaluated in.
  An environment `let` binding that fails to evaluate fails job
  creation, under the same error policy as every other evaluation this
  stage performs (see below): the bindings only evaluate when the
  context profile enables EXPR, their expressions already type-checked
  at pass 8 with everything unresolved, so a failure here comes from
  the real parameter values and would deterministically recur in every
  session that enters the environment.

**`let` bindings.** Every `let` block job creation evaluates —
step-level (template scope, `HostContext::None`), step-script and
environment script-level (`HostContext::Unresolved`) — goes through
`check_carried_forward_let_bindings`, which calls the same per-binding
evaluation helper pass 8 uses (`evaluate_let_binding`). Each binding is
**parsed under the context's profile** — the same profile pass 8
parsed it with, never the latest profile, so syntax the profile does
not enable is refused here exactly as at template validation (and a
crate upgrade cannot make job creation accept what pass 8 refused, or
vice versa) — then evaluated under `PathFormat::Posix` with the
caller's budgets (in the host-scope blocks, whose library is
`HostContext::Unresolved`, `path()` on a literal is `unresolved[path]`
instead, and step-level bindings holding a path are bound unresolved; see
[validation.md § Path Format](validation.md#path-format)). A failure is a check failure like any other: reported
at the binding's path — `steps[i] -> let[j]`,
`steps[i] -> script -> let[j]`,
`steps[i] -> stepEnvironments[k] -> script -> let[j]`,
`jobEnvironments[k] -> script -> let[j]`, or for a SimpleAction
`steps[i] -> <kind> -> let[j]` — with pass 8's message
`Invalid expression in let binding '<name>': <error>` and the caret
aligned to the full `name = expr` binding string, as pass 8 and the
run-time path align it. **Continuation:** as at pass 8, the failed name
is bound `Unresolved(ANY)` and the scope's remaining bindings and
checks still run — a later binding or format string referencing it
evaluates to `Unresolved` instead of cascading `Undefined variable`
errors, and the scope's unrelated violations are still reported. A
failed **step-level** binding additionally makes the step
uninstantiable (host requirements and the parameter space are resolved
for real and need its value), so those two are skipped for that step —
its carried-forward checks, and every later step's, still run, and job
creation fails with the aggregate. Structural checks (names,
duplicates, shadowing, self-reference, count) are template
validation's job and are not repeated; structurally malformed bindings
— no `=`, empty name, empty expression — are skipped rather than
reported: pass 8 rejects all three at decode, so they cannot reach a
template that came through `decode_job_template`, and a hand-built
`JobTemplate` that bypassed decode still fails on them at run time.
The public `evaluate_let_bindings` (below) is the run-time entry point
used by `openjd-sessions` and `openjd-for-js`; the check symtabs do not
use it.

Failures are `ModelError::ModelValidation` at the same field paths
pass 8 uses, e.g.
`steps[0] -> script -> actions -> onRun -> args[0]:` /
`resolves to at least 100000 characters, exceeding the maximum of 1024.`
For a SimpleAction step (§8) the checks run on the desugared
`StepScript` — the same form pass 8 validated — and the paths are
re-rooted onto the field the author wrote through the same
`SimpleActionKind::remap_desugared_path` table pass 8 uses
(`steps[0] -> bash -> script`, `steps[0] -> cmd -> args[1]`,
`steps[0] -> bash -> timeout`, `steps[0] -> bash -> let[0]`, …; see
`specs/model/validation.md` § Reporting on desugared forms). No
diagnostic from this stage names a synthesized node.

**Aggregation.** Like pass 8, job creation reports every check failure
in the template at once: one `ValidationErrors` collection is threaded
through the Environments of the Job and every step and converted to a single
`ModelError::ModelValidation`
once, together with the errors of the §7.4.1 steps and before them, as the
Validation key of [Error order](#error-order) says; the caller-limit
task-count and size checks come after them. The order is pass 8's order — deterministic
except within one environment's `variables`, which is a `HashMap` and
iterates in arbitrary order (shared with pass 8): `jobEnvironments` in template order, then each step in template
order — its step-level `let`, its script (`let`, `onRun`
`command`/`args`, `timeout`/`cancelation`, embedded-file `data`), then
its `stepEnvironments` in order (`let`, `variables`, every action's
`command`/`args`, every action's `timeout`/`cancelation`, embedded-file
`data`). **Non-check failures are reported alone.** The job name and
parameter constraints are checked before any check failure is
collected, and the caller task-count / size caps are reported only when
no error at all was found, after every §7.4.1 step, so a cap is never
reported together with a check failure. Resolving a step's host
requirements or parameter space for real (a value that cannot coerce,
a duplicate resolved capability name, an association length mismatch,
…) aborts immediately, discarding any check failures collected from
earlier scopes. These leave the job unconstructible
rather than describing a defect in a carried-forward field;
[Error order](#error-order) lists every one with its form.

**Task-count limit.** With `CallerLimits::max_task_count` set, each
step's task count is `StepParameterSpaceIterator::len` with a chunk
override of 1 (so a `CHUNK[INT]` parameter counts values, not chunks),
and a step without a parameter space counts 1. Each count is an exact
`u64` on every target, including wasm32, where a `usize` could not
count `"1-5000000000"`. The counts are summed in `u128`, so the total
cannot overflow, and a total above the limit fails with
`Total task count (<total>) exceeds caller limit of <limit>.`

**Error policy.** Evaluation/parse errors are reported exactly as in
pass 8. `create_job` requires a context whose revision matches the
template's and whose extensions cover everything the template declares
(a `Compatibility` error otherwise — see `create_job`'s docs), so an
evaluation error at this stage cannot be a context artifact: it is
either a template defect pass 8 missed or a deterministic
value-dependent failure that every session resolving the field would
hit. Both are worth failing at submission. That disjunction being
exhaustive additionally depends on the evaluator propagating
`Unresolved` without error through every operator — this stage
evaluates under a symbol state no other stage sees (`Param.*` concrete,
`Task.*`/`Session.*` unresolved), so an operator that hard-errors on a
partially-resolved input turns a valid template into a submission
failure (as `eval_listcomp`'s concrete-iterable filter path once did —
see ListComp in `specs/expr/evaluator.md`). Budget exceedances
(`MemoryLimitExceeded` / `OperationLimitExceeded`) are reported like
any other error; the evaluator guarantees they propagate out of every
construct that absorbs errors under an unresolved operand — an
unresolved-test conditional whose other branch succeeds, and `and`/`or`
operands past an unresolved one that may pass evaluation on (a value error
there is absorbed — run time may select the other branch or short-circuit —
but the budget was spent in this evaluation regardless; operands after an
unresolved one that always decides, such as `Task.Param.I or …`, are not
evaluated, as at run time; see IfExp and BoolOp in
`specs/expr/evaluator.md`). One coarseness caveat:
for an unresolved-test conditional the evaluator charges both branches
against the budget, while a run-time evaluation with the test resolved
charges one, so an evaluation can fail here and pass there, under the
default budgets too (the same rule as for an Environment's `enableIf`;
see "Budgets on these evaluations" below). Resolved-value constraint
violations (the table above)
are always reported.

Cost note: the pass does work proportional to what a single worker would
do anyway, once at submission rather than per task per worker.

### Environments and their values (ENV_PARAMS)

Job creation takes the steps of Template Schemas §7.4.1 over the Job Template, in one pass, for
every Job Template, whether or not it lists `ENV_PARAMS` (see [Without
ENV_PARAMS](#without-env_params)). The **Environments of the Job**, in the Job's Environment order
(§1.1 item 7), are the attached Environment Templates' Environments, in the scheduler's order
([Attached Environment Templates](#attached-environment-templates); none when `attached` is
empty), then the **`jobEnvironments` entries**, the Job Template's own, in written order;
a Step's `stepEnvironments` follow them. "Job Environment" is used only in public names, such as
`Job::job_environments`, `Job::entered_job_environments` and `Step::enters_job_environment`, where
it means an Environment of the Job. Paths below are a `jobEnvironments` entry's (`jobEnvironments[k] -> ...`);
an attachment's start with its document (`EnvironmentTemplate[0] -> environment -> ...`).

Every rule that depends on `ENV_PARAMS` is read per declaring document. An Environment from a
document that lists it can have any `activation`, an `enableIf`, an `exclusiveGroup`, parameters
and `hostRequirements`; one from a document that does not behaves as `activation: ALWAYS` with
none of them, and a disabled entry has no effect on it (§4 item 4, §7.4.1 step 4). The
`environment:` entries are the Job Template's: one that does not list it has none, so no entry
reaches any Environment, attached or not. So when no document of the Job lists `ENV_PARAMS`, every Session enters
every Environment of the Job. Job creation decides each Step's set of
Environments of the Job from their `activation` and the Step's entries, and computes and checks the Step's
effective values for those that declare `envParameterDefinitions`, then each Environment's own
`enableIf`, which may disable it for the Step, and its `exclusiveGroup`, which may supersede it.
It also binds each parameter's `Env.Param.<name>` and `Env.RawParam.<name>` as unresolved for an
Environment's carried-forward checks ([create_job](#create_job)). Once every Step is decided, it
resolves each Environment of the Job's `hostRequirements` for the Steps that enter it and combines them
with each Step's own (step 8).

Steps 4 and 6 decide each Environment of the Job's status for a Step with one rule,
`decide_job_environments`, which template validation also decides with, from what it knows
before the Job is created (§7.6 rule 5; see [validation.md](validation.md)): applies or not by
`activation` and the Step's entry, then entered or disabled by its own `enableIf`, then
superseded by an earlier member of its `exclusiveGroup`. The rule has one more input, whether
every document before the Job Template's own in the Job's Environment order is known: job
creation passes "known", template validation "not known", since it is not given the
Environment Templates to be attached ([Step 6](#step-6-environment-enableif-and-exclusivegroup)).

The sections below follow §7.4.1: what is done before any Step, then steps 2–7 for each Step
in turn, after its `let` bindings (except step 7's single-layer rule, checked once every Step is
decided, and step 6's errors that name several Steps, reported once every Step is decided), then
the result. A Step with an error from steps 1–4 is **stopped**: steps 5–7 are not taken for it,
and it counts as entering no Environment ([Error order](#error-order)).

Every list of names in these messages (parameters, Environments, Steps) is capped as template
validation caps them ([validation.md](validation.md#name-lists)): at most 50 names and 512 bytes
of text, the first name always listed, then "and N more". Only an entry's first undeclared key
lists the declared names. So the error output is linear in the number of Steps and entries,
whatever the name lengths.

#### Before any Step

- **Symbol tables.** Besides the Job Template's TEMPLATE scope ([create_job](#create_job) item
  3), one more table is built once: the table a `default` resolves in, the Job Parameters and
  `Job.Name` without `Job.EnvNames` (§4.5 item 1, §7.3.2).
- **Literal `default`s.** Every literal `default` of every Environment of the Job is checked (§4.5
  item 2), in the Job's Environment order, after the Environments' carried-forward checks, so one that fails is an error even when
  every Step supplies the parameter, or no Step enters the Environment. A literal is checked with
  the template-validation function, so the message matches pass 11's. Template validation already
  rejects such a literal, so only a template built or edited in code reaches this check. A
  second `jobEnvironments` entry of one name is an error if it declares parameters, and a second
  definition of one parameter name is an error too, each in written order with the literals. The
  second entry's literal `default`s and duplicated parameter names are still checked,
  as every other Environment of the Job's are, and a second definition's literal `default` against its
  own definition, as template validation checks it (see
  [Step 4](#step-4-the-steps-environment-set)).

#### Step 2: entry enableIf

Each `environment:` entry's `enableIf` (§3.2 item 3.2) is resolved as an expression field of
type `bool` (see [template-types.md](template-types.md#expression-fields-76)) in the scope §7.3.2
gives an entry, the Step's template scope, with the profile and library pass 8 checked it with,
the caller's evaluation budgets, and POSIX paths (§7.6). Job creation evaluates the Step's `let`
bindings once, with POSIX semantics, and the Step's script, its entries' `enableIf`s and its
entries' values read the same values. A boolean scalar is its value. A `null` result
("resolved to null, which does not fit type bool (Template Schemas §7.6)."), another type
("resolved to a value of type T, which does not fit type bool …"), or an evaluation failure
("could not be evaluated: <error>") is an error at `steps[i] -> dependencies[j] -> enableIf`,
and the entry requests and supplies nothing. A scalar or `null` that template validation rejects
is rejected here with its message too, for a template built in code, and so is a second entry of
one Step for the same Environment (§3.2 constraint 3), so neither entry's values are silently
dropped. A **disabled** entry requests and supplies nothing; step 4 decides what else it means.

#### Step 3: resolving entries

Every entry's name, enabled or disabled, is resolved against `jobEnvironments` (§3.2 item 3). A
disabled entry is resolved to learn the `activation` that decides what it means (§3.2 item 3.2).

- **A match:** the entry refers to the first `jobEnvironments` entry of that name, whatever
  `required` says (§3.2 item 3). An enabled entry's `parameters` are checked at step 5 whatever
  `required` says, so one that supplies parameters to an Environment that declares none is a
  constraint 5 error.
- **No match:** for an enabled entry with `required` true or absent, an error at `steps[i] ->
  dependencies[j] -> environment`: "names Environment 'X', which is not a jobEnvironments entry
  of the Job Template, and no Environment Template is attached. The entry is required; set
  'required: false' if the Step can run without the Environment (Template Schemas §3.2.1 item
  2)." With `required: false`, the entry has no effect (§3.2.1 item 2); job creation reports no
  warning, and records it in the Step's `environment_statuses` as an
  `OptionalEntryNotFound { step_template_dependency_index: j, environment: "X" }`, where `j` indexes
  the Step template's `dependencies`. A disabled entry that names nothing has no effect and is
  not recorded, whatever `required` says.

#### Step 4: the Step's Environment set

Each Environment of the Job applies to the Step, or not, by its `activation` and the Step's entries
(§4 item 4):

| `activation` | Applies to the Step | A disabled entry naming it |
|---|---|---|
| `ALWAYS` | always | an error, below |
| `BY_DEFAULT` (the default) | unless a disabled entry declines it | declines it (`Declined`) |
| `ON_REQUEST` | when an enabled entry refers to it | no effect |

A declined Environment is not entered, exactly as an `ON_REQUEST` one the Step does not request:
it gets no values for the Step, and neither the value checks nor constraint 7 apply to the Step.
A disabled entry naming an `ALWAYS` Environment is an error at `steps[i] ->
dependencies[j] -> enableIf`, "is false, so Step 'S' would decline Environment 'E', whose
activation is ALWAYS: no Step can leave out an ALWAYS Environment (Template Schemas §3.2 item
3.2).", once for each such Environment it names. Template validation reports it for an entry
known there to be disabled (§7.6 rule 5).

The Environments that apply, then the Step's `stepEnvironments`, are the set its Sessions
enter.

A `jobEnvironments` entry named like an earlier one (a template-validation error, reachable only
by editing a decoded template) is reached by no entry: it applies to a Step as the first does,
and gets no values of its own. One that declares parameters is an error at
`jobEnvironments[k]`, "duplicate environment name: 'E'" (template validation's message), filed
with the literal `default`s, since its definitions would otherwise be ignored. Likewise a
parameter definition whose name an earlier one of the same Environment has is an error at
`jobEnvironments[k] -> envParameterDefinitions[m]`, "duplicate parameter name: 'P'"; the first
definition is the one used, as template validation types it.

#### Step 5: effective values

For each Environment that applies to the Step and declares `envParameterDefinitions`, every
parameter's **effective value** (§3.2.2) is the value the Step's enabled entry for that
Environment supplies, else the parameter's resolved `default`. So a Step gets values for every
`ALWAYS` Environment that declares parameters and every `BY_DEFAULT` one it does not decline,
whether or not it names them, and for each `ON_REQUEST` one it requests. An Environment that
does not apply to the Step has no values for it, and its parameters without a `default` need
no value from it.

- **Literal values** (no `{{`) are checked with the template-validation function (the Job
  Parameter `default` decoder of the type, list elements that are not format strings, the
  definition's constraints), so the messages match pass 11's, then converted.
- **Format-string values** are TEMPLATE-scope fields (§7.3.2, §7.4), so they resolve with POSIX
  semantics on every host (Expression Language §1.2.1) under the caller's budgets:
  `path(RawParam.Dir) / 'sub'` joins with `/` and reads `\` as a filename character. An entry
  value's scope is step 2's; a `default`'s is the `default` table above. A single `{{ }}`
  expression evaluates with the parameter's expression type as its target type, and the result is
  coerced to the parameter's type (a `path` result becomes its string). For PATH and LIST[PATH] a
  `string` (or `list[string]`) result becomes a POSIX `path`, which keeps its text:
  `{{RawParam.Dir}}` with `C:\x` is `C:\x`, as the literal `C:\x` and `{{RawParam.Dir}}{{ '' }}`
  are. Any other format string resolves to a string and is converted as a submitted Job Parameter
  value would be, with no directory join. A list-typed value that is not a single expression is an
  error (template validation already rejects it).
- **PATH values**, and each LIST[PATH] element, are used as given (§4.5 item 3): never joined
  with a directory, and not checked against any form. A relative path, `C:dir`, `\dir`, an empty
  string and a URI are values like any other, and a relative literal `default` is no error. The
  value is stored as resolved: a literal or a multi-segment format string as written, a single
  expression as the string of its result.
- **Constraints** (constraint 6; §4.5 items 2, 4 and 5) are checked against the stored value,
  and a RANGE_EXPR's `minLength` and `maxLength` also against the value as written (§4.5 item
  4), a single expression's string result being read by evaluating it again with no target
  type; a single expression whose result is a `range_expr` has only its canonical form, which
  must be a valid `<IntRangeExpr>` (`{{ Param.R[1:] }}` with `R` `5` is an error at the value).
- **RANGE_EXPR** values are stored as their `range_expr`, whose transport form is its canonical
  form, so two values that denote the same integers are equal (§3.2.2): `1-3` and `1,2,3` are one
  value for `Step::environment_parameters_equal`.
- **Constraint 5:** a key that the Environment does not declare, including any key of an entry
  for an Environment that declares no parameters, is an error at the entry, whatever the entry's
  `required` says. An Environment that declares none gets one error at `steps[i] ->
  dependencies[j] -> parameters`, the message template validation gives
  ([validation.md](validation.md)), naming the Environment and the supplied keys.
- **Constraint 7:** a parameter with neither a supplied value nor a `default`, of an
  Environment that applies to the Step, is reported at `steps[i]`, in one error per Step: "Step
  '<step>' does not supply required parameter(s) <list>. In an 'environment:' dependency, a Step
  must supply every parameter without a default of each Environment that applies to it (<why>),
  whatever that Environment's own enableIf is.", where "parameter(s)" is "parameter" for one and
  "parameters" for more, `<list>` gives each Environment's missing parameters followed by its
  name, as in [validation.md](validation.md#constraint-7), and `<why>` says which
  `jobEnvironments` entries apply. It is filed under the first Environment it lists. Template
  validation already rejects the case where the Step's entries are known (§7.6 rule 5).
- **A non-literal `default`** is resolved the first time a Step takes it, and kept, since its
  value does not depend on the Step. A failure is reported once, at `jobEnvironments[k] ->
  envParameterDefinitions[m] -> default`, prefixed `for Step '<name>', which does not supply
  this parameter:`, naming the first Step that takes it. One that no Step takes is never
  evaluated.

A supplied value that fails is reported at `steps[i] -> dependencies[j] -> parameters ->
<name>`. Each value's conversion and checks, and a `default` that fails, are kept for step 7,
which reports them; a Step with a value that fails has no values for that Environment.

#### Step 6: Environment enableIf and exclusiveGroup

An Environment's own `enableIf` (§4 item 6) is an expression field of type `bool`. It is decided
for each Step, the Step Environments first, then the Environments of the Job that remain in the Step's
set after step 4, in the Job's Environment order, with their groups (below). `false`
**disables** the Environment for the Step (`Disabled`); `true`, absent, not evaluated, or failed
leaves it entered. An Environment from a document that does not list
`ENV_PARAMS` has no `enableIf` (§4 item 4), so one that a template built or edited in code
carries is not read; an attachment's own is read when its document lists `ENV_PARAMS`, whatever
the Job Template lists.

A disabled Environment is not entered by the Step's Sessions: it is not entered or exited, sets
no `variables` and gets no values. Its values for the Step are not checked (§3.2.2 item 3), the
single-layer rule does not count it, and `Job::entered_job_environments` and
`environment_parameters` leave it out. It still applies to the Step, so constraint 7 holds for
it (step 5), and so does constraint 5 for the Step's entry for it. A failed resolved `default`
is reported for the first Step for which the Environment is not disabled. `Job.EnvNames` lists
every Environment of the Job whatever its `enableIf` (§7.3.1). A declined Environment (step 4) is not
considered here, so its `enableIf` is not evaluated for the Step.

- **A Step Environment** reads no effective values (§7.3.2). Its `enableIf` resolves in step 2's
  scope and policy. A disabled one is dropped from `job::Step::step_environments` (`None` when
  none remain), and its statuses row is `Disabled`. A failure (the step 2 messages) is an error
  at `steps[i] -> stepEnvironments[j] -> enableIf`, filed after the Step's Environments of the Job, and
  the Step Environment is kept.
- **An Environment of the Job** reads its own effective values. Its `enableIf` is evaluated with
  concrete values only (§3.2.2 item 2): one that reads (references, whether or not evaluation
  reaches the reference) an `Env.Param.<name>` or `Env.RawParam.<name>` whose value is missing,
  fails to resolve or does not convert (step 5) is not evaluated, the Environment is not
  disabled, and that value's error is reported. Any other is evaluated under its document's
  template-scope profile, the caller's budgets and POSIX paths, in its `hostRequirements` scope:
  the Job Parameters, `Job.Name`, `Job.EnvNames`, and each `Env.RawParam.<name>` (a path as its
  unmapped string) and non-PATH `Env.Param.<name>` it reads, bound to its value with
  `job::bind_environment_parameter`; a value it does not read is not bound and need not convert.
  Steps with equal values (§3.2.2) of the parameters it reads share one evaluation, a RANGE_EXPR
  compared by its canonical form. A failure (or a `null`, or a value that does not fit `bool`) is
  reported once for those Steps, at `jobEnvironments[k] -> enableIf` with "Evaluated for Step
  'A'." (or "Steps 'A' and 'B'") after its first line, and filed under the first Step it names.
  Job creation fails either way; openjd-rs then checks the Environment for those Steps as if it
  is not disabled, so their other mistakes for it (a value that breaks a constraint, a
  `default` that does not convert, a second wrapping layer) are reported in the same run. A
  `jobEnvironments` entry named like an earlier one (a template-validation error) gets no decision of its
  own: one that step 4 enters takes the first's decision, since no entry reaches it, so it has
  no values of its own for an `enableIf` to read.
- **An `ALWAYS` Environment** cannot be disabled (§4 item 4, §3.2.2 item 6). The Steps its
  `enableIf` is `false` for are treated as entering it, so it is checked as entered for them,
  and one error at `jobEnvironments[k] -> enableIf` names them all: "Environment 'Lic' has
  activation ALWAYS, so it cannot be disabled, but its enableIf is false for Step 'B' (Template
  Schemas §4 item 4)." (or "for Steps 'B' and 'C'"), filed under the first. A `false` known at
  template validation, a constant expression such as `"false"` included (§7.6 rule 5), is
  rejected there.

- **A grouped Environment of the Job** (§4 item 7): they are taken in the Job's
  Environment order, and once one with an `exclusiveGroup` remains in the Step's set, each later
  one of that group that step 4 left in the set is **superseded** for the Step (`Superseded`):
  its Sessions do not enter it, and its statuses row names the member that took the group
  (`superseded_by`). Only a `false` `enableIf` lets the next member in: one that is not
  evaluated or fails takes the group, as it leaves its Environment entered. A superseded
  Environment is disabled for the Step (§3.2.2): its values are not checked or kept, the
  single-layer rule does not count it, and `Job::entered_job_environments` leaves it out; it
  still applies to the Step, so constraint 7 holds for it, and so does constraint 5 for the
  Step's entry for it. A declined Environment, or an `ON_REQUEST` one the Step does not request,
  takes no part. A `jobEnvironments` entry named like an earlier one takes the first's decision, its
  group's included.
- **A superseded Environment's `enableIf`** is still evaluated for the Step, with the Step's
  values, only so that its error is reported (§4 item 7); its result does not change the Step's
  set. Its values are not checked, so one it reads that fails to resolve or does not convert is
  bound as `unresolved[T]` of its parameter's type, and an error is reported only where it holds
  whatever that value is (a division by zero of Job Parameters, not `10 // Env.Param.N`), except
  a budget error (below). One that
  reads a missing value is not evaluated, as for any Environment. Steps with equal values of the
  parameters it reads, and the same ones unresolved, share one evaluation with the Steps that
  evaluate it as not superseded, and a failure is reported as above. A literal `enableIf` has
  nothing to report. Unless the `enableIf` is `false` for the Step (a failed or unresolved
  result is not) or a value is missing, the Environment's `hostRequirements` are resolved for
  the Step at step 8, also only so that their errors are reported.
- **Evaluated for the Job** (§4 item 6): once every Step is decided, an Environment of the Job's
  `enableIf` expression that no Step evaluated, whatever the reason (an `ON_REQUEST` one no Step
  requests, a `BY_DEFAULT` one every Step declines, one that reads a missing value for every
  Step, one named like an earlier one, or one whose every Step is stopped), is evaluated once for
  the Job, in the scope above with every `Env.Param.<name>` and `Env.RawParam.<name>` bound as
  `unresolved[T]` of its parameter's type, its `default` unused. An error is reported only where
  it holds whatever those values are (except a budget error, below), at `jobEnvironments[k] -> enableIf` with "Evaluated once
  for the Job, since no Step evaluated it, with every Env.Param.* and Env.RawParam.* unresolved."
  after its first line; the result is discarded. Likewise each Step Environment's `enableIf`
  expression of a stopped Step, which step 6 does not take, is evaluated once for the Job in the
  Step's template scope with `Step.Name` concrete and each of the Step's `let` bindings as
  `unresolved[T]` of the type pass 8 gives it, not of the value job creation computed (for
  `[1] if Param.F else []`, `list[int] | list[nulltype]`, not `list[nulltype]`), at
  `steps[i] -> stepEnvironments[j] -> enableIf` with "Evaluated once for the Job, since the Step
  has an earlier error, with the Step's let bindings unresolved.". The types are found by
  evaluating the bindings as pass 8 does, under the caller's budgets. Where pass 8 reports any
  error in the Step's `let` bindings, for example under a caller budget, of operations or of
  memory, lower than the one the template was validated with, or, in a template edited after
  validation, for an expression only template validation rejects or a binding named like a scope
  root (such as `Step`), none of the Step's Step Environments' `enableIf`s is evaluated for the
  Job, since a binding's type may not be known and an error could not be shown to hold whatever
  the bindings are. This departs from §4 item 6, which says such an `enableIf` is evaluated so
  that its error is reported; the Step is stopped, so the Job is rejected either way, and the
  departure can only leave out an extra error. Neither is evaluated for an Environment from a
  document that does not list `ENV_PARAMS`, which has no `enableIf`.
- **Budgets on these evaluations:** each evaluation for the Job, a superseded Environment's, and
  a stopped Step's Step Environment's, runs under the caller's evaluation budgets, and so does
  each check of an Environment's `hostRequirements` with a value unresolved at step 8, of a
  superseded Environment's or once for the Job, an attached Environment's included (under its
  own document's profile and the same caller budgets), whose budget error is worded as a full
  resolution's (`Format string error: ...`). With a value
  unresolved the evaluator also evaluates what a concrete value would skip: both branches of a
  conditional, `and` and `or` operands, a comprehension's body over an unresolved list, and the
  later links of a chained comparison. Their operations add to the count and their values to
  peak memory, and a budget exceeded that way is a budget error, reported as any other error
  is, even where every concrete value would fit. This departs from §4 items 6 and 7 and §7.6
  rule 6, which report only an error that holds whatever the unresolved values are; it is one
  rule that is simple and bounds the work. Template validation counts its
  evaluations the same way, with its values unresolved (and its Job Parameters too, which then
  cost nothing), so a Job's actual Job Parameter values can make an evaluation dearer than at
  template validation, and job creation can reject on budget a template that `openjd check`
  accepted.

#### Step 7: value checks and the single-layer rule

For each Environment the Step enters after step 6, the checks step 5 kept are reported, by the
Environment's place in the Job's Environment order. Once every Step is decided, the
`WRAP_ACTIONS` single-layer rule (RFC 0008) is checked over each Step's set: the
Environments of the Job it enters and its Step Environments that step 6 did not disable. More than
one Environment that defines wrap hooks is an error at `steps[i]` naming them. Steps with the same
list of layers get one error, at the first one's path and filed under it, naming them ("the
Sessions of Steps 'A' and 'B' would enter …"), as template validation reports it. Both stages,
and [check_environment_templates](#check_environment_templates), build a Step's layers with one
function, `wrap_layers`, from the statuses they decided: template validation from what is certain
(§7.6 rule 5; see [validation.md](validation.md)), `check_environment_templates` from what is
certain with the attachments known, job creation from steps 4 and 6, so this check also covers an `enableIf` known only at job creation, on an
entry or an Environment, and an `exclusiveGroup`, which template validation leaves to job
creation: job creation checks the final set, without a disabled or superseded Environment.

#### Step 8: combined host requirements

Once every Step is decided, each Step gets its combined host requirements (§3.3.3), the last
stage of §7.4.1. An Environment from a document that does not list `ENV_PARAMS` has no
`hostRequirements` (§4), so one that a template built or edited in code carries is not read. An
attachment's are read when its document lists `ENV_PARAMS`, and combine with the Step's own
whatever the Job Template lists; a Step none of whose entered Environments has any keeps its own.

- **Resolution.** Each Environment of the Job with `hostRequirements` is resolved for the Steps that
  enter it. Steps whose effective values for it are equal (§3.2.2, the equality
  `EnvironmentParameterValues::values_equal` uses) share one resolution, so an error is reported
  once, naming them; FLOAT `1.0` and `1.00` are different values, whose text an expression can
  read, so they resolve separately. A Step whose values for an Environment that declares
  parameters were rejected (a failed or missing value, already reported) is skipped for it, so it
  gets no extra "Undefined variable" error. The table is the Job Parameters, `Job.Name`,
  `Job.EnvNames` (only when a format string of the requirements reads it, so the cost of copying
  the table does not grow with the number of Environments of the Job), and the Environment's
  `Env.RawParam.*` of any type and non-PATH `Env.Param.*` from the Step's effective values.
  Resolution and its checks are those of a Step's own requirements in a document that lists
  `ENV_PARAMS` ([create_job](#create_job) item 2), naming the Environment where those name the
  Step. A failure is an error at the Environment's field (for example `jobEnvironments[0] ->
  hostRequirements -> amounts[0] -> min`) with "Resolved for Step 'A'." (or "Steps 'A' and
  'B'") appended to its first line. A requirement that resolves to nothing for a Step is
  discarded (§3.3) and recorded for that Step; an Environment left with no requirements for a
  Step takes no part in its combination.
- **Combination.** The sources are the Step's own requirements, then each entered Environment's
  in Job order, and the requirements on one capability combine to the forms of §3.3.3 items 1,
  2.1 and 2.2. Where §3.3.3 leaves the presentation open, the combined set keeps first
  appearance: an entry has the name spelling of the first source that names the capability,
  capabilities keep the order they first appear in, and attribute values keep the order and
  spelling of their first appearance (a source's `anyOf` before its `allOf`); an item 2.2
  `anyOf` that is kept is kept as written, in source order, and equal ones are each kept. A
  capability only one source names is kept as written, so a lone `anyOf [a]` stays an `anyOf`,
  and a requirement with both `anyOf` and `allOf` stays one entry. A capability's own minimum
  (1 for `amount.worker.vcpu`) is not checked against a `max`, as for a Step's own
  requirements.
- **Conflicts.** The conflicts of items 1 and 2.1 are errors at `steps[i]` naming the Step, the
  capability, and the sources: for an amount, the first with the greatest `min` and the first
  with the least `max`; for an attribute, every source that names it, each as its `... ->
  hostRequirements` path with the Environment's name, the list capped as the other job-creation
  lists are. The §3.3 list-length and duplicate-name limits are not applied to the combined set,
  and the number of its capabilities is not limited: §3.3.3 lets an implementation document such
  a limit, and openjd-rs has none. A combined set has at most 50 requirements from each source,
  one source per Environment of the Job the Step enters and its own. Each Step stores its own combined
  set, so the Job's size grows with the number of Steps times the size of the requirements of
  the Environments they enter, and no caller limit bounds that total.
- **Superseded.** An Environment of the Job superseded for a Step whose `enableIf` is not `false` for
  it, and that has no missing value (step 6), is resolved for that Step too, only so that an
  error is reported (§4 item 7): with every value converting, in the same resolution as the
  entering Steps with equal values; with some value that fails to resolve or does not convert,
  that value is `unresolved[T]` and the requirements are checked as template validation checks
  them (pass 8, `check_partially_resolved_host_requirements`), less pass 8's whole-requirement
  checks of known values (bounds compared, values counted), so an error is reported only where
  it holds whatever that value is, with the same note. In place of those, an amount's `min` and
  `max` are compared where both resolve, and a list-form `anyOf` or `allOf` is held to the count rules of a full resolution (no values, more than 50, and more
  than one in the `allOf` of a single-valued attribute whose name resolves, unless pass 8
  reports it), counting a single-expression element whose value is not known as any number of
  values unless its type is `string` (one value), and a multi-segment element as one value, so a
  rule is reported only where it holds whatever the unknown values are, in its wording and
  naming the attribute by its resolved name where that resolves; an item is counted as pass
  8 counts it (`helpers::list_item_value_count`). Pass 8's own count errors for an `anyOf` or
  `allOf` written as one expression whose value is known ("resolves to an empty list",
  "resolves to a list of 51 elements") read as a full resolution's, naming the attribute
  and the Environment. A list-form field past the maximum gets that one count error, as in a
  full resolution, whatever its items read: pass 8's errors of the values at its items are
  dropped, and each item's evaluation error, at most one per item, is kept, as are pass 8's
  errors at the field itself (such as the single-valued rule for a name known here). Those errors follow pass 8's,
  so more errors may be reported than a full resolution reports, which stops at the first. Pass
  8 words an evaluation error "Failed to parse interpolation expression at [s, e]. ..."; here it
  reads as a full resolution words it, "Format string error: " and, for an amount's bound or a
  capability name, the field ("hostRequirements amount min: "), then the error, at pass 8's
  path (a list element's, such as `anyOf[0]`). The result is not combined, and the requirements
  it discards are not recorded.
- **Resolved for the Job.** An Environment of the Job's `hostRequirements` that no Step resolved,
  whatever the reason (an `ON_REQUEST` one no Step requests, a `BY_DEFAULT` one every Step
  declines, one every Step disables or reads a missing value for, one named like an earlier one,
  or one whose only Steps are stopped), are checked once for the Job (§4 item 5), only so that an
  error is reported: in the scope above with every `Env.Param.<name>` and `Env.RawParam.<name>`
  bound as `unresolved[T]` of its parameter's type, the `default`s unused, as for a superseded
  Environment above, each error at its field with "Resolved once for the Job, since no Step
  resolved them, with every Env.Param.* and Env.RawParam.* unresolved." appended. So `1 / 0`, an
  undefined name, and `Param.X // Param.Y` with `Y` of `0` are errors, and `10 // Env.Param.N`
  is not. The results are discarded.
- **Result.** The combined set replaces `job::Step::host_requirements`, in the same shape. A Step
  none of whose entered Environments has requirements left keeps its own unchanged (`None` when
  it has none).

#### The result

`create_job` returns the Job, and reports no warnings. The Job's `extensions` are the Job
Template's. Each Step records what steps 3 to 6 decided (see
[job-types.md](job-types.md#environment-statuses-env_params)), and its `host_requirements` are
step 8's:

- `environment_parameters` are its values, one entry for each Environment of the Job it enters that
  declares parameters, in the Job's Environment order, or `None` when there are none (see
  [job-types.md](job-types.md#step)).
- `environment_statuses`, when a document of the Job lists `ENV_PARAMS` (else `None`), lists every
  Environment the Step considered, in the Job's Environment order (the attached ones, then
  `jobEnvironments`, then its `stepEnvironments`), each with its document (`JobTemplate`, or the
  attachment's), scope and status:

  | Environment | Status |
  | --- | --- |
  | applies (step 4) and its own `enableIf` is not `false` (step 6) | `Entered` |
  | `BY_DEFAULT`, declined by a disabled entry (step 4) | `Declined` |
  | `ON_REQUEST`, not requested | not listed |
  | applies, and its own `enableIf` is `false` (step 6) | `Disabled` |
  | applies, and an earlier member of its `exclusiveGroup` remains in the set (step 6) | `Superseded` |

  Each Environment of the Job's row carries its `exclusiveGroup` (`exclusive_group`, `None` without
  one, or for an `ALWAYS` one, whose group has no effect; a `jobEnvironments` entry named like an
  earlier one records the first's), whatever its status, and a `Superseded` one names the
  member of its group the Step enters (`superseded_by`, the winner's `document`, `environment`
  and `scope`; `None` for any other status).

  A Step Environment is `Entered`, or `Disabled` when its own `enableIf` is `false`, and only
  the `Entered` ones are in the Step's `step_environments`. It also lists in `optional_entries_not_found` each
  enabled `required: false` entry that named no Environment (step 3), which has no effect.

  The statuses are the only record of the Environments of the Job a Step enters:
  `Job::entered_job_environments(step)` lists them, `Step::enters_job_environment` answers for one
  and `Step::enters_same_job_environments` compares two Steps (see
  [job-types.md](job-types.md#step)).

- `discarded_host_requirements` gives the requirements that resolved to nothing and were
  discarded (`DiscardedHostRequirement`, §3.3): the Step's own first, then each entered
  Environment of the Job's in the Job's Environment order, each in written order with amounts first.
  Empty for a Step with none.

The statuses are built from the same decisions the single-layer rule of step 7 and step 8
read, so the Environments they mark `Entered` are the ones those steps count. A Step that is
stopped fails job creation, so no status of it is returned.

#### Error order

Every error is filed under a key: the §7.4.1 step, then the Step's index, then a position within
the Step. The errors are reported in key order, and in the order they were filed within a key,
so the order across keys does not depend on the order the checks run in. Template Schemas
§7.4.1 leaves the order of reported errors unspecified; this is openjd-rs's.

| Key | Errors | Position |
|-----|--------|----------|
| Validation | the template-validation-style checks job creation makes: the Environments of the Job's carried-forward resolved-value checks (attached ones first), then their literal `default`s and duplicated Environment and parameter names, in the Job's Environment order and written order, then each Step's carried-forward checks and their `let` bindings | the order they are made |
| Step 2 | an entry's `enableIf` that fails; a duplicate entry | the entry's index |
| Step 3 | an enabled, required entry that names no Environment; an enabled entry naming an Environment two or more attachments define | the entry's index |
| Step 4 | a disabled entry for an `ALWAYS` Environment | the entry's index |
| Step 5 | an entry's undeclared key (constraint 5); constraint 7, for every Environment that applies to the Step, disabled included (by the first Environment the message names, the attached ones' error before the `jobEnvironments` entries'); then, after every Step's, an unreachable attachment's parameters without a `default` | the Environment's place in the Job's Environment order (from step 5 on, an error is about an Environment, so it is ordered by the Environment, not by the entry that names it); for an unreachable attachment, its place among the attachments |
| Step 6 | an Environment of the Job's own `enableIf` that fails, superseded or not, or an `ALWAYS` one's that is `false` (by the first Step it names); a Step Environment's `enableIf` that fails; then, after every Step's, the `enableIf`s evaluated once for the Job | as for step 5, Step Environments after every Environment of the Job; for the Job, each Environment of the Job's in the Job's Environment order, then each stopped Step's Step Environments, by Step and then entry |
| Step 7 | the value checks (constraint 6); the single-layer rule | as for step 5; the single-layer rule after the Step's Environments |
| Step 8 | an Environment of the Job's resolved `hostRequirements` (superseded included); a combination's conflict; then, after every Step's, the `hostRequirements` resolved once for the Job | as for step 5; the conflict after the Step's Environments; for the Job, in the Job's Environment order |

An error that names several Steps (a failed `enableIf` or `hostRequirements` resolution,
shared by Steps with equal values; an `ALWAYS` Environment's `enableIf` that is `false`; the
single-layer rule for one list of layers) is filed under the first of them.

A stopped Step's errors under steps 5–8 are dropped, so its value, constraint 7, single-layer
and host-requirement errors appear once its step 1–4 errors are fixed; the other Steps are checked in
full. A Step-level `let`
binding that fails leaves its Step uninstantiable. The other Steps are still instantiated, but
only the Validation errors and step 2's are reported for them.

The errors outside these keys are aborts: each stops job creation at once and is returned alone,
and the errors filed so far are dropped. The contract the doc comments and
[public-api.md](public-api.md) state is: every `ModelValidation` is for `JobTemplate` or
`Submission`, with paths starting with its document when Environment Templates are attached,
and relative to the Job Template otherwise, except a caller limit's, which is for `Template` with
no path; every other abort is its check's own error, which is not `ModelValidation`. Without an
attachment the model is `JobTemplate`; with one it is `Submission`, and a path starts with
`JobTemplate`, or the attachment's label or `EnvironmentTemplate[i]`
([Attached Environment Templates](#attached-environment-templates)). The aborts,
in the order job creation reaches them, each with its form; the examples are pinned, without and
with an attachment where both apply, by `every_error_has_the_documented_form` in
`tests/integration/test_env_params_external.rs`, and the order of aborts 1 to 6, by a submission
with two adjacent ones at once, by `of_two_aborts_the_earlier_in_the_documented_order_wins`:

1. With an Environment Template attached, an attachment's label that cannot name its document:
   a `DecodeValidation` error naming the attachment's index, "The label of attached Environment
   Template 0 is empty." (**Labels** under
   [Attached Environment Templates](#attached-environment-templates)).
2. A context whose revision or extensions do not match the Job Template: a `Compatibility`
   error, "create_job requires a context enabling every extension the template declares:
   missing ENV_PARAMS. ...", with or without an Environment Template attached.
3. A Job Parameter that the Job Template and the attachments define with conflicting types,
   `objectType` or `dataFlow`: a `Compatibility` error naming each document, "Parameter 'N' has
   conflicting types: 'STRING' in EnvironmentTemplate[0] and 'INT' in JobTemplate" (with a label,
   the label in place of `EnvironmentTemplate[0]`), as `preprocess_job_parameters` and
   `merge_job_parameter_definitions` name them.
4. A Job Parameter value that breaks the merged definitions' constraints: a `DecodeValidation`
   error, "Parameter 'N': value 1 is less than minimum 5".
5. Job Parameter values whose names cannot all be bound, such as `X` and `X.Y`: an `Expression`
   error, "Cannot set 'Param.X.Y': 'X' is not a table" (or `'Param.X'`, as the map's order
   decides). `preprocess_job_parameters` gives only defined names, so only a caller that builds
   the values itself can reach it.
6. The Job name: one that fails to resolve is a `FormatStringError`, "Failed to resolve job name:
   Division by zero ..."; one that resolves longer than the limit, empty or with a control
   character is a `DecodeValidation` error, "Job name exceeds maximum length of 128 characters
   (got 200)", "Job name must not resolve to an empty string", "Job name must not contain control
   characters".
7. For each Step in turn, resolving its own `hostRequirements` (§3.3), whose failure makes it
   uninstantiable: a value that fails to resolve is a `FormatStringError`, "hostRequirements
   amount min: Cannot coerce string to float? ..."; a bound that resolves to text that is not a
   number is an `Expression` error, "hostRequirements amount min: 'atwo' is not a valid number";
   an `anyOf` or `allOf` whose resolved count breaks a rule is a `DecodeValidation` error naming
   its path, "steps[0] -> hostRequirements -> attributes[0] -> allOf: single-valued attribute
   cannot have more than 1 element after resolution"; and resolved values that break a rule of
   §3.3.1 or §3.3.2 (a duplicate name, a name or value that does not match its pattern, a bound
   out of range) are one `ModelValidation`, under the contract above: "1 validation error for
   JobTemplate\nsteps[0] -> hostRequirements -> amounts[0]:\n\tmin (3) > max (1).", and with an
   attachment "1 validation error for Submission\nJobTemplate -> steps[0] -> hostRequirements ->
   amounts[0]: ...".
8. Then resolving the Step's `parameterSpace`: a range or chunk setting that fails to resolve, or
   does not resolve to its type, is an `Expression` error, "Expected integer in 'two'";
   a resolved range that breaks a rule (too long, empty, an element too long or an empty PATH)
   and an association whose lengths differ are `DecodeValidation` errors, "Associative
   combination: all members must have the same number of values, got 3 and 2".
9. A caller limit (task count, script and Environment sizes), checked only when no other error
   was found, so any other error is reported in its place: a `ModelValidation` for `Template`,
   with no path, "Total task count (3) exceeds caller limit of 2.".

The remaining `Err` returns are internal invariants no input reaches: setting `Job.Name` and
`Job.EnvNames` in the TEMPLATE-scope symbol tables (names the Job Parameters cannot take, since
`build_symbol_table` binds each one only as `Param.<name>` and `RawParam.<name>`); seeding a
check symbol table (`Step.Name`, `Session.*`, `Task.*`, `Env.File.*`, whose names template
validation makes identifiers); the standard capability names of a specification revision other than the one the context check has
matched; a Step with neither a script nor a SimpleAction, which decoding rejects; and the
`DecodeValidation` error "internal error: a step was skipped without a recorded error", for a Step
left uninstantiable with nothing filed, which cannot happen: `instantiate_step` returns no Step
only when `step_let_failed`, which it sets only when the Step's `let` bindings added an error to
the `Stage::Validation` errors, and `discard_after(Stage::Step2)` keeps those, so
`StagedErrors::finish` returns them first.

For example, take a Job Template `lic.yaml` that lists `ENV_PARAMS`, with a BOOL Job Parameter
`UseLic`, the `jobEnvironments` entry `Lic`, with the INT parameter `Seats` without a `default`, and a
Step `S` with the entry `{environment: Lic, enableIf: "Param.UseLic"}`, which supplies none, and
the entry `{environment: Missing}`, required by default, which no Environment defines. The
`Missing` entry (step 3) stops `S`, so constraint 7 for `Lic` (step 5) is not reported, and job
creation with `UseLic` true reports only:

```
Model validation error: 1 validation error for JobTemplate
steps[0] -> dependencies[1] -> environment:
	names Environment 'Missing', which is not a jobEnvironments entry of the Job Template, and no Environment Template is attached. The entry is required; set 'required: false' if the Step can run without the Environment (Template Schemas §3.2.1 item 2).
```

With the `Missing` entry removed, it reports the `Seats` error at `steps[0]`. If the `Missing`
entry is moved to a second Step that also has the `Lic` entry, both Steps' errors are reported,
the step 3 error first. (With the entry `{environment: Lic}`, `Lic` applies to `S` whatever the
Job Parameters, so template validation rejects the template for the missing `Seats`, §3.2
constraint 7.)

##### Without ENV_PARAMS

A Job no document of which lists `ENV_PARAMS` follows the same rule. Documents that template
validation accepts then have no `environment:` entries, no Environment parameters, no `enableIf`
and no Environment `hostRequirements`, so steps 1–6 and 8 file nothing, and no Step is
stopped. (A template built or edited in code can
still carry entries; they are resolved and checked as with `ENV_PARAMS`, and a Step with a step
1–4 error is stopped, except that a disabled entry has no effect, since every Environment of the
Job behaves as `ALWAYS`. No Environment's own `enableIf` is read, step 6, nor its
`hostRequirements`, step 8.) What does apply is filed under the same keys: the template-validation-style
re-checks (Validation) and the single-layer rule over each Step's set (Step 7). So such a Job gets
the errors of its documents' own checks, for `JobTemplate` (`Submission` with an attachment), in
the order they were found, and a caller limit only when there are none.

A Job Template that does not list `ENV_PARAMS` with an attachment that does has no entries, so no
entry reaches the attachment ([Unreachable attachments](#attached-environment-templates)),
but the attachment's own `enableIf`, `exclusiveGroup` and `hostRequirements` are read: steps 4 to
8 decide it as they decide any Environment of the Job, so steps 5 to 8 can file errors for it,
for `Submission`.

### Attached Environment Templates

Job creation over a Job Template and the Environment Templates a scheduler attaches to its
submission, `create_job`'s `attached`, in the scheduler's order (Template Schemas §7.4, §3.2.1,
§3.2.2). With nothing attached every rule, result and message above holds for the Job Template
alone. `job_parameter_values` should come from `preprocess_job_parameters` with the same
Environment Templates, so it holds the parameters they define. Job creation re-checks each value
against the definitions of the Job Template and every attachment, merged (§1.2.1), as
`preprocess_job_parameters` checks it, so a value that breaks an attachment's constraint, and a
parameter two documents define with different types, abort job creation as for the Job Template's
own ([Error order](#error-order)). `ctx` is the Job Template's: its
revision and extensions are checked against the Job Template, and its caller limits apply to
every document. Each attachment is evaluated under its own context, its
`default_validation_context` with the caller limits of `ctx`, so its own extensions decide how
its fields read (a document that lists `EXPR` has `Job.Name` and its `let` bindings; one that
lists `ENV_PARAMS` has `activation`, `enableIf`, `exclusiveGroup` and `hostRequirements`), and the
caller budgets are the same for every document. The steps are those of [create_job](#create_job)
and [Environments and their values](#environments-and-their-values-env_params), taken over the
combined Job; this section gives what the attachments change.

**Documents and paths.** An attachment is an `AttachedEnvironmentTemplate` with an optional
label naming its document. Its Environment's document is `Document::EnvironmentTemplate { index,
label }`, and its paths start with the label, or `EnvironmentTemplate[i]` without one:
`conda.yaml -> environment -> envParameterDefinitions[0] -> default`. With an attachment, the Job
Template's paths start with `JobTemplate` (`JobTemplate -> steps[0] -> dependencies[1] ->
environment`) and the error is for `Submission`, so every path names its document. A message
names an attached Environment with its document, `'Conda' (conda.yaml)`, and a list of
attachments, like every list of names, is capped ([validation.md](validation.md#name-lists)).

**Labels.** A label is caller-supplied and names its document in every path, status row,
`superseded_by`, values entry, discarded requirement and message, so before any other work job
creation rejects one that could not name its document unambiguously, the first in attachment
order, with a `DecodeValidation` error naming the attachment's index, "The label of attached
Environment Template 1 is 'q.yaml', the label of attached Environment Template 0.": a label longer
than `AttachedEnvironmentTemplate::MAX_LABEL_LEN`, 1,024 bytes (enough for a file path relative to a
queue's configuration, or most absolute ones; without a cap a Job and its errors grow as Steps times
attachments times label length); an empty one; one with a character that is not printable
(`openjd_expr::is_printable`, Python's `str.isprintable`: Unicode general categories `Cc`, which
includes U+0085; `Cf`, such as U+200B ZERO WIDTH SPACE and U+202E RIGHT-TO-LEFT OVERRIDE; `Co`,
private use; `Cn`, unassigned; and `Zs`, `Zl` and `Zp`, such as U+00A0 and U+2028, other than U+0020
SPACE), the first such character named by its code point as a `control` character (`Cc`), a
`separator` (`Zs`, `Zl`, `Zp`), or otherwise a `non-printable` character (`Cf`, `Co`, `Cn`); one
that starts or ends with a space or with `->`, or contains ` -> `, which separate the elements of an
error path; `JobTemplate`; another attachment's label; and `EnvironmentTemplate[j]`, the positional
name of another attachment `j` that has no label. A positional name spelled otherwise, such as
`EnvironmentTemplate[01]`, and one whose attachment has a label, name no other document and are
accepted. Labels are caller-trusted queue configuration, not user input: the rule keeps a label from
faking a path or reordering the text around it, and look-alike characters are out of its scope, so
confusables and `Default_Ignorable_Code_Point` fillers such as U+3164 HANGUL FILLER are accepted.
The printability rule is openjd-expr's, the one `repr_py` escapes by, on the Unicode version its
tables are pinned to (16.0.0). `DecodeValidation` is the form of the pipeline's other
caller-argument errors, such as `preprocess_job_parameters`' template directory.
`AttachedEnvironmentTemplate::is_valid_label` applies the rules that need no other attachment, so a
caller that labels documents with text it does not control, as openjd-cli labels each
`--environment` file with its path, can check a label first. `check_environment_templates`,
`preprocess_job_parameters` and `merge_job_parameter_definitions` take the same attachments and
check their labels first with this rule, so a label fails the same way at every stage.

**The Environments of the Job.** Each attachment's `environment` is an Environment of the Job,
before the `jobEnvironments` entries (§1.1 item 7), so the Job's `job_environments` list the attached ones
first, converted with the Job Parameters and `Job.Name` (and `Job.EnvNames`, kept in
`resolved_symtab` only by one that references it), and `job_environment_documents` names each
entry's document. `Job.EnvNames` lists every Environment of the Job, the attached ones first
(§7.4.1 step 1). An attached Environment's TEMPLATE-scope fields (its literal and resolved
`default`s, `enableIf` and `hostRequirements`) resolve in the Job Parameters and `Job.Name`
(§7.3.2), with `Job.EnvNames` only when the field reads it, so the cost of deciding every
attachment for every Step does not grow with the length of the list. Its carried-forward checks
([Resolved-value checks](#resolved-value-checks-on-carried-forward-fields)) are those of a
`jobEnvironments` entry under its own profile, so a `FEATURE_BUNDLE_1` `timeout` that resolves to `0` fails
here, at `EnvironmentTemplate[0] -> environment -> script -> actions -> onEnter -> timeout`, not
on the worker. An attachment from a document that does not list `ENV_PARAMS` behaves as
`activation: ALWAYS` with no `enableIf`, a disabled entry for it has no effect, and its
`hostRequirements` are not read (§4 item 4).

**Resolving entries (step 3, §3.2.1).** An entry's name refers to the first `jobEnvironments`
entry of that name if there is one, and is then never resolved against the attachments; else to
the attachment of that name (item 1). An enabled entry that names nothing is an error if it is
required, at its `environment`: "names Environment 'X', which is not a jobEnvironments entry of
the Job Template, and none of the attached Environment Templates (EnvironmentTemplate[0],
queue/other.yaml) defines it. ..." (item 2); an optional one has no effect and is recorded in
`optional_entries_not_found`. An enabled entry naming an Environment two or more attachments
define is an error, "names Environment 'Q', which 2 attached Environment Templates define
(EnvironmentTemplate[0], EnvironmentTemplate[1]); an entry must match exactly one (Template
Schemas §3.2.1 item 3).", which stops the Step; a disabled one refers to each of them, declining
each `BY_DEFAULT` one and an error for each `ALWAYS` one (item 3). An entry's `parameters` for an
attachment that declares none, including one from a document that does not list `ENV_PARAMS`, are
an error (constraint 5), whatever `required` says.

**Unreachable attachments (§3.2.1 items 3 to 5).** An attachment named like a `jobEnvironments`
entry (item 4), or like another attachment (item 3), is reached by no enabled entry, so none can supply
its parameters; nor is any attachment to a Job Template that does not list `ENV_PARAMS`, which has
no `environment:` entries (§3.2 item 3), whatever its name: "Environment 'X' is attached to a Job
Template that does not list ENV_PARAMS, so no 'environment:' dependency can reach it (Template
Schemas §3.2 item 3), and it has parameters without a default that no Step can supply: P. ...".
One with `activation: ALWAYS` or `BY_DEFAULT` and parameters without a `default`
is one error at `<document> -> environment -> envParameterDefinitions`, naming the parameters and
why it applies, when it applies to some Step that is not stopped, rather than a constraint 7
error for each Step with advice no entry can follow; one with `ON_REQUEST` applies to no Step. An
attachment named like a `stepEnvironments` entry of a Step (item 5) is reached by that Step's
entries by no name (constraint 2), so its missing parameters are an error at that Step, "cannot
supply the parameters without a default of Environment 'X' (EnvironmentTemplate[0]): P. ...", and
other Steps reach it as usual. Constraint 7 for the other attachments is one error per Step, apart
from the `jobEnvironments` entries', with the reason "every attached Environment with activation ALWAYS,
each one with activation BY_DEFAULT that the Step does not decline, and each one with activation
ON_REQUEST that the Step requests; Template Schemas §3.2.1". Job creation reports no warning for
an attachment named like a `jobEnvironments` entry or a `stepEnvironments` entry, the conditions
§3.2.1 items 4 and 5 say an implementation should warn of;
[check_environment_templates](#check_environment_templates) does.

**Deciding the attached Environments (steps 4, 6 to 8).** An attached Environment is decided
exactly as a `jobEnvironments` entry is: its `activation` and the Step's entries (step 4), then its own
`enableIf` and `exclusiveGroup` through `decide_job_environments` (step 6), each with its own
document's `ENV_PARAMS`, so the first Environment of a group in the Job's Environment order, an
attachment before any `jobEnvironments` entry, takes it. A superseded one's `enableIf` and
`hostRequirements` are evaluated only to report their errors, an `enableIf` no Step evaluated is
evaluated once for the Job, and an `ALWAYS` one whose `enableIf` is `false` for a Step is an
error, each under its own profile. The single-layer rule (step 7) counts the attached layers that
a Step enters, named with their document (`'W' (EnvironmentTemplate[0])`), so a clash that exists
only with an attachment is reported. Its `hostRequirements` are resolved with each entering
Step's values and combined with the Step's own (step 8), and a discarded one names its document.
The caller limits apply to its size like any Environment's, and their error names it with its
document, "Environment 'A' (EnvironmentTemplate[0]) size (586 bytes) exceeds caller limit of 400
bytes.", since it can share its name with a `jobEnvironments` entry.

**The result.** Each Step's `environment_statuses` are `Some` when the Job Template or any
attachment lists `ENV_PARAMS`, and list the attached Environments first, with scope `Attached`
and their document; `superseded_by` names a winner by its document too. `Job::entered_job_environments`
reads them, or, with none, lists every Environment of the Job with its document from
`job_environment_documents`. Job creation reports no warnings.

### check_environment_templates

```rust
pub fn check_environment_templates(
    job_template: &JobTemplate,
    attached: &[AttachedEnvironmentTemplate<'_>],
    ctx: &ValidationContext,
) -> Result<Vec<SubmissionWarning>, ModelError>

pub fn known_environment_statuses(
    job_template: &JobTemplate,
    attached: &[AttachedEnvironmentTemplate<'_>],
    ctx: &ValidationContext,
) -> Vec<StepEnvironmentStatuses>
```

The checks of [job creation with attached Environment Templates](#attached-environment-templates)
that need no Job Parameter values, run on a decoded Job Template with the Environment Templates a
scheduler would attach to its submission, in the scheduler's order, before any Job Parameter value
is known (Template Schemas §3.2, last paragraph: a validator given the Environment Templates can
check constraints 5–7 early). It takes the same steps as
[job creation](#environments-and-their-values-env_params), under the Job Template's own context
with the caller limits of `ctx`, each attachment under its own profile, with one rule for every
field job creation evaluates. What is known before the Job is created is `Job.EnvNames`, the
combined Job's, the attached Environments' names first (§7.4.1 step 1), which the documents
decide; `Step.Name`; and each Step's *known scope*: its TEMPLATE scope as far as it is known, with
`Job.EnvNames` (with `ENV_PARAMS`), `Step.Name` (with `EXPR`) and, in order, each of its `let`
bindings that reads only what the scope holds, evaluated as job creation evaluates it. A field that
reads only what is known (a literal reads nothing) is evaluated by job creation's own evaluator or
resolver, with job creation's message and path; a field that reads anything else, a Job Parameter
or `Job.Name` or a value that reads one, is left to job creation, except that an `enableIf` there
takes what template validation knows of it (§7.6 rule 5), with the list known. So:

- labels, then the Job Parameter definitions: as at job creation, the first label that could not
  name its document is a `DecodeValidation` error, before any other check, and definitions that do
  not merge across the documents (§1.2.1) are its `Compatibility` error;
- before any Step, in job creation's order (Error order, Validation): the resolved-value checks of
  the carried-forward fields (action `timeout`, `cancelation` and `notifyPeriodInSeconds`,
  `variables`, embedded-file `data`, `command` and `args`, and the `let` bindings, of the Steps,
  the `jobEnvironments` entries and the attachments), then the Environments' literal `default`s as
  at job creation. The carried-forward checks are template validation's format-string checks
  (pass 8), which job creation runs again with values, run again over each attachment and the Job
  Template with `Job.EnvNames` known and every other value as template validation has it, so a
  value the list makes invalid (an action `timeout` of `{{ len(Job.EnvNames) - 3 }}` with one
  attachment) is the error job creation gives, at its path starting with its document: the
  attachments' first, then the `jobEnvironments` entries', then the Steps'. Each field is
  evaluated once in that re-run: the `jobEnvironments` entries in a pass over the whole Job
  Template, each Step in a pass over a template of that Step alone. The other fields pass 8
  checks (`enableIf`, `hostRequirements`, an entry's `parameters`, `parameterSpace`, and an
  Environment parameter's `default`, checked as at job creation) are left out of it and evaluated
  in their own steps below, as job creation evaluates them;
- each Step, before step 2: its known scope. A `let` binding that reads only what is known and
  fails is the error job creation gives (the carried-forward checks above report it), and, as at
  job creation, it leaves the Step uninstantiable: none of the later steps' errors is reported for
  it, and for the other Steps only the Validation errors and step 2's are. Its own
  `hostRequirements`, when every item reads only the known scope, are resolved by job creation's
  resolver, and its `parameterSpace`, when every range does, each whole, so that its errors and
  which of them comes first are job creation's; a failure there is the abort job creation returns,
  alone. One with an item that reads anything else is left to job creation, a known item beside it
  included;
- step 2: an entry's `enableIf` that reads only the known scope is resolved as at job creation, so
  its error is job creation's; any other is enabled, disabled, or not known, as template
  validation knows it;
- step 3: as at job creation, for an entry known to be enabled;
- step 4: an Environment that an entry not known to be enabled or disabled may name is
  `NotKnown`, unless it is `ALWAYS`. A disabled entry for an `ALWAYS` Environment is reported;
- step 5: a literal value or `default`, and a format-string value that reads only the known scope
  (`{{ len(Job.EnvNames) - 1 }}` below a `minValue`, `{{ Job.EnvNames[2] }}` with two Environments
  of the Job, or a `let` binding of them), are resolved, converted and checked as at job creation;
  any other format string is checked only against the single-expression rule. An Environment
  whose values an entry not known to be enabled may supply gets no values and no constraint 7
  check for the Step;
- step 6: a Step Environment's `enableIf` as an entry's at step 2. An Environment of the Job's own
  `enableIf`, where step 4 leaves the Environment `Entered` for the Step and the `enableIf` reads
  only `Job.EnvNames` and the Step's values for it that are known, is decided by job creation's
  evaluator, with its errors and its `ALWAYS` rule (§4 item 4) reported as job creation reports
  them, and so is a superseded one's that reads only those, only to report its error (§4 item 7); any other is
  what is known of it for the Step, by the rule template validation reads
  (`known_enable_if_for_step`): `true`, not evaluated, where it reads a value of the Step's that is
  missing or a literal that does not convert (§3.2.2 item 2), and not known where it reads a
  format-string value, which may fail to resolve, unless it is known to be `true`; an `ALWAYS` one
  known to be `false` for a Step is job creation's error. The groups are decided by
  `decide_job_environments`, as at job creation, with every document known: an Environment is
  `Entered`, `Disabled` or `Superseded` only when that is certain, and `NotKnown` otherwise. The
  first attachment of a group that is certainly entered takes it, and `superseded_by` names the
  winner only where it is certain. An Environment's own `enableIf` that job creation evaluates
  once for the Job (no Step evaluates it) is evaluated so here too, by job creation's evaluator,
  only where it is certain that no Step evaluates it at job creation (each Step that is not
  stopped certainly does not consider the Environment, or declines it) and it reads nothing but
  `Job.EnvNames` and the Environment's own `Env.*` values; and so is a stopped Step's Step
  Environment's, where it reads nothing but what the Step's known scope binds, its `let` bindings
  unresolved as at job creation. Where that is not certain, job creation's message would be the
  per-Step one, so nothing is reported. An unreachable attachment's parameters without a
  `default` ([Unreachable attachments](#attached-environment-templates)) are reported where it
  applies to a Step that is not stopped, which does not depend on its own `enableIf` (§3.2
  constraint 7): where step 4 alone certainly enters it, it applies, even where step 6 leaves it
  `NotKnown`;
- step 7: the value checks are reported for each Environment certainly `Entered`, and the
  single-layer rule counts the Environments and Step Environments certainly entered, with the
  layer function template validation and job creation share (`wrap_layers_of_documents`), so this
  is its third caller and a clash that exists only with the attachments is reported, including one
  entered because its `enableIf` is not evaluated, as job creation counts it;
- step 8: an Environment's `hostRequirements` (with a document that lists `ENV_PARAMS`), when every
  item reads only `Job.EnvNames` and the Environment's own `Env.*` values, are resolved whole by job
  creation's resolver, for the Steps that certainly enter it and those it is certainly superseded
  for with every value known (§4 item 7: a superseded one's only to report their errors), grouped
  by their values as job creation groups them, where every such Step's values are known, with job
  creation's message; where it is certain that no Step resolves them at job creation, they are
  checked once for the Job as job creation checks them. As for a Step's own, one with an item that
  reads anything else, such as a Job Parameter, is left to job creation, a known item beside it
  included. Then each Step's own known requirements and those of each Environment it certainly
  enters with known values are combined; a Step that names an Environment ambiguously is stopped,
  and combines none.

A Step with an error from steps 2–4 is stopped, as at job creation, and the errors are reported
in job creation's order, in one `ModelValidation`, for `JobTemplate` without an attachment and
`Submission` with one, with paths starting with their document when Environment Templates are
attached, or an abort's own error. The caller limits that measure the created Job (its task count,
and its script and Environment sizes) are not checked; the caller's evaluation budgets apply to
every evaluation, and one with values unresolved (template validation's, for the carried-forward
fields and the `enableIf`s that read a Job Parameter) counts the operations of both branches of an
`if`/`else`. A single-layer or host-requirement error, and the Steps an error says it was evaluated
or resolved for, name only what is certain, so job creation can count or name more (and group the
Steps of a single-layer error differently, at another Step's path), and a constraint 7 error leaves
out the Environments the Step's values are not known for, so job creation's can list more.

So `check_environment_templates` rejects only submissions job creation rejects for every Job
Parameter value. Beyond that it is best effort: its errors are job creation's where it can know
them, and it may report fewer, name fewer Steps, or miss a check job creation makes. One known
gap: a field that reads a Job Parameter and fails for some or every allowed value, a Step `let`
binding (which leaves the Step uninstantiable) or one whose failure aborts job creation (a
`parameterSpace` range, a Step's own `hostRequirements`), hides at job creation, for those
values, the errors it reports later or drops on the abort, which `check_environment_templates`,
which cannot tell, still reports.

On success it returns the warnings, `SubmissionWarning { path, message }`, which display as
`path: message`: the two conditions §3.2.1 says an implementation should warn of (item 4, and item
5, "likewise"), and one more, an optional entry that names nothing (item 2 only says it is
ignored), which job creation records in `optional_entries_not_found`. They come in this order: for each attachment, in attachment order, when the Job Template
lists `ENV_PARAMS` (without it the Job Template has no `environment:` entries that could reach an
attachment, and a submission gets no warning it did not get before the extension, RFC 0010
"Backward compatibility"), one named like a `jobEnvironments` entry, at `<document> -> environment
-> name`: "Environment 'Conda' has the same name as a jobEnvironments entry of the Job Template, so
no 'environment:' dependency of the Job Template can reach it (Template Schemas §3.2.1 item 4)." (item
4), else one named like a `stepEnvironments` entry of some Steps, naming them in a capped list:
"Environment 'E' has the same name as a stepEnvironments entry of Step 'S', so no 'environment:'
dependency of that Step can reach it (Template Schemas §3.2.1 item 5)." (item 5); then, in Step and
entry order, each enabled `required: false` entry that names nothing, at its `environment`:
"names Environment 'Docker', which is not a jobEnvironments entry of the Job Template, and none of
the attached Environment Templates (EnvironmentTemplate[0]) defines it. The entry has 'required:
false', so it has no effect (Template Schemas §3.2.1 item 2).", the entries job creation records in
`optional_entries_not_found`. An attachment that no Step can supply is an error, not a warning
(§3.2.1 items 3 to 5, as at job creation).

`known_environment_statuses` returns the same pass's statuses, per Step, index for index, and
reports nothing, not even a label's error. It leaves out the checks that only report errors and
that no status depends on: the re-run of pass 8, a Step's own `hostRequirements` and
`parameterSpace`, and the checks made once every Step is decided. It still finds a Step's errors
of §7.4.1 steps 2–4, which stop it, and checks the Environments' definitions as it reads them,
discarding their errors. Every
Environment a stopped Step considers, and each of its Step Environments, is `NotKnown`, since the Step has no fixed set; an `ON_REQUEST` Environment
is listed for a Step that may request it, and `optional_entries_not_found` lists the entries known
to name nothing. Where it gives a status other than `NotKnown`, a Job created from the same
documents gives the Step that status. With no attachments it describes a Job with none. A
submission that passes `check_environment_templates` can still be rejected at job creation, for a
field that reads a value not known before then (a Job Parameter, `Job.Name`, or one that reads
them), a `hostRequirements` or `parameterSpace` with such an item, a field evaluated once for the
Job when a Step may evaluate it, or a caller limit; one whose Job is created passes it,
unless `ctx`'s evaluation budgets are exceeded only because an evaluation with a value unresolved
counts both branches of an `if`/`else` (and the other operands a concrete value would skip),
against the operation or memory budget, which job creation, with the value concrete, does not.

### convert_environment

```rust
pub fn convert_environment(env: &template::Environment) -> job::Environment
```

Converts a template environment to a resolved `job::Environment` with an empty
`resolved_symtab`. Takes 1 argument and is infallible. Environment variables and script fields
remain as FormatString (session-scope).

A separate `convert_environment_with_symtab` function accepts an optional `&SymbolTable`
and sets `resolved_symtab` to the symbols of it that the environment's format strings
reference, or to an empty symbol table for `None`.

### evaluate_let_bindings

```rust
pub fn evaluate_let_bindings(
    bindings: &[String],
    symtab: &SymbolTable,
    library: Option<&FunctionLibrary>,
    path_format: PathFormat,
    memory_limit: Option<usize>,
    operation_limit: Option<usize>,
) -> Result<SymbolTable, ModelError>
```

Evaluates `"name = expression"` bindings sequentially. Each binding sees the results of
all prior bindings in the same block. Returns a new symbol table with the binding results
added.

The `library` parameter is optional (pass `None` for template-scope bindings that don't
need host functions). `path_format` controls path construction behavior.
`memory_limit` / `operation_limit` bound each binding's evaluation
(`CallerLimits::max_eval_memory_bytes` / `max_eval_operations`); `None`
uses the spec-recommended defaults.

## Design Decisions

### Explicit Instantiation (vs Generic Traversal)

The Python library uses `instantiate_model()` which generically traverses Pydantic models
via metadata to find and resolve FormatString fields. The Rust crate uses explicit conversion
methods on each type instead. This is more verbose but:

- Makes template-scope vs session-scope distinction explicit and compiler-verified
- Avoids runtime reflection or trait object overhead
- Makes it clear which fields are resolved at which phase
- Allows different resolution strategies per field (e.g., host requirements resolve
  FormatStrings to f64, while step names resolve to String)

### Merged Constraint Validation

When multiple templates define the same parameter, constraints are merged (intersection for
allowedValues, most restrictive for ranges). The merged constraints are validated for
consistency — e.g., if the intersection of allowedValues is empty, or if the merged
min > merged max, that's an error. This catches conflicts that individual template
validation wouldn't find.

### Path Normalization Without Filesystem Access

`normalize_path_str` performs pure path normalization (resolving `.` and `..` components)
without filesystem access. This is important because:
- Templates may reference paths that don't exist yet
- The crate should be usable in environments without filesystem access
- Path mapping (for cross-platform execution) happens at session time, not job creation time
