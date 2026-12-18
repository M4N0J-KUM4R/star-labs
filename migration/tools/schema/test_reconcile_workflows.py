#!/usr/bin/env python3
"""Tests for the workflow reconciliation (DATA-01).

A check that cannot fail is not a check. Every claim the reconciler makes
is exercised here with a case that holds AND with a case that must be
found, before the tool is pointed at a real database.
"""

from __future__ import annotations

import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import reconcile_workflows as rw  # noqa: E402
import workflow_map as wm  # noqa: E402


def schema(columns: dict, tables=None, indexes=None, fks=None, sequences=None):
    """A schema document in the live-snapshot shape."""
    return {
        "tables": tables if tables is not None else {"courses": True},
        "columns": columns,
        "indexes": indexes or {},
        "fks": fks or [],
        "sequences": sequences or [],
    }


class ReconcilerTest(unittest.TestCase):
    def test_a_column_both_sides_hold_is_not_a_difference(self):
        source = schema({"courses": {"id": {"type": "bigint", "not_null": True,
                                           "default": None}}})
        target = schema({"courses": {"id": {"type": "bigint", "not_null": True,
                                            "default": None}}})
        report = rw.reconcile(source, target, {"tables": {}})
        self.assertEqual(report["counts"]["field_owed"], 0)
        self.assertEqual(report["counts"]["unclassified"], 0)

    def test_a_column_the_port_does_not_have_is_owed(self):
        source = schema({"courses": {"id": {"type": "bigint", "not_null": True,
                                           "default": None},
                                     "deleted_at": {"type": "timestamp without time zone",
                                                    "not_null": False,
                                                    "default": None}}})
        target = schema({"courses": {"id": {"type": "bigint", "not_null": True,
                                            "default": None}}})
        report = rw.reconcile(source, target, {"tables": {}})
        self.assertEqual(report["counts"]["field_owed"], 1)
        delta = report["workflows"]["course_content"]["tables"]["courses"] \
            ["deltas"][0]
        self.assertEqual(delta["column"], "deleted_at")
        self.assertEqual(delta["class"], rw.CLASS_OWED)

    def test_a_column_the_port_stores_under_another_name_is_equivalent(self):
        source = schema({"discussion_topics": {
            "id": {"type": "bigint", "not_null": True, "default": None},
            "type": {"type": "character varying(255)", "not_null": False,
                     "default": None}}}, tables={"discussion_topics": True})
        target = schema({"discussion_topics": {
            "id": {"type": "bigint", "not_null": True, "default": None},
            "discussion_type": {"type": "character varying", "not_null": False,
                                "default": None}}},
            tables={"discussion_topics": True})
        report = rw.reconcile(source, target, {"tables": {}})
        deltas = report["workflows"]["discussions_comments"]["tables"][
            "discussion_topics"]["deltas"]
        missing = [d for d in deltas if d["kind"] == "missing_column"]
        self.assertEqual(len(missing), 1)
        self.assertEqual(missing[0]["class"], rw.CLASS_EQUIVALENT)
        self.assertEqual(missing[0]["stored_in"], ["discussion_type"])

    def test_a_widened_string_is_equivalent_with_evidence(self):
        source = schema({"courses": {"name": {"type": "character varying(255)",
                                              "not_null": False,
                                              "default": None}}})
        target = schema({"courses": {"name": {"type": "text",
                                              "not_null": False,
                                              "default": None}}})
        report = rw.reconcile(source, target, {"tables": {}})
        deltas = report["workflows"]["course_content"]["tables"]["courses"][
            "deltas"]
        self.assertEqual(len(deltas), 1)
        self.assertEqual(deltas[0]["class"], rw.CLASS_EQUIVALENT)
        self.assertEqual(deltas[0]["evidence_kind"], "catalog")
        self.assertTrue(deltas[0]["evidence"])

    def test_a_narrowed_precision_is_owed_not_equivalent(self):
        # Canvas keeps a full double for the points possible; the port
        # keeps two decimals. That is a loss of precision, not a shape.
        source = schema({"assignments": {"points_possible": {
            "type": "double precision", "not_null": False, "default": None}}},
            tables={"assignments": True})
        target = schema({"assignments": {"points_possible": {
            "type": "numeric(10,2)", "not_null": False, "default": None}}},
            tables={"assignments": True})
        report = rw.reconcile(source, target, {"tables": {}})
        deltas = report["workflows"]["course_content"]["tables"][
            "assignments"]["deltas"]
        self.assertEqual(deltas[0]["class"], rw.CLASS_OWED)

    def test_a_type_the_rules_do_not_know_is_owed_and_counted_as_catch_all(self):
        source = schema({"courses": {"mystery": {"type": "point",
                                                  "not_null": False,
                                                  "default": None}}})
        target = schema({"courses": {"mystery": {"type": "polygon",
                                                  "not_null": False,
                                                  "default": None}}})
        report = rw.reconcile(source, target, {"tables": {}})
        self.assertEqual(report["counts"]["field_owed"], 1)
        # The difference is classified by the catch-all, so the report says
        # so: it is not passed off as a named equivalence.
        self.assertEqual(report["catch_all"], 1)
        delta = report["workflows"]["course_content"]["tables"]["courses"][
            "deltas"][0]
        self.assertEqual(delta["classification"], "catch_all")
        self.assertIn("No equivalence rule covers", delta["evidence"])

    def test_a_table_on_the_allowlist_is_an_approved_exception(self):
        source = schema({"wiki_page_embeddings": {
            "id": {"type": "bigint", "not_null": True, "default": None}}},
            tables={"wiki_page_embeddings": True})
        target = schema({}, tables={})
        allowlist = {"tables": {"wiki_page_embeddings": {
            "reason": "pgvector extension pending (plan slice 1.3)"}}}
        report = rw.reconcile(source, target, allowlist)
        self.assertEqual(report["counts"]["approved_exception"], 1)
        deltas = report["workflows"]["course_content"]["tables"][
            "wiki_page_embeddings"]["deltas"]
        self.assertEqual(deltas[0]["class"], rw.CLASS_APPROVED)
        self.assertIn("pgvector", deltas[0]["evidence"])

    def test_the_port_must_be_stricter_is_owed(self):
        # Canvas allows a null; the port refuses one. A Canvas row cannot
        # be imported, so the port owes Canvas the null.
        source = schema({"courses": {"name": {"type": "text", "not_null": False,
                                              "default": None}}})
        target = schema({"courses": {"name": {"type": "text", "not_null": True,
                                              "default": None}}})
        report = rw.reconcile(source, target, {"tables": {}})
        deltas = report["workflows"]["course_content"]["tables"]["courses"][
            "deltas"]
        self.assertEqual(deltas[0]["class"], rw.CLASS_OWED)

    def test_every_workflow_is_reconciled(self):
        source = schema({}, tables={})
        target = schema({}, tables={})
        report = rw.reconcile(source, target, {"tables": {}})
        self.assertEqual(set(report["workflows"]),
                         {w["key"] for w in wm.WORKFLOWS})
        for workflow in wm.WORKFLOWS:
            self.assertIn(workflow["ledger_family"],
                          {w["ledger_family"] for w in wm.WORKFLOWS})

    def test_the_limits_are_named_with_their_evidence(self):
        source = schema({}, tables={})
        target = schema({}, tables={})
        report = rw.reconcile(source, target, {"tables": {}})
        limits = report["port_limits"]
        self.assertTrue(limits)
        for limit in limits:
            self.assertIn("key", limit)
            self.assertIn("canvas_behaviour", limit)
            self.assertIn("port_position", limit)
            self.assertIn("source_citation", limit)
            self.assertIn("owner_action", limit)

    def test_the_reference_shape_is_read_as_well_as_the_live_one(self):
        reference = {
            "tables": {"courses": {
                "columns": {"id": {"type": "bigint", "not_null": True,
                                    "default": None},
                            "name": {"type": "string", "not_null": False,
                                     "default": None, "limit": 255}},
                "indexes": {}, "foreign_keys": []}},
        }
        target = schema({"courses": {"id": {"type": "bigint",
                                            "not_null": True,
                                            "default": None},
                                     "name": {"type": "text",
                                              "not_null": False,
                                              "default": None}}})
        report = rw.reconcile(reference, target, {"tables": {}})
        self.assertEqual(report["source_shape"], "reference")
        deltas = report["workflows"]["course_content"]["tables"]["courses"][
            "deltas"]
        self.assertEqual(len(deltas), 1)
        self.assertEqual(deltas[0]["class"], rw.CLASS_EQUIVALENT)


if __name__ == "__main__":
    unittest.main()
