#!/usr/bin/env bash
# Container-side boot for the disposable Canvas Rails oracle.
#
# Runs INSIDE the Canvas container that
# .github/workflows/rails-oracle-bootstrap.yml starts. The steps are the
# minimal ones the oracle needs, in order:
#
#   1. recreate the directories the image ships but a bind mount shadows
#   2. bundler-multilock plugin (Canvas' Gemfile requires it)
#   3. bundle install (versions pinned by the upstream Gemfile.lock)
#   4. db:migrate + no pending migrations
#   5. db:load_environment (encryption key, notifications, accounts)
#   6. seed the recorded fixture (tools/rails_oracle/seed_from_replay_seed.rb)
#   7. start Rails and WAIT on it, so this script stays PID 1 for as long as
#      the app serves requests
#
# The config the app boots with (config/database.yml, config/redis.yml) is
# generated before the container starts, from the pinned upstream examples
# and test-only values. This script never reads a real config file.
#
# Never prints a secret: the access tokens go to files with mode 0600 and are
# read only by the probe. Every step appends "step=<name> status=<state>" to
# /tmp/oracle/steps.log, which is the evidence the workflow archives.
set -uo pipefail

ORACLE_DIR=/tmp/oracle
# The port Canvas listens on inside the container. Not 80: see the note
# at the server step.
ORACLE_PORT="${ORACLE_PORT:-8080}"
STEPS="$ORACLE_DIR/steps.log"
mkdir -p "$ORACLE_DIR"
chmod 700 "$ORACLE_DIR"
: > "$STEPS"

log() { echo "[oracle] $*"; }

step_ok() { echo "step=$1 status=ok" >> "$STEPS"; }

