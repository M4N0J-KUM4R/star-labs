#!/usr/bin/env python3
"""The write freeze, the snapshot, the delta, and the replay.

The cutover question is not "can the rows be written" but "what happens to
the writes that land while the import runs". A snapshot taken at time T does
not hold the writes that happened after T: applying it over a live target
throws them away. That is the failure this module makes visible.

Two procedures keep them:

  * the WRITE FREEZE -- the source stops accepting writes, the delta
    between the snapshot and the freeze is captured, the snapshot is
    applied, the delta is replayed, and the source is opened again. The
    freeze is what makes the delta complete: no write can slip in between
    the capture and the replay.
  * the DELTA REPLAY -- the same steps without the freeze. The delta is
    captured and replayed, but the window between the capture and the
    replay is open, which is exactly why the freeze exists.

The delta is the difference between the snapshot and the live table: the
rows the snapshot does not have (the writes that added something), the
rows both have but hold differently (the writes that changed something)
and the rows the snapshot has and the live table does not (the writes
that took something away). A removal is a write: the restore throws it
away exactly as it throws away an insert, so the replay applies it again
by deleting the row. A replay that leaves the removals out lets a revoked
grant come back.

The freeze here is a marker in the disposable database, not an enforced
write barrier: nothing stops a write from arriving in the middle of the
procedure. It proves the ORDER of the steps and what each step preserves.
An enforced barrier is a property of the Rails write path, which is outside
this slice.

What this module does not prove: it does not capture a real change log and
it does not restore a real snapshot. The rows are synthetic and the
"later write" is a row this rehearsal inserts on purpose.
"""

from __future__ import annotations

import pathlib
import sys
from typing import Any

if str(pathlib.Path(__file__).resolve().parent) not in sys.path:
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import families  # noqa: E402
import writers  # noqa: E402


class RecoveryFailure(RuntimeError):
    """The freeze, the capture or the replay did not do what it must."""


# ---------------------------------------------------------------------------
# the delta
# ---------------------------------------------------------------------------

def delta(table: str, snapshot_rows: dict[Any, dict[str, Any]],
          live_rows: dict[Any, dict[str, Any]]) -> dict[str, list]:
    """The writes that happened after the snapshot was taken.

    `added` are the rows the live table holds and the snapshot does not.
    `changed` are the rows both hold with different facts -- a changed
    grade is a write, and it is a write that has to be replayed. `removed`
    are the rows the snapshot holds and the live table does not.

    A removal is a write too: the row was deleted after the snapshot was
    taken, so the restore throws that deletion away exactly as it throws
    away an insert, and the replay has to apply it again. Leaving the
    removals out of the delta is what let a revoked grant come back.
    """
    added = [live_rows[key] for key in sorted(set(live_rows) - set(snapshot_rows))]
    changed = []
    for key in sorted(set(live_rows) & set(snapshot_rows)):
        left = families.canonical_facts(table, snapshot_rows[key])
        right = families.canonical_facts(table, live_rows[key])
        if left != right:
            changed.append(live_rows[key])
    removed = [snapshot_rows[key]
               for key in sorted(set(snapshot_rows) - set(live_rows))]
    return {"added": added, "changed": changed, "removed": removed}


def delta_size(change: dict[str, list]) -> int:
    """How many writes the delta holds."""
    return (len(change["added"]) + len(change["changed"])
            + len(change["removed"]))


# ---------------------------------------------------------------------------
# the freeze
# ---------------------------------------------------------------------------

def is_frozen(conn) -> bool:
    """Are the writes frozen?"""
    with conn.cursor() as cur:
        cur.execute(f"SELECT writes_frozen FROM {writers.CONTROL_TABLE} "
                    f"WHERE id = 1")
        row = cur.fetchone()
    return bool(row[0]) if row else False


