#!/usr/bin/env python3
"""The per-actor vocabulary of the recorded parity corpus.

One recorded Canvas case acts as one actor. The corpus says which, in the
case's own `[case]` table:

    [case]
    actor = "student"

    [request]
    method = "GET"
    path = "/api/v1/courses/1/gradebook_history/days"

    [request.headers]
    Authorization = "Bearer __REPLAY_TOKEN__"

The alias is the whole contract between the recording and the replay:

* the recorder sent the request with that actor's credential, so the recorded
  answer is that actor's answer;
* the replay seeds one `access_tokens` row per alias the corpus names, and
  the port resolves the caller from that row - exactly the way Canvas does
  (`app/models/access_token.rb:151-168`);
* the injector substitutes that actor's token for the placeholder.

The alias is recorded, never inferred. `tools/parity/actors.json` is the
definition; this module is the loader every other tool uses.

The recorded `x-canvas-meta` carries the access token's global id (`at=`),
so a mislabelled case is detectable: the alias must name the token the
recording actually used.

Usage:
    from actor_tool import load, resolve, case_actor, token_for
"""

from __future__ import annotations

import json
import re
import tomllib
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
ACTORS_PATH = HERE / "actors.json"

# Canvas' global id is the shard id followed by the row id
# (`star-canvas-response`: the default shard 1 puts user 1 at
# 10000000000001), so `at=10000000000007` is access token row 7.
GLOBAL_ID_OFFSET = 10_000_000_000_000

# The placeholder the committed corpus carries in place of a live token.
PLACEHOLDER = "Bearer __REPLAY_TOKEN__"

# The `[case]` table the alias lives in.
CASE_TABLE = "[case]"


@dataclass(frozen=True)
class Actor:
    """One alias: who acts, with which credential, under which token row."""

    alias: str
    identity: str
    credential: str
    user_id: int | None
    access_token_id: int | None
    developer_key_id: int | None
    seedable: bool
    reason: str = ""
    basis: str = ""

    @property
    def anonymous(self) -> bool:
        """An anonymous case sends no Authorization header at all."""
        return self.user_id is None


def load() -> dict:
    """The actor definition."""
    return json.loads(ACTORS_PATH.read_text(encoding="utf-8"))


def default_actor() -> str:
    """The alias a case without a `[case]` table acts as."""
    return load().get("default_actor", "teacher")


def _split(alias: str) -> tuple[str, str]:
    """`student:revoked` -> (`student`, `revoked`)."""
    identity, _, credential = alias.partition(":")
    return identity, (credential or "active")


def resolve(alias: str, require_seedable: bool = True) -> Actor:
    """The actor an alias names.

    An alias the definition does not carry, or one it marks as not seedable
    yet, is an error: the tooling refuses it instead of quietly falling back
    to the teacher, which would make a refusal case run as somebody else and
    pass for the wrong reason.
    """
    definition = load()
    actors = definition.get("actors", {})
    entry = actors.get(alias)
    if entry is None:
        identity, credential = _split(alias)
        known = sorted(a for a in actors if a.split(":")[0] == identity)
        raise KeyError(
            f"unknown actor alias {alias!r}"
            + (f"; known aliases for {identity!r}: {', '.join(known)}" if known else "")
        )
    identity, credential = _split(alias)
    actor = Actor(
        alias=alias,
        identity=identity,
        credential=entry.get("credential", credential),
        user_id=entry.get("user_id"),
        access_token_id=entry.get("access_token_id"),
        developer_key_id=entry.get("developer_key_id"),
        seedable=bool(entry.get("seedable", True)),
        reason=entry.get("reason", ""),
        basis=entry.get("basis", ""),
    )
    if require_seedable and not actor.seedable:
        raise ValueError(
            f"actor alias {alias!r} cannot be used yet: {actor.reason or 'no reason given'}"
        )
    if require_seedable and actor.access_token_id is None and not actor.anonymous:
        raise ValueError(f"actor alias {alias!r} has no access_tokens row id")
    return actor


