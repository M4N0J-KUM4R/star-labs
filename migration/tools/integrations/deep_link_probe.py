#!/usr/bin/env python3
"""Probe the pin's LTI 1.3 deep linking callback: signature and replay.

Three questions, one callback (`POST /api/v1/courses/:course_id/deep_linking_response`):

1. **Signed callback verification** — a `JWT` signed by the wrong private
   key must be refused with the pin's own message, and a `JWT` signed by the
   key registered on the developer key must get *past* the signature check.
2. **Input validation** — a missing `data` parameter must produce the
   pin's `data_jwt` error envelope.
3. **Idempotency** — the same `data` JWT twice must produce the same
   state, because Canvas burns the nonce.

Usage:
    python3 deep_link_probe.py --base-url http://127.0.0.1:53080
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time
import urllib.error
import urllib.request
import urllib.parse
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import canvas_keys  # noqa: E402
import lti_jwt  # noqa: E402

CONTAINER = os.environ.get("CANVAS_CONTAINER", "canvas-boot-web-1")
# The database is a different container from the web one.
PSQL_CONTAINER = os.environ.get("CANVAS_DB_CONTAINER", "canvas-boot-postgres-1")
DB = os.environ.get("CANVAS_DB", "canvas_production")
DB_USER = os.environ.get("CANVAS_DB_USER", "canvas")
TOOL_KEY_ID = int(os.environ.get("EXT_INT_TOOL_KEY_ID", "200"))
GLOBAL_ID_OFFSET = 10_000_000_000_000


def psql(sql: str) -> str:
    result = subprocess.run(
        ["docker", "exec", PSQL_CONTAINER, "psql", "-U", DB_USER, "-d", DB, "-At", "-c", sql],
        capture_output=True, text=True,
    )
    if result.returncode != 0:
        raise SystemExit(f"deep_link_probe: psql failed: {result.stderr.strip()}")
    return result.stdout.strip()


def register_tool(public_jwk: str) -> int:
    """Register a disposable developer key carrying the tool's public JWK.

    This is the same row a real LTI 1.3 tool would own; the oracle is
    disposable, so the row is written directly rather than through the
    dynamic registration service (which would need a registration token).

    The account binding is what makes the key *usable in context*
    (`app/models/developer_key.rb:164-170`): without it the pin refuses
    the request with `Developer key inactive in context` before it ever
    looks at the deep linking payload.
    """
    global_id = GLOBAL_ID_OFFSET + TOOL_KEY_ID
    existing = psql(f"SELECT count(*) FROM developer_keys WHERE id = {TOOL_KEY_ID}")
    jwk_sql = "'" + public_jwk.replace("'", "''") + "'"
    if existing == "0":
        psql(
            "INSERT INTO developer_keys (id, api_key, name, workflow_state, root_account_id, "
            "client_type, require_scopes, scopes, public_jwk, created_at, updated_at) "
            f"VALUES ({TOOL_KEY_ID}, 'ext-int-tool-key', 'EXT-01 probe tool', 'active', 6, "
            f"'confidential', false, '', {jwk_sql}, now(), now())"
        )
    else:
        psql(
            f"UPDATE developer_keys SET public_jwk = {jwk_sql}, workflow_state = 'active', "
            f"updated_at = now() WHERE id = {TOOL_KEY_ID}"
        )
    # A site-admin binding, the same shape the seeded developer keys have
    # (`developer_key_account_bindings` id 1..4 on account 5).
    binding = psql(
        "SELECT count(*) FROM developer_key_account_bindings "
        f"WHERE developer_key_id = {TOOL_KEY_ID} AND account_id = 5"
    )
    if binding == "0":
        psql(
            "INSERT INTO developer_key_account_bindings (id, account_id, developer_key_id, "
            "workflow_state, root_account_id, created_at, updated_at) "
            f"SELECT COALESCE(MAX(id), 0) + 1, 5, {TOOL_KEY_ID}, 'on', 5, now(), now() "
            "FROM developer_key_account_bindings"
        )
    return global_id


def post_form(base_url: str, path: str, fields: dict) -> dict:
    data = urllib.parse.urlencode(fields).encode()
    req = urllib.request.Request(
        base_url + path, data=data, method="POST",
        headers={"Content-Type": "application/x-www-form-urlencoded", "Accept": "application/json"},
    )
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            status, headers, payload = r.status, dict(r.headers), r.read()
    except urllib.error.HTTPError as e:
        status, headers, payload = e.code, dict(e.headers), e.read()
    text = payload.decode("utf-8", "replace")
    try:
        body = json.loads(text)
    except Exception:
        body = text[:500]
    keep = {k: v for k, v in headers.items() if k.lower() in ("content-type", "cache-control")}
    return {"status": status, "headers": keep, "body": body}


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base-url", default=os.environ.get("CANVAS_BASE_URL", "http://127.0.0.1:53080"))
    parser.add_argument("--course-id", type=int, default=1)
    args = parser.parse_args(argv)

    sec = canvas_keys.oracle_security()
    private_pem, public_pem = lti_jwt.rsa_keypair()
    other_private_pem, _ = lti_jwt.rsa_keypair()
    global_id = register_tool(lti_jwt.jwk_for(public_pem))
    path = f"/courses/{args.course_id}/deep_linking_response"

    now = int(time.time())
    claims = {
        "https://purl.imsglobal.org/spec/lti/claim/version": "1.3.0",
        "https://purl.imsglobal.org/spec/lti-dl/claim/content_items": [],
        "https://purl.imsglobal.org/spec/lti/claim/deployment_id": "1:deployment",
    }
    good_jwt = lti_jwt.lti_state_jwt(private_pem, str(global_id), sec.lti_iss, claims, issued_at=now)
    bad_jwt = lti_jwt.lti_state_jwt(other_private_pem, str(global_id), sec.lti_iss, claims, issued_at=now)

    # The `data` JWT is Canvas' own. Three shapes: absent, signed with the
    # wrong key, and signed with the platform key.
    data_good = lti_jwt.data_jwt(sec.jwt_keys[0], {"modal": False, "placement": "course_modules"})
    data_bad = lti_jwt.data_jwt("0" * 64, {"modal": False, "placement": "course_modules"})

    results = []
    # 1. signature
    results.append(("signature-bad", post_form(args.base_url, path, {"JWT": bad_jwt, "data": data_good})))
    results.append(("signature-good", post_form(args.base_url, path, {"JWT": good_jwt, "data": data_good})))
    # 2. the `data` payload
    results.append(("data-missing", post_form(args.base_url, path, {"JWT": good_jwt})))
    results.append(("data-bad-signature", post_form(args.base_url, path, {"JWT": good_jwt, "data": data_bad})))
    # 3. replay: the same `data` a second time
    results.append(("data-replay", post_form(args.base_url, path, {"JWT": good_jwt, "data": data_good})))

    for name, r in results:
        print("=" * 72)
        print(f"### {name}")
        print(json.dumps(r, indent=2)[:1600])
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
