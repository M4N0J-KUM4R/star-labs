#!/usr/bin/env python3
"""The file bytes: the digest, the manifest, and the download decision.

The byte comparison is the reconciler's own: this suite checks that the
importer uses it, that a same-size change is caught, that the imported
manifest is readable by the reconciler, and that a download is allowed for
a caller who holds the right and refused -- without leaking the bytes --
for a caller who does not.

It runs offline: the bytes are the committed synthetic fixture, and
everything happens in a temporary directory that is removed afterwards.

Run:
    cd migration
    python3 -m unittest discover -s tools/importer -p 'test_object_bytes.py'
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import pathlib
import shutil
import sys
import tempfile
import unittest

TOOL_DIR = pathlib.Path(__file__).resolve().parent
MODULE_PATH = TOOL_DIR / "import_two_tenants.py"

if str(TOOL_DIR) not in sys.path:
    sys.path.insert(0, str(TOOL_DIR))

_spec = importlib.util.spec_from_file_location("import_two_tenants", MODULE_PATH)
importer = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(importer)

families = importer.families
object_bytes = importer.object_bytes
ATTACH_SOURCE = importer.DEFAULT_ATTACHMENT_SOURCE
BASES = {"tenant-a": 0, "tenant-b": 900000}


def built_attachments():
    """The attachment rows of the merged source, with their byte plan."""
    shared = families.load_source(importer.DEFAULT_SOURCE)
    extension = families.load_source(importer.DEFAULT_FAMILIES_SOURCE)
    source = families.merge_sources(shared, extension)
    result = families.build_family_rows(source, BASES)
    inventory = object_bytes.Inventory(ATTACH_SOURCE)
    kept, refused = object_bytes.plan(result["families"]["attachments"], inventory)
    return kept, refused, inventory


class DigestTests(unittest.TestCase):
    """The digest is the reconciler's own, over the bytes."""

    def test_the_importer_uses_the_reconcilers_digest(self):
        """One byte-digest notion, not two.

        The reconciler's own module is the one the importer imports, so the
        two halves of MIG-16 cannot drift apart.
        """
        reconcile_dir = families.RECONCILE_DIR
        if str(reconcile_dir) not in sys.path:
            sys.path.insert(0, str(reconcile_dir))
        import attachments as reconciler_attachments
        self.assertIs(object_bytes.attachments, reconciler_attachments,
                      "the importer must not carry a second byte-digest "
                      "notion")

    def test_the_digest_is_over_the_bytes_that_are_read(self):
        path = ATTACH_SOURCE / "tenant-a" / "att-a-1.txt"
        size, digest = object_bytes.attachments.sha256_and_size(path)
        raw = path.read_bytes()
        self.assertEqual(size, len(raw))
        self.assertEqual(digest, hashlib.sha256(raw).hexdigest())

    def test_two_files_of_the_same_length_do_not_share_a_digest(self):
        """A digest that only saw the length would not be a byte digest."""
        tmp = pathlib.Path(tempfile.mkdtemp(prefix="mig16-digest-"))
        self.addCleanup(shutil.rmtree, tmp, True)
        first = tmp / "first.bin"
        second = tmp / "second.bin"
        first.write_bytes(b"aaaa")
        second.write_bytes(b"bbbb")
        self.assertEqual(object_bytes.attachments.sha256_and_size(first)[0],
                         object_bytes.attachments.sha256_and_size(second)[0])
        self.assertNotEqual(object_bytes.attachments.sha256_and_size(first)[1],
                            object_bytes.attachments.sha256_and_size(second)[1])


class PlanTests(unittest.TestCase):
    """An attachment whose object is not there is refused, not guessed."""

    def setUp(self):
        self.kept, self.refused, self.inventory = built_attachments()

    def test_the_three_objects_of_the_fixture_are_imported(self):
        self.assertEqual(sorted(row["object_key"] for row in self.kept),
                         ["att-a-1", "att-a-2", "att-b-1"])

    def test_an_object_that_is_not_in_the_inventory_is_refused(self):
        entry = next(item for item in self.refused if item["source_id"] == 8105)
        self.assertIn("att-a-missing", entry["reason"])

    def test_the_size_is_measured_from_the_bytes(self):
        for row in self.kept:
            path = ATTACH_SOURCE / row["object_tenant"] / row["filename"]
            self.assertEqual(row["size"], path.stat().st_size)
            self.assertEqual(row["sha256"],
                             hashlib.sha256(path.read_bytes()).hexdigest())


