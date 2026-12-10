#!/usr/bin/env python3
# Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
# Copyright by contributors to this project.
# SPDX-License-Identifier: (Apache-2.0 OR MIT)
"""Run cargo-mutants the way docs/dev/quality-criteria.md §6 "Mutation testing" requires.

The rules (which diff a round uses, the time caps, the order, what counts as
untested, when a whole-change rerun is required) live in §6. This script does
the mechanics, and runs the same way on Linux, macOS and Windows with only the
Python 3.9+ standard library:

* writes the diff with ``git diff --output`` (never a shell redirect);
* makes a new output directory for each run, outside the tree under test, and
  points cargo-mutants' copies of the tree at a directory on disk inside it
  (``TMPDIR``, ``TMP`` and ``TEMP``), removed when the run ends;
* reruns earlier ``MISSED`` and untested mutants by name, with each name's
  regex characters escaped, checking the selection with ``--list`` first;
* runs the diff, under a wall-clock budget, stopping the whole process tree
  when the time runs out;
* writes the untested list: mutants a stopped run did not finish, and the
  whole ``--list`` selection of a run that never started;
* compares the surviving mutants with an earlier head's still-``MISSED`` list.

Usage, from the worktree under test (see ``--help`` of each subcommand)::

    python3 scripts/mutants.py run --out ../mutants-runs --whole
    python3 scripts/mutants.py run --out ../mutants-runs --since <audited> \\
        --missed <earlier>/still-missed.txt --untested <earlier>/untested.txt
    python3 scripts/mutants.py run --out ../mutants-runs --rebase \\
        --old-base <old> --new-base <new> --previous-head <prev> \\
        --compare <prev-loop>/still-missed.txt
    python3 scripts/mutants.py run --out ../mutants-runs -- -p openjd-expr -f <path>
    python3 scripts/mutants.py run --out ../mutants-runs --staged   # before the implement commit
    python3 scripts/mutants.py compare <previous still-missed> <current still-missed>

Arguments after ``--`` go to every cargo-mutants call (``-p``, ``-f``, ``-j``).
Each run prints a summary and writes it, with the lists, to the new run
directory: ``summary.md``, ``still-missed.txt``, ``untested.txt``, ``not-generated.txt``
and, with ``--compare``, ``compare.txt``.
"""

from __future__ import annotations

import argparse
import datetime
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Sequence, Set, TextIO, Tuple

# The command that runs cargo. Tests replace it with a fake.
CARGO: List[str] = [os.environ.get("CARGO") or "cargo"]

# Seconds a stopped process tree gets to exit before it is killed.
STOP_GRACE_SECONDS = 20

# Seconds allowed for a `--list` call, which generates mutants but builds nothing.
LIST_TIMEOUT_SECONDS = 600
# The longest single wait for a child. A wait on Windows cannot be interrupted,
# so Ctrl-C reaches the script only between these slices.
WAIT_SLICE_SECONDS = 0.5

# Outcome files cargo-mutants writes in `mutants.out`, one mutant name per line.
OUTCOME_FILES = ("caught", "missed", "timeout", "unviable")

# Arguments the script owns, or that §6 forbids.
FORBIDDEN_ARGS = {
    "--in-place": "§6 never mutates the source tree",
    "--iterate": "§6 does not use --iterate",
    "--no-config": "it drops .cargo/mutants.toml's gitignore = true",
    "--output": "the script makes a new output directory for each run",
    "-o": "the script makes a new output directory for each run",
    "--in-diff": "use --whole, --staged, --since or --rebase",
    "-D": "use --whole, --staged, --since or --rebase",
    "--list": "the script runs --list itself",
    "-d": "run the script from the worktree under test",
    "--dir": "run the script from the worktree under test",
}

# `git diff` with the user's colour, external-diff, textconv and prefix settings
# overridden: a coloured diff reads to cargo-mutants as an empty one.
DIFF = ("diff", "--no-color", "--no-ext-diff", "--no-textconv", "--src-prefix=a/", "--dst-prefix=b/")

# Arguments that narrow a run without a diff.
SCOPING_ARGS = {"-f", "--file", "--re", "-F"}

# A mutant name as `--list` prints it: `<file>:<line>:<col>: <mutation text>`.
# The file part has no whitespace, so a line copied with its `MISSED` prefix is refused.
NAME_RE = re.compile(r"^(?P<file>[^\s:]\S*?):(?P<line>\d+):(?P<col>\d+): (?P<text>.+)$")

# Characters that are special in a Rust `regex` pattern, as `regex::escape` escapes them.
RUST_REGEX_META = set("\\.+*?()|[]{}^$#&-~")


class UsageError(Exception):
    """A problem with the arguments or the repository state; nothing was run."""


def rust_regex_escape(text: str) -> str:
    """Escape ``text`` so that the Rust regex crate matches it literally."""
    return "".join("\\" + c if c in RUST_REGEX_META else c for c in text)


