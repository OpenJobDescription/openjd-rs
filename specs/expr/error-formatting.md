# Error Formatting

## Overview

Expression errors display the source expression with a caret pointer indicating exactly
where the error occurred. The caret position is chosen based on the AST node type to
point at the most relevant part of the expression.

Defined in `error.rs`.

## Error Display Format

```
Cannot convert 'bad' to int
  1 + int('bad') + 2
      ^~~~~~~~~~
```

Three lines:
1. Error message
2. Expression with 2-space indent
3. Caret line: `~` underlines the error span, `^` marks the most relevant position

## ExpressionError

```rust
pub struct ExpressionError {
    kind: ExpressionErrorKind,
    expr: Option<String>,             // source expression text
    col_offset: Option<usize>,        // start of error span
    end_col_offset: Option<usize>,    // end of error span
    caret_offset: Option<usize>,      // position of ^ within span (relative to col_offset)
}
```

Fields are private; callers access them via `kind()`, `expr()`, `col_offset()`,
`end_col_offset()`, and `caret_offset()` accessor methods. This keeps the error
representation free to evolve (e.g., caching precomputed line info) without a
source-breaking change.

### with_node — attach AST context

```rust
let err = ExpressionError::new("Type mismatch")
    .with_node(expr_source, ast_node);
```

Extracts the span from the AST node's range and computes the smart caret position
based on node type.

### with_span — manual span

```rust
let err = ExpressionError::new("Unknown variable")
    .with_span(expr_source, col, end_col);
```

For errors where the AST node isn't available (e.g., symbol table lookup failures).

### message_with_expr_prefix — adjust for format string context

```rust
err.message_with_expr_prefix("{{")
```

When an expression error occurs inside a format string `{{expr}}`, the column offsets
need adjustment to account for the `{{` prefix. This method shifts the caret position
accordingly.

## ExpressionErrorKind

`ExpressionError` carries a structured `kind` field for programmatic error handling.
Variants carry the data they need for the `Display` impl (via `thiserror`), so each
error kind is self-describing and its message format is enforced at the type level:

```rust
#[non_exhaustive]
pub enum ExpressionErrorKind {
    UndefinedVariable { name: String, suggestion: String },
    UnknownFunction   { name: String },
    UnknownMember     { message: String },
    TypeError         { message: String },
    IntegerOverflow,
    DivisionByZero    { op: &'static str },  // "Division" or "Modulo"
    FloatError        { message: String },
    IndexOutOfBounds  { message: String },
    MemoryLimitExceeded { used: usize, limit: usize },
    OperationLimitExceeded { count: usize, limit: usize },
    ExpressionTooDeep { depth: usize, limit: usize },
    TypeTooDeep       { limit: usize },
    UnsupportedSyntax { feature: String },
    ExplicitFail(String),
    ParseError(String),
    Other(String),
}
```

| Variant | Trigger |
|---|---|
| `UndefinedVariable` | Symbol table lookup finds no matching variable |
| `UnknownFunction` | No function with the given name in the library |
| `UnknownMember` | A method or property name that no type has: a property called as a method, a method used as a property, or a property of no type |
| `TypeError` | Type mismatch in operation or function call |
| `IntegerOverflow` | i64 arithmetic exceeds bounds |
| `DivisionByZero` | Division or modulo by zero |
| `FloatError` | Float operation produces NaN or infinity |
| `IndexOutOfBounds` | List or range index outside valid range |
| `MemoryLimitExceeded` | Cumulative value memory exceeds configured limit; a saturated count (`usize::MAX`) reads "at least" |
| `OperationLimitExceeded` | Operation count exceeds configured limit; reports the count and limit, and a saturated count (`usize::MAX`) reads "at least" |
| `ExpressionTooDeep` | AST nesting depth exceeds `MAX_EXPRESSION_DEPTH`; raised by parser structural validator and by evaluator recursion guard |
| `TypeTooDeep` | Building an `ExprType` would pass `MAX_TYPE_DEPTH`; raised by the `ExprType` constructors and every operation that builds a type (type-system.md § Depth limit) |
| `UnsupportedSyntax` | Valid Python syntax not supported by the expression language |
| `ExplicitFail` | The `fail()` function was called |
| `ParseError` | Expression could not be parsed |
| `Other` | Catch-all for errors that don't fit other categories |

