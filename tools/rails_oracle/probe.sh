#!/usr/bin/env bash
# The API probes for the disposable Canvas oracle.
#
# Runs INSIDE the Canvas container, so the access tokens never leave it and
# never appear in a workflow log. The probes answer one question: does the
# pinned Canvas, seeded from the recorded fixture, answer the recorded
# request the way the recording says it did?
#
# The assertions:
#
#   * an anonymous GET /api/v1/courses is refused (401). An unauthenticated
#     answer would mean the route is not guarded.
#   * the actor's GET /api/v1/courses is 200 and its body matches the
#     recorded case: the same keys, the same values, the same order.
#   * the actor's listing contains the seeded course.
#   * a DENIED read on the LISTING route: a second actor with no enrollment in
#     the course does not see it. The listing route is enrollment-backed on
#     both sides, so this is the denial that matters for the pilot route.
#   * the same denied actor does not get the course on the show route either
#     (recorded, and reported, but not a failure on its own: the pilot route
#     is the listing).
#
# Every failure is written to /tmp/oracle/steps.log with the reason, and the
# reason is printed. The evidence file holds status codes, counts, booleans
# and the fixture ids. It holds no response body, no token and no student
# data: the body comparison reports the paths that differ, never the values.
set -uo pipefail

ORACLE_DIR=/tmp/oracle
CORPUS_DIR="${CORPUS_DIR:-/corpus}"
# The same port the app listens on, and NOT the default 80: Canvas
# builds its absolute URLs from the request's host and port, and Rails
# leaves the port out when it is the default for the scheme.
BASE="http://127.0.0.1:${ORACLE_PORT:-8080}"
STEPS="$ORACLE_DIR/steps.log"
CASE_FILE="$CORPUS_DIR/courses-get-courses.toml"

log() { echo "[oracle] $*"; }

fail() {
  echo "step=probe status=failed reason=$1" >> "$STEPS"
  log "FATAL probe: $1"
  # The probe's own output lives in a file inside the container, and the
  # container exits with this script. A failure that says only "the
  # evidence could not be written" is a failure that says nothing, so the
  # output is printed with it.
  for log_file in evidence.log body-verdict.log; do
    if [ -f "$ORACLE_DIR/$log_file" ]; then
      log "----- $log_file -----"
      tail -n 25 "$ORACLE_DIR/$log_file" 2>&1 | sed 's/^/[oracle] /'
      log "----- end of $log_file -----"
    fi
  done
  exit 1
}

[ -s "$ORACLE_DIR/token_actor" ] || fail "the actor token was not minted"
[ -s "$ORACLE_DIR/token_outsider" ] || fail "the denied actor token was not minted"
[ -s "$ORACLE_DIR/fixture.json" ] || fail "the seed did not write the fixture ids"
[ -f "$CASE_FILE" ] || fail "the recorded case $CASE_FILE is not mounted"

actor_token="$(cat "$ORACLE_DIR/token_actor")"
outsider_token="$(cat "$ORACLE_DIR/token_outsider")"
course_id="$(ruby -rjson -e 'print JSON.parse(File.read(ARGV[0]))["course_id"]' "$ORACLE_DIR/fixture.json")"

# The bodies stay inside the container: they are the application's data.
anonymous_status="$(curl -sS -o "$ORACLE_DIR/anonymous.json" -w '%{http_code}' \
  "$BASE/api/v1/courses")"
actor_status="$(curl -sS -o "$ORACLE_DIR/actor_courses.json" -w '%{http_code}' \
  -H "Authorization: Bearer ${actor_token}" "$BASE/api/v1/courses")"
denied_status="$(curl -sS -o "$ORACLE_DIR/denied_courses.json" -w '%{http_code}' \
  -H "Authorization: Bearer ${outsider_token}" "$BASE/api/v1/courses")"
denied_show_status="$(curl -sS -o "$ORACLE_DIR/denied_course.json" -w '%{http_code}' \
  -H "Authorization: Bearer ${outsider_token}" "$BASE/api/v1/courses/${course_id}")"

printf '%s %s %s %s\n' "$anonymous_status" "$actor_status" "$denied_status" \
  "$denied_show_status" > "$ORACLE_DIR/statuses.txt"

