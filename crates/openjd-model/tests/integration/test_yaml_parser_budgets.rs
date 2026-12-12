// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! The YAML parser budgets of `document_string_to_value` and
//! `document_string_to_object` (specs/model/parsing.md, "Pass 1: Raw
//! Parsing").
//!
//! An anchor can be aliased any number of times, which the first tests
//! show. The rest breach one of the parser's budgets with a document built
//! to exceed it, or show a document just within one, and pin the full error
//! message: nodes, events, scalar bytes, depth, aliases, anchors, merge
//! keys, and recorded anchor events and bytes. The replayed alias event
//! budget can't be reached before the node budget, which one test shows.

use openjd_model::template::parse::{
    document_string_to_object, document_string_to_value, DocumentType,
};
use openjd_model::{decode_environment_template, decode_job_template, CallerLimits};

/// Parse `doc` as a YAML mapping with `document_string_to_object` and render
/// any error, checking that `document_string_to_value` gives the same value,
/// or the same error without the mapping wording, so both entry points apply
/// the same budgets.
fn parse_yaml(doc: &str) -> Result<serde_json::Value, String> {
    let object = document_string_to_object(doc, DocumentType::Yaml, &CallerLimits::default())
        .map_err(|e| e.to_string());
    let value = document_string_to_value(doc, DocumentType::Yaml, &CallerLimits::default())
        .map_err(|e| e.to_string());
    let object_without_shape = object
        .clone()
        .map_err(|e| e.replacen(" consisting of key-value pairs", "", 1));
    assert_eq!(value, object_without_shape);
    object
}

/// A job template in the shape PyYAML `safe_dump` writes when every step
/// shares one `stepEnvironments` list (openjd-rs#451): the first step defines
/// anchor `id001`, and each of the next `aliases` steps refers to it.
fn job_template_sharing_step_environments(aliases: usize) -> String {
    let mut doc = String::from("name: J\nspecificationVersion: jobtemplate-2023-09\nsteps:\n");
    for i in 0..=aliases {
        doc.push_str(&format!(
            "- name: S{i}\n  script:\n    actions:\n      onRun:\n        command: 'true'\n"
        ));
        if i == 0 {
            doc.push_str(
                "  stepEnvironments: &id001\n  - name: E\n    script:\n      actions:\n        \
                 onEnter:\n          command: 'true'\n",
            );
        } else {
            doc.push_str("  stepEnvironments: *id001\n");
        }
    }
    doc
}

/// A mapping whose key `a` holds `anchored` under anchor `a`, and whose key
/// `b` is a block sequence of `aliases` references to it, one per line.
fn anchor_and_aliases(anchored: &str, aliases: usize) -> String {
    let mut doc = format!("a: &a {anchored}\nb:\n");
    for _ in 0..aliases {
        doc.push_str("- *a\n");
    }
    doc
}

/// Run `f` on a thread with a stack large enough for the parser and
/// `serde_json::Value` to recurse to the depth budget in a debug build.
fn with_large_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

// ══════════════════════════════════════════════════════════════
// Aliases per anchor
// ══════════════════════════════════════════════════════════════

/// One anchor aliased 99, 100, 199 and 1,000 times decodes, so a template that
/// a YAML writer produced for shared objects is accepted however many steps
/// share them. 100 aliases of one anchor is the smallest document the
/// alias/anchor ratio heuristic of the YAML parser rejects when it is on.
#[test]
fn one_anchor_aliased_by_many_steps_decodes() {
    for aliases in [99, 100, 199, 1000] {
        let doc = job_template_sharing_step_environments(aliases);
        let value = parse_yaml(&doc).unwrap_or_else(|e| panic!("{aliases} aliases: {e}"));
        let template = decode_job_template(value, None, &CallerLimits::default())
            .unwrap_or_else(|e| panic!("{aliases} aliases: {e}"));
        assert_eq!(template.steps.len(), aliases + 1);
        for step in &template.steps {
            let envs = step.step_environments.as_deref().unwrap();
            assert_eq!(envs.len(), 1, "{}", step.name);
            assert_eq!(envs[0].name.as_str(), "E", "{}", step.name);
        }
    }
}

/// An environment template takes aliases the same way: 150 variables share
/// one anchored value.
#[test]
fn one_anchor_aliased_by_many_environment_variables_decodes() {
    let mut doc = String::from(
        "specificationVersion: environment-2023-09\nenvironment:\n  name: E\n  variables:\n    \
         V0: &v shared\n",
    );
    for i in 1..=150 {
        doc.push_str(&format!("    V{i}: *v\n"));
    }
    let value = parse_yaml(&doc).unwrap();
    let template = decode_environment_template(value, None, &CallerLimits::default()).unwrap();
    let variables = template.environment.variables.as_ref().unwrap();
    assert_eq!(variables.len(), 151);
}

