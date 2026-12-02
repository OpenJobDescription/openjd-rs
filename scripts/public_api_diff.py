#!/usr/bin/env python3
# Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
# Copyright by contributors to this project.
# SPDX-License-Identifier: (Apache-2.0 OR MIT)
"""Summarize how a change alters the public API listings, in Markdown.

The listings are the committed `specs/<crate>/public-api*.txt` files that
`scripts/check_public_api.sh` generates and CI keeps in step with the code, so
diffing them between two revisions diffs the public API. This script reads
them from git and prints a Markdown summary for reviewers. For each crate it
gives what was removed, what changed signature, and what was added. Items are
grouped by the type they belong to, and type paths are shortened so that
signatures read like source.

It only reads files from git; it never builds or runs the code under review.
The listings come from the change under review, so they are untrusted: only
lines of printable ASCII without a backtick or `@` are read, which is every
line cargo-public-api writes, and every string taken from them is printed
inside a code span. A listing therefore cannot add mentions, links, or markup
to the comment, and a listing path names a crate only in lowercase letters,
digits, `-` and `_`.

Usage:
    scripts/public_api_diff.py BASE HEAD     # BASE and HEAD are git revisions
"""

from __future__ import annotations

import re
import subprocess
import sys
from collections import defaultdict
from dataclasses import dataclass

# Marker the CI workflow uses to find and update its own comment.
MARKER = "<!-- public-api-diff -->"

# A crate section with more bullets than this is folded.
FOLD_AFTER = 15

# GitHub rejects a comment longer than 65,536 characters.
MAX_COMMENT_CHARS = 60_000

# A listing line as cargo-public-api writes it: printable ASCII with no
# backtick (which would end a code span) and no `@` (a mention).
SAFE_LINE = re.compile(r"[\x20-\x3f\x41-\x5f\x61-\x7e]{1,2000}")

CRITERIA = "https://github.com/OpenJobDescription/openjd-rs/blob/main/docs/dev/quality-criteria.md"

# Trait impls that carry no meaning for a reader of the API.
NOISE_TRAITS = {"StructuralPartialEq"}

TYPE_KINDS = ("struct", "enum", "trait", "union")
KINDS = ("async fn", "const fn", "unsafe fn", "fn", "struct", "enum", "trait",
         "type", "const", "static", "mod", "use", "macro", "union")
FN_KINDS = ("fn", "async fn", "const fn", "unsafe fn")


@dataclass(frozen=True)
class Item:
    """One line of a listing."""

    kind: str  # a KINDS entry, or "field", "variant", "impl"
    path: str  # the item's full path; for an impl, the implementing type
    sig: str  # the line after `pub` and any attributes
    attrs: str  # leading attributes, such as `#[non_exhaustive]`
    trait: str = ""  # for an impl, the trait

    @property
    def name(self) -> str:
        return self.path.rsplit("::", 1)[-1]

    @property
    def parent(self) -> str:
        return self.path.rsplit("::", 1)[0]


def git(*args: str) -> str:
    # Bad bytes become U+FFFD, which `SAFE_LINE` rejects, so a listing that
    # is not UTF-8 shows up as skipped lines rather than a crash.
    return subprocess.run(["git", *args], check=True, capture_output=True,
                          encoding="utf-8", errors="replace").stdout


def listing_files(rev: str) -> list[str]:
    out = git("ls-tree", "-r", "--name-only", rev, "--", "specs")
    return [p for p in out.splitlines()
            if re.fullmatch(r"specs/[a-z0-9_-]+/public-api(\.[a-z0-9]+)?\.txt", p)]


def read(rev: str, path: str) -> tuple[list[str], int]:
    """The listing's lines that look like API items (`SAFE_LINE`), and how
    many lines were left out for not looking like one."""
    try:
        lines = git("show", f"{rev}:{path}").splitlines()
    except subprocess.CalledProcessError:
        return [], 0  # the listing does not exist at this revision
    kept = [line for line in lines if not line.strip() or SAFE_LINE.fullmatch(line)]
    return kept, len(lines) - len(kept)


def strip_generics(s: str) -> str:
    out, depth = [], 0
    for c in s:
        if c == "<":
            depth += 1
        elif c == ">":
            depth -= 1
        elif depth == 0:
            out.append(c)
    return "".join(out).strip()


PATH = re.compile(r"\b(?:[a-z_][a-z0-9_]*::)+([A-Za-z_][A-Za-z0-9_]*)")