# The body comparison: the same keys, the same values, the same order.
ruby /oracle/compare_recorded_body.rb --case "$CASE_FILE" \
  --body "$ORACLE_DIR/actor_courses.json" \
  --out "$ORACLE_DIR/body-verdict.json" > "$ORACLE_DIR/body-verdict.log" 2>&1
body_verdict_status=$?
printf '%s\n' "$body_verdict_status" > "$ORACLE_DIR/body-verdict.status"

# The evidence: status codes, counts, booleans and the fixture ids.
ruby -rjson -e '
  require "json"
  dir = ARGV[0]
  statuses = File.read(File.join(dir, "statuses.txt")).split.map(&:to_i)
  fixture = JSON.parse(File.read(File.join(dir, "fixture.json")))
  verdict_path = File.join(dir, "body-verdict.json")
  # The comparison writes its verdict only when it ran to the end. A
  # missing verdict is a finding, not a reason to lose the evidence that
  # IS there -- the statuses and the counts still have to be reported.
  verdict = File.exist?(verdict_path) ? JSON.parse(File.read(verdict_path)) : nil

  def courses_of(path)
    return nil unless File.exist?(path)
    body = JSON.parse(File.read(path))
    body.is_a?(Array) ? body : nil
  rescue JSON::ParserError
    nil
  end

  actor_courses = courses_of(File.join(dir, "actor_courses.json"))
  denied_courses = courses_of(File.join(dir, "denied_courses.json"))
  course_id = fixture["course_id"]

  saw_course = actor_courses.is_a?(Array) && actor_courses.any? { |c| c.is_a?(Hash) && c["id"] == course_id }
  denied_saw_course = denied_courses.is_a?(Array) && denied_courses.any? { |c| c.is_a?(Hash) && c["id"] == course_id }

  evidence = {
    "anonymous_courses_status" => statuses[0],
    "actor_courses_status" => statuses[1],
    "denied_courses_status" => statuses[2],
    "denied_course_show_status" => statuses[3],
    "actor_course_count" => actor_courses.is_a?(Array) ? actor_courses.length : nil,
    "denied_course_count" => denied_courses.is_a?(Array) ? denied_courses.length : nil,
    "actor_saw_seeded_course" => saw_course,
    "denied_saw_seeded_course" => denied_saw_course,
    "actor_body_matches_recorded" => verdict && verdict["matches"],
    "actor_body_difference_count" => verdict && verdict["difference_count"],
    "actor_body_differences" => verdict && verdict["differences"],
    "recorded_status" => verdict && verdict["recorded_status"],
    "body_verdict_present" => !verdict.nil?,
    "fixture" => fixture,
  }
  File.write(File.join(dir, "evidence.json"), JSON.pretty_generate(evidence) + "\n")
  puts JSON.generate(evidence.reject { |key, _| key == "actor_body_differences" })
' "$ORACLE_DIR" > "$ORACLE_DIR/evidence.log" 2>&1 || fail "the evidence could not be written"

cat "$ORACLE_DIR/evidence.log"

# The assertions.
[ "$anonymous_status" = "401" ] || fail "anonymous GET /api/v1/courses answered $anonymous_status, expected 401"
[ "$actor_status" = "200" ] || fail "the actor's GET /api/v1/courses answered $actor_status, expected 200"
[ "$body_verdict_status" = "0" ] || {
  reason="$(ruby -rjson -e 'print JSON.parse(File.read(ARGV[0]))["differences"].join("; ")' "$ORACLE_DIR/body-verdict.json" 2>/dev/null)"
  fail "the actor's body does not match the recorded case: ${reason:-unreadable difference list}"
}

actor_saw="$(ruby -rjson -e 'print JSON.parse(File.read(ARGV[0]))["actor_saw_seeded_course"]' "$ORACLE_DIR/evidence.json")"
[ "$actor_saw" = "true" ] || fail "the actor's listing does not contain the seeded course"

denied_saw="$(ruby -rjson -e 'print JSON.parse(File.read(ARGV[0]))["denied_saw_seeded_course"]' "$ORACLE_DIR/evidence.json")"
[ "$denied_saw" = "false" ] || fail "the denied actor's listing contains the course it has no enrollment in"

echo "step=probe status=ok anonymous=401 actor=200 denied=${denied_status} denied_show=${denied_show_status}" >> "$STEPS"
log "probe finished: the oracle answers the recorded case"
exit 0
