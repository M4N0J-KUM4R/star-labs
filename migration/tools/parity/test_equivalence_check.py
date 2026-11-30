#!/usr/bin/env python3
"""Regression tests for equivalence_check.py.

The gate's own negative controls: every check this tool makes must be
provable to fail when the difference it polices is injected. A gate that
cannot turn red is not a gate.

Run from migration/tools/parity:
    python3 -m unittest -v test_equivalence_check
"""

from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import equivalence_check as eq  # noqa: E402


RECORDED_HEADERS = {
    "content-type": "application/json; charset=utf-8",
    "link": '<http://127.0.0.1:[..]/api/v1/courses?page=1&per_page=10>; rel="current",'
            '<http://127.0.0.1:[..]/api/v1/courses?page=1&per_page=10>; rel="first",'
            '<http://127.0.0.1:[..]/api/v1/courses?page=1&per_page=10>; rel="last"',
    "x-canvas-user-id": "10000000000001",
    "x-canvas-meta": "at=10000000000007;dk=10000000000001;o=courses;n=index;b=[..]",
    "set-cookie": "[..]",
}

RECORDED_BODY = [
    {
        "id": 1,
        "name": "Parity Course",
        "course_code": "PARITY",
        "account_id": 6,
        "created_at": "2026-11-26T20:10:16Z",
        "enrollment_term_id": 6,
        "calendar": {"ics": "http://127.0.0.1:[..]/feeds/calendars/x.ics"},
        "enrollments": [
            {
                "type": "teacher",
                "role": "TeacherEnrollment",
                "role_id": 44,
                "user_id": 1,
                "enrollment_state": "active",
            }
        ],
    }
]


def make_case() -> dict:
    return {
        "request": {"method": "GET", "path": "/api/v1/courses",
                     "headers": {"Authorization": "Bearer __REPLAY_TOKEN__"}},
        "response": {"status": 200, "headers": dict(RECORDED_HEADERS)},
        "body": json.loads(json.dumps(RECORDED_BODY)),
        "name": "courses-get-courses",
    }


def live(body=None, status=200, headers=None) -> tuple[int, list, str]:
    hdrs = list((headers if headers is not None else RECORDED_HEADERS).items())
    body_text = json.dumps(body if body is not None else RECORDED_BODY)
    return status, hdrs, body_text


class StrictReleaseTests(unittest.TestCase):
    def test_strict_release_requires_rails_evidence(self):
        with self.assertRaises(SystemExit) as raised:
            eq.main(["--cases", ".", "--url", "http://rust", "--token", "t", "--strict-release"])
        self.assertEqual(raised.exception.code, 2)

    def test_listing_selector_is_exact_get_courses(self):
        self.assertTrue(eq.is_strict_release_case(make_case()))
        case = make_case()
        case["request"]["path"] = "/api/v1/accounts/6/courses"
        self.assertFalse(eq.is_strict_release_case(case))


class Wildcards(unittest.TestCase):
    def test_plain_value_matches_exactly(self):
        self.assertTrue(eq.wildcard_match("600.0", "600.0"))
        self.assertFalse(eq.wildcard_match("600.0", "599.0"))

    def test_dotdot_matches_any_run(self):
        self.assertTrue(eq.wildcard_match("token-[..]-suffix", "token-abcdefg-suffix"))
        self.assertFalse(eq.wildcard_match("token-[..]-suffix", "token-abcdefg-other"))

    def test_whole_value_wildcard(self):
        self.assertTrue(eq.wildcard_match("[..]", "literally anything"))
        self.assertFalse(eq.wildcard_match("[..]x", "y"))

    def test_host_is_wildcarded_in_link(self):
        # a different host:port must not fail the pagination fingerprint
        recorded = RECORDED_HEADERS["link"]
        actual = recorded.replace("127.0.0.1:[..]", "10.0.0.5:34829")
        self.assertEqual(
            eq.pagination_fingerprint(recorded), eq.pagination_fingerprint(actual)
        )


class StatusCheck(unittest.TestCase):
    def test_equivalent_answer_passes(self):
        self.assertEqual(eq.check_case(make_case(), *live()), [])

    def test_status_difference_is_caught(self):
        diffs = eq.check_case(make_case(), *live(status=403))
        self.assertTrue(any(d.startswith("status:") for d in diffs))


class HeaderChecks(unittest.TestCase):
    def _diffs_with_live_header(self, name, value):
        headers = dict(RECORDED_HEADERS)
        headers[name] = value
        return eq.check_case(make_case(), *live(headers=headers))

    def test_missing_header_is_caught(self):
        headers = {k: v for k, v in RECORDED_HEADERS.items() if k != "link"}
        diffs = eq.check_case(make_case(), *live(headers=headers))
        self.assertTrue(any("header link: missing" in d for d in diffs))

    def test_content_type_difference_is_caught(self):
        diffs = self._diffs_with_live_header("content-type", "text/html")
        self.assertTrue(any("content-type" in d for d in diffs))

    def test_x_canvas_user_id_difference_is_caught(self):
        diffs = self._diffs_with_live_header("x-canvas-user-id", "999")
        self.assertTrue(any("x-canvas-user-id" in d for d in diffs))

    def test_volatile_wildcard_header_is_not_flagged(self):
        # x-canvas-meta diagnostics and set-cookie carry [..]; changing the
        # live value behind a wildcard must pass
        headers = dict(RECORDED_HEADERS)
        headers["x-canvas-meta"] = "at=10000000000007;dk=10000000000001;o=courses;n=index;b=9999"
        headers["set-cookie"] = "_t=another-session-id"
        self.assertEqual(eq.check_case(make_case(), *live(headers=headers)), [])

    def test_link_page_change_is_caught(self):
        # the page query is the pagination contract, not a wildcard
        changed = RECORDED_HEADERS["link"].replace("page=1", "page=2")
        diffs = self._diffs_with_live_header("link", changed)
        self.assertTrue(any("pagination" in d for d in diffs))

    def test_link_rel_order_is_caught(self):
        # rel order is part of Canvas' answer; swap first and last
        pairs = eq.parse_link_header(RECORDED_HEADERS["link"])
        swapped = ", ".join(
            '<http://127.0.0.1:[..]/api/v1/courses?page=1&per_page=10>; rel="%s"'
            % rel for _, rel in [pairs[2], pairs[1], pairs[0]]
        )
        diffs = self._diffs_with_live_header("link", swapped)
        self.assertTrue(any("pagination" in d for d in diffs))

    def test_missing_rel_is_caught(self):
        without_last = ", ".join(
            chunk for chunk in RECORDED_HEADERS["link"].split(", ") if 'rel="last"' not in chunk
        )
        diffs = self._diffs_with_live_header("link", without_last)
        self.assertTrue(any("pagination" in d for d in diffs))


