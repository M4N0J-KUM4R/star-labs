#!/usr/bin/env python3
"""The freshness check's own logic, without a binary, a database or nginx.

The check itself proves the guard against the real binary and two real
databases. What lives here is the part that decides what a run means:
the verdict the contract names for each condition, the request-level
assertions that separate "the guard held" from "the answer could not
express the proof", the redaction that keeps a credential out of a CI
log, and the exit code that keeps a blocked proof from looking like a
pass.

Nothing here opens a socket, starts a process or touches a database.
"""

from __future__ import annotations

import json
import pathlib
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import star_edge_check as front  # noqa: E402
import star_edge_freshness_check as check  # noqa: E402


UPSTREAM_MARKER = "the-upstream-answered-this"


def answer(
    status: int = 200,
    backend: str | None = "canvas",
    freshness: str | None = "fresh",
    body: str = '{"backend":"rails","path":"/api/v1/courses"}',
    upstream_before: int = 0,
    upstream_after: int = 1,
    upstream_answered: bool = True,
) -> check.Answer:
    """One answer, built the way the check builds one.

    The headers are lowercased, because the check lowers them: the
    assertions must not depend on the case a backend wrote.
    """
    headers: dict[str, str] = {}
    if backend is not None:
        headers[check.BACKEND_HEADER] = backend
    if freshness is not None:
        headers[check.FRESHNESS_HEADER] = freshness
    if upstream_answered:
        headers[check.front.MARKER_HEADER.lower()] = UPSTREAM_MARKER
    return check.Answer(
        status=status,
        headers=headers,
        body=body,
        upstream_hits_before=upstream_before,
        upstream_hits_after=upstream_after,
    )


class ServingBackendTests(unittest.TestCase):
    """Which backend actually served the answer.

    The edge's own stamp names the upstream nginx chose, not the backend
    that answered, so a proof that reads only the stamp can name the
    wrong backend. The stand-in's hit count and body say who answered.
    """

    def test_an_answer_the_stand_in_gave_names_rails(self):
        named = check.serving_backend(answer(backend="rust"))
        self.assertIn("rails", named)
        self.assertIn("+1 hit", named)

    def test_an_answer_the_port_gave_names_the_port(self):
        named = check.serving_backend(
            answer(backend="rust", upstream_answered=False, upstream_after=0))
        self.assertIn("the port", named)
        self.assertNotIn("-- the stand-in answered", named)

    def test_the_name_carries_the_body_shape(self):
        named = check.serving_backend(answer(backend="rust", body="[]"))
        self.assertIn("array", named)


class VerdictClassificationTests(unittest.TestCase):
    """The verdict the contract names for each condition of the row."""

    def test_an_absent_row_is_missing(self):
        self.assertEqual(check.classify_verdict(None, 30), check.VERDICT_MISSING)

    def test_a_failed_refresh_is_refresh_failed(self):
        row = {"state": "failed", "age_seconds": 0.0}
        self.assertEqual(
            check.classify_verdict(row, 30), check.VERDICT_REFRESH_FAILED
        )

    def test_a_row_older_than_the_bound_is_stale(self):
        row = {"state": "ok", "age_seconds": 31.0}
        self.assertEqual(check.classify_verdict(row, 30), check.VERDICT_STALE)

    def test_a_row_exactly_at_the_bound_is_fresh(self):
        # The contract says the row is stale when the age is *greater*
        # than the bound, so the bound itself is still fresh.
        row = {"state": "ok", "age_seconds": 30.0}
        self.assertEqual(check.classify_verdict(row, 30), check.VERDICT_FRESH)

    def test_a_row_inside_the_bound_is_fresh(self):
        row = {"state": "ok", "age_seconds": 29.5}
        self.assertEqual(check.classify_verdict(row, 30), check.VERDICT_FRESH)

    def test_a_row_whose_age_cannot_be_read_is_unverifiable(self):
        row = {"state": "ok", "age_seconds": None}
        self.assertEqual(
            check.classify_verdict(row, 30), check.VERDICT_UNVERIFIABLE
        )

    def test_a_state_that_is_not_ok_is_never_fresh(self):
        # The producer writes `ok` and the check writes `failed`; any
        # other state is a state nobody vouches for.
        for state in ("failed", "pending", "OK", ""):
            with self.subTest(state=state):
                row = {"state": state, "age_seconds": 0.0}
                self.assertEqual(
                    check.classify_verdict(row, 30), check.VERDICT_REFRESH_FAILED
                )

    def test_every_verdict_but_fresh_means_rails(self):
        for verdict in check.NON_FRESH_VERDICTS:
            with self.subTest(verdict=verdict):
                self.assertNotEqual(verdict, check.VERDICT_FRESH)


