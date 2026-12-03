# Type System

## Overview

`ExprType` represents the type of an expression value. It supports concrete types,
parameterized types (lists, unions), type variables for generic function signatures,
and an `Unresolved` wrapper for static type checking.

The type system is defined in the specification (RFC 0005 §Type System) and implemented
in `types.rs`.

## TypeCode

```rust
pub enum TypeCode {
    Null,        // null literal
    Bool,        // true / false
    Int,         // 64-bit signed integer
    Float,       // 64-bit IEEE 754 (no NaN, Inf, or -0.0)
    String,      // UTF-8 string
    Path,        // Filesystem or URI path with format
    List,        // Homogeneous list with element type parameter
    RangeExpr,   // Sorted non-overlapping integer ranges
    Any,         // Matches any type (for generic signatures)
    Union,       // Union of multiple types
    NoReturn,    // Return type of `fail()` — never produces a value
    Unresolved,  // Type-only placeholder for static checking
    TypeVarT,    // Generic type variable T
    TypeVarT1,   // Generic type variable T1
    TypeVarT2,   // Generic type variable T2
    TypeVarT3,   // Generic type variable T3
    Signature,   // Function signature: (params) -> return
}
```

## ExprType Construction

Pre-defined constants for common types:

```rust
ExprType::INT           // TypeCode::Int, no params
ExprType::FLOAT         // TypeCode::Float
ExprType::STRING        // TypeCode::String
ExprType::BOOL          // TypeCode::Bool
ExprType::PATH          // TypeCode::Path
ExprType::NULLTYPE      // TypeCode::NullType
ExprType::NORETURN      // TypeCode::NoReturn
ExprType::RANGE_EXPR    // TypeCode::RangeExpr
ExprType::ANY           // TypeCode::Any
ExprType::T, T1, T2, T3 // Type variables
```

