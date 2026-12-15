# openjd-rs Quality Criteria

The single source of truth for what "good" means in this repository and for
what counts as evidence that a piece of work meets that bar. Two skills apply
it:

| Skill | Applies the criteria to |
|-------|-------------------------|
| [`eval-crate`](../../skills/eval-crate/SKILL.md) | A whole crate, to produce a quality report |
| [`implement-change`](../../skills/implement-change/SKILL.md) | One change and its blast radius, in the audit step of its audit/fix loop |

Change a criterion here, not in either skill. The skills define *scope* and
*procedure*. This file defines *criteria*, *evidence*, *labels*, and
*severity*. A skill MAY narrow which criteria it applies. It MUST NOT redefine
any of them.

MUST, SHOULD, and MAY are used in the RFC 2119 sense.

## 1. The three artifacts

Every crate has three artifacts that MUST stay aligned, and every criterion
below is about the relationship between them:

1. **Specs** in `specs/<crate>/`. These describe goals, design decisions and
   rationale, and how the implementation achieves them. Each crate MUST have a
   `public-api.md` that describes its public API separately from internal
   design.
2. **Implementation** in `crates/openjd-<crate>/src/`.
3. **Tests**, both in-crate and under `crates/openjd-<crate>/tests/`.

## 2. Criteria

Each criterion has a stable ID. Findings MUST cite the ID of the criterion
they fall under, so that reports and audits can be compared over time.

**Q1. Specs describe the code.** Specs MUST accurately and completely describe
what the code does, including goals and design rationale. Every significant
part of the implementation SHOULD be covered at an appropriate level of
abstraction. A spec that describes behavior the code no longer has is a
defect, even when the code is right.

**Q2. Public API.** The crate MUST expose precisely the API its specs describe
and nothing more. Two tools enforce the mechanical parts, so review can
concentrate on the prose:

- Each library crate (expr, model, sessions, snapshots) has a
  `specs/<crate>/public-api.txt`, or a `public-api.<os>.txt` where the API
  differs by platform. `scripts/check_public_api.sh --update` generates it,
  and it lists every public item with its signature. CI fails when it does
  not match the code. It is the authority on what is public and on
  signatures.
- The `missing_docs` lint is enabled for every workspace crate through
  `[workspace.lints]`, and it fails CI when a public item has no `///` doc
  comment. Items that predate the lint carry an item-level
  `allow(missing_docs, reason = "missing-docs burn-down ...")` attribute.
  Those attributes are known debt, and new code MUST NOT add one. The lint
  still checks new items, except inside an item that carries the attribute,
  such as a new field of an allowed struct or a new variant of an allowed
  enum. Review MUST check those by hand.

`public-api.md` MUST describe every public module, type, trait, function,
method, constant, and static in the listing: what it is for, how the items fit
together, and their invariants and error behavior. Trait impls need prose only
when they carry behavior a user relies on. Where `public-api.md` shows a
signature, the signature MUST match the listing. Doc comments MUST be accurate.
The API SHOULD be ergonomic and consistent with the other openjd crates.

`public-api.md` SHOULD contain only what a caller needs: purpose, signatures,
invariants, and error behavior. That includes behavior that differs from the
Python reference in a way a caller can observe, stated as behavior. Design
rationale (including why a behavior differs from Python), algorithms,
performance and memory notes, and test or fuzz coverage belong in the crate's
other spec files, linked from `public-api.md`.

**Q3. Code implements the specs.** Code MUST faithfully implement what the
specs say. Error messages MUST be high quality: specific, actionable, located
(a path or a caret), and consistent with the Python reference where one exists.
Naming MUST be consistent within the crate and across the openjd crates, and
names MUST be clear (Q16).