The enum is `#[non_exhaustive]` to allow adding new variants without breaking callers.
Callers should always include a wildcard arm when matching.

Convenience constructors on `ExpressionError` set the kind automatically:

```rust
ExpressionError::type_error("expected int, got string")
ExpressionError::integer_overflow()           // no arg — message is fixed
ExpressionError::division_by_zero("Division") // op label: "Division" or "Modulo"
ExpressionError::float_error("NaN")
ExpressionError::index_out_of_bounds("Index 5 out of bounds for list of length 3")
ExpressionError::unsupported("Lambda expressions are not supported")
ExpressionError::explicit_fail("custom failure message")
ExpressionError::parse_error("Syntax error: ...")
ExpressionError::expression_too_deep(depth, MAX_EXPRESSION_DEPTH)
```

`UndefinedVariable`, `UnknownFunction` and `UnknownMember` carry structured
fields that no convenience constructor shortcut wraps today — build them via
`ExpressionError::from_kind(ExpressionErrorKind::UndefinedVariable { name, suggestion })`
or the equivalent `UnknownFunction` / `UnknownMember { message }` form.

`is_independent_of_values()` says whether the error does not depend on the values a run
has, so that static type checking reports it even when it comes from a part of an
expression that a run may skip: true for `UndefinedVariable`,
`UnknownFunction`, `UnknownMember`, `MemoryLimitExceeded`, `OperationLimitExceeded` and
`TypeTooDeep`,
directly or in a sub-error at any depth: the names that resolve nowhere of the 2026-02
Expression Language (Static Type Checking via Unresolved Values, "Names that Resolve
Nowhere"), and the evaluator's budgets and type-depth limit, which a part that is never run
still spent or reached. The evaluator's speculative
evaluation uses it (see [evaluator.md](evaluator.md#speculative-evaluation)), and so does a
caller that checks a whole value that may never be evaluated, such as openjd-model's checks
of Environment parameter values.

## Smart Caret Positioning

The `^` position depends on the AST node type, pointing at the most informative part
of the expression rather than always at the start. The underlying principle is:
**point at the operator or name that failed**, not at the beginning of the whole
expression containing it — so `1 + "x"` underlines the full sub-expression but the
`^` lands on the `+`, the operation that actually couldn't be performed.

| Node Type | Caret Position | Example |
|-----------|---------------|---------|
| BinOp | At the operator | `1 + "x"` → `~~^~~~~` |
| Attribute | At the attribute name (after `.`) | `x.bad` → `~~^~~` |
| Call (method) | At the method name | `x.bad()` → `~~^~~~~` |
| Subscript | At the `[` | `x[99]` → `~^~~~` |
| Default | At the start of the span | `bad_var` → `^~~~~~~` |

### BinOp caret computation

For binary operations, the operator position is found by scanning backwards from the
right operand's start position, skipping whitespace. Two-character operators (`**`, `//`,
`>=`, `<=`, `!=`, `==`) are detected by checking the preceding character.

## Evaluator Integration

Errors originate in two places:

### Direct evaluator errors

Methods like `eval_compare`, `eval_boolop`, `eval_ifexp`, `eval_subscript` create errors
with AST node context directly:

```rust
Err(ExpressionError::new("Condition must be bool")
    .with_node(self.expr_source(), node))
```

### Library-dispatched errors

Function implementations return errors without source context (they don't have access
to the AST). The evaluator's `dispatch` method wraps them:

```rust
match library.call(name, &args, self) {
    Ok(v) => Ok(v),
    Err(e) if e.expr.is_none() => Err(e.with_node(source, call_node)),
    Err(e) => Err(e),
}
```

The `call_node` is the AST node that triggered the dispatch (e.g., `ExprBinOp` for
operators, `ExprCall` for function calls).

## Multi-line Expressions

For multi-line expressions (using implicit line continuation), only the relevant line
is shown. Error spans are byte offsets into the whole expression as written (the parser
reports them that way; see [parser.md](parser.md#multi-line-expressions)); `Display`
selects the line containing the span's start and draws the caret relative to that line.

## "Did You Mean?" Suggestions

When a function name is not found in the library, the error includes a suggestion based
on edit distance (Levenshtein distance, implemented in `edit_distance.rs` — see
[edit-distance.md](edit-distance.md)):

```
Unknown function 'lne'
  lne(my_list)
  ^~~
Did you mean 'len'?
```

Similarly for unknown variable names in the symbol table.
