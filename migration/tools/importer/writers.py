#!/usr/bin/env python3
"""Writing the families into PostgreSQL, and reading back what landed.

Every family is written in its own transaction, and the transaction also
records that the family is done. That is what makes an interrupted import
resumable: a family either landed whole and is marked done, or it did not
land at all and is not marked, so a restart redoes exactly the families
that did not finish. There is no half-written family to detect.

Every write is an upsert on the primary key. A second application of the
same input therefore lands on the same rows instead of adding a second copy
of a user, an enrollment, a grade or an object. The proof that it does so
is not the row count -- a count cannot tell a duplicated user from a
replaced one -- but the canonical content of the rows, compared before and
after.

The canonical content is the same notion the reconciler uses: the grade
facts are canonicalised by the reconciler's own functions, the instants are
reduced to naive UTC, and everything else is compared as it is.

Two bookkeeping tables are created in the disposable database:
`mig16_import_progress` (which families are done) and `mig16_import_control`
(the write freeze marker). They belong to the importer, not to the schema,
and they live only in the disposable database this run creates and drops.

What this module does not prove: it writes rows and reads them back. It
does not prove that the schema's own boot path (`star_db::MIGRATOR`, sqlx)
would accept them -- the schema is applied by feeding the migration files
to PostgreSQL directly, which is a raw SQL rehearsal.
"""

from __future__ import annotations

import pathlib
import re
import sys
from typing import Any

if str(pathlib.Path(__file__).resolve().parent) not in sys.path:
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import families  # noqa: E402

# The bookkeeping table the importer keeps in the disposable database.
PROGRESS_TABLE = "mig16_import_progress"

# The table the write freeze is recorded in.
CONTROL_TABLE = "mig16_import_control"

PROGRESS_DDL = f"""
CREATE TABLE IF NOT EXISTS {PROGRESS_TABLE} (
    family      TEXT PRIMARY KEY,
    rows_written INTEGER NOT NULL DEFAULT 0,
    status      TEXT NOT NULL,
    started_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ
)
"""

CONTROL_DDL = f"""
CREATE TABLE IF NOT EXISTS {CONTROL_TABLE} (
    id            INTEGER PRIMARY KEY,
    writes_frozen BOOLEAN NOT NULL DEFAULT FALSE,
    delta_rows    INTEGER NOT NULL DEFAULT 0,
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now()
)
"""


class WriteFailure(RuntimeError):
    """A family could not be written."""