def short(s: str) -> str:
    """Shorten every path in `s` to its last segment: `core::option::Option`
    becomes `Option`."""
    return PATH.sub(lambda m: m.group(1), s)


def head_path(body: str) -> str:
    """The path an item line starts with, up to its generics, signature or
    type."""
    m = re.match(r"((?:[A-Za-z_][A-Za-z0-9_]*::)*[A-Za-z_][A-Za-z0-9_]*)", body)
    return m.group(1) if m else body


IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def drop_owner_generics(body: str) -> str:
    """`body` with the generic arguments between the segments of its leading
    path removed: `Manifest<P, K>::new(..)` becomes `Manifest::new(..)`.

    cargo-public-api names a generic type's members with the type's
    arguments, and without this every member of `Manifest<P, K>` would share
    the path `Manifest`. Generics after the last segment, such as a type's
    own parameters, are kept.
    """
    out, i = [], 0
    while m := IDENT.match(body, i):
        out.append(m.group())
        i = j = m.end()
        if body.startswith("<", j):
            depth, k = 0, j
            for k in range(j, len(body)):
                depth += {"<": 1, ">": -1}.get(body[k], 0)
                if depth == 0:
                    break
            if depth or not body.startswith("::", k + 1):
                break
            j = k + 1
        if not body.startswith("::", j):
            break
        out.append("::")
        i = j + 2
    return "".join(out) + body[i:]


def parse(lines: list[str]) -> tuple[list[Item], dict[str, str]]:
    """The listing's items, and each listed type's defining path.

    The members of a trait impl are the trait's, so only the impl itself is
    kept. cargo-public-api follows each type's entry with its impls, which
    name the type by the path that defines it.
    """
    items: list[Item] = []
    defined_at: dict[str, str] = {}
    current_type: str | None = None
    trait_impl_of: str | None = None  # the type of the trait impl being read
    for raw in lines:
        line = raw.strip()
        if not line:
            continue
        m = re.match(r"((?:#\[[^\]]*\]\s*)*)(.*)$", line)
        attrs, line = m.group(1).strip(), m.group(2)
        if line.startswith("impl"):
            im = re.match(r"impl(?:<.*?>)?\s+(.+?)\s+for\s+(.+)$", line)
            # A bare `impl` has no target; it is not a real listing line.
            rest = line.split(None, 1)
            target = strip_generics(im.group(2) if im else rest[1] if len(rest) > 1 else "")
            trait_impl_of = target if im else None
            if current_type:
                defined_at.setdefault(current_type, target)
            if im:
                items.append(Item("impl", strip_generics(im.group(2)), line,
                                  attrs, im.group(1)))
            continue
        body = line.removeprefix("pub ")
        kind = next((k for k in KINDS if body.startswith(k + " ")), None)
        if kind:
            body = body[len(kind) + 1:]
        body = drop_owner_generics(body)
        if kind:
            if (trait_impl_of and kind in (*FN_KINDS, "type", "const")
                    and head_path(body).rsplit("::", 1)[0] == trait_impl_of):
                continue
        else:
            rest = body[len(head_path(body)):]
            kind = "field" if rest.startswith(":") else "variant"
        trait_impl_of = None
        path = head_path(body)
        if kind in TYPE_KINDS:
            current_type = path
        elif current_type and not path.startswith(current_type + "::"):
            current_type = None
        items.append(Item(kind, path, body, attrs))
    return items, defined_at


