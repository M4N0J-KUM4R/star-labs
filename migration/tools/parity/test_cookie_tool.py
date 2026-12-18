"""The volatile cookie header's treatment, and what is compared about it.

Two things are checked here.

**The mechanism.** The recorded `set-cookie` carries Rails' masked CSRF
token, whose *shape* the recorder kept: the literal characters of the
token between wildcarded runs. The port writes a fresh random token on
every response, so the recorded value is a sample of a random shape and
comparing shape against shape is a coin flip. The recorded value therefore
moves out of the compared headers into a side file, the header is left as
the whole-value wildcard the differ honours, and `restore` puts the
recording back.

**The comparison.** The whole-value wildcard forgives everything the
header says, so the cookie set, the names, the multiplicity and the
stable attributes are compared by meaning: only the value of a rotating
cookie may differ. The negative controls below are the proof: every one of
them must fail, and the one that may not differ must pass.
"""

from __future__ import annotations

import pathlib
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import cookie_tool  # noqa: E402

RECORDED = (
    "[request]\nmethod = \"GET\"\npath = \"/api/v1/accounts\"\n\n"
    "[response]\nstatus = 200\n\n[response.headers]\n"
    "set-cookie = \"_csrf_token=[..]%[..]%[..]%[..]_[..].[..]; path=/; httponly\"\n"
    "x-canvas-user-id = \"10000000000001\"\n"
)
ALREADY = RECORDED.replace(
    '_csrf_token=[..]%[..]%[..]%[..]_[..].[..]; path=/; httponly', "[..]"
)


class NormaliseTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.cases = pathlib.Path(tmp.name)
        (self.cases / "one.toml").write_text(RECORDED)
        (self.cases / "two.toml").write_text(ALREADY)

    def test_the_recorded_value_moves_into_a_side_file(self):
        self.assertEqual(cookie_tool.normalise(self.cases), 1)
        side = self.cases / "one.cookie"
        self.assertTrue(side.is_file())
        self.assertIn("_csrf_token=", side.read_text())

    def test_the_compared_header_is_the_whole_value_wildcard(self):
        cookie_tool.normalise(self.cases)
        text = (self.cases / "one.toml").read_text()
        self.assertIn('set-cookie = "[..]"', text)
        self.assertNotIn("%[..]", text)

    def test_the_rest_of_the_case_is_untouched(self):
        cookie_tool.normalise(self.cases)
        text = (self.cases / "one.toml").read_text()
        self.assertIn('x-canvas-user-id = "10000000000001"', text)
        self.assertIn("status = 200", text)

    def test_an_already_wildcarded_case_is_left_alone(self):
        cookie_tool.normalise(self.cases)
        self.assertFalse((self.cases / "two.cookie").exists())

    def test_normalising_twice_does_not_lose_the_recorded_value(self):
        cookie_tool.normalise(self.cases)
        cookie_tool.normalise(self.cases)
        self.assertIn("_csrf_token=", (self.cases / "one.cookie").read_text())

    def test_restore_puts_the_recording_back(self):
        cookie_tool.normalise(self.cases)
        self.assertEqual(cookie_tool.restore(self.cases), 1)
        self.assertEqual((self.cases / "one.toml").read_text(), RECORDED)
        self.assertFalse((self.cases / "one.cookie").exists())

    def test_restore_without_a_normalisation_does_nothing(self):
        self.assertEqual(cookie_tool.restore(self.cases), 0)
        self.assertEqual((self.cases / "one.toml").read_text(), RECORDED)

    def test_the_round_trip_is_byte_identical(self):
        before = (self.cases / "one.toml").read_bytes()
        cookie_tool.normalise(self.cases)
        cookie_tool.restore(self.cases)
        self.assertEqual((self.cases / "one.toml").read_bytes(), before)


class ParseTests(unittest.TestCase):
    def test_a_cookie_carries_its_name_value_and_attributes(self):
        cookie = cookie_tool.parse_cookie("_csrf_token=abc; path=/; httponly")
        self.assertEqual(cookie.name, "_csrf_token")
        self.assertEqual(cookie.value, "abc")
        self.assertEqual(cookie.path, "/")
        self.assertTrue(cookie.has("httponly"))
        self.assertFalse(cookie.has("secure"))

    def test_a_cookie_without_a_path_defaults_to_the_root(self):
        self.assertEqual(cookie_tool.parse_cookie("a=1").path, "/")

    def test_several_cookies_are_split_out_of_one_header(self):
        cookies = cookie_tool.parse_set_cookie(
            "_csrf_token=abc; path=/, log_session_id=xyz; path=/; httponly"
        )
        self.assertEqual([cookie.name for cookie in cookies], ["_csrf_token", "log_session_id"])

    def test_the_comma_inside_an_expires_date_is_not_a_separator(self):
        cookies = cookie_tool.parse_set_cookie(
            "a=1; expires=Wed, 09 Jun 2021 10:18:14 GMT; path=/, b=2; path=/"
        )
        self.assertEqual([cookie.name for cookie in cookies], ["a", "b"])
        self.assertEqual(
            cookies[0].attribute("expires"), "Wed, 09 Jun 2021 10:18:14 GMT"
        )

    def test_a_path_scoped_rule_picks_the_cookie_whose_path_matches(self):
        cookies = cookie_tool.parse_set_cookie(
            "sid=1; path=/a, sid=2; path=/b"
        )
        matched = [c.value for c in cookies if cookie_tool.matches_path(c, "/a/inner")]
        self.assertEqual(matched, ["1"])

    def test_a_path_scoped_rule_does_not_pick_a_sibling_path(self):
        cookies = cookie_tool.parse_set_cookie("sid=1; path=/a, sid=2; path=/b")
        matched = [c.value for c in cookies if cookie_tool.matches_path(c, "/b/inner")]
        self.assertEqual(matched, ["2"])