def token_for(alias: str, base_token: str) -> str:
    """The disposable token an alias replays with.

    The parity teacher keeps the base token itself, so the corpus and the
    replay behave exactly as they did before the per-actor corpus existed.
    Every other actor gets a distinct value derived from the base, so one
    alias can never be answered as another.
    """
    actor = resolve(alias, require_seedable=False)
    if actor.anonymous:
        raise ValueError(f"actor alias {alias!r} has no token: it sends no Authorization header")
    if actor.identity == default_actor() and actor.credential == "active":
        return base_token
    return f"{base_token}:{actor.alias}"


def case_files(case_dir: Path) -> list[Path]:
    """Every recorded case file, in a stable order."""
    return sorted(Path(case_dir).glob("*.toml"))


def case_actor(text: str) -> str:
    """The alias a case file records.

    A case that carries a `[case]` table names its actor. A case without one
    predates the per-actor corpus: every recording then used the parity
    teacher's token, so a case that sends an Authorization header is the
    teacher, and a case that sends none is anonymous. The recorded
    `x-canvas-meta` confirms it - the teacher cases carry
    `at=10000000000007` and the anonymous ones carry no `at=` at all.
    """
    explicit = explicit_actor(text)
    if explicit:
        return explicit
    if re.search(r"^Authorization = ", text, re.M):
        return default_actor()
    return "anonymous"


def explicit_actor(text: str) -> str | None:
    """The alias a case file records explicitly, or None."""
    match = re.search(rf"^{re.escape(CASE_TABLE)}\s*$", text, re.M)
    if not match:
        return None
    head = text[match.end():]
    # The table ends at the next table header.
    end = re.search(r"^\[", head, re.M)
    body = head[: end.start()] if end else head
    actor = re.search(r'^actor\s*=\s*"([^"]*)"\s*$', body, re.M)
    return actor.group(1) if actor else None


def case_actor_of(path: Path) -> str:
    """The alias a case file records."""
    return case_actor(Path(path).read_text(encoding="utf-8"))


def stamp_actor(text: str, alias: str) -> str:
    """The case text with its `[case]` table.

    The table goes first, so the case reads top-down: who acts, then what
    was sent. A case that already carries the table is rewritten in place.
    """
    block = f'{CASE_TABLE}\nactor = "{alias}"\n\n'
    if re.search(rf"^{re.escape(CASE_TABLE)}\s*$", text, re.M):
        head, _, rest = text.partition(f"{CASE_TABLE}\n")
        # Drop the old table (up to the next header) and re-add it.
        _, _, rest = rest.partition("\n[")
        rest = "[" + rest if rest else ""
        return head + block + rest.lstrip("\n")
    return block + text


def recorded_meta(text: str) -> str:
    """The recorded `x-canvas-meta` value of a case file."""
    match = re.search(r'^x-canvas-meta = "([^"]*)"$', text, re.M)
    return match.group(1) if match else ""


def recorded_token_id(text: str) -> int | None:
    """The `access_tokens` row id the recording used, from `at=`.

    `None` when the case recorded no caller (an anonymous or refused
    credential): Canvas only writes `at=` for a token it accepted.
    """
    match = re.search(r"(?:^|;)at=(\d+)(?:;|$)", recorded_meta(text))
    if not match:
        return None
    value = int(match.group(1))
    if value < GLOBAL_ID_OFFSET:
        return None
    return value - GLOBAL_ID_OFFSET


def recorded_developer_key_id(text: str) -> int | None:
    """The `developer_keys` row id the recording used, from `dk=`."""
    match = re.search(r"(?:^|;)dk=(\d+)(?:;|$)", recorded_meta(text))
    if not match:
        return None
    value = int(match.group(1))
    if value < GLOBAL_ID_OFFSET:
        return None
    return value - GLOBAL_ID_OFFSET


