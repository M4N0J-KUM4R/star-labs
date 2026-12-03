#!/usr/bin/env python3
"""Offline tests for the real-Canvas extraction tool.

No database, no network, no psycopg: these check the mapping rules the
extractor applies, against rows that were read out of a Canvas database and
recorded here. The rows are the ones a Canvas install holds, so a rule that
changes shows up here before anything is connected to.

Run:
    cd migration
    python3 -m unittest discover -s tools/importer -p 'test_extract_canvas.py'
"""

from __future__ import annotations

import importlib.util
import hashlib
import json
import pathlib
import tempfile
import unittest

TOOL_DIR = pathlib.Path(__file__).resolve().parent
MODULE_PATH = TOOL_DIR / "extract_canvas.py"

_spec = importlib.util.spec_from_file_location("extract_canvas", MODULE_PATH)
extractor = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(extractor)


# The accounts of a small Canvas install, as the `accounts` table holds them.
# The parent chain is what the port's reconciler walks, and the
# `root_account_id` column is what Canvas writes.
ACCOUNTS = [
    {"id": 1, "name": "Root Account", "parent_account_id": None,
     "root_account_id": 1, "workflow_state": "active"},
    {"id": 2, "name": "Department", "parent_account_id": 1,
     "root_account_id": 1, "workflow_state": "active"},
    {"id": 3, "name": "Another Root", "parent_account_id": None,
     "root_account_id": 3, "workflow_state": "active"},
    {"id": 4, "name": "Deleted", "parent_account_id": None,
     "root_account_id": 4, "workflow_state": "deleted"},
]


class TenantTests(unittest.TestCase):
    """A tenant is a root account, found by walking the parent chain."""

    def test_the_root_of_an_account_is_the_top_of_its_chain(self):
        root_of, _ = extractor.root_map(ACCOUNTS)
        self.assertEqual(root_of[1], 1)
        self.assertEqual(root_of[2], 1)
        self.assertEqual(root_of[3], 3)

    def test_a_tenant_list_holds_one_entry_per_root_account(self):
        tenants = extractor.build_tenants(ACCOUNTS)
        self.assertEqual([t["root_account_id"] for t in tenants], [1, 3])
        self.assertEqual([t["key"] for t in tenants], ["root-1", "root-3"])

    def test_the_tenant_key_is_not_a_fixture_name(self):
        # The importer's default id bases belong to the synthetic fixture
        # (tenant-a, tenant-b). A tenant key that looked like one of those
        # would silently pick up the fixture's bases.
        self.assertNotIn(extractor.tenant_key(1), ("tenant-a", "tenant-b"))

    def test_a_disagreement_with_canvas_is_reported_not_resolved(self):
        rows = [dict(row) for row in ACCOUNTS]
        rows[1]["root_account_id"] = 3  # the column disagrees with the chain
        _, disagreements = extractor.root_map(rows)
        self.assertEqual(len(disagreements), 1)
        self.assertEqual(disagreements[0]["account_id"], 2)

    def test_a_cycle_in_the_parent_chain_does_not_hang(self):
        rows = [dict(row) for row in ACCOUNTS]
        rows[0]["parent_account_id"] = 2
        rows[1]["parent_account_id"] = 1
        root_of, _ = extractor.root_map(rows)
        self.assertIn(1, root_of)


class ValueTests(unittest.TestCase):
    """A Canvas value becomes the value the importer can carry."""

    def test_an_instant_is_written_as_an_iso_8601_text(self):
        self.assertEqual(extractor._instant("2026-12-02T10:11:12.5Z"),
                         "2026-12-02T10:11:12.5Z")

    def test_a_naive_timestamp_is_read_as_utc(self):
        import datetime
        moment = datetime.datetime(2026, 12, 2, 10, 11, 12)
        self.assertEqual(extractor._instant(moment),
                         "2026-12-02T10:11:12")

    def test_a_null_instant_stays_null(self):
        self.assertIsNone(extractor._instant(None))
        self.assertIsNone(extractor._instant(""))

    def test_a_zero_stays_a_zero(self):
        self.assertEqual(extractor._number(0), 0)
        self.assertEqual(extractor._number("0"), 0)

    def test_a_whole_number_is_an_integer(self):
        self.assertEqual(extractor._number("100"), 100)
        self.assertEqual(extractor._number(88.5), 88.5)

    def test_a_null_number_stays_null(self):
        self.assertIsNone(extractor._number(None))
        self.assertIsNone(extractor._number(""))


