#!/usr/bin/env python3
"""Import a Rails-shaped synthetic two-tenant dataset into a real star-db
PostgreSQL, and verify what the database actually persisted.

This is the database half of the MIG-16 rehearsal. `tools/reconcile` compares
two JSON datasets; this script performs the import those datasets describe and
then reads the rows back out of PostgreSQL, so the checks are made against
persisted rows and the schema's own constraints instead of against a file.

What it does, in order:

  1. creates a uniquely named disposable database on the CI PostgreSQL service
     (`mig16_import_<pid>_<millis>`), so a run never writes into a shared
     database, and drops it again when it is done;
  2. applies the star-db schema files (`crates/star-db/migrations/*.sql`, in
     file order, each file inside one transaction) by feeding them to
     PostgreSQL directly. This is a RAW SQL REHEARSAL of the schema, not a
     sqlx boot: the production runner is `star_db::MIGRATOR`, and this does
     not reproduce it;
  3. imports every family the schema demands, in the order the foreign keys
     demand -- accounts, users, pseudonyms, terms, courses, sections, roles,
     enrollments, assignments, submissions, attachments -- with the same
     deterministic, tenant-tagged id mapping the reconciler uses
     (`tenant-a = 0`, `tenant-b = 900000`);
  4. quarantines every row it may not import, with the reason, instead of
     dropping it silently: a row the source rejects, a row whose parent was
     quarantined, a row whose parent is not in the source, and an attachment
     whose object is not in the inventory;
  5. keeps the four grade states apart -- an explicit null grade, an
     explicit zero grade, an excused submission and a missing grade -- and
     compares the canonical rows rather than the row counts, so a changed
     grade with the same number of rows fails;
  6. imports the file bytes and compares them with the reconciler's own
     SHA-256 over the bytes, then answers one authorized download and one
     denial;
  7. proves the import is retryable (a failed family leaves nothing behind,
     and the next run lands on the same state), resumable (an interrupted
     import is finished by a restart that skips the families already done)
     and idempotent (a second application changes nothing);
  8. shows what an old snapshot does to the writes that came after it, and
     shows that the write-freeze and delta-replay procedure keeps them;
  9. verifies the persisted edges against the schema: every course resolves
     to an account, every account resolves to its own tenant's root, no
     course crosses into the other tenant, and the foreign key that makes
     those edges real is present in the catalog;
 10. rejects one invalid relationship -- a course pointing at an account that
     does not exist -- and requires PostgreSQL to refuse it (SQLSTATE 23503).

The source rows are synthetic. There is no historical Rails snapshot here, so
this proves the import path and the schema's constraints, not a historical
conversion.

This is a CI-only fixture. It refuses to run unless DATABASE_URL is exactly
the workflow's own synthetic replay database, with no query or host options,
and unless the disposable acknowledgement is set.

Usage:
    DATABASE_URL=postgres://canvas:canvas@localhost:5432/canvas_replay \\
    MIG16_IMPORT_DISPOSABLE=1 python3 import_two_tenants.py
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import re
import shutil
import sys
import tempfile
import time
from typing import Any

try:
    import psycopg
    from psycopg import sql
    from psycopg.conninfo import conninfo_to_dict, make_conninfo
except ImportError:  # pragma: no cover - the runner installs psycopg
    psycopg = None
    sql = None

TOOL_DIR = pathlib.Path(__file__).resolve().parent
if str(TOOL_DIR) not in sys.path:
    sys.path.insert(0, str(TOOL_DIR))

import families  # noqa: E402
import object_bytes  # noqa: E402
import recovery  # noqa: E402
import writers  # noqa: E402
import writer_switch  # noqa: E402

MIGRATION_DIR = TOOL_DIR.parent.parent / "crates" / "star-db" / "migrations"
DEFAULT_SOURCE = TOOL_DIR.parent / "reconcile" / "fixtures" / "source_two_tenants.json"

# The families the JSON reconciler does not model, plus the rows that let the
# cascade quarantine be exercised across families.
DEFAULT_FAMILIES_SOURCE = TOOL_DIR / "fixtures" / "source_families_two_tenants.json"

# The object side the attachment bytes are imported from. It is the
# reconciler's own fixture: the byte digest and the finding vocabulary come
# from there, so the two halves of MIG-16 cannot drift apart.
DEFAULT_ATTACHMENT_SOURCE = (TOOL_DIR.parent / "reconcile" / "fixtures"
                              / "attachments" / "source")

# The tenant-tagged id mapping. These are the same bases the reconciler is
# driven with (`reconcile.py --id-base tenant-a=0 --id-base tenant-b=900000`),
# so the ids written here are the ids the JSON reconciliation checks expect.
DEFAULT_ID_BASES = {"tenant-a": 0, "tenant-b": 900000}

# The only database this script may touch: the workflow's own synthetic
# replay database, spelled exactly as the workflow spells it. No other URL,
# no query options, no other host -- this is a CI-only fixture, so a loosely
# accepted DSN (an empty host, a service name, an extra option) is refused
# rather than parsed and half-accepted.
CI_REPLAY_DATABASE_URL = "postgres://canvas:canvas@localhost:5432/canvas_replay"

# The operator has to say that the database is disposable.
DISPOSABLE_ACK_ENV = "MIG16_IMPORT_DISPOSABLE"
DISPOSABLE_ACK_VALUES = {"1", "true", "yes"}

# The disposable database prefix. Nothing else may be written to or dropped.
DB_PREFIX = "mig16_import_"

# The generated name shape: the prefix, a pid and a millisecond.
DB_NAME_PATTERN = re.compile(rf"{re.escape(DB_PREFIX)}\d+_\d+")


class ImportFailure(RuntimeError):
    """The import did not finish; the transaction rolled back."""


class _Rollback(Exception):
    """Raised to roll a control transaction back."""


# ---------------------------------------------------------------------------
# the disposable database
# ---------------------------------------------------------------------------

def refusal_reason(url: str | None,
                   environ: dict[str, str] | None = None) -> str | None:
    """Why this run must not touch the database, or None when it may.

    The URL is compared as a string against the one fixed CI database, so a
    DSN with another host, another database, extra query options or an empty
    host is refused outright instead of being parsed and half-accepted.
    """
    if not url:
        return "DATABASE_URL is not set"
    if url.strip() != CI_REPLAY_DATABASE_URL:
        return (f"DATABASE_URL is not the fixed synthetic CI database "
                f"(expected exactly {CI_REPLAY_DATABASE_URL})")
    env = os.environ if environ is None else environ
    ack = (env.get(DISPOSABLE_ACK_ENV) or "").strip().lower()
    if ack not in DISPOSABLE_ACK_VALUES:
        return (f"{DISPOSABLE_ACK_ENV} is not set: the database must be "
                f"acknowledged disposable")
    return None


def refuse_unless_ci_disposable(url: str | None,
                                environ: dict[str, str] | None = None) -> None:
    """Stop the run unless it may touch the CI replay database.

    The refusal is raised before anything is connected to, so a run that
    points somewhere else never reaches the server at all.
    """
    reason = refusal_reason(url, environ)
    if reason is not None:
        raise ImportFailure(reason)


def maintenance_url(url: str) -> str:
    """The same server, connected to the maintenance database."""
    params = conninfo_to_dict(url)
    params["dbname"] = "postgres"
    return make_conninfo(**params)


def database_url_for(url: str, name: str) -> str:
    """The same server, connected to the named database."""
    params = conninfo_to_dict(url)
    params["dbname"] = name
    return make_conninfo(**params)


def create_database(url: str, name: str) -> None:
    """Create the disposable database. The caller owns it only once this returns.

    An existing database with that name is refused: a run never reuses a
    database it did not create.
    """
    with psycopg.connect(maintenance_url(url), autocommit=True) as conn:
        with conn.cursor() as cur:
            cur.execute("SELECT 1 FROM pg_database WHERE datname = %s", (name,))
            if cur.fetchone():
                raise ImportFailure(
                    f"database {name!r} already exists: refusing to reuse it")
            cur.execute(sql.SQL("CREATE DATABASE {}").format(sql.Identifier(name)))


def drop_owned_database(url: str, name: str, created: bool) -> bool:
    """Drop the disposable database -- but only one this run created.

    `created` is only true after CREATE DATABASE succeeded, and the name is
    re-checked against the generated pattern, so a caller-supplied or
    borrowed database is never dropped.
    """
    if not created:
        return False
    if not DB_NAME_PATTERN.fullmatch(name):
        raise ImportFailure(
            f"refusing to drop {name!r}: it is not a database this run generated")
    with psycopg.connect(maintenance_url(url), autocommit=True) as conn:
        conn.execute(sql.SQL("DROP DATABASE IF EXISTS {} WITH (FORCE)")
                     .format(sql.Identifier(name)))
    return True


_DISPOSABLE_DATABASE_NAME: str | None = None


def disposable_database_name() -> str:
    """A name no other run can pick: the pid and the millisecond.

    It is computed ONCE per process. A name that is recomputed on every
    call is a name that changes under the caller: the millisecond ticks
    between two calls, the run creates the database under one name and
    drops it under another, and the guard that checks the name against
    the one the run used fails at random.
    """
    global _DISPOSABLE_DATABASE_NAME
    if _DISPOSABLE_DATABASE_NAME is None:
        _DISPOSABLE_DATABASE_NAME = f"{DB_PREFIX}{os.getpid()}_{int(time.time() * 1000)}"
    return _DISPOSABLE_DATABASE_NAME


# ---------------------------------------------------------------------------
# the schema
# ---------------------------------------------------------------------------

def apply_migrations(conn) -> list[str]:
    """Apply the star-db schema files, file by file, each in one transaction.

    This is a RAW SQL REHEARSAL: the files are fed to PostgreSQL directly.
    The production runner is `star_db::MIGRATOR` (sqlx), which this does not
    reproduce -- it applies the same files in the same order, but it is not
    the port's own boot path and it proves nothing about sqlx behaviour.
    """
    files = sorted(MIGRATION_DIR.glob("*.sql"))
    if not files:
        raise ImportFailure(f"no migration files under {MIGRATION_DIR}")
    applied: list[str] = []
    for path in files:
        script = path.read_text()
        try:
            with conn.transaction():
                conn.execute(script)
        except Exception as exc:  # noqa: BLE001 - the file name is the context
            raise ImportFailure(f"migration {path.name} failed: {exc}") from exc
        applied.append(path.name)
    return applied


# ---------------------------------------------------------------------------
# the source rows and the id mapping
# ---------------------------------------------------------------------------

def load_source(path: pathlib.Path) -> dict:
    """One source dataset, with the tables the importer needs present.

    A missing table is an empty table, not an error: the shared source does
    not carry every family.
    """
    return families.load_source(pathlib.Path(path))


def map_id(bases: dict[str, int], tenant: str, source_id: int) -> int:
    """The target id of a tenant-scoped source row: the tenant's base + id.

    This is the reconciler's rule, spelled the way the importer needs it.
    """
    return families.map_id(bases, tenant, source_id)


def account_depth(row: dict, by_id: dict[int, dict]) -> int:
    """How deep the account sits in the source hierarchy (root first)."""
    return families._account_depth(row, by_id)


def build_rows(source: dict, bases: dict[str, int]) -> tuple[list[dict], list[dict]]:
    """The accounts and courses to write, with their mapped ids.

    The full family builder is `families.build_family_rows`; this keeps the
    accounts-and-courses slice the edge check works on, and it keeps the
    older strict behaviour: a course whose account the source does not hold
    is an error here, not a quarantined row. A course the source itself
    rejects is skipped, as it always was.
    """
    built = families.build_family_rows(source, bases)
    accounts = built["families"]["accounts"]
    courses = built["families"]["courses"]
    by_id = {row["id"] for row in source["tables"]["accounts"]["rows"]}
    for row in courses:
        account_id = row.get("source_account_id")
        if account_id is not None and account_id not in by_id:
            raise ImportFailure(
                f"course {row['source_id']} references account {account_id}, "
                f"which the source does not hold")
    return accounts, courses


# ---------------------------------------------------------------------------
# the import
# ---------------------------------------------------------------------------

def snapshot(conn) -> dict:
    """The persisted state, in a comparable form."""
    with conn.cursor() as cur:
        cur.execute("SELECT id, name, parent_account_id, workflow_state "
                    "FROM accounts ORDER BY id")
        accounts = cur.fetchall()
        cur.execute("SELECT id, name, course_code, account_id, workflow_state "
                    "FROM courses ORDER BY id")
        courses = cur.fetchall()
    return {"accounts": accounts, "courses": courses}


# ---------------------------------------------------------------------------
# the checks
# ---------------------------------------------------------------------------

def check_foreign_key(conn) -> str:
    """The foreign key the account/course edge rests on, read from the catalog."""
    with conn.cursor() as cur:
        cur.execute(
            "SELECT con.conname, pg_get_constraintdef(con.oid) "
            "FROM pg_constraint con "
            "JOIN pg_class rel ON rel.oid = con.conrelid "
            "JOIN pg_namespace ns ON ns.oid = rel.relnamespace "
            "WHERE ns.nspname = 'public' AND rel.relname = 'courses' "
            "  AND con.contype = 'f' "
            "  AND con.confrelid = 'public.accounts'::regclass")
        rows = cur.fetchall()
    if not rows:
        raise ImportFailure("courses.account_id has no foreign key to accounts")
    name, definition = rows[0]
    if "account_id" not in definition:
        raise ImportFailure(f"unexpected foreign key on courses: {definition}")
    return f"{name} {definition}"


def check_edges(persisted: dict, accounts: list[dict], courses: list[dict],
                source: dict, bases: dict[str, int]) -> list[str]:
    """Check the persisted edges against the schema and the mapping.

    `persisted` is the snapshot the database returned, so the check can be
    exercised offline as well as against a live database.
    """
    problems: list[str] = []
    persisted_accounts = {row[0]: row for row in persisted["accounts"]}
    persisted_courses = {row[0]: row for row in persisted["courses"]}

    # the tenant roots, mapped
    tenant_roots = {t["key"]: map_id(bases, t["key"], t["root_account_id"])
                    for t in source["tenants"]}

    # every account the import wrote is persisted, with its mapped parent
    for row in accounts:
        got = persisted_accounts.get(row["target_id"])
        if got is None:
            problems.append(f"account {row['target_id']} was not persisted")
            continue
        if got[1] != row["name"]:
            problems.append(
                f"account {row['target_id']} name {got[1]!r} != {row['name']!r}")
        if got[2] != row["parent_target_id"]:
            problems.append(
                f"account {row['target_id']} parent {got[2]} != "
                f"{row['parent_target_id']}")

    # every course the import wrote is persisted, pointing at its account
    for row in courses:
        got = persisted_courses.get(row["target_id"])
        if got is None:
            problems.append(f"course {row['target_id']} was not persisted")
            continue
        if got[3] != row["account_target_id"]:
            problems.append(
                f"course {row['target_id']} account_id {got[3]} != "
                f"{row['account_target_id']}")
        if got[3] not in persisted_accounts:
            problems.append(
                f"course {row['target_id']} points at account {got[3]}, "
                f"which is not persisted")

    # no course crosses into the other tenant, and every account reaches the
    # root of its own tenant
    def root_of(account_id: int) -> int | None:
        """Walk the persisted parent chain to the account's root.

        `None` means the chain does not resolve: a dangling parent, or a
        cycle.
        """
        seen: set[int] = set()
        current = account_id
        root = None
        while current is not None:
            if current in seen:
                return None  # a cycle is not a root
            seen.add(current)
            row = persisted_accounts.get(current)
            if row is None:
                return None
            root = current
            current = row[2]
        return root

    for target_id, got in persisted_courses.items():
        account_id = got[3]
        root = root_of(account_id)
        if root is None:
            problems.append(
                f"course {target_id} points at account {account_id}, whose "
                f"parent chain does not resolve")
            continue
        tenant = next((key for key, value in tenant_roots.items() if value == root), None)
        if tenant is None:
            problems.append(
                f"course {target_id} reaches root account {root}, which is no "
                f"tenant root")
            continue
        owner = next((row for row in courses if row["target_id"] == target_id), None)
        if owner is not None and owner["account_target_id"] != account_id:
            problems.append(
                f"course {target_id} was written for another tenant")
        for other_key, other_root in tenant_roots.items():
            if other_key == tenant:
                continue
            if root == other_root:
                problems.append(
                    f"course {target_id} resolves into tenant {other_key}")

    return problems


def control_target_account(accounts: list[dict],
                           courses: list[dict]) -> dict | None:
    """The account the control points the course at.

    It is an ACCOUNT of another tenant, not another COURSE of another
    tenant. A tenant does not have to hold a course -- in a real Canvas
    install every course may sit in one account -- and the control is
    about the edge, not about the shape of the course table.

    `None` means the source holds a single tenant, so there is nothing to
    point the course at and the control cannot be exercised.
    """
    if not courses:
        raise ImportFailure("the control needs at least one course")
    victim = courses[0]
    victim_account = next((a for a in accounts
                            if a["target_id"] == victim["account_target_id"]), None)
    victim_tenant = ((victim_account or {}).get("tenant")
                     or victim.get("tenant"))
    return next((a for a in accounts
                 if a.get("tenant") is not None
                 and a.get("tenant") != victim_tenant
                 and a["target_id"] != victim["account_target_id"]), None)


def check_control(conn, accounts: list[dict], courses: list[dict],
                  source: dict, bases: dict[str, int]) -> list[str] | None:
    """Prove the edge check can turn red.

    One imported course is pointed at another tenant's account, and the
    check has to report it. Without this the check would only ever say "OK",
    which is a ratchet and not a gate. The change is rolled back afterwards.
    """
    other = control_target_account(accounts, courses)
    if other is None:
        return None
    victim = courses[0]
    problems: list[str] = []
    try:
        with conn.transaction():
            with conn.cursor() as cur:
                cur.execute("UPDATE courses SET account_id = %s WHERE id = %s",
                            (other["target_id"], victim["target_id"]))
            problems = check_edges(snapshot(conn), accounts, courses, source, bases)
            if not problems:
                raise ImportFailure(
                    f"the edge check did not notice course {victim['target_id']} "
                    f"pointing at another tenant's account")
            raise _Rollback
    except _Rollback:
        pass
    return problems


def reject_invalid_relationship(conn, bogus_account_id: int) -> tuple[str | None, str]:
    """One invalid relationship: a course pointing at an account that is not there.

    PostgreSQL itself has to refuse it, and the refusal has to be the foreign
    key (SQLSTATE 23503), not a check this script made.
    """
    before = len(snapshot(conn)["courses"])
    sqlstate = None
    detail = ""
    try:
        with conn.transaction():
            with conn.cursor() as cur:
                cur.execute(
                    "INSERT INTO courses (id, name, course_code, account_id, "
                    "workflow_state) VALUES (%s, %s, %s, %s, %s)",
                    (9_000_000_001, "Invalid Relationship Course", "X-999",
                     bogus_account_id, "available"))
    except psycopg.errors.ForeignKeyViolation as exc:
        sqlstate = exc.sqlstate
        detail = str(exc).splitlines()[0]
    after = len(snapshot(conn)["courses"])
    if sqlstate is None:
        raise ImportFailure(
            "the invalid relationship was accepted: courses.account_id does not "
            "reject an account that does not exist")
    if after != before:
        raise ImportFailure(
            f"the rejected course still changed the row count ({before} -> {after})")
    return sqlstate, detail


# ---------------------------------------------------------------------------
# the grade states
# ---------------------------------------------------------------------------

def target_grade_states(states: dict[str, Any],
                         built: dict[str, Any]) -> dict[str, Any]:
    """The grade states, in the ids the database holds.

    `families.grade_states` reads the source, so it names the source ids.
    The database holds the mapped ids, and a tenant-scoped row's mapped id
    is not its source id: the check has to ask about the row the database
    actually holds, or it asks about a row that was never written and
    finds nothing. A missing grade checked against a source id would pass
    for the wrong reason -- it would be looking for a submission that
    cannot exist.

    A user id is global in this source, so it is carried through as it is.
    """
    submissions = {row["source_id"]: row["target_id"]
                   for row in built["families"]["submissions"]}
    assignments = {row["source_id"]: row["target_id"]
                   for row in built["families"]["assignments"]}
    out: dict[str, Any] = {}
    for state in ("null_grade", "zero_grade", "excused"):
        ids: list[Any] = []
        for source_id in states.get(state, []):
            target = submissions.get(source_id)
            if target is None:
                raise ImportFailure(
                    f"the source holds submission {source_id} in the "
                    f"{state} state, but the import holds no such row")
            ids.append(target)
        out[state] = ids
    missing: list[list[Any]] = []
    for pair in states.get("missing", []):
        assignment_id, user_id = pair[0], pair[1]
        target = assignments.get(assignment_id)
        if target is None:
            raise ImportFailure(
                f"the source holds assignment {assignment_id} with a missing "
                f"grade, but the import holds no such row")
        missing.append([target, user_id])
    out["missing"] = missing
    return out


def check_grade_states(conn, states: dict[str, Any]) -> list[str]:
    """The four grade states are four states in the database.

    An explicit null grade, an explicit zero grade, an excused submission
    and a missing grade are four different things, and a run that collapsed
    two of them would still have the same number of rows. The check reads
    the database and asks which state each row is in.
    """
    problems: list[str] = []
    with conn.cursor() as cur:
        for submission_id in states["null_grade"]:
            cur.execute("SELECT grade, score, excused FROM submissions WHERE id = %s",
                        (submission_id,))
            row = cur.fetchone()
            if row is None:
                problems.append(f"submission {submission_id} was not persisted")
                continue
            if row[0] is not None:
                problems.append(f"submission {submission_id} holds the grade "
                                f"{row[0]!r}, not a null grade")
            if row[2] is True:
                problems.append(f"submission {submission_id} is excused, not a "
                                f"null grade")
        for submission_id in states["zero_grade"]:
            cur.execute("SELECT grade, score, excused FROM submissions WHERE id = %s",
                        (submission_id,))
            row = cur.fetchone()
            if row is None:
                problems.append(f"submission {submission_id} was not persisted")
                continue
            if families.canon_grade(row[0]) != "0":
                problems.append(f"submission {submission_id} holds the grade "
                                f"{row[0]!r}, not an explicit zero")
            if row[1] is None:
                problems.append(f"submission {submission_id} holds no score, "
                                f"not an explicit zero")
            elif families.canon_number(row[1]) != "0":
                problems.append(f"submission {submission_id} holds the score "
                                f"{row[1]!r}, not an explicit zero")
        for submission_id in states["excused"]:
            cur.execute("SELECT grade, score, excused FROM submissions WHERE id = %s",
                        (submission_id,))
            row = cur.fetchone()
            if row is None:
                problems.append(f"submission {submission_id} was not persisted")
                continue
            if row[2] is not True:
                problems.append(f"submission {submission_id} holds "
                                f"excused={row[2]!r}, not an excused submission")
            if row[0] is not None:
                problems.append(f"submission {submission_id} is excused but "
                                f"holds the grade {row[0]!r}")
        for assignment_id, user_id in states["missing"]:
            cur.execute("SELECT id FROM submissions WHERE assignment_id = %s "
                        "AND user_id = %s", (assignment_id, user_id))
            if cur.fetchone() is not None:
                problems.append(
                    f"assignment {assignment_id} and user {user_id} have a "
                    f"submission row, but the source holds no grade for them")
    return problems


def check_grade_control(conn, expected: dict[str, list],
                        submission_id: int,
                        ignore: dict[str, set] | None = None) -> list[str]:
    """Prove the canonical comparison can turn red on a changed grade.

    One score is changed inside a transaction that is rolled back. The
    canonical comparison has to report the change, and the row count has to
    stay the same -- that is the point: a count cannot see this, the
    canonical rows can.
    """
    problems: list[str] = []
    try:
        with conn.transaction():
            with conn.cursor() as cur:
                # The score is moved by one, not set to a constant: a row
                # whose score is already 1 would not change, and a control
                # that cannot change anything proves nothing.
                cur.execute("UPDATE submissions SET score = "
                            "COALESCE(score, 0) + 1 WHERE id = %s",
                            (submission_id,))
            got = writers.snapshot(conn)
            differences = writers.compare_states(expected, got, ignore)
            if not differences:
                raise ImportFailure(
                    "the canonical comparison did not notice the changed score")
            counts_want = {table: len(rows) for table, rows in expected.items()}
            counts_got = {
                table: len([key for key, _ in rows
                            if key not in (ignore or {}).get(table, set())])
                for table, rows in got.items()}
            if counts_want != counts_got:
                raise ImportFailure(
                    "the changed score changed a row count, so the control is "
                    "not measuring what it claims")
            problems = differences
            raise _Rollback
    except _Rollback:
        pass
    return problems


# ---------------------------------------------------------------------------
# the file bytes
# ---------------------------------------------------------------------------

def check_downloads(conn, records: list[dict[str, Any]]) -> list[str]:
    """One authorized download and one denial, over the imported rows.

    The attachment is filed under a submission, so the submission's course
    decides. A caller who holds `manage_grades` on that course -- a teacher
    or a TA -- may download; a caller who does not may not, and a refusal
    returns no size and no digest.
    """
    problems: list[str] = []
    submissions = {row["id"]: row
                   for row in writers.rows_of_table(conn, "submissions")}
    assignments = {row["id"]: row
                   for row in writers.rows_of_table(conn, "assignments")}
    enrollments = writers.rows_of_table(conn, "enrollments")
    persisted = writers.rows_of_table(conn, "attachments")

    for record in records:
        attachment = next((row for row in persisted
                           if row.get("uuid") == record["object_key"]), None)
        if attachment is None:
            problems.append(f"the object key {record['object_key']!r} has no "
                            f"attachment row")
            continue
        course_id = None
        submission = submissions.get(attachment.get("context_id"))
        if submission is not None:
            assignment = assignments.get(submission.get("assignment_id"))
            if assignment is not None:
                course_id = assignment.get("course_id")
        grader = next((enrollment["user_id"] for enrollment in enrollments
                       if enrollment.get("course_id") == course_id
                       and (enrollment.get("type") in object_bytes.GRADER_ROLE_TYPES
                            or enrollment.get("role") in object_bytes.GRADER_ROLES)),
                      None)
        if grader is None:
            problems.append(f"the attachment {attachment.get('uuid')!r} has no "
                            f"caller holding manage_grades on course {course_id}")
            continue
        allowed = object_bytes.download_decision(
            attachment, grader, submissions, assignments, enrollments,
            byte_size=record["size"], byte_digest=record["sha256"])
        if not allowed["allowed"]:
            problems.append(f"the download of {attachment.get('uuid')!r} by the "
                            f"grader was refused: {allowed['reason']}")
            continue
        if allowed["size"] != record["size"] or allowed["digest"] != record["sha256"]:
            problems.append(f"the authorized download of {attachment.get('uuid')!r} "
                            f"did not carry the bytes")
        # a caller with no right on that course
        outsider = next((enrollment["user_id"] for enrollment in enrollments
                         if enrollment.get("course_id") != course_id), None)
        if outsider is None:
            problems.append(f"the attachment {attachment.get('uuid')!r} has no "
                            f"caller to deny")
            continue
        denied = object_bytes.download_decision(
            attachment, outsider, submissions, assignments, enrollments,
            byte_size=record["size"], byte_digest=record["sha256"])
        if denied["allowed"]:
            problems.append(f"the download of {attachment.get('uuid')!r} by a "
                            f"caller with no right was allowed")
        if denied["size"] is not None or denied["digest"] is not None:
            problems.append(f"the denied download of {attachment.get('uuid')!r} "
                            f"leaked the size or the digest")
    return problems


def corrupt_one_byte(path: pathlib.Path) -> None:
    """Change one byte of a file without changing its length.

    A same-size change is the case a size check cannot see and a digest
    can, so the control keeps the length the same on purpose.
    """
    data = bytearray(path.read_bytes())
    if not data:
        return
    data[len(data) // 2] ^= 0x01
    path.write_bytes(bytes(data))


# ---------------------------------------------------------------------------
# the run
# ---------------------------------------------------------------------------

def parse_id_base(values: list[str]) -> dict[str, int]:
    """The tenant-tagged id bases, with the command line over the defaults.

    The defaults are the reconciler's own bases, so the ids written here are
    the ids the JSON reconciliation expects.
    """
    bases = dict(DEFAULT_ID_BASES)
    for value in values:
        if "=" not in value:
            raise ImportFailure(f"--id-base wants tenant=base, got {value!r}")
        tenant, _, base = value.partition("=")
        try:
            bases[tenant.strip()] = int(base.strip())
        except ValueError as exc:
            raise ImportFailure(f"--id-base wants tenant=base, got {value!r}") from exc
    return bases


def write_families(conn, built: dict, interrupt_at: str | None = None,
                   fail_after: int | None = None) -> dict[str, Any]:
    """Write the families in the order the foreign keys demand.

    A family the progress table already marks done is skipped: that is what
    a restart is. The families that are not marked are written, and the
    enrollment's role id is resolved from the roles table just before the
    enrollments are written -- the source names the base role type, the
    schema points at a role row, and the role has to exist before the
    enrollment can point at it.

    `interrupt_at` makes the write of that family fail on purpose, so the
    run can show what an interrupted import leaves behind.
    """
    already = writers.completed_families(conn)
    written: list[str] = []
    for family in families.FAMILY_ORDER:
        if family in already:
            continue
        rows = built["families"][family]
        if family == "enrollments":
            problems = writers.resolve_role_ids(conn, rows)
            if problems:
                raise ImportFailure("; ".join(problems))
        if family == interrupt_at:
            writers.write_family(conn, family, rows, fail_after=fail_after)
        writers.write_family(conn, family, rows)
        written.append(family)
    return {"written": written, "skipped": sorted(already)}


def seeded_ignore(seeded_ids: dict[str, set],
                  written: dict[str, set]) -> tuple[dict[str, set],
                                                   dict[str, list]]:
    """The seeded rows to ignore, and the seeded rows the import replaced.

    A seeded row the import did not touch stays the schema's own, so the
    comparison ignores it. A seeded row the import landed on is the
    import's row now: it is NOT ignored, so the comparison sees what was
    written, and it is reported, so the replacement is not hidden.
    """
    replaced = {table: sorted(seeded_ids[table] & written.get(table, set()))
                for table in seeded_ids}
    replaced = {table: ids for table, ids in replaced.items() if ids}
    ignore = {table: ids - set(replaced.get(table, ()))
              for table, ids in seeded_ids.items()}
    return ignore, replaced


def run(args) -> int:
    """Do the whole rehearsal and print what it found.

    The order matters: the guards first, then the import (interrupted and
    resumed), then the content, the idempotence, the edges, the grades, the
    sequences, the bytes, the download decision and the recovery properties.
    """
    url = os.environ.get("DATABASE_URL")
    if not url:
        print("import_two_tenants: DATABASE_URL is not set", file=sys.stderr)
        return 2
    if psycopg is None:
        print("import_two_tenants: psycopg is not installed "
              "(pip install 'psycopg[binary]')", file=sys.stderr)
        return 2

    refuse_unless_ci_disposable(url)

    shared = load_source(args.source)
    extension = load_source(args.families)
    source = families.merge_sources(shared, extension)
    bases = parse_id_base(args.id_base)

    built = families.build_family_rows(source, bases)
    inventory = object_bytes.Inventory(args.attachment_source)
    attachments, attachment_quarantine = object_bytes.plan(
        built["families"]["attachments"], inventory)
    built["families"]["attachments"] = attachments
    built["quarantine"] = list(built["quarantine"]) + attachment_quarantine
    quarantined = built["quarantine"]

    name = disposable_database_name()
    report: list[str] = []
    created = False
    workdir = pathlib.Path(tempfile.mkdtemp(prefix="mig16-import-"))
    try:
        create_database(url, name)
        created = True
        report.append(f"database: {name} (disposable, created for this run)")

        with psycopg.connect(database_url_for(url, name)) as conn:
            # The source writes instants with a `Z` and the schema has both
            # `timestamp` and `timestamptz` columns. The session timezone
            # decides how a `Z` lands in a column that has no zone, so it is
            # pinned to UTC: the two sides then describe the same instant
            # whatever the server's timezone is.
            conn.execute("SET TIME ZONE 'UTC'")
            applied = apply_migrations(conn)
            report.append(f"schema: {len(applied)} migration files applied as raw "
                          f"SQL (a rehearsal, not the sqlx runner)")
            writers.create_bookkeeping(conn)

            # ---- the import, interrupted half way ------------------------
            # The families are written one transaction at a time, and the
            # progress marker commits with the rows. An interruption in the
            # middle therefore leaves the earlier families done and the
            # interrupted one not done, with nothing half written.
            #
            # The rows the schema seeds (the built-in roles, the root
            # account) are not the import's, so they are read before the
            # import and are not counted as rows the import added.
            seeded = writers.snapshot(conn)
            seeded_ids = {table: {row[0] for row in rows}
                          for table, rows in seeded.items()}
            report.append(
                f"schema seed: {sum(len(rows) for rows in seeded.values())} "
                f"row(s) the schema holds before the import")

            # A row the schema seeds is not the import's row, so it is
            # ignored by the comparison -- unless the import landed on it.
            # An import that replaces a seeded row says so, and the
            # replaced row is compared: the seed is Canvas' root account
            # placeholder, and the import is what fills it in.
            written = writers.written_target_ids(built["families"])
            ignore, replaced = seeded_ignore(seeded_ids, written)
            for table, ids in sorted(replaced.items()):
                report.append(
                    f"seeded rows: the import replaced {len(ids)} row(s) the "
                    f"schema seeds in {table} "
                    f"({', '.join(str(i) for i in ids)})")
            interrupted_at = "enrollments"
            try:
                write_families(conn, built, interrupt_at=interrupted_at,
                               fail_after=2)
            except writers.InjectedFailure:
                pass
            else:
                raise ImportFailure("the injected failure did not fire")
            done = writers.completed_families(conn)
            report.append(
                f"import: {len(done)} famil(y/ies) landed before the "
                f"interruption at {interrupted_at}")

            # ---- the restart ---------------------------------------------
            # The restart reads the progress and finishes the rest: the
            # families that already landed are skipped, so the work that
            # was not lost is not repeated. The rows it produces have to be
            # the rows an uninterrupted import would have produced, which is
            # the canonical state of the source.
            restart = write_families(conn, built)
            if len(writers.completed_families(conn)) != len(families.FAMILY_ORDER):
                raise ImportFailure(
                    "the restart did not finish every family")
            report.append(
                f"restart: {len(restart['skipped'])} famil(y/ies) skipped as "
                f"done, {len(restart['written'])} written")

            expected = writers.expected_state(built["families"])
            state = writers.snapshot(conn)
            differences = writers.compare_states(expected, state, ignore)
            if differences:
                raise ImportFailure("; ".join(differences))
            report.append(
                f"content: {len(expected)} table(s) hold the canonical rows the "
                f"source describes")

            # ---- the atomicity of one family -----------------------------
            before = writers.snapshot(conn)
            done_before = writers.completed_families(conn)
            try:
                writers.write_family(conn, "accounts",
                                     built["families"]["accounts"], fail_after=1)
            except writers.InjectedFailure:
                pass
            else:
                raise ImportFailure("the injected failure did not fire")
            if writers.snapshot(conn) != before:
                raise ImportFailure(
                    "a failed family left rows behind: the transaction did not "
                    "roll back")
            if writers.completed_families(conn) != done_before:
                raise ImportFailure(
                    "a failed family left a progress marker behind")
            report.append(
                "atomicity: a failed family left the database and the progress "
                "marker as they were")

            # ---- idempotence ---------------------------------------------
            for family in families.FAMILY_ORDER:
                writers.write_family(conn, family, built["families"][family])
            after = writers.snapshot(conn)
            if after != before:
                problems = writers.compare_states(before, after)
                raise ImportFailure(
                    "the import is not idempotent: a second run changed the "
                    f"rows ({problems[0] if problems else 'unknown'})")
            report.append(
                "idempotence: a second application changed nothing -- no "
                "duplicated user, relationship, grade or object")

            # ---- retry ----------------------------------------------------
            try:
                writers.write_family(conn, "submissions",
                                     built["families"]["submissions"], fail_after=1)
            except writers.InjectedFailure:
                pass
            else:
                raise ImportFailure("the injected failure did not fire")
            if writers.snapshot(conn) != before:
                raise ImportFailure("a failed run changed the rows it started from")
            writers.write_family(conn, "submissions",
                                 built["families"]["submissions"])
            if writers.snapshot(conn) != before:
                raise ImportFailure("the retry did not land on the same state")
            report.append("retry: a failed family changed nothing, and the retry "
                          "landed on the same state")

            # ---- the edges the schema has to hold -------------------------
            fk = check_foreign_key(conn)
            report.append(f"foreign key: {fk}")
            accounts, courses = build_rows(source, bases)
            problems = check_edges(snapshot(conn), accounts, courses, source, bases)
            if problems:
                raise ImportFailure("; ".join(problems))
            report.append(
                f"edges: {len(courses)} course(s) resolve to an account in their own tenant")

            # the check itself has to be able to fail
            control_problems = check_control(conn, accounts, courses, source, bases)
            if writers.snapshot(conn)["courses"] != before["courses"]:
                raise ImportFailure("the control left a changed row behind")
            if control_problems is None:
                report.append(
                    "control: not exercised -- the source holds one tenant, so "
                    "there is no other tenant's account to point the course at")
            else:
                report.append(
                    f"control: the edge check rejected a course pointing at the other "
                    f"tenant ({control_problems[0]})")

            # ---- one invalid relationship must be refused ------------------
            # An id no source can hold: a tenant's base plus an id far past
            # anything the source uses. The tenant is the first one the
            # bases name, so the id does not depend on the shape of the
            # source.
            bogus = (map_id(bases, sorted(bases)[0], 9_999_999) if bases
                     else 9_999_999)
            sqlstate, detail = reject_invalid_relationship(conn, bogus)
            report.append(
                f"negative control: a course pointing at account {bogus} was "
                f"refused with SQLSTATE {sqlstate} ({detail})")

            # ---- the four grade states ------------------------------------
            refused = {(entry["table"], str(entry["source_id"]))
                       for entry in quarantined}
            states = target_grade_states(families.grade_states(source, refused),
                                         built)
            problems = check_grade_states(conn, states)
            if problems:
                raise ImportFailure("; ".join(problems))
            report.append(
                f"grades: {len(states['null_grade'])} null grade(s), "
                f"{len(states['zero_grade'])} explicit zero(s), "
                f"{len(states['excused'])} excused, "
                f"{len(states['missing'])} missing grade(s) -- four states, "
                f"kept apart")

            grade_control_id = next((sid for state in ("zero_grade",
                                                        "null_grade", "excused")
                                     for sid in states.get(state, [])), None)
            if grade_control_id is None:
                report.append("grade control: not exercised -- the source holds "
                              "no submission whose score could be changed")
            else:
                control = check_grade_control(conn, expected, grade_control_id,
                                              ignore)
                report.append(
                    f"grade control: the canonical comparison rejected a changed "
                    f"score with the same row count ({control[0]})")

            # ---- the sequences, before anything writes a new row ----------
            writers.realign_sequences(conn)
            problems = writers.check_sequences(conn)
            if problems:
                raise ImportFailure("; ".join(problems))
            report.append(
                f"sequences: {len(writers.WRITTEN_TABLES)} id sequence(s) realigned "
                f"past the imported ids")
            probe = writers.probe_new_write(conn, "submissions")
            if probe is not None:
                new_id, max_id = probe
                if new_id <= max_id:
                    raise ImportFailure(
                        f"the submissions id sequence handed out {new_id}, which "
                        f"is not past the imported max id {max_id}")
                report.append(
                    f"new write: the submissions sequence handed out {new_id} "
                    f"(the imported max id is {max_id})")
            probe = writers.probe_new_write(conn, "accounts")
            if probe is not None:
                new_id, max_id = probe
                if new_id <= max_id:
                    raise ImportFailure(
                        f"the accounts id sequence handed out {new_id}, which "
                        f"is not past the imported max id {max_id}")
                report.append(
                    f"new write: the accounts sequence handed out {new_id} "
                    f"(the imported max id is {max_id})")

            # ---- the file bytes -------------------------------------------
            imported_side = workdir / "imported"
            written_bytes = object_bytes.import_bytes(args.attachment_source,
                                                      imported_side, attachments)
            report.append(
                f"objects: {len(written_bytes['manifest']['attachments'])} "
                f"attachment byte(s) imported")
            if not attachments:
                # A source with no objects cannot prove anything about the
                # bytes, and a check that reports "OK" without having looked
                # is a ratchet. The three lines below say the checks were
                # NOT exercised, and why.
                report.append(
                    "bytes: not exercised -- the source holds no attachment "
                    "bytes to compare")
                report.append(
                    "download: not exercised -- the source holds no attachment "
                    "bytes to download")
                report.append(
                    "byte control: not exercised -- the source holds no "
                    "attachment bytes to change")
            else:
                comparison = object_bytes.compare(args.attachment_source,
                                                  imported_side)
                if not comparison["ok"]:
                    raise ImportFailure(
                        "the attachment bytes do not agree: "
                        + "; ".join(str(finding)
                                    for finding in comparison["findings"]))
                report.append(
                    "bytes: the imported attachments agree with the source on "
                    "id, tenant, context, size and sha256")
                problems = object_bytes.crosswalk(
                    attachments, writers.rows_of_table(conn, "attachments"),
                    inventory)
                if problems:
                    raise ImportFailure("; ".join(problems))
                report.append(
                    "bytes: every object key is the uuid of one attachment row, "
                    "with the mapped context and the measured size")
                problems = check_downloads(conn, attachments)
                if problems:
                    raise ImportFailure("; ".join(problems))
                report.append(
                    "download: one authorized download returned the bytes, and "
                    "one denial returned neither size nor digest")

                # the byte comparison has to be able to turn red
                first = attachments[0]
                target = imported_side / f"{first['object_tenant']}/{first['filename']}"
                corrupt_one_byte(target)
                control = object_bytes.compare(args.attachment_source,
                                                imported_side)
                if control["ok"]:
                    raise ImportFailure(
                        "the byte comparison did not notice a same-size change")
                report.append(
                    "byte control: a same-size change was rejected by the digest "
                    f"({control['findings'][0]['code']})")
                object_bytes.import_bytes(args.attachment_source, imported_side,
                                          attachments)
                if not object_bytes.compare(args.attachment_source,
                                            imported_side)["ok"]:
                    raise ImportFailure("the re-imported bytes do not agree")

            # ---- the write freeze and the delta replay --------------------
            report.extend(_check_recovery(conn))

            # ---- the writer switch and its rollback ----------------------
            report.extend(_check_writer_switch(conn))

            # ---- the quarantine -------------------------------------------
            report.append(
                f"quarantine: {len(quarantined)} row(s) refused, each with a "
                f"reason")
    finally:
        # Only a database this run created is dropped, and only under the
        # generated name. A create that did not succeed leaves nothing to
        # drop.
        if drop_owned_database(url, name, created):
            report.append(f"database: {name} dropped")
        shutil.rmtree(workdir, ignore_errors=True)

    # The title names the source that was imported: the synthetic fixture
    # and a real Canvas extraction are both valid inputs, and a report that
    # called a real extraction "synthetic" would be a lie.
    print(f"mig16 import ({source.get('name') or 'unnamed source'}, "
          f"disposable database)")
    for line in report:
        print(f"  {line}")
    print("mapping notes:")
    for family, note in built["notes"].items():
        print(f"  {family}: {note}")
    if quarantined:
        print("quarantined rows (with the reason):")
        for entry in quarantined:
            print(f"  {entry['table']} {entry['source_id']}: {entry['reason']}")
    print("OK")
    return 0


def _check_recovery(conn) -> list[str]:
    """Show what an old snapshot does, and what the procedure keeps.

    The later write is a real row: the id sequence hands it out, exactly as it
    would for a write that arrived after the snapshot was taken.

    Two kinds of write are proved, because they fail in opposite ways:

      * an INSERT, which the restore throws away and the replay has to
        bring back, and
      * a REMOVAL -- a revoked grant -- which the restore BRINGS BACK and
        the replay has to take away again. A replay that only adds and
        changes lets the revoked enrollment come back: the grant the
        revocation took away is alive again.
    """
    lines: list[str] = []
    table = "enrollments"
    snapshot_rows = recovery.live_rows(conn, table)

    # the write that arrived after the snapshot: a user and a course that
    # hold no enrollment yet
    pair = _free_enrollment_pair(conn)
    if pair is None:
        raise ImportFailure("the recovery check needs a user and a course "
                            "that hold no enrollment")
    with conn.cursor() as cur:
        cur.execute("SELECT id FROM roles WHERE base_role_type = "
                    "'StudentEnrollment' ORDER BY id LIMIT 1")
        role = cur.fetchone()
        cur.execute(
            "INSERT INTO enrollments (user_id, course_id, role, type, "
            "workflow_state, role_id) "
            "VALUES (%s, %s, 'student', 'StudentEnrollment', 'active', %s) "
            "RETURNING id",
            (pair[0], pair[1], role[0] if role else None))
        later_id = cur.fetchone()[0]
    lines.append(
        f"later write: enrollment {later_id} was created after the snapshot")

    # the negative control: an old snapshot discards it
    try:
        with conn.transaction():
            recovery.restore_snapshot(conn, table, snapshot_rows)
            after_restore = recovery.live_rows(conn, table)
            if later_id in after_restore:
                raise ImportFailure(
                    "the old snapshot kept the write that came after it")
            raise _Rollback
    except _Rollback:
        pass
    lines.append(
        f"snapshot: an old snapshot dropped the later write ({later_id}) -- the "
        f"failure the procedure has to answer")

    # the procedure: freeze, capture, restore, replay, unfreeze
    outcome = recovery.freeze_capture_restore_replay(conn, table, snapshot_rows)
    final = recovery.live_rows(conn, table)
    if later_id not in final:
        raise ImportFailure(
            "the freeze and delta replay did not keep the later write")
    if recovery.is_frozen(conn):
        raise ImportFailure("the writes were left frozen")
    lines.append(
        f"freeze: the delta held {outcome['delta_size']} write(s), and the "
        f"replay wrote {outcome['replayed']} row(s) back")
    lines.append(
        f"delta replay: the later write ({later_id}) survived the restore")

    lines.extend(_check_revocation(conn, table))
    return lines


def _check_revocation(conn, table: str) -> list[str]:
    """Prove a revoked grant does not come back.

    A revocation is a write: the enrollment is deleted after the snapshot
    was taken. The restore of the old snapshot BRINGS THE ROW BACK -- that
    is what a restore does -- so the replay has to delete it again. A replay
    that leaves the removals out ends with the revoked enrollment in the
    table, and the grant is alive again.

    The end state is compared with the state the uninterrupted run reached,
    which is the state the table held before the restore.
    """
    lines: list[str] = []
    snapshot_rows = recovery.live_rows(conn, table)
    if not snapshot_rows:
        raise ImportFailure("the revocation check needs an enrollment to "
                            "revoke")

    # the enrollment that is revoked: the first one the table holds, so
    # the check does not depend on which id the sequence handed out.
    revoked_id = sorted(snapshot_rows)[0]

    # the revocation: the row is deleted after the snapshot was taken
    with conn.cursor() as cur:
        cur.execute(f"DELETE FROM {table} WHERE id = %s", (revoked_id,))

    # the state the uninterrupted run reached: the table without the row
    uninterrupted = recovery.live_rows(conn, table)
    if revoked_id in uninterrupted:
        raise ImportFailure("the revocation did not delete the enrollment")

    # the negative control: the restore of the old snapshot brings the
    # revoked row BACK. That is what a restore does, and it is exactly why
    # the delta has to carry the revocation.
    try:
        with conn.transaction():
            recovery.restore_snapshot(conn, table, snapshot_rows)
            after_restore = recovery.live_rows(conn, table)
            if revoked_id not in after_restore:
                raise ImportFailure(
                    "the old snapshot did not bring the revoked enrollment "
                    "back, so the rehearsal would prove nothing")
            raise _Rollback
    except _Rollback:
        pass
    lines.append(
        f"revocation: enrollment {revoked_id} was deleted after the snapshot; "
        f"the old snapshot brings it back, so the delta has to carry the "
        f"revocation")

    # the procedure: freeze, capture, restore, replay, unfreeze
    outcome = recovery.freeze_capture_restore_replay(conn, table, snapshot_rows)
    final = recovery.live_rows(conn, table)
    if revoked_id in final:
        raise ImportFailure(
            f"the delta replay brought the revoked enrollment {revoked_id} "
            f"back: the grant the revocation took away is alive again")
    if recovery.is_frozen(conn):
        raise ImportFailure("the writes were left frozen")
    lines.append(
        f"freeze: the delta held {outcome['delta_size']} write(s) and the "
        f"replay applied {outcome['replayed']} of them")

    # the end state has to be the state the uninterrupted run reached: the
    # same rows, with the same facts.
    if set(final) != set(uninterrupted):
        raise ImportFailure(
            "the end state after the replay is not the state the "
            "uninterrupted run reached")
    for key, row in uninterrupted.items():
        held = final.get(key)
        if held is None:
            raise ImportFailure(
                f"the end state after the replay does not hold the row {key} "
                f"the uninterrupted run reached")
        if families.canonical_facts(table, held) != families.canonical_facts(
                table, row):
            raise ImportFailure(
                f"the end state after the replay holds different facts for "
                f"the row {key} than the uninterrupted run reached")
    lines.append(
        f"delta replay: the revoked enrollment ({revoked_id}) stayed revoked, "
        f"and the end state equals the state the uninterrupted run reached")
    return lines


def _check_writer_switch(conn) -> list[str]:
    """Rehearse the writer switch and the rollback.

    The switch is the moment the writer of an entity changes. The write
    that happens DURING the switch is the one a cutover loses, so it is
    made on purpose and the rollback has to keep it. The control is what a
    restore of the old backup would have cost: a restored old backup is
    not write rollback.
    """
    lines: list[str] = []
    table = "enrollments"
    entity = "enrollments"

    # a job the old writer queued for the entity, and a second one that is
    # already finished: only the queued one is translated
    with conn.cursor() as cur:
        cur.execute(
            "INSERT INTO jobs (tag, workflow_state, strand, context_type, "
            "context_id) VALUES (%s, 'queued', %s, 'Course', 1) RETURNING id",
            (writer_switch.RAILS, f"{writer_switch.RAILS}:{entity}"))
        queued_id = cur.fetchone()[0]
        cur.execute(
            "INSERT INTO jobs (tag, workflow_state, strand, context_type, "
            "context_id) VALUES (%s, 'completed', %s, 'Course', 1) "
            "RETURNING id", (writer_switch.RAILS, f"{writer_switch.RAILS}:{entity}"))
        finished_id = cur.fetchone()[0]
    conn.commit()

    def write_during_the_switch(connection):
        """A write that lands while the writer is being switched."""
        pair = _free_enrollment_pair(connection)
        if pair is None:
            raise ImportFailure(
                "the writer switch needs a user and a course that hold no "
                "enrollment")
        with connection.cursor() as cur:
            cur.execute(
                "INSERT INTO enrollments (user_id, course_id, role, type, "
                "workflow_state, root_account_id) "
                "VALUES (%s, %s, 'student', 'StudentEnrollment', 'active', 1) "
                "RETURNING id", (pair[0], pair[1]))
            new_id = cur.fetchone()[0]
        connection.commit()
        return {"table": table, "id": new_id}

    switch_lines = writer_switch.rehearse_switch(
        conn, entity, (table,),
        old_writer=writer_switch.RAILS, new_writer=writer_switch.RUST,
        write_after=write_during_the_switch)
    lines.extend(switch_lines)
    # the queued job was translated to the new writer, the finished one was
    # left alone: a job nobody runs is a lost effect.
    with conn.cursor() as cur:
        cur.execute("SELECT tag, strand FROM jobs WHERE id = %s", (queued_id,))
        tag, strand = cur.fetchone()
        cur.execute("SELECT tag FROM jobs WHERE id = %s", (finished_id,))
        finished_tag = cur.fetchone()[0]
    if tag != writer_switch.RUST:
        raise ImportFailure(
            f"the queued job still names {tag!r}: the new worker only runs the "
            f"jobs that name its own tag, so the job nobody runs")
    if strand != f"{writer_switch.RUST}:{entity}":
        raise ImportFailure(
            f"the queued job still holds the strand {strand!r}: it competes "
            f"with the old writer's jobs for the same slot")
    if finished_tag != writer_switch.RAILS:
        raise ImportFailure(
            "a finished job was translated: it is history, not pending work")
    lines.append(
        f"jobs: the queued job was translated to {writer_switch.RUST} and the "
        f"finished one was left alone")

    # the switch state is left as it was: the rehearsal is a rehearsal.
    with conn.cursor() as cur:
        cur.execute("DELETE FROM jobs WHERE id = ANY(%s)",
                    ([queued_id, finished_id],))
    conn.commit()
    return lines


def _free_enrollment_pair(conn) -> tuple[Any, Any] | None:
    """A (user, course) pair that holds no enrollment yet.

    The later write has to be a row the schema would accept, so it needs a
    pair the unique constraint does not already hold.
    """
    with conn.cursor() as cur:
        cur.execute("SELECT id FROM courses ORDER BY id")
        courses = [row[0] for row in cur.fetchall()]
        cur.execute("SELECT id FROM users ORDER BY id")
        users = [row[0] for row in cur.fetchall()]
        cur.execute("SELECT user_id, course_id FROM enrollments")
        taken = {(row[0], row[1]) for row in cur.fetchall()}
    for course_id in courses:
        for user_id in users:
            if (user_id, course_id) not in taken:
                return user_id, course_id
    return None


def main(argv: list[str] | None = None) -> int:
    """The command line: parse the arguments and run.

    A refusal -- a wrong database, a missing acknowledgement, a failed
    check -- comes back as a non-zero exit status and a message on stderr,
    so the workflow step fails rather than passing quietly.
    """
    parser = argparse.ArgumentParser(
        description="Import the synthetic two-tenant dataset into a "
                    "disposable star-db PostgreSQL and verify the persisted "
                    "rows. CI-only: DATABASE_URL must be the fixed synthetic CI "
                    "database and the disposable acknowledgement must be set.")
    parser.add_argument("--source", type=pathlib.Path, default=DEFAULT_SOURCE,
                        help="the Rails-shaped synthetic source (default: %(default)s)")
    parser.add_argument("--families", type=pathlib.Path,
                        default=DEFAULT_FAMILIES_SOURCE,
                        help="the families the JSON reconciler does not model "
                             "(default: %(default)s)")
    parser.add_argument("--attachment-source", type=pathlib.Path,
                        default=DEFAULT_ATTACHMENT_SOURCE,
                        help="the object side the attachment bytes are imported "
                             "from (default: %(default)s)")
    parser.add_argument("--id-base", action="append", default=[],
                        metavar="TENANT=BASE",
                        help="the tenant-tagged id base (default: tenant-a=0, "
                             "tenant-b=900000)")
    args = parser.parse_args(argv)
    try:
        return run(args)
    except ImportFailure as exc:
        print(f"import_two_tenants: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
