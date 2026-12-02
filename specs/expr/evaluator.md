# Evaluator

## Overview

The evaluator is an AST-walking interpreter that evaluates parsed EXPR expressions
against a symbol table, using the function library for dispatch. It tracks memory and
operation counts to enforce resource bounds.

Defined in `eval/evaluator.rs`. The central `evaluate_inner` method is a dispatch
table mapping each AST node type to a dedicated `eval_*` method. Child evaluators
(used by list comprehensions) are created via `child_evaluator()` with resource
counters propagated back via `absorb_counters()`.

## Builder Pattern

Evaluation is configured through builder methods on `ParsedExpression`:

```rust
let parsed = ParsedExpression::new("Param.Frame * 2 + 1")?;

// Simple — defaults for everything
let value = parsed.evaluate(&symtab)?;

// Configured — custom limits, path format, library
let result = parsed
    .with_library(&custom_lib)
    .with_memory_limit(50_000_000)
    .with_operation_limit(1_000_000)
    .with_path_format(PathFormat::Posix)
    .evaluate(&[&symtab])?;

// Configured, with resource-usage metrics
let result = parsed
    .with_memory_limit(50_000_000)
    .evaluate_with_metrics(&[&symtab])?;
println!("Value: {:?}", result.value);
println!("Peak memory: {} bytes", result.peak_memory);
println!("Operations: {}", result.operation_count);
```

Calling any `with_*` method on `ParsedExpression` produces a
`EvalBuilder<'_>` that borrows the parsed expression and captures
configuration. Subsequent `with_*` calls chain on the builder. The terminal
`.evaluate(&symtabs)` takes the symbol tables as an argument and runs the
internal evaluator; `.evaluate_with_metrics(&symtabs)` additionally returns
peak memory and operation count in an `EvalResult`.

