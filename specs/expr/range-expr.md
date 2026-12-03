# Range Expressions

## Overview

`RangeExpr` represents a set of integers written as a range expression like `"1-10"`,
`"1-10:2"`, or `"1-5,10-15"`. It's used for frame ranges and other integer sequences
in job templates. Its value is its list of values in increasing order (Template Schemas
§3.4.1.1.1); how it was written is not part of the value. It is stored as the runs of its
canonical form, so equality, hashing, and `Display` all follow from the values alone.

Defined in `range_expr.rs`.

## Syntax

```
range_expr  = sub_range ("," sub_range)*
sub_range   = integer                        # single value: "5"
            | integer "-" integer            # range with step 1: "1-10"
            | integer "-" integer ":" integer # range with step: "1-10:2"
```

Examples:
- `"5"` → [5]
- `"1-10"` → [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
- `"1-10:2"` → [1, 3, 5, 7, 9]
- `"1-5,10-15"` → [1, 2, 3, 4, 5, 10, 11, 12, 13, 14, 15]
- `"10-1:-1"` → [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] (written descending, which requires a
  negative step; the value is in increasing order)
- `"10-1:-3"` → [1, 4, 7, 10] (written descending with step)

Note: Descending ranges (where start > end) require a negative step. `"10-1"` without
a step is invalid. Use `"10-1:-1"` for step -1, or `"10-1:-N"` for larger steps.

## Internal Representation

```rust
pub struct RangeExpr {
    ranges: Vec<IntRange>,          // the runs of the canonical form
    cumulative_lengths: Vec<u64>,   // exact cumulative lengths for binary
                                    // search indexing (mirrors the Python
                                    // reference's _range_length_indices)
    length: u64,                    // packed: low 63 bits = exact element count,
                                    // MSB = contiguous display flag
}

struct IntRange {
    start: i64,  // first value
    end: i64,    // inclusive, actual last value
    step: i64,   // always positive after construction
}
```

An `IntRange` is one arithmetic progression. Ranges are stored in ascending order with
positive steps regardless of how they were specified. Descending ranges like `"10-1:-1"`
are normalized to ascending form during `IntRange::new`, and an end that the step does not
reach is replaced by the last value reached (`"1-10:4"` stores end 9): the original
spelling is not retained.

This follows Template Schemas §3.4.1.1.1: a range expression's value is its list of
values in increasing order, and the written order is not part of the value. It also
removes a class of edge cases (descending-with-positive-step, one-element ranges) from
the indexing arithmetic.

**Divergence from the Python reference:** openjd-model-for-python keeps the written
direction of a descending element that is not merged with another, so its task order
differs: `"10-1:-3"` gives tasks 10, 7, 4, 1 there and 1, 4, 7, 10 here. The expansion
goldens (`specs/model/parameter-space.md`, Expansion order checks) record each such case.

### Canonical runs

Every constructor (`from_str`, `from_ranges`, `from_values`, `slice`, and deserialization)
normalizes `ranges` to the **runs of the canonical form** of Template Schemas §3.4.1.1.1.
Over the sorted values $v_1 < \dots < v_n$, runs are taken greedily from the left: at
$v_i$, let $s = v_{i+1} - v_i$ and extend to the last $v_j$ reached with constant
difference $s$; a run of three or more values is $v_i..v_j$ and the next run starts at
$v_{j+1}$, otherwise $v_i$ is a run alone and the next run starts at $v_{i+1}$. So each run
is one value (stored with step 1) or three or more values, never two, and the runs are a
function of the list of values alone:

| Written | Runs | `Display` |
|---------|------|-----------|
| `"1,3,5,7,9"`, `"1-9:2"`, `"1-10:2"` | 1..9 step 2 | `"1-9:2"` |
| `"1-2"`, `"1,2"` | 1; 2 | `"1,2"` |
| `"13-18,19"`, `"19-18:-5,13-18"` | 13..19 step 1 | `"13-19"` |
| `"2,4,6,8,9,10"` | 2..8 step 2; 9; 10 | `"2-8:2,9,10"` |
| `"1,3,5-7"` | 1..5 step 2; 6; 7 | `"1-5:2,6,7"` |
| `"1,3,4,5"` | 1; 3..5 step 1 | `"1,3-5"` |

`canonical_runs` computes the runs from a sequence of progressions whose values are
strictly increasing, **without listing the values**. This is the informative algorithm of
§3.4.1.1.1: a run walks positions (progression, offset); along a progression whose step
equals the run's difference it jumps to that progression's end in one move, and across a
boundary it compares the next progression's first value. Each progression is visited a
bounded number of times, so the work is O(k) in the number of progressions and never
depends on the number of values; the output has at most two runs per progression. A
range like `"1-6000000000000000000"` or `"0-4000000000000000000:2,4000000000000000001"`
(more than 10^18 values) is canonicalized, compared, and printed in constant time.

Per constructor:

- `from_str` and `from_ranges`: O(k log k) to sort the k elements, then O(k).
- `from_values`: the list is already expanded, so O(n log n) to sort and O(n) for the
  runs.
- `slice`: O(log m + k), where k of the source's m runs overlap the index span
  `start..stop` (a binary search finds the first), producing at most one progression per
  overlapped run (two single values when two selected values are further apart than
  `i64::MAX`), then O(k) to canonicalize.

Each of these also rejects a value with more than `MAX_RANGE_EXPR_CHUNKS` runs (see
Defensive Caps), within the same bounds.

Differences between consecutive values are computed as `u64` (`abs_diff`), since two
values can be up to 2^64 - 1 apart. The step of a run of three or more values is at most
half its span, so it always fits `i64`.

## Canonical Form (`Display`)

`Display` writes the canonical form: each run as `x` (one value), `x-y` (step 1), or
`x-y:s`, in base 10 with a leading `-` for negatives, joined by `,` with no white space.
Because the runs are stored, this is O(number of runs). Every path that writes a range
expression value as a string goes through it: `string(r)`, `+` with a string,
format-string interpolation, `repr_py`/`repr_json`/`repr_pwsh`, the JSON and display forms
of a list containing a range, and the model, sessions, and CLI layers that print task
parameter values. The canonical form parses back to the same value and prints the same
string again, for every nonempty value (every value is within the run cap of Defensive
Caps). (The empty value,
from an empty list or an empty slice, writes `""`, which does not parse: the canonical
form is defined for one or more values, and a range expression cannot be empty.) The only other form is the contiguous chunk form (see Contiguous Display
Mode).

`IntRange` also implements `Display`, writing one progression as `x`, `x,y` (two values),
`x-y`, or `x-y:s`; for a run of the canonical form this is the run's text. It is used in
error messages about elements, like the overlap error.

## Equality and Hashing

Two `RangeExpr` values are equal exactly when they have the same list of values
(Expression Language §1.2.5): `range_expr("1,3,5,7,9") == range_expr("1-9:2")` is `true`.
Since the runs are canonical, `PartialEq` compares `ranges` (O(number of runs), no
expansion) and `Hash` hashes them, which keeps `Hash` consistent with `Eq`. The
contiguous display flag is not part of the value. `ExprValue` equality and hashing for
`range_expr` delegate to these, and so do the model's `TaskParamRange` equality and chunk
containment checks.

**Divergence from the Python reference:** openjd-model-for-python's `IntRangeExpr`
(0.13.0) predates the canonical form: `str()` writes the elements it stored
(`str(IntRangeExpr.from_str("1,3,5,7,9"))` is `"1,3,5,7,9"`, and `"19-23:5,13-18"` is
`"13-18,19"`), and `==` compares those elements, so `"1,3,5,7,9"` and `"1-9:2"` are
unequal. The same holds for a value built from a list: `range_expr([1,2,4,6])` is
`"1,2-6:2"` in openjd-rs, while Python's `IntRangeExpr.from_list([1,2,4,6])` (0.13.0 and
0.14.0) and an openjd-cli 0.8.0 template expression give `"1,2,4,6"`. openjd-rs follows the specification (Template Schemas §3.4.1.1.1, Expression
Language §1.2.5), which defines both by value.

