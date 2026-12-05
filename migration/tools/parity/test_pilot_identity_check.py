#!/usr/bin/env python3
"""The identity check's own logic, without a binary, a database or nginx.

The check itself proves the gate against the real binary, the real nginx
and a real database. What lives here is the part that decides what a run
means: the assertions that separate "the caller reached Rails" from "the
answer could not express the proof", the allowlist entry the edge reads,
the credential handling, and the exit code that keeps a blocked proof from
looking like a pass.

Nothing here opens a socket, starts a process or touches a database.
"""

from __future__ import annotations

import os
import pathlib
import sys
import unittest

HERE = pathlib.Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import pilot_identity_check as check  # noqa: E402
import pilot_posture_check as posture  # noqa: E402
import star_edge_check as front  # noqa: E402


MARKER = front.MARKER_VALUE


def observation(
    status: int = 200,
    backend: str = "canvas",
    identity: str = "delegated",
    freshness: str = "fresh",
    marker: str = MARKER,
    upstream_hits: int = 1,
    upstream_authorization: str = "Bearer the-callers-own",
) -> check.Observation:
    """One observation, as the check would read it off an answer."""
    return check.Observation(
        status=status,
        backend=backend,
        identity=identity,
        freshness=freshness,
        marker=marker,
        upstream_hits=upstream_hits,
        upstream_authorization=upstream_authorization,
    )


class ObservationTests(unittest.TestCase):
    def test_the_headers_are_read_case_insensitively(self):
        seen = check.Observation.from_answer(
            status=200,
            headers={"X-Star-Edge-Backend": "rust", "X-Star-Edge-Identity": "pilot"},
            upstream_hits=0,
        )
        self.assertEqual(seen.backend, "rust")
        self.assertEqual(seen.identity, "pilot")

    def test_an_answer_without_a_backend_stamp_is_blocked_not_failed(self):
        seen = check.Observation.from_answer(
            status=200, headers={"x-star-edge-identity": "pilot"}, upstream_hits=0
        )
        self.assertIsNotNone(seen.unobservable())

    def test_an_answer_without_an_identity_stamp_is_blocked_not_failed(self):
        seen = check.Observation.from_answer(
            status=200, headers={"x-star-edge-backend": "rust"}, upstream_hits=0
        )
        self.assertIsNotNone(seen.unobservable())

    def test_an_answer_with_both_stamps_is_observable(self):
        seen = check.Observation.from_answer(
            status=200,
            headers={"x-star-edge-backend": "rust", "x-star-edge-identity": "pilot"},
            upstream_hits=0,
        )
        self.assertIsNone(seen.unobservable())

    def test_the_ports_stamp_is_read_and_the_edges_is_kept_apart(self):
        # The answer carries `x-star-edge-backend` TWICE: the port stamps
        # who ANSWERED and the edge stamps which upstream it CHOSE, and
        # nginx adds its own stamp AFTER the port's. The proofs are about
        # who answered, so the FIRST value is the one they read — and the
        # edge's own value is kept, so a verdict can show both.
        seen = check.Observation.from_answer(
            status=200,
            headers=[
                ("x-star-edge-backend", "canvas"),
                ("x-star-edge-identity", "delegated"),
                ("x-star-edge-backend", "rust"),
            ],
            upstream_hits=1,
        )
        self.assertEqual(seen.backend, "canvas")
        self.assertEqual(seen.edge_backend, "rust")
        self.assertEqual(seen.identity, "delegated")

    def test_a_delegated_answer_is_not_read_as_the_edges_routing_stamp(self):
        # The negative control for the rule: a delegated caller's answer
        # carries 'rust' from the edge and 'canvas' from the port, and the
        # proof must fail if it reads the edge's value.
        seen = check.Observation.from_answer(
            status=200,
            headers=[
                ("x-star-edge-backend", "rust"),
                ("x-star-edge-identity", "delegated"),
                ("x-star-edge-backend", "rust"),
            ],
            upstream_hits=1,
        )
        reasons = check.rails_reasons(seen, identity="delegated")
        self.assertTrue(reasons)


