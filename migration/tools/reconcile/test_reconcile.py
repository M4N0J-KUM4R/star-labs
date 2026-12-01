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
import hashlib
import json
import os
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
import sys
sys.path.insert(0, str(HERE))

import attachments  # noqa: E402
import reconcile  # noqa: E402

FIXTURES = HERE / "fixtures"
SOURCE = FIXTURES / "source_two_tenants.json"
TARGET = FIXTURES / "target_two_tenants.json"
ATTACHMENTS = FIXTURES / "attachments"
ATTACH_SOURCE = ATTACHMENTS / "source"
# the imported side: `migration/.gitignore` ignores every `target/`
# directory, so the imported fixture side cannot live in one.
ATTACH_IMPORTED = ATTACHMENTS / "imported"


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


class AttachmentByteTest(unittest.TestCase):
    """The "Files" row of the gate: id, tenant and context must match, and so
    must the bytes -- size and a SHA-256 computed over the file bytes, not
    over a name or an object-store ETag."""

    def sides(self) -> tuple[Path, Path]:
        """A mutable copy of the committed attachment fixture sides."""
        tmp = Path(tempfile.mkdtemp(prefix="reconcile-attachments-"))
        self.addCleanup(shutil.rmtree, tmp, True)
        source = tmp / "source"
        target = tmp / "target"
        shutil.copytree(ATTACH_SOURCE, source)
        shutil.copytree(ATTACH_IMPORTED, target)
        return source, target

    def manifest(self, side: Path) -> dict:
        return json.loads((side / "manifest.json").read_text())

    def write_manifest(self, side: Path, data: dict) -> None:
        (side / "manifest.json").write_text(json.dumps(data, indent=2) + "\n")

    def corrupt_one_byte(self, side: Path, relative: str) -> bytes:
        """Change one byte of a file without changing its length."""
        path = side / relative
        data = bytearray(path.read_bytes())
        data[len(data) // 2] ^= 0x01
        path.write_bytes(bytes(data))
        return bytes(data)

    def test_committed_attachment_sides_match_byte_for_byte(self):
        report = attachments.reconcile_attachments(ATTACH_SOURCE, ATTACH_IMPORTED)
        self.assertTrue(report["ok"], report["findings"])
        self.assertEqual(report["counts"]["attachments"]["tenant-a"],
                         {"source": 2, "target": 2})
        self.assertEqual(report["counts"]["attachments"]["tenant-b"],
                         {"source": 1, "target": 1})

    def test_size_and_digest_come_from_the_file_bytes(self):
        path = ATTACH_SOURCE / "tenant-a" / "att-a-1.txt"
        raw = path.read_bytes()
        size, digest = attachments.sha256_and_size(path)
        self.assertEqual(size, len(raw))
        self.assertEqual(digest, hashlib.sha256(raw).hexdigest())

    def test_same_size_changed_content_is_detected(self):
        source, target = self.sides()
        changed = self.corrupt_one_byte(target, "tenant-a/att-a-1.txt")
        original = (source / "tenant-a" / "att-a-1.txt").read_bytes()
        self.assertEqual(len(changed), len(original),
                         "the control must keep the size the same")
        report = attachments.reconcile_attachments(source, target)
        self.assertFalse(report["ok"])
        self.assertIn("FILE_DIGEST_MISMATCH", codes(report))
        self.assertNotIn("FILE_SIZE_MISMATCH", codes(report))

    def test_attachment_filed_under_the_wrong_tenant_is_detected(self):
        source, target = self.sides()
        manifest = self.manifest(target)
        manifest["attachments"][0]["tenant"] = "tenant-b"
        self.write_manifest(target, manifest)
        report = attachments.reconcile_attachments(source, target)
        self.assertFalse(report["ok"])
        self.assertIn("ATTACHMENT_TENANT_MISMATCH", codes(report))

    def test_bytes_stored_under_the_other_tenants_directory_are_detected(self):
        source, target = self.sides()
        manifest = self.manifest(target)
        # same bytes, but filed under the other tenant's directory
        manifest["attachments"][0]["path"] = "tenant-b/att-a-1.txt"
        self.write_manifest(target, manifest)
        report = attachments.reconcile_attachments(source, target)
        self.assertFalse(report["ok"])
        self.assertIn("FILE_TENANT_PATH_MISMATCH", codes(report))

    def test_path_outside_the_fixture_root_is_rejected(self):
        source, target = self.sides()
        manifest = self.manifest(target)
        manifest["attachments"][0]["path"] = "../source/tenant-a/att-a-1.txt"
        self.write_manifest(target, manifest)
        report = attachments.reconcile_attachments(source, target)
        self.assertFalse(report["ok"])
        self.assertIn("PATH_ESCAPE", codes(report))
        # the file was refused, not read from the other side
        self.assertNotIn("FILE_DIGEST_MISMATCH", codes(report))

    def test_absolute_path_is_rejected(self):
        source, target = self.sides()
        manifest = self.manifest(target)
        manifest["attachments"][0]["path"] = str(source / "tenant-a" / "att-a-1.txt")
        self.write_manifest(target, manifest)
        report = attachments.reconcile_attachments(source, target)
        self.assertFalse(report["ok"])
        self.assertIn("PATH_ESCAPE", codes(report))

    def test_in_root_cross_tenant_symlink_is_rejected_without_reading(self):
        source, target = self.sides()
        link = target / "tenant-a" / "att-a-1.txt"
        link.unlink()
        # a link that stays inside the root but points at another tenant
        link.symlink_to(Path("..") / "tenant-b" / "att-b-1.txt")
        self.assertTrue(link.is_symlink())
        self.assertTrue(os.path.realpath(link).startswith(os.path.realpath(target)),
                        "the link stays inside the root: only a symlink check "
                        "can refuse it")
        read_paths: list[Path] = []
        real_hasher = attachments.sha256_and_size

        def recording_hasher(path):
            read_paths.append(Path(path))
            return real_hasher(path)

        with mock.patch.object(attachments, "sha256_and_size", recording_hasher):
            report = attachments.reconcile_attachments(source, target)
        self.assertFalse(report["ok"])
        self.assertIn("SYMLINK_REJECTED", codes(report))
        self.assertNotIn(link, read_paths,
                         "the other tenant's bytes must not be read")
        self.assertNotIn("FILE_DIGEST_MISMATCH", codes(report))

    def test_missing_imported_bytes_are_detected(self):
        source, target = self.sides()
        (target / "tenant-a" / "att-a-2.txt").unlink()
        report = attachments.reconcile_attachments(source, target)
        self.assertFalse(report["ok"])
        self.assertIn("FILE_MISSING", codes(report))

    def test_dropped_imported_attachment_is_detected(self):
        source, target = self.sides()
        manifest = self.manifest(target)
        manifest["attachments"] = [a for a in manifest["attachments"]
                                   if a["id"] != "att-b-1"]
        self.write_manifest(target, manifest)
        report = attachments.reconcile_attachments(source, target)
        self.assertFalse(report["ok"])
        self.assertIn("ATTACHMENT_MISSING", codes(report))

    def test_no_file_content_is_printed(self):
        source, target = self.sides()
        self.corrupt_one_byte(target, "tenant-a/att-a-1.txt")
        report = attachments.reconcile_attachments(source, target)
        content = "fixture bytes for attachment att-a-1"
        self.assertNotIn(content, attachments.render(report))
        self.assertNotIn(content, json.dumps(report))


if __name__ == "__main__":
    unittest.main()