## Parsing

`RangeExpr::from_str(s)` uses a self-contained tokenizer and recursive descent parser:

- **Tokenizer** produces: POSINT, HYPHEN, COLON, COMMA tokens
- **Parser** consumes tokens to build `IntRange` values
- Validates no overlapping ranges
- Validates steps are positive and non-zero

## Defensive Caps

One cap, `MAX_RANGE_EXPR_CHUNKS`, bounds a `RangeExpr` two ways, as defense in depth
against pathological inputs. A parameter value flowing through `from_str_coerce` is not
protected by the evaluator's memory limit, so an unbounded input here would allocate
proportional memory before evaluation begins.

| Constant | Value | Check |
|---|---|---|
| [`MAX_RANGE_EXPR_CHUNKS`](../../crates/openjd-expr/src/range_expr.rs) | 50,000 | Count of comma-separated elements parsed or passed to `from_ranges`; count of runs in the canonical form of every value |

**Elements.** `parse_range_expr` checks the element count as each element is appended,
before normalization (so an attacker cannot force the parser to consume gigabytes of
comma-separated source text), and `from_ranges` checks it again (so direct callers of
`from_ranges` cannot bypass the cap).

**Runs.** Canonicalization can split an element into two runs (`"0-1,3-4"` is
`"0,1,3,4"`), and values computed by `from_values` (`range_expr(list)`) and `slice` can
have many runs, so every constructor also rejects a value whose canonical form has more
than `MAX_RANGE_EXPR_CHUNKS` runs: `from_str`, `from_ranges`, deserialization (which goes
through `from_ranges`), `from_values`, and `slice`. They share one check, in
`from_increasing`, through which every computed value is built (the empty value of an
empty slice has no runs). The error is `Range expression has too many sub-ranges in
canonical form (50002); maximum is 50000`, with the count of runs. `canonical_runs` counts
the runs beyond the cap but does not store them, so the check stays O(number of
progressions) in time and allocates at most `MAX_RANGE_EXPR_CHUNKS` runs; it never lists
values. In the expression language the error carries the caret of the `range_expr` call or
the subscript that computed the value.