class TheRecordedCaseTests(unittest.TestCase):
    """The recording is what the delegated answers are compared with."""

    def test_the_recording_holds_a_case_for_every_identity(self):
        recording = check.load_recording(
            pathlib.Path(check.__file__).resolve().parent / "pilot_identity_cases.json"
        )
        self.assertEqual(sorted(recording), ["observer", "pilot", "student"])

    def test_a_missing_recording_is_refused(self):
        with self.assertRaises(RuntimeError):
            check.load_recording(pathlib.Path("/tmp/does-not-exist.json"))

    def test_an_answer_that_is_not_the_recorded_case_is_reported(self):
        seen = check.Observation.from_answer(
            status=200,
            headers={
                "x-star-edge-backend": "canvas",
                "x-star-edge-identity": "delegated",
            },
            upstream_hits=1,
            body_differences=("$[0].enrollments[0].user_id: value differs",),
        )
        reasons = check.rails_reasons(seen, identity="delegated")
        self.assertTrue(any("recorded Canvas case" in reason for reason in reasons))

    def test_the_observation_keeps_no_body(self):
        # The body is compared where it arrives and dropped: it must not
        # reach the report, the verdict file or a log.
        fields = check.Observation.__dataclass_fields__
        self.assertNotIn("body", fields)
        self.assertIn("body_differences", fields)


class RustAssertionTests(unittest.TestCase):
    def test_a_rust_answer_holds_every_rule(self):
        reasons = check.rust_reasons(
            observation(backend="rust", identity="pilot", marker="", upstream_hits=0),
            identity="pilot",
            freshness="fresh",
        )
        self.assertEqual(reasons, [])

    def test_an_answer_from_rails_fails_the_rust_assertion(self):
        reasons = check.rust_reasons(
            observation(backend="canvas", identity="delegated"), identity="pilot"
        )
        self.assertTrue(reasons)

    def test_a_consulted_upstream_fails_the_rust_assertion(self):
        reasons = check.rust_reasons(
            observation(backend="rust", identity="pilot", marker="", upstream_hits=1),
            identity="pilot",
        )
        self.assertTrue(any("consulted" in reason for reason in reasons))

    def test_the_wrong_identity_fails_the_rust_assertion(self):
        reasons = check.rust_reasons(
            observation(backend="rust", identity="open", marker="", upstream_hits=0),
            identity="pilot",
        )
        self.assertTrue(any("identity" in reason for reason in reasons))

    def test_the_wrong_freshness_fails_the_rust_assertion(self):
        reasons = check.rust_reasons(
            observation(backend="rust", identity="pilot", freshness="stale", marker="", upstream_hits=0),
            identity="pilot",
            freshness="fresh",
        )
        self.assertTrue(any("freshness" in reason for reason in reasons))

    def test_a_refused_request_is_not_a_rust_answer(self):
        reasons = check.rust_reasons(
            observation(status=401, backend="rust", identity="pilot", marker="", upstream_hits=0),
            identity="pilot",
        )
        self.assertTrue(any("status" in reason for reason in reasons))


class RailsAssertionTests(unittest.TestCase):
    def test_a_rails_answer_holds_every_rule(self):
        reasons = check.rails_reasons(
            observation(
                backend="canvas",
                identity="delegated",
                upstream_authorization="Bearer the-callers-own",
            ),
            identity="delegated",
            expected_authorization="Bearer the-callers-own",
        )
        self.assertEqual(reasons, [])

    def test_an_answer_from_the_port_fails_the_rails_assertion(self):
        reasons = check.rails_reasons(
            observation(backend="rust", identity="pilot", marker="", upstream_hits=0),
            identity="delegated",
        )
        self.assertTrue(reasons)

    def test_an_upstream_consulted_twice_fails_the_rails_assertion(self):
        reasons = check.rails_reasons(
            observation(upstream_hits=2), identity="delegated"
        )
        self.assertTrue(any("consulted" in reason for reason in reasons))

    def test_an_upstream_that_never_answered_fails_the_rails_assertion(self):
        reasons = check.rails_reasons(
            observation(upstream_hits=0, marker=""), identity="delegated"
        )
        self.assertTrue(any("marker" in reason for reason in reasons))

    def test_a_caller_whose_credential_was_replaced_fails_the_rails_assertion(self):
        reasons = check.rails_reasons(
            observation(upstream_authorization="Bearer somebody-elses"),
            identity="delegated",
            expected_authorization="Bearer the-callers-own",
        )
        self.assertTrue(any("own bearer" in reason for reason in reasons))

    def test_the_failure_never_names_the_credential(self):
        secret = "Bearer ci-pilot-identity-secret-token-not-a-real-token"
        reasons = check.rails_reasons(
            observation(upstream_authorization="Bearer somebody-elses"),
            identity="delegated",
            expected_authorization=secret,
        )
        self.assertTrue(reasons)
        for reason in reasons:
            self.assertNotIn(secret, reason)
            self.assertNotIn("somebody-elses", reason)

    def test_a_caller_with_no_bearer_needs_no_expected_credential(self):
        reasons = check.rails_reasons(observation(), identity="delegated")
        self.assertEqual(reasons, [])


