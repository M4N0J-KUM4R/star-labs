#!/usr/bin/env bash
# rr-release-rehearsal.sh — portable release rehearsal for star-lms.
#
# Downloads the EXACT CI artifact for a candidate SHA, verifies it, boots
# the real release binary against a disposable PostgreSQL, checks the real
# SQLx migration ledger, and reconciles deterministic row CONTENT (not
# just counts) before migration, after migration, and after restore — with
# a negative control that changes a grade without changing row counts and
# must FAIL reconciliation.
#
# SNAPSHOT RECOVERY vs RECOVERY AFTER NEW WRITES are separate stages:
#   Stage R1 (snapshot recovery): restore the pre-migration dump into a
#     fresh database and reconcile — proves the snapshot is complete and
#     the restore path works, with no writes in between.
#   Stage R2 (recovery after new writes): after the migration, write NEW
#     rows through the running binary, then drop and restore from the
#     pre-migration snapshot, then reconcile — proves what happens to
#     post-snapshot writes: they are GONE (the restore is point-in-time),
#     and the rehearsal asserts exactly that, so the operational
#     expectation is explicit: restoring the snapshot discards writes
#     made after it. Real post-write recovery requires a fresh snapshot
#     taken after the migration (also demonstrated: a second dump taken
#     after new writes reconciles to the with-writes state).
#
# Requirements: bash, curl, unzip, python3, a disposable PostgreSQL
# on PATH (or set PGBIN), a Linux host that can execute the release artifact,
# and gh authenticated for read-only access to the Actions run.
#
# WHAT THIS IS, AND WHAT IT IS NOT.
# It starts from a SYNTHETIC OLDER RUST SCHEMA -- the schema one release
# behind, plus deterministic synthetic fixtures -- and proves the migration,
# the snapshot restore and the post-write recovery paths. It is NOT an
# end-to-end conversion of historical Rails data: there is no approved
# sanitized Rails snapshot in this workspace, so that run is PENDING and is
# not executed here. The CI lane (`data-recovery.yml`) is the one that
# imports from a real, Rails-shaped source: the live pinned Canvas seeded
# with two synthetic tenants.
#
# Nothing touches shared or production state: everything happens in
# /tmp/rr-rehearsal-* and a throwaway database on a throwaway cluster.
set -euo pipefail

CAND_SHA=${CAND_SHA:?set CAND_SHA to the candidate commit SHA}
RUN_ID=${CAND_RUN_ID:?set CAND_RUN_ID to a successful Production build run ID}
REPO=${REPO:-M4N0J-KUM4R/star-labs}
MIG_DIR=${MIG_DIR:-migration/crates/star-db/migrations}
[[ "$CAND_SHA" =~ ^[0-9a-f]{40}$ && "$RUN_ID" =~ ^[0-9]+$ ]] || {
    echo 'Expected a full lowercase Git SHA and numeric run ID' >&2
    exit 2
}
[ "$(git rev-parse HEAD)" = "$CAND_SHA" ] || {
    echo 'The rehearsal checkout must match the candidate SHA' >&2; exit 2;
}
[ "$(uname -s)" = Linux ] || {
    echo 'Run the Linux release rehearsal inside a disposable Linux environment' >&2; exit 2;
}
[ -z "${PGBIN:-}" ] || export PATH="$PGBIN:$PATH"
WORK=$(mktemp -d /tmp/rr-rehearsal.XXXXXX)
SOCK=$WORK/sock
PORT=${PORT:-55433}
HEALTH_PORT=${HEALTH_PORT:-18100}
DB_STARTED=
BOOT_PID=
trap 'if [ -n "$BOOT_PID" ]; then kill "$BOOT_PID" 2>/dev/null || true; wait "$BOOT_PID" 2>/dev/null || true; fi
      if [ -n "$DB_STARTED" ]; then pg_ctl -D "$WORK/cluster" stop -m fast >/dev/null 2>&1 || true; fi
      printf "Rehearsal logs and synthetic snapshots: %s\n" "$WORK"' EXIT
