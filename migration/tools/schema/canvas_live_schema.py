#!/usr/bin/env python3
"""Snapshot a RUNNING Canvas database's schema, in the source shape.

`verify_schema_parity.py` measures the PORT's schema by replaying
star-db's migrations into a live PostgreSQL and reading pg_catalog. This
tool measures the SOURCE the same way: it reads pg_catalog of a running
Canvas database and writes the same document shape, so the two snapshots
can be compared without a translation layer in between.

Why the source matters and is not a formality:

  * The Canvas reference (`parity/canvas_schema_reference.json`) is GENERATED
    by replaying `db/migrate/*.rb` (`canvas_reference.py`). A replay is an
    interpretation of Canvas' migrations, not Canvas itself. The ledger
    (DATA-01) says to "verify against the pinned running databases", and this
    tool is what makes that possible: it measures the schema the pinned
    Canvas actually created.
  * The two measurements are not the same by construction. The running
    Canvas holds tables no migration replay can produce (the monthly
    partitions of the auditor tables, `versions_0`..`versions_N`,
    Rails' own `schema_migrations` and `ar_internal_metadata`), and it holds
    columns the replay's parser may have attributed to the wrong table. A
    reconciliation that is only ever run against the replay is a
    reconciliation against an interpretation.

The document shape is the one `verify_schema_parity.snapshot()` produces --
`tables`, `columns`, `indexes`, `fks` -- plus `sequences`, which the
existing snapshot does not measure at all. DATA-01 names sequences
explicitly, so this tool measures them:

    {"name": ..., "table": ..., "column": ..., "start": ..., "increment": ...,
     "min": ..., "max": ..., "cycle": ..., "owned_by": ...}

A sequence with no owning column is reported with `table` and `column` of
null: it is still a sequence the port would need, and an unowned sequence
on one side and none on the other is a difference the caller must see.

Nothing is written to the database. The connection is opened read-only, in
one REPEATABLE READ snapshot, and the tool reads pg_catalog only.

Usage:
    python3 tools/schema/canvas_live_schema.py \
        --source-url postgres://canvas:canvas@127.0.0.1:5433/canvas_recovery \
        --out /tmp/canvas-live-schema.json
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys
from typing import Any

# The same catalog queries `verify_schema_parity.py` uses, so the two
# snapshots are the same measurement and not two measurements that happen
# to look alike.
SNAPSHOT_SQL = """
SELECT json_build_object(
  'tables', (SELECT COALESCE(json_object_agg(relname, true), '{}'::json)
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = current_schema() AND c.relkind IN ('r','p')),
  'columns', (SELECT COALESCE(json_object_agg(tab, cols), '{}'::json) FROM (
       SELECT c.relname AS tab, json_object_agg(a.attname, json_build_object(
                  'type', format_type(a.atttypid, a.atttypmod),
                  'not_null', a.attnotnull,
                  'default', COALESCE(pg_get_expr(d.adbin, d.adrelid), ''))) AS cols
       FROM pg_attribute a
       JOIN pg_class c ON c.oid = a.attrelid
       JOIN pg_namespace n ON n.oid = c.relnamespace
       LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
       WHERE n.nspname = current_schema() AND c.relkind IN ('r','p')
         AND a.attnum > 0 AND NOT a.attisdropped
       GROUP BY c.relname) x),
  'indexes', (SELECT COALESCE(json_object_agg(schemaname || '.' || indexname,
                 json_build_object('def', indexdef, 'table', tablename)),
                 '{}'::json)
              FROM pg_indexes WHERE schemaname = current_schema()),
  'fks', (SELECT COALESCE(json_agg(json_build_object(
              'name', con.conname,
              'table', sf.relname,
              'ref', f.relname,
              'cols', (SELECT json_agg(sa.attname) FROM unnest(con.conkey) ck
                       JOIN pg_attribute sa
                         ON sa.attrelid = con.conrelid AND sa.attnum = ck),
              'ref_cols', (SELECT json_agg(ra.attname) FROM unnest(con.confkey) rk
                       JOIN pg_attribute ra
                         ON ra.attrelid = con.conrelid AND ra.attnum = rk))),
              '[]'::json)
          FROM pg_constraint con
          JOIN pg_class sf ON sf.oid = con.conrelid
          JOIN pg_namespace n ON n.oid = sf.relnamespace
          JOIN pg_class f ON f.oid = con.confrelid
          WHERE con.contype = 'f' AND n.nspname = current_schema())
) AS snapshot;
"""

SEQUENCES_SQL = """
SELECT COALESCE(json_agg(json_build_object(
           'name', s.relname,
           'table', tn.nspname || '.' || t.relname,
           'column', a.attname,
           'start', s2.seqstart,
           'increment', s2.seqincrement,
           'min', s2.seqmin,
           'max', s2.seqmax,
           'cycle', s2.seqcycle,
           'owned_by', d.refobjid::text || ':' || d.refobjsubid::text
         ) ORDER BY s.relname), '[]'::json)