class ImportSideTests(unittest.TestCase):
    """The imported side is readable by the reconciler, byte for byte."""

    def setUp(self):
        self.kept, _, self.inventory = built_attachments()
        self.tmp = pathlib.Path(tempfile.mkdtemp(prefix="mig16-bytes-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.imported = self.tmp / "imported"
        object_bytes.import_bytes(ATTACH_SOURCE, self.imported, self.kept)

    def test_the_two_sides_agree(self):
        report = object_bytes.compare(ATTACH_SOURCE, self.imported)
        self.assertTrue(report["ok"], report["findings"])

    def test_the_manifest_is_the_reconcilers_schema(self):
        manifest = json.loads((self.imported / "manifest.json").read_text())
        self.assertEqual(manifest["schema"], object_bytes.MANIFEST_SCHEMA)
        self.assertEqual(manifest["schema"], "attachments/v1")

    def test_the_imported_side_names_the_same_objects(self):
        source = json.loads((ATTACH_SOURCE / "manifest.json").read_text())
        imported = json.loads((self.imported / "manifest.json").read_text())
        self.assertEqual(
            sorted((entry["id"], entry["tenant"], entry["context"])
                   for entry in source["attachments"]),
            sorted((entry["id"], entry["tenant"], entry["context"])
                   for entry in imported["attachments"]))

    def test_a_same_size_change_is_rejected(self):
        target = self.imported / "tenant-a" / "att-a-1.txt"
        data = bytearray(target.read_bytes())
        data[len(data) // 2] ^= 0x01
        target.write_bytes(bytes(data))
        report = object_bytes.compare(ATTACH_SOURCE, self.imported)
        self.assertFalse(report["ok"])
        codes = {finding["code"] for finding in report["findings"]}
        self.assertIn("FILE_DIGEST_MISMATCH", codes)
        self.assertNotIn("FILE_SIZE_MISMATCH", codes)

    def test_writing_the_same_objects_twice_writes_them_once(self):
        before = sorted((self.imported / "manifest.json").read_text())
        object_bytes.import_bytes(ATTACH_SOURCE, self.imported, self.kept)
        after = sorted((self.imported / "manifest.json").read_text())
        self.assertEqual(before, after)
        manifest = json.loads((self.imported / "manifest.json").read_text())
        keys = [entry["id"] for entry in manifest["attachments"]]
        self.assertEqual(len(keys), len(set(keys)))

    def test_no_file_content_is_printed(self):
        report = object_bytes.compare(ATTACH_SOURCE, self.imported)
        content = "fixture bytes for attachment att-a-1"
        self.assertNotIn(content, json.dumps(report))


class CrosswalkTests(unittest.TestCase):
    """The database row and the object point at each other."""

    def setUp(self):
        self.kept, _, _ = built_attachments()

    def persisted(self, **changes):
        """The attachment rows a database would return."""
        rows = []
        for record in self.kept:
            row = {"id": record["target_id"],
                   "uuid": record["object_key"],
                   "context_id": record["context_id"],
                   "size": record["size"],
                   "user_id": record["user_id"]}
            row.update(changes)
            rows.append(row)
        return rows

    def test_the_rows_that_agree_raise_nothing(self):
        self.assertEqual(object_bytes.crosswalk(self.kept, self.persisted(),
                                                 None), [])

    def test_a_wrong_context_id_is_reported(self):
        problems = object_bytes.crosswalk(self.kept,
                                          self.persisted(context_id=1), None)
        self.assertTrue(problems)

    def test_a_wrong_size_is_reported(self):
        problems = object_bytes.crosswalk(self.kept,
                                          self.persisted(size=1), None)
        self.assertTrue(problems)

    def test_an_attachment_row_without_an_object_is_reported(self):
        problems = object_bytes.crosswalk(self.kept, [], None)
        self.assertTrue(problems)


class DownloadTests(unittest.TestCase):
    """One authorized download and one denial."""

    def setUp(self):
        self.kept, _, _ = built_attachments()
        record = self.kept[0]
        self.attachment = {
            "id": record["target_id"],
            "uuid": record["object_key"],
            "context_type": "Submission",
            "context_id": record["context_id"],
        }
        # submission 7001 -> assignment 5001 -> course 1001
        self.submissions = {7001: {"id": 7001, "assignment_id": 5001,
                                    "user_id": 12}}
        self.assignments = {5001: {"id": 5001, "course_id": 1001}}
        self.enrollments = [
            {"user_id": 11, "course_id": 1001, "role": "teacher",
             "type": "TeacherEnrollment"},
            {"user_id": 12, "course_id": 1001, "role": "student",
             "type": "StudentEnrollment"},
            {"user_id": 21, "course_id": 2001, "role": "teacher",
             "type": "TeacherEnrollment"},
        ]

    def decide(self, caller_id):
        return object_bytes.download_decision(
            self.attachment, caller_id, self.submissions, self.assignments,
            self.enrollments, byte_size=108, byte_digest="a" * 64)

    def test_the_teacher_may_download(self):
        decision = self.decide(11)
        self.assertTrue(decision["allowed"])
        self.assertEqual(decision["size"], 108)
        self.assertEqual(decision["digest"], "a" * 64)

    def test_a_caller_without_the_right_is_refused(self):
        decision = self.decide(21)
        self.assertFalse(decision["allowed"])
        self.assertIn("manage_grades", decision["reason"])

    def test_the_refusal_carries_neither_size_nor_digest(self):
        decision = self.decide(21)
        self.assertIsNone(decision["size"])
        self.assertIsNone(decision["digest"])

    def test_the_student_who_submitted_may_not_download(self):
        # Canvas grants the submitter the read right on their own
        # submission; the download right rides `manage_grades`. The
        # importer states that rule, so the submitter is refused.
        decision = self.decide(12)
        self.assertFalse(decision["allowed"])

    def test_an_attachment_with_no_persisted_submission_is_refused(self):
        attachment = dict(self.attachment, context_id=999)
        decision = object_bytes.download_decision(
            attachment, 11, self.submissions, self.assignments,
            self.enrollments, byte_size=108, byte_digest="a" * 64)
        self.assertFalse(decision["allowed"])
        self.assertIn("999", decision["reason"])


if __name__ == "__main__":
    unittest.main()
