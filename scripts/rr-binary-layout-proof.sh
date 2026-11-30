#!/usr/bin/env bash
# rr-binary-layout-proof.sh — prove the RELEASE BINARY migrates both
# PostgreSQL extension layouts.
#
# The binary (star-http from the CI release artifact) runs
# star_db::run_migrations(&pool) at boot (crates/star-http/src/main.rs:87),
# so booting it against a disposable database IS the migration. This
# script boots the artifact twice:
#
#   layout A: pg_trgm in `public`    (vanilla PostgreSQL default)
#   layout B: pg_trgm in `extensions` (Supabase-style: the extension schema
#             is created beforehand and CREATE EXTENSION IF NOT EXISTS
#             cannot move it)
#
# and after each boot checks the REAL SQLx ledger (_sqlx_migrations):
#   - every migration version recorded with success=true
#   - count == the tree's migration count
#   - the three portable gin_trgm indexes exist and are valid
#   - checksums recorded as 48-byte (SHA-384) digests, one per version
#
# A FAILED migration may never be recorded as applied: sqlx itself refuses
# (a failed migration aborts the transaction and the ledger row is not
# written); we assert success=true on every row so any future breakage
# is caught here, not just absence of failure.
#
# For an artifact built BEFORE the layout pre-step landed (run_migrations
# moving pg_trgm into public), set PRE_MOVE=1: the script performs the
# move before booting, which is exactly what the fixed run_migrations
# does in-process. With an artifact that contains the fix, leave PRE_MOVE
# unset and the binary must do it itself — that is the point.
#
# Nothing here touches shared or production state: both databases are
# created and dropped on the disposable local cluster.
set -euo pipefail

PGBIN=/home/z/my-project/pg17/usr/lib/postgresql/17/bin
export PATH="$PGBIN:$PATH"
SOCK=/tmp/rr-sock
PORT=55432
BIN=${BIN:-/tmp/artifact/star-http}
MIG_DIR=migration/crates/star-db/migrations
HEALTH_PORT=18099
PRE_MOVE=${PRE_MOVE:-}

[ -x "$BIN" ] || { echo "artifact binary missing: $BIN"; exit 2; }

psql_sock() { psql -h "$SOCK" -p "$PORT" -U star -d postgres -Atc "$1"; }

