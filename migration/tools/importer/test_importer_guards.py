#!/usr/bin/env python3
"""Offline negative tests for the MIG-16 importer's safety guards.

No database, no network, no psycopg: these check that the importer refuses
to touch anything but the fixed synthetic CI database, that it never drops a
database it did not create, and that the edge check can turn red.

Run:
    cd migration
    python3 -m unittest discover -s tools/importer -p 'test_importer_guards.py'
"""

from __future__ import annotations

import importlib.util
import pathlib
import unittest

TOOL_DIR = pathlib.Path(__file__).resolve().parent
MODULE_PATH = TOOL_DIR / "import_two_tenants.py"

_spec = importlib.util.spec_from_file_location("import_two_tenants", MODULE_PATH)
importer = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(importer)

ACK = {importer.DISPOSABLE_ACK_ENV: "1"}


class GuardTests(unittest.TestCase):
    """The importer may only touch the fixed synthetic CI database."""

    def test_the_fixed_ci_url_is_accepted(self):
        self.assertIsNone(
            importer.refusal_reason(importer.CI_REPLAY_DATABASE_URL, ACK))

    def test_any_other_url_is_refused(self):
        refused = [
            # another host
            "postgres://star@127.0.0.1:5432/postgres",
            "postgres://canvas:canvas@postgres:5432/canvas_replay",
            # the service name instead of localhost
            "postgres://canvas:canvas@127.0.0.1:5432/canvas_replay",
            # an empty host (a unix socket)
            "postgres://canvas:canvas@/canvas_replay",
            # another database on the same server
            "postgres://canvas:canvas@localhost:5432/postgres",
            # extra options
            "postgres://canvas:canvas@localhost:5432/canvas_replay?sslmode=disable",
            # another scheme
            "postgresql://canvas:canvas@localhost:5432/canvas_replay",
            # another password
            "postgres://canvas:hunter2@localhost:5432/canvas_replay",
        ]
        for url in refused:
            with self.subTest(url=url):
                self.assertIsNotNone(importer.refusal_reason(url, ACK),
                                     f"{url} was accepted")

    def test_no_url_is_refused(self):
        self.assertIsNotNone(importer.refusal_reason(None, ACK))
        self.assertIsNotNone(importer.refusal_reason("", ACK))

    def test_the_disposable_acknowledgement_is_required(self):
        url = importer.CI_REPLAY_DATABASE_URL
        self.assertIsNotNone(importer.refusal_reason(url, {}))
        for value in ("0", "no", "false", "", "maybe"):
            with self.subTest(value=value):
                self.assertIsNotNone(
                    importer.refusal_reason(url, {importer.DISPOSABLE_ACK_ENV: value}))

    def test_the_acknowledgement_is_read_from_the_environment(self):
        # the default is the real environment, so the CI step must set it
        self.assertIsNotNone(
            importer.refusal_reason(importer.CI_REPLAY_DATABASE_URL, {}))


class DropOwnershipTests(unittest.TestCase):
    """A database is dropped only when this run created it."""

    def test_a_database_that_was_not_created_is_not_dropped(self):
        self.assertFalse(
            importer.drop_owned_database(importer.CI_REPLAY_DATABASE_URL,
                                         "mig16_import_1_2", created=False))

    def test_a_name_outside_the_generated_pattern_is_refused(self):
        for name in ("canvas_replay", "postgres", "mig16_import_x",
                     "mig16_import_1", "mig16_import_1_2_extra",
                     "MIG16_IMPORT_1_2", "mig16_import_1_2; DROP DATABASE postgres"):
            with self.subTest(name=name):
                with self.assertRaises(importer.ImportFailure):
                    importer.drop_owned_database(importer.CI_REPLAY_DATABASE_URL,
                                                 name, created=True)

    def test_the_generated_name_matches_the_pattern(self):
        name = importer.disposable_database_name()
        self.assertTrue(importer.DB_NAME_PATTERN.fullmatch(name))
        self.assertTrue(name.startswith(importer.DB_PREFIX))
        # the name carries this process's pid, so another process cannot pick
        # it; two calls inside one process are the same run
        self.assertIn(f"_{__import__('os').getpid()}_", name)
        self.assertEqual(name, importer.disposable_database_name())


