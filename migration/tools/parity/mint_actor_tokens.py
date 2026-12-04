#!/usr/bin/env python3
"""Mint the per-actor access tokens the recorder needs, inside the oracle.

The corpus is committed, so the token the recording used must never be in it.
The recorder needs a live credential for every actor it records as; this
script mints one per actor, inside the disposable oracle, and writes the
plaintext to a scratch directory outside the repository.

Nothing here is secret-safe to commit: the plaintexts are disposable
credentials. The script refuses to write them inside the repository, and it
never prints them into a file the corpus refers to.

Canvas stores only the hash of a token
(`app/models/access_token.rb:312-315`): an HMAC-SHA1 of the token, keyed with
`Canvas::Security.encryption_key`
(`gems/canvas_security/lib/canvas_security.rb:181-185`). The script reads
that key from the oracle's own `config/security.yml`, so the row it writes is
the row Canvas will find.

The token ids are the ones `actors.json` names, so the recorded
`x-canvas-meta` (`at=`) and the replay's seeded row agree.

Usage:
    mint_actor_tokens.py --identity student --identity unrelated
    mint_actor_tokens.py --all
"""

from __future__ import annotations

import argparse
import hmac
import hashlib
import os
import secrets
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import actor_tool  # noqa: E402
import oracle_tool  # noqa: E402

# `workflow_state` per credential state.
WORKFLOW_STATE = {
    "active": "active",
    "revoked": "deleted",
    "expired": "active",
}

# The moment the expired credential expired. The same value the replay
# seeds (`actor_tool.EXPIRED_AT`), so the oracle's row and the replay's row
# cannot drift apart: the recording captured this moment and the corpus's
# recorded answer names it.
EXPIRED_AT = actor_tool.EXPIRED_AT.strftime("%Y-%m-%d %H:%M:%S")


def psql(sql: str) -> str:
    """Run SQL against the oracle's database."""
    return oracle_tool.psql(sql)


def encryption_key() -> str:
    """`Canvas::Security.encryption_key` from the oracle's own config."""
    return oracle_tool.encryption_key()


def hashed_token(token: str, key: str) -> str:
    """`Canvas::Security.hmac_sha1(token, encryption_key)`."""
    return hmac.new(key.encode("utf-8"), token.encode("utf-8"), hashlib.sha1).hexdigest()


def sql_literal(value: str) -> str:
    return "'" + value.replace("'", "''") + "'"


def mint(actor: actor_tool.Actor, key: str) -> str:
    """Write the actor's token row and return the plaintext."""
    token = secrets.token_hex(32)
    digest = hashed_token(token, key)
    hint = token[:5]
    workflow_state = WORKFLOW_STATE.get(actor.credential, "active")
    expiry = sql_literal(EXPIRED_AT) if actor.credential == "expired" else "NULL"
    exists = psql(f"SELECT count(*) FROM access_tokens WHERE id = {actor.access_token_id}")
    if exists == "0":
        psql(
            "INSERT INTO access_tokens (id, developer_key_id, user_id, purpose, "
            "crypted_token, token_hint, workflow_state, expires_at, "
            "permanent_expires_at, scopes, root_account_id, created_at, updated_at) "
            f"VALUES ({actor.access_token_id}, {actor.developer_key_id}, {actor.user_id}, "
            f"{sql_literal('Parity parity ' + actor.alias)}, {sql_literal(digest)}, "
            f"{sql_literal(hint)}, {sql_literal(workflow_state)}, NULL, {expiry}, NULL, "
            f"6, now(), now())"
        )
        # Keep the sequence ahead of the explicit id.
        psql(
            "SELECT setval('access_tokens_id_seq', "
            f"GREATEST((SELECT COALESCE(MAX(id), 0) FROM access_tokens), "
            f"{actor.access_token_id}))"
        )
    else:
        psql(
            "UPDATE access_tokens SET developer_key_id = %s, user_id = %s, "
            "purpose = %s, crypted_token = %s, token_hint = %s, "
            "workflow_state = %s, expires_at = NULL, permanent_expires_at = %s, "
            "scopes = NULL, updated_at = now() WHERE id = %s"
            % (
                actor.developer_key_id,
                actor.user_id,
                sql_literal("Parity parity " + actor.alias),
                sql_literal(digest),
                sql_literal(hint),
                sql_literal(workflow_state),
                expiry,
                actor.access_token_id,
            )
        )
    return token


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--identity", action="append", default=[],
                        help="the alias to mint (repeatable)")
    parser.add_argument("--all", action="store_true",
                        help="mint every alias the definition can mint")
    parser.add_argument("--out-dir", type=Path, default=Path("/tmp/oracle-local"),
                        help="where the plaintexts go; never inside the repository")
    parser.add_argument("--repo", type=Path, default=Path("."),
                        help="the repository root, so the tool can refuse to write into it")
    args = parser.parse_args(argv)

    out_dir = args.out_dir.resolve()
    repo = args.repo.resolve()
    if repo == out_dir or repo in out_dir.parents:
        print(
            "mint_actor_tokens: refusing to write plaintexts inside the repository",
            file=sys.stderr,
        )
        return 2
    out_dir.mkdir(parents=True, exist_ok=True)

    aliases = list(args.identity)
    if args.all or not aliases:
        definition = actor_tool.load()
        aliases = [
            name for name, entry in definition.get("actors", {}).items()
            if entry.get("seedable") and entry.get("access_token_id") is not None
        ]

    key = encryption_key()
    for alias in aliases:
        actor = actor_tool.resolve(alias)
        if actor.anonymous:
            print(f"{alias}: no token (the case sends no Authorization header)")
            continue
        token = mint(actor, key)
        target = out_dir / f"{alias.replace(':', '_')}.token"
        target.write_text(token + "\n", encoding="utf-8")
        os.chmod(target, 0o600)
        print(f"{alias}: minted access_tokens id {actor.access_token_id} "
              f"(user {actor.user_id}, key {actor.developer_key_id}) -> {target}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
