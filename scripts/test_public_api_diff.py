# Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
# Copyright by contributors to this project.
# SPDX-License-Identifier: (Apache-2.0 OR MIT)
"""Tests for scripts/public_api_diff.py.

Each test commits listings to a scratch git repository and checks the
Markdown the script prints. Run with:
    python3 -m unittest discover -s scripts -p 'test_public_api_diff.py'
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import public_api_diff as pad  # noqa: E402


class Repo:
    """A scratch repository with one commit per call to `commit`."""

    def __init__(self, tmp: str) -> None:
        self.root = tmp
        self.git("init", "-q")

    def git(self, *args: str) -> str:
        return subprocess.run(
            ["git", "-c", "user.name=t", "-c", "user.email=t@example.com",
             "-c", "commit.gpgsign=false", *args],
            cwd=self.root, check=True, capture_output=True, text=True).stdout

    def commit(self, files: dict[str, str]) -> str:
        for path, text in files.items():
            full = os.path.join(self.root, path)
            os.makedirs(os.path.dirname(full), exist_ok=True)
            with open(full, "w", encoding="utf-8") as f:
                f.write(text)
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", "c")
        return self.git("rev-parse", "HEAD").strip()


BASE = """\
pub mod openjd_expr
pub struct openjd_expr::job::Environment
pub openjd_expr::job::Environment::name: alloc::string::String
impl core::clone::Clone for openjd_expr::job::Environment
pub fn openjd_expr::job::Environment::clone(&self) -> openjd_expr::job::Environment
pub struct openjd_expr::template::Environment
pub openjd_expr::template::Environment::name: alloc::string::String
impl core::clone::Clone for openjd_expr::template::Environment
pub fn openjd_expr::template::Environment::clone(&self) -> openjd_expr::template::Environment
"""


GENERIC = """\
pub mod openjd_expr
pub struct openjd_expr::Manifest<P, K>
impl<P, K> openjd_expr::Manifest<P, K>
pub fn openjd_expr::Manifest<P, K>::new() -> Self
pub fn openjd_expr::Manifest<P, K>::clear(&mut self)
impl<P, K> core::fmt::Debug for openjd_expr::Manifest<P, K>
pub fn openjd_expr::Manifest<P, K>::fmt(&self, &mut core::fmt::Formatter<'_>) -> core::fmt::Result
"""


class PublicApiDiffTest(unittest.TestCase):

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = Repo(self.tmp.name)
        self.cwd = os.getcwd()
        os.chdir(self.tmp.name)

    def tearDown(self) -> None:
        os.chdir(self.cwd)
        self.tmp.cleanup()

    def summary(self, base: dict[str, str], head: dict[str, str]) -> str:
        b = self.repo.commit(base)
        h = self.repo.commit(head)
        return pad.summarize(b, h)

    def test_no_change_says_so(self) -> None:
        out = self.summary({"specs/expr/public-api.txt": BASE}, {})
        self.assertEqual(out, "<!-- public-api-diff -->\n### Public API changes\n\n"
                              "No public API changes in the library crates.\n")

    def test_same_named_types_stay_apart(self) -> None:
        head = BASE.replace("pub openjd_expr::template::Environment::name: alloc::string::String\n",
                            "pub openjd_expr::template::Environment::name: alloc::string::String\n"
                            "pub openjd_expr::template::Environment::extra: u8\n")
        out = self.summary({"specs/expr/public-api.txt": BASE},
                           {"specs/expr/public-api.txt": head})
        self.assertIn("- `struct template::Environment`: new fields `extra: u8`", out)
        self.assertNotIn("job::Environment", out)

    def test_free_items_after_a_trait_impl_are_listed(self) -> None:
        head = BASE + "pub const openjd_expr::LIMIT: usize\npub fn openjd_expr::check(&str) -> bool\n"
        out = self.summary({"specs/expr/public-api.txt": BASE},
                           {"specs/expr/public-api.txt": head})
        self.assertIn("- `const LIMIT: usize`", out)
        self.assertIn("- `fn check(&str) -> bool`", out)

    def test_reexports_fold_into_one_entry(self) -> None:
        head = BASE + "pub fn openjd_expr::eval::run(&str) -> u8\npub fn openjd_expr::run(&str) -> u8\n"
        out = self.summary({"specs/expr/public-api.txt": BASE},
                           {"specs/expr/public-api.txt": head})
        self.assertIn("- `fn run(&str) -> u8` (also at `eval::run`)", out)

    def test_breaking_changes_are_flagged(self) -> None:
        head = BASE.replace("Environment::name: alloc::string::String\nimpl core::clone::Clone for openjd_expr::job",
                            "Environment::name: core::option::Option<alloc::string::String>\n"
                            "impl core::clone::Clone for openjd_expr::job")
        out = self.summary({"specs/expr/public-api.txt": BASE},
                           {"specs/expr/public-api.txt": head})
        self.assertIn("**May break callers:** changed signatures.", out)
        self.assertIn("- `job::Environment::name: String`\n  → `job::Environment::name: Option<String>`", out)

    def test_hostile_lines_are_left_out_with_a_note(self) -> None:
        hostile = (
            "pub fn openjd_expr::evil() -> u8` [link](https://example.com) `\n"
            "pub fn openjd_expr::mention(@someone) -> u8\n"
            "pub fn openjd_expr::bidi‮() -> u8\n"
            "pub fn openjd_expr::fine(&str) -> u8\n")
        out = self.summary({"specs/expr/public-api.txt": BASE},
                           {"specs/expr/public-api.txt": BASE + hostile})
        self.assertIn("> `specs/expr/public-api.txt` has 3 line(s) that do not look like "
                      "API items; they are not shown.", out)
        self.assertIn("- `fn fine(&str) -> u8`", out)
        for text in ("evil", "mention", "bidi", "@", "example.com"):
            self.assertNotIn(text, out)

    def test_only_crate_like_listing_paths_are_read(self) -> None:
        line = "pub fn openjd_x::f() -> u8\n"
        out = self.summary({}, {"specs/Bad@Name/public-api.txt": line,
                                "specs/ok-crate/public-api.EVIL.txt": line})
        self.assertIn("No public API changes", out)

    def test_long_summary_is_cut_to_fit_a_comment(self) -> None:
        many = "".join(f"pub fn openjd_expr::function_number_{i}(&str, &str) -> "
                       f"core::result::Result<alloc::string::String, u8>\n" for i in range(3000))
        out = self.summary({"specs/expr/public-api.txt": BASE},
                           {"specs/expr/public-api.txt": BASE + many})
        self.assertLessEqual(len(out), pad.MAX_COMMENT_CHARS)
        self.assertEqual(out.count("<details>"), out.count("</details>"))
        self.assertTrue(out.endswith("_The summary is too long for a comment and was cut here. "
                                     "Run `python3 scripts/public_api_diff.py <base> <head>` "
                                     "for all of it._\n"))

    def test_crate_heading_is_a_code_span(self) -> None:
        out = self.summary({"specs/expr/public-api.txt": BASE},
                           {"specs/expr/public-api.txt": BASE + "pub const openjd_expr::N: u8\n"})
        self.assertIn("\n#### `openjd-expr`\n", out)

    def test_malformed_listing_does_not_stop_the_summary(self) -> None:
        # A bare `impl` and bytes that are not UTF-8.
        b = self.repo.commit({"specs/expr/public-api.txt": BASE})
        self.repo.commit({"specs/expr/public-api.txt": BASE + "impl\npub const openjd_expr::N: u8\n"})
        with open(os.path.join(self.tmp.name, "specs/expr/public-api.txt"), "ab") as f:
            f.write(b"pub fn openjd_expr::bad\xff()\n")
        h = self.repo.commit({})
        out = pad.summarize(b, h)
        self.assertIn("> `specs/expr/public-api.txt` has 1 line(s) that do not look like "
                      "API items; they are not shown.", out)
        self.assertIn("- `const N: u8`", out)

    def test_cut_closes_only_folds_the_script_opened(self) -> None:
        # Item text can contain `<details>`; it must not count as a fold.
        text = "- `fn f() -> Vec<details>`\n" + "- `fn g()`\n" * pad.MAX_COMMENT_CHARS
        out = pad.cap(text)
        self.assertNotIn("</details>", out)
        out = pad.cap("<details><summary>9 entries</summary>\n" + text)
        self.assertEqual(out.count("\n</details>\n"), 1)

    def test_methods_of_a_generic_type_are_listed_apart(self) -> None:
        more = GENERIC.replace("pub fn openjd_expr::Manifest<P, K>::clear(&mut self)\n",
                               "pub fn openjd_expr::Manifest<P, K>::clear(&mut self)\n"
                               "pub fn openjd_expr::Manifest<P, K>::len(&self) -> usize\n")
        out = self.summary({"specs/expr/public-api.txt": GENERIC},
                           {"specs/expr/public-api.txt": more})
        self.assertIn("- `struct Manifest<P, K>`: new methods `len(&self) -> usize`\n", out)
        # The trait impl's member stays out.
        self.assertNotIn("fmt(", out)

    def test_owner_generics_are_dropped_from_the_leading_path_only(self) -> None:
        self.assertEqual(pad.drop_owner_generics("a::B<'a, Vec<T>>::c(&self) -> Option<T>"),
                         "a::B::c(&self) -> Option<T>")
        self.assertEqual(pad.drop_owner_generics("a::B<P, K>"), "a::B<P, K>")
        self.assertEqual(pad.drop_owner_generics("a::B<P"), "a::B<P")


if __name__ == "__main__":
    unittest.main()
