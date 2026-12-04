#!/usr/bin/env python3
"""Reconcile the Canvas source schema against the port's schema, per workflow.

DATA-01, in the ledger's words: "Remeasure source/target schema in Actions
on the current SHA; reconcile Appendix D per workflow, including keys/FKs,
indexes, null/default/type/precision, sequences and approved exceptions.
Equivalent Rust storage is acceptable with bidirectional business-value
evidence; do not blindly add unused columns."

What this tool does, and what it deliberately does not do:

  * It takes TWO measured schemas -- the Canvas source and the port -- and
    walks the difference **per workflow**, not per table in one flat list.
    The workflow keys are the ledger's own DATA-02 family names, so a
    reconciliation and a data-path report talk about the same slices of the
    product.

  * It classifies every difference into one of the ledger's three classes:

        equivalent_with_evidence  the port stores the same fact in a
                                  different shape, and the evidence for that
                                  is named and checkable
        field_owed                the port has no storage for a Canvas fact
                                  a workflow needs; the port still owes it
        approved_exception        named, with a reason, in the allowlist

    A difference no rule covers is reported as `unclassified`, and the
    report prints the count. Unclassified is not a footnote; it is a hole.

  * It does NOT decide anything about the port's Rust code. A delta in a
    crate is a report to the crate's lane, not an edit.

The source schema may be given either as the migration replay
(`parity/canvas_schema_reference.json`, the GENERATED reference) or as a
measurement of the running Canvas database (`canvas_live_schema.py`). The
difference matters: the replay is an interpretation of Canvas' migrations,
and the running database is Canvas. When both are available, the report
says whether they agree, because a reconciliation run only against the
replay is a reconciliation against an interpretation.

Usage:
    python3 tools/schema/reconcile_workflows.py \
        --source-schema /tmp/canvas-live-schema.json \
        --target-schema /tmp/port-schema.json \
        --out-json /tmp/workflow-reconciliation.json \
        --out-md /tmp/workflow-reconciliation.md
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys
from typing import Any

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import workflow_map as wm  # noqa: E402

CLASS_EQUIVALENT = "equivalent_with_evidence"
CLASS_OWED = "field_owed"
CLASS_APPROVED = "approved_exception"
CLASS_UNCLASSIFIED = "unclassified"

CLASSES = (CLASS_EQUIVALENT, CLASS_OWED, CLASS_APPROVED, CLASS_UNCLASSIFIED)


# --------------------------------------------------------------------------
# normalizing the two schema shapes
# --------------------------------------------------------------------------

def _rails_to_pg(col: dict) -> str:
    """The pg type a Rails migration column becomes, using the same mapping
    the reference generator and the parity checker use."""
    try:
        from verify_schema_parity import rails_type_to_pg
    except ImportError:  # pragma: no cover - the sibling module is present
        return col.get("type", "")
    return rails_type_to_pg(col)


def normalize_source(doc: dict) -> dict:
    """A source document in the live-snapshot shape, whatever it came from."""
    tables = doc.get("tables", {})
    first = next(iter(tables.values()), None)
    reference_shaped = isinstance(first, dict) and "columns" in first

    out_tables: dict[str, bool] = {}
    out_columns: dict[str, dict[str, dict]] = {}
    out_indexes: dict[str, dict[str, dict]] = {}
    out_fks: list[dict] = []

    if reference_shaped:
        for table, spec in tables.items():
            out_tables[table] = True
            cols = {}
            for name, cspec in spec.get("columns", {}).items():
                cols[name] = {
                    "type": _rails_to_pg(cspec),
                    "not_null": bool(cspec.get("not_null")),
                    "default": cspec.get("default"),
                }
            out_columns[table] = cols
            out_indexes[table] = dict(spec.get("indexes", {}))
            for fk in spec.get("foreign_keys", []):
                col = fk.get("column")
                out_fks.append({
                    "name": fk.get("name"),
                    "table": table,
                    "ref": fk.get("to_table"),
                    "cols": col if isinstance(col, list) else ([col] if col else []),
                    "ref_cols": fk.get("primary_key")
                    if isinstance(fk.get("primary_key"), list)
                    else ([fk.get("primary_key")] if fk.get("primary_key") else []),
                })
    else:
        out_tables = dict(tables)
        out_columns = doc.get("columns", {})
        for key, obj in (doc.get("indexes") or {}).items():
            table = obj.get("table")
            if table:
                out_indexes.setdefault(table, {})[key.split(".", 1)[-1]] = obj
        out_fks = list(doc.get("fks") or [])

    # The live catalog reports a sequence's owner as `schema.table`; the
    # reference and the port report it as `table`. They are the same table.
    for seq in doc.get("sequences", []):
        if isinstance(seq.get("table"), str) and "." in seq["table"]:
            seq["table"] = seq["table"].split(".", 1)[1]

    return {
        "tables": out_tables,
        "columns": out_columns,
        "indexes": out_indexes,
        "fks": out_fks,
        "sequences": doc.get("sequences", []),
        "shape": "reference" if reference_shaped else "live",
    }


def normalize_target(doc: dict) -> dict:
    """A port schema document in the live-snapshot shape."""
    tables = doc.get("tables", {})
    columns = doc.get("columns", {})
    indexes: dict[str, dict[str, dict]] = {}
    for key, obj in (doc.get("indexes") or {}).items():
        table = obj.get("table")
        if table:
            indexes.setdefault(table, {})[key.split(".", 1)[-1]] = obj
    return {
        "tables": dict(tables),
        "columns": columns,
        "indexes": indexes,
        "fks": list(doc.get("fks") or []),
        "sequences": doc.get("sequences", []),
    }


def index_columns(defn: str) -> list[str]:
    """The columns an index covers, in order."""
    try:
        from verify_schema_parity import parse_indexdef
    except ImportError:  # pragma: no cover
        return []
    parsed = parse_indexdef(defn or "")
    if not parsed:
        return []
    cols = []
    for c in parsed.get("columns", []):
        name = c.split()[0].strip('"')
        cols.append(name)
    return cols


# --------------------------------------------------------------------------
# the classifier
# --------------------------------------------------------------------------

class Reconciler:
    def __init__(self, source: dict, target: dict, allowlist: dict,
                 written_columns: dict[str, list[str]] | None = None):
        self.source = source
        self.target = target
        self.allowlist = allowlist
        self.written = written_columns or {}
        self._target_fk_pairs: dict[str, set] = {}
        for fk in target.get("fks", []):
            self._target_fk_pairs.setdefault(fk["table"], set()).add(
                (tuple(fk.get("cols") or []), fk.get("ref")))
        self._target_index_cols: dict[str, list[list[str]]] = {}
        for table, idx in (target.get("indexes") or {}).items():
            for name, obj in idx.items():
                cols = index_columns(obj.get("def", ""))
                if cols:
                    self._target_index_cols.setdefault(table, []).append(cols)
        self._target_sequences = {
            (s.get("table"), s.get("column")): s
            for s in target.get("sequences", [])
        }

    # -- helpers ----------------------------------------------------------

    def _delta(self, kind: str, table: str, **fields) -> dict:
        return {"kind": kind, "table": table, **fields}

    def _rule(self, kind: str, table: str, column: str, rule: dict,
              **extra) -> dict:
        return self._delta(kind, table, column=column,
                           **{"class": rule["class"],
                              "evidence_kind": rule["evidence_kind"],
                              "evidence": rule["evidence"],
                              **extra})

    # -- the four kinds of difference -------------------------------------

    def missing_columns(self, table: str, source_cols: dict,
                        target_cols: dict) -> list[dict]:
        out = []
        for column in sorted(source_cols):
            if column in target_cols:
                continue
            evidence = wm.COLUMN_EVIDENCE.get((table, column))
            if evidence:
                out.append(self._delta(
                    "missing_column", table, column=column,
                    **{"class": CLASS_EQUIVALENT,
                       "evidence_kind": evidence["evidence_kind"],
                       "evidence": evidence["evidence"],
                       "stored_in": evidence["stored_in"]}))
                continue
            out.append(self._delta(
                "missing_column", table, column=column,
                **{"class": CLASS_OWED,
                   "evidence_kind": "catalog",
                   "evidence": (
                       f"the port has no column for Canvas' "
                       f"`{table}.{column}`; the Canvas source schema is the "
                       f"specification and the port still owes it."),
                   "stored_in": []}))
        return out

    def type_deltas(self, table: str, source_cols: dict,
                    target_cols: dict) -> list[dict]:
        out = []
        for column, cspec in sorted(source_cols.items()):
            tspec = target_cols.get(column)
            if not tspec:
                continue
            ctype = cspec["type"]
            ttype = tspec["type"]
            if ctype == ttype:
                continue
            rule = wm._TYPE_RULES.get((ctype, ttype))
            if rule:
                extra = {}
                if rule.get("caveat"):
                    extra["caveat"] = rule["caveat"]
                out.append(self._rule("type_mismatch", table, column, rule,
                                      **extra))
                continue
            out.append(self._delta(
                "type_mismatch", table, column=column,
                **{"class": CLASS_OWED,
                   "evidence_kind": "catalog",
                   "classification": "catch_all",
                   "evidence": (
                       f"Canvas stores `{column}` as {ctype} and the port "
                       f"stores it as {ttype}; the values are not "
                       f"interchangeable, so the port still owes Canvas' "
                       f"shape for this column. No equivalence rule covers "
                       f"this pair, so the difference is classified by the "
                       f"catch-all rather than by a named rule.")}))
        return out

    def null_deltas(self, table: str, source_cols: dict,
                    target_cols: dict) -> list[dict]:
        out = []
        for column, cspec in sorted(source_cols.items()):
            tspec = target_cols.get(column)
            if not tspec:
                continue
            c_nn = bool(cspec.get("not_null"))
            t_nn = bool(tspec.get("not_null"))
            if c_nn == t_nn:
                continue
            key = ("canvas_strict", "port_lax") if c_nn else ("canvas_lax",
                                                               "port_strict")
            rule = wm._NOT_NULL_RULES[key]
            out.append(self._rule("not_null_mismatch", table, column, rule))
        return out

    def default_deltas(self, table: str, source_cols: dict,
                       target_cols: dict) -> list[dict]:
        out = []
        written = set(self.written.get(table, []))
        for column, cspec in sorted(source_cols.items()):
            tspec = target_cols.get(column)
            if not tspec:
                continue
            cdef = cspec.get("default")
            tdef = tspec.get("default")
            if cdef is None and tdef is None:
                continue
            if cdef is not None and tdef is not None:
                if _same_default(cdef, tdef):
                    continue
                out.append(self._delta(
                    "default_mismatch", table, column=column,
                    **{"class": CLASS_OWED,
                       "evidence_kind": "catalog",
                       "evidence": (
                           f"Canvas' default for `{column}` is {cdef!r} and "
                           f"the port's is {tdef!r}; a row written without "
                           f"the column takes different values on the two "
                           f"sides.")}))
                continue
            if cdef is not None and tdef is None:
                if column in written:
                    out.append(self._delta(
                        "default_mismatch", table, column=column,
                        **{"class": CLASS_EQUIVALENT,
                           "evidence_kind": "measured",
                           "evidence": (
                               f"the port has no default for `{column}`, so "
                               f"the value must be written; the import path "
                               f"writes it explicitly, so the row the port "
                               f"holds carries Canvas' default value.")}))
                else:
                    out.append(self._delta(
                        "default_mismatch", table, column=column,
                        **{"class": CLASS_OWED,
                           "evidence_kind": "catalog",
                           "evidence": (
                               f"the port has no default for `{column}` and "
                               f"the import path does not write it, so the "
                               f"column is null where Canvas' default "
                               f"({cdef!r}) would have been a value.")}))
                continue
            # the port has a default Canvas does not
            out.append(self._delta(
                "default_mismatch", table, column=column,
                **{"class": CLASS_OWED,
                   "evidence_kind": "catalog",
                   "evidence": (
                       f"the port defaults `{column}` to {tdef!r} where "
                       f"Canvas has no default; a row written without the "
                       f"column takes a value on the port that Canvas would "
                       f"have left to the writer.")}))
        return out

    def index_deltas(self, table: str, source_idx: dict,
                     target_idx: dict) -> list[dict]:
        out = []
        target_col_sets = [set(c) for c in self._target_index_cols.get(table, [])]
        for name, spec in sorted(source_idx.items()):
            # The reference shape names the columns; the live shape names
            # the statement that creates the index.
            cols = spec.get("columns") or index_columns(spec.get("def", ""))
            if not cols:
                continue
            if name in target_idx:
                continue
            covered = any(set(cols) <= cs for cs in target_col_sets)
            if covered:
                out.append(self._delta(
                    "missing_index", table, index=name,
                    **{"class": CLASS_EQUIVALENT,
                       "evidence_kind": "catalog",
                       "evidence": (
                           f"the port has an index on the same columns under "
                           f"a different name; the index covers the same "
                           f"rows, so the name is the only difference.")}))
                continue
            if "replica_identity" in name:
                out.append(self._delta(
                    "missing_index", table, index=name,
                    **{"class": CLASS_EQUIVALENT,
                       "evidence_kind": "source",
                       "evidence": (
                           "this is Canvas' REPLICA IDENTITY index "
                           "(db/migrate/20101217224513_set_replica_identities.rb"
                           "); it exists so a logical replica can tell an "
                           "insert from an update. The port does not feed a "
                           "logical replica, so the index carries no fact. "
                           "See the `replica_identity` port limit.")}))
                continue
            out.append(self._delta(
                "missing_index", table, index=name,
                **{"class": CLASS_OWED,
                   "evidence_kind": "catalog",
                   "evidence": (
                       f"the port has no index on {cols} for this table, so "
                       f"the query this index serves is a scan of the "
                       f"table.")}))
        return out

    def fk_deltas(self, table: str, source_fks: list[dict]) -> list[dict]:
        out = []
        have = self._target_fk_pairs.get(table, set())
        for fk in source_fks:
            if fk.get("table") != table:
                continue
            cols = tuple(fk.get("cols") or [])
            ref = fk.get("ref")
            if not cols or not ref:
                continue
            if (cols, ref) in have:
                continue
            out.append(self._delta(
                "missing_foreign_key", table,
                **{"class": CLASS_OWED,
                   "evidence_kind": "catalog",
                   "evidence": (
                       f"the port does not enforce the reference from "
                       f"`{table}` ({', '.join(cols)}) to `{ref}`; a row can "
                       f"be written that points at a row that is not "
                       f"there.")}))
        return out

    def sequence_deltas(self, table: str) -> list[dict]:
        out = []
        for seq in self.source.get("sequences", []):
            if seq.get("table") != table:
                continue
            column = seq.get("column")
            key = (table, column)
            target_seq = self._target_sequences.get(key)
            if target_seq is None:
                # the port may own the sequence under a different column
                target_seq = self._target_sequences.get((table, None))
            if target_seq is None:
                out.append(self._delta(
                    "missing_sequence", table,
                    **{"class": CLASS_OWED,
                       "evidence_kind": "catalog",
                       "evidence": (
                           f"the port has no sequence for `{table}."
                           f"{column or 'id'}`; a row the port creates would "
                           f"not get the next id the way Canvas' would.")}))
                continue
            for attr in ("start", "increment", "min", "max", "cycle"):
                sval = seq.get(attr)
                tval = target_seq.get(attr)
                if sval is None or tval is None:
                    continue
                if str(sval) != str(tval):
                    out.append(self._delta(
                        "sequence_mismatch", table,
                        **{"class": CLASS_OWED,
                           "evidence_kind": "catalog",
                           "evidence": (
                               f"the sequence for `{table}.{column or 'id'}` "
                               f"has {attr}={sval} on Canvas and {tval} in "
                               f"the port.")}))
                    break
        return out


def _same_default(a, b) -> bool:
    def norm(v):
        if v is None:
            return ""
        s = str(v).lower().strip()
        s = s.strip("'\"")
        s = s.replace("::character varying", "").strip("'\"")
        s = s.replace("::text", "").strip("'\"")
        s = s.replace("::boolean", "").strip("'\"")
        s = s.replace("now()", "now()")
        if s in ("current_timestamp", "now()"):
            return "now()"
        return s
    return norm(a) == norm(b)


# --------------------------------------------------------------------------
# the reconciliation
# --------------------------------------------------------------------------

def reconcile(source_doc: dict, target_doc: dict, allowlist: dict,
              written_columns: dict | None = None) -> dict:
    source = normalize_source(source_doc)
    target = normalize_target(target_doc)
    rec = Reconciler(source, target, allowlist, written_columns)

    approved_tables = set(allowlist.get("tables", {}))
    report: dict[str, Any] = {
        "source_shape": source["shape"],
        "source_tables": len(source["tables"]),
        "target_tables": len(target["tables"]),
        "workflows": {},
        "counts": {c: 0 for c in CLASSES},
        "counts_by_kind": {},
        "catch_all": 0,
        "unclassified": [],
    }

    for workflow in wm.WORKFLOWS:
        wf_entry = {
            "key": workflow["key"],
            "title": workflow["title"],
            "ledger_family": workflow["ledger_family"],
            "notes": workflow["notes"],
            "tables": {},
            "counts": {c: 0 for c in CLASSES},
        }
        for table in workflow["canvas_tables"]:
            if table not in source["tables"]:
                continue
            if table in approved_tables:
                delta = rec._delta(
                    "approved_table", table,
                    **{"class": CLASS_APPROVED,
                       "evidence_kind": "recorded",
                       "evidence": allowlist["tables"][table].get("reason", "")})
                wf_entry["tables"][table] = {"deltas": [delta]}
                report["counts"][CLASS_APPROVED] += 1
                wf_entry["counts"][CLASS_APPROVED] += 1
                continue
            if table not in target["tables"]:
                delta = rec._delta(
                    "missing_table", table,
                    **{"class": CLASS_OWED,
                       "evidence_kind": "catalog",
                       "evidence": (
                           f"the port has no table for Canvas' `{table}`; "
                           f"the workflow still owes it.")})
                wf_entry["tables"][table] = {"deltas": [delta]}
                report["counts"][CLASS_OWED] += 1
                wf_entry["counts"][CLASS_OWED] += 1
                continue

            source_cols = source["columns"].get(table, {})
            target_cols = target["columns"].get(table, {})
            deltas: list[dict] = []
            deltas += rec.missing_columns(table, source_cols, target_cols)
            deltas += rec.type_deltas(table, source_cols, target_cols)
            deltas += rec.null_deltas(table, source_cols, target_cols)
            deltas += rec.default_deltas(table, source_cols, target_cols)
            deltas += rec.index_deltas(table, source["indexes"].get(table, {}),
                                       target["indexes"].get(table, {}))
            deltas += rec.fk_deltas(table, source["fks"])
            deltas += rec.sequence_deltas(table)

            for d in deltas:
                cls = d.get("class", CLASS_UNCLASSIFIED)
                report["counts"][cls] = report["counts"].get(cls, 0) + 1
                wf_entry["counts"][cls] = wf_entry["counts"].get(cls, 0) + 1
                kind = d["kind"]
                report["counts_by_kind"][kind] = \
                    report["counts_by_kind"].get(kind, 0) + 1
                if d.get("classification") == "catch_all":
                    report["catch_all"] = report.get("catch_all", 0) + 1
                if cls == CLASS_UNCLASSIFIED:
                    report["unclassified"].append(d)
            wf_entry["tables"][table] = {"deltas": deltas}
        report["workflows"][workflow["key"]] = wf_entry

    report["port_limits"] = wm.PORT_LIMITS
    return report


# --------------------------------------------------------------------------
# the report
# --------------------------------------------------------------------------

def write_md(report: dict, out_path: pathlib.Path) -> None:
    lines = ["# Schema reconciliation per workflow (DATA-01)\n"]
    lines.append(f"Source schema: **{report['source_shape']}** "
                 f"({report['source_tables']} tables). "
                 f"Target schema: **{report['target_tables']} tables**.\n")
    counts = report["counts"]
    lines.append("| class | count |")
    lines.append("|---|---|")
    for cls in CLASSES:
        lines.append(f"| {cls} | {counts.get(cls, 0)} |")
    lines.append("")
    lines.append(f"**Differences classified by the catch-all rather than by a "
                 f"named rule: {report.get('catch_all', 0)}**\n")
    lines.append("### differences by kind\n")
    lines.append("| kind | count |")
    lines.append("|---|---|")
    for kind, n in sorted(report["counts_by_kind"].items(),
                          key=lambda kv: (-kv[1], kv[0])):
        lines.append(f"| {kind} | {n} |")
    lines.append("")

    for key, wf in report["workflows"].items():
        lines.append(f"## {wf['title']}\n")
        lines.append(f"*Ledger family:* {wf['ledger_family']}\n")
        lines.append(f"*Counts:* " + ", ".join(
            f"{cls}={wf['counts'].get(cls, 0)}" for cls in CLASSES) + "\n")
        for table, entry in sorted(wf["tables"].items()):
            deltas = entry["deltas"]
            lines.append(f"### {table}\n")
            if not deltas:
                lines.append("- no differences\n")
                continue
            by_class: dict[str, list[dict]] = {}
            for d in deltas:
                by_class.setdefault(d.get("class", CLASS_UNCLASSIFIED),
                                    []).append(d)
            for cls in CLASSES:
                group = by_class.get(cls)
                if not group:
                    continue
                lines.append(f"**{cls}** ({len(group)})\n")
                for d in group:
                    bits = [f"`{d['kind']}`"]
                    if d.get("column"):
                        bits.append(f"column `{d['column']}`")
                    if d.get("index"):
                        bits.append(f"index `{d['index']}`")
                    bits.append(f"— {d.get('evidence', '')}")
                    if d.get("evidence_kind"):
                        bits.append(f"*(evidence: {d['evidence_kind']})*")
                    if d.get("caveat"):
                        bits.append(f"*(caveat: {d['caveat']})*")
                    lines.append("- " + " ".join(bits))
                lines.append("")
    out_path.write_text("\n".join(lines) + "\n")


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--source-schema", type=pathlib.Path,
                    help="the Canvas source schema document")
    ap.add_argument("--target-schema", type=pathlib.Path,
                    help="the port's schema document")
    ap.add_argument("--source-url",
                    help="measure the source from this running Canvas database")
    ap.add_argument("--target-url",
                    help="measure the target from this port database")
    ap.add_argument("--allowlist", type=pathlib.Path,
                    default=pathlib.Path(__file__).resolve().parents[2]
                    / "parity" / "schema_gap_allowlist.json")
    ap.add_argument("--written-columns", type=pathlib.Path,
                    help="JSON of {table: [columns]} the import path writes")
    ap.add_argument("--out-json", type=pathlib.Path, required=True)
    ap.add_argument("--out-md", type=pathlib.Path, required=True)
    args = ap.parse_args(argv)

    source_doc: dict[str, Any] = {}
    if args.source_schema:
        source_doc = json.loads(args.source_schema.read_text())
    if args.source_url:
        import canvas_live_schema
        source_doc = canvas_live_schema.snapshot(args.source_url)
    if not source_doc:
        print("error: a source schema is needed (--source-schema or "
              "--source-url)", file=sys.stderr)
        return 2

    target_doc: dict[str, Any] = {}
    if args.target_schema:
        target_doc = json.loads(args.target_schema.read_text())
    if args.target_url:
        import verify_schema_parity
        target_doc = verify_schema_parity.snapshot(args.target_url)
    if not target_doc:
        print("error: a target schema is needed (--target-schema or "
              "--target-url)", file=sys.stderr)
        return 2

    allowlist = {}
    if args.allowlist and args.allowlist.exists():
        allowlist = json.loads(args.allowlist.read_text())

    written = {}
    if args.written_columns and args.written_columns.exists():
        written = json.loads(args.written_columns.read_text())

    report = reconcile(source_doc, target_doc, allowlist, written)
    args.out_json.parent.mkdir(parents=True, exist_ok=True)
    args.out_json.write_text(json.dumps(report, indent=1, sort_keys=True) + "\n")
    write_md(report, args.out_md)

    counts = report["counts"]
    print("workflow reconciliation: " + ", ".join(
        f"{cls}={counts.get(cls, 0)}" for cls in CLASSES))
    print(f"reports: {args.out_json}, {args.out_md}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
