// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Expansion order goldens: every case's task parameter sets, in order, as the
//! Python reference `openjd-model` gives them, against this crate's sequential
//! iteration and random access.
//!
//! The fixtures come from `scripts/expansion_goldens/generate.py` and need no
//! Python here. A case whose range expressions the reference expands in a
//! different order from the spec (Template Schemas 3.4.1.1.1, increasing
//! order) carries a `spec` answer too, and this crate must give the `spec`
//! one. The reference's order is reported as openjd-model-for-python#391:
//! <https://github.com/OpenJobDescription/openjd-model-for-python/issues/391>.
//! `known_differences.json` lists the cases where this crate differs from
//! the reference for another reason, with that reason; the test fails on a
//! difference it does not list, and on a listed case that no longer differs.

use std::collections::BTreeMap;
use std::path::PathBuf;

use openjd_expr::RangeExpr;
use openjd_model::job::StepParameterSpace;
use openjd_model::step_param_space::StepParameterSpaceIterator;
use openjd_model::types::{TaskParameterSet, TaskParameterType};
use openjd_model::{
    create_job, decode_job_template, preprocess_job_parameters, CallerLimits,
    JobParameterInputValues,
};
use serde_json::{json, Value};

const EXTENSIONS: &[&str] = &[
    "TASK_CHUNKING",
    "REDACTED_ENV_VARS",
    "FEATURE_BUNDLE_1",
    "EXPR",
    "WRAP_ACTIONS",
];

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/expansion")
}

fn read_cases(file: &str) -> Vec<Value> {
    let text = std::fs::read_to_string(fixture_dir().join(file)).unwrap();
    text.lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|v| v.get("header").is_none())
        .collect()
}

fn space_of(template: &Value) -> Result<Option<StepParameterSpace>, String> {
    let jt = decode_job_template(template.clone(), Some(EXTENSIONS), &CallerLimits::default())
        .map_err(|e| format!("decode: {e}"))?;
    let processed = preprocess_job_parameters(
        &jt,
        &JobParameterInputValues::new(),
        &[],
        &openjd_model::PathParameterOptions {
            job_template_dir: "/tmp",
            current_working_dir: "/tmp",
            allow_template_dir_walk_up: true,
            path_format: openjd_expr::path_mapping::PathFormat::Posix,
            allow_uri_path_values: true,
        },
    )
    .map_err(|e| format!("parameters: {e}"))?;
    let job = create_job(&jt, &[], &processed, &jt.default_validation_context())
        .map_err(|e| format!("create_job: {e}"))?;
    Ok(job.steps[0].parameter_space.clone())
}

fn type_name(t: &TaskParameterType) -> &'static str {
    match t {
        TaskParameterType::Int => "INT",
        TaskParameterType::Float => "FLOAT",
        TaskParameterType::String => "STRING",
        TaskParameterType::Path => "PATH",
        TaskParameterType::ChunkInt => "CHUNK[INT]",
        other => panic!("no fixture name for {other:?}"),
    }
}

/// A task parameter set in the fixture's form: `names` ([name, type] in name
/// order) and the value texts in the same order.
fn render(set: &TaskParameterSet) -> (Value, Value) {
    let mut keys: Vec<&String> = set.keys().collect();
    keys.sort();
    let names = keys
        .iter()
        .map(|k| json!([k, type_name(&set[*k].param_type)]))
        .collect();
    let values = keys
        .iter()
        .map(|k| json!(set[*k].value.to_display_string()))
        .collect();
    (Value::Array(names), Value::Array(values))
}

/// Whether `got` (this crate's values) equals `want` (the reference's). A
/// `CHUNK[INT]` value whose text differs counts as equal when both texts hold
/// the same values in the same order and this crate's text is the canonical
/// form (Template Schemas 3.4.1.1.1): the reference writes some NONCONTIGUOUS
/// chunks in another spelling. Such cases are counted in `spellings`.
fn same_values(
    names: &Value,
    got: &Value,
    want: &Value,
    spellings: &std::cell::Cell<usize>,
) -> bool {
    let (Some(names), Some(got), Some(want)) = (names.as_array(), got.as_array(), want.as_array())
    else {
        return false;
    };
    if got.len() != want.len() {
        return false;
    }
    let mut respelled = false;
    for ((name, g), w) in names.iter().zip(got).zip(want) {
        if g == w {
            continue;
        }
        let chunk = name[1] == "CHUNK[INT]";
        let parse = |v: &Value| v.as_str().and_then(|t| t.parse::<RangeExpr>().ok());
        match (chunk, parse(g), parse(w)) {
            (true, Some(g_expr), Some(w_expr))
                if g_expr.to_vec() == w_expr.to_vec()
                    && g.as_str() == Some(&w_expr.to_string()) =>
            {
                respelled = true;
            }
            _ => return false,
        }
    }
    if respelled {
        spellings.set(spellings.get() + 1);
    }
    true
}