So **every `RangeExpr` has at most `MAX_RANGE_EXPR_CHUNKS` runs**, and its canonical form
(`Display`) and its serialized form are always accepted again, as an equal value. That
holds for computed values too: a value the evaluator produces survives serde transport (a
serialized `StepParameterSpace`, or `SerializedSymbolTable::to_symtab`, which re-parses the
canonical string). The tests in `test_range_expr_canonical.rs` check this round trip at the
cap for each constructor.

An input of at most 25,000 elements has at most 50,000 runs, so it is always accepted. In
particular every input of at most 10,000 elements, the only cap before range expressions
were stored in canonical form, is still accepted: 5,001 and 10,000 two-value elements
(10,002 and 20,000 runs) both parse.

A computed value can have more runs than the value it came from, so these are the callers
that can reach the run cap with inputs that are themselves within it:

- `range_expr(list)` with more than 50,000 values no three of which (consecutive in
  sorted order) are equally spaced, for example `range_expr([i * i for i in range(50001)])`.
- A slice. With step 1 (a window of consecutive values) the canonical form has at most
  two more runs than the runs of the source that the window intersects: cutting a run
  of three values to two leaves two runs, at each end (`"0-2,4-6"[1:5]` is `"1,2,4,5"`).
  With a larger step it can have up to about as many runs as selected values: every
  second value of runs of three values each is one and a half runs per run.
- `NONCONTIGUOUS` chunking in openjd-model, whose chunks are windows of the range (see
  `specs/model/parameter-space.md`, Noncontiguous Static Chunking and Adaptive Chunking).

