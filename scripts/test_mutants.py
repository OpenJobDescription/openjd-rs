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

The script refuses an ``--out`` on tmpfs, so the tests that run it keep their
files on disk: under ``MUTANTS_TEST_TMPDIR`` when it is set, else the system temp
directory when it is on disk, else this checkout's ``target/``.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from unittest import mock
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mutants  # noqa: E402 (after the sys.path insert)

SCRIPT = Path(__file__).resolve().parent / "mutants.py"
MEMORY_FILESYSTEMS = ("tmpfs", "ramfs")


def disk_root() -> Path:
    """A directory on disk for the tests' repositories and run output, or a skip."""
    override = os.environ.get("MUTANTS_TEST_TMPDIR")
    if override:
        root = Path(override).resolve()
        fs = mutants._filesystem_type(root)
        if fs in MEMORY_FILESYSTEMS:
            # Asked for by name, so a skip would pass the suite with the script untested.
            raise RuntimeError(f"MUTANTS_TEST_TMPDIR={root} is on {fs}; set it to a directory on disk")
        root.mkdir(parents=True, exist_ok=True)
        return root
    system = Path(os.path.realpath(tempfile.gettempdir()))
    if mutants._filesystem_type(system) not in MEMORY_FILESYSTEMS:
        return system
    target = SCRIPT.parent.parent / "target"
    if mutants._filesystem_type(target.parent.resolve()) not in MEMORY_FILESYSTEMS:
        target.mkdir(exist_ok=True)
        return target.resolve()
    raise unittest.SkipTest(
        f"{system} and {target} are on tmpfs, where mutants.py refuses --out; "
        "set MUTANTS_TEST_TMPDIR to a directory on disk"
    )

# A fake `cargo mutants`. It reads its mutants and their outcomes from the JSON
# file named by FAKE_MUTANTS, filters them as cargo-mutants does (-f, --re,
# --exclude-re, --in-diff by file), and for a run writes the outcome files one
# mutant at a time, sleeping between them. It starts a child process that
# outlives nothing, so that a test can check the whole tree is stopped.
FAKE_CARGO = r'''
import json, os, re, signal, subprocess, sys, time
cfg = json.load(open(os.environ["FAKE_MUTANTS"]))
if cfg.get("ignore_sigint"):
    signal.signal(signal.SIGINT, signal.SIG_IGN)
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
leak = set(cfg.get("leak", []))  # names that ignore --re and --exclude-re, as struct-field mutants do
if res:
    names = [n for n in names if n in leak or any(re.search(r, n) for r in res)]
if excl:
    names = [n for n in names if n in leak or not any(re.search(r, n) for r in excl)]
if diff is not None:
    text = open(diff, encoding="utf-8").read()
    names = [n for n in names if ("+++ b/" + n.split(":")[0]) in text]
if listing and diff is not None and cfg.get("diff_list_sleep"):
    time.sleep(cfg["diff_list_sleep"])
if listing and diff is not None and cfg.get("diff_list_fails"):
    print("error: diff list")
    sys.exit(1)
if listing and cfg.get("list_fails"):
    print("error: package not found")
    sys.exit(1)
if listing:
    for n in names:
        print(n)
    sys.exit(0)
if cfg.get("baseline_fails"):
    print("baseline failed")
    sys.exit(4)
# Like cargo-mutants on Unix, put the child in a process group of its own.
child = subprocess.Popen([sys.executable, "-c", "import signal, time; signal.signal(signal.SIGINT, signal.SIG_IGN); time.sleep(600)"],
                         preexec_fn=os.setpgrp if os.name == "posix" else None)
if cfg.get("print"):
    sys.stdout.buffer.write(cfg["print"].encode("utf-8") * cfg.get("repeat", 1))
    sys.stdout.flush()
with open(cfg["pids"], "a") as f:
    f.write(f"{os.getpid()} {child.pid}\n")
if cfg.get("lock_tmp"):
    locked = os.path.join(os.environ["TMPDIR"], "locked")
    os.makedirs(locked)
    open(os.path.join(locked, "f"), "w").close()
    os.chmod(locked, 0o500)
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
sys.exit(2 if counts.get("missed") else 3 if counts.get("timeout") else 0)
'''


