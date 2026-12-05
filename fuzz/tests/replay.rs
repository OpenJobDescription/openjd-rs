// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Replay every committed input through its target on stable Rust, and
//! check that the harness is wired consistently.
//!
//! `cargo test --manifest-path fuzz/Cargo.toml --no-default-features`
//!
//! - `corpus/<target>/` — the committed seed corpus (minimized).
//! - `regressions/<target>/` — inputs that once found a bug. Each must keep
//!   passing; a fix lands together with its reproducer here.

use openjd_fuzz::targets::TARGETS;
use std::collections::BTreeSet;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

fn names(it: impl IntoIterator<Item = String>) -> BTreeSet<String> {
    it.into_iter().collect()
}

/// cargo-fuzz builds with the release profile, which this test (dev
/// profile) doesn't use, so check that profile's settings directly: the
/// release profile turns both on, and no profile section (per-package
/// overrides included) turns either off.
#[test]
fn release_profile_keeps_overflow_checks() {
    let manifest =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
    let mut section = String::new();
    let mut release_on = BTreeSet::new();
    for line in manifest.lines() {
        let line: String = line
            .split('#')
            .next()
            .unwrap()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if line.starts_with('[') {
            section = line;
            continue;
        }
        for key in ["overflow-checks", "debug-assertions"] {
            if line == format!("{key}=true") && section == "[profile.release]" {
                release_on.insert(key);
            }
            assert!(
                !(section.starts_with("[profile.")
                    && line.starts_with(&format!("{key}="))
                    && line != format!("{key}=true")),
                "fuzz/Cargo.toml {section} sets `{line}`: fuzz builds would silently disarm \
                 the overflow oracles"
            );
        }
    }
    for key in ["overflow-checks", "debug-assertions"] {
        assert!(
            release_on.contains(key),
            "fuzz/Cargo.toml [profile.release] must set `{key} = true`"
        );
    }
}

#[test]
fn overflow_checks_are_enabled() {
    let r = catch_unwind(|| std::hint::black_box(i64::MAX) + std::hint::black_box(1));
    assert!(
        r.is_err(),
        "overflow checks are off: every arithmetic-overflow oracle is disarmed"
    );
}

#[test]
fn registry_matches_bins_files_and_corpus() {
    let registry = names(TARGETS.iter().map(|(n, _)| n.to_string()));
    assert_eq!(registry.len(), TARGETS.len(), "duplicate target names");

    let manifest = std::fs::read_to_string(root().join("Cargo.toml")).unwrap();
    let bins = names(
        manifest
            .lines()
            .filter_map(|l| l.strip_prefix("name = \""))
            .filter_map(|l| l.strip_suffix('"'))
            .filter(|n| *n != "openjd-fuzz")
            .map(str::to_string),
    );
    assert_eq!(
        registry, bins,
        "targets::TARGETS vs [[bin]] entries in Cargo.toml"
    );

    let shims = names(
        files_in(&root().join("fuzz_targets"))
            .iter()
            .filter_map(|p| p.file_stem()?.to_str().map(str::to_string)),
    );
    assert_eq!(registry, shims, "targets::TARGETS vs fuzz_targets/*.rs");

    for (name, _) in TARGETS {
        let shim = std::fs::read_to_string(root().join(format!("fuzz_targets/{name}.rs"))).unwrap();
        assert!(
            shim.contains("openjd_fuzz::targets::"),
            "fuzz_targets/{name}.rs does not call an openjd_fuzz::targets function"
        );
    }

    for (name, _) in TARGETS {
        let dir = root().join("corpus").join(name);
        assert!(
            !files_in(&dir).is_empty(),
            "corpus/{name}/ is missing or empty; run `scripts/fuzz.sh corpus`"
        );
    }
}

