"""Check that recorded enrollment IDs still resolve the oracle's overrides."""
import json
from pathlib import Path
import unittest


PARITY_TOOLS = Path(__file__).resolve().parent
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