The cap targets the **source-text and heap dimensions** of a `RangeExpr`.
It does not bound the logical element count of any single chunk: `RangeExpr`
stores chunks symbolically as `(start, end, step)`, so a one-chunk range
`"1-100000000000"` allocates a single `IntRange` regardless of its 10¹¹
logical length. The model layer relies on this laziness to support very
large parameter spaces (millions of frames, billions of iterations) without
materialization. Downstream conversion (`list(range_expr)`, comprehensions
over the range) is already bounded by the evaluator's per-element operation
charge and memory limit. (The count is bounded only by `MAX_RANGE_EXPR_LEN`; see Value
Bounds.)

**Divergence from the Python reference and the specification:** the cap is an
implementation limit. Template Schemas §3.4.1.1.1 places no limit on the number of
elements of a range expression or of runs in its canonical form, and openjd-model-for-python
(0.13.0) has none: its `IntRangeExpr.from_str` accepts 50,001 elements and 30,000
two-value elements (`"0-1,3-4,..."`, 60,000 runs in canonical form), and its
`IntRangeExpr.from_list` accepts 60,000 isolated values (the squares), all of which
openjd-rs rejects.

This cap is orders of magnitude above any realistic render-farm frame
range: real multi-chunk inputs select frames from a handful of shots, well
under 50,000 chunks. Hitting the cap means either a malicious input or a
codegen bug upstream — both warrant failing loudly.

Exceeding the cap produces an `ExpressionError` whose message names the
violated limit. The crate does not allocate a dedicated
`ExpressionErrorKind` variant for this case because `RangeExpr::from_str`
errors are routed through `ExpressionError::parse_error` to match the
existing diagnostic style.

## Value Bounds

A range value or endpoint may be **any `i64`**, a step may be any nonzero `i64` except
`i64::MIN`, and a range expression holds **at most `MAX_RANGE_EXPR_LEN` = `i64::MAX`
values**:

- `i64::MIN` (-2^63) is a value like any other, through parsing, `IntRange::new`,
  `RangeExpr::from_values`, and `RangeExpr::from_ranges`. The parser reads an integer's
  sign together with its digits, so `"-9223372036854775808"` parses, and the canonical
  form of a value that holds it parses back to the same value.
- A step of `i64::MIN` is rejected with an integer overflow error
  (`ExpressionErrorKind::IntegerOverflow`), because `IntRange` stores a step as its positive
  magnitude, an `i64`, and 2^63 is not one (see the deviation below).
- A range or element with more than `i64::MAX` values is rejected with
  `Range expression has too many values; the maximum is 9223372036854775807`. So
  `"-9223372036854775808,9223372036854775807"` (two values), `"1-9223372036854775807"` and
  `"-9223372036854775808--2"` (the largest count) are accepted, and
  `"-9223372036854775808--1"` (2^63 values) and `"-9223372036854775808-9223372036854775807"`
  (2^64 values) are not.

The count bound exists because the expression language's `int` is 64-bit: `len(r)` and
every index into `r` must fit one. With it, counts and cumulative lengths are exact in
`u64` and convert to `i64` exactly, index arithmetic in `slice` and `get` is plain
`i64`/`u64`, and the element count never reaches the contiguous flag packed into the
length field's high bit. Spans between values, however, can reach 2^64 - 1, so
`IntRange` computes them with `abs_diff` (u64) and applies offsets with
`wrapping_add_unsigned`, which is exact because each result is a value of the range.

`RangeExpr::len` and `IntRange::len` return that exact `u64` count, and `IntRange::get`
takes a `u64` index, on every target. A `usize` would be exact only on 64-bit targets: on a
32-bit target such as wasm32 (openjd-for-js), `"1-5000000000"` has more values than a
`usize` can count. Where an evaluator function charges an operation or memory budget, both
`usize`, by a range's length, it uses the crate-private `len_saturating`, which saturates at
`usize::MAX`, and a sum of two lengths uses `saturating_add` (on 32-bit,
`range_expr('1-2147483648') + range_expr('1-2147483648')` would otherwise wrap to a charge
of 0). The evaluator's counters saturate too, and a counter at `usize::MAX` counts as over
every limit, `usize::MAX` included (see `evaluator.md`, Operation Counting), so a charge
that does not fit a `usize` is always rejected: on a 32-bit target even the largest limit a
caller can set rejects what a 64-bit target counts exactly and rejects. The error message
then reads `Expression operation count (at least 4294967295) exceeded limit (...)`, where a
64-bit target reports the full count.

