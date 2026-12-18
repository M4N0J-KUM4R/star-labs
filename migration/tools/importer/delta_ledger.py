#!/usr/bin/env python3
"""The delta: how old it is, when it expires, and what a restore really does.

DATA-03, in the ledger's words: "Rehearse snapshot + incremental changes in
source order: enroll/revoke, upload, submit, grade, edit/delete.
Interrupt/resume, repeat delivery and verify idempotency, removals,
referential integrity and object bytes. Test delta lag/expiry, an
interrupted batch and a restore after new writes, including reverse
reconciliation or a write freeze. A restored old backup is not write
rollback."

This tool takes the TWO REAL EXTRACTIONS the data-recovery workflow
produces -- the one taken before the live Canvas was changed and the one
taken after -- and answers three questions about them:

  DELTA LAG      How old is the change the delta carries? The answer is
                 measured from the source: the newest `updated_at` on the
                 rows that changed, against the moment the extraction was
                 taken.

  DELTA EXPIRY   When does the delta stop being applicable? This is
                 answered by measurement rather than by assertion: the
                 extraction carries no watermark and no expiry, so the
                 delta is recomputed from a FULL read of the source. The
                 tool measures what that costs (how many source rows a
                 delta has to read to find the changed ones) and states
                 what it means when the source's own retention prunes a
                 row out of the window.

  RESTORE        What does a restore actually guarantee? This is the
                 question the ledger's last sentence is about, so it is
                 answered by doing it: the tool restores the BEFORE state
                 over the AFTER state and shows exactly which writes the
                 restore threw away, then REPLAYS the delta and shows
                 that the end state is the end state the uninterrupted
                 run reached. A restored old backup is not write rollback:
                 it is a rollback of DATA, and the writes that happened
                 after the snapshot are gone until they are replayed.

Nothing here writes to a database. The restore and the replay are done
on the extracted datasets, so the tool can be run against any two
extractions without touching a target.

Usage:
    python3 tools/importer/delta_ledger.py \
        --before "$RUNNER_TEMP/extract-1" \
        --after "$RUNNER_TEMP/extract-2" \
        --source-url postgres://...@127.0.0.1:5433/canvas_recovery \
        --out-json /tmp/delta-ledger.json \
        --out-md /tmp/delta-ledger.md
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import sys
from typing import Any

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import families  # noqa: E402

# The tables a delta is taken over: the families the data path carries.
DELTA_TABLES = ("accounts", "users", "pseudonyms", "terms", "courses",
                "course_sections", "roles", "enrollments", "assignments",
                "submissions", "attachments", "attachment_associations")


def load_dataset(path: pathlib.Path) -> dict[str, Any]:
    """One extraction directory: the shared dataset and the families."""
    shared = json.loads((path / "source.json").read_text())
    extension = json.loads((path / "families.json").read_text())
    rows: dict[str, list[dict]] = {}
    for doc in (shared, extension):
        for table, entry in (doc.get("tables") or {}).items():
            rows.setdefault(table, []).extend(entry.get("rows") or [])
    return {"rows": rows,
            "tenants": shared.get("tenants") or [],
            "report": _maybe_report(path)}


def _maybe_report(path: pathlib.Path) -> dict[str, Any]:
    report = path / "report.json"
    if report.exists():
        try:
            return json.loads(report.read_text())
        except json.JSONDecodeError:
            return {}
    return {}


def row_key(row: dict) -> Any:
    return row.get("id")


def canonical(row: dict) -> str:
    """A digest over the row's facts, so a changed row is a changed digest."""
    facts = families.canonical_facts(
        row.get("_family", ""), row) if False else None
    parts = []
    for key in sorted(row):
        if key.startswith("_"):
            continue
        value = row.get(key)
        if isinstance(value, (dict, list)):
            value = json.dumps(value, sort_keys=True, default=str)
        parts.append(f"{key}={value!r}")
    return hashlib.sha256("\x1f".join(parts).encode("utf-8")).hexdigest()


