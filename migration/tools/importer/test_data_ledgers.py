#!/usr/bin/env python3
"""Tests for the data ledger (DATA-02) and the delta ledger (DATA-03).

Every claim the ledgers make is exercised here with a case that holds AND
with a case that must be found.
"""

from __future__ import annotations

import json
import pathlib
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parents[1] / "reconcile"))

import delta_ledger  # noqa: E402
import family_ledger  # noqa: E402


class CanonicalTest(unittest.TestCase):
    def test_a_null_is_not_the_same_as_a_missing_value(self):
        self.assertNotEqual(family_ledger.canonical_value(None),
                            family_ledger.canonical_value(""))

    def test_a_naive_and_an_aware_timestamp_are_the_same_instant(self):
        import datetime
        naive = datetime.datetime(2026, 1, 2, 3, 4, 5)
        aware = datetime.datetime(2026, 1, 2, 3, 4, 5,
                                  tzinfo=datetime.timezone.utc)
        self.assertEqual(family_ledger.canonical_value(naive),
                         family_ledger.canonical_value(aware))

    def test_a_decimal_and_a_float_are_the_same_number(self):
        import decimal
        self.assertEqual(family_ledger.canonical_value(decimal.Decimal("100.00")),
                         family_ledger.canonical_value(100.0))

    def test_a_digest_changes_when_a_fact_changes(self):
        left = {"id": 1, "grade": "91"}
        right = {"id": 1, "grade": "80"}
        self.assertNotEqual(
            family_ledger.canonical_digest(left, ["id", "grade"]),
            family_ledger.canonical_digest(right, ["id", "grade"]))


class QuarantineTest(unittest.TestCase):
    def test_the_importer_s_own_refusals_are_read(self):
        report = {"quarantined": [
            {"family": "roles", "table": "roles", "source_id": 1,
             "reason": "built in"},
            {"family": "roles", "table": "roles", "source_id": 2,
             "reason": "built in"}]}
        out = family_ledger.quarantine_map(report)
        self.assertEqual(out["roles"], {1, 2})

    def test_a_report_with_no_refusals_reads_as_no_refusals(self):
        self.assertEqual(family_ledger.quarantine_map({}), {})
        self.assertEqual(family_ledger.quarantine_map({"quarantined": None}), {})


class AccountFamilyTest(unittest.TestCase):
    family = {
        "key": "courses",
        "pairs": [("id", "id"), ("name", "name"),
                  ("workflow_state", "workflow_state")],
    }

    def test_a_row_in_both_places_with_the_same_facts_is_matched(self):
        src = [{"id": 1, "name": "A", "workflow_state": "available"}]
        port = {1: {"id": 1, "name": "A", "workflow_state": "available"}}
        out = family_ledger.account_family(self.family, src, port, set())
        self.assertEqual(out["imported"], 1)
        self.assertEqual(out["matched"], 1)
        self.assertEqual(out["missing"], 0)
        self.assertEqual(out["unmatched"], 0)

    def test_a_row_the_port_does_not_have_is_missing_and_unexplained(self):
        src = [{"id": 1, "name": "A", "workflow_state": "available"}]
        out = family_ledger.account_family(self.family, src, {}, set())
        self.assertEqual(out["missing"], 1)
        self.assertEqual(out["missing_ids"], [1])
        self.assertEqual(out["imported"], 0)

    def test_a_refused_row_is_quarantined_not_missing(self):
        src = [{"id": 1, "name": "A", "workflow_state": "available"}]
        out = family_ledger.account_family(self.family, src, {}, {1})
        self.assertEqual(out["quarantined"], 1)
        self.assertEqual(out["missing"], 0)

    def test_a_row_that_differs_with_no_named_mapping_is_unmatched(self):
        src = [{"id": 1, "name": "A", "workflow_state": "available"}]
        port = {1: {"id": 1, "name": "B", "workflow_state": "available"}}
        out = family_ledger.account_family(self.family, src, port, set())
        self.assertEqual(out["unmatched"], 1)
        self.assertEqual(out["unmatched_ids"], [1])

    def test_a_named_transformation_is_a_transformation_not_a_mismatch(self):
        family = dict(self.family)
        family["key"] = "assignments"
        family["pairs"] = [("id", "id"), ("points_possible", "points_possible")]
        src = [{"id": 1, "points_possible": None}]
        port = {1: {"id": 1, "points_possible": 0.0}}
        out = family_ledger.account_family(family, src, port, set())
        self.assertEqual(out["transformed"], 1)
        self.assertEqual(out["unmatched"], 0)
        self.assertIn("points_possible", out["transformed_rows"][0]["columns"])
        self.assertTrue(out["transformed_rows"][0]["rules"]["points_possible"])

    def test_the_two_sides_name_the_same_fact_differently(self):
        # Canvas' assignment carries the course in `context_id`; the port
        # carries it in `course_id`. The pair list is what says so.
        family = dict(self.family)
        family["key"] = "assignments"
        family["pairs"] = [("id", "id"), ("context_id", "course_id")]
        src = [{"id": 1, "context_id": 7}]
        port = {1: {"id": 1, "course_id": 7}}
        out = family_ledger.account_family(family, src, port, set())
        self.assertEqual(out["matched"], 1)
        self.assertEqual(out["unmatched"], 0)


