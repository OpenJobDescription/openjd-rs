// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Tests ported from Python test_error_formatting.py
//!
//! Gold standard: every error test asserts the full multi-line error message
//! (message + expression line + caret indicator) as a single concatenated string.

use openjd_expr::*;

fn eval_err(expr: &str) -> String {
    ParsedExpression::new(expr)
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap_err()
        .to_string()
}

fn eval_err_with(expr: &str, st: &SymbolTable) -> String {
    ParsedExpression::new(expr)
        .and_then(|p| p.evaluate(st))
        .unwrap_err()
        .to_string()
}

fn assert_err(expr: &str, expected: &[&str]) {
    let e = eval_err(expr);
    let joined = expected.concat();
    assert!(e.contains(&joined), "got:\n{e}\nexpected:\n{joined}");
}

fn assert_err_with(expr: &str, st: &SymbolTable, expected: &[&str]) {
    let e = eval_err_with(expr, st);
    let joined = expected.concat();
    assert!(e.contains(&joined), "got:\n{e}\nexpected:\n{joined}");
}

// === TestErrorCaretPointers ===

#[test]
fn type_error_in_middle() {
    assert_err(
        "1 + int('bad') + 2",
        &[
            "Cannot convert 'bad' to int\n",
            "  1 + int('bad') + 2\n",
            "      ^~~~~~~~~~",
        ],
    );
}

#[test]
fn type_error_at_start() {
    assert_err(
        "int('bad') + 1 + 2",
        &[
            "Cannot convert 'bad' to int\n",
            "  int('bad') + 1 + 2\n",
            "  ^~~~~~~~~~",
        ],
    );
}

#[test]
fn type_error_at_end() {
    assert_err(
        "1 + 2 + int('bad')",
        &[
            "Cannot convert 'bad' to int\n",
            "  1 + 2 + int('bad')\n",
            "          ^~~~~~~~~~",
        ],
    );
}

#[test]
fn superscript_digit_to_int_error() {
    // U+00B2 SUPERSCRIPT TWO: isdigit('²') is true, but it has
    // Numeric_Type=Digit, not Decimal — CPython's int('²') raises too.
    assert_err(
        "int('\u{00b2}')",
        &[
            "Cannot convert '\u{00b2}' to int\n",
            "  int('\u{00b2}')\n",
            "  ^~~~~~~~",
        ],
    );
}

#[test]
fn vulgar_fraction_to_float_error() {
    // U+00BD VULGAR FRACTION ONE HALF (Numeric_Type=Numeric): rejected by
    // CPython's float() as well.
    assert_err(
        "float('\u{00bd}')",
        &[
            "Cannot convert '\u{00bd}' to float\n",
            "  float('\u{00bd}')\n",
            "  ^~~~~~~~~~",
        ],
    );
}

#[test]
fn information_separator_to_int_error() {
    // CPython's int() trims Unicode White_Space but NOT the information
    // separators U+001C..U+001F: int('\x1c5') raises even though
    // isspace('\x1c') is true. Rust's str::trim matches White_Space
    // exactly, so the conversion functions are CPython-exact as-is.
    assert_err(
        "int('\\x1c5')",
        &[
            "Cannot convert '\u{001c}5' to int\n",
            "  int('\\x1c5')\n",
            "  ^~~~~~~~~~~~",
        ],
    );
}

#[test]
fn operator_error_friendly_name() {
    assert_err(
        "'hello' + 5",
        &[
            "Cannot use '+' operator with string and int\n",
            "  'hello' + 5\n",
            "  ~~~~~~~~^~~",
        ],
    );
}

#[test]
fn operator_error_in_middle() {
    assert_err(
        "1 + 'hello' + 5",
        &[
            "Cannot use '+' operator with int and string\n",
            "  1 + 'hello' + 5\n",
            "  ~~^~~~~~~~~",
        ],
    );
}

#[test]
fn division_by_zero_in_middle() {
    assert_err(
        "10 + 5 / 0 + 2",
        &["Division by zero\n", "  10 + 5 / 0 + 2\n", "       ~~^~~"],
    );
}

#[test]
fn index_out_of_bounds_shows_length() {
    assert_err(
        "[1,2,3][10]",
        &[
            "Index 10 out of bounds for list of length 3\n",
            "  [1,2,3][10]\n",
            "  ~~~~~~~^~~~",
        ],
    );
}

#[test]
fn unknown_property_friendly_name() {
    assert_err(
        "path('/a/b').unknown",
        &[
            "Cannot access attribute 'unknown' on path\n",
            "  path('/a/b').unknown\n",
            "  ~~~~~~~~~~~~~^~~~~~~",
        ],
    );
}

#[test]
fn unknown_property_in_chain() {
    assert_err(
        "path('/a/b').parent.unknown",
        &[
            "Cannot access attribute 'unknown' on path\n",
            "  path('/a/b').parent.unknown\n",
            "  ~~~~~~~~~~~~~~~~~~~~^~~~~~~",
        ],
    );
}

#[test]
fn min_empty_list_error() {
    assert_err(
        "1 + min([]) + 2",
        &[
            "min() requires a non-empty list\n",
            "  1 + min([]) + 2\n",
            "      ^~~~~~~",
        ],
    );
}

#[test]
fn split_empty_separator() {
    assert_err(
        "10 + 'x'.split('') + 5",
        &[
            "split failed: empty separator\n",
            "  10 + 'x'.split('') + 5\n",
            "       ~~~~^~~~~~~~~",
        ],
    );
}

#[test]
fn deeply_nested_error() {
    assert_err(
        "1 + (2 + (3 + int('x')))",
        &[
            "Cannot convert 'x' to int\n",
            "  1 + (2 + (3 + int('x')))\n",
            "                ^~~~~~~~",
        ],
    );
}

#[test]
fn error_in_function_argument() {
    assert_err(
        "min(1, int('x'), 3)",
        &[
            "Cannot convert 'x' to int\n",
            "  min(1, int('x'), 3)\n",
            "         ^~~~~~~~",
        ],
    );
}

#[test]
fn error_in_condition() {
    assert_err(
        "1 if int('x') else 2",
        &[
            "Cannot convert 'x' to int\n",
            "  1 if int('x') else 2\n",
            "       ^~~~~~~~",
        ],
    );
}

