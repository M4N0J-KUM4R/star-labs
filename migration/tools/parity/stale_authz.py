#!/usr/bin/env python3
"""Prove the stale-authorization fallback, live on both sides.

Canvas resolves the caller from an `access_tokens` ROW, not from a token's
contents (`docs/knowledge/traps/canvas-access-token-auth-model.md`). Three
states of that row have their own answers, and each one has its own
envelope:

| the row | Canvas' answer |
|---|---|
| `permanent_expires_at` in the past | 401 `{"errors":[{"message":"Expired access token.","expired_at":"<iso8601>"}]}` |
| `workflow_state = 'deleted'` | 401 `{"errors":[{"message":"Revoked access token."}]}` |
| no row at all | 401 `{"errors":[{"message":"Invalid access token."}]}` |

The envelopes are Canvas' own (`app/controllers/application_controller.rb:2296-2305`)
and the states are checked in Canvas' order (`lib/authentication_methods.rb:155-157`):
EXPIRED first, then REVOKED, then "is this row usable at all". So a token that
is both expired and revoked answers as EXPIRED, and a token that is merely
OLD but still active answers 200 -- a stale token is not a refused token.

`spec/apis/auth_spec.rb:750-780` is Canvas' own statement of the same three
answers, and this tool measures the port against the live pinned Canvas, not
against that spec.

THE TWO SIDES ARE SEEDED WITH THE SAME BEARER STRINGS AND DIFFERENT KEYS.
Each side hashes the bearer with its OWN key -- Canvas with
`Canvas::Security.encryption_key` (`app/models/access_token.rb:176-180`), the
port with its app secret -- so the same bearer string names a row on both
sides without either side's key ever leaving it. The rows are written with
plain SQL; nothing is minted through `rails runner` and no application log is
read.

NOTHING SENSITIVE IS PUBLISHED. The bearers are per-run disposable strings;
the report names the STATE and the answer, never the bearer, never the
hashes, never the keys, never the endpoints.

Usage:
    stale_authz.py seed --rails-psql-command "docker exec postgres psql ... -c {sql}" \
        --rails-encryption-key-file /tmp/oracle.key --port-dsn "$DATABASE_URL" \
        --out perf/stale-authz-seed.json
    stale_authz.py compare --case rust/app-cases/http/courses-get-courses.toml \
        --url http://127.0.0.1:8099 --token "$STAR_REPLAY_TOKEN" \
        --rails-url "$ORACLE_BASE_URL" --rails-token-file /tmp/oracle.token \
        --seed-report perf/stale-authz-seed.json --out perf/stale-authz.json
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import os
import shlex
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import equivalence_check as eq  # noqa: E402

# The three answers Canvas renders, and the two it does not refuse.
#
# The messages are Canvas' own strings
# (`app/controllers/application_controller.rb:2297-2303`) and the states are
# the ones `lib/authentication_methods.rb:155-157` raises them for.
EXPECTED = {
    "expired": {
        "status": 401,
        "message": "Expired access token.",
        "carries_expired_at": True,
        "canvas_citation":
            "canvas-src/lib/authentication_methods.rb:155 "
            "(raise ExpiredAccessTokenError if @access_token&.expired?) and "
            "canvas-src/app/controllers/application_controller.rb:2301-2303 "
            "({errors:[{message:'Expired access token.', expired_at: "
            "permanent_expires_at}]})",
    },
    "revoked": {
        "status": 401,
        "message": "Revoked access token.",
        "carries_expired_at": False,
        "canvas_citation":
            "canvas-src/lib/authentication_methods.rb:156 "
            "(raise RevokedAccessTokenError if @access_token&.deleted?) and "
            "canvas-src/app/controllers/application_controller.rb:2297-2299 "
            "({errors:[{message:'Revoked access token.'}]})",
    },
    "missing": {
        "status": 401,
        "message": "Invalid access token.",
        "carries_expired_at": False,
        "canvas_citation":
            "canvas-src/lib/authentication_methods.rb:157 "
            "(raise AccessTokenError unless @access_token&.usable?) and "
            "canvas-src/app/controllers/application_controller.rb:2304-2305 "
            "({errors:[{message:'Invalid access token.'}]}) -- no row names "
            "the bearer at all, so it is not expired and not revoked either",
    },
}

# The control: a token whose row is OLD but still active and unexpired. It
# must answer 200 -- "never 401 for a token that is merely stale but still
# valid".
STALE_BUT_VALID = {
    "status": 200,
    "message": None,
    "carries_expired_at": False,
    "canvas_citation":
        "canvas-src/app/models/access_token.rb:238-247 (usable? -- an old "
        "row with no permanent_expires_at is still usable) so the request "
        "is answered normally",
}

# The instant the expired row carries. It is a FIXED moment in the past, so
# the two sides' `expired_at` values are comparable, and so the run is
# reproducible.
EXPIRED_AT = "2026-01-01T00:00:00Z"


def hashed_token(token: str, secret: str) -> str:
    """Canvas' `Canvas::Security.hmac_sha1` (gems/canvas_security).

    The port keys the same hash with its one app secret
    (`migration/crates/star-auth/src/access_token.rs:49-59`).
    """
    return hmac.new(
        secret.encode("utf-8"), token.encode("utf-8"), hashlib.sha1
    ).hexdigest()


def token_hint(token: str) -> str:
    """Canvas' `token_hint` -- the first five characters."""
    return token[:5]


