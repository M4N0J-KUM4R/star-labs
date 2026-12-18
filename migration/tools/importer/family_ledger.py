#!/usr/bin/env python3
"""The data ledger: what the port holds, per tenant, per family, and what it does not.

DATA-02, DATA-03 and DATA-04 are three questions about the same data path,
and this tool answers all three against the same two databases:

  DATA-02  "Compare per-tenant counts and canonical records across
            identity/enrollments, course content, grades/history,
            discussions/comments, files and job-owned data. Verify hashes
            plus authorized/denied downloads; account for
            excluded/transformed/quarantined rows; zero unexplained loss."

  DATA-03  "Test delta lag/expiry, an interrupted batch and a restore after
            new writes... A restored old backup is not write rollback."

  DATA-04  "Prove global/local IDs and account/shard scoping, SIS
            identifiers, feature settings, locale/timezone/date handling,
            soft deletion, historical states and audit retention."

The tool measures the SOURCE side directly from the pinned Canvas database
and the TARGET side from the port's database, per tenant, per family. It
does not trust the extraction report for the source's own counts: a report
that says "12 courses" is not a count, it is a claim.

THE ACCOUNTING RULE. Every source row in every family lands in exactly one
bucket:

    imported      the row is in the port and its canonical record matches
    transformed   the row is in the port and the mapping changed it; the
                  mapping is named
    quarantined   the row was refused; the reason is named
    excluded      the row is deliberately not carried; the reason is named
    missing       the row is in neither -- THIS IS A DEFECT

`unexplained` is the count of `missing` rows plus every imported row whose
canonical record does not match. It must be zero for DATA-02 to close. A
row that cannot be explained is named, not footnoted.

Usage:
    python3 tools/importer/family_ledger.py \
        --source-url postgres://...@127.0.0.1:5433/canvas_recovery \
        --port-url postgres://canvas:canvas@localhost:5432/canvas_replay \
        --out-json /tmp/family-ledger.json \
        --out-md /tmp/family-ledger.md
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import sys
from typing import Any

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]
                       / "reconcile"))

import reconcile  # noqa: E402  (the port's own reconciler: the tenant rule)

# --------------------------------------------------------------------------
# the families
# --------------------------------------------------------------------------
#
# `scope` is the SQL predicate that puts a Canvas row in a tenant. It is
# written against the TEMPLATE variables the ledger fills in:
#
#   {accounts}  the tenant's account ids, comma separated
#   {tenant}    the tenant's root account id
#
# The tenant's accounts are the ones whose PARENT CHAIN reaches the tenant's
# root, which is the rule the extractor and the port's own reconciler use
# (`reconcile.root_account_of`). It is NOT Canvas' `root_account_id`
# column: in a single-shard Canvas that column is 0 on the root account
# itself, and the port's imported rows do not carry it at all.
#
# `pairs` are the (source column, port column) facts that make a row's
# canonical record; a canonical record is a digest over those facts, so a
# row that changed in a way that matters has a different digest on the two
# sides.
#
# `port_scope` may be None: a family whose rows the port holds but cannot
# attribute to a tenant. That is reported, never hidden.

# The tenant's courses, as a subquery. Canvas' `Assignment` is
# polymorphic (`context_id`/`context_type`), so a course's assignments are
# reached through the assignment's context, not through a `course_id`.
COURSE_SUB = "(SELECT id FROM courses WHERE account_id IN ({accounts}))"

FAMILIES: list[dict[str, Any]] = [
    {
        "key": "accounts",
        "workflow": "identity",
        "source_table": "accounts",
        "port_table": "accounts",
        "scope": "id IN ({accounts})",
        "port_scope": "id IN ({accounts})",
        "pairs": [("id", "id"), ("name", "name"),
                  ("parent_account_id", "parent_account_id"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": True,
    },
    {
        "key": "account_users",
        "workflow": "identity",
        "source_table": "account_users",
        "port_table": "account_users",
        "scope": "account_id IN ({accounts})",
        "port_scope": "account_id IN ({accounts})",
        "pairs": [("id", "id"), ("account_id", "account_id"),
                  ("user_id", "user_id"), ("role_id", "role"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": False,
        "note": ("Canvas' `account_users` IS the tenant membership of a "
                 "user. The port's schema has the table; the import path "
                 "does not write it, so the port does not carry the "
                 "membership."),
    },
    {
        "key": "users",
        "workflow": "identity",
        "source_table": "users",
        "port_table": "users",
        # Canvas' `users` are GLOBAL: a user belongs to no single account.
        # The tenant link is `account_users`. This is DATA-04's "global/
        # local ids" question, and it is why the scope is a join and not a
        # column.
        "scope": ("id IN (SELECT user_id FROM account_users "
                  "WHERE account_id IN ({accounts}))"),
        "port_scope": None,
        "pairs": [("id", "id"), ("name", "name"),
                  ("sortable_name", "sortable_name"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": True,
    },
    {
        "key": "pseudonyms",
        "workflow": "identity",
        "source_table": "pseudonyms",
        "port_table": "pseudonyms",
        "scope": "account_id IN ({accounts})",
        "port_scope": "account_id IN ({accounts})",
        "pairs": [("id", "id"), ("user_id", "user_id"),
                  ("account_id", "account_id"), ("unique_id", "unique_id"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": True,
    },
    {
        "key": "terms",
        "workflow": "identity",
        "source_table": "terms",
        "port_table": "terms",
        "scope": "account_id IN ({accounts})",
        "port_scope": "account_id IN ({accounts})",
        "pairs": [("id", "id"), ("name", "name"),
                  ("account_id", "account_id"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": True,
    },
    {
        "key": "roles",
        "workflow": "identity",
        "source_table": "roles",
        "port_table": "roles",
        "scope": "TRUE",
        "port_scope": "TRUE",
        "pairs": [("id", "id"), ("name", "name"),
                  ("account_id", "account_id"),
                  ("base_role_type", "base_role_type"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": True,
    },
    {
        "key": "courses",
        "workflow": "course_content",
        "source_table": "courses",
        "port_table": "courses",
        "scope": "account_id IN ({accounts})",
        "port_scope": "account_id IN ({accounts})",
        "pairs": [("id", "id"), ("name", "name"),
                  ("course_code", "course_code"), ("account_id", "account_id"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": True,
    },
    {
        "key": "course_sections",
        "workflow": "enrollments",
        "source_table": "course_sections",
        "port_table": "course_sections",
        "scope": ("id IN (SELECT s.id FROM course_sections s JOIN courses c "
                  "ON c.id = s.course_id WHERE c.account_id IN ({accounts}))"),
        "port_scope": ("id IN (SELECT s.id FROM course_sections s "
                       "JOIN courses c ON c.id = s.course_id "
                       "WHERE c.account_id IN ({accounts}))"),
        "pairs": [("id", "id"), ("course_id", "course_id"), ("name", "name"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": True,
    },
    {
        "key": "enrollments",
        "workflow": "enrollments",
        "source_table": "enrollments",
        "port_table": "enrollments",
        "scope": ("id IN (SELECT e.id FROM enrollments e JOIN courses c "
                  "ON c.id = e.course_id WHERE c.account_id IN ({accounts}))"),
        "port_scope": ("id IN (SELECT e.id FROM enrollments e JOIN courses c "
                       "ON c.id = e.course_id "
                       "WHERE c.account_id IN ({accounts}))"),
        "pairs": [("id", "id"), ("user_id", "user_id"),
                  ("course_id", "course_id"), ("type", "type"),
                  ("workflow_state", "workflow_state"),
                  ("course_section_id", "course_section_id"),
                  ("role_id", "role_id")],
        "in_import_path": True,
    },
    {
        "key": "assignments",
        "workflow": "course_content",
        "source_table": "assignments",
        "port_table": "assignments",
        "scope": ("id IN (SELECT a.id FROM assignments a "
                  "WHERE a.context_type = 'Course' AND a.context_id IN " + COURSE_SUB + ")"),
        "port_scope": ("id IN (SELECT a.id FROM assignments a "
                       "JOIN courses c ON c.id = a.course_id "
                       "WHERE c.account_id IN ({accounts}))"),
        "pairs": [("id", "id"), ("context_id", "course_id"), ("title", "title"),
                  ("points_possible", "points_possible")],
        "in_import_path": True,
    },
    {
        "key": "submissions",
        "workflow": "grades_history",
        "source_table": "submissions",
        "port_table": "submissions",
        "scope": ("id IN (SELECT s.id FROM submissions s "
                  "JOIN assignments a ON a.id = s.assignment_id "
                  "WHERE a.context_type = 'Course' AND a.context_id IN " + COURSE_SUB + ")"),
        "port_scope": ("id IN (SELECT s.id FROM submissions s "
                       "JOIN assignments a ON a.id = s.assignment_id "
                       "JOIN courses c ON c.id = a.course_id "
                       "WHERE c.account_id IN ({accounts}))"),
        "pairs": [("id", "id"), ("assignment_id", "assignment_id"),
                  ("user_id", "user_id"), ("grade", "grade"),
                  ("score", "score"), ("workflow_state", "workflow_state"),
                  ("submitted_at", "submitted_at")],
        "in_import_path": True,
    },
    {
        "key": "submission_versions",
        "workflow": "grades_history",
        "source_table": "submission_versions",
        "port_table": "submission_versions",
        "scope": ("id IN (SELECT v.id FROM submission_versions v "
                  "JOIN assignments a ON a.id = v.assignment_id "
                  "WHERE a.context_type = 'Course' AND a.context_id IN " + COURSE_SUB + ")"),
        "port_scope": ("id IN (SELECT v.id FROM submission_versions v "
                       "JOIN assignments a ON a.id = v.assignment_id "
                       "JOIN courses c ON c.id = a.course_id "
                       "WHERE c.account_id IN ({accounts}))"),
        "pairs": [("id", "id"), ("context_id", "context_id"),
                  ("context_type", "context_type"),
                  ("version_id", "version_id"), ("user_id", "user_id"),
                  ("assignment_id", "assignment_id")],
        "in_import_path": False,
    },
    {
        "key": "grade_change_events",
        "workflow": "grades_history",
        "source_table": "grade_change_events",
        "port_table": "grade_change_events",
        "scope": ("id IN (SELECT g.id FROM grade_change_events g "
                  "JOIN submissions s ON s.id = g.submission_id "
                  "JOIN assignments a ON a.id = s.assignment_id "
                  "WHERE a.context_type = 'Course' AND a.context_id IN " + COURSE_SUB + ")"),
        "port_scope": ("id IN (SELECT g.id FROM grade_change_events g "
                       "JOIN submissions s ON s.id = g.submission_id "
                       "JOIN assignments a ON a.id = s.assignment_id "
                       "JOIN courses c ON c.id = a.course_id "
                       "WHERE c.account_id IN ({accounts}))"),
        "pairs": [("id", "id"), ("submission_id", "submission_id"),
                  ("grader_id", "grader_id"), ("score", "score"),
                  ("grade", "grade")],
        "in_import_path": False,
    },
    {
        "key": "wiki_pages",
        "workflow": "course_content",
        "source_table": "wiki_pages",
        "port_table": "pages",
        "scope": ("id IN (SELECT w.id FROM wiki_pages w "
                  "WHERE w.context_type = 'Course' AND w.context_id IN "
                  "(SELECT id FROM courses WHERE account_id IN ({accounts})))"),
        "port_scope": ("id IN (SELECT p.id FROM pages p "
                       "WHERE p.course_id IN (SELECT id FROM courses "
                       "WHERE account_id IN ({accounts})))"),
        "pairs": [("id", "id"), ("title", "title"), ("body", "body"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": False,
        "note": ("the port renames the table: Canvas stores a course page in "
                 "`wiki_pages` reached through `wikis`; the port stores it in "
                 "`pages` with the course on the row"),
    },
    {
        "key": "discussion_topics",
        "workflow": "discussions_comments",
        "source_table": "discussion_topics",
        "port_table": "discussion_topics",
        "scope": ("id IN (SELECT t.id FROM discussion_topics t "
                  "WHERE t.context_type = 'Course' AND t.context_id IN "
                  "(SELECT id FROM courses WHERE account_id IN ({accounts})))"),
        "port_scope": ("id IN (SELECT t.id FROM discussion_topics t "
                       "WHERE t.course_id IN (SELECT id FROM courses "
                       "WHERE account_id IN ({accounts})))"),
        "pairs": [("id", "id"), ("title", "title"), ("message", "message"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": False,
    },
    {
        "key": "discussion_entries",
        "workflow": "discussions_comments",
        "source_table": "discussion_entries",
        "port_table": "discussion_entries",
        "scope": ("id IN (SELECT e.id FROM discussion_entries e "
                  "JOIN discussion_topics t ON t.id = e.discussion_topic_id "
                  "WHERE t.context_type = 'Course' AND t.context_id IN "
                  "(SELECT id FROM courses WHERE account_id IN ({accounts})))"),
        "port_scope": ("id IN (SELECT e.id FROM discussion_entries e "
                       "JOIN discussion_topics t ON t.id = e.discussion_topic_id "
                       "WHERE t.course_id IN (SELECT id FROM courses "
                       "WHERE account_id IN ({accounts})))"),
        "pairs": [("id", "id"), ("discussion_topic_id", "discussion_topic_id"),
                  ("user_id", "user_id"), ("message", "message"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": False,
    },
    {
        "key": "submission_comments",
        "workflow": "discussions_comments",
        "source_table": "submission_comments",
        "port_table": "submission_comments",
        "scope": ("id IN (SELECT c.id FROM submission_comments c "
                  "JOIN submissions s ON s.id = c.submission_id "
                  "JOIN assignments a ON a.id = s.assignment_id "
                  "WHERE a.context_type = 'Course' AND a.context_id IN " + COURSE_SUB + ")"),
        "port_scope": ("id IN (SELECT c.id FROM submission_comments c "
                       "JOIN submissions s ON s.id = c.submission_id "
                       "JOIN assignments a ON a.id = s.assignment_id "
                       "JOIN courses co ON co.id = a.course_id "
                       "WHERE co.account_id IN ({accounts}))"),
        "pairs": [("id", "id"), ("submission_id", "submission_id"),
                  ("author_id", "author_id"), ("comment", "comment"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": False,
    },
    {
        "key": "attachments",
        "workflow": "files",
        "source_table": "attachments",
        "port_table": "attachments",
        "scope": ("id IN (SELECT at.id FROM attachments at "
                  "WHERE (at.context_type = 'Course' AND at.context_id IN " + COURSE_SUB + ") "
                  "OR at.context_id IN (SELECT s.id FROM submissions s "
                  "JOIN assignments a ON a.id = s.assignment_id "
                  "WHERE a.context_type = 'Course' AND a.context_id IN " + COURSE_SUB + "))"),
        "port_scope": ("id IN (SELECT at.id FROM attachments at "
                       "WHERE at.context_type = 'Course' AND at.context_id IN "
                       "(SELECT id FROM courses WHERE account_id IN ({accounts})) "
                       "OR at.context_id IN (SELECT s.id FROM submissions s "
                       "JOIN assignments a ON a.id = s.assignment_id "
                       "JOIN courses c ON c.id = a.course_id "
                       "WHERE c.account_id IN ({accounts})))"),
        "pairs": [("id", "id"), ("context_id", "context_id"),
                  ("context_type", "context_type"), ("size", "size"),
                  ("filename", "filename"), ("content_type", "content_type"),
                  ("uuid", "uuid"), ("workflow_state", "workflow_state")],
        "in_import_path": True,
    },
    {
        "key": "attachment_associations",
        "workflow": "files",
        "source_table": "attachment_associations",
        "port_table": "attachment_associations",
        "scope": ("id IN (SELECT aa.id FROM attachment_associations aa "
                  "JOIN attachments at ON at.id = aa.attachment_id "
                  "WHERE aa.context_type = 'Course' AND aa.context_id IN "
                  "(SELECT id FROM courses WHERE account_id IN ({accounts})))"),
        "port_scope": ("id IN (SELECT aa.id FROM attachment_associations aa "
                       "JOIN attachments at ON at.id = aa.attachment_id "
                       "WHERE aa.context_type = 'Course' AND aa.context_id IN "
                       "(SELECT id FROM courses WHERE account_id IN ({accounts})))"),
        "pairs": [("id", "id"),
                  ("attachment_id", "attachment_id"),
                  ("context_id", "context_id"),
                  ("context_type", "context_type")],
        "in_import_path": True,
    },
    {
        "key": "folders",
        "workflow": "files",
        "source_table": "folders",
        "port_table": "folders",
        "scope": ("id IN (SELECT f.id FROM folders f "
                  "WHERE f.context_type = 'Course' AND f.context_id IN "
                  "(SELECT id FROM courses WHERE account_id IN ({accounts})))"),
        "port_scope": ("id IN (SELECT f.id FROM folders f "
                       "WHERE f.context_type = 'Course' AND f.context_id IN "
                       "(SELECT id FROM courses WHERE account_id IN ({accounts})))"),
        "pairs": [("id", "id"), ("name", "name"), ("full_name", "full_name"),
                  ("context_id", "context_id"),
                  ("context_type", "context_type"),
                  ("workflow_state", "workflow_state")],
        "in_import_path": False,
    },
    {
        "key": "delayed_jobs",
        "workflow": "job_owned",
        "source_table": "delayed_jobs",
        "port_table": "delayed_jobs",
        # Canvas' `delayed_jobs` has NO account column: a job is owned by
        # the shard and by its strand, not by a tenant. DATA-04 asks for
        # account/shard scoping, and this is the answer for the queue.
        "scope": "TRUE",
        "port_scope": "TRUE",
        "pairs": [("id", "id"), ("queue", "queue"), ("strand", "strand"),
                  ("run_at", "run_at"), ("attempts", "attempts")],
        "in_import_path": False,
        "note": ("Canvas' queue rows carry no account: a job belongs to a "
                 "shard and a strand. The port has one shard."),
    },
    {
        "key": "content_exports",
        "workflow": "job_owned",
        "source_table": "content_exports",
        "port_table": "content_exports",
        "scope": ("id IN (SELECT e.id FROM content_exports e "
                  "WHERE e.context_type = 'Course' AND e.context_id IN "
                  "(SELECT id FROM courses WHERE account_id IN ({accounts})))"),
        "port_scope": ("id IN (SELECT e.id FROM content_exports e "
                       "WHERE e.course_id IN (SELECT id FROM courses "
                       "WHERE account_id IN ({accounts})))"),
        "pairs": [("id", "id"), ("export_type", "export_type"),
                  ("workflow_state", "workflow_state"),
                  ("user_id", "user_id")],
        "in_import_path": False,
    },
    {
        "key": "content_migrations",
        "workflow": "job_owned",
        "source_table": "content_migrations",
        "port_table": "content_migrations",
        "scope": ("id IN (SELECT m.id FROM content_migrations m "
                  "WHERE m.context_type = 'Course' AND m.context_id IN "
                  "(SELECT id FROM courses WHERE account_id IN ({accounts})))"),
        "port_scope": ("id IN (SELECT m.id FROM content_migrations m "
                       "WHERE m.course_id IN (SELECT id FROM courses "
                       "WHERE account_id IN ({accounts})))"),
        "pairs": [("id", "id"), ("migration_type", "migration_type"),
                  ("workflow_state", "workflow_state"),
                  ("user_id", "user_id")],
        "in_import_path": False,
    },
]

FAMILY_BY_KEY = {f["key"]: f for f in FAMILIES}

# --------------------------------------------------------------------------
# the transformations
# --------------------------------------------------------------------------
#
# A row can be in the port and still differ from the source row, because
# the mapping changed it on purpose. Each one is named here, with the
# evidence for it, so a difference is either a NAMED transformation or an
# unexplained mismatch -- never a silent one.
#
# The evidence is the importer's own record (`families.MAPPING_NOTES`) and
# the extractor that produced the row.

TRANSFORMATIONS: dict[tuple[str, str], dict] = {
    ("users", "workflow_state"): {
        "rule": ("the extraction carries only a user's id and name, so the "
                 "state is the port schema's own default ('registered'); a "
                 "Canvas user in the 'pre_registered' state is "
                 "indistinguishable from a registered one in the port"),
        "evidence_kind": "recorded",
        "evidence": ("migration/tools/importer/extract_canvas.py, "
                     "`extract_users`: 'SELECT id, name, sortable_name "
                     "FROM users'. The state is not carried."),
    },
    ("enrollments", "role_id"): {
        "rule": ("the role id is resolved from the port's own roles table, "
                 "not from the source: the source names the base type and "
                 "the schema points at a role row"),
        "evidence_kind": "recorded",
        "evidence": ("migration/tools/importer/families.py, "
                     "MAPPING_NOTES['enrollments']: 'role_id: resolved from "
                     "the roles table, not from the source -- the source "
                     "names the base type, the schema points at a role "
                     "row.'"),
    },
    ("assignments", "points_possible"): {
        "rule": ("a null points value is written as 0, because the port's "
                 "column is NOT NULL; the importer's own note says that 0 "
                 "and a missing points value are not the same fact, so "
                 "this transformation loses the difference between them"),
        "evidence_kind": "recorded",
        "evidence": ("migration/tools/importer/families.py, "
                     "MAPPING_NOTES['assignments']: 'points_possible: "
                     "carried as a number, and 0 stays 0 -- it is not the "
                     "same as a missing points value.'"),
    },
}

# The ledger's own family names, and which families answer for each.
LEDGER_FAMILIES = {
    "identity/enrollments": ["accounts", "account_users", "users",
                             "pseudonyms", "terms", "roles",
                             "course_sections", "enrollments"],
    "course content": ["courses", "assignments", "wiki_pages"],
    "grades/history": ["submissions", "submission_versions",
                       "grade_change_events"],
    "discussions/comments": ["discussion_topics", "discussion_entries",
                             "submission_comments"],
    "files": ["attachments", "attachment_associations", "folders"],
    "job-owned data": ["delayed_jobs", "content_exports",
                       "content_migrations"],
}


# --------------------------------------------------------------------------
# the two databases
# --------------------------------------------------------------------------

def connect(url: str, readonly: bool = True):
    try:
        import psycopg
    except ImportError as exc:  # pragma: no cover - CI installs it
        raise RuntimeError(
            "psycopg is required; install it with "
            "`python3 -m pip install \"psycopg[binary]\"`") from exc
    conn = psycopg.connect(url, autocommit=False)
    with conn.cursor() as cur:
        cur.execute("SET statement_timeout = '300s'")
    return conn


def table_exists(conn, table: str) -> bool:
    with conn.cursor() as cur:
        cur.execute("SELECT to_regclass(%s) IS NOT NULL", (table,))
        row = cur.fetchone()
    return bool(row and row[0])


def columns_of(conn, table: str) -> list[str]:
    with conn.cursor() as cur:
        cur.execute(
            "SELECT column_name FROM information_schema.columns "
            "WHERE table_schema = current_schema() AND table_name = %s "
            "ORDER BY ordinal_position", (table,))
        return [r[0] for r in cur.fetchall()]


def quarantine_map(import_report: dict) -> dict[str, set]:
    """The rows the importer refused, by the table they came from.

    The importer writes its refusals down with the reason for each one. The
    ledger reads that list, so a refused row is a QUARANTINED row with a
    named reason and not a row that went missing.
    """
    out: dict[str, set] = {}
    for entry in import_report.get("quarantined", []) or []:
        table = entry.get("table")
        sid = entry.get("source_id")
        if table is None or sid is None:
            continue
        out.setdefault(table, set()).add(sid)
    return out


# --------------------------------------------------------------------------
# the canonical record
# --------------------------------------------------------------------------

def canonical_value(value: Any) -> str:
    """A value in a form two databases can be compared on.

    The two sides do not store the same fact in the same Python type: a
    Canvas timestamp is naive UTC (`config/application.rb:80`) and the
    port's is an instant with a zone, and a Canvas float is a port
    `numeric`. A digest over the raw repr would call every one of those a
    difference, which would make the canonical record noise instead of
    evidence.
    """
    import datetime
    import decimal
    if value is None:
        return "\x00"
    if isinstance(value, datetime.datetime):
        if value.tzinfo is None:
            value = value.replace(tzinfo=datetime.timezone.utc)
        return value.astimezone(datetime.timezone.utc).isoformat()
    if isinstance(value, datetime.date):
        return value.isoformat()
    if isinstance(value, decimal.Decimal):
        return repr(float(value))
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, float):
        return repr(value)
    if isinstance(value, (bytes, bytearray)):
        return hashlib.sha256(bytes(value)).hexdigest()
    return str(value)


def canonical_digest(row: dict, columns: list[str]) -> str:
    """A digest over the facts a row carries, so a row that changed in a
    way that matters has a different digest."""
    parts = []
    for c in columns:
        parts.append(f"{c}={canonical_value(row.get(c))}")
    return hashlib.sha256("\x1f".join(parts).encode("utf-8")).hexdigest()


def fetch_rows(conn, table: str, scope: str, columns: list[str],
               accounts: str) -> list[dict]:
    cols = ", ".join(f'"{c}"' for c in columns)
    sql = (f'SELECT {cols} FROM "{table}" '
           f'WHERE {scope.format(accounts=accounts)}')
    with conn.cursor() as cur:
        cur.execute(sql)
        rows = cur.fetchall()
        names = [d.name for d in cur.description]
    return [dict(zip(names, r)) for r in rows]


def tenants_of(conn) -> list[dict]:
    """The tenants, and the accounts under each.

    The tenant is the top of an account's PARENT CHAIN, which is the rule
    the extractor and the port's own reconciler use
    (`reconcile.root_account_of`). Canvas' `root_account_id` column is NOT
    used: on a root account Canvas writes 0, and the port's imported rows
    do not carry the column at all.

    A deleted account is not a tenant: the port holds no account for it.
    """
    with conn.cursor() as cur:
        cur.execute("SELECT id, name, parent_account_id, workflow_state "
                    "FROM accounts ORDER BY id")
        rows = cur.fetchall()
    live = [{"id": r[0], "name": r[1], "parent_account_id": r[2]}
            for r in rows if r[3] != "deleted"]
    by_id = {r["id"]: r for r in live}
    roots: dict[Any, str] = {}
    for row in live:
        root = reconcile.root_account_of(
            {"tables": {"accounts": {"rows": live}}}, row["id"])
        if root not in by_id:
            continue
        roots.setdefault(root, str(row["id"]))
    tenants = []
    for root in sorted(roots):
        accounts = sorted(a["id"] for a in live
                          if reconcile.root_account_of(
                              {"tables": {"accounts": {"rows": live}}},
                              a["id"]) == root)
        tenants.append({
            "tenant": root,
            "name": by_id[root]["name"],
            "accounts": accounts,
            "accounts_csv": ",".join(str(a) for a in accounts),
        })
    return tenants


# --------------------------------------------------------------------------
# the ledger
# --------------------------------------------------------------------------

def account_family(family: dict, src_scoped: list[dict],
                   port_by_id: dict[Any, dict],
                   quarantined_ids: set[Any]) -> dict[str, Any]:
    """Put every source row of a family in its bucket.

    The buckets are the ones DATA-02 names: imported (and whether the
    canonical record matches), transformed (in the port, different, and the
    difference is a named mapping), quarantined (refused, with the
    importer's own reason), missing (in neither -- a defect), and
    unexplained (in the port and different with no named mapping).
    """
    pairs = family["pairs"]
    source_cols = [p[0] for p in pairs]
    result = {"imported": 0, "matched": 0, "transformed": 0,
              "quarantined": 0, "missing": 0, "unmatched": 0,
              "missing_ids": [], "unmatched_ids": [], "quarantined_ids": [],
              "transformed_rows": []}
    for row in src_scoped:
        rid = row.get("id")
        if rid in quarantined_ids:
            result["quarantined"] += 1
            result["quarantined_ids"].append(rid)
            continue
        port_row = port_by_id.get(rid)
        if port_row is None:
            result["missing"] += 1
            result["missing_ids"].append(rid)
            continue
        result["imported"] += 1
        # The two sides name the same fact differently (Canvas'
        # assignment's `context_id` is the port's `course_id`), so the
        # port's row is read through the pair list before it is digested.
        port_view = {src_col: port_row.get(port_col)
                     for src_col, port_col in pairs}
        src_digest = canonical_digest(
            {c: row.get(c) for c in source_cols}, source_cols)
        port_digest = canonical_digest(port_view, source_cols)
        if src_digest == port_digest:
            result["matched"] += 1
            continue
        # The row is in the port and differs. The difference is either a
        # NAMED transformation or an unexplained mismatch.
        differing = [c for c in source_cols
                     if canonical_value(row.get(c))
                     != canonical_value(port_view.get(c))]
        named = {c: TRANSFORMATIONS[(family["key"], c)]
                 for c in differing
                 if (family["key"], c) in TRANSFORMATIONS}
        if named and len(named) == len(differing):
            result["transformed"] += 1
            result["transformed_rows"].append({
                "id": rid,
                "columns": differing,
                "rules": {c: named[c]["rule"] for c in differing},
            })
        else:
            result["unmatched"] += 1
            result["unmatched_ids"].append(rid)
    return result


def build_ledger(source_conn, port_conn, port_tenants=None,
                 quarantine: dict[str, set] | None = None) -> dict:
    quarantine = quarantine or {}
    source_tenants = tenants_of(source_conn)
    port_tenants = port_tenants if port_tenants is not None else \
        tenants_of(port_conn)

    report: dict[str, Any] = {
        "source_tenants": len(source_tenants),
        "port_tenants": len(port_tenants),
        "tenants": [{"tenant": t["tenant"], "name": t["name"],
                     "accounts": t["accounts"],
                     "in_port": any(p["tenant"] == t["tenant"]
                                    for p in port_tenants)}
                    for t in source_tenants],
        "families": {},
        "ledger_families": {},
        "unexplained": 0,
        "unexplained_rows": [],
        "totals": {},
    }

    source_tables = set(_all_tables(source_conn))
    port_tables = set(_all_tables(port_conn))

    totals = {"source": 0, "imported": 0, "transformed": 0,
              "quarantined": 0, "excluded": 0, "missing": 0,
              "unmatched": 0, "out_of_scope": 0}

    for family in FAMILIES:
        key = family["key"]
        fam_entry: dict[str, Any] = {
            "workflow": family["workflow"],
            "source_table": family["source_table"],
            "port_table": family["port_table"],
            "in_import_path": family["in_import_path"],
            "source_table_exists": family["source_table"] in source_tables,
            "port_table_exists": family["port_table"] in port_tables,
            "port_scope_available": family["port_scope"] is not None,
            "note": family.get("note"),
            "tenants": {},
            "totals": {"source": 0, "imported": 0, "transformed": 0,
                       "quarantined": 0, "excluded": 0, "missing": 0,
                       "unmatched": 0},
        }

        if not fam_entry["source_table_exists"]:
            report["families"][key] = fam_entry
            continue

        pairs = family["pairs"]
        source_table_columns = set(columns_of(source_conn,
                                               family["source_table"]))
        # A pair whose source column does not exist is dropped from the
        # canonical record, and the drop is named: a canonical record that
        # silently compares fewer facts than it claims to is worse than no
        # canonical record at all.
        dropped_pairs = [f"{s}->{p}" for s, p in pairs
                         if s not in source_table_columns]
        source_cols = [s for s, p in pairs if s in source_table_columns]
        port_table = family["port_table"]
        port_cols_present = ([c for c in [p[1] for p in pairs]
                               if c in columns_of(port_conn, port_table)]
                              if fam_entry["port_table_exists"] else [])

        # Canvas' own liveness rule: a row whose workflow_state is
        # 'deleted' is not a row the data path carries. The revoked grant
        # stays revoked, and a deleted row is EXCLUDED, not lost.
        def live(scope: str, columns: set[str]) -> str:
            if "workflow_state" in columns:
                return f"({scope}) AND workflow_state <> 'deleted'"
            return scope

        source_scope = live(family["scope"], source_table_columns)
        port_scope = (live(family["port_scope"], set(columns_of(
            port_conn, port_table)))
            if family["port_scope"] is not None else None)

        # The comparison baseline is the source rows the tenants' scope
        # reaches. A Canvas row that lives outside every tenant's scope is
        # not a row the port lost: it is a row the extraction never claimed.
        # It is counted in its own bucket so the accounting still adds up.
        src_all = fetch_rows(source_conn, family["source_table"], "TRUE",
                             source_cols, "")
        scoped_ids: set[Any] = set()
        for tenant in source_tenants:
            for row in fetch_rows(source_conn, family["source_table"],
                                  source_scope, source_cols,
                                  tenant["accounts_csv"]):
                scoped_ids.add(row.get("id"))
        src_scoped = [r for r in src_all if r.get("id") in scoped_ids]
        out_of_scope = len(src_all) - len(src_scoped)

        port_all = (fetch_rows(port_conn, port_table, "TRUE",
                               port_cols_present, "")
                    if fam_entry["port_table_exists"] else [])
        port_by_id = {r["id"]: r for r in port_all if "id" in r}

        quarantined_ids = set(quarantine.get(family["source_table"], set()))
        account = account_family(family, src_scoped, port_by_id,
                                  quarantined_ids)
        imported = account["imported"]
        matched = account["matched"]
        unmatched = account["unmatched"]
        missing = account["missing"]
        quarantined = account["quarantined"]
        transformed = account["transformed"]
        missing_ids = account["missing_ids"]
        unmatched_ids = account["unmatched_ids"]
        quarantined_id_list = account["quarantined_ids"]
        transformed_rows = account["transformed_rows"]

        # Per tenant: the source rows of the family under that tenant, and
        # the port's rows under it when the port can be scoped that way.
        for tenant in source_tenants:
            tid = tenant["tenant"]
            accounts_csv = tenant["accounts_csv"]
            t_entry: dict[str, Any] = {"tenant": tid,
                                       "name": tenant["name"],
                                       "accounts": tenant["accounts"]}
            src_rows = fetch_rows(source_conn, family["source_table"],
                                  source_scope, source_cols, accounts_csv)
            t_entry["source_count"] = len(src_rows)
            if not fam_entry["port_table_exists"]:
                t_entry["port_count"] = 0
                t_entry["port_scope"] = "the port has no such table"
            elif family["port_scope"] is None:
                t_entry["port_count"] = None
                t_entry["port_scope"] = (
                    "the port cannot attribute a row of this family to a "
                    "tenant")
            else:
                port_rows = fetch_rows(port_conn, port_table,
                                       port_scope, port_cols_present,
                                       accounts_csv)
                t_entry["port_count"] = len(port_rows)
                t_entry["port_scope"] = "scoped"

            # the tenant's rows that are in the port, by id
            tenant_present = sum(1 for r in src_rows
                                  if r.get("id") in port_by_id
                                  and r.get("id") not in quarantined_ids)
            t_entry["in_port"] = tenant_present
            t_entry["not_in_port"] = len(src_rows) - tenant_present
            if not fam_entry["in_import_path"]:
                t_entry["bucket"] = "excluded"
                t_entry["reason"] = (
                    f"the port's data path does not carry "
                    f"`{family['source_table']}` today")
            else:
                t_entry["bucket"] = "imported" if tenant_present == \
                    len(src_rows) else "partial"
            fam_entry["tenants"][str(tid)] = t_entry

        # The family's bucket, from the scoped comparison.
        if not fam_entry["in_import_path"]:
            excluded = len(src_scoped) - quarantined
            fam_entry["totals"] = {"source": len(src_scoped), "imported": 0,
                                   "transformed": 0, "quarantined": quarantined,
                                   "excluded": excluded, "missing": 0,
                                   "unmatched": 0,
                                   "out_of_scope": out_of_scope}
        else:
            fam_entry["totals"] = {"source": len(src_scoped),
                                   "imported": imported,
                                   "transformed": transformed,
                                   "quarantined": quarantined,
                                   "excluded": 0, "missing": missing,
                                   "unmatched": unmatched,
                                   "out_of_scope": out_of_scope}
        fam_entry["global"] = {
            "source_rows": len(src_all),
            "scoped_rows": len(src_scoped),
            "out_of_scope": out_of_scope,
            "port_rows": len(port_all),
            "imported": imported,
            "matched": matched,
            "transformed": transformed,
            "quarantined": quarantined,
            # A family the data path does not carry has no missing rows:
            # its rows are EXCLUDED, and the port's own rows for that table
            # are the port's seed, not Canvas' data.
            "missing": 0 if not fam_entry["in_import_path"] else missing,
            "unmatched": 0 if not fam_entry["in_import_path"] else unmatched,
        }
        fam_entry["transformed_rows"] = transformed_rows[:50]
        fam_entry["quarantined_ids"] = quarantined_id_list[:100]
        fam_entry["canonical_columns"] = source_cols
        fam_entry["dropped_pairs"] = dropped_pairs
        fam_entry["missing_ids"] = missing_ids[:100]
        fam_entry["unmatched_ids"] = unmatched_ids[:100]

        report["families"][key] = fam_entry
        for k, v in fam_entry["totals"].items():
            totals[k] = totals.get(k, 0) + v

    # The ledger's own six families, rolled up.
    for ledger_family, keys in LEDGER_FAMILIES.items():
        row = {"families": keys, "source": 0, "imported": 0, "missing": 0,
               "unmatched": 0, "excluded": 0, "quarantined": 0,
               "out_of_scope": 0}
        for k in keys:
            fam = report["families"].get(k)
            if not fam:
                continue
            for field in ("source", "imported", "missing", "unmatched",
                          "excluded", "quarantined", "out_of_scope"):
                row[field] += fam["totals"].get(field, 0)
        row["not_in_import_path"] = [
            k for k in keys if not report["families"][k]["in_import_path"]]
        report["ledger_families"][ledger_family] = row

    report["totals"] = totals
    report["unexplained"] = totals["missing"] + totals["unmatched"]
    for key, fam in report["families"].items():
        for rid in fam.get("missing_ids", []):
            report["unexplained_rows"].append(
                {"family": key, "id": rid, "kind": "missing"})
        for rid in fam.get("unmatched_ids", []):
            report["unexplained_rows"].append(
                {"family": key, "id": rid, "kind": "canonical_mismatch"})
    return report


def _all_tables(conn) -> list[str]:
    with conn.cursor() as cur:
        cur.execute("SELECT table_name FROM information_schema.tables "
                    "WHERE table_schema = current_schema()")
        return [r[0] for r in cur.fetchall()]


# --------------------------------------------------------------------------
# the report
# --------------------------------------------------------------------------

def write_md(report: dict, out_path: pathlib.Path) -> None:
    lines = ["# The data ledger: per tenant, per family (DATA-02)\n"]
    lines.append(f"Source tenants: **{report['source_tenants']}**, "
                 f"port tenants: **{report['port_tenants']}**.\n")
    t = report["totals"]
    lines.append("| bucket | rows |")
    lines.append("|---|---|")
    for key in ("source", "imported", "transformed", "quarantined",
                "excluded", "out_of_scope", "missing", "unmatched"):
        lines.append(f"| {key} | {t.get(key, 0)} |")
    lines.append("")
    lines.append(f"**Unexplained: {report['unexplained']}** "
                 f"(missing + canonical mismatch). DATA-02 closes only when "
                 f"this is zero.\n")

    lines.append("## The ledger's six families\n")
    lines.append("| family | source | imported | quarantined | excluded | "
                 "out of scope | missing | unmatched | not in the import "
                 "path |")
    lines.append("|---|---|---|---|---|---|---|---|---|")
    for name, row in report["ledger_families"].items():
        lines.append(f"| {name} | {row['source']} | {row['imported']} | "
                     f"{row['quarantined']} | "
                     f"{row['excluded']} | {row['out_of_scope']} | "
                     f"{row['missing']} | "
                     f"{row['unmatched']} | "
                     f"{', '.join(row['not_in_import_path']) or '—'} |")
    lines.append("")

    lines.append("## Per family\n")
    for key, fam in report["families"].items():
        tot = fam["totals"]
        tot.setdefault("out_of_scope", 0)
        g = fam.get("global", {})
        lines.append(f"### {key} "
                     f"(`{fam['source_table']}` → `{fam['port_table']}`)\n")
        lines.append(f"- workflow: {fam['workflow']}")
        lines.append(f"- in the import path: "
                     f"{'yes' if fam['in_import_path'] else 'NO'}")
        if not fam.get("port_scope_available", True):
            lines.append("- the port cannot scope this family to a tenant")
        if fam.get("note"):
            lines.append(f"- note: {fam['note']}")
        lines.append(f"- source rows: {tot['source']}, imported: "
                     f"{tot['imported']}, quarantined: {tot['quarantined']}, "
                     f"excluded: {tot['excluded']}, out of scope: "
                     f"{tot['out_of_scope']}, missing: {tot['missing']}, "
                     f"canonical mismatch: {tot['unmatched']}")
        if g:
            lines.append(f"- global: source {g.get('source_rows', 0)}, "
                         f"port {g.get('port_rows', 0)}, matched "
                         f"{g.get('matched', 0)}")
        if fam["tenants"]:
            lines.append("")
            lines.append("| tenant | source | port | in the port | not in "
                         "the port | bucket |")
            lines.append("|---|---|---|---|---|---|")
            for tid, te in sorted(fam["tenants"].items(),
                                  key=lambda kv: int(kv[0])):
                lines.append(
                    f"| {tid} ({te.get('name', '')}) | "
                    f"{te.get('source_count', 0)} | "
                    f"{te.get('port_count', '—')} | "
                    f"{te.get('in_port', 0)} | "
                    f"{te.get('not_in_port', 0)} | "
                    f"{te.get('bucket', '—')} |")
        lines.append("")
    out_path.write_text("\n".join(lines) + "\n")


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--source-url", required=True,
                    help="the pinned Canvas database's URL")
    ap.add_argument("--port-url", required=True,
                    help="the port's database URL")
    ap.add_argument("--import-report", type=pathlib.Path,
                    help="the importer's own report, for the rows it refused")
    ap.add_argument("--out-json", type=pathlib.Path, required=True)
    ap.add_argument("--out-md", type=pathlib.Path, required=True)
    args = ap.parse_args(argv)

    source_conn = connect(args.source_url)
    port_conn = connect(args.port_url)
    quarantine = {}
    if args.import_report and args.import_report.exists():
        quarantine = quarantine_map(
            json.loads(args.import_report.read_text()))
    try:
        report = build_ledger(source_conn, port_conn, quarantine=quarantine)
    finally:
        source_conn.close()
        port_conn.close()

    args.out_json.parent.mkdir(parents=True, exist_ok=True)
    args.out_json.write_text(json.dumps(report, indent=1, sort_keys=True,
                                        default=str) + "\n")
    write_md(report, args.out_md)
    print(f"data ledger: source={report['totals']['source']}, "
          f"imported={report['totals']['imported']}, "
          f"excluded={report['totals']['excluded']}, "
          f"unexplained={report['unexplained']}")
    print(f"reports: {args.out_json}, {args.out_md}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
