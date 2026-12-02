#!/usr/bin/env python3
"""Rewrite operations.manifest.json from a probe run.

The reasons are generated from the schema errors the mounted schema actually
returned, so a manifest reason cannot drift away from the evidence.
"""

import json
import re
import sys
from collections import defaultdict
from pathlib import Path

PROBE = Path(sys.argv[1])
MANIFEST = Path(sys.argv[2])

FIELD_RE = re.compile(r'Unknown field "(?P<f>[^"]+)" on type "(?P<t>[^"]+)"')
ARG_RE = re.compile(
    r'Unknown argument "(?P<a>[^"]+)" on field "(?P<f>[^"]+)" of type "(?P<t>[^"]+)"'
)
TYPE_RE = re.compile(r'Unknown type "(?P<t>[^"]+)"')
INPUT_RE = re.compile(
    r'Invalid value for argument "(?P<a>[^"]+)", unknown field "(?P<f>[^"]+)" of type "(?P<t>[^"]+)"'
)
SPREAD_RE = re.compile(r'Fragment "(?P<frag>[^"]+)" cannot be spread here')

blocks = {}
current = None
for line in PROBE.read_text(encoding="utf-8").splitlines():
    m = re.match(r"--- (?P<op>\S+): recorded=.* actual=(?P<a>\S+)", line)
    if m:
        current = m.group("op")
        blocks[current] = {"verdict": m.group("a"), "errors": []}
        continue
    m = re.match(r"\s+err: (?P<e>.+)$", line)
    if m and current:
        blocks[current]["errors"].append(m.group("e"))


def describe(errors: list[str]) -> str:
    """The exact remaining gap, grouped by the type that carries it."""
    missing_fields = defaultdict(set)
    missing_args = defaultdict(set)
    missing_types = set()
    bad_spreads = set()
    for e in errors:
        if m := FIELD_RE.search(e):
            missing_fields[m.group("t")].add(m.group("f"))
            continue
        if m := INPUT_RE.search(e):
            missing_fields[m.group("t")].add(m.group("f"))
            continue
        if m := ARG_RE.search(e):
            missing_args[f"{m.group('t')}.{m.group('f')}"].add(m.group("a"))
            continue
        if m := TYPE_RE.search(e):
            missing_types.add(m.group("t"))
            continue
        if m := SPREAD_RE.search(e):
            bad_spreads.add(m.group("frag"))
            continue
        missing_fields["?"].add(e)

    def plural(n: int, word: str) -> str:
        return word if n == 1 else word + "s"

    parts = []
    for t in sorted(missing_fields):
        names = sorted(missing_fields[t])
        joined = ", ".join(names)
        parts.append(
            f"{t} has no {joined} {plural(len(names), 'field')}"
        )
    for f in sorted(missing_args):
        names = sorted(missing_args[f])
        joined = ", ".join(names)
        parts.append(
            f"{f} takes no {joined} {plural(len(names), 'argument')}"
        )
    if missing_types:
        names = sorted(missing_types)
        parts.append(
            f"the schema has no {', '.join(names)} {plural(len(names), 'type')}"
        )
    if bad_spreads:
        names = sorted(bad_spreads)
        parts.append(
            "the fragment "
            + " and the fragment ".join(names)
            + " cannot be spread on the port's types"
        )
    return "; ".join(parts)


manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
for entry in manifest["operations"]:
    name = entry["operation"]
    if name == "GetCoursePeopleQuery":
        name = "getCoursePeopleQuery"
    block = blocks.get(name)
    if block is None:
        print(f"!! no probe block for {entry['operation']} (probe name {name})")
        continue
    if block["verdict"] == "ANSWERED":
        entry["verdict"] = "PASS"
    else:
        entry["verdict"] = "FAIL"
        entry["reason"] = "Run against the mounted schema and rejected. " + describe(block["errors"]) + "."

MANIFEST.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
print("rewritten", MANIFEST)