def envelope(body_text: str) -> dict:
    """The `errors` array of an answer, as the fields that matter.

    A body that is not an `errors` array has no message and no `expired_at`;
    that is reported as such rather than as a crash.
    """
    try:
        parsed = json.loads(body_text)
    except (json.JSONDecodeError, TypeError):
        return {"message": None, "expired_at": None, "error_count": 0,
                "parseable": False}
    if not isinstance(parsed, dict):
        return {"message": None, "expired_at": None, "error_count": 0,
                "parseable": True}
    errors = parsed.get("errors")
    if not isinstance(errors, list) or not errors:
        return {"message": None, "expired_at": None, "error_count": 0,
                "parseable": True}
    first = errors[0] if isinstance(errors[0], dict) else {}
    return {
        "message": first.get("message"),
        "expired_at": first.get("expired_at"),
        "error_count": len(errors),
        "parseable": True,
    }


def state_verdict(state: str, status: int, headers, body_text: str) -> dict:
    """What one backend answered for one credential state."""
    expected = EXPECTED.get(state, STALE_BUT_VALID)
    observed = envelope(body_text)
    header_lut = {key.lower(): value for key, value in (headers or [])}
    differences = []

    if status != expected["status"]:
        differences.append("status: expected %s, got %s"
                            % (expected["status"], status))
    if status >= 500:
        differences.append("status: %s is a server error; Canvas never "
                           "answers 5xx for a refused credential" % status)
    if expected["message"] is not None:
        if observed["message"] != expected["message"]:
            differences.append("message: expected %r, got %r"
                                % (expected["message"], observed["message"]))
        if observed["expired_at"] and not expected["carries_expired_at"]:
            differences.append("the answer carries an expired_at Canvas does "
                               "not put there")
        if expected["carries_expired_at"] and not observed["expired_at"]:
            differences.append("the answer does not carry the expired_at "
                               "Canvas puts there")
    if expected["status"] == 401:
        www = header_lut.get("www-authenticate")
        if www != 'Bearer realm="canvas-lms"':
            differences.append("www-authenticate: expected "
                                '\'Bearer realm="canvas-lms"\', got %r' % www)

    return {
        "state": state,
        "status": status,
        "expected_status": expected["status"],
        "message": observed["message"],
        "expected_message": expected["message"],
        "expired_at": observed["expired_at"],
        "www_authenticate": header_lut.get("www-authenticate"),
        "error_count": observed["error_count"],
        "differences": differences,
        "matches_canvas": not differences,
        "canvas_citation": expected["canvas_citation"],
    }


def both_agree(rails: dict, rust: dict) -> bool:
    """Whether the two backends answered the same state the same way."""
    return (rails.get("status") == rust.get("status")
            and rails.get("message") == rust.get("message")
            and rails.get("expired_at") == rust.get("expired_at")
            and rails.get("www_authenticate") == rust.get("www_authenticate"))


# ---------------------------------------------------------------------------
# The seed: the rows each side needs, written with plain SQL
# ---------------------------------------------------------------------------

def rails_insert_sql(crypted: str, hint: str, workflow_state: str,
                     permanent_expires_at: str | None) -> str:
    """The INSERT that gives the Rails side one credential row.

    The row copies `user_id`, `developer_key_id` and `root_account_id` from
    the row the fixture already seeded (access token 7), so the new rows
    belong to the same caller as the recorded corpus. `root_account_id` is
    NOT NULL in Canvas' table, and copying it is what makes the row usable
    rather than refused for another reason.
    """
    expires = ("NULL" if permanent_expires_at is None
               else "TIMESTAMP '%s'" % permanent_expires_at)
    return (
        "INSERT INTO access_tokens (user_id, developer_key_id, crypted_token, "
        "token_hint, workflow_state, permanent_expires_at, root_account_id, "
        "created_at, updated_at) "
        "SELECT user_id, developer_key_id, '%s', '%s', '%s', %s, "
        "root_account_id, now(), now() FROM access_tokens WHERE id = 7"
        % (crypted, hint, workflow_state, expires)
    )


