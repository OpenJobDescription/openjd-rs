# Parser

## Overview

The expression language reuses a subset of Python's expression syntax (RFC 0005 §Design Constraints,
item 7). Rather than writing a custom parser, the crate uses `ruff_python_parser` to
parse expressions into a Python AST, then walks the AST with a custom evaluator.

Defined in `eval/parse.rs`.

## Parser Selection: ruff_python_parser

The `ruff_python_parser`, `ruff_python_ast` and `ruff_text_size` crates that
Astral publishes to crates.io from the [astral-sh/ruff](https://github.com/astral-sh/ruff)
monorepo are used directly. Astral describes them as internal components of
Ruff, publishes them about weekly as `0.0.x`, and makes no stability promise.

**Why ruff over rustpython-parser:**

- rustpython-parser's README states it is "superseded by" the ruff parser
- ruff is actively maintained (daily commits, backed by Astral)
- rustpython-parser has had no substantive code changes since early 2025

**Why not the `rustpython-ruff_*` crates.** The RustPython project publishes
`rustpython-ruff_python_parser` from its own fork of ruff. Its 0.16.10 is not the
same code as Astral's: the fork adds CPython-style syntax-error hints ("invalid
syntax. Perhaps you forgot a comma?") that parse ahead speculatively, rewind,
and parse the same tokens again. The hints nest inside brackets, so an invalid
expression's parse time doubles with each unclosed bracket level
(`"f(a " * 24 + "x"`, 97 bytes, takes 12 s), and a run of juxtaposed tokens
inside one bracket is cubic in its length. Expressions are untrusted template
input, so that is a denial of service. Astral's parser has no such hints and
parses every one of those inputs in milliseconds.
`tests/integration/test_parser_work_bound.rs` holds the reproducers with a time
bound, so a parser bump that introduces the behavior fails CI.

```toml
ruff_python_parser = { version = "=0.0.23", features = ["stacker"] }
ruff_python_ast = "=0.0.23"
ruff_text_size = "=0.0.23"
```

**Exact version pin.** The ruff crates are pinned with `=` because they make
breaking AST changes without notice. For example, rustpython-ruff 0.16.10
replaced `ExprCompare`'s `left` and `comparators` fields with a single
`operands` list in a patch release. With the earlier `^0.16.5` requirement,
anything that resolved dependencies without our `Cargo.lock` failed to compile
`openjd-expr`. That included downstream users and the cargo-semver-checks step
in the release-plz workflow. Upgrade all three crates together, review the
upstream AST changes, and keep `test_parser_work_bound.rs` passing as part of
each bump.

**Bumping the ruff crates.**

- Bump all three together. A bump of one alone leaves two versions of a ruff
  crate in the dependency graph and fails to compile. The `ruff` group in
  `.github/dependabot.yml` puts all three in one Dependabot PR.
- Title the PR `chore!: ...` or `fix(expr)!: ...`. Every bump is a breaking
  change for openjd-expr, because `ExpressionError::with_node` takes a
  `ruff_python_ast` node (see [public-api.md](public-api.md)). Don't use
  `chore(deps)!:`, which is Dependabot's prefix: `release-plz.toml` leaves
  `chore(deps)` commits out of the changelog, `!` or not.
- In the release PR, give openjd-model and openjd-sessions breaking bumps
  too. Their public APIs carry openjd-expr types (for example
  `ModelError::Expression` and `SymbolTable` parameters), and release-plz
  bumps a crate that the commit doesn't touch only by a patch, even when a
  local dependency took a breaking bump.

**`stacker` feature.** With it, the parser grows its stack on the heap once its
recursion gets deep (see Depth Limit below). Without it, 64 KB of `-` or of
nested brackets overflows even the 32 MB worker thread and aborts the process.
On wasm32 it grows only the shadow stack in linear memory, not the engine's
call stack (see "wasm32" under Depth Limit).

**Error messages.** Syntax errors carry Ruff's own wording, prefixed with
`Syntax error: `, for example `Expected an expression` for `1 +` and
`unexpected EOF while parsing` for `(1 + 2`. These are not CPython's messages. Two of Ruff's
messages are reworded because they mean nothing to a template author: a character that
doesn't print is named by code point (`invalid non-printable character U+00A0`, not the
invisible character itself), and a `0x`, `0o` or `0b` prefix with no digits is
`invalid hexadecimal literal` and so on, not `ParseIntError { kind: Empty }`.

