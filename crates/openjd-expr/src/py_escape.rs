// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Python string-literal rendering, shared by `repr_py` (Expression Language
//! §2.2.6) and `ExprValue::repr_python`, so the two cannot disagree about how a
//! value is spelled.
//!
//! Sibling of [`crate::json_escape`], kept separate because Python picks its
//! delimiter per value and keeps printable non-ASCII verbatim, while JSON always
//! quotes with `"` and escapes all non-ASCII. `repr_pwsh` is a third scheme and
//! stays in `functions::repr`.
//!
//! The printability rule reads
//! [`NONPRINTABLE`][crate::functions::unicode_tables::NONPRINTABLE], generated
//! from the same pinned CPython as every other Python-parity table in the crate,
//! so `repr_py` and `str.isalpha` can never answer from different Unicode
//! versions. The same rule is public as [`is_printable`], which openjd-model's
//! attachment-label rule uses, so regenerating the table changes which labels
//! it accepts too.

use crate::functions::unicode_tables::{in_table, NONPRINTABLE};
use std::fmt::Write;

/// Write `value` as a Python string literal, matching CPython's `repr` of a `str`.
///
/// The output always parses back as a Python literal equal to `value`, for every
/// Unicode scalar value. Byte equality with a *particular* CPython also needs
/// that CPython's Unicode version to match the crate's; see [`is_non_printable`].
///
/// ```text
/// hello  -> 'hello'      it's      -> "it's"
/// a<LF>b -> 'a\nb'       a<NBSP>b  -> 'a\xa0b'
/// ```
pub(crate) fn write_py_string_literal(value: &str, buf: &mut String) {
    let quote = select_quote(value);
    buf.push(quote);
    for c in value.chars() {
        match c {
            // Delimiter and backslash first, as CPython does, so a later arm
            // cannot re-escape either.
            '\\' => buf.push_str("\\\\"),
            c if c == quote => {
                buf.push('\\');
                buf.push(c);
            }
            '\n' => buf.push_str("\\n"),
            '\r' => buf.push_str("\\r"),
            '\t' => buf.push_str("\\t"),
            c if is_non_printable(c) => write_escaped_code_point(c, buf),
            c => buf.push(c),
        }
    }
    buf.push(quote);
}

/// [`write_py_string_literal`] for callers that build their output with
/// `format!` rather than into a shared buffer.
pub(crate) fn py_string_literal(value: &str) -> String {
    let mut buf = String::new();
    write_py_string_literal(value, &mut buf);
    buf
}

/// CPython prefers `'`, switching to `"` only to avoid escaping an embedded
/// `'`. A value holding both quote characters keeps `'` and escapes it.
fn select_quote(value: &str) -> char {
    let mut has_single = false;
    let mut has_double = false;
    for c in value.chars() {
        match c {
            '\'' => has_single = true,
            '"' => has_double = true,
            _ => {}
        }
    }
    if has_single && !has_double {
        '"'
    } else {
        '\''
    }
}

/// `Py_UNICODE_ISPRINTABLE` inverted: not printable when the general category is
/// `C*` or `Z*`, except `U+0020`.
///
/// Below `U+0080` the answer is fixed for all time, so that range is decided
/// arithmetically and skips the table lookup. [`is_printable`] is its public
/// negation.
pub(crate) fn is_non_printable(c: char) -> bool {
    if c.is_ascii() {
        return (c as u32) < 0x20 || c == '\x7f';
    }
    in_table(NONPRINTABLE, c)
}

