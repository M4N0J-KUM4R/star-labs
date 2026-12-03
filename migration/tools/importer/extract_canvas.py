#!/usr/bin/env python3
"""Extract a real Canvas database into the importer's source format.

The importer (`import_two_tenants.py`) reads a Rails-shaped source: a JSON
dataset per family plus an object inventory holding the attachment bytes.
That source is currently synthetic. This tool reads a **real Canvas
PostgreSQL database** and writes exactly that source, so the import path can
be rehearsed against real rows instead of fixtures.

The tool is a reader. It opens the source database read-only, inside one
`REPEATABLE READ` transaction, so every family is read from the same
snapshot. It writes two JSON datasets and one object inventory into an
output directory, and touches nothing else.

## The two datasets

  * `source.json`    -- schema `reconcile/v1`: the six families the JSON
    reconciler models (accounts, users, courses, enrollments, assignments,
    submissions) and the tenant list.
  * `families.json`  -- schema `importer-families/v1`: the five families the
    reconciler does not model (pseudonyms, terms, course_sections, roles,
    attachments).

They carry the same tenant list, and the extension names no row the shared
source already holds, so the importer's `merge_sources` accepts them.

## The mapping is Canvas' own, cited to the pinned Canvas source

  * A tenant is a ROOT ACCOUNT. The port's reconciler derives a row's tenant
    from the account parent chain (`tools/reconcile/reconcile.py`'s
    `root_account_of`, "Walk the account parent chain to its root, as Canvas
    does"), so this tool derives it the same way and the two agree. Where
    Canvas' own `root_account_id` column disagrees with that chain, the
    disagreement is REPORTED, not resolved silently.
  * A user is GLOBAL. Canvas' `users` table is not tenant-scoped; a user
    holds one pseudonym per account (`app/models/pseudonym.rb`). The importer
    treats `users` as the one global family (`families.GLOBAL_FAMILIES`), so
    a user id is preserved rather than mapped.
  * An enrollment keeps Canvas' own `type` (`StudentEnrollment`,
    `StudentViewEnrollment`, `TeacherEnrollment`, ...) and carries the
    enrollment's ROLE base type separately, so the importer can resolve the
    role row. Canvas keeps them apart: a `StudentViewEnrollment` is held by
    the `StudentEnrollment` role (`Enrollment.get_built_in_role_for_type`).
  * A role keeps Canvas' `name` and `base_role_type`. Canvas' BUILT-IN
    roles are not carried: the port's schema seeds the built-in role set
    itself (`0099_roles_list.sql`, `0267_builtin_account_roles.sql`) and the
    importer never overwrites a seeded row. Canvas' built-ins are per root
    account; the port's are global, so carrying them would duplicate them.
    An account's OWN roles are carried.
  * A submission keeps the four grade states apart: an explicit null grade,
    an explicit zero, an excused submission and a missing grade are four
    different things (`families.canon_grade`).
  * An attachment keeps Canvas' `uuid` as its object key, so the database row
    and the object inventory are tied together by the same key. A submission's
    files are found through `attachment_associations` (Canvas'
    `Submission#attachments`), not through the attachment's own context.

## What this tool does NOT do

  * It does not import credentials. Canvas' `pseudonyms` carries
    `crypted_password`, `password_salt`, `persistence_token`,
    `single_access_token`, `perishable_token` and `reset_password_token`;
    none of them is read, and the importer fills those columns with
    placeholders of its own (`families._placeholder_tokens`).
  * It does not invent attachment bytes. An attachment whose bytes are not
    found is reported, and the importer quarantines it with its own reason.
  * It does not write to the Canvas database, and it prints no credential.

## Nothing is left out quietly

A row the extraction does not carry is listed in `report.json` under
`left_out_rows`, with the reason, and the counts per kind are in
`left_out`. The kinds are `built_in_role` (a role the port's schema seeds
itself), `no_tenant` (the account's chain reaches no tenant root), `no_course`,
`no_assignment`, `no_name` and `no_bytes`.

## The id bases, and the one seeded row

Canvas' ids are already globally unique, so every tenant's base is 0: the
imported rows carry Canvas' own ids, which is what the recorded parity
bodies expect. The importer needs the bases spelled out
(`--id-base root-1=0 ...`), because its defaults belong to the synthetic
fixture.

One row the port's schema seeds is the root account, `accounts` id 1. Canvas'
account 1 is its own root account too, so the import REPLACES that seeded
row. The importer says so ("seeded rows: the import replaced 1 row(s) the
schema seeds in accounts (1)") and compares it instead of ignoring it, so
the replacement is proved rather than hidden.

## Usage

    python3 tools/importer/extract_canvas.py \
        --source-url postgres://canvas:canvas@localhost:5432/canvas_production \
        --out /tmp/canvas-extract \
        --object-source /path/to/canvas/file/store

The output directory holds:

    source.json             the shared dataset
    families.json           the family extension
    objects/manifest.json   the object inventory (attachments/v1)
    objects/<tenant>/...    the attachment bytes
    id-bases.json           the id base each tenant needs
    report.json             what was extracted, and what was left out

`id-bases.json` matters: Canvas' ids are already globally unique, so every
tenant's base is 0 -- the imported rows then carry Canvas' own ids, which is
what the recorded parity bodies expect. The importer needs them spelled out
(`--id-base root-1=0 ...`), because its defaults are the synthetic
fixture's.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import shutil
import sys
from typing import Any

TOOL_DIR = pathlib.Path(__file__).resolve().parent
RECONCILE_DIR = TOOL_DIR.parent / "reconcile"

# The reconciler owns the vocabulary the two sides share: the dataset
# schema, the tenant derivation and the byte digest. They are imported, not
# copied: a second implementation of either would let the two halves of
# MIG-16 drift apart.
if str(RECONCILE_DIR) not in sys.path:
    sys.path.insert(0, str(RECONCILE_DIR))

import attachments  # noqa: E402
import reconcile  # noqa: E402

# The schema of the shared dataset. The reconciler validates this schema on
# the source side, so the extractor writes the reconciler's schema.
SOURCE_SCHEMA = reconcile.SCHEMA

# The schema of the family extension. The importer's `families.load_source`
# reads it and the reconciler never sees it.
FAMILIES_SCHEMA = "importer-families/v1"

# The object inventory schema. This is the reconciler's own schema.
MANIFEST_SCHEMA = attachments.SCHEMA

# The families the reconciler models, and the families it does not. The
# split is the importer's: the shared source holds what the reconciler
# compares, the extension holds what only the importer needs.
SHARED_TABLES = ("accounts", "users", "courses", "enrollments", "assignments",
                 "submissions")
EXTENSION_TABLES = ("pseudonyms", "terms", "course_sections", "roles",
                     "attachments")

# The source table each extension family is read from, in the importer's
# vocabulary. `sections` is Canvas' `course_sections`, and `terms` is
# Canvas' `enrollment_terms`.
SOURCE_TABLE = {
    "accounts": "accounts",
    "users": "users",
    "pseudonyms": "pseudonyms",
    "terms": "terms",
    "courses": "courses",
    "sections": "course_sections",
    "roles": "roles",
    "enrollments": "enrollments",
    "assignments": "assignments",
    "submissions": "submissions",
    "attachments": "attachments",
}

# The port's `enrollments.role` column values, and the role base type each
# one comes from. This is the port's own mapping
# (`star-enrollments`' `enrollment_role_column`), which mirrors Canvas: a
# `StudentViewEnrollment` is held by the `StudentEnrollment` role.
ROLE_COLUMN = {
    "StudentEnrollment": "student",
    "TeacherEnrollment": "teacher",
    "TaEnrollment": "ta",
    "ObserverEnrollment": "observer",
    "DesignerEnrollment": "designer",
}


class ExtractionError(Exception):
    """The extraction cannot proceed, and says why."""


# ---------------------------------------------------------------------------
# the reader
# ---------------------------------------------------------------------------


def connect(url: str):
    """Open the Canvas database read-only, in one snapshot.

    The transaction is `REPEATABLE READ`, so every family is read from the
    same point in time: a row cannot belong to one snapshot and its parent
    to another.
    """
    try:
        import psycopg
    except ImportError as exc:  # pragma: no cover - the dependency is CI's
        raise ExtractionError(
            "psycopg is required to read a Canvas database; install it with "
            "`python3 -m pip install \"psycopg[binary]\"`") from exc

    try:
        conn = psycopg.connect(url, autocommit=False)
    except Exception as exc:
        raise ExtractionError(
            f"could not connect to the Canvas database: {exc}") from exc

    with conn.cursor() as cur:
        cur.execute("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        cur.execute("SET statement_timeout = '300s'")
    return conn


def query(conn, sql: str, params: tuple = ()) -> list[dict[str, Any]]:
    """Run one query and return its rows as dictionaries."""
    with conn.cursor() as cur:
        cur.execute(sql, params)
        columns = [d.name for d in cur.description]
        return [dict(zip(columns, row)) for row in cur.fetchall()]


# ---------------------------------------------------------------------------
# the rows that are not carried
# ---------------------------------------------------------------------------


class LeftOut:
    """The rows the extraction did not carry, and why.

    A row that is not carried is never dropped quietly. It is listed here
    with the reason, and the report says how many rows of each kind there
    were. A row whose tenant cannot be resolved -- because its account was
    deleted, or because the account it belongs to is not in the source --
    is a row the port would not hold, and the operator has to be told
    which ones.
    """

    def __init__(self) -> None:
        """Nothing left out yet."""
        self.entries: list[dict[str, Any]] = []

    def add(self, kind: str, table: str, source_id: Any, reason: str) -> None:
        """Record one row that was not carried."""
        self.entries.append({"kind": kind, "table": table,
                             "source_id": source_id, "reason": reason})

    def counts(self) -> dict[str, int]:
        """How many rows of each kind were left out."""
        counts: dict[str, int] = {}
        for entry in self.entries:
            counts[entry["kind"]] = counts.get(entry["kind"], 0) + 1
        return counts


def tenant_or_left_out(left_out: LeftOut, tenants: list[dict[str, Any]],
                       root_of: dict[Any, Any], account_id: Any,
                       table: str, source_id: Any) -> str | None:
    """The tenant an account belongs to, or None -- with the reason.

    `None` means the account resolves to no tenant root, and the row that
    pointed at it is recorded as left out rather than dropped.
    """
    tenant = tenant_for(tenants, root_of, account_id)
    if tenant is None:
        left_out.add("no_tenant", table, source_id,
                     f"the account {account_id} resolves to no tenant root")
    return tenant


# ---------------------------------------------------------------------------
# the tenants
# ---------------------------------------------------------------------------


def tenant_key(root_account_id: Any) -> str:
    """The tenant key of a root account.

    The key names the root account id, so it is stable across runs and two
    tenants can never collide. It is deliberately NOT `tenant-a`: the
    importer's id bases are keyed by tenant name, and a key that looked like
    the synthetic fixture's would silently pick up the fixture's bases.
    """
    return f"root-{root_account_id}"


def build_tenants(accounts: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """The tenant list: one entry per root account.

    The root of an account is the top of its parent chain, which is the rule
    the port's reconciler uses. Canvas' own `root_account_id` column is read
    as well and a disagreement is reported by the caller.

    A deleted account is not a tenant: a deleted root would be a tenant the
    port holds no account for. The chain of a live account whose parent was
    deleted therefore reaches a root that is not here, and the rows under it
    are reported as left out by the caller rather than dropped quietly.
    """
    live = [row for row in accounts
            if row.get("workflow_state") != "deleted"]
    by_id = {row["id"]: row for row in live}
    roots: dict[Any, dict[str, Any]] = {}
    for row in live:
        root = reconcile.root_account_of({"tables": {"accounts": {"rows": list(by_id.values())}}}, row["id"])
        if root not in by_id:
            # The chain reaches an account that is not imported, so this
            # account has no root in the port's model. The rows under it
            # are left out with a reason rather than dropped quietly.
            continue
        roots.setdefault(root, row)
    return [{"key": tenant_key(root), "root_account_id": root}
            for root in sorted(roots)]


def tenant_for(tenants: list[dict[str, Any]], root_of: dict[Any, Any],
               account_id: Any) -> str | None:
    """The tenant key of an account, or None when it has no root."""
    root = root_of.get(account_id)
    if root is None:
        return None
    for tenant in tenants:
        if tenant["root_account_id"] == root:
            return tenant["key"]
    return None


def root_map(accounts: list[dict[str, Any]]) -> tuple[dict[Any, Any], list[dict]]:
    """The root account of every account, and the disagreements with Canvas.

    The root is the top of the parent chain -- the rule the port's
    reconciler uses. Canvas' `root_account_id` column is compared against
    it; a Canvas column that says 0 means "I am a root account"
    (`Account#root_account?`), which is a different statement again.
    """
    dataset = {"tables": {"accounts": {"rows": accounts}}}
    root_of: dict[Any, Any] = {}
    disagreements: list[dict] = []
    for row in accounts:
        root = reconcile.root_account_of(dataset, row["id"])
        root_of[row["id"]] = root
        declared = row.get("root_account_id")
        if declared in (None, 0):
            # Canvas says this account is a root account. The chain says
            # otherwise when the account has a parent.
            if row.get("parent_account_id") is not None and root != row["id"]:
                disagreements.append({
                    "account_id": row["id"],
                    "canvas_root_account_id": 0,
                    "chain_root_account_id": root,
                    "note": "Canvas marks the account a root account and the "
                            "parent chain reaches another one",
                })
            continue
        if declared != root:
            disagreements.append({
                "account_id": row["id"],
                "canvas_root_account_id": declared,
                "chain_root_account_id": root,
                "note": "the account's root_account_id and its parent chain "
                        "reach different accounts",
            })
    return root_of, disagreements


# ---------------------------------------------------------------------------
# the families
# ---------------------------------------------------------------------------


def extract_accounts(conn, tenants: list[dict[str, Any]],
                      root_of: dict[Any, Any],
                      left_out: LeftOut) -> list[dict]:
    """The accounts family: the account tree, root first."""
    rows = query(conn, """
        SELECT id, name, parent_account_id, workflow_state, root_account_id
        FROM accounts
        WHERE workflow_state <> 'deleted'
        ORDER BY id
    """)
    out = []
    for row in rows:
        tenant = tenant_or_left_out(left_out, tenants, root_of, row["id"],
                                     "accounts", row["id"])
        if tenant is None:
            continue
        out.append({
            "id": row["id"],
            "name": row["name"],
            "parent_account_id": row["parent_account_id"],
            "workflow_state": row.get("workflow_state") or "active",
            "tenant": tenant,
        })
    return out


def extract_users(conn, left_out: LeftOut) -> list[dict]:
    """The users family: the global rows.

    Only the id and the name are carried. The email the port stores is
    derived by the importer from the id, in the reserved `.invalid` domain,
    and the password hash is the importer's placeholder.
    """
    rows = query(conn, """
        SELECT id, name, sortable_name
        FROM users
        WHERE workflow_state <> 'deleted'
        ORDER BY id
    """)
    out = []
    for row in rows:
        name = row.get("name")
        if not name:
            # Canvas' display name is often empty and the sortable name
            # holds the person's name. The port's own rule derives the
            # sortable name from the name, so a name is needed.
            name = row.get("sortable_name")
        if not name:
            left_out.add("no_name", "users", row["id"],
                         "the user holds neither a name nor a sortable name")
            continue
        out.append({"id": row["id"], "name": name})
    return out


def extract_pseudonyms(conn, tenants: list[dict[str, Any]],
                       root_of: dict[Any, Any],
                       left_out: LeftOut) -> list[dict]:
    """The pseudonyms family: one login per user per account.

    Only `unique_id` is carried. The credential columns Canvas holds
    (`crypted_password`, `password_salt`, `persistence_token`,
    `single_access_token`, `perishable_token`, `reset_password_token`) are
    not read, and the importer fills them with placeholders.
    """
    rows = query(conn, """
        SELECT id, user_id, account_id, unique_id, workflow_state
        FROM pseudonyms
        WHERE workflow_state <> 'deleted'
        ORDER BY id
    """)
    out = []
    for row in rows:
        tenant = tenant_or_left_out(left_out, tenants, root_of,
                                     row["account_id"], "pseudonyms", row["id"])
        if tenant is None:
            continue
        out.append({
            "id": row["id"],
            "user_id": row["user_id"],
            "account_id": row["account_id"],
            "unique_id": row["unique_id"],
            "workflow_state": row.get("workflow_state") or "active",
            "tenant": tenant,
        })
    return out


def extract_terms(conn, tenants: list[dict[str, Any]],
                  root_of: dict[Any, Any],
                  left_out: LeftOut) -> list[dict]:
    """The terms family: Canvas' enrollment terms.

    Canvas holds a term against a ROOT ACCOUNT
    (`enrollment_terms.root_account_id`), and the port's `terms` table holds
    `account_id`. The root account is the account the term belongs to, so
    that is what the row names.
    """
    rows = query(conn, """
        SELECT id, root_account_id, name, start_at, end_at, workflow_state
        FROM enrollment_terms
        WHERE workflow_state <> 'deleted'
        ORDER BY id
    """)
    out = []
    for row in rows:
        tenant = tenant_or_left_out(left_out, tenants, root_of,
                                     row["root_account_id"], "terms", row["id"])
        if tenant is None:
            continue
        out.append({
            "id": row["id"],
            "account_id": row["root_account_id"],
            "name": row["name"],
            "start_at": _instant(row.get("start_at")),
            "end_at": _instant(row.get("end_at")),
            "workflow_state": row.get("workflow_state") or "active",
            "tenant": tenant,
        })
    return out


def extract_courses(conn, tenants: list[dict[str, Any]],
                    root_of: dict[Any, Any],
                    left_out: LeftOut) -> list[dict]:
    """The courses family."""
    rows = query(conn, """
        SELECT id, name, course_code, account_id, workflow_state
        FROM courses
        WHERE workflow_state <> 'deleted'
        ORDER BY id
    """)
    out = []
    for row in rows:
        tenant = tenant_or_left_out(left_out, tenants, root_of,
                                     row["account_id"], "courses", row["id"])
        if tenant is None:
            continue
        out.append({
            "id": row["id"],
            "name": row["name"],
            # The port's schema declares `course_code` NOT NULL and Canvas
            # allows it to be null, so a course without one carries the
            # empty code.
            "course_code": row.get("course_code") or "",
            "account_id": row["account_id"],
            "workflow_state": row.get("workflow_state") or "available",
            "tenant": tenant,
        })
    return out


def extract_sections(conn, tenants: list[dict[str, Any]],
                     root_of: dict[Any, Any],
                     course_account: dict[Any, Any],
                     left_out: LeftOut) -> list[dict]:
    """The sections family: Canvas' course sections."""
    rows = query(conn, """
        SELECT id, course_id, name, start_at, end_at, workflow_state
        FROM course_sections
        WHERE workflow_state <> 'deleted'
        ORDER BY id
    """)
    out = []
    for row in rows:
        account_id = course_account.get(row["course_id"])
        if account_id is None:
            left_out.add("no_course", "course_sections", row["id"],
                         f"the section names course {row['course_id']}, which "
                         f"is not in the source")
            continue
        tenant = tenant_or_left_out(left_out, tenants, root_of, account_id,
                                     "course_sections", row["id"])
        if tenant is None:
            continue
        out.append({
            "id": row["id"],
            "course_id": row["course_id"],
            "name": row.get("name") or "",
            "start_at": _instant(row.get("start_at")),
            "end_at": _instant(row.get("end_at")),
            "workflow_state": row.get("workflow_state") or "active",
            "tenant": tenant,
        })
    return out


