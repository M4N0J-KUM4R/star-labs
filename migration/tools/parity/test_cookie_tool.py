"""The volatile cookie header's treatment.

The recorded `set-cookie` carries Rails' masked CSRF token, whose *shape*
the recorder kept: the literal characters of the token between wildcarded
runs. The port writes a fresh random token on every response, so the
recorded value is a sample of a random shape and comparing shape against
shape is a coin flip.

These tests check the treatment: the recorded value moves out of the
compared headers into a side file, the header is left as the whole-value
wildcard the differ honours, and `restore` puts the recording back.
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
        self.assertIn('status = 200', text)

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


if __name__ == "__main__":
    unittest.main()
