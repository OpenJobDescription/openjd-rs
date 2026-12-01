#!/usr/bin/env python3
# Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
# Copyright by contributors to this project.
# SPDX-License-Identifier: (Apache-2.0 OR MIT)
"""Write the step parameter space expansion goldens from the Python reference.

For every case the script builds a one-step job template, runs the Python
`openjd-model` package on it, and records the task parameter sets in order:
the default chunk size, and one task per chunk (`chunks_task_count_override=1`).
The Rust test `crates/openjd-model/tests/integration/test_expansion_order.rs`
reads the files and needs no Python.

Range expressions expand in increasing order (Template Schemas 3.4.1.1.1). The
Python package keeps the written direction of a descending run, so for a case
whose written range expressions differ from their canonical form the script
also runs Python on the template with every range expression written in
canonical form. That answer is the spec order. When the two answers differ,
the case records both: `python` (the written-form answer) and `spec`.

Inputs:
  --corpus DIR   directories searched for job templates (`*.yaml`, `*.json`,
                 and `*.test.yaml` files with a `template:` key). Each step
                 with a parameter space becomes one case.
  --generated N  number of generated spaces (seeded, so the output is stable).

Setup used for the committed files:
  uv venv -p 3.11 .venv && uv pip install -p .venv/bin/python openjd-model==0.14.0
  .venv/bin/python scripts/expansion_goldens/generate.py \\
      --corpus <openjd-specifications>/samples \\
      --corpus <openjd-specifications>/conformance-tests \\
      --corpus <public-job-bundle-samples>/job_bundles \\
      --corpus crates --generated 3000
"""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import random
import re
import sys
from importlib.metadata import version
from pathlib import Path
from typing import Any, Optional

import yaml
from openjd.model import (
    StepParameterSpaceIterator,
    create_job,
    decode_job_template,
    preprocess_job_parameters,
)
from openjd.model._range_expr import IntRangeExpr

OUT = Path(__file__).resolve().parents[2] / "crates/openjd-model/tests/fixtures/expansion"
EXTENSIONS = ["TASK_CHUNKING", "REDACTED_ENV_VARS", "FEATURE_BUNDLE_1", "EXPR", "WRAP_ACTIONS"]
# Sequential answers are cut at seq_max tasks (SEQ_MAX for corpus cases, SEQ_MAX_GENERATED
# for generated ones); larger spaces add SAMPLES random-access samples.
SEQ_MAX = 256
SEQ_MAX_GENERATED = 48
SAMPLES = 32
SCRIPT = {"actions": {"onRun": {"command": "x"}}}


def minimal_template(src: dict, space: dict, values: Optional[dict] = None) -> dict:
    """A one-step template that keeps only what the space can read.

    Only the job parameters the space names are kept. `values` (a conformance
    test's `parameters`) become those parameters' defaults, so the job is
    created with no input values.
    """
    t: dict[str, Any] = {"specificationVersion": "jobtemplate-2023-09", "name": "T"}
    if src.get("extensions"):
        t["extensions"] = src["extensions"]
    text = json.dumps(space)
    used = [
        p
        for p in src.get("parameterDefinitions") or []
        if isinstance(p, dict) and re.search(r"\b(?:Raw)?Param\.%s\b" % re.escape(str(p.get("name"))), text)
    ]
    if used:
        given = values or {}
        t["parameterDefinitions"] = [
            with_default({**p, "default": given[p["name"]]} if p["name"] in given else p)
            for p in used
        ]
    t["steps"] = [{"name": "S", "parameterSpace": space, "script": SCRIPT}]
    return t


PLACEHOLDER = {"INT": 3, "FLOAT": 1.5, "STRING": "x", "PATH": "/tmp/x", "BOOL": True}


def with_default(p: Any) -> Any:
    """A job parameter with a default, so the job is created with no input values."""
    if not isinstance(p, dict):
        return p
    # Descriptions and UI hints do not change a value; leave them out of the fixtures.
    p = {k: v for k, v in p.items() if k not in ("description", "userInterface")}
    if "default" in p:
        return p
    if p.get("allowedValues"):
        p["default"] = p["allowedValues"][0]
    elif p.get("type") in ("INT", "FLOAT") and "minValue" in p:
        p["default"] = p["minValue"]
    elif p.get("type") in PLACEHOLDER:
        p["default"] = PLACEHOLDER[p["type"]]
    return p


def resolved_space(template: dict):
    jt = decode_job_template(template=template, supported_extensions=EXTENSIONS)
    params = preprocess_job_parameters(
        job_template=jt,
        job_parameter_values={},
        job_template_dir=Path("/tmp"),
        current_working_dir=Path("/tmp"),
        allow_job_template_dir_walk_up=True,
    )
    job = create_job(job_template=jt, job_parameter_values=params)
    return job.steps[0].parameterSpace


