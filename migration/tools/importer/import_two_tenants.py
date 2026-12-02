#!/usr/bin/env python3
"""Import a Rails-shaped synthetic two-tenant course/account set into a real
star-db PostgreSQL, and verify what the database actually persisted.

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
     not claim to reproduce it;
  3. imports the synthetic Rails-shaped accounts and courses with the same
     deterministic, tenant-tagged id mapping the reconciler uses
     (`tenant-a = 0`, `tenant-b = 900000`), so the ids the database holds are
     the ids the reconciliation checks call "the deterministic map";
  4. proves the import is idempotent (a second run changes nothing) and
     retryable (a failed run leaves nothing behind, and the next run lands on
     the same state);
  5. verifies the persisted account/course edges against the schema: every
     course resolves to an account, every account resolves to its own tenant's
     root, no course crosses into the other tenant, and the foreign key that
     makes those edges real is present in the catalog;
  6. rejects one invalid relationship -- a course pointing at an account that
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
import sys
import time

try:
    import psycopg
    from psycopg import sql
    from psycopg.conninfo import conninfo_to_dict, make_conninfo
except ImportError:  # pragma: no cover - the runner installs psycopg
    psycopg = None
    sql = None

TOOL_DIR = pathlib.Path(__file__).resolve().parent
MIGRATION_DIR = TOOL_DIR.parent.parent / "crates" / "star-db" / "migrations"
DEFAULT_SOURCE = TOOL_DIR.parent / "reconcile" / "fixtures" / "source_two_tenants.json"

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

ACCOUNT_UPSERT = """
INSERT INTO accounts (id, name, parent_account_id, workflow_state)
VALUES (%s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET name = EXCLUDED.name,
       parent_account_id = EXCLUDED.parent_account_id,
       workflow_state = EXCLUDED.workflow_state
"""

COURSE_UPSERT = """
INSERT INTO courses (id, name, course_code, account_id, workflow_state)
VALUES (%s, %s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET name = EXCLUDED.name,
       course_code = EXCLUDED.course_code,
       account_id = EXCLUDED.account_id,
       workflow_state = EXCLUDED.workflow_state
"""


class ImportFailure(RuntimeError):
    """The import did not finish; the transaction rolled back."""


class InjectedFailure(RuntimeError):
    """A deliberate mid-import failure, used to prove the retry path."""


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
    reason = refusal_reason(url, environ)
    if reason is not None:
        raise ImportFailure(reason)


def maintenance_url(url: str) -> str:
    """The same server, connected to the maintenance database."""
    params = conninfo_to_dict(url)
    params["dbname"] = "postgres"
    return make_conninfo(**params)


def database_url_for(url: str, name: str) -> str:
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
    data = json.loads(path.read_text())
    for key in ("tenants", "tables"):
        if key not in data:
            raise ImportFailure(f"{path}: missing {key!r}")
    for table in ("accounts", "courses"):
        data["tables"].setdefault(table, {"rows": []})
    return data


def map_id(bases: dict[str, int], tenant: str, source_id: int) -> int:
    base = bases.get(tenant)
    if base is None:
        raise ImportFailure(f"no id base for tenant {tenant!r}")
    return base + source_id


def account_depth(row: dict, by_id: dict[int, dict]) -> int:
    """How deep the account sits in the source hierarchy (root first)."""
    depth = 0
    current = row.get("parent_account_id")
    seen: set[int] = set()
    while current is not None and current in by_id and current not in seen:
        seen.add(current)
        depth += 1
        current = by_id[current].get("parent_account_id")
    return depth


def build_rows(source: dict, bases: dict[str, int]) -> tuple[list[dict], list[dict]]:
    """The accounts and courses to write, with their mapped ids."""
    rejected = {(r["table"], str(r["source_id"])) for r in source.get("rejections", [])}

    source_accounts = source["tables"]["accounts"]["rows"]
    by_id = {r["id"]: r for r in source_accounts}
    accounts: list[dict] = []
    for row in sorted(source_accounts, key=lambda r: (account_depth(r, by_id), r["id"])):
        if ("accounts", str(row["id"])) in rejected:
            continue
        parent_id = row.get("parent_account_id")
        parent = by_id.get(parent_id) if parent_id is not None else None
        accounts.append({
            "source_id": row["id"],
            "target_id": map_id(bases, row["tenant"], row["id"]),
            "name": row["name"],
            "parent_source_id": parent_id,
            "parent_target_id": (map_id(bases, parent["tenant"], parent["id"])
                                 if parent is not None else None),
            "workflow_state": row.get("workflow_state") or "active",
        })

    courses: list[dict] = []
    for row in source["tables"]["courses"]["rows"]:
        if ("courses", str(row["id"])) in rejected:
            continue
        account = by_id.get(row.get("account_id"))
        if account is None:
            raise ImportFailure(
                f"course {row['id']} references account {row.get('account_id')}, "
                f"which the source does not hold")
        courses.append({
            "source_id": row["id"],
            "target_id": map_id(bases, row["tenant"], row["id"]),
            "name": row["name"],
            "course_code": row["course_code"],
            "account_source_id": account["id"],
            "account_target_id": map_id(bases, account["tenant"], account["id"]),
            "workflow_state": row.get("workflow_state") or "available",
        })
    return accounts, courses


# ---------------------------------------------------------------------------
# the import
# ---------------------------------------------------------------------------

def import_rows(conn, accounts: list[dict], courses: list[dict],
                fail_after: int | None = None) -> int:
    """Write every row in one transaction.

    `fail_after` raises inside the transaction on purpose, to show that a
    failed import leaves nothing behind and that the next run lands on the
    same state.
    """
    written = 0
    with conn.transaction():
        with conn.cursor() as cur:
            for row in accounts:
                cur.execute(ACCOUNT_UPSERT, (row["target_id"], row["name"],
                                             row["parent_target_id"],
                                             row["workflow_state"]))
                written += 1
                if fail_after is not None and written >= fail_after:
                    raise InjectedFailure(
                        f"injected failure after {written} row(s)")
            for row in courses:
                cur.execute(COURSE_UPSERT, (row["target_id"], row["name"],
                                            row["course_code"],
                                            row["account_target_id"],
                                            row["workflow_state"]))
                written += 1
                if fail_after is not None and written >= fail_after:
                    raise InjectedFailure(
                        f"injected failure after {written} row(s)")
    return written


def realign_sequences(conn) -> None:
    """Move the id sequences past the ids that were written.

    The import writes explicit ids, so the sequence would otherwise hand the
    next row an id that is already taken. A real import has to do this too.
    """
    with conn.cursor() as cur:
        for table in ("accounts", "courses"):
            cur.execute(
                "SELECT setval(pg_get_serial_sequence(%s, 'id'), "
                "GREATEST(COALESCE((SELECT MAX(id) FROM " + table + "), 0), 1))",
                (table,))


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


class _Rollback(Exception):
    """Raised to roll a control transaction back."""


def check_control(conn, accounts: list[dict], courses: list[dict],
                  source: dict, bases: dict[str, int]) -> list[str]:
    """Prove the edge check can turn red.

    One imported course is pointed at the other tenant's account, and the
    check has to report it. Without this the check would only ever say "OK",
    which is a ratchet and not a gate. The change is rolled back afterwards.
    """
    if len(courses) < 2:
        raise ImportFailure("the control needs at least two courses")
    victim = courses[0]
    other = next(c for c in courses
                 if c["account_target_id"] != victim["account_target_id"])
    problems: list[str] = []
    try:
        with conn.transaction():
            with conn.cursor() as cur:
                cur.execute("UPDATE courses SET account_id = %s WHERE id = %s",
                            (other["account_target_id"], victim["target_id"]))
            problems = check_edges(snapshot(conn), accounts, courses, source, bases)
            if not problems:
                raise ImportFailure(
                    f"the edge check did not notice course {victim['target_id']} "
                    f"pointing at the other tenant's account")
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
# the run
# ---------------------------------------------------------------------------

def parse_id_base(values: list[str]) -> dict[str, int]:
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


def run(args) -> int:
    url = os.environ.get("DATABASE_URL")
    if not url:
        print("import_two_tenants: DATABASE_URL is not set", file=sys.stderr)
        return 2
    if psycopg is None:
        print("import_two_tenants: psycopg is not installed "
              "(pip install 'psycopg[binary]')", file=sys.stderr)
        return 2

    refuse_unless_ci_disposable(url)

    source = load_source(args.source)
    bases = parse_id_base(args.id_base)
    accounts, courses = build_rows(source, bases)
    quarantined = [r for r in source.get("rejections", [])
                   if r.get("table") == "courses"]

    name = disposable_database_name()
    report: list[str] = []
    created = False
    try:
        create_database(url, name)
        created = True
        report.append(f"database: {name} (disposable, created for this run)")

        with psycopg.connect(database_url_for(url, name)) as conn:
            applied = apply_migrations(conn)
            report.append(f"schema: {len(applied)} migration files applied as raw "
                          f"SQL (a rehearsal, not the sqlx runner)")

            before = snapshot(conn)
            report.append(
                f"schema seed: {len(before['accounts'])} account row(s), "
                f"{len(before['courses'])} course row(s)")

            # 1. a failed import must leave nothing behind: the whole import
            #    is one transaction, so a failure half way through rolls the
            #    whole thing back
            try:
                import_rows(conn, accounts, courses, fail_after=1)
            except InjectedFailure:
                pass
            else:
                raise ImportFailure("the injected failure did not fire")
            after_failure = snapshot(conn)
            if after_failure != before:
                raise ImportFailure(
                    "a failed import left rows behind: the transaction did not roll back")
            report.append("atomicity: a failed import left the database as it was")

            # 2. the import itself
            written = import_rows(conn, accounts, courses)
            realign_sequences(conn)
            first = snapshot(conn)
            report.append(
                f"imported: {len(accounts)} accounts, {len(courses)} courses "
                f"({written} rows written, {len(quarantined)} course(s) quarantined)")

            # 3. idempotence: the same run again changes nothing
            import_rows(conn, accounts, courses)
            second = snapshot(conn)
            if first != second:
                raise ImportFailure("the import is not idempotent: a second run changed the rows")
            report.append("idempotence: a second run changed nothing")

            # 4. retry: a failed run changes nothing, and the next run lands
            #    on the same state
            try:
                import_rows(conn, accounts, courses, fail_after=1)
            except InjectedFailure:
                pass
            else:
                raise ImportFailure("the injected failure did not fire")
            if snapshot(conn) != first:
                raise ImportFailure(
                    "a failed run changed the rows it started from")
            report.append("retry: a failed run changed nothing")
            import_rows(conn, accounts, courses)
            realign_sequences(conn)
            if snapshot(conn) != first:
                raise ImportFailure("the retry did not land on the same state")
            report.append("retry: the next run landed on the same state")

            # 4. the edges the schema has to hold
            fk = check_foreign_key(conn)
            report.append(f"foreign key: {fk}")
            problems = check_edges(snapshot(conn), accounts, courses, source, bases)
            if problems:
                raise ImportFailure("; ".join(problems))
            report.append(
                f"edges: {len(courses)} course(s) resolve to an account in their own tenant")

            # 5b. the check itself has to be able to fail
            control_problems = check_control(conn, accounts, courses, source, bases)
            if snapshot(conn) != first:
                raise ImportFailure("the control left a changed row behind")
            report.append(
                f"control: the edge check rejected a course pointing at the other "
                f"tenant ({control_problems[0]})")

            # 6. one invalid relationship must be refused by the schema
            bogus = map_id(bases, "tenant-a", 9_999_999)
            sqlstate, detail = reject_invalid_relationship(conn, bogus)
            report.append(
                f"negative control: a course pointing at account {bogus} was "
                f"refused with SQLSTATE {sqlstate} ({detail})")

            # 7. the sequences must not hand out an id that is taken
            with conn.cursor() as cur:
                cur.execute("SELECT last_value FROM courses_id_seq")
                last_value = cur.fetchone()[0]
                cur.execute("SELECT COALESCE(MAX(id), 0) FROM courses")
                max_id = cur.fetchone()[0]
            if last_value < max_id:
                raise ImportFailure(
                    f"the courses id sequence ({last_value}) is behind the "
                    f"imported ids ({max_id})")
            report.append(f"sequences: courses_id_seq at {last_value} (max id {max_id})")
    finally:
        # Only a database this run created is dropped, and only under the
        # generated name. A create that did not succeed leaves nothing to
        # drop.
        if drop_owned_database(url, name, created):
            report.append(f"database: {name} dropped")

    print("mig16 two-tenant import (synthetic source, disposable database)")
    for line in report:
        print(f"  {line}")
    print("OK")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Import the synthetic two-tenant accounts and courses into a "
                    "disposable star-db PostgreSQL and verify the persisted edges. "
                    "CI-only: DATABASE_URL must be the fixed synthetic CI database "
                    "and the disposable acknowledgement must be set.")
    parser.add_argument("--source", type=pathlib.Path, default=DEFAULT_SOURCE,
                        help="the Rails-shaped synthetic source (default: %(default)s)")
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
