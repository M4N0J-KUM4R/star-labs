#!/usr/bin/env bash
# Prove the exact release binary migrates both pg_trgm extension layouts.
# DATABASE_URL must point to a disposable local PostgreSQL service. This
# script rejects non-loopback hosts and creates only uniquely named test DBs.
# It deliberately has no PRE_MOVE path: the binary must perform its own boot
# migration preparation before the embedded SQLx migrations run.
#
# When WORKER_BIN is set, the packaged worker binary is proved to START
# against the same disposable database: it re-checks the applied migrations
# and polls an empty queue until the proof stops it. Packaging only — the
# worker is not run against any shared or production data here.
set -euo pipefail

BIN=${BIN:-migration/target/release/star-http}
MIG_DIR=${MIG_DIR:-migration/crates/star-db/migrations}
DATABASE_URL=${DATABASE_URL:?DATABASE_URL must target disposable local PostgreSQL}
STAR_JWT_SECRET=${STAR_JWT_SECRET:-release-proof-test-secret}
HEALTH_PORT=${HEALTH_PORT:-18099}

[ -z "${PRE_MOVE:-}" ] || {
    echo "PRE_MOVE is unsupported: the release binary must move pg_trgm itself" >&2
    exit 2
}
[ -x "$BIN" ] || { echo "release artifact binary missing or not executable: $BIN" >&2; exit 2; }
[ -d "$MIG_DIR" ] || { echo "migration directory missing: $MIG_DIR" >&2; exit 2; }
command -v psql >/dev/null || { echo "psql is required" >&2; exit 2; }
command -v curl >/dev/null || { echo "curl is required" >&2; exit 2; }

# The proof is permitted only against a loopback PostgreSQL service. This
# guard is intentionally independent of the DB name or caller's intent.
python3 - "$DATABASE_URL" <<'PY'
import ipaddress
import sys
from urllib.parse import parse_qs, urlsplit

parts = urlsplit(sys.argv[1])
host = parts.hostname
if parts.scheme not in {"postgres", "postgresql"} or (
    parse_qs(parts.query, keep_blank_values=True).keys() & {"host", "hostaddr", "service"}
):
    raise SystemExit("DATABASE_URL must be a local PostgreSQL URL without a host or service override")
try:
    local = host in {"localhost", "localhost.localdomain"} or ipaddress.ip_address(host).is_loopback
except (TypeError, ValueError):
    local = False
if not local:
    raise SystemExit(f"refusing non-loopback DATABASE_URL host: {host!r}")
PY

db_url() {
    python3 - "$DATABASE_URL" "$1" <<'PY'
import sys
from urllib.parse import quote, urlsplit, urlunsplit

parts = urlsplit(sys.argv[1])
print(urlunsplit((parts.scheme, parts.netloc, "/" + quote(sys.argv[2], safe=""), parts.query, "")))
PY
}

unset PGSERVICE PGSERVICEFILE PGHOSTADDR
RUN_SUFFIX="${GITHUB_RUN_ID:-$$}_${GITHUB_RUN_ATTEMPT:-1}_$RANDOM"
[[ "$RUN_SUFFIX" =~ ^[0-9]+_[0-9]+_[0-9]+$ ]] || { echo "invalid run suffix" >&2; exit 2; }
ADMIN_URL=$(db_url postgres)
DBS=("layout_public_${RUN_SUFFIX}" "layout_extensions_${RUN_SUFFIX}")
PIDS=()
CREATED_DBS=()

cleanup() {
    for pid in "${PIDS[@]:-}"; do
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    done
    for db in "${CREATED_DBS[@]}"; do
        psql "$ADMIN_URL" -v ON_ERROR_STOP=1 -q -c \
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '${db}' AND pid <> pg_backend_pid()" \
            >/dev/null 2>&1 || true
        psql "$ADMIN_URL" -v ON_ERROR_STOP=1 -q -c "DROP DATABASE IF EXISTS \"${db}\"" >/dev/null 2>&1 || true
    done
}
trap cleanup EXIT