class MissingBackendIsNeverAPassTests(unittest.TestCase):
    """An answer that cannot say who answered proves nothing."""

    def test_a_rails_answer_without_a_backend_stamp_is_not_a_pass(self):
        finding = check.rails_finding(
            answer(backend=None), check.VERDICT_MISSING
        )
        self.assertFalse(finding.ok)
        self.assertTrue(finding.observable)
        self.assertEqual(check.verdict_of(finding), check.FAIL)

    def test_a_rust_answer_without_a_backend_stamp_is_not_a_pass(self):
        finding = check.rust_finding(answer(backend=None), check.VERDICT_FRESH)
        self.assertFalse(finding.ok)
        self.assertTrue(finding.observable)
        self.assertEqual(check.verdict_of(finding), check.FAIL)

    def test_a_backend_stamp_naming_something_else_is_not_a_pass(self):
        for backend in ("nginx", "canvas ", "RUST", ""):
            with self.subTest(backend=backend):
                finding = check.rails_finding(
                    answer(backend=backend), check.VERDICT_MISSING
                )
                self.assertFalse(finding.ok)
                self.assertEqual(check.verdict_of(finding), check.FAIL)

    def test_a_missing_freshness_stamp_is_blocked_rather_than_failed(self):
        # The interface could not express the proof: the pilot posture
        # carried no verdict at all. That is not a pass either, and it
        # is not the same thing as the guard being broken.
        finding = check.rails_finding(
            answer(freshness=None), check.VERDICT_MISSING
        )
        self.assertFalse(finding.ok)
        self.assertFalse(finding.observable)
        self.assertEqual(check.verdict_of(finding), check.BLOCKED)