#[test]
fn error_in_comprehension_body() {
    assert_err(
        "[int('x') for i in [1,2]]",
        &[
            "Cannot convert 'x' to int\n",
            "  [int('x') for i in [1,2]]\n",
            "   ^~~~~~~~",
        ],
    );
}

#[test]
fn error_in_comprehension_filter() {
    assert_err(
        "[i for i in [1,2] if int('x')]",
        &[
            "Cannot convert 'x' to int\n",
            "  [i for i in [1,2] if int('x')]\n",
            "                       ^~~~~~~~",
        ],
    );
}

#[test]
fn chained_method_error() {
    assert_err(
        "'hello'.upper().nonexistent()",
        &[
            "Unknown function: 'nonexistent'\n",
            "  'hello'.upper().nonexistent()\n",
            "  ~~~~~~~~~~~~~~~~^~~~~~~~~~~~~",
        ],
    );
}

#[test]
fn undefined_variable() {
    assert_err("X + 1", &["Undefined variable: 'X'.\n", "  X + 1\n", "  ^"]);
}

#[test]
fn undefined_variable_with_suggestion() {
    // Param.Frane is close to Param.Frame — should suggest it
    let mut st = openjd_expr::SymbolTable::new();
    st.set("Param.Frame", openjd_expr::ExprValue::Int(1))
        .unwrap();
    st.set(
        "Param.Scene",
        openjd_expr::ExprValue::String("forest".into()),
    )
    .unwrap();
    let result =
        openjd_expr::ParsedExpression::new("Param.Frane + 1").and_then(|p| p.evaluate(&st));
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("Did you mean: Param.Frame"),
        "Expected suggestion in: {err}"
    );
}

#[test]
fn undefined_variable_no_suggestion_when_distant() {
    let mut st = openjd_expr::SymbolTable::new();
    st.set("Param.Frame", openjd_expr::ExprValue::Int(1))
        .unwrap();
    let result =
        openjd_expr::ParsedExpression::new("CompletelyWrong + 1").and_then(|p| p.evaluate(&st));
    let err = result.unwrap_err().to_string();
    assert!(
        !err.contains("Did you mean"),
        "Should not suggest for distant names: {err}"
    );
}

#[test]
fn float_literal_infinity() {
    assert_err(
        "1e3000",
        &[
            "Float operation produced infinity\n",
            "  1e3000\n",
            "  ^~~~~~",
        ],
    );
}

#[test]
fn float_literal_infinity_in_expression() {
    assert_err(
        "1e3000 + 1",
        &[
            "Float operation produced infinity\n",
            "  1e3000 + 1\n",
            "  ^~~~~~",
        ],
    );
}

// === TestErrorCaretWithWhitespace ===

#[test]
fn leading_whitespace_stripped() {
    assert_err(
        "  1 + int('bad')",
        &[
            "Cannot convert 'bad' to int\n",
            "  1 + int('bad')\n",
            "      ^~~~~~~~~~",
        ],
    );
}

#[test]
fn leading_whitespace_error_in_middle() {
    assert_err(
        "  1 + int('bad') + 2",
        &[
            "Cannot convert 'bad' to int\n",
            "  1 + int('bad') + 2\n",
            "      ^~~~~~~~~~",
        ],
    );
}

// === Exact format tests ===

#[test]
fn exact_division_by_zero_format() {
    assert_err("5 / 0", &["Division by zero\n", "  5 / 0\n", "  ~~^~~"]);
}

#[test]
fn exact_int_conversion_error_format() {
    assert_err(
        "int('bad')",
        &[
            "Cannot convert 'bad' to int\n",
            "  int('bad')\n",
            "  ^~~~~~~~~~",
        ],
    );
}

#[test]
fn exact_modulo_by_zero_format() {
    assert_err("10 % 0", &["Modulo by zero\n", "  10 % 0\n", "  ~~~^~~"]);
}

#[test]
fn exact_fail_format() {
    assert_err(
        "fail(\"oops\")",
        &["oops\n", "  fail(\"oops\")\n", "  ^~~~~~~~~~~~"],
    );
}

#[test]
fn exact_index_out_of_bounds_format() {
    assert_err(
        "[1, 2, 3][10]",
        &[
            "Index 10 out of bounds for list of length 3\n",
            "  [1, 2, 3][10]\n",
            "  ~~~~~~~~~^~~~",
        ],
    );
}

#[test]
fn exact_condition_must_be_bool() {
    assert_err(
        "1 if 'hello' else 2",
        &["  1 if 'hello' else 2\n", "       ^~~~~~~"],
    );
}

// === TestImprovedErrorMessages ===

#[test]
fn wrong_arg_count_zero() {
    assert_err(
        "len()",
        &[
            "len() takes 1 argument(s), but 0 were given\n",
            "  len()\n",
            "  ^~~~~",
        ],
    );
}

#[test]
fn wrong_arg_count_too_many() {
    assert_err(
        "len('a', 'b')",
        &[
            "len() takes 1 argument(s), but 2 were given\n",
            "  len('a', 'b')\n",
            "  ^~~~~~~~~~~~~",
        ],
    );
}

#[test]
fn wrong_arg_count_multiple_arities() {
    assert_err(
        "min()",
        &[
            "min() takes 1, 2, 3 arguments, but 0 were given\n",
            "  min()\n",
            "  ^~~~~",
        ],
    );
}

#[test]
fn method_on_wrong_type() {
    assert_err(
        "path(\"/a/b\").startswith(\"/a\")",
        &[
            "startswith() is not available for path. Available for: string\n",
            "  path(\"/a/b\").startswith(\"/a\")\n",
            "  ~~~~~~~~~~~~~^~~~~~~~~~~~~~~~",
        ],
    );
}

#[test]
fn method_on_wrong_type_upper() {
    assert_err(
        "(5).upper()",
        &[
            "upper() is not available for int. Available for: string\n",
            "  (5).upper()\n",
            "  ~~~^~~~~~~~",
        ],
    );
}

#[test]
fn property_on_wrong_type() {
    assert_err(
        "True.stem",
        &[
            "'stem' property is not available for bool. Available for: path\n",
            "  True.stem\n",
            "  ~~~~~^~~~",
        ],
    );
}