## Parsing Pipeline

```
Input string
    │
    ▼
Keyword rename (one lexer pass; context-sensitive keywords)
    │
    ▼
ruff_python_parser::parse_expression()
  (parse_parenthesized_expression_range() for multi-line input)
    │
    ▼
AST validation (allowlist of allowed node types)
    │
    ▼
JSON literal normalization (null→None, true→True, false→False)
    │
    ▼
Symbol reference collection
    │
    ▼
ParsedExpression { ast, keyword_renames, accessed_symbols, called_functions, local_bindings }
```

## Keyword Renaming

Python keywords like `if`, `is`, `not`, `and`, `or`, `in` cannot appear as attribute
names in Python syntax. But the OpenJD expression language needs them to work after `.`
because job parameters can have any name — a parameter named `def` or `is` must be
accessible as `Param.def` or `Param.is`.

The solution, before parsing:

1. Tokenize the expression once with the parser's own lexer (`ruff_python_parser::lexer`),
   in the same mode the parser will use
2. For each keyword token that is exactly a Python keyword and directly follows a `.`
   token, with nothing between them, replace it with a same-length placeholder
   identifier, which preserves every offset in the source
3. Parse the renamed text once
4. Record the renames in `keyword_renames: HashMap<String, String>` so the evaluator
   can map placeholder names back to the original attribute names

Placeholders (`make_replacement`) must differ from every name in the parsed
expression, because the evaluator maps a placeholder back wherever it appears as a
name. The same lexer pass collects every identifier and keyword token as the parser
will see it. The parser NFKC-normalizes non-ASCII identifiers, so fullwidth `ｂｓ` and
the ligature `ﬀ` are the names `bs` and `ff`, which the raw text doesn't show. Each
chosen placeholder joins that set. The first choice replaces the keyword's first
character, trying `a` to `z`, so `if` becomes `af` and `is` becomes `bs` (`as` is a
keyword). When all 26 are taken, every ASCII identifier of the keyword's length is
tried in order (`aa`, `ab`, ...), skipping keywords. The search ends within one more
candidate than there are names and keywords, so it stays linear. Only a two-letter
keyword can run out, and only in an expression that uses nearly all of the 3,334
two-character identifiers that aren't keywords (placeholders already chosen for other
keywords count too); that is a parse error naming the attribute. Two keywords get different placeholders, and repeated accesses
(`A.class + B.class`) share one entry. One placeholder can be a prefix of another
(`is` and `assert` become `bs` and `bssert`), so the evaluator maps them back by whole
dotted-path segment, never by substring. Syntax errors are reported against the
original text, which the same-length renames leave aligned.

This matches the Python implementation's `ast_parse_keyword_context()` approach, which
renames keywords before parsing and restores them after.

> **The lexer, not a text search, finds the keywords.** The lexer marks string
> literals, so a keyword inside a literal is never a keyword token and is never
> rewritten. Searching the source text for the first `.keyword` instead would
> rewrite literals, so `'a.class' + X.class` would evaluate to `"a.alassc1"`
> instead of `"a.classc1"`, silently and with no error raised.
>
> **One pass, not one parse per keyword.** Renaming after a failed parse, at the
> offset the parser objects to, and re-parsing the whole expression once per
> keyword is quadratic: 64 KB of `a.if.if...` takes 89 s that way, and a 24 KB
> template stalls `openjd check` for 11 s. The lexer pass is linear.
>
> The keyword is delimited by the lexer's token, so `.assert` is not read as `.as`
> followed by junk. All offsets involved are byte offsets.

### Reverse mapping at evaluation

