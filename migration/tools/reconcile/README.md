# Historical-data reconciliation (MIG-16, first slice)

A focused, runnable reconciliation slice for the data rehearsal described in
[the completion handoff](../../../docs/migration-completion-handoff.md) §3.
It compares a **Rails-shaped source** against an **imported Rust-shaped
target** for two tenants, and it proves that the checks can turn red.

## What this reuses

`scripts/rr-release-rehearsal.sh` already proves three things on a disposable
cluster: that reconciliation compares **row content, not counts**, that
**orphan relationships** are rejected, and that a **grade change with an
unchanged row count** must fail reconciliation. Those checks are the
foundation; this tool keeps them and adds what the rehearsal does not have:

| gap in the rehearsal | what this slice adds |
|---|---|
| one tenant | two tenants with a tenant-tagged ID mapping |
| total row counts | per-tenant, per-table counts (source vs imported, plus quarantined rows) |
| orphan check only | relationship-ID validation: every foreign key must be the **mapped image** of the source key, and must resolve inside one tenant |
| no tenant check | cross-tenant detection: an enrollment, submission or mapping that reaches into the other tenant is a finding |
| one negative control (grade) | negative controls for grade content, null-vs-zero, excused-null-vs-false, posting dates, orphans, duplicate application, and a mapping that uses another tenant's base |
| no file/attachment check | attachment **bytes**: source/target attachment id, tenant and context must match, and size plus a SHA-256 computed over the actual file bytes must agree |

## Files

| path | what it is |
|---|---|
| `reconcile.py` | the checks and the CLI (stdlib-only Python 3) |
| `attachments.py` | the attachment-byte check and its CLI: id, tenant, context, size and SHA-256 over the bytes (stdlib-only Python 3) |
| `fixtures/source_two_tenants.json` | the synthetic Rails-shaped source: 2 tenants, 4 accounts, 5 users, 5 courses, 8 enrollments, 3 assignments, 5 submissions, 1 quarantined course |
| `fixtures/target_two_tenants.json` | the synthetic imported target, with tenant A preserving its IDs (base `0`) and tenant B remapped deterministically (base `900000`) |
| `fixtures/attachments/source/`, `fixtures/attachments/imported/` | the two synthetic attachment sides: 2 tenants, 3 non-PII attachment files each, plus a `manifest.json` naming id, tenant, context and path. The imported side is called `imported/`, not `target/`, because `migration/.gitignore` ignores every `target/` directory |
| `test_reconcile.py` | the green path plus 11 row negative controls and 10 attachment-byte controls |

## Run it

```sh
cd migration/tools/reconcile
python3 -m unittest discover -s . -p 'test_reconcile.py' -v

# the report itself
python3 reconcile.py --source fixtures/source_two_tenants.json \
                     --target fixtures/target_two_tenants.json

# rebuild the target fixture from the source (the synthetic import)
python3 reconcile.py --source fixtures/source_two_tenants.json \
                     --build-target fixtures/target_two_tenants.json \
                     --id-base tenant-a=0 --id-base tenant-b=900000

# the attachment-byte report (size + SHA-256 over the actual bytes)
python3 attachments.py --source fixtures/attachments/source \
                       --target fixtures/attachments/imported
```

Exit status is `0` when there are no findings and `1` when there are.

## The checks

1. **Counts** — per tenant and table: source rows (after quarantine) against
   imported rows. Any delta is a finding; a quarantined source row must
   carry a reason, and a row that vanishes without one is a finding.
2. **Mapping integrity** — the target ID of every imported row must be
   `base + source id` for *that row's own tenant*. A row mapped with the
   other tenant's base is a finding, as is a duplicate ID.
3. **Relationships** — every foreign key must resolve (`ORPHAN_FK`) and must
   stay inside one tenant (`CROSS_TENANT`). `enrollments.root_account_id`
   must equal the root account of the course's account chain — the tenant
   copy Canvas keeps on the row.
4. **Submission/enrollment agreement** — a submission needs an enrollment in
   the course that owns its assignment (`SUBMISSION_WITHOUT_ENROLLMENT`),
   which is where a cross-tenant submission shows up.
5. **Grades and dates** — the canonical row content is compared: entered
   grade, score, excused, submitted and posted timestamps, workflow state.
   `null` and `0` are different facts, and a nullable `excused` is not
   `false`. A changed grade with the same row count is a finding
   (`GRADE_MISMATCH`).