#[test]
fn property_on_wrong_type_parent() {
    assert_err(
        "'hello'.parent",
        &[
            "'parent' property is not available for string. Available for: path\n",
            "  'hello'.parent\n",
            "  ~~~~~~~~^~~~~~",
        ],
    );
}

#[test]
fn attribute_without_call_suggests_parens() {
    assert_err(
        "'hello'.upper",
        &[
            "'upper' is a method, not a property. Did you mean upper()?\n",
            "  'hello'.upper\n",
            "  ~~~~~~~~^~~~~",
        ],
    );
}

#[test]
fn attribute_without_call_split() {
    assert_err(
        "'hello'.split",
        &[
            "'split' is a method, not a property. Did you mean split()?\n",
            "  'hello'.split\n",
            "  ~~~~~~~~^~~~~",
        ],
    );
}

#[test]
fn property_called_as_method() {
    assert_err(
        "path('/a/b').stem()",
        &[
            "'stem' is a property, not a method. Use .stem instead of .stem()\n",
            "  path('/a/b').stem()\n",
            "  ~~~~~~~~~~~~~^~~~~~",
        ],
    );
}

// === Additional caret tests ===

#[test]
fn division_by_zero_caret() {
    assert_err("10 / 0", &["Division by zero\n", "  10 / 0\n", "  ~~~^~~"]);
}

#[test]
fn index_out_of_bounds_caret() {
    let mut st = SymbolTable::new();
    st.set(
        "L",
        ExprValue::make_list(
            vec![ExprValue::Int(1), ExprValue::Int(2), ExprValue::Int(3)],
            ExprType::INT,
        )
        .unwrap(),
    )
    .unwrap();
    assert_err_with(
        "L[10]",
        &st,
        &[
            "Index 10 out of bounds for list of length 3\n",
            "  L[10]\n",
            "  ~^~~~",
        ],
    );
}

#[test]
fn operator_error_caret_at_operator() {
    assert_err(
        "'hello' + 5",
        &[
            "Cannot use '+' operator with string and int\n",
            "  'hello' + 5\n",
            "  ~~~~~~~~^~~",
        ],
    );
}

#[test]
fn function_call_error_caret() {
    assert_err(
        "int('bad')",
        &[
            "Cannot convert 'bad' to int\n",
            "  int('bad')\n",
            "  ^~~~~~~~~~",
        ],
    );
}

#[test]
fn method_call_error_caret() {
    assert_err(
        "'x'.split('')",
        &[
            "split failed: empty separator\n",
            "  'x'.split('')\n",
            "  ~~~~^~~~~~~~~",
        ],
    );
}

#[test]
fn power_error_caret() {
    assert_err(
        "0 ** -1",
        &[
            "Cannot raise zero to a negative power\n",
            "  0 ** -1\n",
            "  ~~^~~~~",
        ],
    );
}

#[test]
fn single_line_two_char_operator_caret_points_at_first_char() {
    // Baseline for the multi-line defect below: on one line, the caret sits on
    // the first character of a two-character operator.
    assert_err("1 ** 'a'", &["  1 ** 'a'\n", "  ~~^~~~~~"]);
    assert_err("1 // 'a'", &["  1 // 'a'\n", "  ~~^~~~~~"]);
}

#[test]
fn multiline_two_char_operator_caret_points_at_first_char() {
    // compute_caret_offset scans back from the right operand to the operator,
    // skipping white space and line breaks, so an operator
    // at the end of a line is found.
    assert_err("1 **\n'a'", &["  1 **\n", "  ~~^"]);
    assert_err("1 //\n'a'", &["  1 //\n", "  ~~^"]);
}

#[test]
fn fail_function_caret() {
    assert_err(
        "fail('boom')",
        &["boom\n", "  fail('boom')\n", "  ^~~~~~~~~~~~"],
    );
}

#[test]
fn leading_whitespace_preserved() {
    assert_err("  1 / 0", &["Division by zero\n", "  1 / 0\n", "  ~~^~~"]);
}

#[test]
fn syntax_error_has_message() {
    assert_err(
        "1 +",
        &["Syntax error: Expected an expression\n", "  1 +\n", "  ^~~"],
    );
}

// === TestSyntaxErrorCarets ===

#[test]
fn unclosed_paren() {
    assert_err(
        "(1 + 2",
        &[
            "Syntax error: unexpected EOF while parsing\n",
            "  (1 + 2\n",
            "  ^~~~~~",
        ],
    );
}

#[test]
fn unclosed_bracket() {
    assert_err(
        "[1, 2",
        &[
            "Syntax error: unexpected EOF while parsing\n",
            "  [1, 2\n",
            "  ^~~~~",
        ],
    );
}

#[test]
fn unclosed_string() {
    assert_err(
        "'hello",
        &[
            "Syntax error: missing closing quote in string literal\n",
            "  'hello\n",
            "  ^~~~~~",
        ],
    );
}

// === TestMultiLineExpressions ===

#[test]
fn multiline_error_in_parens() {
    assert_err(
        "(\n  1 + int('bad')\n)",
        &[
            "Cannot convert 'bad' to int\n",
            "    1 + int('bad')\n",
            "        ^~~~~~~~~~",
        ],
    );
}

#[test]
fn multiline_error_in_list() {
    assert_err(
        "[\n  1,\n  int('bad'),\n  3\n]",
        &[
            "Cannot convert 'bad' to int\n",
            "    int('bad'),\n",
            "    ^~~~~~~~~~",
        ],
    );
}

#[test]
fn multiline_error_on_first_line() {
    assert_err(
        "(int('bad') +\n  1)",
        &[
            "Cannot convert 'bad' to int\n",
            "  (int('bad') +\n",
            "   ^~~~~~~~~~",
        ],
    );
}

#[test]
fn multiline_error_shows_correct_line() {
    assert_err(
        "(\n  1 +\n  int('bad') +\n  3\n)",
        &[
            "Cannot convert 'bad' to int\n",
            "    int('bad') +\n",
            "    ^~~~~~~~~~",
        ],
    );
}

// === TestImplicitLineContinuation ===

#[test]
fn multiline_addition() {
    let r = ParsedExpression::new("(\n  1 +\n  2 +\n  3\n)")
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap();
    assert_eq!(r.to_display_string(), "6");
}

#[test]
fn multiline_comparison() {
    let r = ParsedExpression::new("(\n  1 <\n  2\n)")
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap();
    assert_eq!(r.to_display_string(), "true");
}