// ══════════════════════════════════════════════════════════════
// Absolute budgets on the expanded document
// ══════════════════════════════════════════════════════════════

/// A 100-element anchored list aliased 2,500 times expands to more than the
/// 250,000-node budget, and parsing stops at node 250,001.
#[test]
fn many_aliases_of_a_list_stop_at_the_node_budget() {
    let list = format!("[{}]", ["x"; 100].join(", "));
    let doc = anchor_and_aliases(&list, 2500);
    assert_eq!(parse_yaml(&doc).unwrap_err(), concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 2477 column 3: budget breached: Nodes { nodes: 250001 }\n",
            "    --> <input>:2477:3\n",
            "     |\n",
            "2475 | - *a\n",
            "2476 | - *a\n",
            "2477 | - *a\n",
            "     |   ^ the value is used here\n",
            "2478 | - *a\n",
            "2479 | - *a\n",
            "     |\n",
            "  | This value comes indirectly from the anchor at line 1 column 7:\n",
            "  |\n",
            "1 | a: &a [x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x…\n",
            "  |       ^ defined here\n",
            "2 | b:\n",
            "3 | - *a\n",
            "  |\n",
            "\n",
            "note: line 1 column 68: the error occurred here\n",
            " --> <input>:1:66\n",
            "  |\n",
            "1 | …&a [x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x, x,…\n",
            "  |                                                                  ^ the error occurred here\n",
            "2 | …\n",
            "3 | …a\n",
            "  |",
        ));
}

/// The classic "billion laughs" document, nine levels of ten aliases each,
/// stops at the node budget.
#[test]
fn nested_aliases_stop_at_the_node_budget() {
    let mut doc = String::from("l0: &l0 [x, x, x, x, x, x, x, x, x, x]\n");
    for level in 1..9 {
        let prev = format!("*l{}", level - 1);
        doc.push_str(&format!(
            "l{level}: &l{level} [{}]\n",
            [prev.as_str(); 10].join(", ")
        ));
    }
    assert_eq!(parse_yaml(&doc).unwrap_err(), concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 6 column 15: budget breached: Nodes { nodes: 250001 }\n",
            " --> <input>:6:15\n",
            "  |\n",
            "4 | l3: &l3 [*l2, *l2, *l2, *l2, *l2, *l2, *l2, *l2, *l2, *l2]\n",
            "5 | l4: &l4 [*l3, *l3, *l3, *l3, *l3, *l3, *l3, *l3, *l3, *l3]\n",
            "6 | l5: &l5 [*l4, *l4, *l4, *l4, *l4, *l4, *l4, *l4, *l4, *l4]\n",
            "  |               ^ the value is used here\n",
            "7 | l6: &l6 [*l5, *l5, *l5, *l5, *l5, *l5, *l5, *l5, *l5, *l5]\n",
            "8 | l7: &l7 [*l6, *l6, *l6, *l6, *l6, *l6, *l6, *l6, *l6, *l6]\n",
            "  |\n",
            "  | This value comes indirectly from the anchor at line 5 column 9:\n",
            "  |\n",
            "3 | l2: &l2 [*l1, *l1, *l1, *l1, *l1, *l1, *l1, *l1, *l1, *l1]\n",
            "4 | l3: &l3 [*l2, *l2, *l2, *l2, *l2, *l2, *l2, *l2, *l2, *l2]\n",
            "5 | l4: &l4 [*l3, *l3, *l3, *l3, *l3, *l3, *l3, *l3, *l3, *l3]\n",
            "  |         ^ defined here\n",
            "6 | l5: &l5 [*l4, *l4, *l4, *l4, *l4, *l4, *l4, *l4, *l4, *l4]\n",
            "7 | l6: &l6 [*l5, *l5, *l5, *l5, *l5, *l5, *l5, *l5, *l5, *l5]\n",
            "  |\n",
            "\n",
            "note: line 1 column 13: the error occurred here\n",
            " --> <input>:1:13\n",
            "  |\n",
            "1 | l0: &l0 [x, x, x, x, x, x, x, x, x, x]\n",
            "  |             ^ the error occurred here\n",
            "2 | l1: &l1 [*l0, *l0, *l0, *l0, *l0, *l0, *l0, *l0, *l0, *l0]\n",
            "3 | l2: &l2 [*l1, *l1, *l1, *l1, *l1, *l1, *l1, *l1, *l1, *l1]\n",
            "  |",
        ));
}