def extract_roles(conn, tenants: list[dict[str, Any]],
                  root_of: dict[Any, Any],
                  left_out: LeftOut) -> list[dict]:
    """The roles family.

    Canvas' built-in roles are per root account; the port's schema seeds the
    built-in role set once, globally, and the importer never overwrites a
    seeded row. Carrying Canvas' per-root built-ins would duplicate them, so
    only an account's OWN roles are carried.
    """
    rows = query(conn, """
        SELECT id, name, base_role_type, account_id, workflow_state
        FROM roles
        WHERE workflow_state <> 'deleted'
        ORDER BY id
    """)
    out = []
    for row in rows:
        if row.get("account_id") is None:
            left_out.add(
                "built_in_role", "roles", row["id"],
                "the role is one of Canvas' built-in roles, which the port's "
                "schema seeds itself")
            continue
        tenant = tenant_or_left_out(left_out, tenants, root_of,
                                     row["account_id"], "roles", row["id"])
        if tenant is None:
            continue
        out.append({
            "id": row["id"],
            "account_id": row["account_id"],
            "name": row["name"],
            "label": row.get("name") or "",
            "base_role_type": row["base_role_type"],
            "workflow_state": row.get("workflow_state") or "active",
            "tenant": tenant,
        })
    return out


def extract_enrollments(conn, tenants: list[dict[str, Any]],
                        root_of: dict[Any, Any],
                        course_account: dict[Any, Any],
                        role_base: dict[Any, str],
                        left_out: LeftOut) -> list[dict]:
    """The enrollments family.

    Canvas keeps the enrollment's TYPE and the enrollment's ROLE apart: a
    `StudentViewEnrollment` is held by the `StudentEnrollment` role
    (`Enrollment.get_built_in_role_for_type`). The row therefore carries the
    type verbatim and the role's base type beside it, so the importer can
    resolve the role row while the port's `enrollments.type` column keeps
    Canvas' own value.
    """
    rows = query(conn, """
        SELECT id, user_id, course_id, type, role_id, workflow_state,
               root_account_id, course_section_id
        FROM enrollments
        WHERE workflow_state <> 'deleted'
        ORDER BY id
    """)
    out = []
    for row in rows:
        account_id = course_account.get(row["course_id"])
        if account_id is None:
            left_out.add("no_course", "enrollments", row["id"],
                         f"the enrollment names course {row['course_id']}, "
                         f"which is not in the source")
            continue
        tenant = tenant_or_left_out(left_out, tenants, root_of, account_id,
                                     "enrollments", row["id"])
        if tenant is None:
            continue
        base_role_type = role_base.get(row.get("role_id")) or row.get("type")
        out.append({
            "id": row["id"],
            "user_id": row["user_id"],
            "course_id": row["course_id"],
            "type": row.get("type"),
            "base_role_type": base_role_type,
            "role": ROLE_COLUMN.get(base_role_type, "student"),
            "workflow_state": row.get("workflow_state") or "active",
            "root_account_id": row.get("root_account_id"),
            "course_section_id": row.get("course_section_id"),
            "tenant": tenant,
        })
    return out