class Api:
    """A crate's listing, with each item at one path.

    cargo-public-api lists an item once per path it is reachable at, so a
    re-exported type and its fields appear at each path, while its methods
    and impls name the path that defines it. Type entries with the same
    defining path are one type, kept at its shortest path, and members
    follow their type.
    """

    def __init__(self) -> None:
        self.items: dict[tuple, Item] = {}
        self.alias: dict[str, Item] = {}  # any listed type path -> canonical
        self.by_name: dict[str, list[Item]] = defaultdict(list)  # canonical

    @staticmethod
    def of(lines: list[str]) -> "Api":
        api = Api()
        parsed, defined_at = parse(lines)
        groups: dict[str, list[Item]] = defaultdict(list)
        for d in parsed:
            if d.kind in TYPE_KINDS:
                groups[defined_at.get(d.path, d.path)].append(d)
        for def_path, g in groups.items():
            canon = min(g, key=lambda d: (len(d.path), d.path))
            api.by_name[canon.name].append(canon)
            api.alias[def_path] = canon
            for d in g:
                api.alias[d.path] = canon
        for it in parsed:
            it = api.canonical(it)
            api.items.setdefault(api.key(it), it)
        return api

    def type_at(self, path: str) -> Item | None:
        """The type at `path`, which may be a listed path or the path that
        defines the type."""
        if path in self.alias:
            return self.alias[path]
        cands = self.by_name.get(path.rsplit("::", 1)[-1], [])
        if len(cands) <= 1:
            return cands[0] if cands else None
        segs = set(path.split("::"))
        scored = sorted(((len(segs & set(c.path.split("::"))), c.path, c) for c in cands),
                        key=lambda t: (-t[0], t[1]))
        return scored[0][2] if scored[0][0] > scored[1][0] else None

    def owner_at(self, it: Item) -> tuple[Item, str] | None:
        """The type `it` is a member of, and the path `it` names it by."""
        if it.kind == "impl":
            ty = self.type_at(it.path)
            return (ty, it.path) if ty else None
        if it.kind in TYPE_KINDS or it.kind in ("mod", "use", "macro"):
            return None
        parts = it.path.split("::")
        for i in range(len(parts) - 1, 1, -1):
            prefix = "::".join(parts[:i])
            if prefix in self.alias:
                return self.alias[prefix], prefix
        # A method listed at a defining path that no type entry names.
        if it.kind in FN_KINDS or it.kind in ("type", "const"):
            ty = self.type_at(it.parent)
            return (ty, it.parent) if ty else None
        return None

    def owner(self, it: Item) -> Item | None:
        """The type `it` is a member of, if any."""
        found = self.owner_at(it)
        return found[0] if found else None

    def canonical(self, it: Item) -> Item:
        if it.kind in TYPE_KINDS:
            return self.alias.get(it.path, it)
        found = self.owner_at(it)
        if not found:
            return it
        ty, prefix = found
        if it.kind == "impl":
            return Item(it.kind, ty.path, it.sig, it.attrs, it.trait)
        new_path = ty.path + it.path[len(prefix):]
        return Item(it.kind, new_path, it.sig.replace(it.path, new_path, 1),
                    it.attrs, it.trait)

    @staticmethod
    def key(it: Item) -> tuple:
        if it.kind == "impl":
            return ("impl", it.trait, it.path)
        return (it.kind, it.path)


def member_text(ty: Item, it: Item) -> str:
    """A member of `ty` as it reads inside the type: `name(args) -> T`,
    `field: T`, `Variant(T)`, `Variant::field: T` for a field of a struct
    variant, or the trait name for an impl."""
    if it.kind == "impl":
        return f"`{trait_name(it.trait)}`"
    rel = it.path.removeprefix(ty.path + "::")
    rest = it.sig[len(it.path):] if it.sig.startswith(it.path) else ""
    prefix = "" if it.kind in (*FN_KINDS, "field", "variant") else it.kind + " "
    return f"`{prefix}{rel}{short(rest)}`"


def trait_name(trait: str) -> str:
    """`serde_core::de::Deserialize<'de>` reads `Deserialize`, and
    `core::convert::From<x::E>` reads `From<E>`."""
    return re.sub(r"<'\w+>", "", short(trait))


def item_text(crate: str, it: Item) -> str:
    """A standalone item, with its own path relative to the crate root."""
    rel = it.path.removeprefix(crate + "::")
    rest = it.sig[len(it.path):] if it.sig.startswith(it.path) else ""
    kind = "" if it.kind in ("field", "variant") else it.kind + " "
    attrs = it.attrs + " " if it.attrs else ""
    return f"`{attrs}{kind}{rel}{short(rest)}`"


def describe_members(ty: Item, members: list[Item]) -> str:
    """`variants A, B { x: T }; fields x: T; methods f(); implements Clone`.
    The fields of a variant listed here are folded into it."""
    variants = sorted((m for m in members if m.kind == "variant"), key=lambda m: m.path)
    vpaths = {v.path for v in variants}
    folded: dict[str, list[Item]] = defaultdict(list)
    rest = []
    for m in members:
        if m.kind == "field" and m.parent in vpaths:
            folded[m.parent].append(m)
        elif m.kind != "variant":
            rest.append(m)
    parts = []
    if variants:
        texts = []
        for v in variants:
            fs = folded.get(v.path)
            if fs:
                inner = ", ".join(member_text(v, f).strip("`") for f in fs)
                texts.append(f"`{v.name} {{ {inner} }}`")
            else:
                texts.append(member_text(ty, v))
        parts.append("variants " + ", ".join(texts))
    for kinds, label in ((("field",), "fields"), (("type",), "types"),
                         (("const",), "consts"), (FN_KINDS, "methods")):
        ms = sorted((m for m in rest if m.kind in kinds), key=lambda m: m.path)
        if ms:
            parts.append(f"{label} " + ", ".join(member_text(ty, m) for m in ms))
    impls = sorted({member_text(ty, m) for m in rest if m.kind == "impl"
                    and short(strip_generics(m.trait)) not in NOISE_TRAITS})
    if impls:
        parts.append("implements " + ", ".join(impls))
    return "; ".join(parts)


