# Changelog

All notable changes to this crate are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
## [0.21.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.20.0...openjd-model-v0.21.0) - 2026-12-31

### Bug fixes

- [**breaking**] Reject a whole-field task parameter range that has no elements ([#705](https://github.com/OpenJobDescription/openjd-rs/pull/705)) ([#705](https://github.com/OpenJobDescription/openjd-rs/pull/705))


## [0.20.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.19.0...openjd-model-v0.20.0) - 2026-12-23

### Features

- [**breaking**] Require the full symbol table to enter an Environment or run a Task ([#692](https://github.com/OpenJobDescription/openjd-rs/pull/692)) ([#692](https://github.com/OpenJobDescription/openjd-rs/pull/692))

- [**breaking**] Environment parameter values travel in the symbol table as Env.RawParam ([#689](https://github.com/OpenJobDescription/openjd-rs/pull/689)) ([#689](https://github.com/OpenJobDescription/openjd-rs/pull/689))


## [0.19.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.18.0...openjd-model-v0.19.0) - 2026-12-18

### Bug fixes

- [**breaking**] Refuse a template integer outside the 64-bit range instead of saturating it ([#627](https://github.com/OpenJobDescription/openjd-rs/pull/627)) ([#627](https://github.com/OpenJobDescription/openjd-rs/pull/627))

- Accept any number of aliases per YAML anchor ([#668](https://github.com/OpenJobDescription/openjd-rs/pull/668)) ([#668](https://github.com/OpenJobDescription/openjd-rs/pull/668))

- Report invalid names instead of panicking on symbol-table conflicts ([#669](https://github.com/OpenJobDescription/openjd-rs/pull/669)) ([#669](https://github.com/OpenJobDescription/openjd-rs/pull/669))

- Reject a comprehension over an iterable whose type cannot be iterated ([#662](https://github.com/OpenJobDescription/openjd-rs/pull/662)) ([#662](https://github.com/OpenJobDescription/openjd-rs/pull/662))

- Report an over-long Environment name once ([#640](https://github.com/OpenJobDescription/openjd-rs/pull/640)) ([#640](https://github.com/OpenJobDescription/openjd-rs/pull/640))

- Carry step environment script let references in the step symtab ([#637](https://github.com/OpenJobDescription/openjd-rs/pull/637)) ([#637](https://github.com/OpenJobDescription/openjd-rs/pull/637))

- Parenthesise a signature in a union or nullable so ExprType text round-trips ([#636](https://github.com/OpenJobDescription/openjd-rs/pull/636)) ([#636](https://github.com/OpenJobDescription/openjd-rs/pull/636))


### Features

- [**breaking**] Enable ENV_PARAMS in openjd-model, openjd-cli and openjd-for-js ([#684](https://github.com/OpenJobDescription/openjd-rs/pull/684)) ([#684](https://github.com/OpenJobDescription/openjd-rs/pull/684))

- [**breaking**] Enter an Environment with its parameter values (ENV_PARAMS) ([#683](https://github.com/OpenJobDescription/openjd-rs/pull/683)) ([#683](https://github.com/OpenJobDescription/openjd-rs/pull/683))

- Check attached Environment Templates before job creation (ENV_PARAMS) ([#681](https://github.com/OpenJobDescription/openjd-rs/pull/681)) ([#681](https://github.com/OpenJobDescription/openjd-rs/pull/681))

- [**breaking**] Create jobs with attached Environment Templates (ENV_PARAMS) ([#680](https://github.com/OpenJobDescription/openjd-rs/pull/680)) ([#680](https://github.com/OpenJobDescription/openjd-rs/pull/680))

- Combine Environment host requirements at job creation (ENV_PARAMS) ([#678](https://github.com/OpenJobDescription/openjd-rs/pull/678)) ([#678](https://github.com/OpenJobDescription/openjd-rs/pull/678))

- Decide each Step's exclusiveGroup at job creation (ENV_PARAMS) ([#670](https://github.com/OpenJobDescription/openjd-rs/pull/670)) ([#670](https://github.com/OpenJobDescription/openjd-rs/pull/670))

- Decide an Environment's own enableIf at job creation (ENV_PARAMS) ([#667](https://github.com/OpenJobDescription/openjd-rs/pull/667)) ([#667](https://github.com/OpenJobDescription/openjd-rs/pull/667))

- [**breaking**] Compute and check each Step's Environment parameter values at job creation (ENV_PARAMS) ([#664](https://github.com/OpenJobDescription/openjd-rs/pull/664)) ([#664](https://github.com/OpenJobDescription/openjd-rs/pull/664))

- [**breaking**] Decide each Step's Job Environments at job creation (ENV_PARAMS) ([#657](https://github.com/OpenJobDescription/openjd-rs/pull/657)) ([#657](https://github.com/OpenJobDescription/openjd-rs/pull/657))

- [**breaking**] Check ENV_PARAMS constraints 2 to 9 and the host-requirement relaxations at template validation ([#653](https://github.com/OpenJobDescription/openjd-rs/pull/653)) ([#653](https://github.com/OpenJobDescription/openjd-rs/pull/653))

- Check ENV_PARAMS expressions and scopes at template validation ([#650](https://github.com/OpenJobDescription/openjd-rs/pull/650)) ([#650](https://github.com/OpenJobDescription/openjd-rs/pull/650))


### Miscellaneous

- [**breaking**] Raise MSRV to 1.98.0; dep sweep (ruff 0.0.23, windows 0.101) ([#647](https://github.com/OpenJobDescription/openjd-rs/pull/647)) ([#647](https://github.com/OpenJobDescription/openjd-rs/pull/647))


### Refactor

- [**breaking**] Derive each Step's entered Job Environments from its statuses ([#665](https://github.com/OpenJobDescription/openjd-rs/pull/665)) ([#665](https://github.com/OpenJobDescription/openjd-rs/pull/665))

- Split validate_v2023_09/format_strings.rs into a module ([#659](https://github.com/OpenJobDescription/openjd-rs/pull/659)) ([#659](https://github.com/OpenJobDescription/openjd-rs/pull/659))

- Share the environment name, parameter definition and RANGE_EXPR length checks ([#643](https://github.com/OpenJobDescription/openjd-rs/pull/643)) ([#643](https://github.com/OpenJobDescription/openjd-rs/pull/643))


## [0.18.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.17.0...openjd-model-v0.18.0) - 2026-12-02

### Bug fixes

- List Job.parameters in definition order, and refuse PATH parameter values that are not paths ([#639](https://github.com/OpenJobDescription/openjd-rs/pull/639)) ([#639](https://github.com/OpenJobDescription/openjd-rs/pull/639))

- Type Task.Param and Task.RawParam from one mapping ([#638](https://github.com/OpenJobDescription/openjd-rs/pull/638)) ([#638](https://github.com/OpenJobDescription/openjd-rs/pull/638))

- Check a subscript's receiver by its type, so validation refuses what a run refuses ([#626](https://github.com/OpenJobDescription/openjd-rs/pull/626)) ([#626](https://github.com/OpenJobDescription/openjd-rs/pull/626))


### Features

- [**breaking**] Decode the ENV_PARAMS template fields ([#641](https://github.com/OpenJobDescription/openjd-rs/pull/641)) ([#641](https://github.com/OpenJobDescription/openjd-rs/pull/641))

- [**breaking**] Clearer template validation errors ([#634](https://github.com/OpenJobDescription/openjd-rs/pull/634)) ([#634](https://github.com/OpenJobDescription/openjd-rs/pull/634))


## [0.17.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.16.2...openjd-model-v0.17.0) - 2026-12-01

### Bug fixes

- [**breaking**] Give a chunked task parameter one representation ([#612](https://github.com/OpenJobDescription/openjd-rs/pull/612)) ([#612](https://github.com/OpenJobDescription/openjd-rs/pull/612))

- Count STRING/PATH minLength/maxLength in characters at preprocess ([#615](https://github.com/OpenJobDescription/openjd-rs/pull/615)) ([#615](https://github.com/OpenJobDescription/openjd-rs/pull/615))

- Leave literal paths unresolved in host-context checks ([#611](https://github.com/OpenJobDescription/openjd-rs/pull/611)) ([#611](https://github.com/OpenJobDescription/openjd-rs/pull/611))

- [**breaking**] Bound ExprType nesting depth with fallible constructors ([#578](https://github.com/OpenJobDescription/openjd-rs/pull/578)) ([#578](https://github.com/OpenJobDescription/openjd-rs/pull/578))

- Remove command length cap ([#561](https://github.com/OpenJobDescription/openjd-rs/pull/561)) ([#561](https://github.com/OpenJobDescription/openjd-rs/pull/561))


### Documentation

- Add quality criterion Q10, comments and specs describe the current code ([#577](https://github.com/OpenJobDescription/openjd-rs/pull/577)) ([#577](https://github.com/OpenJobDescription/openjd-rs/pull/577))


### Performance

- Parse the built-in function library once and drop needless copies in validation ([#621](https://github.com/OpenJobDescription/openjd-rs/pull/621)) ([#621](https://github.com/OpenJobDescription/openjd-rs/pull/621))

- Evaluate step-level let bindings once per step in pass 8 ([#572](https://github.com/OpenJobDescription/openjd-rs/pull/572)) ([#572](https://github.com/OpenJobDescription/openjd-rs/pull/572))


### Refactor

- Build format-string validation scopes from one context, and move host requirements into their own module ([#618](https://github.com/OpenJobDescription/openjd-rs/pull/618)) ([#618](https://github.com/OpenJobDescription/openjd-rs/pull/618))


## [0.16.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.16.1...openjd-model-v0.16.2) - 2026-11-19

### Miscellaneous

- Updated the following local packages: openjd-expr


## [0.16.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.16.0...openjd-model-v0.16.1) - 2026-11-17

### Miscellaneous

- Updated the following local packages: openjd-expr


## [0.16.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.15.0...openjd-model-v0.16.0) - 2026-11-14

### Bug fixes

- Keep each float's spelling in a whole-field FLOAT range expression ([#540](https://github.com/OpenJobDescription/openjd-rs/pull/540)) ([#540](https://github.com/OpenJobDescription/openjd-rs/pull/540))

- [**breaking**] Write a FLOAT given as a number the way Python's repr writes it ([#539](https://github.com/OpenJobDescription/openjd-rs/pull/539)) ([#539](https://github.com/OpenJobDescription/openjd-rs/pull/539))

- Numeric strings in list parameter defaults and native list values ([#538](https://github.com/OpenJobDescription/openjd-rs/pull/538)) ([#538](https://github.com/OpenJobDescription/openjd-rs/pull/538))

- Ignore white space around numeric strings everywhere they are parsed ([#530](https://github.com/OpenJobDescription/openjd-rs/pull/530)) ([#530](https://github.com/OpenJobDescription/openjd-rs/pull/530))


## [0.15.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.14.0...openjd-model-v0.15.0) - 2026-11-09

### Bug fixes

- [**breaking**] Keep task, chunk, and value counts 64-bit on wasm32 ([#482](https://github.com/OpenJobDescription/openjd-rs/pull/482)) ([#482](https://github.com/OpenJobDescription/openjd-rs/pull/482))

- [**breaking**] Bugs found by the fuzz harness ([#515](https://github.com/OpenJobDescription/openjd-rs/pull/515)) ([#515](https://github.com/OpenJobDescription/openjd-rs/pull/515))

- [**breaking**] Accept format strings in INT range lists and type range list elements as list items ([#486](https://github.com/OpenJobDescription/openjd-rs/pull/486)) ([#486](https://github.com/OpenJobDescription/openjd-rs/pull/486))

- Build CHUNK[INT] chunks without listing values or overflowing ([#473](https://github.com/OpenJobDescription/openjd-rs/pull/473)) ([#473](https://github.com/OpenJobDescription/openjd-rs/pull/473))

- [**breaking**] Cap range expression runs at 50,000 in every constructor ([#470](https://github.com/OpenJobDescription/openjd-rs/pull/470)) ([#470](https://github.com/OpenJobDescription/openjd-rs/pull/470))


## [0.14.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.13.0...openjd-model-v0.14.0) - 2026-10-28

### Bug fixes

- [**breaking**] Write range expressions in canonical form and compare them by value ([#469](https://github.com/OpenJobDescription/openjd-rs/pull/469)) ([#469](https://github.com/OpenJobDescription/openjd-rs/pull/469))

- Update dependencies, including serde-saphyr 2 ([#450](https://github.com/OpenJobDescription/openjd-rs/pull/450)) ([#450](https://github.com/OpenJobDescription/openjd-rs/pull/450))


### CI

- Check public API and docs mechanically; mutate with cargo-mutants ([#440](https://github.com/OpenJobDescription/openjd-rs/pull/440)) ([#440](https://github.com/OpenJobDescription/openjd-rs/pull/440))


### Testing

- Pin PATH constraint checks across preprocess passes ([#468](https://github.com/OpenJobDescription/openjd-rs/pull/468)) ([#468](https://github.com/OpenJobDescription/openjd-rs/pull/468))


## [0.13.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.12.0...openjd-model-v0.13.0) - 2026-10-14

### Bug fixes

- [**breaking**] Type and/or correctly after an unknown operand ([#435](https://github.com/OpenJobDescription/openjd-rs/pull/435)) ([#435](https://github.com/OpenJobDescription/openjd-rs/pull/435))

- [**breaking**] Use one type rule for lists at every stage ([#434](https://github.com/OpenJobDescription/openjd-rs/pull/434)) ([#434](https://github.com/OpenJobDescription/openjd-rs/pull/434))


## [0.12.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.11.0...openjd-model-v0.12.0) - 2026-10-07

### Bug fixes

- [**breaking**] Update ruff parser to 0.16.10, pin exact version, raise MSRV to 1.97 ([#429](https://github.com/OpenJobDescription/openjd-rs/pull/429)) ([#429](https://github.com/OpenJobDescription/openjd-rs/pull/429))

- Treat single-letter URI schemes as filesystem paths ([#424](https://github.com/OpenJobDescription/openjd-rs/pull/424)) ([#424](https://github.com/OpenJobDescription/openjd-rs/pull/424))


### Features

- [**breaking**] Report all job-creation errors at once, with paths ([#428](https://github.com/OpenJobDescription/openjd-rs/pull/428)) ([#428](https://github.com/OpenJobDescription/openjd-rs/pull/428))


## [0.11.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.10.1...openjd-model-v0.11.0) - 2026-10-02

### Bug fixes

- [**breaking**] Apply PATH default rules to LIST[PATH] elements ([#421](https://github.com/OpenJobDescription/openjd-rs/pull/421))


### Features

- [**breaking**] Validate SimpleAction steps with authored error paths ([#419](https://github.com/OpenJobDescription/openjd-rs/pull/419))


## [0.10.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.10.0...openjd-model-v0.10.1) - 2026-09-30

### Bug fixes

- Close the resolved-value follow-ups from the #404 and #407 reviews ([#410](https://github.com/OpenJobDescription/openjd-rs/pull/410))


## [0.10.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.9.0...openjd-model-v0.10.0) - 2026-09-28

### Features

- [**breaking**] Allow format strings in host requirement capability names ([#409](https://github.com/OpenJobDescription/openjd-rs/pull/409))

- [**breaking**] Require create_job's context to cover the template's extensions ([#407](https://github.com/OpenJobDescription/openjd-rs/pull/407))


## [0.9.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.8.0...openjd-model-v0.9.0) - 2026-09-18

### Features

- Enforce resolved-value checks on carried-forward fields in create_job ([#404](https://github.com/OpenJobDescription/openjd-rs/pull/404))

- [**breaking**] Opt-in resolved-value caps and evaluation-budget plumbing ([#399](https://github.com/OpenJobDescription/openjd-rs/pull/399))


### Miscellaneous

- [**breaking**] Raise MSRV to 1.96.0; dep sweep (ruff 0.16, rusqlite 0.40) ([#403](https://github.com/OpenJobDescription/openjd-rs/pull/403))


## [0.8.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.7.1...openjd-model-v0.8.0) - 2026-09-15

### Bug fixes

- Render NONCONTIGUOUS chunks identically to the Python reference  ([#398](https://github.com/OpenJobDescription/openjd-rs/pull/398))

- [**breaking**] Type-check a membership item against the list's element type ([#396](https://github.com/OpenJobDescription/openjd-rs/pull/396))

- Implement PR #383 review follow-ups for resolved-value checks ([#397](https://github.com/OpenJobDescription/openjd-rs/pull/397))

- Accept an empty LIST[PATH] that preprocess itself produced ([#384](https://github.com/OpenJobDescription/openjd-rs/pull/384))

- Reject embedded filenames that aren't a safe single path component ([#359](https://github.com/OpenJobDescription/openjd-rs/pull/359))


### Features

- [**breaking**] Enforce resolved-value constraints at template validation ([#383](https://github.com/OpenJobDescription/openjd-rs/pull/383))


## [0.7.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.7.0...openjd-model-v0.7.1) - 2026-09-11

### Bug fixes

- Scope stepEnvironment name uniqueness to its step ([#381](https://github.com/OpenJobDescription/openjd-rs/pull/381))


## [0.7.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.6.1...openjd-model-v0.7.0) - 2026-09-10

### Features

- [**breaking**] Return StaticResolution from FormatString::validate_expressions ([#373](https://github.com/OpenJobDescription/openjd-rs/pull/373))


## [0.6.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.6.0...openjd-model-v0.6.1) - 2026-09-09

### Bug fixes

- Gate parameter type-name case on the EXPR extension ([#364](https://github.com/OpenJobDescription/openjd-rs/pull/364))

- Reject NUL bytes in environment variable values ([#360](https://github.com/OpenJobDescription/openjd-rs/pull/360))


## [0.6.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.5.4...openjd-model-v0.6.0) - 2026-09-03

### Bug fixes

- Enforce the 512-character cap on a let binding identifier ([#358](https://github.com/OpenJobDescription/openjd-rs/pull/358))

- [**breaking**] Keep the decimal places of a floatstring range element ([#354](https://github.com/OpenJobDescription/openjd-rs/pull/354))

- Close two chunking parity gaps with the Python reference ([#355](https://github.com/OpenJobDescription/openjd-rs/pull/355))


## [0.5.4](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.5.3...openjd-model-v0.5.4) - 2026-09-01

### Bug fixes

- Resume deferred validation after format-string resolution ([#349](https://github.com/OpenJobDescription/openjd-rs/pull/349))


## [0.5.3](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.5.2...openjd-model-v0.5.3) - 2026-08-25

## [0.5.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.5.1...openjd-model-v0.5.2) - 2026-08-21

### Bug fixes

- Coerce list parameter elements to their declared element type ([#335](https://github.com/OpenJobDescription/openjd-rs/pull/335))

- Accept the `let` wire key when deserializing job-side step scripts ([#334](https://github.com/OpenJobDescription/openjd-rs/pull/334))

- Coerce parameter values to their declared types when seeding the symbol table ([#330](https://github.com/OpenJobDescription/openjd-rs/pull/330))


## [0.5.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.5.0...openjd-model-v0.5.1) - 2026-08-14

### Bug fixes

- Do not cap <IntRangeExpr> expansion at the list-form limit


## [0.5.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.4.0...openjd-model-v0.5.0) - 2026-08-13

### Bug fixes

- Accept Task.File property access in format strings ([#292](https://github.com/OpenJobDescription/openjd-rs/pull/292))


### Features

- [**breaking**] Bounded range values, budgeted range equality, exact int/float comparison  ([#276](https://github.com/OpenJobDescription/openjd-rs/pull/276))


### Miscellaneous

- Update serde-saphyr to 1.0.1 ([#304](https://github.com/OpenJobDescription/openjd-rs/pull/304))


## [0.4.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.3.1...openjd-model-v0.4.0) - 2026-07-22

### Bug fixes

- Close top three RFC 0008 wrap-action review gaps ([#265](https://github.com/OpenJobDescription/openjd-rs/pull/265))

- Address post-merge review comments on PR #261 ([#264](https://github.com/OpenJobDescription/openjd-rs/pull/264))

- Forward WrappedAction.Cancelation.* to wrap hooks

- [**breaking**] Cancel handle, setup-failure reporting, plain filename, let scope


## [0.3.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.3.0...openjd-model-v0.3.1) - 2026-07-15

### Bug fixes

- Reject sibling-dir escape in PATH default walk-up guard


### Features

- Add SpecificationRevision::CURRENT and ModelProfile::current/latest

- Validate format strings and extensions in environment templates

- Implement PartialEq and Hash for instantiated job types


## [0.3.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.2.1...openjd-model-v0.3.0) - 2026-06-29

### Features

- Implementation for RFC008 Wrap Actions Comments

- Implement RFC 0008 WRAP_ACTIONS extension


## [0.2.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.2.0...openjd-model-v0.2.1) - 2026-05-28

### Miscellaneous

- Updated the following local packages: openjd-expr


## [0.2.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.1.1...openjd-model-v0.2.0) - 2026-05-25

### Bug fixes

- Correct AssociationNode containment for nested expressions


### Features

- Expose typed TaskParameterDefinition variants and userInterface types


### Refactor

- Make `template` a public module with typed parameter definitions


## [0.1.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-model-v0.1.0...openjd-model-v0.1.1) - 2026-05-20

### Features

- Add StepParameterSpaceIterator::reset and Send+Sync NodeIterator bound