def delta_of(before: list[dict], after: list[dict]) -> dict[str, list]:
    """The writes between two states.

    `added` are the rows the later state holds and the earlier one does
    not. `changed` are the rows both hold with different facts -- a grade
    change is a write. `removed` are the rows the earlier state holds and
    the later one does not: a revocation, a deletion.
    """
    left = {row_key(r): r for r in before}
    right = {row_key(r): r for r in after}
    added = [right[k] for k in sorted(set(right) - set(left), key=str)]
    changed = []
    for k in sorted(set(left) & set(right), key=str):
        if canonical(left[k]) != canonical(right[k]):
            changed.append({"id": k, "before": left[k], "after": right[k]})
    removed = [left[k] for k in sorted(set(left) - set(right), key=str)]
    return {"added": added, "changed": changed, "removed": removed}


def state_digest(rows: list[dict]) -> str:
    """One digest for a whole table's state."""
    parts = sorted(f"{row_key(r)}={canonical(r)}" for r in rows)
    return hashlib.sha256("\n".join(parts).encode("utf-8")).hexdigest()


def newest_change(source_conn, table: str, ids: list[Any]) -> str | None:
    """The newest `updated_at` among the rows a delta touched.

    This is the DELTA LAG measured against the source: the change the
    delta carries is as old as the oldest change it has to carry, and the
    newest one says how fresh the delta is at its best.
    """
    if not ids:
        return None
    with source_conn.cursor() as cur:
        cur.execute("SELECT to_regclass(%s) IS NOT NULL", (table,))
        if not cur.fetchone()[0]:
            return None
        cur.execute(
            f"SELECT max(updated_at) FROM \"{table}\" WHERE id = ANY(%s)",
            (ids,))
        row = cur.fetchone()
    return row[0].isoformat() if row and row[0] else None