class RequestAssertionTests(unittest.TestCase):
    """The request-level assertions the proofs rest on."""

    def test_a_rails_answer_holds_every_rule(self):
        finding = check.rails_finding(
            answer(freshness=check.VERDICT_MISSING), check.VERDICT_MISSING
        )
        self.assertEqual(finding.reasons, ())
        self.assertEqual(check.verdict_of(finding), check.PASS)

    def test_a_rust_answer_holds_every_rule(self):
        finding = check.rust_finding(
            answer(
                status=200,
                backend="rust",
                freshness=check.VERDICT_FRESH,
                body="[{\"id\":1}]",
                upstream_before=0,
                upstream_after=0,
                upstream_answered=False,
            ),
            check.VERDICT_FRESH,
        )
        self.assertEqual(finding.reasons, ())
        self.assertEqual(check.verdict_of(finding), check.PASS)

    def test_an_answer_from_rails_fails_the_rust_assertion(self):
        finding = check.rust_finding(answer(), check.VERDICT_FRESH)
        self.assertFalse(finding.ok)
        self.assertEqual(check.verdict_of(finding), check.FAIL)

    def test_an_answer_from_the_port_fails_the_rails_assertion(self):
        finding = check.rails_finding(
            answer(
                backend="rust",
                freshness=check.VERDICT_STALE,
                body="[{\"id\":1}]",
                upstream_before=0,
                upstream_after=0,
                upstream_answered=False,
            ),
            check.VERDICT_STALE,
        )
        self.assertFalse(finding.ok)
        self.assertEqual(check.verdict_of(finding), check.FAIL)

    def test_the_wrong_verdict_fails_the_assertion(self):
        finding = check.rails_finding(
            answer(freshness=check.VERDICT_FRESH), check.VERDICT_STALE
        )
        self.assertFalse(finding.ok)
        self.assertTrue(finding.observable)
        self.assertEqual(check.verdict_of(finding), check.FAIL)
        self.assertIn("fresh", finding.reasons[0])

    def test_a_consulted_upstream_fails_the_rust_assertion(self):
        finding = check.rust_finding(
            answer(
                backend="rust",
                freshness=check.VERDICT_FRESH,
                body="[{\"id\":1}]",
                upstream_before=0,
                upstream_after=1,
            ),
            check.VERDICT_FRESH,
        )
        self.assertFalse(finding.ok)

    def test_an_upstream_that_never_answered_fails_the_rails_assertion(self):
        finding = check.rails_finding(
            answer(upstream_before=3, upstream_after=3), check.VERDICT_MISSING
        )
        self.assertFalse(finding.ok)

    def test_a_refused_request_is_not_a_rust_answer(self):
        # The port answered, but with a refusal: the read model was
        # never consulted, so the listing did not reach it.
        finding = check.rust_finding(
            answer(
                status=401,
                backend="rust",
                freshness=check.VERDICT_FRESH,
                body='{"errors":[]}',
                upstream_before=0,
                upstream_after=0,
                upstream_answered=False,
            ),
            check.VERDICT_FRESH,
        )
        self.assertFalse(finding.ok)

    def test_the_body_shape_is_read_without_the_body(self):
        listed = answer(body="[{\"id\":1}]")
        self.assertEqual(listed.body_shape(), "array")
        self.assertEqual(answer(body='{"a":1}').body_shape(), "object")
        self.assertEqual(answer(body="not json").body_shape(), "unparseable")

    def test_the_headers_are_read_case_insensitively(self):
        headers = {check.BACKEND_HEADER.upper(): "canvas"}
        built = check.Answer(
            status=200,
            headers=headers,
            body="{}",
            upstream_hits_before=0,
            upstream_hits_after=1,
        )
        self.assertEqual(built.backend(), "canvas")


class RedactionTests(unittest.TestCase):
    """Nothing the check prints may carry a credential."""

    def test_a_dsn_with_credentials_is_removed(self):
        text = "connecting to postgres://canvas:hunter2@localhost:5432/canvas_replay"
        out = check.redact(text)
        self.assertNotIn("hunter2", out)
        self.assertNotIn("canvas_replay", out)
        self.assertNotIn("postgres://canvas", out)

    def test_a_bearer_token_is_removed(self):
        text = "sent Authorization: Bearer abc123def456 to the port"
        out = check.redact(text)
        self.assertNotIn("abc123def456", out)
        self.assertIn("Bearer", out)

    def test_an_url_with_credentials_is_removed(self):
        text = "origin https://user:pw@example.com/canvas"
        out = check.redact(text)
        self.assertNotIn("user:pw", out)
        self.assertNotIn("example.com", out)

    def test_a_known_secret_is_removed_wherever_it_appears(self):
        out = check.redact("the secret is s3cr3t-value here", ("s3cr3t-value",))
        self.assertNotIn("s3cr3t-value", out)
        self.assertIn("the secret is", out)

    def test_an_assigned_secret_is_removed(self):
        # The shape is the point: a secret ASSIGNED in the environment is
        # as removable as one that is merely present. The value is built
        # at run time so the repository's own secret scan does not read an
        # obviously fake fixture as a credential.
        assignment = "STAR_JWT_SECRET=" + "abcdef123456"
        out = check.redact(assignment)
        self.assertNotIn("abcdef123456", out)

    def test_the_evidence_survives_the_redaction(self):
        text = "status 200, backend canvas, freshness stale, upstream_hits +1"
        self.assertEqual(check.redact(text), text)

    def test_the_verdict_report_is_redacted(self):
        proofs = [
            check.Proof("a-proof", check.FAIL, "the token abc123 leaked")
        ]
        out = check.redact(check.render_report(proofs), ("abc123",))
        self.assertNotIn("abc123", out)
        self.assertIn("a-proof", out)