def extract_assignments(conn, tenants: list[dict[str, Any]],
                        root_of: dict[Any, Any],
                        course_account: dict[Any, Any],
                        left_out: LeftOut) -> list[dict]:
    """The assignments family: the course's assignments.

    Canvas holds an assignment against a CONTEXT, and a course assignment
    carries `context_type = 'Course'` (`Course#assignments`, `as: :context`).
    An assignment whose context is not a course has no course to belong to.
    """
    rows = query(conn, """
        SELECT id, context_id, title, points_possible, workflow_state
        FROM assignments
        WHERE context_type = 'Course' AND workflow_state <> 'deleted'
        ORDER BY id
    """)
    out = []
    for row in rows:
        account_id = course_account.get(row["context_id"])
        if account_id is None:
            left_out.add("no_course", "assignments", row["id"],
                         f"the assignment names course {row['context_id']}, "
                         f"which is not in the source")
            continue
        tenant = tenant_or_left_out(left_out, tenants, root_of, account_id,
                                     "assignments", row["id"])
        if tenant is None:
            continue
        out.append({
            "id": row["id"],
            "course_id": row["context_id"],
            "title": row["title"],
            # The port's column is NOT NULL and Canvas allows a null, so an
            # assignment without points carries 0.
            "points_possible": _number(row.get("points_possible")) or 0,
            "tenant": tenant,
        })
    return out


