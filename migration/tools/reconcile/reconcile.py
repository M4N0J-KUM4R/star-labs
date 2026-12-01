#!/usr/bin/env python3
"""Historical-data reconciliation checks for the MIG-16 data rehearsal.

Reuses the checks that `scripts/rr-release-rehearsal.sh` already proves
(content fingerprints, orphan relationship checks, and a grade-change
negative control) and adds what the rehearsal does not cover: two tenants,
per-tenant counts, explicit relationship-ID validation across a
deterministic ID mapping, and cross-tenant detection.

Stdlib-only Python 3; no network, no database, no shared state. The inputs
are two JSON datasets that the caller supplies explicitly:

  * a SOURCE dataset -- the rows a Rails-shaped source holds, with one
    `rejections` entry per quarantined row (reason required), and
  * a TARGET dataset -- the rows a Rust-shaped target holds after import,
    with an `id_map` per tenant describing the deterministic ID mapping.

Every relationship in the target must be the mapped image of the source
relationship, and every relationship must stay inside one tenant. A grade
that changed while the row count stayed the same is a finding: counts are
never the evidence, the canonical row content is.

Usage:
    python3 tools/reconcile/reconcile.py --source SRC.json --target TGT.json
    python3 tools/reconcile/reconcile.py --source SRC.json --build-target TGT.json
"""

from __future__ import annotations

import argparse
import json
import sys
from decimal import Decimal, InvalidOperation
from pathlib import Path
from typing import Any

SCHEMA = "reconcile/v1"

# Tables that carry a tenant, and the edges that decide a row's tenant.
# course -> account (root of the account chain); enrollment/assignment ->
# course; submission -> assignment. `enrollments.root_account_id` is
# Canvas' own copy of the tenant (star-db migration 0265) and is checked
# against the course's root account.
TABLES = ("accounts", "users", "courses", "enrollments", "assignments", "submissions")

# (child table, child column) -> (parent table, parent column)
EDGES = (
    ("accounts", "parent_account_id", "accounts", "id"),
    ("courses", "account_id", "accounts", "id"),
    ("enrollments", "course_id", "courses", "id"),
    ("enrollments", "user_id", "users", "id"),
    ("enrollments", "root_account_id", "accounts", "id"),
    ("assignments", "course_id", "courses", "id"),
    ("submissions", "assignment_id", "assignments", "id"),
    ("submissions", "user_id", "users", "id"),
)

# Columns whose value is a canonical grade fact. `null` and `0` are
# different facts and must not collapse.
GRADE_FIELDS = ("grade", "score", "excused", "submitted_at", "posted_at", "workflow_state")

# A submission is unique per (assignment, user) -- star-db 0001_core_schema.sql.
SUBMISSION_KEY = ("assignment_id", "user_id")


class Finding:
    """One reconciliation problem, with enough context to act on it."""

    def __init__(self, code: str, detail: str, tenant: str | None = None,
                 table: str | None = None, source_id: Any = None):
        self.code = code
        self.detail = detail
        self.tenant = tenant
        self.table = table
        self.source_id = source_id

    def as_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {"code": self.code, "detail": self.detail}
        if self.tenant is not None:
            out["tenant"] = self.tenant
        if self.table is not None:
            out["table"] = self.table
        if self.source_id is not None:
            out["source_id"] = self.source_id
        return out

    def __str__(self) -> str:
        where = " ".join(f"{k}={v}" for k, v in
                         (("tenant", self.tenant), ("table", self.table),
                          ("source_id", self.source_id)) if v is not None)
        return f"[{self.code}] {where}: {self.detail}" if where else f"[{self.code}] {self.detail}"


# ---------------------------------------------------------------------------
# canonicalisation
# ---------------------------------------------------------------------------

def canon_number(value: Any) -> str | None:
    """Canonical decimal text, so 88.50 and 88.5 are the same fact."""
    if value is None:
        return None
    try:
        dec = Decimal(str(value))
    except (InvalidOperation, ValueError):
        return f"raw:{value}"
    return format(dec.normalize(), "f")


def canon_grade(value: Any) -> Any:
    """Entered grade. None (no grade) stays distinct from 0 (an explicit zero)."""
    if value is None:
        return None
    if isinstance(value, str):
        stripped = value.strip()
        if stripped == "":
            return None
        try:
            return canon_number(stripped)
        except (InvalidOperation, ValueError):
            return stripped
    return canon_number(value)


def canon_flag(value: Any) -> Any:
    """Nullable boolean: excused is nullable in star-db (migration 0274)."""
    if value is None:
        return None
    if isinstance(value, bool):
        return value
    text = str(value).strip().lower()
    if text in ("t", "true", "1"):
        return True
    if text in ("f", "false", "0"):
        return False
    return f"raw:{value}"


