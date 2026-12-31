# Changelog

All notable changes to this crate are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.19.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.19.1...openjd-expr-v0.19.2) - 2026-12-31

### Bug fixes

- Reject t-strings, yield, complex literals and non-name loop targets at parse time ([#706](https://github.com/OpenJobDescription/openjd-rs/pull/706)) ([#706](https://github.com/OpenJobDescription/openjd-rs/pull/706))

- Use map_or for FloatValue::display_len's fallback ([#704](https://github.com/OpenJobDescription/openjd-rs/pull/704)) ([#704](https://github.com/OpenJobDescription/openjd-rs/pull/704))

- Strip with chars and substring searches charge every argument and run in linear time ([#696](https://github.com/OpenJobDescription/openjd-rs/pull/696)) ([#696](https://github.com/OpenJobDescription/openjd-rs/pull/696))


## [0.19.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.18.1...openjd-expr-v0.19.0) - 2026-12-18

### Bug fixes

- Charge regex compiles, validation, searches and prefilters by their estimated cost ([#644](https://github.com/OpenJobDescription/openjd-rs/pull/644)) ([#644](https://github.com/OpenJobDescription/openjd-rs/pull/644))

- [**breaking**] Refuse a template integer outside the 64-bit range instead of saturating it ([#627](https://github.com/OpenJobDescription/openjd-rs/pull/627)) ([#627](https://github.com/OpenJobDescription/openjd-rs/pull/627))

- Reject a comprehension over an iterable whose type cannot be iterated ([#662](https://github.com/OpenJobDescription/openjd-rs/pull/662)) ([#662](https://github.com/OpenJobDescription/openjd-rs/pull/662))

- Parenthesise a signature in a union or nullable so ExprType text round-trips ([#636](https://github.com/OpenJobDescription/openjd-rs/pull/636)) ([#636](https://github.com/OpenJobDescription/openjd-rs/pull/636))


### Features

- [**breaking**] Enter an Environment with its parameter values (ENV_PARAMS) ([#683](https://github.com/OpenJobDescription/openjd-rs/pull/683)) ([#683](https://github.com/OpenJobDescription/openjd-rs/pull/683))

- [**breaking**] Create jobs with attached Environment Templates (ENV_PARAMS) ([#680](https://github.com/OpenJobDescription/openjd-rs/pull/680)) ([#680](https://github.com/OpenJobDescription/openjd-rs/pull/680))

- Check ENV_PARAMS expressions and scopes at template validation ([#650](https://github.com/OpenJobDescription/openjd-rs/pull/650)) ([#650](https://github.com/OpenJobDescription/openjd-rs/pull/650))


### Miscellaneous

- [**breaking**] Raise MSRV to 1.98.0; dep sweep (ruff 0.0.23, windows 0.101) ([#647](https://github.com/OpenJobDescription/openjd-rs/pull/647)) ([#647](https://github.com/OpenJobDescription/openjd-rs/pull/647))


### Refactor

- Split validate_v2023_09/format_strings.rs into a module ([#659](https://github.com/OpenJobDescription/openjd-rs/pull/659)) ([#659](https://github.com/OpenJobDescription/openjd-rs/pull/659))


## [0.18.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.18.0...openjd-expr-v0.18.1) - 2026-12-02

### Bug fixes

- List Job.parameters in definition order, and refuse PATH parameter values that are not paths ([#639](https://github.com/OpenJobDescription/openjd-rs/pull/639)) ([#639](https://github.com/OpenJobDescription/openjd-rs/pull/639))

- Bound regex cache and charge to memory budget ([#368](https://github.com/OpenJobDescription/openjd-rs/pull/368)) ([#368](https://github.com/OpenJobDescription/openjd-rs/pull/368))

- Check a subscript's receiver by its type, so validation refuses what a run refuses ([#626](https://github.com/OpenJobDescription/openjd-rs/pull/626)) ([#626](https://github.com/OpenJobDescription/openjd-rs/pull/626))


## [0.18.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.17.0...openjd-expr-v0.18.0) - 2026-12-01

### Bug fixes

- Leave literal paths unresolved in host-context checks ([#611](https://github.com/OpenJobDescription/openjd-rs/pull/611)) ([#611](https://github.com/OpenJobDescription/openjd-rs/pull/611))

- [**breaking**] Bound ExprType nesting depth with fallible constructors ([#578](https://github.com/OpenJobDescription/openjd-rs/pull/578)) ([#578](https://github.com/OpenJobDescription/openjd-rs/pull/578))

- Add a path(list[nulltype]) overload for an empty list of parts ([#576](https://github.com/OpenJobDescription/openjd-rs/pull/576)) ([#576](https://github.com/OpenJobDescription/openjd-rs/pull/576))

- [**breaking**] Reject control characters in a re_sub replacement and surrogate escapes ([#570](https://github.com/OpenJobDescription/openjd-rs/pull/570)) ([#570](https://github.com/OpenJobDescription/openjd-rs/pull/570))


### Documentation

- Add quality criterion Q10, comments and specs describe the current code ([#577](https://github.com/OpenJobDescription/openjd-rs/pull/577)) ([#577](https://github.com/OpenJobDescription/openjd-rs/pull/577))

- Correct the \N{name} notes on CPython versions ([#574](https://github.com/OpenJobDescription/openjd-rs/pull/574)) ([#574](https://github.com/OpenJobDescription/openjd-rs/pull/574))


### Performance

- Parse the built-in function library once and drop needless copies in validation ([#621](https://github.com/OpenJobDescription/openjd-rs/pull/621)) ([#621](https://github.com/OpenJobDescription/openjd-rs/pull/621))


### Testing

- Check repr_sh by the words a POSIX shell reads back ([#571](https://github.com/OpenJobDescription/openjd-rs/pull/571)) ([#571](https://github.com/OpenJobDescription/openjd-rs/pull/571))


## [0.17.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.16.0...openjd-expr-v0.17.0) - 2026-11-19

### Bug fixes

- [**breaking**] Round(x, ndigits) returns int for ndigits <= 0 and rounds exactly ([#567](https://github.com/OpenJobDescription/openjd-rs/pull/567)) ([#567](https://github.com/OpenJobDescription/openjd-rs/pull/567))


## [0.16.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.15.0...openjd-expr-v0.16.0) - 2026-11-17

### Miscellaneous

- [**breaking**] Bump the ruff crates together to 0.0.22 and update dependencies ([#556](https://github.com/OpenJobDescription/openjd-rs/pull/556)) ([#556](https://github.com/OpenJobDescription/openjd-rs/pull/556))


## [0.15.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.14.0...openjd-expr-v0.15.0) - 2026-11-14

### Bug fixes

- Parse expressions over 200 bytes on wasm32, with a 512-byte cap there ([#535](https://github.com/OpenJobDescription/openjd-rs/pull/535)) ([#535](https://github.com/OpenJobDescription/openjd-rs/pull/535))

- [**breaking**] Write a FLOAT given as a number the way Python's repr writes it ([#539](https://github.com/OpenJobDescription/openjd-rs/pull/539)) ([#539](https://github.com/OpenJobDescription/openjd-rs/pull/539))

- Choose keyword placeholders that no parsed name can equal ([#534](https://github.com/OpenJobDescription/openjd-rs/pull/534)) ([#534](https://github.com/OpenJobDescription/openjd-rs/pull/534))

- [**breaking**] Parse with Astral's ruff_python_parser to bound parse time ([#489](https://github.com/OpenJobDescription/openjd-rs/pull/489)) ([#531](https://github.com/OpenJobDescription/openjd-rs/pull/531)) ([#531](https://github.com/OpenJobDescription/openjd-rs/pull/531))

- Ignore white space around numeric strings everywhere they are parsed ([#530](https://github.com/OpenJobDescription/openjd-rs/pull/530)) ([#530](https://github.com/OpenJobDescription/openjd-rs/pull/530))


## [0.14.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.13.0...openjd-expr-v0.14.0) - 2026-11-09

### Bug fixes

- [**breaking**] Keep task, chunk, and value counts 64-bit on wasm32 ([#482](https://github.com/OpenJobDescription/openjd-rs/pull/482)) ([#482](https://github.com/OpenJobDescription/openjd-rs/pull/482))

- [**breaking**] Bugs found by the fuzz harness ([#515](https://github.com/OpenJobDescription/openjd-rs/pull/515)) ([#515](https://github.com/OpenJobDescription/openjd-rs/pull/515))

- [**breaking**] Join onto an empty path gives the other operand ([#516](https://github.com/OpenJobDescription/openjd-rs/pull/516)) ([#516](https://github.com/OpenJobDescription/openjd-rs/pull/516))

- No doubled separator after a path mapping destination; map every LIST[PATH] value ([#483](https://github.com/OpenJobDescription/openjd-rs/pull/483)) ([#483](https://github.com/OpenJobDescription/openjd-rs/pull/483))

- Build CHUNK[INT] chunks without listing values or overflowing ([#473](https://github.com/OpenJobDescription/openjd-rs/pull/473)) ([#473](https://github.com/OpenJobDescription/openjd-rs/pull/473))

- [**breaking**] Cap range expression runs at 50,000 in every constructor ([#470](https://github.com/OpenJobDescription/openjd-rs/pull/470)) ([#470](https://github.com/OpenJobDescription/openjd-rs/pull/470))


### Features

- [**breaking**] Apply path mapping rules with a trie ([#472](https://github.com/OpenJobDescription/openjd-rs/pull/472)) ([#472](https://github.com/OpenJobDescription/openjd-rs/pull/472))


## [0.13.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.12.0...openjd-expr-v0.13.0) - 2026-10-28

### Bug fixes

- [**breaking**] Write range expressions in canonical form and compare them by value ([#469](https://github.com/OpenJobDescription/openjd-rs/pull/469)) ([#469](https://github.com/OpenJobDescription/openjd-rs/pull/469))

- [**breaking**] Type list comprehensions and unknown values so every check stage agrees ([#462](https://github.com/OpenJobDescription/openjd-rs/pull/462)) ([#462](https://github.com/OpenJobDescription/openjd-rs/pull/462))

- Uri_path::join on a bare authority; cover suffix/stem edges ([#441](https://github.com/OpenJobDescription/openjd-rs/pull/441)) ([#441](https://github.com/OpenJobDescription/openjd-rs/pull/441))


### CI

- Check public API and docs mechanically; mutate with cargo-mutants ([#440](https://github.com/OpenJobDescription/openjd-rs/pull/440)) ([#440](https://github.com/OpenJobDescription/openjd-rs/pull/440))


## [0.12.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.11.0...openjd-expr-v0.12.0) - 2026-10-14

### Bug fixes

- [**breaking**] Type and/or correctly after an unknown operand ([#435](https://github.com/OpenJobDescription/openjd-rs/pull/435)) ([#435](https://github.com/OpenJobDescription/openjd-rs/pull/435))

- [**breaking**] Use one type rule for lists at every stage ([#434](https://github.com/OpenJobDescription/openjd-rs/pull/434)) ([#434](https://github.com/OpenJobDescription/openjd-rs/pull/434))


## [0.11.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.10.1...openjd-expr-v0.11.0) - 2026-10-07

### Bug fixes

- [**breaking**] Update ruff parser to 0.16.10, pin exact version, raise MSRV to 1.97 ([#429](https://github.com/OpenJobDescription/openjd-rs/pull/429)) ([#429](https://github.com/OpenJobDescription/openjd-rs/pull/429))

- Treat single-letter URI schemes as filesystem paths ([#424](https://github.com/OpenJobDescription/openjd-rs/pull/424)) ([#424](https://github.com/OpenJobDescription/openjd-rs/pull/424))


## [0.10.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.10.0...openjd-expr-v0.10.1) - 2026-09-30

### Bug fixes

- Fix memory accounting gaps in coercion, attributes, and slices ([#418](https://github.com/OpenJobDescription/openjd-rs/pull/418))

- Keep the live memory footprint accurate when errors are absorbed ([#417](https://github.com/OpenJobDescription/openjd-rs/pull/417))

- Close the resolved-value follow-ups from the #404 and #407 reviews ([#410](https://github.com/OpenJobDescription/openjd-rs/pull/410))


## [0.10.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.9.0...openjd-expr-v0.10.0) - 2026-09-28

### Features

- [**breaking**] Require create_job's context to cover the template's extensions ([#407](https://github.com/OpenJobDescription/openjd-rs/pull/407))


## [0.9.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.8.0...openjd-expr-v0.9.0) - 2026-09-18

### Features

- [**breaking**] Opt-in resolved-value caps and evaluation-budget plumbing ([#399](https://github.com/OpenJobDescription/openjd-rs/pull/399))


### Miscellaneous

- [**breaking**] Raise MSRV to 1.96.0; dep sweep (ruff 0.16, rusqlite 0.40) ([#403](https://github.com/OpenJobDescription/openjd-rs/pull/403))


## [0.8.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.7.0...openjd-expr-v0.8.0) - 2026-09-15

### Bug fixes

- [**breaking**] Type-check a membership item against the list's element type ([#396](https://github.com/OpenJobDescription/openjd-rs/pull/396))

- Implement PR #383 review follow-ups for resolved-value checks ([#397](https://github.com/OpenJobDescription/openjd-rs/pull/397))


## [0.7.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.6.0...openjd-expr-v0.7.0) - 2026-09-10

### Bug fixes

- Escape control characters in repr_py and repr_python ([#374](https://github.com/OpenJobDescription/openjd-rs/pull/374))


### Features

- [**breaking**] Return StaticResolution from FormatString::validate_expressions ([#373](https://github.com/OpenJobDescription/openjd-rs/pull/373))


## [0.6.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.5.0...openjd-expr-v0.6.0) - 2026-09-03

### Bug fixes

- [**breaking**] Keep the decimal places of a floatstring range element ([#354](https://github.com/OpenJobDescription/openjd-rs/pull/354))


## [0.5.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.4.0...openjd-expr-v0.5.0) - 2026-08-25

### Bug fixes

- [**breaking**] Match Python semantics in character classification functions ([#341](https://github.com/OpenJobDescription/openjd-rs/pull/341))

- [**breaking**] Reject regex constructs outside the Python/Rust intersection ([#337](https://github.com/OpenJobDescription/openjd-rs/pull/337))


## [0.4.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.3.0...openjd-expr-v0.4.0) - 2026-08-21

### Bug fixes

- Escape list elements when converting a list to a string ([#336](https://github.com/OpenJobDescription/openjd-rs/pull/336))

- [**breaking**] Split coercion into satisfaction and conversion ([#329](https://github.com/OpenJobDescription/openjd-rs/pull/329))

- Seven overflow, panic, and silent-wrong-value bugs from the quality report ([#321](https://github.com/OpenJobDescription/openjd-rs/pull/321))


## [0.3.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.2.1...openjd-expr-v0.3.0) - 2026-08-13

### Bug fixes

- Use NULLTYPE for empty flatten result instead of INT ([#316](https://github.com/OpenJobDescription/openjd-rs/pull/316))

- Match spec behavior for identified float, string, and path differences ([#305](https://github.com/OpenJobDescription/openjd-rs/pull/305))

- Preserve compatible unresolved targets ([#300](https://github.com/OpenJobDescription/openjd-rs/pull/300))

- Stop target_type leaking into operand evaluation; accept 'any' target ([#297](https://github.com/OpenJobDescription/openjd-rs/pull/297))

- [**breaking**] Enforce memory and operation limits before building large string outputs ([#284](https://github.com/OpenJobDescription/openjd-rs/pull/284))


### Features

- [**breaking**] Bounded range values, budgeted range equality, exact int/float comparison  ([#276](https://github.com/OpenJobDescription/openjd-rs/pull/276))


## [0.2.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.2.0...openjd-expr-v0.2.1) - 2026-07-22

### Bug fixes

- Harden arithmetic against overflow, saturation, and unbudgeted allocation  ([#272](https://github.com/OpenJobDescription/openjd-rs/pull/272))


## [0.2.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.1.2...openjd-expr-v0.2.0) - 2026-07-15

### Bug fixes

- Sort all_paths output so SymbolTable serialization is canonical


### Features

- Implement PartialEq and Hash for instantiated job types


### Refactor

- [**breaking**] Close out remaining expr report recommendations


## [0.1.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.1.1...openjd-expr-v0.1.2) - 2026-05-28

### Bug fixes

- Align path operators and stem/suffix parsing with Python pathlib


## [0.1.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-expr-v0.1.0...openjd-expr-v0.1.1) - 2026-05-20

### Bug fixes

- Accept union target_type via match-or-coerce

- Evaluate operator operands with unconstrained target type