6. **Files** — `attachments.py` compares the source and imported attachment
   sides: attachment id, tenant and context must match, and so must the
   **size and a SHA-256 over the actual bytes**. An object-store ETag is not
   a portable byte digest, so the digest is computed over the bytes here.
   Each attachment must declare a non-empty tenant and a relative path
   **under that tenant's own directory**; a path that names another tenant
   is refused (`FILE_TENANT_PATH_MISMATCH`) **before its bytes are read**.
   A manifest path that leaves the supplied root -- absolute, `..`, or
   through a symlink -- is refused (`PATH_ESCAPE`), and a symlinked
   manifest or any symlink in the path is refused outright
   (`SYMLINK_REJECTED`): a link inside the root can point at another
   tenant's bytes, and a static synthetic fixture has no reason to use one.

## What this run proves, and what it does not

**Proved by this synthetic run**

- The reconciliation logic detects a cross-tenant enrollment, a cross-tenant
  submission, an orphaned relationship, a changed grade with unchanged row
  counts, a null grade turned into an explicit zero, a nullable `excused`
  turned into `false`, a changed posting date, a duplicated import, a
  mapping that uses another tenant's base, a dropped row, and a row dropped
  without a quarantine reason.
- Counts, relationship IDs and tenant isolation hold for the two-tenant
  fixture, including one row that is quarantined with a reason instead of
  being silently dropped.
- The attachment check detects a **same-size content change** (the SHA-256,
  not the size, catches it), an attachment filed under the **wrong tenant**,
  bytes stored under the other tenant's directory, a manifest path that
  points **outside the fixture root**, an **absolute** path, missing bytes
  and a dropped attachment.
- An in-root **symlink** that points at another tenant's bytes is refused
  **without reading them**: the hasher is never called on the link's target.
- The committed attachment sides match **byte for byte**: 3 attachments
  across 2 tenants, with each side's size and SHA-256 agreeing, and no file
  content ever printed.

**Not proved — still open**

- **No approved sanitized historical snapshot exists.** Nothing here is a
  conversion of real historical Rails data. This is a synthetic fixture only.
- **No database is involved.** The fixtures are JSON, so the tool proves the
  checking logic, not a live import into star-db. Reading a real snapshot
  means exporting it in this row shape first.
- **No real attachment export, and no real import.** The attachment
  fixture is synthetic, hand-written bytes. Nothing here converts a real
  Rails attachment set, and no import or delta against a live target was
  run — the byte check compares two directories, not two systems.
- **No object store is involved.** `star-storage` has local and
  S3-compatible backends, but this check reads two local directories. How
  real S3 object bytes hash, and how an ETag relates to that digest, is
  **not verified here**.
- **Authenticated download and denial are still open.** The handoff's file
  row also asks for an authenticated download and a denial to be checked.
  That needs a running target and credentials, so it is left open rather
  than approximated.
- **This assumes a static fixture tree.** The path, tenant and symlink
  checks run against the tree as it is at check time; they are not a
  defence against a filesystem being changed while the check runs.
- **No recovery, resume or write-freeze rehearsal.** Those need the
  snapshot and the staging target described in the handoff.
- **CI coverage.** The suite runs in the existing *Canvas parity replay*
  workflow (`.github/workflows/canvas-replay.yml`), in the `replay` job, as
  the step **"Test the historical-data reconciliation checks"**:
  `python3 -m unittest discover -s tools/reconcile -p test_reconcile.py`.
  That job already runs from the `migration` working directory, so the step
  adds no job, action, secret, permission or path trigger — the workflow's
  existing `migration/**` path filter already covers this directory. The
  attachment-byte controls are part of that same `test_reconcile.py` run, so
  they are covered by the existing step — no parallel workflow, job or path
  trigger was added. It
  proves the reconciliation logic can fail; it says nothing about a
  historical Rails conversion (see above).

## Ground truth

- Column shapes: `migration/crates/star-db/migrations/` —
  `0001_core_schema.sql` (courses, enrollments, assignments, submissions and
  their foreign keys), `0024_accounts.sql` / `0264_accounts_canvas_fields.sql`
  (account hierarchy), `0265_enrollment_canvas_parity.sql`
  (`enrollments.root_account_id`), `0272_courses_groups_canvas_fields.sql`
  (`courses.account_id`), `0231_canvas_authored_column_parity.sql`
  (`submissions.grade`, `submissions.posted_at`),
  `0274_submissions_excused_nullable.sql` (nullable `excused`).
- Canvas source (pinned `1c9f0bb`, `canvas-src/db/migrate/20101210192618_init_canvas_db.rb`):
  `create_table :accounts` (line 107), `create_table :courses` (line 176),
  `create_table :enrollments` (line 2389), `create_table :submissions`
  (line 4848), `submissions.grade` (line 4852) and the nullable
  `submissions.excused` (line 4877).
- Acceptance criteria: [handoff §3](../../../docs/migration-completion-handoff.md)
  and the reconciliation gate table there.