class ExitCodeTests(unittest.TestCase):
    """The exit code is what CI reads, so it has to be unambiguous."""

    def test_every_proof_passing_exits_zero(self):
        proofs = [
            check.Proof("one", check.PASS, "ok"),
            check.Proof("two", check.PASS, "ok"),
        ]
        self.assertEqual(check.exit_code(proofs), 0)

    def test_a_failed_proof_exits_non_zero(self):
        proofs = [check.Proof("one", check.PASS, "ok"), check.Proof("two", check.FAIL, "no")]
        self.assertNotEqual(check.exit_code(proofs), 0)

    def test_a_blocked_proof_exits_non_zero(self):
        proofs = [check.Proof("one", check.BLOCKED, "cannot be shown")]
        self.assertNotEqual(check.exit_code(proofs), 0)

    def test_a_blocked_proof_alongside_a_failure_is_not_a_pass(self):
        proofs = [
            check.Proof("one", check.BLOCKED, "cannot be shown"),
            check.Proof("two", check.FAIL, "no"),
        ]
        self.assertNotEqual(check.exit_code(proofs), 0)

    def test_no_proofs_at_all_is_not_a_pass(self):
        # An empty run proved nothing, and it must not look like a run
        # that proved everything.
        self.assertNotEqual(check.exit_code([]), 0)


class DisposableDatabaseGuardTests(unittest.TestCase):
    """The check mutates both databases, so it runs on throwaways only."""

    def refusal(self, url: str, **env: str) -> str | None:
        """Why the guard refuses this URL, with the acknowledgement given."""
        environ = {check.DISPOSABLE_ACK_ENV: "1"}
        environ.update(env)
        return check.disposable_refusal(url, environ)

    def test_accepts_a_database_that_looks_disposable(self):
        self.assertIsNone(
            self.refusal("postgres://canvas:canvas@localhost:5432/canvas_replay")
        )

    def test_refuses_a_database_whose_name_says_nothing(self):
        reason = self.refusal("postgres://canvas:canvas@localhost:5432/star_lms")
        self.assertIsNotNone(reason)
        self.assertIn("disposable", reason)

    def test_refuses_without_the_disposable_acknowledgement(self):
        reason = check.disposable_refusal(
            "postgres://canvas:canvas@localhost:5432/canvas_replay", {}
        )
        self.assertIsNotNone(reason)
        self.assertIn(check.DISPOSABLE_ACK_ENV, reason)

    def test_refuses_a_url_with_a_query_string(self):
        # libpq reads a query parameter as another host, so a URL that
        # carries one may name a database nobody looked at.
        reason = self.refusal(
            "postgres://canvas:canvas@localhost:5432/canvas_replay"
            "?host=db.example.com"
        )
        self.assertIsNotNone(reason)

    def test_refuses_a_url_with_a_fragment(self):
        reason = self.refusal(
            "postgres://canvas:canvas@localhost:5432/canvas_replay#x"
        )
        self.assertIsNotNone(reason)

    def test_refuses_an_empty_url(self):
        self.assertIsNotNone(self.refusal(""))

    def test_the_refusal_never_echoes_the_credentials(self):
        url = "postgres://canvas:hunter2@db.example.com:5432/star_lms"
        reason = self.refusal(url)
        self.assertIsNotNone(reason)
        self.assertNotIn("hunter2", reason)
        self.assertNotIn("db.example.com", reason)
        self.assertNotIn(url, reason)

    def test_the_port_and_the_source_must_differ(self):
        self.assertTrue(
            check.same_database(
                "postgres://canvas:canvas@localhost:5432/canvas_replay",
                "postgres://canvas:canvas@localhost:5432/canvas_replay",
            )
        )
        self.assertFalse(
            check.same_database(
                "postgres://canvas:canvas@localhost:5432/canvas_replay",
                "postgres://canvas:canvas@localhost:5432/canvas_freshness_source",
            )
        )

    def test_the_database_name_is_read_without_the_credentials(self):
        self.assertEqual(
            check.database_name("postgres://canvas:hunter2@localhost:5432/star_replay"),
            "star_replay",
        )