class ComparisonTests(unittest.TestCase):
    """What the fine-grained comparison forgives and what it does not."""

    def compare(self, recorded, actual):
        return cookie_tool.compare_cookies(recorded, actual)

    def test_a_rotating_token_with_a_different_value_passes(self):
        # The port writes a fresh masked CSRF token on every response, so the
        # value is a sample of a random distribution and cannot be compared.
        recorded = "_csrf_token=[..]%[..]%[..]%[..]_[..].[..]; path=/"
        actual = "_csrf_token=Zm9vYmFy%2Fbaz%3D%3D; path=/"
        self.assertEqual(self.compare(recorded, actual), [])

    def test_the_session_cookies_values_may_differ_too(self):
        recorded = (
            "_csrf_token=abc; path=/, log_session_id=xyz; path=/; httponly, "
            "_normandy_session=xyz.xyz; path=/; httponly"
        )
        actual = (
            "_csrf_token=def; path=/, log_session_id=111; path=/; httponly, "
            "_normandy_session=111.111; path=/; httponly"
        )
        self.assertEqual(self.compare(recorded, actual), [])

    def test_a_stable_cookie_value_may_not_differ(self):
        recorded = "locale=en; path=/"
        actual = "locale=fr; path=/"
        differences = self.compare(recorded, actual)
        self.assertEqual(len(differences), 1)
        self.assertIn("value", differences[0])

    def test_a_missing_cookie_fails(self):
        recorded = "_csrf_token=abc; path=/, log_session_id=xyz; path=/; httponly"
        actual = "_csrf_token=abc; path=/"
        differences = self.compare(recorded, actual)
        self.assertEqual(len(differences), 1)
        self.assertIn("missing cookie", differences[0])
        self.assertIn("log_session_id", differences[0])

    def test_an_extra_cookie_fails(self):
        recorded = "_csrf_token=abc; path=/"
        actual = "_csrf_token=abc; path=/, log_session_id=xyz; path=/; httponly"
        differences = self.compare(recorded, actual)
        self.assertEqual(len(differences), 1)
        self.assertIn("extra cookie", differences[0])
        self.assertIn("log_session_id", differences[0])

    def test_a_changed_path_fails(self):
        recorded = "_csrf_token=abc; path=/"
        actual = "_csrf_token=abc; path=/api"
        differences = self.compare(recorded, actual)
        self.assertTrue(differences)
        self.assertTrue(any("missing cookie" in d for d in differences))
        self.assertTrue(any("extra cookie" in d for d in differences))

    def test_a_toggled_secure_flag_fails(self):
        recorded = "_csrf_token=abc; path=/; secure"
        actual = "_csrf_token=abc; path=/"
        differences = self.compare(recorded, actual)
        self.assertEqual(len(differences), 1)
        self.assertIn("attributes", differences[0])

    def test_a_toggled_httponly_flag_fails(self):
        recorded = "_csrf_token=abc; path=/; httponly"
        actual = "_csrf_token=abc; path=/"
        differences = self.compare(recorded, actual)
        self.assertEqual(len(differences), 1)
        self.assertIn("attributes", differences[0])

    def test_a_changed_samesite_fails(self):
        recorded = "_csrf_token=abc; path=/; samesite=Lax"
        actual = "_csrf_token=abc; path=/; samesite=Strict"
        differences = self.compare(recorded, actual)
        self.assertEqual(len(differences), 1)
        self.assertIn("attributes", differences[0])

    def test_samesite_is_compared_case_insensitively(self):
        self.assertEqual(
            self.compare("_csrf_token=abc; path=/; samesite=Lax",
                         "_csrf_token=abc; path=/; samesite=lax"),
            [],
        )

    def test_a_changed_domain_fails(self):
        recorded = "_csrf_token=abc; path=/; domain=example.org"
        actual = "_csrf_token=abc; path=/; domain=other.org"
        differences = self.compare(recorded, actual)
        self.assertTrue(differences)

    def test_the_same_cookie_twice_is_not_the_same_cookie_once(self):
        recorded = "sid=1; path=/, sid=2; path=/"
        actual = "sid=1; path=/"
        differences = self.compare(recorded, actual)
        self.assertTrue(differences)
        self.assertTrue(any("time(s)" in d for d in differences))

    def test_the_same_cookie_twice_with_the_same_value_still_counts(self):
        recorded = "sid=1; path=/, sid=1; path=/"
        actual = "sid=1; path=/"
        differences = self.compare(recorded, actual)
        self.assertTrue(differences)
        self.assertTrue(any("time(s)" in d for d in differences))

    def test_the_order_of_the_cookies_does_not_matter(self):
        recorded = "_csrf_token=abc; path=/, log_session_id=xyz; path=/; httponly"
        actual = "log_session_id=xyz; path=/; httponly, _csrf_token=abc; path=/"
        self.assertEqual(self.compare(recorded, actual), [])

    def test_a_reorder_that_moves_a_value_to_another_path_is_caught(self):
        # The two cookies have the same name and different paths, so a
        # path-scoped rule hands `1` to /a and `2` to /b. Swapping the
        # values hands `2` to /a instead: the header says something else.
        recorded = "sid=1; path=/a, sid=2; path=/b"
        actual = "sid=2; path=/a, sid=1; path=/b"
        differences = self.compare(recorded, actual)
        self.assertTrue(differences)
        self.assertTrue(any("value" in d for d in differences))

    def test_a_reordered_pair_with_the_same_paths_is_not_a_difference(self):
        recorded = "sid=1; path=/a, sid=2; path=/a"
        actual = "sid=2; path=/a, sid=1; path=/a"
        self.assertEqual(self.compare(recorded, actual), [])

    def test_an_expires_attribute_is_compared_by_its_presence_not_its_instant(self):
        # The instant is the recording's clock; no process reproduces it.
        recorded = "a=1; path=/; expires=Wed, 09 Jun 2021 10:18:14 GMT"
        actual = "a=1; path=/; expires=Thu, 01 Jan 2032 00:00:00 GMT"
        self.assertEqual(self.compare(recorded, actual), [])

    def test_a_dropped_expires_attribute_fails(self):
        recorded = "a=1; path=/; expires=Wed, 09 Jun 2021 10:18:14 GMT"
        actual = "a=1; path=/"
        differences = self.compare(recorded, actual)
        self.assertTrue(differences)

    def test_a_max_age_is_compared_exactly(self):
        recorded = "a=1; path=/; max-age=3600"
        actual = "a=1; path=/; max-age=7200"
        differences = self.compare(recorded, actual)
        self.assertEqual(len(differences), 1)
        self.assertIn("attributes", differences[0])

    def test_a_redacted_recorded_value_accepts_any_value(self):
        # The recorder wildcarded the value: the recording holds no value
        # to compare, so any value the port writes is as good as another.
        recorded = "locale=[..]; path=/"
        actual = "locale=fr; path=/"
        self.assertEqual(self.compare(recorded, actual), [])

    def test_the_comparison_can_fail(self):
        # The control the other controls need: a difference must be
        # reported, or a comparison that always passes would prove nothing.
        differences = self.compare("_csrf_token=abc; path=/", "log_session_id=xyz; path=/")
        self.assertTrue(differences)


