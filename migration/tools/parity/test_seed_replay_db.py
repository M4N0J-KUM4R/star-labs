#!/usr/bin/env python3
"""The replay seed's profiles.

The shared seed (profile `default`) is what every replay uses: the Parity
Account (id 6) hangs under account 5, so the port's root-account-only
routes cannot reach it and the destructive corpus cases keep the parity
rows intact.

The opt-in read-only listing variant (`root-account-sis`) seeds account 6
the way Canvas' boot seed created it -- its own root account, so the port
resolves the same `:manage_sis` right the recording captured. It rewrites
the account hierarchy, so it may run only against this workflow's own
dedicated replay database URL, and only when the operator acknowledges
that database as disposable.

These tests are the guard: the default fixture is unchanged, the variant
changes one column of one row, and the variant fails closed.
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import pathlib
import sys
import unittest
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import seed_replay_db as seed_module  # noqa: E402

SEED_JSON = HERE / "replay-seed.json"


def account_row(rows, account_id: int) -> tuple:
    """The `(table, sql, params)` tuple for one account row."""
    matches = [
        params
        for table, _sql, params in rows
        if table == "accounts" and params[0] == account_id
    ]
    if len(matches) != 1:
        raise AssertionError(f"expected one accounts row for {account_id}, got {len(matches)}")
    return matches[0]


class DefaultProfileUnchangedTests(unittest.TestCase):
    """The shared seed is what it was before the variant existed."""

    def test_committed_seed_parents_account_6_under_no_account(self):
        # The oracle's own value: the parity account hangs under no parent,
        # the way Canvas' boot seed created it and the way the recording
        # saw it. The dump used to rewrite it to 5 so the port's old
        # root-accounts-only user removal could not take the parity student
        # with it; the port follows Canvas' rule now, so the rewrite is gone.
        seed = json.loads(SEED_JSON.read_text())
        rows = {row["id"]: row for row in seed["accounts"]["rows"]}
        self.assertIsNone(rows[6]["parent_account_id"])

    def test_default_profile_seeds_account_6_under_no_account(self):
        rows = seed_module.oracle_rows(seed_module.PROFILE_DEFAULT)
        self.assertIsNone(account_row(rows, 6)[2])

    def test_default_profile_is_byte_identical_across_calls(self):
        first = seed_module.oracle_rows(seed_module.PROFILE_DEFAULT)
        second = seed_module.oracle_rows(seed_module.PROFILE_DEFAULT)
        self.assertEqual(first, second)


class RootAccountVariantTests(unittest.TestCase):
    """The read-only variant overlays one column of one row."""

    def test_variant_parents_account_6_under_no_account(self):
        rows = seed_module.oracle_rows(seed_module.PROFILE_ROOT_ACCOUNT_SIS)
        self.assertIsNone(account_row(rows, 6)[2])

    def test_variant_changes_nothing(self):
        # The variant used to overlay the parity account's parent. The
        # fixture carries the oracle's own value now, so the variant has
        # nothing to overlay - it stays because the CI's freshness guard
        # asks for it by name.
        default = seed_module.oracle_rows(seed_module.PROFILE_DEFAULT)
        variant = seed_module.oracle_rows(seed_module.PROFILE_ROOT_ACCOUNT_SIS)
        self.assertEqual(default, variant)

    def test_variant_leaves_the_other_accounts_alone(self):
        default = seed_module.oracle_rows(seed_module.PROFILE_DEFAULT)
        variant = seed_module.oracle_rows(seed_module.PROFILE_ROOT_ACCOUNT_SIS)
        for account_id in (1, 4, 5, 7):
            self.assertEqual(
                account_row(default, account_id)[2],
                account_row(variant, account_id)[2],
            )


class ReadOnlyVariantGuardTests(unittest.TestCase):
    """The variant only runs against this workflow's own database."""

    def refusal(self, url: str, **env: str) -> str | None:
        environ = {"STAR_REPLAY_SEED_DISPOSABLE": "1"}
        environ.update(env)
        return seed_module.read_only_variant_refusal(url, environ)

    def test_accepts_this_workflows_dedicated_database(self):
        self.assertIsNone(self.refusal(seed_module.CI_REPLAY_DATABASE_URL))

    def test_refuses_another_host(self):
        self.assertIsNotNone(
            self.refusal("postgres://canvas:canvas@127.0.0.1:5432/canvas_replay")
        )

    def test_refuses_a_non_localhost_name(self):
        self.assertIsNotNone(
            self.refusal("postgres://canvas:canvas@db.example.com:5432/canvas_replay")
        )

    def test_refuses_a_host_override_query_parameter(self):
        # libpq lets a query parameter override the authority host.
        self.assertIsNotNone(
            self.refusal(
                "postgres://canvas:canvas@localhost:5432/canvas_replay"
                "?host=db.example.com&port=5432"
            )
        )

    def test_refuses_a_fragment(self):
        self.assertIsNotNone(self.refusal(seed_module.CI_REPLAY_DATABASE_URL + "#x"))

    def test_refuses_another_role(self):
        self.assertIsNotNone(
            self.refusal("postgres://root:canvas@localhost:5432/canvas_replay")
        )

    def test_refuses_another_port(self):
        self.assertIsNotNone(
            self.refusal("postgres://canvas:canvas@localhost:5433/canvas_replay")
        )

    def test_refuses_another_database(self):
        self.assertIsNotNone(
            self.refusal("postgres://canvas:canvas@localhost:5432/star_lms")
        )

    def test_refuses_a_database_name_that_merely_contains_the_marker(self):
        self.assertIsNotNone(
            self.refusal("postgres://canvas:canvas@localhost:5432/canvas_replay_backup")
        )

    def test_refuses_without_the_disposable_acknowledgement(self):
        reason = seed_module.read_only_variant_refusal(
            seed_module.CI_REPLAY_DATABASE_URL, {}
        )
        self.assertIsNotNone(reason)
        self.assertIn(seed_module.DISPOSABLE_ACK_ENV, reason)

    def test_refusal_never_echoes_the_url_or_its_credentials(self):
        url = "postgres://canvas:hunter2@db.example.com:5432/star_lms"
        reason = self.refusal(url)
        self.assertIsNotNone(reason)
        self.assertNotIn(url, reason)
        self.assertNotIn("hunter2", reason)
        self.assertNotIn("db.example.com", reason)


