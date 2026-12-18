#!/usr/bin/env python3
"""Run an incremental import, kill it in the middle, and resume it.

This is the interruption the data-recovery lane needs: a REAL kill of a REAL
run, not a simulated failure. The importer is started as a process, it is
blocked on purpose while it is in the middle of its work, and it is then
sent SIGKILL -- the signal that gives a process no chance to clean up, no
chance to roll back, no chance to finish the transaction it had open. The
server rolls that transaction back, and the resume has to do the work again.

How the kill lands on a known point, without a test hook in the importer:

  * the driver holds a `SHARE` lock on one table of the port's database. A
    `SHARE` lock lets other sessions READ the table and stops them from
    writing to it, so the importer reads its rows, writes the rows it means
    to add, and then blocks on the first write to the locked table.
  * the driver waits until the server itself says the importer is waiting
    for a lock (`pg_stat_activity`), so the kill lands while the importer
    is inside its transaction, not before it started or after it finished.
  * the driver sends SIGKILL to the importer's process group, waits for it,
    and records the exit status. A status other than the one a killed
    process has is a failure of the driver, not of the import: the run was
    not interrupted, and the lane says so.

Then the SAME command is run again, with the same state directory, so the
resume is the importer the lane runs -- not a special path through it.

Usage:
    interrupt_import.py --database-url ... --database ... \\
        --lock-table attachment_associations --out report.json -- \\
        python3 tools/importer/incremental_import.py --state-dir ...
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import signal
import subprocess
import sys
import time
from typing import Any

try:
    import psycopg
    from psycopg.conninfo import conninfo_to_dict, make_conninfo
except ImportError:  # pragma: no cover - the runner installs psycopg
    psycopg = None  # type: ignore[assignment]
    conninfo_to_dict = None  # type: ignore[assignment]
    make_conninfo = None  # type: ignore[assignment]


class InterruptionFailure(RuntimeError):
    """The interruption did not happen the way it had to."""


def database_url(url: str, name: str) -> str:
    """The same server, connected to the named database.

    The importer's own bookkeeping lives in the disposable database, not in
    the maintenance one, so every connection the driver makes names it.
    """
    params = conninfo_to_dict(url)
    params["dbname"] = name
    return make_conninfo(**params)


def waiting_backends(conn, database: str) -> list[dict[str, Any]]:
    """The sessions of the database that are waiting for a lock."""
    with conn.cursor() as cur:
        cur.execute(
            "SELECT pid, wait_event_type, wait_event, state, query "
            "FROM pg_stat_activity WHERE datname = %s "
            "AND wait_event_type = 'Lock' AND pid <> pg_backend_pid()",
            (database,))
        rows = cur.fetchall()
    return [{"pid": row[0], "wait_event_type": row[1], "wait_event": row[2],
             "state": row[3]} for row in rows]


def progress_rows(conn) -> list[dict[str, Any]]:
    """The importer's progress markers."""
    with conn.cursor() as cur:
        cur.execute("SELECT family, fingerprint, rows_written, status "
                    "FROM mig16_recovery_progress ORDER BY family, fingerprint")
        rows = cur.fetchall()
    return [{"family": row[0], "fingerprint": row[1], "rows_written": row[2],
             "status": row[3]} for row in rows]


def application_rows(conn) -> list[dict[str, Any]]:
    """The importer's application ledger."""
    with conn.cursor() as cur:
        cur.execute("SELECT family, fingerprint, rows_written, added, changed, "
                    "removed FROM mig16_recovery_applications ORDER BY id")
        rows = cur.fetchall()
    return [{"family": row[0], "fingerprint": row[1], "rows_written": row[2],
             "added": row[3], "changed": row[4], "removed": row[5]}
            for row in rows]


