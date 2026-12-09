#!/usr/bin/env python3
# Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
# Copyright by contributors to this project.
# SPDX-License-Identifier: (Apache-2.0 OR MIT)
"""Tests for scripts/mutants.py.

Run with ``python3 -m unittest discover -s scripts -p 'test_mutants.py'`` from the
repository root. The tests use temporary git repositories and a fake cargo, so
they need only git and Python 3.9+. ``RealCargoMutantsTest`` also runs the real
``cargo mutants --list`` when cargo-mutants is installed, and is skipped when it
is not.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mutants  # noqa: E402 (after the sys.path insert)

SCRIPT = Path(__file__).resolve().parent / "mutants.py"

# A fake `cargo mutants`. It reads its mutants and their outcomes from the JSON
# file named by FAKE_MUTANTS, filters them as cargo-mutants does (-f, --re,
# --exclude-re, --in-diff by file), and for a run writes the outcome files one
# mutant at a time, sleeping between them. It starts a child process that
# outlives nothing, so that a test can check the whole tree is stopped.
FAKE_CARGO = r'''
import json, os, re, subprocess, sys, time
cfg = json.load(open(os.environ["FAKE_MUTANTS"]))
args = sys.argv[1:]
with open(cfg["calls"], "a") as f:
    f.write(json.dumps({"args": args, "tmpdir": os.environ.get("TMPDIR"),
                        "target_dir": os.environ.get("CARGO_TARGET_DIR"),
                        "tmp": os.environ.get("TMP"), "temp": os.environ.get("TEMP")}) + "\n")
assert args[0] == "mutants", args
args = args[1:]
listing = "--list" in args
files, res, excl, diff, out = [], [], [], None, None
i = 0
while i < len(args):
    a = args[i]
    if a in ("-f", "--re", "--exclude-re", "--in-diff", "--output", "-p", "-j"):
        v = args[i + 1]
        {"-f": files, "--re": res, "--exclude-re": excl}.get(a, []).append(v)
        if a == "--in-diff": diff = v
        if a == "--output": out = v
        i += 2
        continue
    i += 1
names = cfg["mutants"]
if files:
    names = [n for n in names if n.split(":")[0] in files]
if res:
    names = [n for n in names if any(re.search(r, n) for r in res)]
if excl:
    names = [n for n in names if not any(re.search(r, n) for r in excl)]
if diff is not None:
    text = open(diff, encoding="utf-8").read()
    names = [n for n in names if ("+++ b/" + n.split(":")[0]) in text]
if listing:
    for n in names:
        print(n)
    sys.exit(0)
if cfg.get("baseline_fails"):
    print("baseline failed")
    sys.exit(4)
child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"])
with open(cfg["pids"], "a") as f:
    f.write(f"{os.getpid()} {child.pid}\n")
mo = os.path.join(out, "mutants.out")
os.makedirs(mo)
for o in ("caught", "missed", "timeout", "unviable"):
    open(os.path.join(mo, o + ".txt"), "w").close()
counts = {}
for n in names:
    time.sleep(cfg.get("sleep", 0))
    o = cfg["outcomes"].get(n, "caught")
    counts[o] = counts.get(o, 0) + 1
    with open(os.path.join(mo, o + ".txt"), "a", newline=cfg.get("newline", "\n")) as f:
        f.write(n + "\n")
child.kill()
print(f"{len(names)} mutants tested in 1s: {counts.get('missed', 0)} missed, {counts.get('caught', 0)} caught")
sys.exit(2 if counts.get("missed") else 0)
'''


def run_git(cwd: Path, *args: str) -> str:
    return subprocess.run(
        ["git", *args], cwd=cwd, check=True, capture_output=True, text=True
    ).stdout.strip()


class Repo:
    """A temporary git repository with an `origin/main` ref."""

    def __init__(self, root: Path):
        self.root = root
        root.mkdir()
        run_git(root, "init", "-q", "-b", "main")
        run_git(root, "config", "user.email", "test@example.com")
        run_git(root, "config", "user.name", "Test")
        run_git(root, "config", "core.autocrlf", "false")

    def commit(self, files: dict, message: str) -> str:
        for name, text in files.items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
            run_git(self.root, "add", name)
        run_git(self.root, "commit", "-q", "-m", message)
        return run_git(self.root, "rev-parse", "HEAD")

    def set_origin_main(self, rev: str) -> None:
        run_git(self.root, "update-ref", "refs/remotes/origin/main", rev)


class NameTest(unittest.TestCase):
    def test_parse_name_with_crlf_and_backslashes(self):
        m = mutants.parse_name("crates\\a\\src\\x.rs:12:5: replace f -> bool with true\r\n")
        self.assertEqual(m, mutants.Mutant("crates/a/src/x.rs", "replace f -> bool with true", 12, 5))
        self.assertEqual(m.name, "crates/a/src/x.rs:12:5: replace f -> bool with true")

    def test_parse_name_rejects_other_lines(self):
        self.assertIsNone(mutants.parse_name("Found 3 mutants to test"))
        self.assertIsNone(mutants.parse_name(""))

    def test_regex_escapes_every_rust_meta_character(self):
        m = mutants.Mutant("a/b.rs", r"replace || with && in f(x) {[a|b]+*?.^$\#&-~}", 1, 1)
        pattern = m.regex()
        self.assertEqual(
            pattern,
            r"^a/b\.rs:\d+:\d+: replace \|\| with \&\& in f\(x\) \{\[a\|b\]\+\*\?\.\^\$\\\#\&\-\~\}$",
        )
        # Python's re agrees on these escapes, so it can check the match.
        import re

        self.assertTrue(re.match(pattern, m.name))
        self.assertTrue(re.match(pattern, "a/b.rs:99:3: " + m.text))
        self.assertFalse(re.match(pattern, "a/bxrs:1:1: " + m.text))
        self.assertFalse(re.match(pattern, m.name + " extra"))

    def test_read_names_handles_crlf_blank_lines_and_comments(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "m.txt"
            p.write_bytes(b"# earlier\r\na.rs:1:2: replace f with ()\r\n\r\nb.rs:3:4: delete ! in g\r\n")
            self.assertEqual(
                [m.name for m in mutants.read_names(p)],
                ["a.rs:1:2: replace f with ()", "b.rs:3:4: delete ! in g"],
            )
            p.write_text("not a mutant\n")
            with self.assertRaisesRegex(mutants.UsageError, "not a mutant name"):
                mutants.read_names(p)

    def test_compare_matches_by_file_and_text_not_line(self):
        previous = [mutants.parse_name("a.rs:10:5: replace f with ()"), mutants.parse_name("a.rs:20:5: delete ! in g")]
        current = [mutants.parse_name("a.rs:14:5: replace f with ()"), mutants.parse_name("b.rs:20:5: delete ! in g")]
        result = mutants.compare(previous, current)
        self.assertEqual([m.name for m in result.carried], ["a.rs:14:5: replace f with ()"])
        self.assertEqual([m.name for m in result.new], ["b.rs:20:5: delete ! in g"])

    def test_unfinished_includes_the_one_in_progress(self):
        sel = [mutants.parse_name(f"a.rs:{i}:1: replace f{i} with ()") for i in range(4)]
        outcomes = {"caught": [sel[0]], "missed": [sel[1]], "timeout": [], "unviable": []}
        self.assertEqual(mutants.unfinished(sel, outcomes), sel[2:])


class SettleTest(unittest.TestCase):
    def phase(self, selection, outcomes, started=True):
        p = mutants.Phase("rerun", [], [mutants.parse_name(n) for n in selection], Path("."))
        p.started = started
        p.outcomes = {o: [mutants.parse_name(n) for n in outcomes.get(o, [])] for o in mutants.OUTCOME_FILES}
        return p

    def test_a_miss_is_settled_only_when_every_same_text_mutant_is_caught(self):
        earlier = [mutants.parse_name("a.rs:5:9: replace == with != in f")]
        phase = self.phase(
            ["a.rs:7:9: replace == with != in f", "a.rs:8:9: replace == with != in f"],
            {"caught": ["a.rs:7:9: replace == with != in f"], "missed": ["a.rs:8:9: replace == with != in f"]},
        )
        r = mutants.settle_reruns(earlier, [], phase)
        self.assertEqual(r.settled, [])
        self.assertEqual([(m.name, why) for m, why in r.still_missed], [("a.rs:8:9: replace == with != in f", "MISSED")])

    def test_an_unfinished_miss_stays_missed_and_an_unfinished_untested_stays_untested(self):
        missed = [mutants.parse_name("a.rs:1:1: replace f with ()")]
        untested = [mutants.parse_name("a.rs:2:1: replace g with ()")]
        phase = self.phase(["a.rs:1:1: replace f with ()", "a.rs:2:1: replace g with ()"], {}, started=False)
        r = mutants.settle_reruns(missed, untested, phase)
        self.assertIn("did not finish", r.still_missed[0][1])
        self.assertEqual([m.name for m in r.untested], ["a.rs:2:1: replace g with ()"])

    def test_a_mutant_no_longer_generated_is_reported(self):
        r = mutants.settle_reruns([mutants.parse_name("a.rs:1:1: replace f with ()")], [], self.phase([], {}))
        self.assertEqual([m.name for m in r.gone], ["a.rs:1:1: replace f with ()"])

    def test_a_miss_that_times_out_now_is_not_settled(self):
        phase = self.phase(["a.rs:1:1: replace f with ()"], {"timeout": ["a.rs:1:1: replace f with ()"]})
        r = mutants.settle_reruns([mutants.parse_name("a.rs:1:1: replace f with ()")], [], phase)
        self.assertEqual(r.still_missed[0][1], "MISSED earlier, TIMEOUT now")


class ScriptTestCase(unittest.TestCase):
    """Runs mutants.py as a process against a temporary repository and a fake cargo."""

    def setUp(self):
        self.tmp = Path(os.path.realpath(tempfile.mkdtemp(prefix="test-mutants-")))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.repo = Repo(self.tmp / "repo")
        self.out = self.tmp / "out"
        self.fake = self.tmp / "fake_cargo.py"
        self.fake.write_text(FAKE_CARGO, encoding="utf-8")
        self.cfg_path = self.tmp / "fake.json"
        self.calls = self.tmp / "calls.jsonl"
        self.pids = self.tmp / "pids.txt"
        self.configure([])

    def configure(self, names, outcomes=None, **extra):
        cfg = {"mutants": names, "outcomes": outcomes or {}, "calls": str(self.calls), "pids": str(self.pids)}
        cfg.update(extra)
        self.cfg_path.write_text(json.dumps(cfg), encoding="utf-8")

    def run_script(self, *args, timeout=120):
        env = dict(os.environ, FAKE_MUTANTS=str(self.cfg_path), CARGO=str(self.fake),
                   CARGO_TARGET_DIR=str(self.tmp / "shared-target"))
        # The fake is run through the interpreter, so it needs no shebang or exec bit.
        code = (
            "import sys; sys.path.insert(0, %r); import mutants; "
            "mutants.CARGO[:] = [sys.executable, %r]; sys.argv = ['mutants.py'] + sys.argv[1:]; "
            "sys.exit(mutants.main())"
        ) % (str(SCRIPT.parent), str(self.fake))
        return subprocess.run(
            [sys.executable, "-c", code, *args],
            cwd=self.repo.root,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )

    def call_log(self):
        if not self.calls.exists():
            return []
        return [json.loads(line) for line in self.calls.read_text().splitlines()]

    def run_dir(self):
        dirs = [p for p in self.out.iterdir() if p.is_dir()]
        self.assertEqual(len(dirs), 1, dirs)
        return dirs[0]


class DiffModeTest(ScriptTestCase):
    def setUp(self):
        super().setUp()
        self.base = self.repo.commit({"a.rs": "fn a() {}\n", "b.rs": "fn b() {}\n"}, "base")
        self.repo.set_origin_main(self.base)
        self.audited = self.repo.commit({"a.rs": "fn a() { 1 }\n"}, "change")
        self.head = self.repo.commit({"b.rs": "fn b() { 2 }\n"}, "fix")
        self.configure(["a.rs:1:8: replace a with ()", "b.rs:1:8: replace b with ()"])

    def test_whole_uses_the_merge_base_and_writes_the_diff_with_output(self):
        r = self.run_script("run", "--out", str(self.out), "--whole")
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        diff = (self.run_dir() / "selection.diff").read_text()
        self.assertIn("+++ b/a.rs", diff)
        self.assertIn("+++ b/b.rs", diff)
        summary = (self.run_dir() / "summary.md").read_text()
        self.assertIn(f"whole change: git diff {self.base[:12]} HEAD", summary)
        self.assertIn("2 mutants tested", summary)

    def test_since_uses_only_the_fix_diff(self):
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited)
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        diff = (self.run_dir() / "selection.diff").read_text()
        self.assertNotIn("a.rs", diff)
        self.assertIn("+++ b/b.rs", diff)
        self.assertIn("Budget: 30 min", (self.run_dir() / "summary.md").read_text())

    def test_since_refuses_when_target_commits_entered_the_branch(self):
        other = self.repo.commit({"c.rs": "fn c() {}\n"}, "target moved")
        run_git(self.repo.root, "checkout", "-q", "-b", "topic", self.audited)
        self.repo.set_origin_main(other)
        run_git(self.repo.root, "merge", "-q", "--no-edit", other)
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited)
        self.assertEqual(r.returncode, 1)
        self.assertIn("requires the whole change's diff: use --whole", r.stderr)

    def test_an_empty_fix_diff_selects_nothing_and_runs_nothing(self):
        r = self.run_script("run", "--out", str(self.out), "--since", "HEAD")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("is empty, so it selects no mutants", (self.run_dir() / "summary.md").read_text())
        self.assertEqual(self.call_log(), [])

    def test_refuses_a_dirty_tree(self):
        (self.repo.root / "scratch.txt").write_text("x")
        r = self.run_script("run", "--out", str(self.out), "--whole")
        self.assertEqual(r.returncode, 1)
        self.assertIn("untracked: scratch.txt", r.stderr)
        self.assertFalse(self.out.exists() and any(self.out.iterdir()))

    def test_staged_uses_the_index(self):
        (self.repo.root / "a.rs").write_text("fn a() { 3 }\n")
        run_git(self.repo.root, "add", "a.rs")
        run_git(self.repo.root, "reset", "-q", "--soft", self.base)
        r = self.run_script("run", "--out", str(self.out), "--staged")
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        diff = (self.run_dir() / "selection.diff").read_text()
        self.assertIn("+fn a() { 3 }", diff)
        self.assertIn("+fn b() { 2 }", diff)

    def test_refuses_output_inside_the_tree_and_forbidden_arguments(self):
        r = self.run_script("run", "--out", str(self.repo.root / "o"), "--whole")
        self.assertIn("inside the tree under test", r.stderr)
        for bad in ("--in-place", "--iterate", "--no-config", "--output=x", "--in-diff"):
            r = self.run_script("run", "--out", str(self.out), "--whole", "--", bad)
            self.assertEqual(r.returncode, 1, bad)
            self.assertIn("is not allowed", r.stderr)

    def test_refuses_an_unscoped_run(self):
        r = self.run_script("run", "--out", str(self.out))
        self.assertEqual(r.returncode, 1)
        self.assertIn("a whole crate takes hours", r.stderr)

    def test_each_run_gets_a_new_directory_and_tmpdir_on_disk_that_is_removed(self):
        for _ in range(2):
            self.assertEqual(self.run_script("run", "--out", str(self.out), "--whole").returncode, 0)
        dirs = sorted(p for p in self.out.iterdir() if p.is_dir())
        self.assertEqual(len(dirs), 2)
        calls = [c for c in self.call_log() if "--list" not in c["args"]]
        self.assertEqual(len(calls), 2)
        self.assertEqual(sorted(c["tmpdir"] for c in calls), [str(d / "tmp") for d in dirs])
        for call in calls:
            d = Path(call["tmpdir"]).parent
            self.assertEqual(call["tmp"], call["tmpdir"])
            self.assertEqual(call["temp"], call["tmpdir"])
            self.assertTrue(os.path.isabs(call["tmpdir"]))
            self.assertIsNone(call["target_dir"])
            self.assertFalse((d / "tmp").exists())
            out_arg = call["args"][call["args"].index("--output") + 1]
            self.assertEqual(out_arg, str(d / "diff"))


class RebaseTest(ScriptTestCase):
    def test_rebase_diff_holds_only_the_resolution_and_reconciliation(self):
        old_base = self.repo.commit({"lib.rs": "a\nb\nc\n", "other.rs": "x\n"}, "old base")
        run_git(self.repo.root, "checkout", "-q", "-b", "topic")
        previous_head = self.repo.commit({"lib.rs": "a\nB-topic\nc\n", "topic.rs": "t\n"}, "topic")
        run_git(self.repo.root, "checkout", "-q", "main")
        new_base = self.repo.commit({"lib.rs": "a\nB-main\nc\n", "other.rs": "y\n"}, "main moves")
        self.repo.set_origin_main(new_base)
        run_git(self.repo.root, "checkout", "-q", "-b", "rebased", new_base)
        self.repo.commit({"lib.rs": "a\nB-resolved\nc\n", "topic.rs": "t\n"}, "rebased with resolution")
        self.repo.commit({"other.rs": "y\nreconciled\n"}, "reconciliation")
        self.configure(["lib.rs:2:1: replace x with ()", "other.rs:2:1: replace y with ()", "topic.rs:1:1: replace t with ()"],
                       {"other.rs:2:1: replace y with ()": "missed"})
        prev = self.tmp / "prev-missed.txt"
        prev.write_text("other.rs:9:1: replace y with ()\r\n")
        r = self.run_script(
            "run", "--out", str(self.out), "--rebase",
            "--old-base", old_base, "--new-base", new_base, "--previous-head", previous_head,
            "--compare", str(prev),
        )
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        diff = (self.run_dir() / "selection.diff").read_text()
        self.assertIn("+B-resolved", diff)
        self.assertIn("+reconciled", diff)
        self.assertIn("<<<<<<<", diff)  # the merged tree's conflict markers are the "before"
        self.assertNotIn("topic.rs", diff)
        summary = (self.run_dir() / "summary.md").read_text()
        self.assertIn("Budget: 20 min", summary)
        self.assertIn("1 also missed there, 0 new", summary)
        self.assertIn("carried (also missed there): other.rs:2:1: replace y with ()",
                      (self.run_dir() / "compare.txt").read_text())

    def test_rebase_needs_all_three_commits(self):
        self.repo.commit({"a.rs": "a\n"}, "base")
        r = self.run_script("run", "--out", str(self.out), "--rebase", "--old-base", "HEAD")
        self.assertEqual(r.returncode, 1)
        self.assertIn("--rebase needs --new-base", r.stderr)


class RerunAndBudgetTest(ScriptTestCase):
    def setUp(self):
        super().setUp()
        base = self.repo.commit({"a.rs": "fn f() {}\n", "b.rs": "fn g() {}\n"}, "base")
        self.repo.set_origin_main(base)
        self.audited = self.repo.commit({"a.rs": "fn f() { x || y }\n"}, "change")
        self.repo.commit({"b.rs": "fn g() { 2 }\n"}, "fix")

    def test_reruns_by_name_first_then_the_diff_without_them(self):
        names = [
            "a.rs:1:12: replace || with && in f",
            "a.rs:1:3: replace f -> bool with true",
            "b.rs:1:8: replace g with ()",
        ]
        self.configure(names, {"b.rs:1:8: replace g with ()": "missed"})
        missed = self.tmp / "missed.txt"
        missed.write_text("a.rs:9:12: replace || with && in f\n")
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, "--missed", str(missed))
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        runs = [c["args"] for c in self.call_log() if "--list" not in c["args"]]
        self.assertEqual(len(runs), 2)
        self.assertIn(r"^a\.rs:\d+:\d+: replace \|\| with \&\& in f$", runs[0])
        self.assertIn("--exclude-re", runs[1])
        self.assertEqual(
            (self.run_dir() / "rerun-selection.txt").read_text(), "a.rs:1:12: replace || with && in f\n"
        )
        summary = (self.run_dir() / "summary.md").read_text()
        self.assertIn("settled, caught: a.rs:1:12: replace || with && in f", summary)
        self.assertEqual((self.run_dir() / "still-missed.txt").read_text(), "b.rs:1:8: replace g with ()\n")
        self.assertEqual((self.run_dir() / "untested.txt").read_text(), "")

    def test_a_stopped_run_kills_the_tree_and_lists_the_unfinished(self):
        names = [f"b.rs:1:{i}: replace g{i} with ()" for i in range(1, 80)]
        self.configure(names, sleep=1.0, newline="\r\n")
        start = time.monotonic()
        # 0.6 minutes, less a 0.1-minute reserve: the diff run gets 30 s.
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, "--budget", "0.6", "--reserve", "0.1")
        elapsed = time.monotonic() - start
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        self.assertLess(elapsed, 90)
        summary = (self.run_dir() / "summary.md").read_text()
        self.assertIn("Stopped at the time limit", summary)
        caught = (self.run_dir() / "diff" / "mutants.out" / "caught.txt").read_text().splitlines()
        untested = (self.run_dir() / "untested.txt").read_text().splitlines()
        self.assertGreater(len(caught), 5)
        self.assertEqual(sorted(caught + untested), sorted(names))
        # Every process of the stopped tree, the fake cargo and its child, is gone.
        for line in self.pids.read_text().splitlines():
            for pid in map(int, line.split()):
                self.assertFalse(_alive(pid), pid)

    def test_a_run_with_no_time_left_lists_its_whole_selection_as_untested(self):
        names = ["b.rs:1:1: replace g with ()", "b.rs:1:2: replace h with ()"]
        self.configure(names)
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, "--budget", "5", "--reserve", "5")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("Not started: no time left", (self.run_dir() / "summary.md").read_text())
        self.assertEqual((self.run_dir() / "untested.txt").read_text().splitlines(), names)

    def test_a_failed_baseline_is_an_error_and_everything_is_untested(self):
        self.configure(["b.rs:1:1: replace g with ()"], baseline_fails=True)
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited)
        self.assertEqual(r.returncode, 3)
        self.assertIn("baseline tests failed", (self.run_dir() / "summary.md").read_text())
        self.assertEqual((self.run_dir() / "untested.txt").read_text(), "b.rs:1:1: replace g with ()\n")

    def test_a_file_selection_runs_after_the_reruns_without_them(self):
        names = ["b.rs:1:1: replace g with ()", "b.rs:1:2: replace h with ()"]
        self.configure(names)
        untested = self.tmp / "untested.txt"
        untested.write_text("b.rs:7:1: replace g with ()\n")
        r = self.run_script("run", "--out", str(self.out), "--untested", str(untested), "--", "-f", "b.rs")
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        self.assertEqual((self.run_dir() / "rerun-selection.txt").read_text(), "b.rs:1:1: replace g with ()\n")
        self.assertEqual((self.run_dir() / "selection-selection.txt").read_text(), "b.rs:1:2: replace h with ()\n")
        self.assertIn("settled, caught: b.rs:1:1: replace g with ()", (self.run_dir() / "summary.md").read_text())

    def test_compare_subcommand(self):
        prev, cur = self.tmp / "p.txt", self.tmp / "c.txt"
        prev.write_text("a.rs:1:1: replace f with ()\n")
        cur.write_text("a.rs:5:1: replace f with ()\r\nb.rs:1:1: replace g with ()\r\n")
        r = self.run_script("compare", str(prev), str(cur))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("carried (also missed there): a.rs:5:1: replace f with ()", r.stdout)
        self.assertIn("new: b.rs:1:1: replace g with ()", r.stdout)


def _alive(pid: int) -> bool:
    if os.name == "nt":
        out = subprocess.run(["tasklist", "/FI", f"PID eq {pid}"], capture_output=True, text=True, check=False).stdout
        return str(pid) in out
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    # A zombie still answers signal 0; it has exited.
    try:
        with open(f"/proc/{pid}/stat") as f:
            return f.read().split()[2] != "Z"
    except OSError:
        return True


def _cargo_mutants_available() -> bool:
    try:
        return subprocess.run(["cargo", "mutants", "--version"], capture_output=True, timeout=60,
                              check=False).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


@unittest.skipUnless(_cargo_mutants_available(), "cargo-mutants is not installed")
class RealCargoMutantsTest(unittest.TestCase):
    """The --re patterns select exactly the intended mutants in real cargo-mutants (no build)."""

    def test_regex_selects_exactly_the_named_mutants(self):
        with tempfile.TemporaryDirectory() as d:
            crate = Path(d) / "probe"
            (crate / "src").mkdir(parents=True)
            (crate / "Cargo.toml").write_text('[package]\nname = "probe"\nversion = "0.1.0"\nedition = "2021"\n')
            (crate / "src" / "lib.rs").write_text(textwrap.dedent("""\
                pub fn either(a: bool, b: bool) -> bool {
                    a || b
                }
                pub fn same(a: u32, b: u32) -> bool {
                    (a == b) && (b == a)
                }
                pub fn wrap(v: Vec<u32>) -> Option<Vec<u32>> {
                    Some(v)
                }
                """))
            listed = subprocess.run(["cargo", "mutants", "--list", "-d", str(crate)], capture_output=True,
                                    text=True, timeout=300, check=False)
            self.assertEqual(listed.returncode, 0, listed.stderr)
            all_mutants = mutants.parse_list_output(listed.stdout)
            self.assertTrue(all_mutants)
            texts = {m.text for m in all_mutants}
            self.assertIn("replace || with && in either", texts)
            for m in all_mutants:
                r = subprocess.run(["cargo", "mutants", "--list", "-d", str(crate), "--re", m.regex()],
                                   capture_output=True, text=True, timeout=300, check=False)
                self.assertEqual(r.returncode, 0, r.stderr)
                got = mutants.parse_list_output(r.stdout)
                expected = [x for x in all_mutants if x.key == m.key]
                self.assertEqual(got, expected, m.name)


if __name__ == "__main__":
    unittest.main()
