#!/usr/bin/env python3
"""Split a replay report's score into the original corpus and the new recordings.

Why
---
The corpus was 460 recorded cases at the baseline the ledger quotes
(`cec2e525`: 183/460 actual, 184/460 committed). #321 added 11 more
(recorded submission comments and gradebook history) and #332 added 5
per-actor cases, so the corpus is 476 cases now.

A single number over 476 hides a regression in the original 460: a case that
stops matching lowers the total, a case that starts matching raises it, and
the two cancel. The ledger's rule is explicit -- the original cases and the
new recordings are reported separately, and gains from separate PRs are never
added together. This tool is what computes the two numbers, so they are read
off the report rather than assembled by hand.

What it does
------------
It reads the report's `Passed: N/M` line and its failing case headings, and
splits them over the two groups: the original corpus (every case in the
corpus that is not a new recording) and the new recordings (the cases named
in `replay_new_recordings.txt`).

A name in the list that the corpus does not hold, or a case the corpus holds
that the list does not cover, is an error: the split must partition the
corpus exactly, or the two numbers do not add up to the report's own.

Usage:
    python3 tools/parity/report_split.py \\
        --report rust/app-cases/replay-report.md \\
        --cases rust/app-cases/http
"""

from __future__ import annotations

import argparse
import pathlib
import re
import sys
from pathlib import Path

HERE = pathlib.Path(__file__).resolve().parent
NEW_RECORDINGS = HERE / "replay_new_recordings.txt"

PASSED = re.compile(r"^Passed: (\d+)/(\d+)$", re.MULTILINE)
FAILING = re.compile(r"^### ([A-Za-z0-9_.-]+)$", re.MULTILINE)


def new_recordings(path: Path = NEW_RECORDINGS) -> list[str]:
    """The cases that were recorded after the original corpus."""
    if not path.is_file():
        raise ValueError(f"the list of new recordings is missing: {path}")
    out = []
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        out.append(line.split()[0])
    return out


def read_report(path: Path) -> tuple[int, int, set[str]]:
    """The passed count, the total and the failing cases of a report."""
    text = path.read_text(encoding="utf-8")
    header, _, details = text.partition("## Failing cases\n")
    counts = PASSED.findall(header)
    if len(counts) != 1:
        raise ValueError(f"{path}: expected one Passed: N/M line")
    passed, total = map(int, counts[0])
    return passed, total, set(FAILING.findall(details))


def split(cases: set[str], failures: set[str], new: set[str]) -> dict:
    """The two groups' scores."""
    missing = new - cases
    if missing:
        raise ValueError(
            "the list of new recordings names case(s) the corpus does not hold: "
            + ", ".join(sorted(missing))
        )
    original = cases - new
    out = {}
    for label, group in (("original", original), ("new", new)):
        failed = failures & group
        out[label] = {
            "total": len(group),
            "passed": len(group) - len(failed),
            "failing": sorted(failed),
        }
    return out


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Split a replay report's score.")
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--cases", type=Path, required=True)
    parser.add_argument("--list", type=Path, default=NEW_RECORDINGS)
    parser.add_argument("--show", type=int, default=0,
                        help="how many differing case names to print per group")
    args = parser.parse_args(argv)

    try:
        cases = {path.stem for path in args.cases.glob("*.toml")}
        new = set(new_recordings(args.list))
        passed, total, failures = read_report(args.report)
        groups = split(cases, failures, new)
    except (OSError, ValueError) as error:
        print(f"report_split: {error}", file=sys.stderr)
        return 2

    if total != len(cases):
        print(f"report_split: the report covers {total} cases, the corpus holds {len(cases)}",
              file=sys.stderr)
        return 2
    if passed + len(failures) != total:
        print("report_split: the report's pass count and its failing headings do not reconcile",
              file=sys.stderr)
        return 2

    print(f"report: {passed}/{total} matched")
    for label, title in (("original", "original corpus"), ("new", "new recordings")):
        group = groups[label]
        print(
            f"  {title}: {group['passed']}/{group['total']} matched, "
            f"{len(group['failing'])} differing"
        )
        for name in group["failing"][: args.show]:
            print(f"    {name}")
        if len(group["failing"]) > args.show:
            print(f"    ... and {len(group['failing']) - args.show} more")
    return 0


if __name__ == "__main__":
    sys.exit(main())