def extract_submissions(conn, tenants: list[dict[str, Any]],
                        root_of: dict[Any, Any],
                        assignment_course: dict[Any, Any],
                        course_account: dict[Any, Any],
                        left_out: LeftOut) -> list[dict]:
    """The submissions family.

    The four grade states stay apart: an explicit null grade, an explicit
    zero, an excused submission and a missing grade are four different
    things. `grade` is Canvas' own text grade and `score` its number.
    """
    rows = query(conn, """
        SELECT id, assignment_id, user_id, grade, score, excused,
               submitted_at, posted_at, workflow_state
        FROM submissions
        WHERE workflow_state <> 'deleted'
        ORDER BY id
    """)
    out = []
    for row in rows:
        course_id = assignment_course.get(row["assignment_id"])
        if course_id is None:
            left_out.add("no_assignment", "submissions", row["id"],
                         f"the submission names assignment "
                         f"{row['assignment_id']}, which is not in the source")
            continue
        account_id = course_account.get(course_id)
        if account_id is None:
            left_out.add("no_course", "submissions", row["id"],
                         f"the submission's course {course_id} is not in the "
                         f"source")
            continue
        tenant = tenant_or_left_out(left_out, tenants, root_of, account_id,
                                     "submissions", row["id"])
        if tenant is None:
            continue
        excused = row.get("excused")
        out.append({
            "id": row["id"],
            "assignment_id": row["assignment_id"],
            "user_id": row["user_id"],
            "grade": row.get("grade"),
            "score": _number(row.get("score")),
            "excused": bool(excused) if excused is not None else None,
            "submitted_at": _instant(row.get("submitted_at")),
            "posted_at": _instant(row.get("posted_at")),
            "workflow_state": row.get("workflow_state") or "submitted",
            "tenant": tenant,
        })
    return out


