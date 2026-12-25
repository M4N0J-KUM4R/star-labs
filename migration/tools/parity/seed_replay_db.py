#!/usr/bin/env python3
"""Seed the replay database with the rows the recorded Canvas cases refer to.

The recorded corpus was captured against a seeded Canvas, so the ids in it
(account 6, user 1, course 1, group 1, folder 1, ...) only resolve if the
replay database has matching rows.

Canvas answered the recorded requests with an access token, and the
`x-canvas-meta` header carries the token's global id (`at`) and the global id
of its developer key (`dk`). The port resolves the caller from the
`access_tokens` row, so the seed also creates that row (access token 7,
developer key 1) and hashes the replay token the way Canvas hashes it.

The Rust binary runs `star_db::MIGRATOR` on start, so the schema comes from
the binary. This script seeds the data, using the ids the Canvas seed
produced.

Usage:
    seed_replay_db.py            # uses DATABASE_URL from the environment

    seed_replay_db.py --profile root-account-sis   # the read-only variant

Profiles:
    default             the shared seed every replay uses
    root-account-sis    the opt-in read-only listing variant: account 6 is
                        seeded as its own root account, the way Canvas'
                        boot seed created it, so the port resolves the
                        same `:manage_sis` right the recording captured.
                        It rewrites the account hierarchy, so it refuses
                        to run against anything but this workflow's own
                        dedicated replay database URL, and only with
                        STAR_REPLAY_SEED_DISPOSABLE=1.

Environment:
    DATABASE_URL      the replay database
    STAR_REPLAY_TOKEN the bearer token the replay injects
    STAR_JWT_SECRET   the secret the port keys the access-token hash with
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import os
import pathlib
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import actor_tool  # noqa: E402

try:
    import psycopg
except ImportError:  # pragma: no cover
    psycopg = None

import cookie_tool


# The bearer token the replay injects, and the secret the port keys the
# access-token hash with. Canvas hashes its access tokens with
# `Canvas::Security.encryption_key` (app/models/access_token.rb:176-180); the
# port keys the same hash with its one app secret, so the seeded row is
# looked up with exactly the hash the port computes.
REPLAY_TOKEN = os.environ.get("STAR_REPLAY_TOKEN", "").strip()
TOKEN_SECRET = os.environ.get("STAR_JWT_SECRET", "")


def hmac_sha1(value: str, secret: str) -> str:
    """Canvas' `Canvas::Security.hmac_sha1` (gems/canvas_security)."""
    return hmac.new(
        secret.encode("utf-8"), value.encode("utf-8"), hashlib.sha1
    ).hexdigest()


