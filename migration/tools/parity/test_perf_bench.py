#!/usr/bin/env python3
"""Regression tests for perf_bench.py's measurement core.

The benchmark must count only correct responses, attribute answers to
backends through the `x-star-edge-backend` header, bucket every failure
mode on its own, and compute the percentiles by one fixed definition.
These tests pin all of that without needing the port, a database, or a
Rails instance.

Run from migration/tools/parity:
    python3 -m unittest -v test_perf_bench
"""

from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import perf_bench as pb  # noqa: E402


OK_BODY = json.dumps([{"id": 1, "name": "Parity Course"}])


class PercentileMath(unittest.TestCase):
    """The nearest-rank definition, pinned with hand-computed values."""

    def test_p50_even_count_takes_second(self):
        self.assertEqual(pb.percentile([1, 2, 3, 4], 0.50), 2)

    def test_p50_odd_count_takes_middle(self):
        self.assertEqual(pb.percentile([1, 2, 3], 0.50), 2)

    def test_p95_of_hundred_values_is_95th(self):
        self.assertEqual(pb.percentile(list(range(1, 101)), 0.95), 95)

    def test_p99_of_thousand_values_is_990th(self):
        self.assertEqual(pb.percentile(list(range(1, 1001)), 0.99), 990)

    def test_empty_input_is_nan(self):
        self.assertTrue(pb.percentile([], 0.5) != pb.percentile([], 0.5))

    def test_percentiles_bundle_is_ordered(self):
        stats = pb.percentiles([3.0, 1.0, 2.0, 5.0, 4.0])
        self.assertTrue(stats["p50"] <= stats["p95"] <= stats["p99"] <= stats["max"])
        self.assertEqual(stats["n"], 5)


class CorrectnessFilter(unittest.TestCase):
    """Only a 200, array-shaped, intended-backend answer is correct."""

    def test_200_array_is_correct(self):
        correct, kind = pb.classify(200, {}, OK_BODY, None)
        self.assertTrue(correct)
        self.assertIsNone(kind)

    def test_status_error_is_bucketed(self):
        correct, kind = pb.classify(500, {}, "", None)
        self.assertFalse(correct)
        self.assertEqual(kind, "status=500")

    def test_unparseable_body_is_parse_error(self):
        correct, kind = pb.classify(200, {}, "not json", None)
        self.assertFalse(correct)
        self.assertEqual(kind, "parse")

    def test_non_array_body_is_shape_error(self):
        correct, kind = pb.classify(200, {}, json.dumps({"errors": []}), None)
        self.assertFalse(correct)
        self.assertEqual(kind, "shape")

    def test_wrong_backend_is_not_correct(self):
        correct, kind = pb.classify(200, {pb.BACKEND_HEADER: "canvas"},
                                    OK_BODY, "rust")
        self.assertFalse(correct)
        self.assertEqual(kind, "wrong-backend(canvas)")

    def test_intended_backend_is_correct(self):
        correct, kind = pb.classify(200, {pb.BACKEND_HEADER: "rust"},
                                    OK_BODY, "rust")
        self.assertTrue(correct)

    def test_missing_backend_header_when_expected_is_wrong(self):
        correct, kind = pb.classify(200, {}, OK_BODY, "rust")
        self.assertFalse(correct)
        self.assertEqual(kind, "wrong-backend(None)")


class PgLoadDegradation(unittest.TestCase):
    """An unreachable database is a reported reason, never an exception."""

    def test_unreachable_database_reports_not_available(self):
        sampler = pb.PgLoadSampler("postgresql://127.0.0.1:1/nothing")
        sampler.start()
        sampler.join(timeout=5)
        summary = sampler.stop()
        self.assertFalse(summary["available"])
        self.assertIn("reason", summary)
        self.assertEqual(summary["samples"], 0)

    def test_summary_without_samples_has_no_rates(self):
        sampler = pb.PgLoadSampler("postgresql://invalid/none")
        # simulate a run that degraded before any sample was taken
        sampler.available = False
        sampler.reason = "psycopg not installed"
        sampler.samples = []
        summary = sampler.stop()
        self.assertFalse(summary["available"])
        self.assertNotIn("xact_commit_per_s", summary)


class Summarize(unittest.TestCase):
    """The aggregation over repeats: totals, means, worst-case memory."""

    def _run(self, correct, rps, p95, cpu, rss):
        return {
            "label": "x", "url": "u", "expected_backend": None,
            "repeat": 1, "sent": correct, "correct": correct,
            "wrong_backend": 0, "status_err": 0, "parse_err": 0,
            "shape_err": 0, "exc": 0, "wall_s": 1.0,
            "backend_counts": {}, "correct_rps": rps,
            "latency_ms_correct": {"p50": 1.0, "p95": p95, "p99": p95,
                                   "max": p95, "n": correct},
            "client_cpu_s": 0.0, "server_cpu_s": cpu,
            "server_peak_rss_mb": rss, "cpu_s_per_1k_correct": None,
            "pg": {"available": True},
        }

    def test_totals_and_means_over_repeats(self):
        runs = [self._run(100, 100.0, 5.0, 1.0, 50.0),
                self._run(200, 200.0, 7.0, 3.0, 60.0)]
        summary = pb.summarize(runs)
        self.assertEqual(summary["correct"], 300)
        self.assertEqual(summary["sent"], 300)
        self.assertEqual(summary["repeats"], 2)
        self.assertEqual(summary["correct_rps_mean"], 150.0)
        self.assertEqual(summary["correct_rps_min"], 100.0)
        self.assertEqual(summary["correct_rps_max"], 200.0)
        self.assertEqual(summary["p95_ms"], 6.0)
        self.assertEqual(summary["server_cpu_s_total"], 4.0)
        self.assertEqual(summary["server_peak_rss_mb"], 60.0)
        self.assertEqual(summary["cpu_s_per_1k_correct"],
                         round(4.0 / 300 * 1000, 4))
        self.assertTrue(summary["pg_available"])

    def test_zero_correct_means_zero_throughput_and_no_cpu_per_1k(self):
        runs = [self._run(0, 0.0, float("nan"), 2.0, 50.0)]
        summary = pb.summarize(runs)
        self.assertEqual(summary["correct_rps_mean"], 0.0)
        self.assertIsNone(summary["cpu_s_per_1k_correct"])


if __name__ == "__main__":
    unittest.main()