@dataclass(frozen=True)
class Mutant:
    """One mutant, identified by file and mutation text; the position is informational."""

    file: str
    text: str
    line: int = 0
    col: int = 0

    @property
    def key(self) -> Tuple[str, str]:
        """File and mutation text: the identity that survives a fix moving the line."""
        return (self.file, self.text)

    @property
    def name(self) -> str:
        """The name in the form `--list` prints."""
        return f"{self.file}:{self.line}:{self.col}: {self.text}"

    def regex(self) -> str:
        """A `--re` pattern matching this mutant's file and text at any position."""
        return (
            "^"
            + rust_regex_escape(self.file)
            + r":\d+:\d+: "
            + rust_regex_escape(self.text)
            + "$"
        )


def parse_name(line: str) -> Optional[Mutant]:
    """Parse one `--list` line; return None for a line that is not a mutant name."""
    line = line.strip()
    m = NAME_RE.match(line)
    if not m:
        return None
    return Mutant(
        file=m.group("file").replace("\\", "/"),
        text=m.group("text"),
        line=int(m.group("line")),
        col=int(m.group("col")),
    )


def read_names(path: Path) -> List[Mutant]:
    """Read a list of mutant names, ignoring blank lines, comments, CRLF endings and a BOM."""
    out = []
    # utf-8-sig drops the BOM that PowerShell 5.1's `Out-File -Encoding utf8` writes.
    with open(path, encoding="utf-8-sig", errors="replace") as f:
        for raw in f:
            if not raw.strip() or raw.lstrip().startswith("#"):
                continue
            mutant = parse_name(raw)
            if mutant is None:
                raise UsageError(
                    f"{path}: not a mutant name (`<file>:<line>:<col>: <mutation>`, "
                    f"with no prefix such as MISSED): {raw.rstrip()!r}"
                )
            out.append(mutant)
    return out


def parse_list_output(text: str) -> List[Mutant]:
    """The mutants in `cargo mutants --list` output, skipping other lines."""
    return [m for m in (parse_name(line) for line in text.splitlines()) if m is not None]


def unique(mutants: Iterable[Mutant]) -> List[Mutant]:
    """The mutants without repeats, sorted by name, as write_names writes them."""
    return sorted({m.name: m for m in mutants}.values(), key=lambda m: m.name)


def write_names(path: Path, mutants: Iterable[Mutant]) -> None:
    """Write mutant names one per line with LF endings, sorted, without duplicates."""
    names = sorted({m.name for m in mutants})
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        for name in names:
            f.write(name + "\n")


def read_outcomes(output_dir: Path) -> Dict[str, List[Mutant]]:
    """The finished mutants of a run, by outcome, from `<output_dir>/mutants.out`."""
    result: Dict[str, List[Mutant]] = {}
    for outcome in OUTCOME_FILES:
        path = output_dir / "mutants.out" / f"{outcome}.txt"
        result[outcome] = read_names(path) if path.exists() else []
    return result


def unfinished(selection: Sequence[Mutant], outcomes: Dict[str, List[Mutant]]) -> List[Mutant]:
    """The selected mutants that have no outcome, matched by name (position included)."""
    done = {m.name for ms in outcomes.values() for m in ms}
    return [m for m in selection if m.name not in done]


@dataclass
class Comparison:
    """Survivors of this run matched against an earlier head's still-MISSED list."""

    carried: List[Mutant] = field(default_factory=list)
    new: List[Mutant] = field(default_factory=list)


def compare(previous: Sequence[Mutant], current: Sequence[Mutant]) -> Comparison:
    """Match by file and mutation text, never by line number."""
    previous_keys = {m.key for m in previous}
    result = Comparison()
    for m in sorted(current, key=lambda m: (m.file, m.line, m.col, m.text)):
        (result.carried if m.key in previous_keys else result.new).append(m)
    return result


# --- processes ----------------------------------------------------------------


@dataclass
class ProcResult:
    """How a child process ended."""

    returncode: Optional[int]
    stopped: bool
    interrupted: bool = False
    stdout: str = ""


def _session_members(sid: int) -> Set[int]:
    """The processes in session ``sid``, on Linux, from /proc; empty elsewhere."""
    members: Set[int] = set()
    proc_dir = Path("/proc")
    if not (proc_dir / "self" / "stat").exists():
        return members
    for entry in proc_dir.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            stat = (entry / "stat").read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        # Fields after the parenthesised command: state ppid pgrp session ...
        fields = stat[stat.rfind(")") + 2 :].split()
        if len(fields) > 3 and fields[3] == str(sid):
            members.add(int(entry.name))
    return members


def _descendants(pid: int) -> Set[int]:
    """The processes under ``pid``, from `ps` (macOS and other POSIX systems without /proc)."""
    try:
        out = subprocess.run(
            ["ps", "-A", "-o", "pid=,ppid="], capture_output=True, text=True, timeout=30, check=False
        ).stdout
    except (OSError, subprocess.TimeoutExpired):
        return set()
    children: Dict[int, List[int]] = {}
    for line in out.splitlines():
        parts = line.split()
        if len(parts) == 2 and parts[0].isdigit() and parts[1].isdigit():
            children.setdefault(int(parts[1]), []).append(int(parts[0]))
    found: Set[int] = set()
    todo = [pid]
    while todo:
        for child in children.get(todo.pop(), []):
            if child not in found:
                found.add(child)
                todo.append(child)
    return found