class AllowlistEntryTests(unittest.TestCase):
    def test_the_entry_admits_exactly_one_request_shape(self):
        entry = check.map_entry("GET /api/v1/courses")
        self.assertIn("~^", entry)
        self.assertTrue(entry.rstrip().endswith("star_edge_rust;"))
        self.assertIn("^GET /api/v1/courses$", entry)

    def test_the_entry_names_the_rust_upstream(self):
        entry = check.map_entry("GET /api/v1/courses")
        self.assertNotIn("star_edge_rails", entry)


class SeededKeyTests(unittest.TestCase):
    """The keys the check seeds can be seeded at all.

    `developer_keys.api_key` carries a UNIQUE index, so two keys cannot
    share one api_key: the second insert is refused by the database
    before the check can prove anything, and the proof reports itself as
    blocked rather than as a defect in the gate. Each key gets its own.
    """

    def test_the_seeded_keys_have_distinct_api_keys(self):
        api_keys = [
            check.PILOT_API_KEY,
            check.STUDENT_API_KEY,
            check.OBSERVER_API_KEY,
        ]
        self.assertEqual(len(set(api_keys)), len(api_keys))

    def test_no_api_key_carries_a_credential(self):
        for api_key in (
            check.PILOT_API_KEY,
            check.STUDENT_API_KEY,
            check.OBSERVER_API_KEY,
        ):
            self.assertNotIn("token", api_key)
            self.assertNotIn("secret", api_key)


class DisposableDatabaseGuardTests(unittest.TestCase):
    def test_accepts_a_database_that_looks_disposable(self):
        url = "postgres://canvas:canvas@127.0.0.1:5432/canvas_replay"
        self.assertIsNone(
            posture.disposable_refusal(url, {"STAR_EDGE_FRESHNESS_DISPOSABLE": "1"})
        )

    def test_refuses_a_database_whose_name_says_nothing(self):
        url = "postgres://canvas:canvas@127.0.0.1:5432/canvas_production"
        self.assertIsNotNone(
            posture.disposable_refusal(url, {"STAR_EDGE_FRESHNESS_DISPOSABLE": "1"})
        )

    def test_refuses_without_the_disposable_acknowledgement(self):
        url = "postgres://canvas:canvas@127.0.0.1:5432/canvas_replay"
        self.assertIsNotNone(posture.disposable_refusal(url, {}))

    def test_refuses_a_url_with_a_query_string(self):
        url = "postgres://canvas:canvas@127.0.0.1:5432/canvas_replay?sslmode=require"
        self.assertIsNotNone(
            posture.disposable_refusal(url, {"STAR_EDGE_FRESHNESS_DISPOSABLE": "1"})
        )


class TokenHashTests(unittest.TestCase):
    def test_the_hash_is_the_port_s_own_hash(self):
        # The port looks the credential up by HMAC-SHA1 of the token with
        # the app secret, the way Canvas keys `crypted_token`.
        self.assertEqual(
            check.posture.hash_token("a-token", "a-secret"),
            "5f5c2e6d485e53803c02af3d19d7eda2787a4fd9",
        )

    def test_the_hash_matches_the_sibling_check_s_hash(self):
        for token in ("pilot", "student", "observer"):
            for secret in ("secret", ""):
                self.assertEqual(
                    check.posture.hash_token(token, secret),
                    posture.hash_token(token, secret),
                )


class ExitCodeTests(unittest.TestCase):
    def test_every_proof_passing_exits_zero(self):
        proofs = [check.Proof("a", check.PASS, ""), check.Proof("b", check.PASS, "")]
        self.assertEqual(check.exit_code(proofs), check.EXIT_OK)

    def test_a_failed_proof_exits_non_zero(self):
        proofs = [check.Proof("a", check.PASS, ""), check.Proof("b", check.FAIL, "")]
        self.assertNotEqual(check.exit_code(proofs), check.EXIT_OK)

    def test_a_blocked_proof_exits_non_zero(self):
        proofs = [check.Proof("a", check.PASS, ""), check.Proof("b", check.BLOCKED, "")]
        self.assertNotEqual(check.exit_code(proofs), check.EXIT_OK)

    def test_no_proofs_at_all_is_not_a_pass(self):
        self.assertNotEqual(check.exit_code([]), check.EXIT_OK)


class ReportTests(unittest.TestCase):
    def test_the_report_carries_no_credential(self):
        proofs = [check.Proof("a-proof", check.PASS, "the caller's own bearer reached it")]
        report = check.render_report(proofs)
        self.assertIn("a-proof", report)
        self.assertNotIn("Bearer", report)

    def test_the_verdict_file_carries_the_proofs_and_nothing_else(self):
        proofs = [check.Proof("a-proof", check.PASS, "a detail")]
        payload = check.verdict_payload(proofs, check.EXIT_OK)
        self.assertEqual(payload["check"], "pilot_identity")
        self.assertEqual(payload["exit_code"], check.EXIT_OK)
        self.assertEqual(payload["summary"]["passed"], 1)
        self.assertEqual(payload["proofs"][0]["name"], "a-proof")
        self.assertEqual(
            set(payload["proofs"][0]), {"name", "verdict", "detail"}
        )