/// The node budget is reached before the replayed-alias-event budget
/// (1,000,000) on a document of replayed empty lists, which have the most
/// replayed events per node: each is one node and two replayed events. Every
/// replayed event is a node or the end of a replayed mapping or sequence,
/// so 250,001 nodes are at most about 500,002 replayed events on any
/// document, and no test can reach the replay budget itself.
#[test]
fn aliases_of_empty_lists_stop_at_the_node_budget() {
    let list = format!("[{}]", ["[]"; 1000].join(", "));
    let doc = anchor_and_aliases(&list, 300);
    assert_eq!(parse_yaml(&doc).unwrap_err(), concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 251 column 3: budget breached: Nodes { nodes: 250001 }\n",
            "   --> <input>:251:3\n",
            "    |\n",
            "249 | - *a\n",
            "250 | - *a\n",
            "251 | - *a\n",
            "    |   ^ the value is used here\n",
            "252 | - *a\n",
            "253 | - *a\n",
            "    |\n",
            "  | This value comes indirectly from the anchor at line 1 column 7:\n",
            "  |\n",
            "1 | a: &a [[], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], …\n",
            "  |       ^ defined here\n",
            "2 | b:\n",
            "3 | - *a\n",
            "  |\n",
            "\n",
            "note: line 1 column 2992: the error occurred here\n",
            " --> <input>:1:66\n",
            "  |\n",
            "1 | …[], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], [], […\n",
            "  |                                                                  ^ the error occurred here\n",
            "2 | …\n",
            "3 | …\n",
            "  |",
        ));
}

/// A 1 MiB anchored scalar aliased 70 times expands past the 64 MiB
/// scalar-bytes budget.
#[test]
fn aliases_of_a_large_scalar_stop_at_the_scalar_bytes_budget() {
    let doc = anchor_and_aliases(&"x".repeat(1024 * 1024), 70);
    assert_eq!(parse_yaml(&doc).unwrap_err(), concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 65 column 3: budget breached: ScalarBytes { total_scalar_bytes: 67108866 }\n",
            "  --> <input>:65:3\n",
            "   |\n",
            "63 | - *a\n",
            "64 | - *a\n",
            "65 | - *a\n",
            "   |   ^ the value is used here\n",
            "66 | - *a\n",
            "67 | - *a\n",
            "   |\n",
            "  | This value comes indirectly from the anchor at line 1 column 7:\n",
            "  |\n",
            "1 | a: &a xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx…\n",
            "  |       ^ defined here\n",
            "2 | b:\n",
            "3 | - *a\n",
            "  |\n",
            "",
        ));
}

/// An alias counts toward the depth budget at the depth it is used: a list
/// nested 100 deep, aliased inside a list nested 30 deep, is 131 levels with
/// the top-level mapping, more than `MAX_DOCUMENT_DEPTH` (128).
#[test]
fn an_alias_used_deep_in_the_document_counts_toward_the_depth_budget() {
    let result = with_large_stack(|| {
        let deep = format!("{}x{}", "[".repeat(100), "]".repeat(100));
        let doc = format!("a: &d {deep}\nb: {}*d{}\n", "[".repeat(30), "]".repeat(30));
        parse_yaml(&doc)
    });
    assert_eq!(result.unwrap_err(), concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 2 column 34: budget breached: Depth { depth: 129 }\n",
            " --> <input>:2:34\n",
            "  |\n",
            "1 | a: &d [[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[…\n",
            "2 | b: [[[[[[[[[[[[[[[[[[[[[[[[[[[[[[*d]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]\n",
            "  |                                  ^ the value is used here\n",
            "  | This value comes indirectly from the anchor at line 1 column 7:\n",
            "  |\n",
            "1 | a: &d [[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[…\n",
            "  |       ^ defined here\n",
            "2 | b: [[[[[[[[[[[[[[[[[[[[[[[[[[[[[[*d]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]\n",
            "3 |\n",
            "  |\n",
            "\n",
            "note: line 1 column 104: the error occurred here\n",
            " --> <input>:1:66\n",
            "  |\n",
            "1 | …[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[x]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]…\n",
            "  |                                                                  ^ the error occurred here\n",
            "2 | …]]]]]]]]]]]]]]]]]]]]]]]]]]\n",
            "  |",
        ));
}

