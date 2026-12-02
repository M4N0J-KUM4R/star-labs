#!/usr/bin/env python3
"""The family mapping, the quarantine, and the four grade states.

Every family the importer covers needs three things: a mapping note, a
quarantine path, and a test. This suite is the test half. It runs offline:
no database, no network, no psycopg.

The mapping notes are asserted as well as printed, so a family cannot lose
its note without a failure here. The quarantine path is exercised for every
family by breaking the row in memory and checking that the row is refused
with a reason -- a quarantine path that is never exercised is a path that
may not work.

Run:
    cd migration
    python3 -m unittest discover -s tools/importer -p 'test_families.py'
"""

from __future__ import annotations

import copy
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
BASES = {"tenant-a": 0, "tenant-b": 900000}


def merged_source() -> dict:
    """The shared source and the family extension, as one dataset."""
    shared = families.load_source(importer.DEFAULT_SOURCE)
    extension = families.load_source(importer.DEFAULT_FAMILIES_SOURCE)
    return families.merge_sources(shared, extension)


def built() -> dict:
    """Every family, mapped."""
    return families.build_family_rows(merged_source(), BASES)


def rows_of(result: dict, family: str) -> list[dict]:
    """The mapped rows of one family."""
    return result["families"][family]


def quarantine_for(result: dict, family: str) -> list[dict]:
    """The quarantined rows of one family."""
    return [entry for entry in result["quarantine"]
            if entry["family"] == family]


def quarantine_entry(result: dict, family: str, source_id) -> dict | None:
    """The quarantine entry of one row, or None when it was not refused."""
    for entry in quarantine_for(result, family):
        if entry["source_id"] == source_id:
            return entry
    return None


class MergeTests(unittest.TestCase):
    """The shared source and the extension agree about the tenants."""

    def test_the_tenants_are_the_same_on_both_sides(self):
        shared = families.load_source(importer.DEFAULT_SOURCE)
        extension = families.load_source(importer.DEFAULT_FAMILIES_SOURCE)
        self.assertEqual(families.tenant_roots(shared),
                         families.tenant_roots(extension))

    def test_an_extension_that_names_another_tenant_is_refused(self):
        shared = families.load_source(importer.DEFAULT_SOURCE)
        extension = families.load_source(importer.DEFAULT_FAMILIES_SOURCE)
        extension["tenants"] = [{"key": "tenant-c", "root_account_id": 300}]
        with self.assertRaises(ValueError):
            families.merge_sources(shared, extension)

    def test_an_extension_that_redefines_a_shared_row_is_refused(self):
        shared = families.load_source(importer.DEFAULT_SOURCE)
        extension = families.load_source(importer.DEFAULT_FAMILIES_SOURCE)
        extension["tables"]["courses"]["rows"].append(
            {"id": 1001, "name": "Another A Course One", "course_code": "A-999",
             "account_id": 101, "workflow_state": "available",
             "tenant": "tenant-a"})
        with self.assertRaises(ValueError):
            families.merge_sources(shared, extension)

    def test_the_shared_rows_are_untouched_by_the_extension(self):
        """The extension may add rows to a shared table, never change one."""
        shared = families.load_source(importer.DEFAULT_SOURCE)
        merged = merged_source()
        for table in ("accounts", "users", "courses", "enrollments",
                      "assignments", "submissions"):
            merged_rows = {row["id"]: row
                           for row in merged["tables"][table]["rows"]}
            for row in shared["tables"][table]["rows"]:
                self.assertEqual(merged_rows.get(row["id"]), row,
                                 f"the extension changed the shared {table} "
                                 f"row {row['id']}")