/// Whether `c` is printable, as Python's `str.isprintable` answers for a
/// one-character string: every character except those of the Unicode general
/// categories `C*` (control `Cc`, format `Cf`, private use `Co` and unassigned
/// `Cn`; no `char` is a surrogate, `Cs`) and `Z*` (separators `Zs`, `Zl` and
/// `Zp`), with U+0020 SPACE printable.
///
/// The categories are those of Unicode 16.0.0, the version the crate's
/// generated Unicode tables are pinned to (`UNICODE_VERSION`, which a unit test
/// asserts), so the answer can change only when the tables are regenerated.
/// `repr_py` and [`ExprValue::repr_python`] write a character other than a
/// quote, a backslash, `\n`, `\r` and `\t` as a numeric escape exactly when
/// it is not printable.
///
/// ```
/// use openjd_expr::is_printable;
///
/// assert!(is_printable('a'));
/// assert!(is_printable(' '));
/// assert!(!is_printable('\u{a0}')); // NO-BREAK SPACE, Zs
/// assert!(!is_printable('\u{200b}')); // ZERO WIDTH SPACE, Cf
/// ```
///
/// [`ExprValue::repr_python`]: crate::ExprValue::repr_python
#[must_use]
pub fn is_printable(c: char) -> bool {
    !is_non_printable(c)
}

