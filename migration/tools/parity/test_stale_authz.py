#!/usr/bin/env python3
"""The stale-authorization probe's own negative controls.

No network, no database, no binary. Every claim the probe makes has to be
provable to FAIL here, before it is allowed to fail a CI job: a check that
cannot fail cannot gate anything.
"""

from __future__ import annotations

import unittest
from pathlib import Path

import byte_order_parity as bop
import stale_authz as sa


CANVAS_EXPIRED_BODY = (
    '{"errors":[{"message":"Expired access token.",'
    '"expired_at":"2026-01-01T00:00:00Z"}]}')
CANVAS_REVOKED_BODY = '{"errors":[{"message":"Revoked access token."}]}'
CANVAS_INVALID_BODY = '{"errors":[{"message":"Invalid access token."}]}'
WWW = [("www-authenticate", 'Bearer realm="canvas-lms"')]


class EnvelopeTests(unittest.TestCase):
    """The envelope is read out of the body, not assumed."""

    def test_the_expired_envelope_carries_the_moment(self):
        parsed = sa.envelope(CANVAS_EXPIRED_BODY)
        self.assertEqual(parsed["message"], "Expired access token.")
        self.assertEqual(parsed["expired_at"], "2026-01-01T00:00:00Z")
        self.assertEqual(parsed["error_count"], 1)

    def test_the_revoked_envelope_carries_no_moment(self):
        parsed = sa.envelope(CANVAS_REVOKED_BODY)
        self.assertEqual(parsed["message"], "Revoked access token.")
        self.assertIsNone(parsed["expired_at"])

    def test_a_body_that_is_not_an_error_array_has_no_message(self):
        parsed = sa.envelope('[{"id":1,"name":"Parity Course"}]')
        self.assertIsNone(parsed["message"])
        self.assertEqual(parsed["error_count"], 0)

    def test_a_body_that_is_not_json_is_reported_as_unparseable(self):
        parsed = sa.envelope("<html>502</html>")
        self.assertFalse(parsed["parseable"])
        self.assertIsNone(parsed["message"])


class StateVerdictTests(unittest.TestCase):
    """Canvas' own answers pass; anything else is caught."""

    def test_canvas_expired_answer_is_accepted(self):
        verdict = sa.state_verdict("expired", 401, WWW, CANVAS_EXPIRED_BODY)
        self.assertTrue(verdict["matches_canvas"], verdict["differences"])

    def test_canvas_revoked_answer_is_accepted(self):
        verdict = sa.state_verdict("revoked", 401, WWW, CANVAS_REVOKED_BODY)
        self.assertTrue(verdict["matches_canvas"], verdict["differences"])

    def test_canvas_invalid_answer_is_accepted(self):
        verdict = sa.state_verdict("missing", 401, WWW, CANVAS_INVALID_BODY)
        self.assertTrue(verdict["matches_canvas"], verdict["differences"])

    def test_a_wrong_message_is_caught(self):
        verdict = sa.state_verdict("revoked", 401, WWW, CANVAS_INVALID_BODY)
        self.assertFalse(verdict["matches_canvas"])
        self.assertTrue(any("message" in d for d in verdict["differences"]))

    def test_a_wrong_status_is_caught(self):
        verdict = sa.state_verdict("revoked", 500, WWW, CANVAS_REVOKED_BODY)
        self.assertFalse(verdict["matches_canvas"])
        self.assertTrue(any("status" in d for d in verdict["differences"]))

    def test_a_server_error_is_always_caught(self):
        verdict = sa.state_verdict("revoked", 503, WWW, CANVAS_REVOKED_BODY)
        self.assertFalse(verdict["matches_canvas"])
        self.assertTrue(any("server error" in d for d in verdict["differences"]))

    def test_a_missing_expired_at_is_caught(self):
        verdict = sa.state_verdict(
            "expired", 401, WWW,
            '{"errors":[{"message":"Expired access token."}]}')
        self.assertFalse(verdict["matches_canvas"])
        self.assertTrue(any("expired_at" in d for d in verdict["differences"]))

    def test_an_expired_at_canvas_does_not_put_there_is_caught(self):
        verdict = sa.state_verdict(
            "revoked", 401, WWW,
            '{"errors":[{"message":"Revoked access token.",'
            '"expired_at":"2026-01-01T00:00:00Z"}]}')
        self.assertFalse(verdict["matches_canvas"])

    def test_a_missing_www_authenticate_is_caught(self):
        verdict = sa.state_verdict("revoked", 401, [], CANVAS_REVOKED_BODY)
        self.assertFalse(verdict["matches_canvas"])
        self.assertTrue(any("www-authenticate" in d
                            for d in verdict["differences"]))

    def test_a_stale_but_valid_token_is_accepted_as_200(self):
        verdict = sa.state_verdict("stale_but_valid", 200, [],
                                   '[{"id":1,"name":"Parity Course"}]')
        self.assertTrue(verdict["matches_canvas"], verdict["differences"])

    def test_a_stale_but_valid_token_answered_401_is_caught(self):
        # A token that is merely OLD must not be refused. A port that
        # refused it would answer 401 where Canvas answers 200.
        verdict = sa.state_verdict("stale_but_valid", 401, WWW,
                                   CANVAS_INVALID_BODY)
        self.assertFalse(verdict["matches_canvas"])


