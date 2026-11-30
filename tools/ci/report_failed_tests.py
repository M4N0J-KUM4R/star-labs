#!/usr/bin/env python3
"""Turn a cargo test log into GitHub annotations naming every failing test.

A red `Test shard N` job is a black box for anyone who cannot read the raw
logs: the annotations attached to the check run are the one channel the
public API exposes without authentication, so the failed-test names and
their first error lines go there. This exists so "CI failed" is a
diagnosis, not a coin flip.

Reads one or more logs written with `cargo test ... 2>&1 | tee FILE`,
extracts the failing tests (and compile errors, which never reach a test
runner), and prints exactly one workflow-command annotation per run, plus
the full detail on stdout for the signed-in reader.

Annotation limits: a step may create at most 10 annotations, so everything
that matters is packed into the first one and the rest of the output is
stdout only.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ANSI = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")
RUNNING = re.compile(r"^ *Running (unittests src/\S+|tests/\S+)\s*\(")
TEST_FAILED = re.compile(r"^test (\S+ \.\.\.) FAILED")
# The `failures:` block that repeats the names of the failed tests.
NAMES_BLOCK = re.compile(r"^failures:\s*$")
INDENTED_NAME = re.compile(r"^    (\S+)$")
# The per-failure stdout block: `---- name stdout ----`.
STDOUT_BLOCK = re.compile(r"^---- (\S+) (stdout|stderr) ----$")
COMPILE_ERROR = re.compile(r"^error(?:\[E\d+\])?: (.+)$")
PANIC = re.compile(r"^thread '([^']+)' panicked at (.+)$")
RESULT_LINE = re.compile(
    r"^test result: (FAILED|ok)\. (\d+) passed; (\d+) failed"
)

MAX_DETAIL = 4  # first lines of a failure block kept per test
MAX_TESTS = 120  # failed tests named in the annotation
MAX_MESSAGE = 6000  # annotation message budget (the API is not documented)


def clean(line: str) -> str:
    return ANSI.sub("", line.rstrip("\n")).rstrip()


def escape(message: str) -> str:
    """Escape a message for a workflow command data field."""
    return message.replace("%", "%25").replace("\r", "").replace("\n", "%0A")


def parse(log: Path) -> tuple[list[tuple[str, list[str]]], list[str], list[str]]:
    """Split a log into (failed tests with their detail, compile errors, panics).

    A "failed test" is (qualified name, first detail lines). The name is
    qualified with the test target it ran in when the log says so, because
    the same test name can exist in more than one target.
    """
    failed: dict[str, list[str]] = {}
    order: list[str] = []
    compile_errors: list[str] = []
    panics: list[str] = []
    target = ""
    in_names_block = False
    current_stdout: str | None = None

    def remember(name: str) -> None:
        key = _qualify(target, name)
        failed.setdefault(key, [])
        if key not in order:
            order.append(key)

    with log.open(encoding="utf-8", errors="replace") as handle:
        for raw in handle:
            line = clean(raw)

            running = RUNNING.match(line)
            if running:
                target = running.group(1)
                current_stdout = None
                in_names_block = False
                continue

            if STDOUT_BLOCK.match(line):
                current_stdout = STDOUT_BLOCK.match(line).group(1)
                remember(current_stdout)
                continue

            if current_stdout is not None:
                if NAMES_BLOCK.match(line) or RESULT_LINE.match(line):
                    current_stdout = None
                else:
                    entry = failed.setdefault(_qualify(target, current_stdout), [])
                    if line.strip() and len(entry) < MAX_DETAIL:
                        entry.append(line.strip()[:240])
                continue

            failed_match = TEST_FAILED.match(line)
            if failed_match:
                remember(failed_match.group(1).removesuffix(" ..."))
                in_names_block = False
                continue

            if NAMES_BLOCK.match(line):
                in_names_block = True
                continue

            indented = INDENTED_NAME.match(line) if in_names_block else None
            if indented:
                remember(indented.group(1))
                continue

            if in_names_block and line and not line.startswith("    "):
                in_names_block = False

            if COMPILE_ERROR.match(line) and "could not compile" not in line:
                compile_errors.append(line[:240])
                continue

            if PANIC.match(line):
                panics.append(line[:240])
                continue

    return [(name, failed[name]) for name in order], compile_errors, panics


def _qualify(target: str, name: str) -> str:
    """Prefix a test name with the target it ran in, when the log says so."""
    if target and not name.startswith(target):
        return f"{target}: {name}"
    return name


def annotation(failures: list[tuple[str, list[str]]], compile_errors: list[str],
               panics: list[str], sources: list[str]) -> str | None:
    """Build the single annotation message, or None if nothing failed."""
    lines: list[str] = []
    for name, detail in failures[:MAX_TESTS]:
        lines.append(f"- {name}")
        for entry in detail[:2]:
            lines.append(f"    {entry}")
    if len(failures) > MAX_TESTS:
        lines.append(f"- … and {len(failures) - MAX_TESTS} more (see the step log)")
    for error in compile_errors[:MAX_TESTS]:
        lines.append(f"- {error}")
    for panic in panics[:MAX_TESTS]:
        lines.append(f"- {panic}")
    if not lines:
        return None
    title = "cargo test failed"
    if failures:
        title = f"{len(failures)} failing test(s)"
    if compile_errors and not failures:
        title = f"{len(compile_errors)} compile error(s)"
    body = "\n".join(lines)
    if len(body) > MAX_MESSAGE:
        body = body[:MAX_MESSAGE] + "…"
    header = f"in {', '.join(sources)}"
    return f"::error title={_title_safe(title)}::{escape(header + chr(10) + body)}"


def _title_safe(title: str) -> str:
    """A title cannot carry workflow-command control characters."""
    safe = re.sub(r"[^A-Za-z0-9_ .:/()-]", "-", title)
    return safe or "cargo test failed"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", nargs="+", type=Path, help="tee'd cargo test output")
    parser.add_argument(
        "--annotation-only", action="store_true",
        help="print only the workflow command (for tests)",
    )
    args = parser.parse_args()

    failures: list[tuple[str, list[str]]] = []
    compile_errors: list[str] = []
    panics: list[str] = []
    for log in args.logs:
        if not log.is_file():
            print(f"report_failed_tests: no such log: {log}", file=sys.stderr)
            return 2
        log_failures, log_compile, log_panics = parse(log)
        failures.extend(log_failures)
        compile_errors.extend(log_compile)
        panics.extend(log_panics)

    if not args.annotation_only:
        for name, detail in failures:
            print(f"FAILED {name}")
            for entry in detail:
                print(f"       {entry}")
        for error in compile_errors:
            print(f"COMPILE {error}")
        for panic in panics:
            print(f"PANIC  {panic}")

    message = annotation(failures, compile_errors, panics, [str(p) for p in args.logs])
    if message:
        print(message)
        return 0
    print("report_failed_tests: no failing tests found in the logs", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