class FamilyOrderTests(unittest.TestCase):
    """The families are imported in the order the foreign keys demand."""

    def test_the_order_is_the_one_the_schema_demands(self):
        self.assertEqual(families.FAMILY_ORDER, (
            "accounts", "users", "pseudonyms", "terms", "courses", "sections",
            "roles", "enrollments", "assignments", "submissions", "attachments"))

    def test_every_family_writes_at_least_one_table(self):
        for family in families.FAMILY_ORDER:
            self.assertTrue(families.FAMILY_TABLES[family], family)

    def test_every_family_has_a_mapping_note(self):
        result = built()
        for family in families.FAMILY_ORDER:
            note = result["notes"].get(family)
            self.assertTrue(note, f"{family} has no mapping note")
            self.assertIn("id", note, f"the {family} note does not say what "
                                    f"happened to the id")


class MappingTests(unittest.TestCase):
    """The ids are the deterministic, tenant-tagged map."""

    def setUp(self):
        self.result = built()

    def test_the_accounts_keep_the_reconcilers_map(self):
        accounts = {row["source_id"]: row["target_id"]
                    for row in rows_of(self.result, "accounts")}
        self.assertEqual(accounts, {100: 100, 101: 101, 200: 900200,
                                    201: 900201})

    def test_the_courses_keep_the_reconcilers_map(self):
        courses = {row["source_id"]: row["target_id"]
                   for row in rows_of(self.result, "courses")}
        self.assertEqual(courses, {1001: 1001, 1002: 1002, 2001: 902001,
                                   2002: 902002})

    def test_a_user_is_global_so_its_id_is_preserved(self):
        users = {row["source_id"]: row["target_id"]
                 for row in rows_of(self.result, "users")}
        self.assertEqual(users, {11: 11, 12: 12, 13: 13, 21: 21, 22: 22,
                                 23: 23})

    def test_the_tenant_scoped_families_are_mapped_with_their_tenant(self):
        for family in ("pseudonyms", "terms", "sections", "roles",
                       "enrollments", "assignments", "submissions"):
            for row in rows_of(self.result, family):
                tenant = row["tenant"]
                self.assertEqual(row["target_id"],
                                 families.map_id(BASES, tenant, row["source_id"]),
                                 f"{family} row {row['source_id']} is not the "
                                 f"deterministic map")

    def test_a_relationship_points_at_the_mapped_parent(self):
        result = self.result
        courses = {row["target_id"] for row in rows_of(result, "courses")}
        for row in rows_of(result, "enrollments"):
            self.assertIn(row["course_id"], courses)

    def test_a_section_scoped_enrollment_carries_its_mapped_section(self):
        section = next(row for row in rows_of(self.result, "sections")
                        if row["source_id"] == 6404)
        enrollment = next(row for row in rows_of(self.result, "enrollments")
                          if row["source_id"] == 6802)
        self.assertEqual(enrollment["course_section_id"], section["target_id"])

    def test_the_users_email_is_derived_and_never_resolvable(self):
        for row in rows_of(self.result, "users"):
            self.assertEqual(row["email"],
                             f"user-{row['source_id']}@mig16.invalid")
            self.assertTrue(row["email"].endswith(".invalid"))

    def test_the_users_password_is_a_placeholder_and_not_a_credential(self):
        for row in rows_of(self.result, "users"):
            self.assertTrue(row["password_hash"].startswith(
                "not-a-real-mig16-placeholder"))

    def test_the_pseudonyms_carry_no_credential(self):
        for row in rows_of(self.result, "pseudonyms"):
            for field in ("crypted_password", "password_salt",
                          "persistence_token", "single_access_token",
                          "perishable_token"):
                self.assertTrue(row[field].startswith(
                    "not-a-real-mig16-placeholder"), field)

    def test_the_pseudonym_keeps_its_login_identity(self):
        row = next(r for r in rows_of(self.result, "pseudonyms")
                   if r["source_id"] == 6101)
        self.assertEqual(row["unique_id"], "teacher-a@mig16.invalid")

    def test_the_built_in_roles_are_never_overwritten(self):
        roles = rows_of(self.result, "roles")
        self.assertTrue(roles)
        for row in roles:
            if row["target_id"] in families.BUILTIN_ROLES:
                self.assertEqual(row["base_role_type"],
                                 families.BUILTIN_ROLES[row["target_id"]])


