"""Unit tests for tools/ci/report_failed_tests.py.

The parser is the diagnosis channel for a red test shard: it must name every
failing test with the target it ran in, keep the first assertion lines, and
produce one workflow-command annotation. A parser that quietly loses a
failure would send the reader to the logs the tool exists to replace, so the
acceptance criteria here are pinned on synthetic logs with the exact shapes
cargo emits.
"""
from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from report_failed_tests import annotation, escape, parse  # noqa: E402

ALL_PASS = """\
     Running unittests src/lib.rs (target/debug/deps/star_db-aaa)

running 3 tests
test migrations::apply ... ok
test migrations::idempotent ... ok
test checksum::matches ... ok

test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 43 filtered out; finished in 0.4s
"""

ONE_FAILURE = """\
     Running tests/auth_integrity_integration.rs (target/debug/deps/auth_int-abc)

running 4 tests
test granular_delete_right ... FAILED
test tags_setting_unlock ... ok

failures:

---- granular_delete_right stdout ----
assertion failed: status == 403
  response body: {"status":"ok"}

failures:
    granular_delete_right

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
"""

TWO_TARGETS = """\
     Running unittests src/lib.rs (target/debug/deps/star_groups-9c8)

running 2 tests
test groups::delete_group ... FAILED

failures:

---- groups::delete_group stdout ----
left: 200
right: 403

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured

     Running tests/gates_integration.rs (target/debug/deps/gates-def)

running 2 tests
test feature_gate_denies ... FAILED

failures:
    feature_gate_denies

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured
"""

COMPILE_ONLY = """\
   Compiling star-groups v0.1.0
error[E0432]: unresolved import `star_permissions::check`
 --> src/lib.rs:9:5
error: could not compile `star-groups` (lib) due to 1 previous error
"""

ANSI_LOG = "\x1b[32m     Running unittests src/lib.rs (target/debug/deps/x)\x1b[0m\n" \
           "test \x1b[31mapi::delete_group ... FAILED\x1b[0m\n"


def write(text: str) -> Path:
    tmp = tempfile.NamedTemporaryFile("w", suffix=".log", delete=False)
    tmp.write(text)
    tmp.close()
    return Path(tmp.name)


class ParseTest(unittest.TestCase):
    def test_all_pass_finds_nothing(self):
        failures, compile_errors, panics = parse(write(ALL_PASS))
        self.assertEqual((failures, compile_errors, panics), ([], [], []))

    def test_one_failure_keeps_name_and_detail(self):
        failures, _, _ = parse(write(ONE_FAILURE))
        self.assertEqual(len(failures), 1)
        name, detail = failures[0]
        self.assertIn("granular_delete_right", name)
        self.assertIn("auth_integrity_integration.rs", name)
        self.assertTrue(any("status == 403" in line for line in detail))

    def test_two_targets_qualify_the_same_name_differently(self):
        failures, _, _ = parse(write(TWO_TARGETS))
        names = [name for name, _ in failures]
        self.assertEqual(len(failures), 2)
        self.assertIn("unittests src/lib.rs: groups::delete_group", names)
        self.assertIn("tests/gates_integration.rs: feature_gate_denies", names)

    def test_compile_errors_are_reported_without_tests(self):
        failures, compile_errors, _ = parse(write(COMPILE_ONLY))
        self.assertEqual(failures, [])
        self.assertTrue(any("E0432" in error for error in compile_errors))
        # The trailing "could not compile" summary is not an error of its own.
        self.assertFalse(any("could not compile" in error for error in compile_errors))

    def test_ansi_colours_are_stripped(self):
        failures, _, _ = parse(write(ANSI_LOG))
        self.assertEqual(len(failures), 1)
        self.assertIn("api::delete_group", failures[0][0])


class AnnotationTest(unittest.TestCase):
    def test_empty_finds_nothing_to_emit(self):
        self.assertIsNone(annotation([], [], [], ["shard-output.log"]))

    def test_failures_are_escaped_for_the_command_syntax(self):
        message = annotation(
            [("tests/x.rs: a_test", ["assertion 50% failed"])],
            [], [], ["shard-output.log"],
        )
        self.assertIsNotNone(message)
        self.assertTrue(message.startswith("::error title="))
        self.assertIn("%0A", message)  # newlines are encoded, never raw
        self.assertIn("a_test", message)

    def test_escape_replaces_percent_and_newlines(self):
        self.assertEqual(escape("a%b\nc"), "a%25b%0Ac")

    def test_title_is_sanitised(self):
        from report_failed_tests import _title_safe
        self.assertEqual(_title_safe("5 failing test(s)"), "5 failing test(s)")
        self.assertNotIn(";", _title_safe("weird;title;::here"))


if __name__ == "__main__":
    unittest.main()
