# Regex Cache and Resource Bounds

How the evaluator caches the regexes the built-in regex functions (`re_match`,
`re_search`, `re_findall`, `re_sub`, `re_split`) and host functions compile, and how
their compiles and searches are charged to the expression budgets. The budgets
themselves are in [evaluator.md](evaluator.md#resource-bounding); the public hooks
(`EvalContext`, `PortableRegex`, `compile_regex`) are in [public-api.md](public-api.md).
Code: `src/eval/evaluator.rs` (the cache), `src/functions/regex.rs` (validation, cost
estimates, searches), `src/function_library.rs` (the hooks).

## Regex Cache

The evaluator maintains a `RegexCache` (a map from `RegexKey` to the compiled regex,
with the memory charged for its entries) that caches compiled regex patterns across
function calls within a single evaluation. The built-in regex functions (`re_match`,
`re_search`, `re_findall`, `re_sub`, `re_split`) call
`EvalContext::get_or_compile_portable_regex`, which checks the cache before validating
or compiling: a hit is neither validated nor charged again. It returns a
`PortableRegex`, which holds the compiled `regex_automata::meta::Regex` and its search
cost (see [Capture Search](#capture-search)) behind an `Arc` the cache shares. Its entries are keyed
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
   [Compile Cost](#compile-cost)) to the evaluator's memory budget, on top of the
   values' `current_memory`: the budget is checked against both, and `peak_memory`
   includes both. Patterns compiled past the cap are *not* charged, since they are not
   retained. This ensures that expressions with many distinct patterns stay within the
   memory limit rather than silently consuming unbounded memory.

3. **Uncached fallback** — when the cache has room but an entry's charge would not fit
   beside what is charged now, the regex is not cached and not charged: it is compiled,
   used for the current call, and dropped, exactly as past the entry cap. Admission
   never evicts other entries, and neither `current_memory` nor `peak_memory` includes
   the charge. A regex that is not retained adds no persistent memory, so the footprint
   stays bounded, and evaluations with a `memory_limit` below one entry (at least
   1 MiB) still run regex functions, paying the compile on every call, as long as the
   limit leaves room for the parse's projection (see
   [Translation Cost](#translation-cost)): `re_search('a', r'\W')` needs 32,904 bytes.

   **Eviction** — the cache is reclaimable. When a memory check (`check_memory`, a
   projection before an allocation) or a tracked value would exceed the limit with
   entries cached, the cache first drops the entries it can release and their charge,
   and the check is made again. So whether an evaluation fits its memory limit does not
   depend on what it cached, and raising the limit never turns a success into a memory
   failure; an evicted pattern is compiled, and charged, again on its next use. An
   entry is released only when dropping it frees its compiled program:
   - a portable entry when the cache holds the last reference to it. The built-in
     functions search only through the `PortableRegex` they hold for the call, so an
     entry in use stays, and stays charged.
   - a host entry when no function is running that `get_or_compile_regex` gave a clone
     of a cached regex to, since a clone shares the entry's program. The evaluator
     clears that flag when each function returns, and evicts host entries in
     `track`, which runs only between function calls. A clone a host function stores
     beyond its own call is the host's memory, like anything else it allocates.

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

What an entry holds is the compiled regex as built. A built-in function searches with a
`regex_automata::meta::Cache` it creates for the call, so the entry's own search caches
stay empty; what a search allocates is charged per call (see
[Capture Search](#capture-search)). A host regex's hit returns a clone of the
`regex::Regex`, whose search caches are likewise the clone's.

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

### Capture Search

A search can allocate far more than its regex's compiled program. The search state is
bounded and charged as follows, for regex-automata 0.4.19. The crate depends on exactly
`=0.4.19`, so a newer release can't be resolved until the lemmas below are rechecked,
and `regex_automata_version_is_the_one_the_search_bound_was_proved_for` fails if
`Cargo.lock` holds any other version. Let H be the HIR of the pattern as compiled (`^(?:P)` for `re_match`), N the
forward Thompson NFA compiled from H with `regex_search_cost`'s configuration, q =
`N.states().len()`, s = `N.group_info().slot_len()` (2 per group, with the whole match),
e the number of stack-frame edges (each union alternate, 2 per binary union, and 1 per
capture state), and h the haystack's length in bytes.

**Charges.** Before its searches, a call projects `check_memory` the search state,
16 × ((q + 2) × (s + 1) + 2 × (e + 2)) bytes. Before each search, including each search
an iteration runs after a match or an empty match, it charges `count_ops` the slot
copies of the positions from the search's start p to its end,
⌈(h − p + 1) × (q + 1) × s / 2048⌉, or with 2 for s in a search for the whole
match only (`re_sub`, `re_split`, and `re_findall` without a group). A pattern without an explicit capture group is
charged neither (see lemma 4). Both are saturating products in `RegexSearchCost`. The
2,048 copies per operation are a fixed constant, not a host measurement: a copy is an
8-byte move, and on an aarch64 Linux host a search that copied 3.8 × 10¹¹ slots ran at
0.073 ns per copy, about 3,400 per 0.25 µs evaluator operation.

The built-ins compile with `regex_automata::meta::Regex` and the configuration the
regex crate's `RegexBuilder` gives it (`portable_meta_config`: the per-regex size limit,
a 2 MiB lazy-DFA cache, leftmost-first, UTF-8 empty matches, UTF-8 syntax), with the
bounded backtracker disabled. With the backtracker on, a 21-state, one-group pattern,
`((?:a|a?a|a??a|[ab]|[ac]|[ad]|[ae]|[af])*)`, allocated 21 MB of backtracking stack on
99,000 `a`s: its stack holds a frame per union alternate per visited (state, position)
pair, and only the visits are capped (2²¹ pairs). The built-ins run their own
`regex_automata::util::iter::Searcher` loops, the loops the regex crate's `captures_iter`
and `find_iter` are (meta `CapturesMatches`, `FindMatches`), with the charge inside
them, and build `re_sub` and `re_split` from the matches as the regex crate's
`replacen` (with `NoExpand`) and meta `Split`/`SplitN` do.
`test_regex_equivalence.rs` compares all five functions with `regex::Regex` over a
generated corpus and chosen cases.

The bound rests on four lemmas about regex-automata 0.4.19.

1. **NFA identity.** The PikeVM searches the forward NFA meta's `Core` builds
   (`meta/strategy.rs`, `Core::new`: `thompson::Compiler` configured by
   `Config::to_thompson_config`, `meta/regex.rs`: `utf8(utf8_empty)`, `reverse(false)`,
   `nfa_size_limit`, `shrink(false)`, `which_captures`, the look matcher). With the
   configuration above these are `utf8(true)`, the per-regex size limit, and
   `WhichCaptures::All`, which is what `regex_search_cost` uses, from the same HIR: meta
   parses the pattern with regex-syntax's default translation, as validation does, and
   `Hir::concat` builds `re_match`'s `^(?:P)` as its parse would.
   `search_cost_counts_the_automaton_states_and_slots` and the slot-copy operation tests
   compare the counts with an NFA regex-automata builds from the pattern string.
2. **Allocation.** A PikeVM cache (`nfa/thompson/pikevm.rs`, `Cache`) has two
   `ActiveStates`, each a `SlotTable` of (q × s + s) `Option<NonMaxUsize>`, 8 bytes
   each (`SlotTable::reset`: a row per state plus `slots_for_captures` = s of scratch),
   and a `SparseSet` of two `Vec<StateID>` of q 4-byte entries; and a stack of
   `FollowEpsilon`, 16 bytes. `epsilon_closure_explore` pushes a frame per union
   alternate after the first, per binary union, and per capture state it enters, and
   enters each state at most once per closure, so the stack holds at most e + 1 frames,
   and its capacity at most twice that. With the meta cache's `capmatches` and the
   one-pass cache's explicit slots (s each), the total is at most
   16(q + 1)s + 16q + 32(e + 1) + 16s ≤ 16((q + 2)(s + 1) + 2(e + 2)). The slot table
   is allocated on the PikeVM's first use (`meta/wrappers.rs`, `PikeVMCache::get`).
   `regex_cache_heap.rs` measures it for `(a)` repeated 1,000 times.
3. **Work.** `search_imp` steps `at` from the search's start to its end inclusive,
   h − p + 1 positions. At each, each state enters the set for that position at most
   once (`SparseSet::insert`); entering a byte-consuming or match state copies one
   thread's s slots (`epsilon_closure_explore`), a capture state writes one slot and
   its restore frame another, and a match copies s slots once. So a search copies at
   most (h − p + 1)(q + 1)s slots. A search for the whole match only runs with the
   two slots of the whole match (`SlotTable::setup_search` sets the copied length to
   the caller's slots), so (h − p + 1)(q + 1) × 2. One-pass DFA and lazy-DFA searches copy at most s
   slots per position. Iteration runs one search per match from the previous match's
   end, each up to the haystack's end, which the per-search charge covers
   (`capture_search_iterations_are_charged_per_search`).
4. **Engine coverage.** With the backtracker disabled, a meta cache (`meta/strategy.rs`,
   `Core::create_cache`) holds `capmatches`, the PikeVM cache, the one-pass cache, and
   the forward, reverse and reverse-inner lazy-DFA caches. Each lazy-DFA cache is capped
   by `hybrid_cache_capacity`, 2 MiB, so 6 MiB together; they are not charged, as
   fixed-size state like the parse's stack. The one-pass DFA itself is built at compile
   and charged in `entry_bytes`. For a pattern without an explicit capture group, s =
   2 and q is bounded by the size limit (a pattern of 30,005 states compiled; 40,005
   didn't), so its PikeVM state is at most about 1.5 MB, also uncharged; the time such
   a PikeVM search takes is not charged either.

`regex_cache_heap.rs` also checks a generated set of capture patterns: each search's
heap stays within the projection plus the 6 MiB of lazy-DFA caches.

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