class MappingTests(unittest.TestCase):
    """The mapping is deterministic and the quarantine is honoured."""

    def setUp(self):
        self.source = importer.load_source(importer.DEFAULT_SOURCE)
        self.bases = importer.parse_id_base([])
        self.accounts, self.courses = importer.build_rows(self.source, self.bases)

    def test_the_mapped_ids_are_the_deterministic_map(self):
        accounts = {row["source_id"]: row["target_id"] for row in self.accounts}
        self.assertEqual(accounts, {100: 100, 101: 101, 200: 900200, 201: 900201})
        courses = {row["source_id"]: row["target_id"] for row in self.courses}
        self.assertEqual(courses, {1001: 1001, 1002: 1002,
                                   2001: 902001, 2002: 902002})

    def test_the_quarantined_course_is_not_imported(self):
        self.assertNotIn(2003, {row["source_id"] for row in self.courses})

    def test_a_course_points_at_its_mapped_account(self):
        for row in self.courses:
            account = next(a for a in self.accounts
                           if a["source_id"] == row["account_source_id"])
            self.assertEqual(row["account_target_id"], account["target_id"])


class EdgeCheckTests(unittest.TestCase):
    """The edge check has to be able to turn red, without a database."""

    def setUp(self):
        self.source = importer.load_source(importer.DEFAULT_SOURCE)
        self.bases = importer.parse_id_base([])
        self.accounts, self.courses = importer.build_rows(self.source, self.bases)

    def persisted(self):
        return {
            "accounts": [(r["target_id"], r["name"], r["parent_target_id"],
                          r["workflow_state"]) for r in self.accounts],
            "courses": [(r["target_id"], r["name"], r["course_code"],
                         r["account_target_id"], r["workflow_state"])
                        for r in self.courses],
        }

    def test_the_green_state_reports_nothing(self):
        problems = importer.check_edges(self.persisted(), self.accounts,
                                        self.courses, self.source, self.bases)
        self.assertEqual(problems, [])

    def test_a_course_pointing_at_the_other_tenant_is_reported(self):
        persisted = self.persisted()
        # the first course is pointed at the other tenant's account
        other = next(c["account_target_id"] for c in self.courses
                     if c["account_target_id"] != self.courses[0]["account_target_id"])
        persisted["courses"][0] = persisted["courses"][0][:3] + (other,) \
            + persisted["courses"][0][4:]
        problems = importer.check_edges(persisted, self.accounts, self.courses,
                                        self.source, self.bases)
        self.assertTrue(problems, "a cross-tenant course was not reported")

    def test_a_course_pointing_at_a_missing_account_is_reported(self):
        persisted = self.persisted()
        persisted["courses"][0] = persisted["courses"][0][:3] + (9999999,) \
            + persisted["courses"][0][4:]
        problems = importer.check_edges(persisted, self.accounts, self.courses,
                                        self.source, self.bases)
        self.assertTrue(problems, "a dangling course was not reported")

    def test_a_missing_course_is_reported(self):
        persisted = self.persisted()
        persisted["courses"] = persisted["courses"][1:]
        problems = importer.check_edges(persisted, self.accounts, self.courses,
                                        self.source, self.bases)
        self.assertTrue(problems, "a dropped course was not reported")


class GradeStateTests(unittest.TestCase):
    """The grade states are checked against the ids the database holds."""

    def setUp(self):
        self.source = importer.load_source(importer.DEFAULT_SOURCE)
        self.bases = importer.parse_id_base([])
        self.built = importer.families.build_family_rows(self.source, self.bases)
        refused = {(entry["table"], str(entry["source_id"]))
                   for entry in self.built["quarantine"]}
        self.states = importer.families.grade_states(self.source, refused)

    def test_a_tenant_scoped_id_is_mapped_before_the_check(self):
        # the source names assignment 6001 (tenant-b); the database holds
        # 900000 + 6001. Checking the source id would ask about a row that
        # was never written, and a missing grade would pass for the wrong
        # reason.
        mapped = importer.target_grade_states(self.states, self.built)
        self.assertIn([906001, 21], mapped["missing"])
        self.assertNotIn([6001, 21], mapped["missing"])

    def test_a_grade_state_id_without_a_row_is_refused(self):
        states = dict(self.states)
        states["zero_grade"] = list(states.get("zero_grade", [])) + [12345]
        with self.assertRaises(importer.ImportFailure):
            importer.target_grade_states(states, self.built)


