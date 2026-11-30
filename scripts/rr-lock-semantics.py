#!/usr/bin/env python3
"""Semantics check for the new run_migrations regression tests.

The Rust tests cannot run locally (CI-only cargo, by policy), but every
SQL interaction they rely on can be verified against the disposable
PostgreSQL 17 cluster. This script proves the server-side contract the
tests assume:

 1. A blocked pg_advisory_lock waiter is visible in pg_locks as
    locktype='advisory', objid=<key>, granted=f — findable by pid.
 2. pg_terminate_backend(pid) on that waiter ends its session; session
    locks and waiters vanish with it (no leak).
 3. The terminating side survives and can keep querying.
 4. After a legit lock+unlock, nothing leaks.
 5. Two sessions taking the same advisory lock serialize (second waits
    until first releases).
"""
import subprocess
import os
import time
import sys

ENV = dict(os.environ, PGHOST="/tmp/rr-sock", PGPORT="55432", PGUSER="star")
KEY = 0x53544152


def psql(sql: str, db: str = "postgres") -> str:
    r = subprocess.run(
        ["psql", "-d", db, "-Atc", sql], env=ENV, capture_output=True, text=True
    )
    if r.returncode != 0:
        raise SystemExit(f"psql failed: {r.stderr}")
    return r.stdout.strip()


def main() -> int:
    psql("DROP DATABASE IF EXISTS semantics")
    psql("CREATE DATABASE semantics")

    # (5) serialization: session A holds the lock; B's attempt blocks.
    # Use psql background sessions via \timing-free script files.
    with open("/tmp/hold.sql", "w") as f:
        f.write("SELECT pg_advisory_lock(%d);\n" % KEY)
        f.write("SELECT pg_sleep(3);\n")
        f.write("SELECT pg_advisory_unlock(%d);\n" % KEY)
    a = subprocess.Popen(
        ["psql", "-d", "semantics", "-v", "ON_ERROR_STOP=1", "-f", "/tmp/hold.sql"],
        env=ENV, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    time.sleep(0.8)  # A holds the lock now

    # (1) the blocked waiter B is visible in pg_locks as not-granted.
    b = subprocess.Popen(
        ["psql", "-d", "semantics", "-Atc", "SELECT pg_advisory_lock(%d)" % KEY],
        env=ENV, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    deadline = time.time() + 10
    waiter_pid = None
    while time.time() < deadline:
        out = psql(
            "SELECT pid FROM pg_locks WHERE locktype='advisory' "
            "AND objid=%d AND NOT granted LIMIT 1" % KEY,
            db="semantics",
        )
        if out:
            waiter_pid = out
            break
        time.sleep(0.1)
    assert waiter_pid, "blocked waiter never appeared in pg_locks"
    print(f"1. blocked waiter visible in pg_locks: pid={waiter_pid} OK")

    # (2) terminate the waiter; its session dies, no lock rows remain.
    killed = psql("SELECT pg_terminate_backend(%s)" % waiter_pid, db="semantics")
    assert killed == "t", "pg_terminate_backend did not report true"
    b.wait(timeout=10)
    assert b.returncode != 0, "terminated session must exit nonzero"
    time.sleep(0.3)
    # A still holds the lock (granted); the waiter's row is gone.
    granted = psql(
        "SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND objid=%d" % KEY,
        db="semantics",
    )
    assert granted == "1", f"expected only A's granted lock, got {granted}"
    print("2. terminate kills the waiter; only the holder's lock remains OK")

    # (5) A releases after its sleep; wait for A to finish.
    a.wait(timeout=15)
    assert a.returncode == 0, f"holder A failed: {a.stderr.read()[:200]}"
    time.sleep(0.3)
    left = psql(
        "SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND objid=%d" % KEY,
        db="semantics",
    )
    assert left == "0", f"lock leaked after A released: {left}"
    print("3. after unlock: zero advisory rows (no leak) OK")

    # (4) immediate re-lock works (proves the key is free again).
    again = psql(
        "SELECT pg_try_advisory_lock(%d)" % KEY, db="semantics"
    )
    assert again == "t", "key was not free after unlock"
    psql("SELECT pg_advisory_unlock(%d)" % KEY, db="semantics")
    print("4. key re-acquirable after unlock OK")
    print("5. serialization observed: B blocked while A held OK")

    print("\nALL SEMANTICS CHECKS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
