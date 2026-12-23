# Changelog

All notable changes to this crate are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.10.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.10.0...openjd-cli-v0.10.1) - 2026-12-23

### Bug fixes

- Keep a retained Session's working directory on every end ([#695](https://github.com/OpenJobDescription/openjd-rs/pull/695)) ([#695](https://github.com/OpenJobDescription/openjd-rs/pull/695))


## [0.10.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.9.0...openjd-cli-v0.10.0) - 2026-12-23

### Features

- [**breaking**] Require the full symbol table to enter an Environment or run a Task ([#692](https://github.com/OpenJobDescription/openjd-rs/pull/692)) ([#692](https://github.com/OpenJobDescription/openjd-rs/pull/692))

- [**breaking**] Environment parameter values travel in the symbol table as Env.RawParam ([#689](https://github.com/OpenJobDescription/openjd-rs/pull/689)) ([#689](https://github.com/OpenJobDescription/openjd-rs/pull/689))


## [0.9.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.8.0...openjd-cli-v0.9.0) - 2026-12-18

### Bug fixes

- Accept any number of aliases per YAML anchor ([#668](https://github.com/OpenJobDescription/openjd-rs/pull/668)) ([#668](https://github.com/OpenJobDescription/openjd-rs/pull/668))

- Report invalid names instead of panicking on symbol-table conflicts ([#669](https://github.com/OpenJobDescription/openjd-rs/pull/669)) ([#669](https://github.com/OpenJobDescription/openjd-rs/pull/669))

- Carry step environment script let references in the step symtab ([#637](https://github.com/OpenJobDescription/openjd-rs/pull/637)) ([#637](https://github.com/OpenJobDescription/openjd-rs/pull/637))


### Features

- [**breaking**] Enable ENV_PARAMS in openjd-model, openjd-cli and openjd-for-js ([#684](https://github.com/OpenJobDescription/openjd-rs/pull/684)) ([#684](https://github.com/OpenJobDescription/openjd-rs/pull/684))

- [**breaking**] Enter an Environment with its parameter values (ENV_PARAMS) ([#683](https://github.com/OpenJobDescription/openjd-rs/pull/683)) ([#683](https://github.com/OpenJobDescription/openjd-rs/pull/683))

- [**breaking**] Create jobs with attached Environment Templates (ENV_PARAMS) ([#680](https://github.com/OpenJobDescription/openjd-rs/pull/680)) ([#680](https://github.com/OpenJobDescription/openjd-rs/pull/680))


### Miscellaneous

- [**breaking**] Raise MSRV to 1.98.0; dep sweep (ruff 0.0.23, windows 0.101) ([#647](https://github.com/OpenJobDescription/openjd-rs/pull/647)) ([#647](https://github.com/OpenJobDescription/openjd-rs/pull/647))


### Performance

- Start the async runtime only for `run`, with 2 workers ([#623](https://github.com/OpenJobDescription/openjd-rs/pull/623)) ([#623](https://github.com/OpenJobDescription/openjd-rs/pull/623))


## [0.8.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.7.3...openjd-cli-v0.8.0) - 2026-12-02

### Bug fixes

- Type Task.Param and Task.RawParam from one mapping ([#638](https://github.com/OpenJobDescription/openjd-rs/pull/638)) ([#638](https://github.com/OpenJobDescription/openjd-rs/pull/638))


### Features

- [**breaking**] Decode the ENV_PARAMS template fields ([#641](https://github.com/OpenJobDescription/openjd-rs/pull/641)) ([#641](https://github.com/OpenJobDescription/openjd-rs/pull/641))


## [0.7.3](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.7.2...openjd-cli-v0.7.3) - 2026-12-01

### Bug fixes

- Resolve an environment against its own resolved_symtab ([#632](https://github.com/OpenJobDescription/openjd-rs/pull/632)) ([#632](https://github.com/OpenJobDescription/openjd-rs/pull/632))

- Leave literal paths unresolved in host-context checks ([#611](https://github.com/OpenJobDescription/openjd-rs/pull/611)) ([#611](https://github.com/OpenJobDescription/openjd-rs/pull/611))


### Documentation

- Add quality criterion Q10, comments and specs describe the current code ([#577](https://github.com/OpenJobDescription/openjd-rs/pull/577)) ([#577](https://github.com/OpenJobDescription/openjd-rs/pull/577))


### Miscellaneous

- Update Rust dependencies (jiff 1.0 and the lockfile) ([#619](https://github.com/OpenJobDescription/openjd-rs/pull/619)) ([#619](https://github.com/OpenJobDescription/openjd-rs/pull/619))


### Performance

- Parse the built-in function library once and drop needless copies in validation ([#621](https://github.com/OpenJobDescription/openjd-rs/pull/621)) ([#621](https://github.com/OpenJobDescription/openjd-rs/pull/621))


## [0.7.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.7.1...openjd-cli-v0.7.2) - 2026-11-19

### Miscellaneous

- Updated the following local packages: openjd-expr, openjd-sessions, openjd-model


## [0.7.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.7.0...openjd-cli-v0.7.1) - 2026-11-17

### Miscellaneous

- Replace unmaintained chrono with jiff for log timestamps ([#558](https://github.com/OpenJobDescription/openjd-rs/pull/558)) ([#558](https://github.com/OpenJobDescription/openjd-rs/pull/558))


## [0.7.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.6.0...openjd-cli-v0.7.0) - 2026-11-14

### Bug fixes

- [**breaking**] Write a FLOAT given as a number the way Python's repr writes it ([#539](https://github.com/OpenJobDescription/openjd-rs/pull/539)) ([#539](https://github.com/OpenJobDescription/openjd-rs/pull/539))

- Numeric strings in list parameter defaults and native list values ([#538](https://github.com/OpenJobDescription/openjd-rs/pull/538)) ([#538](https://github.com/OpenJobDescription/openjd-rs/pull/538))

- Ignore white space around numeric strings everywhere they are parsed ([#530](https://github.com/OpenJobDescription/openjd-rs/pull/530)) ([#530](https://github.com/OpenJobDescription/openjd-rs/pull/530))

- Retry TempDir cleanup on Windows and log cleanup failures ([#485](https://github.com/OpenJobDescription/openjd-rs/pull/485)) ([#485](https://github.com/OpenJobDescription/openjd-rs/pull/485))


## [0.6.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.5.0...openjd-cli-v0.6.0) - 2026-11-09

### Bug fixes

- [**breaking**] Keep task, chunk, and value counts 64-bit on wasm32 ([#482](https://github.com/OpenJobDescription/openjd-rs/pull/482)) ([#482](https://github.com/OpenJobDescription/openjd-rs/pull/482))

- Build CHUNK[INT] chunks without listing values or overflowing ([#473](https://github.com/OpenJobDescription/openjd-rs/pull/473)) ([#473](https://github.com/OpenJobDescription/openjd-rs/pull/473))


### Features

- [**breaking**] Apply path mapping rules with a trie ([#472](https://github.com/OpenJobDescription/openjd-rs/pull/472)) ([#472](https://github.com/OpenJobDescription/openjd-rs/pull/472))


## [0.5.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.4.1...openjd-cli-v0.5.0) - 2026-10-28

### Bug fixes

- [**breaking**] Write range expressions in canonical form and compare them by value ([#469](https://github.com/OpenJobDescription/openjd-rs/pull/469)) ([#469](https://github.com/OpenJobDescription/openjd-rs/pull/469))

- Update dependencies, including serde-saphyr 2 ([#450](https://github.com/OpenJobDescription/openjd-rs/pull/450)) ([#450](https://github.com/OpenJobDescription/openjd-rs/pull/450))


### CI

- Check public API and docs mechanically; mutate with cargo-mutants ([#440](https://github.com/OpenJobDescription/openjd-rs/pull/440)) ([#440](https://github.com/OpenJobDescription/openjd-rs/pull/440))


## [0.4.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.4.0...openjd-cli-v0.4.1) - 2026-10-14

### Miscellaneous

- Update Cargo.lock dependencies


## [0.4.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.3.2...openjd-cli-v0.4.0) - 2026-10-07

### Bug fixes

- [**breaking**] Update ruff parser to 0.16.10, pin exact version, raise MSRV to 1.97 ([#429](https://github.com/OpenJobDescription/openjd-rs/pull/429)) ([#429](https://github.com/OpenJobDescription/openjd-rs/pull/429))


## [0.3.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.3.1...openjd-cli-v0.3.2) - 2026-10-02

### Miscellaneous

- Updated the following local packages: openjd-model, openjd-sessions


## [0.3.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.3.0...openjd-cli-v0.3.1) - 2026-09-30

### Miscellaneous

- Updated the following local packages: openjd-expr, openjd-model, openjd-sessions


## [0.3.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.2.0...openjd-cli-v0.3.0) - 2026-09-28

### Features

- [**breaking**] Require create_job's context to cover the template's extensions ([#407](https://github.com/OpenJobDescription/openjd-rs/pull/407))


## [0.2.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.18...openjd-cli-v0.2.0) - 2026-09-18

### Features

- [**breaking**] Opt-in resolved-value caps and evaluation-budget plumbing ([#399](https://github.com/OpenJobDescription/openjd-rs/pull/399))


### Miscellaneous

- [**breaking**] Raise MSRV to 1.96.0; dep sweep (ruff 0.16, rusqlite 0.40) ([#403](https://github.com/OpenJobDescription/openjd-rs/pull/403))


## [0.1.18](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.17...openjd-cli-v0.1.18) - 2026-09-15

### Miscellaneous

- Updated the following local packages: openjd-expr, openjd-model, openjd-sessions


## [0.1.17](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.16...openjd-cli-v0.1.17) - 2026-09-11

### Miscellaneous

- Updated the following local packages: openjd-model, openjd-sessions


## [0.1.16](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.15...openjd-cli-v0.1.16) - 2026-09-10

### Miscellaneous

- Updated the following local packages: openjd-expr, openjd-model, openjd-sessions


## [0.1.15](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.14...openjd-cli-v0.1.15) - 2026-09-09

### Miscellaneous

- Update Cargo.lock dependencies


## [0.1.14](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.13...openjd-cli-v0.1.14) - 2026-09-03

### Miscellaneous

- Updated the following local packages: openjd-expr, openjd-model, openjd-sessions


## [0.1.13](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.12...openjd-cli-v0.1.13) - 2026-09-01

### Miscellaneous

- Updated the following local packages: openjd-model, openjd-sessions


## [0.1.12](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.11...openjd-cli-v0.1.12) - 2026-08-25

### Miscellaneous

- Update Cargo.lock dependencies


## [0.1.11](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.10...openjd-cli-v0.1.11) - 2026-08-21

### Miscellaneous

- Update Cargo.lock dependencies


## [0.1.10](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.9...openjd-cli-v0.1.10) - 2026-08-14

### Miscellaneous

- Updated the following local packages: openjd-model, openjd-sessions


## [0.1.9](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.8...openjd-cli-v0.1.9) - 2026-08-13

### Bug fixes

- PATHEXT-aware Windows executable resolution on both spawn paths ([#286](https://github.com/OpenJobDescription/openjd-rs/pull/286))

- Defer zero-duration chunk adjustment ([#282](https://github.com/OpenJobDescription/openjd-rs/pull/282))

- Close remaining RFC 0008 wrap-action gaps in hook scoping, cleanup, and preflight


### Miscellaneous

- Update serde-saphyr to 1.0.1 ([#304](https://github.com/OpenJobDescription/openjd-rs/pull/304))


### Refactor

- Simplify run lifecycle and wrap dispatch ([#280](https://github.com/OpenJobDescription/openjd-rs/pull/280))


## [0.1.8](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.7...openjd-cli-v0.1.8) - 2026-07-22

### Bug fixes

- Close top three RFC 0008 wrap-action review gaps ([#265](https://github.com/OpenJobDescription/openjd-rs/pull/265))


## [0.1.6](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.5...openjd-cli-v0.1.6) - 2026-07-02

### Miscellaneous

- Updated the following local packages: openjd-sessions


## [0.1.5](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.4...openjd-cli-v0.1.5) - 2026-06-29

### Features

- Implementation for RFC008 Wrap Actions Comments

- Implement RFC 0008 WRAP_ACTIONS extension


## [0.1.4](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.3...openjd-cli-v0.1.4) - 2026-05-28

### Miscellaneous

- Update Cargo.lock dependencies


## [0.1.3](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.2...openjd-cli-v0.1.3) - 2026-05-25

### Refactor

- Make `template` a public module with typed parameter definitions


## [0.1.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.1...openjd-cli-v0.1.2) - 2026-05-20

### Miscellaneous

- Updated the following local packages: openjd-expr, openjd-model, openjd-sessions


## [0.1.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-cli-v0.1.0...openjd-cli-v0.1.1) - 2026-05-15

### Features

- Add echo_openjd_directives config option

