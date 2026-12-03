#!/usr/bin/env python3
"""The families the MIG-16 import covers, and how a source row becomes a row.

`import_two_tenants.py` used to carry two tables (accounts, courses) and the
logic that mapped them. This module holds that logic for every family the
schema demands, so the mapping for one family can be read, tested and changed
without touching the others.

The families are imported in the order the foreign keys demand:

    accounts -> users -> pseudonyms -> terms -> courses -> sections ->
    roles -> enrollments -> assignments -> submissions -> attachments

Three rules hold for every family.

  * An id is preserved when the source id is already global (a user in this
    fixture), and mapped when it is tenant-scoped: the target id is the
    tenant's base plus the source id, the same rule the JSON reconciler uses
    (`tools/reconcile/reconcile.py`, `map_id`). The base carries the tenant,
    so two tenants can hold the same source id without colliding.
  * A row that cannot be mapped is QUARANTINED with a reason. It is never
    dropped silently and never written half-mapped: a row whose parent was
    quarantined, whose parent is not in the source, whose tenant the source
    does not hold, or whose object is not in the inventory is quarantined
    with the reason spelled out.
  * A grade fact is a fact. An explicit null grade, an explicit zero, an
    excused submission and a missing grade are four different states and stay
    four; the canonicalisation here reuses the reconciler's
    (`canon_grade`, `canon_number`, `canon_flag`) so the two halves of MIG-16
    cannot drift apart.

What this module does not prove: nothing here touches a database. It maps
rows and says which rows are quarantined; the writer
(`writers.py`) is what puts them in PostgreSQL, and the runner is what
proves the database kept them.

The source rows are synthetic. There is no historical Rails snapshot here, so
this is the import path on synthetic rows and not a historical conversion.
"""

from __future__ import annotations

import json
import pathlib
import re
import sys
from datetime import datetime, timezone
from typing import Any

TOOL_DIR = pathlib.Path(__file__).resolve().parent
RECONCILE_DIR = TOOL_DIR.parent / "reconcile"

# The reconciler owns the id mapping and the canonical form of a grade fact.
# It is imported, not copied: a second implementation of either would be a
# second notion, and the two halves of MIG-16 have to agree.
if str(RECONCILE_DIR) not in sys.path:
    sys.path.insert(0, str(RECONCILE_DIR))

import reconcile  # noqa: E402

# The families, in the order the foreign keys demand.
FAMILY_ORDER = (
    "accounts",
    "users",
    "pseudonyms",
    "terms",
    "courses",
    "sections",
    "roles",
    "enrollments",
    "assignments",
    "submissions",
    "attachments",
)

# The source table each family reads, and the target table each family
# writes. They differ for one family only: the source calls a course section
# a "section", the schema calls the table `course_sections`.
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

