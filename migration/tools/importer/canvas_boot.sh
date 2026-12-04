#!/usr/bin/env bash
# Container-side boot for the disposable Canvas of the data-recovery lane.
#
# Runs INSIDE the Canvas container that
# .github/workflows/data-recovery.yml starts. It is the same boot the Rails
# oracle performs -- the directories the image ships but a bind mount
# shadows, the bundler-multilock plugin, bundle install, db:migrate,
# db:load_environment -- and two differences:
#
#   * it seeds the data path's own fixture (tools/importer/canvas_seed.rb:
#     two tenants, real attachment bytes) instead of the recorded parity
#     fixture, because the lane needs a Canvas with two tenants and bytes
#     it can assert a digest over;
#   * it does not start a Rails server. The lane reads the Canvas database
#     directly (that is the extraction path) and drives Canvas' own models
#     through `rails runner`, so a serving process would only cost time.
#
# The config the app boots with (config/database.yml, config/redis.yml) is
# generated before the container starts, from the pinned upstream examples
# and test-only values. This script never reads a real config file.
#
# Never prints a secret: the secret key is written to a file with mode 0600
# and is read only by the wrapper that runs `rails runner`. Every step
# appends "step=<name> status=<state>" to /tmp/recovery/steps.log, which is
# the evidence the workflow prints.
set -uo pipefail

RECOVERY_DIR=/tmp/recovery
STEPS="$RECOVERY_DIR/steps.log"
SECRET_FILE="$RECOVERY_DIR/secret_key_base"
mkdir -p "$RECOVERY_DIR"
chmod 700 "$RECOVERY_DIR"
: > "$STEPS"

log() { echo "[recovery] $*"; }

step_ok() { echo "step=$1 status=ok" >> "$STEPS"; }

step_fail() {
  echo "step=$1 status=failed reason=$2" >> "$STEPS"
  log "FATAL $1: $2"
  if [ -n "${3:-}" ] && [ -f "$3" ]; then
    log "----- head of $3 -----"
    head -n 25 "$3" 2>&1 | sed 's/^/[recovery] /'
    log "----- tail of $3 -----"
    tail -n 15 "$3" 2>&1 | sed 's/^/[recovery] /'
    log "----- end of $3 -----"
  fi
  log "----- steps so far -----"
  sed 's/^/[recovery] /' "$STEPS" 2>/dev/null || true
  log "----- end of steps -----"
  exit 1
}

cd /usr/src/app || step_fail "cd" "cannot enter /usr/src/app"

# 1. the upstream image creates these; the source bind mount shadows them.
mkdir -p .yardoc app/stylesheets/brandable_css_brands app/views/info \
  config/locales/generated log node_modules packages/js-utils/es \
  packages/js-utils/lib packages/js-utils/node_modules pacts public/dist \
  public/javascripts/translations reports tmp \
  || step_fail "prepare" "cannot create the image directories"

# The brand-CSS migrations call image_path, which aborts unless a rev
# manifest exists. An empty manifest is enough for API reads.
if [ ! -f public/dist/rev-manifest.json ]; then
  echo '{}' > public/dist/rev-manifest.json || step_fail "prepare" "cannot write rev-manifest"
fi

# Canvas' security initializer reads config/security.yml. Upstream ships it
# as an example and gitignores the real one, so without it the app aborts
# before it can even migrate. The key is disposable and generated per run.
if [ ! -f config/security.yml ]; then
  {
    echo "production:"
    echo "  encryption_key: $(head -c 48 /dev/urandom | base64 | tr -d '\n=')"
    echo "  jwt_encryption_keys:"
    echo "    - $(head -c 48 /dev/urandom | base64 | tr -d '\n=')"
    echo "  lti_iss: http://localhost"
  } > config/security.yml || step_fail "prepare" "cannot write config/security.yml"
  chmod 600 config/security.yml || step_fail "prepare" "cannot chmod config/security.yml"
fi

# Canvas' Gemfile needs the bundler-multilock plugin, and db:load_environment
# needs a domain. Both are disposable, local, and contain no credential.
printf 'production:\n  domain: "localhost"\n  ssl: false\n' > config/domain.yml \
  || step_fail "prepare" "cannot write config/domain.yml"