/// `(name, version)` of every package in a `Cargo.lock`.
fn locked_packages(path: &Path) -> BTreeSet<(String, String)> {
    let text = std::fs::read_to_string(path).unwrap();
    let mut out = BTreeSet::new();
    let mut name = None;
    for line in text.lines() {
        if let Some(n) = line.strip_prefix("name = \"") {
            name = Some(n.trim_end_matches('"').to_string());
        } else if let Some(v) = line.strip_prefix("version = \"") {
            if let Some(n) = name.take() {
                out.insert((n, v.trim_end_matches('"').to_string()));
            }
        }
    }
    out
}

/// The fuzz workspace has its own lock. Every package it shares with the
/// workspace must be locked at a version the workspace also uses, so the
/// harness tests the dependency versions the crates ship with. Fix a
/// failure with `scripts/fuzz.sh sync-lock`.
#[test]
fn fuzz_lock_matches_workspace_lock() {
    let ws = locked_packages(&root().join("../Cargo.lock"));
    let ws_names = names(ws.iter().map(|(n, _)| n.clone()));
    let drift: Vec<_> = locked_packages(&root().join("Cargo.lock"))
        .into_iter()
        .filter(|(n, _)| ws_names.contains(n))
        .filter(|p| !ws.contains(p))
        .collect();
    assert!(
        drift.is_empty(),
        "fuzz/Cargo.lock pins versions the workspace lock doesn't \
         (run scripts/fuzz.sh sync-lock): {drift:?}"
    );
}

/// Every target is fuzzed in CI: the `fuzz` job runs `scripts/fuzz.sh run`
/// with a target list that only a manual run's `targets` input can fill, and
/// an empty list fuzzes every target `cargo fuzz list` knows
/// (`registry_matches_bins_files_and_corpus` keeps those equal to
/// `targets::TARGETS`).
#[test]
fn ci_fuzzes_every_target() {
    let wf = std::fs::read_to_string(root().join("../.github/workflows/fuzz.yml")).unwrap();
    let doc: serde_json::Value = serde_saphyr::from_str(&wf).unwrap();
    let steps = doc["jobs"]["fuzz"]["steps"]
        .as_array()
        .expect("fuzz.yml: jobs.fuzz.steps");
    let fuzz = steps
        .iter()
        .find(|s| s["name"] == "Fuzz")
        .expect("fuzz.yml: the fuzz job's `Fuzz` step");
    assert_eq!(
        fuzz["run"]
            .as_str()
            .and_then(|r| r.lines().map(str::trim).next_back()),
        Some("scripts/fuzz.sh run $FUZZ_TARGETS"),
        "fuzz.yml's Fuzz step"
    );
    assert_eq!(
        fuzz["env"]["FUZZ_TARGETS"].as_str(),
        Some("${{ inputs.targets }}"),
        "fuzz.yml's Fuzz step: FUZZ_TARGETS must be empty except on a manual run"
    );
    assert!(
        doc["jobs"]["fuzz"]["strategy"].is_null(),
        "fuzz.yml's fuzz job is one job over every target, not a matrix"
    );
}

thread_local! {
    static LAST_PANIC: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    static IN_REPLAY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Install (once, process-wide) a panic hook that records a replayed
/// input's panic instead of printing it, so a failing replay reports one
/// line per input. Panics outside a replay go to the default hook.
fn install_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !IN_REPLAY.with(|r| r.get()) {
                return default(info);
            }
            let msg = info
                .payload()
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| info.payload().downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            let at = info.location().map(|l| l.to_string()).unwrap_or_default();
            LAST_PANIC.with(|p| *p.borrow_mut() = format!("{msg} (at {at})"));
        }));
    });
}