def extract_attachments(conn, tenants: list[dict[str, Any]],
                        root_of: dict[Any, Any],
                        submission_assignment: dict[Any, Any],
                        assignment_course: dict[Any, Any],
                        course_account: dict[Any, Any],
                        left_out: LeftOut) -> list[dict]:
    """The attachments family.

    A submission's files are found through `attachment_associations` -- the
    association names the submission, and the attachment row itself carries
    the context the file was uploaded to (`Submission#attachments`). The
    import path carries submission attachments only (`object_bytes`' download
    decision refuses any other context).
    """
    rows = query(conn, """
        SELECT aa.id AS association_id, aa.context_id AS submission_id,
               aa.context_type, a.id AS attachment_id, a.filename,
               a.content_type, a.uuid, a.user_id, a.workflow_state,
               a.size, a.md5
        FROM attachment_associations aa
        JOIN attachments a ON a.id = aa.attachment_id
        WHERE aa.context_type = 'Submission'
          AND a.workflow_state <> 'deleted'
        ORDER BY a.id
    """)
    out = []
    for row in rows:
        course_id = assignment_course.get(submission_assignment.get(row["submission_id"]))
        if course_id is None:
            left_out.add(
                "not_on_a_submission", "attachments", row["attachment_id"],
                f"the attachment names submission {row['submission_id']}, which "
                f"is not in the source")
            continue
        account_id = course_account.get(course_id)
        if account_id is None:
            left_out.add("no_course", "attachments", row["attachment_id"],
                         f"the attachment's course {course_id} is not in the "
                         f"source")
            continue
        tenant = tenant_or_left_out(left_out, tenants, root_of, account_id,
                                     "attachments", row["attachment_id"])
        if tenant is None:
            continue
        if not row.get("filename"):
            left_out.add(
                "no_filename", "attachments", row["attachment_id"],
                "the attachment has no filename, so it is Canvas' placeholder "
                "row rather than a file")
            continue
        out.append({
            "id": row["attachment_id"],
            "context_type": "Submission",
            "context_id": row["submission_id"],
            "filename": row["filename"],
            "content_type": row.get("content_type") or "text/plain",
            "object_key": row.get("uuid"),
            "uploader_id": row.get("user_id"),
            "association_id": row["association_id"],
            "workflow_state": row.get("workflow_state") or "processed",
            # The digest Canvas itself recorded for these bytes. It is how
            # the bytes are found in a store that lays them out by its own
            # rules, and how a reader can tell that the file it found is
            # the file the row describes.
            "md5": row.get("md5"),
            "size": row.get("size"),
            "tenant": tenant,
        })
    return out