Parameterized constructors, each returning `Result<ExprType, ExpressionError>`
(see [Depth limit](#depth-limit)):

```rust
ExprType::list(ExprType::INT)?                   // list[int]
ExprType::union(vec![ExprType::INT, ExprType::STRING])?  // int | string
ExprType::unresolved(ExprType::INT)?             // unresolved[int]
ExprType::signature(params, return_type)?        // (params) -> return
ExprType::new(code, params)?                     // any code, normalized
ExprType::parse("(list[T1], int) -> T1")?        // From spec notation (Err is a String)
```

### Text form

`Display` writes the spec notation and `parse` reads it back: for a type
`parse` can build, `ExprType::parse(&t.to_string())` returns `t` whenever that
text nests no deeper than `parse`'s limit (10 levels, § Depth limit). (A type
`ExprType::new` builds with other parameters than `parse` gives its code,
such as a bare `list`, has text that reads back as another type or not at
all.) Normalization can put a parsed type's text past the limit: a union
with an `unresolved` member is hoisted into `unresolved[...]`, so
`list[...[int]...] | unresolved[string]` with nine lists displays as
`unresolved[list[...[int]...] | string]`, one level deeper, which `parse`
refuses.

Text that starts with a signature is that signature, and its return type runs
to the end of the text: `(int) -> int | string` returns `int | string`, and
`(int) -> int?` returns `int?`. Any other text splits at each ` | ` outside
brackets and parentheses, so a bare signature after a union's first member
ends at the next ` | `: `int | (int) -> int | string` is a union of three
members. `Display` writes a signature that is a member of a union, or the
inner type of a nullable, in parentheses: `((int) -> int) | string`,
`((int) -> int)?`. Anywhere else a signature is written bare, including as
another signature's parameter, where the commas and the parameter list's
closing parenthesis end it: `((int) -> int, int) -> string`,
`list[(int) -> int]`. `parse` accepts parentheses only around one signature,
and they count no level toward its nesting limit. Any other parenthesised
text, such as `(int)`, is an unknown type string.

Union members sort by their own `to_string()` (§ Union Normalization): a
member that is a signature sorts by its bare text, and a member with a
signature inside a union or nullable of its own sorts by the text with the
parentheses.

### Depth limit

A type is at most [`MAX_TYPE_DEPTH`](../../crates/openjd-expr/src/types.rs)
(64, the same as `MAX_EXPRESSION_DEPTH`) deep. Depth counts the types on the longest path down to one with no
parameters: `int` is 1, `list[int]` 2, `list[int | string]` 3,
`(int) -> list[int]` 3. Lists, unions and signatures are a level each.
`unresolved[T]` is as deep as `T`, so the type of an unresolved value is as
deep as its constraint. Only a one-parameter `unresolved` counts no level (a
bare or many-parameter one, which only `ExprType::new` builds, counts one).
Normalization collapses `unresolved[unresolved[T]]`, so a one-parameter
`unresolved` is never the parameter of another one-parameter `unresolved`, and
a type at the limit nests at most 128 levels.

Every way of building a type with parameters goes through one private funnel,
`ExprType::build`, which computes the depth from the parameters' cached depths
and returns `ExpressionErrorKind::TypeTooDeep { limit }` ("Type nesting depth
exceeded limit (64)") past the limit. That covers the five constructors, the
normalizations inside them (which are checked on the type they build), `parse`,
and every operation that builds a type from other types: `substitute`,
`resolve_call`, `FunctionLibrary::derive_return_type` and `get_property_type`,
and inside the crate the list-element join, `merge_list_union`, list forms,
comprehension typing and the type-level coercion. `ExprValue::make_list` and
`make_list_checked` return the error for a list of lists whose element type
(the elements' join, or the hint of an empty list) is already at the limit. Several of those can build a
type deeper than their inputs (substituting into `list[T1]`, merging
`int | list[A] | list[B]` into `int | list[A | B]`, joining union members), so
they are fallible too. Type variable unification (behind `match_type` and
`match_call`) never deepens a type, so those stay `Option`. `Clone` copies an
existing type, the type constants have no parameters, and `ExprType` has no
`Deserialize` (symbol tables deserialize through `parse`). An evaluation that
would build a type past the limit fails with the error, including inside a
conditional branch, a boolean operand or a comprehension that static typing
evaluates speculatively: like a budget error, `TypeTooDeep` is never absorbed
there (evaluator.md § Speculative evaluation).

Because no `ExprType` is deeper than the limit, every recursive walk over a
type (`==`, `Hash`, `Display`, `Debug`, `Serialize`, the derived `Drop`,
`satisfies`, `match_type`, `substitute`, coercion) is bounded by it.
`tests/integration/test_type_depth.rs` runs each of them on types at the limit
on a 2 MiB thread. Measured on Linux x86-64, a debug build needs between
384 KiB and 416 KiB for them, and a release build about 80 KiB, less than the
128 KiB minimum thread stack there, so no requested stack size fails. Without the
limit, a type built 50,000 deep through the Rust API would overflow the stack in
those walks and abort the process.

`parse` stops at 10 levels of nesting (a parsed type is at most 11 deep), the
function library's signatures are at most 4 deep, and list values a template
builds nest at most two lists, so no parsed type and no concrete value built
from a template's values comes near the limit. (A value built through the Rust
API, such as an unresolved value of a deep type, can, and so can the values an
evaluation derives from it.) Static
typing builds deeper types, because the type of an unresolved value keeps
every form a run might produce. A comprehension over an unresolved value is
`list[T | nulltype]` (§1.3.7), two levels over its element: 31 comprehensions
over an unresolved value, each the body of the next, type as 63 deep and
validate, and nesting more than 31 that way is rejected with `TypeTooDeep`,
although `MAX_EXPRESSION_DEPTH` allows about twice as many. A comprehension
in another's iterable doesn't deepen the type, and the specification's
samples and conformance templates build no type deeper than 4, the depth of
the library's own signatures. `test_type_depth.rs` and the model's
`test_let_bindings.rs` pin the deepest nesting that validates and the first
that is rejected.

Static typing can be made to go past any fixed limit. Wrapping a
comprehension body in `([x] if C else 1)` adds two levels per wrap, and the
levels compound along a chain of comprehensions each iterating over the one
before: three comprehensions with 11 wraps each already pass the limit, three
with 29 (about 1.4 KB of source) type as 176 deep, and within the expression depth and input length limits one
expression can type as about 1,860 deep. A chain of `let` bindings each
nesting the one before goes further. Such a template fails validation
with `TypeTooDeep` at the expression or binding that passes the limit, while
a run of it would succeed. (Whole-field FLOAT, STRING and PATH task parameter
range expressions are the exception: validation doesn't type them at all, so
this limit doesn't apply to them there.) This is a deliberate Rust-only hardening limit,
like `MAX_EXPRESSION_DEPTH` and `MAX_PARSE_INPUT_LEN`, which also reject
input the specification allows. Without it, the same templates would take seconds
to minutes to validate, and the deepest would overflow a 2 MiB stack (a type
about 1,640 deep in a debug build). Raising the limit to cover them would
need several MiB of stack in a debug build: evaluating one 1,862-deep type
needs 2 to 4 MiB, and the walks over the most deeply nested shape need
about three times what lists need.

`ExprValue::expr_type` stays infallible. An `Unresolved(T)` value is
`unresolved[T]`, as deep as `T`. A `ListList` whose element type hint is
already at the limit has no list type one level up, so it is `list[any]`; only
a value built through the API with such a hint gets that. Static typing reads
such a value as `list[any]`, so typing can accept an expression on it that a
run rejects: with `LL` such a value and `U` an `unresolved[list[int]]`,
`LL + U` types as `unresolved[list[any]]`, while a run with `U = []` fails
with `TypeTooDeep`.

Fixed types written from constants (`list[string]`, `int | nulltype`) use
crate-private helpers, `ExprType::fixed` in openjd-expr, `types::fixed_type`
in openjd-model and `runner::nullable` in openjd-sessions, which unwrap the
constructor's `Result`: such a type is at most 3 deep, so the constructor
cannot fail. Types derived
from a caller's or a template's types use `?`.

## Type Matching and Substitution

Type matching is the core of generic function dispatch. Given a signature type and
concrete argument types, `match_call` determines whether the call is valid and binds
type variables:

```rust
let sig = ExprType::parse("(list[T1], int) -> T1")?;
let bindings = sig.match_call(&[ExprType::list(ExprType::INT)?, ExprType::INT]);
// → Some({T1: int})

let ret = sig.sig_return().substitute(&bindings.unwrap())?;
// → int
```

Key methods:

| Method | Purpose |
|--------|---------|
| `match_call(&[ExprType]) -> Option<HashMap>` | Match argument types, bind type variables |
| `resolve_call(&[ExprType]) -> Result<Option<ExprType>, ExpressionError>` | Match + resolve return type in one step |
| `substitute(&HashMap) -> Result<ExprType, ExpressionError>` | Replace type variables with bound types |
| `is_symbolic() -> bool` | Contains type variables (T, T1, T2, T3) |
| `is_concrete() -> bool` | No type variables or unresolved wrappers |
| `satisfies(&ExprType) -> bool` | Directional: may a value of this type pass unchanged where the argument is required? |
| `sig_params() -> &[ExprType]` | Parameter types of a Signature |
| `sig_return() -> &ExprType` | Return type of a Signature |

### Type variable unification

A type variable that appears in more than one parameter must bind consistently.
`match_call` reconciles the candidate bindings with `unify_binding`, which accepts:

| Bindings | Result |
|---|---|
| identical types | that type |
| `int` and `float` | `float` |
| `path` and `string` | `string` |
| `range_expr` and `list[int]` | `list[int]` |
| `list[A]` and `list[B]` | `list[unify(A, B)]`, where a `nulltype` element (the empty list `[]`) yields to the other |
| a union and a type any member unifies with | the union |
| `any` and anything | the other type; `any` is an unknown, not a conflict |
| anything else, including a bare `nulltype` against a scalar, or a malformed `List` with no element type | conflict, no match |

A `list[<variable>]` parameter matched by the empty list literal `list[nulltype]`
binds the variable only *weakly*: a binding from any other parameter wins
outright, so `[]` never pins `T` for a sibling argument (`1 in []` binds
`T = int`), while a variable nothing else binds is `nulltype` as before, so
`sorted([])` and `[] * 3` still resolve to `list[nulltype]`. This applies to
every signature, not only membership. The coercible pairs are the language's
non-destructive implicit coercions (RFC 0005 §1.2.3), so `__contains__(list[T],
T)` accepts `1 in [1.0, 2.0]` and `path(['/a']) in ['/a']` while refusing
`'a' in [1, 2]` and `null in [1, 2]`. No other built-in signature currently
repeats a variable across parameters.

### List element join

The element type of a list built from several values — a list literal, a
list comprehension's results, any `make_list` call — is the fold of one
pairwise join, `types::join_list_element` (crate-internal), over the
elements' types. It implements RFC 0005 §"List Literal Type Inference" at the
type level, and it is shared by every stage: `ExprValue::make_list`,
`eval_list`'s homogeneity check, and the hoisting of a list literal or
comprehension with an `Unresolved` element to `unresolved[list[T]]`. Sharing
it is what keeps template validation (every symbol unresolved), job creation
(`Param.*` concrete, `Task.*`/`Session.*` unresolved) and run time (everything
concrete) accepting the same combinations.

| Element types | Join |
|---|---|
| identical types, other than `any` or a type variable | that type |
| `int` and `float` | `float` |
| `path` and `string` | `string` |
| `list[A]` and `list[B]` | `list[join(A, B)]`, where inside a list a `nulltype` element (the empty list `[]`) yields to the other |
| a union and a type | the union of the joins of the members that join; a conflict if none does |
| `unresolved[T]` and a type | as `T` |
| `any` or an unbound type variable, and a type (itself included) | `any` |
| anything else | conflict |

Before joining, each element type — including a lone element's — is reduced
to what it contributes to a built list (`types::list_element_contribution`,
crate-internal): `unresolved[T]` contributes `T`; a top-level `nulltype`
contributes nothing (a `null` element always fails), so a union drops its
`nulltype` member (`int?` contributes `int`) and a bare `nulltype` element is
a conflict. A lone element of unknown type (an unbound type variable, or a
union with one) is `any`, as its join with another element would be:
`[v]` with `v` a symbol of type `T1` is `list[any]`, not `list[T1]`. A union's `list[nulltype]` member is kept for the join — the
empty list still joins with any list, so `[([] if H else [1]), ['a']]`
(which builds `[[], ['a']]` when `H` holds) joins to `list[string]` even
though `list[int]` and `list[string]` conflict. Nor is it dropped from the
joined result: `[([] if H else ['a'])]` is
`list[list[nulltype] | list[string]]`, the forms `list[list[nulltype]]` and
`list[list[string]]`, because the run where `H` holds builds `[[]]`, whose
element is the untyped empty list: `sum` of that element is `0`, which a
`list[list[string]]` type would reject. Two elements do join the empty list
into the other's type — `[[], ['a']]` is `list[list[string]]`, the inner `[]`
yielding inside a list — since both are in the list every run builds. A run
builds the `[]` as an empty list of that type (`ExprValue::make_list`),
beside a typed empty list too, so `[B, []][1]` with `B` an empty
`list[string]` is a `list[string]`, as it is with a non-empty `B`.
Dropping a top-level `nulltype` makes `[Task.Param.I if H else None]`
`unresolved[list[int]]`, and `int?` against `string?` the `int` / `string`
conflict — every value of that literal fails at run time — rather than a
member-wise join to `nulltype`. Concrete `make_list` reports a `null` element
as "Cannot create list from null elements" before the join. The unresolved
hoisting (`unresolved_list_from_elements`) does the same for an element that is
null on every run — a concrete `null`, or an unresolved element that contributes
nothing (`unresolved[nulltype]`, e.g. `None if H else None`) — reporting the
construct's run-time error: "null is not allowed in list literals" for a list
literal, "Cannot create list from null elements" for a comprehension.

An element of unknown type (`any`, or an unbound type variable such as the `T1`
of `flatten` of a `list[any]`) joins with any element as `any`: its value
need not have the other element's type (`[s, path('/b')]` with `s` a string is a
`list[string]`), so the values decide.

Conflicts include `bool` against `int`, a scalar against a list,
`range_expr` against `list[int]` (unlike `unify_binding`), `list[int]` against
`list[string]`, and a top-level `nulltype` (a list literal cannot hold `null`). The fold is pairwise, so
`[1, 2.0, 'a', path('b')]` is a conflict: the int/float and path/string pairs
do not make all four types compatible.

A union element joins through its compatible members only. A value of an
incompatible member fails when the list is built, so it never describes a list
that exists; e.g. `[U, 1]` with `U: unresolved[int | string]` is
`unresolved[list[int]]`. When the members that join give different results the
element type stays a union — `[x if x > 2 else (Task.Param.I if
Session.HasPathMappingRules else Param.F) for x in Param.L]` at job creation is
`unresolved[list[float | int]]`, since the values decide whether the run-time
list is `list[int]` or `list[float]`.

Crate-internal helpers (`pub(crate)`, not part of the public API). Those
returning a `Result` fail only with `TypeTooDeep` (see [Depth limit](#depth-limit)):

| Method | Purpose |
|--------|---------|
| `denotes_runtime_values() -> bool` | Does this type denote a set of runtime values? Gates satisfaction and coercion targets |
| `erase_type_vars() -> Result<ExprType, ExpressionError>` | Replace every type variable with `any` — the wildcard reading of unbound variables in coercion sources |
| `types::list_element_contribution(&ExprType) -> Result<Option<ExprType>, ExpressionError>` | The type an element contributes to a built list: unwraps `unresolved[T]`; drops a top-level `nulltype` (union member or bare; `None` if nothing is left); keeps `list[nulltype]` members |
| `types::join_list_element(&ExprType, &ExprType) -> Result<Option<ExprType>, ExpressionError>` | The list-element join above; `Ok(None)` on a conflict |
| `types::comprehension_var(&ExprType) -> Result<ComprehensionVar, ExpressionError>` | A list comprehension's loop variable for an unresolved iterable of this type (§1.3.7): `Typed(E)` for `list[E]` (`int` for `range_expr`, the union of the members' element types for a union, `nulltype` elements and members, and members whose type cannot be iterated, contributing nothing, and `any` for `any`, a type variable, a list of one, or `noreturn`); `EmptyOnly` when the iterable can only be `[]` or `null`; `NeverBound { reports_cannot_iterate }` when nothing contributes and a member cannot be iterated (`bool`, `int`, `float`, `string`, `path`, a function signature), `reports_cannot_iterate` when no member is a list or `null` either (a `null` member is accepted as an iterable that can only be `null` is, though its run fails) |
| `types::cannot_iterate_error(&ExprType) -> ExpressionError` | The type error a comprehension over a value of this type, which cannot be iterated, fails with: `Cannot iterate over T`, `unresolved[T]` read as `T` (a union is named whole: `int \| string`). A concrete iterable and a `NeverBound` one with `reports_cannot_iterate` both report it |
| `types::comprehension_list_type(&ExprType) -> Result<ExprType, ExpressionError>` | The type of a comprehension over an unresolved iterable (or with an unresolved filter) from its body's type (§1.3.7): `T` is the body without `nulltype`, its unions of lists merged; `list[T \| nulltype]`, the run that keeps no element included; `list[nulltype]` if nothing is left, the body is `noreturn`, or `T` is a list of lists (`comprehension_too_deep`) |
| `types::comprehension_too_deep(&ExprType) -> Result<bool, ExpressionError>` | Is every form of a comprehension element type `T` (each union member's `list_forms`, `nulltype` aside) a list of lists, so the comprehension would nest three levels? |
| `types::merge_list_union(ExprType) -> Result<ExprType, ExpressionError>` | A union's list members as the one list type they equal (`list[A] \| list[B]` is `list[A \| B]`), at every depth |
| `types::list_forms(&ExprType) -> Result<Vec<ExprType>, ExpressionError>` | The types a type with unions in it stands for (`list[int \| nulltype]` gives `list[int]` and `list[nulltype]`, at every depth); a top-level union has its members' forms (`list[int] \| list[string]` the same as `list[int \| string]`, `int \| string` gives `int` and `string`) |

### Lists with union element types

A list value holds elements of one type, so a list type whose element type
is a union stands for one list type per member (2026-02 Expression Language
§1.2.1): `list[int | string]` is a `list[int]` or a `list[string]`, and
`list[int | float | nulltype]` is a `list[int]`, a `list[float]`, or the
empty `list[nulltype]` — a `nulltype` element member means "may be empty",
since a list value never holds `null`. `list[A] | list[B]` and
`list[A | B]` therefore stand for the same values, and where a result is
built from several list types (a comprehension's body, a call typed by
forms) it is written as the second (`types::merge_list_union`). Only
unresolved values have such types; a concrete list's type never does.

They arise from comprehensions over an unresolved iterable, whose result
`list[T | nulltype]` includes the run that keeps no element ([evaluator.md §
ListComp](evaluator.md#listcomp-eval_listcomp)), and from
hoisted list literals with union-typed elements. Operations treat them by
their forms ([function-library.md § Three-Phase
Dispatch](function-library.md#three-phase-dispatch)), and treat a union of
list types (as a conditional gives) the same way, since it stands for the
same values: indexing `list[int | nulltype]` gives `int` (the empty form's
`__getitem__` is `noreturn`), indexing `list[int] | list[string]` gives
`int | string`, and `sum` of a `list[float | int | nulltype]` is
`float | int`.

## Union Normalization

A bare `unresolved` (`ExprType::new(TypeCode::Unresolved, vec![])`, which `parse` never
builds: it gives `unresolved[any]`) is read as `unresolved[any]` by union normalization and
by `match_type`.

Union types are normalized on construction (matching the Python implementation):

1. **Flatten** — `union[int, union[string, float]]` → `union[int, string, float]`
2. **Deduplicate** — `union[int, int, string]` → `union[int, string]`
3. **ANY absorption** — `union[int, any]` → `any`
4. **NORETURN collapse** — `union[int, noreturn]` → `int`
5. **Unresolved hoisting** — `union[unresolved[int], unresolved[string]]` → `unresolved[union[int, string]]`
6. **Singleton unwrap** — `union[int]` → `int`
7. **Sort** — deterministic ordering by string representation (`to_string()`)

## Unresolved Type Normalization

Unresolved types are always the outermost constructor:

- `list[unresolved[T]]` → `unresolved[list[T]]`
- `unresolved[unresolved[T]]` → `unresolved[T]`

This ensures that checking `is_unresolved()` on a value is sufficient to know whether
it carries a concrete value, without needing to inspect nested types.

## Satisfaction

`satisfies` answers "may a value of this type be used, unchanged, where
`target` is required?" It is the test [target-type coercion](values.md#coercion)
uses to decide whether any conversion is needed at all.

| Case | Rule |
|------|------|
| `any` target | Always satisfied — RFC 0005 lists `any` as "matches anything" |
| Union **source** | Satisfied only when **every** member is, since any one could be the runtime type |
| Union **target** | Satisfied when **any** member is |
| `list[T]` | Covariant in the element: `list[int]` satisfies `list[any]` and `list[int \| string]` |
| `unresolved[T]` source | Delegates to `T`, the type the resolved value will have |
| `any` / type-variable source | Satisfies nothing narrower — an unknown type is not *known* to belong to a smaller set |
| Type variable, `noreturn`, `unresolved[T]`, signature target | Never satisfied; see `denotes_runtime_values` below |
| Otherwise | The two types must be equal |

The union source case is checked before the union target case. Testing the
target first would ask whether the *whole* source satisfies a single member,
which no multi-member union does — not even itself.

### Fitting with int widening

`fit_with_int_widening(target) -> Result<(), TypeFitError>` is the static check for a
field that converts no type except `int` to `float` (Template Schemas §7.6 rule 2, the
expression fields). `unresolved[U]` is read as `U`. Where `target` admits `nulltype`
(`nulltype`, `any`, or a union with one) the type must fit it. Otherwise `nulltype` is
`TypeFitError::NullType`, and the `nulltype` members of a union are dropped, so `U?` is
accepted when `U` fits; its `null` is an error once the value is known. Fitting is
`satisfies`, or `satisfies` after every `int` becomes `float`, inside lists and unions too.
`TypeFitError::Mismatch` carries the type that was checked.

`ExprValue::fit_with_int_widening(target) -> Result<ExprValue, ValueFitError>` is the same
rule for a concrete value (for an `Unresolved` value, check its type with
`ExprType::fit_with_int_widening`): a `null` is `ValueFitError::Null` unless `target` admits `nulltype`, a
value whose type satisfies `target` is returned unchanged, one that fits only with `int`
widened is returned widened (`3` becomes `3.0`, `[1, 2]` a `list[float]`), and anything
else is `ValueFitError::Mismatch` with the value's type.

### Contrast with `match_type`

`satisfies` and `match_type` are easy to confuse and are not interchangeable:

| | `satisfies` | `match_type` |
|---|---|---|
| Direction | Directional | Symmetric |
| Purpose | May this value pass through unchanged? | Unify two types, binding type variables |
| Used by | Target-type coercion | Generic function signature dispatch |
| `int` vs `any` | `int.satisfies(any)` yes; `any.satisfies(int)` no | Match in both directions |
| Type variables | Never satisfied — there is no binding to record | Bind on whichever side they appear |

Using `match_type` to decide coercion would accept a `list[T1]` target by
binding `T1` and then discarding the binding, producing a value that does not
actually satisfy the requested type.

### `denotes_runtime_values`

A crate-internal predicate (`satisfies` and coercion expose its effects).
Type variables, `noreturn`, `unresolved[T]`, and signatures do not denote sets
of runtime values: no value can ever be one of them. Nothing satisfies them,
they are rejected as coercion targets, and the check is recursive, since these
codes are just as unusable nested — `list[T1]` cannot be built without a
binding for `T1` any more than `T1` can.

Unions are the one exception: a union is usable when **any** member is, because
a value only has to land in one of them, and both `satisfies` and the coercion
destination list consider members individually. A union containing a type
variable cannot arise from signature dispatch anyway — `call_arg_targets` drops
symbolic positions before building one.

## Implicit Coercions

Two implicit coercions are applied during function dispatch:

| From | To | Rationale |
|------|----|-----------|
| INT | FLOAT | Lossless widening (i64 → f64 may lose precision for large values, but this matches Python semantics) |
| PATH | STRING | Every path has a string representation |

These coercions are tried in the second phase of dispatch (after exact match fails).
Method calls skip receiver coercion — `"hello".upper()` works but `42.upper()` does not
try coercing 42 to a string.

## Divergence from Python

The Rust implementation adds `TypeCode::Signature` for representing function signatures
as types, enabling the `FunctionLibrary` to store signatures as `ExprType` values. The
Python implementation uses a separate `FunctionSignature` dataclass instead.