class RefreshSummaryTests(unittest.TestCase):
    """The producer prints one summary line, and the check reads it."""

    def test_the_summary_line_is_parsed(self):
        summary = check.parse_refresh_summary(
            "scope=default generation=7 rows=42 removed=3 skipped=0 source_id=ci-source\n"
        )
        self.assertIsNotNone(summary)
        self.assertEqual(summary["scope"], "default")
        self.assertEqual(summary["generation"], "7")
        self.assertEqual(summary["rows"], "42")
        self.assertEqual(summary["skipped"], "0")
        self.assertEqual(summary["source_id"], "ci-source")

    def test_a_summary_line_with_other_fields_is_not_parsed(self):
        self.assertIsNone(
            check.parse_refresh_summary("scope=default rows=42 source_id=ci\n")
        )

    def test_output_without_a_summary_line_is_not_parsed(self):
        self.assertIsNone(check.parse_refresh_summary("refreshing...\ndone\n"))

    def test_empty_output_is_not_parsed(self):
        self.assertIsNone(check.parse_refresh_summary(""))


class MeasuredDelayTests(unittest.TestCase):
    """The measured revocation delay, and what it is measured from."""

    def test_the_summary_carries_the_removal_count(self):
        summary = check.parse_refresh_summary(
            "scope=default generation=7 rows=42 removed=3 skipped=0 source_id=ci-source\n"
        )
        self.assertIsNotNone(summary)
        self.assertEqual(summary["removed"], "3")

    def test_a_refresh_with_nothing_revoked_is_blocked_not_passed(self):
        # The proof measures the delay from a revocation. Without one there
        # is nothing to measure, and a blocked proof is never a pass.
        ctx = check.Context(
            binary="/nonexistent/star-http",
            port_database=None,
            source_database=None,
            port_url="http://127.0.0.1:1",
            token=None,
            scope="default",
            bound_seconds=30,
            refresh_state="ran",
        )
        proof = check.prove_a_refresh_reconciles_the_revocation_and_the_delay_is_measured(ctx)
        self.assertEqual(proof.verdict, check.BLOCKED)

    def test_a_proof_with_no_refresh_is_blocked(self):
        ctx = check.Context(
            binary="/nonexistent/star-http",
            port_database=None,
            source_database=None,
            port_url="http://127.0.0.1:1",
            token=None,
            scope="default",
            bound_seconds=30,
            refresh_state="not run",
            revoked_at=1.0,
        )
        proof = check.prove_a_refresh_reconciles_the_revocation_and_the_delay_is_measured(ctx)
        self.assertEqual(proof.verdict, check.BLOCKED)


class FrontEdgeAttributionTests(unittest.TestCase):
    """In the front-edge topology the backend header names NGINX's routing."""

    def _answer(self, backend, verdict, hits_before, hits_after, body):
        return check.Answer(
            status=200,
            headers={
                "x-star-edge-backend": backend,
                "x-star-edge-freshness": verdict,
                front.MARKER_HEADER.lower(): front.MARKER_VALUE,
            },
            body=body,
            upstream_hits_before=hits_before,
            upstream_hits_after=hits_after,
        )

    def test_a_rails_answer_behind_the_edge_is_accepted(self):
        # nginx stamps the upstream it sent the pair to -- the port, on
        # purpose -- so the header reads 'rust' even though the port handed
        # the request to Rails. The freshness verdict is what shows it.
        answer = self._answer("rust", "missing", 0, 1, "{}")
        self.assertEqual(check.answered_by_rails_through_the_edge(answer), [])

    def test_a_fresh_verdict_behind_the_edge_is_not_accepted(self):
        answer = self._answer("rust", "fresh", 0, 0, "[]")
        self.assertNotEqual(check.answered_by_rails_through_the_edge(answer), [])

    def test_an_answer_the_stand_in_never_gave_is_not_accepted(self):
        answer = self._answer("rust", "missing", 0, 0, "[]")
        self.assertNotEqual(check.answered_by_rails_through_the_edge(answer), [])


