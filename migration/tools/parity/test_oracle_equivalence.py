#!/usr/bin/env python3
"""Regression tests for oracle_equivalence.py.

The lane's own negative controls: every check it makes must be provable to
fail when the difference it polices is injected. A lane that cannot turn
red is not a lane.

These tests need no network, no binary and no database. The answers come
from a fake request function, and the expectation comes from the committed
recording, so the tests read the same corpus the lane compares against.

Run from migration/tools/parity:
    python3 -m unittest -v test_oracle_equivalence
"""

from __future__ import annotations

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import equivalence_check as eq  # noqa: E402
import oracle_equivalence as oe  # noqa: E402

CORPUS_CASE = (
    Path(__file__).resolve().parent.parent.parent
    / "rust/app-cases/http/courses-get-courses.toml"
)

CANDIDATE_URL = "http://127.0.0.1:8099"
ORACLE_URL = "http://canvas-oracle:80"

# Distinctive values: the lane must never print them.
CANDIDATE_TOKEN = "candidate-token-must-not-leak"
ORACLE_TOKEN = "oracle-token-must-not-leak"


class FakeBackends:
    """A stand-in for the two live backends.

    `answers` maps a base URL to the `(status, headers, body)` the backend
    answers, or to the exception it raises. A URL that is not in the map is a
    backend that cannot be reached.
    """

    def __init__(self, answers):
        self.answers = answers
        self.calls = []

    def __call__(self, case, url, token, timeout=10.0):
        self.calls.append((url, token))
        answer = self.answers.get(url)
        if answer is None:
            raise OSError("connection refused")
        if isinstance(answer, Exception):
            raise answer
        return answer


def recorded_answer():
    """The recorded case's own answer, as a live answer would look."""
    case = eq.load_case(CORPUS_CASE)
    # The headers are the pairs the HTTP response carried, the way
    # equivalence_check's own request function returns them.
    headers = list(case["response"].get("headers", {}).items())
    body = json.dumps(case["body"])
    return case["response"]["status"], headers, body


def matching_answers():
    status, headers, body = recorded_answer()
    return {
        CANDIDATE_URL: (status, headers, body),
        ORACLE_URL: (status, headers, body),
    }


def run_lane(answers, argv=None, out=None):
    """Run the lane against the fake backends; return (code, stdout, stderr)."""
    backend = FakeBackends(answers)
    arguments = [
        "--case", str(CORPUS_CASE),
        "--url", CANDIDATE_URL,
        "--token", CANDIDATE_TOKEN,
        "--oracle-url", ORACLE_URL,
        "--oracle-token", ORACLE_TOKEN,
    ]
    if out is not None:
        arguments += ["--out", str(out)]
    if argv:
        arguments = argv
    stdout = io.StringIO()
    stderr = io.StringIO()
    with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
        code = oe.main(arguments, request=backend)
    return code, stdout.getvalue(), stderr.getvalue(), backend