fn replay(sub: &str) {
    // `OPENJD_FUZZ_REPLAY_DIR` replays another corpus tree (for example a
    // fuzzing run's grown corpus) instead of the committed one, and
    // `OPENJD_FUZZ_TARGET` restricts the replay to one target.
    let base = match std::env::var_os("OPENJD_FUZZ_REPLAY_DIR") {
        Some(d) if sub == "corpus" => PathBuf::from(d),
        _ => root().join(sub),
    };
    let only = std::env::var("OPENJD_FUZZ_TARGET").ok();
    install_hook();
    let mut failures = Vec::new();
    let mut count = 0;
    for (name, target) in TARGETS {
        if only.as_deref().is_some_and(|o| o != *name) {
            continue;
        }
        for file in files_in(&base.join(name)) {
            let data = std::fs::read(&file).unwrap();
            count += 1;
            IN_REPLAY.with(|r| r.set(true));
            let result = catch_unwind(AssertUnwindSafe(|| target(&data)));
            IN_REPLAY.with(|r| r.set(false));
            if result.is_err() {
                let msg = LAST_PANIC.with(|p| p.borrow().clone());
                failures.push(format!("{}: {msg}", file.display()));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {count} {sub} inputs failed:\n{}",
        failures.len(),
        failures
            .iter()
            .take(60)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn replay_corpus() {
    replay("corpus");
}

#[test]
fn replay_regressions() {
    replay("regressions");
}

/// Every `regressions/<target>/known-<id>[--note]` file still reproduces
/// known issue `<id>`, and every known issue has such a reproducer. A fixed
/// bug therefore fails here until its gate becomes an `oracle!`.
#[test]
fn known_issue_reproducers_reproduce() {
    use openjd_fuzz::known::{take_recorded, KNOWN_ISSUES};
    install_hook();
    let mut problems = Vec::new();
    let mut reproduced = BTreeSet::new();
    for (name, target) in TARGETS {
        for file in files_in(&root().join("regressions").join(name)) {
            let stem = file.file_name().unwrap().to_string_lossy().to_string();
            let Some(rest) = stem.strip_prefix("known-") else {
                continue;
            };
            let id = rest.split("--").next().unwrap().to_string();
            // A `--posix-host` / `--windows-host` note marks a reproducer
            // that depends on the host's path format (static validation
            // runs in it); elsewhere it is not run, but still counts.
            let host = openjd_expr::PathFormat::host();
            let other_host = (stem.contains("--posix-host")
                && host != openjd_expr::PathFormat::Posix)
                || (stem.contains("--windows-host") && host != openjd_expr::PathFormat::Windows);
            if other_host {
                reproduced.insert(id);
                continue;
            }
            let data = std::fs::read(&file).unwrap();
            take_recorded();
            IN_REPLAY.with(|r| r.set(true));
            let _ = catch_unwind(AssertUnwindSafe(|| target(&data)));
            IN_REPLAY.with(|r| r.set(false));
            let hit = take_recorded();
            if hit.contains(&id) {
                reproduced.insert(id);
            } else {
                problems.push(format!("{name}/{stem}: records {hit:?}, not {id:?}"));
            }
        }
    }
    for (id, _) in KNOWN_ISSUES {
        if !reproduced.contains(*id) {
            problems.push(format!(
                "known issue {id:?} has no reproducing regressions/*/known-{id}[--note] file"
            ));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn expression_dictionary_covers_the_library() {
    let dict = std::fs::read_to_string(root().join("dicts/expr.dict")).unwrap();
    let missing: Vec<String> = openjd_fuzz::gen::expr::library_tokens()
        .into_iter()
        .filter(|t| !dict.contains(&format!("\"{t}\"")))
        .collect();
    assert!(
        missing.is_empty(),
        "dicts/expr.dict is missing library names {missing:?}; run `scripts/fuzz.sh dict`"
    );
}

/// Text in string literals is not code: it must not switch on a known-issue
/// gate and mask a real static/run-time disagreement.
#[test]
fn unbound_return_text_ignores_string_literals() {
    use openjd_fuzz::targets::expr::unbound_return_in_text as unbound;
    assert!(unbound("max(y) + 1"));
    assert!(unbound("1 + sum (L)"));
    assert!(unbound("L + range_expr('1-3')"));
    assert!(!unbound("upper(Param.S + ' sum(1) ')"));
    assert!(!unbound("my_max(x) + 1"));
}

/// Run `check_expression` on `src` with the static pass reading `statics`
/// and the run reading `values`, and return the oracle violation it
/// reports, if any. Statics that differ from the values (an `Unresolved` of
/// another type, or another value) simulate a library bug. `generated` is
/// as for `check_expression`.
fn simulated_violation(
    src: &str,
    statics: &[(&str, openjd_expr::ExprValue)],
    values: &[(&str, openjd_expr::ExprValue)],
    generated: Option<bool>,
) -> Option<String> {
    use openjd_expr::{ParsedExpression, SymbolTable};
    use openjd_fuzz::gen::expr::Symbol;
    use openjd_fuzz::targets::expr::{check_expression, Env};
    install_hook();
    let mut unresolved = SymbolTable::new();
    let mut symbols = Vec::new();
    for (name, v) in statics {
        unresolved.set(name, v.clone()).unwrap();
        let ty = match v {
            openjd_expr::ExprValue::Unresolved(t) => t.clone(),
            other => other.expr_type(),
        };
        symbols.push(Symbol {
            name: name.to_string(),
            ty,
        });
    }
    let mut concrete = SymbolTable::new();
    for (name, v) in values {
        concrete.set(name, v.clone()).unwrap();
    }
    let env = Env {
        symbols,
        concrete,
        unresolved,
        rules: Vec::new(),
    };
    let parsed = ParsedExpression::new(src).unwrap();
    IN_REPLAY.with(|r| r.set(true));
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        check_expression(
            &parsed,
            &env,
            &mut arbitrary::Unstructured::new(&[0; 16]),
            generated,
        )
    }));
    IN_REPLAY.with(|r| r.set(false));
    outcome
        .is_err()
        .then(|| LAST_PANIC.with(|p| p.borrow().clone()))
}

/// `Unresolved(ty)`, the static pass's placeholder for a value of type `ty`.
fn un(ty: openjd_expr::ExprType) -> openjd_expr::ExprValue {
    openjd_expr::ExprValue::unresolved(ty)
}

/// Each hard oracle of `check_expression` fires on the disagreement it
/// guards against, and the allowed direction passes.
#[test]
fn expression_oracles_fire() {
    use openjd_expr::{ExprType, ExprValue};
    let s = ExprType::STRING;
    let int = |i| ExprValue::Int(i);
    // A run-time value outside its static type.
    let v = simulated_violation(
        "Param.X",
        &[("Param.X", un(s.clone()))],
        &[("Param.X", int(1))],
        None,
    );
    assert!(
        v.as_deref()
            .is_some_and(|m| m.contains("static type string")),
        "{v:?}"
    );
    // Rejected statically, but the (well-typed) expression runs.
    let v = simulated_violation(
        "Param.X + 1",
        &[("Param.X", un(s.clone()))],
        &[("Param.X", int(1))],
        Some(false),
    );
    assert!(
        v.as_deref()
            .is_some_and(|m| m.contains("static checking rejects it")),
        "{v:?}"
    );
    // The same in a conditional, where the static error is compound.
    let v = simulated_violation(
        "(Param.X + 1) if Param.B else (Param.X + 2)",
        &[("Param.X", un(s.clone())), ("Param.B", un(ExprType::BOOL))],
        &[("Param.X", int(1)), ("Param.B", ExprValue::Bool(true))],
        Some(false),
    );
    assert!(
        v.as_deref()
            .is_some_and(|m| m.contains("static checking rejects it")),
        "{v:?}"
    );
    // Accepted statically, then a failure no value can cause.
    let v = simulated_violation("Param.Y", &[("Param.Y", un(s.clone()))], &[], None);
    assert!(
        v.as_deref()
            .is_some_and(|m| m.contains("accepted statically")),
        "{v:?}"
    );
    // Rejected statically for a reason some value causes, though the text
    // runs: a violation for text too.
    let v = simulated_violation(
        "Param.X + 1",
        &[("Param.X", un(s.clone()))],
        &[("Param.X", int(1))],
        None,
    );
    assert!(
        v.as_deref()
            .is_some_and(|m| m.contains("static checking rejects it")),
        "{v:?}"
    );
    // A name error in a branch no run takes is rejected on purpose.
    let v = simulated_violation(
        "1 if Param.B else nosuch(1)",
        &[("Param.B", un(ExprType::BOOL))],
        &[("Param.B", ExprValue::Bool(true))],
        None,
    );
    assert!(v.is_none(), "{v:?}");
    // A budget error the static pass alone hits (a longer static value
    // simulates an over-charge): a violation without a speculative
    // construct, the known issue with one.
    let long = ExprValue::String("x".repeat(100));
    let short = ExprValue::String("x".into());
    let budget = |src: &str| {
        simulated_violation(
            src,
            &[("Param.X", long.clone())],
            &[("Param.X", short.clone())],
            Some(false),
        )
    };
    let v = budget("len(Param.X * 100000) > 0");
    assert!(
        v.as_deref()
            .is_some_and(|m| m.contains("static checking rejects it")),
        "{v:?}"
    );
    assert!(budget("len(Param.X * 100000) > 0 or False").is_none());
    // A list value outside its list type is excused only for a generated
    // expression through an unbound-return signature.
    let ls = ExprType::list(ExprType::STRING).unwrap();
    let li = ExprValue::ListInt(vec![1]);
    let v = simulated_violation(
        "Param.L",
        &[("Param.L", un(ls.clone()))],
        &[("Param.L", li.clone())],
        None,
    );
    assert!(
        v.as_deref()
            .is_some_and(|m| m.contains("static type list[string]")),
        "{v:?}"
    );
    let v = simulated_violation(
        "Param.L",
        &[("Param.L", un(ls))],
        &[("Param.L", li)],
        Some(true),
    );
    assert!(v.is_none(), "{v:?}");
    // A value folded around a host-context function is not strict.
    let v = simulated_violation(
        "(path('/a').relative_to(apply_path_mapping('/b')) == path('x')) and False",
        &[],
        &[],
        None,
    );
    assert!(v.is_none(), "{v:?}");
    // Each known-issue gate leaves a nearby shape to the oracle.
    let lf = ExprType::list(ExprType::FLOAT).unwrap();
    let llf = ExprType::list(lf.clone()).unwrap();
    // A flatten that reads no empty list.
    let v = simulated_violation(
        "flatten(Param.LL).sum()",
        &[("Param.LL", un(llf))],
        &[(
            "Param.LL",
            ExprValue::ListList(
                vec![ExprValue::ListInt(vec![1, 2])],
                ExprType::list(ExprType::INT).unwrap(),
                1,
            ),
        )],
        Some(false),
    );
    assert!(
        v.as_deref()
            .is_some_and(|m| m.contains("static type float")),
        "{v:?}"
    );
    // A negative-step slice with no range anywhere.
    let li = ExprType::list(ExprType::INT).unwrap();
    let v = simulated_violation(
        "Param.L[::Param.N][0] + Param.Y",
        &[
            ("Param.L", un(li)),
            ("Param.N", un(ExprType::INT)),
            ("Param.Y", un(s.clone())),
        ],
        &[
            ("Param.L", ExprValue::ListInt(vec![1, 2])),
            ("Param.N", int(-1)),
            ("Param.Y", int(1)),
        ],
        Some(false),
    );
    assert!(
        v.as_deref()
            .is_some_and(|m| m.contains("static checking rejects it")),
        "{v:?}"
    );
    // Text that merely calls `sum` next to a `+` is not an unbound-return
    // signature.
    let v = simulated_violation(
        "Param.X + sum([1])",
        &[("Param.X", un(s.clone()))],
        &[("Param.X", int(1))],
        None,
    );
    assert!(
        v.as_deref()
            .is_some_and(|m| m.contains("static checking rejects it")),
        "{v:?}"
    );
    // A chained comparison is speculative.
    assert!(budget("1 < 2 < len(Param.X * 100000)").is_none());
    // A gate reads only the values the expression reads: an unread range
    // or empty list excuses nothing.
    let v = simulated_violation(
        "Param.L[::-1]",
        &[
            ("Param.L", un(ExprType::list(s.clone()).unwrap())),
            ("Param.R", un(ExprType::RANGE_EXPR)),
        ],
        &[
            ("Param.L", ExprValue::ListInt(vec![1, 2])),
            (
                "Param.R",
                ExprValue::RangeExpr(
                    <openjd_expr::RangeExpr as std::str::FromStr>::from_str("1-3").unwrap(),
                ),
            ),
        ],
        Some(false),
    );
    assert!(
        v.as_deref()
            .is_some_and(|m| m.contains("static type list[string]")),
        "{v:?}"
    );
    // The range-slice gate needs a `list[int]` in the value.
    let v = simulated_violation(
        "Param.X if len(Param.R[::-1]) > 0 else Param.X",
        &[
            ("Param.X", un(ExprType::INT)),
            ("Param.R", un(ExprType::RANGE_EXPR)),
        ],
        &[
            ("Param.X", ExprValue::String("a".into())),
            (
                "Param.R",
                ExprValue::RangeExpr(
                    <openjd_expr::RangeExpr as std::str::FromStr>::from_str("1-3").unwrap(),
                ),
            ),
        ],
        Some(false),
    );
    assert!(
        v.as_deref().is_some_and(|m| m.contains("static type int")),
        "{v:?}"
    );
    // The flatten gate's `0` is an empty sum only where a float is expected.
    let v = simulated_violation(
        "Param.X if len(flatten([[1]])) > 0 else Param.X",
        &[("Param.X", un(s.clone()))],
        &[("Param.X", int(0))],
        Some(false),
    );
    assert!(
        v.as_deref()
            .is_some_and(|m| m.contains("static type string")),
        "{v:?}"
    );
    // Accepted statically, then a value-dependent failure: allowed.
    let v = simulated_violation(
        "upper(Param.X)",
        &[("Param.X", un(s.clone()))],
        &[("Param.X", int(1))],
        None,
    );
    assert!(v.is_none(), "{v:?}");
}

/// After static acceptance, a run-time failure is a violation exactly when
/// the static pass folded a value, or no value could cause it.
#[test]
fn accepted_then_fails_rule() {
    use openjd_expr::{ExprProfile, ExprValue, FunctionLibrary, ParsedExpression, SymbolTable};
    use openjd_fuzz::targets::expr::check_accepted_then_fails;
    install_hook();
    let lib = FunctionLibrary::for_profile(&ExprProfile::latest());
    let err = |src: &str| {
        ParsedExpression::new(src)
            .unwrap()
            .with_library(&lib)
            .evaluate(&[&SymbolTable::new()])
            .expect_err(src)
    };
    let fires = |e: &openjd_expr::ExpressionError, folded: Option<&ExprValue>| {
        IN_REPLAY.with(|r| r.set(true));
        let r = catch_unwind(AssertUnwindSafe(|| {
            check_accepted_then_fails(e, folded, || "msg".to_string())
        }));
        IN_REPLAY.with(|r| r.set(false));
        r.is_err()
    };
    for value_independent in ["nosuch(1)", "Nope.X", "(1).nosuch"] {
        assert!(fires(&err(value_independent), None), "{value_independent}");
    }
    for allowed in ["upper(1)", "'a' - 1", "int('x')", "1 // 0"] {
        assert!(!fires(&err(allowed), None), "{allowed}");
        assert!(
            fires(&err(allowed), Some(&ExprValue::Int(1))),
            "{allowed} folded"
        );
    }
}

/// A fold counts against the run only from literals alone.
#[test]
fn strict_folds() {
    use openjd_fuzz::targets::expr::strict_fold;
    assert!(strict_fold("len('abc') > 2", false));
    assert!(!strict_fold("len('abc') > 2", true));
    assert!(!strict_fold(
        "apply_path_mapping('/a') == path('/b') and False",
        false
    ));
    assert!(!strict_fold(
        "path('/a').apply_path_mapping() and False",
        false
    ));
    // `path` and `with_number` on a literal string are unresolved
    // statically, so a fold around them doesn't count.
    assert!(!strict_fold(
        "([path('a')])[(-2)] == path('b') and False",
        false
    ));
    assert!(!strict_fold("'a'.with_number(1) == 'b' and False", false));
    assert!(strict_fold("filepath('a') and False", false));
}

/// Each function `strict_fold` treats as reading a literal path returns an
/// unresolved value in the validation library and a concrete one at run
/// time.
#[test]
fn literal_path_functions_are_unresolved_statically() {
    use openjd_expr::{ExprProfile, FunctionLibrary, ParsedExpression, SymbolTable};
    use openjd_fuzz::gen::expr::{literal_path_functions, validation_library};
    let runtime = FunctionLibrary::for_profile(&ExprProfile::latest());
    let validation = validation_library();
    for f in literal_path_functions() {
        let src = match *f {
            "path" => "path('a')",
            "with_number" => "with_number('a', 1)",
            other => panic!("no sample call for {other}"),
        };
        let parsed = ParsedExpression::new(src).unwrap();
        let st = parsed
            .with_library(&validation)
            .evaluate(&[&SymbolTable::new()])
            .unwrap();
        assert!(st.is_unresolved(), "{src} is {st:?} statically");
        let rt = parsed
            .with_library(&runtime)
            .evaluate(&[&SymbolTable::new()])
            .unwrap();
        assert!(!rt.is_unresolved(), "{src} is {rt:?} at run time");
    }
}

/// The model pipeline checks the expression error behind a create_job
/// format-string failure, and lets a value-dependent one through.
#[test]
fn model_static_errors() {
    use openjd_expr::{ExprProfile, FunctionLibrary, ParsedExpression, SymbolTable};
    use openjd_fuzz::targets::model::model_static_error;
    use openjd_model::ModelError;
    let lib = FunctionLibrary::for_profile(&ExprProfile::latest());
    let err = |src: &str| {
        ParsedExpression::new(src)
            .unwrap()
            .with_library(&lib)
            .evaluate(&[&SymbolTable::new()])
            .expect_err(src)
    };
    let fs = |src: &str| ModelError::FormatStringError {
        message: "m".into(),
        input: None,
        start: None,
        end: None,
        source: Some(err(src)),
    };
    assert!(model_static_error(&fs("Nope.X")).is_some());
    assert!(model_static_error(&ModelError::Expression(err("Nope.X"))).is_some());
    assert!(model_static_error(&fs("upper(1)")).is_none());
    assert!(model_static_error(&ModelError::Expression(err("upper(1)"))).is_none());
}

/// The embedded-files target's root is canonicalized, so a symbolic-link
/// `TMPDIR` resolves to its real, symbolic-link-free target. The session's
/// files directory anchor refuses a symbolic link in the final component, so
/// the raw link would make it reject every file name.
#[cfg(unix)]
#[test]
fn harness_root_from_temp_dir_resolves_a_symlinked_temp_dir() {
    use std::os::unix::fs::symlink;

    let base =
        std::env::temp_dir().join(format!("openjd-fuzz-harness-root-{}", std::process::id()));
    // A directory left by an earlier run with this process ID is the only
    // thing this can remove; when there is none, the error is `NotFound`,
    // and any other failure resurfaces in `create_dir_all` below.
    std::fs::remove_dir_all(&base).ok();
    let real = base.join("real");
    let link = base.join("link");
    std::fs::create_dir_all(&real).unwrap();
    symlink(&real, &link).unwrap();
    let expected = std::fs::canonicalize(&real).unwrap();

    let root = openjd_fuzz::targets::sessions::harness_root_from_temp_dir(&link);

    std::fs::remove_dir_all(&base).unwrap();
    assert_eq!(root, expected);
    assert_ne!(root, link);
}

/// When the temporary directory cannot be canonicalized, here because it
/// does not exist, the root is the raw path, unchanged.
#[test]
fn harness_root_from_temp_dir_returns_a_missing_temp_dir_unchanged() {
    let missing = std::env::temp_dir().join(format!(
        "openjd-fuzz-missing-temp-dir-{}",
        std::process::id()
    ));
    assert!(!missing.exists(), "{missing:?} exists");

    let root = openjd_fuzz::targets::sessions::harness_root_from_temp_dir(&missing);

    assert_eq!(root, missing);
}

/// The `sessions_embedded_files` target takes its root from
/// `harness_root_from_temp_dir(std::env::temp_dir())`, so its corpus
/// replays cleanly when `TMPDIR` is a symbolic link to a directory, a setup
/// the default CI runners do not have. The test re-executes this test
/// binary for itself with `TMPDIR` set to such a link and
/// `OPENJD_FUZZ_TARGET` set to the target, and the child replays the
/// target's corpus and regressions. The parent fails if the child fails or
/// runs no test.
#[cfg(unix)]
#[test]
fn sessions_embedded_files_replays_under_a_symlinked_temp_dir() {
    use std::os::unix::fs::symlink;

    const CHILD_MARKER: &str = "OPENJD_FUZZ_CHILD_REPLAYS_UNDER_A_SYMLINKED_TEMP_DIR";
    const TEST_NAME: &str = "sessions_embedded_files_replays_under_a_symlinked_temp_dir";
    const TARGET: &str = "sessions_embedded_files";

    if std::env::var_os(CHILD_MARKER).is_some() {
        // Child: the parent set `TMPDIR` to a symbolic link. The target
        // resolves it with `harness_root_from_temp_dir`; a target that used
        // the link itself would fail every input, because the files
        // directory anchor refuses a symbolic link.
        let temp_dir = std::env::temp_dir();
        assert!(
            std::fs::symlink_metadata(&temp_dir)
                .unwrap()
                .file_type()
                .is_symlink(),
            "{temp_dir:?} is not a symbolic link"
        );
        // A name that matches no target, or a target without inputs, would
        // replay nothing and pass.
        assert!(
            TARGETS.iter().any(|(name, _)| *name == TARGET),
            "no target is named {TARGET}"
        );
        assert!(
            !files_in(&root().join("corpus").join(TARGET)).is_empty(),
            "the {TARGET} corpus has no inputs"
        );
        replay("corpus");
        replay("regressions");
        return;
    }

    let base = std::env::temp_dir().join(format!(
        "openjd-fuzz-symlinked-temp-dir-{}",
        std::process::id()
    ));
    // As in `harness_root_from_temp_dir_resolves_a_symlinked_temp_dir`: only
    // an earlier run's directory can be removed here, and any other failure
    // resurfaces in `create_dir_all`.
    std::fs::remove_dir_all(&base).ok();
    let real = base.join("real");
    let link = base.join("link");
    std::fs::create_dir_all(&real).unwrap();
    symlink(&real, &link).unwrap();

    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST_NAME, "--nocapture", "--test-threads=1"])
        .env(CHILD_MARKER, "1")
        .env("TMPDIR", &link)
        .env("OPENJD_FUZZ_TARGET", TARGET)
        .env_remove("OPENJD_FUZZ_REPLAY_DIR")
        .output()
        .unwrap();

    std::fs::remove_dir_all(&base).unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the child replay failed: {}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status
    );
    assert!(
        stdout.contains("test result: ok. 1 passed;"),
        "the child ran no test:\n{stdout}"
    );
}
