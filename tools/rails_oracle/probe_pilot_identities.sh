#!/bin/bash
# Probe the API as each of the pilot's identities and write the answers down.
#
# Why: the pilot's identities are compared with what CANVAS answers for
# them. The access tokens live inside this container and never leave it, so
# the probes run here; what comes out is the ANSWERS — a status and a body,
# no credential — and the comparison against the committed recording
# happens outside.
#
# The answers go to $ORACLE_DIR/pilot_cases.json, one entry per identity:
#
#     {"pilot": {"status": 200, "body": [...]}, "student": {...}, ...}
set -euo pipefail

ORACLE_DIR="${ORACLE_DIR:-/tmp/oracle}"
BASE="http://127.0.0.1:${ORACLE_PORT:-8080}"
PATH_ON_CANVAS="/api/v1/courses"

mkdir -p "$ORACLE_DIR"

# The identities, and the file each one's bearer is in. The pilot is the
# actor the corpus was recorded with; the student and the observer are the
# identities the pilot could be widened to.
IDENTITIES="pilot:token_actor student:token_student observer:token_observer"

first=1
printf '{\n' > "$ORACLE_DIR/pilot_cases.json"
for entry in $IDENTITIES; do
  identity="${entry%%:*}"
  token_file="$ORACLE_DIR/${entry##*:}"
  if [ ! -s "$token_file" ]; then
    echo "the $identity bearer is missing: $token_file" >&2
    exit 1
  fi
  body_file="$ORACLE_DIR/pilot_${identity}.json"
  status="$(curl -sS -o "$body_file" -w '%{http_code}' \
    -H "Authorization: Bearer $(cat "$token_file")" \
    "$BASE$PATH_ON_CANVAS")"
  if [ "$first" -eq 0 ]; then
    printf ',\n' >> "$ORACLE_DIR/pilot_cases.json"
  fi
  first=0
  # The body is embedded as JSON: the tool reads it back with a parser, so
  # a body that is not JSON fails the check instead of passing it.
  printf '  "%s": {"status": %s, "body": ' "$identity" "$status" \
    >> "$ORACLE_DIR/pilot_cases.json"
  if python3 -c 'import json,sys; json.load(open(sys.argv[1]))' "$body_file" 2>/dev/null; then
    cat "$body_file" >> "$ORACLE_DIR/pilot_cases.json"
  else
    printf 'null' >> "$ORACLE_DIR/pilot_cases.json"
  fi
  printf '}' >> "$ORACLE_DIR/pilot_cases.json"
  echo "probed $identity: status $status"
done
printf '\n}\n' >> "$ORACLE_DIR/pilot_cases.json"

echo "the answers are in $ORACLE_DIR/pilot_cases.json"
