# openjd-for-js — ECMAScript/WebAssembly Bindings for OpenJD

> **Status: experimental.** The `openjd-for-js` crate is under active
> development and is not published to crates.io or to npm. The JS surface,
> the underlying Rust API, the WASM package layout, and the build pipeline
> may all change without notice. Not recommended for production use.

## Overview

`openjd-for-js` provides ECMAScript bindings for the OpenJD Rust implementation (`openjd-rs`), compiled to WebAssembly. It enables spec-compliant template parsing, validation, job creation, expression evaluation, and parameter space expansion in browsers and VS Code extensions.

This is the JS equivalent of the Python bindings (`_openjd_rs` via PyO3) implemented in [mwiebe:openjd-model-for-python:bindings-rs](https://github.com/OpenJobDescription/openjd-model-for-python/compare/mainline...mwiebe:openjd-model-for-python:bindings-rs).

## Motivation

ECMAScript applications that work with Open Job Description templates (e.g., template viewers, editors, CI validators, browser-based tools) need access to spec-compliant validation, expression evaluation, and job creation logic. Without authoritative bindings, JS implementations must:

- Reimplement spec logic in ECMAScript, risking divergence from the reference implementation
- Handle only a subset of the spec (e.g., missing EXPR extension support for arithmetic, conditionals, function calls)
- Manually track spec changes across two codebases

By compiling the Rust implementation to WebAssembly, consumers get complete, authoritative, and automatically-maintained JS bindings — the same engine that powers the CLI and Python bindings.

**Example use cases:**
- Template viewers that validate and visualize OpenJD templates in the browser
- VS Code/IDE extensions for inline template diagnostics
- CI/CD tools that validate templates without requiring Python or Rust toolchains
- Web-based job submission portals with client-side validation

## Design

### Architecture

```
openjd-rs/
├── crates/
│   ├── openjd-expr/          ← Expression engine (Rust)
│   ├── openjd-model/         ← Template model (Rust)
│   ├── openjd-sessions/      ← Runtime sessions (Rust, not exposed to JS)
│   └── openjd-for-js/        ← WASM bindings crate — all JS concerns collocated
│       ├── Cargo.toml        ← Rust crate manifest
│       ├── package.json      ← npm manifest ("openjd-for-js"); main/types are index.js/index.d.ts
│       ├── package-lock.json
│       ├── index.js          ← package entry point; wraps pkg/ (see Package Entry Point)
│       ├── index.d.ts        ← types for index.js (re-exports pkg/'s types)
│       ├── vitest.config.ts  ← JS test runner config
│       ├── src/              ← Rust sources
│       │   ├── lib.rs         ← Module registration
│       │   ├── expr.rs        ← Expression engine bindings
│       │   ├── model.rs       ← Model bindings (decode, job, etc.)
│       │   └── errors.rs      ← Error type bindings
│       ├── tests/            ← Rust (rlib) integration tests
│       ├── js-tests/         ← JS-side integration tests (vitest)
│       └── pkg/              ← wasm-bindgen output (gitignored)
```

### Build Pipeline

```
Rust source → cargo build --target wasm32-unknown-unknown --release
           → wasm-bindgen --target web → .wasm + .js + .d.ts
           → package in crates/openjd-for-js/pkg/
```

`npm run build` runs both steps. The `.wasm` is not run through `wasm-opt`
yet; see [Size Budget](#size-budget).

### Package Entry Point

`index.js` is the package's entry point. It re-exports everything in
`pkg/openjd_for_js.js` (including the default `init` export), then defines
`evaluateExpression`, `ParsedExpression.prototype.evaluate`, and a wrapped
`FunctionLibrary.withPathMappingRules`. Import the package (or `index.js`),
not `pkg/openjd_for_js.js` directly: on its own, `pkg/` has no
`evaluateExpression` or `ParsedExpression.prototype.evaluate`, although its
`.d.ts` declares them.

It exists because wasm-bindgen 0.2.129 can take an exported Rust struct as an
optional argument (`Option<T>`) only by value. That zeroes the caller's JS
handle, so a `FunctionLibrary` passed to `evaluate` would be used up after one
call, and a later call would silently run without it. A required `&T` argument
is borrowed. So Rust exports, with `skip_typescript`:

| Rust export (JS name) | Called by `index.js` for |
|---|---|
| `ParsedExpression.__evaluate(symbols, options)` | `evaluate` with no `lib` (`undefined` or `null`) |
| `ParsedExpression.__evaluateWithLibrary(symbols, lib, options)` | `evaluate` with a `lib` |
| `__evaluateExpression(expr, symbols, options)` | `evaluateExpression` with no `lib` |
| `__evaluateExpressionWithLibrary(expr, symbols, lib, options)` | `evaluateExpression` with a `lib` |
| `PathMappingRule.__clone()` | copying each rule before `withPathMappingRules`, which takes `Vec<PathMappingRule>` by value |

The public signatures of `evaluate` and `evaluateExpression`, and the
`EvalOptions` type, come from a `typescript_custom_section` in `src/expr.rs`,
so they appear in the generated `pkg/openjd_for_js.d.ts`. A `lib` that is not
a `FunctionLibrary` throws `expected instance of FunctionLibrary`. A freed
`FunctionLibrary` (or one made with `Object.create(FunctionLibrary.prototype)`)
throws a `TypeError`, `ParsedExpression.evaluate: lib has been freed` or
`evaluateExpression: lib has been freed`, before calling into wasm. Without
that check, wasm-bindgen would throw from inside wasm: one call leaves the
`ParsedExpression` marked as borrowed, so it can no longer be freed, and some
thousands corrupt the wasm heap. Because
`index.js` uses `export *`, the two free functions `__evaluateExpression` and
`__evaluateExpressionWithLibrary` are also exported at runtime, though not in
the types. Neither takes a library by value, so calling them directly is safe
but not supported.

Remove the library wrappers in `index.js` once wasm-bindgen supports `Option<&T>`
for exported structs
([wasm-bindgen#4873](https://github.com/wasm-bindgen/wasm-bindgen/pull/4873)).
Keep the argument check in `withPathMappingRules` when they go. An error that
wasm-bindgen throws from inside wasm, such as `array contains a value of the
wrong type` for a wrong-typed element of a `Vec<PathMappingRule>` or `null
pointer passed to rust` for a freed object, leaves the wasm heap inconsistent,
and some thousands to tens of thousands of them corrupt it (`RuntimeError:
memory access out of bounds`). So the check must run in JS, or in Rust as a returned `Err`, not as
a wasm-bindgen conversion error. Calling any method on a freed object, or
passing a freed `SymbolTable` or other object as an argument, has the same
effect; that is a wasm-bindgen limitation this package guards against only
for `lib` and the rules of `withPathMappingRules`.

### Binding Pattern

Each Rust type gets a JS wrapper class using `wasm_bindgen`. The wrapper holds an internal reference to the Rust struct and exposes read-only getters:

```rust
#[wasm_bindgen]
pub struct JobTemplate {
    inner: openjd_model::JobTemplate,
}

#[wasm_bindgen]
impl JobTemplate {
    #[wasm_bindgen(getter)]
    pub fn name(&self) -> String {
        self.inner.name.clone()
    }

    #[wasm_bindgen(getter, js_name = "specificationVersion")]
    pub fn specification_version(&self) -> String {
        self.inner.specification_version.to_string()
    }
}
```

This mirrors the PyO3 pattern used in the Python bindings where `PyJobTemplate` wraps `openjd_model::JobTemplate`.

## Interface Specification

### Functions

#### Template Decoding

| Function | Signature | Description |
|----------|-----------|-------------|
| `decodeJobTemplate` | `(document: string, format?: DocumentType, limits?: CallerLimits, supportedExtensions?: string[]) → JobTemplate` | Parse + validate a job template from a string. `format` defaults to `DocumentType.Yaml` (YAML is a superset of JSON, so this accepts either). `limits` lets the host impose additional caps on top of the spec-defined limits; omit for spec-only behavior. `supportedExtensions` restricts which OpenJD extensions the template may declare; omit to allow every extension `getSupportedExtensions()` lists (`openjd_model::ModelExtension::ALL`, which includes `ENV_PARAMS`), or pass `[]` to disable every extension. Mirrors the Python binding `decode_job_template_str`. Throws on failure. |
| `decodeJobTemplateFromObject` | `(obj: object, limits?: CallerLimits, supportedExtensions?: string[]) → JobTemplate` | Parse + validate from a pre-parsed JS object, skipping string parsing. Mirrors the Python binding `decode_job_template_dict`. |
| `decodeEnvironmentTemplate` | `(document: string, format?: DocumentType, limits?: CallerLimits, supportedExtensions?: string[]) → EnvironmentTemplate` | As above, for environment templates. Mirrors `decode_environment_template_str`. |
| `decodeEnvironmentTemplateFromObject` | `(obj: object, limits?: CallerLimits, supportedExtensions?: string[]) → EnvironmentTemplate` | As above, for environment templates. Mirrors `decode_environment_template_dict`. |

Callers who want non-throwing validation use `try { decodeJobTemplate(...) } catch (e) { ... }` — matching how the Python bindings handle validation errors. There is no separate `validateTemplate` function.

`DocumentType` is a top-level enum with variants `Yaml` and `Json`. Mirrors `openjd_model::parse::DocumentType` and the Python `openjd._openjd_rs.DocumentType`.

`CallerLimits` is a structural type (plain JS object) with optional camelCase keys mirroring `openjd_model::CallerLimits`. Omit or pass `undefined` for spec-only limits. Passing an empty object (`{}`) is equivalent to `undefined`. All fields are optional:

| Field | Type | Description |
|-------|------|-------------|
| `maxStepCount` | `number` | Max number of steps in a job template. |
| `maxEnvCount` | `number` | Max number of environments (job + all step environments combined). |
| `maxStepEnvironmentEntries` | `number` | Max number of `environment:` entries (`ENV_PARAMS`) in one Step's `dependencies`, counted as written: disabled and `required: false` entries count, `dependsOn` and `step` entries do not. Checked at template validation only, so `createJob` ignores it. |
| `maxTaskCount` | `bigint` | Max total task count across all steps (checked after parameter spaces resolve). |
| `maxStepScriptSize` | `number` | Max JSON-encoded size of a step script, in bytes. |
| `maxEnvironmentSize` | `number` | Max JSON-encoded size of an environment of the created Job, in bytes, its `resolvedSymTab` included. |
| `maxTemplateSize` | `number` | Max total template document size, in bytes. Checked before parsing begins. |
| `maxResolvedArgLen` | `number` | Opt-in cap on any resolved string destined for a process argument (action `command`, each argv entry an `args` element produces). §5.1/§5.2 set no spec maximum. |
| `maxResolvedDataLen` | `number` | Opt-in cap on each resolved embedded-file `data` value (§6.1.2 sets no spec limit). |
| `maxEvalMemoryBytes` | `number` | Evaluation memory budget per format-string expression, in bytes. Omit for the spec-recommended 100 MB default. |
| `maxEvalOperations` | `number` | Evaluation operation budget per format-string expression. Omit for the spec-recommended 10 M default. |

`CallerLimits` is exposed as a plain object rather than an exported class: callers construct object literals and reuse them across calls with no `.free()` ceremony. Resolves review finding F4.

`supportedExtensions` accepts the uppercase extension names listed by `getSupportedExtensions()`. The host can pass a subset to disable specific extensions (e.g., omit `"EXPR"` from a browser template-viewer that has no reason to evaluate expressions on untrusted input). Unknown names produce a clear error from the underlying validator. Resolves review finding F8.

| Function | Signature | Description |
|----------|-----------|-------------|
| `getSupportedExtensions` | `() → string[]` | Return the full default extension allowlist, sourced from `openjd_model::ModelExtension::ALL`. The same set used when `supportedExtensions` is omitted. Useful for callers that want to start from the default and remove a specific extension. |

#### Job Creation

| Function | Signature | Description |
|----------|-----------|-------------|
| `createJob` | `(template: JobTemplate, params: Record<string, string>, pathOptions: PathParameterOptions, limits?: CallerLimits) → Job` | Create a fully resolved Job from a template and parameter values. Resolves all format strings, expands parameter spaces. `limits.maxTaskCount` is checked after expansion. `pathOptions` applies to Job Parameters only: `ENV_PARAMS` Environment parameter values evaluate with POSIX semantics (Expression Language §1.2.1), and a PATH value of any form is used as given (Template Schemas §4.5 item 3). `createJob` takes no Environment Templates: it calls the Rust `create_job`, so an enabled `environment:` dependency naming no Job Environment is an error unless it has `required: false`, in which case it has no effect. |
| `preprocessJobParameters` | `(template: JobTemplate, rawValues: Record<string, string>, pathOptions: PathParameterOptions) → Map<string, ExprValue>` | Coerce raw string parameter values to typed ExprValues per the parameter definitions. |
| `mergeJobParameterDefinitions` | `(templates: (JobTemplate \| EnvironmentTemplate)[]) → JobParameterDefinition[]` | Merge parameter definitions from multiple templates per the spec's merging rules. |
| `evaluateLetBindings` | `(bindings: string[], symbols: SymbolTable) → SymbolTable` | Evaluate `let` bindings and add results to the symbol table. |
| `createEnvironment` | `(envTemplate: EnvironmentTemplate, params: Record<string, string>) → Environment` | Create a resolved Environment from a template. |
| `deserializeStep` | `(obj: object) → StepTemplate` | Deserialize a step from a JS object. |

#### Expression Engine

| Function | Signature | Description |
|----------|-----------|-------------|
| `evaluateExpression` | `(expr: string, symbols: SymbolTable, lib?: FunctionLibrary, options?: EvalOptions) → ExprValue` | Evaluate an EXPR extension expression. `lib` is borrowed: the caller keeps it, can pass it to later calls, and frees it. `options` lets the host cap memory and operation use per call; omit to use the built-in defaults. |
| `parseExpression` | `(expr: string) → ParsedExpression` | Parse an expression for repeated evaluation. Throws for an expression over 512 bytes after trimming white space (see [Expression Length](#expression-length)). |
| `getDefaultLibrary` | `() → FunctionLibrary` | Get the default function library (includes builtins like `len`, `str`, `int`, etc.). |
| `getDefaultMemoryLimit` | `() → number` | Report the built-in memory budget (bytes) used when `EvalOptions.memoryLimit` is omitted. Informational only. |
| `getDefaultOperationLimit` | `() → number` | Report the built-in operation budget used when `EvalOptions.operationLimit` is omitted. Informational only. |
| `escapeFormatString` | `(s: string) → string` | Escape `{{` and `}}` in a string for literal use in format strings; a lone `{` directly before `}}` is escaped too, so it cannot join the pair. |
| `parseRangeExpr` | `(expr: string) → number[]` | Parse an IntRangeExpr (e.g., `"1-10:2"`) into an array of integers. |

`EvalOptions` is a structural type (plain JS object) with optional camelCase keys mirroring [`openjd_expr::EvalBuilder`]. Omit or pass `undefined` / `{}` to use the spec-default budgets:

| Field | Type | Description |
|-------|------|-------------|
| `memoryLimit` | `number` | Max bytes of evaluator-heap use. Defaults to `getDefaultMemoryLimit()`. |
| `operationLimit` | `number` | Max operations before aborting. Defaults to `getDefaultOperationLimit()`. |

`EvalOptions` is exposed as a plain object rather than an exported class: callers construct object literals and reuse them across calls with no `.free()` ceremony. Same shape pattern as `CallerLimits`. Resolves review findings F5 and F9.

`ParsedExpression` gains the same optional trailing `options: EvalOptions` argument on its `evaluate(symbols, lib?, options?)` method.

### Classes — Model

#### `JobTemplate`

Read-only. Returned by `decodeJobTemplate`.

| Property | Type | Description |
|----------|------|-------------|
| `name` | `string` | Template name (may contain format strings) |
| `specificationVersion` | `string` | `"jobtemplate-2023-09"` |
| `description` | `string \| undefined` | Optional description |
| `parameterDefinitions` | `JobParameterDefinition[]` | Parameter definitions |
| `steps` | `StepTemplate[]` | Step templates |
| `jobEnvironments` | `EnvironmentTemplate[]` | Job-level environments |
| `extensions` | `string[] \| undefined` | Enabled extensions (e.g., `["EXPR", "TASK_CHUNKING"]`) |

#### `StepTemplate`

| Property | Type |
|----------|------|
| `name` | `string` |
| `description` | `string \| undefined` |
| `dependencies` | `StepDependency[]` |
| `parameterSpace` | `StepParameterSpace \| undefined` |
| `script` | `StepScript` |
| `hostRequirements` | `object \| undefined` |
| `stepEnvironments` | `EnvironmentTemplate[]` |

#### `Job`

Returned by `createJob`. All format strings are resolved.

| Property | Type |
|----------|------|
| `name` | `string` |
| `steps` | `Step[]` |
| `jobEnvironments` | `Environment[]` |
| `parameters` | `Map<string, ExprValue>` |

`Job.enteredJobEnvironments(stepIndex)` returns the Job Environments the Step at that 0-based index
enters, as `{document, environment}[]` (see below). `stepIndex` is a `number`, checked before it
is used: one that is not a whole number naming a Step (negative, fractional, `NaN`, `Infinity` or
past the last Step) throws `step index <n> is out of range for a Job with <m> Steps`, and a value
that is not a `number` (a `bigint` or a string included) throws `step index must be a number`.

#### `Job.toJSON()` with `ENV_PARAMS`

`Job.toJSON()` serializes the Rust `job::Job` with serde, so a Step carries the ENV_PARAMS fields
of `job::Step` (see [job-types.md](../model/job-types.md#environment-parameter-values-env_params)):

- `environmentParameters`, present only for a Step with effective Environment parameter values: a
  list of `{document, environment, values}`, where `document` is `{kind: "JobTemplate"}` and
  `values` is the transport symbol table, one entry per parameter. As for `resolvedSymTab`, each
  `values` entry reaches JS as a `Map` with keys `name`, `type` and `value`, since
  serde-wasm-bindgen delivers a JSON object held as `serde_json::Value` as a `Map`.
- `environmentStatuses`, present exactly when the Job Template lists `ENV_PARAMS`, even for a Step
  that considered no Environment: `{environments, optionalEntriesNotFound}`, where `environments`
  lists every Environment the Step considered, in the Job's Environment order, as
  `{document, environment, scope, status, exclusiveGroup, supersededBy}` (`scope` is `JOB` or
  `STEP`, `status` is `ENTERED`, `DECLINED`, `DISABLED` or `SUPERSEDED`; `exclusiveGroup` and
  `supersededBy` only when set), and `optionalEntriesNotFound` lists the `required: false`
  `environment:` entries that named no Environment as
  `{stepTemplateDependencyIndex, environment}`, where `stepTemplateDependencyIndex` indexes the
  Step template's `dependencies`, left out when there are none. The statuses are the only record
  of the Job Environments a Step enters:
  `Job.enteredJobEnvironments(stepIndex)` lists them as `{document, environment}` objects, in the
  Job's Environment order, every Job Environment for a Step without `environmentStatuses`, and
  throws for an index that names no Step, as above (see [job-types.md](../model/job-types.md#environment-statuses-env_params)).
- `discardedHostRequirements`, present only for a Step with host requirements that resolved to
  nothing and were discarded (Template Schemas §3.3): a list of `{environment, kind, name}`, the
  Step's own first (no `environment`), then each entered Environment's, with `kind` `AMOUNT` or
  `ATTRIBUTE`.
- `stepEnvironments` leaves out a Step Environment whose `enableIf` is `false` for its Step.
- `hostRequirements` is the Step's combined host requirements (Template Schemas §3.3.3), in the
  same `{amounts, attributes}` shape, `undefined` when none are left once the requirements that
  resolve to nothing are discarded (§3.3). A conflict makes `createJob` throw.
- `Job.EnvNames` is a `list[string]` entry of each `resolvedSymTab` that references it.

`decodeJobTemplate` and `decodeEnvironmentTemplate` decode and validate the template-side fields
(`envParameterDefinitions`, `activation`, `hostRequirements`, `enableIf` and `exclusiveGroup` on an
Environment; `step`, `environment`, `required`, `enableIf` and `parameters` on a dependency) when
`ENV_PARAMS` is supported, as it is by default. A document that lists `ENV_PARAMS` must also list
`EXPR` (Template Schemas §1.1 item 3, §1.2 item 3). The `JobTemplate` wrapper has no getter for
them. An `enableIf` is an expression field of type `bool` (§7.6): a template-validation error
carries the field's path, and a list, a map, or an integer above `i64::MAX` that fits `u64` is a
decode error that names `enableIf` and its path (`steps[0] -> dependencies[0] -> enableIf: enableIf
must be ...`).

`createJob` takes no Environment Templates and returns only the Job (see Job Creation), so the
Environments an `enableIf` disables or a group supersedes are left out of
`Job.enteredJobEnvironments(stepIndex)` and the Step's `stepEnvironments`, and its
`environmentStatuses` says why.

#### `Step`

`Job.toJSON()` gives each Step these keys, and no others. A type ending in `| undefined` is that
of a key whose value can be `undefined`; the others always have a value. Each row's type is its
first code span: `string`; `Map` or `Map<...>`; `T[]`, an array of `T`; `{a, b: T}`, an object
with no keys but those (`b` of type `T`); or a type named in this section, an object. A test
(`js-tests/spec_tables.test.js`) reads this table and the `Environment` table, and checks each
row's key, type and `| undefined` against `toJSON()`.

| Property | Type |
|----------|------|
| `name` | `string` |
| `description` | `string \| undefined` |
| `script` | `StepScript` |
| `stepEnvironments` | `Environment[] \| undefined` |
| `parameterSpace` | `{taskParameterDefinitions: Map, combination} \| undefined` |
| `hostRequirements` | `{amounts, attributes} \| undefined` (see above) |
| `dependencies` | `StepDependency[] \| undefined` |
| `resolvedSymTab` | `Map[]`: the transport symbol table, one `Map` per entry, with keys `name`, `type` and `value` |
| `environmentParameters` | `{document, environment, values}[] \| undefined` (see above) |
| `environmentStatuses` | `{environments, optionalEntriesNotFound} \| undefined` (see above) |
| `discardedHostRequirements` | `{environment, kind, name}[] \| undefined` (see above) |

#### `Environment`

The keys of each Environment in a Step's `stepEnvironments` and a Job's `jobEnvironments`, as for
`Step` above.

| Property | Type |
|----------|------|
| `name` | `string` |
| `description` | `string \| undefined` |
| `script` | `EnvironmentScript \| undefined` |
| `variables` | `Map<string, string> \| undefined` |
| `resolvedSymTab` | `Map[]`: as for `Step` |

#### `Action`

| Property | Type |
|----------|------|
| `command` | `string` |
| `args` | `string[]` |
| `timeout` | `number \| undefined` |
| `cancelation` | `CancelationMode \| undefined` |

#### `StepScript` / `EnvironmentScript`

| Property | Type |
|----------|------|
| `actions` | `StepActions \| EnvironmentActions` |
| `embeddedFiles` | `EmbeddedFile[]` |

#### `StepActions`

| Property | Type |
|----------|------|
| `onRun` | `Action` |

#### `EnvironmentActions`

| Property | Type |
|----------|------|
| `onEnter` | `Action \| undefined` |
| `onExit` | `Action \| undefined` |

#### `EmbeddedFile`

| Property | Type |
|----------|------|
| `name` | `string` |
| `type` | `string` |
| `filename` | `string \| undefined` |
| `data` | `string` |
| `runnable` | `boolean` |

#### `JobParameterDefinition`

| Property | Type |
|----------|------|
| `name` | `string` |
| `type` | `JobParameterType` |
| `description` | `string \| undefined` |
| `default` | `ExprValue \| undefined` |
| `allowedValues` | `ExprValue[] \| undefined` |
| `minValue` | `number \| undefined` |
| `maxValue` | `number \| undefined` |
| `minLength` | `number \| undefined` |
| `maxLength` | `number \| undefined` |
| `userInterface` | `object \| undefined` |

#### `StepDependency`

| Property | Type |
|----------|------|
| `dependsOn` | `string` |

#### `StepParameterSpace`

| Property | Type |
|----------|------|
| `taskParameterDefinitions` | `TaskParameterDefinition[]` |
| `combination` | `string \| undefined` |

#### `StepDependencyGraph`

| Constructor | `new StepDependencyGraph(job: Job)` |
|-------------|------|
| `topologicalOrder()` | `string[]` — Step names in dependency order |
| `hasCycles()` | `boolean` |

#### `StepParameterSpaceIterator`

| Constructor | `new StepParameterSpaceIterator(job: Job, stepName: string)` — the tasks of the named step; throws `Job has no step named '<name>'` for an unknown name. A step with no parameter space has one task with no parameters. |
|-------------|------|
| `count` (getter) | `bigint` — Total task count (chunks, for a `CHUNK[INT]` parameter); `0n` for adaptive chunking (`targetRuntimeSeconds > 0`), whose chunk count depends on sizes chosen while running |
| `get(index: bigint)` | `Map<string, string>` — Task `index`'s parameter values as display strings. Throws `Index <n> out of range` for a negative index, one past the last task, and any index under adaptive chunking, which has no random access; throws `Index must be a bigint` for a non-`bigint`. The index is range-checked as a `bigint`, never wrapped modulo 2^64. |
| `names` (getter) | `string[]` — Parameter names |

Counts and indices are `bigint` (`u64`). WebAssembly is a 32-bit target, so a
`usize` count would truncate: `"1-5000000000"` has more values than a 32-bit
`usize` can count, and `1-4294967296` would count 0. Counts and chunk
boundaries are computed in 64 bits end to end (see
`specs/model/parameter-space.md`, "Counts Are 64-bit"), so `count`, the chunk
strings, and the `maxTaskCount` check are exact here too. `Job.toJSON()`
writes integers as JS numbers, so it shows a `defaultTaskCount` up to
2^53 - 1 (`Number.MAX_SAFE_INTEGER`) exactly and throws for 2^53 or more,
as for any such integer in the job.

### Classes — Expression Engine

#### `ExprValue`

| Static Constructor | Returns |
|---|---|
| `ExprValue.string(v)` | String value |
| `ExprValue.int(v)` | Integer value |
| `ExprValue.float(v)` | Float value |
| `ExprValue.bool(v)` | Boolean value |
| `ExprValue.path(v)` | Path value |

| Method | Returns |
|---|---|
| `toString()` | `string` |
| `toJSON()` | `any` — Native JS value |
| `type` (getter) | `ExprType` |

#### `ExprType`

Enum: `String`, `Int`, `Float`, `Bool`, `Path`, `RangeExpr`, `ListString`, `ListInt`, `ListFloat`, `ListBool`, `ListPath`, `ListListInt`

#### `FormatString`

| Constructor | `new FormatString(input: string)` |
|---|---|
| `resolve(symbols: SymbolTable)` | `string` — Resolved string |
| `references` (getter) | `string[]` — Referenced symbols (e.g., `["Param.Frames"]`) |

#### `ParsedExpression`

| Constructor | Via `parseExpression(expr)` |
|---|---|
| `evaluate(symbols: SymbolTable, lib?: FunctionLibrary, options?: EvalOptions)` | `ExprValue` — `lib` is borrowed: the caller keeps it, can pass it to later calls, and frees it. `options` lets the host override the per-call memory/operation caps |

#### `SymbolTable`

| Constructor | `new SymbolTable()` |
|---|---|
| `set(key: string, value: ExprValue)` | `void` — accepts dotted keys, e.g. `set("Param.Frames", ExprValue.string("1-10"))`. Throws if the key would collide with an existing entry of the wrong shape (scalar-vs-subtable). |
| `setString(key: string, value: string)` | `void` — convenience for the common string-parameter case. Same collision semantics as `set`. |
| `get(key: string)` | `ExprValue \| undefined` — returns `undefined` for missing keys or keys that resolve to a subtable. |
| `has(key: string)` | `boolean` — true iff the key resolves to a leaf value. |
| `allPaths()` | `string[]` — every leaf-value path as a dotted string, in lexicographic order. |

Mirrors the Python binding's `__setitem__` / `__getitem__` / `__contains__` / `get` single-dotted-key shape. Resolves review finding F6.


#### `FunctionLibrary`

| Static | `FunctionLibrary.default()` — Built-in functions |
|---|---|
| `withPathMappingRules(rules: PathMappingRule[])` | `FunctionLibrary` — Library with path mapping. `rules` may be any iterable of `PathMappingRule`. The rules are copied, so the caller's `PathMappingRule` objects stay usable. Throws a `TypeError` when `rules` is not iterable (`rules must be an array (or other iterable) of PathMappingRule`), an element is not a `PathMappingRule` (`rules[<i>] is not a PathMappingRule`), or an element has been freed (`rules[<i>] has been freed`), before calling into wasm. Throws when a rule is invalid (a relative source path, or a path longer than 32 KiB) or the rules' trie would pass its size limit; the message names the rule's index |

#### `PathMappingRule`

| Constructor | `new PathMappingRule(sourceOs: PathFormat, sourcePath: string, destPath: string)` |
|---|---|

#### `PathFormat`

Enum: `Posix`, `Windows`

### Error Types

| Error | When thrown |
|-------|-----------|
| `DecodeValidationError` | Structural parse failure (bad YAML/JSON, missing fields, wrong types) |
| `ModelValidationError` | Semantic validation failure (template parsed but violates spec rules) |
| `UnsupportedSchemaError` | Unknown specification version |
| `ExpressionError` | Expression evaluation failure |
| `ExpressionTypeError` | Type mismatch in expression |
| `RangeExprError` | Invalid range expression syntax |
| `FormatStringValidationError` | Invalid format string syntax |

All errors extend ECMAScript's `Error` class with a `.message` property.

### Constants

| Constant | Value | Description |
|----------|-------|-------------|
| `DEFAULT_MEMORY_LIMIT` | `number` | Default memory limit for expression evaluation |
| `DEFAULT_OPERATION_LIMIT` | `number` | Default operation limit for expression evaluation |

## Python Bindings Parity

### Covered (full parity)

- All template decode functions (str and dict variants)
- All job creation functions (createJob, preprocessJobParameters, mergeJobParameterDefinitions, evaluateLetBindings)
- All model types (JobTemplate, Job, Step, Action, Environment, etc.)
- All expression types (ExprValue, FormatString, SymbolTable, FunctionLibrary, ParsedExpression)
- All error types
- Step dependency graph
- Step parameter space iteration

### Not covered (not applicable to browser)

| Python binding | Reason for exclusion |
|---|---|
| `Session` | Requires filesystem, process spawning, OS signals |
| `CancellationToken` | Runtime-only concept |
| `SessionCallbacks` | Runtime-only concept |
| `ActionStatus` / `SessionStatus` | Runtime-only concept |

Sessions are excluded because they manage OS processes and filesystem I/O, which are not available in the browser WASM sandbox. The sessions crate could be exposed in a future Node.js (non-browser) target via wasi or napi.

## Size Budget

Measured on the release build (`npm run build`, wasm-bindgen 0.2.129, 2026-10):

| Component | Raw | Gzipped |
|-----------|-----|---------|
| WASM binary (`openjd_for_js_bg.wasm`, not `wasm-opt`ed) | 6.6 MB | 2.0 MB |
| JS glue code (`openjd_for_js.js`) | 62 KB | 11 KB |
| TypeScript definitions (`openjd_for_js.d.ts`) | 22 KB | 5 KB |
| **Total** | **6.7 MB** | **2.0 MB** |

Sizes are in decimal units (1 MB = 1,000,000 bytes).

The early goal was ~400 KB gzipped for the WASM binary. Running `wasm-opt -Oz`, and
size-focused release settings for this crate, are the open steps toward it.

For comparison: pako (zlib) is ~45KB, js-yaml is ~50KB. The WASM module is larger because it includes the full expression parser (ruff_python_parser for EXPR extension support).

## Browser & Runtime Compatibility

The `.wasm` uses the WebAssembly features Rust enables by default for
`wasm32-unknown-unknown`: bulk memory, multi-value, mutable globals, reference types,
non-trapping float-to-int, and sign extension. The JS glue is an ES module
(`--target web`) that uses `import.meta.url` and BigInt, and `FinalizationRegistry`
when it is present.
The minimum versions below are the first with all of these wasm features, from the
[WebAssembly feature table](https://webassembly.org/features/); the JS features are
no newer than that in each. Edge is not in that table, and its row follows Chrome,
which shares its engine. Only Node.js is tested, in CI on Node 26.

| Environment | Minimum version |
|-------------|-----------------|
| Chrome | 96 |
| Firefox | 79 |
| Safari | 15 |
| Edge | 96 |
| Node.js | 17.2 (tested on 26) |
| VS Code webview | Supported (requires `wasm-unsafe-eval` in CSP) |
| Deno | 1.16 |

In Node.js, pass the `.wasm` bytes to `init({ module_or_path: bytes })` or `initSync`.
A bare `init()` fetches the `.wasm` next to the glue by URL, and Node's `fetch` does not
read `file:` URLs. `js-tests/helpers.js` reads the file and passes the bytes.

### Expression Length

An expression's source may be at most **512 bytes** after trimming white space, against
64 KB in native builds and the Python bindings. For a longer expression, `parseExpression`,
`evaluateExpression`, `FormatString`, and template decoding alike throw an error whose
message contains `Expression source length (N bytes) exceeds maximum allowed (512 bytes in
WebAssembly builds)` (template decoding wraps it in its validation error). The
cap applies to each `{{ }}` interpolation of a format string separately, not to the whole
string, so a template that is valid elsewhere fails here only if one of its expressions is
over 512 bytes.

wasm32 can't spawn the worker thread that native builds parse long expressions on, so the
parser runs on the caller's stack. Each level of its recursion takes a frame on the
WebAssembly engine's call stack, which the module can't grow, and overflowing it throws a
`RangeError` that leaks memory and leaves the module in an inconsistent state. With the cap,
the worst input needs up to about 600 KB of engine stack in Node.js 24 once the module is
warmed up (Node.js 22 and 26 need less), which fits Node's default of 984 KB with about
1.6 times to spare. This holds for
the release build that `npm run build` makes; a debug build needs about twice the stack.
See `specs/expr/parser.md` (Depth Limit, "wasm32") for the measurements. Browsers' own stack
limits, and those of Web Workers, were not measured. `js-tests/expression-length.test.js`
checks the deepest shapes at the cap, at the default stack and, after a warm-up, in a child
process with `--stack-size=720`.

## Usage Example

```js
import init, {
  decodeJobTemplate,
  createJob,
  StepDependencyGraph,
  FormatString,
  SymbolTable,
  ExprValue,
} from 'openjd-for-js';

// Initialize WASM (once, async)
await init();

// Decode and validate
const template = decodeJobTemplate(yamlString);
console.log(template.name, template.steps.length, "steps");

// Create a resolved job
const job = createJob(template, {
  Frames: "1-10",
  OutputDir: "/renders/shot01",
});

// Get execution order
const graph = new StepDependencyGraph(job);
console.log("Execution order:", graph.topologicalOrder());

// Inspect resolved actions
for (const step of job.steps) {
  const action = step.script.actions.onRun;
  console.log(`${step.name}: ${action.command} ${action.args.join(" ")}`);
  console.log(`  Tasks: ${step.taskCount}`);
}

// Resolve a format string manually
const symbols = new SymbolTable();
symbols.set("Param", "OutputDir", ExprValue.string("/renders/shot01"));
const fmt = new FormatString("{{Param.OutputDir}}/frame.####.exr");
console.log(fmt.resolve(symbols)); // "/renders/shot01/frame.####.exr"
```

## Implementation Phases

### Phase 1: Core (MVP for viewer integration)
- `decodeJobTemplate`, `decodeEnvironmentTemplate`, `DocumentType`
- `decodeJobTemplateFromObject`, `decodeEnvironmentTemplateFromObject`
- `JobTemplate`, `EnvironmentTemplate` wrapper types with getters
- Error types
- Build pipeline (cargo + wasm-bindgen; wasm-opt still to do)
- npm package structure

### Phase 2: Job Creation
- `createJob`, `preprocessJobParameters`
- `Job`, `Step`, `Action`, `Environment` wrapper types
- `StepDependencyGraph`
- Requires `Serialize` derives on Rust model types OR wrapper getters

### Phase 3: Expression Engine
- `FormatString`, `SymbolTable`, `ExprValue`
- `evaluateExpression`, `parseExpression`
- `FunctionLibrary`, `PathMappingRule`
- `StepParameterSpaceIterator`
- `parseRangeExpr`

### Phase 4: Polish
- TypeScript wrapper package in `crates/openjd-for-js/`
- Comprehensive tests (port from Python binding tests)
- CI/CD for WASM builds
- npm publishing
- Documentation and examples

## References

- [Python bindings PR](https://github.com/OpenJobDescription/openjd-model-for-python/compare/mainline...mwiebe:openjd-model-for-python:bindings-rs) — Mark Wiebe's PyO3 bindings
- [js-rattler](https://github.com/conda/rattler/tree/main/js-rattler) — Reference implementation for Rust→WASM→JS bindings pattern
- [OpenJD 2023-09 Template Schema](https://github.com/OpenJobDescription/openjd-specifications/wiki/2023-09-Template-Schemas)
- [wasm-bindgen guide](https://rustwasm.github.io/docs/wasm-bindgen/)


## Development Methodology

Based on the proven methodology used to port OpenJD from Python to Rust (see `specs/rust-port-agent-method.md`), the JS bindings will follow the same staged approach adapted for the WASM/JS boundary.

### Stage 1: Conformance Suite + Basic Bindings

**Goal:** Get the JS bindings passing the OpenJD conformance suite via Node.js.

The conformance suite in `openjd-specifications/conformance-tests` exercises template validation and job execution through `openjd check` and `openjd run`. We adapt this for JS:

1. Load the WASM module in Node.js (Vitest test runner)
2. For each conformance test case, call `decodeJobTemplate()` (or `decodeEnvironmentTemplate()`) through the JS bindings, expect throw for check-fail cases
3. Assert pass/fail matches the expected result
4. Grind until 100% conformance suite pass rate

At this stage, the bindings may be rough — the goal is correctness, not ergonomics.

### Stage 2: Port Unit Tests + Quality Evaluation + Refactoring

**Goal:** Comprehensive test coverage and production-quality API surface.

This stage alternates between three activities:

#### 2a. Port Python binding unit tests

Mark's Python bindings (`_openjd_rs`) have 1575 expr + model tests. Port each group to JS:

> Enumerate every group of unit tests in the Python bindings one by one. Create a `TEST_PORT_CHECKLIST.md` with a checklist and track progress. For each group, evaluate how to perform the same equivalent tests against the JS/WASM bindings. Implement those tests in Vitest, revise the JS bindings to pass. Continue until every group is processed.

Key test categories to port:
- Template decode (valid/invalid for every field, every parameter type)
- Job creation (parameter preprocessing, format string resolution, let bindings)
- Expression evaluation (arithmetic, conditionals, functions, type coercion)
- Format string parsing and resolution
- Range expression parsing
- Step dependency graph (topological sort, cycle detection)
- Parameter space iteration (product, associative combinations)
- Error messages (full multi-line assertions with caret indicators)

#### 2b. Quality evaluation

Repeated evaluation prompts comparing JS bindings against Python bindings and specs:

> Go through each class in the Python bindings (`rust/src/model/`, `rust/src/expr/`), and compare to the corresponding JS binding. Check: Are all methods exposed? Are return types equivalent? Are error messages identical? Make a checklist, enumerate findings, and produce a report.

> Go through the OpenJD specifications in `wiki/` and compare to the JS bindings. Check: Is every specified behavior testable through the JS API? Are there any spec requirements that the JS bindings cannot express?

#### 2c. Refactoring based on findings

Address findings from quality evaluations. Common patterns:
- Missing methods on wrapper types
- Type mismatches at the WASM boundary (e.g., `u32` vs `number`)
- Error messages truncated or reformatted during serialization
- Memory leaks from un-freed WASM objects

### Stage 3: Overall Quality Assurance

**Goal:** High confidence in correctness, completeness, and usability.

Repeated application of evaluation prompts through different lenses:

#### JS vs Python parity

> Compare every public function and class in the Python bindings to the JS bindings. For each one: Is it present? Does it have the same signature? Does it produce the same output for the same input? Document any intentional differences and their rationale.

#### JS vs Spec compliance

> Go through the OpenJD 2023-09 Template Schema specification section by section. For each requirement, identify the JS binding function or class that implements it. Write a test that exercises that requirement. Flag any unimplemented or partially implemented requirements.

#### JS-specific quality

> Evaluate the JS bindings for ECMAScript/TypeScript idioms. Are classes using proper getters? Are iterators implementing `Symbol.iterator`? Are errors extending `Error` properly? Are TypeScript types accurate and complete? Is the async initialization pattern correct?

#### Serialization boundary audit

> Audit every value that crosses the Rust→JS boundary via `wasm-bindgen`. For each crossing point: What Rust type is being converted? What JS type does it become? Are there edge cases (empty strings, NaN, Infinity, very large integers, Unicode, null vs undefined) that could cause data loss or type confusion? Write tests for each edge case.

### Quality Criteria

The JS bindings are considered production-ready when:

1. **100% conformance suite pass rate** — All conformance tests pass through the JS bindings
2. **Unit test parity** — Every Python binding unit test has a JS equivalent that passes
3. **Zero known behavioral differences** — Any difference from Python bindings is documented and intentional
4. **TypeScript types are complete** — Every exported function and class has accurate `.d.ts` types
5. **Error messages match** — Error messages from JS bindings are identical to Python binding error messages
6. **Memory safety** — No WASM memory leaks under normal usage patterns
7. **Clean compilation** — `cargo build` produces no warnings, `tsc` produces no errors
8. **All tests pass** — `cargo test` (Rust unit tests) + `vitest` (JS integration tests) all green

## Test Architecture

```
crates/openjd-for-js/
├── tests/               ← Rust (rlib) integration tests for wasm_bindgen wrappers
├── js-tests/            ← JS-side integration tests (run via vitest)
│   ├── conformance/     ← Conformance suite adapted for JS
│   ├── expr/            ← Ported from Python expr binding tests
│   ├── model/           ← Ported from Python model binding tests
│   ├── boundary/        ← WASM serialization boundary edge cases
│   └── memory/          ← Memory leak / lifecycle tests
├── TEST_PORT_CHECKLIST.md
└── vitest.config.ts
```

### Conformance Tests

Load each template from `openjd-specifications/conformance-tests`, call through JS bindings, assert pass/fail:

```js
import { decodeJobTemplate } from 'openjd-for-js';

// For each .json/.yaml in conformance-tests/check-pass/
test('conformance: check-pass/basic-job.yaml', () => {
  expect(() => decodeJobTemplate(readFile('basic-job.yaml'))).not.toThrow();
});

// For each .json/.yaml in conformance-tests/check-fail/
test('conformance: check-fail/missing-steps.yaml', () => {
  expect(() => decodeJobTemplate(readFile('missing-steps.yaml'))).toThrow();
});
```

### Boundary Tests

Test every type crossing the WASM boundary:

```js
describe('WASM boundary: string handling', () => {
  test('empty string', () => { ... });
  test('unicode (emoji)', () => { ... });
  test('unicode (CJK)', () => { ... });
  test('very long string (1MB)', () => { ... });
  test('string with null bytes', () => { ... });
});

describe('WASM boundary: numeric handling', () => {
  test('integer max safe', () => { ... });
  test('integer overflow', () => { ... });
  test('float NaN', () => { ... });
  test('float Infinity', () => { ... });
  test('float negative zero', () => { ... });
});
```

### Memory Tests

Verify WASM objects are properly cleaned up:

```js
describe('memory management', () => {
  test('JobTemplate is freed after going out of scope', () => {
    // Create many templates, verify memory doesn't grow unbounded
  });

  test('SymbolTable entries are freed', () => {
    // Set many values, verify cleanup
  });
});
```

## CI/CD Pipeline

The `openjd-for-js` job in `.github/workflows/ci.yml` runs on ubuntu with Node 26:

1. Install `wasm-bindgen-cli` at `WASM_BINDGEN_VERSION`, which must equal the
   `wasm-bindgen` crate version in `Cargo.lock`.
2. `cd crates/openjd-for-js && npm install`
3. `cargo clippy --release -p openjd-for-js --all-targets -- -D warnings`, for the host
   (which covers the Rust-side tests) and again with `--target wasm32-unknown-unknown`
   (what ships).
4. `cargo test --release -p openjd-for-js` (Rust-side tests; they run on the host).
5. `npm run build`, which runs
   `cargo build --target wasm32-unknown-unknown -p openjd-for-js --release` and then
   `wasm-bindgen --target web --out-dir crates/openjd-for-js/pkg target/wasm32-unknown-unknown/release/openjd_for_js.wasm`.
6. `npx vitest run` (JS-side tests).

The build, test and clippy steps of the workspace jobs pass `--exclude openjd-for-js`,
which is why this job runs the crate's clippy and Rust tests itself. The MSRV
(`cargo check --workspace`) and Documentation (`cargo doc --workspace`) jobs include
the crate, for the host target. CI does not run `wasm-opt` or `npm pack`. The package
is not published.

## Relationship to Other Bindings

```
                    ┌─────────────────────┐
                    │   openjd-rs crates   │
                    │  (expr, model, etc.) │
                    └──────────┬──────────┘
                               │
              ┌────────────────┼────────────────┐
              │                │                │
              ▼                ▼                ▼
     ┌────────────┐   ┌──────────────┐   ┌──────────┐
     │ Python     │   │ JS/WASM      │   │ (future) │
     │ bindings   │   │ bindings     │   │ C/FFI    │
     │ (PyO3)     │   │ (wasm-bindgen│   │ bindings │
     │            │   │  + TS)       │   │          │
     │ _openjd_rs │   │ openjd-for-js    │   │          │
     └────────────┘   └──────────────┘   └──────────┘
```

All bindings share the same Rust core. A bug fix or spec update in the Rust crates automatically propagates to all binding targets on rebuild. The JS bindings should maintain API parity with the Python bindings (minus sessions) so that documentation and examples are transferable between languages.
