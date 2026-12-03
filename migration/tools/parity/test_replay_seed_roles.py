"""Check that the recorded corpus still resolves against the replay seed.

Two things are pinned here: the recorded enrollment IDs still resolve the
oracle's overrides, and the account-scoped course listing is seeded from the
recorded body, so the port and the live Canvas answer it with the courses the
recording carries.
"""
import json
from pathlib import Path
import sys
import unittest


PARITY_TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(PARITY_TOOLS))

import seed_replay_db as seed_module  # noqa: E402

RECORDINGS = PARITY_TOOLS.parents[1] / "rust" / "app-cases" / "http"
DESTRUCTIVE_RIGHTS = {
    "manage_assignments_delete",
    "manage_courses_delete",
    "manage_courses_reset",
    "manage_groups_delete",
    "manage_lti_delete",
}


class ReplaySeedRoles(unittest.TestCase):
    def test_teacher_and_account_admin_keep_the_recorded_locked_denials(self):
        seed = json.loads((PARITY_TOOLS / "replay-seed.json").read_text())
        course, = json.loads((RECORDINGS / "courses-get-courses.body").read_text())
        teacher, = [e for e in course["enrollments"] if e["type"] == "teacher"]
        enrollment, = [
            e for e in seed["enrollments"]["rows"]
            if (e["course_id"], e["user_id"], e["type"])
            == (course["id"], teacher["user_id"], teacher["role"])
        ]
        self.assertEqual(enrollment["role_id"], teacher["role_id"])
        self.assertNotEqual(enrollment["role_id"], 6)
        for role_id in (enrollment["role_id"], 6):  # shared evaluator's AccountAdmin ID
            with self.subTest(role_id=role_id):
                denials = {
                    r["permission"] for r in seed["role_overrides"]["rows"]
                    if r["context_type"] == "Account"
                    and r["context_id"] == course["account_id"]
                    and r["role_id"] == role_id
                    and r["enabled"] is False and r["locked"] is True
                }
                self.assertEqual(denials, DESTRUCTIVE_RIGHTS)
class ReplaySeedAccountCourses(unittest.TestCase):
    """The account-scoped course listing is seeded from the recorded body.

    The recorded body is the contract: it carries the courses the account's
    listing answers with, and the fixture has to seed exactly those rows. A
    fixture with fewer courses makes the port and the live Canvas answer with
    fewer courses and a different `link` header than the recording says.
    """

    # The fields the recorded body carries and the fixture's course row keeps
    # as they are.
    SAME_FIELDS = (
        "id",
        "name",
        "course_code",
        "account_id",
        "created_at",
        "start_at",
        "end_at",
        "default_view",
        "enrollment_term_id",
        "is_public",
        "root_account_id",
        "uuid",
        "public_syllabus",
        "public_syllabus_to_auth",
        "is_public_to_auth_users",
        "time_zone",
    )

    # The state a course is STORED in, and the state Canvas reports for it:
    # `Course#api_state` (canvas-src/app/models/course.rb:1934-1938) reports a
    # course stored as `created` or `claimed` as `unpublished`.
    REPORTED_STATE = {
        "created": "unpublished",
        "claimed": "unpublished",
        "available": "available",
    }

    def seed(self) -> dict:
        return json.loads((PARITY_TOOLS / "replay-seed.json").read_text())

    def recorded_listing(self) -> list:
        return json.loads(
            (RECORDINGS / "accounts-get-accounts-courses.body").read_text()
        )

    def test_the_seed_carries_every_course_the_recording_lists(self):
        recorded = self.recorded_listing()
        rows = {row["id"]: row for row in self.seed()["courses"]["rows"]}
        self.assertEqual(
            sorted(rows),
            [course["id"] for course in recorded],
            "the fixture has to seed exactly the courses the recording lists",
        )

    def test_every_seeded_course_carries_the_recorded_fields(self):
        rows = {row["id"]: row for row in self.seed()["courses"]["rows"]}
        for course in self.recorded_listing():
            with self.subTest(course=course["id"]):
                row = rows[course["id"]]
                for field in self.SAME_FIELDS:
                    self.assertEqual(row[field], course[field], field)
                # Canvas stores the quota in bytes and reports it in megabytes.
                self.assertEqual(
                    row["storage_quota"], course["storage_quota_mb"] * 1_000_000
                )

    def test_the_stored_state_is_the_one_canvas_reports_as_the_recording(self):
        rows = {row["id"]: row for row in self.seed()["courses"]["rows"]}
        for course in self.recorded_listing():
            with self.subTest(course=course["id"]):
                stored = rows[course["id"]]["workflow_state"]
                self.assertIn(stored, self.REPORTED_STATE)
                self.assertEqual(self.REPORTED_STATE[stored], course["workflow_state"])

    def test_the_port_is_seeded_with_the_stored_state(self):
        seed = self.seed()
        columns = seed["courses"]["columns"]
        self.assertIn("workflow_state", columns)
        index = columns.index("workflow_state")
        seeded = [
            params
            for table, _sql, params in seed_module.oracle_rows(
                seed_module.PROFILE_DEFAULT
            )
            if table == "courses"
        ]
        self.assertEqual(len(seeded), len(self.recorded_listing()))
        self.assertEqual(
            [params[index] for params in seeded],
            [row["workflow_state"] for row in seed["courses"]["rows"]],
        )

    def test_the_listing_by_enrolment_still_answers_with_one_course(self):
        # The listing by enrolment is backed by the enrollments, not by the
        # account's course set: the recorded actor is enrolled in course 1
        # only, so growing the account's course set cannot change that answer.
        courses = {row["course_id"] for row in self.seed()["enrollments"]["rows"]}
        self.assertEqual(courses, {1})
        listing = json.loads((RECORDINGS / "courses-get-courses.body").read_text())
        self.assertEqual([course["id"] for course in listing], [1])