def _stop_tree(proc: subprocess.Popen) -> bool:
    """Stop a child started in its own process group or session, and every process under it.

    A Ctrl-C while it does is noted rather than raised, so it cannot leave the tree
    running. Returns whether one came.
    """
    got: List[int] = []
    main = threading.current_thread() is threading.main_thread()
    previous = signal.signal(signal.SIGINT, lambda signum, frame: got.append(signum)) if main else None
    try:
        _stop_tree_now(proc)
    finally:
        if main and previous is not None:
            signal.signal(signal.SIGINT, previous)
    return bool(got)


def _stop_tree_now(proc: subprocess.Popen) -> None:
    if proc.poll() is not None:
        return
    if sys.platform == "win32":
        try:
            os.kill(proc.pid, signal.CTRL_BREAK_EVENT)  # type: ignore[attr-defined]
        except OSError:
            pass
        # Every process in the group gets the CTRL_BREAK_EVENT, so when the
        # leader exits in time its children have had the same signal. When it
        # does not, kill the tree while the leader still names it.
        try:
            proc.wait(STOP_GRACE_SECONDS)
            return
        except subprocess.TimeoutExpired:
            pass
        try:
            subprocess.run(
                ["taskkill", "/T", "/F", "/PID", str(proc.pid)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
        except OSError:
            proc.kill()
    else:
        # cargo-mutants puts each cargo it runs in a process group of its own,
        # inside the session the child leads, so a signal to the child's group
        # does not reach them. Where /proc shows sessions, the session names the
        # tree at any time. Elsewhere, note the tree now, while every process in
        # it still has its parent.
        linux = Path("/proc/self/stat").exists()
        tree = set() if linux else _descendants(proc.pid)
        # SIGINT first, as Ctrl-C sends: cargo-mutants then stops its jobs itself.
        try:
            os.killpg(proc.pid, signal.SIGINT)
        except ProcessLookupError:
            pass
        try:
            proc.wait(STOP_GRACE_SECONDS)
        except subprocess.TimeoutExpired:
            pass
        # Then SIGKILL whatever is left: the leader's group, and every process
        # in the session now (Linux) or noted in the tree before the SIGINT.
        # Reading the session at kill time keeps a reused PID out of it.
        if linux:
            tree = _session_members(proc.pid)
        tree.discard(os.getpid())
        for pid in sorted(tree):
            try:
                os.kill(pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                pass
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
    proc.wait()


def echo(text: str, stream: Optional[TextIO] = None) -> None:
    """Print to the console, replacing what its encoding (cp1252 on many Windows hosts) cannot hold.

    Everything the script prints goes through here: a path or mutant name can hold
    any character.
    """
    stream = stream or sys.stdout
    encoding = getattr(stream, "encoding", None) or "utf-8"
    data = text.encode(encoding, errors="replace")
    buffer = getattr(stream, "buffer", None)
    try:
        if buffer is not None:
            stream.flush()
            buffer.write(data)
            buffer.flush()
        else:
            stream.write(data.decode(encoding, errors="replace"))
            stream.flush()
    except (OSError, ValueError):
        pass  # A closed or broken console must not stop the run; the log has the text.


def run_tree(
    cmd: Sequence[str],
    cwd: Path,
    env: Dict[str, str],
    timeout: Optional[float],
    log: Optional[Path] = None,
    capture: bool = False,
) -> ProcResult:
    """Run ``cmd`` in its own process group, stopping the whole tree at ``timeout`` seconds.

    Output goes to ``log`` (and the console), or is returned when ``capture`` is set.
    """
    windows = sys.platform == "win32"
    try:
        proc = subprocess.Popen(
            list(cmd),
            cwd=str(cwd),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            stdin=subprocess.DEVNULL,
            # A new process group (Windows) or session (POSIX), so the whole tree can be stopped.
            creationflags=getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0) if windows else 0,
            start_new_session=not windows,
        )
    except FileNotFoundError:
        raise UsageError(f"{cmd[0]} was not found; install it or put it on PATH") from None
    chunks: List[str] = []
    log_file = open(log, "w", encoding="utf-8", newline="\n") if log else None

    def pump() -> None:
        # Keep reading whatever happens: a reader that stops lets the pipe fill,
        # and then the child blocks on its next write.
        assert proc.stdout is not None
        for raw in iter(proc.stdout.readline, b""):
            text = raw.decode("utf-8", errors="replace").replace("\r\n", "\n")
            if log_file:
                log_file.write(text)
                log_file.flush()
            if capture:
                chunks.append(text)
            else:
                echo(text)

    reader = threading.Thread(target=pump, daemon=True)
    reader.start()
    stopped = interrupted = False
    try:
        wait_in_slices(proc, timeout)
    except subprocess.TimeoutExpired:
        stopped = True
        interrupted = _stop_tree(proc)
    except KeyboardInterrupt:
        stopped = interrupted = True
        _stop_tree(proc)
    reader.join(STOP_GRACE_SECONDS)
    if log_file:
        log_file.close()
    return ProcResult(
        returncode=proc.returncode,
        stopped=stopped,
        interrupted=interrupted,
        stdout="".join(chunks),
    )


def wait_in_slices(proc: subprocess.Popen, timeout: Optional[float]) -> None:
    """``proc.wait(timeout)``, in waits of at most WAIT_SLICE_SECONDS so Ctrl-C gets through."""
    deadline = None if timeout is None else time.monotonic() + timeout
    while True:
        left = None if deadline is None else deadline - time.monotonic()
        if left is not None and left <= 0:
            raise subprocess.TimeoutExpired(proc.args, timeout or 0)
        try:
            proc.wait(WAIT_SLICE_SECONDS if left is None else min(WAIT_SLICE_SECONDS, left))
            return
        except subprocess.TimeoutExpired:
            pass


def git(cwd: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess:
    """Run git, returning its output as text."""
    try:
        result = subprocess.run(
            ["git", *args],
            cwd=str(cwd),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
    except FileNotFoundError:
        raise UsageError("git was not found; install it or put it on PATH") from None
    if check and result.returncode != 0:
        raise UsageError(f"git {' '.join(args)} failed: {result.stderr.strip()}")
    return result


def rev(cwd: Path, ref: str) -> str:
    """The commit ID of ``ref``."""
    return git(cwd, "rev-parse", "--verify", "--quiet", f"{ref}^{{commit}}", check=False).stdout.strip()


def merge_base(cwd: Path, a: str, b: str) -> str:
    """The merge base of two commits."""
    return git(cwd, "merge-base", a, b).stdout.strip()


# --- the diff -----------------------------------------------------------------


@dataclass
class DiffChoice:
    """The diff a run mutates, and how it was made."""

    path: Path
    description: str
    empty: bool


def write_diff(args: argparse.Namespace, tree: Path, run_dir: Path) -> Optional[DiffChoice]:
    """Write the diff the chosen mode needs into the run directory."""
    path = run_dir / "selection.diff"
    target = args.target
    if args.whole:
        base = merge_base(tree, "HEAD", target)
        git(tree, *DIFF, f"--output={path}", base, "HEAD")
        description = f"whole change: git diff {base[:12]} HEAD"
    elif args.staged:
        base = merge_base(tree, "HEAD", target)
        git(tree, *DIFF, "--cached", f"--output={path}", base)
        description = f"staged change: git diff --cached {base[:12]}"
    elif args.since:
        audited = rev(tree, args.since)
        if not audited:
            raise UsageError(f"--since {args.since}: not a commit")
        head = rev(tree, "HEAD")
        base_now = merge_base(tree, head, target)
        base_then = merge_base(tree, audited, target)
        if base_now != base_then:
            raise UsageError(
                f"commits from {target} entered the branch after {audited[:12]} "
                f"(merge base {base_then[:12]} then, {base_now[:12]} now); "
                "§6 requires the whole change's diff: use --whole --budget 30"
            )
        git(tree, *DIFF, f"--output={path}", audited, "HEAD")
        description = f"fix diff: git diff {audited[:12]} HEAD"
    elif args.rebase:
        commits = {}
        for name in ("old_base", "new_base", "previous_head"):
            value = getattr(args, name)
            if not value:
                raise UsageError(f"--rebase needs --{name.replace('_', '-')}")
            commits[name] = rev(tree, value)
            if not commits[name]:
                raise UsageError(f"--{name.replace('_', '-')} {value}: not a commit")
        merged = git(
            tree,
            "merge-tree",
            "--write-tree",
            "--merge-base",
            commits["old_base"],
            commits["new_base"],
            commits["previous_head"],
            check=False,
        )
        # Exit 0 is a clean merge and 1 a merge with conflicts; both print the tree first.
        if merged.returncode not in (0, 1) or not merged.stdout.strip():
            raise UsageError(
                "git merge-tree --write-tree --merge-base failed (it needs git 2.40 or "
                f"later): {merged.stderr.strip()}"
            )
        merged_tree = merged.stdout.splitlines()[0].strip()
        git(tree, *DIFF, f"--output={path}", merged_tree, "HEAD")
        description = (
            f"conflict-resolution diff: git diff {merged_tree[:12]} HEAD, where "
            f"{merged_tree[:12]} is git merge-tree --write-tree --merge-base "
            f"{commits['old_base'][:12]} {commits['new_base'][:12]} {commits['previous_head'][:12]}"
        )
    else:
        return None
    empty = path.stat().st_size == 0
    return DiffChoice(path=path, description=description, empty=empty)


# --- the run ------------------------------------------------------------------


def _is_within(path: Path, root: Path) -> bool:
    try:
        path.relative_to(root)
        return True
    except ValueError:
        return False


def _filesystem_type(path: Path) -> Optional[str]:
    """The filesystem type holding ``path`` on Linux, from /proc/self/mounts."""
    mounts = Path("/proc/self/mounts")
    if not mounts.exists():
        return None
    best, best_type = "", None
    target = str(path)
    for line in mounts.read_text(encoding="utf-8", errors="replace").splitlines():
        parts = line.split()
        if len(parts) < 3:
            continue
        point = parts[1].replace("\\040", " ")
        if (target == point or target.startswith(point.rstrip("/") + "/")) and len(point) >= len(best):
            best, best_type = point, parts[2]
    return best_type


def check_tree(tree: Path, staged: bool) -> None:
    """The copies hold the working tree, so it must hold exactly the code under test."""
    status = git(tree, "status", "--porcelain", "--untracked-files=all").stdout.splitlines()
    problems = []
    for line in status:
        index, work = line[0], line[1]
        if line.startswith("??"):
            problems.append(f"untracked: {line[3:]}")
        elif not staged:
            problems.append(f"uncommitted: {line[3:]}")
        elif work != " ":
            problems.append(f"not staged: {line[3:]}")
        del index
    if problems:
        raise UsageError(
            "cargo-mutants copies the working tree, so it must hold only the code under "
            + ("test (stage the change, move scratch files out)" if staged else "test (commit or move these)")
            + ":\n  "
            + "\n  ".join(problems)
        )


def check_extra_args(extra: Sequence[str]) -> None:
    for arg in extra:
        flag = arg.split("=", 1)[0]
        if flag in FORBIDDEN_ARGS:
            raise UsageError(f"{flag} is not allowed: {FORBIDDEN_ARGS[flag]}")


@dataclass
class Phase:
    """One cargo-mutants call and what came of it."""

    name: str
    command: List[str]
    selection: List[Mutant]
    output_dir: Path
    started: bool = False
    stopped: bool = False
    returncode: Optional[int] = None
    outcomes: Dict[str, List[Mutant]] = field(default_factory=dict)
    summary_line: str = ""
    note: str = ""
    listed: bool = True

    def unfinished(self) -> List[Mutant]:
        """The selection when the run never started, otherwise what it did not finish."""
        if not self.started:
            return list(self.selection)
        return unfinished(self.selection, self.outcomes)

    def failed(self) -> bool:
        """cargo-mutants itself failed: not 0 (all caught), 2 (missed) or 3 (timeouts)."""
        return self.started and not self.stopped and self.returncode not in (0, 2, 3)


@dataclass
class RerunResult:
    """What the reruns by name showed about each earlier mutant."""

    settled: List[Tuple[Mutant, str]] = field(default_factory=list)
    still_missed: List[Tuple[Mutant, str]] = field(default_factory=list)
    untested: List[Mutant] = field(default_factory=list)
    gone: List[Mutant] = field(default_factory=list)
    # Mutants the rerun selected that no requested name matches, with their outcome
    # (None when unfinished). cargo-mutants 27.1.0 applies neither --re nor
    # --exclude-re to "delete field ... from struct ... expression" mutants.
    extra: List[Tuple[Mutant, Optional[str]]] = field(default_factory=list)


def settle_reruns(
    missed: Sequence[Mutant], untested: Sequence[Mutant], phase: Optional[Phase]
) -> RerunResult:
    """Apply §6's rules to the outcomes of the reruns by name.

    An earlier ``MISSED`` mutant is settled only when every current mutant with
    its file and text was caught or is unviable (no longer builds); one whose
    rerun did not finish stays ``MISSED``. An earlier untested mutant that
    finishes takes its new outcome, and one that does not stays untested. Any
    other mutant the rerun selected is reported in ``extra``.
    """
    result = RerunResult()
    finished: Dict[str, str] = {}
    by_key: Dict[Tuple[str, str], List[Mutant]] = {}
    if phase is not None:
        if phase.started:
            finished = {m.name: o for o, ms in phase.outcomes.items() for m in ms}
        for m in phase.selection:
            by_key.setdefault(m.key, []).append(m)
    requested = {m.key for m in list(missed) + list(untested)}
    if phase is not None:
        for m in phase.selection:
            if m.key not in requested:
                result.extra.append((m, finished.get(m.name)))
    seen: Set[Tuple[str, str]] = set()
    for earlier, was_missed in [(m, True) for m in missed] + [(m, False) for m in untested]:
        if earlier.key in seen:
            continue
        seen.add(earlier.key)
        current = by_key.get(earlier.key, [])
        if not current:
            result.gone.append(earlier)
            continue
        outcomes = [finished.get(m.name) for m in current]
        if was_missed and all(o in ("caught", "unviable") for o in outcomes):
            result.settled.extend((m, o or "") for m, o in zip(current, outcomes))
            continue
        for m, o in zip(current, outcomes):
            if o == "missed":
                result.still_missed.append((m, "MISSED"))
            elif o is None and was_missed:
                result.still_missed.append((m, "MISSED: its rerun did not finish, so the fix is not verified"))
            elif o is None:
                result.untested.append(m)
            elif was_missed and o == "timeout":
                result.still_missed.append((m, "MISSED earlier, TIMEOUT now"))
            elif not was_missed:
                result.settled.append((m, o))
    return result


class Runner:
    """Runs the phases of one `run` invocation and writes its results."""

    def __init__(self, args: argparse.Namespace, extra: List[str]):
        self.args = args
        self.extra = extra
        self.tree = Path(git(Path.cwd(), "rev-parse", "--show-toplevel").stdout.strip()).resolve()
        check_tree(self.tree, args.staged)
        self.start = time.monotonic()
        self.deadline = None if not args.budget else self.start + args.budget * 60
        out_parent = Path(args.out).resolve()
        if _is_within(out_parent, self.tree):
            raise UsageError(f"--out {out_parent} is inside the tree under test {self.tree}")
        out_parent.mkdir(parents=True, exist_ok=True)
        fs = _filesystem_type(out_parent)
        if fs in ("tmpfs", "ramfs"):
            raise UsageError(
                f"--out {out_parent} is on {fs}, which holds files in memory, and each "
                "copy of the tree holds its own build output. Pass --out a directory "
                "on disk outside this checkout, such as ../mutants-runs"
            )
        stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
        self.run_dir = Path(tempfile.mkdtemp(prefix=f"{args.label}-{stamp}-", dir=str(out_parent)))
        self.tmp_dir = self.run_dir / "tmp"
        self.tmp_dir.mkdir()
        self.env = dict(os.environ)
        for var in ("TMPDIR", "TMP", "TEMP"):
            self.env[var] = str(self.tmp_dir)
        # Each copy builds in its own target/ under TMPDIR; a shared CARGO_TARGET_DIR
        # would let parallel jobs, or a later mutant, reuse another tree's build.
        for var in ("CARGO_MUTANTS_OUTPUT", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"):
            self.env.pop(var, None)
        self.phases: List[Phase] = []
        self.notes: List[str] = []
        self.interrupted = False
        self.list_failed = False
        self.scoped = any(a.split("=", 1)[0] in SCOPING_ARGS for a in extra)

    def remaining(self, reserve_minutes: float = 0) -> Optional[float]:
        if self.deadline is None:
            return None
        return self.deadline - reserve_minutes * 60 - time.monotonic()

    def list_mutants(self, selection: List[str]) -> List[Mutant]:
        cmd = CARGO + ["mutants", "--list", *selection, *self.extra]
        result = run_tree(cmd, self.tree, self.env, LIST_TIMEOUT_SECONDS, capture=True)
        if result.interrupted:
            raise KeyboardInterrupt
        if result.stopped or result.returncode != 0:
            raise UsageError(
                f"{' '.join(cmd)} failed ({'timed out' if result.stopped else result.returncode}):\n"
                + result.stdout
            )
        return parse_list_output(result.stdout)

    def run_phase(self, name: str, selection_args: List[str], reserve: float = 0) -> Phase:
        """List the selection, then run it in the time left once it is listed, less ``reserve`` minutes."""
        output_dir = self.run_dir / name
        output_dir.mkdir()
        cmd = CARGO + ["mutants", *selection_args, *self.extra, "--output", str(output_dir)]
        phase = Phase(name=name, command=cmd, selection=[], output_dir=output_dir)
        self.phases.append(phase)
        if self.interrupted:
            phase.listed = False
            phase.note = "not started or listed: the run was interrupted, so untested.txt leaves out its selection"
            return phase
        try:
            phase.selection = self.list_mutants(selection_args)
        except KeyboardInterrupt:
            self.interrupted = True
            phase.listed = False
            phase.note = "interrupted while listing its selection, so untested.txt leaves out that selection"
            return phase
        except UsageError as e:
            self.list_failed = True
            phase.listed = False
            phase.note = f"its --list failed, so untested.txt leaves out its selection: {e}"
            return phase
        write_names(self.run_dir / f"{name}-selection.txt", phase.selection)
        if not phase.selection:
            phase.note = "selects no mutants"
            return phase
        timeout = self.remaining(reserve)
        if timeout is not None and timeout <= 0:
            phase.note = "not started: no time left"
            return phase
        left = f", {int(timeout)} s left" if timeout is not None else ""
        echo(f"\n== {name}: {len(phase.selection)} mutants{left}\n$ {' '.join(cmd)}\n")
        phase.started = True
        log = self.run_dir / f"{name}.log"
        result = run_tree(cmd, self.tree, self.env, timeout, log=log)
        phase.stopped = result.stopped
        phase.returncode = result.returncode
        self.interrupted = self.interrupted or result.interrupted
        phase.outcomes = read_outcomes(output_dir)
        for line in log.read_text(encoding="utf-8", errors="replace").splitlines():
            if re.match(r"^\d+ mutants? tested", line.strip()):
                phase.summary_line = line.strip()
        if result.interrupted:
            phase.note = "interrupted"
        elif result.stopped:
            phase.note = "stopped at the time limit"
        elif result.returncode == 4:
            phase.note = "the baseline tests failed, so no mutant was tested"
        elif phase.failed():
            phase.note = f"cargo-mutants failed (exit {result.returncode}); see {name}.log"
        return phase

    def execute(self) -> int:
        args = self.args
        rerun_missed = read_names(Path(args.missed)) if args.missed else []
        rerun_untested = read_names(Path(args.untested)) if args.untested else []
        previous = read_names(Path(args.compare)) if args.compare else None
        diff = write_diff(args, self.tree, self.run_dir)

        # 1. Reruns by name, one --re per mutant: the file and text, escaped, at any position.
        rerun_regexes = sorted({m.regex() for m in rerun_missed + rerun_untested})
        rerun_phase = None
        if rerun_regexes:
            files = sorted({m.file for m in rerun_missed + rerun_untested})
            selection_args = [a for f in files for a in ("-f", f)]
            selection_args += [a for r in rerun_regexes for a in ("--re", r)]
            rerun_phase = self.run_phase("rerun", selection_args)
        reruns = settle_reruns(rerun_missed, rerun_untested, rerun_phase)

        # 2. The diff, less the mutants just rerun, leaving the reserve for hand mutations.
        diff_phase = None
        if diff is not None and diff.empty:
            self.notes.append(f"The {diff.description} is empty, so it selects no mutants.")
        elif diff is not None or self.scoped or not rerun_regexes:
            selection_args = ["--in-diff", str(diff.path)] if diff is not None else []
            selection_args += [a for r in rerun_regexes for a in ("--exclude-re", r)]
            reserve = args.reserve if self.deadline is not None else 0
            name = "diff" if diff is not None else "selection"
            diff_phase = self.run_phase(name, selection_args, reserve)

        still_missed = [m for m, _ in reruns.still_missed]
        still_missed += [m for m, o in reruns.extra if o == "missed"]
        untested = list(reruns.untested)
        if rerun_phase is not None and rerun_phase.started:
            untested += [m for m, o in reruns.extra if o is None]
        not_generated = [m for m in rerun_missed if m in reruns.gone]
        if diff_phase is not None:
            still_missed += diff_phase.outcomes.get("missed", [])
            untested += diff_phase.unfinished()
        still_missed = unique(still_missed)
        untested = unique(untested)
        write_names(self.run_dir / "still-missed.txt", still_missed)
        write_names(self.run_dir / "untested.txt", untested)
        write_names(self.run_dir / "not-generated.txt", not_generated)
        comparison = compare(previous, still_missed) if previous is not None else None
        if comparison is not None:
            with open(self.run_dir / "compare.txt", "w", encoding="utf-8", newline="\n") as f:
                f.write(format_comparison(comparison, Path(args.compare)))

        summary = self.summary(diff, reruns, still_missed, untested, not_generated, comparison)
        (self.run_dir / "summary.md").write_text(summary, encoding="utf-8")
        echo("\n" + summary + "\n")
        if self.interrupted:
            return 130
        if self.list_failed or any(p.failed() for p in self.phases):
            return 3
        return 0

    def summary(
        self,
        diff: Optional[DiffChoice],
        reruns: RerunResult,
        still_missed: List[Mutant],
        untested: List[Mutant],
        not_generated: List[Mutant],
        comparison: Optional[Comparison],
    ) -> str:
        head = rev(self.tree, "HEAD")
        elapsed = (time.monotonic() - self.start) / 60
        budget = f"{self.args.budget:g} min" if self.args.budget else "none"
        lines = [
            f"# cargo-mutants run at {head[:12]}",
            "",
            f"- Run directory: {self.run_dir}",
            f"- Diff: {diff.description if diff else 'none (the selection is the arguments after --)'}",
            f"- Budget: {budget}; took {elapsed:.1f} min",
        ]
        if self.extra:
            lines.append(f"- Arguments after --: {' '.join(self.extra)}")
        lines += [f"- {note}" for note in self.notes]
        for phase in self.phases:
            counts = ", ".join(f"{len(phase.outcomes.get(o, []))} {o}" for o in OUTCOME_FILES)
            lines += ["", f"## {phase.name}", "", "```", " ".join(phase.command), "```", ""]
            if phase.listed:
                lines.append(f"- Selected: {len(phase.selection)} ({phase.name}-selection.txt)")
            if phase.note:
                lines.append(f"- {phase.note[0].upper()}{phase.note[1:]}.")
            if phase.started:
                lines.append(f"- {phase.summary_line or 'No summary line'}; files: {counts}")
                lines.append(f"- Unfinished: {len(phase.unfinished())}")
                lines += [f"- MISSED {m.name}" for m in phase.outcomes.get("missed", [])]
        if reruns.settled or reruns.still_missed or reruns.gone or reruns.untested:
            lines += ["", "## Earlier mutants rerun by name", ""]
            lines += [f"- settled, {o or 'caught'}: {m.name}" for m, o in reruns.settled]
            lines += [f"- {why}: {m.name}" for m, why in reruns.still_missed]
            lines += [f"- untested: {m.name}" for m in reruns.untested]
            lines += [f"- not generated at this head: {m.name}" for m in reruns.gone]
            lines += [
                f"- selected although no requested name matches it, {o or 'unfinished'}: {m.name}"
                for m, o in reruns.extra
            ]
        lines += [
            "",
            "## Results",
            "",
            f"- Still MISSED: {len(still_missed)} (still-missed.txt)",
            f"- Untested: {len(untested)} (untested.txt)",
        ]
        lines += [f"  - {m.name}" for m in sorted(untested, key=lambda m: m.name)[:50]]
        if len(untested) > 50:
            lines.append(f"  - ... and {len(untested) - 50} more")
        unlisted = [p.name for p in self.phases if not p.listed]
        if unlisted:
            lines.append(
                f"- untested.txt is incomplete: the {', '.join(unlisted)} phase never listed "
                "its selection, all of which is untested"
            )
        if not_generated:
            lines.append(
                f"- Earlier MISSED but not generated at this head: {len(not_generated)} "
                "(not-generated.txt). Check each by hand: deleted code settles it, but a "
                "renamed file or a mistyped name does not."
            )
        if comparison is not None:
            lines.append(
                f"- Against {self.args.compare}: {len(comparison.carried)} also missed there, "
                f"{len(comparison.new)} new (compare.txt)"
            )
        return "\n".join(lines) + "\n"

    def cleanup(self) -> None:
        failed: List[str] = []

        def on_error(func, path, _exc):  # read-only files on Windows
            try:
                os.chmod(path, 0o700)
                func(path)
            except OSError:
                failed.append(path)

        if self.tmp_dir.is_dir() and _is_within(self.tmp_dir, self.run_dir):
            shutil.rmtree(self.tmp_dir, onerror=on_error)
        if failed:
            echo(
                f"mutants.py: could not remove {len(failed)} files under {self.tmp_dir} "
                f"(the first is {failed[0]}); remove the directory by hand\n",
                sys.stderr,
            )


def format_comparison(comparison: Comparison, previous: Path) -> str:
    lines = [f"# Compared with {previous}, by file and mutation text", ""]
    lines += [f"carried (also missed there): {m.name}" for m in comparison.carried]
    lines += [f"new: {m.name}" for m in comparison.new]
    return "\n".join(lines) + "\n"


# --- command line -------------------------------------------------------------


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="mutants.py",
        description=(
            'Run cargo-mutants as docs/dev/quality-criteria.md §6 "Mutation testing" requires. '
            "Arguments after -- go to every cargo-mutants call."
        ),
    )
    sub = parser.add_subparsers(dest="command", required=True)

    run = sub.add_parser("run", help="run cargo-mutants on a diff, with reruns, a budget and lists")
    run.add_argument("--out", required=True, help="directory (outside the tree) to make this run's directory in")
    run.add_argument("--label", default="run", help="prefix of the run directory's name")
    mode = run.add_mutually_exclusive_group()
    mode.add_argument("--whole", action="store_true", help="the whole change: merge-base(HEAD, target)..HEAD")
    mode.add_argument("--staged", action="store_true", help="the staged change against merge-base(HEAD, target)")
    mode.add_argument("--since", metavar="AUDITED", help="the fix diff: AUDITED..HEAD")
    mode.add_argument("--rebase", action="store_true", help="a rebase audit's conflict-resolution diff")
    run.add_argument("--target", default="origin/main", help="the PR's target branch (default origin/main)")
    run.add_argument("--old-base", help="with --rebase: the commit the previous head sat on")
    run.add_argument("--new-base", help="with --rebase: the commit the branch now sits on")
    run.add_argument("--previous-head", help="with --rebase: the branch head before the move")
    run.add_argument("--missed", metavar="FILE", help="earlier MISSED mutants to rerun by name first")
    run.add_argument("--untested", metavar="FILE", help="earlier untested mutants to rerun by name first")
    run.add_argument("--compare", metavar="FILE", help="a previous head's still-MISSED list to compare with")
    run.add_argument(
        "--budget",
        type=float,
        metavar="MIN",
        help="wall-clock minutes for the run (default 30 with --since, 20 with --rebase, none otherwise; 0 for none)",
    )
    run.add_argument(
        "--reserve",
        type=float,
        default=10,
        metavar="MIN",
        help="minutes of the budget left after the diff run, for hand mutations and probes (default 10)",
    )

    cmp_ = sub.add_parser("compare", help="compare a still-MISSED list with a previous head's")
    cmp_.add_argument("previous")
    cmp_.add_argument("current")
    return parser


def main(argv: Optional[Sequence[str]] = None) -> int:
    argv = list(sys.argv[1:] if argv is None else argv)
    extra: List[str] = []
    if "--" in argv:
        i = argv.index("--")
        argv, extra = argv[:i], argv[i + 1 :]
    args = build_parser().parse_args(argv)
    try:
        if args.command == "compare":
            result = compare(read_names(Path(args.previous)), read_names(Path(args.current)))
            echo(format_comparison(result, Path(args.previous)))
            return 0
        check_extra_args(extra)
        if args.budget is None:
            args.budget = 30.0 if args.since else 20.0 if args.rebase else 0.0
        if not args.rebase and (args.old_base or args.new_base or args.previous_head):
            raise UsageError("--old-base, --new-base and --previous-head go with --rebase")
        has_mode = args.whole or args.staged or args.since or args.rebase
        scoped = any(a.split("=", 1)[0] in SCOPING_ARGS for a in extra)
        if not (has_mode or args.missed or args.untested or scoped):
            raise UsageError(
                "choose a diff (--whole, --staged, --since or --rebase), reruns (--missed, "
                "--untested), or a file (-- -f <path>): a whole crate takes hours"
            )
        runner = Runner(args, extra)
        try:
            return runner.execute()
        except KeyboardInterrupt:
            echo("mutants.py: interrupted\n", sys.stderr)
            return 130
        finally:
            runner.cleanup()
    except UsageError as e:
        echo(f"mutants.py: {e}\n", sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