# id -> the row the Canvas oracle had. The columns match star-db's schema,
# which is thinner than Canvas' own; the replay then shows which fields the
# port still owes Canvas.
ROWS = [
    (
        "accounts",
        "INSERT INTO accounts (id, name, parent_account_id, workflow_state) "
        "VALUES (%s, %s, %s, %s) ON CONFLICT (id) DO NOTHING",
        (6, "Parity Account", None, "registered"),
    ),
    (
        "users",
        "INSERT INTO users (id, name, sortable_name, email, password_hash, role) "
        "VALUES (%s, %s, %s, %s, %s, %s) ON CONFLICT (id) DO NOTHING",
        (1, "Parity User", "Parity User", "parity@example.com", "not-a-real-hash", "teacher"),
    ),
    (
        # Canvas' seeded course 1 hangs off the Parity Account
        # (`accounts.id = 6`, `canvas-boot/seed.rb`). The port's `courses.account_id`
        # defaults to 1, which puts the course in the wrong account: every
        # account-scoped rule that Canvas resolves through
        # `Account#courses` (`app/models/account.rb:1692` — a course admin
        # enrollment in one of the account's courses grants the account
        # `:read`/`:read_files`) then misses, and the account routes answer
        # 403 where Canvas answered 200.
        "courses",
        "INSERT INTO courses (id, name, course_code, account_id) "
        "VALUES (%s, %s, %s, %s) ON CONFLICT (id) DO NOTHING",
        (1, "Parity Course", "PARITY", 6),
    ),
    (
        "enrollments",
        "INSERT INTO enrollments (id, user_id, course_id, role) "
        "VALUES (%s, %s, %s, %s) ON CONFLICT (id) DO NOTHING",
        (1, 1, 1, "teacher"),
    ),
    (
        # Canvas' seeded course 1 has a course section, and the recorded
        # section-scoped answers (`/api/v1/sections/1/...`) only resolve when
        # the section exists. Without the row the port answers 404 where
        # Canvas answered 403 (the permission is checked before the section's
        # contents).
        "course_sections",
        "INSERT INTO course_sections (id, course_id, name) "
        "VALUES (%s, %s, %s) ON CONFLICT (id) DO NOTHING",
        (1, 1, "Parity Section"),
    ),
    (
        "group_categories",
        "INSERT INTO group_categories (id, course_id, account_id, name) "
        "VALUES (%s, %s, %s, %s) ON CONFLICT (id) DO NOTHING",
        (1, 1, 6, "Parity Category"),
    ),
    (
        "groups",
        "INSERT INTO groups (id, course_id, name, group_category_id) "
        "VALUES (%s, %s, %s, %s) ON CONFLICT (id) DO NOTHING",
        (1, 1, "Parity Group", 1),
    ),
    (
        "folders",
        "INSERT INTO folders (id, name, full_name, context_type, context_id) "
        "VALUES (%s, %s, %s, %s, %s) ON CONFLICT (id) DO NOTHING",
        (1, "Parity Folder", "course files/Parity Folder", "Course", 1),
    ),
    (
        "assignments",
        "INSERT INTO assignments (id, course_id, title, points_possible) "
        "VALUES (%s, %s, %s, %s) ON CONFLICT (id) DO NOTHING",
        (1, 1, "Parity Assignment", 100),
    ),
]


# The seed profiles the replay database can be seeded with.
#
# `default` is the shared seed every replay uses. Account 6 (the Parity
# Account the corpus was recorded against) hangs under account 5, so the
# port's root-account-only routes cannot reach it and the destructive
# corpus cases leave the parity rows intact.
#
# `root-account-sis` is the opt-in read-only listing variant: it seeds
# account 6 the way Canvas' boot seed created it -- its own root account
# -- so the port resolves the same `:manage_sis` right the recording
# captured and the listing answers with Canvas' SIS fields. It rewrites
# the account hierarchy, so it refuses to run anywhere but this
# workflow's dedicated replay database.
PROFILE_DEFAULT = "default"
PROFILE_ROOT_ACCOUNT_SIS = "root-account-sis"
SEED_PROFILES = (PROFILE_DEFAULT, PROFILE_ROOT_ACCOUNT_SIS)

# The only database the read-only variant may touch: this workflow's own
# synthetic job database, byte for byte. Another host, role, port or
# database is refused outright, and so is any query or fragment -- a
# libpq query parameter can override the authority the URL names. The
# variant must never reach a database it did not get from this workflow.
CI_REPLAY_DATABASE_URL = "postgres://canvas:canvas@localhost:5432/canvas_replay"

# The operator must also say that this database is disposable.
DISPOSABLE_ACK_ENV = "STAR_REPLAY_SEED_DISPOSABLE"


def read_only_variant_refusal(
    url: str, environ: dict[str, str] | None = None
) -> str | None:
    """Why the read-only seed variant must not run against this database.

    `None` means it may run. The variant rewrites the account hierarchy,
    so it only runs against this workflow's dedicated replay database, and
    only when the operator acknowledges that database as disposable. The
    URL is never echoed: it can carry credentials.
    """
    env = os.environ if environ is None else environ
    if url != CI_REPLAY_DATABASE_URL:
        return (
            "DATABASE_URL is not this workflow's dedicated replay database "
            "(see CI_REPLAY_DATABASE_URL)"
        )
    ack = env.get(DISPOSABLE_ACK_ENV, "").strip().lower()
    if ack not in {"1", "true", "yes"}:
        return f"{DISPOSABLE_ACK_ENV} is not set: the database must be acknowledged disposable"
    return None


