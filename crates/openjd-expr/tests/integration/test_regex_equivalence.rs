// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! The built-in regex functions search with `regex_automata::meta::Regex`
//! without the bounded backtracker, and run their own search loops. These
//! tests compare every result and error with what the same functions
//! compute with `regex::Regex`'s `captures`, `captures_iter`, `find_iter`,
//! `replace_all` and `split`/`splitn`, over a generated corpus of portable
//! patterns and haystacks and over hand-picked cases.

use openjd_expr::{ExprValue, ParsedExpression, SymbolTable};

/// What a built-in returns, computed with `regex::Regex`, or `None` when
/// the built-in must fail (the pattern is outside the dialect or doesn't
/// compile), with the error left to `expected_error`.
fn reference(function: &str, s: &str, p: &str, r: &str, maxsplit: Option<i64>) -> String {
    let compiled = if function == "re_match" {
        format!("^(?:{p})")
    } else {
        p.to_string()
    };
    let re = regex::RegexBuilder::new(&compiled)
        .size_limit(1 << 20)
        .build()
        .unwrap();
    let group = |c: &regex::Captures, i: usize| c.get(i).map_or("", |m| m.as_str()).to_string();
    let list = |items: Vec<String>| {
        ExprValue::make_list(
            items.into_iter().map(ExprValue::String).collect(),
            openjd_expr::ExprType::STRING,
        )
        .unwrap()
    };
    let value = match function {
        "re_match" | "re_search" => match re.captures(s) {
            None => ExprValue::Null,
            Some(c) => list((0..c.len()).map(|i| group(&c, i)).collect()),
        },
        "re_findall" => match re.captures_len() - 1 {
            0 => list(re.find_iter(s).map(|m| m.as_str().to_string()).collect()),
            1 => list(re.captures_iter(s).map(|c| group(&c, 1)).collect()),
            n => ExprValue::make_list(
                re.captures_iter(s)
                    .map(|c| list((1..=n).map(|i| group(&c, i)).collect()))
                    .collect(),
                openjd_expr::ExprType::list(openjd_expr::ExprType::STRING).unwrap(),
            )
            .unwrap(),
        },
        "re_sub" => ExprValue::String(re.replace_all(s, regex::NoExpand(r)).into_owned()),
        "re_split" => list(match maxsplit {
            Some(n) if n < 0 => vec![s.to_string()],
            Some(n) if n > 0 => re
                .splitn(s, usize::try_from(n).unwrap() + 1)
                .map(str::to_string)
                .collect(),
            _ => re.split(s).map(str::to_string).collect(),
        }),
        _ => unreachable!(),
    };
    value.to_display_string()
}

/// Evaluate `function` on `S`, `P` (and `R` or the split limit).
fn builtin(
    function: &str,
    s: &str,
    p: &str,
    r: &str,
    maxsplit: Option<i64>,
) -> Result<String, String> {
    let mut st = SymbolTable::new();
    st.set("S", s).unwrap();
    st.set("P", p).unwrap();
    st.set("R", r).unwrap();
    let expr = match (function, maxsplit) {
        ("re_sub", _) => "re_sub(S, P, R)".to_string(),
        ("re_split", Some(n)) => format!("re_split(S, P, {n})"),
        (f, _) => format!("{f}(S, P)"),
    };
    ParsedExpression::new(&expr)
        .and_then(|e| e.evaluate(&st))
        .map(|v| v.to_display_string())
        .map_err(|e| e.message().to_string())
}

/// A small deterministic generator.
struct Lcg(u64);
impl Lcg {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 11) % n
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[usize::try_from(self.below(xs.len() as u64)).unwrap()]
    }
}