Path mapping rules are **not** an evaluator configuration. They are state owned
by the `apply_path_mapping` implementation, which is a closure registered on the
function library when that library is built with
[`FunctionLibrary::for_profile`](function-library.md#for_profile) against an
[`ExprProfile`](../../crates/openjd-expr/src/profile.rs) whose `host_context` is
`HostContext::WithRules(...)`. The evaluator just calls functions; it has no
direct awareness of mapping rules.

Builder methods on `EvalBuilder` (also available as shortcut
methods on `ParsedExpression`):

| Method | Default | Purpose | Notes |
|--------|---------|---------|-------|
| `with_library(&FunctionLibrary)` | `FunctionLibrary::for_profile(&ExprProfile::current())` | Custom function library | Add host-context functions or restrict operations |
| `with_memory_limit(usize)` | 100,000,000 (100 MB) | Memory bound | Tracks all intermediate values; returns `MemoryLimitExceeded` |
| `with_operation_limit(usize)` | 10,000,000 (10M) | Operation bound | Each call=1, list iteration=N, string ops=ceil(len/256), regex compile=64+estimated program size+translation (see [Operation Counting](#operation-counting)) |
| `with_path_format(PathFormat)` | Host native | Path normalization format | Also validates that `Path` values in symbol table match |
| `with_target_type(&ExprType)` | None | Final-result coercion + per-node hint | Operators evaluate operands unconstrained per RFC 0005 (see [Target Type Propagation](#target-type-propagation)) |

The underlying `Evaluator` struct is crate-private. Keyword renames and
expression source text for error messages are wired up automatically by
`EvalBuilder` using fields already on `ParsedExpression`, so
downstream callers never have to set them.

## Resource Bounding

### Memory Tracking

Every `ExprValue` created during evaluation is tracked:

```
create value → _track(value)     → current_memory += value.memory_size()
                                   peak_memory = max(peak_memory, current_memory)
                                   if current_memory > limit → error

consume value → _release(value)  → current_memory -= value.memory_size()
```

The `dispatch` method centralizes this: it releases input values, calls the function
implementation, and tracks the output value. This keeps function implementations pure
(values in, value out) with memory tracking handled by the evaluator.

Compiled regex patterns cached by the evaluator are also charged to the memory
budget.  Each cached entry charges an estimate of the compiled regex's heap,
at least `REGEX_SIZE_LIMIT` (1 MiB) and more for a pattern that compiles to a
larger program, plus the pattern string length.  The cache is capped at `MAX_REGEX_CACHE_ENTRIES` (32) entries;
patterns compiled after the cap is reached, or whose charge would not fit the
memory budget, are used once and discarded without a persistent memory charge.
See the [Regex Cache](#regex-cache) section below.

### Operation Counting

Every function call increments the operation counter:

| Operation | Cost |
|-----------|------|
| Function/operator call | 1 |
| List iteration (comprehension, sorted, etc.) | +N (element count) |
| String processing | +ceil(len / 256) |
| Regex compile (cache miss, cached or not) | +64 + max(min(program units, 65,536), compiled pattern length) + the translation (see [Translation Cost](#translation-cost)) |

The proportional costs prevent DoS via large strings or lists — a million-element list
comprehension costs 1M operations even if each iteration is trivial.

Each regex cache miss charges the compile's estimated cost before compiling,
including compiles that are not retained (past the entry cap or the memory budget);
cache hits charge nothing for the compile. The estimate counts the program the
pattern compiles to, so counted repetition is charged for every copy it compiles:
`(?:a{100}){100}` is 15 characters and charges 64 + 10,101 operations. See
[Compile Cost](#compile-cost).

The operation counter and the projected memory of `check_memory` saturate at `usize::MAX`
rather than wrap, so a value there may stand for a larger true count, and it is treated as
over every limit, `usize::MAX` included (`over_budget`). This matters on 32-bit targets
(wasm32), where a charge by a range of 2^32 or more values saturates: without the rule, a
limit of `usize::MAX` (4294967295, the largest a JS caller can pass) would admit it, and the
evaluation would try to build the values. A true count of exactly `usize::MAX` is rejected
as well and reported as "at least". That splits the targets at that one count: on 32-bit,
`sum(range_expr('1-4294967293'))` charges exactly 4294967295 and is rejected under a limit
of 4294967295, which a 64-bit target accepts. The rejection errs on the safe side, and only
the largest limit a 32-bit caller can set is affected. The error messages then say "at least": `Expression operation count (at least 4294967295) exceeded limit
(4294967295)`, `Expression memory usage (at least ... bytes) exceeded limit (...)`.

### Depth Limit

In addition to memory and operation counters, the evaluator carries a
`recursion_depth: usize` field that is incremented on every call to
`Evaluator::evaluate` and decremented on return. If the counter exceeds
[`MAX_EXPRESSION_DEPTH`](../../crates/openjd-expr/src/eval/parse.rs) (currently
**64**), evaluation fails with `ExpressionErrorKind::ExpressionTooDeep`.

The evaluator's depth guard catches deep ASTs that slipped past the parse-phase
check — notably long left-associative binop chains like `1+1+1+...+1`, which
the parser-side source prefix scan does **not** flag (the source has no
consecutive `(`/`-` tokens) but which produce a left-leaning BinOp tree of
O(N) height. Without this guard, such inputs recurse through the `eval_binop`
→ `evaluate(&b.left)` chain until the thread's stack overflows and the process
aborts (`std::panic::catch_unwind` cannot recover from a stack overflow).

Child evaluators created for list comprehensions inherit the parent's
`recursion_depth`, so nested comprehensions share the same budget rather than
each having a fresh 64-level allowance.

See also [parser.md § Depth Limit](parser.md#depth-limit) for the source-level
and AST-walker checks that complement this evaluator-side guard.

## Target Type Propagation

The optional `target_type` set via `EvalBuilder::with_target_type` shapes
**two** things:

1. **Per-node hints** — selected nodes use the live target type to choose
   between equally-valid behaviors (e.g., `eval_list` infers the element
   type for an empty list literal `[]` from a `list[T]` target).
2. **Final-result coercion** — after the root node evaluates, the
   `evaluate()` wrapper coerces the value toward the target type via
   [`ExprValue::coerce`](values.md#coerce). With no target type set, this
   step is a no-op.

The propagation rules below come from [RFC 0005 §"Target Type Propagation
Rules"](https://github.com/OpenJobDescription/openjd-specifications/blob/main/rfcs/0005-expression-language.md#expression-evaluation):

| Node | Target type seen by children |
|------|------------------------------|
| `BinOp` (`+`, `-`, `*`, `/`, `//`, `%`, `**`) | Both operands: `None` (unconstrained) |
| `UnaryOp` (`-x`, `+x`, `not x`) | Operand: `None` (unconstrained) |
| `Compare` (`<`, `>`, `==`, `in`, …) | All operands: `None` (unconstrained) |
| `IfExp` (`x if c else y`) | `test`: `None`; `body` / `orelse`: parent target |
| `BoolOp` (`and`, `or`) | All operands: `None` (value-returning — the parent target applies to the returned operand via the node's own result coercion, see RFC 0006) |
| `Call` (function) | Arguments: computed from candidate signatures (arity match + return type matches the caller's target) using the parameter types **as written** — the caller's target filters candidates but is never bound through the return type into the parameters, so a generic like `sorted: (list[T1]) -> list[T1]` evaluates its argument with no target and only the *result* coerces (`sorted([10, 2])` with `list[string]` → numeric sort, then `["2", "10"]`); `None` when there is no caller target, no candidates, or the parameter type is symbolic (see note below) |
| `Call` (method) | Receiver and arguments: `None` (per the RFC pseudo-code; coercion is signature-driven inside `dispatch`) |
| `List` | Elements: element type extracted from `list[T]` parent target; `None` otherwise |
| `ListComp` | Element expr: element type extracted from `list[T]` parent target (same rule as `List`); iter: `None`; conditions: `None` |
| `Subscript` | Value: `None`; index/slice bounds: `None` |
| `Attribute` / `Name` / `Constant` | N/A (leaf) |

The "unconstrained" rule is the load-bearing piece: it stops a
`target_type=string` request from collapsing `Param.Count - 1` into
`"100" - "1"` and erroring out — instead, both operands evaluate as
integers, `__sub__` runs in integer land, and the final coercion
converts the resulting `Int(99)` into `String("99")`. RFC 0005 calls
this out by name in its rationale, with the exact same example. The
same rule is why `[10, 20, 30][0]` with `target_type=int` coerces the
subscript's *result* rather than its `list[int]` receiver, and why
`Param.X or "fallback"` with a string target coerces the operand `or`
*returns* rather than the one it discards (issue #291).

This is realized structurally: recursion goes through
`Evaluator::eval_node(node, target)`, which takes the target as an
explicit parameter, applies it to that node's result only (via
`ExprValue::coerce`), and passes `None` to all children by default.
Only the slots the table marks as inheriting or deriving a target
(`IfExp.body`/`orelse`, `List`/`ListComp` elements, `Call` arguments)
forward a non-`None` value. The `target_type` configured on the
evaluator is consumed once, at the root `evaluate` entry point. A node
kind added later is therefore unconstrained-by-default rather than
inheriting the caller's target by accident.

Coercion can change a value's size (`int` → `string`, `list[int]` →
`list[string]`, `range_expr` → `list[int]`), and later releases of the
value use the coerced size. So `eval_node` releases the value at the size
the child tracked it at, coerces, and tracks the coerced value. This is
also the only memory check a materialized `range_expr` gets: `coerce`
runs outside the budget (it is a post-evaluation hook and a public API),
so the `list[int]` is allocated first, capped by `coerce` itself at the
default operation limit's worth of elements, and then tracked, which is
where it is checked against the memory limit.

**Symbolic parameter types unconstrain their position.** `sorted:
(list[T1]) -> list[T1]` constrains its argument to any list type, which
is not a type `ExprValue::coerce` can coerce toward, so the position gets
no target. Dispatch still enforces it: `sorted('abc')` fails with "No
matching signature for sorted(string)" with or without a target, and
`sorted(range(3))` still gets its `range_expr` → `list[int]` coercion.
Only the element type is left open — the part a caller's target could
otherwise have used to reorder the sort.

Three slots deviate from RFC 0005's nominal table, all in favor of
better diagnostics, and all backed by explicit type checks that enforce
the same constraint: `IfExp.test` uses `None` rather than `{BOOL}`
(the explicit check produces "Condition must be a boolean, got X"
instead of a generic coercion failure), subscript indices use `None`
rather than `{INT}` (`Cannot subscript type list[int] with index of type
string`, the message a run gives), and list
comprehension conditions use `None` rather than `{BOOL}` ("List
comprehension filter must be a boolean, got X"). An unresolved test or index of
unknown type (`any`, a type variable) is accepted: a run's value may be one. So
is a union with a member that can be one: for a test, a `bool` (or a member of
unknown type); for an index, an `int` (or a member of unknown type). A
conditional's test of type `noreturn` is rejected ("Condition must be a boolean,
got noreturn"), as it fails every run; a comprehension filter of type `noreturn`
is accepted (see [ListComp](#listcomp-eval_listcomp)).

## AST Node Evaluation

The evaluator dispatches on AST node type:

### Constant (`eval_constant`)
Converts Python literals to `ExprValue`. Preserves the original string representation
for float literals (e.g., `3.14` stores both the f64 and `"3.14"`) for lossless
round-tripping.

### Name (`eval_name`)
Looks up a simple name in the symbol tables (searched in order). Also handles JSON
literal normalization (`null`, `true`, `false`) and comprehension loop variables.

### Attribute (`eval_attribute`)
Handles dotted access like `Param.Frame` or `path.name`. Resolution order:

1. Try the full dotted path as a variable lookup (e.g., `Param.Frame` in symbol table)
2. Try progressively shorter prefixes as variable lookups, with the remainder as
   property access (e.g., look up `Param`, then access `.Frame` as a property)
3. If the base is a value, dispatch to `__property_NAME__` in the function library

This dual-purpose resolution is why `Param.Frame` works as a variable lookup and
`my_path.name` works as a property access, using the same syntax.

Steps 2 and 3 replace the original error with a friendlier one: a failed base
evaluation with a dotted path becomes "Undefined variable 'Param.Frame'" with
a suggestion when the base failed on an undefined symbol (a base that fails on
its value's type, or on a misused member, keeps its own error), and a failed property dispatch becomes "'name' property is not
available for string" (or "is a method, not a property", or "Cannot access
attribute"; the last two, when no type has the property, are `UnknownMember`, and
"Cannot access attribute" for a property only a generic receiver has stays a plain error). Budget errors
and `TypeTooDeep` are not replaced; they propagate unchanged. A replaced
budget error would be a
value error that an enclosing construct may absorb (see
[Speculative evaluation](#speculative-evaluation)), and the memory and
operations were spent regardless.

### Operator dispatch table (`eval/op_table.rs`)

The mapping from Python AST operators to dunder function names — and the
gate list of unsupported operators (bitwise ops, shifts, `@`, `~`, `is`,
`is not`) — lives in a single `OperatorTable` type in `eval/op_table.rs`.
Each operator maps to either a dunder name (`OpSpec::Dunder` /
`CmpOpSpec::Dispatch`) or a gate (`OpSpec::Gated` / `CmpOpSpec::Gated`)
pairing the `SyntaxFeature` that would enable it with its rejection
message. The table has two consumers:

- **Parse time** — `validate_structure` in `eval/parse.rs` consults the
  `*_spec` lookups together with the profile: a gated operator is rejected
  unless `ExprProfile::allows_syntax` grants its feature. This is the
  profile-aware gate and the layer that rejects gated operators today.
- **Eval time** — `eval_binop`, `eval_unaryop`, and `eval_compare` consult
  the `Result`-returning lookups (`binop`/`unaryop`/`cmpop`), which reject
  gated operators unconditionally. The evaluator holds no profile; these
  arms are a defense-in-depth backstop behind the parse gate. When an
  extension first grants an operator feature, the evaluator additionally
  needs profile plumbing (e.g. a table derived from the `FunctionLibrary`)
  and a registered dunder for the operator.

Because both layers read the same table, a future revision or extension
that adds, removes, or remaps an operator changes one table, and the
parse-time and eval-time error messages cannot drift apart. The lookup
matches are exhaustive without wildcards, so a new operator variant
introduced by a `ruff_python_ast` upgrade is a compile error in one file.
Today there is a single baseline table shared by all profiles.

### BinOp (`eval_binop`)
Maps Python operators to dunder function names (via the operator table)
and dispatches through the library:

```
a + b  → __add__(a, b)
a - b  → __sub__(a, b)
a * b  → __mul__(a, b)
a / b  → __truediv__(a, b)
a // b → __floordiv__(a, b)
a % b  → __mod__(a, b)
a ** b → __pow__(a, b)
```

Both operands are evaluated **unconstrained** (per [Target Type
Propagation](#target-type-propagation)), then `dispatch` handles memory
release/track.

### UnaryOp (`eval_unaryop`)
Maps to `__neg__`, `__pos__`, `__not__`. The single operand is evaluated
unconstrained.

Special case: `-<int literal>` is folded into a single negative integer to handle
`INT64_MIN` (-2^63), which cannot be represented as a negated positive literal.

### Compare (`eval_compare`)
Supports chained comparisons (`1 < x < 10`). Maps operators:

```
==  → __eq__       !=  → __ne__
<   → __lt__       <=  → __le__
>   → __gt__       >=  → __ge__
in  → __contains__(container, item)    # note: args swapped
not in → __not_contains__(container, item)
```

An unresolved operand does not short-circuit a comparison. The operands still
go through library dispatch, which matches their types (the constraint of an
unresolved value) against the operator's signatures and returns
`Unresolved(BOOL)` on success, so a pair with no signature — `Param.Name in
[1, 2]` for a STRING parameter, or `Param.N in 'abc'` — is refused at
validation time. Only the value is deferred, not the type check. A chain with
any unresolved link evaluates to `Unresolved(BOOL)` unless an earlier link is
statically `false`.

A chain is its links joined by `and` (2026-02 Expression Language §1.3.6), so
the links after one whose result is unresolved are evaluated speculatively, as
`and` operands after an unresolved one are (see [Speculative
evaluation](#speculative-evaluation)): a run may stop at that link's `false`
before reaching them. A later link that fails with a value error — its operand
fails, or its operands match no signature — is absorbed, and the chain is
`Unresolved(BOOL)` (a name that resolves nowhere is reported instead, as
`Task.Param.I == 5 == strr(1)` is): `Task.Param.I == 5 == len(1)` type-checks, as
`Task.Param.I == 5 and 5 == len(1)` does, and fails only on a run where
`Task.Param.I` is 5. The first link always runs, so its failure is an error. The
carried operand the absorbed link took is released with it.

Chained comparisons short-circuit: `a < b < c` evaluates `a < b`, and only if true,
evaluates `b < c`. The intermediate value `b` is reused. All comparison operands
are evaluated unconstrained (see [Target Type
Propagation](#target-type-propagation)).

Memory accounting: each link hands its two operands to dispatch, which releases
them (see [Dispatch Flow](#dispatch-flow)). When the chain continues, the right
operand is cloned first and the clone is tracked as the value carried into the
next link, so each operand is charged once and released by the link that
consumes it.

Comparison stays in the evaluator (not fully delegated to the library) because the
chaining logic requires control flow that doesn't fit the simple dispatch model.

#### Chained Comparison Memory Management

Each link hands its `left` and `right` to `dispatch`, which releases its inputs.
When the chain continues, `right` is cloned first and the clone is tracked as the
next link's `left`, so the shared middle operand is not re-evaluated. After
dispatch returns, the boolean result is extracted and the dispatch return value
is released. If the comparison is false, `false` is returned immediately
(short-circuit). A link absorbed after an unresolved one (see above) is undone by
the speculation's footprint reset, and the carried `left` it took is released
with it.

```
a < b < c
  │
  ├── left = eval(a), right = eval(b)
  ├── carried = right.clone()
  ├── dispatch("__lt__", [left, right])        # releases both
  ├── result true → left = track(carried)
  │
  ├── right = eval(c)
  ├── dispatch("__lt__", [left, right])        # last link: nothing carried
  └── return true
```

The clone is necessary because `dispatch` consumes (releases) its arguments for
memory tracking, but the chained comparison needs the shared middle operand for
the next pair.

### BoolOp (`eval_boolop`)
`and` and `or` are value-returning with null-coalescing semantics:

- `a and b` → returns `a` if falsy, else `b`
- `a or b` → returns `a` if truthy, else `b`

**Falsy definition:** In the OpenJD expression language, only `null` and `false` are
falsy. `0`, `""`, `[]`, and all other values are truthy. This narrower definition
differs from Python (where `0`, `""`, `[]`, and `None` are all falsy) and was chosen
because treating empty strings and zero as falsy is a common source of bugs in
template expressions — `Param.Name or "default"` should only fall through to the
default when the parameter is genuinely absent (null), not when it happens to be
an empty string.

This enables null-coalescing patterns like `Param.X or "default"` while still
letting `Param.Flag or true` yield `true` when the flag is `false`.

Operands are evaluated unconstrained (see [Target Type
Propagation](#target-type-propagation)): because the operator returns one
of its operands, the parent's target applies to the returned value via
the node's own result coercion — never to the operands themselves, which
would fail on the discarded ones (issue #291, case B).

Up to the first unresolved operand, evaluation is plain short-circuiting. From it
on, the run-time result may be the unresolved operand itself or any operand after
it that evaluation can reach, so a later concrete operand is never returned just
because it would decide the result: at job creation (`Param.*` concrete,
`Task.*`/`Session.*` unresolved) that would return a value run time never
produces, and a value error on it would reject a valid job
(`10 // (Task.Param.I or Param.Z)` with `Param.Z = 0`; resolved-value-limits
item 25). Instead the evaluator collects every value the operator could return.
An unresolved operand of type `T`, when it is **not** the last, contributes per
member of `T` (each union member, or `T` itself):

| Member | `or` returns it as | `or` passes on | `and` returns it as | `and` passes on |
|--------|--------------------|----------------|---------------------|-----------------|
| `nulltype` | — | yes | exactly `null` | no |
| `bool` | exactly `true` | yes (`false`) | exactly `false` | yes (`true`) |
| `any`, a type variable | `any` | yes | exactly `false` or `null` | yes |
| `noreturn` | — | no | — | no |
| any other type `U` | `U` | no | — | yes |

An unresolved **last** operand contributes its whole type (it is returned
whatever its value). A reached concrete operand that decides, or the last one,
contributes itself. Evaluation stops at that concrete operand, and also at an
unresolved operand none of whose members passes on (`Task.Param.I or …`: an `int`
is never falsy) — run time never evaluates anything after it, so nothing after it
is evaluated or charged against the budget here either.

A **nested** `and`/`or` operand (`cond and A or B` parses as
`(cond and A) or B`) whose own result is unknown is not merged into one union
first: it hands its outcome list to the parent (`eval_boolop_outcomes`), and
each outcome is classified for the parent operator — an exact value decides it
or passes on per the falsy rule, a type is classified like an unresolved operand
of that type (or contributed whole when the nested operator is the last
operand). This keeps the fact that the `bool` of `Flag and A` can only be
`false`, which passes `or` on, so `Flag and 1 or 0` → `unresolved[int]` and
`(Flag and Param.F or 1.0) * 2` type-checks; merging first would give
`unresolved[bool | int]` and keep a `bool` member that no run can return.

The result is:

- **concrete** when no operand was absorbed (in this operator or a nested one)
  and every outcome is the same value: a lone reached concrete operand
  (`Task.Param.I and Param.N` → `Param.N`, since an `int` never decides `and`),
  or one exact `bool`/`null` (`Session.HasPathMappingRules and false` → `false`;
  `X or true` → `true` when `X` is `bool`- or `nulltype`-typed — an `any` or
  other-typed `X` may itself be returned, giving a union);
- **the first absorbed error**, re-raised, when no outcome remains and an
  operand was absorbed: every operand before it passes on, so every run reaches
  a failure (`Task.Param.I and fail('x')` reports `x`, not a coercion error on
  `noreturn`);
- otherwise **`unresolved(union of the outcome types)`**, normalized by
  `ExprType::union`: `Task.Param.I or Param.Z` → `unresolved[int]`,
  `Session.HasPathMappingRules and Param.S` → `unresolved[bool | string]` (so
  `(… and Param.S).upper()` type-checks: dispatch accepts a union receiver a
  member of which matches), `Task.Param.O or Param.S` with `O: int | nulltype` →
  `unresolved[int | string]`, `Task.Param.NB and false` with
  `NB: bool | nulltype` → `unresolved[bool | nulltype]`. A boolop with no
  possible outcome and nothing absorbed (every candidate `noreturn`) is
  `unresolved[noreturn]`.

The parent target still applies only to the returned value, through
`eval_node`'s coercion; for a union-typed `Unresolved`, `ExprValue::coerce`
keeps the members that have a rule toward the target
(`Session.HasPathMappingRules or Param.S` with a `bool` target →
`unresolved[bool]`).

Operands after the first unresolved one are evaluated speculatively (see
[Speculative evaluation](#speculative-evaluation)): a value error is absorbed —
run time may never reach the operand, and if it does the evaluation fails there,
so the operand contributes no outcome — and a budget error, or a name that
resolves nowhere, propagates. Every
operand value the result does not carry is released: unresolved placeholders (the
result carries only types), a concrete operand that did not decide, and a decided
concrete operand folded into an `unresolved` union. A nested `and`/`or` that
hands up its outcome list has released everything it evaluated; it is still
evaluated through the same depth bound, caret attachment (`in_node`), and
absorption rules (`speculate`, the generic form of `eval_speculative`) as any
other operand.

### Speculative evaluation

Four constructs evaluate sub-expressions whose failure they may absorb rather
than propagate: the branches of an unresolved-test conditional, the operands of a
boolop after an unresolved one, the links of a chained comparison after an
unresolved one, and the filter and body of a list comprehension
typed over an unresolved iterable or filter. All use one helper, `speculate`
(`eval_speculative` for a single node), which applies three rules. The first two are
`ExpressionError::is_independent_of_values` (see
[error-formatting.md](error-formatting.md#expressionerrorkind)):

- A budget error (`MemoryLimitExceeded` / `OperationLimitExceeded`, directly or
  inside a compound error's sub-errors) is never absorbed. The memory and
  operations were spent regardless of what a runtime would skip. It propagates
  immediately: a conditional whose if-branch exceeds the budget does not evaluate
  the else-branch. `TypeTooDeep` (a type past `MAX_TYPE_DEPTH`, see
  type-system.md § Depth limit) is treated the same way: the sub-expression has
  no type, so absorbing it would type the construct from its other parts and
  claim a type a run can contradict.
- A name that resolves nowhere (`UndefinedVariable`, `UnknownFunction` or
  `UnknownMember`, directly or inside a compound error's sub-errors: an
  undefined symbol, an unknown function, or a method or property that no type
  has) is never absorbed either. Whether a name exists
  does not depend on any value, so every run that evaluates the sub-expression
  fails on it; reporting it at template validation loses only templates that
  succeed solely when that sub-expression is skipped. `1 if Param.C else
  strr(1)`, `Param.C or 'a'.uper()`, `[Param.Typo for x in Param.L]` and
  `[x.name() for x in Param.L]` fail `check` (with `Param.C` a `BOOL` and
  `Param.L` a `LIST[INT]` parameter), with the field path and any "Did you
  mean" suggestion of the name.
- Any other value error is absorbed and the live footprint (`current_memory`) is reset to
  what it was before the attempt, because the failed sub-expression's values are
  gone. Peak memory and the operation count keep what the attempt consumed.
  Regex cache entries compiled during the attempt stay cached, so their charge
  survives the reset (see [Regex Cache](#regex-cache)).
  Dispatch also releases a failed call's operands (see
  [Dispatch Flow](#dispatch-flow)); the reset applies regardless of how the
  sub-expression failed.

The caller decides what an absorbed failure means: an `Unresolved` of the other
branch's type, a runtime short-circuit, a compound "both branches fail" error, a
chained comparison that is an unknown `bool` (a run may stop at an earlier
`false` link), or a comprehension that only a run keeping no element survives
(`list[nulltype]`).

The first two rules require that every construct between the failure and
the absorbing one passes the error through unchanged. Two places replace
errors with friendlier ones: [`eval_attribute`](#attribute-eval_attribute)'s
fallbacks and [`eval_call`](#call-eval_call)'s "is a property, not a method"
error for a failed method call. Both leave budget errors as they are. The
first `eval_attribute` fallback reports a dotted path as `UndefinedVariable`
only when its base failed on an undefined symbol (`Param.Typo.Deep`), which
propagates; a base that fails on its value's type (`x.parent.name` with
`x: int`) keeps that error, which is absorbed, and a base that fails on a
misused member (`x.nam.name`) keeps its `UnknownMember`, which propagates.
A property name called as a
method (`x.name()` when no type has a `name` method), a method used as a
property (`x.upper`), and a property no type has (`x.nam`) are
`UnknownMember`, which propagates; a property some other type has (`x.name`
with `x: int`) fails on the value's type and is absorbed.

### IfExp (`eval_ifexp`)
Ternary: `x if condition else y`. Evaluates the condition unconstrained
(see [Target Type Propagation](#target-type-propagation)) and asserts it
is bool-compatible, then evaluates only the selected branch with the
parent target type. When the condition is unresolved, both branches are
evaluated speculatively (see above). When the condition has type `bool` and
both give the same known value (the same type, equal, and for a float the
same text, element by element in a list), that value is the result, and the
other branch's value is released (2026-02 Expression Language, Static Type
Checking via Unresolved Values: `c if U else c` is `c`). The result means `c`,
if the run gives a value: every run either gives `c`, whichever branch it
takes, or fails in the condition, just as `C and fail(x)` alone is
`unresolved[bool]` and not an error. So `1 if (C and fail(x)) else 1` is `1`
before the run, and the run with `C` true fails.
Otherwise the result is an `Unresolved` carrying only a type: the union of
both branch types when both succeed; the other branch's type when exactly
one fails with a value error (a runtime with the condition resolved may
never take the failing branch); a compound error carrying both as
sub-errors when both fail. A budget error or a name that resolves nowhere in
either branch propagates immediately. Because an `Unresolved` result carries
no value, every branch value is then released.

### Call (`eval_call`)
Handles both function calls (`len(x)`) and method calls (`x.upper()`).

Method calls are transformed to function calls via UFCS (Uniform Function Call Syntax):
`obj.method(args)` → `method(obj, args)`.

Function-call arguments are evaluated with targets computed from the
candidate signatures (see [Target Type
Propagation](#target-type-propagation)) — never the caller's own target,
which describes the call's result. Method-call receivers and arguments
are evaluated unconstrained; coercion is signature-driven inside
`dispatch` in both cases.

Rejects:
- Direct dunder calls (`__add__(1, 2)` — use `1 + 2` instead)
- Calling properties as methods (`path.name()` — use `path.name` instead).
  When a method call fails and a property of the same name exists, the
  original error is replaced with "is a property, not a method". When no
  method of that name exists (as for every property in the default
  library), the replacement is `UnknownMember`, a name error that static
  checking reports even in a part a run may skip; when a method of that
  name exists for other types, the call failed on the value's type and the
  replacement is a plain error. Budget errors are not replaced (see
  [Speculative evaluation](#speculative-evaluation)).

### List (`eval_list`)
Evaluates list literals. Validates max 2 nesting levels. Coerces elements when mixed
types are present (int→float, path→string). Empty lists use the target type context
to determine element type.

Without a `list[T]` target, the element types must join under the shared
list-element join (see [type-system.md § List element
join](type-system.md#list-element-join)); otherwise the literal fails with
"List literal contains incompatible types: …", listing each distinct element
type once in first-seen order (`int and string`, `int, float, string, and
path`). The same join decides the concrete list's element type in
`make_list` and the hoisted element type below, so the three evaluation
stages — template validation (all symbols unresolved), job creation
(`Param.*` concrete, `Task.*`/`Session.*` unresolved), and run time (all
concrete) — accept and reject the same combinations.

A literal with any `Unresolved` element hoists to a top-level
`unresolved(list[T])` (`unresolved_list_from_elements`), never a list
nesting an `Unresolved`. `T` is the join of the element types, an unresolved
element contributing its constraint: a concrete empty list `list[nulltype]`
yields to an unresolved `list[int]` sibling (`[[], [Task.Param.I]]` →
`unresolved[list[list[int]]]`), nested lists promote (`[[Param.N],
[Task.Param.F]]` → `unresolved[list[list[float]]]`), and a union element
joins through its compatible members (`[Task.Param.I ** 2, Param.N]` →
`unresolved[list[float | int]]`; `[([] if H else [1]), [Task.Param.S]]` →
`unresolved[list[list[string]]]` through the union's empty-list member). An optional element contributes its
non-null member (`[Task.Param.I if H else None]` → `unresolved[list[int]]`),
so `[I if H else None, S if H else None]` fails as the `int and string`
conflict and its nested form as `list[int] and list[string]` — every value of
either fails at run time. Incompatible elements are the same error as for a
concrete literal, naming each element by the type it contributes. A
concrete `null` element (only a comprehension body can produce one — a
literal rejects `None` first) fails as "Cannot create list from null
elements", the message `make_list` gives the same list at run time.

Memory accounting: each element is tracked as it is evaluated, then released as the
elements are consumed into the list, which is charged as one value (or as a
type-only `Unresolved` placeholder when any element is unresolved). A literal's
footprint is the list, not the list plus every element again. The error returns
before that point (a `null` element, excessive nesting) leave the elements
charged like any failed sub-expression's operands; an enclosing construct that
absorbs the error resets the footprint (see
[Speculative evaluation](#speculative-evaluation)).

### ListComp (`eval_listcomp`)
Evaluates list comprehensions: `[expr for var in iterable if condition]`.

- Single generator only (no nested `for` clauses)
- Creates a local scope per iteration (loop variable doesn't leak)
- Handles unresolved iterables by evaluating the body once with an unresolved loop variable (`any` when no run binds it, below), unless the iterable can only be `[]`
- A filter condition that evaluates to an *unresolved* value on a
  concrete element concludes the same way: per-element inclusion is
  undecidable, so any accumulated elements are abandoned and the
  comprehension concludes as over an unresolved iterable (below), with
  the body's type derived under an unresolved loop variable (evaluating
  the body on a concrete element the runtime filter may exclude could
  raise a spurious value error). The elements before it were evaluated in
  order, and one whose filter is concretely true is kept by every run, so
  a failure of its body is an error (`[x.upper() for x in [1, 2] if x == 1`
  `or Task.Param.C]` fails at every stage). The elements after it are not
  evaluated (`[x.upper() for x in [2, 1] if ...]` fails only at run time):
  evaluating them would cost, at a stage that cannot short-circuit the
  filter, what the run does not. This state — iterable concrete, filter
  unresolved — is exactly what job creation evaluates under when the
  iterable depends on `Param.*` and the filter on `Task.*`/`Session.*`;
  a hard error here would reject templates that both validate and run.
  A filter that evaluates to a concrete non-boolean, or to an unresolved
  value whose type can never be a boolean, on a concrete element is an
  error: that element reaches it on every run. A type that can be a
  boolean is `bool`, `any`, an unconstrained `unresolved`, a bare type
  variable (a type static typing leaves unbound, such as that of a symbol
  bound to one), `noreturn`
  (the filter itself fails the run), or a union with such a member.
- Over a concrete iterable, the results build through `make_list`, which
  applies the shared list-element join; an incompatible pair fails with
  "make_list expected `T` element, got `U`" (`T` the join of the elements
  before it). When any result is `Unresolved` (the body references an
  unresolved symbol on some iterations), the comprehension hoists exactly
  as a list literal does, with the joined element type:
  `[[] if x > 2 else [Task.Param.I] for x in Param.L]` at job creation is
  `unresolved[list[list[int]]]`, and `[[x] if x > 2 else [Task.Param.F] for
  x in Param.L]` is `unresolved[list[list[float]]]` — the types run time
  builds. `[[x] if x > 2 else [Task.Param.S] for x in Param.L]` fails at
  job creation as it does at run time (`list[int]` beside `list[string]`),
  though template validation, typing the body once as a union, accepts it.
- **Result type** (2026-02 Expression Language §1.3.7). A run that keeps
  no element never evaluates the element expression, so nothing types its
  elements: it is the untyped empty list. Every stage follows from that,
  and none rejects a comprehension that a later stage's values let
  succeed:
  - Over a concrete iterable, a run that keeps elements builds from their
    values through `make_list`, as above (`[x if x > 1 else 2.5 for x in
    L]` is `list[int]` or `list[float]`); one that keeps none is
    `list[nulltype]`, with the body neither run nor type-checked
    (`[x for x in [1, 2] if x > 5] + ['a']` is `['a']`).
  - Over an unresolved iterable (or an unresolved filter), the filter and
    body are typed once, under an unresolved loop variable, and the result
    is `unresolved(types::comprehension_list_type(body_type))`:
    `list[T | nulltype]`, where `T` is the body's type without a
    `nulltype` member and a union of list types reads as one list type.
    The list type with a union element type stands for each list a run can
    build, the empty one included (type-system.md § Lists with union
    element types): `[x for x in Param.L]` is
    `unresolved[list[int | nulltype]]`, indexing it gives `int`, and
    `[[] if x > 2 else [Task.Param.S] for x in Param.L]` is
    `unresolved[list[list[string | nulltype] | nulltype]]`.
  - The result is `unresolved[list[nulltype]]`, the only run that can
    succeed, when no run that keeps an element can: nothing is left of
    `T` (the body can only be `null`), `T` is `noreturn`, every form of `T`
    is a list of lists (the comprehension would nest three levels, which
    no value can, 2026-02 §1.2.1; a form holding a type variable, such as a
    `list[list[T1]]` from a signature that leaves `T1` unbound, does not say what
    its values are and does not count), or the filter or body fails to type —
    a type error, a value error on concrete operands, or a filter that can
    never be a boolean. The failure is
    not reported: it surfaces at the
    stage whose values reach it. `[x.upper() for x in Param.L]` passes
    template validation and fails at job creation unless `Param.L` is
    empty. A reference to a name that resolves nowhere — an undefined
    symbol, an unknown function, or a method or property that no type has —
    is reported, at template validation: whether it exists does not depend
    on any value (`[Param.Typo for x in Param.L]` and
    `[strr(s) for s in Task.Param.Names.split(',')]` fail `check`). The typing runs under `speculate`
    ([Speculative evaluation](#speculative-evaluation)), so a budget
    exceedance and a name error still propagate, and its spend is absorbed and its
    footprint reset like an iteration's.
  - The loop variable's type is `types::comprehension_var` of the
    iterable's type: `E` for `list[E]`, `int` for `range_expr`, `any` for
    `any`, and for a union the union of its members' element types (a
    `nulltype` element contributes nothing, and so does a member whose type
    cannot be iterated, `nulltype`, `bool`, `int`, `float`, `string`, `path`
    or a function signature, since a run that takes it fails). An iterable
    that can only be `[]` gives `list[nulltype]` with the body neither run
    nor type-checked (`[x * 2 for x in []]`). An iterable typed as a
    type variable (`T3`), or a list of one (`list[T1]`, as `flatten` of a
    `list[any]` is typed), binds `any`, as `any` does, and so does one
    typed `noreturn`, which fails the run itself.
  - An unresolved iterable whose type is known and cannot be iterated
    (`unresolved[int]` for `Task.Param.I`, or a union of such types),
    whatever expression gives it (a symbol, a `let` name, an attribute, an
    index, a call, an operation), binds the loop variable in no run
    (`ComprehensionVar::NeverBound`), and so does one whose other members
    can only be `[]` (`int | list[nulltype]`). `nulltype` is a type that
    cannot be iterated (a run whose iterable is `null` fails with "Cannot
    iterate over nulltype"), so this covers `int?` and an iterable that can
    only be `null`. The iterable's value is not known, but its type is: an
    operation on values of unknown type is `any` (2026-02
    Expression Language, Static Type Checking via Unresolved Values,
    Operations on Values of Unknown Type), and signatures with the same
    parameters type a call with all their return types
    ([function-library.md § Three-Phase Dispatch](function-library.md#three-phase-dispatch)),
    so a run's value has that type. `eval_listcomp_never_bound` type-checks
    the filter and body with the loop variable `any`, so that a name that
    resolves nowhere in them is reported, and then gives the run's error,
    "Cannot iterate over `T`" (`types::cannot_iterate_error`, the message a
    concrete iterable that cannot be iterated fails with, naming the whole
    type for a union, as in "Cannot iterate over int?"), when no member is
    a list, and `list[nulltype]` otherwise: the value of a run whose
    iterable is the empty list (`int | list[nulltype]`, `list[nulltype]?`).
    The error is located on
    the comprehension, as at run time. It is an ordinary type error, so a
    part of the expression that a run may skip absorbs it
    (`[x for x in Task.Param.I] if Param.C else []` passes `check`). Other
    errors in the iterable are not absorbed.
- Operation count: +1 per iteration
- Each iteration's child evaluator hands its *spend* — memory
  high-water mark and operation count — back to the parent on **every**
  exit, including when the filter or body errors. A failing iteration
  has still spent its memory and operations in this evaluation; if an
  enclosing construct absorbs the error (an unresolved-test conditional
  or boolop) and continues, the parent's counters must include that
  spend, or every absorbed comprehension failure evaluates
  under-metered. The child's *live footprint* is never absorbed: on
  every exit — success, failure, or abandonment, and on every exit of
  the unresolved-iterable path — the parent's `current_memory` is reset
  to its pre-iteration baseline. Nothing the child tracks survives the
  iteration: the body's intermediates and its result are dropped (the
  loop variable's own slot in the temp symbol table is never tracked;
  what `eval_name` tracks is the clone it returns when the body reads
  it), and the element being pushed is charged exactly once, by
  `BudgetedVec`'s pre-check — not a second time through the child's
  footprint, which would shrink the effective limit by one element per
  push. The absorbing construct keeps evaluating on this evaluator, so
  a stale footprint would charge every later allocation for memory
  that is not live.
- The iterable is consumed by the comprehension. The success path
  releases it after the loop; every exit that *abandons* the
  comprehension — an unresolved iterable, a non-iterable value, a
  failing filter or body, a push-time exceedance — resets
  `current_memory` to the footprint captured *before* the iterable was
  evaluated, so an enclosing construct that absorbs the error is not
  charged for a list nothing references.
- Iterates lists without copying and symbolic ranges lazily
- Pre-checks the growing result vector's values and projected capacity against the memory limit

### Subscript (`eval_subscript`)
Handles indexing (`x[0]`) and slicing (`x[1:3]`, `x[::2]`).

- The receiver is not implicitly coerced (2026-02 §2.1.7 and §2.1.8 define
  `__getitem__` for `list`, `range_expr` and `string` only, and §1.3.8 says a
  `path` takes neither; §1.2.4 states the same rule for a method call's
  receiver). `check_subscript_receiver` decides it from the receiver's
  *type*, after the index or bounds are evaluated and before dispatch, by
  matching the first parameter of the library's `__getitem__` signatures of
  the call's arity (two for an index, four for a slice) with the signatures'
  own index and bound types (type variables erased) and no coercion
  (`FunctionLibrary::subscript_takes_receiver`). A concrete receiver and an unresolved one of the same type
  therefore get the same decision and the message a run gives, `Cannot
  subscript type int`, naming the receiver's type as written
  (`FunctionLibrary::subscript_error_message` builds it for both). So a host-context check refuses `path("/a/b")[0]`, a PATH parameter's
  `Param.P[0]` and an INT parameter's `Param.I[0:1]` as a run does. A union
  receiver passes when one member does, and its result is typed from those
  members only, so `X[0]` with `X` an unresolved `path | list[int]` is `int`
  rather than `int | string`: `(Param.P if c else [1, 2])[0].upper()` is
  refused at validation, as every run that reaches it fails. An error the
  dispatch then reports names the narrowed receiver (`Cannot subscript type
  list[int] with index of type string` for `X['a']`). An `any`
  receiver passes because the signatures' type variables match it. A concrete
  `list`, `string` or `range_expr` is left to the dispatch, which decides it by
  the same signatures. The check runs after the index's and bounds' own checks
  (an undefined name, a zero step, an index that cannot be an integer), so a
  subscript with two defects reports those first, for every receiver: a
  concrete path with a zero step gets `Slice step cannot be zero`. It matches
  signatures only and builds no return type, and on refusal it releases the
  operands, as a failed dispatch does. In a comprehension typed over an
  unresolved list, a body that subscripts such a receiver fails to type, so the
  comprehension is `list[nulltype]` (see ListComp) and indexing it is refused
  as always empty: `[x[0] for x in Param.LP][0]` for a `LIST[PATH]` parameter
  is refused at validation, as every run fails.
- Negative indices wrap around (Python semantics)
- Slices return the same type as the input (string→string, list→list). A
  slice with an unresolved receiver, or of a concrete `range_expr` with an
  unresolved bound, is typed by the `__getitem__` signatures, as an index is:
  a `range_expr` slice is `range_expr | list[int]`, since a negative step
  gives a list. A concrete `list[T]` or `string` with an unresolved bound
  keeps its own type when every bound may be an `int` or null (an `int`,
  `nulltype`, `any`, a type variable, or a union with such a member);
  otherwise the slice goes to the dispatch, which refuses `[1, 2][0:Y]` with
  `Y` a `string` as a run with `Y = 'a'` does.
- An unresolved index that cannot be an integer is refused before the
  receiver is checked, with the message a run gives: `Cannot subscript type
  list[int] with index of type string`. A union receiver is named by its
  members that take an index; an `any` receiver, or a union whose members
  all take one, is named as written, and so is a union or `any` index
  (`path | string`), where a run's message gives the one type its value
  has. The test
  assumes the default library's `int` index: a library whose index is
  another type is judged by its signatures for the receiver only.
- Known gap: an unresolved `any` receiver with a bound that cannot be an
  integer (`X[0:Y]`, `Y` a `float`) passes check, though every run fails.
- Out-of-bounds index raises an error; out-of-bounds slice clamps silently
- Indexing a receiver every form of which is the empty list
  (`list[nulltype]`, e.g. `[None for x in L]`, or `[]` with an unresolved
  index), typed `noreturn` by `__getitem__(list[nulltype], int)`, fails on
  every run that evaluates it, and is reported at the index: "Index out of bounds: the list
  is always empty". Indexing a comprehension whose typing absorbed a failure
  (see ListComp) adds it: `[x.upper() for x in Param.L][0]` at template
  validation fails with "..., since a run that keeps an element fails: upper()
  is not available for int ...". A comprehension that no run binds the loop
  variable for keeps no such failure, since no run keeps an element:
  `[1 // 0 for x in (Task.Param.I if C else [])][0]` fails with "Index out of
  bounds: the list is always empty". A `noreturn` element of a list that is not
  always empty (`[fail(m)][0]`) is not reported so. In a comprehension body typed over an unresolved
  iterable or filter, the failure is absorbed like any other, and the
  comprehension is `list[nulltype]` (see ListComp): the index may never be
  evaluated.
- The receiver and the index/slice bounds are evaluated unconstrained (see
  [Target Type Propagation](#target-type-propagation)): the caller's
  target describes the subscript's *result*, so `[10, 20, 30][0]` with
  `target_type=int` must not coerce the `list[int]` receiver or the index
  (issue #291, case A)
- A slice's four operands (receiver, start, stop, step) are tracked and
  released symmetrically. An omitted bound is passed to `__getitem__` as
  a `Null` placeholder, which is tracked when created so that dispatch's
  release of every operand matches. When a concrete list or string with an
  unresolved bound gives its own type (see above), the operands are released before the
  result is tracked. This is a success path, so
  nothing else would reset the memory tracking.

## Dispatch Flow

The `dispatch` method is the centralized point for calling library functions:

```
dispatch(name, args, ast_node)
    │
    ├── Call library.call(name, args, eval_context)
    │   │
    │   ├── Any arg unresolved → infer return type from signature,
    │   │                         return Unresolved(return_type)
    │   ├── Phase 1: Exact non-generic match
    │   ├── Phase 2: Non-generic with coercion (skip receiver coercion for methods)
    │   └── Phase 3: Generic match with type variable binding
    │
    ├── Release input values from memory tracking (on success and on error)
    │
    ├── On success: track output value in memory
    │
    └── On error: attach AST node context for caret formatting
```

The arguments are consumed by the call, so they are released from the
live footprint whether the call succeeds or fails. Releasing on failure
matters because the error may be absorbed by an enclosing construct (see
[Speculative evaluation](#speculative-evaluation)) that keeps evaluating
on the same evaluator: the operands are gone and must not stay charged.
`eval_call` releases its arguments before dispatch for the same reason;
the operator paths (`dispatch_with_node` / `dispatch_with_span`, sharing
`dispatch_released`) do the same. The operation-count check before the
call is the one exit that does not release; it fails only with a budget
error, which is never absorbed.

## Fast Path: Simple Name Lookup

`ParsedExpression::as_name_lookup()` detects expressions that are just a dotted name
(e.g., `Param.Frame`) and returns the name string directly. This bypasses full evaluation
for simple variable substitution, which is the common case for base-spec format strings.

Note that `as_name_lookup` returns the raw dotted name without interpreting it — for
`Param.OutputDir.name` it returns `"Param.OutputDir.name"`, and the caller must determine
that `"Param.OutputDir"` is the symbol table entry and `"name"` is a property access on
it. Most callers will want to use regular evaluation instead.

`as_name_lookup` reads the AST, which keeps no parentheses or comments, so it also returns
`"Param.Frame"` for `(Param.Frame)`. A template without EXPR may use only a bare dotted name
as written (Template Schemas §7.3), so validation without EXPR uses
`FormatString::has_complex_expressions`, which also checks the interpolation's text (see
[format-string.md](format-string.md)).

## Regex Cache

The evaluator maintains a `HashMap<RegexKey, regex::Regex>` that caches compiled
regex patterns across function calls within a single evaluation. The built-in regex
functions (`re_match`, `re_search`, `re_findall`, `re_sub`, `re_split`) call
`EvalContext::get_or_compile_portable_regex`, which checks the cache before validating
or compiling: a hit is neither validated nor charged again. Its entries are keyed
`Portable { pattern, anchored }`, by the pattern as given and whether it is compiled as
`^(?:pattern)` (`re_match`), so `re_match` never finds an entry another function
compiled for the string `^(?:pattern)`. `get_or_compile_regex`, for host functions,
keys its unvalidated entries `Host(pattern)`, which the regex functions never look
up. This avoids recompiling the same pattern when used multiple
times, e.g., in a list comprehension like
`[x for x in items if re_search(x, "shot") != null]`.

The cache is per-evaluation, not global — it is created fresh for each `evaluate()` call
and discarded afterward. Child evaluators (created for list comprehensions) share the
parent's cache via move-and-return: `lend_regex_cache` moves the parent's cache into the
child before each iteration (and before the unresolved-iterable typing pass), and
`absorb_spend_and_reset` moves it back on every exit — success, filter or body error,
non-boolean filter, unresolved-filter bail-out — so patterns compiled in one iteration
are available in subsequent iterations without recompilation.

### Bounding

The cache is bounded by two crate-internal constants in `eval/evaluator.rs`, which are
not part of the public API: `REGEX_SIZE_LIMIT` (1 MiB), the per-regex compiled-program
size limit passed to `RegexBuilder::size_limit` to reject adversarial NFA patterns, and
`MAX_REGEX_CACHE_ENTRIES` (32), the per-evaluation entry cap. With the compile cost
estimate below, they bound the cache and its compiles in four ways:

1. **Entry count cap** — at most `MAX_REGEX_CACHE_ENTRIES` (32) patterns are retained.
   When the cap is reached, new patterns compile normally but are not inserted into
   the cache. They work correctly for the current call but pay the compile cost on
   every subsequent call.

2. **Memory charging** — each cached entry charges its estimated `entry_bytes` (see
   [Compile Cost](#compile-cost)) to the evaluator's memory budget (the same budget
   tracked by `current_memory` and bounded by `memory_limit`). Patterns compiled past
   the cap are *not* charged, since they are not retained. This ensures that
   expressions with many distinct patterns stay within the memory limit rather than
   silently consuming unbounded memory.

3. **Uncached fallback** — when the cache has room but an entry's charge would not fit
   the memory budget (`current_memory + entry_bytes` over `memory_limit`), the regex
   is not cached and not charged: it is compiled, used for the current call, and
   dropped, exactly as past the entry cap. The charge is only projected
   (`check_memory`), so neither `current_memory` nor `peak_memory` includes it. A
   regex that is not retained adds no persistent memory, so the footprint stays
   bounded, and evaluations with a `memory_limit` below one entry (at least 1 MiB)
   still run regex functions, paying the compile on every call, as long as the limit
   leaves room for the parse's projection (see [Translation Cost](#translation-cost)):
   `re_search('a', r'\W')` needs 32,904 bytes.

4. **Operation charging** — every cache miss, including the uncached compiles of (1)
   and (3), charges the compile's estimated `ops` before compiling, so the operation
   budget bounds the number of compiles: each charges at least 65 operations, so at
   most 153,846 run under the default limit of 10,000,000.

### Compile Cost

`functions::regex::regex_compile_cost` estimates what compiling a pattern costs from
its `regex_syntax` HIR, parsed with the same defaults `RegexBuilder` uses. The
evaluator's `get_or_compile_regex` and the `EvalContext` default compile through
`functions::regex::compile_regex`. The evaluator's `get_or_compile_portable_regex`
compiles through `functions::regex::compile_portable_regex`, which validates the
pattern and uses validation's parse for the estimate; the `EvalContext` default
validates (`validate_regex_pattern`) and then calls `get_or_compile_regex`, so it
parses and charges the pattern once more. Both charge before each expensive step, so
a step the budgets can't pay for never starts:

1. 64 plus the compiled pattern's length (in the `EvalContext` default, the pattern's
   own length for validation, then the compiled length for `get_or_compile_regex`), to
   `count_ops`, before parsing. For a built-in function, validation's source checks
   (empty pattern, the `\z` and brace escapes) come first.
2. The AST's memory, 256 bytes per pattern byte, projected with `check_memory` before
   parsing.
3. The translation to HIR, estimated from the AST (see
   [Translation Cost](#translation-cost)): its ranges and class unions to `count_ops`,
   then its memory without the fold walk projected with `check_memory`, then (under
   case-insensitive matching) the fold walk, computed from the AST, to `count_ops`,
   then its memory with the fold walk projected, before translating.
4. The rest of the compile's `ops`, from the HIR, before building the regex.

For a built-in function, the dialect checks on the AST come right after parsing,
before step 3, and those on the HIR right after translating, so a pattern the dialect
excludes is reported as such unless steps 1 and 2 exceed a budget. `re_sub` compiles
its pattern before checking its replacement.

The estimate is in *program units*, roughly one compiled automaton state each:

| HIR node | Units |
|----------|-------|
| Empty, look assertion (anchor, word boundary) | 1 |
| Literal | its length in UTF-8 bytes |
| Unicode class | the UTF-8 bytes of every byte sequence its ranges expand to |
| Byte class | its number of ranges, at least 1 (an empty class such as `[^\s\S]` is a byte class) |
| Capture group | body + 2 |
| Concatenation, alternation | number of children + their units |
| Repetition `{min,max}` | body × `max` + 1 |
| Repetition `{min,}` (including `*`, `+`) | body × (`min` + 1) + 1 |

A bounded repetition compiles a copy of its body for each count up to `max`, so
`(?:a{100}){100}` is 100 × (100 + 1) + 1 = 10,101 units. A pattern that doesn't parse
is one unit: its compile fails at once and reports the error. The walk stops counting
at 65,536 units, past which neither charge below changes, so the part of the HIR it
visits is bounded whatever the pattern. The arithmetic saturates.

From the units, with crate-internal constants in `functions/regex.rs`:

- **`ops`** = `REGEX_COMPILE_BASE_OPS` (64) + max(units, the compiled pattern length),
  where the walk stops counting units at `MAX_REGEX_COMPILE_OPS` (65,536). The base
  pays for building even a one-byte regex. For patterns of 1,000 units or more, other
  than the literal alternations below, a unit took 0.05 to 0.7 µs to compile, against
  0.2 to 0.3 µs per evaluator operation. The cap applies because the regex crate stops
  compiling at `REGEX_SIZE_LIMIT`, so a pattern far past the limit, such as
  `(?:a{65535}){65535}`, still fails with the size-limit error rather than the
  operation limit. The compiled pattern length is never capped: it pays for parsing
  the pattern. The compiled pattern is the one `RegexBuilder` builds, so for
  `re_match` it includes the `^(?:...)` wrapper (5 bytes).
- **`entry_bytes`** = max(`REGEX_SIZE_LIMIT` (1 MiB), the estimated size) + the compiled
  pattern length. The estimated size is min(units × `REGEX_BYTES_PER_COST_UNIT` (160),
  `MAX_REGEX_PROGRAM_BYTES` (3 MiB)) plus a one-pass part. The per-unit figure covers
  the most program heap per unit measured (up to about 145 bytes, for a pattern with
  an inner literal, for which the regex crate also keeps a reverse program of the part
  before the literal). The program cap is those three programs at `REGEX_SIZE_LIMIT`
  each. The compiled pattern length pays for the cache key (the pattern as given, no
  longer than the compiled one). The 1 MiB floor is there because the HIR does not
  show everything a compiled regex keeps: a multi-literal prefilter, which the regex
  crate builds for an alternation of literals or a case-insensitive literal, can hold
  several times what the program does (`(?i)hello|world` held 26,736 bytes for 32
  units), and the floor covers those up to 1 MiB.
- **The one-pass part** is charged when the HIR has an explicit capture group or a
  Unicode word boundary, the patterns for which the regex crate tries to build a
  one-pass DFA (it keeps none when the program isn't one-pass):
  units × byte classes × `REGEX_ONEPASS_BYTES_PER_UNIT_CLASS` (24), capped at
  `MAX_REGEX_ONEPASS_BYTES` (1 MiB, the regex crate's default one-pass size limit). The
  byte classes are estimated from the boundaries the walk sees: each literal byte and
  each byte range of a class splits the 256 byte values, and a word boundary splits
  them at the ASCII word bytes and at 0x80.

What an entry holds is the compiled regex as built: the cache keeps a clone, and a
clone of a `regex::Regex` starts with empty search caches. The search caches a call
grows (the lazy DFAs, up to 2 MiB each by default) belong to that call's clone and are
dropped with it; they are not charged.

`regex::Regex` does not report its heap size, so `entry_bytes` is an estimate, not a
measurement. The constants' doc comments give the measurements they come from.

The estimate does not cover these costs:

- **Literal prefilters.** For an alternation of many literals, the regex crate builds
  a multi-literal prefilter (Teddy, or an Aho-Corasick automaton, which is a DFA for up
  to 500 literals), which `size_limit` does not bound; for at least 3,000 literals it
  builds no program at all, so the operation cap does not bound the compile either.
  For alternations of 65 to 240 literals, a compiled regex held up to about 1,000
  bytes per unit, depending on the literals, and took about 1 µs per unit to compile,
  so past the 1 MiB floor these can be charged less than they cost: 240 literals of
  8 bytes held 1.8 MB, and 240 literals of 80 bytes 19.5 MB. A case-insensitive literal
  builds such a prefilter from its case variants and also compiles slower than it is
  charged: `(?i)aiqvznyonzupemdb` took 315 µs and is charged 112 operations.

### Translation Cost

Translating a pattern's AST to HIR can cost far more than its length suggests: a Perl
class such as `\W` builds a Unicode table of 797 ranges (8 µs, 25 KB), each table item
of a bracketed class is unioned into the class built so far, which sorts it again, and
case-insensitive matching folds a class's cased ranges one codepoint at a time, so
`(?i:[\s\S])` takes about 4 ms. Unmetered, 200,000 copies of `[\w\W]` (a 1.2 MB pattern)
would take 2.7 GB of heap under the 100 MB default. `functions::regex::TranslationCost`
walks the AST, before translating it, and counts:

- **ranges**: each Perl class's table (`\d`, `\s`, `\w` and their negations, read once
  from `regex_syntax`), 8,192 for a Unicode property class, 2 for `.`, and each item of
  a bracketed class (its table, 8 for an ASCII class such as `[:alpha:]`, or 1 for a
  literal or range) twice, for the union and the negation or fold after it, at each
  level of class nesting or set operation it is inside, since each level builds its
  class again;
- **union ranges**: for each bracketed class, its table items (Perl, ASCII and Unicode
  property classes, and nested classes) after the first, times the ranges it holds;
- **fold codepoints**: when a flag turns on case-insensitive matching anywhere in the
  pattern (an `i` before any `-` in a flag group: `(?-i:...)` turns it off and doesn't
  count), the codepoints `regex_syntax` walks to fold the pattern's classes: those of
  each class's merged ranges that contain any codepoint in the simple case folding table,
  each walked whole, since the fold skips a range only when none of its codepoints is
  in the table. So `(?i)[^\W_]` walks the few cased ranges of `\W` and `_`, and `(?i)[\s\S]`, one
  merged range of every codepoint, walks 1,114,112 (`(?i)[^\S\n]` walks 1,113,953). The ranges
  are merged from the AST: each item's ranges (a Perl class's table, every codepoint
  for a Unicode property class, 0x00 to 0x7F for an ASCII class), with the class's own
  negation ignored (the fold comes before it). A nested class, and each side of a set
  operation, is folded on its own first, and a nested class's negation applies before
  the class holding it sees it; since the nested class's case variants aren't computed,
  a class that holds a nested class with cased codepoints (judged before the nested
  class's negation) and anything else walks every codepoint it holds, and so does a
  set operation's side. A class made only of folded classes is folded already
  and is not walked again (negation, union and intersection keep that), so `(?i)[[^b]]`
  walks 1. A set operation's result is taken as the union of its sides, a superset. A
  Unicode property class outside brackets counts as every codepoint. ASCII and Unicode
  property items are also folded on their own; the range charge covers that. The cased
  codepoints are those in `regex_syntax`'s simple case folding table, found once per
  process by folding each codepoint on its own (about 70 ms in an optimized build), so
  the charge doesn't depend on the Unicode version of the Rust toolchain;
- **classes**: the bracketed classes, nested ones included, and the Unicode property
  classes outside brackets, for the fold memory cap.

The translation is charged `2 × (ceil((ranges + union ranges) / 16) + ceil(fold
codepoints / 8))` operations at each charged parse, for the two translations of an
evaluator miss (validation, and `RegexBuilder`); the `EvalContext` default parses three
times and charges twice. Each charged parse also projects `len × (256 + 256)` bytes for
the AST and HIR, plus 40 per range, plus 16 per fold codepoint, at most 4,096 times the
number of classes. A charged parse projects 256 bytes per pattern byte before parsing
and at least 512 before translating, so under the default 100 MB limit no pattern over
about 390 KB is parsed, and none over about 195 KB is translated, whatever it contains.
The constants' measurements are on `REGEX_CLASS_RANGES_PER_OP` and the constants beside
it. So 200,000 copies of `[\w\W]` are refused before parsing (an AST projection of
307 MB), and 2,000 copies before translating (261 MB).

The `regex_cache_bytes` counter tracks the total charge from cached entries. It moves
together with the cache: `lend_regex_cache` and `absorb_spend_and_reset` transfer both,
and the child's `current_memory` (copied from the parent) already includes the charge.

The cache is cumulative for the whole evaluation, but footprint resets (comprehension
iteration and abandonment exits, absorbed speculative failures) drop transient values.
To keep the cache's charge live across every reset, each reset baseline is captured *net*
of the regex charge (`footprint_baseline` = `current_memory - regex_cache_bytes`), and
each reset restores `baseline + regex_cache_bytes` as it stands at reset time
(`reset_footprint`). Entries cached after the baseline therefore stay charged, and
entries cached before it are counted exactly once. `absorb_spend_and_reset` reclaims the
cache and its bytes from the child *before* resetting, so the reset sees the child's
additions. Without this, a reset would uncharge resident entries, later cache hits would
be free, and an expression could hold up to `MAX_REGEX_CACHE_ENTRIES` regexes while
reporting the footprint of one.

## Divergence from Python

The Rust evaluator uses the same algorithmic structure as the Python `Evaluator` class.
Key differences:

1. **Builder pattern** — Python uses constructor arguments; Rust uses a builder for
   clearer configuration.
2. **Centralized dispatch** — The Rust `dispatch` method handles memory release/track
   around every function call. Python does this inline in each eval method.
3. **EvalContext trait** — Function implementations access evaluator state through the
   `EvalContext` trait rather than receiving the evaluator directly. This prevents
   function implementations from calling evaluation methods, enforcing the separation
   between evaluation control flow and function logic.
4. **Typed list variants** — The evaluator constructs typed list variants directly,
   avoiding the overhead of wrapping each element in a tagged `ExprValue`.
5. **List comprehension result type** — The Python `expr` branch of
   `openjd-model-for-python` takes a comprehension's element type from its first
   result and makes an empty result `list[nulltype]`. The Rust evaluator also makes an
   empty result `list[nulltype]`, but types a non-empty one by the list-literal join
   of all its results (`[x if x > 1 else 2.5 for x in [2, 1]]` is `list[float]`). It
   follows the 2026-02 Expression Language §1.3.7 rule above
   where Python does not: over an unresolved iterable the result is
   `list[T | nulltype]` rather than `list[T]`, and a filter or body that fails to
   type gives `list[nulltype]` rather than an error. The Python mainline is moving
   to these Rust bindings rather than being changed.
6. **List comprehension iterable type** — The Python `expr` branch rejects a
   comprehension whose iterable's static type is not a list or a `range_expr`
   ("List comprehension requires list or range_expr"), including one of
   unknown type or a union with such a member. The Rust evaluator follows
   §1.3.7: an iterable of unknown type (`any`, a type variable, `noreturn`)
   or a union with a list or `range_expr` member is typed as above, a union of
   types that cannot be iterated with the empty list (`int | list[nulltype]`)
   is `list[nulltype]`, and only an iterable with no other member than types
   that cannot be iterated (`nulltype` among them) is the error, in the
   form a run reports, naming the whole type: `Cannot iterate over int` for
   `int`, `Cannot iterate over int?` for `int?`.