# ---------------------------------------------------------------------------
# the values
# ---------------------------------------------------------------------------


def _instant(value: Any) -> str | None:
    """A timestamp as an instant the importer can canonicalise.

    The importer's `canon_instant` accepts an ISO-8601 text. Canvas stores a
    timestamp without a zone; it is read as UTC, which is what the Canvas
    database is configured for.
    """
    if value is None:
        return None
    if isinstance(value, str):
        text = value.strip()
        if not text:
            return None
        if text.endswith("+00:00"):
            text = text[:-6] + "Z"
        return text
    text = value.isoformat()
    if text.endswith("+00:00"):
        text = text[:-6] + "Z"
    return text


def _number(value: Any) -> float | int | None:
    """A number, or None. A zero stays a zero."""
    if value is None:
        return None
    if isinstance(value, bool):
        return int(value)
    if isinstance(value, (int, float)):
        return value
    text = str(value).strip()
    if not text:
        return None
    try:
        number = float(text)
    except ValueError:
        return None
    if number.is_integer():
        return int(number)
    return number


# ---------------------------------------------------------------------------
# the object inventory
# ---------------------------------------------------------------------------


def object_candidates(root: pathlib.Path, object_key: str,
                      tenant: str | None = None) -> list[pathlib.Path]:
    """Where an attachment's bytes may be, under a supplied store.

    A file named by the object key is the first candidate. The tenant's own
    directory is the next one, because that is the layout the port's own
    object side uses (`<tenant>/<name>`), and a store laid out that way is
    read without being renamed. The two-level fan-out is tried last,
    because a content-addressed store spreads its objects over directories.
    The tool does not claim to know a store's internal layout: it looks, and
    reports what it did not find.
    """
    candidates = [root / object_key]
    if tenant:
        candidates.append(root / tenant / object_key)
    if len(object_key) >= 5:
        candidates.append(root / object_key[:2] / object_key[2:4] / object_key[4:])
    return candidates