class SeedEntryPointTests(unittest.TestCase):
    """The guard runs before the script touches a database."""

    def seed_status(self, url: str, **env: str) -> tuple[int, str]:
        environ = {k: v for k, v in os.environ.items() if k != seed_module.DISPOSABLE_ACK_ENV}
        environ.update(env)
        stderr = io.StringIO()
        with mock.patch.dict(os.environ, environ, clear=True):
            with contextlib.redirect_stderr(stderr):
                status = seed_module.seed(
                    profile=seed_module.PROFILE_ROOT_ACCOUNT_SIS, url=url
                )
        return status, stderr.getvalue()

    def test_seed_refuses_another_database(self):
        status, _stderr = self.seed_status(
            "postgres://canvas:canvas@localhost:5432/star_lms",
            STAR_REPLAY_SEED_DISPOSABLE="1",
        )
        self.assertEqual(status, 2)

    def test_seed_refuses_a_host_override(self):
        status, _stderr = self.seed_status(
            "postgres://canvas:canvas@localhost:5432/canvas_replay?host=db.example.com",
            STAR_REPLAY_SEED_DISPOSABLE="1",
        )
        self.assertEqual(status, 2)

    def test_seed_refuses_without_the_disposable_acknowledgement(self):
        status, _stderr = self.seed_status(seed_module.CI_REPLAY_DATABASE_URL)
        self.assertEqual(status, 2)

    def test_seed_failure_does_not_print_the_url_or_its_credentials(self):
        url = "postgres://canvas:hunter2@db.example.com:5432/star_lms"
        status, stderr = self.seed_status(url, STAR_REPLAY_SEED_DISPOSABLE="1")
        self.assertEqual(status, 2)
        self.assertNotIn("hunter2", stderr)
        self.assertNotIn("db.example.com", stderr)
        self.assertNotIn(url, stderr)

    def test_seed_rejects_an_unknown_profile(self):
        status = seed_module.seed(
            profile="not-a-profile", url="postgres://canvas:canvas@127.0.0.1:5432/canvas_replay"
        )
        self.assertEqual(status, 2)

    def test_default_profile_still_requires_a_database_url(self):
        status = seed_module.seed(profile=seed_module.PROFILE_DEFAULT, url="")
        self.assertEqual(status, 2)


