#!/usr/bin/env python3
"""Apply a Canvas extraction to the port's database, incrementally.

`import_two_tenants.py` is a rehearsal: it imports a whole dataset into a
database it creates and drops again, in one process. This tool is the other
half of the data path: it applies an extraction to a database that outlives
the process, and it may be run again with a newer extraction. The second run
applies the difference and nothing else.

Three properties are the point of the tool.

  * A family is written in one transaction, together with its progress
    marker and its application record. A process that is killed leaves the
    database either before the family or after it, never in the middle: the
    rows of the interrupted family are rolled back with its marker.

  * A family that is already applied for the same source is skipped. A
    restart finishes the work that was not done instead of doing it twice,
    and the application record says how many times each version of each
    family was applied.

  * A row the source no longer holds is deleted. An enrollment Canvas
    revoked (the row is gone) does not stay in the port as an active
    grant, and an enrollment Canvas deactivated (the row is still there,
    with another workflow state) is updated to that state rather than kept
    as it was.

The tool is CI-only, like the rehearsal it borrows its guards from: it
refuses any database that is not the fixed replay database, and it refuses
to run at all unless the database is acknowledged disposable.

Usage:
    DATABASE_URL=postgres://canvas:canvas@localhost:5432/canvas_replay \\
    MIG16_IMPORT_DISPOSABLE=1 python3 incremental_import.py \\
        --state-dir /tmp/recovery/port \\
        --source /tmp/recovery/extract/source.json \\
        --families /tmp/recovery/extract/families.json \\
        --attachment-source /tmp/recovery/extract/objects \\
        --imported-objects /tmp/recovery/imported-objects \\
        --id-base tenant-a=0
"""

from __future__ import annotations

import argparse
import datetime
import decimal
import hashlib
import json
import os
import pathlib
import re
import shutil
import sys
import time
import uuid
from typing import Any

TOOL_DIR = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(TOOL_DIR))

import families  # noqa: E402
import import_two_tenants as rehearsal  # noqa: E402
import object_bytes  # noqa: E402
import writers  # noqa: E402

try:
    import psycopg
    from psycopg import sql
except ImportError:  # pragma: no cover - the runner installs psycopg
    psycopg = None
    sql = None


# The disposable database this tool owns. Only a name of this shape may be
# written to, and only a name of this shape may be dropped.
DB_PREFIX = "mig16_recovery_"
DB_NAME_PATTERN = re.compile(rf"{re.escape(DB_PREFIX)}\d+_\d+")

# The bookkeeping this tool keeps in the disposable database. The progress
# table says which version of which family is applied; the application table
# is the ledger of every application that was made; the meta table holds the
# schema marker and the ids the schema seeded.
PROGRESS_TABLE = "mig16_recovery_progress"
APPLICATION_TABLE = "mig16_recovery_applications"
META_TABLE = "mig16_recovery_meta"

BOOKKEEPING_DDL = f"""
CREATE TABLE IF NOT EXISTS {PROGRESS_TABLE} (
    family       TEXT NOT NULL,
    fingerprint  TEXT NOT NULL,
    rows_written INTEGER NOT NULL DEFAULT 0,
    added        INTEGER NOT NULL DEFAULT 0,
    changed      INTEGER NOT NULL DEFAULT 0,
    removed      INTEGER NOT NULL DEFAULT 0,
    status       TEXT NOT NULL,
    started_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at  TIMESTAMPTZ,
    PRIMARY KEY (family, fingerprint)
);
CREATE TABLE IF NOT EXISTS {APPLICATION_TABLE} (
    id           BIGSERIAL PRIMARY KEY,
    run_id       TEXT NOT NULL,
    family       TEXT NOT NULL,
    fingerprint  TEXT NOT NULL,
    rows_written INTEGER NOT NULL DEFAULT 0,
    added        INTEGER NOT NULL DEFAULT 0,
    changed      INTEGER NOT NULL DEFAULT 0,
    removed      INTEGER NOT NULL DEFAULT 0,
    started_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at  TIMESTAMPTZ
);
CREATE TABLE IF NOT EXISTS {META_TABLE} (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"""

# The columns of each table's upsert, read out of the statement itself, so
# the two cannot drift apart. The comparison between the row the source
# wants and the row the database holds is made over exactly these columns:
# a column the reconciler does not call a fact (an attachment's content
# type, say) is still a column the import has to keep up to date.
_COLUMN_PATTERN = re.compile(r"INSERT INTO \w+ \(([^)]*)\)", re.S)