def render_side(crate: str, api: Api, items: list[Item], verb: str) -> tuple[list[str], list[str]]:
    """Bullets for the items a crate gained (`verb` "new") or lost
    ("removed"), and the additions that break callers."""
    members: dict[str, list[Item]] = defaultdict(list)
    whole_types: dict[str, Item] = {}
    loose: list[Item] = []
    for it in items:
        ty = api.owner(it) if it.kind not in TYPE_KINDS else None
        if it.kind in TYPE_KINDS:
            whole_types[it.path] = it
        elif ty:
            members[ty.path].append(it)
        else:
            loose.append(it)
    bullets, breaking = [], []
    for path in sorted(set(whole_types) | set(members)):
        ms = members.get(path, [])
        if path in whole_types:
            ty = whole_types[path]
            desc = describe_members(ty, ms)
            bullets.append(f"- {item_text(crate, ty)}" + (f": {desc}" if desc else ""))
        else:
            ty = api.alias[path]
            desc = describe_members(ty, ms)
            if not desc:
                continue  # only noise impls
            bullets.append(f"- {item_text(crate, ty)}: {verb} {desc}")
            if verb == "new":
                breaking += breaking_additions(crate, ty, ms)
    for it, others in fold_reexports(loose):
        bullets.append(f"- {item_text(crate, it)}{also_at(crate, others)}")
    return bullets, breaking


def signature_key(it: Item) -> tuple:
    """What an item is, apart from the path it is reached by."""
    rest = it.sig[len(it.path):] if it.sig.startswith(it.path) else it.sig
    return (it.kind, it.name, it.attrs, short(rest))


def fold_reexports(items: list[Item]) -> list[tuple[Item, list[Item]]]:
    """Items reached at several paths (a definition and its re-exports),
    each as one item at its shortest path and the other paths. A free item's
    entries do not say which is the definition, so entries with the same
    name and signature are taken to be one item."""
    groups: dict[tuple, list[Item]] = defaultdict(list)
    for it in items:
        groups[signature_key(it)].append(it)
    out = []
    for g in groups.values():
        g.sort(key=lambda i: (len(i.path), i.path))
        out.append((g[0], g[1:]))
    return sorted(out, key=lambda p: p[0].path)


def also_at(crate: str, others: list[Item]) -> str:
    if not others:
        return ""
    paths = ", ".join(f"`{o.path.removeprefix(crate + '::')}`" for o in others)
    return f" (also at {paths})"


def breaking_additions(crate: str, ty: Item, added: list[Item]) -> list[str]:
    """Additions that break callers: a variant on an exhaustive enum breaks
    exhaustive matches, and a public field on an exhaustive struct breaks
    struct literals and patterns."""
    if "non_exhaustive" in ty.attrs:
        return []
    name = item_text(crate, ty)
    if ty.kind == "enum" and any(m.kind == "variant" for m in added):
        return [f"new variant on exhaustive {name}"]
    if ty.kind == "struct" and any(m.kind == "field" and m.parent == ty.path for m in added):
        return [f"new field on exhaustive {name}"]
    return []