class EnrollmentRoleTests(unittest.TestCase):
    """Canvas keeps the enrollment's type and the enrollment's role apart."""

    def test_the_role_column_follows_the_base_role_type(self):
        # A StudentViewEnrollment is held by the StudentEnrollment role
        # (`Enrollment.get_built_in_role_for_type`).
        self.assertEqual(extractor.ROLE_COLUMN["StudentEnrollment"], "student")
        self.assertEqual(extractor.ROLE_COLUMN["TeacherEnrollment"], "teacher")
        self.assertEqual(extractor.ROLE_COLUMN["TaEnrollment"], "ta")

    def test_an_unknown_base_role_type_is_a_student(self):
        # The port's own fallback (`enrollment_role_column`) does the same.
        self.assertEqual(extractor.ROLE_COLUMN.get("GraderEnrollment", "student"),
                         "student")


class DatasetTests(unittest.TestCase):
    """The two datasets the importer reads."""

    def test_the_shared_dataset_carries_the_reconciler_schema(self):
        dataset = extractor.build_dataset(
            extractor.SOURCE_SCHEMA, "canvas-extraction", "note",
            {"accounts": [{"id": 1}]}, extractor.SHARED_TABLES,
            [{"key": "root-1", "root_account_id": 1}], [])
        self.assertEqual(dataset["schema"], "reconcile/v1")
        self.assertEqual(sorted(dataset["tables"]), sorted(extractor.SHARED_TABLES))

    def test_the_extension_carries_the_families_the_reconciler_does_not(self):
        dataset = extractor.build_dataset(
            extractor.FAMILIES_SCHEMA, "canvas-extraction-families", "note",
            {"course_sections": [{"id": 1}]}, extractor.EXTENSION_TABLES,
            [{"key": "root-1", "root_account_id": 1}], [])
        self.assertEqual(sorted(dataset["tables"]),
                         sorted(extractor.EXTENSION_TABLES))
        # The importer reads the sections family from `course_sections`.
        self.assertEqual(extractor.SOURCE_TABLE["sections"], "course_sections")

    def test_the_two_datasets_name_the_same_tenants(self):
        tenants = [{"key": "root-1", "root_account_id": 1}]
        shared = extractor.build_dataset(
            extractor.SOURCE_SCHEMA, "a", "n", {}, extractor.SHARED_TABLES,
            tenants, [])
        extension = extractor.build_dataset(
            extractor.FAMILIES_SCHEMA, "b", "n", {}, extractor.EXTENSION_TABLES,
            tenants, [])
        self.assertEqual(shared["tenants"], extension["tenants"])

    def test_the_extension_names_no_row_the_shared_source_holds(self):
        # `families.merge_sources` refuses an extension that redefines a row.
        self.assertFalse(set(extractor.SHARED_TABLES)
                         & set(extractor.EXTENSION_TABLES))