def apply_profile(seed: dict, profile: str) -> dict:
    """The seed as the profile needs it.

    The default profile returns the seed unchanged. The read-only listing
    variant overlays one column of one row: account 6 hangs under no
    parent, the way Canvas' boot seed created it, so the port resolves
    it as a root account and grants the `:manage_sis` right the recording
    captured. Every other row is untouched.
    """
    if profile == PROFILE_DEFAULT:
        return seed
    if profile != PROFILE_ROOT_ACCOUNT_SIS:
        raise ValueError(f"unknown seed profile {profile!r}")
    # The variant is the shared seed now: the parity account hangs under no
    # parent in the fixture itself, the way Canvas' boot seed created it and
    # the way the recording saw it, so the port resolves the same
    # `:manage_sis` right either way. The profile stays - the CI's freshness
    # guard asks for it by name - and it no longer rewrites a row.
    return seed


def oracle_rows(profile: str = PROFILE_DEFAULT) -> list[tuple[str, str, tuple]]:
    """The rows the recording was made against, as `tools/parity/replay-seed.json`.

    The dump comes from the oracle itself (`dump_oracle_seed.py`), so the
    replay seeds the same rows the recording was made against. Without them
    the port answers 404 where Canvas answered 200 and the replay measures
    the seed instead of the port.

    The rows are the recording's, not the oracle's current ones: the oracle
    has moved on since (the probes deleted outcomes, moved memberships),
    and the seed keeps what the recording saw. `tools/parity/audit_seed.py`
    compares the two, field by field, and names every value the seed holds
    that the oracle does not - the port's own vocabulary, a stale row, or a
    value that was rewritten.
    """
    path = pathlib.Path(__file__).resolve().parent / "replay-seed.json"
    if not path.is_file():
        return []
    seed = json.loads(path.read_text())
    seed = apply_profile(seed, profile)
    rows = []
    # The order the foreign keys need: the accounts and the users before the
    # rows that point at them.
    order = [
        "accounts",
        "users",
        "courses",
        "course_sections",
        "group_categories",
        "groups",
        "group_memberships",
        "folders",
        "assignments",
        "enrollments",
        "account_users",
        "role_overrides",
        "discussion_topics",
        "discussion_entries",
        "discussion_topic_summaries",
        # The version rows come before the submissions they belong to: the
        # port's `0281` trigger versions a submission as it is inserted, and
        # a submission that already has a version keeps it. Load them the
        # other way round and the trigger adds a second index row for a
        # submission that already has one.
        "versions",
        "submission_versions",
        "submissions",
        "calendar_events",
        "external_tools",
        "files",
        "learning_outcomes",
        "outcome_groups",
        "outcome_links",
        "rubrics",
        "rubric_associations",
        "lti_registrations",
        "pages",
        "page_revisions",
    ]
    for table in order + [t for t in seed if t not in order]:
        spec = seed.get(table)
        if not spec:
            continue
        columns = spec["columns"]
        placeholders = ", ".join(["%s"] * len(columns))
        # The row is replaced, not skipped: a database seeded twice keeps the
        # old row otherwise, and the old row can carry a setting the new one
        # does not.
        updates = ", ".join(f"{c} = EXCLUDED.{c}" for c in columns if c != "id")
        sql = (
            f"INSERT INTO {table} ({', '.join(columns)}) "
            f"VALUES ({placeholders}) ON CONFLICT (id) DO UPDATE SET {updates}"
        )
        for row in spec["rows"]:
            rows.append((table, sql, tuple(row.get(c) for c in columns)))
    return rows


def access_token_rows() -> list[tuple[str, str, tuple]]:
    """The rows the replay's access tokens need.

    Canvas answers the recorded requests with an access token, and the
    `x-canvas-meta` header carries the token's global id (`at`) and the global id
    of its developer key (`dk`):

        at=10000000000007;dk=10000000000001;o=accounts;n=show;...

    A global id is the shard id followed by the row id, so the ids the
    recorded corpus carries are access token 7 and developer key 1. The token
    row is what the port resolves the caller from
    (lib/authentication_methods.rb:144-177), so the replay has to seed it.

    The corpus can name more than one actor, so there is one row per actor
    the corpus uses: the teacher (token 7), a student, a user with no access
    to the course, an observer, and the revoked or expired credentials. The
    rows come from `tools/parity/actors.json`, and their ids are the ids the
    corpus recorded, so the port reproduces the recorded header.
    """
    if not REPLAY_TOKEN or not TOKEN_SECRET:
        return []

    aliases = corpus_aliases()
    if not aliases:
        # No corpus in reach: seed the parity teacher, which is what the
        # corpus carried before it could name an actor.
        aliases = [actor_tool.default_actor()]

    return actor_tool.token_rows(REPLAY_TOKEN, TOKEN_SECRET, aliases)