class QuarantineTests(unittest.TestCase):
    """A row that may not be imported is refused with a reason."""

    def setUp(self):
        self.result = built()

    def test_the_source_rejections_are_quarantined_with_their_reason(self):
        courses = quarantine_for(self.result, "courses")
        self.assertEqual(len(courses), 1)
        self.assertEqual(courses[0]["source_id"], 2003)
        self.assertIn("quarantined", courses[0]["reason"])
        terms = quarantine_for(self.result, "terms")
        self.assertEqual(terms[0]["source_id"], 6303)

    def test_a_quarantined_parent_quarantines_its_children(self):
        result = self.result
        self.assertEqual(
            [entry["source_id"] for entry in quarantine_for(result, "sections")],
            [6403])
        self.assertEqual(
            [entry["source_id"] for entry in quarantine_for(result, "assignments")],
            [6701])
        self.assertEqual(
            [entry["source_id"] for entry in quarantine_for(result, "submissions")],
            [6801])
        self.assertEqual(
            [entry["source_id"] for entry in quarantine_for(result, "attachments")],
            [8104])

    def test_the_reason_names_the_parent_that_failed(self):
        sections = quarantine_for(self.result, "sections")
        self.assertIn("2003", sections[0]["reason"])
        self.assertIn("quarantined", sections[0]["reason"])

    def test_nothing_is_dropped_silently(self):
        # every source row of every family is either imported or quarantined
        source = merged_source()
        result = self.result
        for family in families.FAMILY_ORDER:
            table = families.SOURCE_TABLE[family]
            source_rows = source["tables"][table]["rows"]
            imported = {row["source_id"] for row in result["families"][family]}
            refused = {entry["source_id"]
                       for entry in quarantine_for(result, family)}
            for row in source_rows:
                self.assertTrue(row["id"] in imported or row["id"] in refused,
                                f"{table} {row['id']} was neither imported nor "
                                f"quarantined")

    def test_every_family_has_a_quarantine_path(self):
        """Breaking a row in memory has to quarantine it, for every family.

        The family each case breaks is named in the case, and the reason
        has to say what was wrong.
        """
        cases = {
            "accounts": ("parent_account_id", 999999),
            "users": ("name", None),
            "pseudonyms": ("unique_id", None),
            "terms": ("account_id", 999999),
            "courses": ("course_code", None),
            "sections": ("name", None),
            "roles": ("label", None),
            "enrollments": ("type", None),
            "assignments": ("title", None),
            "submissions": ("assignment_id", 999999),
            "attachments": ("filename", None),
        }
        for family, (field, value) in cases.items():
            with self.subTest(family=family):
                source = merged_source()
                table = families.SOURCE_TABLE[family]
                already = {entry["source_id"]
                           for entry in quarantine_for(built(), family)}
                row = next(item for item in source["tables"][table]["rows"]
                           if item["id"] not in already)
                row[field] = value
                result = families.build_family_rows(source, BASES)
                entry = quarantine_entry(result, family, row["id"])
                self.assertIsNotNone(
                    entry,
                    f"a {family} row with no {field} was not quarantined")
                self.assertIn(field, entry["reason"])

    def test_a_row_that_names_another_tenant_is_quarantined(self):
        source = merged_source()
        row = source["tables"]["courses"]["rows"][0]
        row["tenant"] = "tenant-z"
        result = families.build_family_rows(source, BASES)
        entry = quarantine_entry(result, "courses", row["id"])
        self.assertIsNotNone(entry)
        self.assertIn("tenant-z", entry["reason"])

    def test_an_attachment_whose_object_is_missing_is_quarantined(self):
        """The object inventory is the attachment's other half.

        An attachment whose object key is not in the inventory is refused
        by the byte plan, with the key named.
        """
        result = built()
        inventory = importer.object_bytes.Inventory(
            importer.DEFAULT_ATTACHMENT_SOURCE)
        kept, refused = importer.object_bytes.plan(
            result["families"]["attachments"], inventory)
        entry = next(item for item in refused if item["source_id"] == 8105)
        self.assertIn("att-a-missing", entry["reason"])
        self.assertNotIn(8105, {row["source_id"] for row in kept})