def run_git_env(cwd: Path, env: dict, *args: str) -> str:
    return subprocess.run(["git", *args], cwd=cwd, env=dict(os.environ, **env), capture_output=True, text=True,
                          check=True).stdout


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
            p.write_bytes(b"\xef\xbb\xbfa.rs:1:2: replace f with ()\r\n")
            self.assertEqual([m.file for m in mutants.read_names(p)], ["a.rs"])
            p.write_bytes(b"# earlier\r\na.rs:1:2: replace f with ()\r\n\r\nb.rs:3:4: delete ! in g\r\n")
            self.assertEqual(
                [m.name for m in mutants.read_names(p)],
                ["a.rs:1:2: replace f with ()", "b.rs:3:4: delete ! in g"],
            )
            for bad in ("not a mutant\n", "MISSED   a.rs:1:1: replace f with () in 0.3s build\n",
                        "- MISSED a.rs:1:1: replace f with ()\n"):
                p.write_text(bad)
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


@unittest.skipIf(sys.platform == "win32", "POSIX process groups")
class TreeTest(unittest.TestCase):
    """The two ways _stop_tree finds a tree whose members have process groups of their own."""

    def start_tree(self):
        code = ("import os, subprocess, sys, time; "
                "c = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'], preexec_fn=os.setpgrp); "
                "print(c.pid, flush=True); time.sleep(60)")
        leader = subprocess.Popen([sys.executable, "-c", code], start_new_session=True, stdout=subprocess.PIPE, text=True)
        child = int(leader.stdout.readline())
        self.addCleanup(lambda: (os.kill(child, 9) if _alive(child) else None, leader.kill(), leader.wait()))
        return leader, child

    @unittest.skipUnless(Path("/proc/self/stat").exists(), "needs /proc")
    def test_session_members_include_a_child_in_its_own_group(self):
        leader, child = self.start_tree()
        self.assertEqual(os.getpgid(child), child)
        self.assertEqual(mutants._session_members(leader.pid), {leader.pid, child})

    def test_descendants_include_a_child_in_its_own_group(self):
        leader, child = self.start_tree()
        self.assertIn(child, mutants._descendants(leader.pid))

    def test_stop_tree_kills_a_child_in_its_own_group(self):
        leader, child = self.start_tree()
        mutants._stop_tree(leader)
        time.sleep(0.5)
        self.assertFalse(_alive(child))

    def test_waits_are_sliced_so_ctrl_c_gets_through(self):
        class Proc:
            args = ["x"]

            def __init__(self):
                self.waits = []

            def wait(self, timeout=None):
                self.waits.append(timeout)
                time.sleep(timeout)
                raise subprocess.TimeoutExpired(self.args, timeout)

        proc = Proc()
        start = time.monotonic()
        with self.assertRaises(subprocess.TimeoutExpired):
            mutants.wait_in_slices(proc, 1.2)
        self.assertGreaterEqual(time.monotonic() - start, 1.2)
        self.assertGreater(len(proc.waits), 2)
        self.assertTrue(all(w is not None and 0 < w <= mutants.WAIT_SLICE_SECONDS for w in proc.waits), proc.waits)

    def test_a_missing_program_is_a_usage_error(self):
        with tempfile.TemporaryDirectory() as d:
            missing = str(Path(d) / "no-such-cargo")
            with self.assertRaisesRegex(mutants.UsageError, "no-such-cargo was not found"):
                mutants.run_tree([missing, "mutants"], Path(d), dict(os.environ), 5, capture=True)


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

    def test_an_unviable_mutant_settles_an_earlier_miss(self):
        phase = self.phase(["a.rs:1:1: replace f with ()"], {"unviable": ["a.rs:1:1: replace f with ()"]})
        r = mutants.settle_reruns([mutants.parse_name("a.rs:1:1: replace f with ()")], [], phase)
        self.assertEqual([m.name for m, _ in r.settled], ["a.rs:1:1: replace f with ()"])
        self.assertEqual(r.still_missed, [])

    def test_a_mutant_selected_without_being_requested_is_reported(self):
        phase = self.phase(
            ["a.rs:1:1: replace f with ()", "a.rs:2:1: delete field x from struct S expression in g"],
            {"caught": ["a.rs:1:1: replace f with ()"], "missed": ["a.rs:2:1: delete field x from struct S expression in g"]},
        )
        r = mutants.settle_reruns([mutants.parse_name("a.rs:1:1: replace f with ()")], [], phase)
        self.assertEqual([(m.name, o) for m, o in r.extra],
                         [("a.rs:2:1: delete field x from struct S expression in g", "missed")])

    def test_a_miss_that_times_out_now_is_not_settled(self):
        phase = self.phase(["a.rs:1:1: replace f with ()"], {"timeout": ["a.rs:1:1: replace f with ()"]})
        r = mutants.settle_reruns([mutants.parse_name("a.rs:1:1: replace f with ()")], [], phase)
        self.assertEqual(r.still_missed[0][1], "MISSED earlier, TIMEOUT now")


