#!/usr/bin/env python3
"""Compare the committed replay report with a fresh one.

The report's detail depends on the database it ran against: the diff of a
case shows the bodies, and the bodies differ when the database holds
different rows. The set of failing cases is the contract, not the prose, so
this compares the two sets.

Usage:
    compare_replay.py --committed rust/app-cases/replay-report.md \
                      --fresh rust/app-cases/replay-report.md
"""
from __future__ import annotations

import argparse
import re
import sys
import tomllib
from pathlib import Path

PASSED = re.compile(r"^Passed: (\d+)/(\d+)$", re.MULTILINE)
FAILING = re.compile(r"^### ([A-Za-z0-9_.-]+)$", re.MULTILINE)
# The difference kinds a failing case's section names, one per line:
# `at status (200→404)`, `at header set-cookie, line 1, ...`.
DIFFERENCE = re.compile(r"^at ([a-z][a-z0-9 $.#_-]*?)(?:,|\(|$)", re.MULTILINE)


FLAKY_LIST = Path(__file__).resolve().parent / "replay_flaky_cases.txt"


def differences(path: Path) -> dict[str, set[str]]:
    """The difference kinds of every failing case in a report.

    The kind is what names the field that differs: `status`, `body ...`,
    `header set-cookie`. A case whose kinds are only the volatile ones
    did not lose behaviour -- it lost a value no process reproduces.
    """
    text = path.read_text(encoding="utf-8")
    _, _, details = text.partition("## Failing cases\n")
    out: dict[str, set[str]] = {}
    for block in re.split(r"^### ", details, flags=re.MULTILINE)[1:]:
        name, _, body = block.partition("\n")
        kinds = set()
        for match in DIFFERENCE.finditer(body):
            kind = match.group(1).strip()
            if kind:
                kinds.add(kind)
        out[name.strip()] = kinds
    return out


# The fields whose value no process reproduces: the same treatment the
# `x-canvas-meta` header gets (`tools/parity/meta_tool.py`). The CSRF
# token in the cookie is random per response, so a case that differs
# only there did not lose behaviour.
VOLATILE_KINDS = {"header set-cookie"}


def volatile_cases(
    committed: dict[str, set[str]], fresh: dict[str, set[str]]
) -> set[str]:
    """The cases whose differences are only in a volatile field.

    A case that fails now and passed then is a regression -- unless the
    only thing that differs is a value no process reproduces. The gate
    reports those and does not fail on them: the count they add is a
    coin flip, and a gate that trips on a coin flip is not a gate.
    """
    out: set[str] = set()
    for case in set(committed) | set(fresh):
        kinds = committed.get(case, set()) | fresh.get(case, set())
        if kinds and kinds <= VOLATILE_KINDS:
            out.add(case)
    return out


def flaky_cases(path: Path) -> set[str]:
    """The cases whose answer depends on what the session mutated.

    The corpus's cases share one database, so a case that renders a whole
    table — the CSV exports — sees the rows the other cases created or
    deleted, and its answer moves with the order they ran in. Those cases
    cannot be compared exactly, so they are listed here and excluded from
    the gate; they are still reported.

    The list is a boundary, not a licence: every entry is a recorded case
    (`check_flaky_list`), and the order proof
    (`tools/parity/replay_order_proof.py`) is what says whether an entry
    is still needed.
    """
    if not path.is_file():
        return set()
    out: set[str] = set()
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        out.add(line.split()[0])
    return out


def check_flaky_list(flaky: set[str], cases: set[str]) -> None:
    """Every exemption must name a recorded case.

    An exemption for a case the corpus does not hold silences nothing and
    hides the fact that the list was not maintained, so the gate refuses
    to run on one.
    """
    unknown = flaky - cases
    if unknown:
        raise ValueError(
            "the exemption list names case(s) the corpus does not hold: "
            + ", ".join(sorted(unknown))
        )


def report_counts(path: Path) -> tuple[int, int]:
    """The report's own `Passed: N/M` counts.

    A committed baseline may cover fewer cases than the corpus holds -- the
    corpus grew -- so the gate reports the baseline's own score rather than
    one computed over the corpus.
    """
    text = path.read_text(encoding="utf-8")
    header, _, _ = text.partition("## Failing cases\n")
    counts = PASSED.findall(header)
    if len(counts) != 1:
        raise ValueError(f"{path}: expected one Passed: N/M line")
    passed, total = map(int, counts[0])
    return passed, total


def read(path: Path, cases: set[str], allow_behind: bool = False) -> set[str]:
    """The failing case names a report names.

    `allow_behind` lets a report cover fewer cases than the corpus holds: a
    committed baseline from before the corpus grew. The fresh report must
    always cover the corpus exactly - a replay that skipped a case is not
    evidence.
    """
    text = path.read_text(encoding="utf-8")
    header, _, details = text.partition("## Failing cases\n")
    counts = PASSED.findall(header)
    if len(counts) != 1:
        raise ValueError(f"{path}: expected one Passed: N/M line")
    passed, total = map(int, counts[0])
    if not cases or total > len(cases) or (not allow_behind and total != len(cases)):
        raise ValueError(f"{path}: report covers {total}, corpus contains {len(cases)}")
    if re.search(r"^Skipped: [1-9]\d*$", header, re.MULTILINE):
        raise ValueError(f"{path}: skipped cases are not parity evidence")
    names = FAILING.findall(details)
    failures = set(names)
    if len(names) != len(failures) or passed + len(failures) != total:
        raise ValueError(f"{path}: pass count and unique failure headings do not reconcile")
    if failures - cases:
        raise ValueError(f"{path}: unrecorded case(s): {', '.join(sorted(failures - cases))}")
    if not failures and "Every case matches." not in header.splitlines():
        raise ValueError(f"{path}: missing all-pass verdict")
    return failures