class CheckTests(unittest.TestCase):
    """The check against a live port: it must be able to fail."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.cases = pathlib.Path(tmp.name)
        (self.cases / "one.toml").write_text(RECORDED)

    def test_a_case_without_a_recorded_contract_is_not_compared(self):
        cookie_tool.normalise(self.cases)
        (self.cases / "two.toml").write_text(ALREADY)
        cases = cookie_tool.read_cases(self.cases)
        with_contract = [case for case in cases if case["cookie"]]
        without = [case for case in cases if not case["cookie"]]
        self.assertEqual([case["name"] for case in with_contract], ["one"])
        self.assertEqual([case["name"] for case in without], ["two"])

    def test_the_live_cookies_are_read_from_every_set_cookie_header(self):
        class Headers:
            def get_all(self, name):
                assert name == "set-cookie"
                return ["_csrf_token=abc; path=/", "log_session_id=xyz; path=/; httponly"]

        self.assertEqual(
            cookie_tool.actual_cookies(Headers()),
            "_csrf_token=abc; path=/, log_session_id=xyz; path=/; httponly",
        )

    def test_a_response_without_cookies_has_none(self):
        class Headers:
            def get_all(self, name):
                return None

        self.assertEqual(cookie_tool.actual_cookies(Headers()), "")


if __name__ == "__main__":
    unittest.main()
