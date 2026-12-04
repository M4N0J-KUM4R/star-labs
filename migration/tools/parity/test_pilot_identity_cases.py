#!/usr/bin/env python3
"""Tests for the recording of what Canvas answers the pilot's identities.

The recording is what a live Canvas answered for the pilot, the student and
the observer on the pilot's path. These tests pin the two rules that make it
worth something:

* the fields a fresh instance invents for itself are wildcards, so a
  recording can be checked against the NEXT instance;
* a difference is reported as a path, never as a value.
"""

import json
import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import pilot_identity_cases as cases  # noqa: E402

CASES_PATH = pathlib.Path(__file__).resolve().parent / "pilot_identity_cases.json"


class TheRecordingTests(unittest.TestCase):
    """The committed recording."""

    def test_the_recording_holds_a_case_for_every_pilot_identity(self):
        recording = json.loads(CASES_PATH.read_text(encoding="utf-8"))
        identities = {case["identity"] for case in recording["cases"]}
        self.assertEqual(identities, {"pilot", "student", "observer"})

    def test_the_recording_holds_no_credential(self):
        text = CASES_PATH.read_text(encoding="utf-8")
        self.assertNotIn("Bearer", text)
        self.assertNotIn("token", text.lower())

    def test_every_case_is_the_pilot_path(self):
        recording = json.loads(CASES_PATH.read_text(encoding="utf-8"))
        self.assertEqual(recording["recorded_from"]["path"], cases.PILOT_PATH)
        self.assertEqual(recording["recorded_from"]["method"], "GET")
        for case in recording["cases"]:
            self.assertEqual(case["status"], 200)

    def test_the_identities_see_different_cases(self):
        # The point of recording per identity: the student's answer and the
        # observer's answer are not the teacher's answer.
        recording = json.loads(CASES_PATH.read_text(encoding="utf-8"))
        by_identity = {case["identity"]: case["body"] for case in recording["cases"]}
        users = {
            identity: body[0]["enrollments"][0]["user_id"]
            for identity, body in by_identity.items()
        }
        self.assertEqual(len(set(users.values())), len(users))


class TheNormalisationTests(unittest.TestCase):
    """The fields a fresh instance invents for itself."""

    def test_the_uuid_and_the_timestamp_are_wildcards(self):
        body = [{"id": 1, "uuid": "abc", "created_at": "2026-01-01T00:00:00Z"}]
        normalised = cases.normalise(body)
        self.assertEqual(normalised[0]["uuid"], cases.WILDCARD)
        self.assertEqual(normalised[0]["created_at"], cases.WILDCARD)
        self.assertEqual(normalised[0]["id"], 1)

    def test_the_calendar_feed_keeps_its_shape_and_wildcards_the_uuid(self):
        body = [
            {
                "calendar": {
                    "ics": "http://127.0.0.1/feeds/calendars/course_abc123.ics"
                }
            }
        ]
        normalised = cases.normalise(body)
        self.assertEqual(
            normalised[0]["calendar"]["ics"],
            "http://127.0.0.1/feeds/calendars/course_[..].ics",
        )

    def test_a_wildcard_matches_any_value(self):
        self.assertTrue(cases._wildcard_match("[..]", "anything"))
        self.assertTrue(cases._wildcard_match("course_[..].ics", "course_abc.ics"))
        self.assertFalse(cases._wildcard_match("course_[..].ics", "course.ics"))

    def test_absolute_urls_are_compared_by_their_path(self):
        # Two servers report different addresses for the same resource.
        self.assertTrue(
            cases._wildcard_match(
                "http://127.0.0.1:53080/feeds/calendars/course_[..].ics",
                "http://canvas.internal:3000/feeds/calendars/course_abc.ics",
            )
        )


class TheDifferenceTests(unittest.TestCase):
    """The differences are paths, never values."""

    def test_an_equal_body_has_no_difference(self):
        body = [{"id": 1, "name": "Parity Course"}]
        self.assertEqual(cases.differences(body, body), [])

    def test_a_different_value_is_reported_as_a_path(self):
        recorded = [{"id": 1, "name": "Parity Course"}]
        actual = [{"id": 1, "name": "Another Course"}]
        diffs = cases.differences(recorded, actual)
        self.assertEqual(len(diffs), 1)
        self.assertIn("$[0].name", diffs[0])
        self.assertNotIn("Parity Course", diffs[0])
        self.assertNotIn("Another Course", diffs[0])

    def test_a_different_length_is_reported(self):
        self.assertEqual(
            cases.differences([{"id": 1}], [{"id": 1}, {"id": 2}]),
            ["$: length 1, got 2"],
        )

    def test_a_missing_field_is_reported(self):
        diffs = cases.differences([{"id": 1, "name": "x"}], [{"id": 1}])
        self.assertEqual(diffs, ["$[0]: missing fields name"])


class TheIdentityParsingTests(unittest.TestCase):
    """The `--identity name=token-file` pairs."""

    def test_a_pair_is_split_at_the_first_equals(self):
        pairs = cases.parse_identities(["student=/tmp/token"])
        self.assertEqual(pairs, [("student", pathlib.Path("/tmp/token"))])

    def test_a_pair_without_a_name_is_refused(self):
        with self.assertRaises(Exception):
            cases.parse_identities(["=/tmp/token"])

    def test_a_pair_without_a_file_is_refused(self):
        with self.assertRaises(Exception):
            cases.parse_identities(["student"])


if __name__ == "__main__":
    unittest.main()