# The columns whose value is a JSON document rather than a scalar.
_JSON_COLUMNS = ("unique_ids",)


class ImportFailure(RuntimeError):
    """The import did not finish."""


# ---------------------------------------------------------------------------
# the disposable database
# ---------------------------------------------------------------------------

def create_database(url: str, name: str) -> None:
    """Create the disposable database. The caller owns it once this returns."""
    with psycopg.connect(rehearsal.maintenance_url(url), autocommit=True) as conn:
        conn.execute(sql.SQL("CREATE DATABASE {}").format(sql.Identifier(name)))


def database_exists(url: str, name: str) -> bool:
    """Whether the named database is on the server."""
    with psycopg.connect(rehearsal.maintenance_url(url), autocommit=True) as conn:
        row = conn.execute("SELECT 1 FROM pg_database WHERE datname = %s",
                           (name,)).fetchone()
    return row is not None


class Port:
    """The disposable database a state directory owns.

    The name is generated once, by the run that creates the database, and
    written down: the next run -- the resume -- has to find the same
    database, and a name that is recomputed per process would name a
    different one every time.
    """

    def __init__(self, state_dir: pathlib.Path) -> None:
        self.dir = pathlib.Path(state_dir)
        self.dir.mkdir(parents=True, exist_ok=True)
        self.name_file = self.dir / "port-database"
        self.owned_file = self.dir / "port-database-owned"

    def open(self, url: str) -> tuple[str, bool]:
        """The database to work in, and whether this run created it."""
        if self.name_file.exists():
            name = self.name_file.read_text().strip()
            if not DB_NAME_PATTERN.fullmatch(name):
                raise ImportFailure(
                    f"refusing to use {name!r}: it is not a database this "
                    f"tool generated")
            owned = (self.owned_file.exists()
                     and self.owned_file.read_text().strip() == "1")
            if not owned:
                raise ImportFailure(
                    f"refusing to use {name!r}: this state directory did not "
                    f"create it")
            if not database_exists(url, name):
                raise ImportFailure(
                    f"the database {name!r} this state directory owns is gone")
            return name, False
        name = f"{DB_PREFIX}{os.getpid()}_{int(time.time() * 1000)}"
        create_database(url, name)
        self.name_file.write_text(name + "\n")
        self.owned_file.write_text("1\n")
        return name, True

    def drop(self, url: str) -> bool:
        """Drop the database -- but only one this state directory created."""
        if not self.name_file.exists():
            return False
        name = self.name_file.read_text().strip()
        if not DB_NAME_PATTERN.fullmatch(name):
            raise ImportFailure(
                f"refusing to drop {name!r}: it is not a database this tool "
                f"generated")
        if not (self.owned_file.exists()
                and self.owned_file.read_text().strip() == "1"):
            return False
        with psycopg.connect(rehearsal.maintenance_url(url),
                             autocommit=True) as conn:
            conn.execute(sql.SQL("DROP DATABASE IF EXISTS {} WITH (FORCE)")
                         .format(sql.Identifier(name)))
        return True


# ---------------------------------------------------------------------------
# the row images
# ---------------------------------------------------------------------------

def upsert_columns(table: str) -> tuple[str, ...]:
    """The columns a table's upsert writes, in its own order."""
    match = _COLUMN_PATTERN.search(writers.UPSERTS[table])
    if match is None:
        raise ImportFailure(f"the upsert of {table} names no columns")
    return tuple(part.strip() for part in match.group(1).split(","))


def _normalise(column: str, value: Any) -> Any:
    """One value, in the form both sides of the comparison agree on.

    The database returns a datetime where the source writes a text, a
    decimal where the source writes a float and a document where the source
    writes JSON. The instants are reduced with the importer's own rule, so
    a `timestamp` and a `timestamptz` holding the same moment compare
    equal.
    """
    if value is None:
        return None
    if column in _JSON_COLUMNS:
        if isinstance(value, (dict, list)):
            return json.dumps(value, sort_keys=True)
        if isinstance(value, str):
            try:
                return json.dumps(json.loads(value), sort_keys=True)
            except ValueError:
                return value
        return value
    if isinstance(value, datetime.datetime):
        return families.canon_instant(value)
    if isinstance(value, decimal.Decimal):
        return float(value)
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)):
        return value
    return str(value)


