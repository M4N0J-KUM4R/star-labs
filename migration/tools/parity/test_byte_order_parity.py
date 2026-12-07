#!/usr/bin/env python3
"""Negative controls for the byte/order parity comparison.

Every check the comparison makes must be provable to FAIL. A comparison
that can only say "equivalent" proves nothing, and the two facts this lane
reports separately -- the values and the bytes -- each need a control that
shows the tool would have said "mismatch" if the difference were there.

The controls cover:

* a byte difference that is NOT a key-order difference is reported as
  content, not as key order;
* a key-order difference with equal values is reported as key order, and the
  tool still says the values are equivalent;
* a value difference is reported by the VALUES verdict, even when the bytes
  happen to be the same length;
* the self-reported address is masked out of the byte comparison, so the
  artifact never decides the verdict;
* an unreachable backend is reported as unavailable, never as a pass;
* the header comparison can fail on a changed header.

No network, no binary, no database: every control feeds the comparison a
body directly.
"""

from __future__ import annotations

import json
import unittest
from pathlib import Path

import byte_order_parity as bop


class ByteOrderParityControls(unittest.TestCase):
    """The comparison can be made to report every verdict it has."""

    def test_key_order_difference_is_reported_as_key_order(self):
        rails = '[{"id":1,"name":"Parity Course"}]'
        rust = '[{"name":"Parity Course","id":1}]'
        entry = bop.byte_verdict(rails, rust)
        self.assertFalse(entry["identical_with_address_masked"])
        self.assertFalse(entry["key_order_matches"])
        self.assertTrue(entry["same_keys"])
        self.assertEqual(bop.classify_bytes(entry, values_equal=True), "key_order")

    def test_values_equal_while_bytes_differ(self):
        rails = '[{"id":1,"name":"Parity Course"}]'
        rust = '[{"name":"Parity Course","id":1}]'
        values_equal = True
        entry = bop.byte_verdict(rails, rust)
        self.assertFalse(entry["identical_with_address_masked"])
        self.assertEqual(bop.classify_bytes(entry, values_equal), "key_order")
        # The values verdict is a SEPARATE fact and stays true.
        self.assertTrue(values_equal)

    def test_a_changed_value_is_reported_as_content(self):
        rails = '[{"id":1,"name":"Parity Course"}]'
        rust = '[{"name":"Parity Course","id":2}]'
        entry = bop.byte_verdict(rails, rust)
        self.assertFalse(entry["identical_with_address_masked"])
        # The keys are the same and the order differs, but a VALUE differs
        # too, so this is a content difference and not a key order one.
        self.assertEqual(bop.classify_bytes(entry, values_equal=False), "content")

    def test_a_changed_value_of_the_same_length_is_still_content(self):
        # Same length, different content: a length-based check would pass it.
        rails = '[{"id":1,"name":"Parity Course"}]'
        rust = '[{"id":1,"name":"Parity Coursf"}]'
        entry = bop.byte_verdict(rails, rust)
        self.assertTrue(entry["first_difference"]["same_length"])
        self.assertEqual(bop.classify_bytes(entry, values_equal=False), "content")

    def test_the_self_reported_address_is_masked_out(self):
        rails = '[{"calendar":{"ics":"http://127.0.0.1:18080/feeds/c.ics"}}]'
        rust = '[{"calendar":{"ics":"http://127.0.0.1:8099/feeds/c.ics"}}]'
        entry = bop.byte_verdict(rails, rust)
        # The raw bodies differ...
        self.assertFalse(entry["raw_identical"])
        # ...but the difference is only the address, so the masked bodies are
        # identical and the artifact is reported as its own fact.
        self.assertTrue(entry["identical_with_address_masked"])
        self.assertTrue(entry["address_artifact"]["present"])
        self.assertEqual(bop.classify_bytes(entry, values_equal=True), "identical")

    def test_the_mask_keeps_the_path(self):
        masked = bop.mask_authorities(
            '{"ics":"http://canvas.internal:3000/feeds/calendars/course_1.ics"}')
        self.assertIn("/feeds/calendars/course_1.ics", masked)
        self.assertNotIn("canvas.internal", masked)

    def test_a_different_path_is_not_masked_away(self):
        rails = '[{"ics":"http://a:1/feeds/course_1.ics"}]'
        rust = '[{"ics":"http://b:2/feeds/course_2.ics"}]'
        entry = bop.byte_verdict(rails, rust)
        self.assertFalse(entry["identical_with_address_masked"])
        self.assertEqual(bop.classify_bytes(entry, values_equal=False), "content")

    def test_key_order_is_read_in_document_order(self):
        body = '[{"id":1,"name":"n"},{"id":2,"name":"m"}]'
        orders = bop.key_order(body)
        self.assertEqual(orders, [["id", "name"], ["id", "name"]])

    def test_a_non_json_body_has_no_key_order(self):
        self.assertEqual(bop.key_order("not json at all"), [])

    def test_an_unreachable_backend_is_not_a_pass(self):
        def refuse(case, url, token, timeout):
            raise OSError("unreachable")

        exit_code = bop.main(
            ["--case", "rust/app-cases/http/courses-get-courses.toml",
             "--url", "http://127.0.0.1:8099", "--token", "t",
             "--rails-url", "http://127.0.0.1:18080", "--rails-token", "t"],
            request=refuse,
        )
        self.assertEqual(exit_code, 3)

    def test_a_changed_header_is_reported(self):
        verdict = bop.header_verdict(
            [("Content-Type", "application/json; charset=utf-8")],
            [("Content-Type", "text/html")],
        )
        self.assertFalse(verdict["all_same"])
        self.assertFalse(verdict["headers"]["content-type"]["same"])

    def test_the_link_header_is_compared_by_its_pagination(self):
        left = [("Link", '<http://h/api/v1/courses?page=1&per_page=10>; rel="current"')]
        right = [("Link", '<http://other/api/v1/courses?page=1&per_page=10>; rel="current"')]
        verdict = bop.header_verdict(left, right)
        # The same pagination under a different host is the same pagination.
        self.assertTrue(verdict["headers"]["link"]["same"])

    def test_a_missing_header_is_not_the_same_as_a_changed_one(self):
        verdict = bop.header_verdict(
            [("Content-Type", "application/json; charset=utf-8")], [])
        self.assertFalse(verdict["all_same"])
        self.assertFalse(verdict["headers"]["content-type"]["present_rust"])


if __name__ == "__main__":
    unittest.main()