class ThePortsOwnCopyTests(unittest.TestCase):
    """The comparison between the port's copy and the recorded Canvas case.

    Nothing here opens a socket: the answer the port would give is handed
    to the proof, the way the check hands it the answer it read.
    """

    RECORDED = [{"id": 1, "name": "Parity Course", "uuid": "[..]"}]

    def proof_with(self, status: int, body: object) -> check.Proof:
        original = check.cases.fetch
        check.cases.fetch = lambda *args, **kwargs: (status, body)
        try:
            return check.prove_the_ports_copy_matches_canvas(
                "the-ports-copy-matches-canvas-for-the-pilot",
                "http://127.0.0.1:1",
                "a-token",
                self.RECORDED,
            )
        finally:
            check.cases.fetch = original

    def test_a_copy_that_matches_the_recording_passes(self):
        proof = self.proof_with(200, [{"id": 1, "name": "Parity Course", "uuid": "x"}])
        self.assertEqual(proof.verdict, check.PASS)

    def test_a_copy_that_drifted_from_canvas_fails(self):
        proof = self.proof_with(200, [{"id": 1, "name": "Another Course", "uuid": "x"}])
        self.assertEqual(proof.verdict, check.FAIL)
        self.assertIn(".name", proof.detail)

    def test_the_failure_names_the_path_and_never_the_value(self):
        proof = self.proof_with(200, [{"id": 1, "name": "Another Course", "uuid": "x"}])
        self.assertNotIn("Another Course", proof.detail)

    def test_a_copy_that_is_missing_a_field_fails(self):
        proof = self.proof_with(200, [{"id": 1}])
        self.assertEqual(proof.verdict, check.FAIL)
        self.assertIn("missing fields", proof.detail)

    def test_a_copy_that_is_not_json_fails(self):
        proof = self.proof_with(200, None)
        self.assertEqual(proof.verdict, check.FAIL)

    def test_a_refused_copy_fails(self):
        proof = self.proof_with(401, [{"id": 1}])
        self.assertEqual(proof.verdict, check.FAIL)
        self.assertIn("401", proof.detail)


class TheHistoricalPostureTests(unittest.TestCase):
    """The posture the port's own copy is read in."""

    def environment(self, historical: bool, pilot_key_id: int | None = None) -> dict:
        return check.port_environment(
            database_url="postgres://canvas:canvas@localhost:5432/canvas_replay",
            jwt_secret="a-secret",
            port=8099,
            origin="http://127.0.0.1:3000",
            pilot_key_id=pilot_key_id,
            historical=historical,
        )

    def test_the_historical_posture_leaves_the_edge_out(self):
        env = self.environment(historical=True)
        for name in check.EDGE_ENVIRONMENT + (check.pilot_key_env(),):
            self.assertNotIn(name, env)

    def test_the_historical_posture_still_reads_its_database(self):
        env = self.environment(historical=True)
        self.assertEqual(env["DATABASE_URL"], "postgres://canvas:canvas@localhost:5432/canvas_replay")
        self.assertEqual(env["STAR_JWT_SECRET"], "a-secret")
        self.assertEqual(env["STAR_PORT"], "8099")

    def test_a_gate_left_in_the_environment_is_removed_too(self):
        # The gate is named by one variable: an operator's shell that still
        # carries it must not put a gate into a port that is meant to have
        # none.
        os.environ[check.pilot_key_env()] = "7"
        try:
            env = self.environment(historical=True)
            self.assertNotIn(check.pilot_key_env(), env)
        finally:
            os.environ.pop(check.pilot_key_env(), None)

    def test_the_pilot_posture_carries_the_edge(self):
        env = self.environment(historical=False, pilot_key_id=7)
        self.assertEqual(env["STAR_EDGE_MODE"], "rails-default")
        self.assertEqual(env["STAR_EDGE_RUST_ROUTES"], check.PILOT_PAIR)
        self.assertEqual(env["STAR_CANVAS_ORIGIN"], "http://127.0.0.1:3000")
        self.assertEqual(env[check.pilot_key_env()], "7")

    def test_a_deployment_with_no_key_names_no_gate(self):
        env = self.environment(historical=False, pilot_key_id=None)
        self.assertNotIn(check.pilot_key_env(), env)


if __name__ == "__main__":
    unittest.main()