class OrderedResults(unittest.TestCase):
    def test_reordered_array_elements_are_caught(self):
        # a two-element recording, answered with the elements swapped
        second = dict(RECORDED_BODY[0], id=2, name="Parity Course 2")
        case = make_case()
        case["body"] = [RECORDED_BODY[0], second]
        diffs = eq.check_case(case, *live(body=[second, RECORDED_BODY[0]]))
        self.assertTrue(any("$[0].id" in d for d in diffs))

    def test_object_member_order_is_not_significant(self):
        # Different object-member ordering is not a different JSON value.
        item = RECORDED_BODY[0]
        alphabetical = {k: item[k] for k in sorted(item)}
        diffs = eq.check_case(make_case(), *live(body=[alphabetical]))
        self.assertEqual(diffs, [])

    def test_nested_object_member_order_is_not_significant(self):
        item = json.loads(json.dumps(RECORDED_BODY[0]))
        enrollment = {k: item["enrollments"][0][k]
                      for k in sorted(item["enrollments"][0])}
        item["enrollments"] = [enrollment]
        diffs = eq.check_case(make_case(), *live(body=[item]))
        self.assertEqual(diffs, [])

    def test_missing_and_extra_object_members_are_caught(self):
        actual = [dict(RECORDED_BODY[0])]
        del actual[0]["name"]
        actual[0]["unexpected"] = 1
        diffs = eq.check_case(make_case(), *live(body=actual))
        self.assertIn("$[0]: missing fields ['name'], extra fields ['unexpected']", diffs)

    def test_a_boolean_is_not_a_number(self):
        self.assertNotEqual(eq.ordered_equal({"id": 1}, {"id": True}), [])

    def test_array_length_difference_is_caught(self):
        two = [RECORDED_BODY[0], dict(RECORDED_BODY[0], id=2)]
        diffs = eq.check_case(make_case(), *live(body=two))
        self.assertTrue(any("length" in d for d in diffs))

    def test_value_difference_is_caught(self):
        changed = json.loads(json.dumps(RECORDED_BODY))
        changed[0]["name"] = "Not Parity Course"
        diffs = eq.check_case(make_case(), *live(body=changed))
        self.assertTrue(any(".name" in d and "Parity Course" in d for d in diffs))

    def test_wildcarded_value_passes(self):
        # calendar.ics carries the recorded [..] wildcard for host:port
        changed = json.loads(json.dumps(RECORDED_BODY))
        changed[0]["calendar"]["ics"] = "http://127.0.0.1:55555/feeds/calendars/x.ics"
        self.assertEqual(eq.check_case(make_case(), *live(body=changed)), [])


class ListingSelection(unittest.TestCase):
    def test_courses_listing_is_selected(self):
        self.assertTrue(eq.is_listing_case(make_case()))

    def test_account_courses_listing_is_selected(self):
        case = make_case()
        case["request"]["path"] = "/api/v1/accounts/6/courses"
        self.assertTrue(eq.is_listing_case(case))

    def test_assignments_listing_is_selected(self):
        case = make_case()
        case["request"]["path"] = "/api/v1/courses/1/assignments"
        self.assertTrue(eq.is_listing_case(case))

    def test_non_listing_is_not_selected(self):
        for path in ("/api/v1/courses/1", "/api/v1/courses/1/users",
                     "/api/v1/accounts", "/api/v1/courses/1/assignments/5"):
            case = make_case()
            case["request"]["path"] = path
            self.assertFalse(eq.is_listing_case(case), path)

    def test_non_get_is_not_selected(self):
        case = make_case()
        case["request"]["method"] = "POST"
        self.assertFalse(eq.is_listing_case(case))


class CaseLoading(unittest.TestCase):
    def test_load_case_reads_recorded_contract(self):
        cases = Path(__file__).resolve().parent.parent.parent / "rust/app-cases/http"
        target = cases / "courses-get-courses.toml"
        if not target.exists():  # the corpus is a repo artifact; skip cleanly
            self.skipTest("corpus not present")
        case = eq.load_case(target)
        self.assertEqual(case["request"]["path"], "/api/v1/courses")
        self.assertEqual(case["response"]["status"], 200)
        self.assertIsInstance(case["body"], list)
        self.assertIn("link", case["response"]["headers"])


if __name__ == "__main__":
    unittest.main()