# A failing step has to say WHY in the container's own stdout. The step logs
# live inside the container, and the container exits with this script, so a
# log that is only referenced by path is lost exactly when it is needed.
# The third argument, when given, is the log file to tail.
step_fail() {
  echo "step=$1 status=failed reason=$2" >> "$STEPS"
  log "FATAL $1: $2"
  if [ -n "${3:-}" ] && [ -f "$3" ]; then
    # The error message is at the TOP of the log and the stack trace is at
    # the bottom. Printing only the tail loses the message, which is the
    # one thing worth reading.
    log "----- head of $3 -----"
    head -n 25 "$3" 2>&1 | sed 's/^/[oracle] /'
    log "----- tail of $3 -----"
    tail -n 15 "$3" 2>&1 | sed 's/^/[oracle] /'
    log "----- end of $3 -----"
  fi
  log "----- steps so far -----"
  sed 's/^/[oracle] /' "$STEPS" 2>/dev/null || true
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
# before it can even migrate: "config/security.yml missing, see
# security.yml.example". The key is disposable and generated per run.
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
# printed. Canvas reads it from the environment in production.
if [ -z "${SECRET_KEY_BASE:-}" ]; then
  SECRET_KEY_BASE="$(head -c 64 /dev/urandom | base64 | tr -d '\n')"
  export SECRET_KEY_BASE
fi

step_ok "prepare"

# 2. bundler-multilock
bundle plugin list 2>/dev/null | grep -q bundler-multilock \
  || bundle plugin install bundler-multilock >"$ORACLE_DIR/plugin.log" 2>&1 \
  || step_fail "bundler-multilock" "plugin install failed" "$ORACLE_DIR/plugin.log"
step_ok "bundler-multilock"

# 3. dependencies
bundle install --jobs 4 --retry 3 >"$ORACLE_DIR/bundle.log" 2>&1 \
  || step_fail "bundle-install" "bundle install failed" "$ORACLE_DIR/bundle.log"
step_ok "bundle-install"

# 4. database. The names come from the config the workflow generated from the
# pinned upstream example; the host is the disposable container's name.
pg_user="$(sed -n 's/^[[:space:]]*username:[[:space:]]*//p' config/database.yml | head -1)"
pg_db="$(sed -n 's/^[[:space:]]*database:[[:space:]]*//p' config/database.yml | head -1)"
pg_user="${pg_user:-canvas_smoke}"
pg_db="${pg_db:-canvas_oracle_smoke}"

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

bundle exec rails db:migrate >"$ORACLE_DIR/migrate.log" 2>&1 \
  || step_fail "db-migrate" "db:migrate failed" "$ORACLE_DIR/migrate.log"
bundle exec rails db:abort_if_pending_migrations >"$ORACLE_DIR/pending.log" 2>&1 \
  || step_fail "db-pending" "pending migrations remain after db:migrate" "$ORACLE_DIR/pending.log"
step_ok "db-migrate"

# 5. environment
bundle exec rake db:load_environment >"$ORACLE_DIR/load_environment.log" 2>&1 \
  || step_fail "db-load-environment" "db:load_environment failed" "$ORACLE_DIR/load_environment.log"
step_ok "db-load-environment"

# 6. the recorded fixture. The seed is the one that replays
# migration/tools/parity/replay-seed.json, so the oracle and the Rust port
# are seeded from the same rows. The corpus is mounted read-only at /corpus.
REPLAY_SEED_PATH="${REPLAY_SEED_PATH:-/corpus/tools/parity/replay-seed.json}"
[ -f "$REPLAY_SEED_PATH" ] \
  || step_fail "seed" "the replay seed $REPLAY_SEED_PATH is not mounted"
REPLAY_SEED_PATH="$REPLAY_SEED_PATH" ORACLE_DIR="$ORACLE_DIR" \
  bundle exec rails runner /oracle/seed_from_replay_seed.rb >"$ORACLE_DIR/seed.log" 2>&1 \
  || step_fail "seed" "the seed script failed" "$ORACLE_DIR/seed.log"
[ -s "$ORACLE_DIR/token_actor" ] || step_fail "seed" "the actor token was not minted"
[ -s "$ORACLE_DIR/token_outsider" ] || step_fail "seed" "the denied actor token was not minted"
[ -s "$ORACLE_DIR/fixture.json" ] || step_fail "seed" "the seed did not write the fixture ids"
[ -s "$ORACLE_DIR/seed-summary.json" ] || step_fail "seed" "the seed did not write its summary"
step_ok "seed"

# 7. serve. This script stays PID 1 and waits on the Rails process it owns:
#    if this script exited here, the container would exit with it and the
#    app would die before the probe could run.
# A NON-DEFAULT port, on purpose. Canvas builds the absolute URLs it
# returns from the request's host and port, and Rails omits the port
# when it is the default for the scheme. The recording was made against
# a server on a non-default port, so its `calendar.ics` carries one
# ("http://127.0.0.1:[..]/feeds/calendars/..."). On port 80 the oracle
# would answer "http://127.0.0.1/feeds/..." and every absolute URL in
# the body would differ from the recording for a reason that has
# nothing to do with the port's behaviour.
bundle exec rails server -b 0.0.0.0 -p "$ORACLE_PORT" >"$ORACLE_DIR/server.log" 2>&1 &
RAILS_PID=$!
echo "$RAILS_PID" > "$ORACLE_DIR/server.pid"

shutdown() {
  log "terminating rails (pid $RAILS_PID)"
  kill -TERM "$RAILS_PID" 2>/dev/null || true
  wait "$RAILS_PID" 2>/dev/null || true
  exit 0
}
trap shutdown TERM INT

# 8. readiness: any HTTP answer proves Rails booted and routed.
ready=""
for _ in $(seq 1 150); do
  if ! kill -0 "$RAILS_PID" 2>/dev/null; then
    step_fail "rails-server" "the rails process exited during boot" "$ORACLE_DIR/server.log"
  fi
  # The status code alone. `curl ... || echo 000` APPENDS a second 000 to
  # the one curl already printed, so a failed request produced "000000" --
  # which is not "000", so the readiness check passed on a server that was
  # never up. An empty answer is the failure.
  ready="$(curl -sS -o /dev/null -w '%{http_code}' --max-time 5 "http://127.0.0.1:$ORACLE_PORT/api/v1/courses" 2>/dev/null)"
  [ -z "$ready" ] && ready=000
  [ "$ready" != "000" ] && break
  sleep 4
done
[ -n "$ready" ] && [ "$ready" != "000" ] || step_fail "rails-ready" "no HTTP answer from loopback" "$ORACLE_DIR/server.log"
echo "step=rails-ready status=ok http=$ready" >> "$STEPS"
touch "$ORACLE_DIR/boot.done"
log "boot finished (http=$ready); rails pid $RAILS_PID stays alive"

# 9. stay alive for the probe. `wait` returns when Rails exits, when the
#    container is stopped, or on a trapped signal.
wait "$RAILS_PID"
exit_code=$?
echo "step=rails-exit status=exited code=$exit_code" >> "$STEPS"
log "rails exited with code $exit_code"
exit "$exit_code"