def digest_index(root: pathlib.Path | None) -> dict[str, pathlib.Path]:
    """The files under a store, by the digest of their bytes.

    A store lays its objects out by its own rules, and Canvas' rules are
    not the port's: Canvas' local store puts an attachment under
    `<namespace>/<padded id>/`, and the attachment's own key (its uuid) is
    not a path in it. What every layout agrees on is the CONTENT: Canvas
    records the MD5 of every attachment it stores, so the bytes can be
    found by the digest the row carries.

    The index is built once per extraction, and only when a direct lookup
    has failed: a store with no attachments never pays for it.
    """
    index: dict[str, pathlib.Path] = {}
    if root is None or not root.is_dir():
        return index
    for path in sorted(root.rglob("*")):
        if not path.is_file():
            continue
        try:
            data = path.read_bytes()
        except OSError:
            continue
        digest = hashlib.md5(data, usedforsecurity=False).hexdigest()
        index.setdefault(digest, path)
    return index



def build_object_inventory(root: pathlib.Path | None,
                            attachment_rows: list[dict[str, Any]],
                            out_root: pathlib.Path) -> tuple[dict, list[dict]]:
    """The object inventory, and the attachments whose bytes were not found.

    The inventory is the reconciler's own schema: a manifest naming, for each
    object, its key, its tenant, the context it belongs to and the path its
    bytes live at. The bytes live under the tenant's own directory, which is
    the storage boundary the reconciler enforces.
    """
    entries = []
    missing = []
    index: dict[str, pathlib.Path] | None = None
    for row in attachment_rows:
        key = row.get("object_key")
        tenant = row.get("tenant")
        if not key or not tenant:
            missing.append({
                "table": "attachments",
                "source_id": row["id"],
                "reason": "the attachment carries no object key",
            })
            continue
        source = None
        if root is not None:
            for candidate in object_candidates(root, key, tenant):
                if candidate.is_file():
                    source = candidate
                    break
        if source is None and row.get("md5"):
            # The store lays its objects out by its own rules. The digest
            # Canvas recorded for this attachment says which bytes are
            # its own, wherever the store put them.
            if index is None:
                index = digest_index(root)
            source = index.get(row["md5"])
        if source is None:
            missing.append({
                "table": "attachments",
                "source_id": row["id"],
                "reason": f"the object {key!r} has no readable bytes under "
                          f"{str(root)!r}",
            })
            continue
        relative = f"{tenant}/{key}"
        target = out_root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
        entries.append({
            "id": key,
            "tenant": tenant,
            "context": f"{row.get('context_type', 'Submission').lower()}:"
                       f"{row.get('context_id')}",
            "path": relative,
        })
    manifest = {"schema": MANIFEST_SCHEMA, "side": "source",
                "attachments": entries}
    return manifest, missing


# ---------------------------------------------------------------------------
# the datasets
# ---------------------------------------------------------------------------


def build_dataset(schema: str, name: str, note: str,
                  families: dict[str, list[dict[str, Any]]],
                  tables: tuple[str, ...],
                  tenants: list[dict[str, Any]],
                  rejections: list[dict[str, Any]]) -> dict[str, Any]:
    """One dataset the importer reads.

    The tables are named the way the importer names them, and the rows are
    already in the shape the importer maps.
    """
    return {
        "schema": schema,
        "name": name,
        "note": note,
        "tenants": tenants,
        "tables": {table: {"rows": families.get(table, [])}
                   for table in tables},
        "rejections": rejections,
    }


# ---------------------------------------------------------------------------
# the run
# ---------------------------------------------------------------------------