def freeze_writes(conn) -> None:
    """Freeze the writes.

    The freeze is refused when it is already frozen: a second freeze would
    hide the fact that the delta was captured twice.
    """
    if is_frozen(conn):
        raise RecoveryFailure("the writes are already frozen")
    with conn.cursor() as cur:
        cur.execute(f"UPDATE {writers.CONTROL_TABLE} SET writes_frozen = TRUE, "
                    f"updated_at = now() WHERE id = 1")


def unfreeze_writes(conn) -> None:
    """Open the writes again."""
    with conn.cursor() as cur:
        cur.execute(f"UPDATE {writers.CONTROL_TABLE} SET writes_frozen = FALSE, "
                    f"updated_at = now() WHERE id = 1")


def record_delta_size(conn, size: int) -> None:
    """Record how many writes the captured delta holds."""
    with conn.cursor() as cur:
        cur.execute(f"UPDATE {writers.CONTROL_TABLE} SET delta_rows = %s, "
                    f"updated_at = now() WHERE id = 1", (size,))


def captured_delta_size(conn) -> int:
    """How many writes the captured delta held."""
    with conn.cursor() as cur:
        cur.execute(f"SELECT delta_rows FROM {writers.CONTROL_TABLE} WHERE id = 1")
        row = cur.fetchone()
    return row[0] if row else 0


# ---------------------------------------------------------------------------
# the snapshot and the restore
# ---------------------------------------------------------------------------

def live_rows(conn, table: str) -> dict[Any, dict[str, Any]]:
    """The live rows of one table, by id."""
    return {row["id"]: row for row in writers.rows_of_table(conn, table)}


def restore_snapshot(conn, table: str,
                     snapshot_rows: dict[Any, dict[str, Any]]) -> int:
    """Put the table back to the snapshot.

    The table is emptied and the snapshot's rows are written back, in one
    transaction. This is the destructive half of the rehearsal: it is what
    discards the writes that came after the snapshot, and it is why the
    delta has to be captured and replayed around it.
    """
    written = 0
    with conn.transaction():
        with conn.cursor() as cur:
            cur.execute(f"DELETE FROM {table}")
            for key in sorted(snapshot_rows):
                row = {"target_id": key, **snapshot_rows[key]}
                cur.execute(writers.UPSERTS[table], writers.VALUES[table](row))
                written += 1
    return written


def replay_delta(conn, table: str, change: dict[str, list]) -> int:
    """Write the delta back over the restored snapshot.

    The rows are written with the same upsert the import uses, so a replay
    that is applied twice lands on the same rows instead of adding a second
    copy of a write.

    The revocations are applied too: the rows the delta removed are deleted.
    A replay that only adds and changes leaves the revoked rows in the
    table, and the grant the revocation took away comes back.
    """
    written = 0
    rows = list(change["added"]) + list(change["changed"])
    removed = list(change.get("removed") or [])
    with conn.transaction():
        with conn.cursor() as cur:
            for row in rows:
                values = {"target_id": row["id"], **row}
                cur.execute(writers.UPSERTS[table], writers.VALUES[table](values))
                written += 1
            for row in removed:
                cur.execute(f"DELETE FROM {table} WHERE id = %s", (row["id"],))
                written += 1
    return written


# ---------------------------------------------------------------------------
# the procedure
# ---------------------------------------------------------------------------

def freeze_capture_restore_replay(conn, table: str,
                                  snapshot_rows: dict[Any, dict[str, Any]]) -> dict[str, Any]:
    """The whole procedure, in the order it has to run.

    Freeze, capture the delta, restore the snapshot, replay the delta,
    unfreeze. The result says how many writes the delta held and how many
    rows the replay wrote, so the caller can check that the writes after
    the snapshot survived.
    """
    freeze_writes(conn)
    try:
        change = delta(table, snapshot_rows, live_rows(conn, table))
        record_delta_size(conn, delta_size(change))
        restore_snapshot(conn, table, snapshot_rows)
        replayed = replay_delta(conn, table, change)
    finally:
        unfreeze_writes(conn)
    return {"delta": change, "delta_size": delta_size(change),
            "replayed": replayed}
