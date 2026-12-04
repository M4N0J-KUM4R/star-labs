#!/usr/bin/env python3
"""Prove that a recorded case's verdict does not depend on the order the corpus ran in.

The replay's cases share one database. A case whose answer depends on the
rows the other cases created or deleted therefore moves with the order they
ran in, and the parity count stops being trustworthy: the same commit
answers differently depending on how the harness walked the corpus. Two
cases were exempted from the gate for exactly that reason.

This harness runs the corpus more than once, each time from the same
seeded baseline and in a different order, and reports:

  * the verdict of every case under every order,
  * the cases whose verdict moved -- the order-dependent set, and
  * the verdict of the named cases under each condition: alone, in the
    full suite, and in the full suite in a changed order.

Four facts about the runner and the database shape the harness:

  * rust-anything walks the corpus in FILE NAME order, not in the order
    the recording manifest lists, so a changed order means a changed file
    name. The corpus is copied to a scratch directory and each copy is
    prefixed with its position, which puts the cases in the wanted order
    without touching the committed corpus and without renaming a case:
    the prefix is stripped again when the report is read.
  * rust-anything's own `db_reset` runs once per server start, and a
    server corpus starts the server once, so the stock runner cannot
    isolate one case from the next.
  * The isolation here is the seeded baseline: every condition runs
    against its own copy of the seeded database, so the only thing that
    differs between two conditions is the order. The copy is a template
    copy rather than a wipe, because the port's own migrations insert
    reference rows (the builtin roles, the account roles) that a wipe
    would take with it.
  * `--case` replays one case on its own, which is the "alone"
    condition.

Usage:
    replay_order_proof.py --binary target/release/star-http \\
        --database-url postgres://canvas:canvas@localhost:5432/canvas_replay \\
        --cases users-post-users-split \\
        --out replay-order-proof.json
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import random
import re
import shutil
import subprocess
import sys
import time
import urllib.parse

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import compare_replay  # noqa: E402
import cookie_tool  # noqa: E402

try:
    import psycopg
except ImportError:  # pragma: no cover
    psycopg = None

# The orders the harness walks the corpus in. `default` is the order the
# CI replay uses today (the corpus's file name order).
ORDER_DEFAULT = "default"
ORDER_REVERSE = "reverse"
ORDER_SHUFFLE = "shuffle"

# The seed of the shuffled order: a fixed seed, so the order is the same
# on every run and two runs can be compared.
SHUFFLE_SEED = 20261203

# The prefix the scratch copies carry: the position of the case in the
# wanted order, zero padded so the file name order is the wanted order.
PREFIX = re.compile(r"^\d+-")

# The names of the cases the corpus was recorded with.
CASE_SUFFIXES = (".toml", ".body")


class ProofError(RuntimeError):
    """A condition could not be run; the proof is blocked, not failed."""


def database_name(url: str) -> str:
    """The database a PostgreSQL URL names."""
    return urllib.parse.urlsplit(url).path.lstrip("/")


def with_database(url: str, name: str) -> str:
    """The same URL, pointing at another database."""
    parts = urllib.parse.urlsplit(url)
    return urllib.parse.urlunsplit(
        (parts.scheme, parts.netloc, f"/{name}", parts.query, parts.fragment)
    )


def admin_url(url: str) -> str:
    """The URL of the `postgres` database on the same server.

    A database is created from the maintenance database: the server
    refuses to copy a template while another session holds it open.
    """
    return with_database(url, "postgres")


def quote_identifier(name: str) -> str:
    """A SQL identifier, quoted."""
    if not name.replace("_", "").isalnum():
        raise ProofError(f"unusable database name {name!r}")
    return f'"{name}"'


def seeded_rows(url: str) -> int:
    """How many users the seeded baseline holds.

    A condition that ran against an unseeded database would answer 404
    everywhere and prove nothing, so the harness checks the baseline
    before it copies it.
    """
    with psycopg.connect(url) as conn:
        with conn.cursor() as cur:
            cur.execute("SELECT count(*) FROM users")
            return cur.fetchone()[0]


def copy_database(admin: str, template: str, copy: str, attempts: int = 5) -> str:
    """Copy the seeded database and return the URL of the copy.

    The server refuses to copy a template while another session holds it
    open, and the database service's own health check opens one every
    few seconds, so the copy is retried for a moment before it is given
    up on.
    """
    last = ""
    for attempt in range(attempts):
        try:
            with psycopg.connect(admin, autocommit=True) as conn:
                conn.execute(f"DROP DATABASE IF EXISTS {quote_identifier(copy)}")
                conn.execute(
                    f"CREATE DATABASE {quote_identifier(copy)} "
                    f"TEMPLATE {quote_identifier(template)}"
                )
            return with_database(admin, copy)
        except psycopg.Error as error:  # noqa: PERF203 - the retry is the point
            last = str(error).strip()
            time.sleep(1 + attempt)
    raise ProofError(f"could not copy the seeded database: {last}")


def drop_database(admin: str, name: str) -> None:
    """Drop a database, ending the sessions that hold it open."""
    with psycopg.connect(admin, autocommit=True) as conn:
        conn.execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity "
            "WHERE datname = %s AND pid <> pg_backend_pid()",
            (name,),
        )
        conn.execute(f"DROP DATABASE IF EXISTS {quote_identifier(name)}")


def case_names(corpus: pathlib.Path) -> list[str]:
    """The recorded cases, in the order the runner walks them."""
    return sorted(path.stem for path in corpus.glob("*.toml"))


def permute(names: list[str], order: str) -> list[str]:
    """The cases in the wanted order.

    `default` is the corpus's own order, `reverse` puts every pair the
    other way round -- the strongest probe for an order-dependent answer,
    because any case that has to run before another one now runs after
    it -- and `shuffle` is a fixed-seed permutation for good measure.
    """
    if order == ORDER_DEFAULT:
        return list(names)
    if order == ORDER_REVERSE:
        return list(reversed(names))
    if order == ORDER_SHUFFLE:
        out = list(names)
        random.Random(SHUFFLE_SEED).shuffle(out)
        return out
    raise ValueError(f"unknown order {order!r}")


def strip_prefix(name: str) -> str:
    """The recorded case's name, without the scratch copy's position."""
    return PREFIX.sub("", name)


def build_scratch(
    corpus: pathlib.Path, scratch: pathlib.Path, names: list[str]
) -> dict[str, str]:
    """Copy the corpus into `scratch` with the cases in the wanted order.

    The scratch directory is a repository the runner accepts: the cases
    live in `rust/app-cases/http`, next to the recording manifest. Each
    case's file name carries its position, so the runner's file name
    order is the wanted order.

    The mapping is the recorded case's name to the scratch copy's name:
    the runner names a case after its file, so the copy's name is the one
    `--case` needs.
    """
    cases = scratch / "rust" / "app-cases" / "http"
    if cases.exists():
        shutil.rmtree(cases)
    cases.mkdir(parents=True)
    width = max(4, len(str(len(names))))
    mapping: dict[str, str] = {}
    for position, name in enumerate(names):
        prefix = f"{position:0{width}d}-"
        for suffix in CASE_SUFFIXES:
            source = corpus / f"{name}{suffix}"
            if source.is_file():
                shutil.copy2(source, cases / f"{prefix}{name}{suffix}")
        mapping[name] = f"{prefix}{name}"

    manifest = corpus.parent / "rust-anything.json"
    if manifest.is_file():
        data = json.loads(manifest.read_text(encoding="utf-8"))
        data["recorded"] = [mapping[name] for name in names]
        (scratch / "rust" / "app-cases" / "rust-anything.json").write_text(
            json.dumps(data, indent=1), encoding="utf-8"
        )
    return mapping


def read_report(path: pathlib.Path, output: str = "") -> tuple[set[str], int, int, dict[str, str]]:
    """The failing cases, the pass/total counts and the diffs of a report.

    The diff is what names the mechanism: it says what the port answered
    where the recording says something else, so a moved case is not just
    counted but explained.
    """
    if not path.is_file():
        raise ProofError(f"the replay wrote no report at {path}\n{output}")
    text = path.read_text(encoding="utf-8")
    header, _, details = text.partition("## Failing cases\n")
    counts = compare_replay.PASSED.findall(header)
    if len(counts) != 1:
        raise ProofError(f"{path}: expected one Passed: N/M line")
    passed, total = map(int, counts[0])
    failures = {strip_prefix(name) for name in compare_replay.FAILING.findall(details)}
    diffs: dict[str, str] = {}
    for block in re.split(r"^### ", details, flags=re.MULTILINE)[1:]:
        name, _, body = block.partition("\n")
        diffs[strip_prefix(name.strip())] = body.strip()
    return failures, passed, total, diffs


def tool(*args: str) -> None:
    """Run one of the corpus tools (the token and the meta wildcard)."""
    argv = [sys.executable, str(HERE / args[0]), *args[1:]]
    result = subprocess.run(argv, capture_output=True, text=True)
    if result.returncode != 0:
        raise ProofError(f"{args[0]} failed: {result.stderr.strip() or result.stdout.strip()}")


def replay(
    scratch: pathlib.Path,
    binary: str,
    env: dict[str, str],
    cwd: pathlib.Path,
    case: str | None = None,
    timeout: int = 3600,
) -> tuple[int, pathlib.Path, str]:
    """Run the replay and return its exit status, its report and its output."""
    argv = [
        "rust-anything",
        "app",
        "replay",
        str(scratch),
        "--build",
        binary,
    ]
    if case:
        argv += ["--case", case]
    result = subprocess.run(
        argv, capture_output=True, text=True, env=env, cwd=str(cwd), timeout=timeout
    )
    report = scratch / "rust" / "app-cases" / "replay-report.md"
    output = (result.stdout or "") + (result.stderr or "")
    return result.returncode, report, output


def replay_env(base: dict[str, str]) -> dict[str, str]:
    """The environment the replay runs the build in.

    STAR_PORT is dropped on purpose: the runner starts the build on a
    free port and hands it over through PORT, and a pinned STAR_PORT
    would leave the runner waiting on a port nothing listens on.
    """
    env = dict(base)
    env.pop("STAR_PORT", None)
    return env


def run_condition(
    label: str,
    index: int,
    corpus: pathlib.Path,
    work: pathlib.Path,
    names: list[str],
    binary: str,
    env: dict[str, str],
    cwd: pathlib.Path,
    admin: str,
    template: str,
    token: str,
    case: str | None = None,
) -> dict:
    """One condition: a known state, then the replay, then the verdicts.

    The known state is a copy of the seeded database: the condition's own
    database, so the rows the previous condition's cases wrote are not
    here, and the rows the seed put there are.
    """
    scratch = work / label
    scratch.mkdir(parents=True, exist_ok=True)
    mapping = build_scratch(corpus, scratch, names)

    copy = f"{template}_proof_{index}"
    http = scratch / "rust" / "app-cases" / "http"
    tool("token_tool.py", "inject", str(http), token)
    tool("meta_tool.py", "normalize", str(http))
    # The CSRF cookie is random per response, so the recorded shape it is
    # compared against is a coin flip. The replay's preparation
    # wildcarded it; the copy this harness replays has to be treated the
    # same way, or the harness would measure the coin flip instead of
    # the order.
    cookie_tool.normalise(http)
    try:
        database = copy_database(admin, template, copy)
        try:
            condition_env = dict(env)
            condition_env["DATABASE_URL"] = database
            code, report, output = replay(
                scratch, binary, condition_env, cwd,
                case=mapping.get(case, case) if case else None,
            )
            failures, passed, total, diffs = read_report(report, output)
        finally:
            drop_database(admin, copy)
    finally:
        tool("token_tool.py", "restore", str(http))
        tool("meta_tool.py", "restore", str(http))
        cookie_tool.restore(http)

    return {
        "label": label,
        "case": case,
        "exit_code": code,
        "passed": passed,
        "total": total,
        "failing": sorted(failures),
        "diffs": diffs,
    }


def verdict(failures: set[str], name: str) -> str:
    """The verdict of one case: did it match the recorded answer?"""
    return "fail" if name in failures else "pass"


def moved_cases(results: dict[str, dict]) -> list[str]:
    """The cases whose verdict differs between two orders."""
    orders = list(results)
    if len(orders) < 2:
        return []
    moved: set[str] = set()
    for index, first in enumerate(orders):
        for second in orders[index + 1:]:
            a = set(results[first]["failing"])
            b = set(results[second]["failing"])
            moved |= a ^ b
    return sorted(moved)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Prove that a case's verdict does not depend on the corpus order."
    )
    parser.add_argument("--repo", type=pathlib.Path, default=pathlib.Path("."),
                        help="the migration directory (the corpus is at <repo>/rust/app-cases)")
    parser.add_argument("--binary", required=True, help="the build the replay runs")
    parser.add_argument("--database-url", default=os.environ.get("DATABASE_URL", ""),
                        help="the seeded replay database (default: DATABASE_URL)")
    parser.add_argument("--admin-database-url", default="",
                        help="the maintenance database the copies are made from "
                             "(default: the same server's `postgres` database)")
    parser.add_argument("--cases", default="", help="comma separated cases whose verdict must not move")
    parser.add_argument("--orders", default=f"{ORDER_DEFAULT},{ORDER_REVERSE}",
                        help="comma separated orders to walk the corpus in")
    parser.add_argument("--work", type=pathlib.Path, default=pathlib.Path("replay-order-proof"),
                        help="the scratch directory the corpus copies live in")
    parser.add_argument("--out", type=pathlib.Path, help="write the verdict as JSON")
    parser.add_argument("--summary", type=pathlib.Path, help="append a GitHub Actions job summary")
    parser.add_argument(
        "--allow-moving-cases",
        action="store_true",
        help="do not fail when a case other than the named ones moved with the order",
    )
    args = parser.parse_args(argv)

    repo = args.repo.resolve()
    corpus = repo / "rust" / "app-cases" / "http"
    if not corpus.is_dir():
        print(f"replay_order_proof: no corpus at {corpus}", file=sys.stderr)
        return 2
    if not args.database_url:
        print("replay_order_proof: DATABASE_URL is not set", file=sys.stderr)
        return 2
    binary = args.binary
    if not os.path.isabs(binary):
        binary = str(repo / binary)

    named = [name.strip() for name in args.cases.split(",") if name.strip()]
    orders = [order.strip() for order in args.orders.split(",") if order.strip()]
    names = case_names(corpus)
    unknown = [name for name in named if name not in names]
    if unknown:
        print(f"replay_order_proof: not recorded case(s): {', '.join(unknown)}", file=sys.stderr)
        return 2
    if psycopg is None:
        print("replay_order_proof: psycopg is not installed", file=sys.stderr)
        return 2

    template = database_name(args.database_url)
    admin = args.admin_database_url or admin_url(args.database_url)
    try:
        rows = seeded_rows(args.database_url)
    except Exception as error:  # noqa: BLE001 - the reason is reported
        print(f"replay_order_proof: cannot read the seeded baseline: {error}", file=sys.stderr)
        return 2
    if not rows:
        print(
            "replay_order_proof: the baseline database holds no users; seed it first "
            "(seed_replay_db.py)",
            file=sys.stderr,
        )
        return 2

    env = replay_env(os.environ)
    token = os.environ.get("STAR_REPLAY_TOKEN", "")
    if not token:
        print("replay_order_proof: STAR_REPLAY_TOKEN is not set", file=sys.stderr)
        return 2

    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=True)

    results: dict[str, dict] = {}
    index = 0
    try:
        for order in orders:
            index += 1
            results[order] = run_condition(
                f"suite-{order}",
                index,
                corpus,
                work,
                permute(names, order),
                binary,
                env,
                repo,
                admin,
                template,
                token,
            )
        # The "alone" condition: one case, on its own, from the same
        # seeded baseline.
        alone: dict[str, dict] = {}
        for name in named:
            index += 1
            alone[name] = run_condition(
                f"alone-{name}",
                index,
                corpus,
                work,
                names,
                binary,
                env,
                repo,
                admin,
                template,
                token,
                case=name,
            )
    except ProofError as error:
        print(f"replay_order_proof: {error}", file=sys.stderr)
        return 2
    except subprocess.TimeoutExpired:
        print("replay_order_proof: the replay timed out", file=sys.stderr)
        return 2

    # The verdict of every named case under every condition.
    verdicts: dict[str, dict[str, str]] = {}
    for name in named:
        row = {}
        for order in orders:
            row[f"suite:{order}"] = verdict(set(results[order]["failing"]), name)
        row["alone"] = verdict(set(alone[name]["failing"]), name)
        verdicts[name] = row

    moved = moved_cases(results)
    unstable = {
        name: row for name, row in verdicts.items() if len(set(row.values())) > 1
    }
    # The cases the gate exempts are the known order-dependent ones; a
    # case that moves and is not exempt is a new finding, and the proof
    # fails on it.
    exempt = compare_replay.flaky_cases(compare_replay.FLAKY_LIST)
    unexpected = [name for name in moved if name not in exempt]

    report = {
        "orders": orders,
        "cases": named,
        "verdicts": verdicts,
        "order_dependent_cases": moved,
        "diffs": {
            # What the port answered, in the order where the case moved:
            # the mechanism, not just the count.
            case: {
                order: results[order]["diffs"].get(case, "")
                for order in orders
                if case in results[order]["diffs"]
            }
            for case in sorted(set(named) | set(moved))
        },
        "suites": {
            order: {
                "passed": results[order]["passed"],
                "total": results[order]["total"],
                "failing": results[order]["failing"],
            }
            for order in orders
        },
        "alone": {
            name: {
                "passed": alone[name]["passed"],
                "total": alone[name]["total"],
                "failing": alone[name]["failing"],
                "diff": alone[name]["diffs"].get(name, ""),
            }
            for name in named
        },
    }

    for order in orders:
        suite = results[order]
        print(f"suite[{order}]: {suite['passed']}/{suite['total']} matching, "
              f"{len(suite['failing'])} failing")
    for name in named:
        row = verdicts[name]
        print(f"{name}: " + ", ".join(f"{key}={value}" for key, value in sorted(row.items())))
    if moved:
        print(f"\n{len(moved)} case(s) moved with the order:")
        for name in moved:
            print(f"  {name}")
        if unexpected:
            print(f"  ({len(unexpected)} of them are not exempt: {', '.join(unexpected)})")

    if unstable:
        print("\nreplay_order_proof: the verdict is not order-independent", file=sys.stderr)
        for name, row in sorted(unstable.items()):
            print(f"  {name}: {row}", file=sys.stderr)
    elif unexpected:
        print(
            f"\nreplay_order_proof: {len(unexpected)} case(s) moved with the order and are "
            "not exempt, so the parity count is still order-dependent",
            file=sys.stderr,
        )

    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8")
    if args.summary:
        lines = [
            "### Replay order proof",
            "",
            f"Orders walked: {', '.join(orders)}",
            "",
        ]
        for name in named:
            row = verdicts[name]
            state = "stable" if len(set(row.values())) == 1 else "MOVED"
            lines.append(f"- `{name}`: {state} — " + ", ".join(f"{k}={v}" for k, v in sorted(row.items())))
        lines += ["", f"Order-dependent cases: {len(moved)}"]
        for name in moved:
            mark = " (exempt)" if name in exempt else " (NOT EXEMPT)"
            lines.append(f"- `{name}`{mark}")
        with args.summary.open("a", encoding="utf-8") as summary:
            summary.write("\n".join(lines) + "\n")

    if unstable:
        return 1
    if unexpected and not args.allow_moving_cases:
        return 1
    print("\nreplay_order_proof: the named cases answer the same in every condition")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