mkdir "$SOCK"

echo "== stage 1: fetch the CI artifact for $CAND_SHA =="
gh api "repos/$REPO/actions/runs/$RUN_ID" > "$WORK/run.json"
gh api "repos/$REPO/actions/runs/$RUN_ID/artifacts" > "$WORK/artifacts.json"
read -r ART_ID ARCHIVE_DIGEST < <(python3 - "$WORK" "$CAND_SHA" <<'VERIFY'
from pathlib import Path
import json
import re
import sys

directory, sha = Path(sys.argv[1]), sys.argv[2]
run = json.loads((directory / "run.json").read_text())
assert run["head_sha"] == sha, "Run SHA differs from the checkout"
assert run["path"].split("@", 1)[0] == ".github/workflows/production-build.yml", "Wrong workflow"
assert run["conclusion"] == "success", "The Production build must have passed"
items = json.loads((directory / "artifacts.json").read_text())["artifacts"]
artifact, = [a for a in items if a["name"] == "star-lms-release-" + sha and not a["expired"]]
assert re.fullmatch(r"sha256:[0-9a-f]{64}", artifact["digest"]), "Missing artifact digest"
print(artifact["id"], artifact["digest"].split(":", 1)[1])
VERIFY
)
gh api "repos/$REPO/actions/artifacts/$ART_ID/zip" > "$WORK/artifact.zip"
printf '%s  %s\n' "$ARCHIVE_DIGEST" "$WORK/artifact.zip" | sha256sum --check -
BIN="$WORK/star-http"
unzip -oq "$WORK/artifact.zip" star-http BUILD_INFO -d "$WORK"
chmod +x "$BIN"
grep -Fxq "commit=$CAND_SHA" "$WORK/BUILD_INFO" || { echo 'BUILD_INFO mismatch'; exit 2; }
ARTIFACT_SHA256=$(sha256sum "$BIN" | awk '{print $1}')
echo "artifact star-http sha256: $ARTIFACT_SHA256"

# ---------------------------------------------------------------------------
# 2. Disposable cluster + database.
# ---------------------------------------------------------------------------
echo "== stage 2: disposable cluster =="
initdb -D "$WORK/cluster" --auth=trust --encoding=UTF8 --locale=C -U star >/dev/null
echo "listen_addresses = ''" >> "$WORK/cluster/postgresql.conf"
pg_ctl -D "$WORK/cluster" -o "-p $PORT -k $SOCK" -l "$WORK/pg.log" -w start >/dev/null
DB_STARTED=1
export PGHOST=$SOCK PGPORT=$PORT PGUSER=star

db() { psql -d postgres -Atc "$1"; }
db "CREATE DATABASE rehearsal" >/dev/null

psqlq() { psql -d rehearsal -Atc "$1"; }

# ---------------------------------------------------------------------------
# 3. BEFORE: pre-release state. The schema one release behind (0001..0125)
#    + deterministic synthetic fixtures with CONTENT we can reconcile:
#    grades with exact values.
# ---------------------------------------------------------------------------
echo "== stage 3: pre-release state + fixtures =="
BASE_MAX=${BASE_MAX:-125}
python3 - "$MIG_DIR" "$BASE_MAX" > "$WORK/base.sql" <<'PY'
# The pre-release schema, emitted as a sqlx-compatible bootstrap:
# every migration's SQL plus the ledger rows sqlx would have written.
# Recording the ledger is what makes the "before" state real — the
# binary's migrator then applies exactly the pending window instead of
# replaying 0001 over existing tables (42P07).
import sys, pathlib, hashlib
mig_dir, base_max = pathlib.Path(sys.argv[1]), int(sys.argv[2])
files = sorted((f for f in mig_dir.glob("*.sql") if int(f.name[:4]) <= base_max),
               key=lambda f: f.name)
print("""CREATE TABLE IF NOT EXISTS _sqlx_migrations (
    version BIGINT PRIMARY KEY,
    description TEXT NOT NULL,
    installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
    success BOOLEAN NOT NULL,
    checksum BYTEA NOT NULL,
    execution_time BIGINT NOT NULL);""")