def run_interrupted(args: argparse.Namespace) -> dict[str, Any]:
    """Kill the run in the middle, then resume it."""
    command = args.command
    if not command:
        raise InterruptionFailure("no command was given to interrupt")

    report: dict[str, Any] = {"command": command}
    url = database_url(args.database_url, args.database)

    # The lock is held in its own transaction, on its own connection: it is
    # released only when that transaction ends, which is after the kill.
    locker = psycopg.connect(url, autocommit=False)
    locker.execute("SET TIME ZONE 'UTC'")
    locker.execute(f"LOCK TABLE {args.lock_table} IN SHARE MODE")
    report["lock"] = {"table": args.lock_table, "mode": "SHARE"}

    watcher = psycopg.connect(url, autocommit=True)
    killed: dict[str, Any] = {}
    try:
        before = progress_rows(locker)
        started = time.time()
        process = subprocess.Popen(command, start_new_session=True,
                                   stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT)
        report["pid"] = process.pid
        deadline = started + args.timeout
        waited: list[dict[str, Any]] = []
        while time.time() < deadline:
            if process.poll() is not None:
                output = process.stdout.read().decode("utf-8", "replace") \
                    if process.stdout else ""
                raise InterruptionFailure(
                    f"the import finished before it could be interrupted "
                    f"(exit status {process.returncode}):\n{output}")
            waited = waiting_backends(watcher, args.database)
            if waited:
                break
            time.sleep(0.05)
        if not waited:
            raise InterruptionFailure(
                f"the import never waited for a lock within {args.timeout} "
                f"seconds")
        killed = {
            "waited_for_lock": True,
            "waiting_backends": waited,
            "waited_seconds": round(time.time() - started, 3),
        }
        # The kill. SIGKILL gives the process no chance to finish, to roll
        # back or to tidy up: the transaction it had open is rolled back by
        # the server when its connection dies.
        os.killpg(os.getpgid(process.pid), signal.SIGKILL)
        status = process.wait(timeout=60)
        output = process.stdout.read().decode("utf-8", "replace") \
            if process.stdout else ""
        killed["exit_status"] = status
        killed["killed_by"] = "SIGKILL"
        killed["output_tail"] = output.strip().splitlines()[-5:]
        if status != -signal.SIGKILL:
            raise InterruptionFailure(
                f"the import was not killed by SIGKILL (exit status {status})")
    finally:
        # The lock goes before the resume: the resume has to be able to do
        # the work the killed run did not finish.
        locker.rollback()
        locker.close()
        watcher.close()

    report["killed"] = killed
    reader = psycopg.connect(url, autocommit=True)
    report["progress_after_kill"] = progress_rows(reader)
    report["applications_after_kill"] = application_rows(reader)

    # The resume: the same command, the same state directory, the same
    # tool. It skips the families that were committed and does the one the
    # kill rolled back.
    resumed = subprocess.run(command, capture_output=True, text=True)
    report["resume"] = {"exit_status": resumed.returncode,
                        "output_tail": resumed.stdout.strip().splitlines()[-10:]}
    if resumed.returncode != 0:
        raise InterruptionFailure(
            f"the resume failed (exit status {resumed.returncode}):\n"
            f"{resumed.stdout}\n{resumed.stderr}")
    report["progress_after_resume"] = progress_rows(reader)
    report["applications_after_resume"] = application_rows(reader)
    reader.close()
    return report


def parse_args(argv: list[str] | None) -> argparse.Namespace:
    """The command line."""
    parser = argparse.ArgumentParser(
        description="Interrupt an incremental import with a real kill, and "
                    "resume it.")
    parser.add_argument("--database-url", required=True,
                        help="the port's database")
    parser.add_argument("--database", required=True,
                        help="the name of the disposable database")
    parser.add_argument("--lock-table", default="attachment_associations",
                        help="the table the driver locks while the import "
                             "runs")
    parser.add_argument("--timeout", type=int, default=120,
                        help="how long the import may take to reach the "
                             "locked table")
    parser.add_argument("--out", type=pathlib.Path, default=None,
                        help="the file the report is written to")
    parser.add_argument("command", nargs=argparse.REMAINDER,
                        help="the command to run, after --")
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    """The entry point."""
    args = parse_args(argv)
    if args.command and args.command[0] == "--":
        args.command = args.command[1:]
    if psycopg is None:
        print("interrupt_import: psycopg is not installed "
              "(pip install 'psycopg[binary]')", file=sys.stderr)
        return 2
    try:
        report = run_interrupted(args)
    except InterruptionFailure as exc:
        print(f"interrupt_import: {exc}", file=sys.stderr)
        return 1
    if args.out:
        args.out.write_text(json.dumps(report, indent=2) + "\n")
    print(f"the import was killed by {report['killed']['killed_by']} and the "
          f"resume finished with status {report['resume']['exit_status']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
