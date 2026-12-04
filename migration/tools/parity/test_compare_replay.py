"""Exercise the replay workflow's gate without building a server."""
import contextlib
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import compare_replay


class ReplayGate(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        corpus = self.root / "http"
        corpus.mkdir()
        for name, status in (("one", 200), ("two", 403)):
            (corpus / f"{name}.toml").write_text(f"[response]\nstatus = {status}\n")
        self.baseline = "Passed: 1/2\n\n## Failing cases\n\n### one\n"
        self.perfect = "Passed: 2/2\n\nEvery case matches.\n"
        # The gate's exemption list names recorded cases, and this corpus is
        # a two-case stand-in, so the tests run against their own list
        # rather than the corpus's.
        exemptions = self.root / "replay_flaky_cases.txt"
        exemptions.write_text("# no exemptions\n")
        original = compare_replay.FLAKY_LIST
        compare_replay.FLAKY_LIST = exemptions
        self.addCleanup(setattr, compare_replay, "FLAKY_LIST", original)

    def gate(self, baseline, fresh, status=1):
        old, new = self.root / "old", self.root / "fresh"
        old.write_text(baseline)
        if fresh is not None:
            new.write_text(fresh)
        if fresh is None:
            new.unlink(missing_ok=True)
        with patch.object(sys, "argv", ["gate", "--committed", str(old), "--fresh", str(new),
                                       "--exit-code", str(status), "--summary", str(self.root / "summary")]), \
                contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO()):
            return compare_replay.main()

    def test_reproduced_baselines_and_summary(self):
        self.assertEqual(self.gate(self.baseline, self.baseline), 0)
        self.assertIn("1/2 matched (50.0%); 1 mismatched", (self.root / "summary").read_text())
        self.assertIn("Rails returned 2xx, **0/1** matched", (self.root / "summary").read_text())
        self.assertEqual(self.gate(self.perfect, self.perfect, 0), 0)

    def test_changed_cases_in_either_direction(self):
        self.assertEqual(self.gate(self.baseline, self.perfect, 0), 1)
        self.assertEqual(self.gate(self.perfect, self.baseline), 1)
        self.assertEqual(self.gate(self.baseline, self.baseline.replace("### one", "### two")), 1)

    def test_invalid_report_or_runner_failure(self):
        for invalid in (None, "", "Passed: 2/2\n", self.baseline.replace("1/2", "1/1"),
                        self.baseline.replace("### one", "### three"), self.baseline + "### one\n",
                        self.baseline.replace("### one", ""), "Skipped: 1\n" + self.baseline):
            with self.subTest(invalid=invalid):
                self.assertEqual(self.gate(self.baseline, invalid), 2)
        self.assertEqual(self.gate("", self.baseline), 2)
        self.assertEqual(self.gate(self.baseline, self.baseline, 2), 2)
        self.assertEqual(self.gate(self.perfect, self.perfect, 1), 2)

    def test_an_order_dependent_case_is_reported_but_not_gated(self) -> None:
        """A case whose answer moves with the session's order is excluded.

        The corpus's cases share one database, so a case that renders a
        whole table (the CSV exports) sees what the other cases did. Such a
        case is reported and does not fail the gate.
        """
        import tempfile
        from pathlib import Path

        with tempfile.TemporaryDirectory() as tmp:
            flaky = Path(tmp) / "replay_flaky_cases.txt"
            flaky.write_text("# a case that renders a whole table\none\ntwo\n")
            original = compare_replay.FLAKY_LIST
            try:
                compare_replay.FLAKY_LIST = flaky
                fresh = self.baseline.replace("### one", "### two")
                code = self.gate(self.baseline, fresh, 1)
            finally:
                compare_replay.FLAKY_LIST = original
        self.assertEqual(code, 0, "an order-dependent case must not fail the gate")

    def test_an_exemption_for_an_unrecorded_case_is_rejected(self) -> None:
        """The exemption list must name cases the corpus holds.

        An exemption for a case that was never recorded silences nothing
        and hides the fact that the list was not maintained.
        """
        import tempfile
        from pathlib import Path

        with tempfile.TemporaryDirectory() as tmp:
            flaky = Path(tmp) / "replay_flaky_cases.txt"
            flaky.write_text("# a case that was never recorded\nghost\n")
            original = compare_replay.FLAKY_LIST
            try:
                compare_replay.FLAKY_LIST = flaky
                code = self.gate(self.baseline, self.baseline)
            finally:
                compare_replay.FLAKY_LIST = original
        self.assertEqual(code, 2, "a stale exemption must fail the gate")

    def test_a_case_that_differs_only_in_the_volatile_cookie_is_not_a_regression(self) -> None:
        """The CSRF cookie is random per response, so it is not a verdict.

        The recorded value is a sample of the token's random shape and the
        port writes a fresh random token on every response, so a case
        whose only difference is that header passes or fails depending on
        the bytes the token happened to be made of. The gate reports it
        and does not fail on it.
        """
        volatile = (
            "Passed: 1/2\n\n## Failing cases\n\n### one\n\n"
            "at header set-cookie, line 1, column 4, char 3: "
            "expected \"no-store\", got \"no-cache\"\n"
        )
        self.assertEqual(self.gate(volatile, self.perfect, 0), 0)

    def test_a_case_that_differs_in_the_cookie_and_the_status_is_a_regression(self) -> None:
        """A volatile field must not hide a real difference."""
        volatile = (
            "Passed: 1/2\n\n## Failing cases\n\n### one\n\n"
            "at header set-cookie, line 1, column 4, char 3: "
            "expected \"no-store\", got \"no-cache\"\n"
        )
        fresh = (
            "Passed: 1/2\n\n## Failing cases\n\n### two\n\n"
            "at header set-cookie, line 1, column 4, char 3: "
            "expected \"no-store\", got \"no-cache\"\n\n"
            "at status (200→403)\n"
        )
        self.assertEqual(self.gate(volatile, fresh, 1), 1)