def corpus_aliases(case_dir: pathlib.Path | None = None) -> list[str]:
    """The actors the committed corpus names."""
    if case_dir is None:
        case_dir = (
            pathlib.Path(__file__).resolve().parents[2] / "rust" / "app-cases" / "http"
        )
    if not case_dir.is_dir():
        return []
    return sorted(actor_tool.aliases_in_corpus(case_dir))


def realign_sequences(conn, tables: set[str]) -> list[str]:
    """Advance id sequences after inserting the oracle's explicit ids.

    Without this, the next route that creates a group, folder or revision
    receives an already seeded primary key and fails with a 500.
    """
    moved = []
    with conn.cursor() as cur:
        for table in sorted(tables):
            # Table names come from the checked-in seed, not a request, but
            # validate them before using one as a SQL identifier.
            if not re.fullmatch(r"[a-z][a-z0-9_]*", table):
                raise ValueError(f"invalid seed table name: {table!r}")
            cur.execute("SELECT pg_get_serial_sequence(%s, 'id')", (table,))
            sequence = cur.fetchone()[0]
            if sequence is None:
                continue
            cur.execute(f"SELECT COALESCE(MAX(id), 0) FROM {table}")
            maximum = cur.fetchone()[0]
            cur.execute(
                "SELECT setval(%s::regclass, GREATEST(%s, 1), %s > 0)",
                (sequence, maximum, maximum),
            )
            moved.append(table)
    return moved


def seed(profile: str = PROFILE_DEFAULT, url: str | None = None) -> int:
    url = os.environ.get("DATABASE_URL") if url is None else url
    if not url:
        print("seed_replay_db: DATABASE_URL is not set", file=sys.stderr)
        return 2

    if profile not in SEED_PROFILES:
        print(f"seed_replay_db: unknown seed profile {profile!r}", file=sys.stderr)
        return 2

    if profile != PROFILE_DEFAULT:
        # The variant used to rewrite the account hierarchy. It does not any
        # more: the parity account hangs under no parent, the way Canvas'
        # boot seed created it (`canvas-src/tmp/seed.rb:77-87`) and the way
        # the recording saw it. The guard still runs before the script
        # connects to anything.
        refusal = read_only_variant_refusal(url)
        if refusal:
            print(
                f"seed_replay_db: refusing the {profile} seed: {refusal}",
                file=sys.stderr,
            )
            return 2

    if psycopg is None:
        print(
            "seed_replay_db: psycopg is not installed; the schema comes from "
            "star_db::MIGRATOR when the binary starts. Install psycopg (or "
            "psycopg[binary]) to seed the rows the recorded ids refer to.",
            file=sys.stderr,
        )
        return 3

    ok, failed = 0, []
    seeded_tables: set[str] = set()
    rows = oracle_rows(profile) + access_token_rows()
    with psycopg.connect(url) as conn:
        with conn.cursor() as cur:
            for index, (table, sql, params) in enumerate(rows):
                # A savepoint per row: one row the port's schema does not
                # accept must not take the rest of the seed with it.
                savepoint = f"seed_row_{index}"
                try:
                    cur.execute(f"SAVEPOINT {savepoint}")
                    # The row this one replaces: a replay database seeded
                    # twice keeps the old row otherwise, and the enrollment's
                    # unique key is the pair, not the id.
                    try:
                        if table == "enrollments":
                            cur.execute(
                                "DELETE FROM enrollments "
                                "WHERE user_id = %s AND course_id = %s AND role = %s",
                                (params[1], params[2], params[3]),
                            )
                        elif table == "folders":
                            # Only the row this one replaces. The root
                            # folder of a context is unique, but that is a
                            # property of the seed (the child folders carry
                            # their parent), and deleting the whole context
                            # would take the root folder with them.
                            cur.execute(
                                "DELETE FROM folders WHERE id = %s",
                                (params[0],),
                            )
                        else:
                            cur.execute(f"DELETE FROM {table} WHERE id = %s", (params[0],))
                    except Exception:  # noqa: BLE001 - the row stays
                        # Something else points at the row (an enrollment term
                        # at the account, a course at the account). The insert
                        # below then keeps what is already there.
                        cur.execute(f"ROLLBACK TO SAVEPOINT {savepoint}")
                        cur.execute(f"SAVEPOINT {savepoint}")
                    cur.execute(sql, params)
                    cur.execute(f"RELEASE SAVEPOINT {savepoint}")
                    ok += 1
                    seeded_tables.add(table)
                except Exception as exc:  # noqa: BLE001 - report and continue
                    cur.execute(f"ROLLBACK TO SAVEPOINT {savepoint}")
                    failed.append(f"{table}: {exc}")
        realign_sequences(conn, seeded_tables)
        conn.commit()

    print(f"seed_replay_db: seeded {ok}/{len(rows)} tables")
    for f in failed:
        print(f"  skipped {f}")
    if failed:
        return 1
    return identity_control(url)


