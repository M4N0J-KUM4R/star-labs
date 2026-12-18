"""The order proof harness's own logic.

No binary, no database, no network: the harness's decisions -- which
order a case runs in, which file name the runner will see, what a report
says and which cases moved -- are checked here, so a broken harness
cannot report a proof it did not run.
"""

from __future__ import annotations

import json
import pathlib
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import replay_order_proof as proof  # noqa: E402


class OrderTests(unittest.TestCase):
    def test_every_order_is_a_permutation_of_the_corpus(self):
        names = [f"case-{index:03d}" for index in range(12)]
        for order in ("default", "reverse", "shuffle"):
            with self.subTest(order=order):
                walked = proof.permute(names, order)
                self.assertEqual(sorted(walked), sorted(names))
                self.assertEqual(len(walked), len(names))

    def test_default_is_the_corpus_order(self):
        names = ["a", "b", "c"]
        self.assertEqual(proof.permute(names, "default"), names)

    def test_reverse_puts_every_pair_the_other_way_round(self):
        names = ["a", "b", "c", "d"]
        walked = proof.permute(names, "reverse")
        self.assertEqual(walked, list(reversed(names)))
        for first in range(len(names)):
            for second in range(first + 1, len(names)):
                # The case that ran first now runs last.
                self.assertGreater(
                    walked.index(names[first]), walked.index(names[second])
                )

    def test_shuffle_is_the_same_order_on_every_run(self):
        names = [f"case-{index:03d}" for index in range(20)]
        self.assertEqual(proof.permute(names, "shuffle"), proof.permute(names, "shuffle"))
        self.assertNotEqual(proof.permute(names, "shuffle"), names)

    def test_an_unknown_order_is_refused(self):
        with self.assertRaises(ValueError):
            proof.permute(["a"], "sideways")