**Deviation from Template Schemas §3.4.1.1.1:** the specification does not constrain the
number of values a range expression expands to, and expects an implementation that bounds
Tasks to limit the Task count instead. openjd-rs rejects a range expression with more than
`i64::MAX` values at construction, because the Expression Language's `int` is 64-bit
(§1.2.1) and `len(r)` and every index into `r` must be an `int`. No 64-bit implementation
can report the length of such a range, and every range of practical size is far below the
bound. (Accepting such a range and failing only in `len()` and indexing would remove the
deviation at the cost of making those operations partial.)

**Deviation from Template Schemas §3.4.1.1.1:** the specification allows any nonzero
integer as a `<Skip>`, and the Expression Language's `int` includes -2^63. openjd-rs rejects
a step of -2^63, as in `"0--9223372036854775808:-9223372036854775808"` (the two values
-2^63 and 0) or `"5-5:-9223372036854775808"` (the one value 5), with
`Integer overflow: result is outside the 64-bit signed range`. A progression stores its
step as a positive `i64` (`IntRange::step`), and the magnitude 2^63 is not one; a step that
large selects at most two values. The `IntRangeExpr` of openjd-model-for-python (0.14)
accepts both expressions. No conformance case uses this step.

**Divergence from the Python reference:** Python's implementation uses arbitrary-precision
integers and accepts any endpoint and any count. Values beyond `i64` cannot occur in an
openjd-rs expression, whose `int` is 64-bit. In openjd-model-for-python 0.14 this holds for
`IntRangeExpr` (INT task parameter ranges); its expression path (`range_expr()` and
`RANGE_EXPR` job parameters) rejects -2^63 with `Invalid integer '9223372036854775808'`,
where openjd-rs accepts it.