def row_image(table: str, row: dict[str, Any],
              columns: tuple[str, ...]) -> tuple:
    """One row, as the tuple the comparison is made over.

    The facts use the reconciler's own canonical form, so a null grade and
    an explicit zero stay different and two spellings of the same instant
    compare equal. The columns that are not facts are normalised only as
    far as the database's own types require.
    """
    facts = dict(zip(families.TABLE_FACTS[table],
                     families.canonical_facts(table, row)))
    image = []
    for column in columns:
        if column == "id":
            image.append(row.get("target_id", row.get("id")))
        elif column in facts:
            image.append(facts[column])
        else:
            image.append(_normalise(column, row.get(column)))
    return tuple(image)


def port_image(table: str, row: dict[str, Any],
               columns: tuple[str, ...]) -> tuple:
    """One row the database holds, as the tuple the comparison is made over."""
    facts = dict(zip(families.TABLE_FACTS[table],
                     families.canonical_facts(table, row)))
    image = []
    for column in columns:
        if column == "id":
            image.append(row.get("id"))
        elif column in facts:
            image.append(facts[column])
        else:
            image.append(_normalise(column, row.get(column)))
    return tuple(image)


def port_rows(conn, table: str) -> dict[int, dict[str, Any]]:
    """Every row of one table, as a dict, by id."""
    columns = upsert_columns(table)
    statement = (f"SELECT {', '.join(columns)} FROM {table} ORDER BY id")
    with conn.cursor() as cur:
        cur.execute(statement)
        rows = cur.fetchall()
    return {row[0]: dict(zip(columns, row)) for row in rows}


# ---------------------------------------------------------------------------
# the fingerprint of a family
# ---------------------------------------------------------------------------

def family_fingerprint(family: str, wanted: dict[str, dict[int, Any]]) -> str:
    """The digest of what the source says one family should be.

    The fingerprint is what makes a restart a restart: a family that is
    already applied for this fingerprint is skipped, and a family whose
    source changed is applied again -- against the rows that are already
    there, so only the difference is written.
    """
    digest = hashlib.sha256()
    digest.update(family.encode())
    for table in sorted(wanted):
        columns = upsert_columns(table)
        for row_id in sorted(wanted[table]):
            digest.update(table.encode())
            digest.update(repr((row_id, row_image(table, wanted[table][row_id],
                                                  columns))).encode())
    return digest.hexdigest()


# ---------------------------------------------------------------------------
# the schema and the seeded rows
# ---------------------------------------------------------------------------

def meta_get(conn, key: str) -> str | None:
    """One value of the meta table, or None."""
    with conn.cursor() as cur:
        cur.execute(f"SELECT value FROM {META_TABLE} WHERE key = %s", (key,))
        row = cur.fetchone()
    return row[0] if row else None


def meta_set(conn, key: str, value: str) -> None:
    """Write one value of the meta table."""
    with conn.cursor() as cur:
        cur.execute(f"INSERT INTO {META_TABLE} (key, value) VALUES (%s, %s) "
                    f"ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
                    (key, value))


def ensure_schema(conn) -> dict[str, set]:
    """Apply the schema once, and remember the rows the schema seeded.

    The schema seeds rows of its own: the built-in roles and the root
    account. They are not the import's rows, so the difference the import
    computes must not treat them as rows the source lost.
    """
    with conn.cursor() as cur:
        cur.execute(BOOKKEEPING_DDL)
    conn.commit()
    seeded_raw = meta_get(conn, "seeded_ids")
    if seeded_raw is not None:
        return {table: set(ids)
                for table, ids in json.loads(seeded_raw).items()}
    rehearsal.apply_migrations(conn)
    conn.commit()
    seeded = writers.snapshot(conn)
    seeded_ids = {table: {row[0] for row in rows}
                  for table, rows in seeded.items()}
    meta_set(conn, "seeded_ids", json.dumps(
        {table: sorted(ids) for table, ids in seeded_ids.items()}))
    meta_set(conn, "schema_applied", "1")
    conn.commit()
    return seeded_ids


def ignored_ids(seeded_ids: dict[str, set],
                written_ids: dict[str, set]) -> dict[str, set]:
    """The seeded rows the difference must leave alone.

    A seeded row the import landed on is the import's row now: it is
    compared, not ignored. A seeded row the import did not touch stays the
    schema's own, so it is neither deleted nor reported as missing.
    """
    ignored: dict[str, set] = {}
    for table, ids in seeded_ids.items():
        ignored[table] = set(ids) - set(written_ids.get(table, set()))
    return ignored