class CorpusGrew(unittest.TestCase):
    """A committed baseline that covers fewer cases than the corpus.

    A baseline from before the corpus grew cannot measure the new cases, so
    the gate stops refusing to run -- and the final gate catches the
    difference instead: the new cases are named and the job goes red until
    the fresh report is committed as the new baseline. A baseline that
    covers *more* cases than the corpus still means a recorded case was
    deleted, and is still refused.
    """

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        corpus = self.root / "http"
        corpus.mkdir()
        for name in ("one", "two", "three"):
            (corpus / f"{name}.toml").write_text("[response]\nstatus = 200\n")
        # The baseline knows two cases; the corpus holds three.
        self.baseline = "Passed: 1/2\n\n## Failing cases\n\n### one\n"
        # The fresh run knows all three, and the case the baseline never
        # measured fails.
        self.fresh = "Passed: 1/3\n\n## Failing cases\n\n### one\n### three\n"
        exemptions = self.root / "replay_flaky_cases.txt"
        exemptions.write_text("# no exemptions\n")
        original = compare_replay.FLAKY_LIST
        compare_replay.FLAKY_LIST = exemptions
        self.addCleanup(setattr, compare_replay, "FLAKY_LIST", original)

    def gate(self, baseline, fresh, status=1):
        old, new = self.root / "old", self.root / "fresh"
        old.write_text(baseline)
        new.write_text(fresh)
        out, err = io.StringIO(), io.StringIO()
        with patch.object(sys, "argv", ["gate", "--committed", str(old), "--fresh", str(new),
                                       "--exit-code", str(status), "--cases", str(self.root / "http"),
                                       "--summary", str(self.root / "summary")]), \
                contextlib.redirect_stderr(err), contextlib.redirect_stdout(out):
            code = compare_replay.main()
        return code, out.getvalue(), err.getvalue()

    def test_a_baseline_behind_the_corpus_is_not_refused(self):
        """The gate runs and names the cases the baseline never measured."""
        code, out, err = self.gate(self.baseline, self.fresh)
        self.assertEqual(code, 1)
        self.assertIn("three", out)
        self.assertIn("commit the fresh report", err)

    def test_the_new_case_is_never_counted_as_green(self):
        """A case the baseline does not cover and that fails now fails."""
        code, out, _ = self.gate(self.baseline, self.fresh)
        self.assertEqual(code, 1)
        self.assertIn("1/3", out)

    def test_a_baseline_covering_more_cases_is_refused(self):
        """More cases than the corpus means a recorded case was deleted."""
        code, _, err = self.gate(self.fresh.replace("1/3", "1/4"), self.fresh)
        self.assertEqual(code, 2)
        self.assertIn("report covers 4", err)

    def test_a_fresh_report_that_does_not_cover_the_corpus_is_refused(self):
        """A replay that skipped a case is not evidence."""
        code, _, err = self.gate(self.fresh, self.baseline)
        self.assertEqual(code, 2)
        self.assertIn("report covers 2", err)

    def test_the_internal_consistency_check_stays_hard(self):
        """The report's own counts have to add up, whatever the corpus grew."""
        # The counts do not add up: one failure and five passes is six.
        broken = "Passed: 5/3\n\n## Failing cases\n\n### one\n"
        code, _, err = self.gate(self.fresh, broken)
        self.assertEqual(code, 2)
        self.assertIn("reconcile", err)

    def test_a_matching_baseline_is_green(self):
        code, out, _ = self.gate(self.fresh, self.fresh)
        self.assertEqual(code, 0)
        self.assertIn("1/3", out)
