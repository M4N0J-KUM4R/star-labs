# Synthetic two-tenant import into a real PostgreSQL (MIG-16, database half)

`tools/reconcile` compares two JSON datasets. This tool does the **import**
those datasets describe, into a real star-db PostgreSQL, and then checks what
the database actually persisted. The checks are therefore made against
persisted rows and the schema's own constraints, not against a file.

The source rows are **synthetic**. Nothing here converts historical Rails
data; see [what this does not prove](#what-this-does-not-prove).

## What it does

1. Creates a uniquely named disposable database on the CI PostgreSQL service
   (`mig16_import_<pid>_<millis>`) and drops it again when the run ends. No
   run ever writes into a shared database, and the script refuses to connect
   to anything that is not a local server (no external URL, no old Supabase,
   no staging, no production).
2. Applies the real schema: every `crates/star-db/migrations/*.sql` file, in
   file order, each file inside one transaction — the way sqlx applies them.
3. Imports the synthetic Rails-shaped **accounts** and **courses** with the
   same tenant-tagged id mapping the reconciler uses
   (`tenant-a = 0`, `tenant-b = 900000`), so the ids the database holds are
   the ids the JSON reconciliation checks call "the deterministic map".
   One source course is quarantined with a reason, as in the source fixture.
4. Proves the import is **atomic** (a failure half way through rolls the
   whole thing back), **idempotent** (a second run changes nothing) and
   **retryable** (a failed run changes nothing, and the next run lands on the
   same state).
5. Verifies the persisted **account/course edges against the schema**: the
   foreign key that makes the edges real is read from the catalog, every
   course resolves to a persisted account, every account resolves to its own
   tenant's root, and no course crosses into the other tenant.
6. Proves the check can turn **red**: one imported course is pointed at the
   other tenant's account inside a rolled-back transaction, and the edge
   check has to report it.
7. Rejects **one invalid relationship**: a course pointing at an account that
   does not exist. PostgreSQL itself has to refuse it — SQLSTATE 23503 — and
   the row count must not change.
8. Realigns the id sequences past the ids that were written, so the next row
   the port inserts does not collide with an imported id.

Only accounts and courses are imported. There is no scaffold for the
entities this slice does not support.

## Run it

```sh
cd migration
python3 -m pip install --quiet "psycopg[binary]"
DATABASE_URL=postgres://canvas:canvas@localhost:5432/canvas_replay \
  python3 tools/importer/import_two_tenants.py
```

```
mig16 two-tenant import (synthetic source, disposable database)
  database: mig16_import_81361_1796148139577 (disposable, created for this run)
  schema: 186 star-db migration files applied
  schema seed: 1 account row(s), 0 course row(s)
  atomicity: a failed import left the database as it was
  imported: 4 accounts, 4 courses (8 rows written, 1 course(s) quarantined)
  idempotence: a second run changed nothing
  retry: a failed run changed nothing
  retry: the next run landed on the same state
  foreign key: courses_account_id_fkey FOREIGN KEY (account_id) REFERENCES accounts(id)
  edges: 4 course(s) resolve to an account in their own tenant
  control: the edge check rejected a course pointing at the other tenant (course 1001 account_id 900201 != 101)
  negative control: a course pointing at account 9999999 was refused with SQLSTATE 23503 (...)
  sequences: courses_id_seq at 902002 (max id 902002)
  database: mig16_import_81361_1796148139577 dropped
OK
```

`--keep` leaves the disposable database behind for inspection; `--id-base
tenant-x=N` changes a tenant's id base.

## CI insertion point

`.github/workflows/canvas-replay.yml`, job `replay`, step **"Import the
synthetic two-tenant courses into a disposable database"**, directly after
**"Test the historical-data reconciliation checks"**.

The step adds no job, service, action, secret, permission or path trigger:
the `replay` job already runs from the `migration` working directory, already
has a PostgreSQL 16 service, and the workflow's existing `migration/**` path
filter already covers `tools/importer/`.

## What this does not prove

- **No historical conversion.** The source rows are synthetic. There is no
  approved sanitized historical snapshot, so nothing here says that real
  Rails data converts — only that this import path works on synthetic rows.
- **No snapshot credential is used, and none is needed.** The script needs a
  PostgreSQL URL and nothing else.
- **Only accounts and courses.** Users, enrollments, assignments and
  submissions are out of scope for this slice; the JSON reconciler still
  covers them.
- **No file or attachment checks.** The reconciliation gate's file row
  (SHA-256 over actual bytes) needs byte-level inputs that do not exist yet.
- **No recovery, resume or write-freeze rehearsal.** Those need the snapshot
  and the staging target described in the handoff.

## Ground truth

- The source rows: `tools/reconcile/fixtures/source_two_tenants.json` — the
  same synthetic Rails-shaped source the JSON reconciler uses, so the two
  halves of MIG-16 agree on the mapping.
- The schema: `crates/star-db/migrations/` — `0001_core_schema.sql`
  (`courses`), `0024_accounts.sql` (`accounts`, and the `courses.account_id`
  foreign key), `0028_accounts_sequence_sync.sql` (the id sequences).
- The id mapping: `tools/reconcile/reconcile.py` (`map_id`, `build_target`).
- Acceptance criteria: [handoff §3](../../../docs/migration-completion-handoff.md).