# The upsert of every table the importer writes. The conflict target is the
# primary key, so a second application updates the row it finds instead of
# adding another one.
UPSERTS = {
    "accounts": """
INSERT INTO accounts (id, name, parent_account_id, workflow_state)
VALUES (%s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET name = EXCLUDED.name,
       parent_account_id = EXCLUDED.parent_account_id,
       workflow_state = EXCLUDED.workflow_state
""",
    "users": """
INSERT INTO users (id, name, email, password_hash, role, sortable_name)
VALUES (%s, %s, %s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET name = EXCLUDED.name,
       email = EXCLUDED.email,
       role = EXCLUDED.role,
       sortable_name = EXCLUDED.sortable_name
""",
    "pseudonyms": """
INSERT INTO pseudonyms (id, user_id, account_id, workflow_state, unique_id,
                        crypted_password, password_salt, persistence_token,
                        single_access_token, perishable_token, unique_ids,
                        unique_id_normalized)
VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s::jsonb, %s)
ON CONFLICT (id) DO UPDATE
   SET user_id = EXCLUDED.user_id,
       account_id = EXCLUDED.account_id,
       workflow_state = EXCLUDED.workflow_state,
       unique_id = EXCLUDED.unique_id,
       unique_id_normalized = EXCLUDED.unique_id_normalized
""",
    "terms": """
INSERT INTO terms (id, account_id, name, start_at, end_at, workflow_state)
VALUES (%s, %s, %s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET account_id = EXCLUDED.account_id,
       name = EXCLUDED.name,
       start_at = EXCLUDED.start_at,
       end_at = EXCLUDED.end_at,
       workflow_state = EXCLUDED.workflow_state
""",
    "courses": """
INSERT INTO courses (id, name, course_code, account_id, workflow_state)
VALUES (%s, %s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET name = EXCLUDED.name,
       course_code = EXCLUDED.course_code,
       account_id = EXCLUDED.account_id,
       workflow_state = EXCLUDED.workflow_state
""",
    "course_sections": """
INSERT INTO course_sections (id, course_id, name, start_at, end_at,
                             workflow_state)
VALUES (%s, %s, %s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET course_id = EXCLUDED.course_id,
       name = EXCLUDED.name,
       start_at = EXCLUDED.start_at,
       end_at = EXCLUDED.end_at,
       workflow_state = EXCLUDED.workflow_state
""",
    "roles": """
INSERT INTO roles (id, account_id, name, label, base_role_type, workflow_state)
VALUES (%s, %s, %s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET account_id = EXCLUDED.account_id,
       name = EXCLUDED.name,
       label = EXCLUDED.label,
       base_role_type = EXCLUDED.base_role_type,
       workflow_state = EXCLUDED.workflow_state
""",
    "enrollments": """
INSERT INTO enrollments (id, user_id, course_id, role, type, workflow_state,
                         root_account_id, role_id, course_section_id)
VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET user_id = EXCLUDED.user_id,
       course_id = EXCLUDED.course_id,
       role = EXCLUDED.role,
       type = EXCLUDED.type,
       workflow_state = EXCLUDED.workflow_state,
       root_account_id = EXCLUDED.root_account_id,
       role_id = EXCLUDED.role_id,
       course_section_id = EXCLUDED.course_section_id
""",
    "assignments": """
INSERT INTO assignments (id, course_id, title, points_possible)
VALUES (%s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET course_id = EXCLUDED.course_id,
       title = EXCLUDED.title,
       points_possible = EXCLUDED.points_possible
""",
    "submissions": """
INSERT INTO submissions (id, assignment_id, user_id, grade, score, excused,
                         submitted_at, posted_at, workflow_state)
VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET assignment_id = EXCLUDED.assignment_id,
       user_id = EXCLUDED.user_id,
       grade = EXCLUDED.grade,
       score = EXCLUDED.score,
       excused = EXCLUDED.excused,
       submitted_at = EXCLUDED.submitted_at,
       posted_at = EXCLUDED.posted_at,
       workflow_state = EXCLUDED.workflow_state
""",
    "attachments": """
INSERT INTO attachments (id, context_id, context_type, size, filename,
                         content_type, uuid, display_name, workflow_state,
                         user_id, root_account_id)
VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET context_id = EXCLUDED.context_id,
       context_type = EXCLUDED.context_type,
       size = EXCLUDED.size,
       filename = EXCLUDED.filename,
       content_type = EXCLUDED.content_type,
       uuid = EXCLUDED.uuid,
       display_name = EXCLUDED.display_name,
       workflow_state = EXCLUDED.workflow_state,
       user_id = EXCLUDED.user_id,
       root_account_id = EXCLUDED.root_account_id
""",
    "attachment_associations": """
INSERT INTO attachment_associations (id, attachment_id, context_id,
                                    context_type, root_account_id, user_id)
VALUES (%s, %s, %s, %s, %s, %s)
ON CONFLICT (id) DO UPDATE
   SET attachment_id = EXCLUDED.attachment_id,
       context_id = EXCLUDED.context_id,
       context_type = EXCLUDED.context_type,
       root_account_id = EXCLUDED.root_account_id,
       user_id = EXCLUDED.user_id
""",
}

# The values of each table's upsert, in the order its columns are listed.
VALUES = {
    "accounts": lambda row: (row["target_id"], row["name"],
                             row["parent_account_id"], row["workflow_state"]),
    "users": lambda row: (row["target_id"], row["name"], row["email"],
                           row["password_hash"], row["role"],
                           row["sortable_name"]),
    "pseudonyms": lambda row: (row["target_id"], row["user_id"],
                                row["account_id"], row["workflow_state"],
                                row["unique_id"], row["crypted_password"],
                                row["password_salt"], row["persistence_token"],
                                row["single_access_token"],
                                row["perishable_token"], row["unique_ids"],
                                row["unique_id_normalized"]),
    "terms": lambda row: (row["target_id"], row["account_id"], row["name"],
                           row["start_at"], row["end_at"],
                           row["workflow_state"]),
    "courses": lambda row: (row["target_id"], row["name"], row["course_code"],
                            row["account_id"], row["workflow_state"]),
    "course_sections": lambda row: (row["target_id"], row["course_id"],
                                    row["name"], row["start_at"], row["end_at"],
                                    row["workflow_state"]),
    "roles": lambda row: (row["target_id"], row["account_id"], row["name"],
                          row["label"], row["base_role_type"],
                          row["workflow_state"]),
    "enrollments": lambda row: (row["target_id"], row["user_id"],
                                row["course_id"], row["role"], row["type"],
                                row["workflow_state"], row["root_account_id"],
                                row["role_id"], row["course_section_id"]),
    "assignments": lambda row: (row["target_id"], row["course_id"],
                                row["title"], row["points_possible"]),
    "submissions": lambda row: (row["target_id"], row["assignment_id"],
                                row["user_id"], row["grade"], row["score"],
                                row["excused"], row["submitted_at"],
                                row["posted_at"], row["workflow_state"]),
    "attachments": lambda row: (row["target_id"], row["context_id"],
                                row["context_type"], row["size"],
                                row["filename"], row["content_type"],
                                row["uuid"], row["display_name"],
                                row["workflow_state"], row["user_id"],
                                row["root_account_id"]),
    "attachment_associations": lambda row: (row["target_id"],
                                             row["attachment_id"],
                                             row["context_id"],
                                             row["context_type"],
                                             row["root_account_id"],
                                             row["user_id"]),
}