class MatchingPairTests(unittest.TestCase):
    def test_matching_pair_passes(self):
        code, _stdout, _stderr, backend = run_lane(matching_answers())
        self.assertEqual(code, 0)
        self.assertEqual(len(backend.calls), 2)

    def test_matching_pair_is_reported_equivalent(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / "oracle-equivalence.json"
            code, _stdout, _stderr, _backend = run_lane(matching_answers(), out=out)
            report = json.loads(out.read_text())
        self.assertEqual(code, 0)
        self.assertEqual(report["result"], "equivalent")
        self.assertEqual(report["mode"], "oracle_equivalence")
        self.assertFalse(report["recorded_body_used_as_answer"])
        for verdict in report["verdicts"]:
            self.assertEqual(verdict["result"], "equivalent", verdict)

    def test_the_two_live_answers_are_compared_with_each_other(self):
        # Both live answers differ from the recording in the same way, so the
        # pair agrees while neither matches the recording. The lane must
        # still fail: the recording is the contract.
        case = eq.load_case(CORPUS_CASE)
        status, headers, body = recorded_answer()
        changed = json.loads(body)
        changed[0]["name"] = "Parity Course "
        drifted = json.dumps(changed)
        code, stdout, _stderr, _backend = run_lane({
            CANDIDATE_URL: (status, headers, drifted),
            ORACLE_URL: (status, headers, drifted),
        })
        self.assertEqual(code, 2)
        self.assertIn("Rust-vs-Rails", stdout)
        self.assertIn("result=equivalent", stdout)


class AbsoluteUrlTests(unittest.TestCase):
    """A server reports its own address; that address is not a behaviour."""

    def test_the_same_path_on_a_different_host_matches(self):
        left = (
            json.dumps([{"calendar": {"ics":
                "http://127.0.0.1:8099/feeds/calendars/course_X.ics"}}])
        )
        right = (
            json.dumps([{"calendar": {"ics":
                "http://172.19.0.4:8080/feeds/calendars/course_X.ics"}}])
        )
        self.assertEqual(oe.compare_answers((200, [], left), (200, [], right)), [])

    def test_a_different_path_is_still_a_difference(self):
        left = (
            json.dumps([{"calendar": {"ics":
                "http://127.0.0.1:8099/feeds/calendars/course_X.ics"}}])
        )
        right = (
            json.dumps([{"calendar": {"ics":
                "http://172.19.0.4:8080/feeds/calendars/course_Y.ics"}}])
        )
        self.assertNotEqual(oe.compare_answers((200, [], left), (200, [], right)), [])

    def test_the_normalisation_keeps_the_path_and_the_query(self):
        self.assertEqual(
            oe.normalise_absolute_urls("http://host:8080/a/b?c=d"),
            "/a/b?c=d",
        )

    def test_a_plain_value_is_untouched(self):
        self.assertEqual(oe.normalise_absolute_urls("Parity Course"), "Parity Course")


class DifferenceTests(unittest.TestCase):
    def test_differing_body_fails(self):
        case = eq.load_case(CORPUS_CASE)
        status, headers, body = recorded_answer()
        changed = json.loads(body)
        changed[0]["name"] = "Other Course"
        answers = matching_answers()
        answers[ORACLE_URL] = (status, headers, json.dumps(changed))
        code, stdout, _stderr, _backend = run_lane(answers)
        self.assertEqual(code, 2)
        self.assertIn("$[0].name", stdout)

    def test_differing_status_fails(self):
        status, headers, body = recorded_answer()
        answers = matching_answers()
        answers[ORACLE_URL] = (500, headers, body)
        code, stdout, _stderr, _backend = run_lane(answers)
        self.assertEqual(code, 2)
        self.assertIn("result=mismatch", stdout)

    def test_differing_header_fails(self):
        status, headers, body = recorded_answer()
        changed = [(key, value) for key, value in headers
                   if key.lower() != "x-canvas-user-id"]
        changed.append(("x-canvas-user-id", "20000000000002"))
        answers = matching_answers()
        answers[ORACLE_URL] = (status, changed, body)
        code, stdout, _stderr, _backend = run_lane(answers)
        self.assertEqual(code, 2)
        self.assertIn("header x-canvas-user-id", stdout)

    def test_a_missing_backend_never_passes(self):
        answers = matching_answers()
        del answers[ORACLE_URL]
        code, stdout, _stderr, _backend = run_lane(answers)
        self.assertEqual(code, 3)
        self.assertIn("result=unavailable", stdout)

    def test_a_failing_backend_never_passes(self):
        answers = matching_answers()
        answers[ORACLE_URL] = OSError("connection refused")
        code, stdout, _stderr, _backend = run_lane(answers)
        self.assertEqual(code, 3)
        self.assertIn("result=unavailable", stdout)


class RedactionTests(unittest.TestCase):
    def test_no_token_or_endpoint_reaches_the_output(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / "oracle-equivalence.json"
            code, stdout, stderr, _backend = run_lane(matching_answers(), out=out)
            written = out.read_text()
        self.assertEqual(code, 0)
        for text in (stdout, stderr, written):
            self.assertNotIn(CANDIDATE_TOKEN, text)
            self.assertNotIn(ORACLE_TOKEN, text)
            self.assertNotIn(ORACLE_URL, text)
            self.assertNotIn(CANDIDATE_URL, text)

    def test_a_difference_reports_a_path_and_not_a_value(self):
        status, headers, body = recorded_answer()
        changed = json.loads(body)
        changed[0]["name"] = "Secret Course Name"
        answers = matching_answers()
        answers[ORACLE_URL] = (status, headers, json.dumps(changed))
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / "oracle-equivalence.json"
            code, stdout, stderr, _backend = run_lane(answers, out=out)
            written = out.read_text()
        self.assertEqual(code, 2)
        for text in (stdout, stderr, written):
            self.assertNotIn("Secret Course Name", text)
        # The path is what a reader gets; the value stays inside.
        self.assertIn("$[0].name", stdout)
        self.assertIn("$[0].name", written)

    def test_the_oracle_credential_can_come_from_a_file(self):
        # The CI reads the oracle's token out of the container into a file
        # with mode 0600, so the credential never reaches a command line the
        # runner echoes into its log.
        with tempfile.TemporaryDirectory() as directory:
            token_file = Path(directory) / "oracle.token"
            token_file.write_text(ORACLE_TOKEN + "\n")
            out = Path(directory) / "oracle-equivalence.json"
            backend = FakeBackends(matching_answers())
            stdout = io.StringIO()
            stderr = io.StringIO()
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                code = oe.main([
                    "--case", str(CORPUS_CASE),
                    "--url", CANDIDATE_URL,
                    "--token", CANDIDATE_TOKEN,
                    "--oracle-url", ORACLE_URL,
                    "--oracle-token-file", str(token_file),
                    "--out", str(out),
                ], request=backend)
            written = out.read_text()
        self.assertEqual(code, 0)
        for text in (stdout.getvalue(), stderr.getvalue(), written):
            self.assertNotIn(ORACLE_TOKEN, text)


class PreflightTests(unittest.TestCase):
    """The offline checks, before anything is asked of anybody."""

    def _preflight(self, oracle_url, oracle_token=ORACLE_TOKEN):
        backend = FakeBackends({})
        stdout = io.StringIO()
        stderr = io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            code = oe.main([
                "--preflight",
                "--url", CANDIDATE_URL,
                "--token", CANDIDATE_TOKEN,
                "--oracle-url", oracle_url,
                "--oracle-token", oracle_token,
            ], request=backend)
        return code, stdout.getvalue(), stderr.getvalue(), backend

    def test_a_docker_local_oracle_is_accepted(self):
        for url in ("http://canvas-oracle:80", "http://127.0.0.1:8099",
                    "http://172.17.0.2"):
            code, _stdout, _stderr, backend = self._preflight(url)
            self.assertEqual(code, 0, url)
            self.assertEqual(backend.calls, [])

    def test_a_public_oracle_is_refused(self):
        code, _stdout, stderr, backend = self._preflight("http://canvas.example.com")
        self.assertEqual(code, 3)
        self.assertIn("loopback or docker-local", stderr)
        self.assertEqual(backend.calls, [])

    def test_a_production_host_is_refused(self):
        code, _stdout, stderr, backend = self._preflight("https://instructure.com")
        self.assertEqual(code, 3)
        self.assertIn("production", stderr)
        self.assertEqual(backend.calls, [])

    def test_a_missing_credential_is_refused(self):
        code, _stdout, stderr, backend = self._preflight(ORACLE_URL, oracle_token="")
        self.assertEqual(code, 3)
        self.assertIn("credential", stderr)
        self.assertEqual(backend.calls, [])

    def test_a_non_loopback_candidate_is_refused(self):
        backend = FakeBackends({})
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            code = oe.main([
                "--preflight",
                "--url", "http://candidate.example.com",
                "--token", CANDIDATE_TOKEN,
                "--oracle-url", ORACLE_URL,
                "--oracle-token", ORACLE_TOKEN,
            ], request=backend)
        self.assertEqual(code, 3)
        self.assertEqual(backend.calls, [])


if __name__ == "__main__":
    unittest.main()