def port_insert_sql(crypted: str, hint: str, plain: str, workflow_state: str,
                    permanent_expires_at: str | None) -> str:
    """The INSERT that gives the port side one credential row."""
    expires = ("NULL" if permanent_expires_at is None
               else "'%s+00'" % permanent_expires_at)
    return (
        "INSERT INTO access_tokens (user_id, developer_key_id, token, "
        "crypted_token, token_hint, workflow_state, permanent_expires_at, "
        "created_at, updated_at) "
        "SELECT user_id, developer_key_id, '%s', '%s', '%s', '%s', %s, "
        "now(), now() FROM access_tokens WHERE id = 7"
        % (plain, crypted, hint, workflow_state, expires)
    )


def run_sql(command_template: str, sql: str) -> str:
    """Run one statement through a command template carrying `{sql}`.

    The template is split the way `oracle_tool.py` splits it
    (`migration/tools/parity/oracle_tool.py:55-57`): the SQL goes into ONE
    argv slot, so it is never word-split and never re-quoted by a shell.
    The template therefore carries the placeholder inside its own quotes,
    as in `-c "{sql}"`.
    """
    argv = [part.replace("{sql}", sql) for part in shlex.split(command_template)]
    result = subprocess.run(argv, capture_output=True, text=True, check=False)
    if result.returncode != 0:
        raise RuntimeError("the statement failed: %s"
                           % (result.stderr or result.stdout).strip()[:200])
    return result.stdout.strip()


def port_execute(dsn: str, sql: str) -> str:
    """Run one statement against the port's own database."""
    import psycopg  # noqa: PLC0415 - the CI job installs it

    with psycopg.connect(dsn) as connection:
        with connection.cursor() as cursor:
            cursor.execute(sql)
            if cursor.description is not None:
                row = cursor.fetchone()
                return "" if row is None else str(row[0])
        connection.commit()
    return ""


def seed(args) -> int:
    """Write the three credential rows on each side, with plain SQL."""
    rails_key = args.rails_encryption_key_file.read_text(
        encoding="utf-8").strip()
    port_secret = os.environ.get("STAR_JWT_SECRET", "")
    if not port_secret:
        print("stale authz seed failed: STAR_JWT_SECRET is not set",
              file=sys.stderr)
        return 3

    bearers = {
        "expired": "%s-expired" % args.bearer_prefix,
        "revoked": "%s-revoked" % args.bearer_prefix,
        "stale_but_valid": "%s-stale" % args.bearer_prefix,
        "missing": "%s-missing" % args.bearer_prefix,
    }
    states = {
        "expired": ("active", args.expired_at),
        "revoked": ("deleted", None),
        "stale_but_valid": ("active", None),
    }

    seeded = {}
    for state, (workflow_state, expires_at) in states.items():
        bearer = bearers[state]
        rails_crypted = hashed_token(bearer, rails_key)
        port_crypted = hashed_token(bearer, port_secret)

        run_sql(args.rails_psql_command,
                rails_insert_sql(rails_crypted, token_hint(bearer),
                                 workflow_state, expires_at))
        port_execute(args.port_dsn,
                     port_insert_sql(port_crypted, token_hint(bearer), bearer,
                                     workflow_state, expires_at))

        # The row has to be THERE. An INSERT that selected nothing (because
        # the row it copies from is missing) is a silent no-op, and a probe
        # that measured "no row" would report the WRONG answer for the
        # expired and revoked states.
        rails_count = run_sql(
            args.rails_psql_command,
            "SELECT count(*) FROM access_tokens WHERE crypted_token = '%s'"
            % rails_crypted)
        port_count = port_execute(
            args.port_dsn,
            "SELECT count(*) FROM access_tokens WHERE crypted_token = '%s'"
            % port_crypted)
        if rails_count.strip() != "1" or port_count.strip() != "1":
            print("stale authz seed failed: the %s row was not written "
                  "(rails=%s port=%s)" % (state, rails_count.strip(),
                                          port_count.strip()),
                  file=sys.stderr)
            return 3
        seeded[state] = {"workflow_state": workflow_state,
                         "permanent_expires_at": expires_at,
                         "row_written_on_both_sides": True}
    # The `missing` state has NO row on either side. That is the point: the
    # bearer names no row, so it is neither expired nor revoked.

    report = {
        "mode": "stale_authz_seed",
        "states": seeded,
        "missing_state_has_no_row": True,
        "expired_at": args.expired_at,
        "note": "the bearers are per-run disposable strings; neither the "
                "bearers, the hashes nor the keys are in this report",
    }
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(report, indent=2) + "\n",
                            encoding="utf-8")
        print("wrote %s" % args.out)

    # The bearers go to their OWN file, with mode 0600, and that file is
    # never archived: a bearer is a credential.
    if args.bearers_out:
        args.bearers_out.parent.mkdir(parents=True, exist_ok=True)
        args.bearers_out.write_text(json.dumps(bearers, indent=2) + "\n",
                                    encoding="utf-8")
        os.chmod(args.bearers_out, 0o600)
        print("wrote %s" % args.bearers_out)

    print("seeded %d credential state(s) on each side" % len(states))
    return 0