# ---------------------------------------------------------------------------
# applying a family
# ---------------------------------------------------------------------------

def already_applied(conn, family: str, fingerprint: str) -> bool:
    """Whether this version of this family is applied already."""
    with conn.cursor() as cur:
        cur.execute(f"SELECT status FROM {PROGRESS_TABLE} "
                    f"WHERE family = %s AND fingerprint = %s",
                    (family, fingerprint))
        row = cur.fetchone()
    return row is not None and row[0] == "done"


def quarantined_targets(source: dict[str, Any], bases: dict[str, int],
                        quarantine: list[dict[str, Any]]) -> dict[str, set]:
    """The port ids of the rows the source refused to place.

    A row the source could not place is not a row the source lost: the
    source still holds it, with a reason attached. Such a row is left alone
    in the port -- deleting it would lose a row the source still has -- and
    the difference between the port and the source is reported rather than
    hidden.
    """
    targets: dict[str, set] = {}
    for entry in quarantine:
        family = entry.get("family")
        source_id = entry.get("source_id")
        table = families.SOURCE_TABLE.get(family)
        if table is None:
            continue
        rows = source.get("tables", {}).get(table, {}).get("rows", [])
        for row in rows:
            if str(row.get("id")) != str(source_id):
                continue
            if family in families.GLOBAL_FAMILIES:
                target = row["id"]
            else:
                tenant = row.get("tenant")
                if tenant is None:
                    continue
                target = families.map_id(bases, tenant, row["id"])
            targets.setdefault(family, set()).add(target)
    return targets


def apply_family(conn, family: str, family_rows: list[dict[str, Any]],
                 ignored: dict[str, set], run_id: str,
                 keep: set | None = None) -> dict[str, Any]:
    """Write one family, in one transaction, and record that it was applied.

    The rows the source wants are written; the rows the source no longer
    holds are deleted. Everything happens in one transaction, so a process
    that is killed in the middle of the family leaves neither the rows, nor
    the progress marker, nor the application record behind.
    """
    wanted: dict[str, dict[int, Any]] = {}
    for table in families.FAMILY_TABLES[family]:
        wanted[table] = {
            row["target_id"]: row
            for row in writers.rows_for_table(family, table, family_rows)
        }
    fingerprint = family_fingerprint(family, wanted)

    added = changed = removed = 0
    with conn.transaction():
        with conn.cursor() as cur:
            # The rows that are wanted: written first, so a child never
            # points at a parent that is not there yet.
            for table in families.FAMILY_TABLES[family]:
                columns = upsert_columns(table)
                have = port_rows(conn, table)
                statement = writers.UPSERTS[table]
                for row_id in sorted(wanted[table]):
                    row = wanted[table][row_id]
                    image = row_image(table, row, columns)
                    current = have.get(row_id)
                    if current is None:
                        added += 1
                    elif port_image(table, current, columns) != image:
                        changed += 1
                    else:
                        continue
                    cur.execute(statement, writers.VALUES[table](row))
            # The rows that are not wanted any more: deleted last, and in
            # the reverse order of the tables, so a child is gone before
            # the parent it points at. A row the source refused to place is
            # kept: the source still holds it.
            keep = keep or set()
            for table in reversed(families.FAMILY_TABLES[family]):
                columns = upsert_columns(table)
                have = port_rows(conn, table)
                skip = set(ignored.get(table, set())) | keep
                for row_id in sorted(have):
                    if row_id in wanted[table] or row_id in skip:
                        continue
                    cur.execute(f"DELETE FROM {table} WHERE id = %s", (row_id,))
                    removed += 1
            cur.execute(
                f"INSERT INTO {PROGRESS_TABLE} (family, fingerprint, "
                f"rows_written, added, changed, removed, status, finished_at) "
                f"VALUES (%s, %s, %s, %s, %s, %s, 'done', now()) "
                f"ON CONFLICT (family, fingerprint) DO UPDATE "
                f"SET rows_written = GREATEST({PROGRESS_TABLE}.rows_written, "
                f"EXCLUDED.rows_written), "
                f"added = GREATEST({PROGRESS_TABLE}.added, EXCLUDED.added), "
                f"changed = GREATEST({PROGRESS_TABLE}.changed, EXCLUDED.changed), "
                f"removed = GREATEST({PROGRESS_TABLE}.removed, EXCLUDED.removed), "
                f"status = 'done', finished_at = now()",
                (family, fingerprint, added + changed + removed, added, changed,
                 removed))
            if added + changed + removed:
                # The ledger holds the applications that WROTE something. A
                # replay that found no difference wrote nothing, and it is
                # not an application: recording it would make a second
                # replay look like a duplicated write.
                cur.execute(
                    f"INSERT INTO {APPLICATION_TABLE} (run_id, family, "
                    f"fingerprint, rows_written, added, changed, removed, "
                    f"finished_at) VALUES (%s, %s, %s, %s, %s, %s, %s, now())",
                    (run_id, family, fingerprint, added + changed + removed, added,
                     changed, removed))
    return {"family": family, "fingerprint": fingerprint, "skipped": False,
            "added": added, "changed": changed, "removed": removed,
            "rows_written": added + changed + removed}