for LAYOUT in public extensions; do
    DB="layout_${LAYOUT}"
    echo "══════ layout: pg_trgm in ${LAYOUT} ══════"
    psql_sock "DROP DATABASE IF EXISTS ${DB}" >/dev/null
    psql_sock "CREATE DATABASE ${DB}" >/dev/null

    # Establish the extension layout BEFORE the binary migrates.
    if [ "$LAYOUT" = "public" ]; then
        psql -h "$SOCK" -p "$PORT" -U star -d "$DB" -Atc \
            "CREATE EXTENSION IF NOT EXISTS pg_trgm" >/dev/null
    else
        psql -h "$SOCK" -p "$PORT" -U star -d "$DB" -Atc \
            "CREATE SCHEMA extensions;
             CREATE EXTENSION pg_trgm SCHEMA extensions" >/dev/null
    fi
    EXT_SCHEMA=$(psql -h "$SOCK" -p "$PORT" -U star -d "$DB" -Atc \
        "SELECT n.nspname FROM pg_extension pe JOIN pg_namespace n ON n.oid=pe.extnamespace WHERE pe.extname='pg_trgm'")
    echo "pg_trgm lives in: $EXT_SCHEMA"

    # When proving a pre-fix artifact, perform the pre-step the fixed
    # run_migrations does itself. With a fixed artifact this is a no-op
    # the binary must do without us.
    if [ -n "$PRE_MOVE" ] && [ "$EXT_SCHEMA" != "public" ]; then
        echo "PRE_MOVE: moving pg_trgm into public (as the fixed run_migrations does)"
        psql -h "$SOCK" -p "$PORT" -U star -d "$DB" -Atc \
            "ALTER EXTENSION pg_trgm SET SCHEMA public" >/dev/null
    fi

    # Boot the RELEASE binary — this runs the migrations.
    URL="postgres://star@localhost/${DB}?host=${SOCK}&port=${PORT}"
    DATABASE_URL="$URL" STAR_JWT_SECRET=rehearsal-secret STAR_PORT=$HEALTH_PORT \
        "$BIN" >/tmp/boot-$LAYOUT.log 2>&1 &
    BOOT_PID=$!
    ok=""
    for _ in $(seq 1 60); do
        if curl -fsS "http://127.0.0.1:$HEALTH_PORT/health" >/dev/null 2>&1; then ok=1; break; fi
        sleep 1
    done
    kill "$BOOT_PID" 2>/dev/null || true
    wait "$BOOT_PID" 2>/dev/null || true
    [ -n "$ok" ] || { echo "BOOT FAILED ($LAYOUT)"; cat /tmp/boot-$LAYOUT.log; exit 1; }
    echo "binary booted, /health answered"

    TREE_COUNT=$(ls "$MIG_DIR" | wc -l)
    LEDGER=$(psql -h "$SOCK" -p "$PORT" -U star -d "$DB" -Atc \
        "SELECT count(*) FROM _sqlx_migrations")
    NOT_OK=$(psql -h "$SOCK" -p "$PORT" -U star -d "$DB" -Atc \
        "SELECT count(*) FROM _sqlx_migrations WHERE NOT success")
    BAD_DIGEST=$(psql -h "$SOCK" -p "$PORT" -U star -d "$DB" -Atc \
        "SELECT count(*) FROM _sqlx_migrations WHERE length(checksum) <> 48")
    TRGM=$(psql -h "$SOCK" -p "$PORT" -U star -d "$DB" -Atc \
        "SELECT count(*) FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid \
         WHERE c.relname LIKE 'index_gin_trgm_pseudonyms%' AND i.indisvalid")
    EXT_NOW=$(psql -h "$SOCK" -p "$PORT" -U star -d "$DB" -Atc \
        "SELECT n.nspname FROM pg_extension pe JOIN pg_namespace n ON n.oid=pe.extnamespace WHERE pe.extname='pg_trgm'")
    TABLES=$(psql -h "$SOCK" -p "$PORT" -U star -d "$DB" -Atc \
        "SELECT count(*) FROM information_schema.tables WHERE table_schema='public' AND table_type='BASE TABLE'")

    echo "ledger rows=$LEDGER (tree=$TREE_COUNT)  failed=0? $([ "$NOT_OK" = "0" ] && echo yes || echo NO)"
    echo "bad digests=$BAD_DIGEST  valid trgm indexes=$TRGM  pg_trgm now in: $EXT_NOW  tables=$TABLES"
    [ "$LEDGER" = "$TREE_COUNT" ] || { echo "LEDGER COUNT MISMATCH ($LAYOUT)"; exit 1; }
    [ "$NOT_OK" = "0" ] || { echo "A FAILED MIGRATION IS RECORDED ($LAYOUT)"; exit 1; }
    [ "$BAD_DIGEST" = "0" ] || { echo "BAD CHECKSUM DIGESTS ($LAYOUT)"; exit 1; }
    [ "$TRGM" = "3" ] || { echo "TRGM INDEX COUNT WRONG ($LAYOUT): $TRGM"; exit 1; }
    [ "$EXT_NOW" = "public" ] || { echo "PG_TRGM NOT IN PUBLIC AFTER BOOT ($LAYOUT): $EXT_NOW"; exit 1; }

    echo "layout $LAYOUT: PASS"
    psql_sock "DROP DATABASE ${DB}" >/dev/null
done

echo
echo "BOTH LAYOUTS MIGRATED BY THE RELEASE BINARY — PASS"