class AgreementTests(unittest.TestCase):
    """Two backends that answer differently are a difference."""

    def test_two_answers_that_agree_are_agreed(self):
        rails = sa.state_verdict("revoked", 401, WWW, CANVAS_REVOKED_BODY)
        rust = sa.state_verdict("revoked", 401, WWW, CANVAS_REVOKED_BODY)
        self.assertTrue(sa.both_agree(rails, rust))

    def test_a_different_message_is_a_disagreement(self):
        rails = sa.state_verdict("revoked", 401, WWW, CANVAS_REVOKED_BODY)
        rust = sa.state_verdict("revoked", 401, WWW, CANVAS_INVALID_BODY)
        self.assertFalse(sa.both_agree(rails, rust))

    def test_a_different_moment_is_a_disagreement(self):
        rails = sa.state_verdict("expired", 401, WWW, CANVAS_EXPIRED_BODY)
        rust = sa.state_verdict(
            "expired", 401, WWW,
            '{"errors":[{"message":"Expired access token.",'
            '"expired_at":"2025-01-01T00:00:00Z"}]}')
        self.assertFalse(sa.both_agree(rails, rust))


class HashTests(unittest.TestCase):
    """The hash is Canvas' own HMAC-SHA1, hex encoded."""

    def test_the_hash_is_the_known_hmac_sha1(self):
        import hashlib
        import hmac
        expected = hmac.new(b"secret", b"token", hashlib.sha1).hexdigest()
        self.assertEqual(sa.hashed_token("token", "secret"), expected)

    def test_two_different_secrets_give_two_different_hashes(self):
        self.assertNotEqual(sa.hashed_token("token", "a"),
                            sa.hashed_token("token", "b"))

    def test_the_hint_is_the_first_five_characters(self):
        self.assertEqual(sa.token_hint("abcdefgh"), "abcde")


class SqlTests(unittest.TestCase):
    """The seed writes the row the state needs, and nothing else."""

    def test_the_rails_insert_copies_the_seeded_row(self):
        sql = sa.rails_insert_sql("HASH", "abcde", "deleted", None)
        self.assertIn("'HASH'", sql)
        self.assertIn("'deleted'", sql)
        self.assertIn("root_account_id", sql)
        self.assertIn("FROM access_tokens WHERE id = 7", sql)
        self.assertIn("'deleted', NULL", sql)

    def test_the_rails_insert_carries_the_expiry_when_there_is_one(self):
        sql = sa.rails_insert_sql("HASH", "abcde", "active", "2026-01-01T00:00:00Z")
        self.assertIn("TIMESTAMP '2026-01-01T00:00:00Z'", sql)

    def test_the_port_insert_carries_the_expiry_when_there_is_one(self):
        sql = sa.port_insert_sql("HASH", "abcde", "plain", "active",
                                  "2026-01-01T00:00:00Z")
        self.assertIn("'2026-01-01T00:00:00Z+00'", sql)
        self.assertIn("crypted_token", sql)


class TimestampClassTests(unittest.TestCase):
    """The timestamp class is `matched` when the source had a fraction.

    Without the source's precision, a whole-second fixture cannot tell a
    truncating renderer from a renderer that was never asked to truncate, and
    the class stays `latent` forever.
    """

    BODY = '[{"created_at":"2026-01-01T00:00:00Z"}]'

    def test_a_whole_second_fixture_is_latent(self):
        report = bop.timestamp_report(self.BODY, self.BODY)
        self.assertEqual(report["state"], "latent")

    def test_a_source_with_a_fraction_makes_the_class_matched(self):
        report = bop.timestamp_report(self.BODY, self.BODY,
                                      source_fractional_paths=["$[0].created_at"])
        self.assertEqual(report["state"], "matched")
        self.assertEqual(report["source_instants_that_carried_a_fraction"],
                         ["$[0].created_at"])

    def test_a_divergence_is_observed(self):
        rust = '[{"created_at":"2026-01-01T00:00:00.500000Z"}]'
        report = bop.timestamp_report(self.BODY, rust)
        self.assertEqual(report["state"], "observed")
        self.assertEqual(report["paths_with_differing_precision"],
                         ["$[0].created_at"])


if __name__ == "__main__":
    unittest.main()
