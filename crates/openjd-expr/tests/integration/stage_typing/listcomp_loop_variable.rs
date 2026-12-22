// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! The loop variable of a list comprehension over an unresolved iterable
//! (2026-02 Expression Language §1.3.7): the element type of a list, `int`
//! for a `range_expr`, the union of a union's element types, and `any` for an
//! iterable of unknown type. An iterable whose type cannot be iterated binds
//! it in no run: the comprehension is the run's error, or the empty list when
//! the iterable may also be the empty list. `null` cannot be iterated.

use super::common::*;
use openjd_expr::*;

// ── Iterables of known type ──

#[test]
fn union_iterable_binds_the_union_of_element_types() {
    // Item 28 of the resolved-value-limits design: the loop variable was
    // bound as `int`.
    assert_stages(
        "[x for x in (Param.L if Task.Param.C else Param.LS)]",
        "unresolved[list[int | string | nulltype]]",
        "unresolved[list[int | string | nulltype]]",
        "list[int]",
        "[1, 2, 3]",
    );
    let [p8, _, _] = states();
    let mut strs = states()[2].clone();
    strs.set("Task.Param.C", ExprValue::Bool(false)).unwrap();
    let expr = "[x.upper() for x in (Param.L if Task.Param.C else Param.LS)]";
    assert_eq!(
        eval(expr, &p8).expr_type(),
        tp("unresolved[list[string | nulltype]]")
    );
    assert_eq!(eval(expr, &strs).to_display_string(), r#"["A"]"#);
}

// ── Iterables of unknown type ──

#[test]
fn type_variable_iterable_binds_any() {
    // F1 of audit round 7: an iterable typed `T3` (an element of a
    // concatenation with a `list[any]`) was taken as never iterable, so
    // validation rejected comprehensions that run. Since a call types its
    // arguments' type variables as `any` (loop 3 round 5), that element is
    // `any`; a symbol bound to a type variable (last case) still reaches
    // the loop as one.
    let [p8, g2, rt] =
        states_with_any_list(ExprValue::make_list(vec![], ExprType::NULLTYPE).unwrap());
    let expr = "[y + 1 for y in (Task.Param.A + [[5, 6]])[0]]";
    for st in [&p8, &g2] {
        assert_eq!(
            eval(expr, st).expr_type(),
            tp("unresolved[list[any]]"),
            "{expr}"
        );
    }
    assert_eq!(eval(expr, &rt).to_display_string(), "[6, 7]");
    let mut p8v = p8.clone();
    p8v.set("Task.Param.V", ExprValue::unresolved(tp("T3")))
        .unwrap();
    assert_eq!(
        eval("[y + 1 for y in Task.Param.V]", &p8v).expr_type(),
        tp("unresolved[list[any]]")
    );
}

#[test]
fn any_iterable_binds_any() {
    // F2 of audit round 7: the loop variable over an `any` iterable is
    // `any`, so its body types as the run's would.
    let [mut p8, _, _] = states();
    p8.set("U", ExprValue::unresolved(ExprType::ANY)).unwrap();
    assert_eq!(
        eval("[x.upper() for x in U]", &p8).expr_type(),
        tp("unresolved[list[any]]")
    );
}

#[test]
fn every_type_variable_iterable_binds_any() {
    // F2 of audit round 9: a `T1`-typed iterable element, not only `T3`,
    // binds `any`. `sorted` of an `any` is itself `any`, so this checks the
    // end-to-end result; the unit tests of `comprehension_var` cover every
    // type variable code.
    let [mut p8, _, mut rt] = states();
    p8.set("U", ExprValue::unresolved(ExprType::ANY)).unwrap();
    rt.set("U", ExprValue::ListInt(vec![2, 1])).unwrap();
    let expr = "[z for z in sorted(U) if z in [1, 2]][0]";
    assert_eq!(eval(expr, &p8).expr_type(), tp("unresolved"));
    assert_eq!(eval(expr, &rt).to_display_string(), "1");
}

#[test]
fn type_variable_element_type_binds_any() {
    // F1 of audit round 10: a loop variable typed with a type variable binds
    // `any` (§1.3.7), so `x in [1, 2]` types and indexing the comprehension,
    // which gives `1` on every run, is accepted.
    let [p8, g2, rt] = states();
    let expr = "[x for x in Param.R + Param.L if x in [1, 2]][0]";
    // (`Param.R + Param.L`, a `range_expr` plus a `list[int]`, is a `list[int]`.)
    assert_eq!(eval(expr, &p8).expr_type(), tp("unresolved[int]"));
    for st in [&g2, &rt] {
        assert_eq!(eval(expr, st).to_display_string(), "1");
    }
}

#[test]
fn bare_unresolved_element_type_binds_any() {
    // F1 of audit round 8: a `list[unresolved]` iterable (built through
    // `ExprType::new`) panicked in union normalization; base typed it.
    let mut st = states()[0].clone();
    let bare = ExprType::new(TypeCode::Unresolved, vec![]).unwrap();
    st.set(
        "LU",
        ExprValue::unresolved(ExprType::list(bare.clone()).unwrap()),
    )
    .unwrap();
    st.set("U", ExprValue::unresolved(bare)).unwrap();
    for (expr, ty) in [
        ("[x for x in LU]", "unresolved[list[any]]"),
        ("[x for x in U]", "unresolved[list[any]]"),
        (
            "[x for x in Param.L if U]",
            "unresolved[list[int | nulltype]]",
        ),
    ] {
        assert_eq!(eval(expr, &st).expr_type(), tp(ty), "{expr}");
    }
}

// ── Iterables that cannot be iterated ──

/// [`states`] with `Task.Param.F`, `Task.Param.B`, `Task.Param.S` and
/// `Task.Param.P` of type `float`, `bool`, `string` and `path`, beside
/// the `int` `Task.Param.I`, with run-time values `2.5`, `true`, `'ab'`
/// and `/p`.
fn states_with_scalar_task_params() -> [SymbolTable; 3] {
    let [mut p8, mut g2, mut rt] = states();
    for (name, ty, value) in [
        (
            "Task.Param.F",
            "float",
            ExprValue::Float(openjd_expr::value::Float64::new(2.5).unwrap()),
        ),
        ("Task.Param.B", "bool", ExprValue::Bool(true)),
        ("Task.Param.S", "string", ExprValue::String("ab".into())),
        (
            "Task.Param.P",
            "path",
            ExprValue::new_path("/p", PathFormat::host()),
        ),
    ] {
        for st in [&mut p8, &mut g2] {
            st.set(name, ExprValue::unresolved(tp(ty))).unwrap();
        }
        rt.set(name, value).unwrap();
    }
    [p8, g2, rt]
}

#[test]
fn unresolved_iterable_of_a_type_that_cannot_be_iterated_is_an_error() {
    // #479: an iterable whose value is not known but whose type is, and
    // cannot be iterated, fails every run, so static type checking reports
    // the error the run does, located the same way (§1.3.7). It holds for
    // every source of the type: a symbol, an attribute, an index, a call,
    // and an operation.
    let [p8, g2, rt] = states_with_scalar_task_params();
    for (iterable, ty) in [
        ("Task.Param.I", "int"),
        ("Task.Param.F", "float"),
        ("Task.Param.B", "bool"),
        ("Task.Param.S", "string"),
        ("Task.Param.P", "path"),
        ("Task.Param.P.parent", "path"),
        ("Task.Param.S[0]", "string"),
        ("len(Task.Param.S)", "int"),
        ("Task.Param.I * 2", "int"),
        (
            "(Task.Param.I if Task.Param.C else Task.Param.S)",
            "int | string",
        ),
    ] {
        let expr = format!("[x for x in {iterable}]");
        let caret = format!("  ^{}", "~".repeat(expr.chars().count() - 1));
        let expected = [
            format!("Cannot iterate over {ty}\n"),
            format!("  {expr}\n"),
            caret,
        ];
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        for (stage, st) in [("pass 8", &p8), ("gate 2", &g2)] {
            assert_err_in(&expr, st, stage, &expected);
        }
        // The run reports the value's own type.
        let run_ty = if ty.contains('|') { "int" } else { ty };
        let run_expected = [
            format!("Cannot iterate over {run_ty}\n"),
            format!("  {expr}\n"),
        ];
        let run_expected: Vec<&str> = run_expected.iter().map(String::as_str).collect();
        assert_err_in(&expr, &rt, "run time", &run_expected);
    }
    // A job-scope symbol: concrete at job creation, where the run's error
    // is reported.
    let expr = "[x for x in Param.Z]";
    for st in &states() {
        assert_err_in(
            expr,
            st,
            "every stage",
            &[
                "Cannot iterate over int\n",
                &format!("  {expr}\n"),
                "  ^~~~~~~~~~~~~~~~~~~",
            ],
        );
    }
}

#[test]
fn let_name_of_a_type_that_cannot_be_iterated_is_rejected_and_a_loop_variable_absorbed() {
    // A bare name, such as a `let` binding or a loop variable, follows its
    // type the same way. A loop variable of `int` in the body of a
    // comprehension over an unresolved list fails only a run that keeps an
    // element, so the outer comprehension absorbs it (§1.3.7) and is the
    // empty list; with the list known (job creation), its elements are
    // kept and the error is reported.
    let [mut p8, _, _] = states();
    p8.set("n", ExprValue::unresolved(ExprType::INT)).unwrap();
    let expr = "[x for x in n]";
    assert_err_in(
        expr,
        &p8,
        "pass 8",
        &[
            "Cannot iterate over int\n",
            &format!("  {expr}\n"),
            "  ^~~~~~~~~~~~~~",
        ],
    );
    let expr = "[[y for y in x] for x in Param.L]";
    assert_fails_once_run(
        expr,
        "unresolved[list[nulltype]]",
        &[
            "Cannot iterate over int\n",
            &format!("  {expr}\n"),
            "   ^~~~~~~~~~~~~~",
        ],
    );
}

#[test]
fn comprehension_over_a_type_that_cannot_be_iterated_in_a_part_a_run_may_skip_is_accepted() {
    // The error is a type error like any other: in a part of an expression
    // that a run may skip, static type checking absorbs it, since a run
    // that skips it succeeds (Q13).
    let [p8, g2, mut rt] = states();
    rt.set("Task.Param.C", ExprValue::Bool(false)).unwrap();
    for (expr, ty, value) in [
        (
            "[x for x in Task.Param.I] if Task.Param.C else [1]",
            "unresolved[list[int]]",
            "[1]",
        ),
        (
            "Task.Param.C and len([x for x in Task.Param.I]) > 0",
            "unresolved[bool]",
            "false",
        ),
    ] {
        for st in [&p8, &g2] {
            assert_eq!(eval(expr, st).expr_type(), tp(ty), "{expr}");
        }
        assert_eq!(eval(expr, &rt).to_display_string(), value, "{expr}");
    }
}

#[test]
fn union_iterable_member_that_cannot_be_iterated_binds_nothing() {
    // A member whose type cannot be iterated fails every run that takes it,
    // so it contributes no element type; a run that takes the other member
    // succeeds, so the comprehension is accepted.
    assert_stages(
        "[x for x in (Param.L if Task.Param.C else Param.LS[0])]",
        "unresolved[list[int | nulltype]]",
        "unresolved[list[int | nulltype]]",
        "list[int]",
        "[1, 2, 3]",
    );
    // So the body is typed with `x: int`, and `x.upper()` fails a run that
    // keeps an element: the comprehension can only be empty.
    let [p8, _, _] = states();
    assert_eq!(
        eval(
            "[x.upper() for x in (Param.L if Task.Param.C else Param.LS[0])]",
            &p8
        )
        .expr_type(),
        tp("unresolved[list[nulltype]]")
    );
    // Each type that cannot be iterated, beside `range_expr`, which can be
    // iterated; and beside the empty list, beside which the comprehension
    // is the empty list rather than an error. (Beside `null`, which cannot
    // be iterated either, it is an error: see
    // `nullable_iterable_with_no_member_that_can_be_iterated_is_an_error`.)
    let st = states_with_scalar_task_params()[0].clone();
    for name in ["I", "F", "B", "S", "P"] {
        for (other, ty) in [
            ("Param.L", "unresolved[list[int | nulltype]]"),
            ("Param.R", "unresolved[list[int | nulltype]]"),
            ("[]", "unresolved[list[nulltype]]"),
        ] {
            let expr = format!("[x for x in (Task.Param.{name} if Task.Param.C else {other})]");
            assert_eq!(eval(&expr, &st).expr_type(), tp(ty), "{expr}");
        }
    }
}

#[test]
fn nullable_iterable_with_no_member_that_can_be_iterated_is_an_error() {
    // `null` cannot be iterated: a run whose iterable is `null` fails with
    // `Cannot iterate over nulltype`. So an unresolved iterable typed
    // `nulltype`, or `T?` (`T | nulltype`) with `T` a type that cannot be
    // iterated, fails every run, and static type checking reports it
    // (§1.3.7), naming the whole type. The run reports its value's type.
    let [mut p8, mut g2, rt] = states_with_scalar_task_params();
    for (name, ty) in [
        ("Task.Param.N", "nulltype"),
        ("Task.Param.NI", "int?"),
        ("Task.Param.NU", "int | nulltype"),
    ] {
        for st in [&mut p8, &mut g2] {
            st.set(name, ExprValue::unresolved(tp(ty))).unwrap();
        }
    }
    let mut cases: Vec<(String, String)> = vec![
        ("Task.Param.N".into(), "nulltype".into()),
        ("(None if Task.Param.C else None)".into(), "nulltype".into()),
        ("Task.Param.NI".into(), "int?".into()),
        ("Task.Param.NU".into(), "int?".into()),
    ];
    for (name, ty) in [
        ("I", "int"),
        ("F", "float"),
        ("B", "bool"),
        ("S", "string"),
        ("P", "path"),
    ] {
        cases.push((
            format!("(Task.Param.{name} if Task.Param.C else None)"),
            format!("{ty}?"),
        ));
    }
    cases.push((
        "(Task.Param.I if Task.Param.C else Task.Param.S if Task.Param.U else None)".into(),
        "int | string | nulltype".into(),
    ));
    for (iterable, ty) in &cases {
        let expr = format!("[x for x in {iterable}]");
        let caret = format!("  ^{}", "~".repeat(expr.chars().count() - 1));
        let expected = [
            format!("Cannot iterate over {ty}\n"),
            format!("  {expr}\n"),
            caret,
        ];
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        for (stage, st) in [("pass 8", &p8), ("gate 2", &g2)] {
            assert_err_in(&expr, st, stage, &expected);
        }
    }
    // A run takes one branch, and reports its value's type.
    for (c, run_ty) in [(true, "int"), (false, "nulltype")] {
        let mut rt = rt.clone();
        rt.set("Task.Param.C", ExprValue::Bool(c)).unwrap();
        let expr = "[x for x in (Task.Param.I if Task.Param.C else None)]";
        assert_err_in(
            expr,
            &rt,
            "run time",
            &[
                &format!("Cannot iterate over {run_ty}\n"),
                &format!("  {expr}\n"),
            ],
        );
    }
}

#[test]
fn nullable_iterable_with_a_member_that_can_be_iterated_is_accepted() {
    // A list member, the empty list (`list[nulltype]`) included, or a
    // `range_expr`, can be iterated, so a run that takes it succeeds and
    // the comprehension is accepted beside `null` and a type that cannot
    // be iterated.
    let [mut p8, mut g2, _] = states_with_scalar_task_params();
    for (name, ty) in [
        ("Task.Param.E", "list[nulltype]"),
        ("Task.Param.NE", "list[nulltype]?"),
        ("Task.Param.NIE", "int | list[nulltype] | nulltype"),
    ] {
        for st in [&mut p8, &mut g2] {
            st.set(name, ExprValue::unresolved(tp(ty))).unwrap();
        }
    }
    for (iterable, ty) in [
        ("Task.Param.E", "unresolved[list[nulltype]]"),
        (
            "([] if Task.Param.C else Task.Param.E)",
            "unresolved[list[nulltype]]",
        ),
        ("Task.Param.NE", "unresolved[list[nulltype]]"),
        ("Task.Param.NIE", "unresolved[list[nulltype]]"),
        (
            "(Task.Param.I if Task.Param.C else [])",
            "unresolved[list[nulltype]]",
        ),
        (
            "(None if Task.Param.C else [])",
            "unresolved[list[nulltype]]",
        ),
        (
            "(Param.L if Task.Param.C else None)",
            "unresolved[list[int | nulltype]]",
        ),
        (
            "(Param.R if Task.Param.C else None)",
            "unresolved[list[int | nulltype]]",
        ),
        (
            "(Task.Param.I if Task.Param.C else Param.R if Task.Param.U else None)",
            "unresolved[list[int | nulltype]]",
        ),
    ] {
        let expr = format!("[x for x in {iterable}]");
        for st in [&p8, &g2] {
            assert_eq!(eval(&expr, st).expr_type(), tp(ty), "{expr}");
        }
    }
}

#[test]
fn nullable_iterable_that_cannot_be_iterated_in_a_part_a_run_may_skip_is_accepted() {
    // As for any type error, the error is absorbed in a part a run may skip.
    let [mut p8, mut g2, mut rt] = states();
    for st in [&mut p8, &mut g2] {
        st.set("Task.Param.N", ExprValue::unresolved(ExprType::NULLTYPE))
            .unwrap();
    }
    rt.set("Task.Param.N", ExprValue::Null).unwrap();
    rt.set("Task.Param.C", ExprValue::Bool(false)).unwrap();
    for (expr, ty, value) in [
        (
            "[x for x in (Task.Param.I if Task.Param.C else None)] if Task.Param.C else [1]",
            "unresolved[list[int]]",
            "[1]",
        ),
        (
            "[x for x in Task.Param.N] if Task.Param.C else [1]",
            "unresolved[list[int]]",
            "[1]",
        ),
        (
            "Task.Param.C and len([x for x in (Task.Param.I if Task.Param.C else None)]) > 0",
            "unresolved[bool]",
            "false",
        ),
    ] {
        for st in [&p8, &g2] {
            assert_eq!(eval(expr, st).expr_type(), tp(ty), "{expr}");
        }
        assert_eq!(eval(expr, &rt).to_display_string(), value, "{expr}");
    }
}

#[test]
fn union_iterable_member_of_unknown_type_binds_any() {
    // A-F1, B-F1: a member typed by an operation on values of unknown type
    // (`(([] if C else R) + LL)[0] * 2` is `any`) binds `any`, so with an
    // empty other branch the comprehension is not the empty list, and
    // indexing it is accepted: the run gives 5. A member of unknown type
    // beside one that cannot be iterated binds `any` too.
    let [p8, g2, rt] = states_with_nested_task_list();
    let e1 = "((([] if Task.Param.C else Param.R) + Task.Param.LL)[0] * 2)";
    for (expr, ty, value) in [
        (
            format!("[x for x in ({e1} if Task.Param.C else [])][0]"),
            "unresolved",
            "5",
        ),
        (
            format!("[x + 1 for x in ({e1} if Task.Param.C else Param.LS)][0]"),
            "unresolved",
            "6",
        ),
        (
            format!("[x + 1 for x in ({e1} if Task.Param.C else Task.Param.I)][0]"),
            "unresolved",
            "6",
        ),
    ] {
        for st in [&p8, &g2] {
            assert_eq!(eval(&expr, st).expr_type(), tp(ty), "{expr}");
        }
        assert_eq!(eval(&expr, &rt).to_display_string(), value, "{expr}");
    }
    // A `null` member fails every run that takes it: it binds nothing.
    assert_stages(
        "[x for x in (Param.L if Task.Param.C else None)]",
        "unresolved[list[int | nulltype]]",
        "unresolved[list[int | nulltype]]",
        "list[int]",
        "[1, 2, 3]",
    );
}

#[test]
fn name_that_resolves_nowhere_is_reported_where_no_run_binds_the_loop_variable() {
    // A comprehension over an iterable that cannot be iterated, or can only
    // be that or the empty list, binds its loop variable in no run, but its
    // filter and body are type-checked (with the variable `any`) for names
    // that resolve nowhere (Static Type Checking, Names that Resolve
    // Nowhere), also in a part a run may skip.
    let [p8, _, _] = states();
    for (expr, expected) in [
        (
            "[strr(x) for x in Task.Param.I] if Task.Param.C else []",
            ["Unknown function: 'strr'\n", "   ^~~~~~~"],
        ),
        (
            "[Task.Param.Nope for x in Task.Param.I]",
            [
                "Undefined variable: 'Task.Param.Nope'. Did you mean one of: Task.Param.C, \
                 Task.Param.I, Task.Param.U\n",
                "   ~~~~~~~~~~~^~~~",
            ],
        ),
        (
            "[x.uper() for x in (Task.Param.I if Task.Param.C else [])]",
            ["Unknown function: 'uper'\n", "   ~~^~~~~~"],
        ),
        // Names on the loop variable are checked with it `any`: no type
        // has `uper` or `nope`.
        (
            "[x for x in Task.Param.I if x.uper()] if Task.Param.C else []",
            [
                "Unknown function: 'uper'\n",
                "                              ~~^~~~~~",
            ],
        ),
        (
            "[x.parent.nope for x in Task.Param.I] if Task.Param.C else []",
            [
                "Cannot access attribute 'nope' on any\n",
                "   ~~~~~~~~~^~~~",
            ],
        ),
        (
            "[x for x in Task.Param.I if Task.Param.Nope]",
            [
                "Undefined variable: 'Task.Param.Nope'. Did you mean one of: Task.Param.C, \
                 Task.Param.I, Task.Param.U\n",
                "                              ~~~~~~~~~~~^~~~",
            ],
        ),
    ] {
        assert_err_in(
            expr,
            &p8,
            "pass 8",
            &[expected[0], &format!("  {expr}\n"), expected[1]],
        );
    }
}

#[test]
fn iterable_that_cannot_be_iterated_or_is_empty_gives_the_empty_list() {
    // With `[]` or `null` beside a type that cannot be iterated, a run that
    // succeeds keeps no element: the comprehension is the empty list, and
    // its body's other failures are not reported (§1.3.7).
    let [p8, g2, mut rt] = states();
    rt.set("Task.Param.C", ExprValue::Bool(false)).unwrap();
    for (expr, value) in [
        (
            "[x.upper() for x in (Task.Param.I if Task.Param.C else [])]",
            "[]",
        ),
        (
            "[x + 'a' for x in (Task.Param.I if Task.Param.C else [])] + [1]",
            "[1]",
        ),
    ] {
        for st in [&p8, &g2] {
            let want = if expr.ends_with("[1]") {
                "unresolved[list[int]]"
            } else {
                "unresolved[list[nulltype]]"
            };
            assert_eq!(eval(expr, st).expr_type(), tp(want), "{expr}");
        }
        assert_eq!(eval(expr, &rt).to_display_string(), value, "{expr}");
    }
    // An iterable that can only be the empty list is not type-checked
    // (§1.3.7), unlike one that may be an int or `null`, which cannot be
    // iterated: there a name that resolves nowhere is reported.
    let mut p8e = p8.clone();
    p8e.set("Task.Param.E", ExprValue::unresolved(tp("list[nulltype]")))
        .unwrap();
    assert_eq!(
        eval("[strr(x) for x in Task.Param.E]", &p8e).expr_type(),
        tp("unresolved[list[nulltype]]")
    );
    for expr in [
        "[strr(x) for x in (None if Task.Param.C else [])]",
        "[strr(x) for x in (Task.Param.I if Task.Param.C else None)] if Task.Param.C else []",
    ] {
        assert_err_in(
            expr,
            &p8,
            "pass 8",
            &[
                "Unknown function: 'strr'\n",
                &format!("  {expr}\n"),
                "   ^~~~~~~",
            ],
        );
    }
    // Indexing it fails every run: the iterable is an int, or it is empty.
    // No run keeps an element, so the error does not name a failure of the
    // body (`1 // 0`) as the reason; an enclosing comprehension's failure
    // still is.
    for expr in [
        "[x for x in (Task.Param.I if Task.Param.C else [])][0]",
        "[1 // 0 for x in (Task.Param.I if Task.Param.C else [])][0]",
    ] {
        assert_err_in(
            expr,
            &p8,
            "pass 8",
            &[
                "Index out of bounds: the list is always empty\n",
                &format!("  {expr}\n"),
            ],
        );
    }
    let expr =
        "[1 // 0 for y in Param.L][len([x for x in (Task.Param.I if Task.Param.C else [])])]";
    assert_err_in(
        expr,
        &p8,
        "pass 8",
        &[
            "Index out of bounds: the list is always empty, since a run that keeps an element \
             fails: Division by zero\n",
            &format!("  {expr}\n"),
        ],
    );
}

#[test]
fn comprehension_over_an_element_of_re_findall_is_accepted() {
    // `re_findall` gives a `list[list[string]]` for a pattern with groups
    // (2026-02 §2.2.5), so an element of its result may be a list: a
    // comprehension over one is accepted, and runs.
    let [p8, _, rt] = states();
    for expr in [
        "[g.upper() for g in re_findall(Param.LS[0], '(a)(b)')[0]]",
        "[g.upper() for g in Param.LS[0].re_findall('(a)')[0]]",
    ] {
        assert_eq!(
            eval(expr, &p8).expr_type(),
            tp("unresolved[list[string?]]"),
            "{expr}"
        );
    }
    let mut ab = rt.clone();
    ab.set(
        "Param.LS",
        ExprValue::make_list(vec![ExprValue::String("ab".into())], ExprType::STRING).unwrap(),
    )
    .unwrap();
    assert_eq!(
        eval(
            "[g.upper() for g in re_findall(Param.LS[0], '(a)(b)')[0]]",
            &ab
        )
        .to_display_string(),
        r#"["A", "B"]"#
    );
}