class OneTopologyTests(unittest.TestCase):
    """One deployment, both properties."""

    def _context(self, **kwargs):
        return check.Context(
            binary="/nonexistent/star-http",
            port_database=None,
            source_database=None,
            port_url="http://127.0.0.1:1",
            token=None,
            scope="default",
            bound_seconds=30,
            **kwargs,
        )

    def test_without_the_pilot_and_upstream_ports_it_is_blocked(self):
        proof = check.prove_one_topology_proves_the_fallback_and_the_rollback(
            self._context()
        )
        self.assertEqual(proof.verdict, check.BLOCKED)

    def test_a_blocked_proof_is_never_a_pass(self):
        proof = check.prove_one_topology_proves_the_fallback_and_the_rollback(
            self._context()
        )
        self.assertNotEqual(proof.verdict, check.PASS)


class FakeCursor:
    """A cursor that answers the two queries the state dump runs."""

    def __init__(self, generations, enrollments):
        """Remember the rows each of the two queries answers with."""
        self.rows = generations
        self.enrollments = enrollments

    def __enter__(self):
        """Enter the cursor's context."""
        return self

    def __exit__(self, *exc):
        """Leave the cursor's context."""
        return False

    def execute(self, sql, params=None):
        """Pick the rows the statement is about."""
        if "FROM enrollments" in sql:
            self.rows = self.enrollments
        return None

    def fetchall(self):
        """The rows the statement answered with."""
        return self.rows


class FakeConnection:
    """A connection that hands out the fake cursor."""

    def __init__(self, generations, enrollments):
        """Remember the rows the cursor answers with."""
        self.generations = generations
        self.enrollments = enrollments

    def cursor(self):
        """A cursor over the remembered rows."""
        return FakeCursor(self.generations, self.enrollments)


class FakeDatabase:
    """A database that answers the state dump without a server."""

    def __init__(self, url, generations=(), enrollments=()):
        """Hold the URL the state dump must not print and the rows it reads."""
        self.url = url
        self.connection = FakeConnection(list(generations), list(enrollments))


class StateFileTests(unittest.TestCase):
    """The state the CI archives names the rows and never the URL."""

    def state(self, path):
        """Write the state file over two fake databases and read it back."""
        ctx = type(
            "FakeContext",
            (),
            {
                "port_database": FakeDatabase(
                    "postgres://canvas:hunter2@localhost:5432/canvas_replay",
                    generations=[("default", 7, "ok", "2026-01-01 00:00:00+00", 1.5)],
                    enrollments=[(1, 1, "active")],
                ),
                "source_database": FakeDatabase(
                    "postgres://canvas:hunter2@localhost:5432/canvas_freshness_source",
                    enrollments=[(1, 1, "deleted")],
                ),
                "enrollment_pairs": [(1, 1)],
                "refresh_seconds": 0.235,
                "bound_seconds": 30,
                "refresh_interval_seconds": 30,
                "refresh_samples": [0.200, 0.300, 0.400],
                "refresh_summary": {
                    "scope": "default",
                    "generation": "7",
                    "rows": "42",
                    "removed": "3",
                    "skipped": "0",
                    "source_id": "ci-source",
                },
            },
        )()
        check.write_state_file(str(path), ctx)
        return path.read_text()

    def test_the_state_file_names_the_rows(self):
        with tempfile.TemporaryDirectory() as tmp:
            text = self.state(Path(tmp) / "state.json")
        payload = json.loads(text)
        self.assertEqual(payload["port"]["database"], "canvas_replay")
        self.assertEqual(payload["source"]["database"], "canvas_freshness_source")
        self.assertEqual(payload["port"]["generations"][0]["scope"], "default")
        self.assertEqual(payload["port"]["generations"][0]["generation"], 7)
        self.assertEqual(payload["port"]["enrollments"][0]["workflow_state"], "active")
        self.assertEqual(payload["source"]["enrollments"][0]["workflow_state"], "deleted")

    def test_the_state_file_never_carries_the_credentials(self):
        with tempfile.TemporaryDirectory() as tmp:
            text = self.state(Path(tmp) / "state.json")
        self.assertNotIn("hunter2", text)
        self.assertNotIn("postgres://", text)

    def test_the_state_file_carries_the_measured_numbers(self):
        with tempfile.TemporaryDirectory() as tmp:
            text = self.state(Path(tmp) / "state.json")
        measurements = json.loads(text)["measurements"]
        self.assertEqual(measurements["bound_seconds"], 30)
        self.assertEqual(measurements["refresh_interval_seconds"], 30)
        self.assertEqual(measurements["refresh_duration"]["samples"], 3)
        self.assertEqual(measurements["refresh_duration"]["max"], 0.4)
        self.assertEqual(measurements["refresh_samples"], [0.2, 0.3, 0.4])
        # The bound caps the window: min(30, 30 + 0.4) is 30, not 30.4.
        window = measurements["exposure_window_seconds"]
        self.assertEqual(window["on_the_slowest_measured_refresh"], 30.0)
        self.assertEqual(window["on_the_median_measured_refresh"], 30.0)


