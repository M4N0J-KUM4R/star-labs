#!/usr/bin/env python3
"""The writer switch: who writes, and what happens when that changes.

A cutover is not a moment, it is a sequence, and the sequence is where the
writes are lost. The writer that is about to be fenced off is still holding
requests; the writer that is about to take over has not started; and the
queue in between holds jobs that belong to whichever side they were created
for. A rehearsal that only swaps the writer proves nothing about the
writes that happened while the swap was in progress.

This module rehearses the switch in the order it has to happen, and it
rehearses the ROLLBACK, which is the part that is easy to get wrong:

  1. **One writer per entity.** Each entity names the system that writes
     it. Two systems writing the same entity is how two writers produce
     two copies of a write, so the entity has exactly one writer at a
     time and the switch names the new one.
  2. **Fence the old writer.** The old writer is marked as no longer the
     writer of the entity. The fence is a marker, like the write freeze:
     it proves the ORDER of the steps, it does not stop a write that
     arrives anyway.
  3. **Drain and translate the jobs.** The jobs the old writer queued for
     that entity are translated to the new writer's tag and strand, so
     the new writer runs them. A job that is drained but not translated is
     a job nobody runs, and a job that is translated but not drained is a
     job that runs twice.
  4. **Establish a watermark.** The watermark is the position the switch
     happened at: the highest row id and the newest change time of every
     table the entity carries. It is what makes the rollback possible
     WITHOUT restoring an old backup.
  5. **Roll back.** The writer goes back to the old writer. The writes
     that happened after the watermark are still there, because the
     rollback never restored an old backup: it moved the writer back and
     let the writes stand.

The last point is the one that is easy to get wrong. **A restored old
backup is not write rollback.** Restoring the backup throws away every
write that happened after the snapshot was taken, and the delta replay is
what brings them back. A procedure that restores a backup and calls it a
rollback has thrown the writes away; a procedure that restores a backup
and replays the delta has kept them. This module measures both halves:
it shows what the restore alone loses, and it shows that the writes are
still present afterwards.

What this module does NOT prove: it does not enforce the fence. The
fence and the freeze are markers in the disposable database, so a write
that arrives in the middle of the procedure is not stopped by them. An
enforced barrier is a property of the Rails write path, which is outside
this slice.
"""

from __future__ import annotations

import pathlib
import sys
from typing import Any

if str(pathlib.Path(__file__).resolve().parent) not in sys.path:
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import families  # noqa: E402
import recovery  # noqa: E402
import writers  # noqa: E402


class WriterSwitchFailure(RuntimeError):
    """The switch did not do what it must."""


# The system that writes an entity. The port is the Rust writer; Rails is
# the system the migration is moving away from.
RAILS = "rails"
RUST = "rust"

# The table the switch state is recorded in. It is the importer's own
# bookkeeping table, so the rehearsal writes nothing outside the
# disposable database.
SWITCH_TABLE = "mig16_write_ownership"

SWITCH_DDL = f"""
CREATE TABLE IF NOT EXISTS {SWITCH_TABLE} (
    entity        TEXT PRIMARY KEY,
    writer        TEXT NOT NULL,
    fenced_writer TEXT,
    watermark_id  BIGINT,
    watermark_at  TIMESTAMPTZ,
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now()
)
"""


# ---------------------------------------------------------------------------
# the writer of an entity
# ---------------------------------------------------------------------------

def create_switch_table(conn) -> None:
    """Create the table the switch state is recorded in."""
    with conn.cursor() as cur:
        cur.execute(SWITCH_DDL)


def writer_of(conn, entity: str) -> str | None:
    """The system that writes the entity, or None when it is not recorded."""
    with conn.cursor() as cur:
        cur.execute(f"SELECT writer FROM {SWITCH_TABLE} WHERE entity = %s",
                    (entity,))
        row = cur.fetchone()
    return row[0] if row else None


def _record(conn, entity: str, writer: str, fenced_writer: str | None,
            watermark_id: int | None, watermark_at: Any) -> None:
    with conn.cursor() as cur:
        cur.execute(
            f"INSERT INTO {SWITCH_TABLE} "
            "(entity, writer, fenced_writer, watermark_id, watermark_at, "
            " updated_at) "
            "VALUES (%s, %s, %s, %s, %s, now()) "
            "ON CONFLICT (entity) DO UPDATE "
            "SET writer = EXCLUDED.writer, "
            "    fenced_writer = EXCLUDED.fenced_writer, "
            "    watermark_id = EXCLUDED.watermark_id, "
            "    watermark_at = EXCLUDED.watermark_at, "
            "    updated_at = now()",
            (entity, writer, fenced_writer, watermark_id, watermark_at))