# The tables the importer writes, in the order it writes them.
WRITTEN_TABLES = (
    "accounts",
    "users",
    "pseudonyms",
    "terms",
    "courses",
    "course_sections",
    "roles",
    "enrollments",
    "assignments",
    "submissions",
    "attachments",
    "attachment_associations",
)


# ---------------------------------------------------------------------------
# the bookkeeping tables
# ---------------------------------------------------------------------------

def create_bookkeeping(conn) -> None:
    """Create the importer's two bookkeeping tables.

    They live in the disposable database this run created, and they hold
    the importer's own progress and freeze markers -- nothing about the
    imported data.
    """
    with conn.cursor() as cur:
        cur.execute(PROGRESS_DDL)
        cur.execute(CONTROL_DDL)
        cur.execute(f"INSERT INTO {CONTROL_TABLE} (id, writes_frozen) "
                    f"VALUES (1, FALSE) ON CONFLICT (id) DO NOTHING")


def completed_families(conn) -> set[str]:
    """The families an earlier run finished.

    A restart reads this and skips the families that are already done, so
    the work that was not lost is not repeated.
    """
    with conn.cursor() as cur:
        cur.execute(f"SELECT family FROM {PROGRESS_TABLE} WHERE status = 'done'")
        return {row[0] for row in cur.fetchall()}


def record_progress(conn, family: str, rows_written: int) -> None:
    """Mark a family done, in the same transaction that wrote it.

    The marker and the rows commit together, so the marker can never claim
    a family that did not land.
    """
    with conn.cursor() as cur:
        cur.execute(
            f"INSERT INTO {PROGRESS_TABLE} (family, rows_written, status, "
            f"finished_at) VALUES (%s, %s, 'done', now()) "
            f"ON CONFLICT (family) DO UPDATE SET rows_written = EXCLUDED.rows_written, "
            f"status = 'done', finished_at = now()",
            (family, rows_written))


# ---------------------------------------------------------------------------
# writing a family
# ---------------------------------------------------------------------------