#[test]
fn multiline_three_lines() {
    let r = ParsedExpression::new("(\n  'hello' +\n  ' ' +\n  'world'\n)")
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap();
    assert_eq!(r.to_display_string(), "hello world");
}

#[test]
fn multiline_error_shows_correct_line_v2() {
    assert_err(
        "(\n  1 +\n  int('bad') +\n  3\n)",
        &[
            "Cannot convert 'bad' to int\n",
            "    int('bad') +\n",
            "    ^~~~~~~~~~",
        ],
    );
}

#[test]
fn deeply_nested_multiline() {
    assert_err(
        "(\n  1 +\n  (2 + int('x'))\n)",
        &[
            "Cannot convert 'x' to int\n",
            "    (2 + int('x'))\n",
            "         ^~~~~~~~",
        ],
    );
}

#[test]
fn error_in_parentheses_multiline() {
    assert_err(
        "(\n  1 + int('bad')\n)",
        &[
            "Cannot convert 'bad' to int\n",
            "    1 + int('bad')\n",
            "        ^~~~~~~~~~",
        ],
    );
}

#[test]
fn error_in_list_multiline() {
    assert_err(
        "[\n  1,\n  int('bad'),\n  3\n]",
        &[
            "Cannot convert 'bad' to int\n",
            "    int('bad'),\n",
            "    ^~~~~~~~~~",
        ],
    );
}

#[test]
fn error_on_first_line_multiline() {
    assert_err(
        "(int('bad') +\n  1)",
        &[
            "Cannot convert 'bad' to int\n",
            "  (int('bad') +\n",
            "   ^~~~~~~~~~",
        ],
    );
}

// === Multiline success tests ===

#[test]
fn multiline_addition_works() {
    let r = ParsedExpression::new("1 +\n2")
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap();
    assert_eq!(r.to_display_string(), "3");
}

#[test]
fn multiline_comparison_works() {
    let r = ParsedExpression::new("1 <\n2")
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap();
    assert_eq!(r.to_display_string(), "true");
}

#[test]
fn multiline_three_lines_works() {
    let r = ParsedExpression::new("1 +\n2 +\n3")
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap();
    assert_eq!(r.to_display_string(), "6");
}

// ══════════════════════════════════════════════════════════════
// message_with_expr_prefix
// ══════════════════════════════════════════════════════════════

fn eval_err_obj(expr: &str) -> ExpressionError {
    ParsedExpression::new(expr)
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap_err()
}

fn eval_err_obj_with(expr: &str, st: &SymbolTable) -> ExpressionError {
    ParsedExpression::new(expr)
        .and_then(|p| p.evaluate(st))
        .unwrap_err()
}

#[test]
fn prefix_binop_type_error() {
    // Simulates: let x = Param.Frame + "oops"
    // The expression engine only sees: Param.Frame + "oops"
    let st = symtab! { "Param.Frame" => 42 };
    let err = eval_err_obj_with("Param.Frame + \"oops\"", &st);
    let prefixed = err.message_with_expr_prefix("x = ");

    // The prefix shifts the caret right by 4 ("x = ".len())
    assert!(
        prefixed.contains("x = Param.Frame + \"oops\""),
        "got:\n{prefixed}"
    );
    // The caret should point at the + operator, shifted by prefix
    // Without prefix: col 12 for the +
    // With prefix "x = ": col 16 for the +
    let lines: Vec<&str> = prefixed.lines().collect();
    let caret_line = lines.last().unwrap();
    let caret_pos = caret_line.find('^').unwrap();
    // "  " (2 indent) + "x = " (4 prefix) + "Param.Frame " (12) = 18
    assert_eq!(caret_pos, 18, "caret at wrong position in:\n{prefixed}");
}

#[test]
fn prefix_let_binding_style() {
    // Simulates: let result = 1 / 0
    let err = eval_err_obj("1 / 0");
    let prefixed = err.message_with_expr_prefix("result = ");
    assert!(prefixed.contains("result = 1 / 0"), "got:\n{prefixed}");
}

#[test]
fn prefix_single_caret() {
    // Error with a single-char span (just ^, no tildes)
    let err = eval_err_obj("xyz");
    let prefixed = err.message_with_expr_prefix("let v = ");
    assert!(prefixed.contains("let v = xyz"), "got:\n{prefixed}");
    let lines: Vec<&str> = prefixed.lines().collect();
    let caret_line = lines.last().unwrap();
    let caret_pos = caret_line.find('^').unwrap();
    // "  " (2) + "let v = " (8) + offset into "xyz"
    assert!(caret_pos >= 10, "caret at wrong position in:\n{prefixed}");
}

#[test]
fn prefix_no_context_falls_back() {
    // Error without expression context — prefix has no effect
    let err = ExpressionError::new("bare error");
    let prefixed = err.message_with_expr_prefix("ignored = ");
    assert_eq!(prefixed, "bare error");
}

#[test]
fn prefix_empty_string() {
    // Empty prefix — should produce same output as Display
    let err = eval_err_obj("1 + \"x\"");
    let normal = err.to_string();
    let prefixed = err.message_with_expr_prefix("");
    assert_eq!(prefixed, normal);
}

#[test]
fn prefix_preserves_tilde_span() {
    // The ~~~^~~~ pattern should be present and shifted
    let st = symtab! { "Param.X" => 42 };
    let err = eval_err_obj_with("Param.X + \"bad\"", &st);
    let prefixed = err.message_with_expr_prefix("val = ");
    // Should have tildes around the caret
    let lines: Vec<&str> = prefixed.lines().collect();
    let caret_line = lines.last().unwrap().trim();
    assert!(caret_line.contains('~'), "expected tildes in: {caret_line}");
    assert!(caret_line.contains('^'), "expected caret in: {caret_line}");
}

// ══════════════════════════════════════════════════════════════
// Tests ported from Python that were missing in Rust
// ══════════════════════════════════════════════════════════════

// --- TestErrorCaretPointers: operator_error_in_middle with symbol table ---

#[test]
fn operator_error_in_middle_with_symtab() {
    let st = symtab! { "Param.A" => 5, "Param.B" => "hello" };
    assert_err_with(
        "1 + (Param.A + Param.B) + 2",
        &st,
        &[
            "Cannot use '+' operator with int and string\n",
            "  1 + (Param.A + Param.B) + 2\n",
            "       ~~~~~~~~^~~~~~~~~",
        ],
    );
}

