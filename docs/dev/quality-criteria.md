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
readability, not maximized.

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

The bug, untested, Python-divergence, dead-code, fixed,
two-implementation-divergence, and other-implementation claims MUST be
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
| **high** | Wrong behavior, or a statement people will act on that is false. | Incorrect results, panics on reachable input, conformance violations, security issues, `public-api.md` contradicting the code or the public API listing, a spec that contradicts the code in an area other work relies on |
| **medium** | Correct today, but quality has degraded in a way that will cause defects or cost later. | Specified behavior with no test that would catch its breakage, platform-specific behavior with no test on its platform (Q17), misleading or unlocated error messages, inconsistent or ambiguous public naming (Q16), undocumented Python divergences, a rule implemented twice without the cross-references and equivalence pin Q11 requires, avoidable super-linear algorithms on realistic inputs, missing `///` docs |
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
   mutation (Q4, Q17), and Python divergence (Q7).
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
  `git worktree add --detach ../mutants-<id> HEAD`. `<id>` is unique to the
  verifier. A sibling directory stays inside the parent directory, which an
  agent's file tools can usually edit when `/tmp` is out of bounds. Each
  verifier uses its own worktree, so mutation verifiers MAY run in parallel
  with each other and with other angles, if the machine has the disk and CPU:
  each worktree is a cold build of several GB. Give each worktree its own
  target directory: when two worktrees share one `CARGO_TARGET_DIR`, cargo can
  treat the second tree's sources as already built and return the first
  tree's binary. When a check compares builds of two commits, confirm that the
  binaries differ before comparing their output. A worktree adds no commits or
  branches, so it does not count as touching git history. Remove it with
  `git worktree remove --force <path>` before returning.