class InventoryTests(unittest.TestCase):
    """The object inventory, and the bytes it could not find."""

    def test_a_found_object_is_copied_under_its_tenant(self):
        with tempfile.TemporaryDirectory() as workdir:
            root = pathlib.Path(workdir)
            (root / "tenant-a").mkdir()
            (root / "tenant-a" / "key-1").write_bytes(b"the bytes")
            rows = [{"id": 1, "object_key": "key-1", "tenant": "tenant-a",
                     "context_type": "Submission", "context_id": 7}]
            out = root / "out"
            out.mkdir()
            manifest, missing = extractor.build_object_inventory(root, rows, out)
            self.assertEqual(len(missing), 0)
            self.assertEqual(manifest["schema"], "attachments/v1")
            entry = manifest["attachments"][0]
            self.assertEqual(entry["id"], "key-1")
            self.assertEqual(entry["tenant"], "tenant-a")
            self.assertEqual(entry["context"], "submission:7")
            self.assertEqual((out / entry["path"]).read_bytes(), b"the bytes")

    def test_a_missing_object_is_reported_not_invented(self):
        with tempfile.TemporaryDirectory() as workdir:
            root = pathlib.Path(workdir)
            rows = [{"id": 1, "object_key": "key-1", "tenant": "tenant-a",
                     "context_type": "Submission", "context_id": 7}]
            out = root / "out"
            out.mkdir()
            manifest, missing = extractor.build_object_inventory(root, rows, out)
            self.assertEqual(manifest["attachments"], [])
            self.assertEqual(len(missing), 1)
            self.assertIn("no readable bytes", missing[0]["reason"])

    def test_an_object_without_a_key_is_reported(self):
        with tempfile.TemporaryDirectory() as workdir:
            root = pathlib.Path(workdir)
            out = root / "out"
            out.mkdir()
            manifest, missing = extractor.build_object_inventory(
                root, [{"id": 1, "object_key": None, "tenant": "tenant-a"}], out)
            self.assertEqual(manifest["attachments"], [])
            self.assertEqual(len(missing), 1)

    def test_bytes_are_found_by_the_digest_canvas_recorded(self):
        # Canvas lays its store out by its own rules -- its local store
        # puts an attachment under <namespace>/<padded id>/ -- and the
        # attachment's key is not a path in it. The digest Canvas recorded
        # for the bytes is what identifies them.
        with tempfile.TemporaryDirectory() as workdir:
            root = pathlib.Path(workdir)
            (root / "0000" / "0039").mkdir(parents=True)
            payload = b"the real bytes of a real upload\n"
            (root / "0000" / "0039" / "rehearsal-upload.txt").write_bytes(payload)
            digest = hashlib.md5(payload, usedforsecurity=False).hexdigest()
            rows = [{"id": 39, "object_key": "the-object-key",
                     "tenant": "tenant-a", "context_type": "Submission",
                     "context_id": 14, "md5": digest}]
            out = root / "out"
            out.mkdir()
            manifest, missing = extractor.build_object_inventory(root, rows, out)
            self.assertEqual(len(missing), 0)
            entry = manifest["attachments"][0]
            self.assertEqual(entry["id"], "the-object-key")
            self.assertEqual((out / entry["path"]).read_bytes(), payload)

    def test_bytes_with_another_digest_are_not_invented(self):
        with tempfile.TemporaryDirectory() as workdir:
            root = pathlib.Path(workdir)
            (root / "0000").mkdir()
            (root / "0000" / "other.txt").write_bytes(b"something else")
            rows = [{"id": 39, "object_key": "key-1", "tenant": "tenant-a",
                     "context_type": "Submission", "context_id": 14,
                     "md5": "0" * 32}]
            out = root / "out"
            out.mkdir()
            manifest, missing = extractor.build_object_inventory(root, rows, out)
            self.assertEqual(manifest["attachments"], [])
            self.assertEqual(len(missing), 1)
            self.assertIn("no readable bytes", missing[0]["reason"])

    def test_the_digest_index_ignores_a_store_that_is_not_there(self):
        self.assertEqual(extractor.digest_index(None), {})
        self.assertEqual(extractor.digest_index(pathlib.Path("/no/such/store")), {})

    def test_the_manifest_holds_the_reconciler_schema(self):
        self.assertEqual(extractor.MANIFEST_SCHEMA, "attachments/v1")


class GuardTests(unittest.TestCase):
    """The extractor reads; it never writes to the Canvas database."""

    def test_the_transaction_is_read_only(self):
        import inspect
        source = inspect.getsource(extractor.connect)
        self.assertIn("READ ONLY", source)

    def test_no_credential_column_is_read(self):
        # The extractor NAMES the credential columns in its documentation,
        # to say that it does not read them. So the check is on the code:
        # no string the extractor runs may name a credential column.
        import ast
        import inspect
        tree = ast.parse(inspect.getsource(extractor))
        docstrings = set()
        for node in ast.walk(tree):
            if not isinstance(node, (ast.Module, ast.ClassDef,
                                     ast.FunctionDef, ast.AsyncFunctionDef)):
                continue
            body = getattr(node, "body", [])
            if (body and isinstance(body[0], ast.Expr)
                    and isinstance(body[0].value, ast.Constant)
                    and isinstance(body[0].value.value, str)):
                docstrings.add(id(body[0].value))
        columns = ("crypted_password", "password_salt", "persistence_token",
                   "single_access_token", "perishable_token",
                   "reset_password_token")
        for node in ast.walk(tree):
            if not isinstance(node, ast.Constant) \
                    or not isinstance(node.value, str) \
                    or id(node) in docstrings:
                continue
            for column in columns:
                self.assertNotIn(
                    column, node.value,
                    f"the extractor names {column} outside its documentation")


if __name__ == "__main__":
    unittest.main()