def apply_families(conn, built: dict[str, Any], ignored: dict[str, set],
                   run_id: str, force: bool,
                   keep: dict[str, set] | None = None) -> list[dict[str, Any]]:
    """Apply every family, in the order the foreign keys demand."""
    keep = keep or {}
    results = []
    for family in families.FAMILY_ORDER:
        rows = built["families"][family]
        if family == "enrollments":
            problems = writers.resolve_role_ids(conn, rows)
            if problems:
                raise ImportFailure("; ".join(problems))
        wanted = {
            table: {row["target_id"]: row
                    for row in writers.rows_for_table(family, table, rows)}
            for table in families.FAMILY_TABLES[family]
        }
        fingerprint = family_fingerprint(family, wanted)
        if not force and already_applied(conn, family, fingerprint):
            results.append({"family": family, "fingerprint": fingerprint,
                            "skipped": True, "added": 0, "changed": 0,
                            "removed": 0, "rows_written": 0})
            continue
        results.append(apply_family(conn, family, rows, ignored, run_id,
                                    keep.get(family)))
    return results


# ---------------------------------------------------------------------------
# the object side
# ---------------------------------------------------------------------------

def write_objects(imported_root: pathlib.Path,
                  records: list[dict[str, Any]]) -> dict[str, Any]:
    """Write the bytes of the imported attachments, and the manifest.

    A record whose bytes are already written, with the same digest, is
    left alone: a replay writes nothing, so the imported side is exactly
    the side the first run left.

    The imported side follows the rows: an object the source no longer
    names is removed, because the attachment it belonged to is gone and the
    bytes of a row that is not in the port are not the port's. Only the
    objects the previous manifest named are removed -- a file that the
    import never wrote is not the import's to delete.
    """
    imported_root = pathlib.Path(imported_root)
    imported_root.mkdir(parents=True, exist_ok=True)
    manifest_path = imported_root / "manifest.json"
    previous: set[str] = set()
    if manifest_path.is_file():
        try:
            old = json.loads(manifest_path.read_text())
        except ValueError:
            old = {}
        previous = {entry.get("path") for entry in old.get("attachments", [])
                    if entry.get("path")}
    entries = []
    digests: dict[str, str] = {}
    wanted: set[str] = set()
    written = 0
    unchanged = 0
    for record in records:
        tenant = record["object_tenant"]
        relative = f"{tenant}/{record['filename']}"
        wanted.add(relative)
        target = imported_root / relative
        digest = record["sha256"]
        if target.is_file():
            size, current = object_bytes.attachments.sha256_and_size(target)
            if current == digest:
                unchanged += 1
                digests[record["object_key"]] = digest
                entries.append({"id": record["object_key"], "tenant": tenant,
                                "context": record["object_context"],
                                "path": relative})
                continue
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(record["source_path"], target)
        size, current = object_bytes.attachments.sha256_and_size(target)
        if current != digest:
            raise ImportFailure(
                f"the bytes written for {record['object_key']!r} hash to "
                f"{current}, not the {digest} the source holds")
        written += 1
        digests[record["object_key"]] = current
        entries.append({"id": record["object_key"], "tenant": tenant,
                        "context": record["object_context"], "path": relative})
    removed = []
    for relative in sorted(previous - wanted):
        stale = imported_root / relative
        if stale.is_file():
            stale.unlink()
            removed.append(relative)
    manifest = {"schema": object_bytes.MANIFEST_SCHEMA, "side": "target",
                "attachments": entries}
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n")
    return {"written": written, "unchanged": unchanged, "removed": removed,
            "digests": digests, "manifest": manifest}


# ---------------------------------------------------------------------------
# the run
# ---------------------------------------------------------------------------