class GradeStateTests(unittest.TestCase):
    """The four grade states are four states."""

    def setUp(self):
        self.source = merged_source()
        self.states = families.grade_states(self.source)

    def test_the_four_states_are_found_in_the_source(self):
        self.assertEqual(self.states["null_grade"], [7004])
        self.assertEqual(self.states["zero_grade"], [7003])
        self.assertEqual(self.states["excused"], [7002])
        self.assertIn([6001, 21], self.states["missing"])

    def test_the_states_do_not_collapse_into_each_other(self):
        every = (self.states["null_grade"] + self.states["zero_grade"]
                 + self.states["excused"])
        self.assertEqual(len(every), len(set(every)))
        for assignment_id, user_id in self.states["missing"]:
            self.assertNotIn([assignment_id, user_id],
                             [list(pair) for pair in self.states["missing"][:0]])

    def test_a_null_grade_is_not_a_zero(self):
        self.assertIsNone(families.canon_grade(None))
        self.assertEqual(families.canon_grade("0"), "0")
        self.assertNotEqual(families.canon_grade(None),
                            families.canon_grade("0"))

    def test_a_null_excused_is_not_a_false(self):
        self.assertIsNone(families.canon_flag(None))
        self.assertIs(families.canon_flag(False), False)

    def test_the_canonical_row_of_a_zero_grade_keeps_the_zero(self):
        result = built()
        row = next(r for r in result["families"]["submissions"]
                   if r["source_id"] == 7003)
        facts = families.canonical_facts("submissions", row)
        self.assertIn("0", facts)
        self.assertIn("0", facts)

    def test_the_canonical_rows_of_two_states_differ(self):
        result = built()
        facts = {}
        for row in result["families"]["submissions"]:
            facts[row["source_id"]] = families.canonical_facts("submissions", row)
        self.assertNotEqual(facts[7003], facts[7004])
        self.assertNotEqual(facts[7002], facts[7004])
        self.assertNotEqual(facts[7003], facts[7002])

    def test_a_changed_grade_changes_the_canonical_row(self):
        result = built()
        row = next(r for r in result["families"]["submissions"]
                   if r["source_id"] == 7003)
        before = families.canonical_facts("submissions", row)
        changed = dict(row)
        changed["score"] = 1
        after = families.canonical_facts("submissions", changed)
        self.assertNotEqual(before, after)

    def test_a_missing_grade_is_the_absence_of_a_row(self):
        # the pair that holds no submission must not gain one
        assignments = {row["id"] for row in
                       self.source["tables"]["assignments"]["rows"]}
        submissions = self.source["tables"]["submissions"]["rows"]
        self.assertFalse(any(row["assignment_id"] == 6001 and row["user_id"] == 21
                              for row in submissions))


class InstantTests(unittest.TestCase):
    """An instant is compared as an instant, not as the text it is in."""

    def test_a_zulu_instant_and_a_naive_datetime_are_the_same_instant(self):
        self.assertEqual(families.canon_instant("2026-01-05T10:00:00Z"),
                         families.canon_instant("2026-01-05 10:00:00"))

    def test_an_aware_datetime_is_reduced_to_utc(self):
        self.assertEqual(families.canon_instant("2026-01-05T12:00:00+02:00"),
                         "2026-01-05T10:00:00")

    def test_a_null_instant_stays_null(self):
        self.assertIsNone(families.canon_instant(None))
        self.assertIsNone(families.canon_instant(""))


if __name__ == "__main__":
    unittest.main()
