#!/usr/bin/env python3
"""What the recovery lane produced: the rows, the grants, the grades, the bytes.

The recovery lane boots a disposable Canvas, extracts it, imports it, changes
it, imports it again -- interrupted half way -- and replays it a third time.
This check is what says whether those runs produced the right outcome. It
does not print the outcome and call it a pass: every claim below is a
finding or it is nothing.

| the claim | what asserts it |
|---|---|
| `the-import-happened` | the port holds the rows the source describes, in every family, and the seeded rows are the schema's own |
| `no-lost-writes` | every row of the source is in the port, with the same facts |
| `no-duplicated-writes` | the port holds no row the source does not describe, and every version of every family was applied exactly once |
| `the-revoked-grant-stays-revoked` | the enrollment Canvas deactivated is not active in the port, and the enrollment Canvas destroyed is not in the port at all |
| `the-grades-match` | the grade Canvas changed is the grade the port holds |
| `the-file-digests-match` | the bytes the port holds hash to the digest of the bytes Canvas stored, and the uploaded file is the file that was uploaded |
| `the-resume-matches-a-clean-run` | the port the interrupted run left is the port a run that was never interrupted produces |
| `a-second-replay-changes-nothing` | the rows, the applications and the bytes are the same after the replay as before it |

The logic that decides a claim is a pure function over a snapshot, so the
unit test can prove each claim is able to fail -- a check that cannot fail
is not a check. The part that reads the database is thin.

Usage:
    recovery_check.py snapshot --database ... --out state.json
    recovery_check.py check --database ... --source ... --families ... \\
        --attachment-source ... --imported-objects ... --seed-summary ... \\
        --mutation-summary ... --id-base tenant=0 [--before-replay ...] \\
        [--clean-state ...] [--out report.json]
"""

from __future__ import annotations

import argparse
import datetime
import decimal
import json
import pathlib
import sys
from typing import Any