def render_crate(name: str, crate: str, base: Api, head: Api,
                 skip: set[tuple]) -> list[str]:
    """The Markdown section for one listing, or nothing when it is
    unchanged. Items whose key is in `skip` are already reported."""
    def keep(items: dict[tuple, Item], keys) -> list[Item]:
        return [items[k] for k in keys if k not in skip]
    removed = keep(base.items, base.items.keys() - head.items.keys())
    added = keep(head.items, head.items.keys() - base.items.keys())
    changed = [(base.items[k], head.items[k]) for k in base.items.keys() & head.items.keys()
               if k not in skip and base.items[k] != head.items[k]]
    body: list[str] = []
    rm_bullets, _ = render_side(crate, base, removed, "removed")
    if rm_bullets:
        body += ["**Removed**", ""] + rm_bullets + [""]
    folded: dict[tuple, list[tuple[Item, Item]]] = defaultdict(list)
    for old, new in changed:
        folded[(signature_key(old), signature_key(new))].append((old, new))
    changed = []
    for g in folded.values():
        g.sort(key=lambda p: (len(p[0].path), p[0].path))
        changed.append((g[0][0], g[0][1], [o for o, _ in g[1:]]))
    if changed:
        body += ["**Changed**", ""]
        for old, new, others in sorted(changed, key=lambda p: p[0].path):
            body += [f"- {item_text(crate, old)}{also_at(crate, others)}",
                     f"  → {item_text(crate, new)}"]
        body.append("")
    add_bullets, breaking = render_side(crate, head, added, "new")
    if add_bullets:
        body += ["**Added**", ""] + add_bullets + [""]
    n = len(rm_bullets) + len(changed) + len(add_bullets)
    if not n:
        return []
    if rm_bullets:
        breaking.insert(0, "removals")
    if changed:
        breaking.insert(1 if rm_bullets else 0, "changed signatures")
    lines = [f"#### `{name}`", ""]
    if breaking:
        lines += ["**May break callers:** " + "; ".join(breaking) + ".", ""]
    if n > FOLD_AFTER:
        return lines + [f"<details><summary>{n} entries</summary>", ""] + body + ["</details>", ""]
    return lines + body


def summarize(base_rev: str, head_rev: str) -> str:
    files = sorted(set(listing_files(base_rev)) | set(listing_files(head_rev)),
                   key=lambda p: (p.split("/")[1], p.count(".")))
    sections: list[str] = []
    notes: list[str] = []
    reported: dict[str, set[tuple]] = {}
    for path in files:
        crate_dir = path.split("/")[1]
        crate, name = "openjd_" + crate_dir, "openjd-" + crate_dir
        # Only the head's skipped lines are this PR's to explain; the base
        # listing is already on the target branch.
        (base_lines, _), (head_lines, head_bad) = read(base_rev, path), read(head_rev, path)
        base, head = Api.of(base_lines), Api.of(head_lines)
        if head_bad:
            notes.append(f"`{path}` has {head_bad} line(s) that do not look like "
                         f"API items; they are not shown.")
        os_name = re.search(r"public-api\.(\w+)\.txt$", path)
        if os_name:
            # An OS-specific listing: report only what the crate's default
            # listing did not.
            name += f" ({os_name.group(1)} only)"
            skip = reported.get(crate_dir, set())
        else:
            skip = set()
            reported[crate_dir] = (base.items.keys() ^ head.items.keys()) | {
                k for k in base.items.keys() & head.items.keys()
                if base.items[k] != head.items[k]}
        sections += render_crate(name, crate, base, head, skip)

    out = [MARKER, "### Public API changes", ""]
    out += [f"> {n}" for n in notes] + ([""] if notes else [])
    if not sections:
        out.append("No public API changes in the library crates.")
    else:
        out += [f"Review each public interface below for naming, types, and "
                f"compatibility ([quality criteria Q2 and Q16]({CRITERIA})). "
                f"Paths are relative to the crate root, and types are shortened "
                f"to their last segment.", ""]
        out += sections
    return cap("\n".join(out).rstrip() + "\n")


def cap(text: str) -> str:
    """`text` cut at a line to fit in a comment, with any open `<details>`
    closed and a note saying how to see the rest."""
    if len(text) <= MAX_COMMENT_CHARS:
        return text
    note = ("\n_The summary is too long for a comment and was cut here. Run "
            "`python3 scripts/public_api_diff.py <base> <head>` for all of it._\n")
    kept, size = [], 0
    for line in text.splitlines(keepends=True):
        if size + len(line) > MAX_COMMENT_CHARS - len(note) - 20:
            break
        kept.append(line)
        size += len(line)
    body = "".join(kept)
    # Count only the fold lines this script writes, not text in an item.
    opened = sum(1 for line in kept if line.startswith("<details><summary>"))
    closed = sum(1 for line in kept if line.rstrip("\n") == "</details>")
    if opened > closed:
        body += "\n</details>\n"
    return body + note


def main() -> int:
    if len(sys.argv) != 3:
        print("usage: scripts/public_api_diff.py BASE HEAD", file=sys.stderr)
        return 2
    sys.stdout.write(summarize(sys.argv[1], sys.argv[2]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