# ---------------------------------------------------------------------------
# the watermark
# ---------------------------------------------------------------------------

def watermark(conn, tables: tuple[str, ...]) -> tuple[int | None, Any]:
    """The position the switch happened at.

    The watermark is the highest row id and the newest change time of
    every table the entity carries. It is what a rollback is measured
    against: a write that happened after the watermark is a write the
    rollback has to keep.
    """
    highest: int | None = None
    newest: Any = None
    for table in tables:
        with conn.cursor() as cur:
            cur.execute(f"SELECT max(id), max(updated_at) FROM {table}")
            row = cur.fetchone()
        if row and row[0] is not None:
            highest = row[0] if highest is None else max(highest, row[0])
        if row and row[1] is not None:
            newest = row[1] if newest is None else max(newest, row[1])
    return highest, newest


def rows_after_watermark(conn, table: str, highest_id: int | None) -> list[dict]:
    """The rows that were written after the watermark.

    These are the writes a rollback has to keep: they happened after the
    switch, and a procedure that restores an old backup throws them away.
    """
    with conn.cursor() as cur:
        if highest_id is None:
            cur.execute(f"SELECT id FROM {table} ORDER BY id")
        else:
            cur.execute(f"SELECT id FROM {table} WHERE id > %s ORDER BY id",
                        (highest_id,))
        return [{"id": row[0]} for row in cur.fetchall()]


# ---------------------------------------------------------------------------
# the switch
# ---------------------------------------------------------------------------

def switch_writer(conn, entity: str, old_writer: str, new_writer: str,
                  tables: tuple[str, ...]) -> dict[str, Any]:
    """Switch the writer of an entity, in the order the switch has to happen.

    Fence the old writer, drain and translate the jobs, and establish the
    watermark. The new writer is recorded last: until the old writer is
    fenced and the jobs are translated, the entity has no writer that can
    be trusted to pick up the work.
    """
    if old_writer == new_writer:
        raise WriterSwitchFailure(
            f"the writer of {entity} is already {old_writer}: there is no "
            f"switch to make")
    create_switch_table(conn)
    current = writer_of(conn, entity)
    if current is not None and current != old_writer:
        raise WriterSwitchFailure(
            f"the writer of {entity} is {current}, not the {old_writer} the "
            f"switch was asked to fence off")

    # 1. the fence: the old writer is no longer the writer of the entity
    _record(conn, entity, old_writer, old_writer, None, None)

    # 2. the jobs: they are drained and translated to the new writer
    drained = translate_jobs(conn, entity, old_writer, new_writer)

    # 3. the watermark: the position the switch happened at
    highest, newest = watermark(conn, tables)
    _record(conn, entity, new_writer, old_writer, highest, newest)

    return {"entity": entity, "fenced_writer": old_writer,
            "writer": new_writer, "jobs_translated": drained,
            "watermark_id": highest, "watermark_at": newest}


def translate_jobs(conn, entity: str, old_writer: str,
                   new_writer: str) -> int:
    """Drain the queued jobs of an entity and translate them.

    A job that was queued by the old writer names the old writer's tag and
    strand. The new worker only runs the jobs that name ITS tag, so a job
    that is drained but not translated is a job nobody runs.

    The strand is translated too: Canvas strands the jobs of a context so
    they run one at a time (`canvas-src/app/models/content_export.rb:172`,
    the `strand:` option). A job that keeps the old strand competes with
    the old writer's jobs for the same slot.

    Only the QUEUED jobs are translated. A running job is already being
    worked on, and a finished job is history.
    """
    with conn.cursor() as cur:
        cur.execute(
            "UPDATE jobs SET tag = %s, strand = %s, updated_at = now() "
            "WHERE workflow_state = 'queued' AND tag = %s",
            (new_writer, f"{new_writer}:{entity}", old_writer))
        return cur.rowcount


def rollback_writer(conn, entity: str, new_writer: str,
                    old_writer: str) -> dict[str, Any]:
    """Move the writer back, and keep the writes that happened meanwhile.

    The rollback does NOT restore an old backup. It moves the writer back
    and lets the writes stand, so the writes that arrived after the
    watermark are still there.
    """
    create_switch_table(conn)
    current = writer_of(conn, entity)
    if current != new_writer:
        raise WriterSwitchFailure(
            f"the writer of {entity} is {current}, not the {new_writer} the "
            f"rollback was asked to move back")
    with conn.cursor() as cur:
        cur.execute(f"SELECT watermark_id, watermark_at FROM {SWITCH_TABLE} "
                    f"WHERE entity = %s", (entity,))
        row = cur.fetchone()
    if row is None:
        raise WriterSwitchFailure(
            f"the writer of {entity} has no watermark, so there is no "
            f"position to roll back to")
    _record(conn, entity, old_writer, new_writer, row[0], row[1])
    return {"entity": entity, "writer": old_writer,
            "fenced_writer": new_writer, "watermark_id": row[0],
            "watermark_at": row[1]}