class DiskRootTest(unittest.TestCase):
    @unittest.skipUnless(mutants._filesystem_type(Path("/dev/shm")) == "tmpfs", "no tmpfs at /dev/shm")
    def test_an_override_on_tmpfs_fails_rather_than_skipping(self):
        with tempfile.TemporaryDirectory(dir="/dev/shm") as d:
            with mock.patch.dict(os.environ, {"MUTANTS_TEST_TMPDIR": d}):
                with self.assertRaisesRegex(RuntimeError, "is on tmpfs; set it to a directory on disk"):
                    disk_root()

    def test_the_root_is_never_in_memory(self):
        self.assertNotIn(mutants._filesystem_type(disk_root()), MEMORY_FILESYSTEMS)


class ScriptTestCase(unittest.TestCase):
    """Runs mutants.py as a process against a temporary repository and a fake cargo."""

    def setUp(self):
        self.tmp = Path(os.path.realpath(tempfile.mkdtemp(prefix="test-mutants-", dir=str(disk_root()))))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.repo = Repo(self.tmp / "repo")
        self.out = self.tmp / "out"
        self.fake = self.tmp / "fake_cargo.py"
        self.fake.write_text(FAKE_CARGO, encoding="utf-8")
        self.cfg_path = self.tmp / "fake.json"
        self.calls = self.tmp / "calls.jsonl"
        self.pids = self.tmp / "pids.txt"
        self.addCleanup(self.kill_recorded)
        self.configure([])

    def kill_recorded(self):
        """Kill what the fake started, by recorded PID, if a test left it running."""
        if not self.pids.exists():
            return
        for line in self.pids.read_text().splitlines():
            for pid in map(int, line.split()):
                if _alive(pid):
                    try:
                        os.kill(pid, 9 if sys.platform != "win32" else 1)
                    except OSError:
                        pass

    def configure(self, names, outcomes=None, **extra):
        cfg = {"mutants": names, "outcomes": outcomes or {}, "calls": str(self.calls), "pids": str(self.pids)}
        cfg.update(extra)
        self.cfg_path.write_text(json.dumps(cfg), encoding="utf-8")

    def run_script(self, *args, timeout=120, console_encoding=None, extra_env=None):
        env = dict(os.environ, FAKE_MUTANTS=str(self.cfg_path), CARGO=str(self.fake),
                   CARGO_TARGET_DIR=str(self.tmp / "shared-target"), **(extra_env or {}))
        # The fake is run through the interpreter, so it needs no shebang or exec bit.
        code = (
            ("import sys; sys.stdout.reconfigure(encoding=%r); sys.stderr.reconfigure(encoding=%r); "
             % (console_encoding, console_encoding) if console_encoding else "")
            + "import sys; sys.path.insert(0, %r); import mutants; "
            "mutants.CARGO[:] = [sys.executable, %r]; sys.argv = ['mutants.py'] + sys.argv[1:]; "
            "sys.exit(mutants.main())"
        ) % (str(SCRIPT.parent), str(self.fake))
        self.argv = [sys.executable, "-c", code, *args]
        self.env = env
        return subprocess.run(
            self.argv,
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

    def test_the_diff_ignores_the_user_s_colour_and_external_diff_settings(self):
        for key, value in (("color.diff", "always"), ("diff.external", "false"), ("diff.noprefix", "true")):
            shutil.rmtree(self.out, ignore_errors=True)
            env = {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": key, "GIT_CONFIG_VALUE_0": value}
            r = self.run_script("run", "--out", str(self.out), "--since", self.audited, extra_env=env)
            self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
            diff = (self.run_dir() / "selection.diff").read_text()
            self.assertIn("+++ b/b.rs\n", diff, key)
            self.assertNotIn("\x1b", diff, key)
            self.assertEqual((self.run_dir() / "diff-selection.txt").read_text(), "b.rs:1:8: replace b with ()\n", key)

    def test_the_diff_ignores_a_textconv_driver(self):
        attributes = self.tmp / "attributes"
        attributes.write_text("*.rs diff=upper\n")
        env = {"GIT_CONFIG_COUNT": "2", "GIT_CONFIG_KEY_0": "core.attributesFile", "GIT_CONFIG_VALUE_0": str(attributes),
               "GIT_CONFIG_KEY_1": "diff.upper.textconv", "GIT_CONFIG_VALUE_1": "tr a-z A-Z <"}
        self.assertIn("+FN B()", run_git_env(self.repo.root, env, "diff", self.audited, "HEAD"))  # the driver works
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, extra_env=env)
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        self.assertIn("+fn b() { 2 }", (self.run_dir() / "selection.diff").read_text())

    @unittest.skipIf(sys.platform == "win32", "Windows needs its system directories on PATH")
    def test_a_missing_git_is_a_usage_error(self):
        empty = self.tmp / "empty-path"
        empty.mkdir()
        r = self.run_script("run", "--out", str(self.out), "--whole", extra_env={"PATH": str(empty)})
        self.assertEqual(r.returncode, 1, r.stderr + r.stdout)
        self.assertIn("git was not found", r.stderr)
        self.assertNotIn("Traceback", r.stderr)

    def test_a_path_and_names_the_console_cannot_encode_do_not_fail_the_run(self):
        name = "b.rs:1:8: replace \u540d\u524d -> u32 with 0"
        self.configure([name], {name: "missed"})
        out = self.tmp / "out \u65e5\u672c"
        r = self.run_script("run", "--out", str(out), "--since", self.audited, console_encoding="cp1252")
        self.assertEqual(r.returncode, 0, r.stderr[-2000:])
        self.assertNotIn("UnicodeEncodeError", r.stderr)
        (run_dir,) = [d for d in out.iterdir() if d.is_dir()]
        self.assertEqual((run_dir / "still-missed.txt").read_text(encoding="utf-8"), name + "\n")
        r = self.run_script("compare", str(run_dir / "still-missed.txt"), str(run_dir / "still-missed.txt"),
                            console_encoding="cp1252")
        self.assertEqual(r.returncode, 0, r.stderr[-2000:])
        self.assertIn("carried (also missed there): b.rs:1:8: replace ?? -> u32 with 0", r.stdout)
        r = self.run_script("run", "--out", str(out), "--since", "no-such-\u65e5", console_encoding="cp1252")
        self.assertEqual(r.returncode, 1, r.stderr[-2000:])
        self.assertNotIn("Traceback", r.stderr)

    def test_a_failing_list_is_an_error_not_an_empty_selection(self):
        self.configure(["b.rs:1:8: replace b with ()"], list_fails=True)
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited)
        self.assertEqual(r.returncode, 3, r.stderr + r.stdout)
        summary = (self.run_dir() / "summary.md").read_text()
        self.assertIn("--list failed", summary)
        self.assertIn("error: package not found", summary)
        self.assertIn("untested.txt is incomplete: the diff phase never listed its selection", summary)

    def test_colour_settings_do_not_empty_the_staged_or_rebase_diff(self):
        env = {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "color.diff", "GIT_CONFIG_VALUE_0": "always"}
        (self.repo.root / "a.rs").write_text("fn a() { 5 }\n")
        run_git(self.repo.root, "add", "a.rs")
        r = self.run_script("run", "--out", str(self.out), "--staged", extra_env=env)
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        diff = (self.run_dir() / "selection.diff").read_text()
        self.assertIn("+++ b/a.rs\n", diff)
        self.assertNotIn("\x1b", diff)
        run_git(self.repo.root, "commit", "-q", "-m", "more")
        shutil.rmtree(self.out)
        r = self.run_script("run", "--out", str(self.out), "--rebase", "--old-base", self.base,
                            "--new-base", self.base, "--previous-head", self.audited, extra_env=env)
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        diff = (self.run_dir() / "selection.diff").read_text()
        self.assertIn("+++ b/b.rs\n", diff)
        self.assertNotIn("\x1b", diff)

    def test_timeouts_are_not_a_cargo_mutants_failure(self):
        self.configure(["b.rs:1:8: replace b with ()"], {"b.rs:1:8: replace b with ()": "timeout"})
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited)
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        self.assertNotIn("cargo-mutants failed", (self.run_dir() / "summary.md").read_text())

    @unittest.skipIf(sys.platform == "win32", "uses POSIX directory permissions")
    def test_a_tmp_directory_that_cannot_be_removed_is_reported(self):
        self.configure(["b.rs:1:8: replace b with ()"], lock_tmp=True)
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited)
        locked = self.run_dir() / "tmp" / "locked"
        self.addCleanup(lambda: locked.exists() and os.chmod(locked, 0o700))
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        self.assertIn("could not remove", r.stderr)
        self.assertIn("remove the directory by hand", r.stderr)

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
        for bad in ("--in-place", "--iterate", "--no-config", "--output=x", "--in-diff", "--list"):
            r = self.run_script("run", "--out", str(self.out), "--whole", "--", bad)
            self.assertEqual(r.returncode, 1, bad)
            self.assertIn("is not allowed", r.stderr)

    def test_staged_refuses_untracked_files(self):
        (self.repo.root / "scratch.txt").write_text("x")
        r = self.run_script("run", "--out", str(self.out), "--staged")
        self.assertEqual(r.returncode, 1)
        self.assertIn("untracked: scratch.txt", r.stderr)

    def test_staged_refuses_unstaged_edits(self):
        (self.repo.root / "a.rs").write_text("fn a() { 4 }\n")
        r = self.run_script("run", "--out", str(self.out), "--staged")
        self.assertEqual(r.returncode, 1)
        self.assertIn("not staged: a.rs", r.stderr)

    @unittest.skipUnless(
        mutants._filesystem_type(Path("/dev/shm")) == "tmpfs", "no tmpfs at /dev/shm"
    )
    def test_refuses_an_output_directory_on_tmpfs(self):
        with tempfile.TemporaryDirectory(dir="/dev/shm") as d:
            r = self.run_script("run", "--out", d, "--whole")
            self.assertEqual(r.returncode, 1)
            self.assertIn("is on tmpfs", r.stderr)
            self.assertIn("Pass --out a directory on disk outside this checkout", r.stderr)
            self.assertEqual(os.listdir(d), [])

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

    def test_a_stacked_rebase_leaves_out_the_branch_below_s_resolution(self):
        self.repo.commit({"low.rs": "a\nb\nc\n", "high.rs": "d\n"}, "base")
        run_git(self.repo.root, "checkout", "-q", "-b", "low")
        low1 = self.repo.commit({"low.rs": "a\nb-low\nc\n"}, "low")
        run_git(self.repo.root, "checkout", "-q", "-b", "high")
        high1 = self.repo.commit({"high.rs": "d-high\n"}, "high")
        run_git(self.repo.root, "checkout", "-q", "main")
        main2 = self.repo.commit({"low.rs": "a\nb-main\nc\n", "high.rs": "d-main\n"}, "main moves")
        self.repo.set_origin_main(main2)
        run_git(self.repo.root, "checkout", "-q", "-b", "low2", main2)
        low2 = self.repo.commit({"low.rs": "a\nb-low-resolved\nc\n"}, "low rebased")
        run_git(self.repo.root, "checkout", "-q", "-b", "high2", low2)
        self.repo.commit({"high.rs": "d-high-resolved\n"}, "high rebased")
        self.configure(["high.rs:1:1: replace d with ()", "low.rs:2:1: replace b with ()"])
        r = self.run_script(
            "run", "--out", str(self.out), "--rebase",
            "--old-base", low1, "--new-base", low2, "--previous-head", high1,
        )
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        diff = (self.run_dir() / "selection.diff").read_text()
        self.assertIn("+d-high-resolved", diff)
        self.assertNotIn("low.rs", diff)
        self.assertEqual((self.run_dir() / "diff-selection.txt").read_text(), "high.rs:1:1: replace d with ()\n")

    @unittest.skipIf(sys.platform == "win32", "uses a POSIX shell script as git")
    def test_a_failing_merge_tree_is_refused(self):
        base = self.repo.commit({"a.rs": "a\n"}, "base")
        head = self.repo.commit({"a.rs": "b\n"}, "head")
        real_git = shutil.which("git")
        shim = self.tmp / "shim"
        shim.mkdir()
        for code, stdout in ((128, "0" * 40), (2, "0" * 40), (0, "")):
            (shim / "git").write_text(
                "#!/bin/sh\n"
                'for a in "$@"; do if [ "$a" = merge-tree ]; then\n'
                f"  printf '%s\\n' '{stdout}'; echo 'fatal: shim says no' >&2; exit {code}\n"
                "fi; done\n"
                f'exec "{real_git}" "$@"\n'
            )
            (shim / "git").chmod(0o755)
            shutil.rmtree(self.out, ignore_errors=True)
            r = self.run_script("run", "--out", str(self.out), "--rebase", "--old-base", base, "--new-base", base,
                                "--previous-head", head,
                                extra_env={"PATH": str(shim) + os.pathsep + os.environ.get("PATH", "")})
            self.assertEqual(r.returncode, 1, (code, r.stderr + r.stdout))
            self.assertIn("git merge-tree --write-tree --merge-base failed", r.stderr, code)
            self.assertEqual(self.call_log(), [], code)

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

    def test_the_reruns_stop_at_the_budget_too(self):
        names = [f"a.rs:1:{i}: replace f{i} with ()" for i in range(1, 80)]
        self.configure(names, sleep=1.0)
        missed = self.tmp / "missed.txt"
        missed.write_text("".join(n + "\n" for n in names))
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, "--missed", str(missed),
                            "--budget", "0.4")
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        summary = (self.run_dir() / "summary.md").read_text()
        self.assertIn("## rerun", summary)
        self.assertIn("Stopped at the time limit", summary)
        self.assertIn("its rerun did not finish, so the fix is not verified", summary)
        caught = (self.run_dir() / "rerun" / "mutants.out" / "caught.txt").read_text().splitlines()
        still = (self.run_dir() / "still-missed.txt").read_text().splitlines()
        self.assertGreater(len(caught), 0)
        self.assertEqual(sorted(caught + still), sorted(names))
        self.assertIn("## diff", summary)

    def test_a_child_that_ignores_sigint_is_killed(self):
        self.configure([f"b.rs:1:{i}: replace g{i} with ()" for i in range(1, 80)], sleep=1.0, ignore_sigint=True)
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, "--budget", "0.3", "--reserve", "0",
                            timeout=120)
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        for line in self.pids.read_text().splitlines():
            for pid in map(int, line.split()):
                self.assertFalse(_alive(pid), pid)

    @unittest.skipIf(sys.platform == "win32", "sends SIGINT")
    def test_ctrl_c_stops_the_tree_and_exits_130(self):
        import signal

        self.configure([f"b.rs:1:{i}: replace g{i} with ()" for i in range(1, 80)], sleep=1.0)
        self.run_script("compare", os.devnull, os.devnull)  # sets self.argv and self.env
        argv = self.argv[:3] + ["run", "--out", str(self.out), "--since", self.audited]
        proc = subprocess.Popen(argv, cwd=self.repo.root, env=self.env, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True)
        deadline = time.monotonic() + 60
        while not (self.pids.exists() and self.pids.read_text().strip()) and time.monotonic() < deadline:
            time.sleep(0.2)
        time.sleep(2)
        proc.send_signal(signal.SIGINT)
        out, err = proc.communicate(timeout=90)
        self.assertEqual(proc.returncode, 130, err + out)
        self.assertIn("Interrupted", (self.run_dir() / "summary.md").read_text())
        self.assertTrue((self.run_dir() / "untested.txt").read_text())
        for line in self.pids.read_text().splitlines():
            for pid in map(int, line.split()):
                self.assertFalse(_alive(pid), pid)

    def test_a_failing_diff_list_keeps_the_rerun_results(self):
        self.configure(["a.rs:1:1: replace f with ()"], {"a.rs:1:1: replace f with ()": "missed"},
                       diff_list_fails=True)
        missed = self.tmp / "missed.txt"
        missed.write_text("a.rs:1:1: replace f with ()\n")
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, "--missed", str(missed))
        self.assertEqual(r.returncode, 3, r.stderr + r.stdout)
        self.assertEqual((self.run_dir() / "still-missed.txt").read_text(), "a.rs:1:1: replace f with ()\n")
        self.assertIn("error: diff list", (self.run_dir() / "summary.md").read_text())

    @unittest.skipIf(sys.platform == "win32", "sends SIGINT")
    def test_ctrl_c_while_the_diff_is_listed_keeps_the_rerun_results(self):
        import signal

        self.configure(["a.rs:1:1: replace f with ()"], {"a.rs:1:1: replace f with ()": "missed"},
                       diff_list_sleep=60)
        missed = self.tmp / "missed.txt"
        missed.write_text("a.rs:1:1: replace f with ()\n")
        self.run_script("compare", os.devnull, os.devnull)  # sets self.argv and self.env
        argv = self.argv[:3] + ["run", "--out", str(self.out), "--since", self.audited, "--missed", str(missed)]
        proc = subprocess.Popen(argv, cwd=self.repo.root, env=self.env, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True)
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            calls = self.call_log()
            if any("--in-diff" in c["args"] and "--list" in c["args"] for c in calls):
                break
            time.sleep(0.2)
        time.sleep(1)
        proc.send_signal(signal.SIGINT)
        out, err = proc.communicate(timeout=90)
        self.assertEqual(proc.returncode, 130, err + out)
        self.assertEqual((self.run_dir() / "still-missed.txt").read_text(), "a.rs:1:1: replace f with ()\n")
        self.assertIn("Interrupted while listing", (self.run_dir() / "summary.md").read_text())

    @unittest.skipIf(sys.platform == "win32", "sends SIGINT")
    def test_ctrl_c_during_the_reruns_says_untested_is_incomplete(self):
        import signal

        names = [f"a.rs:1:{i}: replace f{i} with ()" for i in range(1, 60)]
        self.configure(names + ["b.rs:1:1: replace g with ()"], sleep=1.0)
        missed = self.tmp / "missed.txt"
        missed.write_text("".join(n + "\n" for n in names))
        self.run_script("compare", os.devnull, os.devnull)  # sets self.argv and self.env
        argv = self.argv[:3] + ["run", "--out", str(self.out), "--since", self.audited, "--missed", str(missed)]
        proc = subprocess.Popen(argv, cwd=self.repo.root, env=self.env, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True)
        deadline = time.monotonic() + 60
        while not (self.pids.exists() and self.pids.read_text().strip()) and time.monotonic() < deadline:
            time.sleep(0.2)
        time.sleep(2)
        proc.send_signal(signal.SIGINT)
        out, err = proc.communicate(timeout=90)
        self.assertEqual(proc.returncode, 130, err + out)
        summary = (self.run_dir() / "summary.md").read_text()
        self.assertIn("untested.txt is incomplete: the diff phase never listed its selection", summary)
        self.assertFalse((self.run_dir() / "diff-selection.txt").exists())

    def test_the_budget_counts_the_time_spent_listing(self):
        self.configure(["b.rs:1:1: replace g with ()"], diff_list_sleep=8)
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, "--budget", "0.25", "--reserve", "0")
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        left = int(re.search(r"== diff: 1 mutants, (\d+) s left", r.stdout).group(1))
        self.assertLessEqual(left, 15 - 8)

    @unittest.skipIf(sys.platform == "win32", "sends SIGINT")
    def test_a_second_ctrl_c_while_stopping_still_stops_the_tree_and_keeps_the_results(self):
        import signal

        self.configure([f"b.rs:1:{i}: replace g{i} with ()" for i in range(1, 80)], sleep=1.0, ignore_sigint=True)
        self.run_script("compare", os.devnull, os.devnull)  # sets self.argv and self.env
        argv = self.argv[:3] + ["run", "--out", str(self.out), "--since", self.audited]
        proc = subprocess.Popen(argv, cwd=self.repo.root, env=self.env, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True)
        deadline = time.monotonic() + 60
        while not (self.pids.exists() and self.pids.read_text().strip()) and time.monotonic() < deadline:
            time.sleep(0.2)
        time.sleep(2)
        proc.send_signal(signal.SIGINT)
        time.sleep(2)  # inside the stop's grace, since the fake ignores SIGINT
        proc.send_signal(signal.SIGINT)
        out, err = proc.communicate(timeout=90)
        self.assertEqual(proc.returncode, 130, err + out)
        self.assertIn("Interrupted", (self.run_dir() / "summary.md").read_text())
        self.assertTrue((self.run_dir() / "untested.txt").read_text())
        for line in self.pids.read_text().splitlines():
            for pid in map(int, line.split()):
                self.assertFalse(_alive(pid), pid)

    def test_the_untested_count_counts_a_leaked_mutant_once(self):
        # The leak is in b.rs, which the fix diff touches, so the diff selects it too.
        requested = [f"b.rs:1:{i}: replace g{i} with ()" for i in range(1, 60)]
        leak = "b.rs:9:1: delete field x from struct S expression in g"
        self.configure(requested + [leak], leak=[leak], sleep=1.0)
        missed = self.tmp / "missed.txt"
        missed.write_text("".join(n + "\n" for n in requested))
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, "--missed", str(missed),
                            "--budget", "0.2", "--reserve", "0")
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        self.assertIn(leak, (self.run_dir() / "diff-selection.txt").read_text())
        lines = (self.run_dir() / "untested.txt").read_text().splitlines()
        self.assertEqual(lines.count(leak), 1)
        self.assertIn(f"- Untested: {len(lines)} (untested.txt)", (self.run_dir() / "summary.md").read_text())

    def test_a_console_that_cannot_encode_the_output_does_not_stall_the_run(self):
        self.configure(["b.rs:1:1: replace g with ()"], outcomes={"b.rs:1:1: replace g with ()": "missed"},
                       print="MISSED \u2192 note " + "x" * 200 + "\n", repeat=5000)
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, console_encoding="cp1252",
                            timeout=120)
        self.assertEqual(r.returncode, 0, r.stderr[-2000:])
        self.assertNotIn("UnicodeEncodeError", r.stderr)
        self.assertIn("\u2192", (self.run_dir() / "diff.log").read_text(encoding="utf-8"))
        self.assertEqual((self.run_dir() / "still-missed.txt").read_text(), "b.rs:1:1: replace g with ()\n")

    def test_a_requested_name_that_is_not_generated_is_kept_visible(self):
        self.configure(["b.rs:1:1: replace g with ()"])
        missed = self.tmp / "missed.txt"
        missed.write_bytes(b"\xef\xbb\xbfb.rs:1:1: replace g with ()\r\nb.rs:9:9: replace gone with ()\r\n")
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, "--missed", str(missed))
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        self.assertIn("settled, caught: b.rs:1:1: replace g with ()", (self.run_dir() / "summary.md").read_text())
        self.assertEqual((self.run_dir() / "not-generated.txt").read_text(), "b.rs:9:9: replace gone with ()\n")
        self.assertIn("Earlier MISSED but not generated at this head: 1", (self.run_dir() / "summary.md").read_text())

    def test_a_mutant_that_leaks_through_the_regex_filters_keeps_its_outcome(self):
        # In b.rs, which the fix diff touches, so the diff run selects the leak again.
        leak = "b.rs:2:1: delete field x from struct S expression in g"
        self.configure(["b.rs:1:1: replace g with ()", leak], outcomes={leak: "missed"}, leak=[leak])
        missed = self.tmp / "missed.txt"
        missed.write_text("b.rs:1:1: replace g with ()\n")
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, "--missed", str(missed))
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        self.assertIn(f"selected although no requested name matches it, missed: {leak}",
                      (self.run_dir() / "summary.md").read_text())
        self.assertIn(leak, (self.run_dir() / "still-missed.txt").read_text())
        lines = (self.run_dir() / "still-missed.txt").read_text().splitlines()
        self.assertIn(f"- Still MISSED: {len(lines)} (still-missed.txt)", (self.run_dir() / "summary.md").read_text())

    def test_an_unfinished_leaked_mutant_is_untested(self):
        requested = [f"a.rs:1:{i}: replace f{i} with ()" for i in range(1, 60)]
        leak = "a.rs:9:1: delete field x from struct S expression in f"
        self.configure(requested + [leak], leak=[leak], sleep=1.0)
        missed = self.tmp / "missed.txt"
        missed.write_text("".join(n + "\n" for n in requested))
        r = self.run_script("run", "--out", str(self.out), "--since", self.audited, "--missed", str(missed),
                            "--budget", "0.3")
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
        self.assertIn(leak, (self.run_dir() / "untested.txt").read_text())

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
    """What each --re pattern selects in real cargo-mutants (`--list`, no build).

    It selects every mutant with its file and text, and otherwise only "delete
    field" mutants, which cargo-mutants 27.1.0 does not filter by --re.
    """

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
                #[derive(Default)]
                pub struct S {
                    pub a: u32,
                    pub b: u32,
                }
                pub fn make(a: u32) -> S {
                    S { a, ..Default::default() }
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
                self.assertEqual([x for x in got if x.key == m.key], expected, m.name)
                others = [x.text for x in got if x.key != m.key]
                self.assertTrue(all(t.startswith("delete field ") for t in others), (m.name, others))


if __name__ == "__main__":
    unittest.main()