def identity_control(url: str) -> int:
    """The per-actor identity control, run against the seeded database.

    The corpus names an actor per case, and the port resolves the caller
    from an `access_tokens` row. If the row does not answer for that actor,
    a case that must be refused would be answered as somebody else - and it
    would pass for the wrong reason. So the seed does not stop at "the rows
    are in": it checks that each actor's credential resolves to that actor,
    and that the wrong actor's credential resolves to somebody else.
    """
    import actor_negative_control

    failures: list[str] = []
    case_dir = pathlib.Path(
        pathlib.Path(__file__).resolve().parents[2] / "rust" / "app-cases" / "http"
    )
    if not case_dir.is_dir():
        print("seed_replay_db: no corpus in reach; the identity control is skipped")
        return 0
    actor_negative_control.check_cases(case_dir, failures)
    actor_negative_control.check_distinct(failures)
    checked = actor_negative_control.check_seeded(
        case_dir, url, TOKEN_SECRET, REPLAY_TOKEN, failures
    )
    if failures:
        print(
            f"seed_replay_db: {len(failures)} identity control failure(s):",
            file=sys.stderr,
        )
        for failure in failures:
            print(f"  {failure}", file=sys.stderr)
        return 1
    print(f"seed_replay_db: identity control passed ({checked} seeded actor rows)")
    return 0


def corpus_dir() -> pathlib.Path:
    """The recorded cases the replay reads."""
    return pathlib.Path(__file__).resolve().parents[2] / "rust" / "app-cases" / "http"


def normalise_volatile_cookie() -> int:
    """Open the volatile-cookie window for the replay.

    Canvas' masked CSRF token is random per response and the recorder
    kept its *shape* (the literal `%`, `=`, `_`, `-` and `.` between
    wildcarded runs), so the recorded value is a sample of a random shape
    and the port's token is another one. Comparing shape against shape
    makes the verdict of a case whose only difference is that header a
    coin flip -- the two cases the parity gate used to exempt "flipped
    between runs on the same binary and the same corpus" for exactly
    that reason.

    The header is therefore wildcarded while the replay runs, the same
    way the `x-canvas-meta` header is (`tools/parity/meta_tool.py`), and
    the recorded value stays on disk in the side file the tool keeps. The
    gate puts it back when the run is over
    (`tools/parity/compare_replay.py`).

    The workflow's own normalize/restore steps would be the natural home
    for this, but they are shared infrastructure; this script is the step
    the replay is prepared in, and the gate is the step the replay is
    finished in.
    """
    cases = corpus_dir()
    if not cases.is_dir():
        return 0
    return cookie_tool.normalise(cases)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Seed the replay database.")
    parser.add_argument(
        "--profile",
        default=PROFILE_DEFAULT,
        choices=list(SEED_PROFILES),
        help="the seed profile (default: the shared seed every replay uses)",
    )
    args = parser.parse_args(argv)
    # The replay reads the recorded cases; the volatile cookie header is
    # wildcarded before it does.
    normalise_volatile_cookie()
    return seed(args.profile)


if __name__ == "__main__":
    raise SystemExit(main())