def task_set(ts) -> list:
    """A task parameter set as its value texts in name order (`names` gives the names)."""
    return [ts[name].value for name in sorted(ts)]


def names_of(ts) -> list:
    return [[name, ts[name].type.value] for name in sorted(ts)]


def expand(space, override: Optional[int], seq_max: int) -> dict:
    it = StepParameterSpaceIterator(space=space, chunks_task_count_override=override)
    out: dict[str, Any] = {}
    seq = []
    for ts in it:
        if not seq:
            out["names"] = names_of(ts)
        seq.append(task_set(ts))
        if len(seq) > seq_max:
            break
    out["seq"] = seq[:seq_max]
    out["seq_complete"] = len(seq) <= seq_max
    if it.chunks_adaptive:
        out["len"] = None
        return out
    n = len(it)
    out["len"] = n
    # Random access must agree with sequential iteration in the reference too.
    for i, want in enumerate(out["seq"]):
        got = task_set(it[i])
        if got != want:
            raise AssertionError(f"python getitem({i}) {got} != iteration {want}")
    if n > seq_max:
        rng = random.Random(n)
        idx = sorted({n - 1, n // 2, *(rng.randrange(n) for _ in range(SAMPLES))})
        out["at"] = {str(i): task_set(it[i]) for i in idx}
    return out


def both_modes(space, seq_max: int) -> dict:
    """The default chunk size and one task per chunk; `one` is omitted when equal."""
    out = {"default": expand(space, None, seq_max)}
    one = expand(space, 1, seq_max)
    if one != out["default"]:
        out["one"] = one
    return out


def canonical(template: dict, space) -> dict:
    """The template with each range expression written in canonical form."""
    t = copy.deepcopy(template)
    for p in t["steps"][0]["parameterSpace"]["taskParameterDefinitions"]:
        resolved = space.taskParameterDefinitions[p["name"]].range
        if isinstance(resolved, IntRangeExpr):
            p["range"] = str(resolved)
    return t


def case(case_id: str, template: dict, seq_max: int = SEQ_MAX) -> Optional[dict]:
    try:
        space = resolved_space(template)
    except Exception as e:  # noqa: BLE001 - a template Python refuses is skipped
        return {"id": case_id, "skip": f"{type(e).__name__}: {str(e).splitlines()[0][:200]}"}
    if space is None:
        return None
    rec: dict[str, Any] = {"id": case_id, "template": template}
    try:
        rec["python"] = both_modes(space, seq_max)
        canon = canonical(template, space)
        if canon != template:
            spec = both_modes(resolved_space(canon), seq_max)
            if spec != rec["python"]:
                rec["spec"] = spec
    except Exception as e:  # noqa: BLE001 - the Python iterator fails on this space
        return {"id": case_id, "skip": f"iterator {type(e).__name__}: {str(e).splitlines()[0][:200]}"}
    return rec


def corpus_templates(dirs: list[Path]):
    for d in dirs:
        for f in sorted(d.rglob("*")):
            if f.suffix not in (".yaml", ".yml", ".json") or not f.is_file():
                continue
            if any(part in ("target", "node_modules", ".git") for part in f.parts):
                continue
            try:
                doc = yaml.safe_load(f.read_text())
            except Exception:  # noqa: BLE001 - not a YAML document
                continue
            values = None
            if isinstance(doc, dict) and isinstance(doc.get("template"), dict):
                values = doc.get("parameters") if isinstance(doc.get("parameters"), dict) else None
                doc = doc["template"]
            if not isinstance(doc, dict):
                continue
            if doc.get("specificationVersion") != "jobtemplate-2023-09":
                continue
            for k, step in enumerate(doc.get("steps") or []):
                if isinstance(step, dict) and isinstance(step.get("parameterSpace"), dict):
                    yield f"{f.relative_to(d.parent)}#{k}", minimal_template(
                        doc, step["parameterSpace"], values
                    )


# ---- generated spaces ----

NAMES = ["A", "B", "C", "D", "E"]


def gen_range_expr(rng: random.Random, max_len: int) -> tuple[str, int]:
    """A range expression of non-overlapping progressions, some written descending."""
    parts, total, lo = [], 0, rng.randint(-20, 20)
    for _ in range(rng.randint(1, 3)):
        step = rng.choice([1, 1, 2, 3])
        count = rng.randint(1, max(1, min(6, max_len - total)))
        if total + count > max_len:
            break
        start, end = lo, lo + step * (count - 1)
        if count == 1:
            parts.append(str(start))
        elif rng.random() < 0.4:
            parts.append(f"{end}-{start}:-{step}")
        elif step == 1:
            parts.append(f"{start}-{end}")
        else:
            parts.append(f"{start}-{end}:{step}")
        total += count
        lo = end + rng.randint(1, 4)
    rng.shuffle(parts)
    return ",".join(parts), total


def gen_param(rng: random.Random, name: str, length: Optional[int], chunk: bool) -> tuple[dict, int]:
    if chunk:
        expr, n = gen_range_expr(rng, 12)
        c: dict[str, Any] = {
            "defaultTaskCount": rng.randint(1, 5),
            "rangeConstraint": rng.choice(["CONTIGUOUS", "NONCONTIGUOUS"]),
        }
        if rng.random() < 0.25:
            c["targetRuntimeSeconds"] = rng.randint(1, 100)
        rng_val: Any = expr if rng.random() < 0.7 else [int(v) for v in IntRangeExpr.from_str(expr)]
        return {"name": name, "type": "CHUNK[INT]", "range": rng_val, "chunks": c}, n
    kind = rng.choice(["INT_EXPR", "INT_LIST", "FLOAT", "STRING", "PATH"]) if length is None else rng.choice(
        ["INT_LIST", "FLOAT", "STRING", "PATH"]
    )
    if kind == "INT_EXPR":
        expr, n = gen_range_expr(rng, 8)
        return {"name": name, "type": "INT", "range": expr}, n
    n = length if length is not None else rng.randint(1, 5)
    if kind == "INT_LIST":
        vals = rng.sample(range(-30, 30), n)
        return {"name": name, "type": "INT", "range": vals}, n
    if kind == "FLOAT":
        vals = [f"{rng.randint(-99, 99) / 4:.2f}" for _ in range(n)]
        return {"name": name, "type": "FLOAT", "range": vals}, n
    if kind == "STRING":
        return {"name": name, "type": "STRING", "range": [f"s{rng.randint(0, 99)}" for _ in range(n)]}, n
    return {"name": name, "type": "PATH", "range": [f"/p/{rng.randint(0, 99)}" for _ in range(n)]}, n


def gen_space(rng: random.Random) -> dict:
    """A space with a combination expression of products and associations."""
    k = rng.randint(1, 4)
    names = NAMES[:k]
    chunk_name = rng.choice(names) if rng.random() < 0.3 else None
    groups: list[list[str]] = []
    rest = [n for n in names if n != chunk_name]
    rng.shuffle(rest)
    while rest:
        size = rng.randint(1, min(3, len(rest)))
        groups.append(rest[:size])
        rest = rest[size:]
    if chunk_name:
        groups.append([chunk_name])
    rng.shuffle(groups)
    defs, terms = [], []
    for g in groups:
        if len(g) == 1:
            d, _ = gen_param(rng, g[0], None, g[0] == chunk_name)
            defs.append(d)
            terms.append(g[0])
        else:
            n = rng.randint(1, 5)
            for name in g:
                d, _ = gen_param(rng, name, n, False)
                defs.append(d)
            terms.append("(" + ", ".join(g) + ")")
    space: dict[str, Any] = {"taskParameterDefinitions": defs}
    if len(terms) > 1 or rng.random() < 0.5:
        space["combination"] = " * ".join(terms)
    return space


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--corpus", action="append", default=[], type=Path)
    ap.add_argument("--generated", type=int, default=3000)
    ap.add_argument("--seed", type=int, default=20231109)
    args = ap.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    header = {"openjd_model_python": version("openjd-model"), "seed": args.seed}

    seen: set[str] = set()
    corpus, skipped = [], []
    for case_id, t in corpus_templates(args.corpus):
        key = hashlib.sha256(json.dumps(t, sort_keys=True).encode()).hexdigest()
        if key in seen:
            continue
        seen.add(key)
        rec = case(case_id, t)
        if rec is None:
            continue
        (skipped if "skip" in rec else corpus).append(rec)

    rng = random.Random(args.seed)
    generated = []
    while len(generated) < args.generated:
        t = minimal_template({"extensions": ["TASK_CHUNKING"]}, gen_space(rng))
        rec = case(f"gen-{len(generated)}", t, SEQ_MAX_GENERATED)
        if rec is None or "skip" in rec:
            continue
        # A generated case's template is minimal_template() of its space; keep the space only.
        rec["space"] = rec.pop("template")["steps"][0]["parameterSpace"]
        generated.append(rec)

    for name, recs in (("corpus", corpus), ("generated", generated)):
        with open(OUT / f"{name}.jsonl", "w") as fh:
            fh.write(json.dumps({"header": header}) + "\n")
            for r in recs:
                fh.write(json.dumps(r, separators=(",", ":")) + "\n")
    with open(OUT / "skipped.json", "w") as fh:
        json.dump({"header": header, "skipped": skipped}, fh, indent=1)
        fh.write("\n")
    differ = sum("spec" in r for r in corpus + generated)
    print(
        f"corpus {len(corpus)} cases, generated {len(generated)}, skipped {len(skipped)}, "
        f"python order differs from spec order in {differ}",
        file=sys.stderr,
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