**Q4. Tests confirm the specs.** Tests MUST confirm that the implementation
does what the specs say. They SHOULD cover both the happy path and edge cases,
and be organized so a reviewer can find the test for a given spec statement.
Tests for validation or evaluation failures MUST assert the full error message,
as described in [AGENTS.md § Test Quality Standard](../../AGENTS.md#test-quality-standard).
A behavior counts as tested only if breaking it makes a test fail (see §3).
For behavior that differs by platform, that test runs on the platform (Q17).

**Q5. Conformance to the OpenJD specifications.** For `expr`, `model`, and
`sessions`, behavior MUST comply with the formal specifications and
conformance tests in `openjd-specifications`. The relevant documents are listed
in the `eval-crate` skill's Specification References table.

**Q6. Rust practice and performance.** Code SHOULD follow Rust idioms where they
make sense, and MUST prefer `Result` to panicking on input-dependent failures.
Arithmetic and narrowing casts on a size, count, or index that input can set
MUST use checked, saturating, or widening arithmetic and `try_from`
conversions, and recursion whose depth input can set MUST be bounded. `usize`
is 32 bits on wasm32, so a cast that is lossless on a 64-bit host can truncate
there. For example, task, chunk, and value counts are 64-bit on wasm32
(#482), and `ExprType` nesting depth is bounded (#578). Algorithms MUST NOT be
`O(N²)` when `O(N)` is readily available. Performance is balanced against
readability, not maximized. A change made for performance follows Q18.

**Q7. Python reference parity.** Where a crate has a Python equivalent (listed
in the `eval-crate` skill's Python Reference Branch table), divergences in
behavior, error messages, and API design MUST be either removed or documented
in the specs as intentional. Every Python test case SHOULD have a Rust
counterpart.

**Q8. Consistency beyond the crate.** A change to a concept MUST carry through
everywhere the concept appears: other crates' specs and code, `specs/*.md`
cross-cutting documents, `README.md`, `AGENTS.md`, `DEVELOPMENT.md`,
`docs/dev/`, and CLI help text. Per-crate scans miss this kind of drift, so it
gets its own criterion.

**Q9. Repository conventions.** Work MUST pass every check that CI runs on it.
`.github/workflows/ci.yml` is authoritative for the exact commands, and the
CI Pipeline table in `AGENTS.md` summarizes them. They include formatting,
clippy with `-D warnings`, build, tests, conformance, docs with
`-D warnings`, `cargo deny`, MSRV, the copyright-header check, the public API
listings, cross-user tests, and the `openjd-for-js` build. Each of these runs on both the workspace and the
helper sub-crate at `crates/openjd-sessions/src/helper/` where CI does.
The fuzz crate at `fuzz/` is its own workspace, which the commands above do
not build. Its replay tests, fmt, and clippy MUST pass, as
`.github/workflows/fuzz.yml` runs them, when a change alters library
behavior, public API, dependencies, or `fuzz/` itself. Every public function
of openjd-expr, openjd-model, openjd-sessions, and openjd-snapshots MUST be
executed by the committed fuzz corpus or excluded with a reason in
`fuzz/api_coverage.toml`, which `scripts/check_fuzz_api_coverage.py` checks.
A bug found by fuzzing MUST get a unit test in its crate and its input in
`fuzz/regressions/<target>/`, as described in `AGENTS.md` "Fuzzing".
New source files covered by `scripts/check_copyright_headers.sh` MUST carry
the copyright header. Work that resolves a report item MUST strike that item
through in the same change, as described in `AGENTS.md`.

**Q10. Text describes the current code.** Specs, doc comments, and code
comments, including those in tests, MUST describe the code as it is. They
MUST NOT narrate the change that produced it or the implementation it
replaced, with wording such as "before this change", "previously", "used
to", "no longer", "was changed to", "the old code", or "now X instead of Y".
That history belongs in the commit message and the PR description. In the
tree it means nothing to a reader who never saw the old code. Two kinds of
text remain allowed:

- A regression test MAY state, in the present tense, the failure it guards
  against.
- Rationale MAY explain why the code does not use an alternative design, as
  long as it is stated as a reason for the current code ("X is done this way
  because Y would ...") rather than as a history of it.

The listed words are signals to check, not banned words. "After the new DACL
is applied, the file no longer inherits ACEs" describes what the code does at
run time, and is fine. So is a comparison with how the Python reference
implementation behaves. A document whose stated purpose is a plan or a record
of how work was done, such as a migration plan, is not a description of the
code and is outside Q10.

For example, a spec that says "(Before this change, the runner and each
handle took their own dup of the pipe, and a failed dup left that handle
unable to cancel.)" narrates history. As rationale for the current design, it
reads: "The runner and its handles share one dup of the pipe, because a
separate dup per handle can fail and leave that handle unable to cancel." In
the same way, a test comment "a lost cancel used to leave the action running"
becomes "a cancel must reach the helper even when the dup fails".

A sentence that says a state cannot occur, or that a check always or never
fires, MUST name the function, test, or measurement that makes it true, so
that a reader can check it against the code.

A Q10 finding is low severity, or medium when a reader could take the past
behavior it describes for the current behavior. A false sentence of the kind
just described is rated by §5 instead, because a reader acts on it.

**Q11. One home per rule.** A semantic rule — a spec constraint, a parse or
coercion rule, a wire format, a classification, a policy constant — SHOULD
have a single implementation that every path routes through. Parallel copies
of a rule (per platform, per entry point, per format version, per execution
mode) drift. When two implementations are genuinely necessary — a crate
boundary such as the sessions helper, wasm32 vs native, a documented
streaming trade-off — the copies MUST cross-reference each other at both
sites and MUST be pinned by an equivalence test that fails when either copy
changes alone. Existing equivalence pins: openjd-expr's
`tests/integration/test_coercion_drift.rs` and the sessions helper framer
test in `crates/openjd-sessions/src/subprocess.rs`. A change that fixes
a rule MUST fix every copy of it in this repository, or route the copies
through one implementation. Copies are easy to miss in the cross-user helper
(`crates/openjd-sessions/src/helper/`), in public `validate_*` functions
beside the internal checks they mirror, and in the fuzz-target oracles in
`fuzz/`, which repeat the library's exemptions. A fix belongs where the code
is on the target branch, including code that a merged refactor has moved. A
copy in a Python reference implementation falls under Q7. Incidentally
similar code that encodes no shared rule is not a Q11 finding.

**Q12. Sibling shapes of a type.** A rule about how a value of one type is
parsed, checked, coerced, typed, rendered, or path-mapped MUST also apply to
the type's sibling shapes, unless the specs say how a shape differs. For a
list, it applies to each element. Tests SHOULD cover each shape. The sibling
shapes are:

- template parameter types `T` and `LIST[T]`, plus `LIST[LIST[INT]]` for
  `INT`;
- expression types `T`, `list[T]`, `list[list[T]]`, the empty
  `list[nulltype]`, `T?`, a union that contains `T` or `list[T]`, and
  `unresolved[T]`, plus `range_expr` for `int`;
- both ends of each implicit coercion the value passes through (2026-02
  Expression Language §1.2.3), such as `path` and `string` or `int` and
  `float`, together with the list form of each coercion, which applies
  element by element;
- each representation of a value: a JSON or YAML number and a numeric string
  (`5.0` and `"5.0"`), and a `FLOAT` whose original text is kept (`2.50`) as
  well as one that is computed and rendered again.

Tests SHOULD include these edge values:

| Type | Edge values |
|------|-------------|
| `FLOAT` | `2.50` (text kept), `-0.0`, `1e999`, `inf`, `nan`, and an integral `5.0` given where an `INT` is expected |
| `INT` | `i64::MIN`, `i64::MAX`, a value above `i64::MAX`, `+5`, `1_000`, `٣` (U+0663) |
| `PATH` | relative, absolute, a URI (`s3://bucket/key`), a trailing separator, a Windows drive path, a UNC path |
| `STRING` | empty, surrounded by white space, non-ASCII |
| Any list | empty, one element, elements of mixed types |

For example, the `PATH` default rules apply to each `LIST[PATH]` element
(#421), and `path([])` matches a `path(list[nulltype])` overload (#576).

**Q13. Every source of a value, at every stage.** A rule about a value MUST
hold wherever the value can come from:

- a literal, a format string embedded in a longer string, a whole-field
  `{{ ... }}` expression, a list element, and a fully static expression;
- a job template default, an environment template default, and a submitted
  value, given as CLI `-p` text, as JSON text, or as a native list through a
  binding;
- a step written with a SimpleAction such as `bash:`, as well as one written
  with a `<StepScript>` (`script:` with `actions`);
- every field the specification links to the rule, including rarely used
  ones such as `notifyPeriodInSeconds`, environment `onEnter` and `onExit`
  timeouts, SimpleAction `timeout`, and host requirement amounts;
- a value rebuilt from its serialized form, such as a `RangeExpr`, a symbol
  table, or a job's steps and environments read back with `Deserialize`, which
  MUST apply the checks and caps of the constructor the parser uses.

It MUST also hold at each stage that applies it: template decode and
`openjd check`, `create_job`, and run time, and at each site within a stage
that evaluates the value, such as every place that evaluates `let` bindings. Each
stage reports a violation with a located message (Q3), and SHOULD use the
message and field path that the other stages use. An earlier stage MUST NOT
reject a template that every later stage accepts, with one exception: a name
that resolves nowhere MUST be reported at template validation, even in a
sub-expression that some runs skip. Whether a name exists does not depend on
any value, so every run that evaluates that sub-expression fails.
`specs/expr/values.md` and `specs/expr/evaluator.md` state both rules for the
constructs they cover.

**Q14. Resource limits.** Every value or collection whose size input can set
MUST have a named cap that the code checks before it builds the value, and a
test SHOULD exceed the cap. A cap on each item does not bound their sum or a
queue of them. Where code charges a memory or operation budget, every path
between the charge and its release, early returns and error paths included,
MUST keep, release, or absorb the charge as its sibling paths do. It MUST NOT
turn a budget error into a different error or into success, because an
enclosing construct that absorbs errors would then continue past the limit.
For example, a string function's output size is checked before the string is
built (#284), and a memory or operation limit error stays one through
`eval_attribute`, which replaces other errors with friendlier ones (#418).

**Q15. Failures stay visible.** Code MUST NOT discard a failure it cannot
handle, and MUST NOT report success for work that failed. Where code drops a
failure on purpose (`.ok()`, `let _ =`, `unwrap_or_default()`, or `|| true`
and `2>/dev/null` in a script), a comment SHOULD say why the failure cannot
change the outcome. A `match` that classifies errors or decides whether to
refuse input SHOULD name each variant of an enum this workspace defines, so
that a variant added later is a compile error rather than a silent default.
For example, a session group that does not resolve is an error, not a skipped
`chown` followed by a wider mode (#603).

**Q16. Names say what they mean.** A name MUST say what its item does or
holds, in the caller's terms, so that a call site reads correctly without the
reader opening the definition. This matters most for public items, and it
applies as well to crate-private items called from other modules, to test
names, and to file and directory names.

- Prefer a longer, explicit name to a short, ambiguous one. A short name is
  best when it is also explicit, usually because its type or module already
  supplies the context, as in `Duration::from_micros` or `Path::extension`.
- A function that converts or reads a value SHOULD name both what it takes
  and what it returns when its receiver and argument types do not:
  `manifest_mtime_from_system_time`, not `of_time` (#642), and
  `coerce_to_job_parameter_type`, not `coerce_to_type` (#335).
- Use the domain's term rather than a generic one ("job parameter type", not
  "type"). Names MUST NOT rely on a vague modifier (`_as`, `_ex`, `2`), a bare
  preposition (`of_`), an abbreviation the reader would have to look up, or
  an issue number (#297).
- The Rust API Guidelines' conversion prefixes (`as_`, `to_`, `into_`,
  `from_`) keep their cost and ownership meanings, but a prefix does not
  replace naming the domain.
- Siblings share one pattern, and renaming one renames the others (#335).
- A test's name says what the test checks, and changes when that does
  (#368).

**Q17. Every platform.** Behavior that differs by platform MUST be tested on
every platform that has it, and a test that runs on several platforms MUST
check the same behavior on each, whatever the host's defaults. CI builds and
tests on Linux, macOS, and Windows, and builds and tests `openjd-for-js` for
wasm32, while a local run covers one of these. CI catches a platform difference only
where a test on that platform exercises it. Behavior differs by platform when
it depends on path formats and separators, line endings, file permissions and
ownership, processes and signals, or code under a platform `cfg` (`windows`,
`unix`, `target_os`, `target_arch`, or a `not(..)` of one).

- Logic that can run on any host MUST be tested in each form it handles, on
  every host: for a path it reads, both formats, by evaluating with
  `with_path_format(PathFormat::Posix)` and with
  `with_path_format(PathFormat::Windows)` rather than in the evaluator's
  default, `PathFormat::host()`; for text, both LF and CRLF line ends where it
  reads either.
- Platform-specific logic SHOULD keep only the operating system call under its
  `cfg`, and put the decision it makes in a function that takes the system's
  data as input and is compiled for tests on every host, as
  `#[cfg(any(windows, test))]` does for the Windows process-tree checks (#348,
  #541). Every CI job then runs that function's tests. What stays
  platform-only MUST have a test under the same `cfg` on each platform that
  has an implementation.
- A test MUST NOT depend on the host in other ways. A fixture that a test
  reads with `include_str!` or `read_to_string` and matches on `"\n"` has
  `text eol=lf` in `.gitattributes`, since a Windows checkout gives it CRLF
  line ends. An expected message is built from the value the code reports,
  not from a host path's `display()` or `to_string_lossy()`, which give `\` on
  Windows.
- A test that is skipped or weakened on one platform, such as with
  `#[cfg_attr(windows, ignore)]`, MUST say why in a comment.

For example, two tests in #650 passed on Linux and failed on Windows CI: one
built POSIX paths and evaluated them in the host's format, and one matched LF
line ends in a fixture that Windows checked out with CRLF.

**Q18. Performance changes.** A change made for performance, and every speed
or memory claim such a change makes, MUST meet these rules. Q18 judges
changes; a whole-crate evaluation does not apply it.
`skills/implement-change/SKILL.md` § "Performance guideline" gives the
techniques and tools.

- **Output is unchanged.** Every message, path, caret, count, and order MUST
  be the same as before, for valid and invalid input, under any
  `CallerLimits` and extension set. Passing tests is not enough evidence: the
  claim needs a differential of the old and new code (§3).
- **Claims count work.** A speed claim MUST cite counted work (instructions,
  evaluations, or allocations) measured on both sides. Wall time supports a
  claim only when the two binaries run interleaved, with a null test (the same
  binary at two paths) and a no-op control, a command that runs none of the
  changed code (`openjd --help` for the CLI). When every command runs the
  changed code, as a change to the CLI's start-up does, the claim says so and
  rests on the null test. A count without a time confirmation is not enough
  either: a change can do less work and still run slower.
- **Peak memory does not rise.** A change MUST NOT raise peak memory unless
  it states the increase and bounds it with a named constant, which a
  counting-allocator test pins. A change that keeps a value alive longer
  (sharing, caching, buffering errors to keep their order) MUST show its peak
  with such a test either way. Error messages can embed evaluated values, so
  they count.
- **Shortcuts take only the proven path.** A shared or cached result is used
  only where it is identical to what the original code computed, such as an
  evaluation that reported nothing. Every other path keeps the original
  sequence.
- **Removed work is the speed-up.** Splitting, moving, or inlining code is
  presumed speed-neutral within a crate in release builds; a claim that it is
  faster needs the counted evidence above like any other. Splitting an
  `async fn` inside a CPU-bound loop adds a state machine per iteration and is
  not neutral.

Q18 does not ask for speed. Q6 still balances performance against
readability; Q18 governs how a performance change is made and proven.

## 3. Evidence

No claim is accepted on the strength of having been generated. Each kind of
claim needs a specific kind of evidence:

| Claim | Evidence |
|-------|----------|
| "the spec says X" | file and section, in `specs/` or `openjd-specifications` |
| "the code does Y" | `file:line` |
| "behavior is Z" | an executed command and its output |
| "this is a bug" | a test that fails on the code in question |
| "this is untested" | a mutant that survives the test suite: a `cargo mutants` result, or a hand mutation made in an isolated copy (see §6 "Mutation testing") |
| "Python diverges" | the same input run through both implementations, with both outputs |
| "another implementation behaves this way" (Python, CPython, SQLite, a JavaScript engine), in a finding or in text a change adds | the input run through that implementation, with its version and output |
| "this is dead code" | a demonstration that it is unreachable |
| "this is fixed" | the test that failed before the fix, now passing |
| "these two implementations diverge" | the same input run through both paths, with both outputs |
| "this pair is pinned" | the equivalence test, by name |
| "output is unchanged" (Q18) | a differential of the old and new code with the invocation count and `0 differences`: the binaries over the conformance templates and edge cases for what the CLI reaches, and library-level probes for other `CallerLimits` and for crates the CLI does not drive |
| "this is faster" (Q18) | counted work on both sides (for example a callgrind instruction diff), plus interleaved wall time with a null test and a no-op control (only the null test when every command runs the changed code, as Q18 says) |
| "memory is not higher" (Q18) | peak heap from a counting allocator on both sides, the same cases in the same order, and per-process costs measured in their own process |

The bug, untested, Python-divergence, dead-code, fixed,
two-implementation-divergence, other-implementation, and Q18 claims MUST be
established by execution, not by reasoning.

## 4. Finding labels

Every finding carries exactly one label:

- **`CONFIRMED`** means the finding has the evidence §3 requires for its claim,
  and that evidence is attached (the repro and its real output).
- **`PLAUSIBLE`** means the finding is supported by reading but not yet by
  the required evidence. It MUST be presented as unverified.
- **`WITHDRAWN`** means verification refuted the finding. It is removed from
  the output and counted, along with the reason.

Only `CONFIRMED` findings are stated as fact.

## 5. Severity

Every finding carries one severity. Severity describes the finding's
consequence, not the effort needed to fix it.

| Severity | Meaning | Examples |
|----------|---------|----------|
| **high** | Wrong behavior, or a statement people will act on that is false. | Incorrect results, panics on reachable input, conformance violations, security issues, `public-api.md` contradicting the code or the public API listing, a spec that contradicts the code in an area other work relies on, a performance change that alters output or raises peak memory without a stated bound |
| **medium** | Correct today, but quality has degraded in a way that will cause defects or cost later. | Specified behavior with no test that would catch its breakage, platform-specific behavior with no test on its platform (Q17), misleading or unlocated error messages, inconsistent or ambiguous public naming (Q16), undocumented Python divergences, a rule implemented twice without the cross-references and equivalence pin Q11 requires, avoidable super-linear algorithms on realistic inputs, a performance claim without the evidence Q18 requires, a stated memory bound with no test that fails when it is exceeded, missing `///` docs |
| **low** | Polish. | Wording, internal naming, test organization, minor duplication that encodes no rule, idiomatic rewrites with no behavioral effect |

A report's prioritized recommendations MAY reorder findings by value or
dependency, but MUST NOT change their severity.

## 6. Independent verification

Findings MUST be verified in a pass separate from the one that generated them.
The verifier MUST NOT be given the generator's reasoning, only the claims.

### Verifier capability

Several kinds of claim in §3 can only be established by execution, so a
verifier that cannot execute cannot do its job. It may still read code, but a
read-only verdict is not a verification. Every verifier MUST be able to write
scratch files, compile them, run them, and read their output. It SHOULD use
that ability freely: exploratory probe tests are the normal way to check a
claim, not a last resort.

Before doing anything else, each verifier runs a capability probe:

1. Write a scratch integration test at
   `crates/<crate>/tests/audit_probe_<id>.rs`. `<crate>` is the crate under
   review, or `openjd-expr` when no crate is involved, and `<id>` is unique to
   this verifier. The test calls one public item of the crate and asserts on
   the result.
2. Run `cargo test -p <crate> --test audit_probe_<id>`, and confirm that the
   output reports the test as run and passed (`1 passed`).
3. Delete the file, and confirm that `git status --short` matches the state
   before step 1.

If any step fails because of the environment rather than a mistake in the
probe, the verifier MUST stop and return the verdict **`ENVIRONMENT FAILURE`**
instead of findings. Environment causes include a missing `cargo` or `rustc`,
a missing toolchain or target, no write access to the tree, a tool allowlist
that denies writing files or running `cargo`, and dependency downloads that
are blocked. The verdict MUST name the step that failed, the command, its
output, and what needs to change in the environment. The verifier MUST NOT
fall back to a read-only review.

Scratch files from the probe and from later exploratory probes are named
`audit_probe_*`. They live under a crate's `tests/` directory or outside
`crates/` (such as a temp directory), and are removed before the verifier
returns. Report findings by quoting a probe's source and output, not by
leaving the file behind.

### Verifier rules
1. When several verifiers run, they MUST get disjoint slices and different
   angles, chosen from: spec fidelity (Q1, Q2, Q8, Q10, Q16), implementation
   correctness (Q3, Q5, Q6, Q11, Q12, Q13, Q14, Q15), test adequacy by
   mutation (Q4, Q17), and Python divergence (Q7), plus, for a performance
   change only, performance (Q18).
2. Each verifier MUST be told that it is one of several and will not see the
   others' results, so that it checks rather than defers.
3. Each finding comes back labelled as in §4.
4. A finding that would change a maintainer's decision MUST be settled by
   execution, not by another round of review.

### Mutation testing

A mutation check needs a tree that holds exactly the code under review. The
shared working tree is not one: it may hold uncommitted work, such as a report
being written or failing tests written earlier in the run, and other verifiers
may be writing probes in it. So mutation checks never touch the shared
working tree:

- Do all mutation work in a dedicated worktree of the commit under review,
  next to the repository rather than inside it, for example
  `git worktree add --detach ../mutants-<id> HEAD`, where `<id>` is unique to
  the verifier. A sibling directory stays inside the parent directory, which
  an agent's file tools can usually edit when `/tmp` is out of bounds. Each
  verifier uses its own worktree, so mutation verifiers MAY run in parallel
  with each other and with other angles, if the machine has the disk and CPU:
  each worktree is a cold build of several GB. Give each worktree its own
  target directory: when two worktrees share one `CARGO_TARGET_DIR`, cargo can
  treat the second tree's sources as already built and return the first
  tree's binary. When a check compares builds of two commits, confirm that the
  binaries differ before comparing their output. A worktree adds no commits or
  branches, so it does not count as touching git history. Remove it with
  `git worktree remove --force <path>` before returning.
- Use [cargo-mutants](https://mutants.rs/) first. Audit rounds and the
  implementer's run use it through
  [`scripts/mutants.py`](../../scripts/mutants.py), run inside the worktree.
  The script runs on Linux, macOS and Windows. It writes the diff each round
  needs, gives each run a new output directory and an on-disk temporary
  directory for cargo-mutants' copies of the tree, reruns earlier mutants by
  name, stops at the time budget, and writes the run's still-`MISSED` and
  untested lists. Its `--help` gives the usage. For a slice of a crate, pass
  `-- -p <crate> -f <path>`: a whole crate has thousands of mutants and takes
  hours. A verifier that cannot use the script, such as the `eval-crate`
  workflow's agent, which addresses its worktree with `cargo mutants -d`,
  passes `--output` with a new directory outside the repository for each
  run, never `--in-place` or `--no-config` (which drops
  `.cargo/mutants.toml`'s `gitignore = true`), and, where `/tmp` is
  RAM-backed, exports `TMPDIR` as an absolute directory on disk, since each
  copy of the tree holds its build output, then removes it and unsets
  `TMPDIR` when the run ends. Such a verifier lists a stopped run's untested
  mutants as the lines of `cargo mutants --list`, run with the same
  selection options, that none of `caught.txt`, `missed.txt`, `timeout.txt`
  and `unviable.txt` in `<output>/mutants.out` holds. A `MISSED` mutant is
  the evidence for "this is untested". A verifier reports each run's command,
  diff, output directory, outcomes and every `MISSED` line (the script's
  `summary.md`), so that a later round can cite them. If
  `cargo mutants --version` fails, say so and fall back to hand mutations.
- Each round mutates one diff:
  1. The implementer's run before the implement commit (`implement-change`
     step 4) and the first audit round use the whole change's diff.
  2. From the second round on, the verifier uses that round's fix diff, from
     the commit the previous round audited (`<audited>`) to the head. The
     earlier diff is the whole change up to `<audited>`, from
     `git merge-base <audited> <target>`, where `<target>` is the PR's target
     branch. For code the fix diff does not touch, the earlier outcomes (the
     implementer's run and every earlier round's) carry forward: cite the run
     they come from and quote each `MISSED` line.
  3. Round 1 of a rebase audit (below) uses the conflict-resolution diff.
- A second or later round runs the whole change's diff instead of the fix
  diff when any of these holds:
  - Target commits entered the branch after `<audited>`, by a merge or a
    rebase: `git merge-base HEAD <target>` differs from
    `git merge-base <audited> <target>`. The script refuses the fix diff then.
  - The fix diff changes test code other than by adding new tests: it deletes
    or weakens an existing test, or edits a test helper, a fixture or shared
    test data. The tests that catch the earlier diff's mutants are often ones
    the earlier diff did not touch.
  - The fix diff edits a non-test function outside the earlier diff's hunks,
    and `git grep -w <name>` in the files the earlier diff touched finds it,
    ignoring its own definition: the earlier diff's code calls it. A fix to
    a function inside the earlier hunks does not require it, and its callers'
    outcomes carry forward as they are.

  The whole-change rerun keeps the round's time budget (below):
  `--whole --budget 30`.
- An earlier `MISSED` mutant stays missed until a run shows it caught, so
  each round reruns by name the ones its fix claims to cover. A mutant's name
  is its file and mutation text, not its line number, which a fix can move.
  When several mutants have the same text, the rerun tests all of them, and
  the earlier miss is settled only if every one is caught or unviable (it no
  longer builds). A fix diff that only adds tests
  selects no mutants, so the reruns are then the whole check. An earlier
  `MISSED` mutant whose rerun did not finish is still `MISSED`: report it as
  a miss whose fix is not verified.
- A run that stops early keeps the outcomes of the mutants it finished, and
  those outcomes are evidence like any other run's. The mutants it did not
  finish, including the one in progress, are untested, and so is the whole
  selection of a run that never started. An untested mutant is neither
  caught nor `MISSED`. When a stopped run was a whole-change rerun that a
  condition above required, the earlier outcomes do not stand in for its
  untested mutants.
- A rebase audit audits only the move of an audited branch onto a newer base
  (a rebase or merge onto its target, or a rebase onto the branch below it in
  a stack), with its conflict resolutions and any reconciliation commits,
  which are commits added to make the change build or pass on the new base.
  `<previous head>` is the head before the move, `<new base>` the commit it
  now sits on, and `<old base>` the commit the previous head sat on: for a
  move onto the target, `git merge-base <previous head> <new base>`; in a
  stack, the previous head of the branch below. The conflict-resolution diff
  runs from
  `git merge-tree --write-tree --merge-base <old base> <new base> <previous head>`
  to the head, so it holds each resolution and reconciliation commit and
  nothing the merge produced by itself. Round 1 does not mutate the whole
  change or whole conflicted files, and the whole-change conditions above do
  not apply to it: the previous head's outcomes carry forward, on the
  assumption that the new base did not delete or weaken the tests that caught
  them. When it did, restoring the test is a reconciliation commit. Compare
  the round's `MISSED` mutants with those still `MISSED` when the previous
  head's loop ended, by file and mutation text: one missed there too carries
  forward, and one that was not is new evidence. Its stress probes cover the
  input boundaries the diff touches. Later rounds follow the second-round
  rules.
- Time budgets. The implementer's run and the first round are not
  time-boxed, except round 1 of a rebase audit, whose mutation checks
  (cargo-mutants runs and hand mutations) get 20 minutes; its stress probes
  fall outside them. From the second round on, each auditor's mutation and
  stress checks together get 30 minutes of wall-clock time: its
  cargo-mutants runs, its hand mutations, and its probes that generate many
  inputs or large ones. Parallel auditors in one round still take about 30
  minutes. The first round probes every input boundary the scope statement
  names (`implement-change` step 1); a later round probes the boundaries its
  diff touches and the findings its fix claims to fix, or every boundary when
  it runs the whole change's diff.
- A budgeted round spends its time in this order, and stops when the time
  runs out:
  1. reruns by name of the earlier `MISSED` mutants the fix claims to cover
     and of the mutants an earlier round left untested;
  2. the diff the round needs, leaving about 10 minutes for step 3;
  3. the hand mutations and stress probes an earlier round left undone, then
     the hand mutations this diff needs (see below), then this round's stress
     probes.

  One `scripts/mutants.py run` call does steps 1 and 2 (`--missed`,
  `--untested`), with a budget of 30 minutes for `--since` and 20 for
  `--rebase` unless `--budget` says otherwise, and ends the diff run
  `--reserve` minutes (10 by default) before the budget does, for step 3. A stopped run is a partial result. It is not discarded or rerun with a
  longer limit. The round's untested items are the untested mutants and the
  hand mutations and stress probes not made or not run. The next round starts
  with them; if none follows, the final report and the PR description list
  them.
- `--iterate` is not used: it skips mutants an earlier run caught without
  checking that the tests that caught them still exist, and it needs every
  run in one output directory, which loses the runs later rounds cite.
- cargo-mutants runs one job at a time by default. `-j 2` is allowed when
  `nproc` reports at least 4, the `available` column of `free -g` is at least
  twice one job's peak use, with room left for other verifiers' builds, and
  the tests under mutation do not share host state, such as the cross-user
  tests' user and containers. Take the peak from an earlier one-job run on
  this tree; with no such run, use one job.
- cargo-mutants applies a fixed set of mutations. Among others, it replaces
  function bodies with default values, swaps operators, deletes `!` and
  unary `-`, deletes match arms and struct-literal fields, and forces match
  guards to `true` or `false`. It does not edit string literals or constants
  inside a function body, or delete a single statement. Make those mutations
  by hand, in the worktree, one at a time. Run
  the relevant tests there, and undo each before the next, either with
  `git -C <worktree> checkout -- <path>` or by reverting the edit and
  confirming with
  `git show HEAD:<path> | diff --strip-trailing-cr - <worktree>/<path>`.
  The worktree holds only committed content, so both undos are correct
  there. To check an
  error-message assertion, for example, change the message text and confirm
  that a test fails. Quote the mutation's diff and the test output as
  evidence.
- Never use `git clean`, `git stash`, or `git checkout -- <path>` in the
  shared working tree. Uncommitted deliverables (a report being written, probe
  tests, an uncommitted change) live there, and these commands remove them.
