#!/usr/bin/env python3
"""The reconciliation checks must be able to turn red.

A reconciler that only ever says "the counts match" is a ratchet, not a
gate. Each control below mutates the imported fixture in memory and
asserts that the specific finding appears. Nothing is written: the
fixtures on disk are only read.

Run:
    python3 -m unittest discover -s tools/reconcile -p 'test_reconcile.py'
"""

from __future__ import annotations

import copy
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
import sys
sys.path.insert(0, str(HERE))

import reconcile  # noqa: E402

FIXTURES = HERE / "fixtures"
SOURCE = FIXTURES / "source_two_tenants.json"
TARGET = FIXTURES / "target_two_tenants.json"


def load() -> tuple[dict, dict]:
    return (reconcile.load_dataset(SOURCE), reconcile.load_dataset(TARGET))


def codes(report: dict) -> set[str]:
    return {finding["code"] for finding in report["findings"]}


def target_row(target: dict, table: str, source_id: int) -> dict:
    for row in reconcile.rows_of(target, table):
        if row.get("source_id") == source_id:
            return row
    raise AssertionError(f"no {table} row for source id {source_id}")


class CommittedFixtureTest(unittest.TestCase):
    def test_committed_pair_reconciles_clean(self):
        source, target = load()
        report = reconcile.reconcile(source, target)
        self.assertTrue(report["ok"], report["findings"])

    def test_counts_are_reported_per_tenant(self):
        source, target = load()
        report = reconcile.reconcile(source, target)
        self.assertEqual(report["counts"]["courses"]["tenant-a"],
                         {"source": 2, "target": 2})
        self.assertEqual(report["counts"]["courses"]["tenant-b"],
                         {"source": 2, "target": 2})
        self.assertEqual(report["counts"]["enrollments"]["tenant-a"],
                         {"source": 5, "target": 5})
        self.assertEqual(report["counts"]["enrollments"]["tenant-b"],
                         {"source": 3, "target": 3})
        self.assertEqual(report["counts"]["submissions"]["tenant-a"],
                         {"source": 4, "target": 4})
        self.assertEqual(report["counts"]["submissions"]["tenant-b"],
                         {"source": 1, "target": 1})

    def test_rejected_row_is_quarantined_with_a_reason(self):
        source, target = load()
        report = reconcile.reconcile(source, target)
        self.assertEqual(len(report["rejections"]), 1)
        rejection = report["rejections"][0]
        self.assertEqual(rejection["table"], "courses")
        self.assertEqual(rejection["source_id"], 2003)
        self.assertTrue(rejection.get("reason"))
        # the quarantined row is not silently dropped: it is absent from
        # the import and reported
        self.assertNotIn(2003, [row["source_id"] for row in
                                reconcile.rows_of(target, "courses")])


class NegativeControlTest(unittest.TestCase):
    def test_cross_tenant_enrollment_is_detected(self):
        source, target = load()
        target = copy.deepcopy(target)
        # an A enrollment pointing at a B course
        target_row(target, "enrollments", 3002)["course_id"] = 902001
        report = reconcile.reconcile(source, target)
        self.assertFalse(report["ok"])
        self.assertIn("CROSS_TENANT", codes(report))

    def test_cross_tenant_submission_is_detected(self):
        source, target = load()
        target = copy.deepcopy(target)
        # a B user submitting into an A assignment
        target_row(target, "submissions", 7005)["assignment_id"] = 5001
        report = reconcile.reconcile(source, target)
        self.assertFalse(report["ok"])
        self.assertTrue({"CROSS_TENANT", "SUBMISSION_WITHOUT_ENROLLMENT"}
                        & codes(report))

    def test_grade_change_with_the_same_row_count_is_detected(self):
        source, target = load()
        target = copy.deepcopy(target)
        before = reconcile.reconcile(source, target)["counts"]
        target_row(target, "submissions", 7001)["score"] = 80
        report = reconcile.reconcile(source, target)
        after = report["counts"]
        self.assertEqual(before, after, "the control must not change any count")
        self.assertIn("GRADE_MISMATCH", codes(report))

    def test_null_grade_is_not_the_same_as_zero(self):
        source, target = load()
        target = copy.deepcopy(target)
        # an ungraded submission must not be able to become an explicit zero
        target_row(target, "submissions", 7002)["grade"] = "0"
        report = reconcile.reconcile(source, target)
        self.assertIn("GRADE_MISMATCH", codes(report))

    def test_excused_null_is_not_the_same_as_false(self):
        source, target = load()
        target = copy.deepcopy(target)
        target_row(target, "submissions", 7004)["excused"] = False
        report = reconcile.reconcile(source, target)
        self.assertIn("GRADE_MISMATCH", codes(report))

    def test_posted_date_change_is_detected(self):
        source, target = load()
        target = copy.deepcopy(target)
        target_row(target, "submissions", 7001)["posted_at"] = "2026-01-09T09:00:00Z"
        report = reconcile.reconcile(source, target)
        self.assertIn("GRADE_MISMATCH", codes(report))

    def test_orphan_relationship_is_detected(self):
        source, target = load()
        target = copy.deepcopy(target)
        target_row(target, "enrollments", 3002)["course_id"] = 999999
        report = reconcile.reconcile(source, target)
        self.assertIn("ORPHAN_FK", codes(report))

    def test_applying_the_same_import_twice_is_detected(self):
        source, target = load()
        target = copy.deepcopy(target)
        # the second application of the same input: the rows are there twice
        for table in reconcile.TABLES:
            target["tables"][table]["rows"] = (
                reconcile.rows_of(target, table) + reconcile.rows_of(target, table))
        report = reconcile.reconcile(source, target)
        self.assertFalse(report["ok"])
        self.assertTrue({"COUNT_DELTA", "DUPLICATE_KEY"} & codes(report))

    def test_mapping_that_uses_another_tenants_base_is_detected(self):
        source, target = load()
        target = copy.deepcopy(target)
        # the B course was mapped with the A base
        target_row(target, "courses", 2001)["id"] = 2001
        report = reconcile.reconcile(source, target)
        self.assertFalse(report["ok"])
        self.assertTrue({"MAPPING_INTEGRITY", "MAPPING_TENANT_LEAK"}
                        & codes(report))

    def test_dropping_the_quarantine_reason_is_detected(self):
        source, target = load()
        source = copy.deepcopy(source)
        source["rejections"] = []
        report = reconcile.reconcile(source, target)
        self.assertFalse(report["ok"])
        self.assertIn("COUNT_DELTA", codes(report))

    def test_missing_imported_row_is_detected(self):
        source, target = load()
        target = copy.deepcopy(target)
        target["tables"]["submissions"]["rows"] = [
            row for row in reconcile.rows_of(target, "submissions")
            if row.get("source_id") != 7005]
        report = reconcile.reconcile(source, target)
        self.assertIn("MISSING_TARGET_ROW", codes(report))


if __name__ == "__main__":
    unittest.main()
