#!/usr/bin/env python3
"""The wrong-identity control for the per-actor corpus.

A corpus that can only express one actor is not a parity corpus: a case that
must be refused would be answered by somebody else, and it would pass for
the wrong reason. This control is the proof that the machinery really
expresses the actor a case names.

The checks, in the order they fail:

1. **Every case names a known alias.** An alias the definition does not
   carry is an error, not a fallback to the teacher.
2. **The alias and the recording agree.** The recorded `x-canvas-meta`
   carries the access token's global id (`at=`) and the developer key's
   (`dk=`). A case labelled `student` that was recorded with the teacher's
   token is a mislabelled case, and the control says so instead of letting
   it pass.
3. **A credential is only what it claims.** An anonymous case sends no
   Authorization header; an authenticated one does.
4. **The actors are distinguishable.** Every alias resolves to its own
   `access_tokens` row and its own user, so substituting one alias' token
   for another changes what the port resolves - and therefore what it
   answers.
5. **The seeded rows answer for the right user.** With a replay database
   in reach, each alias' bearer is hashed the way the port hashes it
   (`star-auth::access_token::hashed_token`) and the row it finds carries
   that alias' user id. The wrong alias' bearer finds a different user, so
   the case would be answered as somebody else - and the recorded answer
   would not match.

The last check is the negative control proper: it fails when the identity
machinery is wrong.

Usage:
    actor_negative_control.py --cases rust/app-cases/http
    actor_negative_control.py --cases rust/app-cases/http --database-url ...
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import os
import sys
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import actor_tool  # noqa: E402

try:
    import psycopg
except ImportError:  # pragma: no cover
    psycopg = None


def hashed_token(token: str, secret: str) -> str:
    """`star-auth::access_token::hashed_token` - an HMAC-SHA1 of the token."""
    return hmac.new(secret.encode("utf-8"), token.encode("utf-8"), hashlib.sha1).hexdigest()


def check_cases(case_dir: Path, failures: list[str]) -> dict:
    """The corpus-side checks. Returns what the corpus says about itself."""
    aliases: dict[str, list[str]] = {}
    unknown = 0
    for path in actor_tool.case_files(case_dir):
        text = path.read_text(encoding="utf-8")
        alias = actor_tool.case_actor(text)
        aliases.setdefault(alias, []).append(path.stem)
        try:
            actor = actor_tool.resolve(alias, require_seedable=False)
        except (KeyError, ValueError) as exc:
            failures.append(f"{path.stem}: {exc}")
            unknown += 1
            continue
        has_auth = actor_tool.re.search(r"^Authorization = ", text, actor_tool.re.M) is not None
        if actor.anonymous and has_auth:
            failures.append(
                f"{path.stem}: the alias {alias!r} is anonymous but the case sends "
                "an Authorization header"
            )
        if not actor.anonymous and not has_auth:
            failures.append(
                f"{path.stem}: the alias {alias!r} is authenticated but the case "
                "sends no Authorization header"
            )
        at = actor_tool.recorded_token_id(text)
        if at is not None and actor.access_token_id is not None and at != actor.access_token_id:
            failures.append(
                f"{path.stem}: the alias {alias!r} names access token "
                f"{actor.access_token_id}, but the recording used token {at} "
                "(the x-canvas-meta at= and the case's actor disagree)"
            )
        dk = actor_tool.recorded_developer_key_id(text)
        if dk is not None and actor.developer_key_id is not None and dk != actor.developer_key_id:
            failures.append(
                f"{path.stem}: the alias {alias!r} names developer key "
                f"{actor.developer_key_id}, but the recording used key {dk}"
            )
    return {"aliases": aliases, "unknown": unknown}


def check_distinct(failures: list[str]) -> None:
    """Every alias has its own access token row, and no two aliases are the
    same actor under two names."""
    definition = actor_tool.load()
    seen_tokens: dict[int, str] = {}
    by_actor: dict[tuple, str] = {}
    for alias, entry in definition.get("actors", {}).items():
        if not entry.get("seedable"):
            continue
        token_id = entry.get("access_token_id")
        user_id = entry.get("user_id")
        credential = entry.get("credential", "active")
        if token_id is None:
            continue
        if token_id in seen_tokens:
            failures.append(
                f"the aliases {seen_tokens[token_id]!r} and {alias!r} share "
                f"access token {token_id}; a case run as one of them would be "
                "answered as the other"
            )
        seen_tokens[token_id] = alias
        if user_id is None:
            continue
        # The same user with the same credential state is the same actor
        # under two names; the same user with a different credential state
        # (a working token and a revoked one) is a different thing to the
        # port, and the token ids tell them apart.
        key = (user_id, credential)
        if key in by_actor:
            failures.append(
                f"the aliases {by_actor[key]!r} and {alias!r} are the same "
                f"actor (user {user_id}, {credential} credential) under two names"
            )
        by_actor.setdefault(key, alias)


def check_seeded(case_dir: Path, database_url: str, secret: str, base_token: str,
                 failures: list[str]) -> int:
    """The seeded rows answer for the right user - the negative control.

    Each alias' bearer is hashed the way the port hashes it and looked up in
    the `access_tokens` table, exactly as `star-auth::access_token::authenticate`
    does. The row must carry that alias' user id. The wrong alias' bearer
    must find a different user: that is the failure the control exists to
    catch.
    """
    if psycopg is None:
        print("actor_negative_control: psycopg is not installed; "
              "the seeded-row control is skipped")
        return 0
    if not secret:
        print("actor_negative_control: STAR_JWT_SECRET is not set; "
              "the seeded-row control is skipped")
        return 0

    aliases = sorted(
        alias for alias, cases in actor_tool.aliases_in_corpus(case_dir).items()
    )
    checked = 0
    with psycopg.connect(database_url) as conn:
        with conn.cursor() as cur:
            rows = {}
            for alias in aliases:
                actor = actor_tool.resolve(alias, require_seedable=False)
                if actor.anonymous or actor.access_token_id is None:
                    continue
                token = actor_tool.token_for(alias, base_token)
                digest = hashed_token(token, secret)
                cur.execute(
                    "SELECT id, user_id, workflow_state, permanent_expires_at "
                    "FROM access_tokens WHERE crypted_token = %s",
                    (digest,),
                )
                found = cur.fetchone()
                rows[alias] = found
                if found is None:
                    failures.append(
                        f"the alias {alias!r} resolves to no access_tokens row: "
                        "the replay would answer that case as anonymous"
                    )
                    continue
                token_id, user_id, workflow_state, expires = found
                checked += 1
                if token_id != actor.access_token_id:
                    failures.append(
                        f"the alias {alias!r} resolves to access token {token_id}, "
                        f"not {actor.access_token_id}"
                    )
                if user_id != actor.user_id:
                    failures.append(
                        f"the alias {alias!r} resolves to user {user_id}, "
                        f"not {actor.user_id}: the case would be answered as "
                        "somebody else"
                    )
                if actor.credential == "revoked" and workflow_state == "active":
                    failures.append(
                        f"the alias {alias!r} is revoked but its row is active"
                    )
                if actor.credential == "expired":
                    if expires is None:
                        failures.append(
                            f"the alias {alias!r} is expired but its row has no "
                            "permanent_expires_at"
                        )
            # The negative control proper: the wrong alias' credential must
            # not find the other alias' row, or the case could be answered as
            # the wrong actor and still pass. Two aliases may share a user
            # when their credential states differ - a revoked token and a
            # working one are different things to the port - but then only
            # one of them resolves a caller at all.
            for alias, found in rows.items():
                if found is None:
                    continue
                for other, other_found in rows.items():
                    if other == alias or other_found is None:
                        continue
                    if other_found[0] == found[0]:
                        failures.append(
                            f"the aliases {alias!r} and {other!r} resolve to the "
                            f"same access token {found[0]}: a case run as one of "
                            "them would be answered as the other"
                        )
                    now = datetime.now(timezone.utc)
                    usable_a = found[2] == "active" and (
                        found[3] is None or found[3] > now
                    )
                    usable_b = other_found[2] == "active" and (
                        other_found[3] is None or other_found[3] > now
                    )
                    if usable_a and usable_b and found[1] == other_found[1]:
                        failures.append(
                            f"the aliases {alias!r} and {other!r} both resolve to "
                            f"user {found[1]} with a working credential: they are "
                            "the same actor under two names"
                        )
    return checked


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cases", type=Path, default=Path("rust/app-cases/http"))
    parser.add_argument("--database-url", default=os.environ.get("DATABASE_URL", ""))
    parser.add_argument("--secret", default=os.environ.get("STAR_JWT_SECRET", ""))
    parser.add_argument("--base-token", default=os.environ.get("STAR_REPLAY_TOKEN", ""))
    args = parser.parse_args(argv)

    case_dir = args.cases.resolve()
    if not case_dir.is_dir():
        print(f"actor_negative_control: {case_dir} is not a directory", file=sys.stderr)
        return 2

    failures: list[str] = []
    report = check_cases(case_dir, failures)
    check_distinct(failures)
    checked = 0
    if args.database_url and args.base_token:
        checked = check_seeded(
            case_dir, args.database_url, args.secret, args.base_token, failures
        )
    else:
        print("actor_negative_control: no DATABASE_URL/STAR_REPLAY_TOKEN; "
              "the seeded-row control is skipped")

    print(f"cases: {sum(len(v) for v in report['aliases'].values())}")
    print("aliases in the corpus:")
    for alias, cases in sorted(report["aliases"].items()):
        print(f"  {alias:<20} {len(cases)} case(s)")
    print(f"seeded rows checked: {checked}")
    if failures:
        print(f"\n{len(failures)} control failure(s):", file=sys.stderr)
        for failure in failures:
            print(f"  {failure}", file=sys.stderr)
        return 1
    print("\nall identity controls passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