# ---------------------------------------------------------------------------
# the rehearsal
# ---------------------------------------------------------------------------

def rehearse_switch(conn, entity: str, tables: tuple[str, ...],
                    old_writer: str = RAILS, new_writer: str = RUST,
                    write_after: Any = None) -> list[str]:
    """Rehearse the switch and the rollback, and prove what each step keeps.

    The write that happens DURING the switch is the interesting one: it is
    the write that a cutover loses. It is made after the watermark, so the
    rollback has to keep it, and the proof is that it is still there.

    `write_after` is called with the connection after the switch, to make
    that write. It returns a description of the write, or None when the
    caller has none to make.
    """
    lines: list[str] = []
    create_switch_table(conn)

    # the state before the switch
    before_rows = {table: recovery.live_rows(conn, table) for table in tables}
    before_digest = {table: _digest(table, before_rows[table]) for table in tables}

    # 1. switch: fence, drain and translate, watermark
    outcome = switch_writer(conn, entity, old_writer, new_writer, tables)
    lines.append(
        f"switch: {entity} was written by {old_writer}, is written by "
        f"{new_writer}; {outcome['jobs_translated']} queued job(s) "
        f"translated, the watermark is id {outcome['watermark_id']}")

    # 2. the write that happens DURING the switch
    written = write_after(conn) if write_after is not None else None
    if written is None:
        raise WriterSwitchFailure(
            "the rehearsal needs a write that happens after the watermark: "
            "that write is the one the switch has to keep")
    lines.append(
        f"during the switch: the {written.get('table')} row "
        f"{written.get('id')} was written")

    # 3. the rollback: the writer moves back, and the write stays
    rollback_writer(conn, entity, new_writer, old_writer)
    after_rows = {table: recovery.live_rows(conn, table) for table in tables}
    after_digest = {table: _digest(table, after_rows[table]) for table in tables}
    for table in tables:
        if after_digest[table] == before_digest[table]:
            raise WriterSwitchFailure(
                f"the table {table} holds the same rows after the rollback as "
                f"before the switch: the write that happened during the "
                f"switch was lost")

    # the write is still there, and it is still the write that was made
    kept = _kept_write(after_rows, written)
    if not kept:
        raise WriterSwitchFailure(
            "the write that happened during the switch is not in the table "
            "after the rollback")
    lines.append(
        f"rollback: the writer of {entity} is {old_writer} again, and the "
        f"write that happened during the switch is still there")

    # 4. the control: what a restored old backup would have cost
    restored = _restore_cost(conn, tables, before_rows)
    lines.append(
        f"control: restoring the old backup alone would have lost "
        f"{restored} write(s) -- a restored old backup is not write rollback")
    return lines


def _digest(table: str, rows: dict[Any, dict[str, Any]]) -> str:
    """A digest over a table's rows, by their canonical facts."""
    import hashlib

    parts = sorted(
        f"{key}={families.canonical_facts(table, row)}"
        for key, row in rows.items())
    return hashlib.sha256("\n".join(parts).encode("utf-8")).hexdigest()


def _kept_write(after_rows: dict[str, dict[Any, dict[str, Any]]],
                written: dict[str, Any]) -> bool:
    """Is the write that happened during the switch still in the table?"""
    table = written.get("table")
    row_id = written.get("id")
    if table is None or row_id is None:
        return False
    row = after_rows.get(table, {}).get(row_id)
    if row is None:
        return False
    facts = written.get("facts")
    if facts is None:
        return True
    return families.canonical_facts(table, row) == facts


def _restore_cost(conn, tables: tuple[str, ...],
                  before_rows: dict[str, dict[Any, dict[str, Any]]]) -> int:
    """How many writes a restore of the old backup would throw away.

    This is the CONTROL of the rehearsal: the same writes, counted
    against the restore, so the number the rollback keeps is a
    measurement and not a claim. The restore is rolled back, so the
    rehearsal ends with the writes in place.
    """
    lost = 0
    for table in tables:
        current = recovery.live_rows(conn, table)
        snapshot = before_rows[table]
        change = recovery.delta(table, snapshot, current)
        lost += len(change["added"]) + len(change["changed"])
        try:
            with conn.transaction():
                recovery.restore_snapshot(conn, table, snapshot)
                raise _Rollback()
        except _Rollback:
            pass
    return lost


class _Rollback(Exception):
    """Raised to roll a control transaction back."""