for f in files:
    print(f"-- {f.name}"); print(f.read_text())
    digest = hashlib.sha384(f.read_bytes()).digest()
    print("INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) "
          "VALUES (%d, '%s', true, '\\x%s', 0);"
          % (int(f.name[:4]), f.name, digest.hex()))
PY
psql -d rehearsal -v ON_ERROR_STOP=1 -q -f "$WORK/base.sql" >/dev/null

python3 - > "$WORK/fixtures.sql" <<'PY'
# Deterministic synthetic fixtures: fixed ids, fixed grades. Synthetic ONLY —
# no approved sanitized Canvas snapshot exists, so this is NOT
# historical-data verification.
print("""
INSERT INTO users (id, name, email, password_hash, role) VALUES
  (9001, 'RR Teacher',  'rr-teacher@rehearsal.invalid', 'rr-hash', 'teacher'),
  (9002, 'RR Student A','rr-a@rehearsal.invalid',      'rr-hash', 'student'),
  (9003, 'RR Student B','rr-b@rehearsal.invalid',      'rr-hash', 'student')
ON CONFLICT (id) DO NOTHING;
SELECT setval('users_id_seq', 9003, true);
INSERT INTO courses (id, name, course_code) VALUES
  (7001, 'RR Course', 'RR-101') ON CONFLICT (id) DO NOTHING;
SELECT setval('courses_id_seq', 7001, true);
INSERT INTO enrollments (user_id, course_id, role) VALUES
  (9001, 7001, 'teacher'), (9002, 7001, 'student'), (9003, 7001, 'student')
ON CONFLICT DO NOTHING;
INSERT INTO assignments (id, course_id, title, points_possible) VALUES
  (6001, 7001, 'RR Essay', 100.00) ON CONFLICT (id) DO NOTHING;
SELECT setval('assignments_id_seq', 6001, true);
INSERT INTO submissions (assignment_id, user_id, score, body) VALUES
  (6001, 9002, 88.50, 'essay A'),
  (6001, 9003, 92.25, 'essay B')
ON CONFLICT (assignment_id, user_id) DO NOTHING;
""")
PY
psql -d rehearsal -v ON_ERROR_STOP=1 -q -f "$WORK/fixtures.sql"

# The reconciliation fingerprint: CONTENT, not counts.
fingerprint() {
    psql -d "${1:-rehearsal}" -v ON_ERROR_STOP=1 -Atc "
    SELECT 'users',    string_agg(id::text || ':' || email, ',' ORDER BY id) FROM users WHERE email LIKE 'rr-%'
    UNION ALL SELECT 'courses', string_agg(id::text || ':' || course_code, ',' ORDER BY id) FROM courses WHERE course_code LIKE 'RR-%'
    UNION ALL SELECT 'enroll',  string_agg(user_id::text || ':' || course_id::text || ':' || role, ',' ORDER BY user_id, course_id) FROM enrollments WHERE user_id IN (SELECT id FROM users WHERE email LIKE 'rr-%')
    UNION ALL SELECT 'assign',  string_agg(id::text || ':' || title, ',' ORDER BY id) FROM assignments WHERE title LIKE 'RR%'
    UNION ALL SELECT 'grades',  string_agg(assignment_id::text || ':' || user_id::text || ':' || score::text, ',' ORDER BY user_id) FROM submissions WHERE user_id IN (SELECT id FROM users WHERE email LIKE 'rr-%')
    "
}
sha() { fingerprint "$@" | sha256sum | awk '{print $1}'; }