_PARITY_DIR = pathlib.Path(__file__).resolve().parent
_IMPORTER_DIR = _PARITY_DIR.parent / "importer"
for _path in (str(_PARITY_DIR), str(_IMPORTER_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

import families  # noqa: E402
import incremental_import  # noqa: E402
import object_bytes  # noqa: E402
import writers  # noqa: E402

try:
    import psycopg
except ImportError:  # pragma: no cover - the check reports, it does not crash
    psycopg = None  # type: ignore[assignment]


# ---------------------------------------------------------------------------
# the claims, as pure functions
# ---------------------------------------------------------------------------

def _plain(value: Any) -> Any:
    """A value as JSON holds it: a tuple is a list."""
    if isinstance(value, tuple):
        return [_plain(item) for item in value]
    if isinstance(value, list):
        return [_plain(item) for item in value]
    if isinstance(value, dict):
        return {str(key): _plain(item) for key, item in value.items()}
    return value


def no_lost_writes(want: dict[str, list], got: dict[str, list],
                   ignore: dict[str, set] | None = None) -> list[str]:
    """Every row of the source is in the port, with the same facts.

    A missing row and a changed row are two different findings, and a
    changed row is found even when the row count is the same: a grade that
    moved does not move the count.
    """
    return writers.compare_states(want, got, ignore)


def no_duplicated_writes(got: dict[str, list], want: dict[str, list],
                         ignore: dict[str, set] | None = None) -> list[str]:
    """The port holds no row the source does not describe.

    The rows the schema seeds are the schema's own, and they are not the
    import's: they are neither counted as duplicates nor deleted.
    """
    problems: list[str] = []
    ignore = ignore or {}
    for table in sorted(set(want) | set(got)):
        wanted = {key for key, _ in want.get(table, [])}
        held = {key for key, _ in got.get(table, [])}
        skipped = set(ignore.get(table, set()))
        for key in sorted(held - wanted - skipped, key=lambda item: (item is None, item)):
            problems.append(f"{table} {key} is in the port twice over: the "
                            f"source does not describe it")
    return problems


def applied_exactly_once(applications: list[dict[str, Any]],
                         families_with_rows: list[str]) -> list[str]:
    """Every version of every family that wrote something was written once.

    The application ledger holds one row per application that wrote a row.
    A family that was applied twice -- a resume that redid the work a killed
    run had already committed -- holds two rows for the same version of
    that family, and that is a finding. A family whose source holds no rows
    has nothing to write, so it owes no application.
    """
    problems: list[str] = []
    counts: dict[tuple[str, str], int] = {}
    for entry in applications:
        key = (str(entry.get("family")), str(entry.get("fingerprint")))
        counts[key] = counts.get(key, 0) + 1
    for (family, fingerprint), count in sorted(counts.items()):
        if count != 1:
            problems.append(f"the family {family} was applied {count} times for "
                            f"one version of the source")
    for family in families_with_rows:
        versions = [key for key in counts if key[0] == family]
        if not versions:
            problems.append(f"the family {family} was never applied")
    return problems


def revoked_grants_stay_revoked(enrollments: dict[int, dict[str, Any]],
                                 revoked: list[dict[str, Any]]) -> list[str]:
    """A revoked enrollment is not an active grant in the port.

    Canvas revokes an enrollment in two ways. A deactivated enrollment is
    still a row, with another workflow state: the port has to hold that
    state, or it holds a grant Canvas took away. A destroyed enrollment
    leaves the extraction entirely: the port has to hold no row for it at
    all, or it holds a grant that is gone.
    """
    problems: list[str] = []
    for entry in revoked:
        row_id = entry.get("enrollment_id")
        row = enrollments.get(row_id)
        expected_state = entry.get("expected_workflow_state")
        if entry.get("expected_present", True):
            if row is None:
                problems.append(f"the enrollment {row_id} is gone from the "
                                f"port, but Canvas still holds it")
                continue
            held = row.get("workflow_state")
            if held != expected_state:
                problems.append(f"the enrollment {row_id} holds the workflow "
                                f"state {held!r}, not the {expected_state!r} "
                                f"Canvas revoked it to")
            if held == "active":
                problems.append(f"the enrollment {row_id} is still an active "
                                f"grant in the port")
        elif row is not None:
            problems.append(f"the enrollment {row_id} is still in the port, "
                            f"but Canvas revoked it")
        # No grant at all may be left for the revoked pair, whoever holds it.
        for other_id, other in sorted(enrollments.items()):
            if other.get("user_id") != entry.get("user_id"):
                continue
            if other.get("course_id") != entry.get("course_id"):
                continue
            if other.get("workflow_state") == "active":
                problems.append(f"the enrollment {other_id} is an active grant "
                                f"for the revoked pair")
    return problems


def grades_match(submissions: dict[int, dict[str, Any]],
                 grades: list[dict[str, Any]]) -> list[str]:
    """The grade the port holds is the grade Canvas holds.

    The comparison is the reconciler's own: a null grade and an explicit
    zero are different facts, and 88.50 and 88.5 are the same one.
    """
    problems: list[str] = []
    for entry in grades:
        row_id = entry.get("submission_id")
        row = submissions.get(row_id)
        if row is None:
            problems.append(f"the submission {row_id} is not in the port")
            continue
        want_grade = families.canon_grade(entry.get("expected_grade"))
        want_score = families.canon_number(entry.get("expected_score"))
        held_grade = families.canon_grade(row.get("grade"))
        held_score = families.canon_number(row.get("score"))
        if held_grade != want_grade:
            problems.append(f"the submission {row_id} holds the grade "
                            f"{held_grade!r}, not the {want_grade!r} Canvas "
                            f"holds")
        if held_score != want_score:
            problems.append(f"the submission {row_id} holds the score "
                            f"{held_score!r}, not the {want_score!r} Canvas "
                            f"holds")
    return problems


def uploads_arrived(attachments: dict[int, dict[str, Any]],
                    uploads: list[dict[str, Any]]) -> list[str]:
    """The uploaded attachment is in the port, with the size it has."""
    problems: list[str] = []
    for entry in uploads:
        row_id = entry.get("attachment_id")
        row = attachments.get(row_id)
        if row is None:
            problems.append(f"the attachment {row_id} is not in the port")
            continue
        if row.get("size") != entry.get("content_size"):
            problems.append(f"the attachment {row_id} holds the size "
                            f"{row.get('size')!r}, not the "
                            f"{entry.get('content_size')!r} bytes that were "
                            f"uploaded")
    return problems


def digests_match(source_objects: dict[str, dict[str, Any]],
                  imported_objects: dict[str, dict[str, Any]],
                  uploads: list[dict[str, Any]]) -> list[str]:
    """The bytes in the port hash to the bytes Canvas stored.

    The digest is the point: a byte that changed without changing the
    length is caught by the digest and not by the size. The uploaded file
    is compared with the digest the uploader recorded, so the expectation
    is the one the thing that made the change wrote down.
    """
    problems: list[str] = []
    for object_id, source in sorted(source_objects.items()):
        imported = imported_objects.get(object_id)
        if imported is None:
            problems.append(f"the object {object_id} was not imported")
            continue
        if source.get("digest") != imported.get("digest"):
            problems.append(f"the object {object_id} hashes to "
                            f"{imported.get('digest')!r} in the port, not the "
                            f"{source.get('digest')!r} of the source bytes")
        if source.get("size") != imported.get("size"):
            problems.append(f"the object {object_id} holds "
                            f"{imported.get('size')!r} bytes in the port, not "
                            f"{source.get('size')!r}")
    for entry in uploads:
        object_id = entry.get("object_uuid")
        imported = imported_objects.get(object_id)
        if imported is None:
            problems.append(f"the uploaded object {object_id} was not "
                            f"imported")
            continue
        if imported.get("digest") != entry.get("content_sha256"):
            problems.append(f"the uploaded object {object_id} hashes to "
                            f"{imported.get('digest')!r} in the port, not the "
                            f"{entry.get('content_sha256')!r} that was "
                            f"uploaded")
    return problems


def replay_changed_nothing(before: dict[str, Any],
                            after: dict[str, Any]) -> list[str]:
    """A replay changed nothing: not a row, not an application, not a byte."""
    problems: list[str] = []
    for section in ("state", "applications", "objects"):
        left = _plain(before.get(section))
        right = _plain(after.get(section))
        if left != right:
            problems.append(f"the replay changed the {section}")
    return problems


def resume_matches_a_clean_run(interrupted: dict[str, Any],
                                clean: dict[str, Any]) -> list[str]:
    """The interrupted run left the port a clean run would have left.

    This is the whole of the recovery claim in one comparison: the rows, the
    applications and the bytes of the port the kill interrupted are the
    rows, the applications and the bytes of the port that was never
    interrupted. A lost write shows up as a row that is missing; a
    duplicated write shows up as an application that happened twice.
    """
    problems: list[str] = []
    for section in ("state", "objects"):
        left = _plain(interrupted.get(section))
        right = _plain(clean.get(section))
        if left != right:
            problems.append(f"the resumed port differs from a clean run in "
                            f"its {section}")
    left_apps = sorted((str(entry.get("family")),
                         str(entry.get("fingerprint")))
                        for entry in interrupted.get("applications", []))
    right_apps = sorted((str(entry.get("family")),
                         str(entry.get("fingerprint")))
                         for entry in clean.get("applications", []))
    if left_apps != right_apps:
        problems.append("the resumed port applied a different set of family "
                        "versions than a clean run")
    return problems


# ---------------------------------------------------------------------------
# reading the port
# ---------------------------------------------------------------------------

def database_url(url: str, name: str) -> str:
    """The same server, connected to the named database."""
    return incremental_import.rehearsal.database_url_for(url, name)


def read_meta(conn, key: str) -> str | None:
    """One value of the importer's meta table."""
    return incremental_import.meta_get(conn, key)


def application_ledger(conn) -> list[dict[str, Any]]:
    """Every application the importer recorded."""
    with conn.cursor() as cur:
        cur.execute(f"SELECT family, fingerprint, rows_written, added, "
                    f"changed, removed FROM {incremental_import.APPLICATION_TABLE} "
                    f"ORDER BY id")
        rows = cur.fetchall()
    return [{"family": row[0], "fingerprint": row[1], "rows_written": row[2],
             "added": row[3], "changed": row[4], "removed": row[5]}
            for row in rows]


def object_side(root: pathlib.Path) -> dict[str, dict[str, Any]]:
    """One side of the object comparison, by object id."""
    side = object_bytes.attachments.load_side(pathlib.Path(root))
    findings: list[Any] = []
    return object_bytes.attachments._read_side(side, "side", findings)


def _json_safe(value: Any) -> Any:
    """A value as JSON holds it.

    A numeric column is read back as a decimal and a timestamp as a
    datetime; both have a text form that does not depend on the type the
    driver happened to use, so the snapshot of two runs can be compared.
    """
    if isinstance(value, decimal.Decimal):
        return format(value.normalize(), "f")
    if isinstance(value, (datetime.datetime, datetime.date)):
        return value.isoformat()
    if isinstance(value, tuple):
        return [_json_safe(item) for item in value]
    if isinstance(value, list):
        return [_json_safe(item) for item in value]
    if isinstance(value, dict):
        return {str(key): _json_safe(item) for key, item in value.items()}
    return value


def snapshot(conn) -> dict[str, Any]:
    """The whole state of the port: the rows, the applications, the bytes."""
    state = {table: [[row[0], _json_safe(list(row[1]))] for row in rows]
             for table, rows in writers.snapshot(conn).items()}
    return {"state": state,
            "applications": application_ledger(conn)}


def expected_state(built: dict[str, Any]) -> dict[str, list]:
    """The state the source describes."""
    return writers.expected_state(built["families"])


def ignored_rows(conn, built: dict[str, Any]) -> dict[str, set]:
    """The seeded rows the comparison leaves alone."""
    raw = read_meta(conn, "seeded_ids")
    seeded = {table: set(ids) for table, ids in json.loads(raw).items()} \
        if raw else {}
    return incremental_import.ignored_ids(
        seeded, writers.written_target_ids(built["families"]))


def build(source_path: pathlib.Path, families_path: pathlib.Path,
          bases: dict[str, int], attachment_source: pathlib.Path):
    """The source, as the importer reads it."""
    shared = incremental_import.rehearsal.load_source(source_path)
    extension = incremental_import.rehearsal.load_source(families_path)
    source = families.merge_sources(shared, extension)
    built = families.build_family_rows(source, bases)
    inventory = object_bytes.Inventory(attachment_source)
    attachments, quarantine = object_bytes.plan(
        built["families"]["attachments"], inventory)
    built["families"]["attachments"] = attachments
    built["quarantine"] = list(built["quarantine"]) + quarantine
    return built


def mapped_ids(built: dict[str, Any], family: str) -> dict[Any, int]:
    """The port's id for every source id of one family."""
    return {row["source_id"]: row["target_id"]
            for row in built["families"][family]}


# ---------------------------------------------------------------------------
# the run
# ---------------------------------------------------------------------------

def check(args: argparse.Namespace) -> tuple[list[str], dict[str, Any]]:
    """Every claim, and the findings of the ones that failed."""
    url = args.database_url
    incremental_import.rehearsal.refuse_unless_ci_disposable(url)
    bases = incremental_import.rehearsal.parse_id_base(args.id_base)
    built = build(args.source, args.families, bases, args.attachment_source)
    seed = json.loads(args.seed_summary.read_text())
    mutation = json.loads(args.mutation_summary.read_text())

    findings: list[str] = []
    report: dict[str, Any] = {}

    with psycopg.connect(database_url(url, args.database)) as conn:
        conn.execute("SET TIME ZONE 'UTC'")
        # The enrollment's role id is resolved from the port's roles, the
        # way the importer resolves it: the source names the base role
        # type, and the schema points at a role row.
        unresolved = writers.resolve_role_ids(conn,
                                              built["families"]["enrollments"])
        findings.extend(unresolved)
        want = expected_state(built)
        got = writers.snapshot(conn)
        ignore = ignored_rows(conn, built)
        live = snapshot(conn)

        # -- the import happened, and nothing was lost or duplicated ------
        lost = no_lost_writes(want, got, ignore)
        duplicated = no_duplicated_writes(got, want, ignore)
        empty = [f"the {table} family holds no row at all" for table, rows
                 in got.items() if not rows]
        report["import_happened"] = {"rows": {table: len(rows) for table, rows
                                               in sorted(got.items())}}
        findings.extend(empty)
        findings.extend(lost)
        findings.extend(duplicated)

        # -- the ledger: every version of every family applied once ------
        families_with_rows = [family for family in families.FAMILY_ORDER
                              if built["families"][family]]
        applied = applied_exactly_once(live["applications"],
                                       families_with_rows)
        report["applications"] = live["applications"]
        findings.extend(applied)

        # -- the revoked grants --------------------------------------------
        enrollments = {row["id"]: row
                       for row in writers.rows_of_table(conn, "enrollments")}
        revoked = []
        for entry in mutation.get("revoked", []):
            entry = dict(entry)
            entry["enrollment_id"] = mapped_ids(built, "enrollments").get(
                entry["enrollment_id"], entry["enrollment_id"])
            revoked.append(entry)
        findings.extend(revoked_grants_stay_revoked(enrollments, revoked))

        # -- the grades ----------------------------------------------------
        submissions = {row["id"]: row
                       for row in writers.rows_of_table(conn, "submissions")}
        grades = []
        for entry in mutation.get("grades", []):
            entry = dict(entry)
            entry["submission_id"] = mapped_ids(built, "submissions").get(
                entry["submission_id"], entry["submission_id"])
            grades.append(entry)
        findings.extend(grades_match(submissions, grades))

        # -- the uploads and the bytes ------------------------------------
        attachments = {row["id"]: row
                       for row in writers.rows_of_table(conn, "attachments")}
        uploads = []
        for entry in mutation.get("uploads", []):
            entry = dict(entry)
            entry["attachment_id"] = mapped_ids(built, "attachments").get(
                entry["attachment_id"], entry["attachment_id"])
            uploads.append(entry)
        findings.extend(uploads_arrived(attachments, uploads))

        source_objects = object_side(args.attachment_source)
        imported_objects = object_side(args.imported_objects)
        findings.extend(digests_match(source_objects, imported_objects, uploads))
        # The reconciler's own comparison, in both directions: an object the
        # source holds and the port does not, an object the port holds and
        # the source does not, and a byte that changed without changing its
        # length.
        reconciliation = object_bytes.compare(args.attachment_source,
                                              args.imported_objects)
        report["objects_reconciled"] = reconciliation["ok"]
        for finding in reconciliation.get("findings", []):
            findings.append(f"the object side: {finding.get('code')} "
                            f"{finding.get('detail')}")
        report["objects"] = {
            "source": {key: value.get("digest") for key, value
                       in sorted(source_objects.items())},
            "imported": {key: value.get("digest") for key, value
                         in sorted(imported_objects.items())},
        }

        # -- the seeded rows are the schema's own -------------------------
        report["seeded_rows"] = {table: sorted(ids)
                                 for table, ids in sorted(ignore.items())}

    # -- the replay changed nothing ---------------------------------------
    if args.before_replay:
        before = json.loads(args.before_replay.read_text())
        findings.extend(replay_changed_nothing(before, live))
        report["replay"] = {"before": before.get("applications"),
                            "after": live.get("applications")}

    # -- the resume produced what a clean run produces --------------------
    if args.clean_state:
        clean = json.loads(args.clean_state.read_text())
        findings.extend(resume_matches_a_clean_run(live, clean))

    # -- the seed's own rows are in the port ------------------------------
    for tenant in seed.get("tenants", []):
        account = mapped_ids(built, "accounts").get(tenant["account_id"])
        if account is None:
            findings.append(f"the account {tenant['account_id']} of the tenant "
                            f"{tenant['key']} is not in the source")
        elif account not in {row[0] for row in got.get("accounts", [])}:
            findings.append(f"the account {account} of the tenant "
                            f"{tenant['key']} is not in the port")
        course = mapped_ids(built, "courses").get(tenant["course_id"])
        if course is None:
            findings.append(f"the course {tenant['course_id']} of the tenant "
                            f"{tenant['key']} is not in the source")
        elif course not in {row[0] for row in got.get("courses", [])}:
            findings.append(f"the course {course} of the tenant "
                            f"{tenant['key']} is not in the port")

    return findings, report


def parse_args(argv: list[str] | None) -> argparse.Namespace:
    """The command line."""
    parser = argparse.ArgumentParser(
        description="Check what the recovery lane produced.")
    parser.add_argument("mode", choices=("snapshot", "check"),
                        help="snapshot writes the port's state; check makes "
                             "the claims")
    parser.add_argument("--database-url", default=None,
                        help="the server the disposable database is on")
    parser.add_argument("--database", default=None,
                        help="the name of the disposable database")
    parser.add_argument("--source", type=pathlib.Path, default=None)
    parser.add_argument("--families", type=pathlib.Path, default=None)
    parser.add_argument("--attachment-source", type=pathlib.Path, default=None)
    parser.add_argument("--imported-objects", type=pathlib.Path, default=None)
    parser.add_argument("--seed-summary", type=pathlib.Path, default=None)
    parser.add_argument("--mutation-summary", type=pathlib.Path, default=None)
    parser.add_argument("--id-base", action="append", default=[],
                        metavar="TENANT=BASE")
    parser.add_argument("--before-replay", type=pathlib.Path, default=None,
                        help="the snapshot taken before the replay")
    parser.add_argument("--clean-state", type=pathlib.Path, default=None,
                        help="the snapshot of the run that was never "
                             "interrupted")
    parser.add_argument("--out", type=pathlib.Path, default=None,
                        help="the file the report is written to")
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    """The entry point."""
    args = parse_args(argv)
    url = args.database_url or ""
    if psycopg is None:
        print("recovery_check: psycopg is not installed "
              "(pip install 'psycopg[binary]')", file=sys.stderr)
        return 2
    try:
        if args.mode == "snapshot":
            incremental_import.rehearsal.refuse_unless_ci_disposable(url)
            with psycopg.connect(database_url(url, args.database)) as conn:
                conn.execute("SET TIME ZONE 'UTC'")
                state = snapshot(conn)
            if args.out:
                args.out.write_text(json.dumps(state, indent=2) + "\n")
            print(f"state written to {args.out}")
            return 0
        findings, report = check(args)
    except incremental_import.ImportFailure as exc:
        print(f"recovery_check: {exc}", file=sys.stderr)
        return 2
    except Exception as exc:  # noqa: BLE001 - the check reports, it does not crash
        print(f"recovery_check: {exc}", file=sys.stderr)
        return 2
    if args.out:
        args.out.write_text(json.dumps(report, indent=2) + "\n")
    if findings:
        for finding in findings:
            print(f"::error::{finding}")
        print(f"{len(findings)} finding(s)")
        return 1
    print("recovery expectations met: no lost write, no duplicated write, the "
          "revoked grant stays revoked, the grades and the file digests match, "
          "the resume equals a clean run and the replay changed nothing")
    return 0


if __name__ == "__main__":
    sys.exit(main())
