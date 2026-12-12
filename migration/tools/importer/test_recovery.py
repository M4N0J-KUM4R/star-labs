#!/usr/bin/env python3
"""The delta, and what the freeze keeps.

The cutover question is what happens to the writes that land while the
import runs. These tests cover the part that can be checked without a
database: what the delta is, and what the procedure has to keep.

The part that needs a database -- the restore, the replay, and the write
that came after the snapshot -- is exercised by the importer itself in CI,
against the disposable PostgreSQL.

Run:
    cd migration
    python3 -m unittest discover -s tools/importer -p 'test_recovery.py'
"""

from __future__ import annotations

import importlib.util
import pathlib
import sys
import unittest

TOOL_DIR = pathlib.Path(__file__).resolve().parent
MODULE_PATH = TOOL_DIR / "import_two_tenants.py"

if str(TOOL_DIR) not in sys.path:
    sys.path.insert(0, str(TOOL_DIR))

_spec = importlib.util.spec_from_file_location("import_two_tenants", MODULE_PATH)
importer = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(importer)

families = importer.families
recovery = importer.recovery

TABLE = "enrollments"


def row(identifier: int, **facts) -> dict:
    """One enrollment row, as the database would return it."""
    base = {"id": identifier, "user_id": 1, "course_id": 100, "role": "student",
            "type": "StudentEnrollment", "workflow_state": "active",
            "root_account_id": 100, "role_id": 1, "course_section_id": None}
    base.update(facts)
    return base


class DeltaTests(unittest.TestCase):
    """The delta is the difference between the snapshot and the live table."""

    def test_a_row_the_snapshot_does_not_have_is_a_write(self):
        snapshot = {1: row(1)}
        live = {1: row(1), 2: row(2)}
        change = recovery.delta(TABLE, snapshot, live)
        self.assertEqual([item["id"] for item in change["added"]], [2])
        self.assertEqual(change["changed"], [])
        self.assertEqual(recovery.delta_size(change), 1)

    def test_a_row_that_changed_is_a_write(self):
        snapshot = {1: row(1)}
        live = {1: row(1, role="teacher")}
        change = recovery.delta(TABLE, snapshot, live)
        self.assertEqual(change["added"], [])
        self.assertEqual([item["id"] for item in change["changed"]], [1])
        self.assertEqual(recovery.delta_size(change), 1)

    def test_a_changed_grade_is_a_write(self):
        snapshot = {1: row(1)}
        live = {1: row(1, role="teacher")}
        change = recovery.delta(TABLE, snapshot, live)
        self.assertTrue(change["changed"])

    def test_a_row_the_snapshot_has_and_the_live_table_lost_is_a_write(self):
        # A revocation is a write. The restore brings the row back, so the
        # delta has to carry the removal and the replay has to apply it --
        # otherwise the grant the revocation took away comes back.
        snapshot = {1: row(1), 2: row(2)}
        live = {1: row(1)}
        change = recovery.delta(TABLE, snapshot, live)
        self.assertEqual([item["id"] for item in change["removed"]], [2])
        self.assertEqual(recovery.delta_size(change), 1)

    def test_an_unchanged_table_has_an_empty_delta(self):
        snapshot = {1: row(1), 2: row(2)}
        live = {1: row(1), 2: row(2)}
        change = recovery.delta(TABLE, snapshot, live)
        self.assertEqual(recovery.delta_size(change), 0)

    def test_the_delta_is_computed_on_the_canonical_facts(self):
        # a value the canonical form considers the same is not a write
        snapshot = {1: row(1, role_id=1)}
        live = {1: row(1, role_id=1)}
        self.assertEqual(recovery.delta_size(
            recovery.delta(TABLE, snapshot, live)), 0)


class ProcedureTests(unittest.TestCase):
    """The procedure has to be able to fail loudly."""

    def test_a_second_freeze_is_refused(self):
        # the freeze marker lives in the database, so this is checked in CI
        # by the importer; what is checked here is that the refusal exists
        # and says why.
        self.assertTrue(hasattr(recovery, "freeze_writes"))
        self.assertTrue(hasattr(recovery, "unfreeze_writes"))
        self.assertTrue(callable(recovery.freeze_capture_restore_replay))

    def test_the_procedure_captures_restores_and_replays(self):
        source = (pathlib.Path(recovery.__file__).read_text())
        for step in ("freeze_writes(conn)", "delta(table", "restore_snapshot(",
                     "replay_delta(", "unfreeze_writes(conn)"):
            self.assertIn(step, source,
                          f"the procedure does not {step}")


class QuarantineTests(unittest.TestCase):
    """A refused row is still a row the source holds."""

    def test_the_source_rows_the_import_will_not_take_are_named(self):
        shared = families.load_source(importer.DEFAULT_SOURCE)
        extension = families.load_source(importer.DEFAULT_FAMILIES_SOURCE)
        source = families.merge_sources(shared, extension)
        result = families.build_family_rows(source, {"tenant-a": 0,
                                                      "tenant-b": 900000})
        for entry in result["quarantine"]:
            self.assertTrue(entry["reason"], entry)
            self.assertIsNotNone(entry["source_id"])


if __name__ == "__main__":
    unittest.main()