const ATOMS: &[&str] = &[
    "a",
    "b",
    "é",
    "ß",
    "K",
    "\u{212A}",
    "日",
    "😀",
    ".",
    r"\d",
    r"\D",
    r"\w",
    r"\W",
    r"\s",
    r"\S",
    "[a-z]",
    "[^0-9]",
    "[A-Z_]",
    r"[\w\W]",
    r"\p{L}",
    r"\pN",
    r"\P{Greek}",
    "^",
    "$",
    r"\b",
    r"\B",
    "(?:)",
    r"\.",
    r"\x41",
    r"\u{3b1}",
    r"\n",
    "(?m)",
    "(?s)",
    "(?i)",
    "(?-i)",
];
const SUBJECTS: &[&str] = &[
    "",
    "abba 123",
    "αβΓ_9 ß ẞ",
    "\nabc\n",
    "zzzzzz",
    "KkK\u{212A}",
    "a_b-c.d",
    "日本😀x",
    "aaaaaaaaaaaaaaaaaaaa",
    "a\r\nb",
    " \t ",
    "x-y-z",
    "é😀é",
];

fn generate(rng: &mut Lcg, depth: usize) -> String {
    if depth == 0 || rng.below(4) == 0 {
        return rng.pick(ATOMS).to_string();
    }
    let a = generate(rng, depth - 1);
    match rng.below(15) {
        0 => format!("(?:{a})*"),
        1 => format!("(?:{a})+?"),
        2 => format!("(?:{a})?"),
        3 => format!("(?:{a}){{{},{}}}", rng.below(3), 2 + rng.below(4)),
        4 => format!("(?i:{a})"),
        5 => format!("(?:{a}|{})", generate(rng, depth - 1)),
        6 | 7 => format!("{a}{}", generate(rng, depth - 1)),
        8 | 9 => format!("({a})"),
        10 => format!("(?P<g{}>{a})", rng.below(9)),
        11 => format!("({a})*"),
        12 => format!("({a}|)"),
        13 if rng.below(2) == 0 => format!("({a}){{0}}"),
        _ => format!("(?-i:{a})"),
    }
}

fn check(function: &str, s: &str, p: &str, r: &str, maxsplit: Option<i64>) -> bool {
    let compiled = if function == "re_match" {
        format!("^(?:{p})")
    } else {
        p.to_string()
    };
    let compiles = regex::RegexBuilder::new(&compiled)
        .size_limit(1 << 20)
        .build()
        .is_ok();
    match builtin(function, s, p, r, maxsplit) {
        Ok(got) => {
            assert!(
                compiles,
                "{function}({s:?}, {p:?}) succeeded where regex fails to compile"
            );
            assert_eq!(
                got,
                reference(function, s, p, r, maxsplit),
                "{function}({s:?}, {p:?}, {r:?}, {maxsplit:?})"
            );
            true
        }
        // Validation errors are the same either way: they come before the
        // compile. A compile error must read as the regex crate's.
        Err(e) => {
            let dialect = e.starts_with("Unsupported")
                || e.starts_with("Invalid regex pattern")
                || e.starts_with("Empty");
            match regex::RegexBuilder::new(&compiled)
                .size_limit(1 << 20)
                .build()
            {
                Err(re) if !dialect => {
                    assert_eq!(e, format!("Invalid regex: {re}"), "{function}({p:?})")
                }
                Err(_) => {}
                Ok(_) => assert!(
                    dialect,
                    "{function}({s:?}, {p:?}) failed where regex compiles: {e}"
                ),
            }
            false
        }
    }
}

#[test]
fn builtins_match_the_regex_crate_on_a_generated_corpus() {
    let mut rng = Lcg(0x5eed_0644);
    let mut compared = 0;
    for _ in 0..600 {
        let depth = 1 + usize::try_from(rng.below(4)).unwrap();
        let p = generate(&mut rng, depth);
        let s = rng.pick(SUBJECTS);
        let r = rng.pick(&["", "X", "-", "é"]);
        let maxsplit = [None, Some(-1), Some(0), Some(1), Some(2), Some(5)]
            [usize::try_from(rng.below(6)).unwrap()];
        for f in ["re_match", "re_search", "re_findall", "re_sub", "re_split"] {
            compared += usize::from(check(f, s, &p, r, maxsplit));
        }
    }
    assert!(compared > 2000, "{compared} results compared");
}

