# Regex Cache and Resource Bounds

How the evaluator caches the regexes the built-in regex functions (`re_match`,
`re_search`, `re_findall`, `re_sub`, `re_split`) and host functions compile, and how
their compiles and searches are charged to the expression budgets. The budgets
themselves are in [evaluator.md](evaluator.md#resource-bounding); the public hooks
(`EvalContext`, `PortableRegex`, `compile_regex`) are in [public-api.md](public-api.md).
Code: `src/eval/evaluator.rs` (the cache), `src/functions/regex/` (validation, cost
estimates, searches), `src/function_library.rs` (the hooks).

## Regex Cache

The evaluator maintains a `RegexCache` (a map from `RegexKey` to the compiled regex,
with the memory charged for its entries) that caches compiled regex patterns across
function calls within a single evaluation. The built-in regex functions (`re_match`,
`re_search`, `re_findall`, `re_sub`, `re_split`) call
`EvalContext::get_or_compile_portable_regex`, which checks the cache before validating
or compiling: a hit is neither validated nor compiled again, and is charged no
operations (see item 4). It returns a
`PortableRegex`, which holds the pattern's search engines (`CountedRegex`) and their search
cost (see [Search Cost](#search-cost)) behind an `Arc` the cache shares. Its entries are keyed
`Portable { pattern, anchored }`, by the pattern as given and whether it is compiled as
`^(?:pattern)` (`re_match`), so `re_match` never finds an entry another function
compiled for the string `^(?:pattern)`. `get_or_compile_regex`, for host functions,
keys its unvalidated entries `Host(pattern)`, which the regex functions never look
up. A lookup borrows the pattern (through `RegexKeyView`), so a hit copies nothing;
only a miss makes the owned key it caches. The entries a host function was lent are
tracked by their insertion order. This avoids recompiling the same pattern when used multiple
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
   When the cap is reached, a miss first evicts the releasable entry (see item 3)
   cached first, in insertion order rather than by use, so an early pattern that is
   hit often still goes first, and caches the new one. Only when every entry is leased
   or lent is the new regex used uncached, charged while its function runs.

2. **Memory charging** — every compiled regex is charged its estimated `entry_bytes`
   (see [Compile Cost](#compile-cost)) for as long as it is live, on top of the values'
   `current_memory`: the budget is checked against the sum, and `peak_memory` includes
   it, taken after any eviction the check makes. The estimate is projected with `check_memory` before the regex is built. A
   cached entry carries the charge while it is cached. A regex compiled when the cache
   is full is charged while the function that asked for it runs, and released when
   that function returns. So a regex function needs at least one entry's charge, 1 MiB
   plus its pattern, beside the expression's values: under a 500,000-byte limit,
   `[len(re_findall('x' * (i + 1), 'x+')) for i in range(3)]` fails with "Expression
   memory usage (1049498 bytes) exceeded limit (500000 bytes)".

3. **Eviction** — the cache is reclaimable. When a memory check (`check_memory`, a
   projection before an allocation, including the one before a compile) or a tracked
   value would exceed the limit with entries cached, the cache first drops the entries
   it can release and their charge, and the check is made again. An evicted pattern is
   compiled, and charged, again on its next use. An entry is released only when
   dropping it frees its compiled program:
   - a portable entry when the cache holds the last reference to it. The built-in
     functions search only through the `PortableRegex` they hold for the call, so an
     entry in use stays, and stays charged.
   - a host entry unless the running function was given a clone of it by
     `get_or_compile_regex` (a clone shares the entry's program). The evaluator keeps
     the set of entries it lent the running function, and clears it when the function
     returns. A clone a host function stores beyond its own call is the host's memory,
     like anything else it allocates.

   A regex a host function compiles through the public `compile_regex` or
   `PortableRegex::compile` is charged with `EvalContext::hold_call_memory` until that
   function returns; a regex it keeps after returning is the host's memory.

   These charges are made beside what the evaluator has charged for the expression's
   values, which inside a comprehension include the list it has built so far.

   A `PortableRegex` a host function keeps from the evaluator's
   `get_or_compile_portable_regex` after it returns keeps the cache entry shared, so
   the entry stays cached and charged for the rest of the evaluation: conservative, as
   the program is still live.

   Because a live regex is charged the same whether or not it is cached, and only what
   can be freed is released, whether an evaluation fits its memory limit does not
   depend on what it cached, and raising the limit never turns a success into a memory
   failure (`regex_cache_admission_keeps_success_monotonic_in_the_memory_limit`,
   `host_regexes_keep_success_monotonic_in_the_memory_limit`). A cache hit makes its
   compile's largest memory check again, less the entry's own charge, which the cache
   already holds, so it fits exactly when a miss would
   (`regex_cache_hits_are_checked_like_misses`). The check holds nothing, and a hit is
   charged no operations.

4. **Operation charging** — a miss is charged its compile's estimated `ops` before
   compiling, and a hit is charged nothing beyond its function's own charges (the call
   and its string's length), so a pattern used in a comprehension pays its compile's
   operations once while it stays cached. Which lookups hit is the same on every run of
   one expression with the same inputs and limits: the cache evicts the releasable entry
   cached first when it is full, and every releasable entry when a memory check would
   otherwise fail, and both are deterministic. So the operation count is reproducible at
   a given memory limit, but can differ between limits, in either direction: which
   entries a memory-pressure eviction drops depends on when it happens, and the entry
   cap evicts in insertion order, so a larger limit can move an eviction to a point
   where it drops an entry a smaller limit's earlier eviction had let be cached again.
   A lookup of an evicted pattern is a miss, charged its compile again, so raising the
   memory limit can raise the operation count, and can turn a success into an
   operation-limit failure
   (`regex_operation_counts_are_the_same_on_every_run`,
   `a_regex_evicted_by_the_entry_cap_is_charged_its_compile_again`). Every compile is
   charged, so the operation budget bounds the number of compiles: each charges at least
   65 operations, so at most 153,846 run under the default limit of 10,000,000.

### Compile Cost

`functions::regex::cost::regex_compile_cost` estimates what compiling a pattern costs from
its `regex_syntax` HIR, parsed with the same defaults `RegexBuilder` uses. The
evaluator's `get_or_compile_regex` and the `EvalContext` default compile through
`functions::regex::compile_regex`. The evaluator's `get_or_compile_portable_regex` and
the `EvalContext` default, `PortableRegex::compile`, compile through
`functions::regex::compile_portable_regex`, which validates the pattern and uses
validation's parse for the estimate. Both charge before each expensive step, so a step
the budgets can't pay for never starts:

1. 64 plus the compiled pattern's length, to `count_ops`, before parsing. For a
   built-in function, validation's source checks (empty pattern, the `\z` and brace
   escapes) come first.
2. The AST's memory, 256 bytes per pattern byte, projected with `check_memory` before
   parsing, and k² / 128 operations for the k places a named group can start (`(?P<`
   or `(?<`), since the parser inserts each name into a sorted list: 27,000 names in
   descending order took 0.93 s to parse.
3. The translation to HIR, estimated from the AST (see
   [Translation Cost](#translation-cost), which counts an alternation's branches times
   the ranges they hold, for the union of an alternation of classes): its ranges, class
   unions, nesting and case-insensitive literals to `count_ops`,
   then its memory without the fold walk projected with `check_memory`, then (under
   case-insensitive matching) the fold walk, computed from the AST, to `count_ops`,
   then its memory with the fold walk projected, before translating.
4. The rest of the compile's `ops`, from the HIR, then the literal extraction and the
   prefilters the regex crate builds for the pattern, to `count_ops` (see
   [Literal Prefilters](#literal-prefilters)), then the build's memory projected with
   `check_memory` (`build_bytes`: `entry_bytes` plus `REGEX_BUILD_BYTES_PER_COST_UNIT`,
   200, per unit, for the compiler's working state beside the finished programs;
   `[ab]{0,8193}` peaked at 2,812,869 bytes in its build for a 1,311,052-byte entry),
   before building the regex. A built-in function's search cost is read from the
   forward NFA its engines are built with (see [Search Cost](#search-cost)).

For a built-in function, the dialect checks on the AST come right after parsing,
before step 3, and those on the HIR right after translating, so a pattern the dialect
excludes is reported as such unless steps 1 and 2 exceed a budget. `re_sub` reports,
in order, an empty pattern, a pattern the dialect excludes, one that doesn't parse or
nests groups too deeply, an invalid replacement, and the compile's errors (such as the
size limit): with an invalid replacement it validates the pattern
(charged as above, so a budget error from that validation comes first) but doesn't
compile or cache it.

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

From the units, with crate-internal constants in `functions/regex/`:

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
  pattern length + the kept prefilters' projection (see
  [Literal Prefilters](#literal-prefilters)). The estimated size is min(units × `REGEX_BYTES_PER_COST_UNIT` (160),
  `MAX_REGEX_PROGRAM_BYTES` (3 MiB)) plus a one-pass part. The per-unit figure covers
  the most program heap per unit measured (up to about 145 bytes, for a pattern with
  an inner literal, for which the regex crate also keeps a reverse program of the part
  before the literal). The program cap is those three programs at `REGEX_SIZE_LIMIT`
  each. The compiled pattern length pays for the cache key (the pattern as given, no
  longer than the compiled one). The 1 MiB floor covers what a small compiled regex
  keeps beside its program. A built-in function's engines (see [Search Cost](#search-cost))
  are a subset of what the meta regex builds for a host regex, the same forward and
  reverse NFAs and one-pass DFA (or, for an alternation of at least 3,000 literals, the
  same Aho-Corasick automaton) and at most the meta regex's prefix prefilter, without
  the reverse program of the part before an inner literal, so the estimate covers them:
  over 24 patterns measured (program-heavy repetitions, captures, Unicode classes,
  large literal alternations and prefilters, compiled as `re_search` and `re_match`
  compile them), a built-in function's compiled regex kept at most 0.95 of its
  `entry_bytes` and its build peaked at most 0.95 of its largest memory check; for 8
  of them timed best of 5 on a loaded host, the build took 0.12 to 0.50 µs per
  operation charged, about meta's build time or less for program-heavy patterns.
- **The one-pass part** is charged when the HIR has an explicit capture group or a
  Unicode word boundary, the patterns for which the regex crate tries to build a
  one-pass DFA (it keeps none when the program isn't one-pass):
  units × byte classes × `REGEX_ONEPASS_BYTES_PER_UNIT_CLASS` (24), capped at
  `MAX_REGEX_ONEPASS_BYTES` (1 MiB, the regex crate's default one-pass size limit). The
  byte classes are estimated from the boundaries the walk sees: each literal byte and
  each byte range of a class splits the 256 byte values, and a word boundary splits
  them at the ASCII word bytes and at 0x80.

What an entry holds is the compiled regex as built. A built-in function searches with
search state it creates for the call (`CountedCache`), so the entry holds no search
state; what a search allocates is charged per call (see [Search Cost](#search-cost)). A host regex's hit returns a clone of the
`regex::Regex`, whose search caches are likewise the clone's.

`regex::Regex` does not report its heap size, so `entry_bytes` is an estimate, not a
measurement. The constants' doc comments give the measurements they come from.

### Literal Prefilters

The regex crate builds a prefilter from literals it extracts from the pattern, before
the program. A prefilter for many literals (Teddy, a byte set or an Aho-Corasick
automaton) costs far more to build, and can hold far more, than a short pattern's
program: in a release build, `[a-j]{2}`, whose prefixes are 100 two-byte literals, took
128 µs to compile and 18 µs without its prefilter, and `(?:[a-e][a-e][a-j]` followed by
97 more bytes (77 of them distinct) and `)`, 250 literals of 100 bytes, keeps a 20.3 MB
Aho-Corasick automaton. The reverse-inner optimization extracts and builds one for each element of a
top-level concatenation until one is fast: `[a-j]{2}` repeated 300 times took 9.5 ms
against 0.4 ms without prefilters.

`functions::regex::prefilter::charge_prefilters` charges this after the program's units and before
the build's memory projection, for regex-automata 0.4.19's meta regex and regex-syntax
0.8.12's literal extractor (see [Proved Versions](#proved-versions)), which the regex crate's
`Regex` uses. A built-in function's regex builds only the meta regex's prefix
prefilter when it is one literal or up to three single bytes, and the Aho-Corasick
automaton of an alternation of at least 3,000 literals (item 5), so for it the rest of
the charge is an overcharge, kept because one function charges both. The charge is an upper bound from the HIR alone of every extraction and
build the meta regex can make; it doesn't follow the meta regex's choices among them:

1. A pattern anchored at the start is charged nothing: the meta regex extracts no
   literals for one. So `re_match`, which anchors its pattern, is charged nothing for
   literals.
2. `extract_bound` bounds, following `regex_syntax`'s extractor and its limits (250
   literals, of 100 bytes, from classes of at most 10 codepoints, repetitions crossed
   at most 10 times), what extracting a node's prefixes or suffixes gives: the number
   of literals and their longest length, whether every literal is certainly inexact,
   whether the empty literal is certainly among them, and the bytes the crossings
   write. It bounds the whole pattern's prefixes and suffixes, each element of the
   top-level concatenation (captures flattened, as the meta regex flattens them), and,
   from the last element back, the concatenation from each element on.
3. When none of these can be more than one literal, no prefilter is built, and only
   the bytes the extractions' crossings write are charged, 1 per 512 rounded down;
   so `\w+=\w+` and `[a-z]{2}` are charged nothing for literals, and
   `(?:` + `x?` × 2,000 + `|\w)`, whose extraction crosses 2,000 optional elements
   before the `\w` branch makes it give up, 190,578 (its compile took about 18 ms).
4. Otherwise each extraction is charged 2 operations per literal of its bound, 1 per
   3 bytes of its literals (count × longest length; optimizing a sequence builds a trie
   of its literals, about 70 ns per byte for 100-byte literals) and 1 per 512 bytes its
   crossings write (`REGEX_EXTRACT_OPS_PER_LITERAL`,
   `REGEX_EXTRACT_LITERAL_BYTES_PER_OP`, `REGEX_EXTRACT_BYTES_PER_OP`); and each
   prefilter build 64 plus 6 per byte of its literals (`REGEX_PREFILTER_BASE_OPS`,
   `REGEX_PREFILTER_OPS_PER_LITERAL_BYTE`; a release build took 14 µs plus 0.33 to
   0.4 µs per literal byte for 2 to 500 literals of 2 to 100 bytes over a narrow
   alphabet, and an Aho-Corasick DFA over a wide alphabet about 1.5 µs per literal
   byte, which 6 per byte charges at about its build time). A build of one
   literal or none (memchr, memmem) isn't charged, nor is one from a sequence that
   holds the empty literal, which optimizing makes infinite; a sequence of inexact
   literals is trimmed to at most 10 literals of 100 bytes (`MAX_INEXACT_PREFILTER_BYTES`,
   1,000) before its prefilter is built.
5. The charges are: the prefixes' extraction and build; the suffixes' extraction (the
   reverse-suffix optimization builds a memmem prefilter of one literal); an
   Aho-Corasick build of every literal of an alternation of at least 3,000 plain
   literals; the extraction and build of each element's prefixes after the first; and
   the extraction and build of the concatenation from one of those elements on, at
   the costliest, since the reverse-inner optimization extracts that only at the
   first element whose prefilter is fast, and then stops.
6. The prefilters the compiled regex keeps are at most the prefixes', the Aho-Corasick
   automaton and one reverse-inner candidate's, so `entry_bytes` gains 2,048 bytes
   (`REGEX_PREFILTER_BYTES_PER_LITERAL_BYTE`; Teddy over 10 literals of 100 bytes kept
   about 1,000 per literal byte, and an Aho-Corasick DFA up to about 2,050) per literal
   byte of the prefixes', which this extracts and optimizes as the meta regex does (an
   extraction charged again, before it runs), and of the largest reverse-inner
   candidate's, at most 1,000 bytes (the meta regex makes those literals inexact before
   optimizing them), and 64
   (`REGEX_LARGE_ALTERNATION_BYTES_PER_LITERAL_BYTE`) per literal byte and 1,152
   (`REGEX_LARGE_ALTERNATION_BYTES_PER_LITERAL`) per literal of the alternation's: the
   contiguous NFA built for more than 500 literals keeps about 4 bytes per byte class
   plus 16 per literal, and a few bytes per literal byte. The 116-byte pattern above is charged 54.3 MB, and 40 distinct such
   patterns in one comprehension stay within the 100 MB default limit (28 MB of heap
   at most, as the cache releases entries).

`re_search('', '[a-j]{2}') == null` is charged 2,148 operations, 2,068 of them for its literals,
and 10,000 distinct such patterns are refused under the default limits. In a release
build, for 35 shapes measured whose literals can branch, including ones that skip a
fast-looking prefix and then build reverse-inner prefilters, the compile took under 0.01
to 0.40 of the time charged (at 0.25 µs per operation), with a median of 0.10. The
Aho-Corasick DFA is the slowest prefilter to build per byte, and the more byte classes
its literals use, the slower: alternations of 65 to 500 literals of 8 to 96 bytes over
about 128 byte classes compiled in at most 0.70 of their charge, and 180 to 250 literals
of 40 to 48 bytes over about 220 (all of ASCII and two-byte UTF-8), timed with the
charge's own estimate, in up to about 0.9. The bound
overcharges where the meta regex's choices skip work it counts: a case-insensitive word
is charged for every reverse-inner candidate though none is fast, so
`re_search('', '(?i)kkkkkkkkkk') == null` is charged 36,166 operations for a 171 µs
compile. A comprehension that searches with one such pattern pays it once, while the
pattern stays cached.

Only a cache miss is charged them (see [Regex Cache](#regex-cache)), so the overcharge
applies to each compile, not to each element of a comprehension that uses one pattern. Over
400 random unanchored patterns whose literals can branch (one to four elements: words,
small classes and their repetitions, alternations of words, digit runs, optional words
and captured words, a third of the patterns under `(?i)`), the charge was a median 11
and a 90th percentile 61 times their compile time in a release build; the largest
ratios are short patterns that compile in tens of microseconds. The times-its-compile
column below divides each charge by the pattern's `regex_automata` compile time. Alternations
crossed inside a repetition are bounded as 250 literals of their summed length, though
the extractor gives up on them sooner: `win(?:(((?:linux|windows|macos)))(?:linux|windows|macos)(?:abc){2}){7}`
is charged 496,596 operations for a 0.25 ms compile. Some common patterns, with their
charge for `re_search('a', P)`:

| Pattern | Operations | Times its compile |
|---|---|---|
| `(?i)linux\|windows\|macos` | 15,807 | 27.5 |
| `(?i)beauty` | 4,807 | 18.6 |
| `_[0-9]{3,4}\.` | 5,924 | 16.8 |
| `(?i)\.(?:exr\|png\|jpg\|jpeg\|tif\|tiff\|dpx)$` | 7,368 | 15.3 |
| `[0-9]{4}` | 2,147 | 7.1 |
| `cam[0-9]` | 786 | 6.9 |

A comprehension over one of them pays that once: `[re_search(h, '(?i)linux|windows|macos')
for h in hosts]` over 1,000 host names is charged 19,804 operations
(`comprehensions_over_one_pattern_pay_its_compile_once`).

Anchoring such a pattern at the start removes its literal charge, as `re_match` does:
`(?i)^(?:linux|windows|macos)` or `^(?i:linux|windows|macos)` is charged about 210
operations. (The dialect allows `(?i)` only at the pattern's start, and `(?i)^linux|...`
anchors only the first alternative.)

### Search Cost

A search is charged for the work it does, as it does it. The built-ins search with
`functions::regex::counted::CountedRegex`, a leftmost-first search that drives
regex-automata 0.4.19's lazy DFA (`hybrid::dfa::DFA`) one transition at a time (see
[Proved Versions](#proved-versions)), so each byte it steps and each transition and start
state the lazy DFA computes is charged when it happens. Let N be the forward Thompson NFA
of the pattern as compiled (`^(?:P)` for `re_match`), q = `N.states().len()`, s =
`N.group_info().slot_len()` (2 per group, with the whole match), e the stack-frame edges
(each union alternate, 2 per binary union, and 1 per capture state), and h the haystack's
length.

**The engines.** `CountedRegex::build` builds, from the pattern string, what meta's
`Builder` builds for its core strategy with the configuration the regex crate's
`RegexBuilder` gives it, and no more: it parses with UTF-8 syntax; builds N
(`thompson::Compiler` with `utf8(true)`, `shrink(false)`, every capture group and the
per-regex size limit, as `meta/regex.rs` `Config::to_thompson_config` does) and the
reverse NFA (no captures, reversed, as `meta/strategy.rs` `Core::new` does); the PikeVM
over N; the one-pass DFA when the HIR has an explicit capture group or a Unicode word
boundary and N is one-pass (`meta/wrappers.rs` `OnePassEngine::new`, 1 MiB size limit);
both lazy DFAs with `meta/wrappers.rs` `HybridEngine::new`'s configuration (a 2 MiB cache
each, Unicode word boundaries as quit bytes, the give-up heuristic of 3 clears below 10
bytes per state), or neither when one doesn't fit its cache; and, unless the pattern is
anchored at the start, meta's prefix prefilter (`util::prefilter::Prefilter::from_hir_prefix`)
when its optimized prefixes are one literal or up to three single bytes (memchr,
memchr2, memchr3 or memmem). A prefilter of more literals (Teddy, a byte set or
Aho-Corasick) can check every literal at each position, so it isn't built, and the lazy
DFA reads those bytes. For an alternation of at least 3,000 plain literals with no
look-around or capture group, it builds what meta's `Pre` strategy does instead
(`meta/literal.rs` `alternation_literals`, `meta/strategy.rs`
`Pre::from_alternation_literals`): an Aho-Corasick searcher of the literals, which
searches alone, so no NFA is held to the size limit; its NFAs are the empty pattern's,
which has the same groups. It builds none of meta's other literal strategies (`Pre`
from exact prefixes, reverse anchored, reverse suffix, reverse inner) or the bounded
backtracker. Build errors read as the regex crate's do.

**The search.** `CountedRegex::search` follows `meta/strategy.rs` `Core::search` and
`Core::search_slots`, with the loops of `hybrid/search.rs` (`find_fwd_imp`, `find_rev_imp`,
`eoi_fwd`, `eoi_rev`, `prefilter_restart`), `hybrid/regex.rs` (`Regex::try_search`: the
forward search for the end, skipped reverse search for an empty match at the start or an
anchored search, and otherwise an anchored reverse search for the start) and
`hybrid/dfa.rs` (`try_search_fwd`, `try_search_rev`, with `util/empty.rs`'s
`skip_splits_fwd` and `skip_splits_rev` for empty matches that split a codepoint). It
jumps with the prefilter at the search's start and whenever the forward DFA is back in
the state it started or last jumped from with no match pending and no cache clear since,
which `find_fwd_imp` does at any start state (a clear drops every state, so a saved ID
can name another state after it). For a pattern with an explicit capture group, a
search for the groups then finds them anchored on the match's span
(`Core::search_slots`): with the one-pass DFA when it is built, and otherwise the
PikeVM. Meta runs the one-pass DFA over an anchored search's whole input without the
lazy DFA first; the counted search runs the lazy DFA first there too, with the same
result. When the lazy DFA quits (a
Unicode word boundary next to a non-ASCII byte), gives up, or didn't build, the search
runs meta's `search_nofail` instead, over the whole input: the one-pass DFA for an
anchored search when it is built, and otherwise the PikeVM. The built-ins run
`regex_automata::util::iter::Searcher` loops over it, the loops the regex crate's
`captures_iter` and `find_iter` are (meta `CapturesMatches`, `FindMatches`), and build
`re_sub` and `re_split` from the matches as the regex crate's `replacen` (with
`NoExpand`) and meta `Split`/`SplitN` do. `counted_search_agrees_with_meta` compares every
search with meta's over a generated corpus (from every start position, to several ends,
anchored and not, with and without captures, as `re_match` compiles it, and with every
fourth pattern's lazy DFA removed), `counted_search_agrees_with_meta_through_cache_clears`
compares iterations over 200,000-byte inputs during which the cache clears,
`counted_search_agrees_with_meta_with_small_caches` iterations with caches small enough
to clear every few hundred bytes, so states are revisited under reused IDs, and
`test_regex_equivalence.rs` compares all five functions with `regex::Regex`.

**Charges.** Each search is charged, to `count_ops`, as its work happens:

- each byte a lazy DFA steps, forward or reverse, including the byte past each end
  that look-around reads, at 64 per operation (`DFA_BYTES_PER_OP`), and a step from a
  tagged state (a match state), which goes through `next_state` and the record of
  computed transitions, as 16 bytes (`TAGGED_STEP_BYTES`), added up as they are stepped
  and charged at least every 64 bytes, so a search stops within an operation of the
  budget;
- each byte a prefilter scan skips, and the longest literal it may check at its
  candidate, at 256 per operation (`SCAN_BYTES_PER_OP`, the string rule) for memchr,
  memchr2 and memchr3, and times 1 + min(n, 32) / 2 for memmem with an n-byte literal,
  which for a literal of up to 32 bytes compares it at each position where its rare pair
  of bytes matches, plus 32 bytes per call (`PREFILTER_CALL_BYTES`), charged after the
  scan returns; and for an alternation of many literals, the bytes its Aho-Corasick
  search reads to the match's end and the longest literal past it, at 4 per operation
  (`LITERAL_SCAN_PARTS`), and 32 parts more per call;
- each transition the lazy DFA computes, and each start state, 2 + w / 8 operations
  (`CLOSURE_BASE_OPS`, `CLOSURE_UNITS_PER_OP`), where w is the most work the computation
  can do over that direction's NFA (`Work`): its states and epsilon edges, with 40 for
  each Unicode word boundary state (`UNICODE_WORD_LOOK_UNITS`), doubled when it has
  look-around, plus, on a byte b, the sparse-transition ranges that start at or below b.
  A transition is charged before it is computed, and a start state before it is looked
  up;
- each clear of a lazy-DFA cache, 8,192 operations (`CACHE_CLEAR_OPS`, its 2 MiB
  capacity at the string rule);
- a one-pass search over a span of n bytes, (n + 1) × (1 + the explicit slots + 1 for
  each kind of look-around assertion the NFA has, 40 for a kind of Unicode word
  boundary) / 64
  (`ONEPASS_UNITS_PER_OP`), and a PikeVM search, the sum of w over its positions / 32
  (`PIKEVM_UNITS_PER_OP`), plus, for a pattern with an explicit capture group, its slot
  copies, ⌈(n + 1) × (q + 1) × s / 2,048⌉, 8 times over when its search state's
  projection (below) is larger than 1 MiB (`LARGE_SLOT_TABLE_BYTES`; past the CPU's
  caches a copy took 0.15 to 1.2 ns), both charged before they run; and the PikeVM
  cache, when a call's first PikeVM search creates it, its slot tables' bytes
  (16 × ((q + 3) × (s + 2) + 2 × (e + 2))) at the string rule, since creating it fills
  them;
- the rest of the bytes as one operation when the search ends, and at least one
  operation for every search, so the operation budget bounds how many searches an
  iteration runs.

The arithmetic saturates, and the PikeVM's products are computed in 128 bits. Before
its searches, a call projects `check_memory` the capture search state for a pattern
with an explicit capture group, 16 × ((q + 3) × (s + 2) + 2 × (e + 2)) bytes, and holds
it, added to every later memory check of the call, until the call returns, so the call's
output is charged beside it. A pattern without one is projected nothing.

**Rates.** The rates were measured on an aarch64 Linux host (32 cores, shared, its load
average 50 to 100 during the runs) in release builds, by timing each kind of work
against the counts a counting wrapper of the lazy-DFA calls recorded, best of 3 to 7
runs, against the evaluator's 0.2 to 0.3 µs per operation:

- the step loop between untagged states ran at 2.2 to 2.4 ns per byte, within 10% of
  meta's lazy-DFA search over the same bytes, so 64 bytes take about 0.15 µs; a step from
  a match state took up to 31 ns, and a greedy match, which steps through match states
  for its length, runs 3 to 7 times slower than meta's;
- computing a transition took 0.22 to 0.47 µs for NFAs of 22 to 137 units, which the
  base charges, and the costliest, each building a DFA state that held most of the NFA,
  up to 25 ns per unit for NFAs of 25 to 333 units, so 8 units take about 0.2 µs; others
  measured 3.5 to 5.4 ns per unit for NFAs of 85 to
  1,612 units;
- the PikeVM took up to 7.5 ns per unit per position, for NFAs of 9 to 110 units, and the
  one-pass DFA up to 1.8 ns per position per unit, where checking one Unicode word
  boundary at each position took about 70 ns a position;
- a memchr scan runs well under 1 ns per byte, and a call about 19 ns; a memmem scan for
  a 32-byte literal over a haystack of its own bytes ran at 5 to 14 ns per byte; an
  Aho-Corasick search of 3,000 to 10,000 literals ran at up to 18 ns per byte;
- creating a PikeVM cache whose slot tables held 82 MB took about 44 ms, 0.54 ns per
  byte.

Measured whole, `len(re_sub('a' * 100000, 'a*b|a', ''))` is refused after 1.6 to 2.4 s
at the 10,000,000-operation default, and ordinary searches ran at 0.07 to 0.28 µs per
operation charged.

The bound rests on these facts about regex-automata 0.4.19.

1. **The charge covers every transition computed.** A lazy DFA computes a transition
   only inside `next_state` or `next_eoi_state` (`hybrid/dfa.rs`), when the cache's
   transition table holds the unknown state there (`Lazy::cache_next_state`), and then
   writes it, so it computes each transition at most once until the cache is cleared
   (`Lazy::clear_cache` resets the table, and the clear count). For an untagged state,
   `next_state_untagged` reads the table without computing, so the search sees an
   unknown transition before computing it, and charges it. A tagged state's
   transitions (a match state's, and the end of input's from any state) can't be read
   that way: the search records, per cache and since its last clear, the transition
   table offset of each one it has made the cache compute (the state's untagged ID plus
   the class), and charges one the first time. The untagged ID is read through
   `LazyStateID`'s derived `Hash`, which writes its one `u32` (`hybrid/id.rs`); the ID's
   bits below its tags are the state's offset in the table, a multiple of the stride, so
   the offsets of distinct transitions differ. An ID that can't be read that way is
   charged every time. A start state is computed at most once per anchoring and
   look-behind class between clears (`start_state`, `StartByteMap`), and is charged on
   the first lookup of each anchoring and look-behind byte since the last clear.
   `charges_cover_the_lazy_dfa_work` checks, for every haystack of up to 5 characters
   over `a`, `b`, `é` and `\n` and 120 small patterns, that the charges in each of the
   three kinds are at least what a counting wrapper of the lazy-DFA calls saw computed,
   and `cache_clears_are_charged_and_a_thrashing_dfa_gives_up` the same through clears.
2. **The work of a computation.** `util/determinize/mod.rs` `next` inserts the DFA
   state's NFA states into a sparse set, follows each epsilon edge at most once per
   closure into the next set (`epsilon_closure`), and makes a second closure pass first
   when the NFA has look-around; matching a byte against a sparse state scans its ranges
   in order until one starts past the byte (`nfa/thompson/nfa.rs`
   `SparseTransitions::matches_byte`), and checking a Unicode word boundary decodes the
   codepoints on each side and looks each up in the word table (`util/look.rs`,
   `LookMatcher::is_word_unicode`). So its work is at most w. A start state is one
   closure (`start`), at most w on the end of input. A PikeVM step (`nfa/thompson/pikevm.rs`,
   `nexts` and `epsilon_closure`) is the same over its active states, and copies at most
   one row of s slots per state it enters; a one-pass step (`dfa/onepass.rs`,
   `search_imp`) reads one transition, checks its look-around, at most every assertion
   the NFA has, and applies its epsilons, at most every explicit slot.
3. **Allocation.** A PikeVM cache (`nfa/thompson/pikevm.rs`, `Cache`) has two
   `ActiveStates`, each a `SlotTable` of (q × s + s) `Option<NonMaxUsize>`, 8 bytes each,
   and a `SparseSet` of two `Vec<StateID>` of q 4-byte entries; and a stack of
   `FollowEpsilon`, 16 bytes, of at most e + 1 frames, whose capacity is at most twice
   that. With the search's own `Captures` (s slots), the total is within the projection;
   the difference is 16q + 24s + 128 or more. The PikeVM cache is created at its first
   search, after that search and the cache's tables are charged, so a search the budget refuses never allocates
   it; `regex_cache_heap.rs` measures it for `(a)` repeated 1,000 times, and checks that a
   refused search allocates under a tenth of it.
4. **Fixed search state.** A call's search state holds the two lazy-DFA caches, each
   bounded by its 2 MiB capacity as its `memory_usage` measures it, which counts its
   tables' lengths rather than their capacities, so its heap can reach twice that, 8 MiB
   for both; the record of computed tagged transitions, a bit per transition table
   entry, at most 64 KiB per cache; and the one-pass cache, s slots. They are not
   charged, as fixed-size state like the parse's stack. The one-pass DFA itself is
   built at compile and charged in `entry_bytes`. For a pattern without an explicit
   capture group, s = 2 and q is bounded by the size limit, so the PikeVM state a
   fallback allocates, which isn't projected, measured up to 3.42 MiB: such a search
   holds at most about 8 MiB + 128 KiB + 3.42 MiB beyond what is charged.
   `regex_cache_heap.rs` checks a generated set of capture patterns: each search's heap
   stays within the projection plus 8 MiB and 128 KiB.

Because every step is charged as it runs, a leftmost-first search that reads from its
start to the haystack's end before it settles on a short match is charged those bytes:
in `a*b|a` over `'a' * n`, the `a*b` branch needs a `b`, so each search of
`len(re_sub('a' * 100000, 'a*b|a', ''))` reads the rest of the input, about 5 × 10⁹
bytes in all, and the call is refused. A search the lazy DFA gives up on is charged its
PikeVM search before it runs: `re_search(('a' * 11999 + 'b') * 8, 'a{12000}')` is refused
in about 0.14 s. A capture pattern's groups are charged per match span, not per
remaining haystack: `len(re_findall('k=v;' * 40000, '(\w+)=(\w+)'))` is charged 100,206
operations.

**False positives.** The charges are bounds, not measurements of time:

- a computation is charged for every NFA state the DFA state could hold, so a large
  Unicode class is charged far more than its usual work: `re_search('a', r'\w{20}')`'s
  search is charged 2,393 operations for three computations, and each call's search state
  starts empty, so a comprehension's calls each pay for the states their searches
  compute: `[re_search(f, r'(\w+)_(\w+)\.(\w+)') for f in names]` over 5,000 names like
  `shot_3_frame0003.exr` is charged about 15,700 operations a call and refused, though
  each call's search takes about 0.12 ms;
- a search the lazy DFA can't run is charged the PikeVM's bound from its start to the
  haystack's end, so an iteration over many matches of a pattern with a Unicode word
  boundary over non-ASCII text is charged quadratically: `len(re_findall(S, r'\b\w+\b'))`
  over about 4 KB of mixed text is refused;
- a PikeVM capture search is charged copies for every NFA state at every position, and
  8 times over past 1 MiB of search state, though few states are usually active:
  `re_search('a' * 800, '(a)' * 800)` is refused, though it runs in about 70 ms.

**Not bounded.**

- A prefilter scan's vector loads past its candidate, a constant per scan.
- A prefilter scan is charged after it returns, so one scan can pass the budget by its
  charge, at most the haystack's length at its rate. A cache clear is charged after it
  runs, so one clear can pass the budget.

### Proved Versions

The literal-prefilter charge follows regex-syntax 0.8.12's literal extractor and
regex-automata 0.4.19's meta regex, and the search cost's facts cite regex-automata
0.4.19's source, including the layout of `LazyStateID` that the record of computed
transitions reads. `Cargo.toml` requires at least these versions, not
exactly them, so a downstream build that depends on openjd-expr may resolve newer
releases, for which the bounds are not proved, and whose error messages, which
`translate_parse_error` matches by substring, may be worded differently. This workspace's `Cargo.lock` holds
the proved versions, and `regex_automata_version_is_the_one_the_search_bound_was_proved_for`
and `regex_syntax_version_is_the_one_the_prefilter_bound_follows` fail if it
holds any other, so a lock bump fails CI until those facts and the extractor bound are
rechecked against the new release and the tests updated.

### Translation Cost

Translating a pattern's AST to HIR can cost far more than its length suggests: a Perl
class such as `\W` builds a Unicode table of 797 ranges (8 µs, 25 KB), each table item
of a bracketed class is unioned into the class built so far, which sorts it again, and
case-insensitive matching folds a class's cased ranges one codepoint at a time, so
`(?i:[\s\S])` takes about 4 ms. Unmetered, 200,000 copies of `[\w\W]` (a 1.2 MB pattern)
would take 2.7 GB of heap under the 100 MB default. `functions::regex::translate::TranslationCost`
walks the AST, before translating it, and counts:

- **ranges**: each Perl class's table (`\d`, `\s`, `\w` and their negations, read once
  from `regex_syntax`), 8,192 for a Unicode property class, 2 for `.`, and each item of
  a bracketed class (its table, 8 for an ASCII class such as `[:alpha:]`, or 1 for a
  literal or range) twice, for the union and the negation or fold after it, at each
  level of class nesting or set operation it is inside, since each level builds its
  class again;
- **union ranges**: for each bracketed class, its table items (Perl, ASCII and Unicode
  property classes, and nested classes) after the first, times the ranges it holds; and
  for each alternation, its branches times the ranges they hold, since an alternation
  of classes is translated into one class by unioning each branch into the class built
  so far (20,000 two-codepoint classes took 275 ms to translate). This charges an
  alternation of classes conservatively: 2,500 such branches are charged 3.1 million
  operations for about 6 ms of work;
- **fold codepoints**: when a flag turns on case-insensitive matching anywhere in the
  pattern (an `i` before any `-` in a flag group: `(?-i:...)` turns it off and doesn't
  count), the codepoints `regex_syntax` walks to fold the pattern's classes: those of
  each class's merged ranges that contain any codepoint in the simple case folding table,
  each walked whole, since the fold skips a range only when none of its codepoints is
  in the table. So `(?i)[^\W_]` walks the few cased ranges of `\W` and `_`, and `(?i)[\s\S]`, one
  merged range of every codepoint, walks 1,114,112 (`(?i)[^\S\n]` walks 1,113,953). The ranges
  are merged from the AST: each item's ranges (a Perl class's table, every codepoint
  for a Unicode property class or a negated ASCII class, 0x00 to 0x7F for an ASCII
  class), with the class's own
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
  classes outside brackets, for the fold memory cap;
- **group depth**: the deepest the pattern nests groups (capturing, non-capturing and
  flag groups). `regex_syntax` flattens a concatenation or alternation into the one
  holding it one level at a time and recomputes its properties, so a pattern's bytes are
  touched about once per enclosing group: `(?:^` nested 124 times around 25,000 `^`
  takes 111 ms to translate, against 2.4 ms unnested. Validation refuses a portable
  pattern that nests groups more than 64 deep (`MAX_REGEX_GROUP_DEPTH`), with
  "Unsupported regex feature: groups nested more than 64 deep". That is a Rust
  implementation limit: Python's `re` accepts deeper nesting. `re_match`'s own
  `^(?:...)` doesn't count toward it. A host regex (`get_or_compile_regex`) isn't
  capped below `regex_syntax`'s nest limit of 250, and is charged the same way;
- **literals**: the pattern's literals outside classes. Under case-insensitive matching
  each cased literal becomes a class of its case variants, and an alternation of them is
  unioned into one class branch by branch: `(?i)` followed by `a|b|...|z` repeated takes
  about 1 µs per branch, linear in the branches.

The translation is charged, at each charged parse, for the two translations of a
built-in function's compile (validation, and the regex builder's own):

- `2 × (ceil((ranges + union ranges) / 16) + ceil(fold codepoints / 8))` operations;
- `ceil(len × (group depth + 1) / 4)` operations for the nesting, for the pattern's
  `len` bytes. For `re_match`, whose builder translates `^(?:pattern)`, `len` is that
  wrapped pattern's length and the depth one more. So `'^' * 1000` is charged 250, and
  inside 64 groups (1,256 bytes) 20,410. 25,000 `^` inside 64 groups is charged 410,410
  operations for its nesting at each compile, and 460,474 in all, so 21 such distinct
  patterns fit the default budget. The constant comes from release-build measurements: one
  translation took 35 to 43 ns per pattern byte per level, and a whole `re_search` of
  the 64-deep pattern is charged 0.26 to 0.29 µs of work per 0.25 µs operation, or
  about 0.35 µs with `a^` in place of `^` (literals between looks, which each level
  copies again; see `REGEX_NEST_UNITS_PER_OP`);
- `4 × literals` operations when case-insensitive matching is on anywhere in the
  pattern (as for the fold walk). The literals of `(?i)a|a|...` repeated 1,001 times
  are charged 4,004. Each charged parse also projects `len × (256 + 256)` bytes for
the AST and HIR, plus 40 per range, plus 16 per fold codepoint, at most 4,096 times the
number of classes. A charged parse projects 256 bytes per pattern byte before parsing
and at least 512 before translating, so under the default 100 MB limit no pattern over
about 390 KB is parsed, and none over about 195 KB is translated, whatever it contains.
The constants' measurements are on `REGEX_CLASS_RANGES_PER_OP` and the constants beside
it. So 200,000 copies of `[\w\W]` are refused before parsing (an AST projection of
307 MB), and 2,000 copies before translating (261 MB).

The cache's charge is kept apart from the values' `current_memory`, and moves with the
cache: `lend_regex_cache` and `absorb_spend_and_reset` transfer both. Footprint resets
(comprehension iterations and exits, absorbed speculative failures) reset only the values,
so cached entries stay charged across them, and entries cached before a reset are counted
once.