BEFORE_FP=$(sha)
BEFORE_COUNTS=$(psqlq "SELECT (SELECT count(*) FROM users WHERE email LIKE 'rr-%')
    + (SELECT count(*) FROM courses) + (SELECT count(*) FROM enrollments)
    + (SELECT count(*) FROM assignments) + (SELECT count(*) FROM submissions)")
echo "pre-release fingerprint: $BEFORE_FP (rows: $BEFORE_COUNTS)"

# The sequences have to be AHEAD of the data BEFORE a new write is tested.
# A sequence that is behind hands out an id that already exists, and the
# write then either collides with a row or silently overwrites one -- so the
# check is made before the write, not after.
check_sequences_ahead() {
    local pair seq_name table seq_value max_id
    for pair in "users_id_seq users" "courses_id_seq courses" \
                "assignments_id_seq assignments"; do
        seq_name=${pair%% *}
        table=${pair##* }
        seq_value=$(psqlq "SELECT last_value FROM ${seq_name}")
        max_id=$(psqlq "SELECT coalesce(max(id), 0) FROM ${table}")
        if [ -z "$seq_value" ] || [ -z "$max_id" ]; then
            echo "SEQUENCE CHECK FAILED: ${seq_name} or ${table}.id could not be read"
            exit 1
        fi
        if [ "$seq_value" -le "$max_id" ]; then
            echo "SEQUENCE CHECK FAILED: ${seq_name} is at ${seq_value} and ${table}.id reaches ${max_id}"
            exit 1
        fi
        echo "sequence ${seq_name} is ahead of ${table} (${seq_value} > ${max_id})"
    done
}
check_sequences_ahead

# The pre-migration snapshot — the rollback target.
pg_dump -d rehearsal -f "$WORK/pre-release.dump"

# ---------------------------------------------------------------------------
# 4. MIGRATE: boot the release binary (run_migrations at boot) and check
#    the real SQLx ledger.
# ---------------------------------------------------------------------------
echo "== stage 4: boot the release binary (migrate) =="
URL="postgres://star@localhost/rehearsal?host=$SOCK&port=$PORT"
DATABASE_URL="$URL" STAR_JWT_SECRET=rehearsal-secret STAR_PORT=$HEALTH_PORT \
    "$BIN" > "$WORK/boot.log" 2>&1 &
BOOT_PID=$!
ok=""
for _ in $(seq 1 60); do
    kill -0 "$BOOT_PID" 2>/dev/null || break
    curl -fsS "http://127.0.0.1:$HEALTH_PORT/health" >/dev/null 2>&1 && { ok=1; break; }
    sleep 1
done
kill "$BOOT_PID" 2>/dev/null || true; wait "$BOOT_PID" 2>/dev/null || true; BOOT_PID=
[ -n "$ok" ] || { echo "BOOT FAILED"; cat "$WORK/boot.log"; exit 1; }
echo "binary booted, /health answered"

TREE_COUNT=$(ls "$MIG_DIR" | wc -l)
LEDGER=$(psqlq "SELECT count(*) FROM _sqlx_migrations")
NOT_OK=$(psqlq "SELECT count(*) FROM _sqlx_migrations WHERE NOT success")
[ "$LEDGER" = "$TREE_COUNT" ] || { echo "LEDGER MISMATCH: $LEDGER != $TREE_COUNT"; exit 1; }
[ "$NOT_OK" = "0" ] || { echo "FAILED MIGRATION RECORDED AS APPLIED"; exit 1; }
echo "sqlx ledger: $LEDGER migrations, all success=true"

# ---------------------------------------------------------------------------
# 5. RECONCILE after migration: identical content, identical relationships.
# ---------------------------------------------------------------------------
echo "== stage 5: reconcile after migration =="
AFTER_FP=$(sha)
AFTER_COUNTS=$(psqlq "SELECT (SELECT count(*) FROM users WHERE email LIKE 'rr-%')
    + (SELECT count(*) FROM courses) + (SELECT count(*) FROM enrollments)
    + (SELECT count(*) FROM assignments) + (SELECT count(*) FROM submissions)")
[ "$BEFORE_FP" = "$AFTER_FP" ] || { echo "RECONCILE FAILED after migration"; diff <(fingerprint) <(true); exit 1; }
ORPHANS=$(psqlq "SELECT (SELECT count(*) FROM enrollments e LEFT JOIN users u ON u.id=e.user_id WHERE u.id IS NULL)
    + (SELECT count(*) FROM enrollments e LEFT JOIN courses c ON c.id=e.course_id WHERE c.id IS NULL)
    + (SELECT count(*) FROM submissions s LEFT JOIN assignments a ON a.id=s.assignment_id WHERE a.id IS NULL)")
[ "$ORPHANS" = "0" ] || { echo "RELATIONSHIP VIOLATIONS: $ORPHANS"; exit 1; }
echo "after-migration fingerprint: $AFTER_FP — identical (content + relationships)"

# NEGATIVE CONTROL: change a grade, keep row counts identical —
# reconciliation MUST fail. Proves the fingerprint has teeth.
echo "== stage 5b: negative control (grade change, same counts) =="
psql -d rehearsal -q -c "UPDATE submissions SET score = 0 WHERE user_id = 9002 AND assignment_id = 6001"
NC_COUNTS=$(psqlq "SELECT (SELECT count(*) FROM users WHERE email LIKE 'rr-%')
    + (SELECT count(*) FROM courses) + (SELECT count(*) FROM enrollments)
    + (SELECT count(*) FROM assignments) + (SELECT count(*) FROM submissions)")
NC_FP=$(sha)
if [ "$NC_COUNTS" = "$BEFORE_COUNTS" ] && [ "$NC_FP" != "$BEFORE_FP" ]; then
    echo "negative control: counts identical ($NC_COUNTS), fingerprint changed — as designed"
else
    echo "negative control set-up failed: counts $NC_COUNTS vs $BEFORE_COUNTS"; exit 1
fi
# The rehearsal's reconciliation must REJECT this state:
if [ "$NC_FP" = "$AFTER_FP" ]; then echo "RECONCILE MISSED THE GRADE CHANGE"; exit 1; fi
echo "reconciliation correctly FAILS on the tampered state"
# undo the tamper
psql -d rehearsal -q -c "UPDATE submissions SET score = 88.50 WHERE user_id = 9002 AND assignment_id = 6001"
[ "$(sha)" = "$BEFORE_FP" ] || { echo "undo failed"; exit 1; }

# ---------------------------------------------------------------------------
# 6. SNAPSHOT RECOVERY (R1): restore the pre-release dump into a fresh
#    database — no writes in between. Must reconcile to BEFORE exactly.
# ---------------------------------------------------------------------------
echo "== stage 6: R1 snapshot recovery =="
db "CREATE DATABASE rehearsal_r1" >/dev/null
psql -d rehearsal_r1 -v ON_ERROR_STOP=1 -q -f "$WORK/pre-release.dump" >/dev/null
[ "$(sha rehearsal_r1)" = "$BEFORE_FP" ] || { echo "R1 RECOVERY MISMATCH"; exit 1; }
echo "R1: snapshot restored to a fresh database — content identical to pre-release"
db "DROP DATABASE rehearsal_r1" >/dev/null

# ---------------------------------------------------------------------------
# 7. RECOVERY AFTER NEW WRITES (R2): write through the RUNNING binary,
#    then restore the pre-migration snapshot: the new writes are GONE
#    (point-in-time restore). Then take a post-writes snapshot and prove
#    THAT restores to the with-writes state.
# ---------------------------------------------------------------------------
echo "== stage 7: R2 recovery after new writes =="
# Boot the binary again and write through it (a registration — a real
# POST through the running release binary).
DATABASE_URL="$URL" STAR_JWT_SECRET=rehearsal-secret STAR_PORT=$HEALTH_PORT \
    "$BIN" > "$WORK/boot2.log" 2>&1 &
BOOT_PID=$!
ok=
for _ in $(seq 1 60); do
    kill -0 "$BOOT_PID" 2>/dev/null || break
    curl -fsS "http://127.0.0.1:$HEALTH_PORT/health" >/dev/null 2>&1 && { ok=1; break; }
    sleep 1
done
[ -n "$ok" ] || { echo "SECOND BOOT FAILED"; exit 1; }
# Register a new user through the REAL binary (public route:
# /api/v1/auth/register — star-auth router nested under /api/v1).
curl -fsS -o /dev/null -X POST "http://127.0.0.1:$HEALTH_PORT/api/v1/auth/register" \
    -H 'Content-Type: application/json' \
    -d '{"name":"RR Post-Write User","email":"rr-postwrite@rehearsal.invalid","password":"rehearsal-pass-123"}'
POSTWRITE_COUNT=$(psqlq "SELECT count(*) FROM users WHERE email LIKE 'rr-%'")
# The new row has to have a FRESH id, not one that already existed: the
# sequence handed it out, and nothing collided with it.
POSTWRITE_ID=$(psqlq "SELECT id FROM users WHERE email = 'rr-postwrite@rehearsal.invalid'")
PREWRITE_MAX_ID=$(psqlq "SELECT coalesce(max(id), 0) FROM users WHERE email LIKE 'rr-%' AND email <> 'rr-postwrite@rehearsal.invalid'")
kill "$BOOT_PID" 2>/dev/null || true; wait "$BOOT_PID" 2>/dev/null || true; BOOT_PID=
echo "users after the write: $POSTWRITE_COUNT (pre-release had 3)"
[ "$POSTWRITE_COUNT" = "4" ] || { echo "post-write through the binary failed"; cat "$WORK/boot2.log" | tail -5; exit 1; }
if [ -z "$POSTWRITE_ID" ] || [ "$POSTWRITE_ID" -le "$PREWRITE_MAX_ID" ]; then
    echo "NEW-WRITE ID CHECK FAILED: the new user got id ${POSTWRITE_ID}, and the pre-write maximum was ${PREWRITE_MAX_ID}"
    exit 1
fi
echo "the new row got a fresh id from the sequence: ${POSTWRITE_ID} (pre-write maximum ${PREWRITE_MAX_ID})"

POSTWRITE_FP=$(sha)
pg_dump -d rehearsal -f "$WORK/postwrites.dump"

# Restore the PRE-migration snapshot over the database.
db "DROP DATABASE rehearsal" >/dev/null
db "CREATE DATABASE rehearsal" >/dev/null
psql -d rehearsal -v ON_ERROR_STOP=1 -q -f "$WORK/pre-release.dump" >/dev/null
RESTORED_COUNT=$(psqlq "SELECT count(*) FROM users WHERE email LIKE 'rr-%'")
[ "$RESTORED_COUNT" = "3" ] && [ "$(sha)" = "$BEFORE_FP" ] || {
    echo "R2 restore did not return to the pre-release snapshot"; exit 1;
}
echo "R2: pre-migration snapshot restored — post-write row is GONE (point-in-time recovery)"

# The honest operational statement: to recover WITH the new writes you
# need a snapshot taken AFTER them. Prove that a post-write snapshot
# round-trips.
echo "== stage 7b: post-writes snapshot round-trip =="
db "DROP DATABASE rehearsal" >/dev/null
db "CREATE DATABASE rehearsal" >/dev/null
psql -d rehearsal -v ON_ERROR_STOP=1 -q -f "$WORK/postwrites.dump" >/dev/null
PW=$(psqlq "SELECT count(*) FROM users WHERE email LIKE 'rr-%'")
[ "$PW" = "4" ] && [ "$(sha)" = "$POSTWRITE_FP" ] || {
    echo "post-writes snapshot did not restore the expected content"; exit 1;
}
echo "post-writes snapshot restores WITH the new row ($PW users) — recovery-with-writes needs a post-write snapshot"

db "DROP DATABASE rehearsal" >/dev/null

echo
echo "REHEARSAL PASSED — artifact $CAND_SHA, sha256 $ARTIFACT_SHA256"
echo "stages: artifact-verify, boot+migrate (ledger clean), reconcile (content+relationships),"
echo "        negative-control (grade change caught), R1 snapshot recovery, R2 post-write semantics"