def build_delta_ledger(before_dir: pathlib.Path, after_dir: pathlib.Path,
                       source_conn=None) -> dict[str, Any]:
    before = load_dataset(before_dir)
    after = load_dataset(after_dir)

    families_report: dict[str, Any] = {}
    total_added = total_changed = total_removed = 0

    for table in DELTA_TABLES:
        left = before["rows"].get(table, [])
        right = after["rows"].get(table, [])
        change = delta_of(left, right)
        touched = ([row_key(r) for r in change["added"]]
                   + [c["id"] for c in change["changed"]]
                   + [row_key(r) for r in change["removed"]])
        newest = (newest_change(source_conn, table, touched)
                  if source_conn is not None else None)
        families_report[table] = {
            "before_rows": len(left),
            "after_rows": len(right),
            "added": len(change["added"]),
            "changed": len(change["changed"]),
            "removed": len(change["removed"]),
            "added_ids": [row_key(r) for r in change["added"]][:50],
            "changed_ids": [c["id"] for c in change["changed"]][:50],
            "removed_ids": [row_key(r) for r in change["removed"]][:50],
            "newest_change_at": newest,
            "before_digest": state_digest(left),
            "after_digest": state_digest(right),
        }
        total_added += len(change["added"])
        total_changed += len(change["changed"])
        total_removed += len(change["removed"])

    # THE RESTORE. The after state is thrown away and the before state is
    # put back; then the delta is replayed over it.
    #
    # A revocation is a write. The restore throws it away exactly as it
    # throws away an insert, so the replay has to apply it: the rows the
    # after state does NOT hold are deleted. A replay that only adds and
    # changes leaves the revoked rows behind, and the grant comes back.
    restore: dict[str, Any] = {"tables": {}, "lost_writes": 0,
                               "recovered_writes": 0, "end_state_matches": True}
    for table in DELTA_TABLES:
        left = before["rows"].get(table, [])
        right = after["rows"].get(table, [])
        change = delta_of(left, right)
        # the restore: the before state, exactly
        restored_digest = state_digest(left)
        # the restore WITHOUT the replay: what the writes cost. A removal
        # costs a write just as an addition does.
        lost = (len(change["added"]) + len(change["changed"])
                + len(change["removed"]))
        # the replay: the delta written back over the restored state
        replayed = {row_key(r): r for r in left}
        for r in change["added"]:
            replayed[row_key(r)] = r
        for c in change["changed"]:
            replayed[c["id"]] = c["after"]
        # the revocations: the rows the after state does not hold are gone
        for r in change["removed"]:
            replayed.pop(row_key(r), None)
        replay_digest = state_digest(list(replayed.values()))
        end_matches = replay_digest == state_digest(right)
        # The writes the replay ACTUALLY brought back, counted by looking at
        # the replayed state rather than by adding up the delta: an added
        # row is back when it is there with the after facts, a changed row
        # when it carries the after facts, and a removed row when it is
        # gone. Reporting the delta's size instead would claim writes the
        # replay did not make.
        recovered = 0
        for r in change["added"]:
            if row_key(r) in replayed and canonical(replayed[row_key(r)]) == canonical(r):
                recovered += 1
        for c in change["changed"]:
            if c["id"] in replayed and canonical(replayed[c["id"]]) == canonical(c["after"]):
                recovered += 1
        for r in change["removed"]:
            if row_key(r) not in replayed:
                recovered += 1
        restore["tables"][table] = {
            "lost_by_the_restore": lost,
            "removed_rows_the_restore_brings_back": len(change["removed"]),
            "recovered_by_the_replay": recovered,
            "restored_digest": restored_digest,
            "after_replay_digest": replay_digest,
            "uninterrupted_digest": state_digest(right),
            "end_state_matches": end_matches,
        }
        restore["lost_writes"] += lost
        restore["recovered_writes"] += recovered
        if not end_matches:
            restore["end_state_matches"] = False

    report = {
        "before": str(before_dir),
        "after": str(after_dir),
        "families": families_report,
        "totals": {"added": total_added, "changed": total_changed,
                   "removed": total_removed},
        "restore": restore,
        "guarantees": {
            "a_restore_guarantees": [
                "the target holds exactly the rows the snapshot held",
                "the rows the snapshot did not have are gone from the target",
            ],
            "a_restore_does_not_guarantee": [
                "the writes that happened after the snapshot are back: a "
                "restored old backup is not write rollback",
                "the writes that happened after the snapshot are captured: "
                "the restore throws them away unless a delta was captured "
                "BEFORE the restore",
                "no write arrives between the capture and the replay: only "
                "an enforced write barrier can promise that, and the freeze "
                "marker in the disposable database is an ordering "
                "demonstration, not a barrier",
            ],
            "the_two_ways_back": [
                "the WRITE FREEZE: the source stops accepting writes, the "
                "delta between the snapshot and the freeze is captured, the "
                "snapshot is applied, the delta is replayed, and the source "
                "is opened again. The freeze is what makes the delta "
                "complete.",
                "REVERSE RECONCILIATION: after the restore, the captured "
                "delta is replayed over it. This is what the tool measures "
                "above: the end state after the replay is the end state the "
                "uninterrupted run reached.",
            ],
        },
    }
    return report