class ControlTargetTests(unittest.TestCase):
    """The control points the course at another tenant's ACCOUNT."""

    def setUp(self):
        self.source = importer.load_source(importer.DEFAULT_SOURCE)
        self.bases = importer.parse_id_base([])
        self.accounts, self.courses = importer.build_rows(self.source, self.bases)

    def test_the_target_is_an_account_of_another_tenant(self):
        target = importer.control_target_account(self.accounts, self.courses)
        self.assertIsNotNone(target)
        victim = self.courses[0]
        self.assertNotEqual(target["target_id"], victim["account_target_id"])
        victim_account = next(a for a in self.accounts
                              if a["target_id"] == victim["account_target_id"])
        self.assertNotEqual(target["tenant"], victim_account["tenant"])

    def test_a_source_with_one_tenant_has_no_control_target(self):
        # every course and account in one tenant: there is nothing to point
        # the course at, and the control says so instead of pretending.
        accounts = [dict(row, tenant="root-1") for row in self.accounts]
        courses = [dict(row, tenant="root-1") for row in self.courses]
        self.assertIsNone(importer.control_target_account(accounts, courses))

    def test_a_source_without_a_course_is_refused(self):
        with self.assertRaises(importer.ImportFailure):
            importer.control_target_account(self.accounts, [])


class SeededRowTests(unittest.TestCase):
    """A seeded row the import replaced is compared, not ignored."""

    def test_a_seed_the_import_did_not_touch_is_ignored(self):
        ignore, replaced = importer.seeded_ignore(
            {"accounts": {1}, "roles": {1, 2, 3, 4, 5, 6, 7}},
            {"accounts": {900200, 900201}, "roles": set()})
        self.assertEqual(ignore["accounts"], {1})
        self.assertEqual(ignore["roles"], {1, 2, 3, 4, 5, 6, 7})
        self.assertEqual(replaced, {})

    def test_a_seed_the_import_landed_on_is_compared_and_reported(self):
        ignore, replaced = importer.seeded_ignore(
            {"accounts": {1}, "roles": {1, 2, 3, 4, 5, 6, 7}},
            {"accounts": {1, 900200, 900201}, "roles": set()})
        self.assertEqual(ignore["accounts"], set())
        self.assertEqual(replaced, {"accounts": [1]})

    def test_the_written_ids_are_the_ones_the_import_writes(self):
        source = importer.load_source(importer.DEFAULT_SOURCE)
        built = importer.families.build_family_rows(source,
                                                    importer.parse_id_base([]))
        written = importer.writers.written_target_ids(built["families"])
        self.assertIn(100, written["accounts"])
        self.assertIn(900200, written["accounts"])
        # the built-in roles are the schema's own, so the import writes none
        self.assertEqual(written.get("roles", set()), set())


class SchemaSeedTests(unittest.TestCase):
    """The guarded role ids are the ones the schema actually seeds."""

    def test_every_seeded_role_id_is_guarded(self):
        migrations = (TOOL_DIR.parent.parent / "crates" / "star-db"
                      / "migrations")
        seeded = set()
        for name in ("0099_roles_list.sql", "0267_builtin_account_roles.sql"):
            text = (migrations / name).read_text()
            for line in text.splitlines():
                line = line.strip()
                if not line.startswith("(") or "NULL, '" not in line:
                    continue
                role_id = int(line[1:].split(",", 1)[0])
                seeded.add(role_id)
        self.assertEqual(seeded, {1, 2, 3, 4, 5, 6, 7})
        self.assertEqual(set(importer.families.BUILTIN_ROLES), seeded)


if __name__ == "__main__":
    unittest.main()
