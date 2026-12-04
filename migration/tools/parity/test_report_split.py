"""The replay score's split into the original corpus and the new recordings.

A single number over 471 cases hides a regression in the original 460: a case
that stops matching lowers the total, a case that starts matching raises it,
and the two cancel. The two scores have to be reported separately, and this
tool is what computes them -- so it has to be able to fail.
"""

from __future__ import annotations

import pathlib
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import report_split  # noqa: E402

REPORT = """# App replay

Build: `target/release/star-http`

Passed: 3/5

## Failing cases

### old-one

at status (200→404)

### new-one

at status (200→403)
"""

LIST = """# the recordings added after the original corpus
new-one
"""


class SplitTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = pathlib.Path(tmp.name)
        self.report = self.dir / "replay-report.md"
        self.report.write_text(REPORT)
        self.list = self.dir / "new.txt"
        self.list.write_text(LIST)

    def test_the_report_is_read(self):
        passed, total, failures = report_split.read_report(self.report)
        self.assertEqual((passed, total), (3, 5))
        self.assertEqual(failures, {"old-one", "new-one"})

    def test_the_two_groups_are_scored_separately(self):
        cases = {"old-one", "old-two", "old-three", "old-four", "new-one"}
        groups = report_split.split(cases, {"old-one", "new-one"}, {"new-one"})
        self.assertEqual(groups["original"]["passed"], 3)
        self.assertEqual(groups["original"]["total"], 4)
        self.assertEqual(groups["new"]["passed"], 0)
        self.assertEqual(groups["new"]["total"], 1)

    def test_a_new_recording_the_corpus_does_not_hold_is_an_error(self):
        with self.assertRaises(ValueError) as caught:
            report_split.split({"old-one"}, set(), {"new-one"})
        self.assertIn("new-one", str(caught.exception))

    def test_the_new_recordings_list_is_read(self):
        self.assertEqual(report_split.new_recordings(self.list), ["new-one"])

    def test_the_committed_list_matches_the_corpus(self):
        # The list has to partition the corpus exactly, or the two numbers
        # do not add up to the report's own.
        corpus = pathlib.Path(__file__).resolve().parents[2] / "rust" / "app-cases" / "http"
        names = {path.stem for path in corpus.glob("*.toml")}
        new = set(report_split.new_recordings())
        self.assertTrue(new)
        self.assertEqual(new - names, set())
        self.assertEqual(len(names), 460 + len(new))


if __name__ == "__main__":
    unittest.main()