def parse_args(argv: list[str] | None) -> argparse.Namespace:
    """The command line."""
    parser = argparse.ArgumentParser(
        description="Apply a Canvas extraction to the port's database, "
                    "incrementally.")
    parser.add_argument("--state-dir", required=True,
                        help="the directory that holds the name of the "
                             "disposable database and the state of the run")
    parser.add_argument("--source", required=True, type=pathlib.Path,
                        help="the shared source the extraction wrote")
    parser.add_argument("--families", required=True, type=pathlib.Path,
                        help="the family extension the extraction wrote")
    parser.add_argument("--attachment-source", required=True, type=pathlib.Path,
                        help="the object inventory the extraction wrote")
    parser.add_argument("--imported-objects", required=True, type=pathlib.Path,
                        help="the directory the imported bytes are written to")
    parser.add_argument("--id-base", action="append", default=[],
                        metavar="TENANT=BASE",
                        help="the id base a tenant needs; may be repeated")
    parser.add_argument("--force", action="store_true",
                        help="apply every family again, even the ones that "
                             "are applied already")
    parser.add_argument("--drop", action="store_true",
                        help="drop the disposable database when the run ends")
    parser.add_argument("--report", type=pathlib.Path, default=None,
                        help="the file the report is written to")
    return parser.parse_args(argv)


def run(args: argparse.Namespace) -> int:
    """Apply the extraction, and print what was applied."""
    url = os.environ.get("DATABASE_URL")
    if not url:
        print("incremental_import: DATABASE_URL is not set", file=sys.stderr)
        return 2
    if psycopg is None:
        print("incremental_import: psycopg is not installed "
              "(pip install 'psycopg[binary]')", file=sys.stderr)
        return 2
    rehearsal.refuse_unless_ci_disposable(url)

    shared = rehearsal.load_source(args.source)
    extension = rehearsal.load_source(args.families)
    source = families.merge_sources(shared, extension)
    bases = rehearsal.parse_id_base(args.id_base)

    built = families.build_family_rows(source, bases)
    inventory = object_bytes.Inventory(args.attachment_source)
    attachments, quarantine = object_bytes.plan(
        built["families"]["attachments"], inventory)
    built["families"]["attachments"] = attachments
    built["quarantine"] = list(built["quarantine"]) + quarantine

    port = Port(args.state_dir)
    name, created = port.open(url)
    run_id = uuid.uuid4().hex
    report: dict[str, Any] = {
        "database": name,
        "database_created": created,
        "run_id": run_id,
        "force": bool(args.force),
        "families": [],
        "quarantined": built["quarantine"],
    }
    try:
        with psycopg.connect(rehearsal.database_url_for(url, name)) as conn:
            conn.execute("SET TIME ZONE 'UTC'")
            seeded_ids = ensure_schema(conn)
            written_ids = writers.written_target_ids(built["families"])
            ignored = ignored_ids(seeded_ids, written_ids)
            keep = quarantined_targets(source, bases, built["quarantine"])
            report["families"] = apply_families(conn, built, ignored, run_id,
                                                 bool(args.force), keep)
            report["objects"] = write_objects(args.imported_objects,
                                              built["families"]["attachments"])
            report["kept_quarantined"] = {family: sorted(ids)
                                          for family, ids in sorted(keep.items())
                                          if ids}
            writers.realign_sequences(conn)
            report["seeded_rows"] = {table: len(ids)
                                      for table, ids in sorted(seeded_ids.items())}
    finally:
        if args.drop:
            report["database_dropped"] = port.drop(url)

    applied = sum(1 for row in report["families"] if not row["skipped"])
    for row in report["families"]:
        state = "skipped" if row["skipped"] else "applied"
        print(f"family {row['family']}: {state} "
              f"added={row['added']} changed={row['changed']} "
              f"removed={row['removed']}")
    print(f"database: {name}")
    print(f"families applied: {applied} of {len(report['families'])}")
    print(f"objects written: {report['objects']['written']} "
          f"unchanged: {report['objects']['unchanged']}")
    if report["quarantined"]:
        print(f"quarantined: {len(report['quarantined'])} row(s)")
    if args.report:
        args.report.write_text(json.dumps(report, indent=2) + "\n")
    return 0


def main(argv: list[str] | None = None) -> int:
    """The entry point."""
    try:
        return run(parse_args(argv))
    except ImportFailure as exc:
        print(f"incremental_import: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