/// The anchored list on its own, 101 levels with the top-level mapping, is
/// within the depth budget.
#[test]
fn a_deep_anchor_within_the_depth_budget_parses() {
    let result = with_large_stack(|| {
        let deep = format!("{}x{}", "[".repeat(100), "]".repeat(100));
        parse_yaml(&format!("a: &d {deep}\nb: *d\n"))
    });
    assert!(result.unwrap()["b"].is_array());
}

/// A document whose top level is a sequence counts it as one level, as a
/// mapping is counted: `document_string_to_value` parses 128 nested
/// sequences and stops at 129 with the depth budget.
#[test]
fn a_top_level_sequence_counts_toward_the_depth_budget() {
    let parse = |depth: usize| {
        with_large_stack(move || {
            let doc = format!("{}x{}", "[".repeat(depth), "]".repeat(depth));
            document_string_to_value(&doc, DocumentType::Yaml, &CallerLimits::default())
                .map_err(|e| e.to_string())
        })
    };
    assert!(parse(128).is_ok());
    let err = parse(129).unwrap_err();
    assert!(
        err.starts_with(
            "Validation error: The document is not a valid YAML document. error: line 1 column 129: budget breached: Depth { depth: 129 }"
        ),
        "{err}"
    );
}

/// A scalar anchor aliased 50,001 times breaches the 50,000-alias budget,
/// well within the node budget.
#[test]
fn more_than_fifty_thousand_aliases_stop_at_the_alias_budget() {
    let doc = anchor_and_aliases("x", 50_001);
    assert_eq!(parse_yaml(&doc).unwrap_err(), concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 50003 column 3: budget breached: Aliases { aliases: 50001 }\n",
            "     --> <input>:50003:3\n",
            "      |\n",
            "50001 | - *a\n",
            "50002 | - *a\n",
            "50003 | - *a\n",
            "      |   ^ budget breached: Aliases { aliases: 50001 }",
        ));
}

/// 50,001 anchors breach the 50,000-anchor budget, well within the node
/// budget.
#[test]
fn more_than_fifty_thousand_anchors_stop_at_the_anchor_budget() {
    let mut doc = String::from("b:\n");
    for i in 0..50_001 {
        doc.push_str(&format!("- &a{i} x\n"));
    }
    assert_eq!(
        parse_yaml(&doc).unwrap_err(),
        concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 50002 column 11: budget breached: Anchors { anchors: 50001 }\n",
            "     --> <input>:50002:11\n",
            "      |\n",
            "50000 | - &a49998 x\n",
            "50001 | - &a49999 x\n",
            "50002 | - &a50000 x\n",
            "      |           ^ budget breached: Anchors { anchors: 50001 }",
        )
    );
}

/// A comment is an event but not a node, so a document of more than a
/// million comment lines stops at the 1,000,000-event budget.
#[test]
fn more_than_a_million_comments_stop_at_the_event_budget() {
    let doc = format!("a: 1\n{}", "#\n".repeat(1_000_000));
    assert_eq!(
        parse_yaml(&doc).unwrap_err(),
        concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 999997 column 1: budget breached: Events { events: 1000001 }\n",
            "      --> <input>:999997:1\n",
            "       |\n",
            "999995 | #\n",
            "999996 | #\n",
            "999997 | #\n",
            "       | ^ budget breached: Events { events: 1000001 }\n",
            "999998 | #\n",
            "999999 | #\n",
            "       |",
        )
    );
}

/// Events inside nested anchors are recorded once for each open anchor, so
/// 100 nested anchored lists around 10,000 scalars, about 10,100 nodes,
/// record more than the 1,000,000-event budget for anchor recordings.
#[test]
fn nested_anchors_stop_at_the_recorded_anchor_event_budget() {
    let mut doc = String::from("a: ");
    for i in 0..100 {
        doc.push_str(&format!("&a{i} ["));
    }
    doc.push_str(&["1"; 10_000].join(", "));
    doc.push_str(&"]".repeat(100));
    doc.push('\n');
    let result = with_large_stack(move || parse_yaml(&doc));
    assert_eq!(result.unwrap_err(), concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 1 column 30441: budget breached: RecordedAnchorEvents { recorded_anchor_events: 1000001 }\n",
            " --> <input>:1:66\n",
            "  |\n",
            "1 | … 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,…\n",
            "  |                                                                  ^ budget breached: RecordedAnchorEvents { recorded_anchor_events: 1000001 }",
        ));
}