TARGET_TABLE = {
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

# The tables each family writes, in write order. The attachment family writes
# the association rows too: the attachment and the submission it belongs to
# are two rows, and the join between them is what makes the download policy
# answerable.
FAMILY_TABLES = {
    "accounts": ("accounts",),
    "users": ("users",),
    "pseudonyms": ("pseudonyms",),
    "terms": ("terms",),
    "courses": ("courses",),
    "sections": ("course_sections",),
    "roles": ("roles",),
    "enrollments": ("enrollments",),
    "assignments": ("assignments",),
    "submissions": ("submissions",),
    "attachments": ("attachments", "attachment_associations"),
}

# The columns that carry a fact, per target table. A fact is a value the
# import must reproduce exactly: an id, a name, a state, a grade. The
# bookkeeping columns (`created_at`, `updated_at`) are not facts -- the
# database fills them -- and neither is a column the source does not carry.
TABLE_FACTS = {
    "accounts": ("name", "parent_account_id", "workflow_state"),
    "users": ("name", "email", "role"),
    "pseudonyms": ("user_id", "account_id", "unique_id", "workflow_state"),
    "terms": ("account_id", "name", "start_at", "end_at", "workflow_state"),
    "courses": ("name", "course_code", "account_id", "workflow_state"),
    "course_sections": ("course_id", "name", "start_at", "end_at",
                        "workflow_state"),
    "roles": ("account_id", "name", "label", "base_role_type", "workflow_state"),
    "enrollments": ("user_id", "course_id", "role", "type", "workflow_state",
                    "root_account_id", "role_id", "course_section_id"),
    "assignments": ("course_id", "title", "points_possible"),
    "submissions": ("assignment_id", "user_id", "grade", "score", "excused",
                    "submitted_at", "posted_at", "workflow_state"),
    "attachments": ("context_id", "context_type", "size", "filename", "uuid",
                    "workflow_state", "user_id"),
    "attachment_associations": ("attachment_id", "context_id", "context_type",
                                "user_id"),
}

# The columns whose value is an instant rather than a string. The source
# writes an ISO-8601 instant with a `Z`; the database returns a datetime,
# and one of the two columns is `timestamp` (no zone) while the other is
# `timestamptz`. Comparing the raw text to a datetime would always fail, so
# both sides are reduced to the same naive UTC instant first.
INSTANT_FIELDS = ("submitted_at", "posted_at", "start_at", "end_at")

# The fields whose canonical form the reconciler owns.
GRADE_FIELDS = ("grade", "score", "excused")

# The families whose rows carry a tenant. A user in this fixture does not:
# Canvas' users are global and the account a user belongs to is carried by
# the pseudonym, so a user id is preserved rather than mapped.
GLOBAL_FAMILIES = ("users",)

# The relation each family holds to its parents:
#   (source column, parent family, target column)
# A null source column is not a relation -- a null parent id is a fact of
# its own (a course with no account, a section-less enrollment) and is
# carried through as null.
RELATIONS = {
    "accounts": (("parent_account_id", "accounts", "parent_account_id"),),
    "pseudonyms": (("user_id", "users", "user_id"),
                   ("account_id", "accounts", "account_id")),
    "terms": (("account_id", "accounts", "account_id"),),
    "courses": (("account_id", "accounts", "account_id"),),
    "sections": (("course_id", "courses", "course_id"),),
    "roles": (("account_id", "accounts", "account_id"),),
    "enrollments": (("user_id", "users", "user_id"),
                    ("course_id", "courses", "course_id"),
                    ("root_account_id", "accounts", "root_account_id"),
                    ("course_section_id", "sections", "course_section_id")),
    "assignments": (("course_id", "courses", "course_id"),),
    "submissions": (("assignment_id", "assignments", "assignment_id"),
                    ("user_id", "users", "user_id")),
    "attachments": (("context_id", "submissions", "context_id"),
                    ("uploader_id", "users", "user_id")),
}

# The mapping note for each family: what the source id became, which
# timestamps were carried, which states were carried, and which nulls are
# null on purpose. It is printed by the runner and asserted by the tests, so
# a change to the mapping cannot pass unnoticed.
MAPPING_NOTES = {
    "accounts": (
        "id: mapped (tenant base + source id). parent_account_id: mapped the "
        "same way, null stays null (a root account). workflow_state: carried "
        "verbatim, and 'active' is the fallback when the source omits it. "
        "created_at/updated_at are not facts: the database fills them."
    ),
    "users": (
        "id: PRESERVED. A user is global in this source, so there is no "
        "tenant to tag the id with -- the account a user belongs to is "
        "carried by the pseudonym. name: carried verbatim. email: derived, "
        f"because the column is NOT NULL: 'user-<source id>@mig16.invalid', "
        "an address in the reserved .invalid domain that can never resolve. "
        "password_hash: a fixed placeholder, NOT a hash of anything and NOT "
        "a credential -- no real credential is imported and none is "
        "produced. role: derived from the source enrollments ('teacher' if "
        "the user holds a teacher enrollment, else 'student'); the truth "
        "about a user's role in a course lives in the enrollments, so this "
        "single column is a summary. sortable_name: the schema's own 'Last, "
        "First' rule."
    ),
    "pseudonyms": (
        "id: mapped (tenant base + source id). user_id: preserved (a user is "
        "global). account_id: mapped -- the pseudonym is the row that says "
        "which tenant a user belongs to. unique_id: carried verbatim: it is "
        "the login identity, so it is preserved and never remapped. "
        "workflow_state: carried verbatim. The token and password columns "
        "are NOT NULL in the schema, so they are filled with deterministic "
        "placeholders that are not credentials."
    ),
    "terms": (
        "id: mapped (tenant base + source id). account_id: mapped. name: "
        "carried verbatim. start_at/end_at: carried as instants; a null "
        "start or end stays null (an open-ended term). workflow_state: "
        "carried verbatim."
    ),
    "courses": (
        "id: mapped (tenant base + source id). account_id: mapped -- the "
        "course's account is what makes the course a tenant's. "
        "course_code: carried verbatim. workflow_state: carried verbatim, "
        "'available' is the fallback when the source omits it."
    ),
    "sections": (
        "id: mapped (tenant base + source id). course_id: mapped. name: "
        "carried verbatim. start_at/end_at: carried as instants, null stays "
        "null. workflow_state: carried verbatim."
    ),
    "roles": (
        "id: mapped (tenant base + source id). account_id: mapped, and null "
        "stays null -- a built-in role belongs to no account. name/label/"
        "base_role_type: carried verbatim. The seven built-in roles the schema "
        "seeds (migration 0099 and migration 0267) are never overwritten by an "
        "imported row."
    ),
    "enrollments": (
        "id: mapped (tenant base + source id). user_id: preserved. "
        "course_id: mapped. role ('student'/'teacher') and type "
        "('StudentEnrollment'/...): both carried verbatim -- Canvas keeps "
        "them apart and so does the schema. workflow_state: carried "
        "verbatim. root_account_id: mapped; Canvas' own copy of the tenant. "
        "course_section_id: mapped, and null stays null (an enrollment in "
        "the course's default section). role_id: resolved from the roles "
        "table, not from the source -- the source names the base type, the "
        "schema points at a role row."
    ),
    "assignments": (
        "id: mapped (tenant base + source id). course_id: mapped. title: "
        "carried verbatim. points_possible: carried as a number, and 0 stays "
        "0 -- it is not the same as a missing points value."
    ),
    "submissions": (
        "id: mapped (tenant base + source id). assignment_id and user_id: "
        "mapped and preserved respectively. grade: carried verbatim as text, "
        "and null stays null -- an explicit null grade is not a zero. score: "
        "carried as a number; null stays null. excused: carried as a "
        "nullable boolean -- null, true and false are three states. "
        "submitted_at/posted_at: carried as instants; a null posted_at means "
        "the submission is not posted yet. workflow_state: carried "
        "verbatim. A submission row that does not exist is a missing grade, "
        "and the import does not invent one."
    ),
    "attachments": (
        "id: mapped (tenant base + source id). context_id: mapped -- the "
        "submission the file belongs to. context_type: carried verbatim "
        "('Submission'). uuid: the source object key, PRESERVED: it is the "
        "external identity of the object, and it is what ties the database "
        "row to the bytes. size: the size of the bytes that were actually "
        "written, measured, not copied from the source. filename and "
        "content_type: carried verbatim. workflow_state: carried verbatim. "
        "The bytes themselves are imported by `object_bytes.py` and "
        "compared with the reconciler's own SHA-256 over the bytes."
    ),
}

# The placeholder the schema's NOT NULL credential columns are filled with.
# It is deliberately not a hash and deliberately not a credential.
PLACEHOLDER_PREFIX = "not-a-real-mig16-placeholder"

# The built-in roles the schema seeds. An imported row never owns them: a
# mapped id that lands on one of them is refused rather than allowed to
# overwrite the schema's own seed.
#
# The five course roles come from migration 0099 and keep the ids Canvas'
# own `Role::builtin_role_id` uses (1..5). The two account roles continue
# that range (migration 0267): `AccountAdmin` is 6 and `AccountMembership`
# is 7. All seven are seeded rows, so all seven are protected.
BUILTIN_ROLES = {
    1: "StudentEnrollment",
    2: "TeacherEnrollment",
    3: "TaEnrollment",
    4: "DesignerEnrollment",
    5: "ObserverEnrollment",
    6: "AccountAdmin",
    7: "AccountMembership",
}

# The address domain the derived user emails use. `.invalid` is reserved by
# RFC 2606 and can never resolve.
DISPOSABLE_EMAIL_DOMAIN = "mig16.invalid"

# The tenant roots, by tenant key.
def tenant_roots(source: dict[str, Any]) -> dict[str, int]:
    """The root account id of each tenant, from the source's tenant list."""
    return {tenant["key"]: tenant["root_account_id"]
            for tenant in source.get("tenants", [])}


# ---------------------------------------------------------------------------
# the id mapping
# ---------------------------------------------------------------------------

def map_id(bases: dict[str, int], tenant: str, source_id: Any) -> int:
    """The target id of a tenant-scoped source row: the tenant's base + id.

    This is the reconciler's rule (`reconcile.map_id`), spelled the way the
    importer needs it: the reconciler reads the base out of a target
    dataset, the importer reads it out of its own base table. The rule is
    the same one -- the base carries the tenant, so two tenants may hold the
    same source id.
    """
    base = bases.get(tenant)
    if base is None:
        raise KeyError(f"no id base for tenant {tenant!r}")
    return base + source_id


def sortable_name(name: str) -> str:
    """The schema's own 'Last, First' form of a display name.

    Migration 0008 backfills `sortable_name` from `name` this way: the last
    word is the last name and the rest is the first name(s).
    """
    parts = name.split()
    if len(parts) < 2:
        return name
    return f"{parts[-1]}, {' '.join(parts[:-1])}"


# ---------------------------------------------------------------------------
# merging the sources
# ---------------------------------------------------------------------------

def merge_sources(shared: dict[str, Any],
                  extension: dict[str, Any]) -> dict[str, Any]:
    """The shared source and the family extension, as one dataset.

    The shared source is `tools/reconcile/fixtures/source_two_tenants.json`
    -- the rows the JSON reconciler checks. The extension carries the
    families the reconciler does not model, and may add rows to a table the
    reconciler does model, but it may not contradict one: a row whose id
    already exists in the shared source is refused rather than silently
    replacing it.

    The tenants of both sides must be identical. A different tenant list in
    the extension would mean the two halves of MIG-16 disagree about what a
    tenant is, and that has to be a loud failure.
    """
    if tenant_roots(shared) != tenant_roots(extension):
        raise ValueError("the family extension names different tenants than "
                         "the shared source")
    merged: dict[str, Any] = {
        "schema": shared.get("schema"),
        "name": f"{shared.get('name', 'source')}+families",
        "tenants": shared["tenants"],
        "tables": {},
        "rejections": list(shared.get("rejections", []))
        + list(extension.get("rejections", [])),
    }
    for table, block in shared.get("tables", {}).items():
        merged["tables"][table] = {"rows": [dict(row)
                                            for row in block.get("rows", [])]}
    for table, block in extension.get("tables", {}).items():
        target = merged["tables"].setdefault(table, {"rows": []})
        existing = {row.get("id") for row in target["rows"]}
        for row in block.get("rows", []):
            if row.get("id") in existing:
                raise ValueError(
                    f"the family extension redefines {table} id "
                    f"{row.get('id')!r}, which the shared source already holds")
            existing.add(row.get("id"))
            target["rows"].append(dict(row))
    return merged


def load_source(path: pathlib.Path) -> dict[str, Any]:
    """One source dataset, with the tables the importer needs present.

    A missing table is an empty table, not an error: the shared source does
    not carry every family, and the extension does not either.
    """
    data = json.loads(pathlib.Path(path).read_text())
    for key in ("tenants", "tables"):
        if key not in data:
            raise ValueError(f"{path}: missing {key!r}")
    for table in SOURCE_TABLE.values():
        data["tables"].setdefault(table, {"rows": []})
    return data


# ---------------------------------------------------------------------------
# the canonical form of a fact
# ---------------------------------------------------------------------------

def canon_instant(value: Any) -> str | None:
    """An instant, as one naive UTC text.

    The source writes an ISO-8601 instant with a `Z`; the database returns a
    `datetime`, and the column is either `timestamp` (no zone) or
    `timestamptz`. Both are reduced to the same naive UTC instant so the two
    sides can be compared as the instant they are, not as the text they
    happen to be written in. A null instant stays null.
    """
    if value is None:
        return None
    if isinstance(value, datetime):
        moment = value
    else:
        text = str(value).strip()
        if text == "":
            return None
        if text.endswith("Z"):
            text = text[:-1] + "+00:00"
        try:
            moment = datetime.fromisoformat(text)
        except ValueError:
            return f"raw:{value}"
    if moment.tzinfo is not None:
        moment = moment.astimezone(timezone.utc).replace(tzinfo=None)
    return moment.isoformat()


def canon_grade(value: Any) -> Any:
    """The canonical form of an entered grade.

    The reconciler owns this: None (no grade) stays distinct from 0 (an
    explicit zero), and an empty string is no grade.
    """
    return reconcile.canon_grade(value)


def canon_number(value: Any) -> Any:
    """The canonical form of a number: 88.50 and 88.5 are the same fact."""
    return reconcile.canon_number(value)


def canon_flag(value: Any) -> Any:
    """The canonical form of a nullable boolean."""
    return reconcile.canon_flag(value)


def canonical_facts(table: str, values: dict[str, Any]) -> tuple:
    """The canonical form of one row's facts.

    The grade facts use the reconciler's canonicalisation, so a null grade
    and an explicit zero cannot collapse into each other and a null excused
    cannot collapse into false. The instants use `canon_instant`. Everything
    else is compared as it is.
    """
    facts = []
    for field in TABLE_FACTS[table]:
        value = values.get(field)
        if field == "grade":
            value = reconcile.canon_grade(value)
        elif field == "score":
            value = reconcile.canon_number(value)
        elif field == "excused":
            value = reconcile.canon_flag(value)
        elif field in INSTANT_FIELDS:
            value = canon_instant(value)
        facts.append(value)
    return tuple(facts)


def expected_facts(table: str, row: dict[str, Any]) -> tuple:
    """The canonical facts of a mapped row, as the database must hold them."""
    return canonical_facts(table, row)


# ---------------------------------------------------------------------------
# building the rows
# ---------------------------------------------------------------------------

class _Quarantine:
    """The rows that may not be imported, and why.

    A quarantined row is recorded, never dropped: the runner prints every
    one of them with its reason, and the count of quarantined rows is part
    of the report.
    """

    def __init__(self) -> None:
        """An empty quarantine: no row refused yet."""
        self.entries: list[dict[str, Any]] = []
        self._reasons: dict[tuple[str, str], str] = {}

    def add(self, family: str, source_id: Any, reason: str) -> None:
        """Quarantine a row, keeping the first reason it was given."""
        key = (family, str(source_id))
        if key in self._reasons:
            return
        self._reasons[key] = reason
        self.entries.append({
            "family": family,
            "table": SOURCE_TABLE[family],
            "source_id": source_id,
            "reason": reason,
        })

    def reason_for(self, family: str, source_id: Any) -> str | None:
        """The reason a row was quarantined, or None when it was not."""
        return self._reasons.get((family, str(source_id)))

    def is_quarantined(self, family: str, source_id: Any) -> bool:
        """Was this row quarantined?"""
        return (family, str(source_id)) in self._reasons


def _source_rows(source: dict[str, Any], family: str) -> list[dict[str, Any]]:
    """The source rows of one family."""
    table = SOURCE_TABLE[family]
    return list(source.get("tables", {}).get(table, {}).get("rows", []))


def _index(source: dict[str, Any], family: str) -> dict[Any, dict[str, Any]]:
    """The source rows of one family, by source id."""
    return {row["id"]: row for row in _source_rows(source, family)}


def _account_depth(row: dict[str, Any],
                   by_id: dict[Any, dict[str, Any]]) -> int:
    """How deep an account sits in the source hierarchy (root first).

    The accounts are imported root first, so that a parent is always mapped
    before the child that points at it. A child whose parent was quarantined
    can then be quarantined with the parent's reason, instead of pointing at
    an account that was never written.
    """
    depth = 0
    current = row.get("parent_account_id")
    seen: set[Any] = set()
    while current is not None and current in by_id and current not in seen:
        seen.add(current)
        depth += 1
        current = by_id[current].get("parent_account_id")
    return depth


def _ordered_rows(source: dict[str, Any], family: str) -> list[dict[str, Any]]:
    """The source rows of one family, in the order they must be imported."""
    rows = _source_rows(source, family)
    if family == "accounts":
        by_id = {row["id"]: row for row in rows}
        return sorted(rows, key=lambda row: (_account_depth(row, by_id),
                                             row["id"]))
    return sorted(rows, key=lambda row: row["id"])


def _tenant_of(source: dict[str, Any], row: dict[str, Any]) -> str | None:
    """The tenant a row belongs to, or None when the row carries none."""
    tenant = row.get("tenant")
    if tenant is None:
        return None
    roots = tenant_roots(source)
    if tenant not in roots:
        return None
    return tenant


def _target_id(bases: dict[str, int], family: str,
               row: dict[str, Any]) -> int:
    """The target id of a source row.

    A global row (a user) keeps its id: there is no tenant to tag it with.
    A tenant-scoped row is mapped with its tenant's base.
    """
    if family in GLOBAL_FAMILIES:
        return row["id"]
    return map_id(bases, row["tenant"], row["id"])


def _resolve_relations(family: str, row: dict[str, Any],
                       source: dict[str, Any], bases: dict[str, int],
                       quarantine: _Quarantine) -> dict[str, Any] | None:
    """The mapped parent ids of a row, or None when one cannot be mapped.

    A parent that the source does not hold, and a parent that was
    quarantined, both quarantine the row that points at it: the reason says
    which parent and why.
    """
    resolved: dict[str, Any] = {}
    for column, parent_family, target_column in RELATIONS.get(family, ()):
        value = row.get(column)
        if value is None:
            resolved[target_column] = None
            resolved[f"source_{target_column}"] = None
            continue
        parent = _index(source, parent_family).get(value)
        if parent is None:
            quarantine.add(
                family, row["id"],
                f"{column}={value} points at a {SOURCE_TABLE[parent_family]} "
                f"the source does not hold")
            return None
        if quarantine.is_quarantined(parent_family, value):
            reason = quarantine.reason_for(parent_family, value)
            quarantine.add(
                family, row["id"],
                f"{column}={value} points at a quarantined "
                f"{SOURCE_TABLE[parent_family]} ({reason})")
            return None
        resolved[target_column] = _target_id(bases, parent_family, parent)
        resolved[f"source_{target_column}"] = value
    return resolved


def _teacher_users(source: dict[str, Any]) -> set[Any]:
    """The users that hold a teacher enrollment in the source."""
    teachers = set()
    for row in _source_rows(source, "enrollments"):
        if row.get("type") == "TeacherEnrollment" or row.get("role") == "teacher":
            teachers.add(row.get("user_id"))
    return teachers


def build_family_rows(source: dict[str, Any],
                      bases: dict[str, int]) -> dict[str, Any]:
    """Every family, mapped, with the rows that may not be imported.

    The result is `{"families": {family: [row, ...]}, "quarantine": [...],
    "notes": {family: note}}`. Each mapped row carries `source_id` and
    `target_id` plus the fact columns the database will hold, already in
    their target form.

    The families are built in `FAMILY_ORDER`, so a parent is always mapped
    before the child that points at it: that is what lets a quarantined
    parent be reported as the reason its child was quarantined.
    """
    families: dict[str, list[dict[str, Any]]] = {family: []
                                                  for family in FAMILY_ORDER}
    quarantine = _Quarantine()

    # The explicit rejections come first: a row the source itself refuses to
    # import is quarantined with the source's own reason.
    for rejection in source.get("rejections", []):
        table = rejection.get("table")
        for family, source_table in SOURCE_TABLE.items():
            if source_table == table:
                quarantine.add(family, rejection.get("source_id"),
                               rejection.get("reason", "no reason given"))
                break

    teachers = _teacher_users(source)
    roots = tenant_roots(source)

    for family in FAMILY_ORDER:
        for row in _ordered_rows(source, family):
            source_id = row["id"]
            if quarantine.is_quarantined(family, source_id):
                continue

            # The tenant decides the id base, so a row that names a tenant
            # the source does not hold cannot be mapped at all.
            tenant = _tenant_of(source, row)
            if family not in GLOBAL_FAMILIES and tenant is None:
                quarantine.add(
                    family, source_id,
                    f"the row names tenant {row.get('tenant')!r}, which the "
                    f"source does not hold")
                continue

            # A row that is missing a field it must carry is refused, not
            # written half-mapped.
            missing = [field for field in REQUIRED_FIELDS[family]
                       if row.get(field) is None]
            if missing:
                quarantine.add(
                    family, source_id,
                    "the row holds no " + ", ".join(missing))
                continue

            relations = _resolve_relations(family, row, source, bases,
                                           quarantine)
            if relations is None:
                continue

            mapped = {"source_id": source_id,
                      "target_id": _target_id(bases, family, row)}
            if tenant is not None:
                mapped["tenant"] = tenant
            mapped.update(relations)

            if family == "roles":
                builtin = BUILTIN_ROLES.get(mapped["target_id"])
                if builtin is not None and builtin != row.get("base_role_type"):
                    quarantine.add(
                        family, source_id,
                        f"the mapped id {mapped['target_id']} is the schema's "
                        f"built-in {builtin} role, and the source role is "
                        f"{row.get('base_role_type')!r}")
                    continue
                mapped["builtin"] = builtin is not None

            if family == "accounts":
                mapped["name"] = row["name"]
                mapped["workflow_state"] = row.get("workflow_state") or "active"
            elif family == "users":
                mapped["name"] = row["name"]
                mapped["email"] = (f"user-{source_id}@{DISPOSABLE_EMAIL_DOMAIN}")
                mapped["password_hash"] = f"{PLACEHOLDER_PREFIX}-password"
                mapped["role"] = "teacher" if source_id in teachers else "student"
                mapped["sortable_name"] = sortable_name(row["name"])
            elif family == "pseudonyms":
                mapped["unique_id"] = row["unique_id"]
                mapped["workflow_state"] = row.get("workflow_state") or "active"
                mapped.update(_placeholder_tokens(row))
            elif family == "terms":
                mapped["name"] = row["name"]
                mapped["start_at"] = row.get("start_at")
                mapped["end_at"] = row.get("end_at")
                mapped["workflow_state"] = row.get("workflow_state") or "active"
            elif family == "courses":
                mapped["name"] = row["name"]
                mapped["course_code"] = row["course_code"]
                mapped["workflow_state"] = row.get("workflow_state") or "available"
            elif family == "sections":
                mapped["name"] = row["name"]
                mapped["start_at"] = row.get("start_at")
                mapped["end_at"] = row.get("end_at")
                mapped["workflow_state"] = row.get("workflow_state") or "active"
            elif family == "roles":
                mapped["name"] = row["name"]
                mapped["label"] = row["label"]
                mapped["base_role_type"] = row["base_role_type"]
                mapped["workflow_state"] = row.get("workflow_state") or "active"
            elif family == "enrollments":
                mapped["role"] = row.get("role") or "student"
                mapped["type"] = row.get("type")
                mapped["workflow_state"] = row.get("workflow_state") or "active"
                # Canvas keeps the enrollment's TYPE and the enrollment's
                # ROLE apart: a `StudentViewEnrollment` is held by the
                # `StudentEnrollment` role
                # (`Enrollment.get_built_in_role_for_type`). The role row is
                # resolved from the base type, so a source that names the
                # base type beside the type is honoured; a source that does
                # not falls back to the type, as before.
                mapped["base_role_type"] = (row.get("base_role_type")
                                            or row.get("type"))
            elif family == "assignments":
                mapped["title"] = row["title"]
                mapped["points_possible"] = row.get("points_possible", 0)
            elif family == "submissions":
                mapped["grade"] = row.get("grade")
                mapped["score"] = row.get("score")
                mapped["excused"] = row.get("excused")
                mapped["submitted_at"] = row.get("submitted_at")
                mapped["posted_at"] = row.get("posted_at")
                mapped["workflow_state"] = row.get("workflow_state") or "submitted"
            elif family == "attachments":
                mapped["context_type"] = row.get("context_type") or "Submission"
                mapped["source_context_id"] = row.get("context_id")
                mapped["filename"] = row["filename"]
                mapped["content_type"] = row.get("content_type") or "text/plain"
                mapped["uuid"] = row["object_key"]
                mapped["display_name"] = row.get("display_name") or row["filename"]
                mapped["workflow_state"] = row.get("workflow_state") or "processed"
                mapped["root_account_id"] = map_id(bases, tenant,
                                                   roots[tenant])
                mapped["association_source_id"] = row.get("association_id")
                mapped["association_target_id"] = (
                    map_id(bases, tenant, row["association_id"])
                    if row.get("association_id") is not None else None)
                mapped["size"] = None

            families[family].append(mapped)

    for family, aliases in LEGACY_ALIASES.items():
        for row in families[family]:
            for alias, column in aliases.items():
                row[alias] = row.get(column)

    return {
        "families": families,
        "quarantine": quarantine.entries,
        "notes": dict(MAPPING_NOTES),
    }


# The fields a row must carry to be importable. A row that is missing one
# is quarantined with the field named -- it is not written half-mapped.
# A grade is not one of them: a submission may carry no grade at all.
REQUIRED_FIELDS = {
    "accounts": ("name",),
    "users": ("name",),
    "pseudonyms": ("unique_id", "user_id", "account_id"),
    "terms": ("name", "account_id"),
    "courses": ("name", "course_code", "account_id"),
    "sections": ("name", "course_id"),
    "roles": ("name", "label", "base_role_type"),
    "enrollments": ("user_id", "course_id", "type"),
    "assignments": ("title", "course_id"),
    "submissions": ("assignment_id", "user_id"),
    "attachments": ("filename", "context_id", "object_key"),
}

# The key names the accounts-and-courses rows carried before the families
# were split out of the runner. They are kept, with the same values as the
# column names, so the edge check and the guard tests keep reading the rows
# they always read.
LEGACY_ALIASES = {
    "accounts": {"parent_target_id": "parent_account_id",
                 "parent_source_id": "source_parent_account_id"},
    "courses": {"account_target_id": "account_id",
                "account_source_id": "source_account_id"},
}


def _placeholder_tokens(row: dict[str, Any]) -> dict[str, Any]:
    """The placeholder values for a pseudonym's credential columns.

    The schema declares them NOT NULL. Filling them with a credential would
    be wrong -- a credential must never be committed and an import must
    never invent one -- so they hold a deterministic placeholder that says
    what it is.
    """
    seed = f"{row.get('tenant')}-{row['id']}"
    return {
        "crypted_password": f"{PLACEHOLDER_PREFIX}-crypted-password-{seed}",
        "password_salt": f"{PLACEHOLDER_PREFIX}-salt-{seed}",
        "persistence_token": f"{PLACEHOLDER_PREFIX}-persistence-{seed}",
        "single_access_token": f"{PLACEHOLDER_PREFIX}-single-{seed}",
        "perishable_token": f"{PLACEHOLDER_PREFIX}-perishable-{seed}",
        "unique_ids": json.dumps([row["unique_id"]]),
        "unique_id_normalized": row["unique_id"],
    }


def missing_grade_pairs(source: dict[str, Any],
                        quarantined: set[tuple[str, str]] | None = None) -> list[tuple[Any, Any]]:
    """The (assignment, user) pairs that hold no submission in the source.

    A missing grade is a state of its own: the user is enrolled in the
    course the assignment belongs to, and there is no submission row for
    them. The import must not invent one, and it must not turn the absence
    into an explicit zero.

    `quarantined` names the rows that were refused, so a row the import
    does not write is not mistaken for a grade that is missing.
    """
    quarantined = quarantined or set()
    assignments = {row["id"]: row for row in _source_rows(source, "assignments")
                   if ("assignments", str(row["id"])) not in quarantined}
    courses = _index(source, "courses")
    enrolled: dict[Any, set[Any]] = {}
    for row in _source_rows(source, "enrollments"):
        if ("enrollments", str(row["id"])) in quarantined:
            continue
        enrolled.setdefault(row.get("course_id"), set()).add(row.get("user_id"))
    submitted = {(row.get("assignment_id"), row.get("user_id"))
                 for row in _source_rows(source, "submissions")
                 if ("submissions", str(row["id"])) not in quarantined}
    missing = []
    for assignment_id, assignment in sorted(assignments.items()):
        course_id = assignment.get("course_id")
        course = courses.get(course_id)
        if course is None:
            continue
        for user_id in sorted(enrolled.get(course_id, ())):
            if (assignment_id, user_id) not in submitted:
                missing.append((assignment_id, user_id))
    return missing


def grade_states(source: dict[str, Any],
                 quarantined: set[tuple[str, str]] | None = None) -> dict[str, Any]:
    """The four grade states, as the source holds them.

    An explicit null grade, an explicit zero grade, an excused submission
    and a missing grade are four different states. This returns them
    separately so the runner can assert that the database kept them
    apart -- a run that turned them into one another would still have the
    same number of rows.

    `quarantined` names the rows that were refused: a row that was never
    imported is not a grade state of the imported data.
    """
    quarantined = quarantined or set()
    states: dict[str, Any] = {
        "null_grade": [],
        "zero_grade": [],
        "excused": [],
        "missing": [],
    }
    for row in _source_rows(source, "submissions"):
        if ("submissions", str(row["id"])) in quarantined:
            continue
        grade = reconcile.canon_grade(row.get("grade"))
        excused = reconcile.canon_flag(row.get("excused"))
        if excused is True:
            states["excused"].append(row["id"])
        elif grade is None:
            states["null_grade"].append(row["id"])
        elif grade == "0":
            states["zero_grade"].append(row["id"])
    states["missing"] = [list(pair) for pair in
                          missing_grade_pairs(source, quarantined)]
    return states


def sanitise_identifier(value: str) -> str:
    """A value that is safe to put in a file name.

    The object keys come from the source and are used as file names in the
    imported side, so a key that tries to leave the directory is refused
    rather than written.
    """
    if not re.fullmatch(r"[A-Za-z0-9._-]+", value or ""):
        raise ValueError(f"object key {value!r} is not a plain file name")
    if value in (".", ".."):
        raise ValueError(f"object key {value!r} is not a plain file name")
    return value