/// The first difference between this crate and `want` for one iteration mode.
fn compare(
    space: Option<&StepParameterSpace>,
    over: Option<u64>,
    want: &Value,
    spellings: &std::cell::Cell<usize>,
) -> Option<String> {
    let seq = want["seq"].as_array().unwrap();
    let Some(space) = space else {
        // No parameter space: one task with no parameters.
        return (seq.len() != 1 || seq[0] != json!([])).then(|| "no parameter space".to_string());
    };
    let names = want.get("names").cloned().unwrap_or(json!([]));
    let differs = |label: String, got: Option<TaskParameterSet>, w: &Value| -> Option<String> {
        match got.map(|s| render(&s)) {
            Some((n, v)) if n == names && same_values(&n, &v, w, spellings) => None,
            other => Some(format!("{label}: {other:?} != {names} {w}")),
        }
    };
    let it = match StepParameterSpaceIterator::new_with_chunk_override(space, over) {
        Ok(it) => it,
        Err(e) => return Some(format!("iterator: {e}")),
    };
    match want["len"].as_u64() {
        None => {
            if !it.chunks_adaptive() {
                return Some("the reference is adaptive, this crate is not".into());
            }
        }
        Some(n) => {
            if it.len() != n {
                return Some(format!("len {} != {n}", it.len()));
            }
            for (i, w) in seq.iter().enumerate() {
                if let Some(d) = differs(format!("get({i})"), it.get(i as u64), w) {
                    return Some(d);
                }
            }
            for (i, w) in want
                .get("at")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                let i: u64 = i.parse().unwrap();
                if let Some(d) = differs(format!("get({i})"), it.get(i), w) {
                    return Some(d);
                }
            }
            if it.get(n).is_some() {
                return Some(format!("get({n}) past the end is Some"));
            }
        }
    }
    let complete = want["seq_complete"].as_bool().unwrap();
    let got: Vec<TaskParameterSet> = it.take(seq.len() + usize::from(complete)).collect();
    if complete && got.len() != seq.len() {
        return Some(format!(
            "iteration has {} items, want {}",
            got.len(),
            seq.len()
        ));
    }
    if got.len() < seq.len() {
        return Some(format!("iteration ended after {} items", got.len()));
    }
    for (i, (g, w)) in got.into_iter().zip(seq).enumerate() {
        if let Some(d) = differs(format!("next() #{i}"), Some(g), w) {
            return Some(d);
        }
    }
    None
}

struct Outcome {
    differences: BTreeMap<String, String>,
    cases: usize,
    spec_cases: usize,
    /// Task parameter sets equal but for a CHUNK[INT] spelling (see `same_values`).
    spellings: usize,
}

fn run(file: &str) -> Outcome {
    let mut out = Outcome {
        differences: BTreeMap::new(),
        cases: 0,
        spec_cases: 0,
        spellings: 0,
    };
    let spellings = std::cell::Cell::new(0);
    for case in read_cases(file) {
        let id = case["id"].as_str().unwrap().to_string();
        out.cases += 1;
        // The spec order wins where the reference differs from it.
        let want = match case.get("spec") {
            Some(spec) => {
                out.spec_cases += 1;
                spec
            }
            None => &case["python"],
        };
        let template = match case.get("space") {
            // A generated case stores only its space: the generator's minimal template.
            Some(space) => json!({
                "specificationVersion": "jobtemplate-2023-09",
                "name": "T",
                "extensions": ["TASK_CHUNKING"],
                "steps": [{"name": "S", "parameterSpace": space,
                           "script": {"actions": {"onRun": {"command": "x"}}}}],
            }),
            None => case["template"].clone(),
        };
        let diff = match space_of(&template) {
            Err(e) => Some(e),
            Ok(space) => ["default", "one"]
                .iter()
                .zip([None, Some(1)])
                .find_map(|(mode, over)| {
                    let w = want.get(*mode).unwrap_or(&want["default"]);
                    compare(space.as_ref(), over, w, &spellings).map(|d| format!("{mode}: {d}"))
                }),
        };
        if let Some(d) = diff {
            out.differences.insert(id, d);
        }
    }
    out.spellings = spellings.get();
    out
}

fn known() -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(fixture_dir().join("known_differences.json")).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    v["cases"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, r)| (k.clone(), r.as_str().unwrap().to_string()))
        .collect()
}

fn check(file: &str, min_cases: usize, min_spec: usize) {
    let out = run(file);
    let known = known();
    let unexpected: Vec<_> = out
        .differences
        .iter()
        .filter(|(id, _)| !known.contains_key(*id))
        .collect();
    let stale: Vec<_> = known
        .keys()
        .filter(|id| in_file(file, id) && !out.differences.contains_key(*id))
        .collect();
    assert!(
        unexpected.is_empty() && stale.is_empty(),
        "{file}: {} unexpected differences {unexpected:#?}\nstale known differences {stale:#?}",
        unexpected.len()
    );
    assert!(out.cases >= min_cases, "{file}: {} cases", out.cases);
    assert!(
        out.spec_cases >= min_spec,
        "{file}: {} spec-order cases",
        out.spec_cases
    );
    eprintln!(
        "{file}: {} cases, {} in spec order where the reference differs, {} task sets equal but \
         for the canonical spelling of a CHUNK[INT] value, {} known differences",
        out.cases,
        out.spec_cases,
        out.spellings,
        out.differences.len()
    );
}

/// Generated case ids start with `gen-`; corpus ids are file paths.
fn in_file(file: &str, id: &str) -> bool {
    (file == "generated.jsonl") == id.starts_with("gen-")
}

#[test]
fn corpus_expands_in_the_reference_order() {
    check("corpus.jsonl", 150, 3);
}

#[test]
fn generated_spaces_expand_in_the_reference_order() {
    check("generated.jsonl", 3000, 100);
}