#[test]
fn builtins_match_the_regex_crate_on_chosen_cases() {
    let cases: &[(&str, &str)] = &[
        // Empty matches, including between the bytes of a multi-byte character.
        ("(?:)", "é😀é"),
        ("a*", "baaab"),
        ("(a*)", "baaab"),
        ("(a|)", "aba"),
        (r"\b", "ab cd"),
        (r"\B", "日本"),
        ("(x*y)?", "xxxx"),
        ("(?:)", ""),
        ("(?:)", "é"),
        // Named and numbered captures, optional groups that don't take part.
        ("(?P<year>\\d{4})-(\\d{2})", "on 2024-06 and 1999-12"),
        ("(a)|(b)", "ab"),
        ("((a)(b)?)", "aab"),
        // Unicode classes, case folding and boundaries.
        (r"(\w+)", "αβ γδ"),
        ("(?i)(k)", "K\u{212A}k"),
        ("([α-ω]+)", "abc αβγ def"),
        // Early matches and near misses.
        ("(ab)+c", "ababababx ababc"),
        (&"(a)".repeat(40), &"a".repeat(39)),
        ("(a+)+b", "aaaaaaaaaaaaaaaaaaaaaaaaac"),
        // Anchors and line modes.
        ("(?m)^(\\w)", "ab\ncd"),
        // A group repeated `{0}` still counts.
        ("(x){0}(b)", "b"),
        ("(x){0}(a)(b)", "ab"),
        ("(a)(?:(x)){0}(b)", "ab"),
        ("(?P<n>x){0}(b)", "ab"),
        ("(a)(x){0,0}", "aa"),
        ("$", "a\nb\n"),
        ("(?s)(.)", "\n"),
    ];
    for &(p, s) in cases {
        for f in ["re_match", "re_search", "re_findall", "re_sub", "re_split"] {
            for maxsplit in [None, Some(-1), Some(0), Some(1), Some(2), Some(100)] {
                if f != "re_split" && maxsplit.is_some() {
                    continue;
                }
                assert!(check(f, s, p, "<>", maxsplit), "{f}({s:?}, {p:?}) failed");
            }
        }
    }
}

/// The errors a built-in reports keep their order: argument types, then
/// (for `re_sub`) the replacement, then validation, then the compile, then
/// the search's budget.
#[test]
fn builtin_regex_errors_and_their_precedence() {
    let err = |expr: &str| {
        ParsedExpression::new(expr)
            .and_then(|e| e.evaluate(&SymbolTable::new()))
            .unwrap_err()
            .message()
            .to_string()
    };
    assert_eq!(
        err("re_search('a', '')"),
        "Empty regex pattern is not allowed"
    );
    assert_eq!(
        err(r"re_search('a', 'a\\Z')"),
        "Unsupported regex feature: end-of-string anchor \\Z"
    );
    let too_big = "re_search('a', '(?:a{1000}){1000}')";
    assert_eq!(
        err(too_big),
        format!(
            "Invalid regex: {}",
            regex::RegexBuilder::new("(?:a{1000}){1000}")
                .size_limit(1 << 20)
                .build()
                .unwrap_err()
        )
    );
    assert_eq!(
        err("re_sub('a', '(?:a{1000}){1000}', '\\\\1')"),
        "Group references in replacement strings are not supported"
    );
    assert_eq!(
        err("re_sub('a', '(?:a{1000}){1000}', 'x')"),
        err(too_big).replace("re_search", "re_sub")
    );
    assert_eq!(
        err("re_sub('a', 'a', '\\\\1')"),
        "Group references in replacement strings are not supported"
    );
}