/// A 1 MiB double-quoted scalar with an escape, which the parser holds as
/// its own copy rather than a slice of the input, inside 65 nested anchored
/// lists is recorded 65 times, more than the 64 MiB budget for anchor
/// recordings.
#[test]
fn nested_anchors_stop_at_the_recorded_anchor_bytes_budget() {
    let mut doc = String::from("a: ");
    for i in 0..65 {
        doc.push_str(&format!("&a{i} ["));
    }
    doc.push('"');
    doc.push_str(&"x".repeat(1024 * 1024));
    doc.push_str("\\t\"");
    doc.push_str(&"]".repeat(65));
    doc.push('\n');
    let result = with_large_stack(move || parse_yaml(&doc));
    assert_eq!(result.unwrap_err(), concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 1 column 384: budget breached: RecordedAnchorBytes { recorded_anchor_bytes: 67108928 }\n",
            " --> <input>:1:66\n",
            "  |\n",
            "1 | …54 [&a55 [&a56 [&a57 [&a58 [&a59 [&a60 [&a61 [&a62 [&a63 [&a64 [\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx…\n",
            "  |                                                                  ^ budget breached: RecordedAnchorBytes { recorded_anchor_bytes: 67108928 }",
        ));
}

/// 10,001 merge keys breach the 10,000-merge-key budget.
#[test]
fn more_than_ten_thousand_merge_keys_stop_at_the_merge_key_budget() {
    let mut doc = String::from("m: &m {k: 1}\nb:\n");
    for _ in 0..10_001 {
        doc.push_str("- {<<: *m}\n");
    }
    assert_eq!(parse_yaml(&doc).unwrap_err(), concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 10003 column 4: budget breached: MergeKeys { merge_keys: 10001 }\n",
            "     --> <input>:10003:4\n",
            "      |\n",
            "10001 | - {<<: *m}\n",
            "10002 | - {<<: *m}\n",
            "10003 | - {<<: *m}\n",
            "      |    ^ budget breached: MergeKeys { merge_keys: 10001 }",
        ));
}

/// A merge key replays every alias it merges even when the merged keys
/// collapse to one map, so merging a 100-key map 2,500 times stops at the
/// node budget although the result has 100 keys.
#[test]
fn merging_many_aliases_into_one_map_stops_at_the_node_budget() {
    let keys: Vec<String> = (0..100).map(|i| format!("k{i}: 0")).collect();
    let doc = format!(
        "m: &m {{{}}}\nb: {{<<: [{}]}}\n",
        keys.join(", "),
        ["*m"; 2500].join(", ")
    );
    assert_eq!(parse_yaml(&doc).unwrap_err(), concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 2 column 4978: budget breached: Nodes { nodes: 250001 }\n",
            " --> <input>:2:66\n",
            "  |\n",
            "1 | …\n",
            "2 | …*m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *m, *…\n",
            "  |                                                                  ^ the value is used here\n",
            "  | This value comes indirectly from the anchor at line 1 column 598:\n",
            "  |\n",
            "1 | …k67: 0, k68: 0, k69: 0, k70: 0, k71: 0, k72: 0, k73: 0, k74: 0, k75: 0, k76: 0, k77: 0, k78: 0, k79: 0, k80: 0, k81: 0, k82: 0, k…\n",
            "  |                                                                  ^ defined here\n",
            "2 | …\n",
            "3 |\n",
            "  |\n",
            "",
        ));
}

/// Nested merge keys flatten to one map, and 126 of them inside the
/// top-level mapping are 128 levels, the depth budget; 127 breach it.
#[test]
fn nested_merge_keys_count_toward_the_depth_budget() {
    let nested = |merges: usize| {
        format!(
            "a: {}{{k: 1}}{}\n",
            "{<<: ".repeat(merges),
            "}".repeat(merges)
        )
    };
    let (within, past) =
        with_large_stack(move || (parse_yaml(&nested(126)), parse_yaml(&nested(127))));
    assert_eq!(within.unwrap(), serde_json::json!({"a": {"k": 1}}));
    assert_eq!(past.unwrap_err(), concat!(
            "Validation error: The document is not a valid YAML document consisting of key-value pairs. error: line 1 column 639: budget breached: Depth { depth: 129 }\n",
            " --> <input>:1:66\n",
            "  |\n",
            "1 | …<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {<<: {k: 1}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}}…\n",
            "  |                                                                  ^ budget breached: Depth { depth: 129 }",
        ));
}