- Use [cargo-mutants](https://mutants.rs/) first. Run it inside the worktree,
  scoped to what is under review, because a whole crate has thousands of
  mutants and takes hours. For a change, use `--in-diff` with the change's
  diff, for example
  `git diff --output=../change-<id>.diff $(git merge-base HEAD origin/main) HEAD`
  and then `cargo mutants --in-diff ../change-<id>.diff`. Write the diff with
  `--output`, not a shell redirect: Windows PowerShell 5.1's `>` writes
  UTF-16, which cargo-mutants reads as an empty diff with no error. For a
  slice of a crate, use `cargo mutants -p <crate> -f <path>`. Pass `--output`
  with a directory outside the repository, a new one for each run: a run
  renames the `mutants.out` it finds there to `mutants.out.old`, replacing the
  one before, so the third run into one directory loses the first run's
  outcomes. Never pass `--in-place`.
  cargo-mutants builds and tests in copies of the tree, one per `-j` job, so
  parallel jobs cannot compile against each other. It makes the copies in the
  system temporary directory (`TMPDIR`, or `/tmp` when that is unset), and
  each copy holds the tree and its job's build output. Where `/tmp` is a
  RAM-backed tmpfs, export `TMPDIR` as a new directory on disk outside the
  repository, given as an absolute path, such as
  `export TMPDIR=$(mktemp -d "$(realpath ..)/mutants-tmp-<id>.XXXXXX")` run in
  the worktree. When the run ends, remove the directory and unset `TMPDIR`,
  since later commands in that shell would use the missing directory. Unless
  `TMPDIR` is already exported, a `TMPDIR=...` line on its own without
  `export` sets a shell variable that cargo-mutants does not see, and the
  copies go to `/tmp`. A relative `TMPDIR` fails the baseline, because
  doctests and other tests resolve it from inside the copy. The repository's
  `.cargo/mutants.toml` sets `gitignore = true`, so the copies leave out what
  the `.gitignore` files ignore, such as `fuzz/target`. That holds in a
  `git worktree` and with `-d <worktree>`; with `--no-config`, cargo-mutants
  27.1.0 copies every ignored file except the top-level `target/`, so don't
  pass it. A `MISSED` mutant is the evidence for "this is untested". Quote its
  line from the output. If `cargo mutants --version` fails, say so in the
  output and fall back to hand mutations. A verifier reports, for each run,
  the command, the commit range of its diff, the output directory, the summary
  line, and every `MISSED` line, so that a later round can cite them.
- A run that stops early, from `timeout` or Ctrl-C, keeps the outcomes of the
  mutants it finished, and those outcomes are evidence like any other run's.
  `<output>/mutants.out/caught.txt`, `missed.txt`, `timeout.txt` and
  `unviable.txt` list them one per line, in the form `--list` prints. The run
  prints no summary line, so report the four files' line counts in its place.
  The mutants it did not finish, including the one it was testing when it
  stopped, are untested. List them by comparing `--list`, run with the same
  selection options, against the four files:

  ```bash
  cargo mutants --list <selection options> | sort > ../all-<id>.txt
  cat <output>/mutants.out/{caught,missed,timeout,unviable}.txt | sort \
    | comm -23 ../all-<id>.txt - > ../untested-<id>.txt
  ```

  An untested mutant is neither caught nor `MISSED`. Report the untested list
  with the run. An earlier `MISSED` mutant whose rerun did not finish is
  still `MISSED`, not untested: report it as a miss whose fix is not
  verified.
- The implementer's run before the implement commit
  (`implement-change` step 4) and the first audit round use the whole change's
  diff, as above, except in a rebase audit (next bullet). From the second
  round on, the mutation verifier uses that round's fix diff only,
  `git diff --output=../fix-<id>.diff <audited> HEAD`, where `<audited>` is
  the commit the previous round audited. The earlier diff
  is the whole change up to `<audited>`,
  `git diff $(git merge-base <audited> <target>) <audited>`, where `<target>`
  is the PR's target branch. For code the fix diff does not touch, the earlier
  outcomes (the implementer's run and every earlier round's) carry forward:
  cite the run they come from and quote each `MISSED` line. An earlier
  `MISSED` mutant stays missed until a run shows it caught, so rerun each one
  a fix claims to cover, with `-f <path> --re '<regex>'`. Match the regex on
  the mutation's text, such as `replace parse_foo -> bool with true`, not on
  its line number, which the fix can move. Escape regex characters in the name
  (`(`, `)`, `{`, `}`, `[`, `|`, `+`, `*`, `?`, `.`, `^`, `$`, `\`): an
  unescaped `||` matches every mutant in the file, unescaped parentheses form
  a group instead of matching themselves, so the regex can match none of the
  mutants or the wrong ones, and an unbalanced one is an error. A name that
  contains `'` cannot go inside the single quotes, so match a part of the name
  that has none. Run the same command with `--list` first, which does not
  build, and check that it prints exactly the mutants you mean. Two mutants
  can have the same text, such as two `==` in one function. `--list` then
  prints both and the rerun tests both. The earlier miss is settled only if
  every mutant the rerun selects is caught: when the fix moved or edited the
  line, the earlier position does not say which of the current mutants was
  the missed one. A fix diff
  that only adds tests selects no mutants (`No mutants to filter`), so those
  reruns are then the whole check. Run the whole change's diff again instead
  when any of these holds:
  - Target commits entered the branch after `<audited>`, by a merge or a
    rebase: `git merge-base HEAD <target>` differs from
    `git merge-base <audited> <target>`. The target's commits can change tests
    or code that the earlier outcomes depend on, and `git range-diff` does not
    show that.
  - The fix diff changes test code other than by adding new tests: it deletes
    or weakens an existing test, or edits a test helper, a fixture or shared
    test data. The tests that catch the earlier diff's mutants are often ones
    the earlier diff did not touch, so a search of its files cannot rule this
    out.
  - The fix diff edits a non-test function outside the earlier diff's hunks,
    and `git grep -w <name>` in the files the earlier diff touched finds it,
    ignoring its own definition: the earlier diff's code calls it. A fix to a
    function inside the earlier hunks does not trigger a full run, and its
    callers' outcomes carry forward as they are; otherwise almost every fix
    would rerun the whole change.
- A rebase audit audits only the move of an audited branch onto a newer base:
  a rebase or a merge onto its target, or a rebase onto the branch below it
  in a stack, with the conflict resolutions it needed and any reconciliation
  commits, which are commits added to make the change build or pass on the
  new base. The previous head is the branch head before the move, whose own
  loop audited the change. Three commits name the move:
  - `<previous head>`;
  - `<new base>`, the commit the branch now sits on: the target commit it was
    rebased onto or merged, or the new head of the branch below it;
  - `<old base>`, the commit the previous head sat on: for a move onto the
    target, `git merge-base <previous head> <new base>`; for a branch in a
    stack, the previous head of the branch below it. Without
    `--merge-base`, `git merge-tree` takes the merge base of the two heads,
    which for a stacked branch is the old target commit, and the diff then
    holds the branch below's resolutions again.

  Round 1 of a rebase audit runs cargo-mutants on the conflict-resolution
  diff only:

  ```bash
  tree=$(git merge-tree --write-tree --merge-base <old base> \
    <new base> <previous head> | head -n 1)
  git diff --output=../rebase-<id>.diff "$tree" HEAD
  cargo mutants --in-diff ../rebase-<id>.diff ...
  ```

  `git merge-tree --write-tree` prints the merged tree on its first line
  whether or not the merge conflicts, and a conflicted file holds conflict
  markers in that tree. So the diff holds each resolution and every
  reconciliation commit, and nothing the merge produced by itself. The round
  does not mutate the whole change or whole conflicted files: their surviving
  mutants already exist on the previous head, and its loop's outcomes carry
  forward, cited and quoted as above. The conditions above that require the
  whole change's diff do not apply to this round. The previous head's caught
  outcomes carry forward on the assumption that the new base's commits did
  not delete or weaken the tests that caught them. When the new base deletes
  or weakens such a test, restoring or replacing it is a reconciliation
  commit, so the diff and this round's run cover it. The round's
  mutation checks, its cargo-mutants runs and hand mutations, have 20
  minutes of wall-clock time, under `timeout`, and a run that stops is read
  as the next bullet says. Compare its `MISSED` lines with the mutants still
  `MISSED` when the previous head's loop ended, matched by file, function and
  mutation text, not line number: a mutant missed there too carries forward
  with the run it comes from, and one that was not is new evidence from this
  round. Its stress probes cover the input boundaries the
  conflict-resolution diff touches, outside the 20 minutes. Later rounds of a
  rebase audit follow the bullet above, with `<audited>` the commit the
  previous round audited.
- From the second round on, each auditor's mutation and stress checks
  together have 30 minutes of wall-clock time: its cargo-mutants runs, its
  hand mutations, and its probes that generate many inputs or large ones.
  Several auditors in one round may run in parallel, as the first bullet
  allows; when they do, the round's checks still take about 30 minutes. The
  first round probes every input boundary the scope statement names
  (`implement-change` step 1), except in a rebase audit (above). A later
  round's stress probes cover what its mutation run covers: the fix diff, the
  earlier findings the fix claims to fix, and the hostile inputs of each
  named boundary that the fix diff touches; or every named boundary, when one
  of the conditions above requires the whole change's diff. Spend the time
  in this order:
  1. rerun by name the earlier `MISSED` mutants the fix claims to cover, and
     the mutants an earlier round left untested, with one `--re` per mutant
     (cargo-mutants tests every mutant that any of them matches), each the
     mutation's text with its regex characters escaped and `$` at the end,
     checked with `--list` as above, under `timeout` for the time that is
     left;
  2. run the diff this round needs, the fix diff or the whole change's diff,
     under `timeout` for the time that is left less about 10 minutes for
     step 3: after a 5-minute step 1, for example,
     `timeout 900 cargo mutants --in-diff ../fix-<id>.diff ...`;
  3. make the hand mutations and run the stress probes that an earlier round
     left undone, then the hand mutations that this diff's string literals,
     constants and single statements need (see below), then this round's
     stress probes, each under `timeout` too.

  When the time runs out, stop. The stopped run is a partial result, read as
  the bullet on early stops says, and it is not discarded or rerun with a
  longer limit. Report its outcomes. Everything in the order above that did
  not finish is the round's untested items: the untested list of a run that
  stopped, the whole selection of a run that never started (its `--list`
  output), and the hand mutations and stress probes that were not made or did
  not run. Report them, and the next round starts with them (steps 1 and 3).
  If no round follows, the final report and the PR description list what is
  still untested. When the run that stopped was a whole-change rerun that a
  condition above required, its untested mutants are untested: the earlier
  outcomes that the condition made unreliable do not stand in for them. The
  implementer's run and the first round are not time-boxed, except the
  mutation checks of a rebase audit's first round (above).
- cargo-mutants' `--iterate` is not used for the fix-diff runs. It skips every
  mutant that an earlier run in the same output directory caught, matched by
  file, line, column and text, without checking that the tests that caught it
  still exist, and it needs every run in one output directory, which loses
  the earlier runs that a later round cites (see `--output` above).
- cargo-mutants runs one job at a time by default. `-j 2` is allowed when the
  host has the cores and memory for two jobs and the tests under mutation do
  not share host state, such as the cross-user tests' user and containers. For
  cores, `nproc` should report at least 4. cargo-mutants' jobserver caps
  compiler tasks at one per CPU across its jobs, so two jobs' builds share the
  CPUs rather than oversubscribe them, but it does not cap tests or other
  verifiers' cargo-mutants runs. For memory, before starting, the `available`
  column of `free -g` should be at least twice one job's peak use, with room
  left for other verifiers' builds on the same host. Take the peak from an
  earlier one-job run on this tree, by watching `free -g` during its build;
  with no such run, use one job. Each job also has its own copy of the tree
  and its own build output, which take disk.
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