def read_case(path: Path) -> dict:
    """A case file, parsed."""
    return tomllib.loads(Path(path).read_text(encoding="utf-8"))


def alias_of_case(path: Path) -> str:
    """The alias a case file records, preferring the parsed table."""
    data = read_case(path)
    case = data.get("case")
    if isinstance(case, dict) and isinstance(case.get("actor"), str):
        return case["actor"]
    return case_actor_of(path)


def aliases_in_corpus(case_dir: Path) -> dict[str, list[str]]:
    """Every alias the corpus names, with the cases that name it."""
    out: dict[str, list[str]] = {}
    for path in case_files(case_dir):
        alias = alias_of_case(path)
        out.setdefault(alias, []).append(path.stem)
    return out


# The moment the expired credential expired.
#
# A FIXED value, not a relative one. The recording captured the moment the
# oracle's row carried - `2020-01-01T00:00:00Z` - and the corpus's recorded
# answer names it, so the replay has to hand the port the same moment. A
# "now minus a year" value would change every day: the fixture would drift
# from the thing it claims to be, which is the same class of bug as a stale
# dump. `mint_actor_tokens.py` writes the oracle's row with this value, so
# the two sides cannot drift apart.
EXPIRED_AT = datetime(2020, 1, 1, tzinfo=timezone.utc)


def hmac_sha1(value: str, secret: str) -> str:
    """Canvas' `Canvas::Security.hmac_sha1` (gems/canvas_security)."""
    import hashlib
    import hmac as hmac_module

    return hmac_module.new(
        secret.encode("utf-8"), value.encode("utf-8"), hashlib.sha1
    ).hexdigest()


def token_rows(base_token: str, secret: str, aliases: list[str]) -> list[tuple[str, str, tuple]]:
    """The rows the replay needs for the actors the corpus names.

    One `access_tokens` row per alias - the row the port resolves the caller
    from - and one `developer_keys` row per key those tokens use. The row ids
    are the ids the corpus recorded, so the port reproduces the recorded
    `x-canvas-meta` (`at=`, `dk=`).

    The shape is `(table, sql, params)`, the one `seed_replay_db.py` seeds.
    """
    developer_sql = (
        "INSERT INTO developer_keys (id, name, workflow_state, api_key, scopes) "
        "VALUES (%s, %s, %s, %s, %s) ON CONFLICT (id) DO NOTHING"
    )
    token_sql = (
        "INSERT INTO access_tokens (id, user_id, developer_key_id, token, "
        "crypted_token, token_hint, purpose, workflow_state, permanent_expires_at) "
        "VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s) ON CONFLICT (id) DO NOTHING"
    )

    rows: list[tuple[str, str, tuple]] = []
    keys: dict[int, str] = {}
    expired_at = EXPIRED_AT
    for alias in sorted(set(aliases)):
        actor = resolve(alias)
        if actor.anonymous:
            continue
        if actor.developer_key_id is not None and actor.developer_key_id not in keys:
            keys[actor.developer_key_id] = f"parity-developer-key-{actor.developer_key_id}"
            rows.append((
                "developer_keys",
                developer_sql,
                (
                    actor.developer_key_id,
                    f"Parity Developer Key {actor.developer_key_id}",
                    "active",
                    keys[actor.developer_key_id],
                    [],
                ),
            ))
        token = token_for(alias, base_token)
        workflow_state = "deleted" if actor.credential == "revoked" else "active"
        permanent_expires_at = expired_at if actor.credential == "expired" else None
        rows.append((
            "access_tokens",
            token_sql,
            (
                actor.access_token_id,
                actor.user_id,
                actor.developer_key_id,
                token,
                hmac_sha1(token, secret),
                token[:5],
                f"Parity replay {alias}",
                workflow_state,
                permanent_expires_at,
            ),
        ))
    return rows