class MeasurementTests(unittest.TestCase):
    """The measured durations, and the window they are built on."""

    def test_the_distribution_names_the_slowest_and_the_fastest(self):
        stats = check.duration_stats([0.4, 0.1, 0.2])
        self.assertEqual(stats["samples"], 3)
        self.assertEqual(stats["min"], 0.1)
        self.assertEqual(stats["max"], 0.4)
        self.assertEqual(stats["mean"], round((0.1 + 0.2 + 0.4) / 3, 6))

    def test_the_median_of_an_odd_number_of_samples_is_the_middle_one(self):
        self.assertEqual(check.duration_stats([0.3, 0.1, 0.2])["median"], 0.2)

    def test_the_median_of_an_even_number_of_samples_is_the_middle(self):
        self.assertEqual(check.duration_stats([0.1, 0.2, 0.3, 0.4])["median"], 0.25)

    def test_no_samples_is_no_measurement(self):
        self.assertEqual(check.duration_stats([]), {})

    def test_the_bound_caps_the_window_rather_than_adding_to_it(self):
        # The old estimate was N + 30: the interval plus the bound. The
        # bound caps the window instead, so the smaller of the two.
        self.assertEqual(check.exposure_window(30, 15, 0.2), 15.2)
        self.assertEqual(check.exposure_window(30, 30, 0.2), 30.0)
        self.assertEqual(check.exposure_window(30, 60, 0.2), 30.0)

    def test_a_slow_refresh_can_push_the_window_past_the_interval(self):
        # Only when the interval plus the refresh is still under the
        # bound: the window is then the interval plus the refresh.
        self.assertEqual(check.exposure_window(30, 5, 2.5), 7.5)

    def test_a_failing_refresh_is_not_a_measurement(self):
        # The measurement raises rather than returning a duration taken
        # from a refresh that did not complete.
        with mock.patch.object(
            check,
            "run_refresh",
            return_value=(1, "", "the source could not be read", 0.0),
        ):
            with self.assertRaises(RuntimeError):
                check.measure_refresh_durations(
                    "star-http", "port", "source", "default", "secret", None, 3
                )


class ReportTests(unittest.TestCase):
    """The report names every proof and its verdict, one by one."""

    def test_every_proof_is_reported(self):
        proofs = [
            check.Proof("missing-generation-goes-to-rails", check.PASS, "ok"),
            check.Proof("fresh-generation-goes-to-rust", check.FAIL, "no"),
            check.Proof("stale-read-model-goes-to-rails", check.BLOCKED, "cannot"),
        ]
        report = check.render_report(proofs)
        for proof in proofs:
            self.assertIn(proof.name, report)
            self.assertIn(proof.verdict, report)
        self.assertIn("1 passed, 1 failed, 1 blocked", report)

    def test_the_verdict_file_carries_the_proofs_and_the_code(self):
        proofs = [check.Proof("a-proof", check.PASS, "ok")]
        payload = check.verdict_payload(proofs, 0)
        self.assertEqual(payload["exit_code"], 0)
        self.assertEqual(payload["proofs"][0]["name"], "a-proof")
        self.assertEqual(payload["summary"]["passed"], 1)

    def test_the_description_reports_no_body(self):
        described = check.describe(answer(body='{"secret":"value"}'))
        self.assertNotIn("secret", described)
        self.assertIn("backend", described)
        self.assertIn("freshness", described)


if __name__ == "__main__":
    unittest.main()