def association_rows(attachment_rows: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """The attachment association rows for the imported attachments.

    An attachment and the submission it belongs to are two rows, and the
    association is the join between them. It is what makes the download
    question answerable at all: without it the file has no submission.
    """
    rows = []
    for row in attachment_rows:
        if row.get("association_target_id") is None:
            continue
        rows.append({
            "target_id": row["association_target_id"],
            "attachment_id": row["target_id"],
            "context_id": row["context_id"],
            "context_type": row["context_type"],
            "root_account_id": row["root_account_id"],
            "user_id": row["user_id"],
        })
    return rows


def rows_for_table(family: str, table: str,
                   family_rows: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """The rows one table of one family is written from."""
    if table == "attachment_associations":
        return association_rows(family_rows)
    if family == "roles":
        # The five built-in roles are the schema's own seed (migration
        # 0099). An imported row never overwrites them.
        return [row for row in family_rows if not row.get("builtin")]
    return family_rows


def written_target_ids(family_rows: dict[str, list[dict[str, Any]]]) -> dict[str, set]:
    """The ids the import writes, per table.

    The rows the schema seeds are the schema's own, and an import that
    lands on one replaces it. The caller needs to know which ids are
    written, so it can tell a replaced seed from a seed that was left
    alone.
    """
    ids: dict[str, set] = {}
    for family, rows in family_rows.items():
        for table in families.FAMILY_TABLES[family]:
            for row in rows_for_table(family, table, rows):
                ids.setdefault(table, set()).add(row["target_id"])
    return ids


def write_family(conn, family: str, family_rows: list[dict[str, Any]],
                 fail_after: int | None = None) -> int:
    """Write one family, in one transaction, and mark it done.

    `fail_after` raises inside the transaction on purpose, to show that an
    interrupted family leaves nothing behind -- neither rows nor the
    progress marker -- so the restart redoes exactly that family.
    """
    written = 0
    with conn.transaction():
        with conn.cursor() as cur:
            for table in families.FAMILY_TABLES[family]:
                statement = UPSERTS[table]
                for row in rows_for_table(family, table, family_rows):
                    cur.execute(statement, VALUES[table](row))
                    written += 1
                    if fail_after is not None and written >= fail_after:
                        raise _InjectedFailure(
                            f"injected failure after {written} row(s)")
            record_progress(conn, family, written)
    return written


class _InjectedFailure(RuntimeError):
    """A deliberate mid-import failure, used to prove the retry path."""


InjectedFailure = _InjectedFailure


def resolve_role_ids(conn, family_rows: list[dict[str, Any]]) -> list[str]:
    """The enrollments that cannot name a role, as a list of problems.

    The source names the base role type ("TeacherEnrollment"); the schema
    points at a role row. The role is resolved from the roles table, and
    the course's own account wins over the built-in role, so an account's
    custom role is the one an enrollment in that account's course gets.
    """
    problems: list[str] = []
    for row in family_rows:
        base_role_type = row.get("base_role_type") or row.get("type")
        if not base_role_type:
            problems.append(f"enrollment {row['source_id']} names no role")
            row["role_id"] = None
            continue
        with conn.cursor() as cur:
            cur.execute("SELECT account_id FROM courses WHERE id = %s",
                        (row["course_id"],))
            course = cur.fetchone()
            account_id = course[0] if course else None
            cur.execute(
                "SELECT id FROM roles WHERE base_role_type = %s "
                "AND (account_id = %s OR account_id IS NULL) "
                "ORDER BY (account_id IS NOT NULL) DESC, id LIMIT 1",
                (base_role_type, account_id))
            found = cur.fetchone()
        if found is None:
            problems.append(
                f"enrollment {row['source_id']} names the role type "
                f"{base_role_type!r}, and the roles table holds no such role")
            row["role_id"] = None
            continue
        row["role_id"] = found[0]
    return problems


# ---------------------------------------------------------------------------
# reading back what landed
# ---------------------------------------------------------------------------

def snapshot_table(conn, table: str) -> list[tuple]:
    """The canonical rows of one table, as the database holds them.

    The facts are read in the table's own column order and canonicalised
    with the reconciler's own rules, so the rows can be compared with the
    rows the import meant to write.
    """
    columns = families.TABLE_FACTS[table]
    statement = (f"SELECT id, {', '.join(columns)} FROM {table} ORDER BY id")
    with conn.cursor() as cur:
        cur.execute(statement)
        rows = cur.fetchall()
    canonical = []
    for row in rows:
        values = dict(zip(columns, row[1:]))
        canonical.append((row[0], families.canonical_facts(table, values)))
    return canonical


def snapshot(conn, tables: tuple[str, ...] = WRITTEN_TABLES) -> dict[str, list]:
    """The canonical state of every table the importer writes."""
    return {table: snapshot_table(conn, table) for table in tables}


def expected_state(family_rows: dict[str, list[dict[str, Any]]]) -> dict[str, list]:
    """The canonical state the import meant to produce.

    This is the comparison the counts cannot do: a changed grade with the
    same number of rows changes this state, and the row count does not.
    """
    state: dict[str, list] = {}
    for family, rows in family_rows.items():
        for table in families.FAMILY_TABLES[family]:
            wanted = rows_for_table(family, table, rows)
            state[table] = sorted(
                (row["target_id"], families.canonical_facts(table, row))
                for row in wanted)
    return state


def compare_states(want: dict[str, list],
                   got: dict[str, list],
                   ignore: dict[str, set] | None = None) -> list[str]:
    """The differences between the state that was wanted and the state that
    is there.

    A missing row, an extra row and a changed value are three different
    findings, and a changed value is reported even when the row count is
    the same.

    `ignore` names the rows the schema seeds -- the built-in roles, the
    root account. They are not the import's rows, so they are neither
    reported as missing nor as extra.
    """
    ignore = ignore or {}
    problems: list[str] = []
    for table in sorted(set(want) | set(got)):
        left = dict(want.get(table, []))
        right = dict(got.get(table, []))
        skipped = ignore.get(table, set())
        for key in sorted(set(left) | set(right), key=lambda item: (item is None, item)):
            if key in skipped:
                continue
            if key not in right:
                problems.append(f"{table} {key} was not persisted")
            elif key not in left:
                problems.append(f"{table} {key} was persisted but not imported")
            elif left[key] != right[key]:
                problems.append(f"{table} {key} holds {right[key]!r}, not "
                                f"{left[key]!r}")
    return problems


# ---------------------------------------------------------------------------
# the id sequences
# ---------------------------------------------------------------------------

def realign_sequences(conn, tables: tuple[str, ...] = WRITTEN_TABLES) -> list[str]:
    """Move the id sequences past the ids that were written.

    The import writes explicit ids, so the sequence would otherwise hand
    the next row an id that is already taken. A real import has to do this
    too, and it has to do it before anything writes a new row.
    """
    moved = []
    with conn.cursor() as cur:
        for table in tables:
            cur.execute(
                "SELECT setval(pg_get_serial_sequence(%s, 'id'), "
                "GREATEST(COALESCE((SELECT MAX(id) FROM " + table + "), 0), 1))",
                (table,))
            moved.append(table)
    return moved


def check_sequences(conn, tables: tuple[str, ...] = WRITTEN_TABLES) -> list[str]:
    """The tables whose sequence is behind the ids that were written.

    A sequence that is behind its table hands the next insert an id that
    already exists, so this is checked before anything writes a new row.
    """
    problems: list[str] = []
    with conn.cursor() as cur:
        for table in tables:
            cur.execute("SELECT pg_get_serial_sequence(%s, 'id')", (table,))
            row = cur.fetchone()
            if row is None or row[0] is None:
                continue
            sequence = str(row[0])
            # The name comes out of the catalog, and it is interpolated into
            # the statement because a sequence name cannot be a parameter.
            # It is checked against the shape a sequence name has before it
            # is used.
            if not re.fullmatch(r"[A-Za-z0-9_]+(\.[A-Za-z0-9_]+)?", sequence):
                raise WriteFailure(
                    f"the catalog returned an unexpected sequence name for "
                    f"{table}: {sequence!r}")
            cur.execute(f"SELECT last_value FROM {sequence}")
            last_value = cur.fetchone()[0]
            cur.execute(f"SELECT COALESCE(MAX(id), 0) FROM {table}")
            max_id = cur.fetchone()[0]
            if last_value < max_id:
                problems.append(f"the {table} id sequence ({last_value}) is "
                                f"behind the imported ids ({max_id})")
    return problems


def probe_new_write(conn, table: str) -> tuple[int, int] | None:
    """Let the sequence hand out an id, and report the id and the max.

    The row is written inside a transaction that is rolled back, so the
    probe changes nothing but the sequence. It is the check that the next
    row the port inserts does not collide with an imported id.

    A table whose foreign keys have nothing to copy from is not probed:
    the sequence check above already covers it, and a probe row that had
    to invent a foreign key would prove nothing.
    """
    statement = PROBE_INSERTS.get(table)
    if statement is None:
        return None
    values = probe_values(conn, table)
    if values is None:
        return None
    with conn.cursor() as cur:
        cur.execute(f"SELECT COALESCE(MAX(id), 0) FROM {table}")
        max_id = cur.fetchone()[0]
    new_id = None
    try:
        with conn.transaction():
            with conn.cursor() as cur:
                cur.execute(statement, values)
                cur.execute(f"SELECT MAX(id) FROM {table}")
                new_id = cur.fetchone()[0]
            raise _Rollback()
    except _Rollback:
        pass
    return new_id, max_id


# The smallest row each table accepts. The values that are not supplied are
# the ones the schema gives a default.
PROBE_INSERTS = {
    "accounts": "INSERT INTO accounts (name) VALUES (%s)",
    "users": ("INSERT INTO users (name, email, password_hash) "
              "VALUES (%s, %s, %s)"),
    "pseudonyms": (
        "INSERT INTO pseudonyms (user_id, account_id, workflow_state, "
        "unique_id, crypted_password, password_salt, persistence_token, "
        "single_access_token, perishable_token, unique_ids, "
        "unique_id_normalized) VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s, "
        "%s::jsonb, %s)"),
    "terms": "INSERT INTO terms (account_id, name) VALUES (%s, %s)",
    "courses": "INSERT INTO courses (name, course_code) VALUES (%s, %s)",
    "course_sections": "INSERT INTO course_sections (course_id, name) "
                       "VALUES (%s, %s)",
    "roles": ("INSERT INTO roles (account_id, name, label, base_role_type) "
              "VALUES (%s, %s, %s, %s)"),
    "enrollments": ("INSERT INTO enrollments (user_id, course_id, role, type) "
                    "VALUES (%s, %s, %s, %s)"),
    "assignments": "INSERT INTO assignments (course_id, title) VALUES (%s, %s)",
    "submissions": ("INSERT INTO submissions (assignment_id, user_id) "
                    "VALUES (%s, %s)"),
    "attachments": "INSERT INTO attachments (filename) VALUES (%s)",
    "attachment_associations": (
        "INSERT INTO attachment_associations (attachment_id, context_id, "
        "context_type) VALUES (%s, %s, %s)"),
}

# The name the probe row carries. It says what it is.
PROBE_NAME = "mig16 sequence probe"


def probe_values(conn, table: str) -> tuple | None:
    """The values of the probe row, copied from a row that already exists.

    The foreign keys have to point at something real, so they are copied
    from the table's own rows. A table with no rows has nothing to copy and
    is not probed.
    """
    with conn.cursor() as cur:
        if table == "accounts":
            return (PROBE_NAME,)
        if table == "users":
            return (PROBE_NAME, "probe@mig16.invalid", "mig16-sequence-probe")
        if table == "pseudonyms":
            cur.execute("SELECT user_id, account_id FROM pseudonyms LIMIT 1")
            row = cur.fetchone()
            if row is None:
                return None
            return (row[0], row[1], "active", "probe@mig16.invalid",
                    "mig16-sequence-probe", "mig16-sequence-probe",
                    "mig16-sequence-probe", "mig16-sequence-probe",
                    "mig16-sequence-probe", '["probe@mig16.invalid"]',
                    "probe@mig16.invalid")
        if table == "terms":
            cur.execute("SELECT account_id FROM accounts LIMIT 1")
            row = cur.fetchone()
            return None if row is None else (row[0], PROBE_NAME)
        if table == "courses":
            return (PROBE_NAME, "mig16-probe")
        if table == "course_sections":
            cur.execute("SELECT course_id FROM courses LIMIT 1")
            row = cur.fetchone()
            return None if row is None else (row[0], PROBE_NAME)
        if table == "roles":
            cur.execute("SELECT account_id FROM accounts LIMIT 1")
            row = cur.fetchone()
            return None if row is None else (row[0], PROBE_NAME, "Probe",
                                             "ProbeEnrollment")
        if table == "enrollments":
            # the unique constraint is (user_id, course_id, role), so the
            # probe needs a pair that holds no enrollment yet
            cur.execute(
                "SELECT c.id, u.id FROM courses c, users u "
                "WHERE NOT EXISTS (SELECT 1 FROM enrollments e "
                "WHERE e.course_id = c.id AND e.user_id = u.id) LIMIT 1")
            row = cur.fetchone()
            return None if row is None else (row[1], row[0], "student",
                                             "StudentEnrollment")
        if table == "assignments":
            cur.execute("SELECT course_id FROM courses LIMIT 1")
            row = cur.fetchone()
            return None if row is None else (row[0], PROBE_NAME)
        if table == "submissions":
            # the unique constraint is (assignment_id, user_id)
            cur.execute(
                "SELECT a.id, u.id FROM assignments a, users u "
                "WHERE NOT EXISTS (SELECT 1 FROM submissions s "
                "WHERE s.assignment_id = a.id AND s.user_id = u.id) LIMIT 1")
            row = cur.fetchone()
            return None if row is None else (row[0], row[1])
        if table == "attachments":
            return (PROBE_NAME,)
        if table == "attachment_associations":
            cur.execute("SELECT id FROM attachments LIMIT 1")
            row = cur.fetchone()
            return None if row is None else (row[0], row[0], "Submission")
    return None


class _Rollback(Exception):
    """Raised to roll a control transaction back."""


def rows_of_table(conn, table: str) -> list[dict[str, Any]]:
    """Every row of one table, as a dict."""
    columns = families.TABLE_FACTS[table]
    statement = f"SELECT id, {', '.join(columns)} FROM {table} ORDER BY id"
    with conn.cursor() as cur:
        cur.execute(statement)
        rows = cur.fetchall()
    return [dict({"id": row[0]}, **dict(zip(columns, row[1:])))
            for row in rows]