FROM pg_class s
JOIN pg_namespace n ON n.oid = s.relnamespace AND n.nspname = current_schema()
LEFT JOIN pg_sequence s2 ON s2.seqrelid = s.oid
LEFT JOIN pg_depend d ON d.objid = s.oid AND d.deptype = 'a'
LEFT JOIN pg_class t ON t.oid = d.refobjid
LEFT JOIN pg_namespace tn ON tn.oid = t.relnamespace
LEFT JOIN pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid
WHERE s.relkind = 'S';
"""


class SchemaError(RuntimeError):
    """The live schema could not be read, and says why."""


def connect(url: str):
    """Open the Canvas database read-only, in one snapshot."""
    try:
        import psycopg
    except ImportError as exc:  # pragma: no cover - the dependency is CI's
        raise SchemaError(
            "psycopg is required to read a Canvas database; install it with "
            "`python3 -m pip install \"psycopg[binary]\"`") from exc

    try:
        conn = psycopg.connect(url, autocommit=False)
    except Exception as exc:
        raise SchemaError(f"could not connect to the Canvas database: {exc}") from exc

    with conn.cursor() as cur:
        cur.execute("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        cur.execute("SET statement_timeout = '120s'")
    return conn


def _query(conn, sql: str) -> Any:
    with conn.cursor() as cur:
        cur.execute(sql)
        row = cur.fetchone()
    return row[0] if row else None


def _as_json(value: Any) -> Any:
    """A JSON value, whether the driver decoded it for us or not.

    psycopg decodes a column of type json/jsonb into a Python object, but a
    function that RETURNS json (json_build_object, json_agg) arrives as the
    text of the document. So the same helper must accept both, and parsing
    a value that is already a dict is a TypeError, not a no-op.
    """
    if isinstance(value, (str, bytes, bytearray)):
        return json.loads(value)
    return value


def snapshot(url: str) -> dict[str, Any]:
    """The live schema, in the source shape, plus the sequences."""
    conn = connect(url)
    try:
        document = _query(conn, SNAPSHOT_SQL)
        if not document:
            raise SchemaError("the catalog query returned no snapshot")
        document = _as_json(document)
        sequences = _query(conn, SEQUENCES_SQL)
        document["sequences"] = _as_json(sequences) if sequences else []
        document["_measured_from"] = "a running Canvas database"
    finally:
        conn.rollback()
        conn.close()
    return document


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--source-url", required=True,
                    help="the running Canvas database's URL")
    ap.add_argument("--out", type=pathlib.Path, required=True,
                    help="where the snapshot document is written")
    args = ap.parse_args(argv)

    try:
        document = snapshot(args.source_url)
    except SchemaError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(document, indent=1, sort_keys=True) + "\n")
    print(f"live Canvas schema: {len(document.get('tables', {}))} tables, "
          f"{len(document.get('sequences', []))} sequences -> {args.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