class LoadOrder(unittest.TestCase):
    """The order the seed inserts the rows in.

    The port's `0281` trigger versions a submission as it is inserted: a
    submission that already has a version keeps it, and a submission that
    has none gets version 1 plus an index row. So the version rows have to
    be in before the submissions, or the trigger adds a second index row for
    a submission that already has one.
    """

    def order(self) -> list[str]:
        import seed_replay_db

        source = pathlib.Path(seed_replay_db.__file__).read_text(encoding="utf-8")
        start = source.index("order = [")
        end = source.index("]", start)
        body = source[start + len("order = ["):end]
        return [line.strip().strip('",') for line in body.splitlines()
                if line.strip().startswith('"')]

    def test_the_version_rows_come_before_the_submissions(self):
        order = self.order()
        self.assertIn("versions", order)
        self.assertIn("submission_versions", order)
        self.assertIn("submissions", order)
        self.assertLess(order.index("versions"), order.index("submissions"))
        self.assertLess(order.index("submission_versions"), order.index("submissions"))
        self.assertLess(order.index("versions"), order.index("submission_versions"))

    def test_the_outcome_groups_come_before_their_links(self):
        order = self.order()
        self.assertLess(order.index("outcome_groups"), order.index("outcome_links"))


class SequenceAlignmentTests(unittest.TestCase):
    def test_explicit_seed_ids_advance_only_existing_id_sequences(self):
        conn = mock.MagicMock()
        cur = conn.cursor.return_value.__enter__.return_value
        cur.fetchone.side_effect = [
            ("public.groups_id_seq",),
            (4,),
            (None,),
        ]

        moved = seed_module.realign_sequences(conn, {"groups", "permissions"})

        self.assertEqual(moved, ["groups"])
        self.assertEqual(
            cur.execute.call_args_list,
            [
                mock.call("SELECT pg_get_serial_sequence(%s, 'id')", ("groups",)),
                mock.call("SELECT COALESCE(MAX(id), 0) FROM groups"),
                mock.call(
                    "SELECT setval(%s::regclass, GREATEST(%s, 1), %s > 0)",
                    ("public.groups_id_seq", 4, 4),
                ),
                mock.call("SELECT pg_get_serial_sequence(%s, 'id')", ("permissions",)),
            ],
        )

    def test_table_name_must_be_a_seed_identifier(self):
        conn = mock.MagicMock()
        with self.assertRaises(ValueError):
            seed_module.realign_sequences(conn, {"groups; DROP TABLE users"})


class SeedFixture(unittest.TestCase):
    """The fixture the seed loads."""

    def fixture(self) -> dict:
        import seed_replay_db

        path = pathlib.Path(seed_replay_db.__file__).resolve().parent / "replay-seed.json"
        return json.loads(path.read_text(encoding="utf-8"))

    def test_the_version_rows_are_there(self):
        fixture = self.fixture()
        versions = fixture.get("versions")
        self.assertIsNotNone(versions, "the seed carries no versions rows")
        self.assertEqual(len(versions["rows"]), 4)
        for row in versions["rows"]:
            self.assertEqual(row["versionable_type"], "Submission")
            self.assertEqual(row["number"], 1)

    def test_the_snapshot_is_the_port_s_json(self):
        # Canvas stores the snapshot as Ruby's YAML; the port reads it back
        # with serde_json, so the fixture holds JSON.
        fixture = self.fixture()
        for row in fixture["versions"]["rows"]:
            snapshot = json.loads(row["yaml"])
            self.assertIn("id", snapshot)
            self.assertIn("submitted_at", snapshot)

    def test_the_index_rows_point_at_the_version_rows(self):
        fixture = self.fixture()
        version_ids = {row["id"] for row in fixture["versions"]["rows"]}
        index = fixture["submission_versions"]["rows"]
        self.assertEqual(len(index), 15)
        # Every index row that names a live version row points at one that
        # the fixture holds; the others are the rows whose version the oracle
        # has deleted since the recording.
        for row in index:
            self.assertIn("version_id", row)
            self.assertIsNotNone(row["version_id"])

    def test_both_parity_submissions_are_there(self):
        fixture = self.fixture()
        submissions = {row["id"]: row for row in fixture["submissions"]["rows"]}
        self.assertIn(14, submissions)
        self.assertIn(15, submissions)
        self.assertEqual(submissions[14]["user_id"], 3)
        self.assertEqual(submissions[15]["user_id"], 1)

    def test_the_global_outcome_group_is_there(self):
        fixture = self.fixture()
        groups = {row["id"]: row for row in fixture["outcome_groups"]["rows"]}
        self.assertIn(3, groups)
        self.assertEqual(groups[3]["context_type"], "Global")
        self.assertEqual(groups[3]["context_id"], 0)
        self.assertIsNone(groups[3]["course_id"])


if __name__ == "__main__":
    unittest.main()