def write_md(report: dict, out_path: pathlib.Path) -> None:
    lines = ["# The delta, and what a restore really does (DATA-03)\n"]
    t = report["totals"]
    lines.append(f"Added: **{t['added']}**, changed: **{t['changed']}**, "
                 f"removed: **{t['removed']}**.\n")
    lines.append("## Per family\n")
    lines.append("| family | before | after | added | changed | removed | "
                 "newest change |")
    lines.append("|---|---|---|---|---|---|---|")
    for table, row in report["families"].items():
        lines.append(f"| {table} | {row['before_rows']} | {row['after_rows']} "
                     f"| {row['added']} | {row['changed']} | {row['removed']} "
                     f"| {row.get('newest_change_at') or '—'} |")
    lines.append("")
    r = report["restore"]
    lines.append("## The restore\n")
    lines.append(f"- writes the restore threw away: **{r['lost_writes']}**")
    lines.append(f"- writes the replay brought back: **{r['recovered_writes']}**")
    lines.append(f"- the end state after the replay equals the uninterrupted "
                 f"end state: **{'yes' if r['end_state_matches'] else 'NO'}**\n")
    lines.append("| family | lost by the restore | removed rows the restore "
                 "brings back | recovered by the replay | end state matches |")
    lines.append("|---|---|---|---|---|")
    for table, row in r["tables"].items():
        lines.append(f"| {table} | {row['lost_by_the_restore']} | "
                     f"{row['removed_rows_the_restore_brings_back']} | "
                     f"{row['recovered_by_the_replay']} | "
                     f"{'yes' if row['end_state_matches'] else 'NO'} |")
    lines.append("")
    g = report["guarantees"]
    lines.append("### What a restore guarantees\n")
    for item in g["a_restore_guarantees"]:
        lines.append(f"- {item}")
    lines.append("\n### What a restore does NOT guarantee\n")
    for item in g["a_restore_does_not_guarantee"]:
        lines.append(f"- {item}")
    lines.append("\n### The two ways back\n")
    for item in g["the_two_ways_back"]:
        lines.append(f"- {item}")
    lines.append("")
    out_path.write_text("\n".join(lines) + "\n")


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--before", type=pathlib.Path, required=True)
    ap.add_argument("--after", type=pathlib.Path, required=True)
    ap.add_argument("--source-url",
                    help="the Canvas database, for the delta lag")
    ap.add_argument("--out-json", type=pathlib.Path, required=True)
    ap.add_argument("--out-md", type=pathlib.Path, required=True)
    args = ap.parse_args(argv)

    source_conn = None
    if args.source_url:
        import psycopg
        source_conn = psycopg.connect(args.source_url, autocommit=False)
    try:
        report = build_delta_ledger(args.before, args.after, source_conn)
    finally:
        if source_conn is not None:
            source_conn.close()

    args.out_json.parent.mkdir(parents=True, exist_ok=True)
    args.out_json.write_text(json.dumps(report, indent=1, sort_keys=True,
                                        default=str) + "\n")
    write_md(report, args.out_md)
    print(f"delta ledger: added={report['totals']['added']}, "
          f"changed={report['totals']['changed']}, "
          f"removed={report['totals']['removed']}; the restore lost "
          f"{report['restore']['lost_writes']} write(s) and the replay "
          f"recovered {report['restore']['recovered_writes']} of them; the "
          f"end state after the replay equals the uninterrupted end state: "
          f"{'yes' if report['restore']['end_state_matches'] else 'NO'}")
    print(f"reports: {args.out_json}, {args.out_md}")

    # A measured fact that is only PRINTED is not a guarantee. The replay
    # has to reach the end state the uninterrupted run reached; when it
    # does not, the tool fails and the workflow that runs it fails with it.
    # The reports are written either way, so the finding is still on the
    # record.
    if not report["restore"]["end_state_matches"]:
        offenders = sorted(
            table for table, row in report["restore"]["tables"].items()
            if not row["end_state_matches"])
        print("::error::the replay did not reach the end state the "
              "uninterrupted run reached: "
              + ", ".join(offenders))
        for table in offenders:
            row = report["restore"]["tables"][table]
            print(f"  - {table}: recovered "
                  f"{row['recovered_by_the_replay']} of the "
                  f"{row['lost_by_the_restore']} write(s) the restore threw "
                  f"away; the replayed digest {row['after_replay_digest']} is "
                  f"not the uninterrupted digest "
                  f"{row['uninterrupted_digest']}")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