/// Write `c` as CPython's numeric escape, narrowest form that fits. The widest,
/// `\UNNNNNNNN`, needs four input bytes, so the worst ratio is `\x00`'s
/// four-for-one, under `functions::repr`'s `MAX_ESCAPE_EXPANSION` of 6.
fn write_escaped_code_point(c: char, buf: &mut String) {
    let cp = c as u32;
    if cp <= 0xff {
        let _ = write!(buf, "\\x{cp:02x}");
    } else if cp <= 0xffff {
        let _ = write!(buf, "\\u{cp:04x}");
    } else {
        let _ = write!(buf, "\\U{cp:08x}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(value: &str) -> String {
        let mut buf = String::new();
        write_py_string_literal(value, &mut buf);
        buf
    }

    // ── Delimiter selection ──
    //
    // Every expectation in this module was read out of CPython and agrees with
    // 3.11.12, 3.12.10, 3.13.7 and 3.14.0b4.

    #[test]
    fn plain_value_uses_single_quotes() {
        assert_eq!(lit("hello"), "'hello'");
    }

    #[test]
    fn empty_value_uses_single_quotes() {
        assert_eq!(lit(""), "''");
    }

    #[test]
    fn embedded_single_quote_switches_the_delimiter() {
        assert_eq!(lit("it's"), "\"it's\"");
    }

    #[test]
    fn embedded_double_quote_keeps_single_quotes_unescaped() {
        assert_eq!(lit("say \"hi\""), "'say \"hi\"'");
    }

    #[test]
    fn both_quotes_keep_single_quotes_and_escape_them() {
        assert_eq!(lit("it's a \"x\""), "'it\\'s a \"x\"'");
    }

    #[test]
    fn double_quote_is_not_escaped_under_single_quotes() {
        assert_eq!(lit("\"x\""), "'\"x\"'");
    }

    #[test]
    fn single_quote_is_not_escaped_under_double_quotes() {
        assert_eq!(lit("'"), "\"'\"");
    }

    // ── Backslash ──

    #[test]
    fn backslash_doubles() {
        assert_eq!(lit("a\\b"), "'a\\\\b'");
    }

    #[test]
    fn trailing_backslash_doubles() {
        assert_eq!(lit("a\\"), "'a\\\\'");
    }

    #[test]
    fn backslash_before_a_quote_does_not_escape_the_delimiter_twice() {
        // Input is a backslash then a quote. The quote flips the delimiter to
        // `"`, so only the backslash is escaped.
        assert_eq!(lit("\\'"), "\"\\\\'\"");
    }

    // ── Named control escapes ──

    #[test]
    fn newline_escapes() {
        assert_eq!(lit("hello\nworld"), "'hello\\nworld'");
    }

    #[test]
    fn carriage_return_escapes() {
        assert_eq!(lit("a\rb"), "'a\\rb'");
    }

    #[test]
    fn crlf_escapes_both() {
        assert_eq!(lit("a\r\nb"), "'a\\r\\nb'");
    }

    #[test]
    fn tab_escapes() {
        assert_eq!(lit("a\tb"), "'a\\tb'");
    }

    // ── Numeric control escapes ──

    #[test]
    fn nul_escapes_as_hex() {
        assert_eq!(lit("a\u{0}b"), "'a\\x00b'");
    }

    #[test]
    fn escape_char_escapes_as_hex() {
        assert_eq!(lit("a\u{1b}b"), "'a\\x1bb'");
    }

    #[test]
    fn delete_escapes_as_hex() {
        assert_eq!(lit("a\u{7f}b"), "'a\\x7fb'");
    }

    #[test]
    fn vertical_tab_and_form_feed_escape_as_hex() {
        // CPython has no `\v` or `\f` in `repr`, unlike JSON's `\f`.
        assert_eq!(lit("a\u{b}\u{c}b"), "'a\\x0b\\x0cb'");
    }

    #[test]
    fn every_ascii_control_escapes_and_no_printable_ascii_does() {
        for cp in 0u32..0x80 {
            let c = char::from_u32(cp).unwrap();
            let out = lit(&c.to_string());
            let escaped = out.contains('\\');
            // A lone `'` is the one printable that could need escaping and
            // does not: it flips the delimiter to `"` instead, giving `"'"`.
            let want_escaped = cp < 0x20 || cp == 0x7f || c == '\\';
            assert_eq!(
                escaped, want_escaped,
                "U+{cp:04X} rendered as {out} (escaped={escaped}, want={want_escaped})"
            );
        }
    }

    #[test]
    fn no_code_point_closes_its_own_literal_early() {
        // The property that makes the output parseable: inside the delimiters,
        // the delimiter never appears unescaped and no raw line terminator
        // survives. Also the tightest place to check the preflight bound, since
        // a one-code-point value has no slack. Every scalar value.
        let mut buf = String::new();
        for cp in 0u32..=0x10FFFF {
            let Some(c) = char::from_u32(cp) else {
                continue;
            };
            buf.clear();
            let mut one = [0u8; 4];
            write_py_string_literal(c.encode_utf8(&mut one), &mut buf);
            assert_no_early_close(&buf, cp, "bare");
            assert!(
                buf.len() - 2 <= c.len_utf8() * 6,
                "U+{cp:04X} renders {} bytes from {}, over the preflight bound",
                buf.len() - 2,
                c.len_utf8()
            );
        }
    }

    #[test]
    fn no_code_point_closes_a_literal_that_already_holds_both_quotes() {
        // The escaped-delimiter path is unreachable from a single-code-point
        // value: one holding only `'` flips the delimiter to `"` instead. These
        // shapes keep a `"` present so the delimiter stays `'` and has to be
        // escaped, which is the only way this assertion can fail.
        //
        // Not swept over the full range: the delimiter decision reads only the
        // two quote characters, so a code point can only matter by being one of
        // them or by escaping. Every ASCII value plus one representative per
        // non-printable category covers both.
        let interesting = (0u32..0x80)
            .chain([
                0x85, 0xa0, 0xad, 0x378, 0x2028, 0x2029, 0xe000, 0x3000, 0x100000,
            ])
            .chain([0xe9, 0x1f600, 0x4e00, 0xe0100]);
        for cp in interesting {
            let Some(c) = char::from_u32(cp) else {
                continue;
            };
            for shape in [format!("it's a \"{c}\""), format!("{c}'{c}\"{c}")] {
                let out = lit(&shape);
                assert_eq!(
                    out.chars().next(),
                    Some('\''),
                    "U+{cp:04X} in {shape:?}: both quotes present, delimiter must stay `'`"
                );
                assert_no_early_close(&out, cp, &shape);
            }
        }
    }

    /// Walk a rendered literal's body and fail if the delimiter appears
    /// unescaped, or if a raw line terminator survives. Both end the literal in
    /// Python's lexer.
    fn assert_no_early_close(out: &str, cp: u32, shape: &str) {
        let quote = out.chars().next().unwrap();
        let body: Vec<char> = out.chars().skip(1).take(out.chars().count() - 2).collect();
        let mut i = 0;
        while i < body.len() {
            if body[i] == '\\' {
                i += 2;
                continue;
            }
            assert_ne!(
                body[i], quote,
                "U+{cp:04X} in {shape}: {out} closes its own literal early"
            );
            i += 1;
        }
        assert!(
            !out.contains('\n') && !out.contains('\r'),
            "U+{cp:04X} in {shape}: {out:?} carries a raw line terminator"
        );
    }

    // ── Non-ASCII: escaped only when the category says non-printable ──

    #[test]
    fn printable_non_ascii_stays_verbatim() {
        assert_eq!(lit("café"), "'café'");
        assert_eq!(lit("a😀b"), "'a😀b'");
    }

    #[test]
    fn c1_control_escapes_as_hex() {
        assert_eq!(lit("a\u{85}b"), "'a\\x85b'");
    }

    #[test]
    fn space_separator_escapes_but_plain_space_does_not() {
        // U+00A0 NBSP and U+3000 IDEOGRAPHIC SPACE are `Zs`, and so is U+0020.
        // CPython escapes the first two and keeps the third.
        assert_eq!(lit("a\u{a0}b"), "'a\\xa0b'");
        assert_eq!(lit("a\u{3000}b"), "'a\\u3000b'");
        assert_eq!(lit("a b"), "'a b'");
    }

    #[test]
    fn format_category_escapes() {
        // U+200B ZERO WIDTH SPACE and U+00AD SOFT HYPHEN are `Cf`.
        assert_eq!(lit("a\u{200b}b"), "'a\\u200bb'");
        assert_eq!(lit("a\u{ad}b"), "'a\\xadb'");
    }

    #[test]
    fn line_and_paragraph_separators_escape() {
        assert_eq!(lit("a\u{2028}b"), "'a\\u2028b'");
        assert_eq!(lit("a\u{2029}b"), "'a\\u2029b'");
    }

    #[test]
    fn private_use_escapes() {
        assert_eq!(lit("a\u{e000}b"), "'a\\ue000b'");
    }

    #[test]
    fn astral_non_printable_uses_the_widest_escape() {
        // U+100000 is `Co`, so this is the only shape that reaches `\U`.
        assert_eq!(lit("a\u{100000}b"), "'a\\U00100000b'");
    }

    #[test]
    fn astral_printable_stays_verbatim() {
        // U+E0100 VARIATION SELECTOR-17 is `Mn`, which CPython prints.
        assert_eq!(lit("a\u{e0100}b"), "'a\u{e0100}b'");
    }

    // ── The category table itself ──

    #[test]
    fn each_non_printable_category_is_represented() {
        // Without this, a regression that stopped consulting the categories
        // would leave every ASCII test above passing and silently emit raw
        // non-ASCII. One representative per category the rule names, except
        // `Cs`, which no `char` can be.
        for (c, category) in [
            ('\u{85}', "Cc"),
            ('\u{ad}', "Cf"),
            ('\u{e000}', "Co"),
            ('\u{378}', "Cn"),
            ('\u{2028}', "Zl"),
            ('\u{2029}', "Zp"),
            ('\u{a0}', "Zs"),
        ] {
            assert!(
                is_non_printable(c),
                "U+{:04X} ({category}) must be non-printable",
                c as u32
            );
        }
    }

    #[test]
    fn representative_printable_categories_are_not_escaped() {
        // The negative control for the test above: an over-broad predicate
        // that escaped everything would pass it.
        for (c, category) in [
            ('a', "Ll"),
            ('A', "Lu"),
            ('1', "Nd"),
            (' ', "Zs, the U+0020 exception"),
            ('é', "Ll"),
            ('😀', "So"),
            ('\u{e0100}', "Mn"),
            ('\u{4e00}', "Lo"),
        ] {
            assert!(
                !is_non_printable(c),
                "U+{:04X} ({category}) must be printable",
                c as u32
            );
        }
    }

    #[test]
    fn is_printable_is_python_isprintable_for_one_character() {
        // `crate::is_printable`, so the test also pins the re-export. The
        // expected values are CPython 3.14's `chr(cp).isprintable()`.
        for (c, printable, what) in [
            ('a', true, "Ll"),
            (' ', true, "U+0020 SPACE, the Zs exception"),
            ('\u{200b}', false, "ZERO WIDTH SPACE, Cf"),
            ('\u{202e}', false, "RIGHT-TO-LEFT OVERRIDE, Cf"),
            ('\u{a0}', false, "NO-BREAK SPACE, Zs"),
            ('\u{e000}', false, "private use, Co"),
            ('\u{378}', false, "unassigned, Cn"),
            ('\u{85}', false, "NEXT LINE, Cc"),
        ] {
            assert_eq!(
                crate::is_printable(c),
                printable,
                "U+{:04X} ({what})",
                c as u32
            );
        }
    }

    /// The code points of Unicode 16.0.0's general categories `Cc`, `Cf` and
    /// `Z*` (`Zs` less U+0020, `Zl`, `Zp`), each with `Cc`, `Cf` or `Z`.
    /// Generated with CPython 3.14's `unicodedata` (`unidata_version` 16.0.0,
    /// the version of the crate's tables):
    ///
    /// ```text
    /// import unicodedata as u
    /// kind = {'Cc': 'Cc', 'Cf': 'Cf', 'Zs': 'Z', 'Zl': 'Z', 'Zp': 'Z'}
    /// rows, s = [], None
    /// for cp in range(0x110001):
    ///     k = kind.get(u.category(chr(cp))) if cp < 0x110000 and cp != 0x20 else None
    ///     if s and (k != s[2] or cp != s[1] + 1): rows.append(s); s = None
    ///     if k: s = (s[0], cp, k) if s else (cp, cp, k)
    /// for a, b, k in rows: print(f'(0x{a:04X}, 0x{b:04X}, "{k}"),')
    /// ```
    const CONTROL_FORMAT_AND_SEPARATOR: &[(u32, u32, &str)] = &[
        (0x0000, 0x001F, "Cc"),
        (0x007F, 0x009F, "Cc"),
        (0x00A0, 0x00A0, "Z"),
        (0x00AD, 0x00AD, "Cf"),
        (0x0600, 0x0605, "Cf"),
        (0x061C, 0x061C, "Cf"),
        (0x06DD, 0x06DD, "Cf"),
        (0x070F, 0x070F, "Cf"),
        (0x0890, 0x0891, "Cf"),
        (0x08E2, 0x08E2, "Cf"),
        (0x1680, 0x1680, "Z"),
        (0x180E, 0x180E, "Cf"),
        (0x2000, 0x200A, "Z"),
        (0x200B, 0x200F, "Cf"),
        (0x2028, 0x2029, "Z"),
        (0x202A, 0x202E, "Cf"),
        (0x202F, 0x202F, "Z"),
        (0x205F, 0x205F, "Z"),
        (0x2060, 0x2064, "Cf"),
        (0x2066, 0x206F, "Cf"),
        (0x3000, 0x3000, "Z"),
        (0xFEFF, 0xFEFF, "Cf"),
        (0xFFF9, 0xFFFB, "Cf"),
        (0x110BD, 0x110BD, "Cf"),
        (0x110CD, 0x110CD, "Cf"),
        (0x13430, 0x1343F, "Cf"),
        (0x1BCA0, 0x1BCA3, "Cf"),
        (0x1D173, 0x1D17A, "Cf"),
        (0xE0001, 0xE0001, "Cf"),
        (0xE0020, 0xE007F, "Cf"),
    ];

    /// The number of code points of Unicode 16.0.0's categories `Co` (private
    /// use) and `Cn` (unassigned), from the same `unicodedata`:
    /// `sum(u.category(chr(cp)) in ('Co', 'Cn') for cp in range(0x110000))`.
    const PRIVATE_USE_AND_UNASSIGNED: usize = 957_001;

    /// `NONPRINTABLE` is exactly Unicode 16.0.0's `C*` and `Z*` less U+0020,
    /// checked for every `char` against data generated independently with
    /// CPython: every code point of [`CONTROL_FORMAT_AND_SEPARATOR`] is not
    /// printable, and the other non-printable ones number exactly the `Co` and
    /// `Cn` code points (`Cs` is not a `char`). `is_printable` is openjd-model's
    /// attachment-label rule, so this pins which labels it accepts. The label
    /// message names a character `control` by `char::is_control` and
    /// `separator` by `char::is_whitespace`, which answer from Rust's own
    /// Unicode version rather than the crate's: the test also checks that the
    /// two agree with `Cc` and `Z*` here, so a toolchain on which they do not
    /// fails it.
    #[test]
    fn nonprintable_is_exactly_the_c_and_z_categories() {
        let mut other_non_printable = 0usize;
        for c in (0..=0x10FFFF).filter_map(char::from_u32) {
            let cp = u32::from(c);
            let kind = CONTROL_FORMAT_AND_SEPARATOR
                .iter()
                .find(|(lo, hi, _)| (*lo..=*hi).contains(&cp))
                .map(|(_, _, kind)| *kind);
            assert_eq!(c.is_control(), kind == Some("Cc"), "U+{cp:04X} is_control");
            assert_eq!(
                !c.is_control() && c.is_whitespace() && c != ' ',
                kind == Some("Z"),
                "U+{cp:04X} is_whitespace"
            );
            if kind.is_some() {
                assert!(
                    !crate::is_printable(c),
                    "U+{cp:04X} ({kind:?}) is printable"
                );
            } else if !crate::is_printable(c) {
                other_non_printable += 1;
            }
        }
        assert_eq!(
            other_non_printable, PRIVATE_USE_AND_UNASSIGNED,
            "NONPRINTABLE outside Cc, Cf and Z* is not Unicode 16.0.0's Co and Cn"
        );
    }

    #[test]
    fn ascii_fast_path_agrees_with_the_table() {
        // The fast path is an optimisation, so it must return exactly what the
        // generated table would. Skipping this range is only safe while so.
        for cp in 0u32..0x80 {
            let c = char::from_u32(cp).unwrap();
            assert_eq!(
                is_non_printable(c),
                in_table(NONPRINTABLE, c),
                "U+{cp:04X}: fast path disagrees with NONPRINTABLE"
            );
        }
    }

    #[test]
    fn the_pinned_unicode_version_has_not_moved() {
        // The reason this module reads the generated table rather than a
        // Unicode-property crate is that the version is pinned and asserted.
        // Regenerating on a newer Unicode fails here, so the move is a
        // decision rather than a silent drift.
        assert_eq!(
            crate::functions::unicode_tables::UNICODE_VERSION,
            "16.0.0",
            "NONPRINTABLE was regenerated on a different Unicode version; \
             confirm the repr_py expectations still match CPython, and update \
             this assertion and the version is_printable's doc comment names"
        );
    }

    // ── Escape width ──

    #[test]
    fn escape_width_follows_the_code_point() {
        let cases = [
            ('\u{0}', "\\x00"),
            ('\u{7f}', "\\x7f"),
            ('\u{ff}', "\\xff"),
            ('\u{100}', "\\u0100"),
            ('\u{ffff}', "\\uffff"),
            ('\u{10000}', "\\U00010000"),
            ('\u{10ffff}', "\\U0010ffff"),
        ];
        for (c, want) in cases {
            let mut buf = String::new();
            write_escaped_code_point(c, &mut buf);
            assert_eq!(buf, want, "U+{:04X}", c as u32);
        }
    }
}
