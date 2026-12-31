# Changelog

All notable changes to this crate are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
## [0.7.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.7.1...openjd-snapshots-v0.7.2) - 2026-12-31

### Miscellaneous

- Update Cargo.lock dependencies


## [0.7.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.7.0...openjd-snapshots-v0.7.1) - 2026-12-23

### Miscellaneous

- Update Cargo.lock dependencies


## [0.7.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.6.0...openjd-snapshots-v0.7.0) - 2026-12-18

### Miscellaneous

- [**breaking**] Raise MSRV to 1.98.0; dep sweep (ruff 0.0.23, windows 0.101) ([#647](https://github.com/OpenJobDescription/openjd-rs/pull/647)) ([#647](https://github.com/OpenJobDescription/openjd-rs/pull/647))


## [0.6.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.5.2...openjd-snapshots-v0.6.0) - 2026-12-02

### Bug fixes

- [**breaking**] Read and write pre-1970 mtimes as negative i64 ([#642](https://github.com/OpenJobDescription/openjd-rs/pull/642)) ([#642](https://github.com/OpenJobDescription/openjd-rs/pull/642))


## [0.5.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.5.1...openjd-snapshots-v0.5.2) - 2026-12-01

### Miscellaneous

- Update Cargo.lock dependencies


## [0.5.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.5.0...openjd-snapshots-v0.5.1) - 2026-11-19

### Documentation

- Limit public-api.md to the interface ([#559](https://github.com/OpenJobDescription/openjd-rs/pull/559)) ([#559](https://github.com/OpenJobDescription/openjd-rs/pull/559))


## [0.5.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.4.1...openjd-snapshots-v0.5.0) - 2026-11-17

### Features

- Stream v2023 manifest entries to a callback ([#554](https://github.com/OpenJobDescription/openjd-rs/pull/554)) ([#554](https://github.com/OpenJobDescription/openjd-rs/pull/554))


### Miscellaneous

- [**breaking**] Bump the ruff crates together to 0.0.22 and update dependencies ([#556](https://github.com/OpenJobDescription/openjd-rs/pull/556)) ([#556](https://github.com/OpenJobDescription/openjd-rs/pull/556))


### Performance

- Decode manifests in one typed parse, without a serde_json::Value tree ([#551](https://github.com/OpenJobDescription/openjd-rs/pull/551)) ([#551](https://github.com/OpenJobDescription/openjd-rs/pull/551))


## [0.4.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.4.0...openjd-snapshots-v0.4.1) - 2026-11-14

### Miscellaneous

- Update Cargo.toml dependencies


## [0.4.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.3.2...openjd-snapshots-v0.4.0) - 2026-11-09

### Bug fixes

- [**breaking**] Bugs found by the fuzz harness ([#515](https://github.com/OpenJobDescription/openjd-rs/pull/515)) ([#515](https://github.com/OpenJobDescription/openjd-rs/pull/515))


## [0.3.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.3.1...openjd-snapshots-v0.3.2) - 2026-10-28

### Bug fixes

- Test and harden the local cache databases ([#460](https://github.com/OpenJobDescription/openjd-rs/pull/460)) ([#460](https://github.com/OpenJobDescription/openjd-rs/pull/460))

- Update dependencies, including rusqlite 0.41 ([#459](https://github.com/OpenJobDescription/openjd-rs/pull/459)) ([#459](https://github.com/OpenJobDescription/openjd-rs/pull/459))


### CI

- Check public API and docs mechanically; mutate with cargo-mutants ([#440](https://github.com/OpenJobDescription/openjd-rs/pull/440)) ([#440](https://github.com/OpenJobDescription/openjd-rs/pull/440))


## [0.3.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.3.0...openjd-snapshots-v0.3.1) - 2026-10-14

### Miscellaneous

- Update Cargo.lock dependencies


## [0.3.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.2.1...openjd-snapshots-v0.3.0) - 2026-10-07

### Bug fixes

- [**breaking**] Update ruff parser to 0.16.10, pin exact version, raise MSRV to 1.97 ([#429](https://github.com/OpenJobDescription/openjd-rs/pull/429)) ([#429](https://github.com/OpenJobDescription/openjd-rs/pull/429))


## [0.2.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.2.0...openjd-snapshots-v0.2.1) - 2026-09-28

### Miscellaneous

- Update Cargo.lock dependencies


## [0.2.0](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.1.10...openjd-snapshots-v0.2.0) - 2026-09-18

### Miscellaneous

- [**breaking**] Raise MSRV to 1.96.0; dep sweep (ruff 0.16, rusqlite 0.40) ([#403](https://github.com/OpenJobDescription/openjd-rs/pull/403))


## [0.1.10](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.1.9...openjd-snapshots-v0.1.10) - 2026-09-15

### Miscellaneous

- Update Cargo.lock dependencies


## [0.1.9](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.1.8...openjd-snapshots-v0.1.9) - 2026-09-09

### Miscellaneous

- Update Cargo.lock dependencies


## [0.1.8](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.1.7...openjd-snapshots-v0.1.8) - 2026-08-25

### Miscellaneous

- Update Cargo.lock dependencies


## [0.1.7](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.1.6...openjd-snapshots-v0.1.7) - 2026-08-21

### Miscellaneous

- Update Cargo.lock dependencies


## [0.1.6](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.1.5...openjd-snapshots-v0.1.6) - 2026-08-13

### Miscellaneous

- Update Cargo.lock dependencies


## [0.1.5](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.1.4...openjd-snapshots-v0.1.5) - 2026-07-22

### Miscellaneous

- Update Cargo.lock dependencies


## [0.1.4](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.1.3...openjd-snapshots-v0.1.4) - 2026-07-15

### Bug fixes

- Sort all_paths output so SymbolTable serialization is canonical


## [0.1.3](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.1.2...openjd-snapshots-v0.1.3) - 2026-06-29

### Features

- Add opt-in parallel UploadPartCopy to S3DataCache copy from ([#225](https://github.com/OpenJobDescription/openjd-rs/pull/225))


## [0.1.2](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.1.1...openjd-snapshots-v0.1.2) - 2026-05-28

### Miscellaneous

- Update Cargo.lock dependencies


## [0.1.1](https://github.com/OpenJobDescription/openjd-rs/compare/openjd-snapshots-v0.1.0...openjd-snapshots-v0.1.1) - 2026-05-20

### Miscellaneous

- Update Cargo.lock dependencies