# A per-run secret key: generated in the container, never in the repo, never
# printed. It is written to a file so that the `rails runner` calls the
# workflow makes later read the SAME key: a second key would make Canvas
# refuse to decrypt what it encrypted.
if [ -z "${SECRET_KEY_BASE:-}" ]; then
  SECRET_KEY_BASE="$(head -c 64 /dev/urandom | base64 | tr -d '\n')"
  export SECRET_KEY_BASE
fi
printf '%s' "$SECRET_KEY_BASE" > "$SECRET_FILE" \
  || step_fail "prepare" "cannot write the secret key file"
chmod 600 "$SECRET_FILE" || step_fail "prepare" "cannot chmod the secret key file"

step_ok "prepare"

# 2. bundler-multilock
bundle plugin list 2>/dev/null | grep -q bundler-multilock \
  || bundle plugin install bundler-multilock >"$RECOVERY_DIR/plugin.log" 2>&1 \
  || step_fail "bundler-multilock" "plugin install failed" "$RECOVERY_DIR/plugin.log"
step_ok "bundler-multilock"

# 3. dependencies
bundle install --jobs 4 --retry 3 >"$RECOVERY_DIR/bundle.log" 2>&1 \
  || step_fail "bundle-install" "bundle install failed" "$RECOVERY_DIR/bundle.log"
step_ok "bundle-install"

# 4. database. The names come from the config the workflow generated from
# the pinned upstream example; the host is the disposable container's name.
pg_user="$(sed -n 's/^[[:space:]]*username:[[:space:]]*//p' config/database.yml | head -1)"
pg_db="$(sed -n 's/^[[:space:]]*database:[[:space:]]*//p' config/database.yml | head -1)"
pg_user="${pg_user:-canvas_recovery}"
pg_db="${pg_db:-canvas_recovery}"

# The image may not ship the PostgreSQL client tools, so a TCP connection to
# the port is the fallback: it is enough to know the server accepts
# connections before the migrations run.
postgres_ready() {
  if command -v pg_isready >/dev/null 2>&1; then
    pg_isready -h postgres -U "$pg_user" -d "$pg_db" >/dev/null 2>&1
    return $?
  fi
  (exec 3<>"/dev/tcp/postgres/5432") 2>/dev/null
}

for _ in $(seq 1 90); do
  postgres_ready && break
  sleep 2
done
postgres_ready || step_fail "postgres-ready" "postgres never became ready"

bundle exec rails db:migrate >"$RECOVERY_DIR/migrate.log" 2>&1 \
  || step_fail "db-migrate" "db:migrate failed" "$RECOVERY_DIR/migrate.log"
bundle exec rails db:abort_if_pending_migrations >"$RECOVERY_DIR/pending.log" 2>&1 \
  || step_fail "db-pending" "pending migrations remain after db:migrate" "$RECOVERY_DIR/pending.log"
step_ok "db-migrate"

# 5. environment
bundle exec rake db:load_environment >"$RECOVERY_DIR/load_environment.log" 2>&1 \
  || step_fail "db-load-environment" "db:load_environment failed" "$RECOVERY_DIR/load_environment.log"
step_ok "db-load-environment"

# 6. the data path's fixture: two tenants, and real attachment bytes.
RECOVERY_OUT_DIR="${RECOVERY_OUT_DIR:-/recovery-out}" \
RECOVERY_SEED_DIR="${RECOVERY_SEED_DIR:-/recovery-out/seed}" \
  bundle exec rails runner /recovery/canvas_seed.rb >"$RECOVERY_DIR/seed.log" 2>&1 \
  || step_fail "seed" "the seed script failed" "$RECOVERY_DIR/seed.log"
[ -s "$RECOVERY_OUT_DIR/seed-summary.json" ] \
  || step_fail "seed" "the seed did not write its summary"
step_ok "seed"

# 7. the boot is done. The container stays alive: the lane runs the mutation
# and the extraction against it afterwards.
touch "$RECOVERY_DIR/boot.done"
log "boot finished; the container stays alive for the lane"

shutdown() {
  log "terminating"
  exit 0
}
trap shutdown TERM INT

while true; do
  sleep 3600 &
  wait $!
done