def compare(args) -> int:
    """Ask both backends the same questions and compare the answers."""
    case = eq.load_case(args.case)
    bearers = json.loads(args.bearers_file.read_text(encoding="utf-8"))

    rails_token = args.rails_token or ""
    if args.rails_token_file:
        rails_token = args.rails_token_file.read_text(
            encoding="utf-8").strip()

    states = ("stale_but_valid", "expired", "revoked", "missing")
    verdicts = []
    failures = 0

    for state in states:
        bearer = bearers[state]
        answers = {}
        for label, url, token in (("Rust", args.url, bearer),
                                  ("Rails", args.rails_url, bearer)):
            try:
                answers[label] = eq.request_case(case, url, token, args.timeout)
            except Exception:  # noqa: BLE001 - no evidence is no evidence
                answers[label] = None
        if answers.get("Rust") is None or answers.get("Rails") is None:
            verdicts.append({"state": state, "result": "unavailable",
                             "differences": ["a backend could not be reached"]})
            failures += 1
            continue

        rust = state_verdict(state, answers["Rust"][0], answers["Rust"][1],
                             answers["Rust"][2])
        rails = state_verdict(state, answers["Rails"][0], answers["Rails"][1],
                              answers["Rails"][2])
        agree = both_agree(rails, rust)
        differences = list(rails["differences"]) + list(rust["differences"])
        if not agree:
            differences.append("the two backends answered the state "
                               "differently")
        if differences:
            failures += 1
        verdicts.append({
            "state": state,
            "result": "matches_canvas" if not differences else "differs",
            "rails": rails,
            "rust": rust,
            "both_backends_agree": agree,
            "differs_from_canvas": (
                [name for name, answer in (("rails", rails), ("rust", rust))
                 if not answer.get("matches_canvas", True)]),
            "differences": differences,
        })

    report = {
        "mode": "stale_authz",
        "evidence": "live_responses_only",
        "recorded_body_used_as_answer": False,
        "case": case["name"],
        "verdicts": verdicts,
        "result": "matches_canvas" if failures == 0 else "differs",
    }
    for verdict in verdicts:
        rails = verdict.get("rails") or {}
        rust = verdict.get("rust") or {}
        print("%-16s rails=%s %r | rust=%s %r | result=%s"
              % (verdict.get("state"),
                 rails.get("status"), rails.get("message"),
                 rust.get("status"), rust.get("message"),
                 verdict.get("result")))
        for difference in verdict.get("differences", []):
            print("    %s" % difference)

    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(report, indent=2) + "\n",
                            encoding="utf-8")
        print("wrote %s" % args.out)
    return 0 if failures == 0 else 2


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="mode", required=True)

    seed_parser = sub.add_parser("seed", help="write the credential rows")
    seed_parser.add_argument("--rails-psql-command", required=True,
                              help="the command that runs SQL against the "
                                   "Rails database; it carries a {sql} "
                                   "placeholder")
    seed_parser.add_argument("--rails-encryption-key-file", type=Path,
                              required=True,
                              help="the file carrying Canvas' encryption key "
                                   "(read out of the disposable oracle)")
    seed_parser.add_argument("--port-dsn", required=True,
                              help="the port's own DATABASE_URL")
    seed_parser.add_argument("--bearer-prefix", required=True,
                              help="the per-run disposable prefix the "
                                   "bearer strings are built from")
    seed_parser.add_argument("--expired-at", default=EXPIRED_AT)
    seed_parser.add_argument("--out", type=Path)
    seed_parser.add_argument("--bearers-out", type=Path,
                              help="where the bearers go; mode 0600 and "
                                   "never archived")
    seed_parser.set_defaults(func=seed)

    compare_parser = sub.add_parser("compare",
                                     help="ask both backends the same "
                                          "questions")
    compare_parser.add_argument("--case", type=Path, required=True)
    compare_parser.add_argument("--url", required=True)
    compare_parser.add_argument("--token", required=True,
                                 help="the working bearer, used for nothing "
                                      "but the preflight")
    compare_parser.add_argument("--rails-url", required=True)
    compare_parser.add_argument("--rails-token")
    compare_parser.add_argument("--rails-token-file", type=Path)
    compare_parser.add_argument("--bearers-file", type=Path, required=True,
                                     help="the 0600 file the seed wrote")
    compare_parser.add_argument("--timeout", type=float, default=30.0)
    compare_parser.add_argument("--out", type=Path)
    compare_parser.set_defaults(func=compare)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