The model narrows the domain further for `CHUNK[INT]` task parameters (magnitudes below
2^62), whose chunking arithmetic is plain i64; see
[model parameter-space.md](../model/parameter-space.md#chunking).

## Indexing

`RangeExpr` supports O(log n) random access via binary search on `cumulative_lengths`:

```rust
let r = RangeExpr::from_str("1-5,10-15")?;
r[0]   // → 1
r[4]   // → 5
r[5]   // → 10
r[10]  // → 15
r.len() // → 11
```

The `cumulative_lengths` array stores cumulative element counts, enabling binary search
to find which sub-range contains a given index, then computing the element within that
sub-range.

## Iteration

`RangeExpr` implements `IntoIterator` and provides `iter()`. Iteration is lazy — it
walks through sub-ranges without materializing the full list.

## Conversion

| From | To | Method |
|------|----|--------|
| `&str` | `RangeExpr` | `RangeExpr::from_str(s)` |
| `Vec<i64>` | `RangeExpr` | `RangeExpr::from_values(values)` — sorts, deduplicates, finds the canonical runs |
| `RangeExpr` | `String` | `to_string()` — canonical form (or `<N>-<M>` with the contiguous flag) |
| `RangeExpr` | `Vec<i64>` | `iter().collect()` |
| `RangeExpr` | `ExprValue::ListInt` | Via `list()` function in expression language |

`from_values` sorts and deduplicates the input, then finds the runs of the canonical
form. For example, `[1, 3, 5, 7, 9]` becomes `"1-9:2"` and `[1, 3, 4, 5]` becomes
`"1,3-5"`.

## Slicing

`RangeExpr` supports slicing with `slice(start, stop, step)`, returning a new `RangeExpr`
without materializing elements:

```rust
let r = RangeExpr::from_str("1-100")?;
let sliced = r.slice(10, 50, 2)?;  // elements at indices 10, 12, 14, ..., 48
```

The algorithm operates in O(log m + k) time, where m is the number of sub-ranges and k
the number that the index span `start..stop` overlaps: a binary search over the cumulative
lengths finds the sub-range holding `start`, and the walk computes intersections with the
requested index range until it passes `stop`. Cutting a range into consecutive windows, as
`CHUNK[INT]` chunking does, so costs O(m + windows) in total plus the binary searches. No element
vector is allocated — the result is a new `RangeExpr` built directly from computed
progressions and then canonicalized, so `range_expr("1-10")[::2]` is written `"1-9:2"`
and equals `range_expr("1,3,5,7,9")`. Step must be positive.

When a slice selects exactly two values from one run and their spacing
(`run_step × slice_step`) exceeds `i64::MAX`, they are passed to canonicalization as two
single values, since the combined step does not fit an `IntRange` step.

A slice can have more runs than the value it slices, so it fails if its canonical form
has more than `MAX_RANGE_EXPR_CHUNKS` runs (see Defensive Caps).

## Containment

`RangeExpr` supports O(log n) containment checks via binary search:

```rust
let r = RangeExpr::from_str("1-10:2")?;  // 1, 3, 5, 7, 9
r.contains(5)  // → true
r.contains(4)  // → false
```

## Contiguous Display Mode

`RangeExpr` supports a contiguous display flag for the one value the specification does
not write in canonical form: a `CONTIGUOUS` chunk of a `CHUNK[INT]` task parameter, which
is always written `<N>-<M>`, even with one or two values (Template Schemas §3.4.1.5,
Expression Language §1.2.2):

```rust
let r = RangeExpr::from_str("5")?.with_contiguous(true);
r.to_string()  // → "5-5" (not "5")

let r = RangeExpr::from_str("5-6")?.with_contiguous(true);
r.to_string()  // → "5-6" (not "5,6")

let r = RangeExpr::from_str("1-10")?.with_contiguous(true);
r.to_string()  // → "1-10" (unchanged)
```

When the flag is set and the values are contiguous (`last - first + 1 == len`), `Display`
writes `"{first}-{last}"`; otherwise it writes the canonical form. The model layer sets
the flag on every `CONTIGUOUS` chunk it builds, the CLI sets it on a `--task-param` or
`--tasks` value for a `CONTIGUOUS` `CHUNK[INT]` parameter, the session sets it on a
`CHUNK[INT]` value given as a string written `<N>-<M>` (`Session::chunk_param_value`), and every string path (`Task.Param`,
`Task.RawParam`, `string()`, `repr_*`, `+`) goes through `Display`, so the chunk form
reaches all of them. The flag is not transported: `Serialize` writes the runs and their lengths with the flag
bit masked out of `length`, and
`SerializedSymbolTable` carries the value as its string (`"5-5"`), which `to_symtab`
parses back without the flag, so `string()` of the received value is `"5"`. No path in
openjd-rs transports a chunk value this way; sessions receives the `TaskParameterSet`
in-process.

The flag is packed into the high bit of the `length` field to avoid increasing the
struct size. The packing matters because `RangeExpr` is instantiated **once per task**
during step parameter space chunking — a step producing a million tasks allocates a
million `RangeExpr` chunk descriptors, so an extra 8 bytes per instance would cost
8 MB for that one step. The flag is not part of the value: it does not affect equality,
hashing, or iteration, and no constructor preserves it, so a range computed from a chunk
(a slice, `range_expr(list(...))`) is written in canonical form.

## Expression Language Integration

In the expression language, `RangeExpr` values support:

| Operation | Result |
|-----------|--------|
| `len(r)` | Element count |
| `r[i]` | Index access |
| `r[i:j]` / `r[i:j:k]` | Slice → `range_expr` (in canonical form) for a positive step, `list[int]` for a negative step |
| `x in r` | Containment check |
| `min(r)` / `max(r)` / `sum(r)` | Aggregate operations |
| `list(r)` | Convert to `list[int]` |
| `string(r)` | Canonical string form |
| `r + r2` | Concatenate → `list[int]` |
| `r + list` / `list + r` | Concatenate as `list[int]` with the list → the common element type (`list[float]` with a `list[float]`, empty or not); an incompatible list fails, naming the operands in order ("Cannot concatenate range_expr and list[string]", "Cannot concatenate list[string] and range_expr") |