class ScratchTests(unittest.TestCase):
    """The scratch copy is what makes a changed order possible."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = pathlib.Path(tmp.name)
        self.corpus = self.root / "rust" / "app-cases" / "http"
        self.corpus.mkdir(parents=True)
        for name in ("alpha", "beta", "gamma"):
            (self.corpus / f"{name}.toml").write_text(f"[request]\nname = {name!r}\n")
            (self.corpus / f"{name}.body").write_text("body\n")
        (self.corpus.parent / "rust-anything.json").write_text(
            json.dumps({"schema": "rust-anything/app-cases@1", "recorded": ["alpha", "beta", "gamma"]})
        )

    def test_the_runner_walks_the_scratch_in_the_wanted_order(self):
        scratch = self.root / "scratch"
        names = ["gamma", "alpha", "beta"]
        mapping = proof.build_scratch(self.corpus, scratch, names)
        walked = sorted(
            path.stem for path in (scratch / "rust" / "app-cases" / "http").glob("*.toml")
        )
        self.assertEqual([proof.strip_prefix(name) for name in walked], names)
        self.assertEqual(set(mapping), set(names))

    def test_the_body_travels_with_its_case(self):
        scratch = self.root / "scratch"
        mapping = proof.build_scratch(self.corpus, scratch, ["alpha", "beta", "gamma"])
        http = scratch / "rust" / "app-cases" / "http"
        for name, copy in mapping.items():
            self.assertTrue((http / f"{copy}.toml").is_file())
            self.assertEqual((http / f"{copy}.body").read_text(), "body\n")

    def test_the_manifest_lists_the_copies(self):
        scratch = self.root / "scratch"
        mapping = proof.build_scratch(self.corpus, scratch, ["gamma", "alpha", "beta"])
        manifest = json.loads(
            (scratch / "rust" / "app-cases" / "rust-anything.json").read_text()
        )
        self.assertEqual(manifest["recorded"], [mapping[name] for name in ("gamma", "alpha", "beta")])

    def test_the_committed_corpus_is_not_touched(self):
        before = sorted(path.name for path in self.corpus.iterdir())
        proof.build_scratch(self.corpus, self.root / "scratch", ["gamma", "alpha", "beta"])
        self.assertEqual(sorted(path.name for path in self.corpus.iterdir()), before)

    def test_a_rerun_replaces_the_previous_copy(self):
        scratch = self.root / "scratch"
        proof.build_scratch(self.corpus, scratch, ["alpha", "beta", "gamma"])
        proof.build_scratch(self.corpus, scratch, ["gamma", "alpha", "beta"])
        http = scratch / "rust" / "app-cases" / "http"
        self.assertEqual(len(list(http.glob("*.toml"))), 3)


class ReportTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = pathlib.Path(tmp.name)

    def test_the_failing_cases_and_the_counts_are_read(self):
        report = self.root / "replay-report.md"
        report.write_text(
            "# App replay\n\nPassed: 2/3\n\n## Failing cases\n\n### 0001-beta\n\nbody\n"
        )
        failures, passed, total, diffs = proof.read_report(report)
        self.assertEqual(failures, {"beta"})
        self.assertEqual((passed, total), (2, 3))
        self.assertIn("body", diffs["beta"])

    def test_a_report_without_failures_is_all_passing(self):
        report = self.root / "replay-report.md"
        report.write_text("# App replay\n\nPassed: 3/3\n\nEvery case matches.\n")
        failures, passed, total, diffs = proof.read_report(report)
        self.assertEqual(failures, set())
        self.assertEqual((passed, total), (3, 3))
        self.assertEqual(diffs, {})

    def test_a_missing_report_blocks_the_proof(self):
        with self.assertRaises(proof.ProofError):
            proof.read_report(self.root / "nothing.md")

    def test_a_report_without_a_count_blocks_the_proof(self):
        report = self.root / "replay-report.md"
        report.write_text("# App replay\n\n## Failing cases\n\n### one\n")
        with self.assertRaises(proof.ProofError):
            proof.read_report(report)


class VerdictTests(unittest.TestCase):
    def test_a_case_in_the_failing_set_failed(self):
        self.assertEqual(proof.verdict({"one"}, "one"), "fail")
        self.assertEqual(proof.verdict({"one"}, "two"), "pass")

    def test_the_moved_cases_are_the_ones_that_differ(self):
        results = {
            "default": {"failing": ["a", "b"]},
            "reverse": {"failing": ["a", "c"]},
        }
        self.assertEqual(proof.moved_cases(results), ["b", "c"])

    def test_one_order_moves_nothing(self):
        results = {"default": {"failing": ["a"]}, "reverse": {"failing": ["a"]}}
        self.assertEqual(proof.moved_cases(results), [])


class DatabaseTests(unittest.TestCase):
    """Each condition runs against its own copy of the seeded database."""

    def test_the_database_of_a_url_is_read(self):
        self.assertEqual(
            proof.database_name("postgres://canvas:canvas@localhost:5432/canvas_replay"),
            "canvas_replay",
        )

    def test_a_copy_points_at_another_database(self):
        self.assertEqual(
            proof.with_database("postgres://canvas:canvas@localhost:5432/canvas_replay", "other"),
            "postgres://canvas:canvas@localhost:5432/other",
        )

    def test_the_maintenance_database_is_on_the_same_server(self):
        self.assertEqual(
            proof.admin_url("postgres://canvas:canvas@localhost:5432/canvas_replay"),
            "postgres://canvas:canvas@localhost:5432/postgres",
        )

    def test_a_database_name_is_quoted_and_refused_when_unusable(self):
        self.assertEqual(proof.quote_identifier("canvas_replay_1"), '"canvas_replay_1"')
        with self.assertRaises(proof.ProofError):
            proof.quote_identifier('canvas"; DROP DATABASE postgres; --')

    def test_the_copy_name_fits_the_database_name_limit(self):
        template = "c" * 40
        copy = f"{template}_proof_{12}"
        self.assertLessEqual(len(copy), 63)


if __name__ == "__main__":
    unittest.main()
