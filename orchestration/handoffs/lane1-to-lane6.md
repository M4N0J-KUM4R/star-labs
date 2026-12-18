# Handoff: lane 1 (REST 500s) → lane 6 (owner of `migration/tools/parity`)

**From:** lane 1, branch `sprint/p6-rest-500s`, base `8ae4a6cc`.
**Files:** `migration/tools/parity/seed_replay_db.py` (the seed) and
`migration/tools/parity/replay-seed.json` (its rows). Both are lane 6's;
lane 1 did not touch them.
**Why:** seven of lane 1's eight cases answer 500 where Canvas answers 200,
and the 500 is raised by the SEED, not by the port.

## The finding

The seed writes every row with an **explicit id** and never advances the
table's id sequence. The port's tables are `BIGSERIAL`
(`migration/crates/star-db/migrations/0036_folders.sql:20`,
`0018_groups.sql:19`, `0018_groups.sql:36`), so after the seed the sequence
still points at 1 while the table already holds ids 1, 2, 4, 7. The first
`INSERT` that relies on the sequence is therefore handed an id that is
already taken, and the port answers 500.

The CI replay log for lane 1's branch prints the two visible collisions
(run 50372145019, the `replay` job):

```
database error: error returned from database: duplicate key value violates unique constraint "group_memberships_pkey"
database error: error occurred while decoding column 0: mismatched types; Rust type `i64` (as SQL type `INT8`) is not compatible with SQL type `INT4`
```

and the Postgres server log for the same run adds the third:

```
ERROR:  duplicate key value violates unique constraint "discussion_topics_pkey"
```

The fourth and fifth collisions are on `folders` and `pages`/`page_revisions`,
which the server log does not echo because the failing statement is rolled
back.

### Which table each case collides on

| case | table the port inserts into | the seeded id that is taken |
|---|---|---|
| `discussion-topics-api-post-courses-discussion-topics-duplicate` | `discussion_topics` | 1 |
| `folders-get-courses-folders-icon-maker` | `folders` | 1 |
| `folders-get-courses-folders-media` | `folders` | 1 |
| `folders-post-folders-folders` | `folders` | 1 |
| `group-categories-post-group-categories-assign-unassigned-members` | `group_memberships` | 1 |
| `groups-post-groups` | `groups` | 1 |
| `wiki-pages-api-post-courses-pages-duplicate` | `page_revisions` | 1 |

(`groups-get-groups-permissions` was a PORT defect and lane 1 fixed it; it is
not in this table.)

## Why the fix belongs to the seed, and not to the port

1. **The port's handlers mirror Rails.** `star-files/src/lib.rs:5583`,
   `star-groups/src/lib.rs:1496`, `star-discussions/src/lib.rs:3188` and
   `star-pages/src/lib.rs:1487` all `INSERT` without an id, exactly as Rails
   does when it saves a record. Canvas takes its ids from the sequence
   (`app/models/group.rb:601` sets `join_level`, and every Canvas model uses
   the serial). Nothing in the port's handlers is wrong.
2. **Canvas itself realigns the sequence after writing explicit ids.**
   `canvas-src/spec/support/test_database_utils.rb:86`:
   `conn.query_value("SELECT setval(#{conn.quote(quoted_sequence)}, 1, false)", "SCHEMA")`
   — Canvas' own `reset_pk_sequence!`, run after its fixtures are loaded.
3. **The port's own tooling already does this, twice.**
   `migration/tools/importer/writers.py:525-541` (`realign_sequences`): "The
   import writes explicit ids, so the sequence would otherwise hand the next
   row an id that is already taken. A real import has to do this too."
   And `migration/tools/parity/mint_actor_tokens.py:97`: "Keep the sequence
   ahead of the explicit id."
4. **A handler-side fix would be a divergence, not a fix.** Making each
   handler compute `MAX(id) + 1` is not what Rails does and is not safe
   under concurrency. It would also have to be repeated in every crate.

## The patch

`migration/tools/parity/seed_replay_db.py` — add a helper and call it after
the insert loop, before `conn.commit()` (the loop ends at
`seed_replay_db.py:421`, the commit at `:422`).

```python
def realign_sequences(conn, tables: list[str]) -> list[str]:
    """Move the id sequences past the ids that were written.

    The seed writes explicit ids, so the sequence would otherwise hand the
    next row an id that is already taken: the first INSERT that relies on
    the sequence collides with a seeded row's primary key. Rails does the
    same after loading fixtures (`reset_pk_sequence!`,
    `spec/support/test_database_utils.rb:86`), and the port's own importer
    does it (`migration/tools/importer/writers.py:525`).
    """
    moved = []
    with conn.cursor() as cur:
        for table in tables:
            cur.execute("SELECT pg_get_serial_sequence(%s, 'id')", (table,))
            sequence = cur.fetchone()[0]
            if sequence is None:
                # The table has no id sequence.
                continue
            # The third argument is `is_called`: with no rows the sequence
            # still has to hand out 1, with rows it hands out MAX(id) + 1.
            cur.execute(
                "SELECT setval(%s::regclass, "
                "GREATEST(COALESCE((SELECT MAX(id) FROM " + table + "), 0), 1), "
                "COALESCE((SELECT MAX(id) FROM " + table + "), 0) > 0)",
                (sequence,),
            )
            moved.append(table)
    return moved
```