// --- TestErrorCaretPointers: index_out_of_bounds with symbol table ---

#[test]
fn index_out_of_bounds_with_symtab() {
    let mut st = SymbolTable::new();
    st.set(
        "Param.List",
        ExprValue::make_list(
            vec![ExprValue::Int(1), ExprValue::Int(2), ExprValue::Int(3)],
            ExprType::INT,
        )
        .unwrap(),
    )
    .unwrap();
    assert_err_with(
        "Param.List[10] + 1",
        &st,
        &[
            "Index 10 out of bounds for list of length 3\n",
            "  Param.List[10] + 1\n",
            "  ~~~~~~~~~~^~~~",
        ],
    );
}

// --- TestErrorCaretPointers: unknown_property_in_chain with path symbol table ---

#[test]
fn unknown_property_in_chain_with_path_symtab() {
    let mut st = SymbolTable::new();
    st.set(
        "Param.X",
        ExprValue::new_path("/test/file.exr", PathFormat::host()),
    )
    .unwrap();
    assert_err_with(
        "Param.X.name.unknown",
        &st,
        &[
            "Cannot access attribute 'unknown' on string\n",
            "  Param.X.name.unknown\n",
            "  ~~~~~~~~~~~~~^~~~~~~",
        ],
    );
}

// --- TestErrorCaretPointers: comprehension body matching Python expression ---

#[test]
fn error_in_comprehension_body_python() {
    assert_err(
        "[x + int('y') for x in [1,2,3]]",
        &[
            "Cannot convert 'y' to int\n",
            "  [x + int('y') for x in [1,2,3]]\n",
            "       ^~~~~~~~",
        ],
    );
}

// --- TestErrorCaretPointers: comprehension filter matching Python expression ---

#[test]
fn error_in_comprehension_filter_python() {
    assert_err(
        "[x for x in [1,2,3] if int('bad')]",
        &[
            "Cannot convert 'bad' to int\n",
            "  [x for x in [1,2,3] if int('bad')]\n",
            "                         ^~~~~~~~~~",
        ],
    );
}

// --- TestErrorCaretPointers: chained method error matching Python expression ---

#[test]
fn chained_method_error_python() {
    assert_err(
        "'a'.upper() + 'b'.split('')[0]",
        &[
            "split failed: empty separator\n",
            "  'a'.upper() + 'b'.split('')[0]\n",
            "                ~~~~^~~~~~~~~",
        ],
    );
}

// --- TestErrorCaretPointers: undefined dotted variable with suggestion ---

#[test]
fn undefined_dotted_variable_with_suggestion() {
    let mut st = SymbolTable::new();
    st.set(
        "Param.InputFile",
        ExprValue::new_path("/test/file.exr", PathFormat::Posix),
    )
    .unwrap();
    assert_err_with(
        "Param.InputFiel + 1",
        &st,
        &[
            "Undefined variable: 'Param.InputFiel'. Did you mean: Param.InputFile\n",
            "  Param.InputFiel + 1\n",
            "  ~~~~~~^~~~~~~~~",
        ],
    );
}

// --- Multi-line syntax errors ---
//
// A multi-line expression is parsed in the parser's parenthesized mode, so
// syntax errors describe the text as written and never mention a `)` the
// author didn't write (as they did when the expression was wrapped in `(...)`).

#[test]
fn multiline_missing_operator() {
    assert_err(
        "Param.A\nParam.B",
        &[
            "Syntax error: Unexpected token at the end of an expression\n",
            "  Param.B\n",
            "  ^~~~~",
        ],
    );
}

#[test]
fn multiline_stray_assignment() {
    assert_err(
        "x\n= 1",
        &[
            "Syntax error: Unexpected token at the end of an expression\n",
            "  = 1\n",
            "  ^",
        ],
    );
}

#[test]
fn multiline_unclosed_bracket() {
    // End of input is a zero-width error; the caret goes on the last line,
    // where the input ended, not on the first.
    assert_err(
        "[1,\n2",
        &[
            "Syntax error: unexpected EOF while parsing\n",
            "  2\n",
            "  ^",
        ],
    );
    assert_err(
        "{\n'a': 1,\n'b':",
        &[
            "Syntax error: unexpected EOF while parsing\n",
            "  'b':\n",
            "  ^~~~",
        ],
    );
}

#[test]
fn multiline_error_at_end_of_input_is_on_the_last_line() {
    assert_err(
        "1 +\n2 +\n3 +\n4 +",
        &["Syntax error: Expected an expression\n", "  4 +\n", "  ^~~"],
    );
}

#[test]
fn multiline_zero_width_error_mid_input_is_on_its_line() {
    // A zero-width error before the end of input underlines the line it is
    // on (here the middle line), not the first or the last.
    assert_err(
        "f'{\n1 :\nx",
        &[
            "Syntax error: f-string: newlines are not allowed in format specifiers when \
             using single quotes\n",
            "  1 :\n",
            "  ^~~",
        ],
    );
}

#[test]
fn multiline_zero_width_error_mid_line_underlines_its_whole_line() {
    // Here the zero-width error sits inside the first line, not at its end,
    // so the underline must still run to the end of that line.
    assert_err(
        "'\\u06'\n+ 1",
        &[
            "Syntax error: Got unexpected unicode\n",
            "  '\\u06'\n",
            "  ^~~~~~",
        ],
    );
}