def restore_volatile_cookie(corpus: Path) -> None:
    """Put the recorded cookie back when the run is over.

    The replay's preparation wildcarded the volatile cookie header
    (`tools/parity/seed_replay_db.py`); this is the step the replay is
    finished in, so the recorded corpus is put back here. A failure to
    restore must not fail the gate -- the corpus is the contract, not the
    gate's verdict -- so it is reported and nothing more.
    """
    try:
        import cookie_tool
    except ImportError:  # pragma: no cover - the tool sits beside this one
        return
    try:
        changed = cookie_tool.restore(corpus)
    except OSError as error:
        print(f"compare_replay: could not restore the recorded cookie: {error}", file=sys.stderr)
        return
    if changed:
        print(f"compare_replay: restored the recorded cookie in {changed} case(s)")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--committed", type=Path, required=True)
    parser.add_argument("--fresh", type=Path, required=True)
    parser.add_argument("--cases", type=Path, help="default: http directory beside fresh report")
    parser.add_argument("--exit-code", type=int, help="exit status of rust-anything app replay")
    parser.add_argument("--summary", type=Path, help="append a GitHub Actions job summary")
    args = parser.parse_args()
    corpus = args.cases or args.fresh.parent / "http"
    try:
        cases = {p.stem for p in corpus.glob("*.toml")}
        flaky = flaky_cases(FLAKY_LIST)
        check_flaky_list(flaky, cases)
        committed = read(args.committed, cases, allow_behind=True)
        fresh = read(args.fresh, cases)
        volatile = volatile_cases(differences(args.committed), differences(args.fresh))
        if args.exit_code is not None and args.exit_code != int(bool(fresh)):
            raise ValueError(f"replay exit {args.exit_code} inconsistent with {len(fresh)} failures")
    except (OSError, ValueError) as error:
        print(f"compare_replay: {error}", file=sys.stderr)
        restore_volatile_cookie(corpus)
        return 2

    total = len(cases)
    passed = total - len(fresh)
    if args.summary:
        with args.summary.open("a", encoding="utf-8") as summary:
            successful = set()
            for case in sorted(cases):
                with (corpus / f"{case}.toml").open("rb") as fixture:
                    if 200 <= tomllib.load(fixture)["response"]["status"] < 300:
                        successful.add(case)
            print(f"### Rails → Rust: recorded HTTP behaviour\n\n"
                  f"**{passed}/{total} matched ({passed / total:.1%}); "
                  f"{len(fresh)} mismatched.** Of cases where Rails returned 2xx, "
                  f"**{len(successful - fresh)}/{len(successful)}** matched. "
                  "This measures replay cases, not "
                  "registered routes or overall migration completion. "
                  "Green means the known failure set was reproduced. "
                  "See the replay-report artifact for case details.", file=summary)
            if flaky:
                print(f"\n{len(flaky)} case(s) are exempt from the gate "
                      f"(their answer depends on the session's order): "
                      f"{', '.join(sorted(flaky))}.", file=summary)
            if volatile:
                print(f"\n{len(volatile)} case(s) differ only in a volatile field "
                      f"(the CSRF cookie, which no process reproduces): "
                      f"{', '.join(sorted(volatile))}.", file=summary)

    newly_failing = sorted((fresh - committed) - flaky - volatile)
    newly_passing = sorted((committed - fresh) - flaky - volatile)
    moved = sorted(((fresh - committed) | (committed - fresh)) & flaky)

    committed_passed, committed_total = report_counts(args.committed)
    print(f"committed: {committed_passed}/{committed_total} passing, {len(committed)} failing")
    print(f"fresh:     {passed}/{total} passing, {len(fresh)} failing")
    if committed_total != total:
        print(
            f"the committed report covers {committed_total} of the corpus's {total} "
            f"cases: the corpus grew and the baseline has not measured the new cases yet"
        )
    if newly_failing:
        print(f"\n{len(newly_failing)} case(s) that pass in the committed report fail now:")
        for name in newly_failing:
            print(f"  {name}")
    if newly_passing:
        print(f"\n{len(newly_passing)} case(s) that fail in the committed report pass now:")
        for name in newly_passing:
            print(f"  {name}")
    if volatile:
        print(f"\n{len(volatile)} case(s) differ only in a volatile field "
              f"(the CSRF cookie; no process reproduces it): "
              f"{', '.join(sorted(volatile))}.")

    if newly_failing:
        print(
            "\ncompare_replay: the fresh run regressed, or the corpus grew and "
            "the committed report has not measured the new cases yet "
            "(commit the fresh report)",
            file=sys.stderr,
        )
        restore_volatile_cookie(corpus)
        return 1
    if moved:
        print(f"\n{len(moved)} order-dependent case(s) moved (not gated):")
        for name in moved:
            print(f"  {name}")
    if newly_passing:
        # The committed report is the baseline: a case that passes now has to
        # be recorded as passing, or the next run compares against a stale
        # contract and a real regression hides behind it.
        print(
            "\ncompare_replay: the committed report is stale — commit the fresh one",
            file=sys.stderr,
        )
        restore_volatile_cookie(corpus)
        return 1
    restore_volatile_cookie(corpus)
    print("\ncompare_replay: the fresh run matches the committed report")
    return 0


if __name__ == "__main__":
    sys.exit(main())