for layout in public extensions; do
    if [ "$layout" = public ]; then db=${DBS[0]}; else db=${DBS[1]}; fi
    TARGET_URL=$(db_url "$db")
    echo "══════ release binary / pg_trgm in ${layout} ══════"
    psql "$ADMIN_URL" -v ON_ERROR_STOP=1 -q -c "CREATE DATABASE \"${db}\""
    CREATED_DBS+=("$db")

    # Establish the extension layout before the binary starts. No schema or
    # extension in the configured fixture database is touched.
    if [ "$layout" = public ]; then
        psql "$TARGET_URL" -v ON_ERROR_STOP=1 -q -c "CREATE EXTENSION pg_trgm SCHEMA public"
    else
        psql "$TARGET_URL" -v ON_ERROR_STOP=1 -q -c \
            "CREATE SCHEMA extensions; CREATE EXTENSION pg_trgm SCHEMA extensions"
    fi
    EXT_BEFORE=$(psql "$TARGET_URL" -v ON_ERROR_STOP=1 -Atc \
        "SELECT n.nspname FROM pg_extension pe JOIN pg_namespace n ON n.oid=pe.extnamespace WHERE pe.extname='pg_trgm'")
    expected=$layout
    [ "$EXT_BEFORE" = "$expected" ] || {
        echo "fixture layout mismatch: expected $expected, found $EXT_BEFORE" >&2
        exit 1
    }

    port=$HEALTH_PORT
    DATABASE_URL="$TARGET_URL" STAR_JWT_SECRET="$STAR_JWT_SECRET" STAR_PORT="$port" \
        "$BIN" >"/tmp/rr-boot-${layout}-${RUN_SUFFIX}.log" 2>&1 &
    pid=$!
    PIDS+=("$pid")
    ok=
    for _ in $(seq 1 90); do
        if curl -fsS "http://127.0.0.1:$port/health" >/dev/null 2>&1; then ok=1; break; fi
        if ! kill -0 "$pid" 2>/dev/null; then break; fi
        sleep 1
    done
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    PIDS=()
    [ -n "$ok" ] || {
        echo "release binary boot failed ($layout)" >&2
        cat "/tmp/rr-boot-${layout}-${RUN_SUFFIX}.log" >&2
        exit 1
    }
    echo "release binary booted and /health answered"

    ROWS=$(psql "$TARGET_URL" -v ON_ERROR_STOP=1 -Atc \
        "SELECT version || '|' || encode(checksum, 'hex') || '|' || CASE WHEN success THEN 't' ELSE 'f' END FROM _sqlx_migrations ORDER BY version")
    RR_LEDGER_ROWS="$ROWS" python3 - "$MIG_DIR" <<'PY'
import hashlib
import os
import pathlib
import sys

migrations = {}
for path in pathlib.Path(sys.argv[1]).glob("*.sql"):
    prefix = path.name.split("_", 1)[0]
    if prefix.isdigit():
        migrations[int(prefix)] = hashlib.sha384(path.read_bytes()).hexdigest()

# stdin carries the live SQLx ledger rows; compare exact versions, checksums,
# and success flags, not only the row count.
rows = []
for line in os.environ.get("RR_LEDGER_ROWS", "").splitlines():
    if line.strip():
        version, checksum, success = line.rstrip("\n").split("|", 2)
        rows.append((int(version), checksum, success))
expected_versions = sorted(migrations)
actual_versions = [version for version, _, _ in rows]
if actual_versions != expected_versions:
    raise SystemExit(f"ledger versions differ: expected {len(expected_versions)} rows, got {actual_versions[:8]}…")
for version, checksum, success in rows:
    if success != "t":
        raise SystemExit(f"migration {version} is marked unsuccessful")
    if checksum != migrations[version]:
        raise SystemExit(f"migration {version} checksum differs from the source tree")
print(f"SQLx ledger: {len(rows)} exact versions, successful, SHA-384 checksums match")
PY

    EXT_AFTER=$(psql "$TARGET_URL" -v ON_ERROR_STOP=1 -Atc \
        "SELECT n.nspname FROM pg_extension pe JOIN pg_namespace n ON n.oid=pe.extnamespace WHERE pe.extname='pg_trgm'")
    TRGM=$(psql "$TARGET_URL" -v ON_ERROR_STOP=1 -Atc \
        "SELECT count(*) FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relname LIKE 'index_gin_trgm_pseudonyms%' AND i.indisvalid")
    [ "$EXT_AFTER" = public ] || { echo "binary did not move pg_trgm to public: $EXT_AFTER" >&2; exit 1; }
    [ "$TRGM" = 3 ] || { echo "expected 3 valid public trigram indexes, found $TRGM" >&2; exit 1; }
    echo "pg_trgm moved to public; three valid trigram indexes present"

    # ------------------------------------------------------------------
    # Worker binary startup (packaging proof). Optional: only runs when
    # WORKER_BIN is set. The worker starts against THIS disposable
    # database — it re-checks the applied migrations and then polls an
    # empty queue. It never reaches the job service database or any
    # shared data, and the proof ends at "worker started".
    # ------------------------------------------------------------------
    if [ -n "${WORKER_BIN:-}" ]; then
        echo "══════ worker binary startup ══════"
        [ -x "$WORKER_BIN" ] || {
            echo "worker artifact binary missing or not executable: $WORKER_BIN" >&2; exit 2; }
        worker_log="/tmp/rr-worker-${layout}-${RUN_SUFFIX}.log"
        DATABASE_URL="$TARGET_URL" STAR_JWT_SECRET="$STAR_JWT_SECRET" \
            "$WORKER_BIN" >"$worker_log" 2>&1 &
        worker_pid=$!
        PIDS+=("$worker_pid")
        started=
        for _ in $(seq 1 30); do
            if grep -q "worker started" "$worker_log" 2>/dev/null; then started=1; break; fi
            if ! kill -0 "$worker_pid" 2>/dev/null; then break; fi
            sleep 1
        done
        kill -TERM "$worker_pid" 2>/dev/null || true
        wait "$worker_pid" 2>/dev/null || true
        PIDS=()
        [ -n "$started" ] || {
            echo "worker binary did not start ($layout)" >&2
            cat "$worker_log" >&2
            exit 1; }
        echo "worker binary started against the disposable database and stopped on SIGTERM"
    fi

    echo "layout $layout: PASS"
done

echo "BOTH EXTENSION LAYOUTS MIGRATED BY THE RELEASE BINARY — PASS"
