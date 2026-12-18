#!/usr/bin/env python3
"""Record what Canvas answers the pilot's path for EACH identity, and check it.

Why this exists
---------------
The pilot answers one caller today: the teacher whose credential is issued
under the pilot's developer key. Widening it to a student, or to an
observer, is a decision somebody has to make with evidence — and the
evidence has to be CANVAS' own answer for those identities, not the
teacher's answer with a name changed.

So this records, from a live Canvas, the answer `GET /api/v1/courses` gives
each identity, and writes it to a committed file:

    migration/tools/parity/pilot_identity_cases.json

Two modes:

    record   write the recording from a live Canvas
    check    compare a live Canvas with the committed recording

The recording holds NO credential: the bearer is read from a file, used and
forgotten, and nothing about it is written down.

The body is normalised the way the corpus normalises it: the fields a
freshly seeded Canvas invents for itself (the uuid, the timestamp, the
calendar feed that carries the uuid) become wildcards, and everything else
is compared exactly. A recording that a new instance could never match
would be a recording that proves nothing.

Usage:
    pilot_identity_cases.py record \\
        --canvas-url http://127.0.0.1:53080 \\
        --identity pilot=/tmp/oracle/token_actor \\
        --identity student=/tmp/oracle/token_student \\
        --identity observer=/tmp/oracle/token_observer \\
        --out migration/tools/parity/pilot_identity_cases.json

    pilot_identity_cases.py check \\
        --canvas-url http://127.0.0.1:53080 \\
        --identity student=/tmp/oracle/token_student \\
        --cases migration/tools/parity/pilot_identity_cases.json
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys
import urllib.error
import urllib.request
from typing import Any

# The path the pilot enables. One request shape, one recording per identity.
PILOT_PATH = "/api/v1/courses"

# The corpus' own wildcard: a part of a value that is not compared.
WILDCARD = "[..]"

# The fields a freshly seeded Canvas invents for itself. They differ between
# two instances of the same seed, so a recording that keeps them could never
# be checked against the next one.
VOLATILE_FIELDS = ("uuid", "created_at", "updated_at", "last_activity_at")

DEFAULT_CASES = pathlib.Path(__file__).resolve().parent / "pilot_identity_cases.json"

EXIT_OK = 0
EXIT_FAILED = 1


def _url_path(value: Any) -> str | None:
    """The path and query of an absolute URL, or None when it is not one.

    Two servers on different hosts report different addresses for the same
    resource, and that is not a behavioural difference. The corpus compares
    absolute URLs by their path for the same reason.
    """
    if not isinstance(value, str) or not value.startswith(("http://", "https://")):
        return None
    without_scheme = value.split("://", 1)[1]
    slash = without_scheme.find("/")
    return "" if slash == -1 else without_scheme[slash:]


def _wildcard_match(recorded: str, actual: str) -> bool:
    """Whether `actual` satisfies a recorded value that may hold wildcards."""
    left = _url_path(recorded)
    right = _url_path(actual)
    if left is not None and right is not None:
        recorded, actual = left, right
    if WILDCARD not in recorded:
        return recorded == actual
    parts = recorded.split(WILDCARD)
    position = 0
    for index, part in enumerate(parts):
        if not part:
            continue
        if index == 0:
            if not actual.startswith(part):
                return False
            position = len(part)
            continue
        found = actual.find(part, position)
        if found == -1:
            return False
        position = found + len(part)
    if parts[-1]:
        return position == len(actual)
    return True


def normalise(body: Any) -> Any:
    """The body with the fields a new instance invents turned into wildcards."""
    if isinstance(body, list):
        return [normalise(item) for item in body]
    if not isinstance(body, dict):
        return body
    out: dict[str, Any] = {}
    for key, value in body.items():
        if key in VOLATILE_FIELDS:
            out[key] = WILDCARD
        elif key == "ics" and isinstance(value, str):
            out[key] = _wildcard_ics(value)
        else:
            out[key] = normalise(value)
    return out


def _wildcard_ics(value: str) -> str:
    """The calendar feed URL with the course's uuid wildcarded.

    The feed's address carries the course's uuid, which a new instance
    invents for itself, so the recording keeps the shape of the URL and
    wildcards the part that moves.
    """
    marker = "course_"
    index = value.find(marker)
    if index == -1:
        return value
    tail = value[index + len(marker):]
    end = tail.find(".ics")
    if end == -1:
        return value
    return f"{value[:index + len(marker)]}{WILDCARD}{tail[end:]}"


def differences(recorded: Any, actual: Any, path: str = "$") -> list[str]:
    """The paths where the recording and the live answer differ.

    Paths and kinds only: no value is ever reported, so a diff cannot carry
    a course name or a uuid into a log.
    """
    if isinstance(recorded, dict) and isinstance(actual, dict):
        out: list[str] = []
        missing = sorted(set(recorded) - set(actual))
        extra = sorted(set(actual) - set(recorded))
        if missing:
            out.append(f"{path}: missing fields {', '.join(missing)}")
        if extra:
            out.append(f"{path}: extra fields {', '.join(extra)}")
        for key in recorded:
            if key in actual:
                out.extend(differences(recorded[key], actual[key], f"{path}.{key}"))
        return out
    if isinstance(recorded, list) and isinstance(actual, list):
        if len(recorded) != len(actual):
            return [f"{path}: length {len(recorded)}, got {len(actual)}"]
        out = []
        for index, value in enumerate(recorded):
            out.extend(differences(value, actual[index], f"{path}[{index}]"))
        return out
    if isinstance(recorded, str) and isinstance(actual, str):
        return [] if _wildcard_match(recorded, actual) else [f"{path}: value differs"]
    if type(recorded) is not type(actual):
        return [f"{path}: type {type(recorded).__name__}, got {type(actual).__name__}"]
    return [] if recorded == actual else [f"{path}: value differs"]


def fetch(canvas_url: str, token: str, path: str = PILOT_PATH) -> tuple[int, Any]:
    """One request to the Canvas, with the caller's own bearer.

    The bearer is used and dropped: it is never written down and never
    printed.
    """
    request = urllib.request.Request(
        f"{canvas_url.rstrip('/')}{path}",
        headers={"Authorization": f"Bearer {token}"},
        method="GET",
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            status = response.status
            raw = response.read()
    except urllib.error.HTTPError as error:
        status = error.code
        raw = error.read()
    try:
        body = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        body = None
    return status, body


def read_token(path: pathlib.Path) -> str:
    """The bearer from a file, with the newline removed."""
    return path.read_text(encoding="utf-8").strip()


def record(
    canvas_url: str,
    identities: list[tuple[str, pathlib.Path]],
    path: str = PILOT_PATH,
) -> dict[str, Any]:
    """The recording of what the Canvas answers each identity."""
    cases = []
    for identity, token_path in identities:
        status, body = fetch(canvas_url, read_token(token_path), path)
        cases.append(
            {
                "identity": identity,
                "status": status,
                "body": normalise(body),
            }
        )
    return {
        "recorded_from": {
            "canvas": "the pinned Canvas, seeded from "
            "migration/tools/parity/replay-seed.json",
            "method": "GET",
            "path": path,
        },
        "cases": cases,
    }


def check(
    canvas_url: str,
    identities: list[tuple[str, pathlib.Path]],
    cases_path: pathlib.Path,
    path: str = PILOT_PATH,
    answers_path: pathlib.Path | None = None,
) -> tuple[list[str], dict[str, Any]]:
    """The findings between the committed recording and the live Canvas.

    The live answers come either from a Canvas this process can reach, or
    from a file another process wrote — the one that holds the bearers. A
    file of answers holds ANSWERS only: a status and a body, no credential.
    """
    recorded = json.loads(cases_path.read_text(encoding="utf-8"))
    by_identity = {case["identity"]: case for case in recorded.get("cases", [])}
    findings: list[str] = []
    report: dict[str, Any] = {"cases": {}}

    if answers_path is not None:
        answers = json.loads(answers_path.read_text(encoding="utf-8"))
        live: list[tuple[str, int, Any]] = []
        for identity, answer in answers.items():
            live.append((identity, answer.get("status"), answer.get("body")))
    else:
        live = []
        for identity, token_path in identities:
            status, body = fetch(canvas_url, read_token(token_path), path)
            live.append((identity, status, body))

    for identity, status, body in live:
        case = by_identity.get(identity)
        if case is None:
            findings.append(f"the recording holds no case for the identity {identity!r}")
            continue
        diffs = differences(case.get("body"), normalise(body))
        if status != case.get("status"):
            diffs.insert(0, f"the status was {status}, the recording says {case.get('status')}")
        report["cases"][identity] = {
            "status": status,
            "differences": diffs,
        }
        findings.extend(f"the {identity} case: {diff}" for diff in diffs)
    return findings, report


def parse_identities(values: list[str]) -> list[tuple[str, pathlib.Path]]:
    """The `--identity name=token-file` pairs."""
    identities: list[tuple[str, pathlib.Path]] = []
    for value in values:
        if "=" not in value:
            raise argparse.ArgumentTypeError(
                f"--identity wants name=token-file, got {value!r}"
            )
        name, token_path = value.split("=", 1)
        if not name:
            raise argparse.ArgumentTypeError("--identity wants a name")
        identities.append((name, pathlib.Path(token_path)))
    return identities


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("record", "check"))
    parser.add_argument("--canvas-url", default="")
    parser.add_argument(
        "--identity",
        action="append",
        default=[],
        metavar="NAME=TOKEN_FILE",
        help="the identity and the file its bearer is in; repeat per identity",
    )
    parser.add_argument("--out", type=pathlib.Path, default=DEFAULT_CASES)
    parser.add_argument("--cases", type=pathlib.Path, default=DEFAULT_CASES)
    parser.add_argument(
        "--answers",
        type=pathlib.Path,
        default=None,
        help="a file of live answers, when the process that holds the bearers "
        "wrote them; no credential is in it",
    )
    parser.add_argument("--path", default=PILOT_PATH)
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    identities = parse_identities(args.identity)
    if args.mode == "record":
        if not args.canvas_url:
            print("pilot_identity_cases: record needs --canvas-url", file=sys.stderr)
            return EXIT_FAILED
        recording = record(args.canvas_url, identities, args.path)
        args.out.write_text(json.dumps(recording, indent=2) + "\n", encoding="utf-8")
        print(
            f"pilot_identity_cases: recorded {len(recording['cases'])} case(s) "
            f"into {args.out}"
        )
        return EXIT_OK
    if args.answers is None and not identities:
        print(
            "pilot_identity_cases: no --identity and no --answers was given",
            file=sys.stderr,
        )
        return EXIT_FAILED
    findings, report = check(
        args.canvas_url, identities, args.cases, args.path, args.answers
    )
    if findings:
        for finding in findings:
            print(f"pilot_identity_cases: {finding}", file=sys.stderr)
        print(f"pilot_identity_cases: {len(findings)} finding(s)", file=sys.stderr)
        return EXIT_FAILED
    print(
        f"pilot_identity_cases: {len(report['cases'])} case(s) match the recording"
    )
    return EXIT_OK


if __name__ == "__main__":
    raise SystemExit(main())