The parse-time replacement only rewrites the source; the resulting AST contains the
placeholder names (`af` for `if`, `alse` for `else`, etc.). The evaluator's
`eval_attribute` consults the `keyword_renames` map whenever it constructs a symbol
lookup key from an AST `Attribute` node, so a parsed-as-`Param.af` access becomes a
real lookup of `Param.if` in the symbol table. Error carets also show the original
text: `ExpressionError::with_node` and syntax errors use the source as written (which
still contains `if`). Known gap: messages that name an attribute from the AST still
show the placeholder (`Undefined variable: 'Param.af'`, `Cannot access attribute 'af'
on int`; openjd-rs#465).

## AST Validation

After parsing, the AST is validated against an allowlist of allowed node types. This
rejects Python features that are syntactically valid but not part of the expression
language:

**Allowed nodes:**
- Expression, IfExp, BoolOp, UnaryOp, Compare, BinOp
- Subscript, Slice, Call, Attribute, Name, Constant
- List, ListComp, comprehension

## String Literal Escapes

String literals are decoded by ruff's lexer, which follows CPython: every escape in
Expression Language §1.1.5, including `\a`, `\b`, `\f`, `\v`, octal `\ooo` (up to 3
digits, so `'\400'` is U+0100 and `'\1234'` is `'S4'`), and a backslash before a
line break (LF, CR LF or CR), which continues the line. An unrecognized escape such as `\d`, `\q`
or `\8` keeps its backslash, as §1.1.5 says; CPython 3.12 warns about it
and about octal above `\377`, and this crate has no warnings, so it accepts both
silently. §1.1.5 notes that the next major revision of the expression language
specification should consider rejecting both forms. A malformed escape (`\x4g`, `\u12`, an unknown `\N{...}`, `\U00110000`) is
a ruff lexical error. `\N{...}` looks names up in ruff's own table. It accepts every
name §1.1.5 requires, in any case, including lower-case `CJK UNIFIED IDEOGRAPH` and
`HANGUL SYLLABLE` names. It rejects some names §1.1.5 lets implementations differ on,
such as `TANGUT IDEOGRAPH-17000`, and it accepts `CJK UNIFIED IDEOGRAPH-04E00`, with a
leading zero. CPython changed on all three
([python/cpython#80667](https://github.com/python/cpython/issues/80667)): 3.13.13 and
later 3.13 releases, and 3.14.4 and later, accept any case and `TANGUT IDEOGRAPH-17000`,
and reject the leading zero. CPython 3.12 and earlier, 3.13.0 to 3.13.12, and 3.14.0 to
3.14.3 behave like ruff on the last two, but require upper case for
`CJK UNIFIED IDEOGRAPH` and `HANGUL SYLLABLE` names.

Two differences need a pass of their own. The first is surrogates: for a `\u` or `\U`
escape with a surrogate value (U+D800 to U+DFFF), CPython keeps the surrogate in the
string and ruff silently substitutes U+FFFD. §1.1.5 makes it a syntax error, since a Rust string can't hold a
surrogate. During AST validation, `reject_surrogate_escapes` scans the source text of
each non-raw string literal part (an implicitly concatenated literal has several) for
`\u` and `\U` escapes, skipping every other escape by its first two bytes, and
reports `Syntax error: \ud800 is a surrogate code point, which a string can't hold`
with the caret on the escape. AST validation walks slice bounds
(`x[0:len('\ud800')]`) like any other subexpression, at the depth of the slice itself,
as the evaluator does. It doesn't walk a comprehension's loop target, but any target
other than a plain name is rejected at evaluation. The lexer has already checked each escape's syntax, so
the scan only needs to find where escapes start. Raw strings have no escapes and are
skipped.

A second difference is in line breaks. CPython reads source with universal newlines,
so a CR LF or a lone CR written inside a string literal is one LF before any escape is
decoded, in raw strings too, and §1.1.5 says the same. ruff's lexer keeps the CR. After
AST validation, when the expression holds a CR, `normalize_string_line_breaks` walks
the AST and decodes again each string literal part whose source text holds one: it
makes every CR LF and lone CR in that part's text an LF and parses the part alone,
so ruff still decodes every escape, including a backslash before the line break (a
continuation, or kept in a raw string). The expression's source isn't rewritten, so
every AST offset and caret still points into the text as written. A CR from an escape
(`'\r'`, `'\x0d'`, `'\15'`) isn't in the source, so it stays. A line break in a
short (not triple-quoted) string is ruff's "missing closing quote" error, as
CPython rejects it.

## Depth Limit

The parser and evaluator both enforce a maximum AST nesting depth of
[`MAX_EXPRESSION_DEPTH`](../../crates/openjd-expr/src/eval/parse.rs) (currently
**64**). This exists solely to prevent stack exhaustion on pathological inputs —
not to constrain legitimate expressions, which rarely nest more than ~10 levels.

Three independent mechanisms work together:

1. **Absolute input-size cap.** `ParsedExpression::new` rejects any source
   longer than [`MAX_PARSE_INPUT_LEN`](../../crates/openjd-expr/src/eval/parse.rs)
   (currently **64 KB**, and **512 bytes** on wasm32; see below) before
   invoking the parser. This bounds the parser's
   worst-case recursion depth at source length: a recursive-descent parser
   cannot recurse more times than there are input characters to consume.

2. **Short-input fast path + long-input worker thread.** Inputs of at most
   **200** characters (`FAST_PATH_INPUT_LEN`) parse directly on the current
   thread. Two things together make this safe: a recursive-descent parser
   cannot recurse more times than there are input characters to consume,
   and the ruff parser's empirical overflow threshold on Rust's default
   2 MB thread stack is well above 200 frames (≥ 500 observed in release
   builds). Longer inputs run on a dedicated thread with a 32 MB stack via
   `std::thread::Builder::stack_size`. That stack is not enough on its own:
   the parser recurses once per nested bracket or prefix operator, and
   64 KB of them overflows 32 MB. The parser's `stacker` feature covers the
   rest: once its recursion passes 20 levels it checks the remaining stack,
   and when less than 100 KB is left it continues on a new 1 MB segment
   allocated on the heap. The 32 MB thread is still needed for this
   crate's own AST walkers. Together they let the parser complete on *any*
   input up to
   `MAX_PARSE_INPUT_LEN` without our enumerating which token patterns drive
   its recursion. The parser has no bracket-nesting limit of its own, so
   nesting is bounded only by `MAX_PARSE_INPUT_LEN`.

   wasm32 has no worker thread (see below), so every input takes the fast
   path there.

   The fast-path threshold is deliberately decoupled from
   `MAX_EXPRESSION_DEPTH`: the depth cap is a semantic abuse ceiling on
   AST nesting, while the fast-path threshold is a pragmatic tuning knob
   for parser stack-safety on the caller's thread. Real-world template
   expressions are nearly always under 100 characters, so 200 keeps the
   vast majority of inputs on the cheap path.

3. **Structural AST walker.** After parsing succeeds, `validate_structure`
   carries a `depth` counter and bumps it on every recursive descent into
   a child node. If the counter exceeds `MAX_EXPRESSION_DEPTH`, validation
   fails with `ExpressionErrorKind::ExpressionTooDeep`. Chained comparisons
   (`a < b < c < ...`) are also checked against the limit via the number of
   comparison operators (`ExprCompare::ops.len()`, one less than the number
   of operands).

The evaluator applies a parallel check: `Evaluator::evaluate` — the single
entry point through which every sub-node evaluation flows — carries a
`recursion_depth` field and checks it on entry. ASTs that slip past the
parser-phase check (e.g., a long left-associative binop chain `1+1+...+1`
which produces a deep-but-syntactically-shallow source) are caught here
before they can exhaust the evaluator's stack.

Rust threads default to 2 MB of stack, and Rust cannot recover from stack
overflow via `std::panic::catch_unwind` — it aborts the process. The input
cap + worker thread + the parser's `stacker` feature + depth walker +
evaluator guard together ensure that
no input to `ParsedExpression::new` or `Evaluator::evaluate` can cause a
process abort.

Exceeding the depth limit returns `ExpressionErrorKind::ExpressionTooDeep {
depth, limit: 64 }` with normal caret formatting.

**wasm32.** The wasm32 targets without thread support
(`wasm32-unknown-unknown`, which openjd-for-js uses, and `wasm32-wasip1`)
can't spawn threads: `std::thread::Builder::spawn` returns an error. So on
every wasm32 target (the check is `target_arch = "wasm32"`, which also
covers `wasm32-wasip1-threads`) `ParsedExpression::new` parses every input on
the caller's thread, and the input cap is what keeps that safe. There are
two stacks on wasm32. The shadow stack, in linear memory, holds the frames
whose address is taken. `stacker` can't find its limit there
(`remaining_stack()` is `None`), so when the parser starts (ruff calls
`stacker::maybe_grow` once at parse entry, and again past 20 levels of
recursion) it moves to a fresh 1 MB heap segment, which it frees when the
parse returns. Every wasm32 parse allocates that megabyte. The WebAssembly
engine's own call stack holds a frame for every call, and nothing in the
module can grow it. When it runs out, the engine throws a JS `RangeError`
out of the middle of the parse. That skips every Rust destructor, so the
heap segment leaks (from about 0.5 MB of linear memory per `RangeError` at
`--stack-size=300` to about 1.7 MB at V8's default, since a deeper parse
allocates more before it overflows), and `stacker`'s recorded limit and the shadow
stack pointer are left pointing into it: the module's state is
inconsistent.

The engine's stack limit, not the AST depth limit, decides which inputs fail
this way, because the parser recurses before the depth walker runs. The
engine's optimizing tier uses larger frames than its baseline tier, so a
module that has already parsed many expressions needs more stack for the
same input than a fresh one. Measured in Node.js 24 on arm64 (V8, default
`--stack-size=984` KB, release build), the first `RangeError` comes at
about 1,250 bytes of unclosed `{` and 1,300 bytes of unclosed `(` or `[` in
a fresh module, but at about 850 to 900 bytes of unclosed `{` or `(` once
the module is warmed up (how much depends on what it was warmed up with).
Node.js 22 and 26 needed about a quarter to a third less stack than
Node.js 24 for the same input. Prefix `-` and unclosed `f'{` cost less per byte (about 1,850
and 1,900 bytes in a fresh module), and `a.b.c...` overflows only at about
21 KB, when its deeply left-nested AST is dropped. The length at which an
input overflows grows linearly with the stack size: when warmed up, each
byte of unclosed `{` costs about 1,150 bytes of engine stack.

So on wasm32 `MAX_PARSE_INPUT_LEN` is **512 bytes**. The costliest input of
that length, unclosed `{` or `(`, needs about 400 KB of engine stack in a
fresh module and up to about 600 KB in a warmed one (Node.js 24), so it
fits V8's default with about 1.6 times to spare. `js-tests/expression-length.test.js` in
openjd-for-js checks the deepest shapes at the cap in 720 KB after a
warm-up. A cap of 768 bytes would leave about 10% to spare; 512 keeps a
margin for engines and threads with smaller stacks. Only Node.js was
measured: not browsers, Web Workers, or WASI runtimes such as wasmtime,
whose stacks may be smaller. The bound holds for release builds
only: a debug wasm build needs about twice the stack and overflows on
512 bytes of unclosed `{` at V8's default. Inputs at most 512 bytes long
are well inside this crate's own walkers and the evaluator, which the depth
limit bounds. Each `{{ }}` interpolation in a format string is parsed
separately, so the cap applies to each one, not to the whole string. The
cap makes openjd-for-js reject expressions between 513 bytes and 64 KB that
other targets accept.

**Type depth.** A fourth Rust implementation limit sits next to these: static
typing never builds a type deeper than
[`MAX_TYPE_DEPTH`](../../crates/openjd-expr/src/types.rs) (currently **64**),
for the same reason, since every walk over a type recurses. A comprehension
over an unresolved value types two levels over its element, so 31
comprehensions, each the body of the next, are the most that validate, about
half what the depth limit above allows, and a contrived expression or `let`
chain can type deeper still (wrapping each body of three nested comprehensions
in 29 `([x] if C else 1)`, about 1.4 KB, is 176 deep). Validation rejects such
a template with "Type nesting depth exceeded limit (64)", although the
specification allows it and a run of it would succeed, as the limits above
reject some input the specification allows. See type-system.md § Depth limit.


**Rejected with descriptive errors:**
| Node | Error message |
|------|---------------|
| Lambda | Lambda expressions are not supported |
| Dict, Set | Dict/Set literals are not supported |
| SetComp, DictComp, GeneratorExp | Only list comprehensions are supported |
| Tuple | Tuple literals are not supported; use a list instead |
| NamedExpr (`:=`) | Walrus operator is not supported |
| Starred (`*x`) | Star expressions are not supported |
| JoinedStr (f-strings) | f-strings are not supported |
| TemplateStr (t-strings) | t-strings are not supported; use string concatenation |
| Yield, YieldFrom | Yield expressions are not supported |
| Complex literals (`1j`) | Complex numbers are not supported |
| Bitwise ops (`&`, `\|`, `^`, `~`, `<<`, `>>`) | Bitwise operations are not supported |
| `is` / `is not` | Identity comparison is not supported; use == or != |
| Keyword arguments | Keyword arguments are not supported |

**Structural checks:**
- List comprehensions: max 1 generator, max 1 `if` clause per generator
- A comprehension target must be a single name: no tuple unpacking, and no
  attribute, subscript, list or starred target
- Loop variables must start with a lowercase letter (convention from spec)

## JSON Literal Normalization

The expression language accepts JSON-style literals alongside Python-style:

- `null` → treated as Python `None` → `ExprValue::Null`
- `true` → treated as Python `True` → `ExprValue::Bool(true)`
- `false` → treated as Python `False` → `ExprValue::Bool(false)`

These are normalized during AST validation by checking `Name` nodes against these
identifiers.

## Symbol Collection

After parsing, three sets are collected from the AST:

| Set | Purpose |
|-----|---------|
| `accessed_symbols` | All variable references (Name and dotted Attribute chains), excluding loop variables and function names |
| `called_functions` | All function/method names invoked |
| `local_bindings` | Loop variable names from list comprehensions |

These are used by the model layer for template validation — checking that all referenced
symbols exist in the parameter definitions, and that no comprehension variable shadows
a parameter name.

## Multi-line Expressions

Expressions can span multiple lines via implicit line continuation, as if they were
inside parentheses. An expression containing a newline is parsed with
`ruff_python_parser::parse_parenthesized_expression_range`, the parser's parenthesized
mode, which allows the line breaks without adding a `(` to the text. Every offset the
parser reports, in AST ranges and errors alike, is therefore a byte offset into the
expression as written, and error messages show only the relevant line with its
columns (see [error-formatting.md](error-formatting.md)).

A multi-line expression may end in a `#` comment, as in parentheses in Python. Because
the parser sees no enclosing `(`, a multi-line expression is accepted or rejected as the
same expression on one line is. `x := \n1` and `a\nfor a in b` get a plain syntax
error, where the parenthesized forms get a specific message ("Walrus operator (:=) is
not supported", "Generator expressions are not supported; use a list comprehension"),
multi-line `yield` (`yield\n1`) is a syntax error, and a leading byte-order mark
(U+FEFF) is ignored. Parenthesized mode is therefore not quite the same as writing the
parentheses: `(yield\n1)` still parses.

A syntax error at a single point, such as end of input, underlines the line that
point is on: the whole expression when it has one line, and otherwise that line (for
end of input, the last line), since the caret display shows one line.

The expression is not wrapped in `(...)` before parsing, because that would shift
every offset by one byte, which every consumer would have to undo (a consumer that
didn't would put the caret for a multi-line binary operator one byte right of the
operator, and an operator at the end of a line would also need the caret scan to skip
the line break), and syntax errors could mention a `)` the author never wrote
(`Param.A\nParam.B` would give ``Expected `)`, found identifier``).

## Divergence from Python

The Python implementation uses `ast.parse(expr, mode='eval')` from the standard library.
The Rust implementation uses `ruff_python_parser::parse_expression()` which produces
`ruff_python_ast` types instead of Python `ast` types. The AST structures are nearly
identical, so the evaluator logic translates directly.

Syntax errors are worded differently: the Python implementation reports CPython's
`SyntaxError` messages, and this crate reports Ruff's (see "Error messages" above).
The caret format is the same, but the caret's width and position can differ (for
`(1 + 2`, Python marks one character and this crate the whole expression).