class DeltaTest(unittest.TestCase):
    def test_a_new_row_is_an_addition(self):
        change = delta_ledger.delta_of([], [{"id": 1, "name": "A"}])
        self.assertEqual(len(change["added"]), 1)
        self.assertEqual(len(change["changed"]), 0)
        self.assertEqual(len(change["removed"]), 0)

    def test_a_changed_fact_is_a_change_not_an_addition(self):
        change = delta_ledger.delta_of([{"id": 1, "grade": "91"}],
                                       [{"id": 1, "grade": "80"}])
        self.assertEqual(len(change["changed"]), 1)
        self.assertEqual(len(change["added"]), 0)

    def test_a_row_that_is_gone_is_a_removal(self):
        change = delta_ledger.delta_of([{"id": 1}], [])
        self.assertEqual(len(change["removed"]), 1)

    def test_the_restore_throws_the_writes_away_and_the_replay_brings_them_back(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            before = root / "before"
            after = root / "after"
            before.mkdir()
            after.mkdir()
            (before / "source.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [],
                "tables": {"submissions": {"rows": [
                    {"id": 1, "grade": "91", "score": 91}]}}}))
            (before / "families.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [],
                "tables": {}}))
            (after / "source.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [],
                "tables": {"submissions": {"rows": [
                    {"id": 1, "grade": "80", "score": 80},
                    {"id": 2, "grade": "70", "score": 70}]}}}))
            (after / "families.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [],
                "tables": {}}))
            report = delta_ledger.build_delta_ledger(before, after)
            self.assertEqual(report["totals"]["added"], 1)
            self.assertEqual(report["totals"]["changed"], 1)
            restore = report["restore"]
            self.assertEqual(restore["lost_writes"], 2)
            # the restore plus the replay reaches the uninterrupted end
            self.assertTrue(restore["end_state_matches"])
            table = restore["tables"]["submissions"]
            self.assertNotEqual(table["restored_digest"],
                                table["uninterrupted_digest"])
            self.assertEqual(table["after_replay_digest"],
                             table["uninterrupted_digest"])

    def test_the_report_says_what_a_restore_does_not_guarantee(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            (root / "source.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [], "tables": {}}))
            (root / "families.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [], "tables": {}}))
            report = delta_ledger.build_delta_ledger(root, root)
            guarantees = report["guarantees"]
            self.assertTrue(guarantees["a_restore_does_not_guarantee"])
            joined = " ".join(guarantees["a_restore_does_not_guarantee"])
            self.assertIn("not write rollback", joined)
            self.assertEqual(len(guarantees["the_two_ways_back"]), 2)

    def test_a_revoked_row_does_not_come_back_after_the_replay(self):
        # The resurrect: a row the after state does not hold was deleted
        # after the snapshot, so the restore brings it back and the replay
        # has to take it away again. A replay that only adds and changes
        # leaves the revoked row in place -- and the grant comes back.
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            before = root / "before"
            after = root / "after"
            before.mkdir()
            after.mkdir()
            (before / "source.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [],
                "tables": {"enrollments": {"rows": [
                    {"id": 1, "workflow_state": "active"},
                    {"id": 2, "workflow_state": "active"}]}}}))
            (before / "families.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [], "tables": {}}))
            (after / "source.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [],
                "tables": {"enrollments": {"rows": [
                    {"id": 1, "workflow_state": "active"}]}}}))
            (after / "families.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [], "tables": {}}))
            report = delta_ledger.build_delta_ledger(before, after)
            self.assertEqual(report["totals"]["removed"], 1)
            restore = report["restore"]
            table = restore["tables"]["enrollments"]
            # the restore threw the revocation away, and the replay applied
            # it: the end state is the uninterrupted end state.
            self.assertEqual(table["lost_by_the_restore"], 1)
            self.assertEqual(table["recovered_by_the_replay"], 1)
            self.assertTrue(table["end_state_matches"])
            self.assertEqual(table["after_replay_digest"],
                             table["uninterrupted_digest"])
            self.assertTrue(restore["end_state_matches"])

    def test_the_recovered_writes_are_measured_not_asserted(self):
        # The count of the writes the replay brought back is counted by
        # looking at the replayed state. A delta that holds a write the
        # replay did not make is not a recovered write.
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            before = root / "before"
            after = root / "after"
            before.mkdir()
            after.mkdir()
            (before / "source.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [],
                "tables": {"submissions": {"rows": [
                    {"id": 1, "grade": "91"}]}}}))
            (before / "families.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [], "tables": {}}))
            (after / "source.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [],
                "tables": {"submissions": {"rows": [
                    {"id": 1, "grade": "80"}]}}}))
            (after / "families.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [], "tables": {}}))
            report = delta_ledger.build_delta_ledger(before, after)
            restore = report["restore"]
            table = restore["tables"]["submissions"]
            self.assertEqual(table["lost_by_the_restore"], 1)
            self.assertEqual(table["recovered_by_the_replay"], 1)
            self.assertEqual(restore["recovered_writes"], 1)

    def test_the_tool_fails_when_the_replay_does_not_reach_the_end_state(self):
        # A measured fact that is only PRINTED is not a guarantee. The tool
        # has to exit non-zero when the replay does not reach the
        # uninterrupted end state, so the workflow that runs it fails too.
        #
        # The broken replay is injected rather than built from data: with
        # the fix in place the removal case reaches the end state, and a
        # gate that only fires on data nobody can produce is not a gate.
        broken = {
            "totals": {"added": 0, "changed": 0, "removed": 1},
            "families": {"enrollments": {
                "before_rows": 1, "after_rows": 0, "added": 0, "changed": 0,
                "removed": 1, "added_ids": [], "changed_ids": [],
                "removed_ids": [1], "newest_change_at": None,
                "before_digest": "a", "after_digest": "c"}},
            "restore": {
                "tables": {"enrollments": {
                    "lost_by_the_restore": 1,
                    "removed_rows_the_restore_brings_back": 1,
                    "recovered_by_the_replay": 0,
                    "restored_digest": "a",
                    "after_replay_digest": "b",
                    "uninterrupted_digest": "c",
                    "end_state_matches": False}},
                "lost_writes": 1,
                "recovered_writes": 0,
                "end_state_matches": False},
            "guarantees": {"a_restore_guarantees": [],
                           "a_restore_does_not_guarantee": [],
                           "the_two_ways_back": []},
        }
        original = delta_ledger.build_delta_ledger
        delta_ledger.build_delta_ledger = lambda *args, **kwargs: broken
        try:
            with tempfile.TemporaryDirectory() as tmp:
                root = pathlib.Path(tmp)
                out_json = root / "delta.json"
                out_md = root / "delta.md"
                status = delta_ledger.main([
                    "--before", str(root), "--after", str(root),
                    "--out-json", str(out_json), "--out-md", str(out_md)])
                # the reports are written either way, so the finding is on
                # the record, and the exit status is the gate.
                self.assertTrue(out_json.exists())
                self.assertTrue(out_md.exists())
                report = json.loads(out_json.read_text())
                self.assertFalse(report["restore"]["end_state_matches"])
                self.assertEqual(status, 1)
        finally:
            delta_ledger.build_delta_ledger = original

    def test_the_tool_succeeds_when_the_replay_reaches_the_end_state(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            before = root / "before"
            after = root / "after"
            before.mkdir()
            after.mkdir()
            (before / "source.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [],
                "tables": {"enrollments": {"rows": [
                    {"id": 1, "workflow_state": "active"}]}}}))
            (before / "families.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [], "tables": {}}))
            (after / "source.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [],
                "tables": {"enrollments": {"rows": [
                    {"id": 1, "workflow_state": "inactive"}]}}}))
            (after / "families.json").write_text(json.dumps({
                "schema": "x", "name": "y", "tenants": [], "tables": {}}))
            status = delta_ledger.main([
                "--before", str(before), "--after", str(after),
                "--out-json", str(root / "delta.json"),
                "--out-md", str(root / "delta.md")])
            self.assertEqual(status, 0)


if __name__ == "__main__":
    unittest.main()