and, in `seed()`, right before `conn.commit()`:

```python
    # The seed writes explicit ids, so the sequences have to be moved past
    # them before anything writes a new row.
    realign_sequences(conn, sorted({table for table, _sql, _params in rows}))
```

`rows` is the list the seed already builds (`seed_replay_db.py:379`:
`rows = oracle_rows(profile) + access_token_rows()`), and every entry is
`(table, sql, params)`, so the table list cannot drift from the rows that
were written.

## Two further seed gaps that `setval` alone does not close

These are NOT in the eight cases' 500 path, but each of them is a seed value
the recording saw and the seed does not carry, and each blocks its case even
after the sequence is realigned.

### 1. The `progresses` id space

`group-categories-post-group-categories-assign-unassigned-members` answers
with a **Progress**, and the recorded body names it:

```json
{"id":28,"context_id":1,"context_type":"GroupCategory","user_id":null,
 "tag":"assign_unassigned_members","completion":0.0,"workflow_state":"running",
 "created_at":"2026-11-27T13:51:53Z","updated_at":"2026-11-27T13:51:53Z",
 "message":null,"url":"http://127.0.0.1:[..]/api/v1/progress/28"}
```

The seed writes no `progresses` row, so the port's new progress is id 1, not
28, and the body cannot match. The seed has to reproduce the id space Canvas
had, which is a sequence position rather than a row:

```sql
SELECT setval('progresses_id_seq', 27, true);
```

so the next progress is 28. (The alternative — seeding 27 placeholder rows —
puts 27 rows in the replay database that no recording ever saw, which is
worse.) **This one is a judgement call for the coordinator**: it reproduces an
observable id, not a row.

Note that the port side of this case is also open: `star-groups`'s
`assign_unassigned_members` answers with a membership summary
(`migration/crates/star-groups/src/lib.rs:3081-3196`), not a Progress. That
is lane 1's file and lane 1 has NOT changed it, because the id can only be
observed once the seed above lands.

### 2. The two unique folders Canvas had and the seed does not carry

`folders-get-courses-folders-icon-maker` and `folders-get-courses-folders-media`
are **find-or-create** routes in the port
(`migration/crates/star-files/src/lib.rs:4732-4780`): Canvas already had the
icon-maker folder (id 24) and the media folder (id 25), so Canvas answered
with them. The seed carries four folders (ids 1, 2, 4, 7) and neither of
those two, so the port CREATES a folder and the recorded id is not the port's:

```json
{"id":24,"name":"Icon Maker Icons","full_name":"course files/Icon Maker Icons",
 "position":5,"parent_folder_id":1,"context_type":"Course","context_id":1,
 "unlock_at":null,"lock_at":null,"created_at":"2026-11-27T13:51:51Z",
 "updated_at":"2026-11-27T13:51:51Z","locked":false,"files_count":0,
 "folders_count":0,"hidden":true,"locked_for_user":false,"hidden_for_user":false,
 "for_submissions":false,"can_upload":true}
```

```json
{"id":25,"name":"Uploaded Media","full_name":"course files/Uploaded Media",
 "position":6,"parent_folder_id":1,"context_type":"Course","context_id":1,
 "unlock_at":null,"lock_at":null,"created_at":"2026-11-27T13:51:51Z",
 "updated_at":"2026-11-27T13:51:51Z","locked":false,"files_count":0,
 "folders_count":0,"hidden":true,"locked_for_user":false,"hidden_for_user":false,
 "for_submissions":false,"can_upload":true}
```

The seed has to carry both rows. The port's `folders` table has no
`unique_type` column (`0036_folders.sql:20-35`, `0269_...sql:69-90`), so the
port finds a unique folder by `parent_folder_id` + `name` — which is what the
two rows above give it.

### 3. The `folders.position` of the seeded rows

`folders-get-folders` records `"position":null` for the root folder
(id 1) and for "Parity Folder" (id 2), and the seed writes `position: 1` for
both. The port's column is `position INTEGER NOT NULL DEFAULT 1`
(`0036_folders.sql:26`), so the port cannot answer `null` even when the seed
says so: Canvas's `folders.position` is a nullable integer
(`db/migrate/20101210192618_init_canvas_db.rb`, `t.integer :position`).

This one needs BOTH a seed value (null) and a port schema change (a nullable
column, i.e. a migration). It is lane 1's `star-files`/migration work and
lane 1 has NOT done it, because it cannot be observed until the seed lands.

## What lane 1 did NOT change, and why

- `migration/rust/app-cases/http/` — the recorded corpus is not lane 1's and
  a recorded answer is never edited.
- `migration/rust/app-cases/replay-report.md` — lane 1 regenerated its own
  baseline from its own run's artifact (byte for byte), as the standing
  protocol requires.
- `orchestration/migration-reservations.json` — lane 1's branch adds **no**
  migration file, and `orchestration/check-migration-ledger.py:132` requires a
  `merged` reservation to have a file on disk (and `:160-163` requires
  `max_merged` to equal the highest file number), so claiming `0290` without
  a file would break the check the coordinator folds at integration.

## How lane 1 verified the rest

`groups-get-groups-permissions` was a PORT defect and lane 1 fixed it; see
lane 1's own PR. The other seven cases are blocked on the seed above.
