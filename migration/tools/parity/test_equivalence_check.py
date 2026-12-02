#!/usr/bin/env python3
"""Regression tests for equivalence_check.py.

The gate's own negative controls: every check this tool makes must be
provable to fail when the difference it polices is injected. A gate that
cannot turn red is not a gate.

Run from migration/tools/parity:
    python3 -m unittest -v test_equivalence_check
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
import urllib.error
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import equivalence_check as eq  # noqa: E402


CORPUS_CASE = (
    Path(__file__).resolve().parent.parent.parent
    / "rust/app-cases/http/courses-get-courses.toml"
)

STAGING_URL = "https://staging.example.test"
CANDIDATE_URL = "http://127.0.0.1:8099"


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


class AbsoluteUrlTests(unittest.TestCase):
    """A server reports its own address; that address is not a behaviour."""

    def test_two_absolute_urls_with_the_same_path_match(self):
        self.assertTrue(eq.wildcard_match(
            "http://127.0.0.1:[..]/feeds/calendars/course_X.ics",
            "http://172.19.0.4:8080/feeds/calendars/course_X.ics",
        ))

    def test_two_absolute_urls_with_different_paths_do_not_match(self):
        self.assertFalse(eq.wildcard_match(
            "http://127.0.0.1:[..]/feeds/calendars/course_X.ics",
            "http://172.19.0.4:8080/feeds/calendars/course_Y.ics",
        ))

    def test_a_plain_value_is_not_treated_as_an_absolute_url(self):
        self.assertFalse(eq.wildcard_match(
            "http://127.0.0.1:[..]/a", "http://127.0.0.1:[..]/b"))
        self.assertTrue(eq.wildcard_match("Parity Course", "Parity Course"))


class StrictReleaseTests(unittest.TestCase):
    def test_strict_release_requires_rails_evidence(self):
        with mock.patch.dict(os.environ, {"RAILS_BASE_URL": "", "RAILS_TOKEN": ""}):
            with contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as raised:
                    eq.main(["--cases", ".", "--url", CANDIDATE_URL, "--token", "t",
                             "--strict-release"])
        self.assertEqual(raised.exception.code, 2)

    def test_listing_selector_is_exact_get_courses(self):
        self.assertTrue(eq.is_strict_release_case(make_case()))
        case = make_case()
        case["request"]["path"] = "/api/v1/accounts/6/courses"
        self.assertFalse(eq.is_strict_release_case(case))


class StrictReleaseInputs(unittest.TestCase):
    """The inputs the strict release gate refuses, before it asks anything."""

    def _preflight(self, argv, approved="staging.example.test"):
        stderr = io.StringIO()
        with mock.patch.dict(os.environ, {"RAILS_BASE_URL": "", "RAILS_TOKEN": "",
                                          "RAILS_STAGING_HOST": approved}):
            with contextlib.redirect_stderr(stderr):
                with self.assertRaises(SystemExit) as raised:
                    eq.main(argv + ["--strict-preflight"], request=self._no_request)
        return raised.exception.code, stderr.getvalue()

    @staticmethod
    def _no_request(*args, **kwargs):  # pragma: no cover - must never run
        raise AssertionError("the preflight must not send a request")

    def _preflight_ok(self, argv):
        with contextlib.redirect_stdout(io.StringIO()):
            return eq.main(argv + ["--strict-preflight"], request=self._no_request)

    def test_a_staging_endpoint_is_accepted(self):
        with mock.patch.dict(os.environ,
                             {"RAILS_STAGING_HOST": "staging.example.test"}):
            code = self._preflight_ok(["--url", CANDIDATE_URL, "--token", "t",
                                       "--rails-url", STAGING_URL, "--rails-token", "t"])
        self.assertEqual(code, 0)

    def test_the_endpoint_may_come_from_the_environment(self):
        # the secret does not have to sit in the process table
        with mock.patch.dict(os.environ,
                             {"RAILS_BASE_URL": STAGING_URL, "RAILS_TOKEN": "t",
                              "RAILS_STAGING_HOST": "staging.example.test"}):
            code = self._preflight_ok(["--url", CANDIDATE_URL, "--token", "t"])
        self.assertEqual(code, 0)

    def test_a_missing_approved_host_is_refused(self):
        code, _ = self._preflight(
            ["--url", CANDIDATE_URL, "--token", "t", "--rails-url", STAGING_URL,
             "--rails-token", "t"], approved="")
        self.assertEqual(code, 2)

    def test_an_alternate_host_is_refused(self):
        # the endpoint has to name the host the owner approved
        code, _ = self._preflight(
            ["--url", CANDIDATE_URL, "--token", "t",
             "--rails-url", "https://other.example.test", "--rails-token", "t"])
        self.assertEqual(code, 2)

    def test_a_plain_http_endpoint_is_refused(self):
        code, _ = self._preflight(
            ["--url", CANDIDATE_URL, "--token", "t",
             "--rails-url", "http://staging.example.test", "--rails-token", "t"])
        self.assertEqual(code, 2)

    def test_an_approved_host_with_a_port_or_a_path_is_refused(self):
        for approved in ("staging.example.test:8443", "https://staging.example.test",
                         "*.example.test", "staging example.test"):
            code, _ = self._preflight(
                ["--url", CANDIDATE_URL, "--token", "t", "--rails-url", STAGING_URL,
                 "--rails-token", "t"], approved=approved)
            self.assertEqual(code, 2, approved)

    def test_a_missing_endpoint_is_refused(self):
        code, _ = self._preflight(["--url", CANDIDATE_URL, "--token", "t"])
        self.assertEqual(code, 2)

    def test_a_missing_credential_is_refused(self):
        code, _ = self._preflight(["--url", CANDIDATE_URL, "--token", "t",
                                   "--rails-url", STAGING_URL])
        self.assertEqual(code, 2)

    def test_a_production_endpoint_is_refused(self):
        for host in ("https://canvas.instructure.com",
                     "https://acme.instructure.com",
                     "https://canvaslms.com"):
            code, _ = self._preflight(["--url", CANDIDATE_URL, "--token", "t",
                                       "--rails-url", host, "--rails-token", "t"])
            self.assertEqual(code, 2, host)

    def test_a_non_http_endpoint_is_refused(self):
        for url in ("ftp://staging.example.test", "staging.example.test",
                    "https://user:pass@staging.example.test",
                    "https://staging.example.test/?token=x"):
            code, _ = self._preflight(["--url", CANDIDATE_URL, "--token", "t",
                                       "--rails-url", url, "--rails-token", "t"])
            self.assertEqual(code, 2, url)

    def test_a_credential_with_whitespace_is_refused(self):
        code, _ = self._preflight(["--url", CANDIDATE_URL, "--token", "t",
                                   "--rails-url", STAGING_URL,
                                   "--rails-token", "two tokens"])
        self.assertEqual(code, 2)

    def test_a_candidate_that_is_not_this_job_s_process_is_refused(self):
        code, _ = self._preflight(["--url", "https://candidate.example.test",
                                   "--token", "t", "--rails-url", STAGING_URL,
                                   "--rails-token", "t"])
        self.assertEqual(code, 2)

    def test_the_preflight_sends_no_request(self):
        # it is offline: it reads the inputs and refuses on them
        with mock.patch.dict(os.environ, {"RAILS_BASE_URL": "", "RAILS_TOKEN": "",
                                          "RAILS_STAGING_HOST": "staging.example.test"}):
            code = self._preflight_ok(["--url", CANDIDATE_URL, "--token", "t",
                                       "--rails-url", STAGING_URL, "--rails-token", "t"])
        self.assertEqual(code, 0)

    def test_a_refusal_never_echoes_the_endpoint_or_the_credential(self):
        code, text = self._preflight(["--url", CANDIDATE_URL, "--token", "t",
                                      "--rails-url", "https://canvas.instructure.com",
                                      "--rails-token", "the-secret-credential"])
        self.assertEqual(code, 2)
        self.assertNotIn("the-secret-credential", text)
        self.assertNotIn("instructure.com", text)


class StrictReleaseLiveEvidence(unittest.TestCase):
    """The strict gate answers from live responses, on both backends."""

    def setUp(self):
        if not CORPUS_CASE.exists():  # the corpus is a repo artifact; skip cleanly
            self.skipTest("corpus not present")
        self.case = eq.load_case(CORPUS_CASE)
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.out = Path(self.tmp.name) / "verdict.json"

    def _run(self, request, extra=()):
        argv = ["--case", str(CORPUS_CASE), "--url", CANDIDATE_URL, "--token", "t",
                "--rails-url", STAGING_URL, "--rails-token", "the-secret-credential",
                "--strict-release", "--out", str(self.out)]
        argv.extend(extra)
        stdout = io.StringIO()
        stderr = io.StringIO()
        with mock.patch.dict(os.environ,
                             {"RAILS_STAGING_HOST": "staging.example.test"}):
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                code = eq.main(argv, request=request)
        return code, stdout.getvalue() + stderr.getvalue()

    def _live(self, case=None, headers=None, body=None):
        case = case or self.case
        headers = headers if headers is not None else case["response"]["headers"]
        body = body if body is not None else case["body"]
        return (200, list(headers.items()), json.dumps(body))

    def test_both_backends_are_requested_even_when_the_candidate_differs(self):
        calls = []

        def request(case, url, token, timeout=10.0):
            calls.append(url)
            if url == CANDIDATE_URL:
                return self._live(body=[{"id": 999}])
            return self._live()

        code, _ = self._run(request)
        self.assertEqual(code, 2)
        self.assertEqual(calls, [CANDIDATE_URL, STAGING_URL])
        report = json.loads(self.out.read_text())
        self.assertEqual([v["backend"] for v in report["verdicts"]], ["Rust", "Rails"])
        self.assertEqual(report["verdicts"][0]["result"], "mismatch")
        self.assertEqual(report["verdicts"][1]["result"], "equivalent")

    def test_an_unreachable_rails_never_falls_back_to_the_recording(self):
        def request(case, url, token, timeout=10.0):
            if url == CANDIDATE_URL:
                return self._live()
            raise OSError("connection refused")

        code, _ = self._run(request)
        self.assertEqual(code, 3)
        report = json.loads(self.out.read_text())
        rails = [v for v in report["verdicts"] if v["backend"] == "Rails"][0]
        self.assertEqual(rails["result"], "unavailable")
        self.assertIsNone(rails["status"])
        self.assertFalse(report["recorded_body_used_as_answer"])

    def test_an_unreachable_backend_is_not_echoed(self):
        def request(case, url, token, timeout=10.0):
            raise OSError("cannot reach %s with %s" % (url, token))

        code, text = self._run(request)
        self.assertEqual(code, 3)
        self.assertNotIn("the-secret-credential", text)
        self.assertNotIn(STAGING_URL, text)

    def test_the_actor_id_is_not_emitted(self):
        # the pinned actor is enforced inside the comparison, never printed
        code, text = self._run(lambda case, url, token, timeout=10.0: self._live())
        self.assertEqual(code, 0)
        self.assertNotIn("10000000000001", text)
        self.assertNotIn("10000000000001", self.out.read_text())

    def test_a_different_actor_is_not_equivalent(self):
        headers = dict(self.case["response"]["headers"])
        headers["x-canvas-user-id"] = "999"
        code, _ = self._run(lambda case, url, token, timeout=10.0: self._live(headers=headers))
        self.assertEqual(code, 2)
        report = json.loads(self.out.read_text())
        self.assertTrue(any(v["result"] == "mismatch" for v in report["verdicts"]))

    def test_the_verdict_records_live_evidence_only(self):
        code, _ = self._run(lambda case, url, token, timeout=10.0: self._live())
        self.assertEqual(code, 0)
        report = json.loads(self.out.read_text())
        self.assertEqual(report["evidence"], "live_responses_only")
        self.assertFalse(report["recorded_body_used_as_answer"])
        for verdict in report["verdicts"]:
            self.assertEqual(set(verdict), {"backend", "case", "status",
                                            "mismatches", "result"})

    def test_the_verdict_file_holds_no_endpoint_or_credential(self):
        code, _ = self._run(lambda case, url, token, timeout=10.0: self._live())
        self.assertEqual(code, 0)
        text = self.out.read_text()
        self.assertNotIn("the-secret-credential", text)
        self.assertNotIn(STAGING_URL, text)

    def test_a_mismatch_body_is_not_in_the_artifact(self):
        # the difference is counted, never quoted
        def request(case, url, token, timeout=10.0):
            return self._live(body=[{"id": 1, "name": "Secret Course Name"}])

        code, text = self._run(request)
        self.assertEqual(code, 2)
        self.assertNotIn("Secret Course Name", text)
        self.assertNotIn("Secret Course Name", self.out.read_text())

    def test_only_publishable_fields_are_emitted(self):
        code, text = self._run(lambda case, url, token, timeout=10.0: self._live())
        self.assertEqual(code, 0)
        report = json.loads(self.out.read_text())
        self.assertEqual(set(report), {"mode", "evidence",
                                       "recorded_body_used_as_answer", "verdicts"})
        for line in text.strip().splitlines():
            self.assertRegex(line, r"^\S+ \S+ status=\S+ mismatches=\S+ result=\S+$")

    def test_a_redirect_is_refused_and_not_followed(self):
        opened = []

        class FakeOpener:
            def open(self, request, timeout=None):
                opened.append(request.full_url)
                raise urllib.error.HTTPError(request.full_url, 302, "Found",
                                             {}, io.BytesIO(b"redirect body"))

        with mock.patch.object(eq, "strict_opener", FakeOpener):
            code, text = self._run(
                lambda case, url, token, timeout=10.0: eq.strict_request_case(
                    case, url, token, timeout))
        self.assertEqual(code, 3)
        # answered, not followed: one request per backend, no second hop
        self.assertEqual(len(opened), 2)
        report = json.loads(self.out.read_text())
        rails = [v for v in report["verdicts"] if v["backend"] == "Rails"][0]
        self.assertEqual(rails["result"], "redirect_refused")
        self.assertNotIn("redirect body", text)

    def test_the_strict_opener_carries_no_default_redirect_handler(self):
        opener = eq.strict_opener()
        self.assertFalse(any(type(handler) is urllib.request.HTTPRedirectHandler
                             for handler in opener.handlers))
        self.assertTrue(any(isinstance(handler, eq.RefuseRedirect)
                            for handler in opener.handlers))


class DiagnosticOutputIsUnchanged(unittest.TestCase):
    """The synthetic diagnostic lane still reports its differences."""

    def test_the_diagnostic_path_still_reports_the_difference(self):
        if not CORPUS_CASE.exists():  # the corpus is a repo artifact; skip cleanly
            self.skipTest("corpus not present")
        case = eq.load_case(CORPUS_CASE)

        def request(case_, url, token, timeout=10.0):
            return (200, list(case_["response"]["headers"].items()),
                    json.dumps([{"id": 1, "name": "Parity Course"}]))

        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            code = eq.main(["--case", str(CORPUS_CASE), "--url", CANDIDATE_URL,
                            "--token", "t"], request=request)
        self.assertEqual(code, 2)
        self.assertIn("DIFFERS", stdout.getvalue())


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
