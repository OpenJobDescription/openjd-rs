# openjd-expr Crate Architecture

## Role in the Workspace

`openjd-expr` is the foundation crate in the openjd-rs workspace. It implements the
OpenJD Expression Language (the EXPR extension from RFC 0005) and the format string
interpolation mechanism from the base specification (§7.3).

```
openjd-cli
  ├── openjd-model
  │     └── openjd-expr    ← this crate
  └── openjd-sessions
        ├── openjd-model
        └── openjd-expr
```

Every other crate depends on `openjd-expr` either directly or transitively. This means
the expr crate must have zero dependencies on the model or sessions crates.

## Why FormatString Lives Here

Format strings (`{{Param.Name}}`, `{{Param.X + 3}}`) are the entry point to expression
evaluation. The `{{...}}` syntax dispatches to either simple dotted-name lookup (base spec)
or full expression evaluation (EXPR extension). Placing `FormatString` in `openjd-expr`
rather than `openjd-model` keeps the evaluation pipeline in one crate and avoids a circular
dependency — the model crate uses `FormatString` in its serde types via re-export.

The Python implementation splits this across `openjd.model._format_strings` and
`openjd.expr`, requiring cross-package imports. The Rust design is cleaner.

## Module Layout

```
src/
├── lib.rs                  Public API re-exports
├── types.rs                ExprType, TypeCode, signature matching
├── value.rs                ExprValue (typed list variants, Float64)
├── symbol_table.rs         Hierarchical SymbolTable
├── format_string.rs        FormatString parsing and resolution
├── range_expr.rs           RangeExpr parsing and indexing
├── path_mapping.rs         PathFormat, PathMappingRule
├── uri_path.rs             URI-aware path operations
├── error.rs                ExpressionError with caret formatting
├── json_escape.rs          JSON string escaping shared by list display and repr_json
├── py_escape.rs            Python literal rendering shared by repr_py and ExprValue::repr_python; is_printable
├── edit_distance.rs        Levenshtein distance for "did you mean?" suggestions (see edit-distance.md)
├── profile.rs              ExprProfile, ExprRevision, ExprExtension, HostContext (see profile.md)
├── default_library.rs      Default FunctionLibrary construction
├── function_library.rs     FunctionLibrary, FunctionEntry, dispatch
├── eval/
│   ├── mod.rs              Re-exports ParsedExpression, EvalBuilder, EvalResult, constants
│   ├── parse.rs            ruff_python_parser integration, AST validation
│   ├── evaluator.rs        AST-walking Evaluator with resource bounds
│   └── op_table.rs         OperatorTable: operator→dunder dispatch and syntax gates (shared by parse + eval)
└── functions/
    ├── mod.rs              Sub-library re-exports
    ├── arithmetic.rs       +, -, *, /, //, %, **, unary +/-
    ├── string.rs           String methods and operations
    ├── path.rs             Path properties and methods
    ├── path_parse.rs       Format-aware path parsing (sep, split, parts, etc.)
    ├── regex/              re_match, re_search, re_findall, re_sub, re_escape, re_split (see regex.md)
    ├── repr.rs             repr_sh, repr_cmd, repr_pwsh, repr_py, repr_json
    ├── list.rs             List operations (sorted, reversed, unique, flatten, etc.)
    ├── math.rs             abs, min, max, sum, floor, ceil, round
    ├── misc.rs             len, fail, range, any, all
    └── conversion.rs       string(), int(), float(), bool(), path(), range_expr()
```

## Public API Surface

### Entry Points

The primary entry point is `ParsedExpression`, which separates parsing from evaluation:

```rust
let parsed = ParsedExpression::new("Param.Frame * 2 + 1")?;

// Inspect parse metadata
parsed.accessed_symbols  // {"Param.Frame"}
parsed.called_functions  // {}
parsed.local_bindings    // {}

// `ParsedExpression` is immutable — it represents a pure parsed AST plus
// metadata. Resource-usage metrics (peak memory, operation count) come
// back from evaluation via `evaluate_with_metrics(&symtabs)`, which
// returns an `EvalResult { value, peak_memory, operation_count }`.

// Simple evaluation (single symbol table, default config)
let value = parsed.evaluate(&symtab)?;

// Configured evaluation — custom library, limits, path format
let value = parsed
    .with_library(&custom_lib)
    .with_memory_limit(50_000_000)
    .with_operation_limit(1_000_000)
    .with_path_format(PathFormat::Posix)
    .evaluate(&[&job_params, &let_bindings])?;

// Evaluation with resource-usage metrics
let result = parsed
    .with_memory_limit(50_000_000)
    .evaluate_with_metrics(&[&symtab])?;
// result.value, result.peak_memory, result.operation_count
```

