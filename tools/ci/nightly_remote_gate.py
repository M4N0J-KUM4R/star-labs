#!/usr/bin/env python3
"""Assert the nightly remote (mutating) lane is fail-closed.

`.github/workflows/nightly-compat.yml` has two lanes:

  * the coverage lane, which runs against a loopback PostgreSQL 16 service
    container on the runner — it mutates nothing outside the runner and must
    keep running on the schedule;
  * the Supabase compatibility lane, which CREATES A SCHEMA and applies
    migrations to a REMOTE database.

The remote lane mutates a remote database, so it must not be reachable by
accident. This guard asserts the three properties that make that true, and
fails the build if any of them regresses:

  1. the remote lane is opt-in: a `workflow_dispatch` boolean input that
     defaults to false, and every remote job gated on it;
  2. every remote job is scoped to the dedicated `supabase-compat-test`
     environment (the approval boundary);
  3. the remote lane reads the separately named, test-only credential
     `SUPABASE_TEST_DATABASE_URL` — and NOTHING in the workflow falls back
     to the repository-level `SUPABASE_DATABASE_URL` secret.

It also asserts the static coverage lane survived: the workflow still runs
on a schedule and still has the loopback `postgres:16` coverage job.

    python3 tools/ci/nightly_remote_gate.py
    python3 tools/ci/nightly_remote_gate.py \
        --workflow .github/workflows/nightly-compat.yml

Dependency-free on purpose (no PyYAML on the runner): the workflow is read
with targeted regular expressions, like tools/ci/shard_coverage.py.
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_WORKFLOW = ".github/workflows/nightly-compat.yml"

OPT_IN_INPUT = "run_remote_supabase"
TEST_CREDENTIAL = "SUPABASE_TEST_DATABASE_URL"
LEGACY_CREDENTIAL = "SUPABASE_DATABASE_URL"
APPROVED_ENVIRONMENT = "supabase-compat-test"


def job_blocks(text: str) -> dict[str, str]:
    """Return {job name: job body} for the top-level `jobs:` mapping.

    A job starts at a two-space-indented `name:` line and runs until the
    next one; `jobs:` itself ends the mapping.
    """
    lines = text.splitlines()
    start = None
    for i, line in enumerate(lines):
        if line.rstrip() == "jobs:":
            start = i + 1
            break
    if start is None:
        raise SystemExit("could not find a top-level `jobs:` mapping")

    jobs: dict[str, str] = {}
    current: str | None = None
    body: list[str] = []
    for line in lines[start:]:
        head = re.match(r"^  ([A-Za-z0-9_-]+):\s*$", line)
        if head:
            if current:
                jobs[current] = "\n".join(body)
            current = head.group(1)
            body = []
            continue
        if current is None:
            continue
        body.append(line)
    if current:
        jobs[current] = "\n".join(body)
    return jobs


def workflow_dispatch_block(text: str) -> str | None:
    lines = text.splitlines()
    for i, line in enumerate(lines):
        if line.rstrip() == "  workflow_dispatch:":
            body: list[str] = []
            for follow in lines[i + 1 :]:
                if follow.strip() and not follow.startswith("    "):
                    break
                body.append(follow)
            return "\n".join(body)
    return None


def remote_jobs(jobs: dict[str, str]) -> list[str]:
    """Jobs that read the remote test credential."""
    return [
        name
        for name, body in jobs.items()
        if re.search(rf"secrets\.{TEST_CREDENTIAL}\b", body)
    ]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--workflow",
        default=DEFAULT_WORKFLOW,
        help=f"workflow file to validate (default: {DEFAULT_WORKFLOW})",
    )
    args = parser.parse_args()

    path = ROOT / args.workflow
    if not path.exists():
        print(f"::error::workflow file not found: {args.workflow}")
        return 1
    text = path.read_text()
    jobs = job_blocks(text)
    if not jobs:
        print(f"::error::no jobs parsed from {args.workflow}")
        return 1

    failed = False

    def fail(message: str) -> None:
        nonlocal failed
        failed = True
        print(f"::error::{message}")

    # 1. the opt-in: a boolean workflow_dispatch input that defaults to false
    dispatch = workflow_dispatch_block(text)
    if dispatch is None:
        fail(f"{args.workflow} has no `workflow_dispatch:` trigger")
    elif not dispatch.strip():
        fail(
            f"{args.workflow}: the `workflow_dispatch:` trigger declares no "
            "inputs; the remote lane has no explicit opt-in"
        )
    else:
        input_block = re.search(
            rf"^\s*{OPT_IN_INPUT}:\s*$(.*?)(?=^\s{{4}}\S|\Z)",
            dispatch,
            re.S | re.M,
        )
        if not input_block:
            fail(
                f"{args.workflow} has no `{OPT_IN_INPUT}` workflow_dispatch "
                "input; the remote lane has no explicit opt-in"
            )
        else:
            body = input_block.group(1)
            if not re.search(r"^\s*type:\s*boolean\s*$", body, re.M):
                fail(f"`{OPT_IN_INPUT}` must be a boolean input")
            default = re.search(r"^\s*default:\s*(\S+)\s*$", body, re.M)
            if not default or default.group(1) != "false":
                fail(f"`{OPT_IN_INPUT}` must default to false")

    # 2 & 3. the remote jobs: approved environment + test-only credential
    remotes = remote_jobs(jobs)
    if not remotes:
        fail(f"{args.workflow} has no job reading `{TEST_CREDENTIAL}`")
    for name in remotes:
        body = jobs[name]
        if not re.search(
            rf"^\s*environment:\s*{APPROVED_ENVIRONMENT}\s*$", body, re.M
        ):
            fail(
                f"job `{name}` reads the remote test credential but is not "
                f"scoped to the `{APPROVED_ENVIRONMENT}` environment"
            )
        if not re.search(rf"inputs\.{OPT_IN_INPUT}", body):
            fail(
                f"job `{name}` reads the remote test credential but is not "
                f"gated on the `{OPT_IN_INPUT}` opt-in"
            )

    # 3b. no fallback to the repository-level credential, anywhere.
    # Comment lines are prose (they may name the legacy secret to document
    # that it is not read); any other line that mentions it is a read.
    legacy = [
        (i, line)
        for i, line in enumerate(text.splitlines(), start=1)
        if line.strip()
        and not line.strip().startswith("#")
        and re.search(rf"\b{LEGACY_CREDENTIAL}\b", line)
    ]
    for i, line in legacy:
        fail(
            f"{args.workflow}:{i} references the repository-level "
            f"`{LEGACY_CREDENTIAL}` secret; the remote lane must read "
            f"`{TEST_CREDENTIAL}` only"
        )

    # the static coverage lane survived: still scheduled, still loopback
    if not re.search(r"^\s*schedule:\s*$", text, re.M):
        fail(f"{args.workflow} has no `schedule:` trigger")
    coverage = jobs.get("coverage")
    if not coverage:
        fail(f"{args.workflow} has no `coverage` job")
    else:
        if "postgres:16" not in coverage:
            fail("the `coverage` job no longer runs against the postgres:16 service")
        if not re.search(r"localhost:5432", coverage):
            fail("the `coverage` job no longer points at the loopback database")
        if re.search(r"^\s*environment:\s*\S+", coverage, re.M):
            fail("the `coverage` job must not be environment-scoped; it is the static lane")

    print(f"workflow:          {args.workflow}")
    print(f"jobs:              {', '.join(sorted(jobs))}")
    print(f"remote jobs:       {', '.join(sorted(remotes)) or '(none)'}")
    print(f"opt-in input:      {OPT_IN_INPUT} (boolean, default false)")
    print(f"approved env:      {APPROVED_ENVIRONMENT}")
    print(f"test credential:   {TEST_CREDENTIAL}")
    if failed:
        return 1
    print("the remote lane is opt-in, environment-scoped and test-credential-only")
    return 0


if __name__ == "__main__":
    sys.exit(main())