#[test]
fn non_printable_character_is_named() {
    // ruff prints the character itself, which shows nothing for a
    // non-breaking space; it is named by code point, as CPython does. The
    // error spans the character's UTF-8 bytes, starting at byte 1.
    //
    // For U+00A0 (2 bytes) and U+200B (3 bytes) the underline is drawn one
    // column per byte (`^~`, `^~~`), though the character is one column wide
    // or less. Every multi-byte character is drawn that way, as in the Python
    // implementation (see superscript_digit_to_int_error). That width isn't
    // what this test is about, so only the caret's start is asserted here.
    for (expr, name, end, caret) in [
        ("a\u{a0}b", "U+00A0", 3, "   ^"),
        ("a\u{200b}b", "U+200B", 4, "   ^"),
        ("a\u{1b}b", "U+001B", 2, "   ^"),
    ] {
        let e = ParsedExpression::new(expr).unwrap_err();
        assert_eq!(
            e.message(),
            format!("Syntax error: invalid non-printable character {name}")
        );
        assert_eq!(
            (e.col_offset(), e.end_col_offset()),
            (Some(1), Some(end)),
            "{name}"
        );
        assert_err(
            expr,
            &[
                &format!("Syntax error: invalid non-printable character {name}\n"),
                &format!("  {expr}\n"),
                caret,
            ],
        );
    }
    // A one-byte character gets exactly one caret, with nothing after it.
    assert!(eval_err("a\u{1b}b").ends_with("\n   ^"));
    // A printable character is still shown as itself.
    assert_err(
        "a $ b",
        &[
            "Syntax error: Got unexpected token $\n",
            "  a $ b\n",
            "    ^",
        ],
    );
    assert!(eval_err("a $ b").ends_with("\n    ^"));
}

#[test]
fn zero_width_error_mid_last_line_underlines_to_the_end() {
    // No line break follows the error, so the underline runs to the end of
    // the input: the whole expression on one line, the last line otherwise.
    assert_err(
        "'\\u06' + 1",
        &[
            "Syntax error: Got unexpected unicode\n",
            "  '\\u06' + 1\n",
            "  ^~~~~~~~~~",
        ],
    );
    assert_err(
        "1 +\n'\\u06' + 1",
        &[
            "Syntax error: Got unexpected unicode\n",
            "  '\\u06' + 1\n",
            "  ^~~~~~~~~~",
        ],
    );
}

#[test]
fn zero_width_error_span_offsets() {
    // The raw span, which openjd-model passes on as a diagnostic span, ends at
    // the end of the error's own line, not of the last line.
    let e = ParsedExpression::new("'\\u06'\n+ 1\n+ 2").unwrap_err();
    assert_eq!((e.col_offset(), e.end_col_offset()), (Some(0), Some(6)));
}

#[test]
fn syntax_error_shows_keyword_attributes_as_written() {
    // Contextual keywords are renamed to placeholders before parsing; the
    // error must still show the text the author wrote, not `Param.af`.
    assert_err(
        "Param.if +",
        &[
            "Syntax error: Expected an expression\n",
            "  Param.if +\n",
            "  ^~~~~~~~~~",
        ],
    );
    assert_err(
        "X.is + Y.as +",
        &[
            "Syntax error: Expected an expression\n",
            "  X.is + Y.as +\n",
            "  ^~~~~~~~~~~~~",
        ],
    );
    assert_err(
        "Param.if\n + Param.class +",
        &[
            "Syntax error: Expected an expression\n",
            "   + Param.class +\n",
            "  ^~~~~~~~~~~~~~~~",
        ],
    );
}

#[test]
fn multiline_format_string_caret_on_its_line() {
    // FormatString spans are offsets into the format string itself, which
    // was never wrapped; the caret must start at the `{{` on line 2.
    let err = FormatString::new("line1\n{{ 1 + }}").unwrap_err();
    assert_eq!(
        err.to_string(),
        "Failed to parse interpolation expression at [6, 15]. Reason: Syntax error: \
         Expected an expression\n  {{ 1 + }}\n  ^~~~~~~~~"
    );
}

#[test]
fn multiline_keyword_attributes_resolve() {
    let mut st = SymbolTable::new();
    st.set("Param.if", 2i64).unwrap();
    st.set("Param.class", 3i64).unwrap();
    let v = ParsedExpression::new("Param.if\n  * Param.class")
        .unwrap()
        .evaluate(&st)
        .unwrap();
    assert_eq!(v.to_display_string(), "6");
}

// --- TestMultiLineExpressions: type error variants matching Python ---
//
// The caret sits on the operator, as on a single line and as in the original
// pure-Python implementation, not one byte to its right. Multi-line
// expressions are parsed in the parser's parenthesized mode, which adds no
// offset shift for the caret computation to undo.

#[test]
fn multiline_type_error_in_parens() {
    assert_err(
        "(\n  1 + 'x'\n)",
        &[
            "Cannot use '+' operator with int and string\n",
            "    1 + 'x'\n",
            "    ~~^~~~~",
        ],
    );
}

#[test]
fn multiline_type_error_in_list() {
    assert_err(
        "[\n  1,\n  2 + 'x',\n  3\n]",
        &[
            "Cannot use '+' operator with int and string\n",
            "    2 + 'x',\n",
            "    ~~^~~~~",
        ],
    );
}

#[test]
fn multiline_type_error_on_first_line() {
    assert_err(
        "1 + 'x' + (\n2)",
        &[
            "Cannot use '+' operator with int and string\n",
            "  1 + 'x' + (\n",
            "  ~~^~~~~",
        ],
    );
}

#[test]
fn multiline_type_error_deeply_nested() {
    assert_err(
        "(\n  [\n    1 + 'x'\n  ]\n)",
        &[
            "Cannot use '+' operator with int and string\n",
            "      1 + 'x'\n",
            "      ~~^~~~~",
        ],
    );
}

// --- TestImplicitLineContinuation: bare multiline error ---

#[test]
fn bare_multiline_error_shows_correct_line() {
    assert_err(
        "1 +\n'x'",
        &[
            "Cannot use '+' operator with int and string\n",
            "  1 +\n",
            "  ~~^",
        ],
    );
}

// === Unified caret rendering across all three sites ===
// `Display for ExpressionError`, `message_with_expr_prefix`, and the
// if/else both-branches-fail renderer all share `write_caret_line`.
// These tests pin the exact output so a regression in any one of them
// shows up immediately.

#[test]
fn ifelse_both_branches_fail_exact_caret_format() {
    // Full multi-line assertion (AGENTS.md standard) — pins the exact
    // layout produced by the shared `write_caret_line` helper so a
    // regression in any of the three caret-rendering sites is caught
    // immediately.
    let mut st = SymbolTable::new();
    st.set("cond", ExprValue::unresolved(ExprType::BOOL))
        .unwrap();
    st.set("X", ExprValue::unresolved(ExprType::INT)).unwrap();
    st.set("Y", ExprValue::unresolved(ExprType::PATH)).unwrap();
    let e = eval_err_with("X + 'a' if cond else Y * 'b'", &st);
    let expected = "\
Both branches fail in the if/else:
  if-branch: Cannot use '+' operator with int and string
  X + 'a' if cond else Y * 'b'
  ~~^~~~~
  else-branch: Cannot use '*' operator with path and string
  X + 'a' if cond else Y * 'b'
                       ~~^~~~~
  X + 'a' if cond else Y * 'b'
  ^~~~~~~~~~~~~~~~~~~~~~~~~~~~";
    assert_eq!(e, expected);
}