`ParsedExpression::new` parses once and exposes symbol/function metadata for validation.
Any `with_*` call produces an `EvalBuilder` that captures configuration and
defers symbol-table binding until its terminal `.evaluate(&symtabs)` (or
`.evaluate_with_metrics(&symtabs)`). This covers the use cases that the Python
implementation handles via optional keyword arguments on `ParsedExpression.evaluate()`
— library, limits, and path format are all configurable per-evaluation without re-parsing.
Path mapping rules
live on the function library (obtained via `FunctionLibrary::for_profile` with an
`ExprProfile` whose `host_context` is `HostContext::WithRules(...)`) rather than
the evaluator.

The `accessed_symbols` set also enables dependency analysis between expressions. By
comparing which symbols one expression writes (via let bindings or parameter definitions)
against which symbols another expression reads, callers can build a dependency graph
across a collection of expressions. This is the foundation for features like
[topological evaluation ordering](https://github.com/OpenJobDescription/openjd-specifications/discussions/42)
and further extensions such as incremental re-evaluation when a subset of inputs change.

### Core Types

| Type | Purpose |
|------|---------|
| `ExprType` | Type system — type codes, unions, generics, matching |
| `ExprValue` | Runtime values — typed list variants, coercion |
| `Float64` | f64 wrapper preserving original string representation |
| `SymbolTable` | Hierarchical variable bindings with dotted paths |
| `ParsedExpression` | Parsed AST with metadata, builder for evaluation |
| `EvalBuilder` | Chained configuration for a `ParsedExpression`'s evaluation |
| `EvalResult` | Value + peak_memory + operation_count |
| `FormatString` | `{{...}}` interpolation with serde integration |
| `FunctionLibrary` | Signature-based multiple dispatch registry |
| `FunctionEntry` | Single overload: signature + fn pointer |
| `EvalContext` | Trait for function impls to access evaluator state |
| `PathFormat` | Posix / Windows / Uri |
| `PathMappingRule` | Source→destination path transformation |
| `RangeExpr` | Parsed integer range expression |
| `ExpressionError` | Error with caret-annotated source display |

### Constants

```rust
pub const DEFAULT_MEMORY_LIMIT: usize = 100_000_000;   // 100 MB
pub const DEFAULT_OPERATION_LIMIT: usize = 10_000_000;  // 10M ops
```

## Key Dependencies

| Crate | Purpose | Source |
|-------|---------|--------|
| `ruff_python_parser` | Python expression parsing | crates.io (Astral's `ruff_python_parser` =0.0.23 with the `stacker` feature, exact pin — see [parser.md](parser.md)) |
| `ruff_python_ast` | Python AST types | crates.io (Astral's `ruff_python_ast` =0.0.23, exact pin) |
| `unicode-normalization` | NFKC-normalizes non-ASCII names to match the parser when choosing keyword placeholders | crates.io (requirement `0.1.23`, `std` feature only). Already a transitive dependency through `ruff_python_parser`, which uses it for the same NFKC step; the direct entry uses the same requirement and features and adds no package to `Cargo.lock` |
| `regex` | Host functions' regexes (`get_or_compile_regex`) and `re_escape` (`regex::escape`) | crates.io |
| `regex-automata` | The engine `regex` wraps; the built-in regex functions build its NFAs, lazy DFAs, one-pass DFA, PikeVM and prefilter and drive the lazy DFA one transition at a time, charging the work (see [regex.md](regex.md#search-cost)) | crates.io (requirement `0.4.19`, features `std`, `syntax`, `meta`, `nfa-thompson`, `nfa-pikevm`, `hybrid`, `dfa-onepass`). Already a transitive dependency through `regex`, which enables the same features, so it adds no package to `Cargo.lock`. `Cargo.lock` holds 0.4.19, the version the search cost is proved for, and a test fails if it moves; a downstream build may resolve a newer one |
| `regex-syntax` | Regex parsing for validation and cost estimates | crates.io (requirement `0.8.12`; `Cargo.lock` holds 0.8.12, the version whose literal extractor the prefilter charge bounds, and a test fails if it moves; a downstream build may resolve a newer one; see [regex.md](regex.md#literal-prefilters)) |
| `xxhash-rust` | Fast hashing (internal) | crates.io |
| `serde` | Serialization (FormatString, PathMappingRule) | crates.io |

The ruff parser is consumed through the crates Astral publishes from the ruff monorepo,
not the `rustpython-ruff_*` republish. See [parser.md](parser.md) for the rationale
behind choosing ruff over rustpython-parser, and why not the rustpython-ruff crates.

## Design Constraints (from the specification)

1. **No filesystem or network access** — expressions are pure computations
2. **Memory-bounded** — configurable limit, tracked per-value
3. **Operation-bounded** — configurable limit, proportional to work done
4. **Deterministic** — same inputs always produce same outputs
5. **No user-defined functions** — only the built-in library
6. **Backward compatible** — base spec format strings work unchanged
7. **Fail-fast errors** — type mismatches caught at validation time via unresolved values
8. **Reuse existing Python parsers** — ruff_python_parser for Rust