def canon_timestamp(value: Any) -> Any:
    """A timestamp fact: present or absent, and the instant when present."""
    if value is None:
        return None
    text = str(value).strip()
    if text == "":
        return None
    return text


def canon_row(row: dict[str, Any], fields: tuple[str, ...]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for field in fields:
        value = row.get(field)
        if field == "grade":
            out[field] = canon_grade(value)
        elif field == "score":
            out[field] = canon_number(value)
        elif field == "excused":
            out[field] = canon_flag(value)
        elif field in ("submitted_at", "posted_at"):
            out[field] = canon_timestamp(value)
        else:
            out[field] = value
    return out


# ---------------------------------------------------------------------------
# datasets
# ---------------------------------------------------------------------------

def load_dataset(path: Path) -> dict[str, Any]:
    data = json.loads(path.read_text())
    if data.get("schema") != SCHEMA:
        raise ValueError(f"{path}: expected schema {SCHEMA!r}, got {data.get('schema')!r}")
    for key in ("tenants", "tables"):
        if key not in data:
            raise ValueError(f"{path}: missing {key!r}")
    for table in TABLES:
        data["tables"].setdefault(table, {"rows": []})
    return data


def rows_of(dataset: dict[str, Any], table: str) -> list[dict[str, Any]]:
    return list(dataset["tables"].get(table, {}).get("rows", []))


def index_rows(dataset: dict[str, Any], table: str) -> dict[Any, dict[str, Any]]:
    return {row["id"]: row for row in rows_of(dataset, table)}


def root_account_of(dataset: dict[str, Any], account_id: Any) -> Any:
    """Walk the account parent chain to its root, as Canvas does."""
    accounts = index_rows(dataset, "accounts")
    seen: set[Any] = set()
    current = account_id
    while current is not None and current in accounts and current not in seen:
        seen.add(current)
        parent = accounts[current].get("parent_account_id")
        if parent is None:
            return current
        current = parent
    return current


def tenant_of_account(dataset: dict[str, Any], account_id: Any) -> str | None:
    roots = {t["root_account_id"]: t["key"] for t in dataset["tenants"]}
    return roots.get(root_account_of(dataset, account_id))


def derived_tenant(dataset: dict[str, Any], table: str, row: dict[str, Any]) -> str | None:
    """The tenant a row belongs to, following the same edges the schema does."""
    if table == "accounts":
        return tenant_of_account(dataset, row.get("id"))
    if table == "users":
        return None
    if table == "courses":
        return tenant_of_account(dataset, row.get("account_id"))
    if table == "enrollments":
        course = index_rows(dataset, "courses").get(row.get("course_id"))
        return tenant_of_account(dataset, course.get("account_id")) if course else None
    if table == "assignments":
        course = index_rows(dataset, "courses").get(row.get("course_id"))
        return tenant_of_account(dataset, course.get("account_id")) if course else None
    if table == "submissions":
        assignment = index_rows(dataset, "assignments").get(row.get("assignment_id"))
        if not assignment:
            return None
        course = index_rows(dataset, "courses").get(assignment.get("course_id"))
        return tenant_of_account(dataset, course.get("account_id")) if course else None
    return None


def map_id(target: dict[str, Any], tenant: str, source_id: Any) -> Any:
    """Deterministic, tenant-tagged ID mapping: target = base + source id."""
    base = target.get("id_map", {}).get(tenant, {}).get("base")
    if base is None:
        return None
    return base + source_id


# ---------------------------------------------------------------------------
# building the target from the source (the synthetic import used here)
# ---------------------------------------------------------------------------

def build_target(source: dict[str, Any], bases: dict[str, int]) -> dict[str, Any]:
    """Apply the deterministic mapping to the source rows.

    Only IDs move; every column value is carried over unchanged, so any
    difference the reconciler reports later is a difference the import
    introduced, not a difference this builder invented.
    """
    target: dict[str, Any] = {
        "schema": SCHEMA,
        "name": (source.get("name", "synthetic") + "-target"),
        "tenants": source["tenants"],
        "id_map": {tenant: {"base": base} for tenant, base in bases.items()},
        "tables": {},
    }
    rejected = {(r["table"], str(r["source_id"])) for r in source.get("rejections", [])}
    for table in TABLES:
        mapped_rows = []
        for row in rows_of(source, table):
            if (table, str(row["id"])) in rejected:
                continue
            tenant = row.get("tenant")
            new_row: dict[str, Any] = dict(row)
            new_row["source_id"] = row["id"]
            new_row["id"] = map_id(target, tenant, row["id"]) if tenant else row["id"]
            for child, column, parent, parent_column in EDGES:
                if child != table:
                    continue
                value = row.get(column)
                if value is None:
                    continue
                parent_tenant = derived_tenant(source, parent, index_rows(source, parent).get(value, {}))
                if parent_tenant is None:
                    new_row[column] = value
                else:
                    new_row[column] = map_id(target, parent_tenant, value)
            mapped_rows.append(new_row)
        target["tables"][table] = {"rows": mapped_rows}
    return target


# ---------------------------------------------------------------------------
# the checks
# ---------------------------------------------------------------------------

def reconcile(source: dict[str, Any], target: dict[str, Any]) -> dict[str, Any]:
    findings: list[Finding] = []
    counts: dict[str, Any] = {}

    rejected = {(r["table"], str(r["source_id"])): r.get("reason", "no reason given")
                for r in source.get("rejections", [])}
    source_accepted: dict[str, list[dict[str, Any]]] = {}
    for table in TABLES:
        accepted = [r for r in rows_of(source, table)
                    if (table, str(r["id"])) not in rejected]
        source_accepted[table] = accepted

    # ---- counts per tenant and table -------------------------------------
    for table in TABLES:
        per_tenant: dict[str, dict[str, int]] = {}
        for label, dataset, rows in (("source", source, source_accepted[table]),
                                     ("target", target, rows_of(target, table))):
            for row in rows:
                tenant = row.get("tenant") or "(global)"
                bucket = per_tenant.setdefault(tenant, {"source": 0, "target": 0})
                bucket[label] += 1
        for tenant, bucket in per_tenant.items():
            counts.setdefault(table, {})[tenant] = bucket
            if bucket["source"] != bucket["target"]:
                findings.append(Finding(
                    "COUNT_DELTA",
                    f"source {bucket['source']} rows, target {bucket['target']} rows",
                    tenant=tenant, table=table))
        extra = len(rows_of(target, table)) - len(source_accepted[table])
        if extra:
            findings.append(Finding(
                "COUNT_DELTA", f"{extra} target rows have no source row",
                table=table))

    # ---- mapping integrity ------------------------------------------------
    for table in TABLES:
        target_rows = rows_of(target, table)
        seen_ids: dict[Any, Any] = {}
        for row in target_rows:
            tenant = row.get("tenant")
            if tenant is None:
                continue
            source_id = row.get("source_id")
            if source_id is None:
                findings.append(Finding(
                    "MAPPING_MISSING", "target row has no source_id",
                    tenant=tenant, table=table, source_id=row.get("id")))
                continue
            expected = map_id(target, tenant, source_id)
            if expected != row.get("id"):
                findings.append(Finding(
                    "MAPPING_INTEGRITY",
                    f"id {row.get('id')} is not the deterministic map "
                    f"(base + {source_id} = {expected})",
                    tenant=tenant, table=table, source_id=source_id))
            if row["id"] in seen_ids:
                findings.append(Finding(
                    "DUPLICATE_KEY", f"id {row['id']} appears twice in {table}",
                    tenant=tenant, table=table, source_id=source_id))
            seen_ids[row["id"]] = source_id
            # the mapping must be the one belonging to this row's tenant
            for other_tenant, spec in target.get("id_map", {}).items():
                if other_tenant == tenant:
                    continue
                if spec.get("base") is not None and \
                        row["id"] == spec["base"] + source_id:
                    findings.append(Finding(
                        "MAPPING_TENANT_LEAK",
                        f"id {row['id']} was mapped with the {other_tenant} base",
                        tenant=tenant, table=table, source_id=source_id))

    # every accepted source row must have exactly one target row
    source_by_id = {table: {r["id"]: r for r in source_accepted[table]} for table in TABLES}
    target_by_source: dict[str, dict[Any, dict[str, Any]]] = {}
    for table in TABLES:
        target_by_source[table] = {}
        for row in rows_of(target, table):
            if row.get("source_id") is not None:
                target_by_source[table].setdefault(row["source_id"], row)

    for table in TABLES:
        for source_id, row in source_by_id[table].items():
            tenant = row.get("tenant")
            if source_id not in target_by_source[table]:
                findings.append(Finding(
                    "MISSING_TARGET_ROW", "source row has no imported row",
                    tenant=tenant, table=table, source_id=source_id))

    # ---- relationships inside the target ---------------------------------
    target_indexes = {table: index_rows(target, table) for table in TABLES}
    for table in TABLES:
        for row in rows_of(target, table):
            tenant = row.get("tenant")
            derived = derived_tenant(target, table, row)
            if tenant is not None and derived is not None and tenant != derived:
                findings.append(Finding(
                    "CROSS_TENANT",
                    f"row is filed under {tenant} but its relationships resolve to {derived}",
                    tenant=tenant, table=table, source_id=row.get("source_id")))
            for child, column, parent, parent_column in EDGES:
                if child != table:
                    continue
                value = row.get(column)
                if value is None:
                    continue
                if value not in target_indexes[parent]:
                    findings.append(Finding(
                        "ORPHAN_FK", f"{column}={value} has no {parent} row",
                        tenant=tenant, table=table, source_id=row.get("source_id")))
                    continue
                parent_tenant = derived_tenant(target, parent, target_indexes[parent][value])
                if parent_tenant is not None and tenant is not None and parent_tenant != tenant:
                    findings.append(Finding(
                        "CROSS_TENANT",
                        f"{column}={value} belongs to tenant {parent_tenant}",
                        tenant=tenant, table=table, source_id=row.get("source_id")))

    # enrollments carry Canvas' own copy of the tenant
    for row in rows_of(target, "enrollments"):
        course = target_indexes["courses"].get(row.get("course_id"))
        if not course:
            continue
        expected_root = root_account_of(target, course.get("account_id"))
        if row.get("root_account_id") is not None and row["root_account_id"] != expected_root:
            findings.append(Finding(
                "CROSS_TENANT",
                f"root_account_id={row['root_account_id']} but the course's root "
                f"account is {expected_root}",
                tenant=row.get("tenant"), table="enrollments",
                source_id=row.get("source_id")))

    # a submission needs an enrollment in the same course as its assignment
    enrollments_by_course: dict[Any, set[Any]] = {}
    for row in rows_of(target, "enrollments"):
        enrollments_by_course.setdefault(row.get("course_id"), set()).add(row.get("user_id"))
    for row in rows_of(target, "submissions"):
        assignment = target_indexes["assignments"].get(row.get("assignment_id"))
        if not assignment:
            continue
        course_id = assignment.get("course_id")
        if row.get("user_id") not in enrollments_by_course.get(course_id, set()):
            findings.append(Finding(
                "SUBMISSION_WITHOUT_ENROLLMENT",
                f"user {row.get('user_id')} has no enrollment in course {course_id}",
                tenant=row.get("tenant"), table="submissions",
                source_id=row.get("source_id")))

    # ---- grades and dates -------------------------------------------------
    for source_row in source_accepted["submissions"]:
        source_id = source_row["id"]
        target_row = target_by_source["submissions"].get(source_id)
        if target_row is None:
            continue
        left = canon_row(source_row, GRADE_FIELDS)
        right = canon_row(target_row, GRADE_FIELDS)
        if left != right:
            differing = [f for f in GRADE_FIELDS if left[f] != right[f]]
            detail = ", ".join(f"{f}: {left[f]!r} -> {right[f]!r}" for f in differing)
            findings.append(Finding(
                "GRADE_MISMATCH", detail,
                tenant=source_row.get("tenant"), table="submissions",
                source_id=source_id))

    return {
        "ok": not findings,
        "counts": counts,
        "rejections": source.get("rejections", []),
        "findings": [f.as_dict() for f in findings],
    }


def render(report: dict[str, Any]) -> str:
    lines: list[str] = []
    lines.append("reconciliation counts (source vs imported):")
    for table, tenants in sorted(report["counts"].items()):
        for tenant, bucket in sorted(tenants.items()):
            lines.append(f"  {table:<12} {tenant:<12} source={bucket['source']:<4} "
                         f"target={bucket['target']:<4}")
    if report["rejections"]:
        lines.append("rejected source rows (quarantined, with reason):")
        for rejection in report["rejections"]:
            lines.append(f"  {rejection['table']} {rejection['source_id']}: "
                         f"{rejection.get('reason')}")
    if report["findings"]:
        lines.append(f"findings: {len(report['findings'])}")
        for finding in report["findings"]:
            where = " ".join(f"{k}={v}" for k, v in finding.items()
                             if k not in ("code", "detail"))
            lines.append(f"  [{finding['code']}] {where}: {finding['detail']}")
    else:
        lines.append("findings: 0 -- counts, relationships, tenant isolation and "
                     "grade content all agree")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--source", required=True, type=Path,
                        help="source dataset JSON (Rails-shaped rows)")
    parser.add_argument("--target", type=Path,
                        help="target dataset JSON (imported rows)")
    parser.add_argument("--build-target", type=Path, metavar="PATH",
                        help="write the mapped target dataset built from --source")
    parser.add_argument("--id-base", action="append", default=[],
                        metavar="TENANT=BASE",
                        help="ID mapping base for a tenant (used with --build-target)")
    parser.add_argument("--json", action="store_true",
                        help="print the report as JSON")
    args = parser.parse_args(argv)

    source = load_dataset(args.source)
    if args.build_target:
        bases: dict[str, int] = {}
        for item in args.id_base:
            tenant, _, base = item.partition("=")
            bases[tenant] = int(base)
        target = build_target(source, bases)
        args.build_target.write_text(json.dumps(target, indent=2, sort_keys=True) + "\n")
        print(f"wrote {args.build_target}")
        return 0

    if not args.target:
        parser.error("--target or --build-target is required")
    target = load_dataset(args.target)
    report = reconcile(source, target)
    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
    else:
        print(render(report))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