def extract(source_url: str, out: pathlib.Path,
            object_source: pathlib.Path | None) -> dict[str, Any]:
    """Read the Canvas database and write the importer's source.

    Returns a report of what was extracted, what was left out and why.
    """
    conn = connect(source_url)
    left_out = LeftOut()
    try:
        raw_accounts = query(conn, """
            SELECT id, name, parent_account_id, workflow_state, root_account_id
            FROM accounts
            ORDER BY id
        """)
        live_accounts = [row for row in raw_accounts
                         if row.get("workflow_state") != "deleted"]
        root_of, disagreements = root_map(live_accounts)
        tenants = build_tenants(live_accounts)

        accounts = extract_accounts(conn, tenants, root_of, left_out)
        users = extract_users(conn, left_out)
        pseudonyms = extract_pseudonyms(conn, tenants, root_of, left_out)
        terms = extract_terms(conn, tenants, root_of, left_out)
        courses = extract_courses(conn, tenants, root_of, left_out)
        course_account = {row["id"]: row["account_id"] for row in courses}
        sections = extract_sections(conn, tenants, root_of, course_account,
                                    left_out)
        roles = extract_roles(conn, tenants, root_of, left_out)
        enrollments = extract_enrollments(conn, tenants, root_of, course_account,
                                          role_base_types(conn), left_out)
        assignments = extract_assignments(conn, tenants, root_of, course_account,
                                           left_out)
        assignment_course = {row["id"]: row["course_id"] for row in assignments}
        submissions = extract_submissions(conn, tenants, root_of,
                                          assignment_course, course_account,
                                          left_out)
        submission_assignment = {row["id"]: row["assignment_id"]
                                 for row in submissions}
        attachments = extract_attachments(conn, tenants, root_of,
                                          submission_assignment, assignment_course,
                                          course_account, left_out)
    finally:
        conn.close()

    objects_root = out / "objects"
    objects_root.mkdir(parents=True, exist_ok=True)
    manifest, missing_bytes = build_object_inventory(object_source, attachments,
                                                     objects_root)
    (objects_root / "manifest.json").write_text(
        json.dumps(manifest, indent=2) + "\n")
    for entry in missing_bytes:
        left_out.add("no_bytes", entry["table"], entry["source_id"],
                     entry["reason"])

    # A row Canvas holds that the port refuses to import is a rejection: the
    # importer is told about it, and prints it with its reason. The rows the
    # extraction could not place are absences, not refusals -- they are in
    # the report, not in the source.
    extension_rejections = [
        {"table": entry["table"], "source_id": entry["source_id"],
         "reason": entry["reason"]}
        for entry in left_out.entries if entry["kind"] == "built_in_role"
    ]
    shared_rejections: list[dict[str, Any]] = []

    shared = build_dataset(
        SOURCE_SCHEMA, "canvas-extraction",
        "Extracted from a real Canvas PostgreSQL database. The rows carry "
        "Canvas' own ids and facts; the ids the port stores are derived by "
        "the importer.",
        {
            "accounts": accounts,
            "users": users,
            "courses": courses,
            "enrollments": enrollments,
            "assignments": assignments,
            "submissions": submissions,
        },
        SHARED_TABLES, tenants, shared_rejections)
    extension = build_dataset(
        FAMILIES_SCHEMA, "canvas-extraction-families",
        "The families the JSON reconciler does not model, extracted from the "
        "same Canvas database.",
        {
            "pseudonyms": pseudonyms,
            "terms": terms,
            "course_sections": sections,
            "roles": roles,
            "attachments": attachments,
        },
        EXTENSION_TABLES, tenants, extension_rejections)

    out.mkdir(parents=True, exist_ok=True)
    (out / "source.json").write_text(json.dumps(shared, indent=2) + "\n")
    (out / "families.json").write_text(json.dumps(extension, indent=2) + "\n")

    # Canvas' ids are already globally unique, so every tenant's base is 0
    # and the imported rows carry Canvas' own ids. The bases are spelled
    # out because the importer's defaults belong to the synthetic fixture.
    bases = {tenant["key"]: 0 for tenant in tenants}
    (out / "id-bases.json").write_text(json.dumps(bases, indent=2) + "\n")

    report = {
        "tenants": tenants,
        "counts": {
            "accounts": len(accounts),
            "users": len(users),
            "pseudonyms": len(pseudonyms),
            "terms": len(terms),
            "courses": len(courses),
            "course_sections": len(sections),
            "roles": len(roles),
            "enrollments": len(enrollments),
            "assignments": len(assignments),
            "submissions": len(submissions),
            "attachments": len(attachments),
        },
        "objects": len(manifest["attachments"]),
        "left_out": dict(left_out.counts(),
                         account_root_disagreements=len(disagreements)),
        "left_out_rows": left_out.entries,
        "id_bases": bases,
        "out": str(out),
    }
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    return report


def role_base_types(conn) -> dict[Any, str]:
    """The base role type of every role, by role id.

    Canvas keeps the enrollment's type and the enrollment's role apart, and
    the importer resolves the role from the base type.
    """
    rows = query(conn, "SELECT id, base_role_type FROM roles")
    return {row["id"]: row["base_role_type"] for row in rows}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Extract a real Canvas database into the importer's "
                    "source format.")
    parser.add_argument("--source-url", required=True,
                        help="the Canvas database to read, for example "
                             "postgres://canvas:canvas@localhost:5432/"
                             "canvas_production")
    parser.add_argument("--out", required=True, type=pathlib.Path,
                        help="the directory the datasets and the object "
                             "inventory are written to")
    parser.add_argument("--object-source", type=pathlib.Path, default=None,
                        help="the directory holding the attachment bytes. An "
                             "attachment whose bytes are absent is reported, "
                             "not invented.")
    args = parser.parse_args(argv)

    try:
        report = extract(args.source_url, args.out, args.object_source)
    except ExtractionError as exc:
        print(f"extraction failed: {exc}", file=sys.stderr)
        return 1

    print(f"source: {report['out']}/source.json")
    print(f"families: {report['out']}/families.json")
    print(f"objects: {report['out']}/objects/manifest.json")
    for tenant in report["tenants"]:
        print(f"tenant: {tenant['key']} root_account_id="
              f"{tenant['root_account_id']}")
    for family, count in report["counts"].items():
        print(f"  {family}: {count}")
    print(f"objects: {report['objects']}")
    for what, count in report["left_out"].items():
        print(f"left out: {what}: {count}")
    print("id bases: " + " ".join(
        f"--id-base {key}={value}"
        for key, value in report["id_bases"].items()))
    return 0


if __name__ == "__main__":
    sys.exit(main())