#[test]
fn format_string_parse_error_carries_caret() {
    // parse_segments routes through with_span so the error includes
    // the raw format-string source and a caret over the failing {{...}}.
    let err = FormatString::new("hello {{ 1 + }} world").unwrap_err();
    let expected = "\
Failed to parse interpolation expression at [6, 15]. Reason: Syntax error: Expected an expression
  hello {{ 1 + }} world
        ^~~~~~~~~";
    assert_eq!(err.to_string(), expected);
}

#[test]
fn format_string_unclosed_interpolation_carries_caret() {
    let err = FormatString::new("prefix {{unclosed").unwrap_err();
    let expected = "\
Failed to parse interpolation expression at [7, 17]. Reason: Braces mismatch.
  prefix {{unclosed
         ^~";
    assert_eq!(err.to_string(), expected);
}

#[test]
fn range_expr_parse_error_carries_caret() {
    // A parse failure inside range_expr() surfaces with the outer call
    // expression as the source line and a caret spanning the whole call.
    // The range-internal position is captured in the message itself
    // ("Expected integer in '1-xx,5'"), and the outer caret tells the
    // user which expression node triggered the failure.
    let err = eval_err("range_expr('1-xx,5')");
    let expected = "\
Expected integer in '1-xx,5'
  range_expr('1-xx,5')
  ^~~~~~~~~~~~~~~~~~~~";
    assert_eq!(err, expected);
}

#[test]
fn range_expr_parse_error_has_parse_error_kind() {
    // Range expression syntax errors carry the ParseError kind, not Other, so
    // callers can classify them programmatically.
    let err = ParsedExpression::new("range_expr('1-xx,5')")
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap_err();
    assert!(
        matches!(err.kind(), ExpressionErrorKind::ParseError(_)),
        "expected ParseError kind, got {:?}",
        err.kind()
    );
}

// === List comprehension filter must be boolean ===

#[test]
fn listcomp_filter_int_is_error() {
    assert_err(
        "[x for x in [1, 2, 3] if x]",
        &[
            "List comprehension filter must be a boolean, got int\n",
            "  [x for x in [1, 2, 3] if x]\n",
            "                           ^",
        ],
    );
}

#[test]
fn listcomp_filter_string_is_error() {
    assert_err(
        "[x for x in ['a', 'b', 'c'] if x]",
        &[
            "List comprehension filter must be a boolean, got string\n",
            "  [x for x in ['a', 'b', 'c'] if x]\n",
            "                                 ^",
        ],
    );
}

#[test]
fn listcomp_filter_float_is_error() {
    assert_err(
        "[x for x in [1.0, 2.0] if x]",
        &[
            "List comprehension filter must be a boolean, got float\n",
            "  [x for x in [1.0, 2.0] if x]\n",
            "                            ^",
        ],
    );
}

#[test]
fn listcomp_filter_bool_happy_path() {
    // [x for x in [1, 2, 3] if x > 1] should work fine
    let r = openjd_expr::ParsedExpression::new("[x for x in [1, 2, 3] if x > 1]")
        .and_then(|p| p.evaluate(&openjd_expr::SymbolTable::new()))
        .unwrap();
    assert_eq!(r.to_display_string(), "[2, 3]");
}

#[test]
fn listcomp_no_filter_happy_path() {
    let r = openjd_expr::ParsedExpression::new("[x for x in [1, 2, 3]]")
        .and_then(|p| p.evaluate(&openjd_expr::SymbolTable::new()))
        .unwrap();
    assert_eq!(r.to_display_string(), "[1, 2, 3]");
}

#[test]
fn ifelse_both_branches_fail_has_sub_errors() {
    let mut st = SymbolTable::new();
    st.set("cond", ExprValue::unresolved(ExprType::BOOL))
        .unwrap();
    st.set("X", ExprValue::unresolved(ExprType::INT)).unwrap();
    st.set("Y", ExprValue::unresolved(ExprType::PATH)).unwrap();
    let err = ParsedExpression::new("X + 'a' if cond else Y * 'b'")
        .and_then(|p| p.evaluate(&st))
        .unwrap_err();
    assert_eq!(err.sub_errors().len(), 2);
    // if-branch error
    let if_err = &err.sub_errors()[0];
    assert_eq!(
        if_err.message(),
        "Cannot use '+' operator with int and string"
    );
    assert!(if_err.col_offset().is_some());
    assert!(if_err.end_col_offset().is_some());
    // else-branch error
    let else_err = &err.sub_errors()[1];
    assert_eq!(
        else_err.message(),
        "Cannot use '*' operator with path and string"
    );
    assert!(else_err.col_offset().is_some());
    assert!(else_err.end_col_offset().is_some());
}

#[test]
fn format_string_validation_carries_expression_error_with_sub_errors() {
    let mut st = SymbolTable::new();
    st.set("cond", ExprValue::unresolved(ExprType::BOOL))
        .unwrap();
    st.set("X", ExprValue::unresolved(ExprType::INT)).unwrap();
    st.set("Y", ExprValue::unresolved(ExprType::PATH)).unwrap();
    let fs = FormatString::new("{{X + 'a' if cond else Y * 'b'}}").unwrap();
    let lib = FunctionLibrary::for_profile(&ExprProfile::current());
    let err = fs
        .validate_expressions(&st, &FormatStringOptions::new().with_library(&*lib))
        .unwrap_err();
    assert_eq!(err.start, 0);
    assert_eq!(err.end, 32);
    let expr_err = err
        .expression_error
        .as_ref()
        .expect("expression_error should be Some");
    assert_eq!(expr_err.sub_errors().len(), 2);
    // Sub-error messages may differ from direct evaluation due to
    // unresolved type handling in format string validation
    assert!(!expr_err.sub_errors()[0].message().is_empty());
    assert!(!expr_err.sub_errors()[1].message().is_empty());
    // Each sub-error has span info
    assert!(expr_err.sub_errors()[0].col_offset().is_some());
    assert!(expr_err.sub_errors()[1].col_offset().is_some());
}

#[test]
fn simple_error_has_no_sub_errors() {
    let st = SymbolTable::new();
    let err = ParsedExpression::new("Param.Undefined")
        .and_then(|p| p.evaluate(&st))
        .unwrap_err();
    assert!(err.sub_errors().is_empty());
}

// === Membership type mismatch points at the whole comparison ===

#[test]
fn membership_type_mismatch_caret_spans_comparison() {
    assert_err(
        "'a' in [1, 2]",
        &[
            "Cannot use 'in' operator: item of type string is not compatible with the element type int of list[int]\n",
            "  'a' in [1, 2]\n",
            "  ^~~~~~~~~~~~~",
        ],
    );
}

#[test]
fn membership_type_mismatch_caret_inside_larger_expression() {
    assert_err(
        "1 + int('a' in [1, 2])",
        &[
            "Cannot use 'in' operator: item of type string is not compatible with the element type int of list[int]\n",
            "  1 + int('a' in [1, 2])\n",
            "          ^~~~~~~~~~~~~",
        ],
    );
}

// === Type nesting depth ===

/// A symbol table with `X`, an unresolved list type at `MAX_TYPE_DEPTH`,
/// and `C`, an unresolved bool.
fn type_at_the_limit() -> SymbolTable {
    let mut t = ExprType::INT;
    for _ in 1..MAX_TYPE_DEPTH {
        t = ExprType::list(t).unwrap();
    }
    let mut st = SymbolTable::new();
    st.set("X", ExprValue::unresolved(t)).unwrap();
    st.set("C", ExprValue::unresolved(ExprType::BOOL)).unwrap();
    st
}

/// The whole error, compared exactly: a caret on the wrong node or one
/// character too long fails.
fn assert_err_exact(expr: &str, st: &SymbolTable, expected: &[&str]) {
    let e = eval_err_with(expr, st);
    assert_eq!(e, expected.concat());
}

#[test]
fn type_too_deep_points_at_the_list() {
    assert_err_exact(
        "1 + len([X])",
        &type_at_the_limit(),
        &[
            "Type nesting depth exceeded limit (64)\n",
            "  1 + len([X])\n",
            "          ^~~",
        ],
    );
}

#[test]
fn type_too_deep_in_a_conditional_branch() {
    // The else branch, so the caret can't be mistaken for one over the
    // whole conditional.
    assert_err_exact(
        "1 if C else [X]",
        &type_at_the_limit(),
        &[
            "Type nesting depth exceeded limit (64)\n",
            "  1 if C else [X]\n",
            "              ^~~",
        ],
    );
}

#[test]
fn type_too_deep_in_a_boolean_operand() {
    assert_err_exact(
        "C and [X]",
        &type_at_the_limit(),
        &[
            "Type nesting depth exceeded limit (64)\n",
            "  C and [X]\n",
            "        ^~~",
        ],
    );
}

#[test]
fn type_too_deep_in_a_comprehension_body() {
    assert_err_exact(
        "[[X] for x in [1, 2] if C]",
        &type_at_the_limit(),
        &[
            "Type nesting depth exceeded limit (64)\n",
            "  [[X] for x in [1, 2] if C]\n",
            "   ^~~",
        ],
    );
}

/// A unary operator that fails at run time puts the caret on the whole
/// operation, not on its operand.
#[test]
fn unary_minus_overflow_points_at_the_operation() {
    let mut st = SymbolTable::new();
    st.set("Param.X", ExprValue::Int(i64::MIN)).unwrap();
    assert_err_exact(
        "1 + -Param.X",
        &st,
        &[
            "Integer overflow: result is outside the 64-bit signed range\n",
            "  1 + -Param.X\n",
            "      ^~~~~~~~",
        ],
    );
}

// === Which errors static type checking reports from a skippable part ===

#[test]
fn a_name_budget_or_type_depth_error_is_reported_from_a_skippable_part_at_any_depth() {
    use openjd_expr::error::ExpressionErrorKind as K;
    let reported = [
        K::UndefinedVariable {
            name: "Param.X".into(),
            suggestion: String::new(),
        },
        K::UnknownFunction { name: "f".into() },
        K::UnknownMember {
            message: "m".into(),
        },
        K::MemoryLimitExceeded { used: 2, limit: 1 },
        K::OperationLimitExceeded { count: 2, limit: 1 },
        K::TypeTooDeep { limit: 64 },
    ];
    let absorbed = [
        ExpressionError::type_error("t"),
        ExpressionError::division_by_zero("Division"),
        ExpressionError::integer_overflow(),
        ExpressionError::index_out_of_bounds("i"),
        ExpressionError::expression_too_deep(2, 1),
        ExpressionError::explicit_fail("x"),
        ExpressionError::parse_error("p"),
        ExpressionError::new("other"),
    ];
    for kind in reported {
        let e = ExpressionError::from_kind(kind);
        let in_compound = ExpressionError::new("both").with_sub_errors(vec![
            ExpressionError::type_error("t"),
            ExpressionError::new("inner").with_sub_errors(vec![e.clone()]),
        ]);
        assert!(e.is_reported_in_skippable_part(), "{e}");
        assert!(
            in_compound.is_reported_in_skippable_part(),
            "{e} in a sub-error"
        );
    }
    for e in absorbed {
        let in_compound = ExpressionError::new("both").with_sub_errors(vec![e.clone()]);
        assert!(!e.is_reported_in_skippable_part(), "{e}");
        assert!(
            !in_compound.is_reported_in_skippable_part(),
            "{e} in a sub-error"
        );
    }
}

/// An attribute path whose root is undefined is reported as the whole
/// dotted path, not as its root.
#[test]
fn an_undefined_dotted_path_is_reported_whole() {
    let err = openjd_expr::ParsedExpression::new("Nope.attr")
        .unwrap()
        .evaluate(&openjd_expr::SymbolTable::new())
        .unwrap_err();
    assert!(
        matches!(err.kind(), openjd_expr::ExpressionErrorKind::UndefinedVariable { name, .. } if name == "Nope.attr"),
        "{err}"
    );
}
