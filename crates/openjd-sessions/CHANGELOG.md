# Changelog

All notable changes to this crate are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.14.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.14.0...openjd-sessions-v0.14.1) - 2026-12-31

### Bug fixes

- Raise the cross-user helper's request limit to 8 MiB ([#697](https://github.com/OpenJobDescription/openjd-rs/pull/697)) ([#697](https://github.com/OpenJobDescription/openjd-rs/pull/697))

- Pass host environment variables that aren't valid Unicode through to actions ([#698](https://github.com/OpenJobDescription/openjd-rs/pull/698)) ([#698](https://github.com/OpenJobDescription/openjd-rs/pull/698))

- Keep a retained Session's working directory on every end ([#695](https://github.com/OpenJobDescription/openjd-rs/pull/695)) ([#695](https://github.com/OpenJobDescription/openjd-rs/pull/695))


## [0.14.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.13.0...openjd-sessions-v0.14.0) - 2026-12-23

### Bug fixes

- Finish actions when their command exits ([#649](https://github.com/OpenJobDescription/openjd-rs/pull/649)) ([#649](https://github.com/OpenJobDescription/openjd-rs/pull/649))


### Features

- [**breaking**] Require the full symbol table to enter an Environment or run a Task ([#692](https://github.com/OpenJobDescription/openjd-rs/pull/692)) ([#692](https://github.com/OpenJobDescription/openjd-rs/pull/692))

- [**breaking**] Environment parameter values travel in the symbol table as Env.RawParam ([#689](https://github.com/OpenJobDescription/openjd-rs/pull/689)) ([#689](https://github.com/OpenJobDescription/openjd-rs/pull/689))


## [0.13.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.12.1...openjd-sessions-v0.13.0) - 2026-12-18

### Bug fixes

- Cap a subprocess output line at 64 KB while it is read ([#661](https://github.com/OpenJobDescription/openjd-rs/pull/661)) ([#661](https://github.com/OpenJobDescription/openjd-rs/pull/661))

- Time out and cancel a cross-user action that floods its output ([#660](https://github.com/OpenJobDescription/openjd-rs/pull/660)) ([#660](https://github.com/OpenJobDescription/openjd-rs/pull/660))

- Classify a cross-user helper exit after a cancel as Canceled ([#654](https://github.com/OpenJobDescription/openjd-rs/pull/654)) ([#654](https://github.com/OpenJobDescription/openjd-rs/pull/654))

- Shorten the helper build's paths for Windows MAX_PATH ([#652](https://github.com/OpenJobDescription/openjd-rs/pull/652)) ([#652](https://github.com/OpenJobDescription/openjd-rs/pull/652))


### Features

- [**breaking**] Enable ENV_PARAMS in openjd-model, openjd-cli and openjd-for-js ([#684](https://github.com/OpenJobDescription/openjd-rs/pull/684)) ([#684](https://github.com/OpenJobDescription/openjd-rs/pull/684))

- [**breaking**] Enter an Environment with its parameter values (ENV_PARAMS) ([#683](https://github.com/OpenJobDescription/openjd-rs/pull/683)) ([#683](https://github.com/OpenJobDescription/openjd-rs/pull/683))

- [**breaking**] Create jobs with attached Environment Templates (ENV_PARAMS) ([#680](https://github.com/OpenJobDescription/openjd-rs/pull/680)) ([#680](https://github.com/OpenJobDescription/openjd-rs/pull/680))


### Miscellaneous

- [**breaking**] Raise MSRV to 1.98.0; dep sweep (ruff 0.0.23, windows 0.101) ([#647](https://github.com/OpenJobDescription/openjd-rs/pull/647)) ([#647](https://github.com/OpenJobDescription/openjd-rs/pull/647))


## [0.12.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.12.0...openjd-sessions-v0.12.1) - 2026-12-02

### Bug fixes

- List Job.parameters in definition order, and refuse PATH parameter values that are not paths ([#639](https://github.com/OpenJobDescription/openjd-rs/pull/639)) ([#639](https://github.com/OpenJobDescription/openjd-rs/pull/639))

- Type Task.Param and Task.RawParam from one mapping ([#638](https://github.com/OpenJobDescription/openjd-rs/pull/638)) ([#638](https://github.com/OpenJobDescription/openjd-rs/pull/638))


## [0.12.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.11.1...openjd-sessions-v0.12.0) - 2026-12-01

### Bug fixes

- Resolve an environment against its own resolved_symtab ([#632](https://github.com/OpenJobDescription/openjd-rs/pull/632)) ([#632](https://github.com/OpenJobDescription/openjd-rs/pull/632))

- Fail closed when the session group cannot be set on a path ([#603](https://github.com/OpenJobDescription/openjd-rs/pull/603)) ([#603](https://github.com/OpenJobDescription/openjd-rs/pull/603))

- [**breaking**] Bound ExprType nesting depth with fallible constructors ([#578](https://github.com/OpenJobDescription/openjd-rs/pull/578)) ([#578](https://github.com/OpenJobDescription/openjd-rs/pull/578))

- Deliver cross-user cancels without a dup of the cancel pipe ([#575](https://github.com/OpenJobDescription/openjd-rs/pull/575)) ([#575](https://github.com/OpenJobDescription/openjd-rs/pull/575))


### Documentation

- Add quality criterion Q10, comments and specs describe the current code ([#577](https://github.com/OpenJobDescription/openjd-rs/pull/577)) ([#577](https://github.com/OpenJobDescription/openjd-rs/pull/577))


## [0.11.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.11.0...openjd-sessions-v0.11.1) - 2026-11-19

### Bug fixes

- Honour an external cancel_token on cross-user sessions ([#563](https://github.com/OpenJobDescription/openjd-rs/pull/563)) ([#563](https://github.com/OpenJobDescription/openjd-rs/pull/563))


## [0.11.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.10.0...openjd-sessions-v0.11.0) - 2026-11-17

### Bug fixes

- Validate the cross-user helper's Windows tree kill against PID reuse ([#541](https://github.com/OpenJobDescription/openjd-rs/pull/541)) ([#541](https://github.com/OpenJobDescription/openjd-rs/pull/541))


### Miscellaneous

- [**breaking**] Bump the ruff crates together to 0.0.22 and update dependencies ([#556](https://github.com/OpenJobDescription/openjd-rs/pull/556)) ([#556](https://github.com/OpenJobDescription/openjd-rs/pull/556))


## [0.10.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.9.0...openjd-sessions-v0.10.0) - 2026-11-14

### Bug fixes

- Run onExit with the enter-time table when the exit-time one fails ([#536](https://github.com/OpenJobDescription/openjd-rs/pull/536)) ([#536](https://github.com/OpenJobDescription/openjd-rs/pull/536))

- [**breaking**] Fail the action when a session call fails before it starts ([#532](https://github.com/OpenJobDescription/openjd-rs/pull/532)) ([#532](https://github.com/OpenJobDescription/openjd-rs/pull/532))

- Ignore white space around numeric strings everywhere they are parsed ([#530](https://github.com/OpenJobDescription/openjd-rs/pull/530)) ([#530](https://github.com/OpenJobDescription/openjd-rs/pull/530))

- [**breaking**] Keep a session ending-only after a failed action, and add clear_ending_only()  ([#524](https://github.com/OpenJobDescription/openjd-rs/pull/524)) ([#524](https://github.com/OpenJobDescription/openjd-rs/pull/524))

- Retry TempDir cleanup on Windows and log cleanup failures ([#485](https://github.com/OpenJobDescription/openjd-rs/pull/485)) ([#485](https://github.com/OpenJobDescription/openjd-rs/pull/485))

- Stop rebuilding openjd-sessions on every cargo invocation ([#529](https://github.com/OpenJobDescription/openjd-rs/pull/529)) ([#529](https://github.com/OpenJobDescription/openjd-rs/pull/529))


### Testing

- Property-oracle fuzzing for every library crate ([#442](https://github.com/OpenJobDescription/openjd-rs/pull/442)) ([#442](https://github.com/OpenJobDescription/openjd-rs/pull/442))

- Find the helper binary through CARGO_BIN_EXE_openjd_helper ([#537](https://github.com/OpenJobDescription/openjd-rs/pull/537)) ([#537](https://github.com/OpenJobDescription/openjd-rs/pull/537))

- Report helper EOF in the Windows cross-user tests ([#526](https://github.com/OpenJobDescription/openjd-rs/pull/526)) ([#526](https://github.com/OpenJobDescription/openjd-rs/pull/526))


## [0.9.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.8.2...openjd-sessions-v0.9.0) - 2026-11-09

### Bug fixes

- [**breaking**] Bugs found by the fuzz harness ([#515](https://github.com/OpenJobDescription/openjd-rs/pull/515)) ([#515](https://github.com/OpenJobDescription/openjd-rs/pull/515))

- No doubled separator after a path mapping destination; map every LIST[PATH] value ([#483](https://github.com/OpenJobDescription/openjd-rs/pull/483)) ([#483](https://github.com/OpenJobDescription/openjd-rs/pull/483))


### Features

- [**breaking**] Apply path mapping rules with a trie ([#472](https://github.com/OpenJobDescription/openjd-rs/pull/472)) ([#472](https://github.com/OpenJobDescription/openjd-rs/pull/472))


## [0.8.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.8.1...openjd-sessions-v0.8.2) - 2026-10-28

### CI

- Check public API and docs mechanically; mutate with cargo-mutants ([#440](https://github.com/OpenJobDescription/openjd-rs/pull/440)) ([#440](https://github.com/OpenJobDescription/openjd-rs/pull/440))


### Features

- Name the session working directory with 8 random chars ([#444](https://github.com/OpenJobDescription/openjd-rs/pull/444)) ([#444](https://github.com/OpenJobDescription/openjd-rs/pull/444))


## [0.8.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.8.0...openjd-sessions-v0.8.1) - 2026-10-14

### Miscellaneous

- Updated the following local packages: openjd-expr, openjd-model


## [0.8.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.7.3...openjd-sessions-v0.8.0) - 2026-10-07

### Bug fixes

- [**breaking**] Update ruff parser to 0.16.10, pin exact version, raise MSRV to 1.97 ([#429](https://github.com/OpenJobDescription/openjd-rs/pull/429)) ([#429](https://github.com/OpenJobDescription/openjd-rs/pull/429))


## [0.7.3](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.7.2...openjd-sessions-v0.7.3) - 2026-10-02

### Miscellaneous

- Updated the following local packages: openjd-model


## [0.7.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.7.1...openjd-sessions-v0.7.2) - 2026-09-30

### Bug fixes

- Close the resolved-value follow-ups from the #404 and #407 reviews ([#410](https://github.com/OpenJobDescription/openjd-rs/pull/410))


## [0.7.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.7.0...openjd-sessions-v0.7.1) - 2026-09-28

### Miscellaneous

- Updated the following local packages: openjd-expr, openjd-model


## [0.7.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.6.0...openjd-sessions-v0.7.0) - 2026-09-18

### Features

- [**breaking**] Opt-in resolved-value caps and evaluation-budget plumbing ([#399](https://github.com/OpenJobDescription/openjd-rs/pull/399))


### Miscellaneous

- [**breaking**] Raise MSRV to 1.96.0; dep sweep (ruff 0.16, rusqlite 0.40) ([#403](https://github.com/OpenJobDescription/openjd-rs/pull/403))


## [0.6.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.5.8...openjd-sessions-v0.6.0) - 2026-09-15

### Bug fixes

- Reject embedded filenames that aren't a safe single path component ([#359](https://github.com/OpenJobDescription/openjd-rs/pull/359))


### Features

- [**breaking**] Enforce resolved-value constraints at template validation ([#383](https://github.com/OpenJobDescription/openjd-rs/pull/383))


## [0.5.8](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.5.7...openjd-sessions-v0.5.8) - 2026-09-11

### Miscellaneous

- Updated the following local packages: openjd-model


## [0.5.7](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.5.6...openjd-sessions-v0.5.7) - 2026-09-10

### Bug fixes

- Bound child output reading in Windows helper runner ([#369](https://github.com/OpenJobDescription/openjd-rs/pull/369))


## [0.5.6](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.5.5...openjd-sessions-v0.5.6) - 2026-09-09

### Bug fixes

- Bound cross-user helper output reading ([#366](https://github.com/OpenJobDescription/openjd-rs/pull/366))

- Reject NUL bytes in environment variable values ([#360](https://github.com/OpenJobDescription/openjd-rs/pull/360))

- Prune exited environment variables from WrappedAction.Environment ([#362](https://github.com/OpenJobDescription/openjd-rs/pull/362))


## [0.5.5](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.5.4...openjd-sessions-v0.5.5) - 2026-09-03

### Bug fixes

- Persist a resolved symbol table supplied by argument ([#361](https://github.com/OpenJobDescription/openjd-rs/pull/361))


## [0.5.4](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.5.3...openjd-sessions-v0.5.4) - 2026-09-01

### Bug fixes

- Prevent PID-reuse from terminating unrelated processes on Windows ([#348](https://github.com/OpenJobDescription/openjd-rs/pull/348))


## [0.5.3](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.5.2...openjd-sessions-v0.5.3) - 2026-08-25

### Miscellaneous

- Updated the following local packages: openjd-expr, openjd-model


## [0.5.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.5.1...openjd-sessions-v0.5.2) - 2026-08-21

### Bug fixes

- Coerce parameter values to their declared types when seeding the symbol table ([#330](https://github.com/OpenJobDescription/openjd-rs/pull/330))


## [0.5.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.5.0...openjd-sessions-v0.5.1) - 2026-08-14

### Miscellaneous

- Updated the following local packages: openjd-model


## [0.5.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.4.0...openjd-sessions-v0.5.0) - 2026-08-13

### Bug fixes

- Resolve Env.File.* inside wrap action hooks ([#315](https://github.com/OpenJobDescription/openjd-rs/pull/315))

- Escape undecodable subprocess output bytes ([#298](https://github.com/OpenJobDescription/openjd-rs/pull/298))

- PATHEXT-aware Windows executable resolution on both spawn paths ([#286](https://github.com/OpenJobDescription/openjd-rs/pull/286))

- [**breaking**] Enforce memory and operation limits before building large string outputs ([#284](https://github.com/OpenJobDescription/openjd-rs/pull/284))

- Close remaining RFC 0008 wrap-action gaps in hook scoping, cleanup, and preflight


### Refactor

- Simplify run lifecycle and wrap dispatch ([#280](https://github.com/OpenJobDescription/openjd-rs/pull/280))


## [0.4.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.3.2...openjd-sessions-v0.4.0) - 2026-07-22

### Bug fixes

- Close top three RFC 0008 wrap-action review gaps ([#265](https://github.com/OpenJobDescription/openjd-rs/pull/265))

- Address post-merge review comments on PR #261 ([#264](https://github.com/OpenJobDescription/openjd-rs/pull/264))

- Cap helper cancel notify period at the action's declared terminate_delay ([#258](https://github.com/OpenJobDescription/openjd-rs/pull/258))

- Forward WrappedAction.Cancelation.* to wrap hooks

- [**breaking**] Cancel handle, setup-failure reporting, plain filename, let scope


## [0.3.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.3.1...openjd-sessions-v0.3.2) - 2026-07-15

### Bug fixes

- Sort all_paths output so SymbolTable serialization is canonical


## [0.3.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.3.0...openjd-sessions-v0.3.1) - 2026-07-02

### Bug fixes

- Retry LookupAccountNameW with exponential backoff on ERROR_NONE_MAPPED ([#221](https://github.com/OpenJobDescription/openjd-rs/pull/221))


### Miscellaneous

- Add helper dependencies to Cargo.toml for offline builds ([#232](https://github.com/OpenJobDescription/openjd-rs/pull/232))


## [0.3.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.2.3...openjd-sessions-v0.3.0) - 2026-06-29

### Bug fixes

- Resolve Windows Send bound and WASM extension-count test failures


### Features

- Implement RFC 0008 WRAP_ACTIONS extension

- Add support for domain users ([#219](https://github.com/OpenJobDescription/openjd-rs/pull/219))


## [0.2.3](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.2.2...openjd-sessions-v0.2.3) - 2026-05-28

### Bug fixes

- Tie helper grandchildren to a Windows Job Object; harden CI


## [0.2.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.2.1...openjd-sessions-v0.2.2) - 2026-05-25

### Refactor

- Make `template` a public module with typed parameter definitions


## [0.2.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-sessions-v0.1.0...openjd-sessions-v0.2.0) - 2026-05-15

### Bug fixes

- [**breaking**] Make openjd_temp_dir's directory parameterizable

- Flaky Windows cross-user test and record_pr workflow error

- Address CodeQL security scan findings


### Features

- Add echo_openjd_directives config option


### Testing

- Assert BadCredentialsError variant mapping on Windows

