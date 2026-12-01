#!/usr/bin/env python3
"""The replay seed's profiles.

The shared seed (profile `default`) is what every replay uses: the Parity
Account (id 6) hangs under account 5, so the port's root-account-only
routes cannot reach it and the destructive corpus cases keep the parity
rows intact.

The opt-in read-only listing variant (`root-account-sis`) seeds account 6
the way Canvas' boot seed created it -- its own root account, so the port
resolves the same `:manage_sis` right the recording captured. It rewrites
the account hierarchy, so it must refuse to run on anything but a
throwaway database on this machine.

These tests are the guard: the default fixture is unchanged, the variant
changes one column of one row, and the variant fails closed.
"""

from __future__ import annotations

import json
import pathlib
import sys
import unittest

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

    def test_committed_seed_parents_account_6_under_account_5(self):
        seed = json.loads(SEED_JSON.read_text())
        rows = {row["id"]: row for row in seed["accounts"]["rows"]}
        self.assertEqual(rows[6]["parent_account_id"], 5)

    def test_default_profile_seeds_account_6_under_account_5(self):
        rows = seed_module.oracle_rows(seed_module.PROFILE_DEFAULT)
        self.assertEqual(account_row(rows, 6)[2], 5)

    def test_default_profile_is_byte_identical_across_calls(self):
        first = seed_module.oracle_rows(seed_module.PROFILE_DEFAULT)
        second = seed_module.oracle_rows(seed_module.PROFILE_DEFAULT)
        self.assertEqual(first, second)


class RootAccountVariantTests(unittest.TestCase):
    """The read-only variant overlays one column of one row."""

    def test_variant_parents_account_6_under_no_account(self):
        rows = seed_module.oracle_rows(seed_module.PROFILE_ROOT_ACCOUNT_SIS)
        self.assertIsNone(account_row(rows, 6)[2])

    def test_variant_changes_nothing_else(self):
        default = seed_module.oracle_rows(seed_module.PROFILE_DEFAULT)
        variant = seed_module.oracle_rows(seed_module.PROFILE_ROOT_ACCOUNT_SIS)
        self.assertEqual(len(default), len(variant))
        differences = [
            (d, v) for d, v in zip(default, variant) if d != v
        ]
        self.assertEqual(len(differences), 1, differences)
        (default_row, variant_row) = differences[0]
        self.assertEqual(default_row[0], "accounts")
        self.assertEqual(default_row[1], variant_row[1])
        self.assertEqual(default_row[2][0], seed_module.PARITY_ACCOUNT_ID)
        self.assertEqual(default_row[2][2], 5)
        self.assertIsNone(variant_row[2][2])

    def test_variant_leaves_the_other_accounts_alone(self):
        default = seed_module.oracle_rows(seed_module.PROFILE_DEFAULT)
        variant = seed_module.oracle_rows(seed_module.PROFILE_ROOT_ACCOUNT_SIS)
        for account_id in (1, 4, 5, 7):
            self.assertEqual(
                account_row(default, account_id)[2],
                account_row(variant, account_id)[2],
            )


class ReadOnlyVariantGuardTests(unittest.TestCase):
    """The variant fails closed outside a throwaway local database."""

    def refusal(self, url: str, **env: str) -> str | None:
        environ = {"STAR_REPLAY_SEED_DISPOSABLE": "1"}
        environ.update(env)
        return seed_module.read_only_variant_refusal(url, environ)

    def test_accepts_a_loopback_disposable_database(self):
        self.assertIsNone(
            self.refusal("postgres://canvas:canvas@127.0.0.1:5432/canvas_replay")
        )

    def test_accepts_localhost_by_name(self):
        self.assertIsNone(
            self.refusal("postgres://canvas:canvas@localhost:5432/canvas_replay")
        )

    def test_refuses_a_non_loopback_database(self):
        reason = self.refusal("postgres://canvas:canvas@db.example.com:5432/canvas_replay")
        self.assertIsNotNone(reason)
        self.assertIn("loopback", reason)

    def test_refuses_a_non_disposable_database_name(self):
        reason = self.refusal("postgres://canvas:canvas@127.0.0.1:5432/star_lms_production")
        self.assertIsNotNone(reason)
        self.assertIn("disposable", reason)

    def test_refuses_without_the_disposable_acknowledgement(self):
        reason = seed_module.read_only_variant_refusal(
            "postgres://canvas:canvas@127.0.0.1:5432/canvas_replay", {}
        )
        self.assertIsNotNone(reason)
        self.assertIn(seed_module.DISPOSABLE_ACK_ENV, reason)

    def test_refuses_a_database_url_without_a_host(self):
        self.assertIsNotNone(self.refusal("postgres:///canvas_replay"))


class SeedEntryPointTests(unittest.TestCase):
    """The guard runs before the script touches a database."""

    def test_seed_refuses_a_non_loopback_database(self):
        status = seed_module.seed(
            profile=seed_module.PROFILE_ROOT_ACCOUNT_SIS,
            url="postgres://canvas:canvas@db.example.com:5432/canvas_replay",
        )
        self.assertEqual(status, 2)

    def test_seed_refuses_a_non_disposable_database(self):
        status = seed_module.seed(
            profile=seed_module.PROFILE_ROOT_ACCOUNT_SIS,
            url="postgres://canvas:canvas@127.0.0.1:5432/star_lms_production",
        )
        self.assertEqual(status, 2)

    def test_seed_rejects_an_unknown_profile(self):
        status = seed_module.seed(
            profile="not-a-profile", url="postgres://canvas:canvas@127.0.0.1:5432/canvas_replay"
        )
        self.assertEqual(status, 2)

    def test_default_profile_still_requires_a_database_url(self):
        status = seed_module.seed(profile=seed_module.PROFILE_DEFAULT, url="")
        self.assertEqual(status, 2)


if __name__ == "__main__":
    unittest.main()
